//! Who is in a Zoom call and who is speaking, read from the labels Zoom gives
//! to screen readers. Nothing else in the window is looked at, and only while
//! taking notes. Uses the same macOS permission as typing.

/// The name in a label such as "Asha Rao, Computer audio muted, Video on".
#[cfg_attr(windows, allow(dead_code))]
fn name(label: &str) -> Option<&str> {
    let commas = || label.match_indices(", ").map(|(at, _)| at);
    if commas().count() < 2 {
        return None; // a group of people, or something else
    }
    // Names can contain commas too. Other languages have other words here.
    let status = ["Computer audio", "Audio", "No audio", "Telephone"];
    commas()
        .find(|at| status.iter().any(|s| label[at + 2..].starts_with(s)))
        .or_else(|| commas().next())
        .map(|at| &label[..at])
}

#[cfg(windows)]
#[derive(Default)]
pub struct Zoom {}

#[cfg(windows)]
impl Zoom {
    pub fn people(&mut self) -> Vec<String> {
        Vec::new()
    }
}

#[cfg(target_os = "macos")]
pub use mac::Zoom;

#[cfg(target_os = "macos")]
mod mac {
    use super::name;
    use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
    use objc2_foundation::{ns_string, NSArray, NSString};
    use std::ptr::null_mut;

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXUIElementCreateApplication(pid: i32) -> *mut AnyObject;
        fn AXUIElementSetMessagingTimeout(element: &AnyObject, seconds: f32) -> i32;
        fn AXUIElementCopyMultipleAttributeValues(
            element: &AnyObject,
            names: &NSArray<NSString>,
            options: u32,
            values: *mut *mut NSArray,
        ) -> i32;
    }

    /// How deep in a window the group of people can be.
    const DEPTH: usize = 6;
    /// Look through the whole window again after this many quick looks.
    const QUICK_LOOKS: u32 = 10;

    struct Element {
        role: String,
        label: String,
        children: Vec<Retained<AnyObject>>,
    }

    fn read(element: &AnyObject) -> Option<Element> {
        let wanted = NSArray::from_slice(&[
            ns_string!("AXRole"),
            ns_string!("AXDescription"),
            ns_string!("AXChildren"),
        ]);
        let mut values = null_mut();
        // SAFETY: `element` is an AXUIElement, and the array that comes back,
        // if any, is ours to release. CFArray and NSArray are interchangeable.
        let values = unsafe {
            AXUIElementCopyMultipleAttributeValues(element, &wanted, 0, &mut values);
            Retained::from_raw(values)
        }?;
        // What an element doesn't have comes back as an error value.
        let text = |i| {
            let text = values.objectAtIndex(i).downcast::<NSString>();
            text.map_or_else(|_| String::new(), |text| text.to_string())
        };
        let children = values.objectAtIndex(2).downcast::<NSArray>();
        Some(Element {
            role: text(0),
            label: text(1),
            children: children.map_or_else(|_| Vec::new(), |all| all.to_vec()),
        })
    }

    /// The names on the tiles directly inside this element.
    fn names(group: &Element) -> Vec<String> {
        let tiles = group.children.iter().filter_map(|child| read(child));
        tiles
            .filter(|tile| tile.role == "AXTabGroup")
            .filter_map(|tile| Some(name(&tile.label)?.to_string()))
            .collect()
    }

    /// Finds the element that holds the tiles.
    fn search(element: &Retained<AnyObject>, depth: usize) -> Option<Retained<AnyObject>> {
        let this = read(element)?;
        if ["AXWebArea", "AXMenuBar", "AXButton"].contains(&this.role.as_str()) {
            return None;
        }
        if !names(&this).is_empty() {
            return Some(element.clone());
        }
        if depth == 0 {
            return None;
        }
        this.children.iter().find_map(|c| search(c, depth - 1))
    }

    fn application() -> Option<Retained<AnyObject>> {
        // SAFETY: a class method that takes an NSString and returns an array of
        // running applications, which have an integer process identifier.
        let pid: i32 = unsafe {
            let running: Retained<NSArray> = msg_send![
                class!(NSRunningApplication),
                runningApplicationsWithBundleIdentifier: ns_string!("us.zoom.xos")
            ];
            msg_send![&*running.firstObject()?, processIdentifier]
        };
        // SAFETY: returns an AXUIElement that is ours to release.
        unsafe {
            let app = Retained::from_raw(AXUIElementCreateApplication(pid))?;
            AXUIElementSetMessagingTimeout(&app, 1.0);
            Some(app)
        }
    }

    /// Remembers where the tiles are, because searching takes ten times as
    /// long, and finds nothing while Zoom is on another desktop.
    #[derive(Default)]
    pub struct Zoom {
        tiles: Option<Retained<AnyObject>>,
        looks: u32,
    }

    impl Zoom {
        /// Everyone Zoom shows, with whoever spoke last at the end: Zoom moves
        /// their tile to the front, to draw a frame around it.
        pub fn people(&mut self) -> Vec<String> {
            self.looks += 1;
            if self.tiles.is_none() || self.looks > QUICK_LOOKS {
                self.looks = 0;
                let found = application().and_then(|app| search(&app, DEPTH));
                self.tiles = found.or(self.tiles.take());
            }
            let tiles = self.tiles.as_ref().and_then(|tiles| read(tiles));
            let people = tiles.map_or_else(Vec::new, |tiles| names(&tiles));
            if people.is_empty() {
                self.tiles = None;
            }
            people
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_name_in_a_label() {
        let on = |name: &str| format!("{name}, Computer audio unmuted, Video on");
        assert_eq!(name(&on("Asha Rao")), Some("Asha Rao"));
        assert_eq!(name(&on("Rao, Asha")), Some("Rao, Asha"));
        assert_eq!(
            name("Asha Rao, No audio connected, Video off, Hand raised"),
            Some("Asha Rao")
        );
        assert_eq!(
            name("Asha Rao, Audio de l’ordinateur désactivé, Vidéo activée"),
            Some("Asha Rao")
        );
        assert_eq!(name("Gallery view"), None);
        println!("right now: {}", Zoom::default().people().len());
    }
}
