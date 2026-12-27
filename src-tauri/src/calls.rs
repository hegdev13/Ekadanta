//! Notices when a call starts in another app, and offers to take notes. Only
//! asks the system which apps are using the microphone; it never listens.

use crate::{
    meeting,
    overlay::{self, Area},
    settings::Store,
    App,
};
use anyhow::Result;
use serde::Serialize;
use std::{
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindowBuilder};

const LABEL: &str = "offer";
const WIDTH: f64 = 340.0;
const HEIGHT: f64 = 132.0;
const MARGIN: f64 = 12.0;

const TICK: Duration = Duration::from_secs(2);
/// Shorter than this is a voice message or a sound check.
const SETTLE: Duration = Duration::from_secs(4);
/// How long the microphone is free before a call counts as over. Some apps let
/// go of it while muted, but the others can still be heard then.
const HUNG_UP: Duration = Duration::from_secs(10);
const MUTED: Duration = Duration::from_secs(90);
/// How long an offer stays on screen.
const PATIENCE: Duration = Duration::from_secs(30);

/// An app that calls are made in, and what it is doing.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Use {
    app: &'static str,
    microphone: bool,
    speakers: bool,
}

struct Call {
    app: &'static str,
    since: Instant,
    /// When the app last had the microphone.
    spoke: Instant,
    settled: bool,
}

