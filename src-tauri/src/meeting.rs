//! Meetings: records the microphone and the computer's sound side by side, and
//! keeps a Markdown file with the user's notes and a timestamped transcript.

use crate::{
    audio::{Recording, Source},
    dictation::MICROPHONE_BLOCKED,
    permissions::{access, Access, Permission},
    settings::Store,
    transcribe::{Clip, Splitter, Transcriber},
    App,
};
use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Local};
use serde::Serialize;
use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    sync::{
        mpsc::{channel, Receiver, RecvTimeoutError, Sender},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, State};

const TICK: Duration = Duration::from_millis(500);
/// How far behind real time audio may arrive before it counts as silence.
const LATE: f32 = 1.0;

#[cfg(target_os = "macos")]
const NO_COMPUTER_AUDIO: &str = "Nothing heard from the computer yet. If others are talking, \
     allow Ekadanta in System Settings > Privacy & Security > Screen & System Audio Recording";
#[cfg(windows)]
const NO_COMPUTER_AUDIO: &str = "Nothing heard from the computer yet. If others are talking, \
     check that their sound plays through your default speakers or headphones";

#[derive(Clone, Copy, PartialEq, Debug, Serialize)]
enum Speaker {
    Me,
    Them,
}

#[derive(Clone, Serialize)]
struct Line {
    /// Seconds from the start of the meeting.
    at: u32,
    speaker: Speaker,
    text: String,
}

/// The meeting in progress.
struct Meeting {
    file: PathBuf,
    started: DateTime<Local>,
    clock: Instant,
    notes: String,
    lines: Vec<Line>,
    warning: Option<String>,
    unsaved: bool,
}

/// What the window shows.
#[derive(Clone, Serialize)]
pub struct Snapshot {
    notes: String,
    elapsed: u64,
    lines: Vec<Line>,
    warning: Option<String>,
}

impl Meeting {
    fn new(folder: &Path) -> Self {
        let started = Local::now();
        Self {
            file: folder.join(started.format("%Y-%m-%d %H.%M.%S.md").to_string()),
            started,
            clock: Instant::now(),
            notes: String::new(),
            lines: Vec::new(),
            warning: None,
            unsaved: true,
        }
    }

    /// The two sides are transcribed separately, so lines can arrive out of order.
    fn add(&mut self, line: Line) {
        let position = self.lines.partition_point(|l| l.at <= line.at);
        self.lines.insert(position, line);
        self.unsaved = true;
    }

    fn markdown(&self) -> String {
        let began = self.started.format("%-d %B %Y, %H:%M");
        let mut text = format!("# Meeting\n\n{began} to {}\n", Local::now().format("%H:%M"));
        if !self.notes.trim().is_empty() {
            text += &format!("\n## Notes\n\n{}\n", self.notes.trim());
        }
        text += "\n## Transcript\n";
        for line in &self.lines {
            let (at, speaker) = (timestamp(line.at), line.speaker);
            text += &format!("\n**{speaker:?}** ({at}): {}\n", line.text);
        }
        text
    }

    fn save(&mut self) -> Result<()> {
        replace(&self.file, &self.markdown())?;
        self.unsaved = false;
        Ok(())
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            notes: self.notes.clone(),
            elapsed: self.clock.elapsed().as_secs(),
            lines: self.lines.clone(),
            warning: self.warning.clone(),
        }
    }
}

/// Writes the file in one step, so a crash never leaves half a meeting.
fn replace(file: &Path, text: &str) -> Result<()> {
    let part = file.with_extension("part");
    fs::write(&part, text)
        .and_then(|()| fs::rename(&part, file))
        .with_context(|| format!("could not save {}", file.display()))
}

/// The meeting's text with another title on its first line.
fn renamed(text: &str, title: &str) -> String {
    let rest = text.split_once('\n').map_or("", |(_, rest)| rest);
    format!("# {title}\n{rest}")
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn timestamp(seconds: u32) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    match h {
        0 => format!("{m:02}:{s:02}"),
        _ => format!("{h}:{m:02}:{s:02}"),
    }
}

/// One side of the conversation.
struct Side {
    speaker: Speaker,
    source: Source,
    recording: Option<Recording>,
    splitter: Splitter,
    heard: bool,
}

