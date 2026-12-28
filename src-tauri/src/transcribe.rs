//! Speech to text. One worker thread owns the model, loads it on first use and
//! drops it after a few idle minutes to give the memory back.

use crate::{model, settings::Language};
use anyhow::{anyhow, Context, Result};
use sherpa_onnx::{
    LinearResampler, OfflineRecognizer, OfflineRecognizerConfig, SileroVadModelConfig,
    VadModelConfig, VoiceActivityDetector,
};
use std::{
    collections::HashMap,
    ffi::{c_int, c_void},
    ops::Range,
    path::{Path, PathBuf},
    sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError},
    time::{Duration, Instant},
};
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
    WhisperSysContext, WhisperSysState, WhisperTokenData, WhisperTokenId,
};

pub const SAMPLE_RATE: i32 = 16_000;
const UNLOAD_AFTER: Duration = Duration::from_secs(5 * 60);
/// Clips longer than this are split at pauses; the model is built for short clips.
const MAX_CLIP_SECONDS: usize = 15;
const MAX_CLIP: usize = MAX_CLIP_SECONDS * SAMPLE_RATE as usize;
/// Shortest and longest wait between two readings of a dictation in progress.
const MIN_REST: Duration = Duration::from_millis(250);
const MAX_REST: Duration = Duration::from_millis(600);
/// Audio kept on each side of detected speech; the detector reacts slightly late.
const PADDING: usize = SAMPLE_RATE as usize / 5;
/// In a meeting, speech with pauses up to this long is read as one clip, up to
/// a longest length. The model makes far more mistakes in short fragments.
const MEETING_PAUSE: usize = 2 * SAMPLE_RATE as usize;
const MEETING_CLIP: usize = 25 * SAMPLE_RATE as usize;
/// How much more speech is worth reading a clip again before it is complete.
const MEETING_DRAFT: usize = 8 * SAMPLE_RATE as usize;
/// How sure the English model is of its words, on average, when it hears
/// English: about -0.13. On Hinglish it is about -0.5, even if half is English.
const SURE: f32 = -0.25;
/// The least one letter group counts for in that. A technical word it was led to
/// is a few very unsure ones, while Hinglish is unsure all the way.
const UNSURE: f32 = -1.0;

/// Technical words that would otherwise come out as more common ones, such as
/// "run" for "RAM". Letters and spaces only: the English model can't spell the
/// rest, and one such word makes it ignore the whole list.
const WORDS: &str = include_str!("words.txt");
/// How strongly the English model favours them. With much more it hears them in
/// ordinary speech, and drops the ends of sentences.
const ENGLISH_FAVOUR: f32 = 2.0;
/// The same for Hinglish: to begin one of the words, and to go on with it.
const HINGLISH_FAVOUR: (f32, f32) = (2.5, 4.0);

/// Samples the voice detector looks at in one go.
const WINDOW: usize = 512;

pub struct Audio {
    pub samples: Vec<f32>,
    pub sample_rate: i32,
}

impl Audio {
    /// True when there is no sound at all, not even noise. That means the
    /// system is withholding the microphone, not that the room is quiet.
    pub fn is_blocked(&self) -> bool {
        self.samples.iter().all(|s| *s == 0.0)
    }
}

/// Turns audio into 16 kHz, piece by piece. The rate may change along the way,
/// as it does when the user switches to another device.
#[derive(Default)]
struct Converter(Option<LinearResampler>);

impl Converter {
    fn convert(&mut self, audio: Audio) -> Result<Vec<f32>> {
        if audio.sample_rate == SAMPLE_RATE {
            return Ok(audio.samples);
        }
        let resampler = match self.0.take() {
            Some(r) if r.input_sample_rate() == audio.sample_rate => r,
            _ => LinearResampler::create(audio.sample_rate, SAMPLE_RATE)
                .context("unsupported sample rate")?,
        };
        let samples = resampler.resample(&audio.samples, false);
        self.0 = Some(resampler);
        Ok(samples)
    }
}

/// Text for one stretch of the 16 kHz audio that was sent.
struct Piece {
    range: Range<usize>,
    text: String,
}

type Reply = Result<Vec<Piece>>;

