//! Speech to text. One worker thread owns the model, loads it on first use and
//! drops it after a few idle minutes to give the memory back.

use crate::{model, settings::Language, tidy::bare};
use anyhow::{anyhow, Context, Result};
use sherpa_onnx::{LinearResampler, SileroVadModelConfig, VadModelConfig, VoiceActivityDetector};
use std::{
    collections::VecDeque,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        mpsc::{channel, Receiver, RecvTimeoutError, Sender},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use tinyasr::{lid, Event, Models, Options, Session, Transcription, DEFAULT_BEAM};

pub const SAMPLE_RATE: i32 = 16_000;
const UNLOAD_AFTER: Duration = Duration::from_secs(5 * 60);
/// Longer speech without a pause is cut in a meeting.
const MAX_CLIP_SECONDS: usize = 15;
/// Audio kept on each side of detected speech; the detector reacts slightly late.
const PADDING: usize = SAMPLE_RATE as usize / 5;
/// In a meeting, speech with pauses up to this long is read as one clip, up to
/// a longest length. The model makes far more mistakes in short fragments.
const MEETING_PAUSE: usize = 2 * SAMPLE_RATE as usize;
const MEETING_CLIP: usize = 25 * SAMPLE_RATE as usize;
/// How much more speech is worth reading a clip again before it is complete.
const MEETING_DRAFT: usize = 8 * SAMPLE_RATE as usize;
/// Silence added on each side of a clip. Without it, a clip that begins in the
/// middle of a word can come back empty.
const QUIET: usize = 3 * SAMPLE_RATE as usize / 10;
/// Speech counts as English unless Hindi is this many times as likely. Indian
/// English can sound like either, while Hindi rarely sounds like English.
const LEAN: f32 = 3.0;
/// Speech shorter than this says too little about its language, so it counts as
/// the same as what came before.
const TELLING: usize = SAMPLE_RATE as usize;
/// How far back a dictation can change to the other language.
const LOOK_BACK: usize = 10 * SAMPLE_RATE as usize;

/// How many readings of a dictation in progress must agree on a word before it
/// is typed, and before it corrects one typed already. There are about three a
/// second. With fewer the text flickers; with more it falls behind.
const TYPE_AFTER: usize = 2;
const CORRECT_AFTER: usize = 4;

/// Technical words that would otherwise come out as more common ones, such as
/// "run" for "RAM". The model takes 64 at most.
const WORDS: &str = include_str!("words.txt");
/// How strongly the model favours them.
const FAVOUR: f32 = 2.0;

/// Samples the voice detector looks at in one go.
const WINDOW: usize = 512;
const THREADS: usize = 2;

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

/// A word, and when it was said in seconds from the start of the recording.
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub start: f32,
    pub end: f32,
    /// Whether the model has finished with it.
    pub settled: bool,
}

