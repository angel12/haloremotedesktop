# Halo iCloud Sync — Plan F1: Rust core

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** All of sync's Rust side. It includes:
- a new `core-sync` crate (hybrid logical clocks, per-field stamping and merging, loop breaking);
- `core-store` sync bookkeeping: versions as bytes, outbox generations, the inbox, conflicts, `reset_after_restore`;
- schema-2 payloads with clocks;
- merging remote records with loop breaking, trust dedupe, the 30-day Trash purge and re-sealing;
- the FFI `SyncEngine` the CloudKit driver will call;
- end-to-end tests through a fake CloudKit zone.

Plan F2 builds the Swift CloudKit driver, the Join flow, entitlements and the sync UI on top.

**Architecture:**
- **`core-sync`** has no I/O and depends only on `core-model`. A record's envelope plaintext becomes `{"r": record, "c": clocks}`, with one clock per merge unit (a JSON Pointer path), and `merge` takes the newer clock per unit.
- **`core-store`:**
  - `Repository::put` stamps what changed against the stored copy.
  - `Store` gains the outbox generation and inbox tables.
  - `apply.rs` merges an inbox entry with the local copy and does the whole-vault steps.
- **`ffi::sync::SyncEngine`** is a passive UniFFI object sharing `HaloCore`'s lock. It holds:
  - the sync phase machine (`Off`, `AwaitingFirstFetch`, `UploadingHeader`, `Active`, `Paused(reason)`) in `meta`;
  - the vault header record (fixed id, never merged);
  - Join (the header makes a `NoVault` core `Locked`);
  - the two-vault choices and the account checks.

  `HaloCore::install` calls `sync::on_unlock` before loading the tree. That runs the re-stamp after a restore, the Trash purge, adoption of a remote header and the inbox drain.

**Tech Stack:** Rust 1.89+; serde_json; rusqlite (bundled SQLite, `RETURNING` needs 3.35+); proptest; UniFFI 0.32.

**Spec:** `docs/superpowers/specs/2026-11-01-halo-icloud-sync-design.md` (§2–§5, §7, §8 Rust), with parent spec §3–§5.

**Builds on:** `main` at `5ad2136` (RDP merged), plus the sync spec (`198d2d2`).

**Provenance:** Every code block in this plan was compiled and run before the plan was written, in a throwaway checkout, then replayed task by task from this document onto a fresh checkout of `198d2d2`, with the gate after each task:
- 476 Rust tests at the end (412 before), with the gate passing after every task;
- the XCFramework and Swift bindings, built with `scripts/build-xcframework.sh`.

