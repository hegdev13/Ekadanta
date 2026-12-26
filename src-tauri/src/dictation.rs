//! Hold the shortcut, speak, release: the text is typed into the active app.
//! Or, in toggle mode, press it once to start and again to stop.

use crate::{
    audio::{Recording, Source},
    overlay::{self, State},
    transcribe::{Audio, Transcriber},
    App, Status,
};
use anyhow::Result;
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
    time::Duration,
};
use tauri::{AppHandle, Manager, State as Managed};

const LEVEL_INTERVAL: Duration = Duration::from_millis(70);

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

pub enum Shortcut {
    Pressed,
    Released,
}

/// Runs on its own thread, so opening the microphone never blocks the interface.
pub fn start(app: AppHandle, transcriber: Transcriber) -> Sender<Shortcut> {
    let (tx, rx) = channel();
    thread::spawn(move || {
        let mut recording: Option<Recording> = None;
        // Sound from before the microphone was reopened.
        let mut earlier = Audio::default();
        // Whether the microphone has started sending sound.
        let mut live = false;
        // Whether the press that started the recording has been let go.
        let mut let_go = false;
        loop {
            // While recording, wake up regularly to move the level bars.
            let event = match &recording {
                Some(r) => match rx.recv_timeout(LEVEL_INTERVAL) {
                    Err(RecvTimeoutError::Timeout) => {
                        live |= r.is_live();
                        let state = match live {
                            true => State::Listening(r.level()),
                            false => State::Starting,
                        };
                        let _ = overlay::show(&app, state);
                        // Until reopening works, keep what there is.
                        if r.is_stale() {
                            if let Ok(new) = Recording::start(Source::Microphone) {
                                eprintln!("dictation: microphone changed, reopened");
                                if let Some(old) = recording.replace(new) {
                                    keep(&mut earlier, old.stop());
                                }
                            }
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
                Shortcut::Pressed if recording.is_some() => {}
                Shortcut::Pressed => {
                    if !app.model_ready() {
                        app.show_window();
                        continue;
                    }
                    transcriber.preload();
                    match Recording::start(Source::Microphone) {
                        Ok(r) => {
                            recording = Some(r);
                            (let_go, live) = (false, false);
                            app.set_status(Status::Ready); // clears an earlier error
                            app.set_recording(true);
                            // Dictation still works without the indicator.
                            if let Err(e) = overlay::show(&app, State::Starting) {
                                eprintln!("overlay: {e}");
                            }
                        }
                        Err(e) => app.report_error(&e),
                    }
                }
                Shortcut::Released => {
                    // Toggling stops on the second release, not the second
                    // press, so the keys are up before any text is typed.
                    let mode = *app.state::<ModeSetting>().mode.lock().unwrap();
                    if mode == Mode::Toggle && !std::mem::replace(&mut let_go, true) {
                        continue;
                    }
                    let Some(r) = recording.take() else { continue };
                    let latest = r.stop();
                    app.set_recording(false);
                    // Never log the words themselves.
                    let heard = latest.describe();
                    let mut audio = std::mem::take(&mut earlier);
                    keep(&mut audio, latest);
                    // A quick press can end before the microphone wakes up.
                    if audio.is_blocked() && audio.seconds() > 3.0 {
                        eprintln!("dictation: {heard}, no sound at all");
                        app.rest_pill();
                        app.report_error(&anyhow::anyhow!(MICROPHONE_BLOCKED));
                        continue;
                    }
                    let _ = overlay::show(&app, State::Transcribing);
                    let text = transcriber.transcribe(audio);
                    match &text {
                        Ok(text) => eprintln!("dictation: {heard}, {} characters", text.len()),
                        Err(_) => eprintln!("dictation: {heard}, failed"),
                    }
                    if text.as_ref().is_ok_and(|text| text.is_empty()) {
                        let _ = overlay::show(&app, State::NoSpeech);
                        thread::sleep(Duration::from_millis(1200));
                    }
                    app.rest_pill();
                    let result = text.and_then(|text| {
                        if text.is_empty() {
                            return Ok(());
                        }
                        insert(&app, text)
                    });
                    if let Err(e) = result {
                        app.report_error(&e);
                    }
                }
            }
        }
    });
    tx
}

fn keep(audio: &mut Audio, next: Audio) {
    if let Err(e) = audio.append(next) {
        eprintln!("dictation: {e:#}");
    }
}

/// Types into the active app. The clipboard is left alone, because macOS asks
/// for permission before an app may read it. If typing isn't allowed yet, the
/// text goes to the clipboard instead.
fn insert(app: &AppHandle, text: String) -> Result<()> {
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