pub fn join(words: &[Word]) -> String {
    let texts: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
    texts.join(" ")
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

enum Job {
    Language(Language),
    /// Let go of the model for good, then reply.
    Close(Sender<()>),
    Engine(Sender<Result<Arc<Engine>>>),
    Transcribe(Vec<f32>, Sender<Result<String>>),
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

    /// Reads one clip of speech, and blocks until the text is ready.
    pub fn transcribe(&self, audio: Audio) -> Result<String> {
        let samples = Converter::default().convert(audio)?;
        self.ask(|reply| Job::Transcribe(samples, reply)).recv()?
    }

    /// Waits for the model to finish and go away. Quitting in the middle of its
    /// work crashes.
    pub fn close(&self) {
        let (tx, rx) = channel();
        if self.0.send(Job::Close(tx)).is_ok() {
            let _ = rx.recv();
        }
    }

    fn ask<T>(&self, job: impl FnOnce(Sender<T>) -> Job) -> Receiver<T> {
        let (reply, rx) = channel();
        // If the worker is gone, `rx` reports it.
        let _ = self.0.send(job(reply));
        rx
    }
}

/// A dictation in progress. It has a thread of its own, which reads the sound
/// as it arrives.
pub struct Live {
    converter: Converter,
    sound: Sender<Vec<f32>>,
    so_far: Arc<Mutex<SoFar>>,
    reader: JoinHandle<Result<Vec<Word>>>,
}

#[derive(Default)]
struct SoFar {
    text: String,
    steady: Vec<Word>,
}

impl Live {
    pub fn new(transcriber: &Transcriber) -> Self {
        let engine = transcriber.ask(Job::Engine);
        let (sound, arriving) = channel::<Vec<f32>>();
        let so_far = Arc::new(Mutex::new(SoFar::default()));
        let shared = so_far.clone();
        let reader = thread::spawn(move || {
            let engine = engine.recv()??;
            let mut reader = Reader::new(&engine)?;
            while let Ok(mut samples) = arriving.recv() {
                samples.extend(arriving.try_iter().flatten());
                reader.push(&samples)?;
                *shared.lock().unwrap() = SoFar {
                    text: join(&reader.words()),
                    steady: reader.steady.words.clone(),
                };
            }
            reader.finish()
        });
        Self {
            converter: Converter::default(),
            sound,
            so_far,
            reader,
        }
    }

    pub fn push(&mut self, audio: Audio) -> Result<()> {
        // If the reader is gone, `finish` says why.
        let _ = self.sound.send(self.converter.convert(audio)?);
        Ok(())
    }

    /// The words so far. Never waits for the model.
    pub fn text(&self) -> String {
        self.so_far.lock().unwrap().text.clone()
    }

    /// The words that are unlikely to change.
    pub fn steady(&self) -> Vec<Word> {
        self.so_far.lock().unwrap().steady.clone()
    }

    /// Blocks until everything is transcribed.
    pub fn finish(self) -> Result<Vec<Word>> {
        drop(self.sound);
        let words = self.reader.join();
        words.map_err(|_| anyhow!("the speech model stopped working"))?
    }
}

/// Reads a dictation, changing between the two models as the language changes.
struct Reader<'e> {
    engine: &'e Engine,
    session: Session<'e>,
    is_english: bool,
    /// How much sound has come in, and when this session's began, in seconds.
    heard: usize,
    from: f32,
    /// The words the model has finished with, and the ones that can still
    /// change.
    done: Vec<Word>,
    open: Vec<Word>,
    steady: Steady,
    /// Sound since the last pause, and how much came since its language was
    /// last checked.
    recent: Vec<f32>,
    unchecked: usize,
}

impl<'e> Reader<'e> {
    fn new(engine: &'e Engine) -> Result<Self> {
        let mut reader = Self {
            engine,
            session: engine.session(true)?,
            is_english: true,
            heard: 0,
            from: -seconds(QUIET),
            done: Vec::new(),
            open: Vec::new(),
            steady: Steady::default(),
            recent: Vec::new(),
            unchecked: 0,
        };
        reader.hear(&[0.0; QUIET]);
        Ok(reader)
    }

