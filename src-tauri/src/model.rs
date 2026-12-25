//! Downloads the speech models on first launch and checks they are intact.

use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};

const RELEASE: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models";
const SPEECH_ARCHIVE: &str = "sherpa-onnx-moonshine-base-en-quantized-2026-02-27.tar.bz2";
const SPEECH_SHA256: &str = "43232c1d13013d37317163baec3135bd771a186a4356f28c889bab453bb0e891";
const SPEECH_BYTES: u64 = 111_266_225;
const VAD_SHA256: &str = "9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6";

pub const ENCODER: &str = "encoder_model.ort";
pub const DECODER: &str = "decoder_model_merged.ort";
pub const TOKENS: &str = "tokens.txt";
pub const VAD: &str = "silero_vad.onnx";
const SPEECH_FILES: [&str; 4] = [ENCODER, DECODER, TOKENS, "LICENSE"];

pub fn is_installed(dir: &Path) -> bool {
    [ENCODER, DECODER, TOKENS, VAD]
        .iter()
        .all(|f| dir.join(f).is_file())
}

/// Downloads whatever is missing. `progress` receives 0..=100.
pub fn install(dir: &Path, mut progress: impl FnMut(u8)) -> Result<()> {
    if is_installed(dir) {
        return Ok(());
    }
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
    ensure!(is_installed(dir), "the speech model download is incomplete");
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
