#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod dictation;
mod meeting;
mod model;
mod overlay;
mod tidy;
mod transcribe;

use audio::MicrophoneSetting;
use dictation::{Event, Events, ModeSetting};
use meeting::Meetings;
use overlay::Placement;
use serde::Serialize;
use std::{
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
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, ShortcutState};
use transcribe::Transcriber;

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
        model::is_installed(&self.state::<Shared>().model_dir)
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
                .inner_size(560.0, 680.0)
                .build();
            match window {
                Ok(window) => {
                    let _ = window.set_focus();
                    let handle = app.clone();
                    window.on_window_event(move |event| {
                        if let WindowEvent::Destroyed = event {
                            overlay::hide(&handle);
                        }
                    });
                    app.rest_pill();
                }
                Err(e) => eprintln!("window: {e}"),
            }
        });
    }
}

fn install_model(app: AppHandle) {
    thread::spawn(move || {
        app.set_status(Status::Downloading(0));
        let mut last = 0;
        let result = model::install(&app.state::<Shared>().model_dir, |percent| {
            if percent != last {
                last = percent;
                app.set_status(Status::Downloading(percent));
            }
        });
        app.set_status(match result {
            Ok(()) => Status::Ready,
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

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "macos")]
    app.set_activation_policy(tauri::ActivationPolicy::Accessory);

    let handle = app.handle().clone();
    let data_dir = app.path().app_local_data_dir()?;
    fs::create_dir_all(&data_dir)?;
    let model_dir = data_dir.join("model");
    let transcriber = Transcriber::new(model_dir.clone());
    app.manage(Shared {
        model_dir,
        status: Mutex::new(Status::Ready),
        recordings: AtomicUsize::new(0),
    });

    app.manage(Meetings::new(
        app.path().home_dir()?.join("Ekadanta"),
        data_dir.join("model"),
        transcriber.clone(),
    ));
    app.manage(Placement::load(data_dir.join("pill")));
    app.manage(ModeSetting::load(data_dir.join("dictation-mode")));
    app.manage(MicrophoneSetting::load(data_dir.join("microphone")));

    let closing = transcriber.clone();
    let open = MenuItem::with_id(app, "open", "Open Ekadanta", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    TrayIconBuilder::with_id(TRAY)
        .icon_templated(IDLE)
        .tooltip("Ekadanta")
        .menu(&Menu::with_items(app, &[&open, &quit])?)
        .on_menu_event(move |app, event| match event.id().as_ref() {
            "open" => app.show_window(),
            "quit" => {
                // Finishing a meeting can take a moment; keep the interface alive.
                let (app, transcriber) = (app.clone(), closing.clone());
                thread::spawn(move || {
                    if let Err(e) = meeting::stop(&app) {
                        eprintln!("meeting: {e}");
                    }
                    transcriber.close();
                    app.exit(0);
                });
            }
            _ => {}
        })
        .build(app)?;

    let events = dictation::start(handle.clone(), transcriber);
    app.manage(Events(Mutex::new(events.clone())));
    let shortcut = tauri_plugin_global_shortcut::Shortcut::new(
        Some(Modifiers::CONTROL | Modifiers::SHIFT),
        Code::Space,
    );
    let registered = app
        .global_shortcut()
        .on_shortcut(shortcut, move |_, _, event| {
            let _ = events.send(match event.state {
                ShortcutState::Pressed => Event::Pressed,
                ShortcutState::Released => Event::Released,
            });
        });
    if let Err(e) = registered {
        handle.report_error(&anyhow::anyhow!(
            "Another app is already using Ctrl+Shift+Space ({e})"
        ));
    }

    #[cfg(target_os = "macos")]
    {
        let app = handle.clone();
        thread::spawn(move || {
            if let Err(e) = overlay::prepare(&app) {
                eprintln!("pill: {e:#}");
            }
        });
    }

    if !handle.model_ready() {
        install_model(handle.clone());
        handle.show_window();
    }
    Ok(())
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            status,
            retry_install,
            audio::microphones,
            audio::set_microphone,
            overlay::drag_pill,
            overlay::pill_edge,
            dictation::dismiss_pill,
            dictation::dictation_mode,
            dictation::set_dictation_mode,
            meeting::start_meeting,
            meeting::edit_meeting,
            meeting::stop_meeting,
            meeting::current_meeting,
            meeting::past_meetings,
            meeting::open_meeting
        ])
        .setup(setup)
        .build(tauri::generate_context!())
        .expect("could not start Ekadanta")
        .run(|_app, event| match event {
            // Closing the window leaves the app in the tray; Quit passes an exit code.
            RunEvent::ExitRequested {
                api, code: None, ..
            } => api.prevent_exit(),
            // Opening the app again while it is running.
            #[cfg(target_os = "macos")]
            RunEvent::Reopen { .. } => _app.show_window(),
            _ => {}
        });
}
