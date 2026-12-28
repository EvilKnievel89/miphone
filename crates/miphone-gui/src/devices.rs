//! What a call uses at this computer: headset, busy light, ringtone and audio codecs.

use std::sync::{mpsc as std_mpsc, Arc};

use eframe::egui;
use miphone::busylight::{Busylight, Light};
use miphone::headset::{self, Button, CallLights, Headset};
use miphone::media::AudioCodec;
use miphone::ringtone::Ringer;
use miphone::ua::{CallPhase, Command};

use crate::settings::Section;
use crate::App;

/// The audio codecs the user chose by name, shared with the session; `None` leaves the
/// choice to the profile.
pub type SharedCodecs = Arc<std::sync::Mutex<Option<Vec<String>>>>;

/// Every codec with whether it is used: the used ones in the given order, then the others.
pub fn codec_rows(names: &[String]) -> Vec<(AudioCodec, bool)> {
    let mut rows: Vec<(AudioCodec, bool)> = Vec::new();
    for codec in names.iter().filter_map(|n| AudioCodec::from_name(n)) {
        if !rows.iter().any(|(c, _)| *c == codec) {
            rows.push((codec, true));
        }
    }
    if rows.is_empty() {
        rows = AudioCodec::DEFAULT.iter().map(|c| (*c, true)).collect();
    }
    for codec in AudioCodec::ALL {
        if !rows.iter().any(|(c, _)| *c == codec) {
            rows.push((codec, false));
        }
    }
    rows
}

/// Volume of the ringtone in percent until the user chooses one.
pub const DEFAULT_RING_VOLUME: u8 = 70;

impl App {
    /// The codecs in use by name, in the order of the offer.
    pub fn enabled_codecs(&self) -> Vec<String> {
        self.codecs.iter().filter(|(_, on)| *on).map(|(c, _)| c.name().to_string()).collect()
    }

    /// The codecs without a choice of the user: those of the profile, else the default.
    fn automatic_codecs(&self) -> Vec<(AudioCodec, bool)> {
        codec_rows(&self.profile_codecs.clone().unwrap_or_else(AudioCodec::default_names))
    }

    /// Takes over the codecs the user chose.
    pub fn choose_codecs(&mut self, rows: Vec<(AudioCodec, bool)>) {
        self.codecs = rows;
        self.codecs_chosen = true;
        self.apply_codecs();
    }

    /// Leaves the codecs to the profile or the default again.
    pub fn automatic_codecs_again(&mut self) {
        self.codecs = self.automatic_codecs();
        self.codecs_chosen = false;
        self.apply_codecs();
    }

    /// Hands the codecs to the session and the running user agent.
    fn apply_codecs(&mut self) {
        let names = self.enabled_codecs();
        *self.shared_codecs.lock().unwrap() = self.codecs_chosen.then(|| names.clone());
        self.send(Command::SetCodecs(names));
    }

    /// The profile of the account in use is known: without a choice of the user its codecs apply.
    pub fn take_profile_codecs(&mut self, codecs: Option<Vec<String>>) {
        self.profile_codecs = codecs;
        if !self.codecs_chosen {
            self.automatic_codecs_again();
        }
    }

    /// Keeps the headsets informed about the call and acts on their buttons.
    pub fn update_headset(&mut self, ctx: &egui::Context) {
        let wanted = headset::SUPPORTED && self.headset_enabled && self.logged_in && !self.demo;
        if !wanted {
            self.headset = None;
            return;
        }
        if self.headset.is_none() {
            let (pressed, buttons) = std_mpsc::channel();
            let ctx = ctx.clone();
            let headset = Headset::start(move |button| {
                let _ = pressed.send(button);
                ctx.request_repaint();
            });
            self.headset = Some((headset, buttons));
        }
        let Some((headset, buttons)) = &self.headset else { return };
        let call = self.state.call.as_ref().map(|call| (call.phase, call.muted));
        headset.set_lights(match call {
            Some((CallPhase::Incoming, _)) => CallLights { ringing: self.closing.is_none(), off_hook: false, muted: false },
            Some((_, muted)) => CallLights { ringing: false, off_hook: true, muted },
            None => CallLights::default(),
        });
        let pressed: Vec<Button> = buttons.try_iter().collect();
        for button in pressed {
            match (button, call) {
                (Button::Answer, Some((CallPhase::Incoming, _))) => self.send(Command::Answer),
                (Button::HangUp, Some((CallPhase::Dialing | CallPhase::Active | CallPhase::Held, _))) => self.hang_up(),
                (Button::ToggleMute, Some((CallPhase::Dialing | CallPhase::Active | CallPhase::Held, muted))) => self.send(Command::Mute(!muted)),
                _ => {}
            }
        }
    }

    /// Keeps the program driving the presence light informed about the call.
    pub fn update_busylight(&mut self) {
        if !(self.busylight_enabled && self.logged_in && !self.demo) {
            self.busylight = None;
            return;
        }
        let light = match self.state.call.as_ref().map(|call| call.phase) {
            // A call still ringing while the window closes is about to be declined.
            Some(CallPhase::Incoming) if self.closing.is_none() => Light::Ringing,
            Some(CallPhase::Incoming) | None => Light::Idle,
            Some(CallPhase::Dialing | CallPhase::Active | CallPhase::Held) => Light::InCall,
        };
        self.busylight.get_or_insert_with(Busylight::start).set(light);
    }

    /// Starts and stops the ringtone: it plays while a call rings here and while the user
    /// listens to it in the settings.
    pub fn update_ringer(&mut self) {
        let incoming = self.rings() && !self.demo && self.closing.is_none();
        if !self.shows_settings(Section::Ringing) {
            self.ring_preview = false;
        }
        match (incoming || self.ring_preview, self.ringer.is_some()) {
            (true, false) => self.ringer = Some(Ringer::start(self.ring_tone.clone(), self.ring_outputs.clone(), self.ring_volume as f32 / 100.0)),
            (false, true) => self.ringer = None,
            _ => {}
        }
        if let Some(error) = self.ringer.as_ref().and_then(Ringer::take_error) {
            self.status_line = error;
        }
    }
}