enum Job {
    Language(Language),
    Preload,
    /// Let go of the model for good, then reply.
    Close(Sender<()>),
    Transcribe {
        samples: Vec<f32>,
        /// Read it in one go, however long. Otherwise long audio is split.
        whole: bool,
        reply: Sender<Reply>,
    },
}

#[derive(Clone)]
pub struct Transcriber(Sender<Job>);

impl Transcriber {
    pub fn new(model_dir: PathBuf) -> Self {
        let (tx, rx) = channel();
        std::thread::spawn(move || worker(model_dir, rx));
        Self(tx)
    }

    /// Takes effect with the next job. The language must be installed.
    pub fn set_language(&self, language: Language) {
        let _ = self.0.send(Job::Language(language));
    }

    /// Starts loading the model so it is ready by the time the user stops talking.
    pub fn preload(&self) {
        let _ = self.0.send(Job::Preload);
    }

    /// Reads one clip of speech, and blocks until the text is ready.
    pub fn transcribe(&self, audio: Audio) -> Result<String> {
        let samples = Converter::default().convert(audio)?;
        Ok(join("", &self.send(samples, true).recv()??))
    }

    /// Waits for the model to finish and go away. Quitting in the middle of its
    /// work crashes.
    pub fn close(&self) {
        let (tx, rx) = channel();
        if self.0.send(Job::Close(tx)).is_ok() {
            let _ = rx.recv();
        }
    }

    fn send(&self, samples: Vec<f32>, whole: bool) -> Receiver<Reply> {
        let (reply, rx) = channel();
        // If the worker is gone, `rx` reports it.
        let _ = self.0.send(Job::Transcribe {
            samples,
            whole,
            reply,
        });
        rx
    }
}

fn join(before: &str, pieces: &[Piece]) -> String {
    let texts = pieces.iter().map(|p| p.text.as_str());
    let all: Vec<&str> = [before]
        .into_iter()
        .chain(texts)
        .filter(|t| !t.is_empty())
        .collect();
    all.join(" ")
}

/// A dictation in progress. The latest words are read again and again as more
/// arrive, so they can still change; once there is too much to reread, the
/// part before the last pause is settled and its sound dropped.
pub struct Live {
    transcriber: Transcriber,
    converter: Converter,
    settled: String,
    /// Sound after the settled part, and the latest reading of it.
    pending: Vec<f32>,
    latest: String,
    /// What the last two readings agree on, so it is unlikely to change.
    steady: String,
    /// A reading in progress: its reply, how much it covers, when it began.
    reading: Option<(Receiver<Reply>, usize, Instant)>,
    read: usize,
    next: Instant,
}

impl Live {
    pub fn new(transcriber: Transcriber) -> Self {
        transcriber.preload();
        Self {
            transcriber,
            converter: Converter::default(),
            settled: String::new(),
            pending: Vec::new(),
            latest: String::new(),
            steady: String::new(),
            reading: None,
            read: 0,
            next: Instant::now(),
        }
    }

    pub fn push(&mut self, audio: Audio) -> Result<()> {
        self.pending.extend(self.converter.convert(audio)?);
        Ok(())
    }

    /// The words so far. Never waits for the model.
    pub fn text(&mut self) -> String {
        if let Some((reply, length, began)) = &self.reading {
            let (length, took) = (*length, began.elapsed());
            match reply.try_recv() {
                Err(TryRecvError::Empty) => {}
                reply => {
                    if let Ok(Ok(pieces)) = reply {
                        self.accept(pieces, length);
                    }
                    self.reading = None;
                    // Rest longer than the work took, to go easy on the battery.
                    // The first reading can include loading the model.
                    self.next = Instant::now() + (took * 3).clamp(MIN_REST, MAX_REST);
                }
            }
        }
        if self.reading.is_none()
            && Instant::now() >= self.next
            && self.pending.len() > self.read + SAMPLE_RATE as usize / 4
        {
            self.read = self.pending.len();
            let reply = self.transcriber.send(self.pending.clone(), false);
            self.reading = Some((reply, self.read, Instant::now()));
        }
        self.words()
    }

    /// The part of `text` that is unlikely to change.
    pub fn steady(&self) -> &str {
        &self.steady
    }

    fn words(&self) -> String {
        format!("{} {}", self.settled, self.latest)
            .trim()
            .to_string()
    }

