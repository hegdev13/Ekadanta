//! Speech to text. One worker thread owns the model, loads it on first use and
//! drops it after a few idle minutes to give the memory back.

use crate::model;
use anyhow::{anyhow, Context, Result};
use sherpa_onnx::{
    LinearResampler, OfflineRecognizer, OfflineRecognizerConfig, SileroVadModelConfig,
    VadModelConfig, VoiceActivityDetector,
};
use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender},
    time::Duration,
};

pub const SAMPLE_RATE: i32 = 16_000;
const UNLOAD_AFTER: Duration = Duration::from_secs(5 * 60);
/// Clips longer than this are split at pauses; the model is built for short clips.
const MAX_CLIP_SECONDS: usize = 15;
/// Audio kept on each side of detected speech; the detector reacts slightly late.
const PADDING: usize = SAMPLE_RATE as usize / 5;

pub struct Audio {
    pub samples: Vec<f32>,
    pub sample_rate: i32,
}

impl Audio {
    /// Length and average loudness of each second, for the log.
    pub fn describe(&self) -> String {
        let levels: Vec<String> = self
            .samples
            .chunks(self.sample_rate as usize)
            .map(|second| {
                let power = second.iter().map(|s| s * s).sum::<f32>() / second.len() as f32;
                format!("{:.0}", 10.0 * power.log10())
            })
            .collect();
        format!(
            "{:.1}s at {} Hz, dB per second [{}]",
            self.samples.len() as f32 / self.sample_rate as f32,
            self.sample_rate,
            levels.join(" ")
        )
    }

    /// True when there is no sound at all, not even noise. That means the
    /// system is withholding the microphone, not that the room is quiet.
    pub fn is_blocked(&self) -> bool {
        self.samples.iter().all(|s| *s == 0.0)
    }
}

enum Job {
    Preload,
    Transcribe(Audio, Sender<Result<String>>),
}

#[derive(Clone)]
pub struct Transcriber(Sender<Job>);

impl Transcriber {
    pub fn new(model_dir: PathBuf) -> Self {
        let (tx, rx) = channel();
        std::thread::spawn(move || worker(model_dir, rx));
        Self(tx)
    }

    /// Starts loading the model so it is ready by the time the user stops talking.
    pub fn preload(&self) {
        let _ = self.0.send(Job::Preload);
    }

    /// Blocks until the text is ready. Returns an empty string if nobody spoke.
    pub fn transcribe(&self, audio: Audio) -> Result<String> {
        let (tx, rx) = channel();
        self.0.send(Job::Transcribe(audio, tx))?;
        rx.recv()?
    }
}

