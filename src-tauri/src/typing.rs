//! Types into the active app. On Mac also while the user is still speaking,
//! which means correcting words that were typed a moment ago.

use crate::tidy::bare;
use anyhow::Result;
use std::time::{Duration, Instant};
use tauri_plugin_global_shortcut::Modifiers;

#[cfg(target_os = "macos")]
use mac as system;
#[cfg(windows)]
use windows as system;

/// A key press or click this old wasn't the shortcut, Esc or the pill's cross:
/// those are reported right away.
const SETTLED: Duration = Duration::from_millis(300);
/// How long the active app may take to show the last words typed.
const PATIENCE: Duration = Duration::from_millis(500);
/// The most characters to leave for the end to retype for a comma.
const LEFT: usize = 200;

/// Whether words can be typed while they are being said.
pub fn can_follow() -> bool {
    system::can_follow()
}

/// Words typed while the user is still speaking.
pub struct Typed {
    text: String,
    /// Which app was active and how often the user had pressed a key or
    /// clicked, and when either changed. From then on the cursor may be
    /// elsewhere, so nothing is corrected.
    app: Option<i32>,
    touches: u32,
    touched: Option<Instant>,
    paused: bool,
    /// Whether the active app has shown it can tell what is before the cursor.
    /// Many can't, and some say something else.
    checked: bool,
}

impl Typed {
    pub fn new() -> Self {
        Self {
            text: String::new(),
            app: system::active_app(),
            touches: system::touches(),
            touched: None,
            paused: false,
            checked: false,
        }
    }

    /// Makes what was typed match `text`. Returns false once it no longer can.
    pub fn follow(&mut self, text: &str) -> bool {
        if self.paused {
            return true;
        }
        if self.is_touched() {
            return !self.is_lost();
        }
        let (delete, add) = step(&self.text, text);
        if (delete, add) == (0, "") {
            return true;
        }
        if !self.is_in_place() && delete > 0 {
            return true; // the app may still be busy, so try again later
        }
        if let Err(e) = system::edit(delete, add, Modifiers::empty()) {
            eprintln!("typing: {e:#}");
            return false;
        }
        let kept = self.text.char_indices().rev().take(delete).last();
        self.text
            .truncate(kept.map_or(self.text.len(), |(at, _)| at));
        self.text.push_str(add);
        true
    }

    /// The shortcut is down, so anything typed now could become a command.
    pub fn pause(&mut self) {
        self.paused = true;
    }

    /// The shortcut is up again. Later key presses are not part of it.
    pub fn resume(&mut self) {
        if !self.is_lost() {
            (self.touches, self.touched) = (system::touches(), None);
        }
    }

    /// Replaces what was typed with the final text.
    pub fn finish(mut self, text: &str, held: Modifiers) -> Result<()> {
        let (delete, add) = change(&self.text, text);
        if delete == 0 {
            return system::edit(0, add, held);
        }
        let began = Instant::now();
        while !self.is_touched() && began.elapsed() < PATIENCE {
            if self.is_in_place() {
                return system::edit(delete, add, held);
            }
            std::thread::sleep(PATIENCE / 10);
        }
        system::edit(0, &rest(&self.text, text), held)
    }

    /// Deletes what was typed, if the cursor is still there.
    pub fn remove(mut self) -> Result<()> {
        if self.text.is_empty() || self.is_touched() || !self.is_in_place() {
            return Ok(());
        }
        system::edit(self.text.chars().count(), "", Modifiers::empty())
    }

    /// Whether the cursor is still right after the words typed, as far as the
    /// active app can tell.
    fn is_in_place(&mut self) -> bool {
        let before = system::before_cursor(self.text.encode_utf16().count());
        // Web pages can show a space as one that doesn't break lines.
        let same = before.map(|before| before.replace('\u{a0}', " ") == self.text);
        self.checked |= same == Some(true) && !self.text.is_empty();
        same != Some(false) || !self.checked
    }

    fn is_touched(&mut self) -> bool {
        let same = system::touches() == self.touches && system::active_app() == self.app;
        if self.touched.is_none() && !same {
            self.touched = Some(Instant::now());
        }
        self.touched.is_some()
    }

    fn is_lost(&self) -> bool {
        self.touched.is_some_and(|at| at.elapsed() > SETTLED)
    }
}

/// Types `text`. The shortcut's own keys may still be down, so those in `held`
/// are let go.
pub fn insert(text: &str, held: Modifiers) -> Result<()> {
    system::edit(0, text, held)
}

/// How many characters to delete from the end of `from`, and what to add then,
/// to get `to`.
fn change<'a>(from: &str, to: &'a str) -> (usize, &'a str) {
    let same = from.chars().zip(to.chars()).take_while(|(a, b)| a == b);
    let same: usize = same.map(|(a, _)| a.len_utf8()).sum();
    (from[same..].chars().count(), &to[same..])
}

