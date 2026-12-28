//! Downloads the speech models and checks they are intact: English on first
//! launch, Hinglish when it is chosen.

use crate::settings::Language;
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};

const RELEASE: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models";
const SPEECH_ARCHIVE: &str = "sherpa-onnx-nemo-parakeet_tdt_transducer_110m-en-36000-int8.tar.bz2";
const SPEECH_SHA256: &str = "f628312e9fdf8686374cb01a69425c41732529d540860311f16f37cbc32cfe9b";
const SPEECH_BYTES: u64 = 108_035_095;
const VAD_SHA256: &str = "9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6";

/// Reads Hinglish best, but only keeps up on a graphics chip: Whisper Large
/// Turbo, taught Hinglish by Oriserve and made smaller for whisper.cpp.
#[cfg(target_os = "macos")]
mod hinglish {
    pub const FILE: &str = "hinglish-large.bin";
    pub const URL: &str =
        "https://github.com/hegdev13/Ekadanta/releases/download/models/hinglish-large-q5_0.bin";
    pub const SHA256: &str = "43ced106fb200a6bf26a1a13dd05bb90c9eccaedf1217a1e8d9f5d14a9802479";
    pub const BYTES: u64 = 574_041_195;
}
/// Whisper Small, taught Hinglish by altslate: more mistakes, a fifth of the work.
#[cfg(windows)]
mod hinglish {
    pub const FILE: &str = "hinglish.bin";
    pub const URL: &str = "https://huggingface.co/altslate/whisper-small-hinglish/resolve/43dc207c15d541270444e22cc94d19b0fed5d74c/ggml-q5_0.bin";
    pub const SHA256: &str = "51b03b728717ab8329cab858f5c2b01cd4f24917659eef1c7fec65471b5d86f3";
    pub const BYTES: u64 = 175_209_680;
}

pub const HINGLISH: &str = hinglish::FILE;
pub const ENCODER: &str = "encoder.int8.onnx";
pub const DECODER: &str = "decoder.int8.onnx";
pub const JOINER: &str = "joiner.int8.onnx";
pub const TOKENS: &str = "tokens.txt";
pub const VAD: &str = "silero_vad.onnx";
const SPEECH_FILES: [&str; 4] = [ENCODER, DECODER, JOINER, TOKENS];

/// Hinglish needs the English files too, for the voice detector.
pub fn is_installed(dir: &Path, language: Language) -> bool {
    [ENCODER, DECODER, JOINER, TOKENS, VAD]
        .iter()
        .chain((language == Language::Hinglish).then_some(&HINGLISH))
        .all(|f| dir.join(f).is_file())
}

/// Downloads whatever is missing. `progress` receives 0..=100.
pub fn install(dir: &Path, language: Language, mut progress: impl FnMut(u8)) -> Result<()> {
    if !is_installed(dir, Language::English) {
        install_english(dir, &mut progress)?;
    }
    if !is_installed(dir, language) {
        let part = dir.join("hinglish.part");
        download(hinglish::URL, &part, hinglish::SHA256, |bytes| {
            progress((bytes * 100 / hinglish::BYTES).min(100) as u8)
        })?;
        fs::rename(&part, dir.join(HINGLISH))?;
    }
    Ok(())
}

fn install_english(dir: &Path, progress: &mut impl FnMut(u8)) -> Result<()> {
    fs::create_dir_all(dir)?;
    let vad = dir.join("vad.part");
    download(&format!("{RELEASE}/{VAD}"), &vad, VAD_SHA256, |_| {})?;
    fs::rename(&vad, dir.join(VAD))?;

    let archive = dir.join("speech.part");
    download(
        &format!("{RELEASE}/{SPEECH_ARCHIVE}"),
        &archive,
        SPEECH_SHA256,
        |bytes| progress((bytes * 100 / SPEECH_BYTES).min(100) as u8),
    )?;
    unpack(&archive, dir)?;
    fs::remove_file(&archive)?;
    ensure!(
        is_installed(dir, Language::English),
        "the speech model download is incomplete"
    );
    Ok(())
}

fn download(url: &str, to: &Path, sha256: &str, mut progress: impl FnMut(u64)) -> Result<()> {
    let mut response = ureq::get(url)
        .call()
        .context("could not download the speech model")?;
    let mut reader = response.body_mut().as_reader();
    let mut file = fs::File::create(to)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0; 64 * 1024];
    let mut total = 0;
    loop {
        let n = reader
            .read(&mut buf)
            .context("the download stopped early")?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        hash.update(&buf[..n]);
        total += n as u64;
        progress(total);
    }
    let actual: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    ensure!(actual == sha256, "the downloaded speech model is damaged");
    Ok(())
}

/// Extracts only the files we use, each through a temporary name so that an
/// interrupted unpack never looks installed.
fn unpack(archive: &Path, dir: &Path) -> Result<()> {
    let mut tar = tar::Archive::new(bzip2::read::BzDecoder::new(fs::File::open(archive)?));
    for entry in tar.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if SPEECH_FILES.contains(&name) {
            let part = dir.join(format!("{name}.part"));
            std::io::copy(&mut entry, &mut fs::File::create(&part)?)?;
            fs::rename(&part, dir.join(name))?;
        }
    }
    Ok(())
}
