//! The small floating pill. While dictating it shows the microphone level above
//! every window, with the words so far in a bubble beside it, and lets clicks
//! through except on its cross. While the Ekadanta window is open it can be
//! dragged; it snaps to the nearest screen edge, upright at the sides.

use anyhow::{Context, Result};
use serde::Serialize;
use std::{fs, path::PathBuf, str::FromStr, sync::Mutex, thread, time::Duration};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, Wry,
};

const LABEL: &str = "overlay";
const LENGTH: f64 = 132.0;
const THICKNESS: f64 = 40.0;
const MARGIN: f64 = 16.0;
/// The end of the pill that holds the dot, which turns into a cross when the
/// pointer comes near.
const CROSS: f64 = 44.0;
/// Room for the bubble: beside an upright pill, or above or below a flat one.
const BUBBLE_WIDTH: f64 = 340.0;
const BUBBLE_HEIGHT: f64 = 96.0;
/// How often to look where the pointer is.
const POINTER_TICK: Duration = Duration::from_millis(80);
/// Enough words to fill the bubble.
const MAX_TEXT: usize = 240;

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
    /// Nothing took text, so it went to the clipboard.
    Copied,
}

/// A usable screen area in logical pixels, clear of the Dock or taskbar.
#[derive(Clone, Copy, Debug)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Area {
    fn contains(self, x: f64, y: f64) -> bool {
        (self.x..self.x + self.width).contains(&x) && (self.y..self.y + self.height).contains(&y)
    }
}

/// What the page draws.
#[derive(Clone, Serialize)]
struct View<'a> {
    #[serde(flatten)]
    state: State,
    text: &'a str,
    edge: Edge,
    /// How far into the window a flat pill starts.
    offset: f64,
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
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

    fn pill(self, area: Area) -> Area {
        let across_x = area.x + self.along * (area.width - LENGTH);
        let across_y = area.y + self.along * (area.height - LENGTH);
        let (x, y) = match self.edge {
            Edge::Top => (across_x, area.y + MARGIN),
            Edge::Bottom => (across_x, area.y + area.height - THICKNESS - MARGIN),
            Edge::Left => (area.x + MARGIN, across_y),
            Edge::Right => (area.x + area.width - THICKNESS - MARGIN, across_y),
        };
        let (width, height) = match self.edge {
            Edge::Top | Edge::Bottom => (LENGTH, THICKNESS),
            Edge::Left | Edge::Right => (THICKNESS, LENGTH),
        };
        Area {
            x,
            y,
            width,
            height,
        }
    }

    /// The pill with room for the bubble, on the side facing the screen.
    fn with_bubble(self, area: Area) -> Area {
        let mut frame = self.pill(area);
        match self.edge {
            Edge::Top | Edge::Bottom => {
                let centered = frame.x + (LENGTH - BUBBLE_WIDTH) / 2.0;
                let last = area.x + area.width - BUBBLE_WIDTH;
                frame.x = centered.min(last).max(area.x);
                frame.width = BUBBLE_WIDTH;
                frame.height += BUBBLE_HEIGHT;
                if self.edge == Edge::Bottom {
                    frame.y -= BUBBLE_HEIGHT;
                }
            }
            Edge::Left | Edge::Right => {
                frame.width += BUBBLE_WIDTH;
                if self.edge == Edge::Right {
                    frame.x -= BUBBLE_WIDTH;
                }
            }
        }
        frame
    }

    fn cross(self, area: Area) -> Area {
        let mut cross = self.pill(area);
        match self.edge {
            Edge::Top | Edge::Bottom => {
                cross.x += LENGTH - CROSS;
                cross.width = CROSS;
            }
            Edge::Left | Edge::Right => {
                cross.y += LENGTH - CROSS;
                cross.height = CROSS;
            }
        }
        cross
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
    shown: Mutex<Shown>,
}

#[derive(Default)]
struct Shown {
    /// The screen the pill is on, and whether there is room for the bubble.
    on: Option<(Area, bool)>,
    /// Whether a thread is following the pointer.
    followed: bool,
}

