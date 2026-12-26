use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::hlc::Hlc;

/// Clock of each merge unit, keyed by JSON Pointer into the record.
pub type Clocks = BTreeMap<String, Hlc>;

/// What an envelope holds from schema 2 on: the record and its clocks.
///
/// The record may hold secrets (a credential's password), so every string in
/// it is zeroized when the payload is dropped.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Payload {
    pub r: Value,
    #[serde(default)]
    pub c: Clocks,
}

impl Payload {
    /// Serialize directly into a payload so the record is wiped on every return path.
    pub fn from_record(record: &impl Serialize) -> serde_json::Result<Self> {
        Ok(Self {
            r: serde_json::to_value(record)?,
            c: Clocks::new(),
        })
    }
}

impl std::fmt::Debug for Payload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Payload")
            .field("r", &"<redacted>")
            .field("c", &self.c)
            .finish()
    }
}

impl Drop for Payload {
    fn drop(&mut self) {
        wipe(&mut self.r);
    }
}

/// Zeroizes every string (keys included) inside `v`.
pub fn wipe(v: &mut Value) {
    use zeroize::Zeroize;
    match v {
        Value::String(s) => s.zeroize(),
        Value::Array(items) => items.iter_mut().for_each(wipe),
        Value::Object(map) => {
            let entries = std::mem::take(map);
            for (mut k, mut child) in entries {
                k.zeroize();
                wipe(&mut child);
            }
        }
        _ => {}
    }
}

/// How one record type splits into merge units.
#[derive(Debug, Clone, Copy)]
pub struct Rules {
    /// Paths merged as one value. `""` is the whole record; `*` matches any one segment.
    pub atomic: &'static [&'static str],
    /// Objects whose entries come and go (a presence clock each, fields merged inside).
    pub maps: &'static [&'static str],
    /// Set-once fields: a present (non-null) value beats a missing one
    /// whatever the clocks say; two present values merge by clock as usual.
    pub sticky: &'static [&'static str],
}

pub const NODE_RULES: Rules = Rules {
    // A Proxmox endpoint's guest (node, vmid, kind, name) names one machine:
    // merging it field by field could pair one device's node with another's vmid.
    atomic: &["/kind/endpoints/*/settings/guest"],
    maps: &["/kind/endpoints"],
    sticky: &[],
};

pub const CREDENTIAL_RULES: Rules = Rules {
    atomic: &["/secret"],
    maps: &[],
    sticky: &[],
};

/// Trust records are replaced, never edited: the newest copy wins whole.
pub const TRUST_RULES: Rules = Rules {
    atomic: &[""],
    maps: &[],
    sticky: &[],
};

/// Vault settings merge field by field: each setting keeps its own clock.
/// `moved_to` (the vault moved to a server) is never cleared by a merge.
pub const SETTINGS_RULES: Rules = Rules {
    atomic: &[],
    maps: &[],
    sticky: &["/moved_to"],
};

fn matches(pattern: &str, path: &str) -> bool {
    let mut p = pattern.split('/');
    let mut q = path.split('/');
    loop {
        match (p.next(), q.next()) {
            (None, None) => return true,
            (Some(a), Some(b)) if a == "*" || a == b => {}
            _ => return false,
        }
    }
}

impl Rules {
    pub(crate) fn is_sticky(&self, path: &str) -> bool {
        self.sticky.iter().any(|m| matches(m, path))
    }

    pub(crate) fn is_map(&self, path: &str) -> bool {
        self.maps.iter().any(|m| matches(m, path))
    }

    /// A unit merged as one value: an atomic path, anything that isn't an
    /// object on either side, or an `Inheritable`/`CredRef` (`"mode"` key).
    pub(crate) fn is_leaf(&self, path: &str, a: Option<&Value>, b: Option<&Value>) -> bool {
        if self.atomic.iter().any(|m| matches(m, path)) {
            return true;
        }
        let plain_object = |v: Option<&Value>| match v {
            None => true,
            Some(Value::Object(o)) => !o.contains_key("mode"),
            Some(_) => false,
        };
        !(plain_object(a) && plain_object(b)) || (a.is_none() && b.is_none())
    }
}

pub(crate) fn child_path(path: &str, key: &str) -> String {
    format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"))
}

pub(crate) fn as_object(v: Option<&Value>) -> Option<&Map<String, Value>> {
    v.and_then(Value::as_object)
}

/// Removes the clocks of everything inside `path` (not `path` itself).
pub(crate) fn drop_inside(clocks: &mut Clocks, path: &str) {
    let prefix = format!("{path}/");
    clocks.retain(|k, _| !k.starts_with(&prefix));
}

