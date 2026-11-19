//! What the screen looked like when Halo last ran, in `layout.json` beside
//! `vaults.json`: collapsed vaults, open folders and whether the inspector is
//! hidden. Ids only, and the Mac app's field names.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

const FILE: &str = "layout.json";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Layout {
    /// Collapsed sidebar sections: vault ids (the Mac adds its own kinds of key).
    pub collapsed: BTreeSet<String>,
    /// Open folders, by vault id.
    pub expanded_folders: BTreeMap<String, BTreeSet<String>>,
    pub inspector_hidden: bool,
}

impl Layout {
    /// The saved layout; the defaults when there's none or it can't be read.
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

    /// Records one vault's sections: collapsed or not, and its open folders.
    pub fn set_vault<'a>(
        &mut self,
        vault: &str,
        collapsed: bool,
        open: impl IntoIterator<Item = &'a String>,
    ) {
        if collapsed {
            self.collapsed.insert(vault.to_owned());
        } else {
            self.collapsed.remove(vault);
        }
        let open: BTreeSet<String> = open.into_iter().cloned().collect();
        if open.is_empty() {
            self.expanded_folders.remove(vault);
        } else {
            self.expanded_folders.insert(vault.to_owned(), open);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_layout_round_trips_with_the_mac_apps_field_names() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Layout::load(dir.path()), Layout::default());
        let mut layout = Layout {
            inspector_hidden: true,
            ..Layout::default()
        };
        let folder = "f".to_owned();
        layout.set_vault("v", true, [&folder]);
        layout.save(dir.path()).unwrap();
        assert_eq!(Layout::load(dir.path()), layout);
        let text = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(text.contains("\"expandedFolders\"") && text.contains("\"inspectorHidden\""));
        layout.set_vault("v", false, []);
        assert_eq!(
            layout,
            Layout {
                inspector_hidden: true,
                ..Layout::default()
            }
        );
    }

    #[test]
    fn an_older_or_unreadable_file_takes_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), br#"{"collapsed":["v"]}"#).unwrap();
        let older = Layout::load(dir.path());
        assert!(older.collapsed.contains("v") && !older.inspector_hidden);
        std::fs::write(dir.path().join(FILE), b"{ not json").unwrap();
        assert_eq!(Layout::load(dir.path()), Layout::default());
    }
}
