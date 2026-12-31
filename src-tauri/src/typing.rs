//! Types into the active app. On Mac also while the user is still speaking,
//! which means correcting words that were typed a moment ago.

use crate::{
    tidy::{bare, ends_sentence, tidy_words},
    transcribe::Word,
};
use anyhow::Result;
use std::{
    thread::sleep,
    time::{Duration, Instant},
};
use tauri_plugin_global_shortcut::Modifiers;

#[cfg(test)]
use fake as system;
#[cfg(all(target_os = "macos", not(test)))]
use mac as system;
#[cfg(all(windows, not(test)))]
use windows as system;

/// How long the user has to leave the keyboard and mouse alone before typing
/// goes on.
const HANDS_OFF: Duration = Duration::from_millis(700);
/// How long the last words wait for that.
const WAIT: Duration = Duration::from_secs(3);
/// How long the active app may take to show the last words typed.
const PATIENCE: Duration = Duration::from_millis(500);
/// How long to wait for a browser to say where the cursor is. The first time
/// it is asked, it can take a second.
const WAKING: Duration = Duration::from_secs(3);
/// The most characters a correction may delete. What is further back stays.
const REACH: usize = 60;

/// Whether words can be typed while they are being said.
pub fn can_follow() -> bool {
    system::can_follow()
}

/// Words typed while the user is still speaking. They follow the cursor: once
/// the user presses a key or clicks, what is there is left alone, and what is
/// said next is typed wherever the cursor is then.
pub struct Typed {
    /// The words typed since the cursor last moved, as they stand there, and
    /// whether a space comes first.
    words: Vec<Word>,
    spaced: bool,
    /// How many of them are too far back to correct.
    fixed: usize,
    /// The last word typed before the cursor moved, and whether the first word
    /// at the cursor starts a sentence.
    before: Option<Word>,
    starts: Option<bool>,
    /// What the user had touched when the cursor was last in place, what they
    /// have now, and since when.
    rest: Touches,
    seen: Touches,
    touched: Option<Instant>,
    paused: bool,
    /// Since when the active app shows something else than was typed, and
    /// whether it has ever shown the right thing. Many can't tell, and some
    /// say something else.
    astray: Option<Instant>,
    checked: bool,
    /// For the log.
    corrections: usize,
    moves: usize,
    began: Instant,
}

/// How often the user has pressed a key or clicked, and which app is active.
#[derive(Clone, Copy, PartialEq)]
struct Touches(u32, Option<i32>);

impl Touches {
    fn now() -> Self {
        Self(system::touches(), system::active_app())
    }
}

impl Typed {
    pub fn new() -> Self {
        // Chrome describes its pages only once asked, which takes a moment.
        system::is_text_box();
        let now = Touches::now();
        Self {
            words: Vec::new(),
            spaced: false,
            fixed: 0,
            before: None,
            starts: None,
            rest: now,
            seen: now,
            touched: None,
            paused: false,
            astray: None,
            checked: false,
            corrections: 0,
            moves: 0,
            began: Instant::now(),
        }
    }

    /// Types what is new in `words`, everything said so far, and corrects what
    /// has changed. Returns false if that isn't possible.
    pub fn follow(&mut self, words: &[Word]) -> bool {
        if self.paused || self.is_touched() {
            return true;
        }
        match system::is_text_box() {
            Some(false) => {
                // The words wait on the pill until the cursor is in a text box.
                if !self.words.is_empty() {
                    self.leave();
                }
                return false;
            }
            // A page without a text box would take the keys as shortcuts.
            None if system::is_browser() && self.began.elapsed() < WAKING => return true,
            _ => {}
        }
        let since = self.since(words);
        let new = revise(&self.words[self.fixed..], since);
        match self.put(new, "", Modifiers::empty()) {
            Ok(true) => self.astray = None,
            Ok(false) => {
                // The app may still be busy, or have changed the text itself.
                if self.astray.get_or_insert_with(Instant::now).elapsed() > PATIENCE {
                    self.leave();
                }
            }
            Err(e) => {
                eprintln!("typing: {e:#}");
                return false;
            }
        }
        true
    }