    fn push(&mut self, samples: &[f32]) -> Result<()> {
        self.heard += samples.len();
        self.hear(samples);
        if let Some(hinglish) = &self.engine.hinglish {
            self.recent.extend(samples);
            self.unchecked += samples.len();
            if self.unchecked >= TELLING {
                self.check_language(hinglish)?;
            }
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Vec<Word>> {
        if let Some(hinglish) = &self.engine.hinglish {
            self.check_language(hinglish)?;
        }
        let events = self.session.finish();
        self.take(events);
        let mut words = self.words();
        if let Some(last) = words.last_mut() {
            if last.text.ends_with(char::is_alphanumeric) {
                last.text.push('.');
            }
        }
        Ok(words)
    }

    fn hear(&mut self, samples: &[f32]) {
        let events = self.session.push(samples);
        self.take(events);
    }

    fn take(&mut self, events: Vec<Event>) {
        let mut changed = false;
        for event in events {
            match event {
                Event::Commit(words) => {
                    self.done.extend(clean(words, self.from, true));
                    self.open.clear();
                }
                Event::Partial { open, tail } => {
                    self.open = clean([open, tail].concat(), self.from, false);
                }
                _ => continue,
            }
            changed = true;
        }
        if changed {
            self.steady.update(self.words());
        }
    }

    fn words(&self) -> Vec<Word> {
        [self.done.clone(), self.open.clone()].concat()
    }

    /// Reads the speech since the last pause again if it turns out to be in
    /// the other language: the Hindi model leaves out most English.
    fn check_language(&mut self, hinglish: &Hinglish) -> Result<()> {
        self.unchecked = 0;
        let speech = hinglish.speech(&self.recent);
        for range in speech.iter().filter(|range| range.len() >= TELLING) {
            let is_english = hinglish.is_english(&self.recent[range.clone()]);
            if is_english == self.is_english {
                continue;
            }
            let again = self.recent[range.start..].to_vec();
            let start = seconds(self.heard - again.len());
            self.done.append(&mut self.open);
            self.done
                .retain(|word| (word.start + word.end) / 2.0 < start);
            self.done.iter_mut().for_each(|word| word.settled = true);
            self.session = self.engine.session(is_english)?;
            (self.is_english, self.from) = (is_english, start - seconds(QUIET));
            self.hear(&[0.0; QUIET]);
            self.hear(&again);
        }
        let length = self.recent.len();
        let keep = match speech.last() {
            Some(last) if length - last.end < TELLING => (length - last.start).min(LOOK_BACK),
            _ => length.min(TELLING / 2),
        };
        self.recent.drain(..length - keep);
        Ok(())
    }
}

/// The words that are worth typing while the user still speaks. A word that is
/// missing from the next reading stays, because it usually comes back.
#[derive(Default)]
struct Steady {
    words: Vec<Word>,
    /// The latest first.
    readings: VecDeque<Vec<Word>>,
}

impl Steady {
    fn update(&mut self, now: Vec<Word>) {
        let last = now.iter().take_while(|word| word.settled).count();
        self.readings.push_front(now);
        self.readings.truncate(CORRECT_AFTER);
        let now = &self.readings[0];
        // Commas and capitals come and go, so they don't count.
        let same = |a: &[Word]| {
            let pairs = a.iter().zip(now);
            let same = pairs.take_while(|(a, b)| bare(&a.text) == bare(&b.text));
            same.count()
        };
        let agreed = |count| {
            let all = self.readings.iter().take(count).map(|r| same(r));
            match self.readings.len() < count {
                true => last,
                false => all.min().unwrap_or(0).max(last),
            }
        };
        let kept = same(&self.words);
        if kept < self.words.len().min(now.len()) {
            if agreed(CORRECT_AFTER) <= kept {
                return;
            }
            self.words.truncate(kept);
        }
        let sure = agreed(TYPE_AFTER).max(self.words.len()).min(now.len());
        let replaced = sure.min(self.words.len());
        let sure = now[..sure].to_vec();
        self.words.splice(..replaced, sure);
    }
}

/// The model's words, with times that count from `from` seconds. It marks a
/// sentence that sounds unfinished with dots, which nobody wants in their text.
fn clean(words: Vec<tinyasr::Word>, from: f32, settled: bool) -> Vec<Word> {
    let words = words.iter().map(|word| Word {
        text: word.text.trim_end_matches("...").into(),
        start: from + word.start,
        end: from + word.end,
        settled,
    });
    words.filter(|word| !word.text.is_empty()).collect()
}

fn seconds(samples: usize) -> f32 {
    samples as f32 / SAMPLE_RATE as f32
}

fn worker(model_dir: PathBuf, jobs: Receiver<Job>) {
    let mut language = Language::English;
    let mut engine: Option<Arc<Engine>> = None;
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
                let _ = reply.send(());
                return;
            }
            Job::Language(new) => {
                // English alone needs less memory.
                if new != language {
                    (language, engine) = (new, None);
                }
            }
            Job::Engine(reply) => {
                let _ = reply.send(ready(&mut engine, &model_dir, language));
            }
            Job::Transcribe(samples, reply) => {
                let engine = ready(&mut engine, &model_dir, language);
                let _ = reply.send(engine.and_then(|engine| engine.read(&samples)));
            }
        }
    }
}