impl Placement {
    pub fn load(file: PathBuf) -> Self {
        let saved = fs::read_to_string(&file).ok().and_then(|s| s.parse().ok());
        Self {
            file,
            spot: Mutex::new(saved.unwrap_or(Spot::DEFAULT)),
            shown: Mutex::default(),
        }
    }
}

/// `text` is what has been said so far.
pub fn show(app: &AppHandle, state: State, text: &str) -> Result<()> {
    let placement = app.state::<Placement>();
    let spot = *placement.spot.lock().unwrap();
    let roomy = !matches!(state, State::Idle);
    let shown = placement.shown.lock().unwrap().on;
    let (area, window) = match (app.get_webview_window(LABEL), shown) {
        (Some(window), Some((area, was_roomy))) if was_roomy == roomy => (area, window),
        (window, _) => {
            let (screen, _, _) = pointer(app)?;
            let frame = match roomy {
                true => spot.with_bubble(screen),
                false => spot.pill(screen),
            };
            let window = match window {
                Some(window) => {
                    place(&window, frame)?;
                    window
                }
                None => build(app, frame)?,
            };
            #[cfg(target_os = "macos")]
            window.show()?;
            let mut shown = placement.shown.lock().unwrap();
            shown.on = Some((screen, roomy));
            if !std::mem::replace(&mut shown.followed, true) {
                follow_pointer(app.clone());
            }
            (screen, window)
        }
    };
    let offset = match (roomy, spot.edge) {
        (true, Edge::Top | Edge::Bottom) => spot.pill(area).x - spot.with_bubble(area).x,
        _ => 0.0,
    };
    send(&window, state, text, spot, offset)
}

/// Turns the dot into a cross while the pointer is near it. Everything else lets
/// clicks through to the app underneath, except when the pill can be dragged.
/// The page can't do this itself: it hears nothing while clicks pass through.
fn follow_pointer(app: AppHandle) {
    thread::spawn(move || {
        let placement = app.state::<Placement>();
        let mut last = None;
        loop {
            let (area, roomy) = {
                let mut shown = placement.shown.lock().unwrap();
                match shown.on {
                    Some(on) => on,
                    None => {
                        shown.followed = false;
                        return;
                    }
                }
            };
            let cross = placement.spot.lock().unwrap().cross(area);
            let near = pointer(&app).is_ok_and(|(_, x, y)| cross.contains(x, y));
            if let Some(window) = app.get_webview_window(LABEL) {
                if last != Some((near, roomy)) {
                    let _ = window.set_ignore_cursor_events(roomy && !near);
                    let _ = window.emit_to(LABEL, "near", near);
                    last = Some((near, roomy));
                }
            }
            thread::sleep(POINTER_TICK);
        }
    });
}

fn send(window: &WebviewWindow, state: State, text: &str, spot: Spot, offset: f64) -> Result<()> {
    let view = View {
        state,
        text: tail(text),
        edge: spot.edge,
        offset,
    };
    Ok(window.emit_to(LABEL, "pill", view)?)
}

/// The latest words, starting at a whole word.
fn tail(text: &str) -> &str {
    let Some((start, _)) = text.char_indices().rev().nth(MAX_TEXT) else {
        return text;
    };
    text[start..].split_once(' ').map_or("", |(_, rest)| rest)
}

fn place(window: &WebviewWindow, frame: Area) -> Result<()> {
    window.set_size(LogicalSize::new(frame.width, frame.height))?;
    window.set_position(LogicalPosition::new(frame.x, frame.y))?;
    Ok(())
}

pub fn hide(app: &AppHandle) {
    let Some(window) = app.get_webview_window(LABEL) else {
        return;
    };
    app.state::<Placement>().shown.lock().unwrap().on = None;
    // Keeping the window makes the pill appear at once next time. On Windows,
    // showing a hidden window again could take the keyboard from another app.
    #[cfg(target_os = "macos")]
    {
        let _ = window.hide();
        // So the last words don't flash up next time.
        let _ = send(&window, State::Starting, "", Spot::DEFAULT, 0.0);
    }
    #[cfg(windows)]
    let _ = window.destroy();
}

