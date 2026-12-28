//! Softphone core: configuration, provisioning, SIP user agent and audio.
//! Front ends (command line, graphical) drive it through `ua::Command` and `ua::Event`.

pub mod busylight;
pub mod carddav;
pub mod config;
pub mod cti;
pub mod cx;
pub mod dns;
pub mod headset;
pub mod identity;
pub mod lang;
pub mod media;
pub mod micollab;
pub mod numbers;
pub mod provision;
pub mod ringtone;
pub mod routing;
pub mod store;
pub mod ua;
pub mod update;
pub mod wsp;