/// The models in use, loaded if they aren't yet.
fn ready(
    engine: &mut Option<Arc<Engine>>,
    model_dir: &Path,
    language: Language,
) -> Result<Arc<Engine>> {
    if let Some(engine) = engine {
        return Ok(engine.clone());
    }
    let new = Arc::new(Engine::load(model_dir, language)?);
    Ok(engine.insert(new).clone())
}

fn voice_detector(model_dir: &Path, max_seconds: usize) -> Result<VoiceActivityDetector> {
    let model = model_dir.join(model::VOICE).to_string_lossy().into_owned();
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
    english: Models,
    /// For Hindi, if the user chose Hinglish.
    hinglish: Option<Hinglish>,
}

struct Hinglish {
    hindi: Models,
    language: lid::Model,
}

impl Engine {
    fn load(dir: &Path, language: Language) -> Result<Self> {
        Ok(Self {
            english: load(dir, model::ENGLISH)?,
            hinglish: match language {
                Language::English => None,
                Language::Hinglish => Some(Hinglish::load(dir)?),
            },
        })
    }

    /// The model for a language, and its name there.
    fn model(&self, is_english: bool) -> (&Models, &'static str) {
        match &self.hinglish {
            Some(hinglish) if !is_english => (&hinglish.hindi, "hi"),
            _ => (&self.english, "en"),
        }
    }

    fn session(&self, is_english: bool) -> Result<Session<'_>> {
        let (models, language) = self.model(is_english);
        let session = Session::new(models, language, Options::default());
        let mut session = session.map_err(|e| anyhow!(e))?;
        session.set_context_phrases(&words(), FAVOUR);
        Ok(session)
    }

    /// Reads a finished clip. Returns nothing if nobody spoke.
    fn read(&self, samples: &[f32]) -> Result<String> {
        let Some(hinglish) = &self.hinglish else {
            return self.read_in(true, samples);
        };
        // The Hindi model leaves out most of what is said in English, so each
        // stretch between pauses goes to the model for its own language.
        let mut parts: Vec<(bool, Range<usize>)> = Vec::new();
        for speech in hinglish.speech(samples) {
            let is_english = match parts.last() {
                Some((same, _)) if speech.len() < TELLING => *same,
                _ => hinglish.is_english(&samples[speech.clone()]),
            };
            match parts.last_mut() {
                Some((same, range)) if *same == is_english => range.end = speech.end,
                _ => parts.push((is_english, speech)),
            }
        }
        let mut texts = Vec::new();
        for (is_english, range) in parts {
            let mut text = self.read_in(is_english, &samples[range.clone()])?;
            if text.is_empty() && !is_english {
                text = self.read_in(true, &samples[range])?;
            }
            texts.push(text);
        }
        Ok(texts.join(" ").trim().to_string())
    }

    fn read_in(&self, is_english: bool, samples: &[f32]) -> Result<String> {
        let (models, language) = self.model(is_english);
        let reading = Transcription::new(models, language, DEFAULT_BEAM);
        let mut reading = reading.map_err(|e| anyhow!(e))?;
        reading.set_context_phrases(&words(), FAVOUR);
        for part in [&[0.0; QUIET], samples, &[0.0; QUIET]] {
            reading.push(part);
        }
        reading.finish();
        Ok(join(&clean(reading.flatten().collect(), 0.0, true)))
    }
}

fn words() -> Vec<&'static str> {
    WORDS.lines().collect()
}

