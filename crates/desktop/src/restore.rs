//! The open tabs, saved so they come back (disconnected) on the next launch,
//! in `session-tabs.json` beside `vaults.json`. Ids only, as on the Mac: no
//! names, addresses, titles or secrets.

use std::path::Path;

use serde::{Deserialize, Serialize};

const FILE: &str = "session-tabs.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedTab {
    #[serde(rename = "vaultId")]
    pub vault: String,
    #[serde(rename = "hostId")]
    pub host: String,
    #[serde(rename = "endpointId")]
    pub endpoint: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct TabsFile {
    tabs: Vec<SavedTab>,
}

/// The tabs saved last time; none when there's no file or it can't be read.
pub fn load(root: &Path) -> Vec<SavedTab> {
    std::fs::read(root.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<TabsFile>(&bytes).ok())
        .map(|f| f.tabs)
        .unwrap_or_default()
}

pub fn save(root: &Path, tabs: Vec<SavedTab>) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(&TabsFile { tabs }).map_err(|e| e.to_string())?;
    let tmp = root.join(format!("{FILE}.tmp"));
    std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, root.join(FILE)).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_round_trip_with_the_mac_apps_field_names() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(dir.path()).is_empty());
        let tab = SavedTab {
            vault: "v".into(),
            host: "h".into(),
            endpoint: "e".into(),
        };
        save(dir.path(), vec![tab.clone()]).unwrap();
        assert_eq!(load(dir.path()), vec![tab]);
        let text = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(text.contains("\"vaultId\"") && text.contains("\"endpointId\""));
    }
}
