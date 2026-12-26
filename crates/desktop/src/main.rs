//! Halo for Linux and Windows: an iced front end over the same `halo-ffi` API the
//! SwiftUI app uses, linked as a plain Rust library.
//!
//! Environment overrides, for development and tests:
//! - `HALO_DATA_DIR`: the root folder (holds `vaults.json` and one folder per vault).
//! - `HALO_NO_KEYRING`: never touch the system keyring, whatever the settings say.
//! - `HALO_MUTE`: don't play RDP sound (`test-rdpd` plays a test tone).
//! - `HALO_DEBUG_EVENTS`: print session event names, lengths and prompt acceptance to stderr.

#![forbid(unsafe_code)]

mod app;
mod audio;
mod credentials;
mod dates;
mod display;
mod guests;
mod inspector;
mod keys;
mod layout;
mod library;
mod members;
mod qr;
mod recovery;
mod restore;
mod screen;
mod server;
mod settings;
mod shortcuts;
mod tabs;
mod terminal;
mod ui;
mod vault;
mod worker;

use std::path::PathBuf;

fn main() -> iced::Result {
    let root = data_dir();
    iced::application(
        move || app::App::new(root.clone()),
        app::App::update,
        app::App::view,
    )
    .title(app::App::title)
    .subscription(app::App::subscription)
    .theme(app::App::theme)
    .settings(iced::Settings {
        default_text_size: ui::BODY.into(),
        antialiasing: true,
        ..iced::Settings::default()
    })
    .font(ui::ICON_FONT_BYTES)
    .window(window())
    .run()
}

/// The app's ID: the Wayland app ID, matching `com.spencermcguire.halord.desktop`,
/// so the desktop shows the right name and icon. The Mac app's bundle ID.
#[cfg(target_os = "linux")]
const APP_ID: &str = "com.spencermcguire.halord";

/// The 64×64 icon as raw RGBA, for X11 and Windows title bars (Wayland takes
/// it from the `.desktop` file). Made from the Mac app's icon; see
/// "Installing on Linux" in the README.
const ICON: &[u8] = include_bytes!("../assets/icon-64.rgba");

fn window() -> iced::window::Settings {
    iced::window::Settings {
        size: iced::Size::new(1100.0, 720.0),
        icon: iced::window::icon::from_rgba(ICON.to_vec(), 64, 64).ok(),
        #[cfg(target_os = "linux")]
        platform_specific: iced::window::settings::PlatformSpecific {
            application_id: APP_ID.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// `~/.local/share/halo` on Linux, `%APPDATA%\spencermcguire\Halo\data` on Windows.
fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("HALO_DATA_DIR") {
        return dir.into();
    }
    directories::ProjectDirs::from("com", "spencermcguire", "Halo")
        .map(|dirs| dirs.data_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("halo-data"))
}