    /// The shortcut is down, so anything typed now could become a command.
    pub fn pause(&mut self) {
        if !self.paused {
            // One key press or click is what brought us here: the shortcut,
            // Esc or the pill's cross. More than that was the user's own.
            let now = Touches::now();
            if now.1 == self.rest.1 && now.0.wrapping_sub(self.rest.0) <= 1 {
                self.touched = None;
            } else {
                self.touched = Some(Instant::now());
            }
            self.seen = now;
        }
        self.paused = true;
    }

    /// The shortcut is up again. While it was held it may have repeated.
    pub fn resume(&mut self) {
        let now = Touches::now();
        if now.1 != self.seen.1 {
            self.touched = Some(Instant::now());
        }
        (self.rest, self.seen) = (now, now);
        self.paused = false;
    }

    /// Types the rest of `words`, now that nothing more is coming. Returns false
    /// if there is no text box to type into.
    pub fn finish(mut self, words: &[Word], held: Modifiers) -> Result<bool> {
        let began = Instant::now();
        while began.elapsed() < WAIT && (self.is_touched() || system::is_held()) {
            sleep(HANDS_OFF / 20);
        }
        if self.is_touched() {
            self.leave();
        }
        if system::is_text_box() == Some(false) {
            return Ok(false);
        }
        let began = Instant::now();
        loop {
            let since = self.since(words);
            if self.put(since, " ", held)? {
                break;
            }
            if began.elapsed() > PATIENCE {
                self.leave();
            }
            sleep(PATIENCE / 10);
        }
        // Never log the words themselves.
        eprintln!(
            "typing: {} corrections, the cursor moved {} times",
            self.corrections, self.moves
        );
        Ok(true)
    }

    /// Deletes what was typed, if the cursor is still there.
    pub fn remove(mut self) -> Result<()> {
        if self.is_touched() {
            return Ok(());
        }
        self.fixed = 0;
        let text = self.text(&self.words);
        if text.is_empty() || !self.is_in_place(&text) {
            return Ok(());
        }
        system::edit(text.chars().count(), "", Modifiers::empty())
    }

    /// What was said after the words that are left alone, tidied up.
    fn since(&mut self, words: &[Word]) -> Vec<Word> {
        let last = match self.fixed.checked_sub(1) {
            Some(last) => Some(&self.words[last]),
            None => self.before.as_ref(),
        };
        let from = last.map_or(0, |last| after(words, last));
        let starts = match self.fixed.checked_sub(1) {
            Some(last) => ends_sentence(&self.words[last].text),
            None => *self
                .starts
                .get_or_insert_with(|| starts_sentence(&self.before)),
        };
        tidy_words(&words[from..], starts)
    }

    /// Makes the words that can be corrected, and `end`, stand in the text.
    /// Returns false if the text before the cursor isn't what was typed.
    fn put(&mut self, new: Vec<Word>, end: &str, held: Modifiers) -> Result<bool> {
        if new.is_empty() && self.words.is_empty() {
            return Ok(true);
        }
        if self.words.is_empty() {
            self.spaced = self.needs_space();
        }
        let old = self.text(&self.words[self.fixed..]);
        let text = self.text(&new) + end;
        let (delete, add) = change(&old, &text);
        if delete > 0 && !self.is_in_place(&old) {
            return Ok(false);
        }
        if (delete, add) != (0, "") {
            system::edit(delete, add, held)?;
        }
        self.corrections += usize::from(delete > 0);
        self.words.truncate(self.fixed);
        self.words.extend(new);
        while self.text(&self.words[self.fixed..]).chars().count() > REACH {
            self.fixed += 1;
        }
        Ok(true)
    }

    /// The words as they are typed, with the spaces between them.
    fn text(&self, words: &[Word]) -> String {
        let spaced = words.iter().map(|word| format!(" {}", word.text));
        let text: String = spaced.collect();
        match self.spaced || self.fixed > 0 {
            true => text,
            false => text.trim_start().to_string(),
        }
    }