/// Gives every unit that differs between `old` and `new` the clock `at`.
/// `old = None` is a new record: every unit is stamped. Returns whether
/// anything changed.
pub fn stamp(
    rules: &Rules,
    old: Option<&Value>,
    new: &Value,
    clocks: &mut Clocks,
    at: Hlc,
) -> bool {
    let mut changed = false;
    walk(rules, "", old, Some(new), false, clocks, at, &mut changed);
    changed
}

#[allow(clippy::too_many_arguments)]
fn walk(
    rules: &Rules,
    path: &str,
    old: Option<&Value>,
    new: Option<&Value>,
    entry: bool,
    clocks: &mut Clocks,
    at: Hlc,
    changed: &mut bool,
) {
    if entry {
        match (old, new) {
            (None, None) => {}
            (Some(_), None) => {
                drop_inside(clocks, path);
                clocks.insert(path.to_owned(), at);
                *changed = true;
            }
            (old, Some(n)) => {
                let mut inner = false;
                children(rules, path, old, n, clocks, at, &mut inner);
                if inner || old.is_none() {
                    // Any edit inside an entry also renews its presence, so a
                    // delete only wins against edits older than itself.
                    clocks.insert(path.to_owned(), at);
                    *changed = true;
                }
            }
        }
        return;
    }
    if rules.is_leaf(path, old, new) {
        if old != new {
            clocks.insert(path.to_owned(), at);
            *changed = true;
        }
        return;
    }
    if let Some(n) = new {
        children(rules, path, old, n, clocks, at, changed);
    }
}