impl Hinglish {
    fn load(dir: &Path) -> Result<Self> {
        let mut language = lid::Model::from_file(dir.join(model::LANGUAGE))
            .map_err(|e| anyhow!("could not load the language detector: {e}"))?;
        language.set_threads(THREADS);
        language
            .set_vad(&std::fs::read(dir.join(model::VOICE))?)
            .map_err(|e| anyhow!("could not load the voice detector: {e}"))?;
        Ok(Self {
            hindi: load(dir, model::HINDI)?,
            language,
        })
    }

    /// Where somebody speaks. Pauses under 0.4 seconds don't count.
    fn speech(&self, samples: &[f32]) -> Vec<Range<usize>> {
        let ranges = self.language.speech_ranges(samples).unwrap_or_default();
        ranges.into_iter().map(|(from, to)| from..to).collect()
    }

    fn is_english(&self, samples: &[f32]) -> bool {
        let odds = self.language.predict_parallel(samples, lid::Mode::Fast);
        let of = |wanted: &[&str]| -> f32 {
            let all = self.language.languages().iter().zip(&odds);
            all.filter(|(code, _)| wanted.contains(&code.as_str()))
                .map(|(_, odds)| odds)
                .sum()
        };
        // Spoken Hindi and Urdu are the same language, and Marathi is close.
        of(&["en"]) * LEAN > of(&["hi", "ur", "mr"])
    }
}

