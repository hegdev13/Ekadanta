//! Microphone capture. Audio is only ever held in memory.

use crate::transcribe::Audio;
use anyhow::{bail, Context, Result};
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    FromSample, Sample, SampleFormat, SizedSample, Stream, SupportedStreamConfig,
};
use std::sync::{Arc, Mutex};

pub struct Recording {
    stream: Stream,
    samples: Arc<Mutex<Vec<f32>>>,
    sample_rate: i32,
}

impl Recording {
    pub fn from_microphone() -> Result<Self> {
        let device = cpal::default_host()
            .default_input_device()
            .context("no microphone found")?;
        let config = device.default_input_config()?;
        let sample_rate = config.sample_rate() as i32;
        let samples = Arc::new(Mutex::new(Vec::new()));
        let stream = match config.sample_format() {
            SampleFormat::F32 => open::<f32>(&device, config, samples.clone()),
            SampleFormat::I16 => open::<i16>(&device, config, samples.clone()),
            SampleFormat::I32 => open::<i32>(&device, config, samples.clone()),
            other => bail!("unsupported microphone format {other}"),
        }?;
        stream.play()?;
        Ok(Self {
            stream,
            samples,
            sample_rate,
        })
    }

    /// Loudness of the last moment of audio, from 0 to 1.
    pub fn level(&self) -> f32 {
        let samples = self.samples.lock().unwrap();
        let recent = &samples[samples.len().saturating_sub(self.sample_rate as usize / 15)..];
        loudness(recent)
    }

    pub fn stop(self) -> Audio {
        drop(self.stream);
        let samples = std::mem::take(&mut *self.samples.lock().unwrap());
        Audio {
            samples,
            sample_rate: self.sample_rate,
        }
    }
}

fn open<T>(
    device: &cpal::Device,
    config: SupportedStreamConfig,
    samples: Arc<Mutex<Vec<f32>>>,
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
        |e| eprintln!("microphone: {e}"),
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