    /// Leaves everything typed so far alone. What comes next goes wherever the
    /// cursor is.
    fn leave(&mut self) {
        self.before = self.words.pop().or(self.before.take());
        self.words.clear();
        (self.fixed, self.starts) = (0, None);
        (self.touched, self.astray) = (None, None);
        self.rest = self.seen;
        self.moves += 1;
    }

    /// Whether the cursor stands right after another word.
    fn needs_space(&self) -> bool {
        match system::before_cursor(1) {
            Some((before, _)) => {
                before.ends_with(|c: char| !c.is_whitespace() && !"([{\"“‘".contains(c))
            }
            // Two spaces are easier to live with than two words in one.
            None => self.before.is_some(),
        }
    }

    /// Whether the cursor is still right after `text`, as far as the active app
    /// can tell.
    fn is_in_place(&mut self, text: &str) -> bool {
        let before = system::before_cursor(text.encode_utf16().count());
        // Web pages can show a space as one that doesn't break lines.
        // Deleting would remove what the user selected.
        let same =
            before.map(|(before, selected)| !selected && before.replace('\u{a0}', " ") == text);
        self.checked |= same == Some(true) && !text.is_empty();
        same != Some(false) || !self.checked
    }

    /// Whether the user is busy with the keyboard or mouse. Once they are done,
    /// what was typed before is theirs.
    fn is_touched(&mut self) -> bool {
        let now = Touches::now();
        if now != self.seen {
            (self.seen, self.touched) = (now, Some(Instant::now()));
        }
        let Some(at) = self.touched else {
            return false;
        };
        if at.elapsed() < HANDS_OFF || system::is_held() {
            return true;
        }
        self.leave();
        false
    }
}

/// Whether the cursor is where a sentence starts, going by the text before it
/// where the app tells, or else by the last word typed.
fn starts_sentence(before: &Option<Word>) -> bool {
    match system::before_cursor(2) {
        Some((text, _)) => {
            let text = text.trim_end_matches([' ', '\u{a0}']);
            text.is_empty() || text.ends_with(['.', '?', '!', '\n'])
        }
        None => before.as_ref().is_none_or(|word| ends_sentence(&word.text)),
    }
}

/// Types `text`. The shortcut's own keys may still be down, so those in `held`
/// are let go. Returns false if there is no text box to type into.
pub fn insert(text: &str, held: Modifiers) -> Result<bool> {
    if system::is_text_box() == Some(false) {
        return Ok(false);
    }
    system::edit(0, text, held)?;
    Ok(true)
}

/// Where in `words` the ones after `last` begin. The same word can come back
/// with other times, and another word can take its place.
fn after(words: &[Word], last: &Word) -> usize {
    let apart = |word: &Word| (word.end - last.end).abs();
    let same = words
        .iter()
        .enumerate()
        .filter(|(_, word)| bare(&word.text) == bare(&last.text) && apart(word) < 1.0);
    match same.min_by(|(_, a), (_, b)| apart(a).total_cmp(&apart(b))) {
        Some((i, _)) => i + 1,
        None => {
            // One that begins where it did is that word, heard differently.
            let place = (last.start + 0.1).max((last.start + last.end) / 2.0);
            words.iter().take_while(|w| w.start <= place).count()
        }
    }
}

/// What to have in place of the words `typed`, while the user still speaks.
fn revise(typed: &[Word], said: Vec<Word>) -> Vec<Word> {
    // Commas and capitals come and go until the model is done with a word, and
    // retyping for each would flicker.
    let same = typed.iter().zip(&said).take_while(|(typed, said)| {
        typed.text == said.text || !said.settled && bare(&typed.text) == bare(&said.text)
    });
    let same = same.count();
    if same == said.len() {
        return typed.to_vec(); // missing words usually come back
    }
    [&typed[..same], &said[same..]].concat()
}

