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
    /// Mixed Hindi and English, each written in its own script.
    Hinglish,
}

/// What reads English speech. Hindi is always read by TinyASR.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpeechModel {
    /// Small and quick: words appear about half a second after they are said.
    Tinyasr,
    /// More accurate on Indian English, and slower to show words.
    Parakeet,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub language: Language,
    pub model: SpeechModel,
    /// Words the models should favour, before the built-in ones.
    pub words: Vec<String>,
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
    /// Shows mock-ups of features still being designed.
    pub previews: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::English,
            model: SpeechModel::Tinyasr,
            words: Vec::new(),
            shortcut: shortcut::DEFAULT.into(),
            mode: Mode::Hold,
            microphone: None,
            live_words: true,
            offer_notes: true,
            keep_dictations: false,
            keep_last: Some(10),
            previews: false,
        }
    }
}

pub struct Store {
    file: PathBuf,
    settings: Mutex<Settings>,
}

impl Store {
    pub fn load(file: PathBuf) -> Self {
        let saved = fs::read_to_string(&file).ok();
        let settings = saved.and_then(|s| serde_json::from_str(&s).ok());
        Self {
            file,
            settings: Mutex::new(settings.unwrap_or_default()),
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
    let old = store.get();
    let reading = (&old.language, &old.model, &old.words);
    let new_reading = reading != (&settings.language, &settings.model, &settings.words);
    store
        .change(|current| {
            let shortcut = std::mem::take(&mut current.shortcut);
            *current = Settings {
                shortcut,
                ..settings
            };
        })
        .map_err(|e| e.to_string())?;
    if new_reading {
        install_model(app);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_settings() {
        let folder = std::env::temp_dir().join(format!("ekadanta-settings-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let load = || Store::load(folder.join("settings.json"));
        assert_eq!(load().get(), Settings::default());

        load()
            .change(|s| (s.keep_last, s.mode) = (None, Mode::Toggle))
            .unwrap();
        let saved = load().get();
        assert_eq!((saved.keep_last, saved.mode), (None, Mode::Toggle));

        // A file from another version keeps what it can.
        fs::write(folder.join("settings.json"), r#"{"mode":"toggle","new":1}"#).unwrap();
        assert_eq!(load().get().mode, Mode::Toggle);
        assert_eq!(load().get().keep_last, Some(10));
        fs::remove_dir_all(&folder).unwrap();
    }
}