/// What to delete and add while the user is still speaking.
fn step<'a>(typed: &str, text: &'a str) -> (usize, &'a str) {
    let (delete, add) = change(typed, text);
    let mut pairs = typed.split(' ').zip(text.split(' '));
    // Commas and capitals come and go while the words around them are read
    // again. Retyping a sentence for each would flicker.
    if typed.is_empty() || delete > LEFT || pairs.any(|(a, b)| bare(a) != bare(b)) {
        return (delete, add);
    }
    // There can be fewer words than before, for the same reason.
    let more = text.match_indices(' ').nth(typed.split(' ').count() - 1);
    (0, more.map_or("", |(at, _)| &text[at..]))
}

/// The part of `text` after the words already typed, if those have to stay.
fn rest(typed: &str, text: &str) -> String {
    let words = text
        .split_whitespace()
        .skip(typed.split_whitespace().count());
    words.map(|word| format!(" {word}")).collect::<String>() + " "
}

#[cfg(target_os = "macos")]
mod mac {
    use crate::permissions::{access, ask_to_type, Access, Permission};
    use anyhow::{bail, Context, Result};
    use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
    use objc2_core_graphics::{
        CGEvent, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation, CGEventType,
    };
    use objc2_foundation::{ns_string, NSRange, NSString};
    use std::{ffi::c_void, ptr::null_mut};
    use tauri_plugin_global_shortcut::Modifiers;

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXUIElementCreateApplication(pid: i32) -> *mut AnyObject;
        fn AXUIElementSetMessagingTimeout(element: &AnyObject, seconds: f32) -> i32;
        fn AXUIElementCopyAttributeValue(
            element: &AnyObject,
            name: &NSString,
            value: *mut *mut AnyObject,
        ) -> i32;
        fn AXUIElementCopyParameterizedAttributeValue(
            element: &AnyObject,
            name: &NSString,
            parameter: &AnyObject,
            value: *mut *mut AnyObject,
        ) -> i32;
        fn AXValueCreate(kind: u32, value: *const c_void) -> *mut AnyObject;
        fn AXValueGetValue(value: &AnyObject, kind: u32, result: *mut c_void) -> u8;
    }
    /// A place and a length in a text, as an AXValue.
    const RANGE: u32 = 4;

    const DELETE: u16 = 51;
    /// The most a single key press can carry, in UTF-16 units.
    const CHUNK: usize = 20;

    pub fn can_follow() -> bool {
        access(Permission::Typing) == Access::Allowed
    }

    /// How often the user has pressed a key or clicked. What `edit` types is
    /// not in here, because it enters the system further along.
    pub fn touches() -> u32 {
        let kinds = [
            CGEventType::KeyDown,
            CGEventType::LeftMouseDown,
            CGEventType::RightMouseDown,
            CGEventType::OtherMouseDown,
        ];
        let count = |kind| {
            CGEventSource::counter_for_event_type(CGEventSourceStateID::HIDSystemState, kind)
        };
        kinds.map(count).iter().fold(0, |a, b| a.wrapping_add(*b))
    }

    /// Deletes characters before the cursor, then types `text`.
    pub fn edit(delete: usize, text: &str, held: Modifiers) -> Result<()> {
        if !can_follow() {
            ask_to_type();
            bail!("macOS doesn't allow typing yet");
        }
        let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState);
        let press = |key: u16, down: bool, text: &[u16]| {
            let event = CGEvent::new_keyboard_event(source.as_deref(), key, down)
                .context("could not press a key")?;
            if !text.is_empty() {
                // SAFETY: the pointer and length are those of a slice.
                unsafe {
                    CGEvent::keyboard_set_unicode_string(
                        Some(&event),
                        text.len() as _,
                        text.as_ptr(),
                    )
                };
            }
            // Whatever is still held must not turn this into a command.
            CGEvent::set_flags(Some(&event), CGEventFlags(0));
            CGEvent::post(CGEventTapLocation::SessionEventTap, Some(&event));
            anyhow::Ok(())
        };
        for (modifier, key) in [
            (Modifiers::SHIFT, 56),
            (Modifiers::CONTROL, 59),
            (Modifiers::ALT, 58),
            (Modifiers::SUPER, 55),
        ] {
            if held.contains(modifier) {
                press(key, false, &[])?;
            }
        }
        for _ in 0..delete {
            press(DELETE, true, &[])?;
            press(DELETE, false, &[])?;
        }
        let mut chunk = Vec::new();
        for c in text.chars() {
            if chunk.len() + c.len_utf16() > CHUNK {
                press(0, true, &chunk)?;
                chunk.clear();
            }
            chunk.extend_from_slice(c.encode_utf16(&mut [0; 2]));
        }
        if !chunk.is_empty() {
            press(0, true, &chunk)?;
        }
        Ok(())
    }

    pub fn active_app() -> Option<i32> {
        // SAFETY: a class method that returns an object, one that may return an
        // object, and that object's integer process identifier.
        unsafe {
            let workspace: Retained<AnyObject> = msg_send![class!(NSWorkspace), sharedWorkspace];
            let app: Option<Retained<AnyObject>> = msg_send![&*workspace, frontmostApplication];
            Some(msg_send![&*app?, processIdentifier])
        }
    }

    /// So many UTF-16 units before the cursor, if the active app tells.
    pub fn before_cursor(length: usize) -> Option<String> {
        // SAFETY: every element and value below is used as what its maker says
        // it is, and what a "create" or "copy" function returns is released.
        unsafe {
            let copy = |element: &AnyObject, name: &NSString| {
                let mut value = null_mut();
                AXUIElementCopyAttributeValue(element, name, &mut value);
                Retained::from_raw(value)
            };
            let app = Retained::from_raw(AXUIElementCreateApplication(active_app()?))?;
            AXUIElementSetMessagingTimeout(&app, 0.2);
            let field = copy(&app, ns_string!("AXFocusedUIElement"))?;
            let selected = copy(&field, ns_string!("AXSelectedTextRange"))?;
            let mut range = NSRange::new(0, 0);
            if AXValueGetValue(&selected, RANGE, (&raw mut range).cast()) == 0 {
                return None;
            }
            if range.length > 0 || range.location < length {
                return Some(String::new());
            }
            let wanted = NSRange::new(range.location - length, length);
            let wanted = Retained::from_raw(AXValueCreate(RANGE, (&raw const wanted).cast()))?;
            let mut text = null_mut();
            AXUIElementCopyParameterizedAttributeValue(
                &field,
                ns_string!("AXStringForRange"),
                &wanted,
                &mut text,
            );
            let text = Retained::from_raw(text)?.downcast::<NSString>().ok()?;
            Some(text.to_string())
        }
    }
}