impl Side {
    fn new(speaker: Speaker, source: Source, model_dir: &Path) -> Result<Self> {
        Ok(Self {
            speaker,
            source,
            recording: None,
            splitter: Splitter::new(model_dir)?,
            heard: false,
        })
    }

    /// Collects new audio, reconnecting if the device failed or was switched.
    fn listen(&mut self, elapsed: f32) -> Vec<Clip> {
        let mut clips = Vec::new();
        if let Some(recording) = &self.recording {
            let stale = recording.is_stale();
            let audio = recording.take();
            self.heard |= !audio.is_blocked();
            match self.splitter.push(audio, elapsed) {
                Ok(new) => clips = new,
                Err(e) => eprintln!("{:?}: {e:#}", self.speaker),
            }
            if stale {
                self.recording = None;
            }
        }
        clips.extend(self.splitter.fill_silence(elapsed - LATE));
        if self.recording.is_none() {
            self.recording = Recording::start(self.source.clone())
                .inspect_err(|e| eprintln!("{:?}: {e}", self.speaker))
                .ok();
        }
        clips
    }
}

struct Active {
    meeting: Arc<Mutex<Meeting>>,
    stop: Sender<()>,
    thread: JoinHandle<Result<()>>,
}

pub struct Meetings {
    folder: PathBuf,
    model_dir: PathBuf,
    transcriber: Transcriber,
    active: Mutex<Option<Active>>,
    /// The file of the last meeting, until the user names it or declines.
    unnamed: Mutex<Option<String>>,
}

impl Meetings {
    pub fn new(folder: PathBuf, model_dir: PathBuf, transcriber: Transcriber) -> Self {
        Self {
            folder,
            model_dir,
            transcriber,
            active: Mutex::new(None),
            unnamed: Mutex::new(None),
        }
    }

    /// Only ever a file directly inside the meetings folder.
    fn path(&self, file: &str) -> Result<PathBuf> {
        if Path::new(file).file_name() != Some(OsStr::new(file)) || !file.ends_with(".md") {
            bail!("That isn't a meeting");
        }
        Ok(self.folder.join(file))
    }
}

pub fn is_running(app: &AppHandle) -> bool {
    app.state::<Meetings>().active.lock().unwrap().is_some()
}

pub fn start(app: &AppHandle) -> Result<Snapshot> {
    if !app.model_ready() {
        bail!("The speech model is still downloading");
    }
    let meetings = app.state::<Meetings>();
    let mut active = meetings.active.lock().unwrap();
    if active.is_some() {
        bail!("A meeting is already being recorded");
    }

    // On a call the headset is awake already, and is what the others hear.
    let settings = app.state::<Store>().get();
    let microphone = Source::chosen(settings.microphone, Source::Microphone);
    let mut me = Side::new(Speaker::Me, microphone, &meetings.model_dir)?;
    let them = Side::new(Speaker::Them, Source::Computer, &meetings.model_dir)?;
    me.recording =
        Some(Recording::start(me.source.clone()).context("could not open the microphone")?);

    fs::create_dir_all(&meetings.folder)
        .with_context(|| format!("could not create {}", meetings.folder.display()))?;
    let mut meeting = Meeting::new(&meetings.folder);
    meeting.save()?;
    let snapshot = meeting.snapshot();

    let meeting = Arc::new(Mutex::new(meeting));
    let (stop, stopped) = channel();
    let (app, shared) = (app.clone(), meeting.clone());
    let transcriber = meetings.transcriber.clone();
    app.set_recording(true);
    let _ = app.emit("meeting", &snapshot);
    let thread = thread::spawn(move || {
        let result = run(&app, &shared, &transcriber, [me, them], stopped);
        app.set_recording(false);
        result
    });
    *active = Some(Active {
        meeting,
        stop,
        thread,
    });
    *meetings.unnamed.lock().unwrap() = None;
    Ok(snapshot)
}

