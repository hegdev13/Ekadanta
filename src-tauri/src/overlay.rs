//! The small floating pill. While dictating it shows the microphone level above
//! every window and lets clicks through. While the Ekadanta window is open it can
//! be dragged; it snaps to the nearest screen edge, upright at the sides.

use anyhow::{Context, Result};
use serde::Serialize;
use std::{fs, path::PathBuf, str::FromStr, sync::Mutex};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};

const LABEL: &str = "overlay";
const LENGTH: f64 = 132.0;
const THICKNESS: f64 = 40.0;
const MARGIN: f64 = 16.0;

#[derive(Clone, Copy, Serialize)]
#[serde(tag = "state", content = "level", rename_all = "lowercase")]
pub enum State {
    /// Shown with the Ekadanta window, ready to be dragged.
    Idle,
    /// The microphone is waking up; speech would be missed.
    Starting,
    /// Microphone level from 0 to 1.
    Listening(f32),
    Transcribing,
    NoSpeech,
}

/// A usable screen area in logical pixels, clear of the Dock or taskbar.
#[derive(Clone, Copy)]
struct Area {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

/// Where the pill lives: a screen edge, and how far along it from 0 to 1.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Spot {
    edge: Edge,
    along: f64,
}

impl Spot {
    const DEFAULT: Spot = Spot {
        edge: Edge::Bottom,
        along: 0.5,
    };

    /// The spot on the edge nearest to a point.
    fn nearest(area: Area, x: f64, y: f64) -> Spot {
        let (dx, dy) = (x - area.x, y - area.y);
        let edges = [
            (Edge::Top, dy),
            (Edge::Bottom, area.height - dy),
            (Edge::Left, dx),
            (Edge::Right, area.width - dx),
        ];
        let (edge, _) = edges
            .into_iter()
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .expect("there are four edges");
        let along = match edge {
            Edge::Top | Edge::Bottom => (dx - LENGTH / 2.0) / (area.width - LENGTH),
            Edge::Left | Edge::Right => (dy - LENGTH / 2.0) / (area.height - LENGTH),
        };
        Spot {
            edge,
            along: along.clamp(0.0, 1.0),
        }
    }

    fn size(self) -> LogicalSize<f64> {
        match self.edge {
            Edge::Top | Edge::Bottom => LogicalSize::new(LENGTH, THICKNESS),
            Edge::Left | Edge::Right => LogicalSize::new(THICKNESS, LENGTH),
        }
    }

    fn position(self, area: Area) -> LogicalPosition<f64> {
        let across_x = area.x + self.along * (area.width - LENGTH);
        let across_y = area.y + self.along * (area.height - LENGTH);
        let (x, y) = match self.edge {
            Edge::Top => (across_x, area.y + MARGIN),
            Edge::Bottom => (across_x, area.y + area.height - THICKNESS - MARGIN),
            Edge::Left => (area.x + MARGIN, across_y),
            Edge::Right => (area.x + area.width - THICKNESS - MARGIN, across_y),
        };
        LogicalPosition::new(x, y)
    }
}

impl FromStr for Spot {
    type Err = ();

    fn from_str(s: &str) -> Result<Spot, ()> {
        let (edge, along) = s.split_once(' ').ok_or(())?;
        let edge = match edge {
            "Top" => Edge::Top,
            "Bottom" => Edge::Bottom,
            "Left" => Edge::Left,
            "Right" => Edge::Right,
            _ => return Err(()),
        };
        let along: f64 = along.parse().map_err(|_| ())?;
        (0.0..=1.0)
            .contains(&along)
            .then_some(Spot { edge, along })
            .ok_or(())
    }
}

/// The pill's spot, remembered between launches.
pub struct Placement {
    file: PathBuf,
    spot: Mutex<Spot>,
}

impl Placement {
    pub fn load(file: PathBuf) -> Self {
        let saved = fs::read_to_string(&file).ok().and_then(|s| s.parse().ok());
        Self {
            file,
            spot: Mutex::new(saved.unwrap_or(Spot::DEFAULT)),
        }
    }
}

pub fn show(app: &AppHandle, state: State) -> Result<()> {
    let window = match app.get_webview_window(LABEL) {
        Some(window) => window,
        None => build(app)?,
    };
    window.set_ignore_cursor_events(!matches!(state, State::Idle))?;
    window.emit_to(LABEL, "pill", state)?;
    Ok(())
}

pub fn hide(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.destroy();
    }
}

/// Moves the pill with the pointer; `dropped` snaps it to the nearest edge.
#[tauri::command]
pub fn drag_pill(app: AppHandle, window: WebviewWindow, dropped: bool) -> Result<(), String> {
    drag(&app, &window, dropped).map_err(|e| e.to_string())
}

