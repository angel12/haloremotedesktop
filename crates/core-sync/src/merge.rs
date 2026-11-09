use std::cmp::Ordering;
use std::collections::BTreeSet;

use serde_json::{Map, Value};
use zeroize::Zeroizing;

use crate::clocks::{as_object, child_path, drop_inside, Clocks, Payload, Rules};
use crate::hlc::Hlc;

fn clock(c: &Clocks, path: &str) -> Hlc {
    c.get(path).copied().unwrap_or_default()
}

/// Merges two copies of one record unit by unit: the newer clock wins.
///
/// Commutative and idempotent, so a device merging with the server's copy in
/// any order ends where the server does. Equal clocks only happen for
/// schema-1 data (no clocks); then the larger value wins, so both sides still
/// agree.
pub fn merge(rules: &Rules, a: &Payload, b: &Payload) -> Payload {
    let mut c = a.c.clone();
    for (k, v) in &b.c {
        let e = c.entry(k.clone()).or_default();
        if *v > *e {
            *e = *v;
        }
    }
    let m = Merger {
        rules,
        a: &a.c,
        b: &b.c,
    };
    let r = m
        .unit("", Some(&a.r), Some(&b.r), false, &mut c)
        .unwrap_or(Value::Null);
    Payload { r, c }
}

struct Merger<'a> {
    rules: &'a Rules,
    a: &'a Clocks,
    b: &'a Clocks,
}

impl Merger<'_> {
    fn unit(
        &self,
        path: &str,
        x: Option<&Value>,
        y: Option<&Value>,
        entry: bool,
        out: &mut Clocks,
    ) -> Option<Value> {
        if entry {
            let (cx, cy) = (clock(self.a, path), clock(self.b, path));
            return match (x, y) {
                (None, None) => None,
                (Some(v), None) | (None, Some(v)) => {
                    // The side without the entry deleted it (or never had it:
                    // clock zero). Presence is renewed by every edit inside,
                    // so comparing presence clocks is delete-vs-newest-edit.
                    let (kept, gone) = if x.is_some() { (cx, cy) } else { (cy, cx) };
                    if gone > kept {
                        drop_inside(out, path);
                        out.insert(path.to_owned(), gone);
                        None
                    } else {
                        Some(v.clone())
                    }
                }
                (Some(_), Some(_)) => Some(self.children(path, x, y, out)),
            };
        }
        if self.rules.is_sticky(path) {
            let (px, py) = (x.filter(|v| !v.is_null()), y.filter(|v| !v.is_null()));
            if let (Some(v), None) | (None, Some(v)) = (px, py) {
                return Some(v.clone());
            }
        }
        if self.rules.is_leaf(path, x, y) {
            let (cx, cy) = (clock(self.a, path), clock(self.b, path));
            return match cx.cmp(&cy) {
                Ordering::Greater => x.cloned(),
                Ordering::Less => y.cloned(),
                Ordering::Equal => tie(x, y).cloned(),
            };
        }
        Some(self.children(path, x, y, out))
    }

    fn children(
        &self,
        path: &str,
        x: Option<&Value>,
        y: Option<&Value>,
        out: &mut Clocks,
    ) -> Value {
        let empty = Map::new();
        let xo = as_object(x).unwrap_or(&empty);
        let yo = as_object(y).unwrap_or(&empty);
        let entries = self.rules.is_map(path);
        let keys: BTreeSet<&String> = xo.keys().chain(yo.keys()).collect();
        let mut merged = Map::new();
        for key in keys {
            let p = child_path(path, key);
            if let Some(v) = self.unit(&p, xo.get(key), yo.get(key), entries, out) {
                merged.insert(key.clone(), v);
            }
        }
        Value::Object(merged)
    }
}

