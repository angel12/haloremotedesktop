//! This device's app settings, in `desktop-settings.json` beside `vaults.json`.

use std::path::Path;

use serde::{Deserialize, Serialize};

const FILE: &str = "desktop-settings.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Keep each vault's key in the system keyring and unlock with it at launch.
    /// On by default. The keyring opens with the login session, with no prompt of
    /// its own, so anyone using the account gets in; turning it off asks for the
    /// passphrase at each launch instead.
    pub remember_keys: bool,
    /// Lock every vault after this many minutes without using Halo; 0 never locks.
    /// Five by default, as on the Mac.
    pub auto_lock_minutes: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            remember_keys: true,
            auto_lock_minutes: 5,
        }
    }
}

impl Settings {
    /// The saved settings; defaults when there are none or they can't be read.
    pub fn load(root: &Path) -> Self {
        std::fs::read(root.join(FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, root: &Path) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
        let tmp = root.join(format!("{FILE}.tmp"));
        std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, root.join(FILE)).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembering_keys_is_on_until_turned_off_and_saved() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Settings::load(dir.path()).remember_keys);
        Settings {
            remember_keys: false,
            auto_lock_minutes: 0,
        }
        .save(dir.path())
        .unwrap();
        assert!(!Settings::load(dir.path()).remember_keys);
        assert_eq!(Settings::load(dir.path()).auto_lock_minutes, 0);
        // A file from before auto-lock gets its default, and keeps its choice.
        std::fs::write(dir.path().join(FILE), br#"{"remember_keys":false}"#).unwrap();
        assert_eq!(Settings::load(dir.path()).auto_lock_minutes, 5);
        assert!(!Settings::load(dir.path()).remember_keys);
    }

    #[test]
    fn an_unreadable_file_means_defaults() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), b"{ not json").unwrap();
        assert_eq!(Settings::load(dir.path()), Settings::default());
    }
}