    /// Takes in a reading of the first `length` pending samples.
    fn accept(&mut self, mut pieces: Vec<Piece>, length: usize) {
        let before = self.words();
        let mut done = 0;
        if length > MAX_CLIP {
            let quiet_since = pieces.last().map_or(0, |p| p.range.end);
            if length - quiet_since > 2 * SAMPLE_RATE as usize {
                // Nobody has spoken for a while, so nothing here will change.
                self.settled = join(&self.settled, &pieces);
                pieces.clear();
                done = length - SAMPLE_RATE as usize;
            } else if let Some(last) = pieces.pop() {
                self.settled = join(&self.settled, &pieces);
                done = last.range.start;
                pieces = vec![last];
            }
        }
        self.pending.drain(..done);
        self.read -= done;
        self.latest = join("", &pieces);
        let now = self.words();
        let same = before.split(' ').zip(now.split(' '));
        let same = same.take_while(|(a, b)| a == b).map(|(a, _)| a);
        self.steady = same.collect::<Vec<_>>().join(" ");
    }

    /// Blocks until everything is transcribed.
    pub fn finish(self) -> Result<String> {
        let pieces = self.transcriber.send(self.pending, false).recv()??;
        Ok(join(&self.settled, &pieces))
    }
}

fn worker(model_dir: PathBuf, jobs: Receiver<Job>) {
    let mut language = Language::English;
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
        match job {
            Job::Close(reply) => {
                drop(engine);
                let _ = reply.send(());
                return;
            }
            Job::Language(new) => {
                // English alone needs far less memory.
                if new != language {
                    (language, engine) = (new, None);
                }
                continue;
            }
            _ => {}
        }
        let loaded = match engine.take() {
            Some(e) => Ok(e),
            None => Engine::load(&model_dir, language),
        };
        match (job, loaded) {
            (Job::Close(_) | Job::Language(_), _) => unreachable!("handled above"),
            (Job::Preload, loaded) => engine = loaded.ok(),
            (
                Job::Transcribe {
                    samples,
                    whole,
                    reply,
                },
                Ok(mut e),
            ) => {
                let _ = reply.send(match whole {
                    true => e.read(&samples, 0..samples.len()).map(|piece| vec![piece]),
                    false => e.transcribe(&samples),
                });
                engine = Some(e);
            }
            (Job::Transcribe { reply, .. }, Err(e)) => {
                let _ = reply.send(Err(e));
            }
        }
    }
}

fn voice_detector(model_dir: &Path, max_seconds: usize) -> Result<VoiceActivityDetector> {
    let model = model_dir.join(model::VAD).to_string_lossy().into_owned();
    let config = VadModelConfig {
        silero_vad: SileroVadModelConfig {
            model: Some(model),
            threshold: 0.5,
            min_silence_duration: 0.4,
            min_speech_duration: 0.2,
            max_speech_duration: max_seconds as f32,
            window_size: WINDOW as i32,
        },
        sample_rate: SAMPLE_RATE,
        num_threads: 1,
        ..Default::default()
    };
    VoiceActivityDetector::create(&config, 60.0).context("could not load the voice detector")
}

/// Speech found in a live recording: one or more stretches with short pauses.
pub struct Clip {
    /// Where the audio begins, and each stretch of speech, in samples from the
    /// start of the recording.
    from: usize,
    speech: Vec<Range<usize>>,
    samples: Vec<f32>,
    /// False if it will come again, with more speech at the end.
    pub complete: bool,
}

impl Clip {
    /// Where each stretch of speech is, in seconds from the start of the recording.
    pub fn speech(&self) -> Vec<Range<f32>> {
        let seconds = |samples| samples as f32 / SAMPLE_RATE as f32;
        let speech = self.speech.iter();
        speech.map(|s| seconds(s.start)..seconds(s.end)).collect()
    }

    /// The sound of some of the stretches.
    pub fn audio(&self, stretches: Range<usize>) -> Audio {
        let speech = &self.speech[stretches];
        let start = speech[0].start.saturating_sub(self.from + PADDING);
        let end = speech[speech.len() - 1].end + PADDING - self.from;
        Audio {
            samples: self.samples[start..end.min(self.samples.len())].to_vec(),
            sample_rate: SAMPLE_RATE,
        }
    }
}

