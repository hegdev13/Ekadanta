//! Hold the shortcut, speak, release: the text is typed into the active app.
//! The pill shows the words while you speak.
//! Or, in toggle mode, press it once to start and again to stop.

use crate::{
    audio::{loudness, MicrophoneSetting, Recording, Source},
    overlay::{self, State},
    tidy::tidy,
    transcribe::{Live, Transcriber},
    App, Status,
};
use anyhow::{bail, Result};
use arboard::Clipboard;
use enigo::{Direction, Enigo, Key, Keyboard, Settings};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::PathBuf,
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

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Listen while the shortcut is held.
    Hold,
    /// Press once to start and again to stop.
    Toggle,
}

/// The chosen mode, remembered between launches.
pub struct ModeSetting {
    file: PathBuf,
    mode: Mutex<Mode>,
}

impl ModeSetting {
    pub fn load(file: PathBuf) -> Self {
        let mode = match fs::read_to_string(&file).as_deref() {
            Ok("Toggle") => Mode::Toggle,
            _ => Mode::Hold,
        };
        Self {
            file,
            mode: Mutex::new(mode),
        }
    }
}

pub enum Event {
    Pressed,
    Released,
    /// The pill's cross was clicked.
    Dismissed,
}

/// Lets the pill's cross reach the dictation thread.
pub struct Events(pub Mutex<Sender<Event>>);

/// A dictation in progress.
struct Session {
    source: Source,
    recording: Recording,
    live: Live,
    began: Instant,
    checked: Instant,
    /// Whether the microphone has started sending sound.
    awake: bool,
    level: f32,
    loudest: f32,
    /// Whether the press that started this has been let go.
    let_go: bool,
}

impl Session {
    fn start(source: Source, transcriber: &Transcriber) -> Result<Self> {
        // The microphone comes first, so no words are missed.
        let recording = Recording::start(source.clone())?;
        Ok(Self {
            source,
            recording,
            live: Live::new(transcriber.clone()),
            began: Instant::now(),
            checked: Instant::now(),
            awake: false,
            level: 0.0,
            loudest: 0.0,
            let_go: false,
        })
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

    /// Blocks until the text is ready.
    fn finish(mut self) -> Result<String> {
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
        let text = tidy(&self.live.finish()?);
        // Never log the words themselves.
        eprintln!(
            "dictation: {seconds:.1}s, loudest {:.2}, {} characters after {:?}",
            self.loudest,
            text.len(),
            stopped.elapsed()
        );
        Ok(text)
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
                // Windows repeats "pressed" while the keys are held.
                Event::Pressed if session.is_some() => {}
                Event::Pressed => {
                    if !app.model_ready() {
                        app.show_window();
                        continue;
                    }
                    let source = app
                        .state::<MicrophoneSetting>()
                        .source(Source::QuickMicrophone);
                    match Session::start(source, &transcriber) {
                        Ok(new) => {
                            notice = None;
                            app.set_status(Status::Ready); // clears an earlier error
                            app.set_recording(true);
                            show(&app, session.insert(new));
                        }
                        Err(e) => app.report_error(&e),
                    }
                }
                Event::Released => {
                    // Toggling stops on the second release, not the second
                    // press, so the keys are up before any text is typed.
                    let mode = *app.state::<ModeSetting>().mode.lock().unwrap();
                    if let Some(session) = &mut session {
                        let first = !std::mem::replace(&mut session.let_go, true);
                        if mode == Mode::Toggle && first {
                            continue;
                        }
                    }
                    let Some(mut done) = session.take() else {
                        continue;
                    };
                    app.set_recording(false);
                    let _ = overlay::show(&app, State::Transcribing, &done.live.text());
                    match done.finish() {
                        Ok(text) if text.is_empty() => {
                            let _ = overlay::show(&app, State::NoSpeech, "");
                            notice = Some(Instant::now() + NOTICE);
                        }
                        Ok(text) => {
                            app.rest_pill();
                            if let Err(e) = insert(&app, text) {
                                app.report_error(&e);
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
                    if session.take().is_some() {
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
    if let Err(e) = overlay::show(app, state, &session.live.text()) {
        eprintln!("pill: {e:#}");
    }
}

/// The pill's cross: throws away the dictation in progress, or hides the pill.
#[tauri::command]
pub fn dismiss_pill(events: Managed<Events>) {
    let _ = events.0.lock().unwrap().send(Event::Dismissed);
}

/// Types into the active app. The clipboard is left alone, because macOS asks
/// for permission before an app may read it. If typing isn't allowed yet, the
/// text goes to the clipboard instead.
fn insert(app: &AppHandle, mut text: String) -> Result<()> {
    // So the next dictation doesn't run into this one.
    text.push(' ');
    // macOS only allows keyboard layout lookups on the main thread.
    let (tx, rx) = channel();
    let typed = text.clone();
    app.run_on_main_thread(move || {
        let _ = tx.send(type_text(&typed));
    })?;
    if let Err(e) = rx.recv()? {
        Clipboard::new()?.set_text(text)?;
        return Err(e.context(TYPING_BLOCKED));
    }
    Ok(())
}

fn type_text(text: &str) -> Result<()> {
    let mut enigo = Enigo::new(&Settings::default())?;
    // The shortcut's own keys may still be down.
    enigo.key(Key::Shift, Direction::Release)?;
    enigo.key(Key::Control, Direction::Release)?;
    Ok(enigo.text(text)?)
}

#[tauri::command]
pub fn dictation_mode(setting: Managed<ModeSetting>) -> Mode {
    *setting.mode.lock().unwrap()
}

#[tauri::command]
pub fn set_dictation_mode(setting: Managed<ModeSetting>, mode: Mode) -> Result<(), String> {
    *setting.mode.lock().unwrap() = mode;
    fs::write(&setting.file, format!("{mode:?}")).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_the_mode() {
        let file = std::env::temp_dir().join(format!("ekadanta-mode-{}", std::process::id()));
        let load = || *ModeSetting::load(file.clone()).mode.lock().unwrap();
        assert_eq!(load(), Mode::Hold, "the default");
        for mode in [Mode::Toggle, Mode::Hold] {
            fs::write(&file, format!("{mode:?}")).unwrap();
            assert_eq!(load(), mode);
        }
        fs::remove_file(&file).unwrap();
    }
}
