//! Downloads the speech models and checks they are intact: English on first
//! launch, Hindi when Hinglish is chosen.

use crate::settings::Language;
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

fn needed(language: Language) -> &'static [Download] {
    match language {
        Language::English => &DOWNLOADS[..2],
        Language::Hinglish => &DOWNLOADS,
    }
}

pub fn is_installed(dir: &Path, language: Language) -> bool {
    needed(language).iter().all(|d| dir.join(d.name).is_file())
}

/// Downloads whatever is missing. `progress` receives 0..=100.
pub fn install(dir: &Path, language: Language, mut progress: impl FnMut(u8)) -> Result<()> {
    fs::create_dir_all(dir)?;
    let missing = needed(language).iter();
    let missing: Vec<_> = missing.filter(|d| !dir.join(d.name).is_file()).collect();
    let total: usize = missing.iter().map(|d| d.bytes).sum();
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
    Ok(())
}

fn fetch(download: &Download, mut progress: impl FnMut(usize)) -> Result<Vec<u8>> {
    let mut response = ureq::get(format!("{SOURCE}/{}", download.file))
        .call()
        .context("could not download the speech model")?;
    let mut reader = response.body_mut().as_reader();
    let mut packed = Vec::with_capacity(download.bytes);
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
    ensure!(
        actual == download.sha256,
        "the downloaded speech model is damaged"
    );
    Ok(packed)
}