/// Cuts a live recording into clips of speech, using little memory however
/// long it runs.
pub struct Splitter {
    vad: VoiceActivityDetector,
    converter: Converter,
    /// Recent 16 kHz audio, enough for the longest clip and its padding.
    recent: Vec<f32>,
    /// Total samples received, and how many of those the detector has seen.
    received: usize,
    checked: usize,
    /// The speech in the clip being collected, and where its last draft ended.
    speech: Vec<Range<usize>>,
    drafted: usize,
}

impl Splitter {
    pub fn new(model_dir: &Path) -> Result<Self> {
        Ok(Self {
            // One second short of the limit, which leaves room for padding.
            vad: voice_detector(model_dir, MAX_CLIP_SECONDS - 1)?,
            converter: Converter::default(),
            recent: Vec::new(),
            received: 0,
            checked: 0,
            speech: Vec::new(),
            drafted: 0,
        })
    }

    /// Adds audio whose last sample was recorded `now` seconds in.
    pub fn push(&mut self, audio: Audio, now: f32) -> Result<Vec<Clip>> {
        if audio.samples.is_empty() {
            return Ok(Vec::new());
        }
        // After a gap, put the audio where it belongs rather than right after
        // the last sound. The slack absorbs ordinary delivery delays.
        let seconds = audio.samples.len() as f32 / audio.sample_rate as f32;
        let mut clips = self.fill_silence(now - seconds - 0.25);
        let samples = self.converter.convert(audio)?;
        clips.extend(self.push_16k(&samples));
        Ok(clips)
    }

    /// Adds silence if less than `seconds` of audio has arrived. Windows sends
    /// nothing while the computer is quiet, which would shift later timestamps.
    pub fn fill_silence(&mut self, seconds: f32) -> Vec<Clip> {
        let expected = (seconds.max(0.0) * SAMPLE_RATE as f32) as usize;
        self.push_16k(&vec![0.0; expected.saturating_sub(self.received)])
    }

    pub fn finish(mut self) -> Vec<Clip> {
        self.vad.flush();
        let mut clips = self.clips();
        clips.extend(self.clip(true));
        clips
    }

    fn push_16k(&mut self, samples: &[f32]) -> Vec<Clip> {
        self.recent.extend_from_slice(samples);
        self.received += samples.len();
        let mut clips = Vec::new();
        while self.checked + WINDOW <= self.received {
            let from = self.checked - self.recent_start();
            self.vad.accept_waveform(&self.recent[from..from + WINDOW]);
            self.checked += WINDOW;
            clips.extend(self.clips());
        }
        let keep = (2 * MEETING_CLIP).min(self.recent.len());
        self.recent.drain(..self.recent.len() - keep);
        clips
    }

    fn recent_start(&self) -> usize {
        self.received - self.recent.len()
    }

    fn clips(&mut self) -> Vec<Clip> {
        let mut clips = Vec::new();
        while let Some(segment) = self.vad.front() {
            let start = segment.start() as usize;
            let end = start + segment.samples().len();
            self.vad.pop();
            if let Some(so_far) = self.collected() {
                if start > so_far.end + MEETING_PAUSE || end - so_far.start > MEETING_CLIP {
                    clips.extend(self.clip(true));
                }
            }
            self.speech.push(start..end);
        }
        if let Some(so_far) = self.collected() {
            let paused = !self.vad.detected() && self.checked > so_far.end + MEETING_PAUSE;
            if paused || self.checked - so_far.start > MEETING_CLIP {
                clips.extend(self.clip(true));
            } else if so_far.end - so_far.start.max(self.drafted) > MEETING_DRAFT {
                clips.extend(self.clip(false));
            }
        }
        clips
    }

    /// From the first to the last speech in the clip being collected.
    fn collected(&self) -> Option<Range<usize>> {
        Some(self.speech.first()?.start..self.speech.last()?.end)
    }

    /// The clip collected so far, if any. Once complete, the next one begins.
    fn clip(&mut self, complete: bool) -> Option<Clip> {
        let speech = self.collected()?;
        let offset = self.recent_start();
        let from = speech.start.saturating_sub(PADDING).max(offset);
        let end = (speech.end + PADDING).min(self.received);
        self.drafted = speech.end;
        Some(Clip {
            from,
            samples: self.recent[from - offset..end - offset].to_vec(),
            speech: match complete {
                true => std::mem::take(&mut self.speech),
                false => self.speech.clone(),
            },
            complete,
        })
    }
}