fn run(
    app: &AppHandle,
    meeting: &Mutex<Meeting>,
    transcriber: &Transcriber,
    mut sides: [Side; 2],
    stopped: Receiver<()>,
) -> Result<()> {
    let clock = meeting.lock().unwrap().clock;
    let mut warning = None;
    loop {
        let stopping = !matches!(stopped.recv_timeout(TICK), Err(RecvTimeoutError::Timeout));
        let elapsed = clock.elapsed().as_secs_f32();
        for side in &mut sides {
            let clips = side.listen(elapsed);
            write_down(app, meeting, transcriber, side.speaker, clips);
        }
        if stopping {
            break;
        }

        let [me, them] = &sides;
        let mut now = if !me.heard && elapsed > 5.0 {
            Some(MICROPHONE_BLOCKED.to_string())
        } else if !them.heard && (elapsed > 30.0 || access(Permission::Computer) == Access::Denied)
        {
            Some(NO_COMPUTER_AUDIO.to_string())
        } else {
            None
        };
        let mut current = meeting.lock().unwrap();
        if current.unsaved {
            if let Err(e) = current.save() {
                now = Some(format!("{e:#}"));
            }
        }
        if now != warning {
            warning = now;
            current.warning = warning.clone();
            let _ = app.emit("meeting", current.snapshot());
        }
    }
    for side in sides {
        drop(side.recording);
        write_down(
            app,
            meeting,
            transcriber,
            side.speaker,
            side.splitter.finish(),
        );
    }
    let result = meeting.lock().unwrap().save();
    result
}

fn write_down(
    app: &AppHandle,
    meeting: &Mutex<Meeting>,
    transcriber: &Transcriber,
    speaker: Speaker,
    clips: Vec<Clip>,
) {
    for clip in clips {
        let at = clip.at as u32;
        // One failed clip shouldn't end the meeting, but it must be visible.
        let text = transcriber.transcribe(clip.audio).unwrap_or_else(|e| {
            eprintln!("meeting: {e:#}");
            "[could not be transcribed]".into()
        });
        if !text.is_empty() {
            let mut meeting = meeting.lock().unwrap();
            meeting.add(Line { at, speaker, text });
            let _ = app.emit("meeting", meeting.snapshot());
        }
    }
}

/// Ends the meeting, if there is one, once its last words are saved.
pub fn stop(app: &AppHandle) -> Result<()> {
    let meetings = app.state::<Meetings>();
    let active = meetings.active.lock().unwrap().take();
    let Some(active) = active else { return Ok(()) };
    let _ = active.stop.send(());
    let result = active.thread.join();
    let file = active.meeting.lock().unwrap().file.clone();
    *meetings.unnamed.lock().unwrap() = file
        .file_name()
        .and_then(|name| Some(name.to_str()?.to_string()));
    let _ = app.emit("meeting", None::<Snapshot>);
    result.map_err(|_| anyhow!("the recording stopped unexpectedly"))?
}

fn text(error: anyhow::Error) -> String {
    format!("{error:#}")
}

#[tauri::command(async)]
pub fn start_meeting(app: AppHandle) -> Result<Snapshot, String> {
    start(&app).map_err(text)
}

#[tauri::command(async)]
pub fn stop_meeting(app: AppHandle) -> Result<(), String> {
    stop(&app).map_err(text)
}

#[tauri::command]
pub fn edit_meeting(meetings: State<Meetings>, notes: String) {
    if let Some(active) = &*meetings.active.lock().unwrap() {
        let mut meeting = active.meeting.lock().unwrap();
        meeting.notes = notes;
        meeting.unsaved = true;
    }
}

#[tauri::command]
pub fn current_meeting(meetings: State<Meetings>) -> Option<Snapshot> {
    let active = meetings.active.lock().unwrap();
    active
        .as_ref()
        .map(|a| a.meeting.lock().unwrap().snapshot())
}

/// The file of the last meeting, while it waits for a name.
#[tauri::command]
pub fn unnamed_meeting(meetings: State<Meetings>) -> Option<String> {
    meetings.unnamed.lock().unwrap().clone()
}

/// An empty title leaves the meeting as it is.
#[tauri::command(async)]
pub fn name_meeting(meetings: State<Meetings>, file: String, title: String) -> Result<(), String> {
    let title = one_line(&title);
    if !title.is_empty() {
        let path = meetings.path(&file).map_err(text)?;
        let saved = fs::read_to_string(&path).map_err(|e| e.to_string())?;
        replace(&path, &renamed(&saved, &title)).map_err(text)?;
    }
    *meetings.unnamed.lock().unwrap() = None;
    Ok(())
}

#[derive(Serialize)]
pub struct Past {
    file: String,
    title: String,
    date: String,
}