fn children(
    rules: &Rules,
    path: &str,
    old: Option<&Value>,
    new: &Value,
    clocks: &mut Clocks,
    at: Hlc,
    changed: &mut bool,
) {
    let empty = Map::new();
    let old = as_object(old).unwrap_or(&empty);
    let new = new.as_object().unwrap_or(&empty);
    let entries = rules.is_map(path);
    let keys: std::collections::BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    for key in keys {
        let p = child_path(path, key);
        walk(
            rules,
            &p,
            old.get(key),
            new.get(key),
            entries,
            clocks,
            at,
            changed,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn payload_debug_redacts_nested_secrets_but_serialization_roundtrips() {
        let marker = "HALO_SYNTHETIC_PAYLOAD_SECRET";
        let payload = Payload {
            r: json!({"secret": {"password": marker, "nested": [{"private_key": marker}]} }),
            c: Clocks::new(),
        };
        let encoded = zeroize::Zeroizing::new(serde_json::to_string(&payload).unwrap());
        assert!(encoded.contains(marker));
        let decoded: Payload = serde_json::from_str(&encoded).unwrap();
        assert_eq!(payload, decoded);
        let diagnostics = [format!("{payload:?}"), format!("{payload:#?}")];
        drop(payload);
        for diagnostic in diagnostics {
            assert!(!diagnostic.contains(marker));
            assert!(!diagnostic.contains("password"));
            assert!(!diagnostic.contains("private_key"));
            assert!(diagnostic.contains("<redacted>"));
        }
    }

    fn at(n: u64) -> Hlc {
        Hlc::from((n, 0, 1))
    }

    #[test]
    fn a_new_record_stamps_every_unit() {
        let r = json!({
            "name": "db01",
            "port": {"mode": "value", "value": 22},
            "kind": {"type": "host", "endpoints": {"e1": {"label": null, "port": {"mode": "inherit"}}}}
        });
        let mut c = Clocks::new();
        assert!(stamp(&NODE_RULES, None, &r, &mut c, at(1)));
        let paths: Vec<&str> = c.keys().map(String::as_str).collect();
        assert_eq!(
            paths,
            vec![
                "/kind/endpoints/e1",
                "/kind/endpoints/e1/label",
                "/kind/endpoints/e1/port",
                "/kind/type",
                "/name",
                "/port",
            ]
        );
    }

    #[test]
    fn only_changed_units_get_the_new_clock() {
        let old = json!({"name": "a", "parent_id": null, "sort_key": "V", "tags": ["x"]});
        let mut c = Clocks::new();
        stamp(&NODE_RULES, None, &old, &mut c, at(1));
        let moved = json!({"name": "a", "parent_id": "p1", "sort_key": "k", "tags": ["x"]});
        assert!(stamp(&NODE_RULES, Some(&old), &moved, &mut c, at(2)));
        assert_eq!(c["/name"], at(1));
        assert_eq!(c["/tags"], at(1));
        assert_eq!(c["/parent_id"], at(2), "a move is stamped");
        assert_eq!(c["/sort_key"], at(2));
        assert!(!stamp(&NODE_RULES, Some(&moved), &moved, &mut c, at(3)));
    }

    #[test]
    fn a_proxmox_guest_is_one_unit() {
        let ep = |vmid: u32| {
            json!({"kind": {"type": "host", "endpoints": {"e1": {"settings": {
                "protocol": "proxmox",
                "guest": {"node": "pve1", "vmid": vmid, "kind": "qemu", "name": null}
            }}}}})
        };
        let mut c = Clocks::new();
        stamp(&NODE_RULES, None, &ep(100), &mut c, at(1));
        assert_eq!(c["/kind/endpoints/e1/settings/guest"], at(1));
        assert!(!c.keys().any(|k| k.contains("/guest/")));
        stamp(&NODE_RULES, Some(&ep(100)), &ep(101), &mut c, at(2));
        assert_eq!(c["/kind/endpoints/e1/settings/guest"], at(2));
    }

    #[test]
    fn pikvm_settings_merge_field_by_field() {
        let ep = |view_only: &str, scaling: &str| {
            json!({"kind": {"type": "host", "endpoints": {"e1": {"settings": {
                "protocol": "pikvm",
                "view_only": {"mode": view_only},
                "scaling": {"mode": scaling}
            }}}}})
        };
        let mut c = Clocks::new();
        let old = ep("inherit", "inherit");
        stamp(&NODE_RULES, None, &old, &mut c, at(1));
        assert_eq!(c["/kind/endpoints/e1/settings/view_only"], at(1));
        assert_eq!(c["/kind/endpoints/e1/settings/scaling"], at(1));
        stamp(
            &NODE_RULES,
            Some(&old),
            &ep("value", "inherit"),
            &mut c,
            at(2),
        );
        assert_eq!(c["/kind/endpoints/e1/settings/view_only"], at(2));
        assert_eq!(
            c["/kind/endpoints/e1/settings/scaling"],
            at(1),
            "the untouched field keeps its clock"
        );
    }

    #[test]
    fn inheritable_values_and_secrets_are_one_unit() {
        let old = json!({"port": {"mode": "inherit"}});
        let new = json!({"port": {"mode": "value", "value": 2222}});
        let mut c = Clocks::new();
        stamp(&NODE_RULES, Some(&old), &new, &mut c, at(5));
        assert_eq!(c.keys().collect::<Vec<_>>(), vec!["/port"]);

        let cred = json!({"secret": {"kind": "password", "password": "pw"}});
        let mut c = Clocks::new();
        stamp(&CREDENTIAL_RULES, None, &cred, &mut c, at(1));
        assert_eq!(c.keys().collect::<Vec<_>>(), vec!["/secret"]);
    }

    #[test]
    fn trust_records_are_one_unit() {
        let r = json!({"host": "h", "port": 22, "fingerprint": "SHA256:x"});
        let mut c = Clocks::new();
        stamp(&TRUST_RULES, None, &r, &mut c, at(1));
        assert_eq!(c.keys().collect::<Vec<_>>(), vec![""]);
    }

    #[test]
    fn editing_inside_an_entry_renews_its_presence() {
        let old = json!({"kind": {"endpoints": {"e1": {"label": "a"}, "e2": {"label": "b"}}}});
        let mut c = Clocks::new();
        stamp(&NODE_RULES, None, &old, &mut c, at(1));
        let new = json!({"kind": {"endpoints": {"e1": {"label": "a2"}, "e2": {"label": "b"}}}});
        stamp(&NODE_RULES, Some(&old), &new, &mut c, at(2));
        assert_eq!(c["/kind/endpoints/e1"], at(2));
        assert_eq!(c["/kind/endpoints/e1/label"], at(2));
        assert_eq!(c["/kind/endpoints/e2"], at(1));
    }

    #[test]
    fn removing_an_entry_leaves_only_its_presence_clock() {
        let old = json!({"kind": {"endpoints": {"e1": {"label": "a"}}}});
        let mut c = Clocks::new();
        stamp(&NODE_RULES, None, &old, &mut c, at(1));
        let new = json!({"kind": {"endpoints": {}}});
        assert!(stamp(&NODE_RULES, Some(&old), &new, &mut c, at(2)));
        assert_eq!(c.get("/kind/endpoints/e1"), Some(&at(2)));
        assert_eq!(c.get("/kind/endpoints/e1/label"), None);
    }

    #[test]
    fn wipe_zeroizes_nested_strings() {
        let mut v = json!({"secret": {"password": "hunter2"}, "tags": ["a"]});
        wipe(&mut v);
        assert_eq!(v, json!({}));
    }

    #[test]
    fn keys_are_escaped_as_json_pointer() {
        assert_eq!(child_path("", "a/b~c"), "/a~1b~0c");
    }
}