Two existing tests look up `*.invalid` names and expect a DNS error. On a Mac whose resolver is slow to fail (Tailscale's, for one), they can time out after 15 s instead. If `an_unknown_name_is_a_dns_error` or `an_unknown_host_fails_without_retrying` fails that way, run the tests again; F1 doesn't touch them.

Copy code exactly. If something doesn't compile or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first. `rust-version` stays `1.89`.
- **Per-task gate:** after every task, these must pass:
  - `cargo build --workspace` (this also updates `Cargo.lock`; commit the lock file with the task)
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked`
- **Applying diffs:**
  - Each task's code is one unified diff against the previous task's result. Save it to a file (for example `/tmp/f1-taskN.diff`) and run `git apply /tmp/f1-taskN.diff` from the repository root.
  - If it doesn't apply cleanly, stop and report.
  - Diffs that create files show the whole file.
- **Unsafe code:** `core-sync` starts with `#![forbid(unsafe_code)]`, as `core-store` does.
- **Secrets:** never log or print a decrypted record. `Payload` zeroizes every string in its record when dropped; keep it that way. Quarantine reasons never embed decrypted data.
- **Migrations:** `0001_init.sql` is frozen. Migration `0002_sync.sql` is added, never edited after it ships.
- **Locks and listeners:** no core lock is held while calling `CoreListener` or `SyncListener`; `SyncEngine::with` notifies after releasing. A test re-enters from inside a listener.
- **Agents** never use MCP or connector tools, and never push.

## Deviations from the spec

The spec (§2, §4, §8) is adjusted as follows. Task 6 updates the spec text to match.
- **Merge laws.** The merge is commutative and idempotent, and absorbs a copy it already merged. It is *not* associative across delete-vs-edit of an endpoint. CloudKit is a hub (every merge is device copy vs. server copy), so convergence needs only the laws tested.
- **Presence renewal.** Any edit inside an endpoint also renews that endpoint's presence clock, so "a delete competes against the newest edit inside it" is one comparison of presence clocks.
- **Echoes.** A fetched record whose version equals the version this device already holds is its own save coming back. It changes nothing; any local edit stays queued. For the vault header, this stops a fetch from undoing a passphrase change that hasn't uploaded yet.
- **Interface.**
  - `pending_changes` returns `PendingChange { id, delete }`, because `CKSyncEngine` must be told at registration whether a change is a save or a delete, and never asks the record provider about deletes.
  - `delete_succeeded(id)` takes no generation (a tombstone can't be edited).
  - The listener's `outbox_changed()` carries no ids; the driver calls `pending_changes`.
  - There are added calls: `status`, `clear_notice`, `enable`, `disable`, `initial_fetch_done`, `account_changed`, `use_account`, `zone_deleted`, `upload_again`, `retry_flagged`, `use_remote_vault` and `copy_into_remote_vault`.
- **No-op saves.** Saving a record identical to the stored copy writes and queues nothing.
- **Snapshots.** Snapshots taken before risky steps are named `halo-snapshot-<stamp>-presync.sqlite`, with `-2`, `-3`… if one already exists for that second.
- **Restore.** `Store::reset_after_restore(now_ms)` holds back every upload (`pending_changes` is empty) until the next unlock re-stamps the vault. Otherwise a restored record could upload with old clocks and lose to the server.
  - The Beta readiness branch's `Store::after_restore` hook calls it once both branches meet (Task 7).
- **Conflict counter.** The counter isn't reset by a new local edit, only by **Retry** (`unflag`) or `mark_all_dirty`.

## File structure

| File | Responsibility |
|---|---|
| `crates/core-sync/src/hlc.rs` | `Hlc` (serialized `[wall_ms, counter, device]`) and a device's `Clock` |
| `crates/core-sync/src/clocks.rs` | `Payload`, `Clocks`, per-type `Rules`, `stamp` (diff two copies), `wipe` |
| `crates/core-sync/src/merge.rs` | `merge` of two payloads, with property tests |
| `crates/core-sync/src/cycles.rs` | `cycle_breaks`: which node to move to the root in each parent loop |
| `crates/core-sync/tests/model_rules.rs` | Guards the rules against the real model types |
| `crates/core-store/migrations/0002_sync.sql` | `version` BLOB, outbox generation, conflict and flag columns, `inbox` |
| `crates/core-store/src/sync.rs` | Store-level sync bookkeeping, `meta` key names, `reset_after_restore` |
| `crates/core-store/src/repository.rs` | Schema-2 payloads, the device clock, stamping on save |
| `crates/core-store/src/apply.rs` | `merge_remote`, `drain_inbox`, `break_cycles`, `dedupe_trust`, `purge_trash`, `reseal_all` |
| `crates/ffi/src/sync.rs` | `SyncEngine` and its records, the phase machine, header handling, `on_unlock` |
| `crates/ffi/src/sync_e2e.rs` | Two or three `HaloCore`s syncing through a fake CloudKit zone |

---

### Task 1: `core-sync` — clocks, stamping, merging, loop breaking

**Files:**
- Modify: `Cargo.toml` (workspace member and dependency)
- Create: `crates/core-sync/Cargo.toml`, `src/lib.rs`, `src/hlc.rs`, `src/clocks.rs`, `src/merge.rs`, `src/cycles.rs`, `tests/model_rules.rs`

**Interfaces:**
- Consumes: `halo_core_model::{Tree, Node, Credential, …}` (for `cycle_breaks` and the rules test).
- Produces (re-exported from `halo_core_sync`):
  - `Hlc { wall_ms: u64, counter: u32, device: u32 }`: `Ord`, serde as a triple, `From<(u64, u32, u32)>`.
  - `Clock::new(device: u32, last: Hlc)`, `.tick(now_ms: i64) -> Hlc`, `.observe(Hlc)`, `.last() -> Hlc`, `.device() -> u32`.
  - `type Clocks = BTreeMap<String, Hlc>`.
  - `Payload { r: serde_json::Value, c: Clocks }`: serde; zeroizes `r` on drop.
  - `Rules { atomic: &'static [&'static str], maps: &'static [&'static str] }`, and `NODE_RULES`, `CREDENTIAL_RULES`, `TRUST_RULES`.
  - `stamp(rules: &Rules, old: Option<&Value>, new: &Value, clocks: &mut Clocks, at: Hlc) -> bool` (true if anything changed).
  - `merge(rules: &Rules, a: &Payload, b: &Payload) -> Payload`.
  - `cycle_breaks(tree: &Tree, parent_clock: impl Fn(Uuid) -> Hlc) -> Vec<Uuid>`.
  - `wipe(&mut Value)`.

The merge rules (spec §2):
- Leaves are non-objects and objects with a `"mode"` key (`Inheritable`, `CredRef`), plus the per-type atomic paths (`/secret` for credentials, the whole record for trust records).
- `/kind/endpoints` entries have presence clocks.
- Every other object is recursed into.
- Editing inside an entry renews its presence clock, so in `merge`, a side that lacks an entry deletes it only if its presence clock is newer than the other side's.

- [ ] **Step 1: Apply the diff.**

```diff
diff --git a/Cargo.lock b/Cargo.lock
index e870d4b..dfb003b 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1487,6 +1487,18 @@ dependencies = [
  "zeroize",
 ]
 
+[[package]]
+name = "halo-core-sync"
+version = "0.1.0"
+dependencies = [
+ "halo-core-model",
+ "proptest",
+ "serde",
+ "serde_json",
+ "uuid",
+ "zeroize",
+]
+
 [[package]]
 name = "halo-core-vault"
 version = "0.1.0"
diff --git a/Cargo.toml b/Cargo.toml
index 2a210d7..cd766c0 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -4,6 +4,7 @@ members = [
     "crates/core-model",
     "crates/core-vault",
     "crates/core-store",
+    "crates/core-sync",
     "crates/framebuffer",
     "crates/proto-ssh",
     "crates/proto-vnc",
@@ -25,6 +26,7 @@ publish = false
 halo-core-model = { path = "crates/core-model" }
 halo-core-vault = { path = "crates/core-vault" }
 halo-core-store = { path = "crates/core-store" }
+halo-core-sync = { path = "crates/core-sync" }
 halo-framebuffer = { path = "crates/framebuffer" }
 halo-proto-ssh = { path = "crates/proto-ssh" }
 halo-proto-vnc = { path = "crates/proto-vnc" }
diff --git a/crates/core-sync/Cargo.toml b/crates/core-sync/Cargo.toml
new file mode 100644
index 0000000..5e26011
--- /dev/null
+++ b/crates/core-sync/Cargo.toml
@@ -0,0 +1,16 @@
+[package]
+name = "halo-core-sync"
+version.workspace = true
+edition.workspace = true
+rust-version.workspace = true
+publish.workspace = true
+
+[dependencies]
+halo-core-model.workspace = true
+serde.workspace = true
+serde_json.workspace = true
+uuid.workspace = true
+zeroize.workspace = true
+
+[dev-dependencies]
+proptest.workspace = true
diff --git a/crates/core-sync/src/clocks.rs b/crates/core-sync/src/clocks.rs
new file mode 100644
index 0000000..66fc7f8
--- /dev/null
+++ b/crates/core-sync/src/clocks.rs
@@ -0,0 +1,306 @@
+use std::collections::BTreeMap;
+
+use serde::{Deserialize, Serialize};
+use serde_json::{Map, Value};
+
+use crate::hlc::Hlc;
+
+/// Clock of each merge unit, keyed by JSON Pointer into the record.
+pub type Clocks = BTreeMap<String, Hlc>;
+
+/// What an envelope holds from schema 2 on: the record and its clocks.
+///
+/// The record may hold secrets (a credential's password), so every string in
+/// it is zeroized when the payload is dropped.
+#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
+pub struct Payload {
+    pub r: Value,
+    #[serde(default)]
+    pub c: Clocks,
+}
+
+impl Drop for Payload {
+    fn drop(&mut self) {
+        wipe(&mut self.r);
+    }
+}
+
+/// Zeroizes every string (keys included) inside `v`.
+pub fn wipe(v: &mut Value) {
+    use zeroize::Zeroize;
+    match v {
+        Value::String(s) => s.zeroize(),
+        Value::Array(items) => items.iter_mut().for_each(wipe),
+        Value::Object(map) => {
+            let entries = std::mem::take(map);
+            for (mut k, mut child) in entries {
+                k.zeroize();
+                wipe(&mut child);
+            }
+        }
+        _ => {}
+    }
+}
+
+/// How one record type splits into merge units.
+#[derive(Debug, Clone, Copy)]
+pub struct Rules {
+    /// Paths merged as one value. `""` is the whole record; `*` matches any one segment.
+    pub atomic: &'static [&'static str],
+    /// Objects whose entries come and go (a presence clock each, fields merged inside).
+    pub maps: &'static [&'static str],
+}
+
+pub const NODE_RULES: Rules = Rules {
+    atomic: &[],
+    maps: &["/kind/endpoints"],
+};
+
+pub const CREDENTIAL_RULES: Rules = Rules {
+    atomic: &["/secret"],
+    maps: &[],
+};
+
+/// Trust records are replaced, never edited: the newest copy wins whole.
+pub const TRUST_RULES: Rules = Rules {
+    atomic: &[""],
+    maps: &[],
+};
+
+fn matches(pattern: &str, path: &str) -> bool {
+    let mut p = pattern.split('/');
+    let mut q = path.split('/');
+    loop {
+        match (p.next(), q.next()) {
+            (None, None) => return true,
+            (Some(a), Some(b)) if a == "*" || a == b => {}
+            _ => return false,
+        }
+    }
+}
+
+impl Rules {
+    pub(crate) fn is_map(&self, path: &str) -> bool {
+        self.maps.iter().any(|m| matches(m, path))
+    }
+
+    /// A unit merged as one value: an atomic path, anything that isn't an
+    /// object on either side, or an `Inheritable`/`CredRef` (`"mode"` key).
+    pub(crate) fn is_leaf(&self, path: &str, a: Option<&Value>, b: Option<&Value>) -> bool {
+        if self.atomic.iter().any(|m| matches(m, path)) {
+            return true;
+        }
+        let plain_object = |v: Option<&Value>| match v {
+            None => true,
+            Some(Value::Object(o)) => !o.contains_key("mode"),
+            Some(_) => false,
+        };
+        !(plain_object(a) && plain_object(b)) || (a.is_none() && b.is_none())
+    }
+}
+
+pub(crate) fn child_path(path: &str, key: &str) -> String {
+    format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"))
+}
+
+pub(crate) fn as_object(v: Option<&Value>) -> Option<&Map<String, Value>> {
+    v.and_then(Value::as_object)
+}
+
+/// Removes the clocks of everything inside `path` (not `path` itself).
+pub(crate) fn drop_inside(clocks: &mut Clocks, path: &str) {
+    let prefix = format!("{path}/");
+    clocks.retain(|k, _| !k.starts_with(&prefix));
+}
+
+/// Gives every unit that differs between `old` and `new` the clock `at`.
+/// `old = None` is a new record: every unit is stamped. Returns whether
+/// anything changed.
+pub fn stamp(
+    rules: &Rules,
+    old: Option<&Value>,
+    new: &Value,
+    clocks: &mut Clocks,
+    at: Hlc,
+) -> bool {
+    let mut changed = false;
+    walk(rules, "", old, Some(new), false, clocks, at, &mut changed);
+    changed
+}
+
+#[allow(clippy::too_many_arguments)]
+fn walk(
+    rules: &Rules,
+    path: &str,
+    old: Option<&Value>,
+    new: Option<&Value>,
+    entry: bool,
+    clocks: &mut Clocks,
+    at: Hlc,
+    changed: &mut bool,
+) {
+    if entry {
+        match (old, new) {
+            (None, None) => {}
+            (Some(_), None) => {
+                drop_inside(clocks, path);
+                clocks.insert(path.to_owned(), at);
+                *changed = true;
+            }
+            (old, Some(n)) => {
+                let mut inner = false;
+                children(rules, path, old, n, clocks, at, &mut inner);
+                if inner || old.is_none() {
+                    // Any edit inside an entry also renews its presence, so a
+                    // delete only wins against edits older than itself.
+                    clocks.insert(path.to_owned(), at);
+                    *changed = true;
+                }
+            }
+        }
+        return;
+    }
+    if rules.is_leaf(path, old, new) {
+        if old != new {
+            clocks.insert(path.to_owned(), at);
+            *changed = true;
+        }
+        return;
+    }
+    if let Some(n) = new {
+        children(rules, path, old, n, clocks, at, changed);
+    }
+}
+
+fn children(
+    rules: &Rules,
+    path: &str,
+    old: Option<&Value>,
+    new: &Value,
+    clocks: &mut Clocks,
+    at: Hlc,
+    changed: &mut bool,
+) {
+    let empty = Map::new();
+    let old = as_object(old).unwrap_or(&empty);
+    let new = new.as_object().unwrap_or(&empty);
+    let entries = rules.is_map(path);
+    let keys: std::collections::BTreeSet<&String> = old.keys().chain(new.keys()).collect();
+    for key in keys {
+        let p = child_path(path, key);
+        walk(
+            rules,
+            &p,
+            old.get(key),
+            new.get(key),
+            entries,
+            clocks,
+            at,
+            changed,
+        );
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use serde_json::json;
+
+    fn at(n: u64) -> Hlc {
+        Hlc::from((n, 0, 1))
+    }
+
+    #[test]
+    fn a_new_record_stamps_every_unit() {
+        let r = json!({
+            "name": "db01",
+            "port": {"mode": "value", "value": 22},
+            "kind": {"type": "host", "endpoints": {"e1": {"label": null, "port": {"mode": "inherit"}}}}
+        });
+        let mut c = Clocks::new();
+        assert!(stamp(&NODE_RULES, None, &r, &mut c, at(1)));
+        let paths: Vec<&str> = c.keys().map(String::as_str).collect();
+        assert_eq!(
+            paths,
+            vec![
+                "/kind/endpoints/e1",
+                "/kind/endpoints/e1/label",
+                "/kind/endpoints/e1/port",
+                "/kind/type",
+                "/name",
+                "/port",
+            ]
+        );
+    }
+
+    #[test]
+    fn only_changed_units_get_the_new_clock() {
+        let old = json!({"name": "a", "parent_id": null, "sort_key": "V", "tags": ["x"]});
+        let mut c = Clocks::new();
+        stamp(&NODE_RULES, None, &old, &mut c, at(1));
+        let moved = json!({"name": "a", "parent_id": "p1", "sort_key": "k", "tags": ["x"]});
+        assert!(stamp(&NODE_RULES, Some(&old), &moved, &mut c, at(2)));
+        assert_eq!(c["/name"], at(1));
+        assert_eq!(c["/tags"], at(1));
+        assert_eq!(c["/parent_id"], at(2), "a move is stamped");
+        assert_eq!(c["/sort_key"], at(2));
+        assert!(!stamp(&NODE_RULES, Some(&moved), &moved, &mut c, at(3)));
+    }
+
+    #[test]
+    fn inheritable_values_and_secrets_are_one_unit() {
+        let old = json!({"port": {"mode": "inherit"}});
+        let new = json!({"port": {"mode": "value", "value": 2222}});
+        let mut c = Clocks::new();
+        stamp(&NODE_RULES, Some(&old), &new, &mut c, at(5));
+        assert_eq!(c.keys().collect::<Vec<_>>(), vec!["/port"]);
+
+        let cred = json!({"secret": {"kind": "password", "password": "pw"}});
+        let mut c = Clocks::new();
+        stamp(&CREDENTIAL_RULES, None, &cred, &mut c, at(1));
+        assert_eq!(c.keys().collect::<Vec<_>>(), vec!["/secret"]);
+    }
+
+    #[test]
+    fn trust_records_are_one_unit() {
+        let r = json!({"host": "h", "port": 22, "fingerprint": "SHA256:x"});
+        let mut c = Clocks::new();
+        stamp(&TRUST_RULES, None, &r, &mut c, at(1));
+        assert_eq!(c.keys().collect::<Vec<_>>(), vec![""]);
+    }
+
+    #[test]
+    fn editing_inside_an_entry_renews_its_presence() {
+        let old = json!({"kind": {"endpoints": {"e1": {"label": "a"}, "e2": {"label": "b"}}}});
+        let mut c = Clocks::new();
+        stamp(&NODE_RULES, None, &old, &mut c, at(1));
+        let new = json!({"kind": {"endpoints": {"e1": {"label": "a2"}, "e2": {"label": "b"}}}});
+        stamp(&NODE_RULES, Some(&old), &new, &mut c, at(2));
+        assert_eq!(c["/kind/endpoints/e1"], at(2));
+        assert_eq!(c["/kind/endpoints/e1/label"], at(2));
+        assert_eq!(c["/kind/endpoints/e2"], at(1));
+    }
+
+    #[test]
+    fn removing_an_entry_leaves_only_its_presence_clock() {
+        let old = json!({"kind": {"endpoints": {"e1": {"label": "a"}}}});
+        let mut c = Clocks::new();
+        stamp(&NODE_RULES, None, &old, &mut c, at(1));
+        let new = json!({"kind": {"endpoints": {}}});
+        assert!(stamp(&NODE_RULES, Some(&old), &new, &mut c, at(2)));
+        assert_eq!(c.get("/kind/endpoints/e1"), Some(&at(2)));
+        assert_eq!(c.get("/kind/endpoints/e1/label"), None);
+    }
+
+    #[test]
+    fn wipe_zeroizes_nested_strings() {
+        let mut v = json!({"secret": {"password": "hunter2"}, "tags": ["a"]});
+        wipe(&mut v);
+        assert_eq!(v, json!({}));
+    }
+
+    #[test]
+    fn keys_are_escaped_as_json_pointer() {
+        assert_eq!(child_path("", "a/b~c"), "/a~1b~0c");
+    }
+}
diff --git a/crates/core-sync/src/cycles.rs b/crates/core-sync/src/cycles.rs
new file mode 100644
index 0000000..81a6334
--- /dev/null
+++ b/crates/core-sync/src/cycles.rs
@@ -0,0 +1,101 @@
+use std::collections::{BTreeSet, HashSet};
+
+use halo_core_model::Tree;
+use uuid::Uuid;
+
+use crate::hlc::Hlc;
+
+/// Nodes to move to the root so no parent chain loops (spec §3, "Moves").
+///
+/// In each loop, the node whose `parent_id` changed most recently (by its
+/// clock, then by id) is the one moved, so every device picks the same node.
+pub fn cycle_breaks(tree: &Tree, parent_clock: impl Fn(Uuid) -> Hlc) -> Vec<Uuid> {
+    let mut done: HashSet<Uuid> = HashSet::new();
+    let mut breaks = BTreeSet::new();
+    let mut ids: Vec<Uuid> = tree.iter().map(|n| n.id).collect();
+    ids.sort();
+    for start in ids {
+        let mut path: Vec<Uuid> = Vec::new();
+        let mut on_path: HashSet<Uuid> = HashSet::new();
+        let mut current = Some(start);
+        while let Some(id) = current {
+            if done.contains(&id) {
+                break;
+            }
+            if on_path.contains(&id) {
+                let at = path.iter().position(|p| *p == id).expect("on path");
+                let pick = path[at..]
+                    .iter()
+                    .copied()
+                    .max_by_key(|n| (parent_clock(*n), *n))
+                    .expect("a loop has nodes");
+                breaks.insert(pick);
+                break;
+            }
+            on_path.insert(id);
+            path.push(id);
+            current = tree.get(id).and_then(|n| n.parent_id);
+        }
+        done.extend(path);
+    }
+    breaks.into_iter().collect()
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use halo_core_model::Node;
+    use std::collections::HashMap;
+
+    #[test]
+    fn breaks_a_two_folder_loop_at_the_newest_move() {
+        let mut a = Node::new_folder("a", None, "V");
+        let mut b = Node::new_folder("b", None, "V");
+        a.parent_id = Some(b.id);
+        b.parent_id = Some(a.id);
+        let child = Node::new_host("h", Some(a.id), "V", "10.0.0.1");
+        let clocks = HashMap::from([(a.id, Hlc::from((5, 0, 1))), (b.id, Hlc::from((7, 0, 2)))]);
+        let mut t = Tree::new();
+        let b_id = b.id;
+        t.upsert(a);
+        t.upsert(b);
+        t.upsert(child);
+        let picks = cycle_breaks(&t, |id| clocks.get(&id).copied().unwrap_or_default());
+        assert_eq!(picks, vec![b_id]);
+    }
+
+    #[test]
+    fn a_self_parent_and_two_separate_loops() {
+        let mut s = Node::new_folder("self", None, "V");
+        s.parent_id = Some(s.id);
+        let mut a = Node::new_folder("a", None, "V");
+        let mut b = Node::new_folder("b", None, "V");
+        let mut c = Node::new_folder("c", None, "V");
+        a.parent_id = Some(b.id);
+        b.parent_id = Some(c.id);
+        c.parent_id = Some(a.id);
+        let (s_id, a_id) = (s.id, a.id);
+        let mut t = Tree::new();
+        for n in [s, a, b, c] {
+            t.upsert(n);
+        }
+        let clocks = HashMap::from([(a_id, Hlc::from((9, 0, 1)))]);
+        let mut picks = cycle_breaks(&t, |id| clocks.get(&id).copied().unwrap_or_default());
+        picks.sort();
+        let mut want = vec![s_id, a_id];
+        want.sort();
+        assert_eq!(picks, want);
+    }
+
+    #[test]
+    fn a_tree_without_loops_needs_nothing() {
+        let a = Node::new_folder("a", None, "V");
+        let b = Node::new_folder("b", Some(a.id), "V");
+        let orphan = Node::new_folder("o", Some(Uuid::new_v4()), "V");
+        let mut t = Tree::new();
+        for n in [a, b, orphan] {
+            t.upsert(n);
+        }
+        assert!(cycle_breaks(&t, |_| Hlc::default()).is_empty());
+    }
+}
diff --git a/crates/core-sync/src/hlc.rs b/crates/core-sync/src/hlc.rs
new file mode 100644
index 0000000..13b1922
--- /dev/null
+++ b/crates/core-sync/src/hlc.rs
@@ -0,0 +1,124 @@
+use serde::{Deserialize, Serialize};
+
+/// A hybrid logical clock reading, ordered by `(wall_ms, counter, device)`.
+/// Serialized as `[wall_ms, counter, device]`.
+#[derive(
+    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
+)]
+#[serde(from = "(u64, u32, u32)", into = "(u64, u32, u32)")]
+pub struct Hlc {
+    pub wall_ms: u64,
+    pub counter: u32,
+    pub device: u32,
+}
+
+impl From<(u64, u32, u32)> for Hlc {
+    fn from((wall_ms, counter, device): (u64, u32, u32)) -> Self {
+        Self {
+            wall_ms,
+            counter,
+            device,
+        }
+    }
+}
+
+impl From<Hlc> for (u64, u32, u32) {
+    fn from(h: Hlc) -> Self {
+        (h.wall_ms, h.counter, h.device)
+    }
+}
+
+/// One device's clock: issues readings that never go backwards, even if the
+/// wall clock does, and that sort after every reading it has seen.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub struct Clock {
+    device: u32,
+    last: Hlc,
+}
+
+impl Clock {
+    pub fn new(device: u32, last: Hlc) -> Self {
+        Self { device, last }
+    }
+
+    pub fn device(&self) -> u32 {
+        self.device
+    }
+
+    /// The latest reading issued or seen.
+    pub fn last(&self) -> Hlc {
+        self.last
+    }
+
+    /// A new reading for a local edit.
+    pub fn tick(&mut self, now_ms: i64) -> Hlc {
+        let now = u64::try_from(now_ms).unwrap_or(0);
+        let next = if now > self.last.wall_ms {
+            Hlc {
+                wall_ms: now,
+                counter: 0,
+                device: self.device,
+            }
+        } else {
+            Hlc {
+                wall_ms: self.last.wall_ms,
+                counter: self.last.counter.saturating_add(1),
+                device: self.device,
+            }
+        };
+        self.last = next;
+        next
+    }
+
+    /// Moves the clock past a reading from another device.
+    pub fn observe(&mut self, seen: Hlc) {
+        if seen > self.last {
+            self.last = seen;
+        }
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn orders_by_wall_then_counter_then_device() {
+        let a = Hlc::from((5, 0, 9));
+        let b = Hlc::from((5, 1, 1));
+        let c = Hlc::from((6, 0, 0));
+        assert!(a < b && b < c);
+        assert!(Hlc::from((5, 1, 1)) < Hlc::from((5, 1, 2)));
+    }
+
+    #[test]
+    fn ticks_follow_the_wall_and_never_go_back() {
+        let mut clock = Clock::new(7, Hlc::default());
+        let t1 = clock.tick(100);
+        assert_eq!(t1, Hlc::from((100, 0, 7)));
+        let t2 = clock.tick(100);
+        assert_eq!(t2, Hlc::from((100, 1, 7)));
+        let t3 = clock.tick(50);
+        assert_eq!(t3, Hlc::from((100, 2, 7)), "wall clock went back");
+        let t4 = clock.tick(200);
+        assert_eq!(t4, Hlc::from((200, 0, 7)));
+    }
+
+    #[test]
+    fn observing_a_later_reading_moves_the_clock_past_it() {
+        let mut clock = Clock::new(1, Hlc::default());
+        clock.tick(100);
+        clock.observe(Hlc::from((500, 3, 2)));
+        clock.observe(Hlc::from((10, 0, 2)));
+        assert_eq!(clock.last(), Hlc::from((500, 3, 2)));
+        assert_eq!(clock.tick(100), Hlc::from((500, 4, 1)));
+    }
+
+    #[test]
+    fn serializes_as_a_triple() {
+        let h = Hlc::from((1_700_000_000_000, 2, 3));
+        let json = serde_json::to_string(&h).unwrap();
+        assert_eq!(json, "[1700000000000,2,3]");
+        assert_eq!(serde_json::from_str::<Hlc>(&json).unwrap(), h);
+    }
+}
diff --git a/crates/core-sync/src/lib.rs b/crates/core-sync/src/lib.rs
new file mode 100644
index 0000000..81fabec
--- /dev/null
+++ b/crates/core-sync/src/lib.rs
@@ -0,0 +1,13 @@
+//! Sync logic with no I/O: hybrid logical clocks, per-field stamping and
+//! merging of record payloads, and breaking parent loops (spec §2).
+#![forbid(unsafe_code)]
+
+mod clocks;
+mod cycles;
+mod hlc;
+mod merge;
+
+pub use clocks::{stamp, wipe, Clocks, Payload, Rules, CREDENTIAL_RULES, NODE_RULES, TRUST_RULES};
+pub use cycles::cycle_breaks;
+pub use hlc::{Clock, Hlc};
+pub use merge::merge;
diff --git a/crates/core-sync/src/merge.rs b/crates/core-sync/src/merge.rs
new file mode 100644
index 0000000..35ac6c0
--- /dev/null
+++ b/crates/core-sync/src/merge.rs
@@ -0,0 +1,346 @@
+use std::cmp::Ordering;
+use std::collections::BTreeSet;
+
+use serde_json::{Map, Value};
+
+use crate::clocks::{as_object, child_path, drop_inside, Clocks, Payload, Rules};
+use crate::hlc::Hlc;
+
+fn clock(c: &Clocks, path: &str) -> Hlc {
+    c.get(path).copied().unwrap_or_default()
+}
+
+/// Merges two copies of one record unit by unit: the newer clock wins.
+///
+/// Commutative and idempotent, so a device merging with the server's copy in
+/// any order ends where the server does. Equal clocks only happen for
+/// schema-1 data (no clocks); then the larger value wins, so both sides still
+/// agree.
+pub fn merge(rules: &Rules, a: &Payload, b: &Payload) -> Payload {
+    let mut c = a.c.clone();
+    for (k, v) in &b.c {
+        let e = c.entry(k.clone()).or_default();
+        if *v > *e {
+            *e = *v;
+        }
+    }
+    let m = Merger {
+        rules,
+        a: &a.c,
+        b: &b.c,
+    };
+    let r = m
+        .unit("", Some(&a.r), Some(&b.r), false, &mut c)
+        .unwrap_or(Value::Null);
+    Payload { r, c }
+}
+
+struct Merger<'a> {
+    rules: &'a Rules,
+    a: &'a Clocks,
+    b: &'a Clocks,
+}
+
+impl Merger<'_> {
+    fn unit(
+        &self,
+        path: &str,
+        x: Option<&Value>,
+        y: Option<&Value>,
+        entry: bool,
+        out: &mut Clocks,
+    ) -> Option<Value> {
+        if entry {
+            let (cx, cy) = (clock(self.a, path), clock(self.b, path));
+            return match (x, y) {
+                (None, None) => None,
+                (Some(v), None) | (None, Some(v)) => {
+                    // The side without the entry deleted it (or never had it:
+                    // clock zero). Presence is renewed by every edit inside,
+                    // so comparing presence clocks is delete-vs-newest-edit.
+                    let (kept, gone) = if x.is_some() { (cx, cy) } else { (cy, cx) };
+                    if gone > kept {
+                        drop_inside(out, path);
+                        out.insert(path.to_owned(), gone);
+                        None
+                    } else {
+                        Some(v.clone())
+                    }
+                }
+                (Some(_), Some(_)) => Some(self.children(path, x, y, out)),
+            };
+        }
+        if self.rules.is_leaf(path, x, y) {
+            let (cx, cy) = (clock(self.a, path), clock(self.b, path));
+            return match cx.cmp(&cy) {
+                Ordering::Greater => x.cloned(),
+                Ordering::Less => y.cloned(),
+                Ordering::Equal => tie(x, y).cloned(),
+            };
+        }
+        Some(self.children(path, x, y, out))
+    }
+
+    fn children(
+        &self,
+        path: &str,
+        x: Option<&Value>,
+        y: Option<&Value>,
+        out: &mut Clocks,
+    ) -> Value {
+        let empty = Map::new();
+        let xo = as_object(x).unwrap_or(&empty);
+        let yo = as_object(y).unwrap_or(&empty);
+        let entries = self.rules.is_map(path);
+        let keys: BTreeSet<&String> = xo.keys().chain(yo.keys()).collect();
+        let mut merged = Map::new();
+        for key in keys {
+            let p = child_path(path, key);
+            if let Some(v) = self.unit(&p, xo.get(key), yo.get(key), entries, out) {
+                merged.insert(key.clone(), v);
+            }
+        }
+        Value::Object(merged)
+    }
+}
+
+/// Deterministic pick between two values with the same clock.
+fn tie<'v>(x: Option<&'v Value>, y: Option<&'v Value>) -> Option<&'v Value> {
+    let key = |v: Option<&Value>| v.map(Value::to_string);
+    if key(x) >= key(y) {
+        x
+    } else {
+        y
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::clocks::{stamp, CREDENTIAL_RULES, NODE_RULES, TRUST_RULES};
+    use proptest::prelude::*;
+    use serde_json::json;
+
+    fn at(n: u64, device: u32) -> Hlc {
+        Hlc::from((n, 0, device))
+    }
+
+    fn edit(rules: &Rules, p: &Payload, new: Value, t: Hlc) -> Payload {
+        let mut c = p.c.clone();
+        stamp(rules, Some(&p.r), &new, &mut c, t);
+        Payload { r: new, c }
+    }
+
+    fn new_payload(rules: &Rules, r: Value, t: Hlc) -> Payload {
+        let mut c = Clocks::new();
+        stamp(rules, None, &r, &mut c, t);
+        Payload { r, c }
+    }
+
+    #[test]
+    fn newest_value_wins_per_field() {
+        let base = new_payload(
+            &NODE_RULES,
+            json!({"name": "a", "notes": "", "parent_id": null}),
+            at(1, 1),
+        );
+        let mac = edit(
+            &NODE_RULES,
+            &base,
+            json!({"name": "mac", "notes": "", "parent_id": null}),
+            at(5, 1),
+        );
+        let phone = edit(
+            &NODE_RULES,
+            &base,
+            json!({"name": "a", "notes": "n", "parent_id": "p"}),
+            at(3, 2),
+        );
+        let m = merge(&NODE_RULES, &mac, &phone);
+        assert_eq!(m.r, json!({"name": "mac", "notes": "n", "parent_id": "p"}));
+        assert_eq!(m, merge(&NODE_RULES, &phone, &mac));
+    }
+
+    #[test]
+    fn a_secret_never_mixes_password_and_key_fields() {
+        let base = new_payload(
+            &CREDENTIAL_RULES,
+            json!({"name": "c", "secret": {"kind": "password", "password": "pw"}}),
+            at(1, 1),
+        );
+        let a = edit(
+            &CREDENTIAL_RULES,
+            &base,
+            json!({"name": "c", "secret": {"kind": "ssh_key", "private_key": "k", "passphrase": null}}),
+            at(4, 1),
+        );
+        let b = edit(
+            &CREDENTIAL_RULES,
+            &base,
+            json!({"name": "c", "secret": {"kind": "password", "password": "pw2"}}),
+            at(3, 2),
+        );
+        let m = merge(&CREDENTIAL_RULES, &a, &b);
+        assert_eq!(
+            m.r["secret"],
+            json!({"kind": "ssh_key", "private_key": "k", "passphrase": null})
+        );
+    }
+
+    #[test]
+    fn trust_records_merge_whole() {
+        let a = new_payload(
+            &TRUST_RULES,
+            json!({"host": "h", "fingerprint": "A"}),
+            at(2, 1),
+        );
+        let b = new_payload(
+            &TRUST_RULES,
+            json!({"host": "h", "fingerprint": "B"}),
+            at(3, 2),
+        );
+        assert_eq!(merge(&TRUST_RULES, &a, &b).r, b.r);
+    }
+
+    #[test]
+    fn deleting_an_endpoint_beats_older_edits_and_loses_to_newer_ones() {
+        let base = new_payload(
+            &NODE_RULES,
+            json!({"kind": {"endpoints": {"e1": {"label": "a", "port": 1}}}}),
+            at(1, 1),
+        );
+        let deleted = edit(
+            &NODE_RULES,
+            &base,
+            json!({"kind": {"endpoints": {}}}),
+            at(5, 1),
+        );
+        let older = edit(
+            &NODE_RULES,
+            &base,
+            json!({"kind": {"endpoints": {"e1": {"label": "b", "port": 1}}}}),
+            at(4, 2),
+        );
+        let newer = edit(
+            &NODE_RULES,
+            &base,
+            json!({"kind": {"endpoints": {"e1": {"label": "c", "port": 1}}}}),
+            at(6, 2),
+        );
+        let m = merge(&NODE_RULES, &deleted, &older);
+        assert_eq!(m.r, json!({"kind": {"endpoints": {}}}));
+        assert_eq!(m.c.get("/kind/endpoints/e1/label"), None);
+        assert_eq!(m, merge(&NODE_RULES, &older, &deleted));
+        let m = merge(&NODE_RULES, &deleted, &newer);
+        assert_eq!(m.r, newer.r);
+        assert_eq!(m, merge(&NODE_RULES, &newer, &deleted));
+    }
+
+    #[test]
+    fn an_entry_only_one_side_has_seen_is_kept() {
+        let base = new_payload(&NODE_RULES, json!({"kind": {"endpoints": {}}}), at(1, 1));
+        let added = edit(
+            &NODE_RULES,
+            &base,
+            json!({"kind": {"endpoints": {"e9": {"label": "x"}}}}),
+            at(2, 1),
+        );
+        let m = merge(&NODE_RULES, &base, &added);
+        assert_eq!(m.r, added.r);
+    }
+
+    #[test]
+    fn schema_one_copies_without_clocks_still_agree() {
+        let a = Payload {
+            r: json!({"name": "a"}),
+            c: Clocks::new(),
+        };
+        let b = Payload {
+            r: json!({"name": "b"}),
+            c: Clocks::new(),
+        };
+        assert_eq!(merge(&NODE_RULES, &a, &b), merge(&NODE_RULES, &b, &a));
+        let stamped = new_payload(&NODE_RULES, json!({"name": "c"}), at(1, 1));
+        assert_eq!(merge(&NODE_RULES, &a, &stamped).r, json!({"name": "c"}));
+    }
+
+    #[derive(Debug, Clone)]
+    enum Op {
+        Name(u8),
+        Port(Option<u16>),
+        AddEndpoint(u8),
+        EditEndpoint(u8, u8),
+        RemoveEndpoint(u8),
+        Move(Option<u8>),
+    }
+
+    fn op() -> impl Strategy<Value = Op> {
+        prop_oneof![
+            any::<u8>().prop_map(Op::Name),
+            proptest::option::of(any::<u16>()).prop_map(Op::Port),
+            (0u8..3).prop_map(Op::AddEndpoint),
+            ((0u8..3), any::<u8>()).prop_map(|(e, l)| Op::EditEndpoint(e, l)),
+            (0u8..3).prop_map(Op::RemoveEndpoint),
+            proptest::option::of(0u8..3).prop_map(Op::Move),
+        ]
+    }
+
+    fn apply(r: &Value, op: &Op) -> Value {
+        let mut r = r.clone();
+        match op {
+            Op::Name(n) => r["name"] = json!(format!("n{n}")),
+            Op::Port(None) => r["port"] = json!({"mode": "inherit"}),
+            Op::Port(Some(p)) => r["port"] = json!({"mode": "value", "value": p}),
+            Op::AddEndpoint(e) => {
+                r["kind"]["endpoints"][format!("e{e}")] =
+                    json!({"label": null, "port": {"mode": "inherit"}})
+            }
+            Op::EditEndpoint(e, l) => {
+                if let Some(ep) = r["kind"]["endpoints"].get_mut(format!("e{e}")) {
+                    ep["label"] = json!(format!("l{l}"));
+                }
+            }
+            Op::RemoveEndpoint(e) => {
+                r["kind"]["endpoints"]
+                    .as_object_mut()
+                    .unwrap()
+                    .remove(&format!("e{e}"));
+            }
+            Op::Move(p) => r["parent_id"] = json!(p.map(|p| format!("p{p}"))),
+        }
+        r
+    }
+
+    fn replica(base: &Payload, ops: &[Op], device: u32, start: u64) -> Payload {
+        let mut p = base.clone();
+        for (i, o) in ops.iter().enumerate() {
+            let next = apply(&p.r, o);
+            p = edit(&NODE_RULES, &p, next, at(start + i as u64, device));
+        }
+        p
+    }
+
+    proptest! {
+        #[test]
+        fn merge_is_commutative_and_idempotent(
+            a_ops in proptest::collection::vec(op(), 0..8),
+            b_ops in proptest::collection::vec(op(), 0..8),
+            b_start in 2u64..12,
+        ) {
+            let base = new_payload(
+                &NODE_RULES,
+                json!({"name": "n", "parent_id": null, "port": {"mode": "inherit"}, "kind": {"type": "host", "endpoints": {}}}),
+                at(1, 9),
+            );
+            let a = replica(&base, &a_ops, 1, 2);
+            let b = replica(&base, &b_ops, 2, b_start);
+            let ab = merge(&NODE_RULES, &a, &b);
+            prop_assert_eq!(&ab, &merge(&NODE_RULES, &b, &a));
+            prop_assert_eq!(&merge(&NODE_RULES, &ab, &ab), &ab);
+            // Merging again with either input changes nothing (the server
+            // copy absorbs a device copy it already merged).
+            prop_assert_eq!(&merge(&NODE_RULES, &ab, &a), &ab);
+            prop_assert_eq!(&merge(&NODE_RULES, &ab, &b), &ab);
+        }
+    }
+}
diff --git a/crates/core-sync/tests/model_rules.rs b/crates/core-sync/tests/model_rules.rs
new file mode 100644
index 0000000..80e27eb
--- /dev/null
+++ b/crates/core-sync/tests/model_rules.rs
@@ -0,0 +1,85 @@
+//! Guards the merge rules against the real model types: every tagged object
+//! (one that picks a variant by a `type`, `kind` or `protocol` key) must be
+//! merged whole, or be one whose variant never changes after creation.
+use halo_core_model::{
+    Credential, CredentialSecret, Endpoint, Node, Protocol, ProtocolSettings, SecretText,
+};
+use halo_core_sync::{Rules, CREDENTIAL_RULES, NODE_RULES};
+use serde_json::Value;
+use uuid::Uuid;
+
+/// Tagged objects whose variant is fixed when the record or entry is created.
+const NEVER_CHANGING: &[&str] = &["/kind", "/kind/endpoints/*/settings"];
+
+fn matches(pattern: &str, path: &str) -> bool {
+    let p: Vec<&str> = pattern.split('/').collect();
+    let q: Vec<&str> = path.split('/').collect();
+    p.len() == q.len() && p.iter().zip(&q).all(|(a, b)| *a == "*" || a == b)
+}
+
+fn tagged_paths(v: &Value, path: &str, out: &mut Vec<String>) {
+    if let Value::Object(o) = v {
+        if o.contains_key("mode") {
+            return; // Inheritable / CredRef: always one unit.
+        }
+        if ["type", "kind", "protocol"]
+            .iter()
+            .any(|k| o.get(*k).is_some_and(Value::is_string))
+        {
+            out.push(path.to_owned());
+        }
+        for (k, child) in o {
+            tagged_paths(child, &format!("{path}/{k}"), out);
+        }
+    }
+}
+
+fn check(rules: &Rules, v: &Value) {
+    let mut paths = Vec::new();
+    tagged_paths(v, "", &mut paths);
+    for p in paths {
+        let ok = rules.atomic.iter().any(|a| matches(a, &p))
+            || NEVER_CHANGING.iter().any(|n| matches(n, &p));
+        assert!(ok, "tagged object at {p} would merge field by field");
+    }
+}
+
+#[test]
+fn hosts_with_every_protocol_and_folders_follow_the_rules() {
+    let mut host = Node::new_host("h", None, "V", "10.0.0.1");
+    for p in [
+        Protocol::Rdp,
+        Protocol::Ssh,
+        Protocol::Vnc,
+        Protocol::ScreenSharing,
+    ] {
+        host.as_host_mut()
+            .unwrap()
+            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(p)));
+    }
+    check(&NODE_RULES, &serde_json::to_value(&host).unwrap());
+    let folder = Node::new_folder("f", None, "V");
+    check(&NODE_RULES, &serde_json::to_value(&folder).unwrap());
+}
+
+#[test]
+fn credentials_follow_the_rules() {
+    for secret in [
+        CredentialSecret::Password {
+            password: SecretText::new("pw"),
+        },
+        CredentialSecret::SshKey {
+            private_key: SecretText::new("k"),
+            passphrase: Some(SecretText::new("p")),
+        },
+    ] {
+        let c = Credential {
+            id: Uuid::new_v4(),
+            name: "c".into(),
+            username: "u".into(),
+            domain: None,
+            secret,
+        };
+        check(&CREDENTIAL_RULES, &serde_json::to_value(&c).unwrap());
+    }
+}
```

- [ ] **Step 2: Run the new tests.**

Run: `cargo test -p halo-core-sync`
Expected: 22 unit tests and 2 `model_rules` tests pass, including `merge::tests::merge_is_commutative_and_idempotent` (proptest) and `deleting_an_endpoint_beats_older_edits_and_loses_to_newer_ones`.

- [ ] **Step 3: Run the gate, then commit.**

```bash
git add -A
git commit -m "feat(sync): hybrid logical clocks, per-field stamping, merge and loop breaking"
```

### Task 2: `core-store` — sync bookkeeping

**Files:**
- Create: `crates/core-store/migrations/0002_sync.sql`, `crates/core-store/src/sync.rs`
- Modify: `crates/core-store/src/{store.rs, records.rs, snapshot.rs, repository.rs, lib.rs}`

**Interfaces:**
- Consumes: nothing new.
- Produces:
  - `RecordRow.version: Option<Vec<u8>>`, which replaces `remote_version: Option<String>`. `QuarantinedRow.version` likewise.
  - `Store::mark_pushed` is removed.
  - `Store` methods:
    - `put_local` (now takes the next generation);
    - `put_remote(&RecordRow)`;
    - `set_version(Uuid, Option<&[u8]>)`;
    - `outbox_entry(Uuid) -> Option<OutboxEntry { generation: u64, conflicts: u32, flagged: bool }>`;
    - `push_succeeded(Uuid, &[u8], sent_generation: u64) -> bool` (still dirty);
    - `delete_succeeded(Uuid) -> bool`;
    - `drop_outbox(Uuid, generation) -> bool`;
    - `note_conflict(Uuid) -> bool` (flagged now);
    - `flagged() -> Vec<Uuid>`, `unflag(Uuid)`;
    - `outbox_count() -> u32`;
    - `remove_record(Uuid)`;
    - `record_ids()`, `all_records()`;
    - `mark_all_dirty(now_ms)`, `clear_versions()`, `clear_vault_data()`;
    - `inbox_put(&InboxRow)`, `inbox() -> Vec<InboxRow>`, `in_inbox(Uuid)`, `inbox_remove(Uuid)`, `clear_inbox()`;
    - `meta_remove(&str)`;
    - `requeue(Uuid, now_ms) -> u64`;
    - `quarantine_remote(&InboxRow, reason, now_ms)`;
    - `replace_all_records(&[RecordRow], now_ms)`;
    - `reset_after_restore(now_ms)`.
  - `InboxRow { id: Uuid, rtype: String, schema: u32, envelope: Vec<u8>, version: Vec<u8> }`.
  - `MAX_CONFLICTS = 5`.
  - `sync_keys::{PHASE, ACCOUNT, ENGINE_STATE, REMOTE_HEADER, REMOTE_HEADER_VERSION, HEADER_VERSION, HEADER_DIRTY, NOTICE, RESTAMP_PENDING, PHASE_OFF, PHASE_AWAITING}`.
  - `pub(crate) new_device_id(&mut Store) -> u32` and `META_DEVICE_ID`, for Task 3.

Generations come from a counter in `meta` (`outbox_seq`) that never repeats, so a late acknowledgement can never match a later edit.

- [ ] **Step 1: Apply the diff.**

```diff
diff --git a/crates/core-store/migrations/0002_sync.sql b/crates/core-store/migrations/0002_sync.sql
new file mode 100644
index 0000000..38a1d2d
--- /dev/null
+++ b/crates/core-store/migrations/0002_sync.sql
@@ -0,0 +1,23 @@
+-- Sync (spec 2026-11-01 §3). `remote_version` (TEXT) is replaced by
+-- `version` (BLOB: CloudKit's archived system fields); the old column stays
+-- in place, unused.
+ALTER TABLE records ADD COLUMN version BLOB;
+UPDATE records SET version = CAST(remote_version AS BLOB) WHERE remote_version IS NOT NULL;
+ALTER TABLE quarantine ADD COLUMN version BLOB;
+UPDATE quarantine SET version = CAST(remote_version AS BLOB) WHERE remote_version IS NOT NULL;
+
+-- Every local edit takes the next generation; a push clears the entry only
+-- if the generation it sent is still the current one.
+ALTER TABLE outbox ADD COLUMN generation INTEGER NOT NULL DEFAULT 0;
+ALTER TABLE outbox ADD COLUMN conflicts INTEGER NOT NULL DEFAULT 0;
+ALTER TABLE outbox ADD COLUMN flagged INTEGER NOT NULL DEFAULT 0;
+
+-- Remote records waiting for the vault key, still encrypted.
+CREATE TABLE inbox (
+    id       BLOB PRIMARY KEY,
+    rtype    TEXT NOT NULL,
+    schema   INTEGER NOT NULL,
+    envelope BLOB NOT NULL,
+    version  BLOB NOT NULL,
+    seq      INTEGER NOT NULL
+);
diff --git a/crates/core-store/src/lib.rs b/crates/core-store/src/lib.rs
index c35810d..b762bd5 100644
--- a/crates/core-store/src/lib.rs
+++ b/crates/core-store/src/lib.rs
@@ -5,6 +5,7 @@ mod records;
 mod repository;
 mod snapshot;
 mod store;
+mod sync;
 
 pub use error::StoreError;
 pub use records::{QuarantinedRow, RecordRow};
@@ -14,3 +15,4 @@ pub use repository::{
 };
 pub use snapshot::{list_snapshots, prune_snapshots, restore_snapshot, SNAPSHOT_PREFIX};
 pub use store::Store;
+pub use sync::{keys as sync_keys, InboxRow, OutboxEntry, MAX_CONFLICTS};
diff --git a/crates/core-store/src/records.rs b/crates/core-store/src/records.rs
index 35075fa..dcd0a7b 100644
--- a/crates/core-store/src/records.rs
+++ b/crates/core-store/src/records.rs
@@ -14,8 +14,9 @@ pub struct RecordRow {
     pub envelope: Vec<u8>,
     /// Hard-deleted (purged) record kept as a tombstone for sync.
     pub deleted: bool,
-    /// Backend version (CloudKit change tag / server etag) of the last push or pull.
-    pub remote_version: Option<String>,
+    /// Backend version of the last push or pull: opaque bytes (CloudKit's
+    /// archived system fields, a server's etag).
+    pub version: Option<Vec<u8>>,
 }
 
 #[derive(Debug, Clone, PartialEq, Eq)]
@@ -26,30 +27,31 @@ pub struct QuarantinedRow {
     pub schema: u32,
     pub envelope: Vec<u8>,
     pub deleted: bool,
-    pub remote_version: Option<String>,
+    pub version: Option<Vec<u8>>,
     pub reason: String,
     pub at_ms: i64,
 }
 
-const RECORD_COLUMNS: &str = "id, rtype, schema, envelope, deleted, remote_version";
+pub(crate) const RECORD_COLUMNS: &str = "id, rtype, schema, envelope, deleted, version";
 
-fn to_record(r: &Row<'_>) -> rusqlite::Result<RecordRow> {
+pub(crate) fn to_record(r: &Row<'_>) -> rusqlite::Result<RecordRow> {
     Ok(RecordRow {
         id: r.get(0)?,
         rtype: r.get(1)?,
         schema: r.get(2)?,
         envelope: r.get(3)?,
         deleted: r.get(4)?,
-        remote_version: r.get(5)?,
+        version: r.get(5)?,
     })
 }
 
 impl Store {
-    /// Local edit: write the record and queue it for sync, atomically.
+    /// Local edit: write the record and queue it for sync with the next
+    /// generation, atomically. Keeps the stored version.
     pub fn put_local(&mut self, row: &RecordRow, now_ms: i64) -> Result<(), StoreError> {
         let tx = self.conn.transaction()?;
         tx.execute(
-            "INSERT INTO records (id, rtype, schema, envelope, deleted, remote_version)
+            "INSERT INTO records (id, rtype, schema, envelope, deleted, version)
              VALUES (?1, ?2, ?3, ?4, ?5, ?6)
              ON CONFLICT(id) DO UPDATE SET
                  rtype = excluded.rtype,
@@ -62,13 +64,10 @@ impl Store {
                 row.schema,
                 row.envelope,
                 row.deleted,
-                row.remote_version
+                row.version
             ],
         )?;
-        tx.execute(
-            "INSERT INTO outbox (id, queued_at) VALUES (?1, ?2) ON CONFLICT(id) DO NOTHING",
-            params![row.id, now_ms],
-        )?;
+        crate::sync::enqueue(&tx, row.id, now_ms)?;
         tx.commit()?;
         Ok(())
     }
@@ -94,33 +93,23 @@ impl Store {
         Ok(rows)
     }
 
+    /// Queued ids, oldest first. Flagged records are left out.
     pub fn outbox(&self, limit: u32) -> Result<Vec<Uuid>, StoreError> {
         let mut stmt = self
             .conn
-            .prepare("SELECT id FROM outbox ORDER BY queued_at, id LIMIT ?1")?;
+            .prepare("SELECT id FROM outbox WHERE flagged = 0 ORDER BY queued_at, id LIMIT ?1")?;
         let ids = stmt
             .query_map([limit], |r| r.get(0))?
             .collect::<rusqlite::Result<Vec<Uuid>>>()?;
         Ok(ids)
     }
 
-    pub fn mark_pushed(&mut self, id: Uuid, remote_version: &str) -> Result<(), StoreError> {
-        let tx = self.conn.transaction()?;
-        tx.execute(
-            "UPDATE records SET remote_version = ?2 WHERE id = ?1",
-            params![id, remote_version],
-        )?;
-        tx.execute("DELETE FROM outbox WHERE id = ?1", [id])?;
-        tx.commit()?;
-        Ok(())
-    }
-
     /// Moves an unreadable record aside. Never deletes the data.
     pub fn quarantine(&mut self, id: Uuid, reason: &str, now_ms: i64) -> Result<(), StoreError> {
         let tx = self.conn.transaction()?;
         tx.execute(
-            "INSERT INTO quarantine (id, rtype, schema, envelope, deleted, remote_version, reason, at)
-             SELECT id, rtype, schema, envelope, deleted, remote_version, ?2, ?3
+            "INSERT INTO quarantine (id, rtype, schema, envelope, deleted, version, reason, at)
+             SELECT id, rtype, schema, envelope, deleted, version, ?2, ?3
              FROM records WHERE id = ?1",
             params![id, reason, now_ms],
         )?;
@@ -134,8 +123,8 @@ impl Store {
     pub fn unquarantine(&mut self, qid: i64) -> Result<(), StoreError> {
         let tx = self.conn.transaction()?;
         tx.execute(
-            "INSERT OR REPLACE INTO records (id, rtype, schema, envelope, deleted, remote_version)
-             SELECT id, rtype, schema, envelope, deleted, remote_version
+            "INSERT OR REPLACE INTO records (id, rtype, schema, envelope, deleted, version)
+             SELECT id, rtype, schema, envelope, deleted, version
              FROM quarantine WHERE qid = ?1",
             [qid],
         )?;
@@ -147,7 +136,7 @@ impl Store {
     pub fn quarantined(&self) -> Result<Vec<QuarantinedRow>, StoreError> {
         let mut stmt = self
             .conn
-            .prepare("SELECT qid, id, rtype, schema, envelope, deleted, remote_version, reason, at FROM quarantine ORDER BY at, qid")?;
+            .prepare("SELECT qid, id, rtype, schema, envelope, deleted, version, reason, at FROM quarantine ORDER BY at, qid")?;
         let rows = stmt
             .query_map([], |r| {
                 Ok(QuarantinedRow {
@@ -157,7 +146,7 @@ impl Store {
                     schema: r.get(3)?,
                     envelope: r.get(4)?,
                     deleted: r.get(5)?,
-                    remote_version: r.get(6)?,
+                    version: r.get(6)?,
                     reason: r.get(7)?,
                     at_ms: r.get(8)?,
                 })
@@ -183,7 +172,7 @@ impl Store {
                 "rtype": q.rtype,
                 "schema": q.schema,
                 "deleted": q.deleted,
-                "remote_version": q.remote_version,
+                "version_b64": q.version.as_ref().map(|v| data_encoding::BASE64.encode(v)),
                 "reason": q.reason,
                 "at_ms": q.at_ms,
                 "envelope_b64": data_encoding::BASE64.encode(&q.envelope),
@@ -245,7 +234,7 @@ mod tests {
             schema: 1,
             envelope: payload.to_vec(),
             deleted: false,
-            remote_version: None,
+            version: None,
         }
     }
 
@@ -274,17 +263,18 @@ mod tests {
     }
 
     #[test]
-    fn mark_pushed_clears_outbox_and_survives_local_edits() {
+    fn a_push_clears_the_outbox_and_local_edits_keep_the_version() {
         let mut s = Store::open_in_memory().unwrap();
         let mut a = row("node", b"a");
         s.put_local(&a, 1).unwrap();
-        s.mark_pushed(a.id, "ck-tag-1").unwrap();
+        let generation = s.outbox_entry(a.id).unwrap().unwrap().generation;
+        assert!(!s.push_succeeded(a.id, b"ck-tag-1", generation).unwrap());
         assert!(s.outbox(10).unwrap().is_empty());
         a.envelope = b"a2".to_vec();
         s.put_local(&a, 2).unwrap();
         let stored = s.get(a.id).unwrap().unwrap();
         assert_eq!(stored.envelope, b"a2");
-        assert_eq!(stored.remote_version.as_deref(), Some("ck-tag-1"));
+        assert_eq!(stored.version.as_deref(), Some(&b"ck-tag-1"[..]));
         assert_eq!(s.outbox(10).unwrap(), vec![a.id]);
     }
 
@@ -293,7 +283,7 @@ mod tests {
         let mut s = Store::open_in_memory().unwrap();
         let a = row("node", b"garbage");
         s.put_local(&a, 1).unwrap();
-        s.mark_pushed(a.id, "ck-9").unwrap();
+        s.push_succeeded(a.id, b"ck-9", 1).unwrap();
         s.quarantine(a.id, "decryption failed", 5).unwrap();
         assert_eq!(s.get(a.id).unwrap(), None);
         assert!(s.outbox(10).unwrap().is_empty());
@@ -305,7 +295,7 @@ mod tests {
         assert_eq!(q[0].at_ms, 5);
         assert_eq!(q[0].schema, 1);
         assert!(!q[0].deleted);
-        assert_eq!(q[0].remote_version.as_deref(), Some("ck-9"));
+        assert_eq!(q[0].version.as_deref(), Some(&b"ck-9"[..]));
     }
 
     #[test]
@@ -329,13 +319,13 @@ mod tests {
         let mut s = Store::open_in_memory().unwrap();
         let a = row("node", b"payload");
         s.put_local(&a, 1).unwrap();
-        s.mark_pushed(a.id, "ck-3").unwrap();
+        s.push_succeeded(a.id, b"ck-3", 1).unwrap();
         s.quarantine(a.id, "decrypt: wrong key", 2).unwrap();
         let qid = s.quarantined().unwrap()[0].qid;
         s.unquarantine(qid).unwrap();
         let restored = s.get(a.id).unwrap().unwrap();
         assert_eq!(restored.envelope, b"payload");
-        assert_eq!(restored.remote_version.as_deref(), Some("ck-3"));
+        assert_eq!(restored.version.as_deref(), Some(&b"ck-3"[..]));
         assert!(s.quarantined().unwrap().is_empty());
         assert!(s.outbox(10).unwrap().is_empty());
     }
diff --git a/crates/core-store/src/repository.rs b/crates/core-store/src/repository.rs
index c27f6a6..a36d69d 100644
--- a/crates/core-store/src/repository.rs
+++ b/crates/core-store/src/repository.rs
@@ -281,7 +281,7 @@ impl Repository {
             schema: SCHEMA_VERSION,
             envelope: Vec::new(),
             deleted: true,
-            remote_version: None,
+            version: None,
         };
         self.store.put_local(&row, now_ms)?;
         Ok(())
@@ -361,7 +361,7 @@ impl Repository {
             schema: SCHEMA_VERSION,
             envelope: envelope.to_bytes(),
             deleted: false,
-            remote_version: None,
+            version: None,
         };
         self.store.put_local(&row, now_ms)?;
         Ok(())
@@ -530,7 +530,7 @@ mod tests {
             schema: SCHEMA_VERSION,
             envelope: seal(key, key_id, &aad, payload).unwrap().to_bytes(),
             deleted: false,
-            remote_version: None,
+            version: None,
         }
     }
 
@@ -619,7 +619,7 @@ mod key_verification_tests {
             schema: SCHEMA_VERSION,
             envelope: seal(key, 1, &aad, plaintext).unwrap().to_bytes(),
             deleted: false,
-            remote_version: None,
+            version: None,
         }
     }
 
@@ -683,12 +683,12 @@ mod delete_and_credential_tests {
             Repository::new_verified(Store::open_in_memory().unwrap(), VaultKey::generate(), 1);
         let node = Node::new_folder("Prod", None, "V");
         r.save_node(&node, 1).unwrap();
-        r.store_mut().mark_pushed(node.id, "v1").unwrap();
+        r.store_mut().push_succeeded(node.id, b"v1", 1).unwrap();
         r.delete_record(node.id, RTYPE_NODE, 2).unwrap();
         let row = r.store().get(node.id).unwrap().unwrap();
         assert!(row.deleted);
         assert!(row.envelope.is_empty());
-        assert_eq!(row.remote_version.as_deref(), Some("v1"));
+        assert_eq!(row.version.as_deref(), Some(&b"v1"[..]));
         assert_eq!(r.store().outbox(10).unwrap(), vec![node.id]);
         assert!(r.load_tree(3).unwrap().tree.is_empty());
     }
diff --git a/crates/core-store/src/snapshot.rs b/crates/core-store/src/snapshot.rs
index 6b0b822..c4c8dd3 100644
--- a/crates/core-store/src/snapshot.rs
+++ b/crates/core-store/src/snapshot.rs
@@ -66,7 +66,7 @@ mod tests {
             schema: 1,
             envelope: b"sealed".to_vec(),
             deleted: false,
-            remote_version: None,
+            version: None,
         }
     }
 
diff --git a/crates/core-store/src/store.rs b/crates/core-store/src/store.rs
index 6bf234c..a29026e 100644
--- a/crates/core-store/src/store.rs
+++ b/crates/core-store/src/store.rs
@@ -4,7 +4,10 @@ use rusqlite::{Connection, DatabaseName};
 
 use crate::StoreError;
 
-pub(crate) const MIGRATIONS: &[&str] = &[include_str!("../migrations/0001_init.sql")];
+pub(crate) const MIGRATIONS: &[&str] = &[
+    include_str!("../migrations/0001_init.sql"),
+    include_str!("../migrations/0002_sync.sql"),
+];
 
 /// Local SQLite database. Holds only encrypted envelopes plus sync bookkeeping.
 pub struct Store {
@@ -111,7 +114,7 @@ mod tests {
                 .unwrap();
         }
         let s = Store::open(&path).unwrap();
-        assert_eq!(s.schema_version().unwrap(), 1);
+        assert_eq!(s.schema_version().unwrap(), MIGRATIONS.len() as u32);
         let n: i64 = s
             .conn
             .query_row("SELECT COUNT(*) FROM meta", [], |r| r.get(0))
diff --git a/crates/core-store/src/sync.rs b/crates/core-store/src/sync.rs
new file mode 100644
index 0000000..66c710d
--- /dev/null
+++ b/crates/core-store/src/sync.rs
@@ -0,0 +1,633 @@
+//! Sync bookkeeping: outbox generations, pushes, conflicts and the inbox of
+//! remote records waiting for the vault key (spec 2026-11-01 §3).
+
+use rusqlite::{params, OptionalExtension, Transaction};
+use uuid::Uuid;
+
+use crate::records::{to_record, RECORD_COLUMNS};
+use crate::{RecordRow, Store, StoreError};
+
+/// After this many conflicts in a row, a record is flagged and held back.
+pub const MAX_CONFLICTS: u32 = 5;
+
+/// `meta` keys holding sync state. The FFI's sync engine owns their meaning;
+/// they live here so a restore can reset them (see [`Store::reset_after_restore`]).
+pub mod keys {
+    pub const PHASE: &str = "sync_phase";
+    pub const ACCOUNT: &str = "sync_account";
+    pub const ENGINE_STATE: &str = "sync_engine_state";
+    pub const REMOTE_HEADER: &str = "sync_remote_header";
+    pub const REMOTE_HEADER_VERSION: &str = "sync_remote_header_version";
+    pub const HEADER_VERSION: &str = "sync_header_version";
+    pub const HEADER_DIRTY: &str = "sync_header_dirty";
+    pub const NOTICE: &str = "sync_notice";
+    /// Set by a restore: every record gets fresh clocks on the next unlock,
+    /// and nothing uploads before that.
+    pub const RESTAMP_PENDING: &str = "sync_restamp_pending";
+    /// The phase value for "off".
+    pub const PHASE_OFF: &[u8] = b"off";
+    pub const PHASE_AWAITING: &[u8] = b"awaiting_first_fetch";
+}
+
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub struct OutboxEntry {
+    pub generation: u64,
+    pub conflicts: u32,
+    pub flagged: bool,
+}
+
+/// A remote record waiting to be merged, still encrypted.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct InboxRow {
+    pub id: Uuid,
+    pub rtype: String,
+    pub schema: u32,
+    pub envelope: Vec<u8>,
+    pub version: Vec<u8>,
+}
+
+/// This device's id in clock readings (4 bytes, little-endian).
+pub(crate) const META_DEVICE_ID: &str = "device_id";
+
+/// Picks and stores a new random device id (also after a restore).
+pub(crate) fn new_device_id(store: &mut Store) -> Result<u32, StoreError> {
+    let bytes = *Uuid::new_v4().as_bytes();
+    let device = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
+    store.meta_set(META_DEVICE_ID, &device.to_le_bytes())?;
+    Ok(device)
+}
+
+/// Queues `id` with the next generation (a counter that never repeats).
+pub(crate) fn enqueue(tx: &Transaction<'_>, id: Uuid, now_ms: i64) -> Result<u64, StoreError> {
+    let generation: u64 = tx.query_row(
+        "INSERT INTO meta (key, value) VALUES ('outbox_seq', 1)
+         ON CONFLICT(key) DO UPDATE SET value = value + 1
+         RETURNING value",
+        [],
+        |r| r.get(0),
+    )?;
+    tx.execute(
+        "INSERT INTO outbox (id, queued_at, generation) VALUES (?1, ?2, ?3)
+         ON CONFLICT(id) DO UPDATE SET generation = excluded.generation",
+        params![id, now_ms, generation],
+    )?;
+    Ok(generation)
+}
+
+impl Store {
+    /// Writes a record that came from (or now matches) the server. Never queues it.
+    pub fn put_remote(&mut self, row: &RecordRow) -> Result<(), StoreError> {
+        self.conn.execute(
+            &format!(
+                "INSERT OR REPLACE INTO records ({RECORD_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
+            ),
+            params![
+                row.id,
+                row.rtype,
+                row.schema,
+                row.envelope,
+                row.deleted,
+                row.version
+            ],
+        )?;
+        Ok(())
+    }
+
+    pub fn set_version(&mut self, id: Uuid, version: Option<&[u8]>) -> Result<(), StoreError> {
+        self.conn.execute(
+            "UPDATE records SET version = ?2 WHERE id = ?1",
+            params![id, version],
+        )?;
+        Ok(())
+    }
+
+    pub fn outbox_entry(&self, id: Uuid) -> Result<Option<OutboxEntry>, StoreError> {
+        Ok(self
+            .conn
+            .query_row(
+                "SELECT generation, conflicts, flagged FROM outbox WHERE id = ?1",
+                [id],
+                |r| {
+                    Ok(OutboxEntry {
+                        generation: r.get(0)?,
+                        conflicts: r.get(1)?,
+                        flagged: r.get(2)?,
+                    })
+                },
+            )
+            .optional()?)
+    }
+
+    /// The server accepted `sent_generation`. Stores the new version and
+    /// clears the outbox entry unless the record was edited again meanwhile.
+    /// A pushed tombstone is removed. Returns true if it is still dirty.
+    pub fn push_succeeded(
+        &mut self,
+        id: Uuid,
+        version: &[u8],
+        sent_generation: u64,
+    ) -> Result<bool, StoreError> {
+        let tx = self.conn.transaction()?;
+        tx.execute(
+            "UPDATE records SET version = ?2 WHERE id = ?1",
+            params![id, version],
+        )?;
+        let still_dirty = clear_if_current(&tx, id, sent_generation)?;
+        tx.commit()?;
+        Ok(still_dirty)
+    }
+
+    /// The server deleted the record as asked: removes the tombstone and its
+    /// outbox entry. Returns true if the record was written again meanwhile
+    /// (no longer a tombstone), so it is still dirty.
+    pub fn delete_succeeded(&mut self, id: Uuid) -> Result<bool, StoreError> {
+        let tx = self.conn.transaction()?;
+        let deleted: Option<bool> = tx
+            .query_row("SELECT deleted FROM records WHERE id = ?1", [id], |r| {
+                r.get(0)
+            })
+            .optional()?;
+        let still_dirty = if deleted == Some(false) {
+            tx.query_row("SELECT 1 FROM outbox WHERE id = ?1", [id], |_| Ok(()))
+                .optional()?
+                .is_some()
+        } else {
+            tx.execute("DELETE FROM records WHERE id = ?1", [id])?;
+            tx.execute("DELETE FROM outbox WHERE id = ?1", [id])?;
+            false
+        };
+        tx.commit()?;
+        Ok(still_dirty)
+    }
+
+    /// Drops the outbox entry if it still has `generation` (the merge equals
+    /// the server copy, so there is nothing to send). Returns true if dropped.
+    pub fn drop_outbox(&mut self, id: Uuid, generation: u64) -> Result<bool, StoreError> {
+        Ok(self.conn.execute(
+            "DELETE FROM outbox WHERE id = ?1 AND generation = ?2",
+            params![id, generation],
+        )? > 0)
+    }
+
+    /// Counts a conflict; past [`MAX_CONFLICTS`] the record is flagged.
+    /// Returns true if it is flagged now.
+    pub fn note_conflict(&mut self, id: Uuid) -> Result<bool, StoreError> {
+        let flagged: Option<bool> = self
+            .conn
+            .query_row(
+                "UPDATE outbox SET conflicts = conflicts + 1,
+                     flagged = (conflicts + 1 > ?2)
+                 WHERE id = ?1 RETURNING flagged",
+                params![id, MAX_CONFLICTS],
+                |r| r.get(0),
+            )
+            .optional()?;
+        Ok(flagged.unwrap_or(false))
+    }
+
+    pub fn flagged(&self) -> Result<Vec<Uuid>, StoreError> {
+        let mut stmt = self
+            .conn
+            .prepare("SELECT id FROM outbox WHERE flagged = 1 ORDER BY id")?;
+        let ids = stmt
+            .query_map([], |r| r.get(0))?
+            .collect::<rusqlite::Result<Vec<Uuid>>>()?;
+        Ok(ids)
+    }
+
+    /// Lets a flagged record try again from zero conflicts.
+    pub fn unflag(&mut self, id: Uuid) -> Result<(), StoreError> {
+        self.conn.execute(
+            "UPDATE outbox SET flagged = 0, conflicts = 0 WHERE id = ?1",
+            [id],
+        )?;
+        Ok(())
+    }
+
+    pub fn outbox_count(&self) -> Result<u32, StoreError> {
+        Ok(self
+            .conn
+            .query_row("SELECT COUNT(*) FROM outbox", [], |r| r.get(0))?)
+    }
+
+    /// The record was deleted on the server: forget it here too.
+    pub fn remove_record(&mut self, id: Uuid) -> Result<(), StoreError> {
+        let tx = self.conn.transaction()?;
+        tx.execute("DELETE FROM records WHERE id = ?1", [id])?;
+        tx.execute("DELETE FROM outbox WHERE id = ?1", [id])?;
+        tx.execute("DELETE FROM inbox WHERE id = ?1", [id])?;
+        tx.commit()?;
+        Ok(())
+    }
+
+    /// Every record id, live or tombstoned.
+    pub fn record_ids(&self) -> Result<Vec<Uuid>, StoreError> {
+        let mut stmt = self.conn.prepare("SELECT id FROM records ORDER BY id")?;
+        let ids = stmt
+            .query_map([], |r| r.get(0))?
+            .collect::<rusqlite::Result<Vec<Uuid>>>()?;
+        Ok(ids)
+    }
+
+    /// Every record, for re-encrypting or re-stamping the whole vault.
+    pub fn all_records(&self) -> Result<Vec<RecordRow>, StoreError> {
+        let mut stmt = self
+            .conn
+            .prepare(&format!("SELECT {RECORD_COLUMNS} FROM records ORDER BY id"))?;
+        let rows = stmt
+            .query_map([], to_record)?
+            .collect::<rusqlite::Result<Vec<_>>>()?;
+        Ok(rows)
+    }
+
+    /// Queues every record (a first upload, or a new account or zone).
+    pub fn mark_all_dirty(&mut self, now_ms: i64) -> Result<(), StoreError> {
+        let tx = self.conn.transaction()?;
+        let ids: Vec<Uuid> = {
+            let mut stmt = tx.prepare("SELECT id FROM records ORDER BY id")?;
+            let ids = stmt
+                .query_map([], |r| r.get(0))?
+                .collect::<rusqlite::Result<Vec<Uuid>>>()?;
+            ids
+        };
+        for id in ids {
+            enqueue(&tx, id, now_ms)?;
+        }
+        tx.execute("UPDATE outbox SET conflicts = 0, flagged = 0", [])?;
+        tx.commit()?;
+        Ok(())
+    }
+
+    /// Forgets every server version, so the next push creates records afresh.
+    pub fn clear_versions(&mut self) -> Result<(), StoreError> {
+        self.conn.execute("UPDATE records SET version = NULL", [])?;
+        Ok(())
+    }
+
+    /// Removes every record, the outbox and the quarantine (switching this
+    /// device to another vault; a snapshot is taken first by the caller).
+    pub fn clear_vault_data(&mut self) -> Result<(), StoreError> {
+        self.conn
+            .execute_batch("DELETE FROM records; DELETE FROM outbox; DELETE FROM quarantine;")?;
+        Ok(())
+    }
+
+    /// Adds or replaces a waiting remote record; later arrivals sort last.
+    pub fn inbox_put(&mut self, row: &InboxRow) -> Result<(), StoreError> {
+        self.conn.execute(
+            "INSERT OR REPLACE INTO inbox (id, rtype, schema, envelope, version, seq)
+             VALUES (?1, ?2, ?3, ?4, ?5, (SELECT COALESCE(MAX(seq), 0) + 1 FROM inbox))",
+            params![row.id, row.rtype, row.schema, row.envelope, row.version],
+        )?;
+        Ok(())
+    }
+
+    /// Waiting remote records in arrival order.
+    pub fn inbox(&self) -> Result<Vec<InboxRow>, StoreError> {
+        let mut stmt = self
+            .conn
+            .prepare("SELECT id, rtype, schema, envelope, version FROM inbox ORDER BY seq")?;
+        let rows = stmt
+            .query_map([], |r| {
+                Ok(InboxRow {
+                    id: r.get(0)?,
+                    rtype: r.get(1)?,
+                    schema: r.get(2)?,
+                    envelope: r.get(3)?,
+                    version: r.get(4)?,
+                })
+            })?
+            .collect::<rusqlite::Result<Vec<_>>>()?;
+        Ok(rows)
+    }
+
+    pub fn in_inbox(&self, id: Uuid) -> Result<bool, StoreError> {
+        Ok(self
+            .conn
+            .query_row("SELECT 1 FROM inbox WHERE id = ?1", [id], |_| Ok(()))
+            .optional()?
+            .is_some())
+    }
+
+    pub fn inbox_remove(&mut self, id: Uuid) -> Result<(), StoreError> {
+        self.conn.execute("DELETE FROM inbox WHERE id = ?1", [id])?;
+        Ok(())
+    }
+
+    pub fn clear_inbox(&mut self) -> Result<(), StoreError> {
+        self.conn.execute("DELETE FROM inbox", [])?;
+        Ok(())
+    }
+
+    /// Run after a database was restored from a backup (spec 2026-11-01 §7):
+    /// a new device id, no server versions, engine state or waiting
+    /// records, and a re-stamp of every record on the next unlock. If sync
+    /// was on, it starts again with a first fetch.
+    pub fn reset_after_restore(&mut self, now_ms: i64) -> Result<(), StoreError> {
+        new_device_id(self)?;
+        self.clear_versions()?;
+        self.clear_inbox()?;
+        for key in [
+            keys::ENGINE_STATE,
+            keys::REMOTE_HEADER,
+            keys::REMOTE_HEADER_VERSION,
+            keys::HEADER_VERSION,
+        ] {
+            self.meta_remove(key)?;
+        }
+        self.meta_set(keys::RESTAMP_PENDING, b"1")?;
+        let phase = self.meta_get(keys::PHASE)?;
+        if phase.is_some_and(|p| p != keys::PHASE_OFF) {
+            self.meta_set(keys::PHASE, keys::PHASE_AWAITING)?;
+            self.meta_set(keys::HEADER_DIRTY, b"1")?;
+        }
+        self.mark_all_dirty(now_ms)
+    }
+
+    /// Queues `id` again with a new generation.
+    pub fn requeue(&mut self, id: Uuid, now_ms: i64) -> Result<u64, StoreError> {
+        let tx = self.conn.transaction()?;
+        let generation = enqueue(&tx, id, now_ms)?;
+        tx.commit()?;
+        Ok(generation)
+    }
+
+    /// Keeps a remote record that couldn't be read, without touching the local one.
+    pub fn quarantine_remote(
+        &mut self,
+        row: &InboxRow,
+        reason: &str,
+        now_ms: i64,
+    ) -> Result<(), StoreError> {
+        self.conn.execute(
+            "INSERT INTO quarantine (id, rtype, schema, envelope, deleted, version, reason, at)
+             VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, ?7)",
+            params![
+                row.id,
+                row.rtype,
+                row.schema,
+                row.envelope,
+                row.version,
+                reason,
+                now_ms
+            ],
+        )?;
+        Ok(())
+    }
+
+    /// Replaces every record with `rows` and queues them all, in one
+    /// transaction (re-encrypting the vault). Clears the outbox and versions.
+    pub fn replace_all_records(
+        &mut self,
+        rows: &[RecordRow],
+        now_ms: i64,
+    ) -> Result<(), StoreError> {
+        let tx = self.conn.transaction()?;
+        tx.execute_batch("DELETE FROM records; DELETE FROM outbox;")?;
+        for row in rows {
+            tx.execute(
+                &format!("INSERT INTO records ({RECORD_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6)"),
+                params![
+                    row.id,
+                    row.rtype,
+                    row.schema,
+                    row.envelope,
+                    row.deleted,
+                    row.version
+                ],
+            )?;
+            enqueue(&tx, row.id, now_ms)?;
+        }
+        tx.commit()?;
+        Ok(())
+    }
+
+    pub fn meta_remove(&mut self, key: &str) -> Result<(), StoreError> {
+        self.conn
+            .execute("DELETE FROM meta WHERE key = ?1", [key])?;
+        Ok(())
+    }
+}
+
+fn clear_if_current(tx: &Transaction<'_>, id: Uuid, sent: u64) -> Result<bool, StoreError> {
+    tx.execute(
+        "DELETE FROM outbox WHERE id = ?1 AND generation = ?2",
+        params![id, sent],
+    )?;
+    let left: Option<u64> = tx
+        .query_row("SELECT generation FROM outbox WHERE id = ?1", [id], |r| {
+            r.get(0)
+        })
+        .optional()?;
+    Ok(left.is_some())
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    fn row(payload: &[u8]) -> RecordRow {
+        RecordRow {
+            id: Uuid::new_v4(),
+            rtype: "node".into(),
+            schema: 2,
+            envelope: payload.to_vec(),
+            deleted: false,
+            version: None,
+        }
+    }
+
+    fn generation(s: &Store, id: Uuid) -> u64 {
+        s.outbox_entry(id).unwrap().unwrap().generation
+    }
+
+    #[test]
+    fn every_local_edit_takes_a_new_generation() {
+        let mut s = Store::open_in_memory().unwrap();
+        let a = row(b"a");
+        let b = row(b"b");
+        s.put_local(&a, 1).unwrap();
+        let g1 = generation(&s, a.id);
+        s.put_local(&b, 2).unwrap();
+        s.put_local(&a, 3).unwrap();
+        let g2 = generation(&s, a.id);
+        assert!(g2 > g1);
+        assert!(g2 > generation(&s, b.id));
+        assert_eq!(s.outbox(10).unwrap(), vec![a.id, b.id], "queue order kept");
+    }
+
+    #[test]
+    fn an_edit_during_a_push_stays_dirty() {
+        let mut s = Store::open_in_memory().unwrap();
+        let mut a = row(b"v1");
+        s.put_local(&a, 1).unwrap();
+        let sent = generation(&s, a.id);
+        a.envelope = b"v2".to_vec();
+        s.put_local(&a, 2).unwrap(); // edited while the push was in flight
+        assert!(s.push_succeeded(a.id, b"tag-1", sent).unwrap());
+        assert_eq!(s.outbox(10).unwrap(), vec![a.id]);
+        let stored = s.get(a.id).unwrap().unwrap();
+        assert_eq!(stored.version.as_deref(), Some(&b"tag-1"[..]));
+        let again = generation(&s, a.id);
+        assert!(!s.push_succeeded(a.id, b"tag-2", again).unwrap());
+        assert!(s.outbox(10).unwrap().is_empty());
+    }
+
+    #[test]
+    fn put_remote_never_queues_and_keeps_the_version() {
+        let mut s = Store::open_in_memory().unwrap();
+        let mut a = row(b"remote");
+        a.version = Some(b"tag".to_vec());
+        s.put_remote(&a).unwrap();
+        assert_eq!(s.get(a.id).unwrap(), Some(a));
+        assert!(s.outbox(10).unwrap().is_empty());
+    }
+
+    #[test]
+    fn a_pushed_tombstone_is_removed() {
+        let mut s = Store::open_in_memory().unwrap();
+        let mut a = row(b"");
+        a.deleted = true;
+        s.put_local(&a, 1).unwrap();
+        assert!(!s.delete_succeeded(a.id).unwrap());
+        assert!(s.outbox(10).unwrap().is_empty());
+        assert_eq!(s.get(a.id).unwrap(), None);
+    }
+
+    #[test]
+    fn conflicts_past_the_limit_flag_and_hold_the_record_back() {
+        let mut s = Store::open_in_memory().unwrap();
+        let a = row(b"a");
+        s.put_local(&a, 1).unwrap();
+        for _ in 0..MAX_CONFLICTS {
+            assert!(!s.note_conflict(a.id).unwrap());
+        }
+        assert!(s.note_conflict(a.id).unwrap());
+        assert!(s.outbox(10).unwrap().is_empty());
+        assert_eq!(s.flagged().unwrap(), vec![a.id]);
+        s.unflag(a.id).unwrap();
+        assert_eq!(s.outbox(10).unwrap(), vec![a.id]);
+        assert_eq!(s.outbox_entry(a.id).unwrap().unwrap().conflicts, 0);
+        assert!(!s.note_conflict(Uuid::new_v4()).unwrap(), "not queued");
+    }
+
+    #[test]
+    fn drop_outbox_only_drops_the_generation_it_names() {
+        let mut s = Store::open_in_memory().unwrap();
+        let a = row(b"a");
+        s.put_local(&a, 1).unwrap();
+        let g = generation(&s, a.id);
+        assert!(!s.drop_outbox(a.id, g + 1).unwrap());
+        assert!(s.drop_outbox(a.id, g).unwrap());
+        assert!(s.outbox(10).unwrap().is_empty());
+    }
+
+    #[test]
+    fn inbox_keeps_the_latest_copy_in_arrival_order() {
+        let mut s = Store::open_in_memory().unwrap();
+        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
+        let entry = |id, env: &[u8]| InboxRow {
+            id,
+            rtype: "node".into(),
+            schema: 2,
+            envelope: env.to_vec(),
+            version: b"v".to_vec(),
+        };
+        s.inbox_put(&entry(a, b"a1")).unwrap();
+        s.inbox_put(&entry(b, b"b1")).unwrap();
+        s.inbox_put(&entry(a, b"a2")).unwrap();
+        let rows = s.inbox().unwrap();
+        assert_eq!(rows.len(), 2);
+        assert_eq!((rows[0].id, rows[1].id), (b, a));
+        assert_eq!(rows[1].envelope, b"a2");
+        assert!(s.in_inbox(a).unwrap());
+        s.inbox_remove(a).unwrap();
+        assert!(!s.in_inbox(a).unwrap());
+        s.clear_inbox().unwrap();
+        assert!(s.inbox().unwrap().is_empty());
+    }
+
+    #[test]
+    fn mark_all_dirty_and_clear_versions() {
+        let mut s = Store::open_in_memory().unwrap();
+        let mut a = row(b"a");
+        a.version = Some(b"t".to_vec());
+        s.put_remote(&a).unwrap();
+        s.mark_all_dirty(5).unwrap();
+        assert_eq!(s.outbox(10).unwrap(), vec![a.id]);
+        s.clear_versions().unwrap();
+        assert_eq!(s.get(a.id).unwrap().unwrap().version, None);
+        s.remove_record(a.id).unwrap();
+        assert_eq!(s.get(a.id).unwrap(), None);
+        assert!(s.outbox(10).unwrap().is_empty());
+    }
+
+    #[test]
+    fn a_restore_forgets_sync_state_and_asks_for_a_restamp() {
+        let mut s = Store::open_in_memory().unwrap();
+        let mut a = row(b"a");
+        a.version = Some(b"t".to_vec());
+        s.put_remote(&a).unwrap();
+        s.meta_set(keys::PHASE, b"active").unwrap();
+        s.meta_set(keys::ENGINE_STATE, b"state").unwrap();
+        s.meta_set("device_id", &7u32.to_le_bytes()).unwrap();
+        s.inbox_put(&InboxRow {
+            id: Uuid::new_v4(),
+            rtype: "node".into(),
+            schema: 2,
+            envelope: vec![1],
+            version: vec![2],
+        })
+        .unwrap();
+        s.reset_after_restore(9).unwrap();
+        assert_eq!(s.get(a.id).unwrap().unwrap().version, None);
+        assert_eq!(s.outbox(10).unwrap(), vec![a.id]);
+        assert!(s.inbox().unwrap().is_empty());
+        assert_eq!(s.meta_get(keys::ENGINE_STATE).unwrap(), None);
+        assert_eq!(
+            s.meta_get(keys::PHASE).unwrap().as_deref(),
+            Some(keys::PHASE_AWAITING)
+        );
+        assert!(s.meta_get(keys::RESTAMP_PENDING).unwrap().is_some());
+        assert_ne!(
+            s.meta_get("device_id").unwrap(),
+            Some(7u32.to_le_bytes().to_vec())
+        );
+    }
+
+    #[test]
+    fn a_restore_leaves_sync_off_when_it_was_off() {
+        let mut s = Store::open_in_memory().unwrap();
+        s.reset_after_restore(1).unwrap();
+        assert_eq!(s.meta_get(keys::PHASE).unwrap(), None);
+        assert_eq!(s.meta_get(keys::HEADER_DIRTY).unwrap(), None);
+    }
+
+    #[test]
+    fn migration_two_keeps_v1_data() {
+        let dir = tempfile::tempdir().unwrap();
+        let path = dir.path().join("halo.sqlite");
+        {
+            let conn = rusqlite::Connection::open(&path).unwrap();
+            conn.execute_batch(crate::store::MIGRATIONS[0]).unwrap();
+            conn.pragma_update(None, "user_version", 1).unwrap();
+            conn.execute(
+                "INSERT INTO records (id, rtype, schema, envelope, deleted, remote_version)
+                 VALUES (?1, 'node', 1, x'01', 0, 'old-tag')",
+                [Uuid::nil()],
+            )
+            .unwrap();
+            conn.execute(
+                "INSERT INTO outbox (id, queued_at) VALUES (?1, 7)",
+                [Uuid::nil()],
+            )
+            .unwrap();
+        }
+        let s = Store::open(&path).unwrap();
+        let r = s.get(Uuid::nil()).unwrap().unwrap();
+        assert_eq!(r.envelope, vec![1]);
+        assert_eq!(r.version.as_deref(), Some(&b"old-tag"[..]));
+        assert_eq!(s.outbox(10).unwrap(), vec![Uuid::nil()]);
+        assert_eq!(s.outbox_entry(Uuid::nil()).unwrap().unwrap().generation, 0);
+    }
+}
```

- [ ] **Step 2: Run the new tests.**

Run: `cargo test -p halo-core-store sync::`
Expected: all `sync::tests` pass, including `an_edit_during_a_push_stays_dirty` and `migration_two_keeps_v1_data`.

- [ ] **Step 3: Run the gate, then commit.**

```bash
git add -A
git commit -m "feat(store): sync bookkeeping: versions as bytes, outbox generations, inbox, conflicts"
```

### Task 3: Schema-2 payloads with per-field clocks

**Files:**
- Modify: `crates/core-model/src/lib.rs` (`SCHEMA_VERSION = 2`), `crates/core-store/Cargo.toml` (depends on `halo-core-sync`), `crates/core-store/src/repository.rs`, `crates/core-store/src/lib.rs`

**Interfaces:**
- Consumes: Task 1's `stamp`, `Clock`, `Hlc`, `Payload` and rules; Task 2's `new_device_id` and `META_DEVICE_ID`.
- Produces:
  - `rules_for(rtype: &str) -> &'static Rules`.
  - `Repository` methods:
    - `key_id()`;
    - `key() -> &VaultKey`;
    - `tick(now_ms) -> Result<Hlc>`, persisted as `meta.hlc_last`;
    - `observe(&Payload)`;
    - `seal_payload(id, rtype, &Payload) -> RecordRow`;
    - `payload(&RecordRow) -> Payload`, which reads schema-1 rows as clockless payloads.
  - `pub(crate) quarantine_reason`, for Task 4.

`Repository::put` now does the following:
1. Decrypts the stored copy (if readable).
2. Ticks the clock once.
3. Stamps every changed unit.
4. Writes and queues the record only if something changed.

- [ ] **Step 1: Apply the diff.**

```diff
diff --git a/Cargo.lock b/Cargo.lock
index dfb003b..34d6339 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1477,6 +1477,7 @@ version = "0.1.0"
 dependencies = [
  "data-encoding",
  "halo-core-model",
+ "halo-core-sync",
  "halo-core-vault",
  "rusqlite",
  "serde",
diff --git a/crates/core-model/src/lib.rs b/crates/core-model/src/lib.rs
index 2206323..6af09b5 100644
--- a/crates/core-model/src/lib.rs
+++ b/crates/core-model/src/lib.rs
@@ -10,8 +10,9 @@ pub mod sort_key;
 pub mod tree;
 pub mod trust;
 
-/// Version of the serialized record payloads produced by this crate.
-pub const SCHEMA_VERSION: u32 = 1;
+/// Version of the record payloads this build writes. 1: the bare record JSON.
+/// 2: `{"r": record, "c": clocks}` (iCloud sync). Both are read.
+pub const SCHEMA_VERSION: u32 = 2;
 
 pub use credential::{Credential, CredentialSecret};
 pub use inherit::{CredRef, Inheritable, Origin, Resolved};
diff --git a/crates/core-store/Cargo.toml b/crates/core-store/Cargo.toml
index bf730d9..57a17f6 100644
--- a/crates/core-store/Cargo.toml
+++ b/crates/core-store/Cargo.toml
@@ -8,6 +8,7 @@ publish.workspace = true
 [dependencies]
 halo-core-model.workspace = true
 halo-core-vault.workspace = true
+halo-core-sync.workspace = true
 serde.workspace = true
 serde_json.workspace = true
 uuid.workspace = true
diff --git a/crates/core-store/src/lib.rs b/crates/core-store/src/lib.rs
index b762bd5..8b64e1c 100644
--- a/crates/core-store/src/lib.rs
+++ b/crates/core-store/src/lib.rs
@@ -10,8 +10,8 @@ mod sync;
 pub use error::StoreError;
 pub use records::{QuarantinedRow, RecordRow};
 pub use repository::{
-    LoadedCredentials, LoadedTree, RepoError, Repository, RTYPE_CREDENTIAL, RTYPE_INSECURE_ACK,
-    RTYPE_KNOWN_HOST, RTYPE_NODE, RTYPE_PINNED_CERT,
+    rules_for, LoadedCredentials, LoadedTree, RepoError, Repository, RTYPE_CREDENTIAL,
+    RTYPE_INSECURE_ACK, RTYPE_KNOWN_HOST, RTYPE_NODE, RTYPE_PINNED_CERT,
 };
 pub use snapshot::{list_snapshots, prune_snapshots, restore_snapshot, SNAPSHOT_PREFIX};
 pub use store::Store;
diff --git a/crates/core-store/src/repository.rs b/crates/core-store/src/repository.rs
index a36d69d..285cb65 100644
--- a/crates/core-store/src/repository.rs
+++ b/crates/core-store/src/repository.rs
@@ -2,12 +2,16 @@ use halo_core_model::{
     Credential, InsecureAck, InsecureKind, KnownHost, Node, PinnedCert, Protocol, Tree,
     SCHEMA_VERSION,
 };
+use halo_core_sync::{
+    stamp, Clock, Hlc, Payload, Rules, CREDENTIAL_RULES, NODE_RULES, TRUST_RULES,
+};
 use halo_core_vault::{open, seal, Envelope, RecordAad, VaultError, VaultKey};
 use serde::de::DeserializeOwned;
 use serde::Serialize;
 use uuid::Uuid;
 use zeroize::Zeroizing;
 
+use crate::sync::{new_device_id, META_DEVICE_ID};
 use crate::{RecordRow, Store, StoreError};
 
 pub const RTYPE_NODE: &str = "node";
@@ -16,6 +20,30 @@ pub const RTYPE_KNOWN_HOST: &str = "known_host";
 pub const RTYPE_INSECURE_ACK: &str = "insecure_ack";
 pub const RTYPE_PINNED_CERT: &str = "pinned_cert";
 
+const META_HLC_LAST: &str = "hlc_last";
+
+/// How a record type splits into merge units.
+pub fn rules_for(rtype: &str) -> &'static Rules {
+    match rtype {
+        RTYPE_NODE => &NODE_RULES,
+        RTYPE_CREDENTIAL => &CREDENTIAL_RULES,
+        _ => &TRUST_RULES,
+    }
+}
+
+/// This device's clock, from `meta` (a random device id on first use).
+fn load_clock(store: &mut Store) -> Result<Clock, StoreError> {
+    let device = match store.meta_get(META_DEVICE_ID)? {
+        Some(bytes) if bytes.len() == 4 => u32::from_le_bytes(bytes.try_into().expect("4 bytes")),
+        _ => new_device_id(store)?,
+    };
+    let last = store
+        .meta_get(META_HLC_LAST)?
+        .and_then(|b| serde_json::from_slice::<Hlc>(&b).ok())
+        .unwrap_or_default();
+    Ok(Clock::new(device, last))
+}
+
 #[derive(Debug, thiserror::Error)]
 pub enum RepoError {
     #[error(transparent)]
@@ -55,7 +83,7 @@ struct LoadCounts {
 }
 
 /// Quarantine reason that never embeds decrypted data.
-fn quarantine_reason(e: &RepoError) -> String {
+pub(crate) fn quarantine_reason(e: &RepoError) -> String {
     match e {
         RepoError::Vault(v) => format!("decrypt: {v}"),
         RepoError::Json(j) => format!(
@@ -76,27 +104,62 @@ pub struct Repository {
     key_id: u32,
     /// True when the key was proven against the vault header (`VaultHeader::verify_key`).
     key_verified: bool,
+    clock: Clock,
 }
 
 impl Repository {
     /// The key was verified against the vault header, so every decrypt failure is corruption.
     pub fn new_verified(store: Store, key: VaultKey, key_id: u32) -> Self {
-        Self {
-            store,
-            key,
-            key_id,
-            key_verified: true,
-        }
+        Self::new(store, key, key_id, true)
     }
 
     /// The key is unproven; a load where nothing decrypts is treated as a wrong key.
     pub fn new_unverified(store: Store, key: VaultKey, key_id: u32) -> Self {
+        Self::new(store, key, key_id, false)
+    }
+
+    fn new(mut store: Store, key: VaultKey, key_id: u32, key_verified: bool) -> Self {
+        // A clock that can't be read or saved starts from zero with a fresh
+        // device id: still correct, only less likely to win ties.
+        let clock = load_clock(&mut store)
+            .unwrap_or_else(|_| Clock::new(Uuid::new_v4().as_u128() as u32, Hlc::default()));
         Self {
             store,
             key,
             key_id,
-            key_verified: false,
+            key_verified,
+            clock,
+        }
+    }
+
+    pub fn key_id(&self) -> u32 {
+        self.key_id
+    }
+
+    /// The vault key, to verify a header that arrived from another device.
+    pub fn key(&self) -> &VaultKey {
+        &self.key
+    }
+
+    /// A clock reading for a local edit, persisted so it never repeats.
+    pub fn tick(&mut self, now_ms: i64) -> Result<Hlc, RepoError> {
+        let at = self.clock.tick(now_ms);
+        self.store
+            .meta_set(META_HLC_LAST, &serde_json::to_vec(&at)?)?;
+        Ok(at)
+    }
+
+    /// Moves this device's clock past readings seen in merged records.
+    pub fn observe(&mut self, payload: &Payload) -> Result<(), RepoError> {
+        let before = self.clock.last();
+        for h in payload.c.values() {
+            self.clock.observe(*h);
         }
+        if self.clock.last() != before {
+            self.store
+                .meta_set(META_HLC_LAST, &serde_json::to_vec(&self.clock.last())?)?;
+        }
+        Ok(())
     }
 
     /// Gives the store back, dropping (and zeroizing) the key.
@@ -341,6 +404,9 @@ impl Repository {
         Ok((items, counts))
     }
 
+    /// Saves a local edit: stamps every unit that changed since the stored
+    /// copy with one new clock reading, seals it and queues it. Saving an
+    /// unchanged record writes nothing.
     fn put<T: Serialize>(
         &mut self,
         id: Uuid,
@@ -348,26 +414,48 @@ impl Repository {
         value: &T,
         now_ms: i64,
     ) -> Result<(), RepoError> {
-        let plaintext = Zeroizing::new(serde_json::to_vec(value)?);
+        let old = match self.store.get(id)? {
+            Some(row) if !row.deleted && row.schema <= SCHEMA_VERSION => self.payload(&row).ok(),
+            _ => None,
+        };
+        let r = serde_json::to_value(value)?;
+        let mut c = old.as_ref().map(|p| p.c.clone()).unwrap_or_default();
+        let at = self.tick(now_ms)?;
+        let changed = stamp(rules_for(rtype), old.as_ref().map(|p| &p.r), &r, &mut c, at);
+        if !changed && old.is_some() {
+            return Ok(());
+        }
+        let row = self.seal_payload(id, rtype, &Payload { r, c })?;
+        self.store.put_local(&row, now_ms)?;
+        Ok(())
+    }
+
+    /// Seals a payload as a schema-2 row (no version; the store keeps the old one).
+    pub fn seal_payload(
+        &self,
+        id: Uuid,
+        rtype: &str,
+        payload: &Payload,
+    ) -> Result<RecordRow, RepoError> {
+        let plaintext = Zeroizing::new(serde_json::to_vec(payload)?);
         let aad = RecordAad {
             record_id: id,
             record_type: rtype,
             schema_version: SCHEMA_VERSION,
         };
         let envelope = seal(&self.key, self.key_id, &aad, &plaintext)?;
-        let row = RecordRow {
+        Ok(RecordRow {
             id,
             rtype: rtype.to_owned(),
             schema: SCHEMA_VERSION,
             envelope: envelope.to_bytes(),
             deleted: false,
             version: None,
-        };
-        self.store.put_local(&row, now_ms)?;
-        Ok(())
+        })
     }
 
-    fn decrypt<T: DeserializeOwned>(&self, row: &RecordRow) -> Result<T, RepoError> {
+    /// Opens a row into its record and clocks. Schema-1 rows have no clocks.
+    pub fn payload(&self, row: &RecordRow) -> Result<Payload, RepoError> {
         let envelope = Envelope::from_bytes(&row.envelope)?;
         let aad = RecordAad {
             record_id: row.id,
@@ -375,7 +463,19 @@ impl Repository {
             schema_version: row.schema,
         };
         let plaintext = open(&self.key, self.key_id, &aad, &envelope)?;
-        Ok(serde_json::from_slice(&plaintext)?)
+        if row.schema < 2 {
+            Ok(Payload {
+                r: serde_json::from_slice(&plaintext)?,
+                c: Default::default(),
+            })
+        } else {
+            Ok(serde_json::from_slice(&plaintext)?)
+        }
+    }
+
+    fn decrypt<T: DeserializeOwned>(&self, row: &RecordRow) -> Result<T, RepoError> {
+        let payload = self.payload(row)?;
+        Ok(T::deserialize(&payload.r)?)
     }
 }
 #[cfg(test)]
@@ -421,6 +521,106 @@ mod tests {
         assert_eq!(row.schema, SCHEMA_VERSION);
     }
 
+    #[test]
+    fn saves_stamp_only_what_changed_and_moves_count() {
+        let mut r = repo();
+        let (_, mut host) = sample_tree();
+        r.save_node(&host, 1_000).unwrap();
+        let first = r
+            .payload(&r.store().get(host.id).unwrap().unwrap())
+            .unwrap();
+        host.parent_id = None;
+        host.sort_key = "k".into();
+        r.save_node(&host, 2_000).unwrap();
+        let second = r
+            .payload(&r.store().get(host.id).unwrap().unwrap())
+            .unwrap();
+        assert_eq!(second.c["/name"], first.c["/name"]);
+        assert!(second.c["/parent_id"] > first.c["/parent_id"]);
+        assert_eq!(second.c["/parent_id"].wall_ms, 2_000);
+        assert_eq!(second.c["/sort_key"], second.c["/parent_id"]);
+    }
+
+    #[test]
+    fn saving_an_unchanged_record_queues_nothing() {
+        let mut r = repo();
+        let (folder, _) = sample_tree();
+        r.save_node(&folder, 1).unwrap();
+        let g = r
+            .store()
+            .outbox_entry(folder.id)
+            .unwrap()
+            .unwrap()
+            .generation;
+        r.save_node(&folder, 2).unwrap();
+        assert_eq!(
+            r.store()
+                .outbox_entry(folder.id)
+                .unwrap()
+                .unwrap()
+                .generation,
+            g
+        );
+    }
+
+    #[test]
+    fn schema_one_rows_still_load() {
+        let key = VaultKey::from_bytes([3; 32]);
+        let mut r = Repository::new_verified(Store::open_in_memory().unwrap(), key.clone(), 1);
+        let (folder, _) = sample_tree();
+        let aad = RecordAad {
+            record_id: folder.id,
+            record_type: RTYPE_NODE,
+            schema_version: 1,
+        };
+        let row = RecordRow {
+            id: folder.id,
+            rtype: RTYPE_NODE.to_owned(),
+            schema: 1,
+            envelope: seal(&key, 1, &aad, &serde_json::to_vec(&folder).unwrap())
+                .unwrap()
+                .to_bytes(),
+            deleted: false,
+            version: None,
+        };
+        r.store_mut().put_remote(&row).unwrap();
+        assert_eq!(r.load_tree(1).unwrap().tree.get(folder.id), Some(&folder));
+        let mut renamed = folder.clone();
+        renamed.name = "Renamed".into();
+        r.save_node(&renamed, 5).unwrap();
+        let stored = r.store().get(folder.id).unwrap().unwrap();
+        assert_eq!(stored.schema, SCHEMA_VERSION);
+        let p = r.payload(&stored).unwrap();
+        assert!(p.c.contains_key("/name"));
+        assert!(
+            !p.c.contains_key("/notes"),
+            "unchanged fields keep no clock"
+        );
+    }
+
+    #[test]
+    fn the_clock_survives_reopening_the_store() {
+        let dir = tempfile::tempdir().unwrap();
+        let path = dir.path().join("halo.sqlite");
+        let key = VaultKey::from_bytes([4; 32]);
+        let (folder, _) = sample_tree();
+        let (device, last) = {
+            let mut r = Repository::new_verified(Store::open(&path).unwrap(), key.clone(), 1);
+            r.save_node(&folder, 9_000).unwrap();
+            let p = r
+                .payload(&r.store().get(folder.id).unwrap().unwrap())
+                .unwrap();
+            (p.c["/name"].device, p.c["/name"])
+        };
+        let mut r = Repository::new_verified(Store::open(&path).unwrap(), key, 1);
+        let next = r.tick(1).unwrap();
+        assert_eq!(next.device, device);
+        assert!(
+            next > last,
+            "a wall clock that went back still moves forward"
+        );
+    }
+
     #[test]
     fn saving_queues_for_sync() {
         let mut r = repo();
```

- [ ] **Step 2: Run the new tests.**

Run: `cargo test -p halo-core-store repository::`
Expected: all pass, including `saves_stamp_only_what_changed_and_moves_count`, `saving_an_unchanged_record_queues_nothing`, `schema_one_rows_still_load` and `the_clock_survives_reopening_the_store`.

- [ ] **Step 3: Run the gate, then commit.**

```bash
git add -A
git commit -m "feat(store): schema-2 payloads carry per-field clocks; saves stamp what changed"
```

### Task 4: Merging remote records and whole-vault steps

**Files:**
- Create: `crates/core-store/src/apply.rs`
- Modify: `crates/core-store/src/lib.rs`

**Interfaces:**
- Consumes: Tasks 1–3.
- Produces:
  - `Repository` methods:
    - `merge_remote(&InboxRow, now_ms) -> Merged` (`Unchanged | Changed | Requeued | Quarantined`);
    - `drain_inbox(now_ms) -> DrainReport { changed: Vec<Uuid>, queued: Vec<Uuid>, quarantined: usize, types: BTreeSet<String> }` (skips `vault_header` rows);
    - `break_cycles(now_ms) -> Vec<Uuid>`;
    - `dedupe_trust(now_ms) -> Vec<Uuid>`;
    - `purge_trash(now_ms) -> Vec<Uuid>`;
    - `reseal_all(target: Option<(&VaultKey, u32)>, now_ms) -> usize` (the number of records it couldn't read).
  - `TRASH_DAYS = 30`.

`merge_remote` handles, in order:
1. An echo (same version as the local copy).
2. A newer schema.
3. An unreadable remote copy, which is quarantined from the inbox while the local copy is kept.
4. No local copy.
5. A pending local delete, which wins and takes the server's version.
6. An unreadable local copy.
7. Otherwise, the merge. If it equals the server copy, the record is stored and its outbox entry dropped; if it doesn't, it is stored with the server's version and requeued.

- [ ] **Step 1: Apply the diff.**

```diff
diff --git a/crates/core-store/src/apply.rs b/crates/core-store/src/apply.rs
new file mode 100644
index 0000000..4c98fa9
--- /dev/null
+++ b/crates/core-store/src/apply.rs
@@ -0,0 +1,618 @@
+//! Merging remote records into the vault, and the whole-vault steps sync
+//! needs: breaking parent loops, collapsing duplicate trust records, the
+//! 30-day Trash purge, and re-stamping or re-encrypting every record
+//! (spec 2026-11-01 §2, §4, §5, §7).
+
+use std::collections::{BTreeMap, BTreeSet};
+
+use halo_core_model::{InsecureAck, KnownHost, PinnedCert, SCHEMA_VERSION};
+use halo_core_sync::{cycle_breaks, merge, stamp, Payload};
+use halo_core_vault::VaultKey;
+use serde::de::DeserializeOwned;
+use uuid::Uuid;
+
+use crate::repository::quarantine_reason;
+use crate::{
+    rules_for, InboxRow, RecordRow, RepoError, Repository, RTYPE_INSECURE_ACK, RTYPE_KNOWN_HOST,
+    RTYPE_NODE, RTYPE_PINNED_CERT,
+};
+
+/// Trashed nodes are deleted for good after this many days (spec §3).
+pub const TRASH_DAYS: i64 = 30;
+const DAY_MS: i64 = 24 * 60 * 60 * 1000;
+
+/// What merging one remote record did.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum Merged {
+    /// The local copy already matched; nothing changed here.
+    Unchanged,
+    /// The local copy changed and now equals the server's.
+    Changed,
+    /// The merge differs from the server's copy: stored, and queued to push.
+    Requeued,
+    /// The remote copy couldn't be read; it was quarantined, the local copy kept.
+    Quarantined,
+}
+
+#[derive(Debug, Default, Clone, PartialEq, Eq)]
+pub struct DrainReport {
+    /// Records whose local copy changed.
+    pub changed: Vec<Uuid>,
+    /// Records queued to push (merges that differ from the server, broken
+    /// loops, removed duplicates).
+    pub queued: Vec<Uuid>,
+    pub quarantined: usize,
+    /// Record types that changed, so callers know what to reload.
+    pub types: BTreeSet<String>,
+}
+
+impl Repository {
+    /// Merges one remote record with the local copy (spec §4 "Applying
+    /// remote records"). The remote version is kept in every case, so the
+    /// next push carries the server's change tag.
+    pub fn merge_remote(&mut self, remote: &InboxRow, now_ms: i64) -> Result<Merged, RepoError> {
+        let remote_row = RecordRow {
+            id: remote.id,
+            rtype: remote.rtype.clone(),
+            schema: remote.schema,
+            envelope: remote.envelope.clone(),
+            deleted: false,
+            version: Some(remote.version.clone()),
+        };
+        let local = self.store().get(remote.id)?;
+        let dirty = self.store().outbox_entry(remote.id)?;
+
+        if local
+            .as_ref()
+            .is_some_and(|l| l.version.as_deref() == Some(&remote.version[..]))
+        {
+            // The copy we already hold (often our own save coming back in a
+            // fetch): nothing to merge; any local edit stays queued.
+            return Ok(Merged::Unchanged);
+        }
+        if remote.schema > SCHEMA_VERSION {
+            // Written by a newer app: keep it untouched (read-only here).
+            self.store_mut().put_remote(&remote_row)?;
+            if let Some(entry) = dirty {
+                self.store_mut().drop_outbox(remote.id, entry.generation)?;
+            }
+            return Ok(Merged::Changed);
+        }
+        let theirs = match self.payload(&remote_row) {
+            Ok(p) => p,
+            Err(e) => {
+                let reason = quarantine_reason(&e);
+                self.store_mut()
+                    .quarantine_remote(remote, &reason, now_ms)?;
+                return Ok(Merged::Quarantined);
+            }
+        };
+        self.observe(&theirs)?;
+
+        let local = match local {
+            None => {
+                self.store_mut().put_remote(&remote_row)?;
+                return Ok(Merged::Changed);
+            }
+            Some(row) if row.deleted => {
+                // Our delete is waiting to go out: it wins. Carry the
+                // server's version so the delete matches its change tag.
+                self.store_mut()
+                    .set_version(remote.id, Some(&remote.version))?;
+                return Ok(Merged::Unchanged);
+            }
+            Some(row) if row.schema > SCHEMA_VERSION => {
+                self.store_mut().put_remote(&remote_row)?;
+                return Ok(Merged::Changed);
+            }
+            Some(row) => row,
+        };
+        let ours = match self.payload(&local) {
+            Ok(p) => p,
+            Err(e) => {
+                let reason = quarantine_reason(&e);
+                self.store_mut().quarantine(remote.id, &reason, now_ms)?;
+                self.store_mut().put_remote(&remote_row)?;
+                return Ok(Merged::Changed);
+            }
+        };
+        let merged = merge(rules_for(&remote.rtype), &ours, &theirs);
+        if merged == theirs {
+            self.store_mut().put_remote(&remote_row)?;
+            if let Some(entry) = dirty {
+                self.store_mut().drop_outbox(remote.id, entry.generation)?;
+            }
+            return Ok(if ours == theirs {
+                Merged::Unchanged
+            } else {
+                Merged::Changed
+            });
+        }
+        let mut row = self.seal_payload(remote.id, &remote.rtype, &merged)?;
+        row.version = Some(remote.version.clone());
+        self.store_mut().put_remote(&row)?;
+        self.store_mut().requeue(remote.id, now_ms)?;
+        Ok(Merged::Requeued)
+    }
+
+    /// Merges every waiting remote record except vault headers (the caller
+    /// handles those first), then breaks loops and collapses duplicate
+    /// trust records.
+    pub fn drain_inbox(&mut self, now_ms: i64) -> Result<DrainReport, RepoError> {
+        let mut report = DrainReport::default();
+        for entry in self.store().inbox()? {
+            if !is_vault_record(&entry.rtype) {
+                continue;
+            }
+            match self.merge_remote(&entry, now_ms)? {
+                Merged::Unchanged => {}
+                Merged::Changed => {
+                    report.changed.push(entry.id);
+                    report.types.insert(entry.rtype.clone());
+                }
+                Merged::Requeued => {
+                    report.changed.push(entry.id);
+                    report.queued.push(entry.id);
+                    report.types.insert(entry.rtype.clone());
+                }
+                Merged::Quarantined => report.quarantined += 1,
+            }
+            self.store_mut().inbox_remove(entry.id)?;
+        }
+        if report.types.contains(RTYPE_NODE) {
+            let broken = self.break_cycles(now_ms)?;
+            report.changed.extend(&broken);
+            report.queued.extend(broken);
+        }
+        if report.types.iter().any(|t| {
+            [RTYPE_KNOWN_HOST, RTYPE_INSECURE_ACK, RTYPE_PINNED_CERT].contains(&t.as_str())
+        }) {
+            report.queued.extend(self.dedupe_trust(now_ms)?);
+        }
+        for ids in [&mut report.changed, &mut report.queued] {
+            ids.sort();
+            ids.dedup();
+        }
+        Ok(report)
+    }
+
+    /// Moves to the root the node that closes each parent loop (spec §3).
+    pub fn break_cycles(&mut self, now_ms: i64) -> Result<Vec<Uuid>, RepoError> {
+        let tree = self.load_tree(now_ms)?.tree;
+        let mut clocks = BTreeMap::new();
+        for node in tree.iter() {
+            if let Some(row) = self.store().get(node.id)? {
+                if let Ok(p) = self.payload(&row) {
+                    clocks.insert(node.id, p.c.get("/parent_id").copied().unwrap_or_default());
+                }
+            }
+        }
+        let picks = cycle_breaks(&tree, |id| clocks.get(&id).copied().unwrap_or_default());
+        for id in &picks {
+            let mut node = tree.get(*id).expect("picked from the tree").clone();
+            node.parent_id = None;
+            self.save_node(&node, now_ms)?;
+        }
+        Ok(picks)
+    }
+
+    /// Keeps one trust record per server (the newest) and deletes the rest,
+    /// so two devices trusting the same server can't leave two answers.
+    pub fn dedupe_trust(&mut self, now_ms: i64) -> Result<Vec<Uuid>, RepoError> {
+        let mut gone = Vec::new();
+        gone.extend(self.dedupe::<KnownHost, _>(RTYPE_KNOWN_HOST, now_ms, |k| {
+            (k.host.clone(), k.port, String::new(), k.added_at_ms, k.id)
+        })?);
+        gone.extend(
+            self.dedupe::<InsecureAck, _>(RTYPE_INSECURE_ACK, now_ms, |a| {
+                (
+                    a.host.clone(),
+                    a.port,
+                    format!("{:?}", a.kind),
+                    a.added_at_ms,
+                    a.id,
+                )
+            })?,
+        );
+        gone.extend(
+            self.dedupe::<PinnedCert, _>(RTYPE_PINNED_CERT, now_ms, |c| {
+                (c.host.clone(), c.port, String::new(), c.added_at_ms, c.id)
+            })?,
+        );
+        Ok(gone)
+    }
+
+    fn dedupe<T: DeserializeOwned, F>(
+        &mut self,
+        rtype: &str,
+        now_ms: i64,
+        key: F,
+    ) -> Result<Vec<Uuid>, RepoError>
+    where
+        F: Fn(&T) -> (String, u16, String, i64, Uuid),
+    {
+        let mut newest: BTreeMap<(String, u16, String), (i64, Uuid)> = BTreeMap::new();
+        let mut all = Vec::new();
+        for row in self.store().list_by_type(rtype)? {
+            if row.deleted || row.schema > SCHEMA_VERSION {
+                continue;
+            }
+            let Ok(payload) = self.payload(&row) else {
+                continue;
+            };
+            let Ok(item) = T::deserialize(&payload.r) else {
+                continue;
+            };
+            let (host, port, kind, added, id) = key(&item);
+            let slot = newest.entry((host, port, kind)).or_insert((added, id));
+            if (added, id) > *slot {
+                *slot = (added, id);
+            }
+            all.push(id);
+        }
+        let keep: BTreeSet<Uuid> = newest.values().map(|(_, id)| *id).collect();
+        let mut gone = Vec::new();
+        for id in all.into_iter().filter(|id| !keep.contains(id)) {
+            self.delete_record(id, rtype, now_ms)?;
+            gone.push(id);
+        }
+        Ok(gone)
+    }
+
+    /// Deletes for good the nodes that have been in the Trash for more than
+    /// [`TRASH_DAYS`], with everything inside them. Returns the ids.
+    pub fn purge_trash(&mut self, now_ms: i64) -> Result<Vec<Uuid>, RepoError> {
+        let tree = self.load_tree(now_ms)?.tree;
+        let cutoff = now_ms - TRASH_DAYS * DAY_MS;
+        let mut gone = BTreeSet::new();
+        for node in tree.trashed() {
+            if node.deleted_at.is_some_and(|t| t < cutoff) {
+                gone.extend(tree.subtree(node.id));
+            }
+        }
+        for id in &gone {
+            self.delete_record(*id, RTYPE_NODE, now_ms)?;
+        }
+        Ok(gone.into_iter().collect())
+    }
+
+    /// Re-seals every live record with fresh clocks for every unit, under
+    /// `target` (another vault's key) or this key, and queues them all.
+    /// Tombstones are dropped and versions cleared. Used to copy this
+    /// device's items into another vault and after a restore (§5, §7).
+    ///
+    /// Records this build can't read are left out and counted.
+    pub fn reseal_all(
+        &mut self,
+        target: Option<(&VaultKey, u32)>,
+        now_ms: i64,
+    ) -> Result<usize, RepoError> {
+        let rows = self.store().all_records()?;
+        let at = self.tick(now_ms)?;
+        let sealer = match target {
+            Some((key, key_id)) => Some(Repository::new_verified(
+                crate::Store::open_in_memory()?,
+                key.clone(),
+                key_id,
+            )),
+            None => None,
+        };
+        let mut fresh = Vec::new();
+        let mut skipped = 0;
+        for row in rows {
+            if row.deleted || !is_vault_record(&row.rtype) {
+                continue;
+            }
+            let Ok(old) = (if row.schema > SCHEMA_VERSION {
+                Err(RepoError::WrongVaultKey)
+            } else {
+                self.payload(&row)
+            }) else {
+                skipped += 1;
+                continue;
+            };
+            let mut c = Default::default();
+            stamp(rules_for(&row.rtype), None, &old.r, &mut c, at);
+            let payload = Payload {
+                r: old.r.clone(),
+                c,
+            };
+            let sealed = sealer
+                .as_ref()
+                .unwrap_or(self)
+                .seal_payload(row.id, &row.rtype, &payload)?;
+            fresh.push(sealed);
+        }
+        self.store_mut().replace_all_records(&fresh, now_ms)?;
+        Ok(skipped)
+    }
+}
+
+/// Records that belong to the vault (not the header).
+fn is_vault_record(rtype: &str) -> bool {
+    [
+        RTYPE_NODE,
+        crate::RTYPE_CREDENTIAL,
+        RTYPE_KNOWN_HOST,
+        RTYPE_INSECURE_ACK,
+        RTYPE_PINNED_CERT,
+    ]
+    .contains(&rtype)
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::Store;
+    use halo_core_model::{Node, Protocol};
+
+    fn device(key: &VaultKey) -> Repository {
+        Repository::new_verified(Store::open_in_memory().unwrap(), key.clone(), 1)
+    }
+
+    /// What the server would hand the other device for `id`.
+    fn sent(from: &Repository, id: Uuid, version: &[u8]) -> InboxRow {
+        let row = from.store().get(id).unwrap().unwrap();
+        InboxRow {
+            id,
+            rtype: row.rtype,
+            schema: row.schema,
+            envelope: row.envelope,
+            version: version.to_vec(),
+        }
+    }
+
+    fn node(r: &mut Repository, id: Uuid) -> Node {
+        r.load_tree(0).unwrap().tree.get(id).unwrap().clone()
+    }
+
+    #[test]
+    fn a_new_remote_record_is_stored_with_its_version_and_not_queued() {
+        let key = VaultKey::generate();
+        let (mut mac, mut phone) = (device(&key), device(&key));
+        let f = Node::new_folder("Prod", None, "V");
+        mac.save_node(&f, 1_000).unwrap();
+        assert_eq!(
+            phone.merge_remote(&sent(&mac, f.id, b"t1"), 2_000).unwrap(),
+            Merged::Changed
+        );
+        let row = phone.store().get(f.id).unwrap().unwrap();
+        assert_eq!(row.version.as_deref(), Some(&b"t1"[..]));
+        assert!(phone.store().outbox(10).unwrap().is_empty());
+        assert_eq!(node(&mut phone, f.id), f);
+    }
+
+    #[test]
+    fn offline_edits_on_both_devices_merge_field_by_field() {
+        let key = VaultKey::generate();
+        let (mut mac, mut phone) = (device(&key), device(&key));
+        let f = Node::new_folder("Prod", None, "V");
+        mac.save_node(&f, 1_000).unwrap();
+        phone.merge_remote(&sent(&mac, f.id, b"t1"), 1_500).unwrap();
+
+        let mut on_mac = f.clone();
+        on_mac.name = "Production".into();
+        mac.save_node(&on_mac, 2_000).unwrap();
+        let mut on_phone = f.clone();
+        on_phone.notes = "racks 3-4".into();
+        phone.save_node(&on_phone, 3_000).unwrap();
+
+        // The Mac pushes first; the phone merges the server copy.
+        assert_eq!(
+            phone.merge_remote(&sent(&mac, f.id, b"t2"), 4_000).unwrap(),
+            Merged::Requeued
+        );
+        let merged = node(&mut phone, f.id);
+        assert_eq!(
+            (merged.name.as_str(), merged.notes.as_str()),
+            ("Production", "racks 3-4")
+        );
+        assert_eq!(phone.store().outbox(10).unwrap(), vec![f.id]);
+        assert_eq!(
+            phone.store().get(f.id).unwrap().unwrap().version.as_deref(),
+            Some(&b"t2"[..]),
+            "the push carries the server's version"
+        );
+        // The phone's merge reaches the Mac, which has nothing left to send.
+        let g = mac.store().outbox_entry(f.id).unwrap().unwrap().generation;
+        mac.store_mut().push_succeeded(f.id, b"t2", g).unwrap();
+        assert_eq!(
+            mac.merge_remote(&sent(&phone, f.id, b"t3"), 5_000).unwrap(),
+            Merged::Changed
+        );
+        assert_eq!(node(&mut mac, f.id), merged);
+        assert!(mac.store().outbox(10).unwrap().is_empty());
+    }
+
+    #[test]
+    fn a_dirty_record_the_server_already_covers_leaves_the_outbox() {
+        let key = VaultKey::generate();
+        let (mut mac, mut phone) = (device(&key), device(&key));
+        let f = Node::new_folder("Prod", None, "V");
+        mac.save_node(&f, 1_000).unwrap();
+        phone.merge_remote(&sent(&mac, f.id, b"t1"), 1_500).unwrap();
+        let mut older = f.clone();
+        older.name = "old".into();
+        phone.save_node(&older, 2_000).unwrap();
+        let mut newer = f.clone();
+        newer.name = "new".into();
+        mac.save_node(&newer, 3_000).unwrap();
+        assert_eq!(
+            phone.merge_remote(&sent(&mac, f.id, b"t2"), 4_000).unwrap(),
+            Merged::Changed
+        );
+        assert_eq!(node(&mut phone, f.id).name, "new");
+        assert!(phone.store().outbox(10).unwrap().is_empty());
+    }
+
+    #[test]
+    fn an_unreadable_remote_copy_is_quarantined_and_the_local_kept() {
+        let key = VaultKey::generate();
+        let mut mac = device(&key);
+        let mut stranger = device(&VaultKey::generate());
+        let f = Node::new_folder("Prod", None, "V");
+        mac.save_node(&f, 1_000).unwrap();
+        stranger.save_node(&f, 1_000).unwrap();
+        assert_eq!(
+            mac.merge_remote(&sent(&stranger, f.id, b"t"), 2_000)
+                .unwrap(),
+            Merged::Quarantined
+        );
+        assert_eq!(node(&mut mac, f.id), f);
+        assert_eq!(mac.store().quarantine_count().unwrap(), 1);
+    }
+
+    #[test]
+    fn our_own_save_coming_back_changes_nothing() {
+        let key = VaultKey::generate();
+        let mut mac = device(&key);
+        let f = Node::new_folder("Prod", None, "V");
+        mac.save_node(&f, 1_000).unwrap();
+        let g = mac.store().outbox_entry(f.id).unwrap().unwrap().generation;
+        mac.store_mut().push_succeeded(f.id, b"t1", g).unwrap();
+        let echo = sent(&mac, f.id, b"t1");
+        let mut renamed = f.clone();
+        renamed.name = "Renamed".into();
+        mac.save_node(&renamed, 2_000).unwrap();
+        assert_eq!(mac.merge_remote(&echo, 3_000).unwrap(), Merged::Unchanged);
+        assert_eq!(node(&mut mac, f.id).name, "Renamed");
+        assert_eq!(mac.store().outbox(10).unwrap(), vec![f.id]);
+    }
+
+    #[test]
+    fn a_pending_delete_wins_and_takes_the_server_version() {
+        let key = VaultKey::generate();
+        let (mut mac, mut phone) = (device(&key), device(&key));
+        let f = Node::new_folder("Prod", None, "V");
+        mac.save_node(&f, 1_000).unwrap();
+        phone.merge_remote(&sent(&mac, f.id, b"t1"), 1_500).unwrap();
+        phone.delete_record(f.id, RTYPE_NODE, 2_000).unwrap();
+        assert_eq!(
+            phone.merge_remote(&sent(&mac, f.id, b"t2"), 3_000).unwrap(),
+            Merged::Unchanged
+        );
+        let row = phone.store().get(f.id).unwrap().unwrap();
+        assert!(row.deleted);
+        assert_eq!(row.version.as_deref(), Some(&b"t2"[..]));
+    }
+
+    #[test]
+    fn crossed_moves_converge_with_one_folder_at_the_root() {
+        let key = VaultKey::generate();
+        let (mut mac, mut phone) = (device(&key), device(&key));
+        let a = Node::new_folder("A", None, "V");
+        let b = Node::new_folder("B", None, "k");
+        for n in [&a, &b] {
+            mac.save_node(n, 1_000).unwrap();
+            phone.merge_remote(&sent(&mac, n.id, b"t1"), 1_000).unwrap();
+        }
+        let mut a_in_b = a.clone();
+        a_in_b.parent_id = Some(b.id);
+        mac.save_node(&a_in_b, 2_000).unwrap();
+        let mut b_in_a = b.clone();
+        b_in_a.parent_id = Some(a.id);
+        phone.save_node(&b_in_a, 3_000).unwrap();
+
+        for (n, v) in [(a.id, b"m2"), (b.id, b"m2")] {
+            phone.store_mut().inbox_put(&sent(&mac, n, v)).unwrap();
+        }
+        let report = phone.drain_inbox(4_000).unwrap();
+        assert_eq!(
+            report.queued,
+            vec![b.id],
+            "B moved last, so B goes to the root"
+        );
+        let tree = phone.load_tree(0).unwrap().tree;
+        assert_eq!(tree.get(a.id).unwrap().parent_id, Some(b.id));
+        assert_eq!(tree.get(b.id).unwrap().parent_id, None);
+
+        // The Mac gets the phone's copies and agrees.
+        for n in [a.id, b.id] {
+            mac.store_mut().inbox_put(&sent(&phone, n, b"p3")).unwrap();
+        }
+        mac.drain_inbox(5_000).unwrap();
+        let mac_tree = mac.load_tree(0).unwrap().tree;
+        assert_eq!(mac_tree.get(a.id).unwrap().parent_id, Some(b.id));
+        assert_eq!(mac_tree.get(b.id).unwrap().parent_id, None);
+    }
+
+    #[test]
+    fn duplicate_trust_records_collapse_to_the_newest() {
+        let key = VaultKey::generate();
+        let (mut mac, mut phone) = (device(&key), device(&key));
+        let old = mac
+            .trust_host("db01", 22, "ssh-ed25519", "SHA256:old", 1_000)
+            .unwrap();
+        let new = phone
+            .trust_host("DB01", 22, "ssh-ed25519", "SHA256:new", 2_000)
+            .unwrap();
+        phone
+            .store_mut()
+            .inbox_put(&sent(&mac, old.id, b"t"))
+            .unwrap();
+        let report = phone.drain_inbox(3_000).unwrap();
+        assert_eq!(report.queued, vec![old.id]);
+        let hosts = phone.load_known_hosts(0).unwrap();
+        assert_eq!(hosts.len(), 1);
+        assert_eq!(hosts[0].id, new.id);
+        assert!(phone.store().get(old.id).unwrap().unwrap().deleted);
+    }
+
+    #[test]
+    fn trash_older_than_thirty_days_is_deleted_with_its_contents() {
+        let mut r = device(&VaultKey::generate());
+        let mut old = Node::new_folder("old", None, "V");
+        let inside = Node::new_host("h", Some(old.id), "V", "10.0.0.1");
+        let mut recent = Node::new_folder("recent", None, "k");
+        let now = 100 * DAY_MS;
+        old.deleted_at = Some(now - 31 * DAY_MS);
+        recent.deleted_at = Some(now - 29 * DAY_MS);
+        for n in [&old, &inside, &recent] {
+            r.save_node(n, 1).unwrap();
+        }
+        let mut gone = r.purge_trash(now).unwrap();
+        gone.sort();
+        let mut want = vec![old.id, inside.id];
+        want.sort();
+        assert_eq!(gone, want);
+        let tree = r.load_tree(now).unwrap().tree;
+        assert!(tree.get(old.id).is_none() && tree.get(inside.id).is_none());
+        assert!(tree.get(recent.id).is_some());
+        assert!(r.store().get(old.id).unwrap().unwrap().deleted);
+    }
+
+    #[test]
+    fn resealing_under_another_key_keeps_every_item_and_queues_it() {
+        let (x, y) = (VaultKey::generate(), VaultKey::generate());
+        let mut r = device(&x);
+        let mut host = Node::new_host("db01", None, "V", "10.0.0.1");
+        host.as_host_mut()
+            .unwrap()
+            .add_endpoint(halo_core_model::Endpoint::new(
+                halo_core_model::ProtocolSettings::new_default(Protocol::Ssh),
+            ));
+        r.save_node(&host, 1_000).unwrap();
+        r.trust_host("db01", 22, "ssh-ed25519", "SHA256:k", 1_000)
+            .unwrap();
+        let gone = Node::new_folder("gone", None, "k");
+        r.save_node(&gone, 1_000).unwrap();
+        r.delete_record(gone.id, RTYPE_NODE, 1_500).unwrap();
+        let g = r.store().outbox_entry(host.id).unwrap().unwrap().generation;
+        r.store_mut()
+            .push_succeeded(host.id, b"old-tag", g)
+            .unwrap();
+
+        assert_eq!(r.reseal_all(Some((&y, 1)), 2_000).unwrap(), 0);
+        let store = r.into_store();
+        assert_eq!(store.get(gone.id).unwrap(), None, "tombstones are dropped");
+        assert_eq!(store.get(host.id).unwrap().unwrap().version, None);
+        assert_eq!(store.outbox(10).unwrap().len(), 2);
+        let mut in_y = Repository::new_verified(store, y, 1);
+        assert_eq!(in_y.load_tree(0).unwrap().tree.get(host.id), Some(&host));
+        assert_eq!(in_y.load_known_hosts(0).unwrap().len(), 1);
+        let p = in_y
+            .payload(&in_y.store().get(host.id).unwrap().unwrap())
+            .unwrap();
+        assert!(p.c.values().all(|h| h.wall_ms == 2_000), "fresh clocks win");
+    }
+}
diff --git a/crates/core-store/src/lib.rs b/crates/core-store/src/lib.rs
index 8b64e1c..f2d641b 100644
--- a/crates/core-store/src/lib.rs
+++ b/crates/core-store/src/lib.rs
@@ -1,5 +1,6 @@
 #![forbid(unsafe_code)]
 
+mod apply;
 mod error;
 mod records;
 mod repository;
@@ -7,6 +8,7 @@ mod snapshot;
 mod store;
 mod sync;
 
+pub use apply::{DrainReport, Merged, TRASH_DAYS};
 pub use error::StoreError;
 pub use records::{QuarantinedRow, RecordRow};
 pub use repository::{
```

- [ ] **Step 2: Run the new tests.**

Run: `cargo test -p halo-core-store apply::`
Expected: 11 tests pass, including `offline_edits_on_both_devices_merge_field_by_field`, `crossed_moves_converge_with_one_folder_at_the_root` and `resealing_under_another_key_keeps_every_item_and_queues_it`.

- [ ] **Step 3: Run the gate, then commit.**

```bash
git add -A
git commit -m "feat(store): merge remote records, break loops, collapse duplicate trust, purge old Trash, re-seal"
```

### Task 5: The FFI `SyncEngine`

**Files:**
- Create: `crates/ffi/src/sync.rs`
- Modify: `crates/ffi/src/halo_core.rs`, `crates/ffi/src/lib.rs`

**Interfaces:**
- Consumes: Tasks 2–4.
- Produces (UniFFI, for Plan F2):
  - `HaloCore.sync() -> SyncEngine`.
  - `SyncEngine` methods:
    - `status() -> SyncStatus`, `clear_notice()`, `set_listener(SyncListener?)`;
    - `enable(account)`, `disable()`, `initial_fetch_done() -> FetchOutcome`;
    - `pending_changes(limit) -> [PendingChange]`, `outgoing(id) -> OutgoingRecord?`;
    - `apply_remote([RemoteRecord]) -> ApplyReport`, `remote_deleted([id]) -> ApplyReport`;
    - `push_succeeded(id, version, generation) -> Bool`, `delete_succeeded(id) -> Bool`;
    - `resolve_conflict(id, RemoteRecord)`, `record_gone(id)`;
    - `save_engine_state(bytes)`, `load_engine_state() -> bytes?`, `reset_sync_state()`;
    - `account_changed(account?) -> AccountCheck`, `use_account(account)`;
    - `zone_deleted()`, `upload_again()`, `retry_flagged(id)`;
    - `use_remote_vault()`, `copy_into_remote_vault(secret, is_recovery_key) -> KeyHandoff`.
  - Records and enums:
    - `SyncStatus { phase, account, pending, flagged, notice }`;
    - `SyncPhase` (`Off`, `AwaitingFirstFetch`, `UploadingHeader`, `Active`, `Paused { reason }`);
    - `PauseReason` (`NoAccount`, `AccountChanged`, `DifferentVault`, `HeaderUnverified`, `ZoneDeleted`);
    - `FetchOutcome` (`Uploading`, `Active`, `DifferentVault`, `NoVaultInICloud`, `NotWaiting`);
    - `AccountCheck` (`Disabled`, `Same`, `SignedOut`, `Different`);
    - `PendingChange { id, delete }`;
    - `RemoteRecord { id, record_type, schema, version, envelope }`;
    - `OutgoingRecord { id, record_type, schema, version?, envelope, deleted, generation }`;
    - `ApplyReport { requeued, changed }`.
  - The callback interface `SyncListener { outbox_changed(); status_changed() }`.
  - The constants `HEADER_RECORD_ID = "4a1d0000-0000-4000-8000-000000000001"` and `RTYPE_VAULT_HEADER = "vault_header"`.
  - `HaloCore` now also has `data_dir` and `sync_listener`.
  - `write`, `with_repo` and `install` call `outbox_changed()` after releasing the lock.
  - `install` calls `sync::on_unlock` first.
  - `replace_header` marks the header for upload when sync is on.

Behavior to keep in mind while reviewing:
- Nothing but the header is offered until the header upload succeeds (`UploadingHeader`).
- A header from a different vault pauses sync; no record is ever offered in that state.
- Records arriving while the vault is locked wait in the inbox. While a record waits there, it is withheld from `pending_changes` and `outgoing`.

- [ ] **Step 1: Apply the diff.**

```diff
diff --git a/crates/ffi/src/halo_core.rs b/crates/ffi/src/halo_core.rs
index b96372d..4561697 100644
--- a/crates/ffi/src/halo_core.rs
+++ b/crates/ffi/src/halo_core.rs
@@ -1,6 +1,6 @@
 use std::collections::BTreeMap;
 use std::fmt;
-use std::path::Path;
+use std::path::{Path, PathBuf};
 use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
 use std::time::{SystemTime, UNIX_EPOCH};
 
@@ -13,7 +13,7 @@ use zeroize::{Zeroize, Zeroizing};
 use crate::error::HaloError;
 
 const DB_FILE: &str = "halo.sqlite";
-const META_HEADER: &str = "vault_header";
+pub(crate) const META_HEADER: &str = "vault_header";
 
 #[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
 pub enum VaultState {
@@ -76,7 +76,7 @@ pub trait CoreListener: Send + Sync {
     fn changed(&self, change: ChangeSet);
 }
 
-enum Phase {
+pub(crate) enum Phase {
     NoVault {
         store: Store,
     },
@@ -95,9 +95,9 @@ enum Phase {
     Swapping,
 }
 
-struct Inner {
-    phase: Phase,
-    kdf: KdfParams,
+pub(crate) struct Inner {
+    pub(crate) phase: Phase,
+    pub(crate) kdf: KdfParams,
 }
 
 #[derive(uniffi::Object)]
@@ -106,6 +106,9 @@ pub struct HaloCore {
     listener: Mutex<Option<Arc<dyn CoreListener>>>,
     /// Created on the first `open_ssh`; owns the session runtime.
     sessions: OnceLock<halo_session::SessionManager>,
+    /// Halo's data folder (snapshots go in `snapshots/` inside it).
+    pub(crate) data_dir: PathBuf,
+    pub(crate) sync_listener: Mutex<Option<Arc<dyn crate::sync::SyncListener>>>,
 }
 
 /// The header changed while a slow header update was running; retryable.
@@ -127,7 +130,7 @@ fn from_header_unlock(e: VaultError) -> HaloError {
     }
 }
 
-fn now_ms() -> i64 {
+pub(crate) fn now_ms() -> i64 {
     SystemTime::now()
         .duration_since(UNIX_EPOCH)
         .map(|d| d.as_millis() as i64)
@@ -149,10 +152,12 @@ impl HaloCore {
             inner: Mutex::new(Inner { phase, kdf }),
             listener: Mutex::new(None),
             sessions: OnceLock::new(),
+            data_dir: data_dir.to_path_buf(),
+            sync_listener: Mutex::new(None),
         }))
     }
 
-    fn lock_inner(&self) -> MutexGuard<'_, Inner> {
+    pub(crate) fn lock_inner(&self) -> MutexGuard<'_, Inner> {
         self.inner.lock().unwrap_or_else(|e| e.into_inner())
     }
 
@@ -171,6 +176,7 @@ impl HaloCore {
                     repo.store_mut()
                         .meta_set(META_HEADER, &next.to_json())
                         .map_err(HaloError::from_store)?;
+                    crate::sync::header_edited(repo.store_mut()).map_err(HaloError::from_store)?;
                     *current = next;
                 }
                 Phase::Unlocked { .. } => return Err(header_changed()),
@@ -185,7 +191,7 @@ impl HaloCore {
     }
 
     /// Calls the listener with no core lock held.
-    fn notify(&self, change: ChangeSet) {
+    pub(crate) fn notify(&self, change: ChangeSet) {
         let listener = self
             .listener
             .lock()
@@ -196,7 +202,19 @@ impl HaloCore {
         }
     }
 
-    fn vault_changed(&self) {
+    /// Tells the sync driver the outbox may have new entries. No lock held.
+    pub(crate) fn outbox_changed(&self) {
+        let listener = self
+            .sync_listener
+            .lock()
+            .unwrap_or_else(|e| e.into_inner())
+            .clone();
+        if let Some(listener) = listener {
+            listener.outbox_changed();
+        }
+    }
+
+    pub(crate) fn vault_changed(&self) {
         self.notify(ChangeSet {
             structure: true,
             vault: true,
@@ -229,6 +247,14 @@ impl HaloCore {
             };
             let mut repo = Repository::new_verified(store, key, current.key_id);
             let now = now_ms();
+            let mut current = current;
+            if let Err(e) = crate::sync::on_unlock(&mut repo, &mut current, now) {
+                inner.phase = Phase::Locked {
+                    store: repo.into_store(),
+                    header: current,
+                };
+                return Err(e);
+            }
             let loaded = repo
                 .load_tree(now)
                 .map_err(HaloError::from_repo)
@@ -265,6 +291,7 @@ impl HaloCore {
             }
         }
         self.vault_changed();
+        self.outbox_changed();
         Ok(())
     }
 
@@ -305,10 +332,12 @@ impl HaloCore {
         &self,
         f: impl FnOnce(&mut Repository, i64) -> Result<R, HaloError>,
     ) -> Result<R, HaloError> {
-        match &mut self.lock_inner().phase {
+        let result = match &mut self.lock_inner().phase {
             Phase::Unlocked { repo, .. } => f(repo, now_ms()),
             _ => Err(HaloError::locked()),
-        }
+        }?;
+        self.outbox_changed();
+        Ok(result)
     }
 
     /// The session manager, if any session was ever opened.
@@ -356,6 +385,7 @@ impl HaloCore {
             }
         };
         self.notify(change);
+        self.outbox_changed();
         Ok(result)
     }
 }
diff --git a/crates/ffi/src/lib.rs b/crates/ffi/src/lib.rs
index f69dc2e..1de3a51 100644
--- a/crates/ffi/src/lib.rs
+++ b/crates/ffi/src/lib.rs
@@ -14,6 +14,7 @@ mod inspector;
 mod keys;
 mod rdp;
 mod session;
+mod sync;
 mod tree;
 
 pub use credentials::{CredKindTag, CredentialInput, CredentialRow, CredentialUpdate, SecretInput};
@@ -32,4 +33,9 @@ pub use session::{
     CertificateKind, CloseReason, CredentialAnswer, CredentialPromptKind, InsecureKind,
     KbdQuestion, NetworkKind, PromptReason, SessionEvent, SessionState, SshSession, TrustKind,
 };
+pub use sync::{
+    AccountCheck, ApplyReport, FetchOutcome, OutgoingRecord, PauseReason, PendingChange,
+    RemoteRecord, SyncEngine, SyncListener, SyncPhase, SyncStatus, HEADER_RECORD_ID,
+    RTYPE_VAULT_HEADER,
+};
 pub use tree::{EndpointRow, NodeKindTag, NodeRow, Position, ProtocolTag, SearchHit};
diff --git a/crates/ffi/src/sync.rs b/crates/ffi/src/sync.rs
new file mode 100644
index 0000000..ff89ddf
--- /dev/null
+++ b/crates/ffi/src/sync.rs
@@ -0,0 +1,1260 @@
+//! The passive sync engine the CloudKit driver calls (spec 2026-11-01 §4–§5).
+//!
+//! Swift drives; nothing here does I/O beyond SQLite. Every method takes the
+//! core lock briefly and notifies listeners only after releasing it.
+
+use std::path::Path;
+use std::sync::Arc;
+
+use halo_core_store::{InboxRow, Repository, Store, StoreError};
+use halo_core_vault::{RecoveryKey, VaultHeader};
+use uuid::Uuid;
+use zeroize::Zeroize;
+
+use crate::error::HaloError;
+use crate::halo_core::{now_ms, ChangeSet, HaloCore, Inner, KeyHandoff, Phase, META_HEADER};
+use crate::tree::parse_id;
+
+/// The vault header's fixed record id: the same for every vault, so two
+/// vaults racing into one empty zone collide on it.
+pub const HEADER_RECORD_ID: &str = "4a1d0000-0000-4000-8000-000000000001";
+pub const RTYPE_VAULT_HEADER: &str = "vault_header";
+
+use halo_core_store::sync_keys::{
+    ACCOUNT as META_ACCOUNT, ENGINE_STATE as META_ENGINE_STATE, HEADER_DIRTY as META_HEADER_DIRTY,
+    HEADER_VERSION as META_HEADER_VERSION, NOTICE as META_NOTICE, PHASE as META_PHASE,
+    REMOTE_HEADER as META_REMOTE_HEADER, REMOTE_HEADER_VERSION as META_REMOTE_HEADER_VERSION,
+    RESTAMP_PENDING as META_RESTAMP_PENDING,
+};
+
+#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
+pub enum PauseReason {
+    NoAccount,
+    AccountChanged,
+    DifferentVault,
+    HeaderUnverified,
+    ZoneDeleted,
+}
+
+#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
+pub enum SyncPhase {
+    Off,
+    AwaitingFirstFetch,
+    UploadingHeader,
+    Active,
+    Paused { reason: PauseReason },
+}
+
+impl SyncPhase {
+    fn encode(self) -> &'static str {
+        match self {
+            SyncPhase::Off => "off",
+            SyncPhase::AwaitingFirstFetch => "awaiting_first_fetch",
+            SyncPhase::UploadingHeader => "uploading_header",
+            SyncPhase::Active => "active",
+            SyncPhase::Paused { reason } => match reason {
+                PauseReason::NoAccount => "paused:no_account",
+                PauseReason::AccountChanged => "paused:account_changed",
+                PauseReason::DifferentVault => "paused:different_vault",
+                PauseReason::HeaderUnverified => "paused:header_unverified",
+                PauseReason::ZoneDeleted => "paused:zone_deleted",
+            },
+        }
+    }
+
+    fn decode(s: &[u8]) -> Self {
+        let paused = |reason| SyncPhase::Paused { reason };
+        match s {
+            b"awaiting_first_fetch" => SyncPhase::AwaitingFirstFetch,
+            b"uploading_header" => SyncPhase::UploadingHeader,
+            b"active" => SyncPhase::Active,
+            b"paused:no_account" => paused(PauseReason::NoAccount),
+            b"paused:account_changed" => paused(PauseReason::AccountChanged),
+            b"paused:different_vault" => paused(PauseReason::DifferentVault),
+            b"paused:header_unverified" => paused(PauseReason::HeaderUnverified),
+            b"paused:zone_deleted" => paused(PauseReason::ZoneDeleted),
+            _ => SyncPhase::Off,
+        }
+    }
+}
+
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct SyncStatus {
+    pub phase: SyncPhase,
+    /// The iCloud account sync is bound to (`CKCurrentUserDefaultName`'s record name).
+    pub account: Option<String>,
+    /// Records waiting to upload.
+    pub pending: u32,
+    /// Records held back after too many conflicts; `retry_flagged` lets one try again.
+    pub flagged: Vec<String>,
+    /// A one-off message for the user, cleared by `clear_notice`.
+    pub notice: Option<String>,
+}
+
+/// A change to register with the engine.
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct PendingChange {
+    pub id: String,
+    /// Register a delete (`.deleteRecord`) rather than a save.
+    pub delete: bool,
+}
+
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct RemoteRecord {
+    pub id: String,
+    pub record_type: String,
+    pub schema: u32,
+    /// Opaque: CloudKit's archived system fields.
+    pub version: Vec<u8>,
+    pub envelope: Vec<u8>,
+}
+
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct OutgoingRecord {
+    pub id: String,
+    pub record_type: String,
+    pub schema: u32,
+    pub version: Option<Vec<u8>>,
+    pub envelope: Vec<u8>,
+    /// Send a delete instead of a save.
+    pub deleted: bool,
+    /// Pass back to `push_succeeded`.
+    pub generation: u64,
+}
+
+#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
+pub struct ApplyReport {
+    /// Ids to push again: merges that differ from the server's copy.
+    pub requeued: Vec<String>,
+    /// The vault's contents changed (lists may need reloading).
+    pub changed: bool,
+}
+
+#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
+pub enum FetchOutcome {
+    /// iCloud was empty: this device's vault header is uploading.
+    Uploading,
+    /// iCloud holds this vault: syncing normally.
+    Active,
+    /// iCloud holds a different vault: paused until the user chooses.
+    DifferentVault,
+    /// Joining, but iCloud holds no vault. Sync was turned off.
+    NoVaultInICloud,
+    /// Not waiting for a first fetch; nothing changed.
+    NotWaiting,
+}
+
+#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
+pub enum AccountCheck {
+    /// Sync is off; nothing to compare.
+    Disabled,
+    /// The account sync is bound to.
+    Same,
+    /// No iCloud account: paused.
+    SignedOut,
+    /// Another account: paused until the user confirms it with `use_account`.
+    Different,
+}
+
+/// Implemented in Swift. Called without any core lock held; may call back in.
+#[uniffi::export(with_foreign)]
+pub trait SyncListener: Send + Sync {
+    /// The outbox may have new entries: register `pending_changes` with the engine.
+    fn outbox_changed(&self);
+    /// `status()` may have changed.
+    fn status_changed(&self);
+}
+
+/// What to tell listeners once the lock is released.
+#[derive(Default)]
+struct Effects {
+    outbox: bool,
+    status: bool,
+    change: Option<ChangeSet>,
+}
+
+impl Effects {
+    fn status() -> Self {
+        Self {
+            status: true,
+            ..Self::default()
+        }
+    }
+}
+
+fn store_of(phase: &mut Phase) -> Result<&mut Store, HaloError> {
+    match phase {
+        Phase::NoVault { store } | Phase::Locked { store, .. } => Ok(store),
+        Phase::Unlocked { repo, .. } => Ok(repo.store_mut()),
+        Phase::Swapping => Err(HaloError::unexpected("The vault is changing state.")),
+    }
+}
+
+fn st(e: StoreError) -> HaloError {
+    HaloError::from_store(e)
+}
+
+pub(crate) fn phase_of(store: &Store) -> Result<SyncPhase, StoreError> {
+    Ok(store
+        .meta_get(META_PHASE)?
+        .map(|b| SyncPhase::decode(&b))
+        .unwrap_or(SyncPhase::Off))
+}
+
+fn set_phase(store: &mut Store, phase: SyncPhase) -> Result<(), StoreError> {
+    store.meta_set(META_PHASE, phase.encode().as_bytes())
+}
+
+fn enabled(store: &Store) -> Result<bool, StoreError> {
+    Ok(phase_of(store)? != SyncPhase::Off)
+}
+
+fn header_dirty(store: &Store) -> Result<bool, StoreError> {
+    Ok(store.meta_get(META_HEADER_DIRTY)?.is_some())
+}
+
+/// A local passphrase or Recovery Key change: the header must upload.
+pub(crate) fn header_edited(store: &mut Store) -> Result<(), StoreError> {
+    if enabled(store)? {
+        store.meta_set(META_HEADER_DIRTY, b"1")?;
+    }
+    Ok(())
+}
+
+fn set_notice(store: &mut Store, text: &str) -> Result<(), StoreError> {
+    store.meta_set(META_NOTICE, text.as_bytes())
+}
+
+/// Forgets every server version, the engine state and waiting remote
+/// records, and queues everything (spec §4 `reset_sync_state`).
+fn reset(store: &mut Store, has_vault: bool) -> Result<(), StoreError> {
+    store.clear_versions()?;
+    store.clear_inbox()?;
+    for key in [
+        META_ENGINE_STATE,
+        META_REMOTE_HEADER,
+        META_REMOTE_HEADER_VERSION,
+        META_HEADER_VERSION,
+    ] {
+        store.meta_remove(key)?;
+    }
+    store.mark_all_dirty(now_ms())?;
+    if has_vault {
+        store.meta_set(META_HEADER_DIRTY, b"1")?;
+    } else {
+        store.meta_remove(META_HEADER_DIRTY)?;
+    }
+    Ok(())
+}
+
+/// `<YYYYMMDDTHHMMSSZ>` for a Unix-milliseconds time (UTC).
+fn stamp(now_ms: i64) -> String {
+    let secs = now_ms.div_euclid(1000);
+    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
+    // Civil-from-days (Howard Hinnant's algorithm).
+    let z = days + 719_468;
+    let era = z.div_euclid(146_097);
+    let doe = z - era * 146_097;
+    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
+    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
+    let mp = (5 * doy + 2) / 153;
+    let d = doy - (153 * mp + 2) / 5 + 1;
+    let m = if mp < 10 { mp + 3 } else { mp - 9 };
+    let y = yoe + era * 400 + i64::from(m <= 2);
+    format!(
+        "{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z",
+        rem / 3600,
+        rem % 3600 / 60,
+        rem % 60
+    )
+}
+
+/// Copies the database aside before a step that replaces or rewrites data:
+/// `snapshots/halo-snapshot-<stamp>-presync.sqlite`.
+fn presync_snapshot(store: &Store, data_dir: &Path) -> Result<(), HaloError> {
+    let dir = data_dir.join("snapshots");
+    let base = format!("{}-presync", stamp(now_ms()));
+    // Never overwrite an earlier snapshot taken in the same second.
+    let mut name = base.clone();
+    let mut n = 2;
+    while dir
+        .join(format!("{}{name}.sqlite", halo_core_store::SNAPSHOT_PREFIX))
+        .exists()
+    {
+        name = format!("{base}-{n}");
+        n += 1;
+    }
+    store.snapshot_to(&dir, &name).map(|_| ()).map_err(st)
+}
+
+fn remote_header(store: &Store) -> Result<Option<(VaultHeader, Vec<u8>)>, HaloError> {
+    let Some(bytes) = store.meta_get(META_REMOTE_HEADER).map_err(st)? else {
+        return Ok(None);
+    };
+    let header = VaultHeader::from_json(&bytes).map_err(HaloError::from_vault)?;
+    let version = store
+        .meta_get(META_REMOTE_HEADER_VERSION)
+        .map_err(st)?
+        .unwrap_or_default();
+    Ok(Some((header, version)))
+}
+
+/// Makes `remote` this device's header: same vault, verified by the caller.
+fn adopt_header(store: &mut Store, remote: &VaultHeader, version: &[u8]) -> Result<(), StoreError> {
+    store.meta_set(META_HEADER, &remote.to_json())?;
+    store.meta_set(META_HEADER_VERSION, version)?;
+    store.meta_remove(META_HEADER_DIRTY)?;
+    store.meta_remove(META_REMOTE_HEADER)?;
+    store.meta_remove(META_REMOTE_HEADER_VERSION)
+}
+
+/// Runs inside `HaloCore::install`, before the tree loads: purges old Trash,
+/// adopts a verified remote header that arrived while locked, and merges
+/// remote records that waited for the key.
+pub(crate) fn on_unlock(
+    repo: &mut Repository,
+    header: &mut VaultHeader,
+    now: i64,
+) -> Result<(), HaloError> {
+    if repo
+        .store()
+        .meta_get(META_RESTAMP_PENDING)
+        .map_err(st)?
+        .is_some()
+    {
+        // After a restore: the restored values must win when they meet
+        // newer copies from other devices (spec §7).
+        repo.reseal_all(None, now).map_err(HaloError::from_repo)?;
+        repo.store_mut()
+            .meta_remove(META_RESTAMP_PENDING)
+            .map_err(st)?;
+    }
+    repo.purge_trash(now).map_err(HaloError::from_repo)?;
+    if !enabled(repo.store()).map_err(st)? {
+        return Ok(());
+    }
+    if let Some((remote, version)) = remote_header(repo.store())? {
+        if remote.vault_id == header.vault_id {
+            if remote.verify_key(repo.key()).is_ok() {
+                if remote != *header {
+                    set_notice(
+                        repo.store_mut(),
+                        "The vault's passphrase was changed on another device.",
+                    )
+                    .map_err(st)?;
+                }
+                adopt_header(repo.store_mut(), &remote, &version).map_err(st)?;
+                *header = remote;
+            } else {
+                set_phase(
+                    repo.store_mut(),
+                    SyncPhase::Paused {
+                        reason: PauseReason::HeaderUnverified,
+                    },
+                )
+                .map_err(st)?;
+            }
+        }
+    }
+    if may_merge(repo.store())? {
+        repo.drain_inbox(now).map_err(HaloError::from_repo)?;
+    }
+    Ok(())
+}
+
+/// Remote records may be merged unless the zone holds another vault (or
+/// one that couldn't be verified).
+fn may_merge(store: &Store) -> Result<bool, HaloError> {
+    Ok(!matches!(
+        phase_of(store).map_err(st)?,
+        SyncPhase::Off
+            | SyncPhase::Paused {
+                reason: PauseReason::DifferentVault | PauseReason::HeaderUnverified
+            }
+    ))
+}
+
+/// Merges waiting remote records into the unlocked vault and refreshes the
+/// in-memory tree. Returns the ids queued and what changed.
+fn drain(phase: &mut Phase, now: i64) -> Result<(Vec<Uuid>, Option<ChangeSet>), HaloError> {
+    let Phase::Unlocked {
+        repo,
+        tree,
+        credentials,
+        status,
+        ..
+    } = phase
+    else {
+        return Ok((Vec::new(), None));
+    };
+    if !may_merge(repo.store())? {
+        return Ok((Vec::new(), None));
+    }
+    let report = repo.drain_inbox(now).map_err(HaloError::from_repo)?;
+    if report.changed.is_empty() && report.queued.is_empty() && report.quarantined == 0 {
+        return Ok((report.queued, None));
+    }
+    reload(repo, tree, credentials, status, now)?;
+    let change = ChangeSet {
+        nodes: report.changed.iter().map(Uuid::to_string).collect(),
+        structure: true,
+        credentials: true,
+        vault: false,
+    };
+    Ok((report.queued, Some(change)))
+}
+
+fn reload(
+    repo: &mut Repository,
+    tree: &mut halo_core_model::Tree,
+    credentials: &mut std::collections::BTreeMap<Uuid, halo_core_model::Credential>,
+    status: &mut crate::halo_core::CoreStatus,
+    now: i64,
+) -> Result<(), HaloError> {
+    let loaded = repo.load_tree(now).map_err(HaloError::from_repo)?;
+    let creds = repo.load_credentials(now).map_err(HaloError::from_repo)?;
+    *tree = loaded.tree;
+    *credentials = creds.credentials.into_iter().map(|c| (c.id, c)).collect();
+    status.quarantined = repo.store().quarantine_count().map_err(st)?;
+    status.unreadable = (loaded.unreadable + creds.unreadable) as u32;
+    status.newer_schema = (loaded.newer_schema + creds.newer_schema) as u32;
+    Ok(())
+}
+
+/// The core's own header, if a vault exists.
+fn local_header(phase: &Phase) -> Option<&VaultHeader> {
+    match phase {
+        Phase::Locked { header, .. } | Phase::Unlocked { header, .. } => Some(header),
+        _ => None,
+    }
+}
+
+/// A header arrived from the server (a fetch or a conflict). See spec §5.
+fn take_remote_header(
+    inner: &mut Inner,
+    envelope: &[u8],
+    version: &[u8],
+    fx: &mut Effects,
+) -> Result<(), HaloError> {
+    fx.status = true;
+    let remote = match VaultHeader::from_json(envelope) {
+        Ok(h) => h,
+        Err(_) => {
+            let store = store_of(&mut inner.phase)?;
+            return set_phase(
+                store,
+                SyncPhase::Paused {
+                    reason: PauseReason::HeaderUnverified,
+                },
+            )
+            .map_err(st);
+        }
+    };
+    if let Phase::NoVault { .. } = inner.phase {
+        // Joining: this device takes the iCloud vault and becomes Locked.
+        let Phase::NoVault { mut store } = std::mem::replace(&mut inner.phase, Phase::Swapping)
+        else {
+            unreachable!()
+        };
+        let result = adopt_header(&mut store, &remote, version)
+            .and_then(|_| set_phase(&mut store, SyncPhase::Active));
+        if let Err(e) = result {
+            inner.phase = Phase::NoVault { store };
+            return Err(st(e));
+        }
+        inner.phase = Phase::Locked {
+            store,
+            header: remote,
+        };
+        fx.change = Some(ChangeSet {
+            structure: true,
+            vault: true,
+            ..ChangeSet::default()
+        });
+        return Ok(());
+    }
+    let local = local_header(&inner.phase).cloned().expect("a vault exists");
+    let known = store_of(&mut inner.phase)?
+        .meta_get(META_HEADER_VERSION)
+        .map_err(st)?;
+    if known.as_deref() == Some(version) {
+        // Our own save coming back in a fetch: nothing new, and a local
+        // change still waiting to upload must not be undone.
+        return Ok(());
+    }
+    let uploading =
+        phase_of(store_of(&mut inner.phase)?).map_err(st)? == SyncPhase::UploadingHeader;
+    if remote.vault_id != local.vault_id {
+        let store = store_of(&mut inner.phase)?;
+        store.meta_set(META_REMOTE_HEADER, envelope).map_err(st)?;
+        store
+            .meta_set(META_REMOTE_HEADER_VERSION, version)
+            .map_err(st)?;
+        return set_phase(
+            store,
+            SyncPhase::Paused {
+                reason: PauseReason::DifferentVault,
+            },
+        )
+        .map_err(st);
+    }
+    match &mut inner.phase {
+        Phase::Unlocked { repo, header, .. } => {
+            if remote == *header {
+                adopt_header(repo.store_mut(), &remote, version).map_err(st)?;
+            } else if remote.verify_key(repo.key()).is_ok() {
+                adopt_header(repo.store_mut(), &remote, version).map_err(st)?;
+                set_notice(
+                    repo.store_mut(),
+                    "The vault's passphrase was changed on another device.",
+                )
+                .map_err(st)?;
+                *header = remote;
+                fx.change = Some(ChangeSet {
+                    vault: true,
+                    ..ChangeSet::default()
+                });
+            } else {
+                return set_phase(
+                    repo.store_mut(),
+                    SyncPhase::Paused {
+                        reason: PauseReason::HeaderUnverified,
+                    },
+                )
+                .map_err(st);
+            }
+        }
+        Phase::Locked { store, header } => {
+            if remote == *header {
+                adopt_header(store, &remote, version).map_err(st)?;
+            } else {
+                // Verified on unlock, when the key is available.
+                store.meta_set(META_REMOTE_HEADER, envelope).map_err(st)?;
+                store
+                    .meta_set(META_REMOTE_HEADER_VERSION, version)
+                    .map_err(st)?;
+                store.meta_set(META_HEADER_VERSION, version).map_err(st)?;
+                store.meta_remove(META_HEADER_DIRTY).map_err(st)?;
+            }
+        }
+        _ => {}
+    }
+    if uploading {
+        // The zone already holds this vault (set up before): sync normally.
+        let store = store_of(&mut inner.phase)?;
+        set_phase(store, SyncPhase::Active).map_err(st)?;
+        store.mark_all_dirty(now_ms()).map_err(st)?;
+        fx.outbox = true;
+    }
+    Ok(())
+}
+
+/// The passive sync engine. Get it from [`HaloCore::sync`].
+#[derive(uniffi::Object)]
+pub struct SyncEngine {
+    core: Arc<HaloCore>,
+}
+
+impl SyncEngine {
+    /// Runs `f` under the core lock, then notifies (lock released).
+    fn with<R>(
+        &self,
+        f: impl FnOnce(&mut Inner, &Path) -> Result<(R, Effects), HaloError>,
+    ) -> Result<R, HaloError> {
+        let (result, fx) = {
+            let mut inner = self.core.lock_inner();
+            f(&mut inner, &self.core.data_dir)?
+        };
+        if let Some(change) = fx.change {
+            self.core.notify(change);
+        }
+        if fx.outbox {
+            self.core.outbox_changed();
+        }
+        if fx.status {
+            self.status_changed();
+        }
+        Ok(result)
+    }
+
+    fn status_changed(&self) {
+        let listener = self
+            .core
+            .sync_listener
+            .lock()
+            .unwrap_or_else(|e| e.into_inner())
+            .clone();
+        if let Some(listener) = listener {
+            listener.status_changed();
+        }
+    }
+
+    fn set_phase_to(&self, phase: SyncPhase) -> Result<(), HaloError> {
+        self.with(|inner, _| {
+            set_phase(store_of(&mut inner.phase)?, phase).map_err(st)?;
+            Ok(((), Effects::status()))
+        })
+    }
+}
+
+#[uniffi::export]
+impl HaloCore {
+    /// The sync engine for this core.
+    pub fn sync(self: Arc<Self>) -> Arc<SyncEngine> {
+        Arc::new(SyncEngine { core: self })
+    }
+}
+
+#[uniffi::export]
+impl SyncEngine {
+    pub fn status(&self) -> Result<SyncStatus, HaloError> {
+        self.with(|inner, _| {
+            let store = store_of(&mut inner.phase)?;
+            let status = SyncStatus {
+                phase: phase_of(store).map_err(st)?,
+                account: store
+                    .meta_get(META_ACCOUNT)
+                    .map_err(st)?
+                    .map(|b| String::from_utf8_lossy(&b).into_owned()),
+                pending: store.outbox_count().map_err(st)?
+                    + u32::from(header_dirty(store).map_err(st)?),
+                flagged: store
+                    .flagged()
+                    .map_err(st)?
+                    .iter()
+                    .map(Uuid::to_string)
+                    .collect(),
+                notice: store
+                    .meta_get(META_NOTICE)
+                    .map_err(st)?
+                    .map(|b| String::from_utf8_lossy(&b).into_owned()),
+            };
+            Ok((status, Effects::default()))
+        })
+    }
+
+    pub fn clear_notice(&self) -> Result<(), HaloError> {
+        self.with(|inner, _| {
+            store_of(&mut inner.phase)?
+                .meta_remove(META_NOTICE)
+                .map_err(st)?;
+            Ok(((), Effects::status()))
+        })
+    }
+
+    pub fn set_listener(&self, listener: Option<Arc<dyn SyncListener>>) {
+        *self
+            .core
+            .sync_listener
+            .lock()
+            .unwrap_or_else(|e| e.into_inner()) = listener;
+    }
+
+    /// Turns sync on for `account` (spec §5 "Turn on sync" and "Join").
+    /// Snapshots an existing vault first. The driver then fetches and calls
+    /// `initial_fetch_done`.
+    pub fn enable(&self, account: String) -> Result<(), HaloError> {
+        self.with(|inner, data_dir| {
+            let has_vault = local_header(&inner.phase).is_some();
+            let store = store_of(&mut inner.phase)?;
+            if has_vault {
+                presync_snapshot(store, data_dir)?;
+            }
+            reset(store, has_vault).map_err(st)?;
+            store
+                .meta_set(META_ACCOUNT, account.as_bytes())
+                .map_err(st)?;
+            set_phase(store, SyncPhase::AwaitingFirstFetch).map_err(st)?;
+            Ok(((), Effects::status()))
+        })
+    }
+
+    /// Turns sync off and forgets all sync state. Local data is untouched
+    /// (this is also "Keep this vault on this device only").
+    pub fn disable(&self) -> Result<(), HaloError> {
+        self.with(|inner, _| {
+            let has_vault = local_header(&inner.phase).is_some();
+            let store = store_of(&mut inner.phase)?;
+            reset(store, has_vault).map_err(st)?;
+            store.meta_remove(META_ACCOUNT).map_err(st)?;
+            set_phase(store, SyncPhase::Off).map_err(st)?;
+            Ok(((), Effects::status()))
+        })
+    }
+
+    /// The first fetch after `enable` (or `use_account`/`upload_again`)
+    /// finished. Decides what happens next (spec §5).
+    pub fn initial_fetch_done(&self) -> Result<FetchOutcome, HaloError> {
+        self.with(|inner, _| {
+            let mut fx = Effects::status();
+            let has_vault = local_header(&inner.phase).is_some();
+            let store = store_of(&mut inner.phase)?;
+            let outcome = match phase_of(store).map_err(st)? {
+                SyncPhase::AwaitingFirstFetch => match remote_header(store)? {
+                    _ if !has_vault => {
+                        // A header would have made this device Locked.
+                        reset(store, false).map_err(st)?;
+                        store.meta_remove(META_ACCOUNT).map_err(st)?;
+                        set_phase(store, SyncPhase::Off).map_err(st)?;
+                        FetchOutcome::NoVaultInICloud
+                    }
+                    None => {
+                        store.meta_set(META_HEADER_DIRTY, b"1").map_err(st)?;
+                        set_phase(store, SyncPhase::UploadingHeader).map_err(st)?;
+                        fx.outbox = true;
+                        FetchOutcome::Uploading
+                    }
+                    Some(_) => FetchOutcome::DifferentVault,
+                },
+                SyncPhase::Active if !has_vault => FetchOutcome::NotWaiting,
+                SyncPhase::Active => FetchOutcome::Active,
+                SyncPhase::Paused {
+                    reason: PauseReason::DifferentVault,
+                } => FetchOutcome::DifferentVault,
+                _ => FetchOutcome::NotWaiting,
+            };
+            Ok((outcome, fx))
+        })
+    }
+
+    /// Changes to register with the engine as pending saves or deletes.
+    pub fn pending_changes(&self, limit: u32) -> Result<Vec<PendingChange>, HaloError> {
+        self.with(|inner, _| {
+            let store = store_of(&mut inner.phase)?;
+            let mut ids = Vec::new();
+            if store.meta_get(META_RESTAMP_PENDING).map_err(st)?.is_some() {
+                // Nothing uploads until a restored vault is re-stamped on unlock.
+                return Ok((ids, Effects::default()));
+            }
+            let phase = phase_of(store).map_err(st)?;
+            if matches!(phase, SyncPhase::UploadingHeader | SyncPhase::Active)
+                && header_dirty(store).map_err(st)?
+            {
+                ids.push(PendingChange {
+                    id: HEADER_RECORD_ID.to_owned(),
+                    delete: false,
+                });
+            }
+            if phase == SyncPhase::Active {
+                for id in store.outbox(limit).map_err(st)? {
+                    if store.in_inbox(id).map_err(st)? {
+                        continue;
+                    }
+                    if let Some(row) = store.get(id).map_err(st)? {
+                        ids.push(PendingChange {
+                            id: id.to_string(),
+                            delete: row.deleted,
+                        });
+                    }
+                }
+            }
+            Ok((ids, Effects::default()))
+        })
+    }
+
+    /// The record to send for `id`, or `None` when it no longer needs sending.
+    pub fn outgoing(&self, id: String) -> Result<Option<OutgoingRecord>, HaloError> {
+        self.with(|inner, _| {
+            let header = local_header(&inner.phase).cloned();
+            let store = store_of(&mut inner.phase)?;
+            let phase = phase_of(store).map_err(st)?;
+            if store.meta_get(META_RESTAMP_PENDING).map_err(st)?.is_some() {
+                return Ok((None, Effects::default()));
+            }
+            if id == HEADER_RECORD_ID {
+                let ready = matches!(phase, SyncPhase::UploadingHeader | SyncPhase::Active)
+                    && header_dirty(store).map_err(st)?;
+                let record = match header {
+                    Some(h) if ready => Some(OutgoingRecord {
+                        id,
+                        record_type: RTYPE_VAULT_HEADER.to_owned(),
+                        schema: 1,
+                        version: store.meta_get(META_HEADER_VERSION).map_err(st)?,
+                        envelope: h.to_json(),
+                        deleted: false,
+                        generation: 0,
+                    }),
+                    _ => None,
+                };
+                return Ok((record, Effects::default()));
+            }
+            if phase != SyncPhase::Active {
+                return Ok((None, Effects::default()));
+            }
+            let uuid = parse_id(&id)?;
+            let entry = store.outbox_entry(uuid).map_err(st)?;
+            let record = match (entry, store.get(uuid).map_err(st)?) {
+                (Some(e), Some(row)) if !e.flagged && !store.in_inbox(uuid).map_err(st)? => {
+                    Some(OutgoingRecord {
+                        id,
+                        record_type: row.rtype,
+                        schema: row.schema,
+                        version: row.version,
+                        envelope: row.envelope,
+                        deleted: row.deleted,
+                        generation: e.generation,
+                    })
+                }
+                _ => None,
+            };
+            Ok((record, Effects::default()))
+        })
+    }
+
+    /// Records fetched from the server. Merged now if the vault is unlocked,
+    /// otherwise on unlock.
+    pub fn apply_remote(&self, records: Vec<RemoteRecord>) -> Result<ApplyReport, HaloError> {
+        self.with(|inner, _| {
+            let mut fx = Effects::default();
+            for r in &records {
+                if r.record_type == RTYPE_VAULT_HEADER {
+                    take_remote_header(inner, &r.envelope, &r.version, &mut fx)?;
+                    continue;
+                }
+                let row = InboxRow {
+                    id: parse_id(&r.id)?,
+                    rtype: r.record_type.clone(),
+                    schema: r.schema,
+                    envelope: r.envelope.clone(),
+                    version: r.version.clone(),
+                };
+                store_of(&mut inner.phase)?.inbox_put(&row).map_err(st)?;
+            }
+            let (queued, change) = drain(&mut inner.phase, now_ms())?;
+            let report = ApplyReport {
+                requeued: queued.iter().map(Uuid::to_string).collect(),
+                changed: change.is_some() || fx.change.is_some(),
+            };
+            fx.outbox |= !queued.is_empty();
+            if fx.change.is_none() {
+                fx.change = change;
+            }
+            Ok((report, fx))
+        })
+    }
+
+    /// Records deleted on the server: removed here too (spec §4 "Purge").
+    pub fn remote_deleted(&self, ids: Vec<String>) -> Result<ApplyReport, HaloError> {
+        self.with(|inner, _| {
+            let now = now_ms();
+            let mut removed = Vec::new();
+            for id in ids.iter().filter(|id| id.as_str() != HEADER_RECORD_ID) {
+                let uuid = parse_id(id)?;
+                let store = store_of(&mut inner.phase)?;
+                if store.get(uuid).map_err(st)?.is_some() {
+                    removed.push(id.clone());
+                }
+                store.remove_record(uuid).map_err(st)?;
+            }
+            let mut fx = Effects::status();
+            if !removed.is_empty() {
+                if let Phase::Unlocked {
+                    repo,
+                    tree,
+                    credentials,
+                    status,
+                    ..
+                } = &mut inner.phase
+                {
+                    reload(repo, tree, credentials, status, now)?;
+                    fx.change = Some(ChangeSet {
+                        nodes: removed.clone(),
+                        structure: true,
+                        credentials: true,
+                        vault: false,
+                    });
+                }
+            }
+            let report = ApplyReport {
+                requeued: Vec::new(),
+                changed: !removed.is_empty(),
+            };
+            Ok((report, fx))
+        })
+    }
+
+    /// The server saved `id`. Returns true if it was edited again meanwhile
+    /// (still dirty: keep it pending).
+    pub fn push_succeeded(
+        &self,
+        id: String,
+        version: Vec<u8>,
+        generation: u64,
+    ) -> Result<bool, HaloError> {
+        self.with(|inner, _| {
+            let store = store_of(&mut inner.phase)?;
+            if id == HEADER_RECORD_ID {
+                store.meta_set(META_HEADER_VERSION, &version).map_err(st)?;
+                store.meta_remove(META_HEADER_DIRTY).map_err(st)?;
+                let mut fx = Effects::status();
+                if phase_of(store).map_err(st)? == SyncPhase::UploadingHeader {
+                    // This vault is now the zone's: everything may follow.
+                    store.mark_all_dirty(now_ms()).map_err(st)?;
+                    set_phase(store, SyncPhase::Active).map_err(st)?;
+                    fx.outbox = true;
+                }
+                return Ok((false, fx));
+            }
+            let dirty = store
+                .push_succeeded(parse_id(&id)?, &version, generation)
+                .map_err(st)?;
+            Ok((dirty, Effects::status()))
+        })
+    }
+
+    /// The server deleted `id` as asked (or never had it). Returns true if
+    /// it was written again meanwhile (still dirty: register a save).
+    pub fn delete_succeeded(&self, id: String) -> Result<bool, HaloError> {
+        self.with(|inner, _| {
+            let dirty = store_of(&mut inner.phase)?
+                .delete_succeeded(parse_id(&id)?)
+                .map_err(st)?;
+            Ok((dirty, Effects::status()))
+        })
+    }
+
+    /// The save of `id` failed because the server has a newer copy. Merges
+    /// with it (now, or on unlock); the driver then queues `id` again.
+    pub fn resolve_conflict(&self, id: String, server: RemoteRecord) -> Result<(), HaloError> {
+        self.with(|inner, _| {
+            let mut fx = Effects::status();
+            if id == HEADER_RECORD_ID {
+                take_remote_header(inner, &server.envelope, &server.version, &mut fx)?;
+                return Ok(((), fx));
+            }
+            let uuid = parse_id(&id)?;
+            let store = store_of(&mut inner.phase)?;
+            store.note_conflict(uuid).map_err(st)?;
+            store
+                .inbox_put(&InboxRow {
+                    id: uuid,
+                    rtype: server.record_type.clone(),
+                    schema: server.schema,
+                    envelope: server.envelope.clone(),
+                    version: server.version.clone(),
+                })
+                .map_err(st)?;
+            let (queued, change) = drain(&mut inner.phase, now_ms())?;
+            fx.outbox = !queued.is_empty();
+            fx.change = change;
+            Ok(((), fx))
+        })
+    }
+
+    /// The server doesn't know `id` (`unknownItem`): send it as new.
+    pub fn record_gone(&self, id: String) -> Result<(), HaloError> {
+        self.with(|inner, _| {
+            let store = store_of(&mut inner.phase)?;
+            if id == HEADER_RECORD_ID {
+                store.meta_remove(META_HEADER_VERSION).map_err(st)?;
+                store.meta_set(META_HEADER_DIRTY, b"1").map_err(st)?;
+                return Ok(((), Effects::default()));
+            }
+            let uuid = parse_id(&id)?;
+            match store.get(uuid).map_err(st)? {
+                Some(row) if row.deleted => store.remove_record(uuid).map_err(st)?,
+                Some(_) => {
+                    store.set_version(uuid, None).map_err(st)?;
+                    store.requeue(uuid, now_ms()).map_err(st)?;
+                }
+                None => {}
+            }
+            Ok(((), Effects::default()))
+        })
+    }
+
+    pub fn save_engine_state(&self, bytes: Vec<u8>) -> Result<(), HaloError> {
+        self.with(|inner, _| {
+            store_of(&mut inner.phase)?
+                .meta_set(META_ENGINE_STATE, &bytes)
+                .map_err(st)?;
+            Ok(((), Effects::default()))
+        })
+    }
+
+    pub fn load_engine_state(&self) -> Result<Option<Vec<u8>>, HaloError> {
+        self.with(|inner, _| {
+            let bytes = store_of(&mut inner.phase)?
+                .meta_get(META_ENGINE_STATE)
+                .map_err(st)?;
+            Ok((bytes, Effects::default()))
+        })
+    }
+
+    /// Forgets versions, engine state and waiting records; queues everything.
+    pub fn reset_sync_state(&self) -> Result<(), HaloError> {
+        self.with(|inner, _| {
+            let has_vault = local_header(&inner.phase).is_some();
+            reset(store_of(&mut inner.phase)?, has_vault).map_err(st)?;
+            Ok((
+                (),
+                Effects {
+                    outbox: true,
+                    status: true,
+                    change: None,
+                },
+            ))
+        })
+    }
+
+    /// The iCloud account at launch or after `accountChange`. Pauses on a
+    /// sign-out or a different account (spec §5 "iCloud account changes").
+    pub fn account_changed(&self, account: Option<String>) -> Result<AccountCheck, HaloError> {
+        self.with(|inner, _| {
+            let store = store_of(&mut inner.phase)?;
+            let phase = phase_of(store).map_err(st)?;
+            if phase == SyncPhase::Off {
+                return Ok((AccountCheck::Disabled, Effects::default()));
+            }
+            let bound = store.meta_get(META_ACCOUNT).map_err(st)?;
+            let check = match account {
+                None => {
+                    set_phase(
+                        store,
+                        SyncPhase::Paused {
+                            reason: PauseReason::NoAccount,
+                        },
+                    )
+                    .map_err(st)?;
+                    AccountCheck::SignedOut
+                }
+                Some(a) if bound.as_deref() == Some(a.as_bytes()) => {
+                    if matches!(
+                        phase,
+                        SyncPhase::Paused {
+                            reason: PauseReason::NoAccount | PauseReason::AccountChanged
+                        }
+                    ) {
+                        set_phase(store, SyncPhase::AwaitingFirstFetch).map_err(st)?;
+                    }
+                    AccountCheck::Same
+                }
+                Some(_) => {
+                    set_phase(
+                        store,
+                        SyncPhase::Paused {
+                            reason: PauseReason::AccountChanged,
+                        },
+                    )
+                    .map_err(st)?;
+                    AccountCheck::Different
+                }
+            };
+            Ok((check, Effects::status()))
+        })
+    }
+
+    /// The user confirmed syncing with a newly signed-in account.
+    pub fn use_account(&self, account: String) -> Result<(), HaloError> {
+        self.enable(account)
+    }
+
+    /// `fetchedDatabaseChanges` reported the `Vault` zone deleted.
+    pub fn zone_deleted(&self) -> Result<(), HaloError> {
+        self.set_phase_to(SyncPhase::Paused {
+            reason: PauseReason::ZoneDeleted,
+        })
+    }
+
+    /// After the zone was deleted: upload this vault again from scratch.
+    pub fn upload_again(&self) -> Result<(), HaloError> {
+        self.with(|inner, _| {
+            let has_vault = local_header(&inner.phase).is_some();
+            let store = store_of(&mut inner.phase)?;
+            reset(store, has_vault).map_err(st)?;
+            set_phase(store, SyncPhase::AwaitingFirstFetch).map_err(st)?;
+            Ok(((), Effects::status()))
+        })
+    }
+
+    /// Lets a flagged record try uploading again.
+    pub fn retry_flagged(&self, id: String) -> Result<(), HaloError> {
+        self.with(|inner, _| {
+            store_of(&mut inner.phase)?
+                .unflag(parse_id(&id)?)
+                .map_err(st)?;
+            Ok((
+                (),
+                Effects {
+                    outbox: true,
+                    status: true,
+                    change: None,
+                },
+            ))
+        })
+    }
+
+    /// Two vaults: replace this device's vault with the iCloud one. The
+    /// local data is snapshotted first; the vault is then Locked and opens
+    /// with the iCloud vault's passphrase or Recovery Key.
+    pub fn use_remote_vault(&self) -> Result<(), HaloError> {
+        self.with(|inner, data_dir| {
+            let store = store_of(&mut inner.phase)?;
+            if phase_of(store).map_err(st)?
+                != (SyncPhase::Paused {
+                    reason: PauseReason::DifferentVault,
+                })
+            {
+                return Err(HaloError::invalid("iCloud doesn't hold a different vault."));
+            }
+            let (remote, version) = remote_header(store)?
+                .ok_or_else(|| HaloError::invalid("iCloud's vault hasn't arrived yet."))?;
+            presync_snapshot(store, data_dir)?;
+            let mut store = match std::mem::replace(&mut inner.phase, Phase::Swapping) {
+                Phase::Locked { store, .. } => store,
+                Phase::Unlocked { repo, .. } => repo.into_store(),
+                other => {
+                    inner.phase = other;
+                    return Err(HaloError::unexpected("The vault is changing state."));
+                }
+            };
+            let result = store
+                .clear_vault_data()
+                .and_then(|_| adopt_header(&mut store, &remote, &version))
+                .and_then(|_| set_phase(&mut store, SyncPhase::Active));
+            inner.phase = Phase::Locked {
+                store,
+                header: remote,
+            };
+            result.map_err(st)?;
+            let fx = Effects {
+                status: true,
+                outbox: false,
+                change: Some(ChangeSet {
+                    structure: true,
+                    credentials: true,
+                    vault: true,
+                    ..ChangeSet::default()
+                }),
+            };
+            Ok(((), fx))
+        })
+    }
+
+    /// Two vaults: re-encrypts every item on this device into the iCloud
+    /// vault, unlocking it with its passphrase (or Recovery Key when
+    /// `is_recovery_key`). Slow (key derivation). Returns the iCloud vault's
+    /// key so Swift can replace the Keychain item.
+    pub fn copy_into_remote_vault(
+        &self,
+        secret: String,
+        is_recovery_key: bool,
+    ) -> Result<KeyHandoff, HaloError> {
+        let (remote, version) = self.with(|inner, _| {
+            if !matches!(inner.phase, Phase::Unlocked { .. }) {
+                return Err(HaloError::locked());
+            }
+            let store = store_of(&mut inner.phase)?;
+            if phase_of(store).map_err(st)?
+                != (SyncPhase::Paused {
+                    reason: PauseReason::DifferentVault,
+                })
+            {
+                return Err(HaloError::invalid("iCloud doesn't hold a different vault."));
+            }
+            let remote = remote_header(store)?
+                .ok_or_else(|| HaloError::invalid("iCloud's vault hasn't arrived yet."))?;
+            Ok((remote, Effects::default()))
+        })?;
+        let mut secret = secret;
+        let key = if is_recovery_key {
+            let parsed = RecoveryKey::parse(&secret);
+            secret.zeroize();
+            remote.unlock_with_recovery(&parsed.map_err(HaloError::from_vault)?)
+        } else {
+            let k = remote.unlock_with_passphrase(&secret);
+            secret.zeroize();
+            k
+        }
+        .map_err(HaloError::from_vault)?;
+        let handoff = KeyHandoff {
+            bytes: key.as_bytes().to_vec(),
+        };
+        self.with(move |inner, data_dir| {
+            let now = now_ms();
+            let Phase::Unlocked { repo, .. } = &mut inner.phase else {
+                return Err(HaloError::locked());
+            };
+            presync_snapshot(repo.store(), data_dir)?;
+            repo.reseal_all(Some((&key, remote.key_id)), now)
+                .map_err(HaloError::from_repo)?;
+            let Phase::Unlocked {
+                repo,
+                tree,
+                credentials,
+                status,
+                ..
+            } = std::mem::replace(&mut inner.phase, Phase::Swapping)
+            else {
+                unreachable!()
+            };
+            let mut store = repo.into_store();
+            let adopted = adopt_header(&mut store, &remote, &version)
+                .and_then(|_| set_phase(&mut store, SyncPhase::Active));
+            let mut repo = Repository::new_verified(store, key, remote.key_id);
+            let (mut tree, mut credentials, mut status) = (tree, credentials, status);
+            let loaded = adopted.map_err(st).and_then(|_| {
+                repo.drain_inbox(now).map_err(HaloError::from_repo)?;
+                reload(&mut repo, &mut tree, &mut credentials, &mut status, now)
+            });
+            inner.phase = Phase::Unlocked {
+                repo,
+                header: remote,
+                tree,
+                credentials,
+                status,
+            };
+            loaded?;
+            let fx = Effects {
+                status: true,
+                outbox: true,
+                change: Some(ChangeSet {
+                    structure: true,
+                    credentials: true,
+                    vault: true,
+                    ..ChangeSet::default()
+                }),
+            };
+            Ok((handoff, fx))
+        })
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn stamps_are_utc_and_sortable() {
+        assert_eq!(stamp(0), "19700101T000000Z");
+        assert_eq!(stamp(1_793_534_400_000), "20261101T120000Z");
+        assert_eq!(stamp(951_782_400_000), "20000229T000000Z");
+    }
+
+    #[test]
+    fn phases_round_trip_through_meta() {
+        for p in [
+            SyncPhase::Off,
+            SyncPhase::AwaitingFirstFetch,
+            SyncPhase::UploadingHeader,
+            SyncPhase::Active,
+            SyncPhase::Paused {
+                reason: PauseReason::NoAccount,
+            },
+            SyncPhase::Paused {
+                reason: PauseReason::AccountChanged,
+            },
+            SyncPhase::Paused {
+                reason: PauseReason::DifferentVault,
+            },
+            SyncPhase::Paused {
+                reason: PauseReason::HeaderUnverified,
+            },
+            SyncPhase::Paused {
+                reason: PauseReason::ZoneDeleted,
+            },
+        ] {
+            assert_eq!(SyncPhase::decode(p.encode().as_bytes()), p);
+        }
+    }
+}
```

- [ ] **Step 2: Run the new unit tests.**

Run: `cargo test -p halo-ffi sync::`
Expected: `stamps_are_utc_and_sortable` and `phases_round_trip_through_meta` pass.

- [ ] **Step 3: Run the gate, then commit.**

```bash
git add -A
git commit -m "feat(ffi): SyncEngine for the CloudKit driver: phases, header, join, two vaults, accounts"
```

### Task 6: End-to-end sync tests, spec deviations, Swift API record

**Files:**
- Create: `crates/ffi/src/sync_e2e.rs`, `docs/superpowers/plans/2026-11-01-halo-ffi-sync-swift-api.txt`
- Modify: `crates/ffi/src/lib.rs`, `docs/superpowers/specs/2026-11-01-halo-icloud-sync-design.md`

**Interfaces:**
- Consumes: Task 5's `SyncEngine`.
- Produces: the Swift API record that Plan F2 builds against.

The fake server keeps a change tag per record. It refuses a save whose version isn't the current tag (`Conflict` with the server copy), refuses a save with a version for a record it doesn't have (`Gone`), and serves a change feed by sequence number. `Device::send` behaves like `CKSyncEngine`:
- it sends deletes without asking for a record;
- it asks `outgoing` for saves;
- it handles conflicts, `unknownItem` and acknowledgements.

- [ ] **Step 1: Apply the diff.**

```diff
diff --git a/crates/ffi/src/lib.rs b/crates/ffi/src/lib.rs
index 1de3a51..88ad6d7 100644
--- a/crates/ffi/src/lib.rs
+++ b/crates/ffi/src/lib.rs
@@ -15,6 +15,8 @@ mod keys;
 mod rdp;
 mod session;
 mod sync;
+#[cfg(test)]
+mod sync_e2e;
 mod tree;
 
 pub use credentials::{CredKindTag, CredentialInput, CredentialRow, CredentialUpdate, SecretInput};
diff --git a/crates/ffi/src/sync_e2e.rs b/crates/ffi/src/sync_e2e.rs
new file mode 100644
index 0000000..ef49148
--- /dev/null
+++ b/crates/ffi/src/sync_e2e.rs
@@ -0,0 +1,653 @@
+//! End-to-end sync between several `HaloCore`s through an in-memory server
+//! that behaves like a CloudKit zone: change tags, conflicts on stale tags,
+//! `unknownItem`, and a change feed (spec 2026-11-01 §8).
+
+use std::collections::BTreeMap;
+use std::path::Path;
+use std::sync::{Arc, Mutex};
+
+use halo_core_model::{Credential, Node};
+use halo_core_vault::KdfParams;
+use uuid::Uuid;
+
+use crate::sync::{
+    AccountCheck, FetchOutcome, PauseReason, RemoteRecord, SyncEngine, SyncListener, SyncPhase,
+    HEADER_RECORD_ID,
+};
+use crate::{CredentialInput, CredentialUpdate, HaloCore, Position, SecretInput, VaultState};
+
+#[derive(Default)]
+struct Server {
+    seq: u64,
+    /// id -> (record, change tag, seq of last change)
+    records: BTreeMap<String, (RemoteRecord, u64, u64)>,
+    /// id -> seq of deletion
+    deleted: BTreeMap<String, u64>,
+}
+
+enum Saved {
+    Ok(Vec<u8>),
+    Conflict(RemoteRecord),
+    Gone,
+}
+
+impl Server {
+    fn tag(t: u64) -> Vec<u8> {
+        format!("tag-{t}").into_bytes()
+    }
+
+    fn save(
+        &mut self,
+        id: &str,
+        rtype: &str,
+        schema: u32,
+        env: &[u8],
+        version: Option<&[u8]>,
+    ) -> Saved {
+        self.seq += 1;
+        let current = self.records.get(id).map(|(r, t, _)| (r.clone(), *t));
+        match (current, version) {
+            (Some((server, t)), v) if v != Some(&Self::tag(t)[..]) => {
+                self.seq -= 1;
+                Saved::Conflict(server)
+            }
+            (None, Some(_)) => {
+                self.seq -= 1;
+                Saved::Gone
+            }
+            (current, _) => {
+                let t = current.map(|(_, t)| t + 1).unwrap_or(1);
+                let record = RemoteRecord {
+                    id: id.to_owned(),
+                    record_type: rtype.to_owned(),
+                    schema,
+                    version: Self::tag(t),
+                    envelope: env.to_vec(),
+                };
+                self.records.insert(id.to_owned(), (record, t, self.seq));
+                self.deleted.remove(id);
+                Saved::Ok(Self::tag(t))
+            }
+        }
+    }
+
+    fn delete(&mut self, id: &str) {
+        self.seq += 1;
+        if self.records.remove(id).is_some() {
+            self.deleted.insert(id.to_owned(), self.seq);
+        }
+    }
+
+    fn changes_since(&self, seen: u64) -> (Vec<RemoteRecord>, Vec<String>, u64) {
+        let mut saved: Vec<(u64, RemoteRecord)> = self
+            .records
+            .values()
+            .filter(|(_, _, s)| *s > seen)
+            .map(|(r, _, s)| (*s, r.clone()))
+            .collect();
+        saved.sort_by_key(|(s, _)| *s);
+        let deleted = self
+            .deleted
+            .iter()
+            .filter(|(_, s)| **s > seen)
+            .map(|(id, _)| id.clone())
+            .collect();
+        (
+            saved.into_iter().map(|(_, r)| r).collect(),
+            deleted,
+            self.seq,
+        )
+    }
+}
+
+/// One device: a core plus the bits of `CKSyncEngine` the driver relies on.
+struct Device {
+    _dir: tempfile::TempDir,
+    core: Arc<HaloCore>,
+    sync: Arc<SyncEngine>,
+    seen: u64,
+}
+
+impl Device {
+    fn new() -> Self {
+        let dir = tempfile::tempdir().unwrap();
+        let core = HaloCore::open_with_kdf(dir.path(), KdfParams::INSECURE_FOR_TESTS).unwrap();
+        let sync = core.clone().sync();
+        Self {
+            _dir: dir,
+            core,
+            sync,
+            seen: 0,
+        }
+    }
+
+    fn with_vault(passphrase: &str) -> Self {
+        let d = Self::new();
+        d.core.create_vault(passphrase.into()).unwrap();
+        d
+    }
+
+    fn dir(&self) -> &Path {
+        self._dir.path()
+    }
+
+    fn fetch(&mut self, server: &Server) {
+        let (saved, deleted, seq) = server.changes_since(self.seen);
+        if !saved.is_empty() {
+            self.sync.apply_remote(saved).unwrap();
+        }
+        if !deleted.is_empty() {
+            self.sync.remote_deleted(deleted).unwrap();
+        }
+        self.seen = seq;
+    }
+
+    fn send(&mut self, server: &mut Server) {
+        for _round in 0..10 {
+            let changes = self.sync.pending_changes(1000).unwrap();
+            if changes.is_empty() {
+                return;
+            }
+            let mut progressed = false;
+            for change in changes {
+                let id = change.id;
+                if change.delete {
+                    // CKSyncEngine sends deletes itself; it never asks for a record.
+                    server.delete(&id);
+                    self.sync.delete_succeeded(id).unwrap();
+                    progressed = true;
+                    continue;
+                }
+                let Some(out) = self.sync.outgoing(id.clone()).unwrap() else {
+                    continue;
+                };
+                progressed = true;
+                match server.save(
+                    &id,
+                    &out.record_type,
+                    out.schema,
+                    &out.envelope,
+                    out.version.as_deref(),
+                ) {
+                    Saved::Ok(tag) => {
+                        self.sync.push_succeeded(id, tag, out.generation).unwrap();
+                    }
+                    Saved::Conflict(current) => self.sync.resolve_conflict(id, current).unwrap(),
+                    Saved::Gone => self.sync.record_gone(id).unwrap(),
+                }
+            }
+            if !progressed {
+                return;
+            }
+        }
+        panic!("sending never settled");
+    }
+
+    /// One automatic sync: fetch, finish a first fetch, then send.
+    fn sync_with(&mut self, server: &mut Server) {
+        self.fetch(server);
+        self.sync.initial_fetch_done().unwrap();
+        self.send(server);
+    }
+
+    fn phase(&self) -> SyncPhase {
+        self.sync.status().unwrap().phase
+    }
+
+    fn nodes(&self) -> BTreeMap<Uuid, Node> {
+        self.core
+            .read(|tree, _| Ok(tree.iter().map(|n| (n.id, n.clone())).collect()))
+            .unwrap()
+    }
+
+    fn credentials(&self) -> BTreeMap<Uuid, Credential> {
+        self.core.read(|_, creds| Ok(creds.clone())).unwrap()
+    }
+
+    fn folder(&self, name: &str) -> String {
+        self.core
+            .create_folder(None, name.into(), Position::End)
+            .unwrap()
+    }
+}
+
+fn password(name: &str, pw: &str) -> CredentialInput {
+    CredentialInput {
+        name: name.into(),
+        username: "admin".into(),
+        domain: None,
+        secret: SecretInput::Password {
+            password: pw.into(),
+        },
+    }
+}
+
+fn record_ids(server: &Server) -> Vec<String> {
+    server.records.keys().cloned().collect()
+}
+
+/// A Mac with data turns sync on; an iPhone joins.
+fn mac_and_phone(server: &mut Server) -> (Device, Device) {
+    let mut mac = Device::with_vault("pw");
+    let prod = mac.folder("Prod");
+    mac.core
+        .create_host(
+            Some(prod),
+            "db01".into(),
+            "10.99.4.21".into(),
+            vec![crate::ProtocolTag::Ssh],
+            Position::End,
+        )
+        .unwrap();
+    mac.core
+        .create_credential(password("admin", "hunter2"))
+        .unwrap();
+    mac.sync.enable("acct-1".into()).unwrap();
+    mac.sync_with(server);
+    assert_eq!(mac.phase(), SyncPhase::Active);
+
+    let mut phone = Device::new();
+    phone.sync.enable("acct-1".into()).unwrap();
+    phone.sync_with(server);
+    assert_eq!(phone.core.state(), VaultState::Locked);
+    phone.core.unlock_with_passphrase("pw".into()).unwrap();
+    (mac, phone)
+}
+
+#[test]
+fn a_mac_uploads_its_vault_and_a_phone_joins_it() {
+    let mut server = Server::default();
+    let (mac, phone) = mac_and_phone(&mut server);
+    assert!(server.records.contains_key(HEADER_RECORD_ID));
+    assert_eq!(server.records.len(), 4, "header, folder, host, credential");
+    assert_eq!(phone.nodes(), mac.nodes());
+    assert_eq!(phone.credentials(), mac.credentials());
+    assert_eq!(phone.sync.status().unwrap().pending, 0);
+    assert_eq!(mac.sync.status().unwrap().pending, 0);
+    let snaps = std::fs::read_dir(mac.dir().join("snapshots"))
+        .unwrap()
+        .count();
+    assert_eq!(snaps, 1, "turning sync on snapshots the Mac first");
+}
+
+#[test]
+fn offline_edits_on_both_devices_converge() {
+    let mut server = Server::default();
+    let (mut mac, mut phone) = mac_and_phone(&mut server);
+    let prod = mac
+        .nodes()
+        .values()
+        .find(|n| n.name == "Prod")
+        .unwrap()
+        .id
+        .to_string();
+    let cred = mac.credentials().keys().next().unwrap().to_string();
+
+    // Both offline: the Mac renames the folder and changes the password;
+    // the phone sets the folder's notes and adds a folder.
+    mac.core.rename(prod.clone(), "Production".into()).unwrap();
+    mac.core
+        .update_credential(
+            cred.clone(),
+            CredentialUpdate {
+                name: None,
+                username: None,
+                domain: None,
+                clear_domain: false,
+                secret: Some(SecretInput::Password {
+                    password: "correct horse".into(),
+                }),
+            },
+        )
+        .unwrap();
+    phone
+        .core
+        .write(|repo, tree, _, now| {
+            let id = Uuid::parse_str(&prod).unwrap();
+            let mut n = tree.get(id).unwrap().clone();
+            n.notes = "racks 3-4".into();
+            repo.save_node(&n, now).unwrap();
+            tree.upsert(n);
+            Ok(((), crate::ChangeSet::default()))
+        })
+        .unwrap();
+    phone.folder("Lab");
+
+    // The phone sends first; the Mac then hits a conflict and merges.
+    phone.sync_with(&mut server);
+    mac.sync_with(&mut server);
+    phone.sync_with(&mut server);
+    mac.sync_with(&mut server);
+
+    assert_eq!(mac.nodes(), phone.nodes());
+    assert_eq!(mac.credentials(), phone.credentials());
+    let folder = &mac.nodes()[&Uuid::parse_str(&prod).unwrap()];
+    assert_eq!(
+        (folder.name.as_str(), folder.notes.as_str()),
+        ("Production", "racks 3-4")
+    );
+    assert!(mac.nodes().values().any(|n| n.name == "Lab"));
+    assert_eq!(mac.sync.status().unwrap().pending, 0);
+    assert_eq!(phone.sync.status().unwrap().pending, 0);
+}
+
+#[test]
+fn a_locked_device_merges_what_arrived_when_it_unlocks() {
+    let mut server = Server::default();
+    let (mut mac, mut phone) = mac_and_phone(&mut server);
+    phone.core.lock();
+    mac.folder("While locked");
+    mac.sync_with(&mut server);
+    phone.sync_with(&mut server);
+    assert_eq!(phone.core.state(), VaultState::Locked);
+    phone.core.unlock_with_passphrase("pw".into()).unwrap();
+    assert_eq!(phone.nodes(), mac.nodes());
+}
+
+#[test]
+fn deletes_and_trash_reach_the_other_device() {
+    let mut server = Server::default();
+    let (mut mac, mut phone) = mac_and_phone(&mut server);
+    let lab = mac.folder("Lab");
+    mac.sync_with(&mut server);
+    phone.sync_with(&mut server);
+    mac.core.trash_nodes(vec![lab.clone()]).unwrap();
+    mac.core.empty_trash().unwrap();
+    mac.sync_with(&mut server);
+    assert!(!server.records.contains_key(&lab));
+    phone.sync_with(&mut server);
+    assert_eq!(phone.nodes(), mac.nodes());
+    assert!(!phone.nodes().contains_key(&Uuid::parse_str(&lab).unwrap()));
+}
+
+#[test]
+fn a_device_with_another_vault_pauses_and_can_copy_its_items_in() {
+    let mut server = Server::default();
+    let (mut mac, _phone) = mac_and_phone(&mut server);
+    let mut ipad = Device::with_vault("ipad-pw");
+    let own = ipad.folder("iPad only");
+    ipad.sync.enable("acct-1".into()).unwrap();
+    ipad.fetch(&server);
+    assert_eq!(
+        ipad.sync.initial_fetch_done().unwrap(),
+        FetchOutcome::DifferentVault
+    );
+    assert_eq!(
+        ipad.phase(),
+        SyncPhase::Paused {
+            reason: PauseReason::DifferentVault
+        }
+    );
+    assert!(
+        ipad.sync.pending_changes(100).unwrap().is_empty(),
+        "nothing uploads"
+    );
+    let before = record_ids(&server);
+    ipad.send(&mut server);
+    assert_eq!(record_ids(&server), before);
+
+    assert_eq!(
+        ipad.sync
+            .copy_into_remote_vault("wrong".into(), false)
+            .unwrap_err()
+            .kind(),
+        crate::ErrorKind::WrongPassphrase
+    );
+    let key = ipad
+        .sync
+        .copy_into_remote_vault("pw".into(), false)
+        .unwrap();
+    assert_eq!(key.bytes.len(), 32);
+    assert_eq!(ipad.phase(), SyncPhase::Active);
+    ipad.sync_with(&mut server);
+    mac.sync_with(&mut server);
+    assert_eq!(ipad.nodes(), mac.nodes());
+    assert!(mac.nodes().contains_key(&Uuid::parse_str(&own).unwrap()));
+
+    // The iPad now opens with the shared vault's passphrase.
+    ipad.core.lock();
+    ipad.core.unlock_with_passphrase("pw".into()).unwrap();
+    let snaps = std::fs::read_dir(ipad.dir().join("snapshots"))
+        .unwrap()
+        .count();
+    assert_eq!(snaps, 2, "one when sync was turned on, one before copying");
+}
+
+#[test]
+fn a_device_can_switch_to_the_icloud_vault_instead() {
+    let mut server = Server::default();
+    let (mac, _phone) = mac_and_phone(&mut server);
+    let mut ipad = Device::with_vault("ipad-pw");
+    ipad.folder("iPad only");
+    ipad.sync.enable("acct-1".into()).unwrap();
+    ipad.sync_with(&mut server);
+    ipad.sync.use_remote_vault().unwrap();
+    assert_eq!(ipad.core.state(), VaultState::Locked);
+    ipad.core.unlock_with_passphrase("pw".into()).unwrap();
+    assert_eq!(ipad.nodes(), mac.nodes());
+}
+
+#[test]
+fn two_devices_racing_into_an_empty_zone_never_mix_vaults() {
+    let mut server = Server::default();
+    let mut a = Device::with_vault("a");
+    let mut b = Device::with_vault("b");
+    a.folder("A");
+    b.folder("B");
+    a.sync.enable("acct".into()).unwrap();
+    b.sync.enable("acct".into()).unwrap();
+    a.fetch(&server);
+    b.fetch(&server);
+    assert_eq!(
+        a.sync.initial_fetch_done().unwrap(),
+        FetchOutcome::Uploading
+    );
+    assert_eq!(
+        b.sync.initial_fetch_done().unwrap(),
+        FetchOutcome::Uploading
+    );
+    // Only the header is offered until it is confirmed.
+    let pending: Vec<String> = b
+        .sync
+        .pending_changes(100)
+        .unwrap()
+        .into_iter()
+        .map(|c| c.id)
+        .collect();
+    assert_eq!(pending, vec![HEADER_RECORD_ID]);
+    a.send(&mut server);
+    b.send(&mut server);
+    assert_eq!(
+        b.phase(),
+        SyncPhase::Paused {
+            reason: PauseReason::DifferentVault
+        }
+    );
+    let b_nodes: Vec<String> = b.nodes().keys().map(Uuid::to_string).collect();
+    assert!(b_nodes.iter().all(|id| !server.records.contains_key(id)));
+}
+
+#[test]
+fn a_passphrase_change_reaches_the_other_device() {
+    let mut server = Server::default();
+    let (mut mac, mut phone) = mac_and_phone(&mut server);
+    mac.core
+        .change_passphrase("pw".into(), "new-pw".into())
+        .unwrap();
+    mac.sync_with(&mut server);
+    assert_eq!(
+        server.records[HEADER_RECORD_ID].1, 2,
+        "the new header uploaded"
+    );
+    assert!(mac.sync.status().unwrap().notice.is_none());
+    phone.sync_with(&mut server);
+    assert!(phone.sync.status().unwrap().notice.is_some());
+    phone.core.lock();
+    phone.core.unlock_with_passphrase("new-pw".into()).unwrap();
+
+    // A locked device takes it on unlock.
+    let mut ipad = Device::new();
+    ipad.sync.enable("acct-1".into()).unwrap();
+    ipad.sync_with(&mut server);
+    ipad.core.unlock_with_passphrase("new-pw".into()).unwrap();
+    assert_eq!(ipad.nodes(), mac.nodes());
+}
+
+#[test]
+fn joining_an_empty_icloud_turns_sync_back_off() {
+    let mut server = Server::default();
+    let mut phone = Device::new();
+    phone.sync.enable("acct-1".into()).unwrap();
+    phone.fetch(&server);
+    assert_eq!(
+        phone.sync.initial_fetch_done().unwrap(),
+        FetchOutcome::NoVaultInICloud
+    );
+    assert_eq!(phone.phase(), SyncPhase::Off);
+    phone.send(&mut server);
+    assert!(server.records.is_empty());
+}
+
+#[test]
+fn another_account_pauses_until_confirmed() {
+    let mut server = Server::default();
+    let (mut mac, _phone) = mac_and_phone(&mut server);
+    assert_eq!(
+        mac.sync.account_changed(Some("acct-1".into())).unwrap(),
+        AccountCheck::Same
+    );
+    assert_eq!(
+        mac.sync.account_changed(None).unwrap(),
+        AccountCheck::SignedOut
+    );
+    mac.folder("Offline");
+    assert!(mac.sync.pending_changes(100).unwrap().is_empty());
+    assert_eq!(
+        mac.sync.account_changed(Some("acct-2".into())).unwrap(),
+        AccountCheck::Different
+    );
+    assert_eq!(
+        mac.phase(),
+        SyncPhase::Paused {
+            reason: PauseReason::AccountChanged
+        }
+    );
+    // Back on the first account: fetch again, then carry on.
+    mac.sync.account_changed(Some("acct-1".into())).unwrap();
+    assert_eq!(mac.phase(), SyncPhase::AwaitingFirstFetch);
+    mac.sync_with(&mut server);
+    assert_eq!(mac.phase(), SyncPhase::Active);
+    assert!(mac.sync.status().unwrap().pending == 0);
+
+    // A confirmed new account starts over in its own (empty) zone.
+    let mut other = Server::default();
+    mac.sync.use_account("acct-2".into()).unwrap();
+    mac.sync_with(&mut other);
+    mac.sync_with(&mut other);
+    assert_eq!(other.records.len(), server.records.len());
+}
+
+#[test]
+fn a_deleted_zone_is_uploaded_again_only_when_asked() {
+    let mut server = Server::default();
+    let (mut mac, _phone) = mac_and_phone(&mut server);
+    let count = server.records.len();
+    let mut wiped = Server::default();
+    mac.sync.zone_deleted().unwrap();
+    mac.sync_with(&mut wiped);
+    assert!(wiped.records.is_empty());
+    mac.sync.upload_again().unwrap();
+    mac.sync_with(&mut wiped);
+    mac.sync_with(&mut wiped);
+    assert_eq!(wiped.records.len(), count);
+}
+
+#[test]
+fn listeners_may_call_back_in() {
+    struct Reentrant {
+        sync: Mutex<Option<Arc<SyncEngine>>>,
+        calls: Mutex<u32>,
+    }
+    impl SyncListener for Reentrant {
+        fn outbox_changed(&self) {
+            let sync = self.sync.lock().unwrap().clone().unwrap();
+            sync.pending_changes(10).unwrap();
+            *self.calls.lock().unwrap() += 1;
+        }
+        fn status_changed(&self) {
+            let sync = self.sync.lock().unwrap().clone().unwrap();
+            sync.status().unwrap();
+        }
+    }
+    let mac = Device::with_vault("pw");
+    let listener = Arc::new(Reentrant {
+        sync: Mutex::new(Some(mac.sync.clone())),
+        calls: Mutex::new(0),
+    });
+    mac.sync.set_listener(Some(listener.clone()));
+    mac.sync.enable("acct".into()).unwrap();
+    mac.folder("Prod");
+    assert!(*listener.calls.lock().unwrap() >= 1);
+    mac.sync.set_listener(None);
+}
+
+#[test]
+fn a_restored_backup_wins_over_newer_edits_and_waits_for_unlock() {
+    let mut server = Server::default();
+    let (mut mac, mut phone) = mac_and_phone(&mut server);
+    let prod = mac
+        .nodes()
+        .values()
+        .find(|n| n.name == "Prod")
+        .unwrap()
+        .id
+        .to_string();
+    // A backup of the Mac now (a copy of its database file).
+    let backup = mac.dir().join("backup.sqlite");
+    mac.core
+        .write(|repo, _, _, _| {
+            repo.store().snapshot_to(mac.dir(), "backup").unwrap();
+            Ok(((), crate::ChangeSet::default()))
+        })
+        .unwrap();
+    std::fs::rename(mac.dir().join("halo-snapshot-backup.sqlite"), &backup).unwrap();
+
+    // Later, the phone renames the folder and the Mac syncs it.
+    phone
+        .core
+        .rename(prod.clone(), "Renamed later".into())
+        .unwrap();
+    phone.sync_with(&mut server);
+    mac.sync_with(&mut server);
+
+    // The user restores the backup on the Mac (what `Store::restore_from`
+    // does: swap the file in, then the hook), and the app relaunches.
+    let dir = mac.dir().to_path_buf();
+    let placeholder = Device::new();
+    mac.core = placeholder.core.clone();
+    mac.sync = placeholder.sync.clone();
+    halo_core_store::restore_snapshot(&backup, &dir.join("halo.sqlite")).unwrap();
+    {
+        let mut store = halo_core_store::Store::open(&dir.join("halo.sqlite")).unwrap();
+        store
+            .reset_after_restore(crate::halo_core::now_ms())
+            .unwrap();
+    }
+    mac.core = HaloCore::open_with_kdf(&dir, KdfParams::INSECURE_FOR_TESTS).unwrap();
+    mac.sync = mac.core.clone().sync();
+    mac.seen = 0;
+
+    assert_eq!(mac.phase(), SyncPhase::AwaitingFirstFetch);
+    mac.fetch(&server);
+    mac.sync.initial_fetch_done().unwrap();
+    assert!(
+        mac.sync.pending_changes(100).unwrap().is_empty(),
+        "nothing before unlock"
+    );
+    mac.core.unlock_with_passphrase("pw".into()).unwrap();
+    mac.sync_with(&mut server);
+    phone.sync_with(&mut server);
+    let id = Uuid::parse_str(&prod).unwrap();
+    assert_eq!(mac.nodes()[&id].name, "Prod", "the restored name wins");
+    assert_eq!(phone.nodes(), mac.nodes());
+}
```

- [ ] **Step 2: Run the end-to-end tests.**

Run: `cargo test -p halo-ffi sync_e2e`
Expected: 13 tests pass:
- `a_mac_uploads_its_vault_and_a_phone_joins_it`
- `offline_edits_on_both_devices_converge`
- `a_locked_device_merges_what_arrived_when_it_unlocks`
- `deletes_and_trash_reach_the_other_device`
- `a_device_with_another_vault_pauses_and_can_copy_its_items_in`
- `a_device_can_switch_to_the_icloud_vault_instead`
- `two_devices_racing_into_an_empty_zone_never_mix_vaults`
- `a_passphrase_change_reaches_the_other_device`
- `joining_an_empty_icloud_turns_sync_back_off`
- `another_account_pauses_until_confirmed`
- `a_deleted_zone_is_uploaded_again_only_when_asked`
- `listeners_may_call_back_in`
- `a_restored_backup_wins_over_newer_edits_and_waits_for_unlock`

- [ ] **Step 3: Update the spec to match the deviations.** In `docs/superpowers/specs/2026-11-01-halo-icloud-sync-design.md`, make three edits:
  - In §2, "Determinism", replace "the merge is commutative, associative and idempotent. Property tests check all three." with:

    > the merge is commutative and idempotent, and absorbs a copy it already merged; property tests check these. It is not associative across delete-vs-edit of an endpoint, which a hub (every merge is device copy vs. server copy) doesn't need. Any edit inside an endpoint renews its presence clock.
  - In §4, "Interface", replace the `pending_changes` line with:

    > `fn pending_changes(limit: u32) -> Vec<PendingChange>;  // { id, delete }; withheld: flagged ids, ids with an inbox entry, everything while a restore awaits its re-stamp, and everything but the header until the header is confirmed`
  - In §4, "Interface", replace `fn delete_succeeded(id: String, sent_generation: u64) -> bool;` with `fn delete_succeeded(id: String) -> bool;`.

- [ ] **Step 4: Build the XCFramework and record the Swift API for Plan F2.**

Run:
```bash
./scripts/build-xcframework.sh
grep -nE "^(public |open )?(func|class|struct|enum|protocol|extension|init)|^\s+(public )?(func|var|let|case|init)" app/Generated/halo_ffi.swift \
  | grep -iE "SyncEngine|SyncListener|SyncStatus|SyncPhase|PauseReason|FetchOutcome|AccountCheck|PendingChange|RemoteRecord|OutgoingRecord|ApplyReport|func sync\(|outboxChanged|statusChanged|initialFetchDone|pendingChanges|applyRemote|remoteDeleted|pushSucceeded|deleteSucceeded|resolveConflict|recordGone|EngineState|resetSyncState|accountChanged|useAccount|zoneDeleted|uploadAgain|retryFlagged|useRemoteVault|copyIntoRemoteVault|clearNotice|HEADER_RECORD_ID|headerRecordId|rtypeVaultHeader" \
  | grep -v FfiConverter > docs/superpowers/plans/2026-11-01-halo-ffi-sync-swift-api.txt
wc -l < docs/superpowers/plans/2026-11-01-halo-ffi-sync-swift-api.txt
```
Expected: the build ends with `built …/HaloCore.xcframework`. The record has about 120 lines, including `func sync()  -> SyncEngine` and `func pendingChanges(limit: UInt32) throws  -> [PendingChange]`. If either is missing, fix the `grep`; don't hand-edit the result.

- [ ] **Step 5: Run the gate, then commit.**

```bash
git add -A
git commit -m "test(ffi): end-to-end sync between devices through a fake CloudKit zone"
```

### Task 7: Hook restore into sync (after the Beta readiness branch lands)

Run this task only once `Store::after_restore` exists on this branch, which happens after the Beta readiness branch `claude/beta-readiness-166644` is merged into `main` and this branch is brought up to date with `main`. If it hasn't landed when Tasks 1–6 are done, report that and stop; Plan F2 doesn't depend on this task.

**Files:**
- Modify: `crates/core-store/src/snapshot.rs` (the `after_restore` hook)

- [ ] **Step 1: Make the hook reset sync.** Replace the body of `Store::after_restore` with:

```rust
    pub fn after_restore(&mut self) -> Result<(), StoreError> {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        self.reset_after_restore(now_ms)
    }
```
Keep the hook's existing doc comment, and add the line `/// Resets sync state and asks for a re-stamp on the next unlock (sync spec §7).`

- [ ] **Step 2: Add a test** next to the Beta readiness restore tests in `snapshot.rs`:

```rust
    #[test]
    fn restoring_asks_sync_for_a_restamp() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("halo.sqlite");
        let backup = dir.path().join("backup.sqlite");
        {
            let mut s = Store::open(&db).unwrap();
            s.meta_set(crate::sync_keys::PHASE, b"active").unwrap();
            s.snapshot_to(dir.path(), "x").unwrap();
            std::fs::rename(dir.path().join("halo-snapshot-x.sqlite"), &backup).unwrap();
        }
        let mut s = Store::open(&db).unwrap();
        s.after_restore().unwrap();
        assert!(s.meta_get(crate::sync_keys::RESTAMP_PENDING).unwrap().is_some());
        assert_eq!(
            s.meta_get(crate::sync_keys::PHASE).unwrap().as_deref(),
            Some(crate::sync_keys::PHASE_AWAITING)
        );
    }
```

- [ ] **Step 3: Run the gate, then commit.**

```bash
git add -A
git commit -m "feat(store): restoring a backup resets sync and re-stamps on unlock"
```
