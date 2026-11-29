//! The language of the texts shown to the user: German on a German Windows, English on
//! every other. Each text stands in the code in both languages, see `tr!` and `trf!`.

use std::sync::atomic::{AtomicBool, Ordering};

/// German until `init` has asked the system, so that tests read the same on every computer.
static GERMAN: AtomicBool = AtomicBool::new(true);

/// Takes the language from the system. A front end calls this once at its start.
pub fn init() {
    GERMAN.store(system_is_german(), Ordering::Relaxed);
}

/// Whether texts are shown in German rather than in English.
pub fn german() -> bool {
    GERMAN.load(Ordering::Relaxed)
}

/// The display language of the user's Windows, not the format of dates and numbers.
#[cfg(windows)]
fn system_is_german() -> bool {
    // SAFETY: the function takes no arguments and only returns a number.
    is_german(unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() })
}

#[cfg(not(windows))]
fn system_is_german() -> bool {
    ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty())).is_some_and(|v| v.starts_with("de"))
}

/// The low ten bits of a Windows language id name the language, the others its region:
/// German of Germany, Austria, Switzerland and so on all count.
#[cfg(any(windows, test))]
fn is_german(language_id: u16) -> bool {
    const LANG_GERMAN: u16 = 0x07;
    language_id & 0x3ff == LANG_GERMAN
}

/// A text in the language of the user: `tr!("Deutsch", "English")`.
#[macro_export]
macro_rules! tr {
    ($de:literal, $en:literal) => {
        if $crate::lang::german() { $de } else { $en }
    };
}

/// Like `tr!`, for a text with values in it as `format!` takes them:
/// `trf!("{n} Kontakte", "{n} contacts")`.
#[macro_export]
macro_rules! trf {
    ($de:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::lang::german() { format!($de $(, $arg)*) } else { format!($en $(, $arg)*) }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_german_systems_get_german() {
        // de-DE, de-CH, de-AT, de-LU, de-LI
        for id in [0x0407, 0x0807, 0x0c07, 0x1007, 0x1407] {
            assert!(is_german(id), "{id:#06x}");
        }
        // en-US, en-GB, fr-FR, nl-NL, da-DK, zh-CN and a language id of 0
        for id in [0x0409, 0x0809, 0x040c, 0x0413, 0x0406, 0x0804, 0] {
            assert!(!is_german(id), "{id:#06x}");
        }
    }

    #[test]
    fn texts_come_in_the_chosen_language() {
        // Tests run in German, see `GERMAN`.
        let n = 3;
        assert_eq!(tr!("Verlauf", "History"), "Verlauf");
        assert_eq!(trf!("{n} Kontakte, {} Gruppen", "{n} contacts, {} groups", 2), "3 Kontakte, 2 Gruppen");
    }
}
