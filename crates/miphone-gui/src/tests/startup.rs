//! Command line and settings.

use eframe::egui;
use eframe::wgpu::Backends;
use miphone::media::{AudioCodec, Law};

use crate::devices::codec_rows;
use crate::saved::{theme_from_name, theme_name};
use crate::{graphics_in, profile_in};

#[test]
fn theme_names_roundtrip() {
    for theme in [egui::ThemePreference::Light, egui::ThemePreference::Dark, egui::ThemePreference::System] {
        assert_eq!(theme_from_name(theme_name(theme)), theme);
    }
    // Unknown or missing values (first start) mean "follow the system".
    assert_eq!(theme_from_name(""), egui::ThemePreference::System);
}

#[test]
fn reads_profile_from_command_line() {
    let args = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<_>>().into_iter();
    assert_eq!(profile_in(args(&["--profile:buero"])).as_deref(), Some("buero"));
    assert_eq!(profile_in(args(&["--demo=call", "--profile=zwei"])).as_deref(), Some("zwei"));
    assert_eq!(profile_in(args(&["--demo", "profile:x"])), None);
    // An empty name is passed on and refused when the store is opened.
    assert_eq!(profile_in(args(&["--profile:"])).as_deref(), Some(""));
    assert_eq!(profile_in(args(&["--profiles:x", "--other:y"])), None);
}

#[test]
fn reads_graphics_interface_from_command_line() {
    let graphics = |list: &[&str]| graphics_in(list.iter().map(|a| a.to_string()).collect::<Vec<_>>().into_iter());
    assert_eq!(graphics(&["--profile:buero", "--graphics:vulkan"]), Some(Backends::VULKAN));
    assert_eq!(graphics(&["--graphics=GL"]), Some(Backends::GL));
    // DirectX is there on Windows only. Elsewhere, and with a name unknown to all, the
    // program starts as if nothing had been said.
    assert_eq!(graphics(&["--graphics:dx12"]), cfg!(windows).then_some(Backends::DX12));
    assert_eq!(graphics(&["--graphics:dx12,vulkan"]), Some(if cfg!(windows) { Backends::DX12 | Backends::VULKAN } else { Backends::VULKAN }));
    for nothing in ["--graphics:", "--graphics", "--graphics:noop", "--graphics:directdraw", "--demo"] {
        assert_eq!(graphics(&[nothing]), None, "{nothing}");
    }
}

/// The codecs in use keep their order, the others follow; doubles and unknown names are
/// dropped, and with none left the default list applies.
#[test]
fn orders_codec_rows() {
    let names = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let rows = codec_rows(&names(&["opus", "pcmu", "G729", "PCMU"]));
    assert_eq!(rows, vec![(AudioCodec::Opus, true), (AudioCodec::G711(Law::Mu), true), (AudioCodec::G722, false), (AudioCodec::G711(Law::A), false)]);
    assert_eq!(codec_rows(&names(&["G729"])), codec_rows(&AudioCodec::default_names()));
    assert_eq!(codec_rows(&AudioCodec::default_names()).last(), Some(&(AudioCodec::Opus, false)));
}
