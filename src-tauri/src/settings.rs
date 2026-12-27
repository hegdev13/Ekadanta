//! What the user chose in the window, remembered between launches.

use crate::{install_model, shortcut};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf, sync::Mutex};
use tauri::{AppHandle, State};

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Listen while the shortcut is held.
    Hold,
    /// Press once to start and again to stop.
    Toggle,
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    English,
    /// Mixed Hindi and English, written in English letters. Has its own model.
    Hinglish,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub language: Language,
    pub shortcut: String,
    pub mode: Mode,
    /// None picks one automatically.
    pub microphone: Option<String>,
    /// Show the words while speaking.
    pub live_words: bool,
    /// Offer to take notes when a call starts.
    pub offer_notes: bool,
    pub keep_dictations: bool,
    /// How many dictations to keep; None keeps all.
    pub keep_last: Option<usize>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::English,
            shortcut: shortcut::DEFAULT.into(),
            mode: Mode::Hold,
            microphone: None,
            live_words: true,
            offer_notes: true,
            keep_dictations: false,
            keep_last: Some(10),
        }
    }
}

pub struct Store {
    file: PathBuf,
    settings: Mutex<Settings>,
}

impl Store {
    pub fn load(file: PathBuf) -> Self {
        let settings = match fs::read_to_string(&file) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => {
                // Earlier versions kept these two in files of their own.
                let old = |name| fs::read_to_string(file.with_file_name(name)).ok();
                let mut settings = Settings::default();
                if old("dictation-mode").as_deref() == Some("Toggle") {
                    settings.mode = Mode::Toggle;
                }
                settings.microphone = old("microphone").filter(|id| !id.is_empty());
                settings
            }
        };
        Self {
            file,
            settings: Mutex::new(settings),
        }
    }

    pub fn get(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }

    pub fn change(&self, change: impl FnOnce(&mut Settings)) -> Result<()> {
        let mut settings = self.settings.lock().unwrap();
        change(&mut settings);
        Ok(fs::write(
            &self.file,
            serde_json::to_string_pretty(&*settings)?,
        )?)
    }
}

#[tauri::command]
pub fn settings(store: State<Store>) -> Settings {
    store.get()
}

/// Everything but the shortcut, which has to be tried first: see `set_shortcut`.
#[tauri::command]
pub fn change_settings(
    app: AppHandle,
    store: State<Store>,
    settings: Settings,
) -> Result<(), String> {
    let new_language = settings.language != store.get().language;
    store
        .change(|current| {
            let shortcut = std::mem::take(&mut current.shortcut);
            *current = Settings {
                shortcut,
                ..settings
            };
        })
        .map_err(|e| e.to_string())?;
    if new_language {
        install_model(app);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_settings_and_takes_over_old_ones() {
        let folder = std::env::temp_dir().join(format!("ekadanta-settings-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let load = || Store::load(folder.join("settings.json"));
        assert_eq!(load().get(), Settings::default());

        fs::write(folder.join("dictation-mode"), "Toggle").unwrap();
        fs::write(folder.join("microphone"), "coreaudio:a").unwrap();
        assert_eq!(load().get().mode, Mode::Toggle);
        assert_eq!(load().get().microphone.as_deref(), Some("coreaudio:a"));

        load()
            .change(|s| (s.keep_last, s.mode) = (None, Mode::Hold))
            .unwrap();
        assert_eq!(
            (load().get().keep_last, load().get().mode),
            (None, Mode::Hold)
        );

        // A file from another version keeps what it can.
        fs::write(folder.join("settings.json"), r#"{"mode":"toggle","new":1}"#).unwrap();
        assert_eq!(load().get().mode, Mode::Toggle);
        assert_eq!(load().get().keep_last, Some(10));
        fs::remove_dir_all(&folder).unwrap();
    }
}
