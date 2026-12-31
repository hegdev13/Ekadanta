#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod calls;
mod dictation;
mod history;
mod meeting;
mod model;
mod overlay;
mod people;
mod permissions;
mod settings;
mod shortcut;
mod tidy;
mod transcribe;
mod typing;

use calls::Offers;
use dictation::Events;
use history::History;
use meeting::Meetings;
use overlay::Placement;
use serde::Serialize;
use settings::{Language, SpeechModel, Store};
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    },
    thread,
};
use tauri::{
    image::Image,
    include_image,
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
    AppHandle, Emitter, Manager, RunEvent, State, WebviewUrl, WebviewWindowBuilder, WindowEvent,
};
use tauri_plugin_autostart::ManagerExt;
use transcribe::{Setup, Transcriber};

const TRAY: &str = "main";
const IDLE: Image<'_> = include_image!("icons/tray-idle.png");
const LISTENING: Image<'_> = include_image!("icons/tray-listening.png");

#[derive(Clone, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "lowercase")]
enum Status {
    Downloading(u8),
    Ready,
    /// The model could not be installed; the window offers a retry.
    Failed(String),
    /// Something went wrong while dictating.
    Error(String),
}

struct Shared {
    model_dir: PathBuf,
    /// Held while downloading, so that two never write the same file.
    installing: Mutex<()>,
    status: Mutex<Status>,
    /// How many things are recording: a dictation, a meeting, or both.
    recordings: AtomicUsize,
}

/// What the rest of the app needs from the interface.
trait App {
    fn set_status(&self, status: Status);
    /// Turns the tray icon red while anything is recording.
    fn set_recording(&self, recording: bool);
    fn report_error(&self, error: &anyhow::Error);
    fn model_ready(&self) -> bool;
    /// Leaves the pill on screen only while the Ekadanta window is open.
    fn rest_pill(&self);
    fn show_window(&self);
}

impl App for AppHandle {
    fn set_status(&self, status: Status) {
        *self.state::<Shared>().status.lock().unwrap() = status.clone();
        let _ = self.emit("status", status);
    }

    fn set_recording(&self, recording: bool) {
        let count = &self.state::<Shared>().recordings;
        let others = if recording {
            count.fetch_add(1, Ordering::SeqCst)
        } else {
            count.fetch_sub(1, Ordering::SeqCst) - 1
        };
        let listening = recording || others > 0;
        if let Some(tray) = self.tray_by_id(TRAY) {
            // Template icons follow the menu bar colour; the listening icon stays red.
            let _ = if listening {
                tray.set_icon(Some(LISTENING))
            } else {
                tray.set_icon_templated(Some(IDLE))
            };
        }
    }

    fn report_error(&self, error: &anyhow::Error) {
        eprintln!("{error:?}");
        self.set_status(Status::Error(error.to_string()));
        self.show_window();
    }

    fn model_ready(&self) -> bool {
        // Until the chosen model is there, TinyASR stands in if it is.
        let dir = &self.state::<Shared>().model_dir;
        let chosen = self.state::<Store>().get().model;
        [chosen, SpeechModel::Tinyasr]
            .into_iter()
            .any(|model| model::is_installed(dir, Language::English, model))
    }

    fn rest_pill(&self) {
        if self.get_webview_window("main").is_none() {
            overlay::hide(self);
        } else if let Err(e) = overlay::show(self, overlay::State::Idle, "") {
            eprintln!("pill: {e}");
        }
    }

    fn show_window(&self) {
        let app = self.clone();
        // Building a window from an event handler can deadlock on Windows.
        thread::spawn(move || {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_focus();
                return;
            }
            let window = WebviewWindowBuilder::new(&app, "main", WebviewUrl::default())
                .title("Ekadanta")
                .inner_size(900.0, 640.0)
                .min_inner_size(720.0, 460.0)
                .build();
            match window {
                Ok(window) => {
                    let _ = window.set_focus();
                    let handle = app.clone();
                    window.on_window_event(move |event| {
                        if let WindowEvent::Destroyed = event {
                            overlay::hide(&handle);
                            // In case it closed while recording a new one.
                            if let Err(e) = shortcut::resume(&handle) {
                                eprintln!("shortcut: {e}");
                            }
                        }
                    });
                    app.rest_pill();
                }
                Err(e) => eprintln!("window: {e}"),
            }
        });
    }
}

/// Switches to the chosen language, model and words, after downloading the
/// model if needed. Until then dictation goes on as before.
fn install_model(app: AppHandle) {
    thread::spawn(move || {
        let shared = app.state::<Shared>();
        let _guard = shared.installing.lock().unwrap();
        let settings = app.state::<Store>().get();
        let (language, speech) = (settings.language, settings.model);
        let missing = !model::is_installed(&shared.model_dir, language, speech);
        if missing {
            app.set_status(Status::Downloading(0));
        }
        let mut last = 0;
        let result = model::install(&shared.model_dir, language, speech, |percent| {
            if percent != last {
                last = percent;
                app.set_status(Status::Downloading(percent));
            }
        });
        app.set_status(match result {
            Ok(()) => {
                app.state::<Transcriber>().configure(Setup::from(&settings));
                Status::Ready
            }
            Err(e) => Status::Failed(e.to_string()),
        });
    });
}

