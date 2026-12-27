//! The latest dictations, kept on this computer only if the user asks for it.

use crate::settings::Store;
use anyhow::Result;
use arboard::Clipboard;
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf, sync::Mutex};
use tauri::{AppHandle, Emitter, Manager, State};

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Dictation {
    /// Seconds since 1970.
    at: i64,
    text: String,
}

/// Oldest first.
pub struct History {
    file: PathBuf,
    all: Mutex<Vec<Dictation>>,
}

impl History {
    pub fn load(file: PathBuf) -> Self {
        let saved = fs::read_to_string(&file).ok();
        let all = saved.and_then(|s| serde_json::from_str(&s).ok());
        Self {
            file,
            all: Mutex::new(all.unwrap_or_default()),
        }
    }

    /// Keeps the last `limit` dictations, or all of them.
    fn add(&self, at: i64, text: &str, limit: Option<usize>) -> Result<()> {
        let mut all = self.all.lock().unwrap();
        all.push(Dictation {
            at,
            text: text.into(),
        });
        let extra = all.len().saturating_sub(limit.unwrap_or(usize::MAX));
        all.drain(..extra);
        // In one step, so a crash never leaves half a file.
        let part = self.file.with_extension("part");
        fs::write(&part, serde_json::to_string(&*all)?)?;
        Ok(fs::rename(&part, &self.file)?)
    }
}

pub fn add(app: &AppHandle, text: &str) {
    let settings = app.state::<Store>().get();
    if !settings.keep_dictations {
        return;
    }
    let now = Local::now().timestamp();
    if let Err(e) = app.state::<History>().add(now, text, settings.keep_last) {
        eprintln!("history: {e}");
    }
    let _ = app.emit("dictations", ());
}

/// Newest first. A lower limit hides the older ones; they go for good with the
/// next dictation.
#[tauri::command]
pub fn dictations(history: State<History>, store: State<Store>) -> Vec<Dictation> {
    let limit = store.get().keep_last.unwrap_or(usize::MAX);
    let all = history.all.lock().unwrap();
    all.iter().rev().take(limit).cloned().collect()
}

#[tauri::command]
pub fn delete_dictations(history: State<History>) -> Result<(), String> {
    let mut all = history.all.lock().unwrap();
    if !all.is_empty() {
        fs::remove_file(&history.file).map_err(|e| e.to_string())?;
        all.clear();
    }
    Ok(())
}

#[tauri::command(async)]
pub fn copy_text(text: String) -> Result<(), String> {
    Clipboard::new()
        .and_then(|mut clipboard| clipboard.set_text(text))
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_latest_dictations() {
        let file = std::env::temp_dir().join(format!("ekadanta-history-{}", std::process::id()));
        let texts = || -> Vec<String> {
            let history = History::load(file.clone());
            let all = history.all.lock().unwrap();
            all.iter().map(|d| d.text.clone()).collect()
        };
        let history = History::load(file.clone());
        for (at, text) in ["one", "two\nlines", "three"].into_iter().enumerate() {
            history.add(at as i64, text, None).unwrap();
        }
        assert_eq!(texts(), ["one", "two\nlines", "three"]);
        history.add(3, "four", Some(2)).unwrap();
        assert_eq!(texts(), ["three", "four"]);
        fs::remove_file(&file).unwrap();
        assert!(texts().is_empty());
    }
}
