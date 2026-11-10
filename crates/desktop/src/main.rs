//! Halo for Linux and Windows: an iced front end over the same `halo-ffi` API the
//! SwiftUI app uses, linked as a plain Rust library.
//!
//! Environment overrides, for development and tests:
//! - `HALO_DATA_DIR`: the root folder (holds `vaults.json` and one folder per vault).
//! - `HALO_NO_KEYRING`: never touch the system keyring, whatever the settings say.
//! - `HALO_MUTE`: don't play RDP sound (`test-rdpd` plays a test tone).
//! - `HALO_DEBUG_EVENTS`: print session events and prompt answers to stderr.

#![forbid(unsafe_code)]

mod app;
mod audio;
mod guests;
mod keys;
mod screen;
mod settings;
mod tabs;
mod terminal;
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
    .window_size((1100.0, 720.0))
    .run()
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