fn load(dir: &Path, file: &str) -> Result<Models> {
    let mut models = Models::load_file(dir.join(file), dir.join(model::VOICE))
        .map_err(|e| anyhow!("could not load the speech model: {e}"))?;
    models.set_threads(THREADS);
    Ok(models)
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

    /// Words said half a second apart, the first `settled` of them for good.
    pub fn said(text: &str, settled: usize) -> Vec<Word> {
        let words = text.split_whitespace().enumerate();
        let word = |(i, text): (usize, &str)| Word {
            text: text.into(),
            start: i as f32 / 2.0,
            end: i as f32 / 2.0 + 0.4,
            settled: i < settled,
        };
        words.map(word).collect()
    }

    /// Speaks `text` with the system voice and returns the audio.
    pub fn speak(name: &str, rate: u32, text: &str) -> Audio {
        speak_with("Samantha", name, rate, text)
    }

    /// Windows uses whichever voice it has.
    fn speak_with(_voice: &str, name: &str, rate: u32, text: &str) -> Audio {
        // Some voices come out damaged when several are generated at once.
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let path = std::env::temp_dir().join(format!("ekadanta-{}-{name}.wav", std::process::id()));
        let file = path.to_str().unwrap();
        #[cfg(target_os = "macos")]
        let status = Command::new("say")
            .args([
                "-v",
                _voice,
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
    fn types_only_steady_words() {
        let mut steady = Steady::default();
        let mut typed = |reading: &str, last| {
            steady.update(said(reading, last));
            join(&steady.words)
        };
        assert_eq!(typed("We need", 0), "", "one reading is not enough");
        assert_eq!(typed("We need a ramp", 0), "We need");
        assert_eq!(typed("We need, a ramp on", 0), "We need, a ramp");
        assert_eq!(typed("We", 0), "We need, a ramp", "they usually come back");
        for _ in 0..3 {
            assert_eq!(typed("We need a RAM stick", 0), "We need, a ramp");
        }
        assert_eq!(typed("We need a RAM stick", 0), "We need a RAM stick");
        assert_eq!(typed("We need the RAM", 4), "We need the RAM", "final");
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

    /// Speaks in real time, as a microphone would.
    #[test]
    fn shows_words_while_speaking() {
        let transcriber = Transcriber::new(model_dir().into());
        let sentences = "I think we should move the launch to next Thursday. The design review \
                         is not finished yet. Please ask the finance team about the budget. \
                         After that, send everyone a short summary of what we decided today. \
                         The customers would like an answer before the end of the week, \
                         and they also asked for a new price list. \
                         Finally, book the large room on the second floor for Tuesday morning.";
        let audio = speak("live", 48_000, sentences);
        let mut live = Live::new(&transcriber);
        let mut first = None;
        let began = Instant::now();
        for (i, chunk) in audio.samples.chunks(48_000 / 10).enumerate() {
            let samples = chunk.to_vec();
            live.push(Audio {
                samples,
                sample_rate: 48_000,
            })
            .unwrap();
            std::thread::sleep(
                Duration::from_millis(100 * i as u64).saturating_sub(began.elapsed()),
            );
            if !live.steady().is_empty() && first.is_none() {
                first = Some(began.elapsed());
            }
        }
        let (text, steady) = (live.text(), live.steady());
        println!("first words after {first:?}; by the end {steady:?} of {text:?}");
        let steady = join(&steady);
        assert!(steady.contains("customers"), "{steady:?}");
        let stopped = Instant::now();
        let text = join(&live.finish().unwrap());
        println!("finished in {:?}: {text}", stopped.elapsed());
        for word in [
            "launch",
            "Thursday",
            "design",
            "finance",
            "summary",
            "customers",
            "week",
            "Tuesday",
        ] {
            assert_eq!(text.matches(word).count(), 1, "{word:?} in {text:?}");
        }
        assert!(text.ends_with("morning."), "{text:?}");
        transcriber.close();
    }

    #[test]
    fn favours_technical_words() {
        let transcriber = Transcriber::new(model_dir().into());
        // Without the list this says "get rebase", on Mac and Windows.
        let text = "I ran git rebase and now the commit is gone.";
        let text = transcriber
            .transcribe(speak("words", 16_000, text))
            .unwrap();
        assert!(text.to_lowercase().contains("git rebase"), "{text:?}");
        transcriber.close();
    }

    #[test]
    fn closing_waits_for_the_model() {
        let transcriber = Transcriber::new(model_dir().into());
        let samples = speak("close", 16_000, "Nearly done.").samples;
        let reply = transcriber.ask(|reply| Job::Transcribe(samples, reply));
        transcriber.close();
        assert!(reply.try_recv().unwrap().is_ok(), "the work was finished");
        assert!(transcriber
            .transcribe(speak("late", 16_000, "Hi."))
            .is_err());
        transcriber.close(); // must not hang
    }

    /// Reads English and Hindi one after the other, finished and as they come.
    #[test]
    #[cfg(target_os = "macos")] // Windows has no Hindi voice.
    fn changes_model_with_the_language() {
        let transcriber = Transcriber::new(model_dir().into());
        transcriber.set_language(Language::Hinglish);
        let english = "Please send the signed contract to the finance team.";
        let hindi = "मुझे लगता है कि हम लोग कल बाज़ार में मिलेंगे।";
        let pause = vec![0.0; SAMPLE_RATE as usize];
        let samples = [
            speak("english", 16_000, english).samples,
            pause.clone(),
            speak_with("Lekha", "hindi", 16_000, hindi).samples,
            pause,
            speak("english", 16_000, english).samples,
        ]
        .concat();
        let mut live = Live::new(&transcriber);
        for chunk in samples.chunks(SAMPLE_RATE as usize / 2) {
            live.push(Audio {
                samples: chunk.to_vec(),
                sample_rate: SAMPLE_RATE,
            })
            .unwrap();
        }
        let live = join(&live.finish().unwrap());
        let whole = transcriber.transcribe(Audio {
            samples,
            sample_rate: SAMPLE_RATE,
        });
        for text in [live, whole.unwrap()] {
            println!("{text}");
            assert_eq!(text.matches("finance team").count(), 2, "{text:?}");
            assert!(text.contains("लोग कल"), "{text:?}");
        }
        transcriber.close();
    }

    #[test]
    fn transcribes_generated_speech() {
        let start = Instant::now();
        let engine = Engine::load(model_dir(), Language::English).unwrap();
        println!("load: {:?}", start.elapsed());

        let run = |audio: Audio| {
            let seconds = audio.samples.len() as f32 / audio.sample_rate as f32;
            let start = Instant::now();
            let samples = Converter::default().convert(audio).unwrap();
            let text = engine.read(&samples).unwrap();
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
