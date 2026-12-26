//! Microphone and computer audio capture. Audio is only ever held in memory.

use crate::transcribe::Audio;
use anyhow::{bail, Context, Result};
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    Device, DeviceId, ErrorKind, FromSample, Sample, SampleFormat, SizedSample, Stream,
    SupportedStreamConfig,
};
use serde::Serialize;
use std::{
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use tauri::State;

#[derive(Clone, PartialEq, Debug)]
pub enum Source {
    /// The computer's default microphone.
    Microphone,
    /// The default microphone, or the built-in one if that is a Bluetooth
    /// headset: those take a second or more to wake up and lower the quality
    /// of whatever is playing.
    QuickMicrophone,
    /// One the user picked; the default if it isn't connected.
    Chosen(DeviceId),
    /// Everything the computer plays, such as the other side of a call.
    Computer,
}

impl Source {
    fn device(&self) -> Result<Device> {
        let host = cpal::default_host();
        let default = || host.default_input_device().context("no microphone found");
        match self {
            Source::Microphone => default(),
            Source::QuickMicrophone => {
                let device = default()?;
                let built_in = is_bluetooth(&device).then(built_in_microphone).flatten();
                Ok(built_in.unwrap_or(device))
            }
            Source::Chosen(id) => host.device_by_id(id).map_or_else(default, Ok),
            Source::Computer => host
                .default_output_device()
                .context("no speakers or headphones found"),
        }
    }

    /// Opening an output device as an input records what it plays.
    fn config(&self, device: &Device) -> Result<SupportedStreamConfig> {
        Ok(match self {
            Source::Computer => device.default_output_config()?,
            _ => device.default_input_config()?,
        })
    }
}

#[cfg(target_os = "macos")]
fn is_bluetooth(device: &Device) -> bool {
    device.id().is_ok_and(|id| is_bluetooth_id(id.id()))
}

/// macOS names Bluetooth microphones by address: "12-34-56-78-9A-BC:input".
#[cfg(target_os = "macos")]
fn is_bluetooth_id(id: &str) -> bool {
    id.strip_suffix(":input").is_some_and(|address| {
        let parts: Vec<&str> = address.split('-').collect();
        let is_byte = |p: &&str| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit());
        parts.len() == 6 && parts.iter().all(is_byte)
    })
}

#[cfg(target_os = "macos")]
fn built_in_microphone() -> Option<Device> {
    let host = cpal::default_host();
    let id = DeviceId::new(host.id(), "BuiltInMicrophoneDevice");
    host.device_by_id(&id)
}

#[cfg(windows)]
fn is_bluetooth(device: &Device) -> bool {
    connects_by(device, cpal::InterfaceType::Bluetooth)
}

#[cfg(windows)]
fn built_in_microphone() -> Option<Device> {
    let mut devices = cpal::default_host().input_devices().ok()?;
    devices.find(|d| connects_by(d, cpal::InterfaceType::BuiltIn))
}

#[cfg(windows)]
fn connects_by(device: &Device, interface: cpal::InterfaceType) -> bool {
    device
        .description()
        .is_ok_and(|d| d.interface_type() == interface)
}

/// The microphone picked in the window, or none for automatic. Remembered
/// between launches.
pub struct MicrophoneSetting {
    file: PathBuf,
    chosen: Mutex<Option<DeviceId>>,
}

impl MicrophoneSetting {
    pub fn load(file: PathBuf) -> Self {
        let chosen = fs::read_to_string(&file).ok().and_then(|s| s.parse().ok());
        Self {
            file,
            chosen: Mutex::new(chosen),
        }
    }

    /// The microphone to use, given which one automatic stands for.
    pub fn source(&self, automatic: Source) -> Source {
        let chosen = self.chosen.lock().unwrap().clone();
        chosen.map_or(automatic, Source::Chosen)
    }
}

#[derive(Serialize)]
pub struct Microphones {
    chosen: Option<String>,
    /// Identifier and name of each one connected.
    all: Vec<(String, String)>,
}

#[tauri::command(async)]
pub fn microphones(setting: State<MicrophoneSetting>) -> Microphones {
    let devices = cpal::default_host().input_devices();
    Microphones {
        chosen: setting
            .chosen
            .lock()
            .unwrap()
            .as_ref()
            .map(|id| id.to_string()),
        all: devices
            .into_iter()
            .flatten()
            .filter_map(|d| Some((d.id().ok()?.to_string(), d.to_string())))
            .collect(),
    }
}

/// An empty identifier means automatic.
#[tauri::command(async)]
pub fn set_microphone(setting: State<MicrophoneSetting>, id: String) -> Result<(), String> {
    *setting.chosen.lock().unwrap() = id.parse().ok();
    fs::write(&setting.file, id).map_err(|e| e.to_string())
}

pub struct Recording {
    source: Source,
    device: Option<DeviceId>,
    stream: Stream,
    samples: Arc<Mutex<Vec<f32>>>,
    sample_rate: i32,
    failed: Arc<AtomicBool>,
}

