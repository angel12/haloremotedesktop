use serde::{Deserialize, Serialize};

/// Per-vault settings, stored as one record with a fixed id. Fields merge
/// one by one across devices, newest edit wins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultSettings {
    /// The vault's display name (trimmed, 1 to [`VaultSettings::MAX_NAME_CHARS`] characters).
    pub name: String,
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