struct Engine {
    english: OfflineRecognizer,
    /// For speech the English model is unsure of, if the user chose Hinglish.
    hinglish: Option<Hinglish>,
    vad: VoiceActivityDetector,
}

impl Engine {
    fn load(dir: &Path, language: Language) -> Result<Self> {
        Ok(Self {
            english: load_english(dir)?,
            hinglish: match language {
                Language::English => None,
                Language::Hinglish => Some(Hinglish::load(dir)?),
            },
            vad: voice_detector(dir, MAX_CLIP_SECONDS)?,
        })
    }

    /// Returns nothing if nobody spoke.
    fn transcribe(&mut self, samples: &[f32]) -> Reply {
        let speech = self.find_speech(samples);
        // Short clips go in whole, so nothing at the edges can be lost.
        if !speech.is_empty() && samples.len() <= MAX_CLIP {
            return Ok(vec![self.read(samples, 0..samples.len())?]);
        }
        let read = |range| self.read(samples, range);
        group(speech).into_iter().map(read).collect()
    }

    fn read(&mut self, samples: &[f32], range: Range<usize>) -> Result<Piece> {
        let text = self.recognize(&samples[range.clone()])?;
        Ok(Piece { range, text })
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
        for window in samples.chunks(WINDOW) {
            self.vad.accept_waveform(window);
            drain();
        }
        self.vad.flush();
        drain();
        speech
    }

    fn recognize(&mut self, samples: &[f32]) -> Result<String> {
        let stream = self.english.create_stream();
        stream.accept_waveform(SAMPLE_RATE, samples);
        self.english.decode(&stream);
        let result = stream
            .get_result()
            .ok_or_else(|| anyhow!("the speech model returned nothing"))?;
        let sure = result.ys_log_probs.iter().map(|p| p.max(UNSURE));
        let is_english = sure.sum::<f32>() > SURE * result.ys_log_probs.len() as f32;
        match &mut self.hinglish {
            Some(hinglish) if !is_english => hinglish.read(samples),
            _ => Ok(result.text.trim().to_string()),
        }
    }
}

/// Without these the engine holds on to the most memory it ever needed, and
/// keeps the processor busy between steps. It only takes them from a file.
const ENGINE_SETTINGS: &str = "EnableCpuMemArena=0\n\
                               SessionConfig.session.intra_op.allow_spinning=0\n";

fn load_english(dir: &Path) -> Result<OfflineRecognizer> {
    let path = |f: &str| Some(dir.join(f).to_string_lossy().into_owned());
    let settings = dir.join("engine.config");
    // The engine ends the app if this file is missing.
    std::fs::write(&settings, ENGINE_SETTINGS).context("could not set up the speech model")?;
    let mut config = OfflineRecognizerConfig::default();
    config.model_config.provider = Some(format!("cpu:{}", settings.display()));
    config.model_config.transducer.encoder = path(model::ENCODER);
    config.model_config.transducer.decoder = path(model::DECODER);
    config.model_config.transducer.joiner = path(model::JOINER);
    config.model_config.model_type = Some("nemo_transducer".into());
    config.model_config.tokens = path(model::TOKENS);
    config.model_config.num_threads = 4;
    // It only favours words while it weighs several readings of the sound.
    config.decoding_method = Some("modified_beam_search".into());
    config.max_active_paths = 4;
    config.hotwords_score = ENGLISH_FAVOUR;
    config.hotwords_file = path("words.txt");
    config.model_config.modeling_unit = Some("bpe".into());
    config.model_config.bpe_vocab = path("words.vocab");
    // How to spell them: the model's own letter groups, most common first.
    let groups = std::fs::read_to_string(dir.join(model::TOKENS))?;
    let groups = groups.lines().filter_map(|line| line.split_once(' '));
    let groups: String = groups.map(|(g, i)| format!("{g}\t-{i}\n")).collect();
    std::fs::write(dir.join("words.vocab"), groups)?;
    std::fs::write(dir.join("words.txt"), WORDS)?;
    OfflineRecognizer::create(&config).context("could not load the speech model")
}