fn worker(model_dir: PathBuf, jobs: Receiver<Job>) {
    let mut engine: Option<Engine> = None;
    loop {
        let job = match jobs.recv_timeout(UNLOAD_AFTER) {
            Ok(job) => job,
            Err(RecvTimeoutError::Timeout) => {
                engine = None;
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let loaded = match engine.take() {
            Some(e) => Ok(e),
            None => Engine::load(&model_dir),
        };
        match (job, loaded) {
            (Job::Preload, loaded) => engine = loaded.ok(),
            (Job::Transcribe(audio, reply), Ok(e)) => {
                let _ = reply.send(e.transcribe(audio));
                engine = Some(e);
            }
            (Job::Transcribe(_, reply), Err(e)) => {
                let _ = reply.send(Err(e));
            }
        }
    }
}

struct Engine {
    recognizer: OfflineRecognizer,
    vad: VoiceActivityDetector,
}

impl Engine {
    fn load(dir: &Path) -> Result<Self> {
        let path = |f: &str| Some(dir.join(f).to_string_lossy().into_owned());
        let mut config = OfflineRecognizerConfig::default();
        config.model_config.moonshine.encoder = path(model::ENCODER);
        config.model_config.moonshine.merged_decoder = path(model::DECODER);
        config.model_config.tokens = path(model::TOKENS);
        config.model_config.num_threads = 4;
        let vad = VadModelConfig {
            silero_vad: SileroVadModelConfig {
                model: path(model::VAD),
                threshold: 0.5,
                min_silence_duration: 0.4,
                min_speech_duration: 0.2,
                max_speech_duration: MAX_CLIP_SECONDS as f32,
                window_size: 512,
            },
            sample_rate: SAMPLE_RATE,
            num_threads: 1,
            ..Default::default()
        };
        Ok(Self {
            recognizer: OfflineRecognizer::create(&config)
                .context("could not load the speech model")?,
            vad: VoiceActivityDetector::create(&vad, 60.0)
                .context("could not load the voice detector")?,
        })
    }

    fn transcribe(&self, audio: Audio) -> Result<String> {
        let samples = to_16k(audio)?;
        let speech = self.find_speech(&samples);
        // Short clips go in whole, so nothing at the edges can be lost.
        if speech.is_empty() {
            return Ok(String::new());
        }
        if samples.len() <= MAX_CLIP_SECONDS * SAMPLE_RATE as usize {
            return self.recognize(&samples);
        }
        let parts: Vec<String> = speech
            .iter()
            .map(|range| self.recognize(&samples[range.clone()]))
            .collect::<Result<_>>()?;
        Ok(parts.join(" ").trim().to_string())
    }

    fn find_speech(&self, samples: &[f32]) -> Vec<Range<usize>> {
        let mut speech = Vec::new();
        let mut drain = || {
            while let Some(segment) = self.vad.front() {
                let start = segment.start() as usize;
                let end = start + segment.samples().len();
                speech.push(start.saturating_sub(PADDING)..(end + PADDING).min(samples.len()));
                self.vad.pop();
            }
        };
        self.vad.reset();
        for window in samples.chunks(512) {
            self.vad.accept_waveform(window);
            drain();
        }
        self.vad.flush();
        drain();
        speech
    }

    fn recognize(&self, samples: &[f32]) -> Result<String> {
        let stream = self.recognizer.create_stream();
        stream.accept_waveform(SAMPLE_RATE, samples);
        self.recognizer.decode(&stream);
        let result = stream
            .get_result()
            .ok_or_else(|| anyhow!("the speech model returned nothing"))?;
        Ok(result.text.trim().to_string())
    }
}

fn to_16k(audio: Audio) -> Result<Vec<f32>> {
    if audio.sample_rate == SAMPLE_RATE {
        return Ok(audio.samples);
    }
    let resampler = LinearResampler::create(audio.sample_rate, SAMPLE_RATE)
        .context("unsupported microphone sample rate")?;
    Ok(resampler.resample(&audio.samples, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{process::Command, time::Instant};

    /// Speaks `text` with the system voice and returns the audio.
    fn speak(name: &str, rate: u32, text: &str) -> Audio {
        let path = std::env::temp_dir().join(format!("ekadanta-{}-{name}.wav", std::process::id()));
        let file = path.to_str().unwrap();
        #[cfg(target_os = "macos")]
        let status = Command::new("say")
            .args([
                "-v",
                "Samantha",
                "-o",
                file,
                &format!("--data-format=LEI16@{rate}"),
                text,
            ])
            .status();
        #[cfg(windows)]
        let status = Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!(
                    "Add-Type -AssemblyName System.Speech; \
                 $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; \
                 $f = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo({rate}, \
                     [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen, \
                     [System.Speech.AudioFormat.AudioChannel]::Mono); \
                 $s.SetOutputToWaveFile('{file}', $f); $s.Speak('{text}'); $s.Dispose()"
                ),
            ])
            .status();
        assert!(status.unwrap().success());
        let wave = sherpa_onnx::Wave::read(file).unwrap();
        std::fs::remove_file(path).unwrap();
        Audio {
            samples: wave.samples().to_vec(),
            sample_rate: wave.sample_rate(),
        }
    }

    // One test, so the model is downloaded and loaded only once.
    #[test]
    fn transcribes_generated_speech() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-model");
        model::install(&dir, |_| {}).unwrap();
        let start = Instant::now();
        let engine = Engine::load(&dir).unwrap();
        println!("load: {:?}", start.elapsed());

        let run = |audio: Audio| {
            let seconds = audio.samples.len() as f32 / audio.sample_rate as f32;
            let start = Instant::now();
            let text = engine.transcribe(audio).unwrap();
            println!("{seconds:.1}s of audio in {:?}: {text}", start.elapsed());
            text.to_lowercase()
        };

        let short = run(speak(
            "short",
            16_000,
            "The quarterly budget review is on Thursday. Please send the signed contract to the finance team.",
        ));
        for word in ["quarterly", "budget", "thursday", "contract", "finance"] {
            assert!(short.contains(word), "missing {word:?} in {short:?}");
        }

        let paragraph = "Today we need to decide the launch date, review the hiring plan, and agree \
                         on who will talk to the customers. The database migration finished last night. ";
        let long = run(speak("long", 16_000, &paragraph.repeat(4)));
        for word in ["launch", "hiring", "customers", "migration"] {
            assert_eq!(long.matches(word).count(), 4, "{word:?} in {long:?}");
        }

        // Real microphones rarely record at the model's own 16 kHz.
        for rate in [24_000, 44_100, 48_000] {
            let text = run(speak(
                "rate",
                rate,
                "Please send the contract to the finance team.",
            ));
            for word in ["send", "contract", "finance"] {
                assert!(
                    text.contains(word),
                    "missing {word:?} at {rate} Hz in {text:?}"
                );
            }
        }

        let silence = vec![0.0; 48_000 * 2];
        assert_eq!(
            run(Audio {
                samples: silence,
                sample_rate: 48_000
            }),
            ""
        );
    }
}
