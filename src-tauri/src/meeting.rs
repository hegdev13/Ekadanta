//! Meetings: records the microphone and the computer's sound side by side, and
//! keeps the user's notes and a timestamped transcript, which says who spoke
//! where the call app shows it.

use crate::{
    audio::{Recording, Source},
    dictation::MICROPHONE_BLOCKED,
    people::Zoom,
    permissions::{access, Access, Permission},
    settings::Store,
    tidy::tidy,
    transcribe::{Clip, Splitter, Transcriber},
    App,
};
use anyhow::{anyhow, bail, Context, Result};
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap},
    ffi::OsStr,
    fs,
    ops::Range,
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
/// How often to see who is speaking, and about how long the call app takes to
/// show it.
const GLANCE: Duration = Duration::from_millis(700);
const LAG: f32 = 1.0;

#[cfg(target_os = "macos")]
const NO_COMPUTER_AUDIO: &str = "Nothing heard from the computer yet. If others are talking, \
     allow Ekadanta in System Settings > Privacy & Security > Screen & System Audio Recording";
#[cfg(windows)]
const NO_COMPUTER_AUDIO: &str = "Nothing heard from the computer yet. If others are talking, \
     check that their sound plays through your default speakers or headphones";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Speaker {
    Me,
    Them,
}

/// Something that was said, in seconds from the start of the meeting.
struct Heard {
    speaker: Speaker,
    time: Range<f32>,
    text: String,
}

/// Who the call app showed as speaking from this moment on.
struct Sighting {
    at: f32,
    /// Last of all, and just before that. The user is one of them half the time.
    latest: Vec<String>,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
struct Line {
    /// Seconds from the start of the meeting.
    at: u32,
    /// "Me", a name, or "Them".
    who: String,
    text: String,
}

/// A meeting as it is saved.
#[derive(Serialize, Deserialize)]
pub struct Saved {
    title: Option<String>,
    /// Seconds since 1970.
    started: i64,
    ended: i64,
    notes: String,
    lines: Vec<Line>,
}

/// The meeting in progress.
struct Meeting {
    file: PathBuf,
    started: i64,
    clock: Instant,
    notes: String,
    heard: Vec<Heard>,
    sightings: Vec<Sighting>,
    /// Everyone the call app has shown, the user included.
    people: BTreeSet<String>,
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
            file: folder.join(started.format("%Y-%m-%d %H.%M.%S.json").to_string()),
            started: started.timestamp(),
            clock: Instant::now(),
            notes: String::new(),
            heard: Vec::new(),
            sightings: Vec::new(),
            people: BTreeSet::new(),
            warning: None,
            unsaved: true,
        }
    }

    /// Takes in what a clip says, in place of any draft of the same clip.
    fn add(&mut self, speaker: Speaker, from: f32, new: Vec<Heard>) {
        self.heard
            .retain(|h| h.speaker != speaker || h.time.start < from);
        // The two sides are transcribed separately, so they arrive out of order.
        for heard in new {
            let start = heard.time.start;
            let position = self.heard.partition_point(|h| h.time.start <= start);
            self.heard.insert(position, heard);
        }
        self.unsaved = true;
    }

    /// Takes in who the call app shows, whoever spoke last at the end.
    fn see(&mut self, at: f32, mut people: Vec<String>) {
        self.people.extend(people.iter().cloned());
        let latest = people.split_off(people.len().saturating_sub(2));
        if self.sightings.last().map(|s| &s.latest) != Some(&latest) {
            self.sightings.push(Sighting { at, latest });
        }
    }

    /// Who the call app showed during `time`, and for how long each.
    fn seen(&self, time: &Range<f32>) -> impl Iterator<Item = (&Sighting, f32)> {
        let (from, until) = (time.start + LAG, time.end + LAG);
        let first = self.sightings.partition_point(|s| s.at <= from);
        let mut sightings = self.sightings[first.saturating_sub(1)..].iter().peekable();
        std::iter::from_fn(move || {
            let sighting = sightings.next().filter(|s| s.at < until)?;
            let end = sightings.peek().map_or(until, |next| next.at.min(until));
            Some((sighting, end - sighting.at.max(from)))
        })
    }

    /// The user's own name: the one shown for a larger share of the time when
    /// the microphone hears speech than when the computer does.
    fn me(&self) -> Option<&str> {
        let mut shown: HashMap<&str, [f32; 2]> = HashMap::new();
        let mut total = [0.0; 2];
        for heard in &self.heard {
            let side = heard.speaker as usize;
            for (sighting, seconds) in self.seen(&heard.time) {
                if let Some(name) = sighting.latest.last() {
                    shown.entry(name).or_default()[side] += seconds;
                    total[side] += seconds;
                }
            }
        }
        let share = |shown: [f32; 2], side: usize| shown[side] / total[side].max(1.0);
        let scores = shown
            .into_iter()
            .map(|(name, shown)| (name, share(shown, 0) - share(shown, 1)));
        let (name, score) = scores.max_by(|a, b| a.1.total_cmp(&b.1))?;
        (score > 0.2).then_some(name)
    }

    /// Which of the others was speaking. The app can still show the user, who
    /// spoke just before; then it is whoever spoke before them.
    fn other(&self, time: &Range<f32>, me: Option<&str>) -> Option<&str> {
        let mut shown: HashMap<&str, f32> = HashMap::new();
        for (sighting, seconds) in self.seen(time) {
            let mut latest = sighting.latest.iter().rev().map(String::as_str);
            if let Some(name) = latest.find(|name| Some(*name) != me) {
                *shown.entry(name).or_default() += seconds;
            }
        }
        if let Some((name, _)) = shown.into_iter().max_by(|a, b| a.1.total_cmp(&b.1)) {
            return Some(name);
        }
        // Nothing to see, but in a call of two there is only one it can be.
        let mut others = self.people.iter().filter(|name| Some(&***name) != me);
        let only = others.next().filter(|_| me.is_some())?;
        others.next().is_none().then_some(only)
    }

    /// Splits stretches of speech where the speaker changes.
    fn turns(&self, speaker: Speaker, speech: &[Range<f32>]) -> Vec<Range<usize>> {
        let me = self.me();
        let who = |i: usize| match speaker {
            Speaker::Me => None,
            Speaker::Them => self.other(&speech[i], me),
        };
        let mut turns: Vec<Range<usize>> = Vec::new();
        for i in 0..speech.len() {
            match turns.last_mut() {
                Some(turn) if who(i) == who(turn.start) => turn.end = i + 1,
                _ => turns.push(i..i + 1),
            }
        }
        turns
    }

    fn lines(&self) -> Vec<Line> {
        let me = self.me();
        let line = |heard: &Heard| Line {
            at: heard.time.start as u32,
            who: match heard.speaker {
                Speaker::Me => "Me",
                Speaker::Them => self.other(&heard.time, me).unwrap_or("Them"),
            }
            .into(),
            text: heard.text.clone(),
        };
        self.heard.iter().map(line).collect()
    }

    fn save(&mut self) -> Result<()> {
        let meeting = Saved {
            title: None,
            started: self.started,
            ended: Local::now().timestamp(),
            notes: self.notes.trim().into(),
            lines: self.lines(),
        };
        meeting.write(&self.file)?;
        self.unsaved = false;
        Ok(())
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            notes: self.notes.clone(),
            elapsed: self.clock.elapsed().as_secs(),
            lines: self.lines(),
            warning: self.warning.clone(),
        }
    }
}