/// Deterministic pick between two values with the same clock. The
/// serialized keys may hold a secret, so they are wiped when dropped.
fn tie<'v>(x: Option<&'v Value>, y: Option<&'v Value>) -> Option<&'v Value> {
    let key = |v: Option<&Value>| v.map(|v| Zeroizing::new(v.to_string()));
    let (kx, ky) = (key(x), key(y));
    if kx.as_deref() >= ky.as_deref() {
        x
    } else {
        y
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clocks::{stamp, CREDENTIAL_RULES, NODE_RULES, TRUST_RULES};
    use proptest::prelude::*;
    use serde_json::json;

    fn at(n: u64, device: u32) -> Hlc {
        Hlc::from((n, 0, device))
    }

    fn edit(rules: &Rules, p: &Payload, new: Value, t: Hlc) -> Payload {
        let mut c = p.c.clone();
        stamp(rules, Some(&p.r), &new, &mut c, t);
        Payload { r: new, c }
    }

    fn new_payload(rules: &Rules, r: Value, t: Hlc) -> Payload {
        let mut c = Clocks::new();
        stamp(rules, None, &r, &mut c, t);
        Payload { r, c }
    }

    #[test]
    fn newest_value_wins_per_field() {
        let base = new_payload(
            &NODE_RULES,
            json!({"name": "a", "notes": "", "parent_id": null}),
            at(1, 1),
        );
        let mac = edit(
            &NODE_RULES,
            &base,
            json!({"name": "mac", "notes": "", "parent_id": null}),
            at(5, 1),
        );
        let phone = edit(
            &NODE_RULES,
            &base,
            json!({"name": "a", "notes": "n", "parent_id": "p"}),
            at(3, 2),
        );
        let m = merge(&NODE_RULES, &mac, &phone);
        assert_eq!(m.r, json!({"name": "mac", "notes": "n", "parent_id": "p"}));
        assert_eq!(m, merge(&NODE_RULES, &phone, &mac));
    }

    #[test]
    fn a_secret_never_mixes_password_and_key_fields() {
        let base = new_payload(
            &CREDENTIAL_RULES,
            json!({"name": "c", "secret": {"kind": "password", "password": "pw"}}),
            at(1, 1),
        );
        let a = edit(
            &CREDENTIAL_RULES,
            &base,
            json!({"name": "c", "secret": {"kind": "ssh_key", "private_key": "k", "passphrase": null}}),
            at(4, 1),
        );
        let b = edit(
            &CREDENTIAL_RULES,
            &base,
            json!({"name": "c", "secret": {"kind": "password", "password": "pw2"}}),
            at(3, 2),
        );
        let m = merge(&CREDENTIAL_RULES, &a, &b);
        assert_eq!(
            m.r["secret"],
            json!({"kind": "ssh_key", "private_key": "k", "passphrase": null})
        );
    }

    #[test]
    fn a_sticky_field_survives_a_newer_removal() {
        use crate::clocks::SETTINGS_RULES;
        let base = new_payload(&SETTINGS_RULES, json!({"name": "Home"}), at(1, 1));
        let moved = edit(
            &SETTINGS_RULES,
            &base,
            json!({"name": "Home", "moved_to": "https://h"}),
            at(3, 1),
        );
        // An app that doesn't know the field renames later and drops it.
        let old_app = edit(
            &SETTINGS_RULES,
            &moved,
            json!({"name": "Renamed"}),
            at(9, 2),
        );
        for m in [
            merge(&SETTINGS_RULES, &moved, &old_app),
            merge(&SETTINGS_RULES, &old_app, &moved),
        ] {
            assert_eq!(m.r, json!({"name": "Renamed", "moved_to": "https://h"}));
        }
        // Two values still merge by clock, in either order.
        let other = edit(
            &SETTINGS_RULES,
            &base,
            json!({"name": "Home", "moved_to": "https://other"}),
            at(5, 2),
        );
        assert_eq!(
            merge(&SETTINGS_RULES, &moved, &other).r["moved_to"],
            "https://other"
        );
        assert_eq!(
            merge(&SETTINGS_RULES, &other, &moved).r["moved_to"],
            "https://other"
        );
        // Not sticky elsewhere: a newer removal of a node field still wins.
        let n = new_payload(&NODE_RULES, json!({"name": "a", "notes": "x"}), at(1, 1));
        let dropped = edit(&NODE_RULES, &n, json!({"name": "a"}), at(2, 1));
        assert_eq!(merge(&NODE_RULES, &n, &dropped).r, json!({"name": "a"}));
    }

    #[test]
    fn trust_records_merge_whole() {
        let a = new_payload(
            &TRUST_RULES,
            json!({"host": "h", "fingerprint": "A"}),
            at(2, 1),
        );
        let b = new_payload(
            &TRUST_RULES,
            json!({"host": "h", "fingerprint": "B"}),
            at(3, 2),
        );
        assert_eq!(merge(&TRUST_RULES, &a, &b).r, b.r);
    }

    #[test]
    fn deleting_an_endpoint_beats_older_edits_and_loses_to_newer_ones() {
        let base = new_payload(
            &NODE_RULES,
            json!({"kind": {"endpoints": {"e1": {"label": "a", "port": 1}}}}),
            at(1, 1),
        );
        let deleted = edit(
            &NODE_RULES,
            &base,
            json!({"kind": {"endpoints": {}}}),
            at(5, 1),
        );
        let older = edit(
            &NODE_RULES,
            &base,
            json!({"kind": {"endpoints": {"e1": {"label": "b", "port": 1}}}}),
            at(4, 2),
        );
        let newer = edit(
            &NODE_RULES,
            &base,
            json!({"kind": {"endpoints": {"e1": {"label": "c", "port": 1}}}}),
            at(6, 2),
        );
        let m = merge(&NODE_RULES, &deleted, &older);
        assert_eq!(m.r, json!({"kind": {"endpoints": {}}}));
        assert_eq!(m.c.get("/kind/endpoints/e1/label"), None);
        assert_eq!(m, merge(&NODE_RULES, &older, &deleted));
        let m = merge(&NODE_RULES, &deleted, &newer);
        assert_eq!(m.r, newer.r);
        assert_eq!(m, merge(&NODE_RULES, &newer, &deleted));
    }

    #[test]
    fn an_entry_only_one_side_has_seen_is_kept() {
        let base = new_payload(&NODE_RULES, json!({"kind": {"endpoints": {}}}), at(1, 1));
        let added = edit(
            &NODE_RULES,
            &base,
            json!({"kind": {"endpoints": {"e9": {"label": "x"}}}}),
            at(2, 1),
        );
        let m = merge(&NODE_RULES, &base, &added);
        assert_eq!(m.r, added.r);
    }

    #[test]
    fn schema_one_copies_without_clocks_still_agree() {
        let a = Payload {
            r: json!({"name": "a"}),
            c: Clocks::new(),
        };
        let b = Payload {
            r: json!({"name": "b"}),
            c: Clocks::new(),
        };
        assert_eq!(merge(&NODE_RULES, &a, &b), merge(&NODE_RULES, &b, &a));
        let stamped = new_payload(&NODE_RULES, json!({"name": "c"}), at(1, 1));
        assert_eq!(merge(&NODE_RULES, &a, &stamped).r, json!({"name": "c"}));
    }

    #[derive(Debug, Clone)]
    enum Op {
        Name(u8),
        Port(Option<u16>),
        AddEndpoint(u8),
        EditEndpoint(u8, u8),
        RemoveEndpoint(u8),
        Move(Option<u8>),
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            any::<u8>().prop_map(Op::Name),
            proptest::option::of(any::<u16>()).prop_map(Op::Port),
            (0u8..3).prop_map(Op::AddEndpoint),
            ((0u8..3), any::<u8>()).prop_map(|(e, l)| Op::EditEndpoint(e, l)),
            (0u8..3).prop_map(Op::RemoveEndpoint),
            proptest::option::of(0u8..3).prop_map(Op::Move),
        ]
    }

    fn apply(r: &Value, op: &Op) -> Value {
        let mut r = r.clone();
        match op {
            Op::Name(n) => r["name"] = json!(format!("n{n}")),
            Op::Port(None) => r["port"] = json!({"mode": "inherit"}),
            Op::Port(Some(p)) => r["port"] = json!({"mode": "value", "value": p}),
            Op::AddEndpoint(e) => {
                r["kind"]["endpoints"][format!("e{e}")] =
                    json!({"label": null, "port": {"mode": "inherit"}})
            }
            Op::EditEndpoint(e, l) => {
                if let Some(ep) = r["kind"]["endpoints"].get_mut(format!("e{e}")) {
                    ep["label"] = json!(format!("l{l}"));
                }
            }
            Op::RemoveEndpoint(e) => {
                r["kind"]["endpoints"]
                    .as_object_mut()
                    .unwrap()
                    .remove(&format!("e{e}"));
            }
            Op::Move(p) => r["parent_id"] = json!(p.map(|p| format!("p{p}"))),
        }
        r
    }

    fn replica(base: &Payload, ops: &[Op], device: u32, start: u64) -> Payload {
        let mut p = base.clone();
        for (i, o) in ops.iter().enumerate() {
            let next = apply(&p.r, o);
            p = edit(&NODE_RULES, &p, next, at(start + i as u64, device));
        }
        p
    }

    proptest! {
        #[test]
        fn merge_is_commutative_and_idempotent(
            a_ops in proptest::collection::vec(op(), 0..8),
            b_ops in proptest::collection::vec(op(), 0..8),
            b_start in 2u64..12,
        ) {
            let base = new_payload(
                &NODE_RULES,
                json!({"name": "n", "parent_id": null, "port": {"mode": "inherit"}, "kind": {"type": "host", "endpoints": {}}}),
                at(1, 9),
            );
            let a = replica(&base, &a_ops, 1, 2);
            let b = replica(&base, &b_ops, 2, b_start);
            let ab = merge(&NODE_RULES, &a, &b);
            prop_assert_eq!(&ab, &merge(&NODE_RULES, &b, &a));
            prop_assert_eq!(&merge(&NODE_RULES, &ab, &ab), &ab);
            // Merging again with either input changes nothing (the server
            // copy absorbs a device copy it already merged).
            prop_assert_eq!(&merge(&NODE_RULES, &ab, &a), &ab);
            prop_assert_eq!(&merge(&NODE_RULES, &ab, &b), &ab);
        }
    }
}