struct Hinglish {
    state: WhisperState,
    /// `WORDS`, as this model spells them.
    words: Vec<Vec<WhisperTokenId>>,
}

impl Hinglish {
    fn load(dir: &Path) -> Result<Self> {
        // Sends whisper.cpp's messages nowhere; it prints dozens.
        whisper_rs::install_logging_hooks();
        let mut params = WhisperContextParameters::default();
        params.flash_attn(true);
        let context = WhisperContext::new_with_params(dir.join(model::HINGLISH), params)
            .context("could not load the Hinglish model")?;
        let words = WORDS
            .lines()
            .map(|w| context.tokenize(&format!(" {w}"), 32));
        Ok(Self {
            words: words.collect::<Result<_, _>>()?,
            state: context.create_state()?,
        })
    }

    fn read(&mut self, samples: &[f32]) -> Result<String> {
        let mut params = hinglish_params(samples.len());
        let words: *const Vec<Vec<WhisperTokenId>> = &self.words;
        // SAFETY: `favour` expects these words, which outlive the reading.
        unsafe {
            params.set_filter_logits_callback(Some(favour));
            params.set_filter_logits_callback_user_data(words.cast_mut().cast());
        }
        self.state.full(params, samples)?;
        let parts = self.state.as_iter().map(|part| part.to_string());
        Ok(parts.collect::<String>().trim().to_string())
    }
}

/// Called before each choice of what to write next, to make the technical words
/// a little more likely. Listing them in a prompt makes the model repeat itself.
///
/// # Safety
/// `said` holds `count` tokens, `scores` has one for every token there is, and
/// `words` points to the words given to `Hinglish::read`.
unsafe extern "C" fn favour(
    _: *mut WhisperSysContext,
    _: *mut WhisperSysState,
    said: *const WhisperTokenData,
    count: c_int,
    scores: *mut f32,
    words: *mut c_void,
) {
    let words = &*words.cast::<Vec<Vec<WhisperTokenId>>>();
    let said: Vec<_> = match count {
        0 => Vec::new(), // `said` may be null
        _ => std::slice::from_raw_parts(said, count as usize)
            .iter()
            .map(|token| token.id)
            .collect(),
    };
    // Words can share a beginning, which must count only once.
    let mut favoured = HashMap::new();
    for word in words {
        for (i, next) in word.iter().enumerate() {
            if i == 0 {
                favoured.entry(*next).or_insert(HINGLISH_FAVOUR.0);
            } else if said.ends_with(&word[..i]) {
                favoured.insert(*next, HINGLISH_FAVOUR.1);
            }
        }
    }
    for (token, by) in favoured {
        *scores.add(token as usize) += by;
    }
}

fn hinglish_params(length: usize) -> FullParams<'static, 'static> {
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    // These models were taught to write Hindi in English letters as if English.
    params.set_language(Some("en"));
    params.set_n_threads(4);
    params.set_no_timestamps(true);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_special(false);
    // Whisper listens to 30 seconds however short the clip. Half of that takes
    // half the time, but it writes nonsense if the clip does not fit well.
    if length <= MAX_CLIP {
        params.set_audio_ctx(768);
    }
    params
}