impl Saved {
    fn read(file: &Path) -> Result<Self> {
        Ok(serde_json::from_str(&fs::read_to_string(file)?)?)
    }

    /// Writes the file in one step, so a crash never leaves half a meeting.
    fn write(&self, file: &Path) -> Result<()> {
        let part = file.with_extension("part");
        fs::write(&part, serde_json::to_string(self)?)
            .and_then(|()| fs::rename(&part, file))
            .context("could not save the meeting")
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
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
    /// Hears when the last words are saved.
    saved: Receiver<()>,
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
        if Path::new(file).file_name() != Some(OsStr::new(file)) || !file.ends_with(".json") {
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
    let (done, saved) = channel();
    let (app, shared) = (app.clone(), meeting.clone());
    let transcriber = meetings.transcriber.clone();
    app.set_recording(true);
    let _ = app.emit("meeting", &snapshot);
    let seen = Arc::downgrade(&meeting);
    thread::spawn(move || {
        let mut zoom = Zoom::default();
        // Ends when the meeting does.
        while let Some(meeting) = seen.upgrade() {
            let people = zoom.people();
            let mut meeting = meeting.lock().unwrap();
            let at = meeting.clock.elapsed().as_secs_f32();
            meeting.see(at, people);
            drop(meeting);
            thread::sleep(GLANCE);
        }
    });
    let thread = thread::spawn(move || {
        let result = run(&app, &shared, &transcriber, [me, them], stopped);
        let _ = done.send(());
        app.set_recording(false);
        result
    });
    *active = Some(Active {
        meeting,
        stop,
        saved,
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
    let watched = app.get_webview_window("main").is_some();
    let mut clips = clips.into_iter().peekable();
    while let Some(clip) = clips.next() {
        // Drafts triple the work, so they are only for someone watching. A slow
        // computer can also be behind, and then what follows replaces them.
        if !clip.complete && (!watched || clips.peek().is_some()) {
            continue;
        }
        let speech = clip.speech();
        let turns = match clip.complete {
            true => meeting.lock().unwrap().turns(speaker, &speech),
            false => std::iter::once(0..speech.len()).collect(),
        };
        let read = |turn: Range<usize>| Heard {
            speaker,
            time: speech[turn.start].start..speech[turn.end - 1].end,
            // One failed clip shouldn't end the meeting, but it must be visible.
            text: match transcriber.transcribe(clip.audio(turn)) {
                Ok(text) => tidy(&text),
                Err(e) => {
                    eprintln!("meeting: {e:#}");
                    "[could not be transcribed]".into()
                }
            },
        };
        let mut heard: Vec<Heard> = turns.into_iter().map(read).collect();
        heard.retain(|h| !h.text.is_empty());
        let mut meeting = meeting.lock().unwrap();
        meeting.add(speaker, speech[0].start, heard);
        let _ = app.emit("meeting", meeting.snapshot());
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

/// Saves the last words of a meeting when the system ends the app. That happens
/// on the interface's own thread, so unlike `stop` this never waits for it.
pub fn finish(app: &AppHandle) {
    let active = app.state::<Meetings>().active.lock().unwrap().take();
    if let Some(active) = active {
        let _ = active.stop.send(());
        let _ = active.saved.recv_timeout(Duration::from_secs(10));
    }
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
        let mut saved = Saved::read(&path).map_err(text)?;
        saved.title = Some(title);
        saved.write(&path).map_err(text)?;
    }
    *meetings.unnamed.lock().unwrap() = None;
    Ok(())
}

#[derive(Serialize)]
pub struct Past {
    file: String,
    title: Option<String>,
    started: i64,
    ended: i64,
}

/// Saved meetings, newest first.
#[tauri::command(async)]
pub fn past_meetings(meetings: State<Meetings>) -> Vec<Past> {
    let mut past: Vec<Past> = fs::read_dir(&meetings.folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension() == Some(OsStr::new("json")))
        .filter_map(|entry| {
            let saved = Saved::read(&entry.path()).ok()?;
            Some(Past {
                file: entry.file_name().into_string().ok()?,
                title: saved.title,
                started: saved.started,
                ended: saved.ended,
            })
        })
        .collect();
    past.sort_by_key(|meeting| std::cmp::Reverse(meeting.started));
    past
}

#[tauri::command(async)]
pub fn read_meeting(meetings: State<Meetings>, file: String) -> Result<Saved, String> {
    let path = meetings.path(&file).map_err(text)?;
    Saved::read(&path).map_err(text)
}

#[tauri::command(async)]
pub fn delete_meeting(meetings: State<Meetings>, file: String) -> Result<(), String> {
    let path = meetings.path(&file).map_err(text)?;
    fs::remove_file(path).map_err(|e| e.to_string())?;
    let mut unnamed = meetings.unnamed.lock().unwrap();
    if unnamed.as_ref() == Some(&file) {
        *unnamed = None;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcribe::tests::{model_dir, speak};

    fn heard(speaker: Speaker, time: Range<f32>, text: &str) -> Heard {
        Heard {
            speaker,
            time,
            text: text.into(),
        }
    }

    fn who(meeting: &Meeting) -> Vec<String> {
        meeting.lines().into_iter().map(|line| line.who).collect()
    }

    #[test]
    fn saves_notes_and_both_sides_in_time_order() {
        let folder = std::env::temp_dir().join(format!("ekadanta-meeting-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let mut meeting = Meeting::new(&folder);
        meeting.notes = "- Ask about March\n".into();
        let (me, them) = (Speaker::Me, Speaker::Them);
        meeting.add(me, 3.2, vec![heard(me, 3.2..4.0, "Hello.")]);
        meeting.add(me, 70.0, vec![heard(me, 70.0..71.0, "Goodbye.")]);
        meeting.add(them, 65.0, vec![heard(them, 65.0..66.0, "Hi")]);
        // The same clip again, with more in it.
        meeting.add(them, 65.0, vec![heard(them, 65.0..67.0, "Hi there.")]);
        meeting.save().unwrap();

        let mut saved = Saved::read(&meeting.file).unwrap();
        saved.title = Some(one_line("  Budget\nreview "));
        saved.write(&meeting.file).unwrap();
        let saved = Saved::read(&meeting.file).unwrap();
        let files = fs::read_dir(&folder).unwrap().count();
        fs::remove_dir_all(&folder).unwrap();
        assert_eq!(files, 1, "only the meeting itself is left behind");
        assert_eq!(saved.title.as_deref(), Some("Budget review"));
        assert_eq!(saved.notes, "- Ask about March");
        let lines = saved.lines.iter().map(|l| (l.at, &*l.who, &*l.text));
        assert!(lines.eq([
            (3, "Me", "Hello."),
            (65, "Them", "Hi there."),
            (70, "Me", "Goodbye.")
        ]));
    }

    /// The order and the delays are those seen in a real call.
    #[test]
    fn names_whoever_is_speaking() {
        let mut meeting = Meeting::new(Path::new(""));
        let (me, them) = (Speaker::Me, Speaker::Them);
        let see = |meeting: &mut Meeting, at: f32, order: [&str; 3]| {
            meeting.see(at, order.map(String::from).to_vec());
        };
        see(&mut meeting, 0.0, ["Chitra", "Asha", "Bala"]);
        meeting.add(them, 0.5, vec![heard(them, 0.5..5.0, "Shall we start?")]);
        assert_eq!(who(&meeting), ["Bala"]);

        see(&mut meeting, 6.8, ["Chitra", "Bala", "Asha"]);
        meeting.add(me, 6.2, vec![heard(me, 6.2..7.8, "Yes.")]);
        // Zoom still shows Asha, who is the user, when Bala goes on.
        meeting.add(them, 7.9, vec![heard(them, 7.9..8.6, "Good.")]);
        see(&mut meeting, 9.5, ["Chitra", "Asha", "Bala"]);
        assert_eq!(meeting.me(), Some("Asha"));
        assert_eq!(who(&meeting), ["Bala", "Me", "Bala"]);

        see(&mut meeting, 21.0, ["Asha", "Bala", "Chitra"]);
        let speech = [15.0..17.0, 17.5..19.5, 20.3..24.0];
        assert_eq!(meeting.turns(them, &speech), [0..2, 2..3]);
        assert_eq!(meeting.turns(me, &speech).len(), 1);
        meeting.add(them, 20.3, vec![heard(them, 20.3..24.0, "I agree.")]);
        assert_eq!(who(&meeting), ["Bala", "Me", "Bala", "Chitra"]);
    }

    #[test]
    fn learns_the_users_name_from_short_remarks() {
        let mut meeting = Meeting::new(Path::new(""));
        let (me, them) = (Speaker::Me, Speaker::Them);
        for i in 0..5 {
            let t = i as f32 * 20.0;
            meeting.see(t + 1.0, vec!["Asha".into(), "Bala".into()]);
            meeting.add(them, t, vec![heard(them, t..t + 15.0, "So.")]);
            meeting.add(me, t + 15.5, vec![heard(me, t + 15.5..t + 16.5, "Yes.")]);
            meeting.see(t + 16.2, vec!["Bala".into(), "Asha".into()]);
            // Bala is talking again, but Zoom takes longer to show it.
            meeting.add(
                them,
                t + 16.6,
                vec![heard(them, t + 16.6..t + 19.8, "And.")],
            );
        }
        assert_eq!(meeting.me(), Some("Asha"));
        assert!(who(&meeting).iter().all(|who| who == "Me" || who == "Bala"));
    }

    #[test]
    fn says_them_when_nobody_can_tell() {
        let mut meeting = Meeting::new(Path::new(""));
        let (me, them) = (Speaker::Me, Speaker::Them);
        meeting.see(0.0, Vec::new());
        meeting.add(me, 1.0, vec![heard(me, 1.0..4.0, "Hello?")]);
        meeting.add(them, 5.0, vec![heard(them, 5.0..8.0, "Hi.")]);
        assert_eq!(who(&meeting), ["Me", "Them"]);
        // Once the names have been seen, a call of two leaves no doubt.
        meeting.see(20.0, vec!["Bala".into(), "Asha".into()]);
        meeting.add(me, 20.0, vec![heard(me, 20.0..24.0, "Better?")]);
        assert_eq!(who(&meeting), ["Me", "Bala", "Me"]);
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
            .map(|clip| {
                assert!(clip.complete, "too short for a draft");
                let speech = clip.speech();
                let text = transcriber.transcribe(clip.audio(0..speech.len()));
                (speech[0].start, text.unwrap())
            })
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
