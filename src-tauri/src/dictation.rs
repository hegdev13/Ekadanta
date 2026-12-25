//! Hold the shortcut, speak, release: the text is pasted into the active app.

use crate::{audio::Recording, transcribe::Transcriber, App};
use anyhow::{Context, Result};
use arboard::Clipboard;
use enigo::{Direction, Enigo, Key, Keyboard, Settings};
use std::{
    sync::mpsc::{channel, Sender},
    thread,
    time::Duration,
};
use tauri::AppHandle;

pub enum Shortcut {
    Pressed,
    Released,
}

/// Runs on its own thread, so opening the microphone never blocks the interface.
pub fn start(app: AppHandle, transcriber: Transcriber) -> Sender<Shortcut> {
    let (tx, rx) = channel();
    thread::spawn(move || {
        let mut recording: Option<Recording> = None;
        for event in rx {
            match event {
                // Windows repeats "pressed" while the keys are held.
                Shortcut::Pressed if recording.is_some() => {}
                Shortcut::Pressed => {
                    if !app.model_ready() {
                        app.show_window();
                        continue;
                    }
                    transcriber.preload();
                    match Recording::from_microphone() {
                        Ok(r) => {
                            recording = Some(r);
                            app.set_listening(true);
                        }
                        Err(e) => app.report_error(&e),
                    }
                }
                Shortcut::Released => {
                    let Some(r) = recording.take() else { continue };
                    let audio = r.stop();
                    app.set_listening(false);
                    let result = transcriber.transcribe(audio).and_then(|text| {
                        if text.is_empty() {
                            return Ok(());
                        }
                        paste(&app, text)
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

/// Pastes through the clipboard, then puts the previous clipboard text back.
/// If pasting isn't allowed yet, the text stays on the clipboard.
fn paste(app: &AppHandle, text: String) -> Result<()> {
    let mut clipboard = Clipboard::new()?;
    let previous = clipboard.get_text().ok();
    clipboard.set_text(&text)?;

    // macOS only allows keyboard layout lookups on the main thread.
    let (tx, rx) = channel();
    app.run_on_main_thread(move || {
        let _ = tx.send(press_paste());
    })?;
    rx.recv()?.context(
        "Your text is on the clipboard. To let Ekadanta paste for you, allow it in \
         System Settings > Privacy & Security > Accessibility",
    )?;

    // Give the app time to read the clipboard before restoring it.
    thread::sleep(Duration::from_millis(400));
    if let Some(previous) = previous {
        if clipboard.get_text().is_ok_and(|now| now == text) {
            clipboard.set_text(previous)?;
        }
    }
    Ok(())
}

fn press_paste() -> Result<()> {
    #[cfg(target_os = "macos")]
    let (modifier, v) = (Key::Meta, Key::Unicode('v'));
    #[cfg(windows)]
    let (modifier, v) = (Key::Control, Key::V);

    let mut enigo = Enigo::new(&Settings::default())?;
    // The shortcut's own keys may still be down.
    enigo.key(Key::Shift, Direction::Release)?;
    enigo.key(Key::Control, Direction::Release)?;
    enigo.key(modifier, Direction::Press)?;
    let pasted = enigo.key(v, Direction::Click);
    enigo.key(modifier, Direction::Release)?;
    Ok(pasted?)
}
