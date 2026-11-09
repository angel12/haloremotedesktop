use serde::{Deserialize, Serialize};

/// Per-vault settings, stored as one record with a fixed id. Fields merge
/// one by one across devices, newest edit wins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultSettings {
    /// The vault's display name (trimmed, 1 to [`VaultSettings::MAX_NAME_CHARS`] characters).
    pub name: String,
    /// Set when the vault moved from iCloud to a Halo server: the server's
    /// URL (spec 2026-11-08 §5.4). Once set it stays set: the merge keeps a
    /// present value over a missing one whatever the clocks say
    /// (`SETTINGS_RULES.sticky`), so an older app that drops the field can't
    /// clear it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_to: Option<String>,
}

impl VaultSettings {
    pub const MAX_NAME_CHARS: usize = 100;

    /// Trims `raw` and checks the length; `None` when empty or too long.
    pub fn normalize_name(raw: &str) -> Option<String> {
        let name = raw.trim();
        let n = name.chars().count();
        (1..=Self::MAX_NAME_CHARS)
            .contains(&n)
            .then(|| name.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moved_to_is_optional_on_the_wire() {
        let old: VaultSettings = serde_json::from_str(r#"{"name":"Home"}"#).unwrap();
        assert_eq!(old.moved_to, None);
        assert_eq!(serde_json::to_string(&old).unwrap(), r#"{"name":"Home"}"#);
        let moved = VaultSettings {
            moved_to: Some("https://halo.example".into()),
            ..old
        };
        let text = serde_json::to_string(&moved).unwrap();
        assert_eq!(text, r#"{"name":"Home","moved_to":"https://halo.example"}"#);
        assert_eq!(serde_json::from_str::<VaultSettings>(&text).unwrap(), moved);
    }

    #[test]
    fn names_are_trimmed_and_bounded() {
        assert_eq!(
            VaultSettings::normalize_name("  Home  ").as_deref(),
            Some("Home")
        );
        assert_eq!(VaultSettings::normalize_name("   "), None);
        assert_eq!(VaultSettings::normalize_name(""), None);
        assert!(VaultSettings::normalize_name(&"a".repeat(100)).is_some());
        assert_eq!(VaultSettings::normalize_name(&"a".repeat(101)), None);
        assert!(VaultSettings::normalize_name(&"é".repeat(100)).is_some());
    }
}