impl Recording {
    pub fn start(source: Source) -> Result<Self> {
        let device = source.device()?;
        let config = source.config(&device)?;
        let sample_rate = config.sample_rate() as i32;
        let samples = Arc::new(Mutex::new(Vec::new()));
        let failed = Arc::new(AtomicBool::new(false));
        let (s, f) = (samples.clone(), failed.clone());
        let stream = match config.sample_format() {
            SampleFormat::F32 => open::<f32>(&device, config, s, f),
            SampleFormat::I16 => open::<i16>(&device, config, s, f),
            SampleFormat::I32 => open::<i32>(&device, config, s, f),
            other => bail!("unsupported audio format {other}"),
        }?;
        stream.play()?;
        Ok(Self {
            source,
            device: device.id().ok(),
            stream,
            samples,
            sample_rate,
            failed,
        })
    }

    /// True once the device failed, the user switched to another one, or its
    /// sample rate changed, as Bluetooth headsets do when their microphone
    /// starts. Speech labelled with the wrong rate is not recognised.
    pub fn is_stale(&self) -> bool {
        let Ok(device) = self.source.device() else {
            return true;
        };
        let rate = self.source.config(&device).map(|c| c.sample_rate() as i32);
        self.failed.load(Ordering::Relaxed)
            || device.id().ok() != self.device
            || rate.is_ok_and(|rate| rate != self.sample_rate)
    }

    /// Returns what was recorded since the last call, and keeps recording.
    pub fn take(&self) -> Audio {
        Audio {
            samples: std::mem::take(&mut *self.samples.lock().unwrap()),
            sample_rate: self.sample_rate,
        }
    }

    /// Stops recording; what came in before stays available.
    pub fn stop(&self) {
        let _ = self.stream.pause();
    }
}

fn open<T>(
    device: &Device,
    config: SupportedStreamConfig,
    samples: Arc<Mutex<Vec<f32>>>,
    failed: Arc<AtomicBool>,
) -> Result<Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = config.channels() as usize;
    Ok(device.build_input_stream(
        config.into(),
        move |data: &[T], _: &_| {
            samples.lock().unwrap().extend(mono(data, channels));
        },
        move |e| {
            eprintln!("audio: {e}");
            // These two are hiccups; the stream carries on.
            if !matches!(e.kind(), ErrorKind::Xrun | ErrorKind::RealtimeDenied) {
                failed.store(true, Ordering::Relaxed);
            }
        },
        None,
    )?)
}

/// Maps -55 dB..-15 dB, roughly a quiet room to clear speech, onto 0..1.
pub fn loudness(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let power = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
    ((10.0 * power.log10() + 55.0) / 40.0).clamp(0.0, 1.0)
}

fn mono<T: Sample>(data: &[T], channels: usize) -> impl Iterator<Item = f32> + '_
where
    f32: FromSample<T>,
{
    data.chunks(channels)
        .map(move |frame| frame.iter().map(|s| f32::from_sample(*s)).sum::<f32>() / channels as f32)
}

#[cfg(test)]
mod tests {
    #[test]
    fn loudness_runs_from_silence_to_speech() {
        assert_eq!(super::loudness(&[]), 0.0);
        assert_eq!(super::loudness(&[0.0; 100]), 0.0);
        assert!((super::loudness(&[0.0178; 100]) - 0.5).abs() < 0.01); // -35 dB
        assert_eq!(super::loudness(&[0.5; 100]), 1.0);
    }

    #[test]
    fn mixes_channels_to_mono() {
        let stereo = [1.0f32, 0.0, -0.5, -0.5];
        assert_eq!(super::mono(&stereo, 2).collect::<Vec<_>>(), [0.5, -0.5]);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn recognises_bluetooth_microphones() {
        assert!(super::is_bluetooth_id("12-34-56-78-9A-BC:input"));
        for other in [
            "BuiltInMicrophoneDevice",
            "12-34-56-78-9A-BC:output",
            "AppleUSBAudioEngine:Maker:Mic-1-2-3-4-5:1:input",
        ] {
            assert!(!super::is_bluetooth_id(other), "{other}");
        }
    }

    #[test]
    fn remembers_the_microphone() {
        use super::{MicrophoneSetting, Source};
        let file = std::env::temp_dir().join(format!("ekadanta-mic-{}", std::process::id()));
        let load = || MicrophoneSetting::load(file.clone()).source(Source::QuickMicrophone);
        assert_eq!(load(), Source::QuickMicrophone, "the default");
        let id = super::DeviceId::new(cpal::default_host().id(), "a: microphone");
        std::fs::write(&file, id.to_string()).unwrap();
        assert_eq!(load(), Source::Chosen(id));
        std::fs::write(&file, "").unwrap();
        assert_eq!(load(), Source::QuickMicrophone);
        std::fs::remove_file(&file).unwrap();
    }
}