#[derive(PartialEq, Debug)]
enum News {
    Began(&'static str),
    Ended(&'static str),
}

/// Follows one call at a time.
#[derive(Default)]
struct Watch(Option<Call>);

impl Watch {
    fn step(&mut self, uses: &[Use], now: Instant) -> Option<News> {
        let Some(call) = &mut self.0 else {
            let talking = uses.iter().find(|u| u.microphone && u.speakers)?;
            self.0 = Some(Call {
                app: talking.app,
                since: now,
                spoke: now,
                settled: false,
            });
            return None;
        };
        let app = call.app;
        let current = uses.iter().find(|u| u.app == app);
        let (microphone, speakers) = current.map_or((false, false), |u| (u.microphone, u.speakers));
        if microphone {
            call.spoke = now;
        }
        if !call.settled {
            if !(microphone && speakers) {
                self.0 = None;
            } else if now - call.since >= SETTLE {
                call.settled = true;
                return Some(News::Began(app));
            }
            return None;
        }
        let limit = if speakers { MUTED } else { HUNG_UP };
        if now - call.spoke < limit {
            return None;
        }
        self.0 = None;
        Some(News::Ended(app))
    }
}

/// What the small window asks.
#[derive(Clone, Copy, Serialize)]
#[serde(tag = "kind", content = "app", rename_all = "lowercase")]
pub enum Offer {
    /// Take notes?
    Start(&'static str),
    /// Stop taking them?
    Stop(&'static str),
}

/// The question on screen, if there is one, and since when.
#[derive(Default)]
pub struct Offers(Mutex<Option<(Offer, Instant)>>);

pub fn watch(app: AppHandle) {
    thread::spawn(move || {
        let mut watch = Watch::default();
        loop {
            thread::sleep(TICK);
            if !app.state::<Store>().get().offer_notes {
                watch = Watch::default();
                continue;
            }
            let news = watch.step(&system::uses(), Instant::now());
            let recording = meeting::is_running(&app);
            let result = match news {
                Some(News::Began(call)) if !recording && app.model_ready() => {
                    ask(&app, Offer::Start(call))
                }
                Some(News::Ended(call)) if recording => ask(&app, Offer::Stop(call)),
                Some(News::Ended(_)) => {
                    withdraw(&app);
                    Ok(())
                }
                _ => {
                    // Also when the user started or stopped in the window.
                    let outdated = match *app.state::<Offers>().0.lock().unwrap() {
                        Some((Offer::Start(_), since)) => recording || since.elapsed() > PATIENCE,
                        Some((Offer::Stop(_), _)) => !recording,
                        None => false,
                    };
                    if outdated {
                        withdraw(&app);
                    }
                    Ok(())
                }
            };
            if let Err(e) = result {
                eprintln!("calls: {e:#}");
            }
        }
    });
}

fn ask(app: &AppHandle, offer: Offer) -> Result<()> {
    withdraw(app);
    *app.state::<Offers>().0.lock().unwrap() = Some((offer, Instant::now()));
    let (screen, _, _) = overlay::pointer(app)?;
    let frame = Area {
        x: screen.x + screen.width - WIDTH - MARGIN,
        y: screen.y + MARGIN,
        width: WIDTH,
        height: HEIGHT,
    };
    let page = WebviewUrl::App("offer.html".into());
    overlay::float(
        WebviewWindowBuilder::new(app, LABEL, page).title("Ekadanta question"),
        frame,
    )?;
    Ok(())
}

fn withdraw(app: &AppHandle) -> Option<Offer> {
    let offer = app.state::<Offers>().0.lock().unwrap().take();
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.destroy();
    }
    offer.map(|(offer, _)| offer)
}

#[tauri::command]
pub fn current_offer(offers: State<Offers>) -> Option<Offer> {
    offers.0.lock().unwrap().map(|(offer, _)| offer)
}

#[tauri::command(async)]
pub fn answer_offer(app: AppHandle, yes: bool) {
    let offer = withdraw(&app);
    if !yes {
        return;
    }
    let result = match offer {
        Some(Offer::Start(_)) => meeting::start(&app).map(|_| ()),
        Some(Offer::Stop(_)) => meeting::stop(&app),
        None => return,
    };
    match result {
        Ok(()) => app.show_window(),
        Err(e) => app.report_error(&e),
    }
}

/// Adds what one process is doing to its app's entry.
fn note(uses: &mut Vec<Use>, apps: &[(&str, &'static str)], id: &str, mic: bool, sound: bool) {
    let Some((_, app)) = apps.iter().find(|(start, _)| id.starts_with(start)) else {
        return;
    };
    match uses.iter_mut().find(|u| u.app == *app) {
        Some(entry) => {
            entry.microphone |= mic;
            entry.speakers |= sound;
        }
        None => uses.push(Use {
            app,
            microphone: mic,
            speakers: sound,
        }),
    }
}

#[cfg(target_os = "macos")]
mod system {
    use super::Use;
    use objc2::rc::Retained;
    use objc2_core_audio::{
        kAudioHardwarePropertyProcessObjectList, kAudioObjectPropertyElementMain,
        kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject, kAudioProcessPropertyBundleID,
        kAudioProcessPropertyIsRunningInput, kAudioProcessPropertyIsRunningOutput,
        AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectID,
        AudioObjectPropertyAddress, AudioObjectPropertySelector,
    };
    use objc2_foundation::NSString;
    use std::ptr::{null, null_mut, NonNull};

    /// How each app's identifier starts; helpers add to the end of it.
    const APPS: &[(&str, &str)] = &[
        ("us.zoom.", "Zoom"),
        ("com.microsoft.teams", "Teams"),
        ("com.apple.FaceTime", "FaceTime"),
        ("com.apple.avconferenced", "FaceTime"),
        ("com.tinyspeck.slackmacgap", "Slack"),
        ("com.webex.", "Webex"),
        ("com.cisco.webex", "Webex"),
        ("Cisco-Systems.Spark", "Webex"),
        ("com.hnc.Discord", "Discord"),
        ("net.whatsapp.WhatsApp", "WhatsApp"),
        ("ru.keepcoder.Telegram", "Telegram"),
        ("org.whispersystems.signal-desktop", "Signal"),
        ("com.google.Chrome", "Chrome"),
        ("com.apple.WebKit.GPU", "Safari"),
        ("com.brave.Browser", "Brave"),
        ("com.microsoft.edgemac", "Edge"),
        ("org.mozilla.", "Firefox"),
        ("company.thebrowser.", "Arc"),
        ("com.vivaldi.Vivaldi", "Vivaldi"),
        ("com.operasoftware.Opera", "Opera"),
    ];

    fn address(selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
        AudioObjectPropertyAddress {
            mSelector: selector,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain,
        }
    }

    /// Reads into `values`, and returns how many arrived.
    fn read<T>(
        object: AudioObjectID,
        what: AudioObjectPropertySelector,
        values: &mut [T],
    ) -> usize {
        let mut size = size_of_val(values) as u32;
        let Some(data) = NonNull::new(values.as_mut_ptr().cast()) else {
            return 0;
        };
        // SAFETY: `size` says how much room there is at `data`.
        let status = unsafe {
            AudioObjectGetPropertyData(
                object,
                NonNull::from(&mut address(what)),
                0,
                null(),
                NonNull::from(&mut size),
                data,
            )
        };
        match status {
            0 => size as usize / size_of::<T>(),
            _ => 0,
        }
    }

    fn processes() -> Vec<AudioObjectID> {
        let system = kAudioObjectSystemObject as AudioObjectID;
        let mut size = 0;
        // SAFETY: only writes the size.
        unsafe {
            AudioObjectGetPropertyDataSize(
                system,
                NonNull::from(&mut address(kAudioHardwarePropertyProcessObjectList)),
                0,
                null(),
                NonNull::from(&mut size),
            );
        }
        let mut all = vec![0; size as usize / size_of::<AudioObjectID>()];
        let count = read(system, kAudioHardwarePropertyProcessObjectList, &mut all);
        all.truncate(count);
        all
    }

    fn is(process: AudioObjectID, what: AudioObjectPropertySelector) -> bool {
        let mut value = [0u32];
        read(process, what, &mut value) == 1 && value[0] != 0
    }

    fn identifier(process: AudioObjectID) -> Option<String> {
        let mut id = [null_mut::<NSString>()];
        read(process, kAudioProcessPropertyBundleID, &mut id);
        // SAFETY: a CFString, which is an NSString, that is ours to release.
        unsafe { Retained::from_raw(id[0]) }.map(|id| id.to_string())
    }

    pub fn uses() -> Vec<Use> {
        let mut uses = Vec::new();
        for process in processes() {
            let microphone = is(process, kAudioProcessPropertyIsRunningInput);
            let speakers = is(process, kAudioProcessPropertyIsRunningOutput);
            if !(microphone || speakers) {
                continue;
            }
            if let Some(id) = identifier(process) {
                super::note(&mut uses, APPS, &id, microphone, speakers);
            }
        }
        uses
    }
}

#[cfg(windows)]
mod system {
    use super::Use;
    use crate::permissions::MICROPHONE_KEY;
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};

    /// How each program's file name, or its package name, starts.
    const APPS: &[(&str, &str)] = &[
        ("zoom", "Zoom"),
        ("ms-teams", "Teams"),
        ("msteams", "Teams"),
        ("teams", "Teams"),
        ("slack", "Slack"),
        ("webex", "Webex"),
        ("ciscocollabhost", "Webex"),
        ("discord", "Discord"),
        ("5319275a.whatsapp", "WhatsApp"),
        ("whatsapp", "WhatsApp"),
        ("telegram", "Telegram"),
        ("signal", "Signal"),
        ("chrome", "Chrome"),
        ("msedge", "Edge"),
        ("firefox", "Firefox"),
        ("brave", "Brave"),
        ("arc", "Arc"),
        ("vivaldi", "Vivaldi"),
        ("opera", "Opera"),
    ];

    /// Windows notes down when each app last let go of the microphone, and
    /// zero while it has it. It doesn't say who is playing sound.
    pub fn uses() -> Vec<Use> {
        let mut uses = Vec::new();
        let user = RegKey::predef(HKEY_CURRENT_USER);
        for key in [
            MICROPHONE_KEY.to_string(),
            format!(r"{MICROPHONE_KEY}\NonPackaged"),
        ] {
            let Ok(apps) = user.open_subkey(key) else {
                continue;
            };
            for name in apps.enum_keys().flatten() {
                let stopped: Option<u64> = apps
                    .open_subkey(&name)
                    .and_then(|app| app.get_value("LastUsedTimeStop"))
                    .ok();
                if stopped == Some(0) {
                    // Paths are stored with # in place of each backslash.
                    let file = name.rsplit('#').next().unwrap_or(&name).to_lowercase();
                    super::note(&mut uses, APPS, &file, true, true);
                }
            }
        }
        uses
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn using(app: &'static str, microphone: bool, speakers: bool) -> Use {
        Use {
            app,
            microphone,
            speakers,
        }
    }

    /// Steps through (seconds, what the app is doing) and collects the news.
    fn follow(steps: &[(u64, bool, bool)]) -> Vec<(u64, News)> {
        let (mut watch, start) = (Watch::default(), Instant::now());
        let mut news = Vec::new();
        let last = steps.last().unwrap().0;
        for second in (0..=last).step_by(2) {
            let (_, mic, sound) = *steps.iter().rfind(|(from, ..)| *from <= second).unwrap();
            let now = start + Duration::from_secs(second);
            if let Some(n) = watch.step(&[using("Zoom", mic, sound)], now) {
                news.push((second, n));
            }
        }
        news
    }

    #[test]
    fn notices_a_call_start_and_end_once() {
        let call = [
            (0, false, false),
            (10, true, true),
            (600, false, false),
            (700, false, false),
        ];
        assert_eq!(
            follow(&call),
            [(14, News::Began("Zoom")), (608, News::Ended("Zoom"))]
        );
    }

    #[test]
    fn muting_does_not_end_a_call() {
        let muted = [
            (0, true, true),
            (60, false, true),
            (120, true, true),
            (200, true, true),
        ];
        assert_eq!(follow(&muted), [(4, News::Began("Zoom"))]);
    }

    #[test]
    fn ignores_music_and_voice_messages() {
        assert_eq!(follow(&[(0, false, true), (100, false, true)]), []);
        assert_eq!(follow(&[(0, true, false), (100, true, false)]), []);
        assert_eq!(
            follow(&[(0, true, true), (3, false, false), (60, false, false)]),
            []
        );
    }

    #[test]
    fn puts_helpers_with_their_app() {
        let apps = [("com.brave.Browser", "Brave")];
        let mut uses = Vec::new();
        note(&mut uses, &apps, "com.brave.Browser", false, true);
        note(&mut uses, &apps, "com.brave.Browser.helper", true, false);
        note(&mut uses, &apps, "com.example.recorder", true, true);
        assert_eq!(uses, [using("Brave", true, true)]);
        println!("right now: {:?}", system::uses());
    }
}
