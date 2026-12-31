//! Downloads the speech models and checks they are intact: English on first
//! launch, Hindi when Hinglish is chosen, Parakeet when that is chosen.

use crate::settings::{Language, SpeechModel};
use anyhow::{ensure, Context, Result};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};

/// One exact version, because the project is young and still changes.
const SOURCE: &str = "https://huggingface.co/TelegramMessenger/TinyASR/resolve/0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239/models";

struct Download {
    /// What it is called here, and at `SOURCE`, where it is compressed.
    name: &'static str,
    file: &'static str,
    sha256: &'static str,
    bytes: usize,
}

/// Tells speech from other sounds.
pub const VOICE: &str = "voice.onnx";
pub const ENGLISH: &str = "english.tzf";
/// Writes Hindi in Hindi script, and most English words among it in English.
pub const HINDI: &str = "hindi.tzf";
/// Tells which language is spoken.
pub const LANGUAGE: &str = "language.bin";

/// Parakeet: another English model, more accurate on Indian English but
/// slower to show words while speaking.
const PARAKEET: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet_tdt_transducer_110m-en-36000-int8.tar.bz2";
const PARAKEET_SHA256: &str = "f628312e9fdf8686374cb01a69425c41732529d540860311f16f37cbc32cfe9b";
const PARAKEET_BYTES: usize = 108_035_095;
pub const ENCODER: &str = "encoder.int8.onnx";
pub const DECODER: &str = "decoder.int8.onnx";
pub const JOINER: &str = "joiner.int8.onnx";
pub const TOKENS: &str = "tokens.txt";
const PARAKEET_FILES: [&str; 4] = [ENCODER, DECODER, JOINER, TOKENS];

const DOWNLOADS: [Download; 4] = [
    Download {
        name: VOICE,
        file: "silero_vad.onnx.gz",
        sha256: "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13",
        bytes: 1_936_861,
    },
    Download {
        name: ENGLISH,
        file: "en-ru-uk.tzf.gz",
        sha256: "5215d4e6c90b9c119f1267862d83833ba5b6ea9c28c5df4ebefe4265e26f2f53",
        bytes: 33_400_935,
    },
    Download {
        name: HINDI,
        file: "hi-mr-ur.tzf.gz",
        sha256: "e3e961db0dfb0fc7508b70015280a1e7aae97d5a458840ca08b7d475e59a94ed",
        bytes: 31_845_582,
    },
    Download {
        name: LANGUAGE,
        file: "tinylid.bin.gz",
        sha256: "40237963d6012b31ac8a62a3efe887f0a1a1a07ed6dd99bf0b3e48b739029876",
        bytes: 3_877_996,
    },
];

fn needed(language: Language, model: SpeechModel) -> Vec<&'static Download> {
    let [voice, english, hindi, language_detector] = &DOWNLOADS;
    let mut needed = vec![voice];
    if model == SpeechModel::Tinyasr {
        needed.push(english);
    }
    if language == Language::Hinglish {
        needed.extend([hindi, language_detector]);
    }
    needed
}

fn has_parakeet(dir: &Path) -> bool {
    PARAKEET_FILES.iter().all(|f| dir.join(f).is_file())
}

pub fn is_installed(dir: &Path, language: Language, model: SpeechModel) -> bool {
    let files = needed(language, model)
        .into_iter()
        .all(|d| dir.join(d.name).is_file());
    files && (model != SpeechModel::Parakeet || has_parakeet(dir))
}

/// Downloads whatever is missing. `progress` receives 0..=100.
pub fn install(
    dir: &Path,
    language: Language,
    model: SpeechModel,
    mut progress: impl FnMut(u8),
) -> Result<()> {
    fs::create_dir_all(dir)?;
    let missing = needed(language, model).into_iter();
    let missing: Vec<_> = missing.filter(|d| !dir.join(d.name).is_file()).collect();
    let parakeet = model == SpeechModel::Parakeet && !has_parakeet(dir);
    let total: usize =
        missing.iter().map(|d| d.bytes).sum::<usize>() + if parakeet { PARAKEET_BYTES } else { 0 };
    let mut done = 0;
    for download in missing {
        let packed = fetch(download, |bytes| {
            progress(((done + bytes) * 100 / total).min(100) as u8)
        })?;
        done += download.bytes;
        // Through a temporary name, so that half a file never looks installed.
        let part = dir.join("model.part");
        let mut file = fs::File::create(&part)?;
        std::io::copy(&mut GzDecoder::new(&packed[..]), &mut file)?;
        file.flush()?;
        fs::rename(&part, dir.join(download.name))?;
    }
    if parakeet {
        let packed = get(PARAKEET, PARAKEET_SHA256, PARAKEET_BYTES, |bytes| {
            progress(((done + bytes) * 100 / total).min(100) as u8)
        })?;
        unpack(&packed, dir)?;
        ensure!(has_parakeet(dir), "the speech model download is incomplete");
    }
    Ok(())
}

/// Takes the model's files out of the archive, whatever folder they are in.
fn unpack(packed: &[u8], dir: &Path) -> Result<()> {
    let mut archive = tar::Archive::new(bzip2::read::BzDecoder::new(packed));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if PARAKEET_FILES.contains(&name) {
            let part = dir.join("model.part");
            std::io::copy(&mut entry, &mut fs::File::create(&part)?)?;
            fs::rename(&part, dir.join(name))?;
        }
    }
    Ok(())
}

fn fetch(download: &Download, progress: impl FnMut(usize)) -> Result<Vec<u8>> {
    let url = format!("{SOURCE}/{}", download.file);
    get(&url, download.sha256, download.bytes, progress)
}

fn get(url: &str, sha256: &str, bytes: usize, mut progress: impl FnMut(usize)) -> Result<Vec<u8>> {
    let mut response = ureq::get(url)
        .call()
        .context("could not download the speech model")?;
    let mut reader = response.body_mut().as_reader();
    let mut packed = Vec::with_capacity(bytes);
    let mut buf = vec![0; 64 * 1024];
    loop {
        let n = reader
            .read(&mut buf)
            .context("the download stopped early")?;
        if n == 0 {
            break;
        }
        packed.extend_from_slice(&buf[..n]);
        progress(packed.len());
    }
    let actual = Sha256::digest(&packed);
    let actual: String = actual.iter().map(|b| format!("{b:02x}")).collect();
    ensure!(actual == sha256, "the downloaded speech model is damaged");
    Ok(packed)
}
