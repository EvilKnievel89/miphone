//! Call control of USB headsets: the headset shows that a call rings or is in progress,
//! and its buttons answer, end and mute the call.
//!
//! This uses what the USB standard defines for telephony devices (HID usage pages
//! "Telephony" and "LED"), which headsets for office use of all makers implement. No
//! software of the maker is needed. A headset paired with Windows by Bluetooth directly,
//! without its USB adapter, is not reachable this way.
//!
//! The headset is only opened while a call rings or is in progress, and left alone
//! otherwise, to stay out of the way of other telephone programs using the same headset.
//!
//! So far this exists on Windows only, see `SUPPORTED`. Elsewhere no headset is found.

// What only the code talking to the devices uses is left over where there is none.
#![cfg_attr(not(windows), allow(dead_code, unused_imports))]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What the headset is told about our call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CallLights {
    /// A call rings here.
    pub ringing: bool,
    /// A call is being set up or in progress.
    pub off_hook: bool,
    pub muted: bool,
}

impl CallLights {
    fn idle(self) -> bool {
        !self.ringing && !self.off_hook
    }
}

/// What the user asked for with a button of the headset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Answer,
    HangUp,
    ToggleMute,
}

/// After a button answered the call, the headset is shown the call as answered at once and
/// for at most this long, until the program has caught up. A headset that still sees the
/// call ringing may take its button back.
const ANSWER_GRACE: Duration = Duration::from_secs(2);

/// Makes button presses out of what one headset reports.
#[derive(Debug, Default)]
struct Buttons {
    /// The hook switch as the headset last reported it.
    hook: bool,
    mute_down: bool,
    /// The headset has no light for a call in progress, so it cannot be told about the
    /// call and its hook switch just changes with every press of the button.
    blind: bool,
}

impl Buttons {
    /// One report of the headset. `hook` and `mute` are the controls the report carries:
    /// their value, and whether the value is a state (absolute) or says "pressed" each time.
    fn on_report(&mut self, hook: Option<(bool, bool)>, mute: Option<(bool, bool)>, lights: CallLights) -> Vec<Button> {
        let mut pressed = Vec::new();
        match hook {
            Some((on, true)) if self.blind => {
                if on != self.hook {
                    if lights.ringing {
                        pressed.push(Button::Answer);
                    } else if lights.off_hook {
                        pressed.push(Button::HangUp);
                    }
                }
                self.hook = on;
            }
            Some((on, true)) => {
                // A headset also reports the hook when we changed its state, so only a change
                // that goes against what we showed it is the user's doing.
                if on && !self.hook && lights.ringing {
                    pressed.push(Button::Answer);
                } else if !on && self.hook && lights.off_hook && !lights.ringing {
                    pressed.push(Button::HangUp);
                }
                self.hook = on;
            }
            Some((true, false)) => {
                if lights.ringing {
                    pressed.push(Button::Answer);
                } else if lights.off_hook {
                    pressed.push(Button::HangUp);
                }
            }
            _ => {}
        }
        match mute {
            Some((on, true)) => {
                if on && !self.mute_down && lights.off_hook {
                    pressed.push(Button::ToggleMute);
                }
                self.mute_down = on;
            }
            Some((true, false)) if lights.off_hook => pressed.push(Button::ToggleMute),
            _ => {}
        }
        pressed
    }
}

struct Shared {
    stop: AtomicBool,
    lights: Mutex<CallLights>,
}

/// The connection to the headsets. It ends when this value is dropped.
pub struct Headset {
    shared: Arc<Shared>,
}

impl Headset {
    /// Starts looking after the headsets. `on_button` is called, on another thread, when a
    /// button of a headset was pressed.
    pub fn start(on_button: impl Fn(Button) + Send + 'static) -> Headset {
        let shared = Arc::new(Shared { stop: AtomicBool::new(false), lights: Mutex::new(CallLights::default()) });
        let thread_shared = shared.clone();
        std::thread::spawn(move || hid::run(thread_shared, on_button));
        Headset { shared }
    }

    /// Tells the headsets about the state of our call.
    pub fn set_lights(&self, lights: CallLights) {
        *self.shared.lights.lock().unwrap() = lights;
    }
}

impl Drop for Headset {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

/// Whether this system's headsets can be talked to at all. Where not, a front end need not
/// offer the user anything about them.
pub const SUPPORTED: bool = cfg!(windows);

/// The headsets that are plugged in and what each of them can do, to show the user.
pub fn describe() -> Vec<String> {
    hid::describe()
}

/// The numbers the USB standard gives to the controls we use.
mod usage {
    pub const PAGE_TELEPHONY: u16 = 0x0B;
    pub const PAGE_LED: u16 = 0x08;
    pub const HOOK_SWITCH: u16 = 0x20;
    pub const PHONE_MUTE: u16 = 0x2F;
    pub const RINGER: u16 = 0x9E;
    pub const LED_MUTE: u16 = 0x09;
    pub const LED_OFF_HOOK: u16 = 0x17;
    pub const LED_RING: u16 = 0x18;
}

#[cfg(windows)]
#[path = "headset/windows.rs"]
mod hid;
#[cfg(not(windows))]
#[path = "headset/none.rs"]
mod hid;

#[cfg(test)]
mod tests {
    use super::*;