#[tauri::command]
fn status(shared: State<Shared>) -> Status {
    shared.status.lock().unwrap().clone()
}

#[tauri::command]
fn retry_install(app: AppHandle) {
    install_model(app);
}

/// Which English models are on this computer already.
#[tauri::command]
fn speech_models(shared: State<Shared>) -> HashMap<SpeechModel, bool> {
    let models = [SpeechModel::Tinyasr, SpeechModel::Parakeet].into_iter();
    let installed = |model| model::is_installed(&shared.model_dir, Language::English, model);
    models.map(|model| (model, installed(model))).collect()
}

#[tauri::command]
fn built_in_words() -> Vec<&'static str> {
    transcribe::built_in_words()
}

/// A build made for development shows the previews of upcoming features.
#[tauri::command]
fn dev_build() -> bool {
    cfg!(debug_assertions)
}

#[tauri::command]
fn opens_at_login(app: AppHandle) -> Result<bool, String> {
    app.autolaunch().is_enabled().map_err(|e| e.to_string())
}

#[tauri::command]
fn open_at_login(app: AppHandle, open: bool) -> Result<(), String> {
    let autolaunch = app.autolaunch();
    match open {
        true => autolaunch.enable(),
        false => autolaunch.disable(),
    }
    .map_err(|e| e.to_string())
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "macos")]
    app.set_activation_policy(tauri::ActivationPolicy::Accessory);

    // Which permissions macOS gives this copy, since a rebuild can lose them.
    eprintln!("permissions: {:?}", permissions::permissions());
    let handle = app.handle().clone();
    let data_dir = app.path().app_local_data_dir()?;
    fs::create_dir_all(&data_dir)?;
    let model_dir = data_dir.join("model");
    let transcriber = Transcriber::new(model_dir.clone());
    app.manage(Shared {
        model_dir: model_dir.clone(),
        installing: Mutex::new(()),
        status: Mutex::new(Status::Ready),
        recordings: AtomicUsize::new(0),
    });

    app.manage(Meetings::new(
        data_dir.join("meetings"),
        model_dir.clone(),
        transcriber.clone(),
    ));
    app.manage(Placement::load(data_dir.join("pill")));
    app.manage(Store::load(data_dir.join("settings.json")));
    app.manage(History::load(data_dir.join("dictations.json")));
    app.manage(Offers::default());
    app.manage(transcriber.clone());

    let open = MenuItem::with_id(app, "open", "Open Ekadanta", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    TrayIconBuilder::with_id(TRAY)
        .icon_templated(IDLE)
        .tooltip("Ekadanta")
        .menu(&Menu::with_items(app, &[&open, &quit])?)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => app.show_window(),
            "quit" => {
                // Finishing a meeting can take a moment; keep the interface alive.
                let app = app.clone();
                thread::spawn(move || {
                    if let Err(e) = meeting::stop(&app) {
                        eprintln!("meeting: {e}");
                    }
                    app.exit(0);
                });
            }
            _ => {}
        })
        .build(app)?;

    app.manage(Events::new(dictation::start(handle.clone(), transcriber)));
    if let Err(e) = shortcut::resume(&handle) {
        handle.report_error(&e);
    }
    calls::watch(handle.clone());

    #[cfg(target_os = "macos")]
    {
        let app = handle.clone();
        thread::spawn(move || {
            if let Err(e) = overlay::prepare(&app) {
                eprintln!("pill: {e:#}");
            }
        });
    }

    let settings = app.state::<Store>().get();
    if model::is_installed(&model_dir, settings.language, settings.model) {
        app.state::<Transcriber>().configure(Setup::from(&settings));
    } else {
        install_model(handle.clone());
    }
    if !handle.model_ready() {
        handle.show_window();
    }
    Ok(())
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_autostart::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            status,
            retry_install,
            speech_models,
            built_in_words,
            dev_build,
            audio::microphones,
            settings::settings,
            settings::change_settings,
            shortcut::record_shortcut,
            shortcut::set_shortcut,
            history::dictations,
            history::delete_dictations,
            history::copy_text,
            permissions::permissions,
            permissions::allow,
            opens_at_login,
            open_at_login,
            calls::current_offer,
            calls::answer_offer,
            overlay::drag_pill,
            overlay::pill_edge,
            dictation::dismiss_pill,
            meeting::start_meeting,
            meeting::edit_meeting,
            meeting::stop_meeting,
            meeting::current_meeting,
            meeting::unnamed_meeting,
            meeting::name_meeting,
            meeting::past_meetings,
            meeting::read_meeting,
            meeting::delete_meeting
        ])
        .setup(setup)
        .build(tauri::generate_context!())
        .expect("could not start Ekadanta")
        .run(|app, event| match event {
            // Closing the window leaves the app in the tray; Quit passes an exit code.
            RunEvent::ExitRequested {
                api, code: None, ..
            } => api.prevent_exit(),
            // However the app quits, the meeting must be saved, and the model
            // must not be working at the time.
            RunEvent::Exit => {
                meeting::finish(app);
                app.state::<Transcriber>().close();
            }
            // Opening the app again while it is running.
            #[cfg(target_os = "macos")]
            RunEvent::Reopen { .. } => app.show_window(),
            _ => {}
        });
}
