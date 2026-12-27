//! The shortcut that starts and ends a dictation, and Esc to cancel one.

use crate::{
    dictation::{Event, Events},
    settings::Store,
};
use anyhow::{anyhow, ensure, Result};
use tauri::{AppHandle, Manager};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};

pub const DEFAULT: &str = "control+shift+Space";

fn escape() -> Shortcut {
    Shortcut::new(None, Code::Escape)
}

fn parse(shortcut: &str) -> Result<Shortcut> {
    let shortcut: Shortcut = shortcut
        .parse()
        .map_err(|_| anyhow!("That key can't be used in a shortcut"))?;
    // Anything less would take an ordinary key away from every other app.
    let function_key = shortcut
        .key
        .to_string()
        .strip_prefix('F')
        .is_some_and(|n| n.parse::<u8>().is_ok());
    let strong = Modifiers::CONTROL | Modifiers::ALT | Modifiers::SUPER;
    ensure!(
        function_key || shortcut.mods.intersects(strong),
        if cfg!(target_os = "macos") {
            "Add Control, Option or Command, or use a function key"
        } else {
            "Add Ctrl, Alt or Win, or use a function key"
        }
    );
    Ok(shortcut)
}

/// The keys held along with the chosen shortcut's main one.
pub fn modifiers(app: &AppHandle) -> Modifiers {
    parse(&app.state::<Store>().get().shortcut).map_or(Modifiers::empty(), |s| s.mods)
}

fn listen(app: &AppHandle, shortcut: Shortcut) -> Result<()> {
    app.global_shortcut()
        .on_shortcut(shortcut, |app, _, event| {
            app.state::<Events>().send(match event.state {
                ShortcutState::Pressed => Event::Pressed,
                ShortcutState::Released => Event::Released,
            })
        })
        .map_err(|e| anyhow!("Another app may be using that shortcut ({e})"))
}

/// Listens for the chosen shortcut, if it isn't already.
pub fn resume(app: &AppHandle) -> Result<()> {
    let shortcut = parse(&app.state::<Store>().get().shortcut)?;
    if app.global_shortcut().is_registered(shortcut) {
        return Ok(());
    }
    listen(app, shortcut)
}

/// While dictating, Esc cancels. The active app doesn't get to see it.
pub fn listen_for_escape(app: &AppHandle, listening: bool) {
    let shortcuts = app.global_shortcut();
    let result = match listening {
        true => shortcuts.on_shortcut(escape(), |app, _, event| {
            if event.state == ShortcutState::Pressed {
                app.state::<Events>().send(Event::Dismissed);
            }
        }),
        false => shortcuts.unregister(escape()),
    };
    if let Err(e) = result {
        eprintln!("escape: {e}");
    }
}

/// Lets go of the shortcut so the window can see which keys are pressed, or
/// takes it back.
#[tauri::command(async)]
pub fn record_shortcut(app: AppHandle, recording: bool) -> Result<(), String> {
    let result = match recording {
        true => parse(&app.state::<Store>().get().shortcut)
            .and_then(|current| Ok(app.global_shortcut().unregister(current)?)),
        false => resume(&app),
    };
    result.map_err(|e| e.to_string())
}

/// Called while recording, so no other shortcut is registered.
#[tauri::command(async)]
pub fn set_shortcut(app: AppHandle, shortcut: String) -> Result<(), String> {
    parse(&shortcut)
        .and_then(|new| listen(&app, new))
        .and_then(|()| app.state::<Store>().change(|s| s.shortcut = shortcut))
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_shortcuts_that_leave_typing_alone() {
        for good in [DEFAULT, "alt+Space", "super+shift+KeyD", "F5", "shift+F13"] {
            assert!(parse(good).is_ok(), "{good}");
        }
        for bad in [
            "KeyA",
            "shift+KeyA",
            "Escape",
            "shift+control",
            "",
            "control+Nope",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
