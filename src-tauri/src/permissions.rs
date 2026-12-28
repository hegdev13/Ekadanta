//! What the system lets Ekadanta do, as it is right now rather than as it was
//! when last asked.

use crate::audio::{Recording, Source};
use serde::{Deserialize, Serialize};
use std::{
    process::Command,
    thread,
    time::{Duration, Instant},
};
pub use system::ask_to_type;

#[derive(Clone, Copy, PartialEq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    Allowed,
    Denied,
    /// The system will ask when it is first needed.
    Unasked,
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Permission {
    Microphone,
    Typing,
    Computer,
}

/// The permissions this system has, and where each one stands.
#[tauri::command(async)]
pub fn permissions() -> Vec<(Permission, Access)> {
    #[cfg(target_os = "macos")]
    let needed = [
        Permission::Microphone,
        Permission::Typing,
        Permission::Computer,
    ];
    #[cfg(windows)]
    let needed = [Permission::Microphone];
    needed.into_iter().map(|p| (p, system::access(p))).collect()
}

pub fn access(permission: Permission) -> Access {
    system::access(permission)
}

/// Has the system ask the user, or opens its settings if it no longer will.
#[tauri::command(async)]
pub fn allow(permission: Permission) -> Result<(), String> {
    let source = match permission {
        Permission::Microphone => Source::Microphone,
        Permission::Computer => Source::Computer,
        Permission::Typing => {
            ask_to_type();
            return open_settings(permission);
        }
    };
    if system::access(permission) != Access::Unasked {
        return open_settings(permission);
    }
    // Opening the device is what makes the system ask. The sound is dropped.
    let recording = Recording::start(source).map_err(|e| e.to_string())?;
    let asked = Instant::now();
    while system::access(permission) == Access::Unasked && asked.elapsed().as_secs() < 60 {
        thread::sleep(Duration::from_millis(300));
        recording.take();
    }
    Ok(())
}

fn open_settings(permission: Permission) -> Result<(), String> {
    let opener = if cfg!(windows) { "explorer" } else { "open" };
    Command::new(opener)
        .arg(system::settings(permission))
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
mod system {
    use super::{Access, Permission};
    use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
    use objc2_foundation::{ns_string, NSString};
    use std::{
        ffi::{c_char, c_int, c_void, CStr},
        sync::OnceLock,
    };

    #[link(name = "AVFoundation", kind = "framework")]
    extern "C" {}
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrusted() -> u8;
        fn AXIsProcessTrustedWithOptions(options: &AnyObject) -> u8;
    }
    extern "C" {
        fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
        fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
    }

    pub fn access(permission: Permission) -> Access {
        match permission {
            Permission::Microphone => {
                // SAFETY: a class method that takes an NSString and returns an NSInteger.
                let status: isize = unsafe {
                    // "soun" is AVMediaTypeAudio.
                    msg_send![class!(AVCaptureDevice), authorizationStatusForMediaType: ns_string!("soun")]
                };
                match status {
                    0 => Access::Unasked,
                    3 => Access::Allowed,
                    _ => Access::Denied,
                }
            }
            // SAFETY: takes nothing and returns a Boolean.
            Permission::Typing => match unsafe { AXIsProcessTrusted() } {
                0 => Access::Denied,
                _ => Access::Allowed,
            },
            Permission::Computer => computer_audio(),
        }
    }

    /// Has macOS ask, unless it is allowed already. That also puts Ekadanta on
    /// the list, so there is a switch to turn on.
    pub fn ask_to_type() {
        // SAFETY: class methods that take and return objects, and a function
        // that takes a dictionary with this option.
        unsafe {
            let yes: Retained<AnyObject> = msg_send![class!(NSNumber), numberWithBool: true];
            let options: Retained<AnyObject> = msg_send![
                class!(NSDictionary),
                dictionaryWithObject: &*yes,
                forKey: ns_string!("AXTrustedCheckOptionPrompt")
            ];
            AXIsProcessTrustedWithOptions(&options);
        }
    }

    /// There is no public way to ask about this one: macOS just sends silence
    /// when it is denied. If the private function is missing, nobody can tell.
    fn computer_audio() -> Access {
        type Preflight = unsafe extern "C" fn(&NSString, *const c_void) -> c_int;
        static PREFLIGHT: OnceLock<Option<Preflight>> = OnceLock::new();
        const TCC: &CStr = c"/System/Library/PrivateFrameworks/TCC.framework/Versions/A/TCC";
        // SAFETY: both names are valid C strings, and the function takes a
        // CFString, which NSString can stand in for, and an optional dictionary.
        let preflight = PREFLIGHT.get_or_init(|| unsafe {
            let library = dlopen(TCC.as_ptr(), 1); // RTLD_LAZY
            if library.is_null() {
                return None;
            }
            let function = dlsym(library, c"TCCAccessPreflight".as_ptr());
            (!function.is_null()).then(|| std::mem::transmute::<*mut c_void, Preflight>(function))
        });
        let Some(preflight) = preflight else {
            return Access::Unknown;
        };
        // SAFETY: as above.
        match unsafe { preflight(ns_string!("kTCCServiceAudioCapture"), std::ptr::null()) } {
            0 => Access::Allowed,
            1 => Access::Denied,
            2 => Access::Unasked,
            _ => Access::Unknown,
        }
    }

    pub fn settings(permission: Permission) -> &'static str {
        match permission {
            Permission::Microphone => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"
            }
            Permission::Typing => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
            Permission::Computer => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_AudioCapture"
            }
        }
    }
}

#[cfg(windows)]
mod system {
    use super::{Access, Permission};
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};

    pub const MICROPHONE_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";

    /// Windows lets every app type.
    pub fn ask_to_type() {}

    /// Windows has one switch for the microphone and one below it for desktop apps.
    pub fn access(permission: Permission) -> Access {
        if permission != Permission::Microphone {
            return Access::Allowed;
        }
        let user = RegKey::predef(HKEY_CURRENT_USER);
        let read =
            |key: &str| -> Option<String> { user.open_subkey(key).ok()?.get_value("Value").ok() };
        let switches = [
            read(MICROPHONE_KEY),
            read(&format!(r"{MICROPHONE_KEY}\NonPackaged")),
        ];
        match switches {
            _ if switches.iter().flatten().any(|v| v == "Deny") => Access::Denied,
            [Some(_), _] => Access::Allowed,
            _ => Access::Unknown,
        }
    }

    pub fn settings(_: Permission) -> &'static str {
        "ms-settings:privacy-microphone"
    }
}

#[cfg(windows)]
pub use system::MICROPHONE_KEY;

#[cfg(test)]
mod tests {
    /// The answers depend on the computer; asking must not crash.
    #[test]
    fn reports_every_permission() {
        let all = super::permissions();
        println!("{all:?}");
        assert_eq!(all.len(), if cfg!(target_os = "macos") { 3 } else { 1 });
    }
}