/// How many characters to delete from the end of `from`, and what to add then,
/// to get `to`.
fn change<'a>(from: &str, to: &'a str) -> (usize, &'a str) {
    let same = from.chars().zip(to.chars()).take_while(|(a, b)| a == b);
    let same: usize = same.map(|(a, _)| a.len_utf8()).sum();
    (from[same..].chars().count(), &to[same..])
}

#[cfg(target_os = "macos")]
#[cfg_attr(test, allow(dead_code))]
mod mac {
    use crate::permissions::{access, ask_to_type, Access, Permission};
    use anyhow::{bail, Context, Result};
    use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
    use objc2_core_graphics::{
        CGEvent, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
        CGEventType, CGMouseButton,
    };
    use objc2_foundation::{ns_string, NSRange, NSString};
    use std::{
        ffi::c_void,
        ptr::null_mut,
        sync::atomic::{AtomicI32, Ordering::Relaxed},
        thread::sleep,
        time::Duration,
    };
    use tauri_plugin_global_shortcut::Modifiers;

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXUIElementCreateApplication(pid: i32) -> *mut AnyObject;
        fn AXUIElementSetMessagingTimeout(element: &AnyObject, seconds: f32) -> i32;
        fn AXUIElementIsAttributeSettable(
            element: &AnyObject,
            name: &NSString,
            settable: *mut u8,
        ) -> i32;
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
    /// Safari can mix up two long pieces of text that arrive at once.
    const PAUSE: Duration = Duration::from_millis(15);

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

    /// The modifier keys that are down.
    fn modifiers() -> CGEventFlags {
        CGEventSource::flags_state(CGEventSourceStateID::HIDSystemState)
    }

