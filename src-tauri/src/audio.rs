//! Microphone and computer audio capture. Audio is only ever held in memory.

use crate::transcribe::Audio;
use anyhow::{bail, Context, Result};
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    Device, DeviceId, ErrorKind, FromSample, Sample, SampleFormat, SizedSample, Stream,
    SupportedStreamConfig,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

#[derive(Clone, Copy)]
pub enum Source {
    Microphone,
    /// Everything the computer plays, such as the other side of a call.
    Computer,
}

impl Source {
    fn device(self) -> Result<Device> {
        let host = cpal::default_host();
        match self {
            Source::Microphone => host.default_input_device().context("no microphone found"),
            Source::Computer => host
                .default_output_device()
                .context("no speakers or headphones found"),
        }
    }

    /// Opening an output device as an input records what it plays.
    fn config(self, device: &Device) -> Result<SupportedStreamConfig> {
        Ok(match self {
            Source::Microphone => device.default_input_config()?,
            Source::Computer => device.default_output_config()?,
        })
    }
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

    /// True while sound is arriving. Bluetooth microphones send pure silence
    /// for a second or more while they connect.
    pub fn is_live(&self) -> bool {
        self.recent(&self.samples.lock().unwrap())
            .iter()
            .any(|s| *s != 0.0)
    }

    fn recent<'a>(&self, samples: &'a [f32]) -> &'a [f32] {
        &samples[samples.len().saturating_sub(self.sample_rate as usize / 15)..]
    }

    /// Returns what was recorded since the last call, and keeps recording.
    pub fn take(&self) -> Audio {
        Audio {
            samples: std::mem::take(&mut *self.samples.lock().unwrap()),
            sample_rate: self.sample_rate,
        }
    }

    /// Loudness of the last moment of audio, from 0 to 1.
    pub fn level(&self) -> f32 {
        loudness(self.recent(&self.samples.lock().unwrap()))
    }

    pub fn stop(self) -> Audio {
        let _ = self.stream.pause();
        self.take()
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
fn loudness(samples: &[f32]) -> f32 {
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
}