/// Saved meetings, newest first.
#[tauri::command(async)]
pub fn past_meetings(meetings: State<Meetings>) -> Vec<Past> {
    let mut past: Vec<Past> = fs::read_dir(&meetings.folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension() == Some(OsStr::new("md")))
        .filter_map(|entry| {
            let text = fs::read_to_string(entry.path()).ok()?;
            let mut lines = text.lines();
            Some(Past {
                file: entry.file_name().into_string().ok()?,
                title: lines.next()?.trim_start_matches("# ").to_string(),
                date: lines.nth(1).unwrap_or_default().to_string(),
            })
        })
        .collect();
    past.sort_by(|a, b| b.file.cmp(&a.file));
    past
}

#[tauri::command(async)]
pub fn open_meeting(meetings: State<Meetings>, file: String) -> Result<(), String> {
    let path = meetings.path(&file).map_err(text)?;
    tauri_plugin_opener::open_path(path, None::<&str>).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcribe::tests::{model_dir, speak};

    fn line(at: u32, speaker: Speaker, text: &str) -> Line {
        Line {
            at,
            speaker,
            text: text.into(),
        }
    }

    #[test]
    fn writes_notes_and_both_sides_in_time_order() {
        let folder = std::env::temp_dir().join(format!("ekadanta-meeting-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let mut meeting = Meeting::new(&folder);
        meeting.notes = "- Ask about March\n".into();
        meeting.add(line(3, Speaker::Me, "Hello."));
        meeting.add(line(3725, Speaker::Me, "Goodbye."));
        meeting.add(line(65, Speaker::Them, "Hi there."));
        meeting.save().unwrap();

        let saved = fs::read_to_string(&meeting.file).unwrap();
        let files = fs::read_dir(&folder).unwrap().count();
        fs::remove_dir_all(&folder).unwrap();
        let year = Local::now().format("%Y, ").to_string();
        assert!(saved.starts_with("# Meeting\n\n") && saved.contains(&year));
        let named = renamed(&saved, &one_line("  Budget\nreview "));
        assert_eq!(named, saved.replacen("Meeting", "Budget review", 1));
        assert!(saved.ends_with(
            "\n## Notes\n\n- Ask about March\n\n## Transcript\n\n\
             **Me** (00:03): Hello.\n\n**Them** (01:05): Hi there.\n\n**Me** (1:02:05): Goodbye.\n"
        ));
        assert_eq!(files, 1, "only the meeting itself is left behind");
    }

    /// Plays speech into a splitter as a live source would, in half-second
    /// steps that deliver nothing at all while the source is quiet.
    #[test]
    fn times_speech_from_a_source_that_goes_quiet() {
        let transcriber = Transcriber::new(model_dir().into());
        let mut splitter = Splitter::new(model_dir()).unwrap();
        let speech = [
            (4.0, 48_000, "The launch date is the first of March."),
            (
                20.0,
                24_000,
                "Please send the contract to the finance team.",
            ),
        ]
        .map(|(at, rate, text)| (at, speak("meeting", rate, text)));

        let mut clips = Vec::new();
        for tick in 0..60 {
            let now = tick as f32 / 2.0;
            for (at, audio) in &speech {
                let step = audio.sample_rate as usize / 2;
                if let Some(chunk) = (now > *at)
                    .then(|| {
                        audio
                            .samples
                            .chunks(step)
                            .nth(((now - at) * 2.0) as usize - 1)
                    })
                    .flatten()
                {
                    let audio = crate::transcribe::Audio {
                        samples: chunk.to_vec(),
                        sample_rate: audio.sample_rate,
                    };
                    clips.extend(splitter.push(audio, now).unwrap());
                }
            }
            clips.extend(splitter.fill_silence(now - LATE));
        }
        clips.extend(splitter.finish());

        let lines: Vec<(f32, String)> = clips
            .into_iter()
            .map(|c| (c.at, transcriber.transcribe(c.audio).unwrap()))
            .collect();
        println!("{lines:?}");
        assert_eq!(lines.len(), 2);
        for ((at, text), (expected, word)) in
            lines.iter().zip([(4.0, "launch"), (20.0, "contract")])
        {
            assert!(
                (at - expected).abs() < 0.5,
                "{text:?} at {at}, not {expected}"
            );
            assert!(text.contains(word), "missing {word:?} in {text:?}");
        }
        transcriber.close();
    }
}