    const RINGING: CallLights = CallLights { ringing: true, off_hook: false, muted: false };
    const TALKING: CallLights = CallLights { ringing: false, off_hook: true, muted: false };
    const IDLE: CallLights = CallLights { ringing: false, off_hook: false, muted: false };

    #[test]
    fn hook_switch_answers_and_hangs_up() {
        let mut buttons = Buttons::default();
        let hook = |on: bool| Some((on, true));
        // Nothing rings: the button does nothing.
        assert_eq!(buttons.on_report(hook(true), None, IDLE), []);
        assert_eq!(buttons.on_report(hook(false), None, IDLE), []);
        // It rings and the button is pressed; the headset says so again once we confirmed.
        assert_eq!(buttons.on_report(hook(true), None, RINGING), [Button::Answer]);
        assert_eq!(buttons.on_report(hook(true), None, TALKING), []);
        // The button again ends the call; the report after we hung up means nothing.
        assert_eq!(buttons.on_report(hook(false), None, TALKING), [Button::HangUp]);
        assert_eq!(buttons.on_report(hook(false), None, IDLE), []);
    }

    #[test]
    fn reports_about_our_own_changes_are_no_presses() {
        let mut buttons = Buttons::default();
        // Answered in the window: the headset follows and reports the hook as lifted.
        assert_eq!(buttons.on_report(Some((true, true)), None, TALKING), []);
        // A report for another button, hook unchanged, does not end the call.
        assert_eq!(buttons.on_report(Some((true, true)), Some((true, false)), TALKING), [Button::ToggleMute]);
        // A headset that never reported the hook as lifted cannot hang up by a report of
        // "not lifted": that is what it says all the time.
        let mut buttons = Buttons::default();
        assert_eq!(buttons.on_report(Some((false, true)), None, TALKING), []);
        // While it still rings, putting the hook down is not a hang-up either.
        assert_eq!(buttons.on_report(Some((false, true)), None, RINGING), []);
    }

    #[test]
    fn buttons_that_only_say_pressed() {
        let mut buttons = Buttons::default();
        let pressed = Some((true, false));
        assert_eq!(buttons.on_report(pressed, None, RINGING), [Button::Answer]);
        assert_eq!(buttons.on_report(pressed, None, TALKING), [Button::HangUp]);
        assert_eq!(buttons.on_report(pressed, None, IDLE), []);
        assert_eq!(buttons.on_report(Some((false, false)), None, TALKING), []);
    }

    #[test]
    fn headset_without_lights_changes_its_hook_with_every_press() {
        // It was left "lifted" by an earlier press; the next press puts it down.
        let mut buttons = Buttons { blind: true, hook: true, ..Buttons::default() };
        assert_eq!(buttons.on_report(Some((true, true)), None, RINGING), [], "a report for another button");
        assert_eq!(buttons.on_report(Some((false, true)), None, RINGING), [Button::Answer]);
        assert_eq!(buttons.on_report(Some((false, true)), None, TALKING), []);
        assert_eq!(buttons.on_report(Some((true, true)), None, TALKING), [Button::HangUp]);
        assert_eq!(buttons.on_report(Some((false, true)), None, IDLE), []);
    }

    #[test]
    fn mute_button_toggles_once_per_press() {
        let mut buttons = Buttons::default();
        // As a state: only the press counts, not holding or letting go.
        assert_eq!(buttons.on_report(None, Some((true, true)), TALKING), [Button::ToggleMute]);
        assert_eq!(buttons.on_report(None, Some((true, true)), TALKING), []);
        assert_eq!(buttons.on_report(None, Some((false, true)), TALKING), []);
        assert_eq!(buttons.on_report(None, Some((true, true)), TALKING), [Button::ToggleMute]);
        // Without a call there is nothing to mute.
        assert_eq!(buttons.on_report(None, Some((true, false)), IDLE), []);
        assert_eq!(buttons.on_report(None, Some((true, false)), RINGING), []);
    }

    /// Shows a ringing call on the headsets for a few seconds and prints the buttons pressed
    /// meanwhile: `cargo test -p miphone watches_headsets -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn watches_headsets() {
        let headset = Headset::start(|button| println!("pressed: {button:?}"));
        headset.set_lights(RINGING);
        std::thread::sleep(Duration::from_secs(4));
        headset.set_lights(TALKING);
        std::thread::sleep(Duration::from_secs(4));
        headset.set_lights(IDLE);
        std::thread::sleep(Duration::from_millis(300));
    }

    /// Lists the headsets that are plugged in: `cargo test -p miphone lists_headsets -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn lists_headsets() {
        println!("{:#?}", describe());
        // To see that the search works at all: every HID device has a kind.
        #[cfg(windows)]
        for device in hid::survey() {
            println!("{device}");
        }
    }
}
