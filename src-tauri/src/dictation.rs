//! Hold the shortcut, speak, release: the text is typed into the active app.
//! The pill shows the words while you speak.
//! Or, in toggle mode, press it once to start and again to stop.

use crate::{
    audio::{loudness, Recording, Source},
    history,
    overlay::{self, State},
    settings::{Mode, Store},
    shortcut,
    tidy::tidy_words,
    transcribe::{join, Live, Transcriber, Word},
    typing::{self, Typed},
    App, Status,
};
use anyhow::{bail, Result};
use arboard::Clipboard;
use std::{
    sync::{
        mpsc::{channel, RecvTimeoutError, Sender},
        Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, State as Managed};

/// How often the pill updates.
const TICK: Duration = Duration::from_millis(70);
/// How often to check that the microphone is still the right one.
const CHECK_INTERVAL: Duration = Duration::from_millis(500);
/// How long the built-in microphone may be silent before trying the default.
const PATIENCE: Duration = Duration::from_millis(1000);
/// The level above which someone is probably still talking, and how much longer
/// to listen then.
const SPEAKING: f32 = 0.4;
const LAST_WORD: Duration = Duration::from_millis(200);
const NOTICE: Duration = Duration::from_millis(1200);

#[cfg(target_os = "macos")]
pub const MICROPHONE_BLOCKED: &str =
    "No sound is reaching Ekadanta. Allow it in System Settings > \
     Privacy & Security > Microphone, then try again";
#[cfg(windows)]
pub const MICROPHONE_BLOCKED: &str =
    "No sound is reaching Ekadanta. Check that your microphone isn't \
     muted, and allow it in Settings > Privacy & security > Microphone";

#[cfg(target_os = "macos")]
const TYPING_BLOCKED: &str = "Your text is on the clipboard. To let Ekadanta type for you, \
     open System Settings > Privacy & Security > Device Control and Data Access \
     (called Accessibility before macOS 27). If Ekadanta is already on there, \
     remove it with the minus button and add it again";
#[cfg(windows)]
const TYPING_BLOCKED: &str = "Ekadanta couldn't type here. Your text is on the clipboard";

pub enum Event {
    Pressed,
    Released,
    /// The pill's cross was clicked, or Esc was pressed.
    Dismissed,
}

/// Reaches the dictation thread.
pub struct Events(Mutex<Sender<Event>>);

impl Events {
    pub fn new(sender: Sender<Event>) -> Self {
        Self(Mutex::new(sender))
    }

    pub fn send(&self, event: Event) {
        let _ = self.0.lock().unwrap().send(event);
    }
}

/// A dictation in progress.
struct Session {
    source: Source,
    recording: Recording,
    live: Live,
    /// Whether to read the words out while they are being said.
    live_words: bool,
    began: Instant,
    checked: Instant,
    /// Whether the microphone has started sending sound.
    awake: bool,
    level: f32,
    loudest: f32,
    /// Whether the press that started this has been let go.
    let_go: bool,
    /// The words already in the active app, if they are typed while speaking.
    typed: Option<Typed>,
}

impl Session {
    fn start(source: Source, live_words: bool, transcriber: &Transcriber) -> Result<Self> {
        // The microphone comes first, so no words are missed.
        let recording = Recording::start(source.clone())?;
        Ok(Self {
            source,
            recording,
            live: Live::new(transcriber),
            live_words,
            began: Instant::now(),
            checked: Instant::now(),
            awake: false,
            level: 0.0,
            loudest: 0.0,
            let_go: false,
            typed: None,
        })
    }

    /// Types the words so far, or returns them for the pill to show if they
    /// can't be typed yet. Nothing, if the user doesn't want to see them.
    fn text(&mut self) -> String {
        if !self.live_words {
            return String::new();
        }
        let text = self.live.text();
        match &mut self.typed {
            Some(typed) => match typed.follow(&self.live.steady()) {
                true => String::new(),
                false => text,
            },
            None => text,
        }
    }

    fn collect(&mut self) {
        let audio = self.recording.take();
        if audio.samples.is_empty() {
            return;
        }
        // Bluetooth microphones send pure silence while they wake up.
        self.awake |= !audio.is_blocked();
        self.level = loudness(&audio.samples);
        self.loudest = self.loudest.max(self.level);
        if let Err(e) = self.live.push(audio) {
            eprintln!("dictation: {e:#}");
        }
    }

    /// Reopens the microphone if it changed, or tries another if it is dead.
    fn check(&mut self) {
        if self.checked.elapsed() < CHECK_INTERVAL {
            return;
        }
        self.checked = Instant::now();
        // The built-in microphone is off while a laptop's lid is closed.
        let dead = !self.awake
            && self.source == Source::QuickMicrophone
            && self.began.elapsed() > PATIENCE;
        if dead {
            self.source = Source::Microphone;
        }
        if dead || self.recording.is_stale() {
            // Until reopening works, keep what there is.
            if let Ok(new) = Recording::start(self.source.clone()) {
                eprintln!("dictation: microphone changed, reopened");
                self.collect();
                self.recording = new;
            }
        }
    }

    /// Blocks until every word is there.
    fn finish(mut self) -> Result<Vec<Word>> {
        // People often let go while finishing the last word.
        if self.level > SPEAKING {
            thread::sleep(LAST_WORD);
        }
        self.recording.stop();
        self.collect();
        let seconds = self.began.elapsed().as_secs_f32();
        // A quick press can end before the microphone wakes up.
        if !self.awake && seconds > 3.0 {
            bail!(MICROPHONE_BLOCKED);
        }
        let stopped = Instant::now();
        let words = self.live.finish()?;
        // Never log the words themselves.
        eprintln!(
            "dictation: {seconds:.1}s, loudest {:.2}, {} words after {:?}",
            self.loudest,
            words.len(),
            stopped.elapsed()
        );
        Ok(words)
    }
}

/// Runs on its own thread, so opening the microphone never blocks the interface.
pub fn start(app: AppHandle, transcriber: Transcriber) -> Sender<Event> {
    let (tx, rx) = channel();
    thread::spawn(move || {
        let mut session: Option<Session> = None;
        // While "No speech heard" is on the pill, when to take it away.
        let mut notice: Option<Instant> = None;
        loop {
            // While recording, wake up regularly to update the pill.
            let wait = match (&session, notice) {
                (Some(_), _) => Some(TICK),
                (None, Some(end)) => Some(end.saturating_duration_since(Instant::now())),
                (None, None) => None,
            };
            let event = match wait {
                Some(wait) => match rx.recv_timeout(wait) {
                    Err(RecvTimeoutError::Timeout) => {
                        if let Some(session) = &mut session {
                            session.collect();
                            show(&app, session);
                            session.check();
                        } else {
                            notice = None;
                            app.rest_pill();
                        }
                        continue;
                    }
                    event => event.ok(),
                },
                None => rx.recv().ok(),
            };
            let Some(event) = event else { return };
            match event {
                Event::Pressed if session.is_some() => {
                    // Windows repeats "pressed" while the keys are held.
                    if let Some(typed) = session.as_mut().and_then(|s| s.typed.as_mut()) {
                        typed.pause();
                    }
                }
                Event::Pressed => {
                    if !app.model_ready() {
                        app.show_window();
                        continue;
                    }
                    let settings = app.state::<Store>().get();
                    let source = Source::chosen(settings.microphone, Source::QuickMicrophone);
                    match Session::start(source, settings.live_words, &transcriber) {
                        Ok(new) => {
                            notice = None;
                            app.set_status(Status::Ready); // clears an earlier error
                            app.set_recording(true);
                            show(&app, session.insert(new));
                            shortcut::listen_for_escape(&app, true);
                        }
                        Err(e) => app.report_error(&e),
                    }
                }
                Event::Released => {
                    // Toggling stops on the second release, not the second
                    // press, so the keys are up before any text is typed.
                    let mode = app.state::<Store>().get().mode;
                    if let Some(session) = &mut session {
                        let first = !std::mem::replace(&mut session.let_go, true);
                        if mode == Mode::Toggle && first {
                            // While the shortcut is held, typing could set off
                            // commands, so holding it to speak shows the words
                            // on the pill instead.
                            if session.live_words && typing::can_follow() {
                                session.typed = Some(Typed::new());
                            }
                            continue;
                        }
                    }
                    let Some(mut done) = session.take() else {
                        continue;
                    };
                    shortcut::listen_for_escape(&app, false);
                    app.set_recording(false);
                    let _ = overlay::show(&app, State::Transcribing, &done.text());
                    let mut typed = done.typed.take();
                    if let Some(typed) = &mut typed {
                        typed.resume();
                    }
                    let words = done.finish();
                    let text = words.map(|words| (join(&tidy_words(&words, true)), words));
                    match text {
                        Ok((text, _)) if text.is_empty() => {
                            take_back(typed);
                            let _ = overlay::show(&app, State::NoSpeech, "");
                            notice = Some(Instant::now() + NOTICE);
                        }
                        Ok((text, words)) => {
                            app.rest_pill();
                            let typed = insert(&app, typed, &words, &text);
                            history::add(&app, &text);
                            match typed {
                                Ok(true) => {}
                                Ok(false) => {
                                    let _ = overlay::show(&app, State::Copied, "");
                                    notice = Some(Instant::now() + NOTICE);
                                }
                                Err(e) => app.report_error(&e),
                            }
                        }
                        Err(e) => {
                            app.rest_pill();
                            app.report_error(&e);
                        }
                    }
                }
                Event::Dismissed => {
                    notice = None;
                    if let Some(mut session) = session.take() {
                        if let Some(typed) = &mut session.typed {
                            typed.pause();
                            typed.resume();
                        }
                        take_back(session.typed);
                        shortcut::listen_for_escape(&app, false);
                        app.set_recording(false);
                        app.rest_pill();
                    } else {
                        overlay::hide(&app);
                    }
                }
            }
        }
    });
    tx
}

/// Dictation still works without the pill.
fn show(app: &AppHandle, session: &mut Session) {
    let state = match session.awake {
        true => State::Listening(session.level),
        false => State::Starting,
    };
    if let Err(e) = overlay::show(app, state, &session.text()) {
        eprintln!("pill: {e:#}");
    }
}

/// The pill's cross: throws away the dictation in progress, or hides the pill.
#[tauri::command]
pub fn dismiss_pill(events: Managed<Events>) {
    events.send(Event::Dismissed);
}

/// Types into the active app, or finishes what is there already. The clipboard
/// is left alone, because macOS asks for permission before an app may read it.
/// If typing isn't allowed yet, or nothing there takes text, the text goes to
/// the clipboard instead. Returns whether it was typed.
fn insert(app: &AppHandle, typed: Option<Typed>, words: &[Word], text: &str) -> Result<bool> {
    // So the next dictation doesn't run into this one.
    let text = format!("{text} ");
    let held = shortcut::modifiers(app);
    let result = match typed {
        Some(typed) => typed.finish(words, held),
        None => typing::insert(&text, held),
    };
    match result {
        Ok(true) => Ok(true),
        Ok(false) => {
            Clipboard::new()?.set_text(text)?;
            Ok(false)
        }
        Err(e) => {
            Clipboard::new()?.set_text(text)?;
            Err(e.context(TYPING_BLOCKED))
        }
    }
}

/// Removes what was typed while speaking, if the cursor is still there.
fn take_back(typed: Option<Typed>) {
    if let Some(Err(e)) = typed.map(Typed::remove) {
        eprintln!("typing: {e:#}");
    }
}