    /// Whether a mouse button or a modifier key is down.
    pub fn is_held() -> bool {
        let keys = CGEventFlags::MaskShift
            | CGEventFlags::MaskControl
            | CGEventFlags::MaskAlternate
            | CGEventFlags::MaskCommand;
        let buttons = [CGMouseButton::Left, CGMouseButton::Right];
        let is_down =
            |button| CGEventSource::button_state(CGEventSourceStateID::HIDSystemState, button);
        modifiers().intersects(keys) || buttons.into_iter().any(is_down)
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
        for (modifier, flag, key) in [
            (Modifiers::SHIFT, CGEventFlags::MaskShift, 56),
            (Modifiers::CONTROL, CGEventFlags::MaskControl, 59),
            (Modifiers::ALT, CGEventFlags::MaskAlternate, 58),
            (Modifiers::SUPER, CGEventFlags::MaskCommand, 55),
        ] {
            if held.contains(modifier) && modifiers().contains(flag) {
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
                press(0, false, &chunk)?;
                sleep(PAUSE);
                chunk.clear();
            }
            chunk.extend_from_slice(c.encode_utf16(&mut [0; 2]));
        }
        if !chunk.is_empty() {
            press(0, true, &chunk)?;
            press(0, false, &chunk)?;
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

    /// An attribute of an element of another app.
    ///
    /// # Safety
    /// `element` has to be an accessibility element.
    unsafe fn copy(element: &AnyObject, name: &NSString) -> Option<Retained<AnyObject>> {
        let mut value = null_mut();
        AXUIElementCopyAttributeValue(element, name, &mut value);
        Retained::from_raw(value)
    }

    /// The element with the cursor in the active app, if it tells.
    fn focused() -> Option<Retained<AnyObject>> {
        // Chrome, and apps built on it, describe what they show only once
        // asked for something like this.
        static ASKED: AtomicI32 = AtomicI32::new(0);
        let pid = active_app()?;
        // SAFETY: what a "create" or "copy" function returns is released.
        unsafe {
            let app = Retained::from_raw(AXUIElementCreateApplication(pid))?;
            AXUIElementSetMessagingTimeout(&app, 0.2);
            if ASKED.swap(pid, Relaxed) != pid {
                copy(&app, ns_string!("AXRole"));
            }
            copy(&app, ns_string!("AXFocusedUIElement"))
        }
    }

    /// Whether the active app is a web browser, which says where the cursor is
    /// once it has woken up to being asked.
    pub fn is_browser() -> bool {
        const BROWSERS: [&str; 8] = [
            "com.apple.Safari",
            "com.google.Chrome",
            "com.brave.Browser",
            "com.microsoft.edgemac",
            "company.thebrowser.",
            "com.vivaldi.Vivaldi",
            "com.operasoftware.Opera",
            "org.chromium.Chromium",
        ];
        let Some(pid) = active_app() else {
            return false;
        };
        // SAFETY: a class method that may return an app, and its identifier.
        unsafe {
            let app: Option<Retained<AnyObject>> = msg_send![
                class!(NSRunningApplication),
                runningApplicationWithProcessIdentifier: pid
            ];
            let Some(app) = app else {
                return false;
            };
            let id: Option<Retained<NSString>> = msg_send![&*app, bundleIdentifier];
            id.is_some_and(|id| BROWSERS.iter().any(|b| id.to_string().starts_with(b)))
        }
    }

    /// Whether the cursor is somewhere that takes text. Browsers send the keys
    /// to the page when it isn't, where they could set off its shortcuts.
    pub fn is_text_box() -> Option<bool> {
        let field = focused()?;
        // SAFETY: the element is one, and the role is a string.
        unsafe {
            let role = copy(&field, ns_string!("AXRole"))?
                .downcast::<NSString>()
                .ok()?;
            let mut settable = 0;
            AXUIElementIsAttributeSettable(&field, ns_string!("AXValue"), &mut settable);
            let role = role.to_string();
            let controls = [
                "AXButton",
                "AXLink",
                "AXCheckBox",
                "AXRadioButton",
                "AXPopUpButton",
                "AXMenuButton",
            ];
            // A web page itself has the cursor when nothing on it does.
            let page = role == "AXWebArea" && settable == 0;
            Some(!page && !controls.contains(&role.as_str()))
        }
    }

    /// Up to so many UTF-16 units before the cursor, or before what is
    /// selected, and whether anything is, if the active app tells.
    pub fn before_cursor(length: usize) -> Option<(String, bool)> {
        let field = focused()?;
        // SAFETY: every element and value below is used as what its maker says
        // it is, and what a "create" or "copy" function returns is released.
        unsafe {
            let selected = copy(&field, ns_string!("AXSelectedTextRange"))?;
            let mut range = NSRange::new(0, 0);
            if AXValueGetValue(&selected, RANGE, (&raw mut range).cast()) == 0 {
                return None;
            }
            let selected = range.length > 0;
            let length = length.min(range.location);
            if length == 0 {
                return Some((String::new(), selected));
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
            Some((text.to_string(), selected))
        }
    }
}

/// Words are only typed at the end here: correcting them needs a way to tell
/// the user's key presses from the app's own.
#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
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

    pub fn is_held() -> bool {
        false
    }

    pub fn active_app() -> Option<i32> {
        None
    }

    pub fn before_cursor(_: usize) -> Option<(String, bool)> {
        None
    }

    pub fn is_text_box() -> Option<bool> {
        None
    }

    pub fn is_browser() -> bool {
        false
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

/// A text box to test with, and someone at the keyboard.
#[cfg(test)]
mod fake {
    use anyhow::Result;
    use std::cell::RefCell;
    use tauri_plugin_global_shortcut::Modifiers;

    #[derive(Default)]
    pub struct Desk {
        pub before: String,
        pub after: String,
        pub touches: u32,
        pub app: i32,
        pub held: bool,
        /// Whether the app tells what is before the cursor.
        pub tells: bool,
        /// Whether nothing that takes text has the cursor, and whether the user
        /// selected something.
        pub nowhere: bool,
        pub selected: bool,
        /// The most characters deleted at once.
        pub most: usize,
    }

    thread_local!(pub static DESK: RefCell<Desk> = RefCell::default());

    pub fn can_follow() -> bool {
        true
    }

    pub fn touches() -> u32 {
        DESK.with_borrow(|desk| desk.touches)
    }

    pub fn is_held() -> bool {
        DESK.with_borrow(|desk| desk.held)
    }

    pub fn active_app() -> Option<i32> {
        DESK.with_borrow(|desk| Some(desk.app))
    }

    pub fn is_text_box() -> Option<bool> {
        DESK.with_borrow(|desk| Some(!desk.nowhere))
    }

    pub fn is_browser() -> bool {
        false
    }

    pub fn before_cursor(length: usize) -> Option<(String, bool)> {
        DESK.with_borrow(|desk| {
            let units: Vec<u16> = desk.before.encode_utf16().collect();
            let from = units.len().saturating_sub(length);
            let text = String::from_utf16_lossy(&units[from..]);
            desk.tells.then_some((text, desk.selected))
        })
    }

    pub fn edit(delete: usize, text: &str, _: Modifiers) -> Result<()> {
        DESK.with_borrow_mut(|desk| {
            desk.most = desk.most.max(delete);
            for _ in 0..delete {
                desk.before.pop().expect("deleted more than there is");
            }
            desk.before.push_str(text);
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{after, change, fake::DESK, Typed, HANDS_OFF, REACH};
    use crate::transcribe::tests::said;
    use std::thread::sleep;
    use tauri_plugin_global_shortcut::Modifiers;

    fn text() -> String {
        DESK.with_borrow(|desk| format!("{}|{}", desk.before, desk.after))
    }

    /// The user makes the text look like this, with the cursor at the bar.
    fn user(text: &str) {
        DESK.with_borrow_mut(|desk| {
            let (before, after) = text.split_once('|').unwrap();
            (desk.before, desk.after) = (before.into(), after.into());
            desk.touches += 3;
        });
    }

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
    fn types_and_corrects_while_speaking() {
        let mut typed = Typed::new();
        for (reading, settled, shown) in [
            ("we need", 0, "We need|"),
            ("we need a ramp", 0, "We need a ramp|"),
            // Fewer words usually come back, and commas wait.
            ("we need", 0, "We need a ramp|"),
            ("We need, a ramp on", 0, "We need a ramp on|"),
            ("We need, a RAM stick", 0, "We need a RAM stick|"),
            (
                "We need, um, a RAM stick. so",
                6,
                "We need, a RAM stick. So|",
            ),
        ] {
            assert!(typed.follow(&said(reading, settled)));
            assert_eq!(text(), shown, "after {reading:?}");
        }
        let end = said("We need, um, a RAM stick. So order one.", 9);
        assert!(typed.finish(&end, Modifiers::empty()).unwrap());
        assert_eq!(text(), "We need, a RAM stick. So order one. |");
    }

    #[test]
    fn goes_on_wherever_the_user_puts_the_cursor() {
        for tells in [true, false] {
            DESK.with_borrow_mut(|desk| {
                (desk.before, desk.after) = Default::default();
                desk.tells = tells;
            });
            // Clicking into the text box after starting to speak.
            let mut typed = Typed::new();
            user("|");
            typed.follow(&said("We need", 0));
            assert_eq!(text(), "|", "typed while the user was busy");
            sleep(HANDS_OFF);
            typed.follow(&said("We need a ramp", 0));
            assert_eq!(text(), "We need a ramp|");
            // Changing a word, then going on after it.
            user("We need a RAM|");
            typed.follow(&said("We need a ramp stick", 0));
            assert_eq!(text(), "We need a RAM|");
            sleep(HANDS_OFF);
            typed.follow(&said("We need a ramp stick today", 0));
            assert_eq!(text(), "We need a RAM stick today|");
            // The words from before are the user's, whatever the model says.
            typed.follow(&said("They need the ramp stick for", 6));
            assert_eq!(text(), "We need a RAM stick for|");
            // Going on in the middle of what is there.
            user("We| need a RAM stick for");
            sleep(HANDS_OFF);
            let end = said("They need the ramp stick for really", 7);
            typed.finish(&end, Modifiers::empty()).unwrap();
            assert_eq!(text(), "We really | need a RAM stick for");
        }
    }

    #[test]
    fn follows_the_sentence_it_joins() {
        DESK.with_borrow_mut(|desk| desk.tells = true);
        for (there, typed) in [
            ("Dear Sam, thanks|", "Dear Sam, thanks for the notes|"),
            ("Done. |", "Done. For the notes|"),
            ("|", "For the notes|"),
        ] {
            user(there);
            DESK.with_borrow_mut(|desk| desk.selected = there.starts_with("Dear"));
            let mut typed_now = Typed::new();
            typed_now.follow(&said("for the notes", 0));
            assert_eq!(text(), typed, "after {there:?}");
        }
    }

    #[test]
    fn waits_for_a_text_box() {
        DESK.with_borrow_mut(|desk| (desk.nowhere, desk.tells) = (true, true));
        let mut typed = Typed::new();
        assert!(!typed.follow(&said("We need", 0)), "should show the words");
        assert_eq!(text(), "|");
        user("Earlier text|");
        DESK.with_borrow_mut(|desk| desk.nowhere = false);
        assert!(typed.follow(&said("We need a", 0)), "busy, so no pill");
        sleep(HANDS_OFF);
        assert!(typed.follow(&said("We need a RAM", 0)));
        assert_eq!(text(), "Earlier text We need a RAM|");
        DESK.with_borrow_mut(|desk| desk.nowhere = true);
        assert!(!typed.follow(&said("We need a RAM stick", 0)));
        let end = said("We need a RAM stick.", 5);
        assert!(!typed.finish(&end, Modifiers::empty()).unwrap());
        assert_eq!(text(), "Earlier text We need a RAM|");
    }

    #[test]
    fn the_shortcut_is_not_an_edit() {
        let press = || DESK.with_borrow_mut(|desk| desk.touches += 1);
        let mut typed = Typed::new();
        typed.follow(&said("We need a ramp", 0));
        press();
        typed.follow(&said("We need a RAM", 0)); // before word of it arrives
        typed.pause();
        press(); // it repeats while held
        typed.resume();
        typed
            .finish(&said("We need a RAM.", 4), Modifiers::empty())
            .unwrap();
        assert_eq!(text(), "We need a RAM. |");

        // Esc takes back all of it, but not what was there.
        let mut typed = Typed::new();
        let long = "word ".repeat(60);
        typed.follow(&said(&long, 0));
        press();
        typed.pause();
        typed.resume();
        typed.remove().unwrap();
        assert_eq!(text(), "We need a RAM. |");
    }

    #[test]
    fn never_retypes_much() {
        let long = "one two three four five six seven eight nine ten ".repeat(8);
        let mut typed = Typed::new();
        let mut words = said(&long, 0);
        for count in 1..=words.len() {
            typed.follow(&words[..count]);
        }
        words[0].text = "Once".into();
        words[77].text = "eighty".into();
        typed.finish(&words, Modifiers::empty()).unwrap();
        let shown = text();
        assert!(shown.starts_with("One two"), "{shown}");
        assert!(shown.ends_with("six seven eighty nine ten |"), "{shown}");
        assert_eq!(shown.split(' ').count(), words.len() + 1, "{shown}");
        assert!(DESK.with_borrow(|desk| desk.most) <= REACH);
    }

    #[test]
    fn finds_where_to_go_on() {
        let words = said("we need the the ramp", 0);
        for (i, word) in words.iter().enumerate() {
            assert_eq!(after(&words, word), i + 1);
        }
        let mut last = words[4].clone();
        for (text, longer) in [("RAM", 0.1), ("amp", -0.3)] {
            (last.text, last.end) = (text.into(), words[4].end + longer);
            assert_eq!(after(&words, &last), 5);
        }
    }
}