/// Words are only typed at the end here: correcting them needs a way to tell
/// the user's key presses from the app's own.
#[cfg(windows)]
mod windows {
    use anyhow::Result;
    use enigo::{Direction, Enigo, Key, Keyboard, Settings};
    use tauri_plugin_global_shortcut::Modifiers;

    pub fn can_follow() -> bool {
        false
    }

    pub fn touches() -> u32 {
        0
    }

    pub fn active_app() -> Option<i32> {
        None
    }

    pub fn before_cursor(_: usize) -> Option<String> {
        None
    }

    pub fn edit(delete: usize, text: &str, held: Modifiers) -> Result<()> {
        let mut enigo = Enigo::new(&Settings::default())?;
        for (modifier, key) in [
            (Modifiers::SHIFT, Key::Shift),
            (Modifiers::CONTROL, Key::Control),
            (Modifiers::ALT, Key::Alt),
            (Modifiers::SUPER, Key::Meta),
        ] {
            if held.contains(modifier) {
                enigo.key(key, Direction::Release)?;
            }
        }
        for _ in 0..delete {
            enigo.key(Key::Backspace, Direction::Click)?;
        }
        Ok(enigo.text(text)?)
    }
}

#[cfg(test)]
mod tests {
    use super::{change, rest, step};

    #[test]
    fn changes_only_what_differs() {
        for (from, to, delete, add) in [
            ("", "We need", 0, "We need"),
            ("We need", "We need more RAM", 0, " more RAM"),
            ("We need a ramp", "We need a RAM stick", 4, "RAM stick"),
            ("Café is", "Cafés are", 3, "s are"),
            ("Gone", "", 4, ""),
        ] {
            assert_eq!(change(from, to), (delete, add), "{from:?} to {to:?}");
        }
    }

    #[test]
    fn leaves_punctuation_for_the_end() {
        for (typed, text, delete, add) in [
            ("", "We need", 0, "We need"),
            ("We need RAM", "We need", 0, ""),
            (
                "Ship it Thursday",
                "Ship it Thursday, because it",
                0,
                " because it",
            ),
            (
                "Ship it Thursday, because",
                "Ship it Thursday because",
                0,
                "",
            ),
            (
                "Ship it today",
                "Ship it Thursday, because",
                5,
                "Thursday, because",
            ),
        ] {
            assert_eq!(step(typed, text), (delete, add), "{typed:?} to {text:?}");
        }
        let long = "word ".repeat(50) + "end";
        assert_eq!(
            step(&long, &long.replacen("word", "Word,", 1)).0,
            long.len()
        );
    }

    #[test]
    fn adds_the_rest_when_the_cursor_moved() {
        assert_eq!(rest("We need a ramp", "We need a RAM stick."), " stick. ");
        assert_eq!(rest("All of it", "All of it."), " ");
    }
}
