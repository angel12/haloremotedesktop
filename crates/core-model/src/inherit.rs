use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A setting that either inherits from the parent chain or carries its own value.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", content = "value", rename_all = "snake_case")]
pub enum Inheritable<T> {
    // Enum `#[default]` derive adds no `T: Default` bound.
    #[default]
    Inherit,
    Value(T),
}

impl<T> Inheritable<T> {
    pub fn as_value(&self) -> Option<&T> {
        match self {
            Inheritable::Inherit => None,
            Inheritable::Value(v) => Some(v),
        }
    }
}

/// Which credential a node uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", content = "id", rename_all = "snake_case")]
pub enum CredRef {
    #[default]
    Inherit,
    Saved(Uuid),
    Prompt,
    None,
}

/// Where a resolved value came from, so the UI can show "↳ from Prod / Linux".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Own,
    Host,
    Folder(Uuid),
    BuiltIn,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved<T> {
    pub value: T,
    pub origin: Origin,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inherit_serializes_as_mode_only() {
        let v: Inheritable<u16> = Inheritable::Inherit;
        assert_eq!(serde_json::to_string(&v).unwrap(), r#"{"mode":"inherit"}"#);
    }

    #[test]
    fn value_roundtrips() {
        let v = Inheritable::Value(2222u16);
        let s = serde_json::to_string(&v).unwrap();
        assert_eq!(s, r#"{"mode":"value","value":2222}"#);
        assert_eq!(serde_json::from_str::<Inheritable<u16>>(&s).unwrap(), v);
    }

    #[test]
    fn default_is_inherit() {
        assert_eq!(Inheritable::<bool>::default(), Inheritable::Inherit);
        assert_eq!(CredRef::default(), CredRef::Inherit);
    }

    #[test]
    fn credref_saved_roundtrips() {
        let id = Uuid::new_v4();
        let c = CredRef::Saved(id);
        let s = serde_json::to_string(&c).unwrap();
        assert_eq!(s, format!(r#"{{"mode":"saved","id":"{id}"}}"#));
        assert_eq!(serde_json::from_str::<CredRef>(&s).unwrap(), c);
    }
}