fn drag(app: &AppHandle, window: &WebviewWindow, dropped: bool) -> Result<()> {
    let (area, x, y) = pointer(app)?;
    let spot = Spot::nearest(area, x, y);
    let size = spot.size();
    window.set_size(size)?;
    if !dropped {
        let centered = LogicalPosition::new(x - size.width / 2.0, y - size.height / 2.0);
        return Ok(window.set_position(centered)?);
    }
    window.set_position(spot.position(area))?;
    let placement = app.state::<Placement>();
    *placement.spot.lock().unwrap() = spot;
    fs::write(&placement.file, format!("{:?} {}", spot.edge, spot.along))?;
    Ok(())
}

fn build(app: &AppHandle) -> Result<WebviewWindow> {
    let (area, _, _) = pointer(app)?;
    let spot = *app.state::<Placement>().spot.lock().unwrap();
    let (size, position) = (spot.size(), spot.position(area));
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("overlay.html".into()))
        .title("Ekadanta pill")
        .inner_size(size.width, size.height)
        .position(position.x, position.y)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .visible_on_all_workspaces(true)
        .accept_first_mouse(true)
        .focusable(false)
        .focused(false)
        .build()?;
    #[cfg(target_os = "macos")]
    float_over_full_screen_apps(&window)?;
    Ok(window)
}

/// The screen area under the pointer, and the pointer's position on it.
fn pointer(app: &AppHandle) -> Result<(Area, f64, f64)> {
    let pointer = app.cursor_position()?;
    let primary = app.primary_monitor()?.context("no screen found")?;
    // macOS looks screens up in logical points, and scales the pointer by the
    // primary screen even when it is on another one.
    #[cfg(target_os = "macos")]
    let (x, y) = pointer.to_logical::<f64>(primary.scale_factor()).into();
    #[cfg(windows)]
    let (x, y) = (pointer.x, pointer.y);
    let monitor = app.monitor_from_point(x, y)?.unwrap_or(primary.clone());
    let scale = monitor.scale_factor();
    let origin = monitor.work_area().position.to_logical::<f64>(scale);
    let size = monitor.work_area().size.to_logical::<f64>(scale);
    #[cfg(windows)]
    let (x, y) = pointer.to_logical::<f64>(scale).into();
    let area = Area {
        x: origin.x,
        y: origin.y,
        width: size.width,
        height: size.height,
    };
    Ok((area, x, y))
}

#[cfg(target_os = "macos")]
fn float_over_full_screen_apps(window: &WebviewWindow) -> Result<()> {
    use objc2_app_kit::{NSStatusWindowLevel, NSWindow, NSWindowCollectionBehavior};
    let handle = window.clone();
    window.run_on_main_thread(move || {
        let Ok(pointer) = handle.ns_window() else {
            return;
        };
        // SAFETY: Tauri returns this window's live NSWindow, used here on the main thread.
        let window = unsafe { &*pointer.cast::<NSWindow>() };
        window.setLevel(NSStatusWindowLevel);
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary,
        );
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Area = Area {
        x: 100.0,
        y: 50.0,
        width: 1000.0,
        height: 800.0,
    };

    #[test]
    fn snaps_to_the_nearest_edge_and_turns_upright_at_the_sides() {
        for (x, y, edge, upright) in [
            (600.0, 80.0, Edge::Top, false),
            (600.0, 820.0, Edge::Bottom, false),
            (130.0, 450.0, Edge::Left, true),
            (1070.0, 450.0, Edge::Right, true),
        ] {
            let spot = Spot::nearest(AREA, x, y);
            assert_eq!((spot.edge, spot.along), (edge, 0.5));
            assert_eq!(spot.size().height > spot.size().width, upright);
        }
    }

    #[test]
    fn stays_on_screen_even_in_corners() {
        for (x, y) in [
            (100.0, 50.0),
            (1100.0, 850.0),
            (101.0, 849.0),
            (2000.0, -500.0),
        ] {
            let spot = Spot::nearest(AREA, x, y);
            let (at, size) = (spot.position(AREA), spot.size());
            assert!(at.x >= AREA.x && at.x + size.width <= AREA.x + AREA.width);
            assert!(at.y >= AREA.y && at.y + size.height <= AREA.y + AREA.height);
        }
    }

    #[test]
    fn remembers_its_spot() {
        let spot = Spot {
            edge: Edge::Left,
            along: 0.25,
        };
        let saved = format!("{:?} {}", spot.edge, spot.along);
        assert_eq!(saved.parse(), Ok(spot));
        for bad in ["", "vertical", "Left 7", "Left NaN"] {
            assert_eq!(bad.parse::<Spot>(), Err(()));
        }
    }
}