/// Builds the pill's window ahead of the first dictation.
#[cfg(target_os = "macos")]
pub fn prepare(app: &AppHandle) -> Result<()> {
    let (screen, _, _) = pointer(app)?;
    build(app, Spot::DEFAULT.pill(screen))?;
    Ok(())
}

/// Which edge the pill is on, for its first drawing.
#[tauri::command]
pub fn pill_edge(placement: tauri::State<Placement>) -> Edge {
    placement.spot.lock().unwrap().edge
}

/// Moves the pill with the pointer; `dropped` snaps it to the nearest edge.
#[tauri::command]
pub fn drag_pill(app: AppHandle, window: WebviewWindow, dropped: bool) -> Result<Edge, String> {
    drag(&app, &window, dropped).map_err(|e| e.to_string())
}

fn drag(app: &AppHandle, window: &WebviewWindow, dropped: bool) -> Result<Edge> {
    let (area, x, y) = pointer(app)?;
    let spot = Spot::nearest(area, x, y);
    let mut frame = spot.pill(area);
    if !dropped {
        (frame.x, frame.y) = (x - frame.width / 2.0, y - frame.height / 2.0);
        place(window, frame)?;
        return Ok(spot.edge);
    }
    place(window, frame)?;
    let placement = app.state::<Placement>();
    *placement.spot.lock().unwrap() = spot;
    placement.shown.lock().unwrap().on = Some((area, false));
    fs::write(&placement.file, format!("{:?} {}", spot.edge, spot.along))?;
    Ok(spot.edge)
}

fn build(app: &AppHandle, frame: Area) -> Result<WebviewWindow> {
    let page = WebviewUrl::App("overlay.html".into());
    let builder = WebviewWindowBuilder::new(app, LABEL, page)
        .title("Ekadanta pill")
        .visible(cfg!(windows));
    float(builder, frame)
}

/// Finishes a window that floats above the others and never takes the keyboard.
pub fn float(builder: WebviewWindowBuilder<Wry, AppHandle>, frame: Area) -> Result<WebviewWindow> {
    let window = builder
        .inner_size(frame.width, frame.height)
        .position(frame.x, frame.y)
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
pub fn pointer(app: &AppHandle) -> Result<(Area, f64, f64)> {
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
    use objc2::runtime::NSObjectProtocol;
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
        // Clicking the cross must not take the keyboard from the active app.
        // There is no public way to ask for this outside of a panel.
        // SAFETY: the selector is checked first; it takes one BOOL.
        unsafe {
            if window.respondsToSelector(objc2::sel!(_setPreventsActivation:)) {
                let _: () = objc2::msg_send![window, _setPreventsActivation: true];
            }
        }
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
            let pill = spot.pill(AREA);
            assert_eq!(pill.height > pill.width, upright);
        }
    }

    #[test]
    fn stays_on_screen_even_in_corners() {
        let inside = |inner: Area, outer: Area| {
            inner.x >= outer.x
                && inner.y >= outer.y
                && inner.x + inner.width <= outer.x + outer.width
                && inner.y + inner.height <= outer.y + outer.height
        };
        for (x, y) in [
            (100.0, 50.0),
            (1100.0, 850.0),
            (101.0, 849.0),
            (2000.0, -500.0),
            (600.0, 80.0),
            (1070.0, 450.0),
        ] {
            let spot = Spot::nearest(AREA, x, y);
            let (pill, roomy) = (spot.pill(AREA), spot.with_bubble(AREA));
            assert!(inside(roomy, AREA), "{roomy:?}");
            assert!(inside(pill, roomy), "the pill doesn't move");
            assert!(inside(spot.cross(AREA), pill));
        }
    }

    #[test]
    fn shows_the_latest_whole_words() {
        assert_eq!(tail("short"), "short");
        let long = "é word ".repeat(100);
        let shown = tail(&long);
        assert!(shown.starts_with("word") || shown.starts_with('é'));
        assert!(shown.chars().count() <= MAX_TEXT && long.ends_with(shown));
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