/// Joins neighbouring stretches of speech up to the longest clip allowed: the
/// model does better with whole sentences than with fragments.
fn group(ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    let mut groups: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        match groups.last_mut() {
            Some(last) if range.end - last.start <= MAX_CLIP => last.end = range.end,
            _ => groups.push(range),
        }
    }
    groups
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::{
        process::Command,
        sync::{Mutex, OnceLock},
        time::Instant,
    };

    /// Downloads the model once for all tests.
    pub fn model_dir() -> &'static Path {
        static DIR: OnceLock<PathBuf> = OnceLock::new();
        DIR.get_or_init(|| {
            let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-model");
            model::install(&dir, Language::Hinglish, |_| {}).unwrap();
            dir
        })
    }

    /// Speaks `text` with the system voice and returns the audio.
    pub fn speak(name: &str, rate: u32, text: &str) -> Audio {
        // Some voices come out damaged when several are generated at once.
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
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

    #[test]
    fn keeps_time_when_the_microphone_changes_rate() {
        let mut converter = Converter::default();
        let mut total = 0;
        for sample_rate in [48_000, 16_000, 44_100] {
            for _ in 0..10 {
                let samples = vec![0.1; sample_rate as usize / 10];
                let audio = Audio {
                    samples,
                    sample_rate,
                };
                total += converter.convert(audio).unwrap().len();
            }
        }
        assert!((total as f32 / 48_000.0 - 1.0).abs() < 0.01);
    }

    #[test]
    fn groups_speech_into_clips_that_fit() {
        let s = SAMPLE_RATE as usize;
        let ranges = vec![0..4 * s, 5 * s..9 * s, 10 * s..16 * s, 17 * s..32 * s];
        assert_eq!(group(ranges), [0..9 * s, 10 * s..16 * s, 17 * s..32 * s]);
        assert!(group(Vec::new()).is_empty());
    }

    #[test]
    fn keeps_sentences_together_in_meetings() {
        let transcriber = Transcriber::new(model_dir().into());
        let mut splitter = Splitter::new(model_dir()).unwrap();
        let pause = |seconds: f32| vec![0.0; (seconds * SAMPLE_RATE as f32) as usize];
        let mut samples = Vec::new();
        for (text, after) in [
            ("The customers asked for a new price list.", 1.0),
            ("Please send it to the finance team by Friday.", 1.2),
            ("Then book the large room for our design review.", 1.5),
            ("I would like everyone to come and see it.", 5.0),
            ("Goodbye.", 1.0),
        ] {
            // Windows voices add silence of their own, which would lengthen the pauses.
            let speech = speak("together", 16_000, text).samples;
            let loud = |x: &f32| x.abs() > 0.005;
            let start = speech.iter().position(loud).unwrap();
            let end = speech.iter().rposition(loud).unwrap();
            println!("{} samples of silence", speech.len() - (end - start));
            samples.extend(&speech[start..end]);
            samples.extend(pause(after));
        }
        let mut clips = Vec::new();
        for chunk in samples.chunks(SAMPLE_RATE as usize / 2) {
            clips.extend(splitter.push_16k(chunk));
        }
        clips.extend(splitter.finish());
        // The same words can come back with other capitals.
        let words = |audio| transcriber.transcribe(audio).unwrap().to_lowercase();
        let read: Vec<(bool, String)> = clips
            .iter()
            .map(|clip| (clip.complete, words(clip.audio(0..clip.speech.len()))))
            .collect();
        println!("{read:#?}");
        let [draft, whole, last] = &read[..] else {
            panic!("a draft, the whole clip and the last word")
        };
        assert!(!draft.0 && draft.1.contains("price") && !draft.1.contains("everyone"));
        for word in ["price", "finance", "design", "everyone"] {
            assert_eq!(whole.1.matches(word).count(), 1, "{word:?} in {whole:?}");
        }
        assert!(whole.0 && last.0 && last.1.contains("goodbye"));
        // Cut where another person starts speaking.
        let second = words(clips[1].audio(1..2));
        assert!(second.contains("finance"), "{second:?}");
        assert!(
            !second.contains("price") && !second.contains("design"),
            "{second:?}"
        );
        transcriber.close();
    }

    /// Speaks for longer than one clip, in real time, as a microphone would.
    #[test]
    fn shows_words_while_speaking_and_settles_old_ones() {
        let transcriber = Transcriber::new(model_dir().into());
        transcriber
            .transcribe(speak("warm", 16_000, "Hello."))
            .unwrap(); // load the model
        let sentences = "I think we should move the launch to next Thursday. The design review \
                         is not finished yet. Please ask the finance team about the budget. \
                         After that, send everyone a short summary of what we decided today. \
                         The customers would like an answer before the end of the week, \
                         and they also asked for a new price list. \
                         Finally, book the large room on the second floor for Tuesday morning.";
        let audio = speak("live", 48_000, sentences);
        let seconds = audio.samples.len() as f32 / 48_000.0;
        assert!(seconds > MAX_CLIP_SECONDS as f32, "{seconds}");
        let mut live = Live::new(transcriber.clone());
        let mut first = None;
        let began = Instant::now();
        for chunk in audio.samples.chunks(48_000 / 14) {
            let samples = chunk.to_vec();
            live.push(Audio {
                samples,
                sample_rate: 48_000,
            })
            .unwrap();
            std::thread::sleep(Duration::from_millis(70));
            if !live.text().is_empty() && first.is_none() {
                first = Some(began.elapsed());
            }
        }
        println!(
            "{seconds:.1}s, first words after {first:?}; settled: {:?}",
            live.settled
        );
        assert!(first.is_some(), "words appear before the speech ends");
        while live.settled.is_empty() && began.elapsed() < Duration::from_secs(90) {
            live.text();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(live.settled.contains("Thursday"));
        assert!(live.pending.len() <= MAX_CLIP + 2 * SAMPLE_RATE as usize);
        let stopped = Instant::now();
        let text = live.finish().unwrap();
        println!("{seconds:.1}s finished in {:?}: {text}", stopped.elapsed());
        for word in [
            "launch",
            "Thursday",
            "design",
            "finance",
            "summary",
            "customers",
            "week",
        ] {
            assert_eq!(text.matches(word).count(), 1, "{word:?} in {text:?}");
        }
        transcriber.close(); // or the tests may exit, and crash, before the model is gone
    }

    #[test]
    fn favours_technical_words() {
        let transcriber = Transcriber::new(model_dir().into());
        // Without the list this says "get rebase", on Mac and Windows.
        let text = "I ran git rebase and now the commit is gone.";
        let text = transcriber
            .transcribe(speak("words", 16_000, text))
            .unwrap();
        assert!(text.contains("git rebase"), "{text:?}");
        transcriber.close();
    }

    #[test]
    fn closing_waits_for_the_model() {
        let transcriber = Transcriber::new(model_dir().into());
        let reply = transcriber.send(speak("close", 16_000, "Nearly done.").samples, false);
        transcriber.close();
        assert!(reply.try_recv().unwrap().is_ok(), "the work was finished");
        assert!(transcriber
            .transcribe(speak("late", 16_000, "Hi."))
            .is_err());
        transcriber.close(); // must not hang
    }

    #[test]
    fn forgets_long_silences() {
        let transcriber = Transcriber::new(model_dir().into());
        let mut live = Live::new(transcriber.clone());
        live.push(speak("before", 16_000, "The meeting is on Monday."))
            .unwrap();
        live.pending
            .extend(vec![0.0; MAX_CLIP + SAMPLE_RATE as usize]);
        let began = Instant::now();
        while live.settled.is_empty() && began.elapsed() < Duration::from_secs(60) {
            live.text();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(live.pending.len(), SAMPLE_RATE as usize);
        live.push(speak("after", 16_000, "The report is due on Friday."))
            .unwrap();
        let text = live.finish().unwrap();
        assert!(
            text.contains("Monday") && text.contains("Friday"),
            "{text:?}"
        );
        transcriber.close();
    }

    #[test]
    fn reads_each_language_with_its_own_model() {
        let transcriber = Transcriber::new(model_dir().into());
        let read = |language, text| {
            transcriber.set_language(language);
            let speech = speak("languages", 16_000, text);
            let start = Instant::now();
            let text = transcriber.transcribe(speech).unwrap();
            println!("{language:?} in {:?}: {text}", start.elapsed());
            text
        };
        let english = "Please send the signed contract to the finance team.";
        let hindi = "Mujhe lagta hai ki hum log kal office mein milenge, aur phir baat karenge.";
        for language in [Language::Hinglish, Language::English] {
            let text = read(language, english);
            assert!(text.ends_with("finance team."), "{text:?}");
        }
        let text = read(Language::Hinglish, hindi);
        assert!(text.contains("office"), "{text:?}");
        assert_ne!(text, read(Language::English, hindi));
        transcriber.close();
    }

    #[test]
    fn transcribes_generated_speech() {
        let start = Instant::now();
        let mut engine = Engine::load(model_dir(), Language::English).unwrap();
        println!("load: {:?}", start.elapsed());

        let mut run = |audio: Audio| {
            let seconds = audio.samples.len() as f32 / audio.sample_rate as f32;
            let start = Instant::now();
            let samples = Converter::default().convert(audio).unwrap();
            let text = join("", &engine.transcribe(&samples).unwrap());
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
