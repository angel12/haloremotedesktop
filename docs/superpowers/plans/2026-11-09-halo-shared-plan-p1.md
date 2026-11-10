# Halo Server Shared Vaults — Plan P1: the membership log and keys

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** the cryptographic foundation of shared vaults, which both the server (Plan P2) and the client (Plan P3) build on:
- the membership log's signed entry format;
- the rules for replaying a log from its genesis, plus rollback and fork checks;
- key commitments, sealing helpers for the CAK and credential keys, the derived Personal Key, Ed25519 signing with a user's key pair, and key fingerprints.

**Architecture:**
- **`halo-vault-log`** (new crate, `crates/vault-log`) owns the log. It encodes entries to one canonical byte string, signs them over `"halo vault log v1" ‖ bytes`, chains them by SHA-256, and replays them into a `LogState` (members, roles, scopes, public keys, key ids, commitments). It depends only on ed25519-dalek, sha2, uuid and thiserror, and knows nothing about stores, HTTP or `core-vault`, so the server can verify logs without any client crypto.
- **`halo-core-vault`** gains the client side of the keys: HKDF commitments that bind a vault key, CAK or CK to its id, sealed-box helpers for the new purposes, `UserKeyPair::sign`, `UserKeyPair::personal_key`, and `Fingerprint`. It does not depend on `halo-vault-log`; `halo-ffi` (Plan P3) converts `UserPublicKeys` to `halo_vault_log::PublicKeys`.

**Tech Stack:** ed25519-dalek 3 (`verify_strict`), sha2 0.10, hkdf 0.12, x25519-dalek 3, proptest 1. All of them were already linked into the workspace, so `ThirdPartyNotices.txt` doesn't change.

**Spec:** `docs/superpowers/specs/2026-11-09-halo-server-shared-vaults-design.md`, §3 (keys and commitments) and §4 (the membership log).

**Builds on:** the slice 2 result (Plans S1–S4), as merged on `claude/vault-server-core-spec`.

**Provenance:** every diff in this plan was written and run before the plan, on the throwaway branch `draft/shared-p1`, one task per commit, with the gate passing after each.
- `cargo test --workspace` totals after each task: 1371, 1393 and 1407.
- An independent review found nothing critical or important. Its minor findings were fixed inside their tasks:
  - wrong spec section references;
  - `check_checkpoint` now says it compares hashes only and must follow a replay;
  - `next_entry` saturates instead of overflowing;
  - the rotate effect carries its fields, so there is no dead match arm;
  - the doc for the rotate check says the log checks only commitment ids and a member's app checks the values.
- **Not used:** rejecting an `add` whose public keys duplicate another member's. The spec handles that with client-side pins (§4.4).

Apply the diffs exactly. If one doesn't apply, something doesn't compile, or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first. `rust-version` stays `1.94`.
- **Per-task gate:** after every task, these must pass:
  - `cargo build --workspace` (commit `Cargo.lock` with the task that adds a crate)
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked`
  - `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked`
  - `python3 scripts/check-rust-policy.py`
  - `python3 scripts/third-party-notices.py --check` (it must stay unchanged)
- **Known flaky test:** `halo-session`'s `tests/proxmox.rs` uptime test compares wall-clock time and can fail on a loaded machine. If it alone fails, rerun it once.
- **Applying diffs:** each task's Step 1 is a unified diff against the previous task's result. Save it to a file and run `git apply <file>`, then delete the file before committing.
- **Committing:** commit under zsh, because bash 3.2 can't parse an apostrophe inside `$(cat <<'MSG' … MSG)`.
- **Secrets:** vault keys, CAKs, CKs and Personal Keys are `VaultKey`s, zeroized on drop. Nothing in this plan logs a key.
- **Agents** never use MCP or connector tools, and never push.

## Deviations from the spec

- **An empty Selected scope changing to None isn't "narrowing".** Both cover no credentials, so no rotation is due (`Scope::narrowed_by`, Task 1).
- **A signer who isn't a member is `NotAuthorized`,** the same as a member who isn't a Manager (Task 2).
- **Replay doesn't judge narrowing.** Whether a `change` needs a rotation is the server's and the app's decision, using `Scope::narrowed_by`. The log only records the new scope (Task 2).
- **The log checks commitment ids, not values.** It never sees keys. A member's app checks each value against the key it unseals (Tasks 2, 3).
- **The Personal Key is derived, not sealed** (a decision made after the P3 review): `UserKeyPair::personal_key` computes it on each device, so no server stores or supplies it and a server can't substitute one. The spec was updated to match (Task 3).
- **`Fingerprint::parse_qr` is strict.** It accepts exactly what `qr_payload` produces: a lowercase, hyphenated UUID and 64 lowercase hex digits (Task 3).

## File Structure

| File | Responsibility |
|---|---|
| `crates/vault-log/src/types.rs` | `Role`, `Scope` (with `covers`, `narrowed_by`), `PublicKeys`, `Commitment`, `CkCommitment`, `MemberCks` |
| `crates/vault-log/src/entry.rs` | `EntryBody`, `UnsignedEntry`, `LogEntry`: canonical encoding, strict decoding, signing message, hash, signature check |
| `crates/vault-log/src/replay.rs` | `LogState`, `Member`, `replay`, `genesis_entry`, `next_entry`, `Checkpoint`, `check_checkpoint` |
| `crates/vault-log/src/error.rs` | `LogError` |
| `crates/core-vault/src/commitment.rs` | `commit_vault_key`, `commit_cak`, `commit_credential_key` |
| `crates/core-vault/src/sealed.rs` | `seal_/open_` `cak` and `credential_key`, and the `PURPOSE_*` constants |
| `crates/core-vault/src/fingerprint.rs` | `Fingerprint`, `fingerprint` |
| `crates/core-vault/src/user_keys.rs` | `UserKeyPair::sign`, `UserKeyPair::personal_key` |

---

### Task 1: feat(vault-log): add the membership log's entry format and signatures

**Files:**
- Modify `Cargo.lock`
- Modify `Cargo.toml`
- Create `crates/vault-log/Cargo.toml`
- Create `crates/vault-log/src/entry.rs`
- Create `crates/vault-log/src/entry/tests.rs`
- Create `crates/vault-log/src/error.rs`
- Create `crates/vault-log/src/lib.rs`
- Create `crates/vault-log/src/types.rs`

**Interfaces:**
- Consumes: ed25519-dalek 3, sha2 0.10, uuid 1, thiserror 2 (workspace dependencies); proptest (dev).
- Produces (`halo_vault_log`):
  - constants `LOG_VERSION: u8 = 1`, `SIGNING_CONTEXT = b"halo vault log v1"`, `MAX_ENTRY_LEN = 1 << 20`, `GENESIS_PREV_HASH: Hash = [0; 32]`; types `Hash = [u8; 32]`, `Commitment = [u8; 32]`;
  - `PublicKeys { x25519: [u8; 32], ed25519: [u8; 32] }`;
  - `Role { Viewer, Editor, Manager }` with `can_write()`;
  - `Scope { All, None, Selected(Vec<Uuid>) }` with `covers(Uuid) -> bool` and `narrowed_by(&Scope) -> bool`;
  - `CkCommitment { credential_id: Uuid, commitment: Commitment }`, `MemberCks { user: Uuid, ck_commits: Vec<CkCommitment> }`;
  - `EntryBody::{Genesis{creator, keys, key_id, vk_commit, cak_key_id, cak_commit}, Add{user, keys, role, scope, ck_commits}, Change{user, role, scope, ck_commits}, Remove{user}, Rotate{key_id, vk_commit, cak_key_id, cak_commit, members}}` with `kind_name()`;
  - `UnsignedEntry { vault_id, seq: u64, prev_hash: Hash, time: i64, signer: Uuid, body }` with `encode() -> Result<Vec<u8>, LogError>`, `signing_message()`, `into_signed([u8; 64]) -> Result<LogEntry, LogError>`;
  - `LogEntry` with `unsigned()`, `body()`, `seq()`, `signer()`, `vault_id()`, `signature()`, `to_bytes() -> &[u8]`, `from_bytes(&[u8]) -> Result<LogEntry, LogError>`, `hash() -> Hash`, `verify_signature(&[u8; 32]) -> Result<(), LogError>`;
  - `LogError::{Malformed, UnsupportedVersion, TooLarge, BadSignature, Empty, WrongVault, NotGenesis, BadSequence, BadPrevHash, NotAuthorized, UnknownMember, AlreadyMember, NoManager, ManagerScope, BadCommitments, BadKeyId, Rollback, Fork}`.
- Encoding (big-endian): `version ‖ vault_id ‖ seq ‖ prev_hash ‖ time ‖ signer ‖ kind ‖ body_len u32 ‖ body ‖ signature 64`; ids, commitments and rotate members strictly ascending; a Selected scope's ids equal its commitment ids; All and None carry no commitments.

**Tests:** Every kind round-trips; every non-canonical form (unsorted or duplicate ids, Selected ids that differ from the commitment ids, All with commitments, unknown tags, trailing bytes, truncation, wrong version, oversize, hostile counts) is refused before allocating; signatures made over the signing message verify, and a signature without the context, a wrong key, or an invalid point fails; the hash changes with any byte; the `narrowed_by` truth table. Proptests: random valid entries round-trip, any single flipped bit is refused by decoding or the signature check, and arbitrary bytes never panic.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 00ff5c5d19e0f280568eb3170372c885b321ca94..aa23c87dd2310ab0f9499c42924f878a1b1e870d 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1926,6 +1926,17 @@ dependencies = [
  "x509-cert 0.2.5",
 ]
 
+[[package]]
+name = "halo-vault-log"
+version = "0.1.0"
+dependencies = [
+ "ed25519-dalek",
+ "proptest",
+ "sha2 0.10.9",
+ "thiserror 2.0.21",
+ "uuid",
+]
+
 [[package]]
 name = "halo-vnc-testserver"
 version = "0.1.0"
diff --git a/Cargo.toml b/Cargo.toml
index 97ea22cce078464f2c81b9aa41e27596e488d7da..d3686b26e5f38319b868c53957b18987c19433ef 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -25,6 +25,7 @@ members = [
     "crates/server-auth",
     "crates/server",
     "crates/sync-http",
+    "crates/vault-log",
     "crates/server-testserver",
 ]
 
@@ -58,6 +59,7 @@ halo-server-api = { path = "crates/server-api" }
 halo-server-auth = { path = "crates/server-auth" }
 halo-server = { path = "crates/server" }
 halo-sync-http = { path = "crates/sync-http" }
+halo-vault-log = { path = "crates/vault-log" }
 halo-server-testserver = { path = "crates/server-testserver" }
 uniffi = { version = "0.32", features = ["cli"] }
 serde = { version = "1", features = ["derive"] }
diff --git a/crates/vault-log/Cargo.toml b/crates/vault-log/Cargo.toml
new file mode 100644
index 0000000000000000000000000000000000000000..aad2a9f0d984b4f4a54ca4656e1cb42457f8ce7f
--- /dev/null
+++ b/crates/vault-log/Cargo.toml
@@ -0,0 +1,18 @@
+[package]
+name = "halo-vault-log"
+version.workspace = true
+edition.workspace = true
+rust-version.workspace = true
+publish.workspace = true
+
+[dependencies]
+ed25519-dalek.workspace = true
+sha2.workspace = true
+uuid.workspace = true
+thiserror.workspace = true
+
+[dev-dependencies]
+proptest.workspace = true
+
+[lints]
+workspace = true
diff --git a/crates/vault-log/src/entry.rs b/crates/vault-log/src/entry.rs
new file mode 100644
index 0000000000000000000000000000000000000000..030c584a0d3da1c662f6976373ccfa9552ff133d
--- /dev/null
+++ b/crates/vault-log/src/entry.rs
@@ -0,0 +1,596 @@
+//! Log entries and their canonical codec (spec §4.2). The byte layout is in
+//! the crate documentation.
+
+use ed25519_dalek::{Signature, VerifyingKey};
+use sha2::{Digest, Sha256};
+use uuid::Uuid;
+
+use crate::types::{CkCommitment, Commitment, MemberCks, PublicKeys, Role, Scope};
+use crate::{Hash, LogError, LOG_VERSION, MAX_ENTRY_LEN, SIGNING_CONTEXT};
+
+const SIGNATURE_LEN: usize = 64;
+/// version ‖ vault_id ‖ seq ‖ prev_hash ‖ time ‖ signer ‖ kind ‖ body_len.
+const HEADER_LEN: usize = 1 + 16 + 8 + 32 + 8 + 16 + 1 + 4;
+const CK_COMMIT_LEN: usize = 16 + 32;
+
+const KIND_GENESIS: u8 = 1;
+const KIND_ADD: u8 = 2;
+const KIND_CHANGE: u8 = 3;
+const KIND_REMOVE: u8 = 4;
+const KIND_ROTATE: u8 = 5;
+
+const SCOPE_ALL: u8 = 0;
+const SCOPE_NONE: u8 = 1;
+const SCOPE_SELECTED: u8 = 2;
+
+/// What an entry does. The wire kind is in the comments.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub enum EntryBody {
+    /// Kind 1: creates the vault and its first manager, and commits to the
+    /// first vault key and credential-access key.
+    Genesis {
+        /// The creating user, who becomes the first manager.
+        creator: Uuid,
+        /// The creator's public keys.
+        keys: PublicKeys,
+        /// Id of the first vault key.
+        key_id: u32,
+        /// Commitment to the vault key.
+        vk_commit: Commitment,
+        /// Id of the first credential-access key.
+        cak_key_id: u32,
+        /// Commitment to the credential-access key.
+        cak_commit: Commitment,
+    },
+    /// Kind 2: adds a member.
+    Add {
+        /// The new member.
+        user: Uuid,
+        /// The new member's public keys.
+        keys: PublicKeys,
+        /// Their role.
+        role: Role,
+        /// Their credential scope.
+        scope: Scope,
+        /// Commitments to the credential keys shared with them; the ids equal
+        /// a Selected scope's ids, and are empty for All and None.
+        ck_commits: Vec<CkCommitment>,
+    },
+    /// Kind 3: changes a member's role or scope.
+    Change {
+        /// The member.
+        user: Uuid,
+        /// Their new role.
+        role: Role,
+        /// Their new scope.
+        scope: Scope,
+        /// As for `Add`.
+        ck_commits: Vec<CkCommitment>,
+    },
+    /// Kind 4: removes a member (or a member leaves).
+    Remove {
+        /// The member removed.
+        user: Uuid,
+    },
+    /// Kind 5: rotates the vault key and credential-access key, and re-commits
+    /// the credential keys of every member with a Selected scope.
+    Rotate {
+        /// Id of the new vault key.
+        key_id: u32,
+        /// Commitment to the new vault key.
+        vk_commit: Commitment,
+        /// Id of the new credential-access key.
+        cak_key_id: u32,
+        /// Commitment to the new credential-access key.
+        cak_commit: Commitment,
+        /// Per-member credential-key commitments, strictly ascending by user.
+        members: Vec<MemberCks>,
+    },
+}
+
+impl EntryBody {
+    /// A short lowercase name: "genesis", "add", "change", "remove" or "rotate".
+    pub fn kind_name(&self) -> &'static str {
+        match self {
+            EntryBody::Genesis { .. } => "genesis",
+            EntryBody::Add { .. } => "add",
+            EntryBody::Change { .. } => "change",
+            EntryBody::Remove { .. } => "remove",
+            EntryBody::Rotate { .. } => "rotate",
+        }
+    }
+
+    fn kind(&self) -> u8 {
+        match self {
+            EntryBody::Genesis { .. } => KIND_GENESIS,
+            EntryBody::Add { .. } => KIND_ADD,
+            EntryBody::Change { .. } => KIND_CHANGE,
+            EntryBody::Remove { .. } => KIND_REMOVE,
+            EntryBody::Rotate { .. } => KIND_ROTATE,
+        }
+    }
+
+    /// Checks the canonical-form rules the encoding relies on.
+    fn check_canonical(&self) -> Result<(), LogError> {
+        match self {
+            EntryBody::Add {
+                scope, ck_commits, ..
+            }
+            | EntryBody::Change {
+                scope, ck_commits, ..
+            } => check_scope_and_commits(scope, ck_commits),
+            EntryBody::Rotate { members, .. } => {
+                if !members.windows(2).all(|w| w[0].user < w[1].user) {
+                    return Err(LogError::Malformed);
+                }
+                members
+                    .iter()
+                    .try_for_each(|m| check_sorted_commits(&m.ck_commits))
+            }
+            EntryBody::Genesis { .. } | EntryBody::Remove { .. } => Ok(()),
+        }
+    }
+
+    fn encode(&self) -> Vec<u8> {
+        let mut w = Vec::new();
+        match self {
+            EntryBody::Genesis {
+                creator,
+                keys,
+                key_id,
+                vk_commit,
+                cak_key_id,
+                cak_commit,
+            } => {
+                w.extend_from_slice(creator.as_bytes());
+                put_keys(&mut w, keys);
+                w.extend_from_slice(&key_id.to_be_bytes());
+                w.extend_from_slice(vk_commit);
+                w.extend_from_slice(&cak_key_id.to_be_bytes());
+                w.extend_from_slice(cak_commit);
+            }
+            EntryBody::Add {
+                user,
+                keys,
+                role,
+                scope,
+                ck_commits,
+            } => {
+                w.extend_from_slice(user.as_bytes());
+                put_keys(&mut w, keys);
+                w.push(role.to_wire());
+                put_scope(&mut w, scope);
+                put_commits(&mut w, ck_commits);
+            }
+            EntryBody::Change {
+                user,
+                role,
+                scope,
+                ck_commits,
+            } => {
+                w.extend_from_slice(user.as_bytes());
+                w.push(role.to_wire());
+                put_scope(&mut w, scope);
+                put_commits(&mut w, ck_commits);
+            }
+            EntryBody::Remove { user } => w.extend_from_slice(user.as_bytes()),
+            EntryBody::Rotate {
+                key_id,
+                vk_commit,
+                cak_key_id,
+                cak_commit,
+                members,
+            } => {
+                w.extend_from_slice(&key_id.to_be_bytes());
+                w.extend_from_slice(vk_commit);
+                w.extend_from_slice(&cak_key_id.to_be_bytes());
+                w.extend_from_slice(cak_commit);
+                put_len(&mut w, members.len());
+                for m in members {
+                    w.extend_from_slice(m.user.as_bytes());
+                    put_commits(&mut w, &m.ck_commits);
+                }
+            }
+        }
+        w
+    }
+
+    fn decode(kind: u8, body: &[u8]) -> Result<EntryBody, LogError> {
+        let mut r = Reader(body);
+        let out = match kind {
+            KIND_GENESIS => EntryBody::Genesis {
+                creator: r.uuid()?,
+                keys: r.keys()?,
+                key_id: r.u32()?,
+                vk_commit: r.array()?,
+                cak_key_id: r.u32()?,
+                cak_commit: r.array()?,
+            },
+            KIND_ADD => {
+                let user = r.uuid()?;
+                let keys = r.keys()?;
+                let role = r.role()?;
+                let scope = r.scope()?;
+                let ck_commits = r.commits()?;
+                EntryBody::Add {
+                    user,
+                    keys,
+                    role,
+                    scope,
+                    ck_commits,
+                }
+            }
+            KIND_CHANGE => {
+                let user = r.uuid()?;
+                let role = r.role()?;
+                let scope = r.scope()?;
+                let ck_commits = r.commits()?;
+                EntryBody::Change {
+                    user,
+                    role,
+                    scope,
+                    ck_commits,
+                }
+            }
+            KIND_REMOVE => EntryBody::Remove { user: r.uuid()? },
+            KIND_ROTATE => {
+                let key_id = r.u32()?;
+                let vk_commit = r.array()?;
+                let cak_key_id = r.u32()?;
+                let cak_commit = r.array()?;
+                let count = r.count(16 + 4)?;
+                let mut members = Vec::with_capacity(count);
+                for _ in 0..count {
+                    members.push(MemberCks {
+                        user: r.uuid()?,
+                        ck_commits: r.commits()?,
+                    });
+                }
+                EntryBody::Rotate {
+                    key_id,
+                    vk_commit,
+                    cak_key_id,
+                    cak_commit,
+                    members,
+                }
+            }
+            _ => return Err(LogError::Malformed),
+        };
+        if !r.0.is_empty() {
+            return Err(LogError::Malformed);
+        }
+        out.check_canonical()?;
+        Ok(out)
+    }
+}
+
+fn check_sorted_commits(commits: &[CkCommitment]) -> Result<(), LogError> {
+    if commits
+        .windows(2)
+        .all(|w| w[0].credential_id < w[1].credential_id)
+    {
+        Ok(())
+    } else {
+        Err(LogError::Malformed)
+    }
+}
+
+fn check_scope_and_commits(scope: &Scope, commits: &[CkCommitment]) -> Result<(), LogError> {
+    check_sorted_commits(commits)?;
+    match scope {
+        Scope::All | Scope::None => {
+            if commits.is_empty() {
+                Ok(())
+            } else {
+                Err(LogError::Malformed)
+            }
+        }
+        Scope::Selected(ids) => {
+            let same = ids.len() == commits.len()
+                && ids
+                    .iter()
+                    .zip(commits)
+                    .all(|(id, c)| *id == c.credential_id);
+            // Equal to strictly ascending commit ids, so `ids` is sorted and unique too.
+            if same {
+                Ok(())
+            } else {
+                Err(LogError::Malformed)
+            }
+        }
+    }
+}
+
+fn put_len(w: &mut Vec<u8>, len: usize) {
+    // Entries are capped at MAX_ENTRY_LEN, far below u32::MAX; saturating keeps
+    // an absurd in-memory list encodable so the size check rejects it.
+    w.extend_from_slice(&u32::try_from(len).unwrap_or(u32::MAX).to_be_bytes());
+}
+
+fn put_keys(w: &mut Vec<u8>, keys: &PublicKeys) {
+    w.extend_from_slice(&keys.x25519);
+    w.extend_from_slice(&keys.ed25519);
+}
+
+fn put_scope(w: &mut Vec<u8>, scope: &Scope) {
+    match scope {
+        Scope::All => w.push(SCOPE_ALL),
+        Scope::None => w.push(SCOPE_NONE),
+        Scope::Selected(ids) => {
+            w.push(SCOPE_SELECTED);
+            put_len(w, ids.len());
+            for id in ids {
+                w.extend_from_slice(id.as_bytes());
+            }
+        }
+    }
+}
+
+fn put_commits(w: &mut Vec<u8>, commits: &[CkCommitment]) {
+    put_len(w, commits.len());
+    for c in commits {
+        w.extend_from_slice(c.credential_id.as_bytes());
+        w.extend_from_slice(&c.commitment);
+    }
+}
+
+/// A cursor over the remaining bytes; every read is bounds-checked.
+struct Reader<'a>(&'a [u8]);
+
+impl<'a> Reader<'a> {
+    fn take(&mut self, n: usize) -> Result<&'a [u8], LogError> {
+        if self.0.len() < n {
+            return Err(LogError::Malformed);
+        }
+        let (head, rest) = self.0.split_at(n);
+        self.0 = rest;
+        Ok(head)
+    }
+
+    fn array<const N: usize>(&mut self) -> Result<[u8; N], LogError> {
+        self.take(N)?.try_into().map_err(|_| LogError::Malformed)
+    }
+
+    fn u8(&mut self) -> Result<u8, LogError> {
+        Ok(self.array::<1>()?[0])
+    }
+
+    fn u32(&mut self) -> Result<u32, LogError> {
+        Ok(u32::from_be_bytes(self.array()?))
+    }
+
+    fn uuid(&mut self) -> Result<Uuid, LogError> {
+        Ok(Uuid::from_bytes(self.array()?))
+    }
+
+    fn keys(&mut self) -> Result<PublicKeys, LogError> {
+        Ok(PublicKeys {
+            x25519: self.array()?,
+            ed25519: self.array()?,
+        })
+    }
+
+    fn role(&mut self) -> Result<Role, LogError> {
+        Role::from_wire(self.u8()?).ok_or(LogError::Malformed)
+    }
+
+    /// Reads an element count, rejecting one that cannot fit in the remaining
+    /// bytes (each element takes at least `min_elem` bytes), so a hostile count
+    /// never drives a large allocation.
+    fn count(&mut self, min_elem: usize) -> Result<usize, LogError> {
+        let n = usize::try_from(self.u32()?).map_err(|_| LogError::Malformed)?;
+        if n.checked_mul(min_elem).is_none_or(|b| b > self.0.len()) {
+            return Err(LogError::Malformed);
+        }
+        Ok(n)
+    }
+
+    fn scope(&mut self) -> Result<Scope, LogError> {
+        match self.u8()? {
+            SCOPE_ALL => Ok(Scope::All),
+            SCOPE_NONE => Ok(Scope::None),
+            SCOPE_SELECTED => {
+                let n = self.count(16)?;
+                let mut ids = Vec::with_capacity(n);
+                for _ in 0..n {
+                    ids.push(self.uuid()?);
+                }
+                Ok(Scope::Selected(ids))
+            }
+            _ => Err(LogError::Malformed),
+        }
+    }
+
+    fn commits(&mut self) -> Result<Vec<CkCommitment>, LogError> {
+        let n = self.count(CK_COMMIT_LEN)?;
+        let mut out = Vec::with_capacity(n);
+        for _ in 0..n {
+            out.push(CkCommitment {
+                credential_id: self.uuid()?,
+                commitment: self.array()?,
+            });
+        }
+        Ok(out)
+    }
+}
+
+/// An entry before it is signed.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct UnsignedEntry {
+    /// The vault the entry belongs to.
+    pub vault_id: Uuid,
+    /// Position in the log; genesis is 0.
+    pub seq: u64,
+    /// Hash of the previous entry ([`GENESIS_PREV_HASH`](crate::GENESIS_PREV_HASH) for genesis).
+    pub prev_hash: Hash,
+    /// Unix time in seconds, as claimed by the signer. Informational only.
+    pub time: i64,
+    /// The member who signs the entry.
+    pub signer: Uuid,
+    /// What the entry does.
+    pub body: EntryBody,
+}
+
+impl UnsignedEntry {
+    /// The encoded entry without its signature.
+    ///
+    /// Returns [`LogError::Malformed`] if the entry is not in canonical form
+    /// (unsorted or duplicate ids, a Selected scope that does not match the
+    /// commitments, commitments on an All or None scope) and
+    /// [`LogError::TooLarge`] if the signed entry would exceed
+    /// [`MAX_ENTRY_LEN`].
+    pub fn encode(&self) -> Result<Vec<u8>, LogError> {
+        self.body.check_canonical()?;
+        let body = self.body.encode();
+        let total = HEADER_LEN + body.len() + SIGNATURE_LEN;
+        if total > MAX_ENTRY_LEN {
+            return Err(LogError::TooLarge);
+        }
+        let body_len = u32::try_from(body.len()).map_err(|_| LogError::TooLarge)?;
+        let mut w = Vec::with_capacity(total);
+        w.push(LOG_VERSION);
+        w.extend_from_slice(self.vault_id.as_bytes());
+        w.extend_from_slice(&self.seq.to_be_bytes());
+        w.extend_from_slice(&self.prev_hash);
+        w.extend_from_slice(&self.time.to_be_bytes());
+        w.extend_from_slice(self.signer.as_bytes());
+        w.push(self.body.kind());
+        w.extend_from_slice(&body_len.to_be_bytes());
+        w.extend_from_slice(&body);
+        Ok(w)
+    }
+
+    /// The bytes to sign: [`SIGNING_CONTEXT`] followed by [`encode`](Self::encode).
+    pub fn signing_message(&self) -> Result<Vec<u8>, LogError> {
+        let encoded = self.encode()?;
+        let mut m = Vec::with_capacity(SIGNING_CONTEXT.len() + encoded.len());
+        m.extend_from_slice(SIGNING_CONTEXT);
+        m.extend_from_slice(&encoded);
+        Ok(m)
+    }
+
+    /// Attaches a signature made over [`signing_message`](Self::signing_message).
+    /// The signature is not verified here; see [`LogEntry::verify_signature`].
+    pub fn into_signed(self, signature: [u8; 64]) -> Result<LogEntry, LogError> {
+        let mut bytes = self.encode()?;
+        bytes.extend_from_slice(&signature);
+        Ok(LogEntry {
+            unsigned: self,
+            signature,
+            bytes,
+        })
+    }
+}
+
+/// A signed entry together with its canonical encoding.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct LogEntry {
+    unsigned: UnsignedEntry,
+    signature: [u8; 64],
+    bytes: Vec<u8>,
+}
+
+impl LogEntry {
+    /// The entry without its signature.
+    pub fn unsigned(&self) -> &UnsignedEntry {
+        &self.unsigned
+    }
+
+    /// What the entry does.
+    pub fn body(&self) -> &EntryBody {
+        &self.unsigned.body
+    }
+
+    /// Position in the log.
+    pub fn seq(&self) -> u64 {
+        self.unsigned.seq
+    }
+
+    /// The member who signed the entry.
+    pub fn signer(&self) -> Uuid {
+        self.unsigned.signer
+    }
+
+    /// The vault the entry belongs to.
+    pub fn vault_id(&self) -> Uuid {
+        self.unsigned.vault_id
+    }
+
+    /// The Ed25519 signature.
+    pub fn signature(&self) -> &[u8; 64] {
+        &self.signature
+    }
+
+    /// The full canonical encoding, signature included.
+    pub fn to_bytes(&self) -> &[u8] {
+        &self.bytes
+    }
+
+    /// Decodes an entry strictly: the bytes must be exactly the canonical
+    /// encoding of one entry.
+    ///
+    /// Rejects an unknown version ([`LogError::UnsupportedVersion`]), more than
+    /// [`MAX_ENTRY_LEN`] bytes ([`LogError::TooLarge`]), and everything else
+    /// that is not canonical ([`LogError::Malformed`]): unknown kind, role or
+    /// scope tags, truncation, trailing bytes, a wrong `body_len`, unsorted or
+    /// duplicate ids, and a Selected scope that does not match the commitments.
+    /// The signature is not checked; see [`verify_signature`](Self::verify_signature).
+    pub fn from_bytes(bytes: &[u8]) -> Result<LogEntry, LogError> {
+        if bytes.len() > MAX_ENTRY_LEN {
+            return Err(LogError::TooLarge);
+        }
+        let mut r = Reader(bytes);
+        if r.u8()? != LOG_VERSION {
+            return Err(LogError::UnsupportedVersion);
+        }
+        let vault_id = r.uuid()?;
+        let seq = u64::from_be_bytes(r.array()?);
+        let prev_hash = r.array()?;
+        let time = i64::from_be_bytes(r.array()?);
+        let signer = r.uuid()?;
+        let kind = r.u8()?;
+        let body_len = usize::try_from(r.u32()?).map_err(|_| LogError::Malformed)?;
+        if r.0.len()
+            != body_len
+                .checked_add(SIGNATURE_LEN)
+                .ok_or(LogError::Malformed)?
+        {
+            return Err(LogError::Malformed);
+        }
+        let body = EntryBody::decode(kind, r.take(body_len)?)?;
+        let signature = r.array()?;
+        Ok(LogEntry {
+            unsigned: UnsignedEntry {
+                vault_id,
+                seq,
+                prev_hash,
+                time,
+                signer,
+                body,
+            },
+            signature,
+            bytes: bytes.to_vec(),
+        })
+    }
+
+    /// SHA-256 of [`to_bytes`](Self::to_bytes); the next entry's `prev_hash`.
+    pub fn hash(&self) -> Hash {
+        Sha256::digest(&self.bytes).into()
+    }
+
+    /// Verifies the signature against an Ed25519 public key (strict
+    /// verification, which also rejects malleable signatures and weak keys).
+    pub fn verify_signature(&self, key: &[u8; 32]) -> Result<(), LogError> {
+        let key = VerifyingKey::from_bytes(key).map_err(|_| LogError::BadSignature)?;
+        let signature = Signature::from_bytes(&self.signature);
+        let unsigned = &self.bytes[..self.bytes.len() - SIGNATURE_LEN];
+        let mut message = Vec::with_capacity(SIGNING_CONTEXT.len() + unsigned.len());
+        message.extend_from_slice(SIGNING_CONTEXT);
+        message.extend_from_slice(unsigned);
+        key.verify_strict(&message, &signature)
+            .map_err(|_| LogError::BadSignature)
+    }
+}
+
+#[cfg(test)]
+mod tests;
diff --git a/crates/vault-log/src/entry/tests.rs b/crates/vault-log/src/entry/tests.rs
new file mode 100644
index 0000000000000000000000000000000000000000..0079b74cabc843f38951b098a92161b95418fbf6
--- /dev/null
+++ b/crates/vault-log/src/entry/tests.rs
@@ -0,0 +1,703 @@
+use ed25519_dalek::{Signer, SigningKey};
+use proptest::prelude::*;
+
+use super::*;
+use crate::GENESIS_PREV_HASH;
+
+fn id(n: u8) -> Uuid {
+    Uuid::from_bytes([n; 16])
+}
+
+fn key(seed: u8) -> SigningKey {
+    SigningKey::from_bytes(&[seed; 32])
+}
+
+fn keys(n: u8) -> PublicKeys {
+    PublicKeys {
+        x25519: [n; 32],
+        ed25519: [n.wrapping_add(1); 32],
+    }
+}
+
+fn commit(n: u8, c: u8) -> CkCommitment {
+    CkCommitment {
+        credential_id: id(n),
+        commitment: [c; 32],
+    }
+}
+
+fn unsigned(body: EntryBody) -> UnsignedEntry {
+    UnsignedEntry {
+        vault_id: id(0xA0),
+        seq: 7,
+        prev_hash: [9; 32],
+        time: -1_700_000_000,
+        signer: id(0xB0),
+        body,
+    }
+}
+
+fn sign(sk: &SigningKey, u: UnsignedEntry) -> LogEntry {
+    let sig = sk.sign(&u.signing_message().unwrap()).to_bytes();
+    u.into_signed(sig).unwrap()
+}
+
+fn all_bodies() -> Vec<EntryBody> {
+    vec![
+        EntryBody::Genesis {
+            creator: id(1),
+            keys: keys(2),
+            key_id: 1,
+            vk_commit: [3; 32],
+            cak_key_id: 1,
+            cak_commit: [4; 32],
+        },
+        EntryBody::Add {
+            user: id(5),
+            keys: keys(6),
+            role: Role::Editor,
+            scope: Scope::Selected(vec![id(1), id(2)]),
+            ck_commits: vec![commit(1, 10), commit(2, 11)],
+        },
+        EntryBody::Add {
+            user: id(5),
+            keys: keys(6),
+            role: Role::Manager,
+            scope: Scope::All,
+            ck_commits: vec![],
+        },
+        EntryBody::Change {
+            user: id(5),
+            role: Role::Viewer,
+            scope: Scope::None,
+            ck_commits: vec![],
+        },
+        EntryBody::Change {
+            user: id(5),
+            role: Role::Viewer,
+            scope: Scope::Selected(vec![]),
+            ck_commits: vec![],
+        },
+        EntryBody::Remove { user: id(7) },
+        EntryBody::Rotate {
+            key_id: 2,
+            vk_commit: [8; 32],
+            cak_key_id: 2,
+            cak_commit: [9; 32],
+            members: vec![
+                MemberCks {
+                    user: id(1),
+                    ck_commits: vec![commit(3, 1), commit(4, 2)],
+                },
+                MemberCks {
+                    user: id(2),
+                    ck_commits: vec![],
+                },
+            ],
+        },
+        EntryBody::Rotate {
+            key_id: 2,
+            vk_commit: [8; 32],
+            cak_key_id: 2,
+            cak_commit: [9; 32],
+            members: vec![],
+        },
+    ]
+}
+
+#[test]
+fn every_kind_round_trips() {
+    let sk = key(1);
+    for body in all_bodies() {
+        let name = body.kind_name();
+        let entry = sign(&sk, unsigned(body.clone()));
+        let back = LogEntry::from_bytes(entry.to_bytes()).unwrap();
+        assert_eq!(back, entry, "{name}");
+        assert_eq!(back.body(), &body);
+        assert_eq!(back.seq(), 7);
+        assert_eq!(back.signer(), id(0xB0));
+        assert_eq!(back.vault_id(), id(0xA0));
+        assert_eq!(back.signature(), entry.signature());
+        assert_eq!(back.unsigned(), entry.unsigned());
+        assert_eq!(back.hash(), entry.hash());
+    }
+}
+
+#[test]
+fn kind_names() {
+    let names: Vec<_> = all_bodies().iter().map(EntryBody::kind_name).collect();
+    assert_eq!(
+        names,
+        ["genesis", "add", "add", "change", "change", "remove", "rotate", "rotate"]
+    );
+}
+
+#[test]
+fn encoding_layout_is_as_documented() {
+    let u = UnsignedEntry {
+        vault_id: id(1),
+        seq: 0x0102_0304_0506_0708,
+        prev_hash: GENESIS_PREV_HASH,
+        time: 0x1112_1314_1516_1718,
+        signer: id(2),
+        body: EntryBody::Remove { user: id(3) },
+    };
+    let bytes = u.encode().unwrap();
+    let mut want = vec![1u8];
+    want.extend_from_slice(&[1; 16]);
+    want.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
+    want.extend_from_slice(&[0; 32]);
+    want.extend_from_slice(&[0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18]);
+    want.extend_from_slice(&[2; 16]);
+    want.push(4);
+    want.extend_from_slice(&16u32.to_be_bytes());
+    want.extend_from_slice(&[3; 16]);
+    assert_eq!(bytes, want);
+    let mut msg = SIGNING_CONTEXT.to_vec();
+    msg.extend_from_slice(&want);
+    assert_eq!(u.signing_message().unwrap(), msg);
+    let signed = u.into_signed([0xEE; 64]).unwrap();
+    let mut full = want;
+    full.extend_from_slice(&[0xEE; 64]);
+    assert_eq!(signed.to_bytes(), full);
+}
+
+/// Header ‖ kind ‖ body_len ‖ body ‖ signature, bypassing every canonical check.
+fn raw(version: u8, kind: u8, body: &[u8]) -> Vec<u8> {
+    let mut w = vec![version];
+    w.extend_from_slice(&[1; 16]);
+    w.extend_from_slice(&0u64.to_be_bytes());
+    w.extend_from_slice(&[0; 32]);
+    w.extend_from_slice(&0i64.to_be_bytes());
+    w.extend_from_slice(&[2; 16]);
+    w.push(kind);
+    w.extend_from_slice(&(body.len() as u32).to_be_bytes());
+    w.extend_from_slice(body);
+    w.extend_from_slice(&[0; 64]);
+    w
+}
+
+fn change_body(role: u8, scope: &[u8], commits: &[u8]) -> Vec<u8> {
+    let mut b = vec![5u8; 16];
+    b.push(role);
+    b.extend_from_slice(scope);
+    b.extend_from_slice(commits);
+    b
+}
+
+fn scope_selected(ids: &[u8]) -> Vec<u8> {
+    let mut s = vec![2];
+    s.extend_from_slice(&(ids.len() as u32).to_be_bytes());
+    for n in ids {
+        s.extend_from_slice(&[*n; 16]);
+    }
+    s
+}
+
+fn commits(entries: &[u8]) -> Vec<u8> {
+    let mut s = (entries.len() as u32).to_be_bytes().to_vec();
+    for n in entries {
+        s.extend_from_slice(&[*n; 16]);
+        s.extend_from_slice(&[0xCC; 32]);
+    }
+    s
+}
+
+#[test]
+fn raw_helper_builds_decodable_entries() {
+    let body = change_body(2, &scope_selected(&[1, 2]), &commits(&[1, 2]));
+    let e = LogEntry::from_bytes(&raw(1, 3, &body)).unwrap();
+    assert!(matches!(
+        e.body(),
+        EntryBody::Change {
+            role: Role::Editor,
+            ..
+        }
+    ));
+}
+
+#[test]
+fn decode_rejects_non_canonical_bodies() {
+    let none = [1u8];
+    let all = [0u8];
+    let cases: Vec<(&str, u8, Vec<u8>)> = vec![
+        (
+            "unsorted selected ids",
+            3,
+            change_body(2, &scope_selected(&[2, 1]), &commits(&[2, 1])),
+        ),
+        (
+            "duplicate selected ids",
+            3,
+            change_body(2, &scope_selected(&[1, 1]), &commits(&[1, 1])),
+        ),
+        (
+            "unsorted commits only",
+            3,
+            change_body(2, &scope_selected(&[1, 2]), &commits(&[2, 1])),
+        ),
+        (
+            "selected ids differ from commit ids",
+            3,
+            change_body(2, &scope_selected(&[1, 2]), &commits(&[1, 3])),
+        ),
+        (
+            "selected with fewer commits",
+            3,
+            change_body(2, &scope_selected(&[1, 2]), &commits(&[1])),
+        ),
+        (
+            "selected with no commits",
+            3,
+            change_body(2, &scope_selected(&[1]), &commits(&[])),
+        ),
+        ("all with commits", 3, change_body(3, &all, &commits(&[1]))),
+        (
+            "none with commits",
+            3,
+            change_body(1, &none, &commits(&[1])),
+        ),
+        ("unknown scope tag", 3, change_body(2, &[3], &commits(&[]))),
+        ("role zero", 3, change_body(0, &all, &commits(&[]))),
+        ("role four", 3, change_body(4, &all, &commits(&[]))),
+        ("kind zero", 0, vec![5; 16]),
+        ("unknown kind", 6, vec![5; 16]),
+        ("remove with extra body", 4, vec![5; 17]),
+        ("remove short body", 4, vec![5; 15]),
+        ("huge scope count", 3, {
+            let mut s = vec![2];
+            s.extend_from_slice(&u32::MAX.to_be_bytes());
+            change_body(2, &s, &commits(&[]))
+        }),
+        ("huge commit count", 3, {
+            change_body(2, &all, &u32::MAX.to_be_bytes())
+        }),
+        ("trailing byte inside body", 3, {
+            let mut b = change_body(2, &all, &commits(&[]));
+            b.push(0);
+            b
+        }),
+    ];
+    for (name, kind, body) in cases {
+        assert_eq!(
+            LogEntry::from_bytes(&raw(1, kind, &body)),
+            Err(LogError::Malformed),
+            "{name}"
+        );
+    }
+}
+
+#[test]
+fn decode_rejects_non_canonical_rotate() {
+    let rotate = |members: &[(u8, &[u8])]| {
+        let mut b = 2u32.to_be_bytes().to_vec();
+        b.extend_from_slice(&[8; 32]);
+        b.extend_from_slice(&2u32.to_be_bytes());
+        b.extend_from_slice(&[9; 32]);
+        b.extend_from_slice(&(members.len() as u32).to_be_bytes());
+        for (user, cks) in members {
+            b.extend_from_slice(&[*user; 16]);
+            b.extend_from_slice(&commits(cks));
+        }
+        raw(1, 5, &b)
+    };
+    assert!(LogEntry::from_bytes(&rotate(&[(1, &[1]), (2, &[])])).is_ok());
+    for (name, members) in [
+        ("unsorted members", vec![(2, &[][..]), (1, &[][..])]),
+        ("duplicate members", vec![(1, &[][..]), (1, &[][..])]),
+        ("unsorted commits", vec![(1, &[2, 1][..])]),
+        ("duplicate commits", vec![(1, &[1, 1][..])]),
+    ] {
+        assert_eq!(
+            LogEntry::from_bytes(&rotate(&members)),
+            Err(LogError::Malformed),
+            "{name}"
+        );
+    }
+}
+
+#[test]
+fn encode_rejects_non_canonical_entries() {
+    let add = |scope, ck_commits| {
+        unsigned(EntryBody::Add {
+            user: id(5),
+            keys: keys(6),
+            role: Role::Viewer,
+            scope,
+            ck_commits,
+        })
+    };
+    let bad = [
+        add(
+            Scope::Selected(vec![id(2), id(1)]),
+            vec![commit(2, 1), commit(1, 1)],
+        ),
+        add(
+            Scope::Selected(vec![id(1), id(1)]),
+            vec![commit(1, 1), commit(1, 1)],
+        ),
+        add(Scope::Selected(vec![id(1)]), vec![commit(2, 1)]),
+        add(Scope::Selected(vec![id(1)]), vec![]),
+        add(Scope::All, vec![commit(1, 1)]),
+        add(Scope::None, vec![commit(1, 1)]),
+        unsigned(EntryBody::Rotate {
+            key_id: 1,
+            vk_commit: [0; 32],
+            cak_key_id: 1,
+            cak_commit: [0; 32],
+            members: vec![
+                MemberCks {
+                    user: id(2),
+                    ck_commits: vec![],
+                },
+                MemberCks {
+                    user: id(1),
+                    ck_commits: vec![],
+                },
+            ],
+        }),
+        unsigned(EntryBody::Rotate {
+            key_id: 1,
+            vk_commit: [0; 32],
+            cak_key_id: 1,
+            cak_commit: [0; 32],
+            members: vec![MemberCks {
+                user: id(1),
+                ck_commits: vec![commit(2, 0), commit(1, 0)],
+            }],
+        }),
+    ];
+    for u in bad {
+        assert_eq!(u.encode(), Err(LogError::Malformed));
+        assert_eq!(u.signing_message(), Err(LogError::Malformed));
+        assert_eq!(u.into_signed([0; 64]), Err(LogError::Malformed));
+    }
+}
+
+#[test]
+fn decode_rejects_bad_framing() {
+    let entry = sign(&key(1), unsigned(all_bodies()[1].clone()));
+    let good = entry.to_bytes().to_vec();
+
+    let mut v = good.clone();
+    v[0] = 2;
+    assert_eq!(LogEntry::from_bytes(&v), Err(LogError::UnsupportedVersion));
+    v[0] = 0;
+    assert_eq!(LogEntry::from_bytes(&v), Err(LogError::UnsupportedVersion));
+
+    let mut v = good.clone();
+    v.push(0);
+    assert_eq!(LogEntry::from_bytes(&v), Err(LogError::Malformed));
+
+    // body_len off by one in either direction.
+    for delta in [1i64, -1] {
+        let mut v = good.clone();
+        let len = i64::from(u32::from_be_bytes(v[82..86].try_into().unwrap())) + delta;
+        v[82..86].copy_from_slice(&(len as u32).to_be_bytes());
+        assert_eq!(LogEntry::from_bytes(&v), Err(LogError::Malformed));
+    }
+
+    // Every strict prefix, including the empty one.
+    for n in 0..good.len() {
+        assert!(LogEntry::from_bytes(&good[..n]).is_err(), "prefix {n}");
+    }
+    assert_eq!(LogEntry::from_bytes(&[]), Err(LogError::Malformed));
+}
+
+#[test]
+fn size_limits() {
+    // Just under the limit: one Selected id costs 16 bytes in the scope and 48 in
+    // the commits, so build a Rotate with many members.
+    let member = |n: u32| MemberCks {
+        user: Uuid::from_u128(u128::from(n)),
+        ck_commits: vec![],
+    };
+    let rotate = |count: u32| {
+        unsigned(EntryBody::Rotate {
+            key_id: 1,
+            vk_commit: [0; 32],
+            cak_key_id: 1,
+            cak_commit: [0; 32],
+            members: (0..count).map(member).collect(),
+        })
+    };
+    // Fixed part: header 86 + 4+32+4+32+4 body + 64 signature; each member 20 bytes.
+    let fixed = HEADER_LEN + 76 + SIGNATURE_LEN;
+    let fit = u32::try_from((MAX_ENTRY_LEN - fixed) / 20).unwrap();
+    let ok = rotate(fit).into_signed([0; 64]).unwrap();
+    assert!(ok.to_bytes().len() <= MAX_ENTRY_LEN);
+    assert_eq!(LogEntry::from_bytes(ok.to_bytes()).unwrap(), ok);
+    assert_eq!(rotate(fit + 1).encode(), Err(LogError::TooLarge));
+    assert_eq!(
+        LogEntry::from_bytes(&vec![0; MAX_ENTRY_LEN + 1]),
+        Err(LogError::TooLarge)
+    );
+}
+
+#[test]
+fn signature_verifies_and_wrong_key_fails() {
+    let sk = key(3);
+    let entry = sign(&sk, unsigned(all_bodies()[5].clone()));
+    let pk = sk.verifying_key().to_bytes();
+    assert_eq!(entry.verify_signature(&pk), Ok(()));
+    let other = key(4).verifying_key().to_bytes();
+    assert_eq!(entry.verify_signature(&other), Err(LogError::BadSignature));
+    // A key that is not a valid point also fails rather than panicking.
+    assert_eq!(
+        entry.verify_signature(&[0xFF; 32]),
+        Err(LogError::BadSignature)
+    );
+}
+
+#[test]
+fn signature_covers_the_context() {
+    let sk = key(3);
+    let u = unsigned(all_bodies()[5].clone());
+    // Signing the bare encoding, without the context, must not verify.
+    let sig = sk.sign(&u.encode().unwrap()).to_bytes();
+    let entry = u.into_signed(sig).unwrap();
+    assert_eq!(
+        entry.verify_signature(&sk.verifying_key().to_bytes()),
+        Err(LogError::BadSignature)
+    );
+}
+
+#[test]
+fn every_flipped_byte_fails_decode_or_signature() {
+    let sk = key(5);
+    let pk = sk.verifying_key().to_bytes();
+    for body in all_bodies() {
+        let entry = sign(&sk, unsigned(body));
+        for i in 0..entry.to_bytes().len() {
+            let mut bytes = entry.to_bytes().to_vec();
+            bytes[i] ^= 0x01;
+            if let Ok(e) = LogEntry::from_bytes(&bytes) {
+                assert_eq!(
+                    e.verify_signature(&pk),
+                    Err(LogError::BadSignature),
+                    "byte {i}"
+                );
+            }
+        }
+    }
+}
+
+#[test]
+fn hash_is_sha256_and_changes_with_any_byte() {
+    let entry = sign(&key(5), unsigned(all_bodies()[6].clone()));
+    let want: Hash = Sha256::digest(entry.to_bytes()).into();
+    assert_eq!(entry.hash(), want);
+    for i in 0..entry.to_bytes().len() {
+        let mut bytes = entry.to_bytes().to_vec();
+        bytes[i] ^= 0x80;
+        let digest: Hash = Sha256::digest(&bytes).into();
+        assert_ne!(digest, entry.hash(), "byte {i}");
+        if let Ok(e) = LogEntry::from_bytes(&bytes) {
+            assert_ne!(e.hash(), entry.hash(), "byte {i}");
+        }
+    }
+}
+
+#[test]
+fn scope_covers() {
+    assert!(Scope::All.covers(id(1)));
+    assert!(!Scope::None.covers(id(1)));
+    let s = Scope::Selected(vec![id(1), id(3)]);
+    assert!(s.covers(id(1)) && s.covers(id(3)) && !s.covers(id(2)));
+    assert!(!Scope::Selected(vec![]).covers(id(1)));
+}
+
+#[test]
+fn narrowed_by_truth_table() {
+    let sel = |ids: &[u8]| Scope::Selected(ids.iter().map(|n| id(*n)).collect());
+    let cases: Vec<(Scope, Scope, bool)> = vec![
+        (Scope::All, Scope::All, false),
+        (Scope::All, Scope::None, true),
+        (Scope::All, sel(&[1]), true),
+        (Scope::All, sel(&[]), true),
+        (Scope::None, Scope::All, false),
+        (Scope::None, Scope::None, false),
+        (Scope::None, sel(&[1]), false),
+        (sel(&[1, 2]), Scope::All, false),
+        (sel(&[1, 2]), Scope::None, true),
+        (sel(&[1, 2]), sel(&[1, 2]), false),
+        (sel(&[1, 2]), sel(&[1, 2, 3]), false),
+        (sel(&[1, 2]), sel(&[1]), true),
+        (sel(&[1, 2]), sel(&[1, 3]), true),
+        (sel(&[1, 2]), sel(&[]), true),
+        (sel(&[]), Scope::None, false),
+        (sel(&[]), sel(&[1]), false),
+        (sel(&[]), Scope::All, false),
+    ];
+    for (old, new, want) in cases {
+        assert_eq!(old.narrowed_by(&new), want, "{old:?} -> {new:?}");
+    }
+}
+
+#[test]
+fn role_order_and_write() {
+    assert!(Role::Viewer < Role::Editor && Role::Editor < Role::Manager);
+    assert!(!Role::Viewer.can_write());
+    assert!(Role::Editor.can_write() && Role::Manager.can_write());
+}
+
+fn arb_uuid() -> impl Strategy<Value = Uuid> {
+    any::<[u8; 16]>().prop_map(Uuid::from_bytes)
+}
+
+fn arb_keys() -> impl Strategy<Value = PublicKeys> {
+    (any::<[u8; 32]>(), any::<[u8; 32]>())
+        .prop_map(|(x25519, ed25519)| PublicKeys { x25519, ed25519 })
+}
+
+fn arb_role() -> impl Strategy<Value = Role> {
+    prop_oneof![Just(Role::Viewer), Just(Role::Editor), Just(Role::Manager)]
+}
+
+fn arb_commits() -> impl Strategy<Value = Vec<CkCommitment>> {
+    prop::collection::btree_map(any::<[u8; 16]>(), any::<[u8; 32]>(), 0..5).prop_map(|m| {
+        m.into_iter()
+            .map(|(id, commitment)| CkCommitment {
+                credential_id: Uuid::from_bytes(id),
+                commitment,
+            })
+            .collect()
+    })
+}
+
+/// A canonical (scope, ck_commits) pair.
+fn arb_scope() -> impl Strategy<Value = (Scope, Vec<CkCommitment>)> {
+    prop_oneof![
+        Just((Scope::All, vec![])),
+        Just((Scope::None, vec![])),
+        arb_commits().prop_map(|c| (
+            Scope::Selected(c.iter().map(|x| x.credential_id).collect()),
+            c
+        )),
+    ]
+}
+
+fn arb_body() -> impl Strategy<Value = EntryBody> {
+    prop_oneof![
+        (
+            arb_uuid(),
+            arb_keys(),
+            any::<u32>(),
+            any::<[u8; 32]>(),
+            any::<u32>(),
+            any::<[u8; 32]>()
+        )
+            .prop_map(
+                |(creator, keys, key_id, vk_commit, cak_key_id, cak_commit)| {
+                    EntryBody::Genesis {
+                        creator,
+                        keys,
+                        key_id,
+                        vk_commit,
+                        cak_key_id,
+                        cak_commit,
+                    }
+                }
+            ),
+        (arb_uuid(), arb_keys(), arb_role(), arb_scope()).prop_map(
+            |(user, keys, role, (scope, ck_commits))| {
+                EntryBody::Add {
+                    user,
+                    keys,
+                    role,
+                    scope,
+                    ck_commits,
+                }
+            }
+        ),
+        (arb_uuid(), arb_role(), arb_scope()).prop_map(|(user, role, (scope, ck_commits))| {
+            EntryBody::Change {
+                user,
+                role,
+                scope,
+                ck_commits,
+            }
+        }),
+        arb_uuid().prop_map(|user| EntryBody::Remove { user }),
+        (
+            any::<u32>(),
+            any::<[u8; 32]>(),
+            any::<u32>(),
+            any::<[u8; 32]>(),
+            prop::collection::btree_map(any::<[u8; 16]>(), arb_commits(), 0..4),
+        )
+            .prop_map(|(key_id, vk_commit, cak_key_id, cak_commit, members)| {
+                EntryBody::Rotate {
+                    key_id,
+                    vk_commit,
+                    cak_key_id,
+                    cak_commit,
+                    members: members
+                        .into_iter()
+                        .map(|(user, ck_commits)| MemberCks {
+                            user: Uuid::from_bytes(user),
+                            ck_commits,
+                        })
+                        .collect(),
+                }
+            }),
+    ]
+}
+
+fn arb_unsigned() -> impl Strategy<Value = UnsignedEntry> {
+    (
+        arb_uuid(),
+        any::<u64>(),
+        any::<[u8; 32]>(),
+        any::<i64>(),
+        arb_uuid(),
+        arb_body(),
+    )
+        .prop_map(
+            |(vault_id, seq, prev_hash, time, signer, body)| UnsignedEntry {
+                vault_id,
+                seq,
+                prev_hash,
+                time,
+                signer,
+                body,
+            },
+        )
+}
+
+proptest! {
+    #[test]
+    fn valid_entries_round_trip(u in arb_unsigned(), seed in any::<[u8; 32]>()) {
+        let sk = SigningKey::from_bytes(&seed);
+        let entry = sign(&sk, u.clone());
+        let back = LogEntry::from_bytes(entry.to_bytes()).unwrap();
+        prop_assert_eq!(back.unsigned(), &u);
+        prop_assert_eq!(back.to_bytes(), entry.to_bytes());
+        prop_assert!(back.verify_signature(&sk.verifying_key().to_bytes()).is_ok());
+    }
+
+    #[test]
+    fn any_flipped_bit_is_rejected(
+        u in arb_unsigned(),
+        seed in any::<[u8; 32]>(),
+        pos in any::<prop::sample::Index>(),
+        bit in 0u8..8,
+    ) {
+        let sk = SigningKey::from_bytes(&seed);
+        let entry = sign(&sk, u);
+        let mut bytes = entry.to_bytes().to_vec();
+        let i = pos.index(bytes.len());
+        bytes[i] ^= 1 << bit;
+        if let Ok(e) = LogEntry::from_bytes(&bytes) {
+            prop_assert_eq!(
+                e.verify_signature(&sk.verifying_key().to_bytes()),
+                Err(LogError::BadSignature)
+            );
+        }
+    }
+
+    #[test]
+    fn decode_never_panics_on_arbitrary_bytes(bytes in prop::collection::vec(any::<u8>(), 0..400)) {
+        let _ = LogEntry::from_bytes(&bytes);
+    }
+}
diff --git a/crates/vault-log/src/error.rs b/crates/vault-log/src/error.rs
new file mode 100644
index 0000000000000000000000000000000000000000..bef7b13d7838794841f8ceb283378ed221fbe3f1
--- /dev/null
+++ b/crates/vault-log/src/error.rs
@@ -0,0 +1,64 @@
+//! The membership log's error type.
+
+/// Why a log entry, or a log, was refused.
+///
+/// The codec raises `Malformed`, `UnsupportedVersion`, `TooLarge` and
+/// `BadSignature`. The remaining variants are the replay rules of spec §4.3 and
+/// the checkpoint checks; they live here so every layer shares one type.
+#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
+pub enum LogError {
+    /// The bytes are not the canonical encoding of an entry.
+    #[error("malformed log entry")]
+    Malformed,
+    /// The entry's version byte is not [`LOG_VERSION`](crate::LOG_VERSION).
+    #[error("unsupported log version")]
+    UnsupportedVersion,
+    /// The encoded entry exceeds [`MAX_ENTRY_LEN`](crate::MAX_ENTRY_LEN).
+    #[error("log entry too large")]
+    TooLarge,
+    /// The signature does not verify.
+    #[error("bad signature")]
+    BadSignature,
+    /// A log with no entries.
+    #[error("empty log")]
+    Empty,
+    /// The entry belongs to another vault.
+    #[error("entry belongs to another vault")]
+    WrongVault,
+    /// The first entry is not a valid genesis, or a genesis appears later.
+    #[error("not a valid genesis entry")]
+    NotGenesis,
+    /// The sequence number is not the next one.
+    #[error("bad sequence number")]
+    BadSequence,
+    /// The previous-hash field does not match the head.
+    #[error("bad previous hash")]
+    BadPrevHash,
+    /// The signer may not make this change.
+    #[error("signer is not authorized")]
+    NotAuthorized,
+    /// The user is not a member.
+    #[error("unknown member")]
+    UnknownMember,
+    /// The user is already a member.
+    #[error("already a member")]
+    AlreadyMember,
+    /// The change would leave the vault without a manager.
+    #[error("the vault would have no manager")]
+    NoManager,
+    /// A manager's scope must be all credentials.
+    #[error("managers must have scope all")]
+    ManagerScope,
+    /// Key commitments do not match the members' scopes.
+    #[error("bad key commitments")]
+    BadCommitments,
+    /// A key id is not the previous one plus one.
+    #[error("bad key id")]
+    BadKeyId,
+    /// The log ends before a remembered checkpoint.
+    #[error("log is behind a remembered checkpoint")]
+    Rollback,
+    /// The log has a different entry than a remembered checkpoint.
+    #[error("log forks from a remembered checkpoint")]
+    Fork,
+}
diff --git a/crates/vault-log/src/lib.rs b/crates/vault-log/src/lib.rs
new file mode 100644
index 0000000000000000000000000000000000000000..8ae07e5ae47de22eedf89aac8de36bd7d72fa817
--- /dev/null
+++ b/crates/vault-log/src/lib.rs
@@ -0,0 +1,65 @@
+//! The membership log of a shared vault: entry format, signing message,
+//! verification and hashing (spec 2026-11-09 §4).
+//!
+//! The log is an append-only chain of signed entries. Each entry names its
+//! vault, its sequence number and the SHA-256 of the previous entry, and is
+//! signed by the member who made the change. This crate knows nothing of
+//! stores, HTTP or the vault crypto: it only defines the bytes.
+//!
+//! # Encoding
+//!
+//! All integers are big-endian. An entry is
+//!
+//! ```text
+//! version u8 ‖ vault_id 16 ‖ seq u64 ‖ prev_hash 32 ‖ time i64 ‖ signer 16
+//!   ‖ kind u8 ‖ body_len u32 ‖ body ‖ signature 64
+//! ```
+//!
+//! Bodies by kind:
+//!
+//! ```text
+//! 1 Genesis  creator 16 ‖ x25519 32 ‖ ed25519 32 ‖ key_id u32 ‖ vk_commit 32
+//!              ‖ cak_key_id u32 ‖ cak_commit 32
+//! 2 Add      user 16 ‖ x25519 32 ‖ ed25519 32 ‖ role u8 ‖ scope ‖ ck_commits
+//! 3 Change   user 16 ‖ role u8 ‖ scope ‖ ck_commits
+//! 4 Remove   user 16
+//! 5 Rotate   key_id u32 ‖ vk_commit 32 ‖ cak_key_id u32 ‖ cak_commit 32
+//!              ‖ member_count u32 ‖ (user 16 ‖ ck_commits)*
+//! ```
+//!
+//! `role` is 1 Viewer, 2 Editor, 3 Manager. `scope` is a tag (0 All, 1 None,
+//! 2 Selected) and, for Selected, `count u32 ‖ ids 16*`. `ck_commits` is
+//! `count u32 ‖ (credential_id 16 ‖ commitment 32)*`.
+//!
+//! The encoding is canonical: ids and rotation members are strictly ascending
+//! by their bytes, a Selected scope's ids equal the ids of the entry's
+//! `ck_commits` exactly, and All and None scopes carry no `ck_commits`. Both
+//! [`UnsignedEntry::encode`] and [`LogEntry::from_bytes`] enforce this, so
+//! one entry has one byte string and one hash.
+//!
+//! # Signing
+//!
+//! The signature is Ed25519 over [`SIGNING_CONTEXT`] followed by the encoded
+//! entry without the signature. The entry's hash, which the next entry
+//! chains to, is SHA-256 of the full encoding including the signature.
+
+#![forbid(unsafe_code)]
+
+mod entry;
+mod error;
+mod types;
+
+pub use entry::{EntryBody, LogEntry, UnsignedEntry};
+pub use error::LogError;
+pub use types::{CkCommitment, Commitment, MemberCks, PublicKeys, Role, Scope};
+
+/// The entry format version.
+pub const LOG_VERSION: u8 = 1;
+/// Domain separation prefix of every signature.
+pub const SIGNING_CONTEXT: &[u8] = b"halo vault log v1";
+/// Largest allowed encoded entry, signature included (1 MiB).
+pub const MAX_ENTRY_LEN: usize = 1 << 20;
+/// A SHA-256 entry hash.
+pub type Hash = [u8; 32];
+/// The `prev_hash` of the genesis entry.
+pub const GENESIS_PREV_HASH: Hash = [0; 32];
diff --git a/crates/vault-log/src/types.rs b/crates/vault-log/src/types.rs
new file mode 100644
index 0000000000000000000000000000000000000000..d227c3a884b12891fa22f6204411f605aa40eac2
--- /dev/null
+++ b/crates/vault-log/src/types.rs
@@ -0,0 +1,109 @@
+//! Value types shared by the log's entries.
+
+use uuid::Uuid;
+
+/// A 32-byte commitment to a key (spec §3.2). It reveals nothing about the key
+/// but lets a holder prove it has the right one.
+pub type Commitment = [u8; 32];
+
+/// A member's public keys, as pinned by the log.
+#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
+pub struct PublicKeys {
+    /// X25519 public key, used to seal keys to the member.
+    pub x25519: [u8; 32],
+    /// Ed25519 public key, which verifies the member's signatures.
+    pub ed25519: [u8; 32],
+}
+
+/// A member's role. Wire values: Viewer 1, Editor 2, Manager 3.
+#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
+pub enum Role {
+    /// Reads only.
+    Viewer,
+    /// Reads and writes.
+    Editor,
+    /// Reads, writes and manages membership.
+    Manager,
+}
+
+impl Role {
+    /// Whether the role may write to the vault (Editor and Manager).
+    pub fn can_write(self) -> bool {
+        matches!(self, Role::Editor | Role::Manager)
+    }
+
+    pub(crate) fn to_wire(self) -> u8 {
+        match self {
+            Role::Viewer => 1,
+            Role::Editor => 2,
+            Role::Manager => 3,
+        }
+    }
+
+    pub(crate) fn from_wire(tag: u8) -> Option<Role> {
+        match tag {
+            1 => Some(Role::Viewer),
+            2 => Some(Role::Editor),
+            3 => Some(Role::Manager),
+            _ => None,
+        }
+    }
+}
+
+/// Which credentials a member can read. Wire tag: All 0, None 1, Selected 2.
+///
+/// `Selected` carries credential ids; on the wire they are strictly ascending.
+/// `Selected(vec![])` is allowed and is distinct from `None`.
+#[derive(Debug, Clone, PartialEq, Eq, Hash)]
+pub enum Scope {
+    /// Every credential, including future ones.
+    All,
+    /// No credentials.
+    None,
+    /// Exactly these credentials.
+    Selected(Vec<Uuid>),
+}
+
+impl Scope {
+    /// Whether the scope covers `credential_id`.
+    pub fn covers(&self, credential_id: Uuid) -> bool {
+        match self {
+            Scope::All => true,
+            Scope::None => false,
+            Scope::Selected(ids) => ids.contains(&credential_id),
+        }
+    }
+
+    /// True when `new` covers fewer credentials than `self`: All to None,
+    /// All to Selected, Selected to None (when anything was selected), and
+    /// Selected to Selected missing any old id. Narrowing a member's scope
+    /// needs a key rotation, since the member already holds the keys.
+    pub fn narrowed_by(&self, new: &Scope) -> bool {
+        match (self, new) {
+            (Scope::None, _) | (_, Scope::All) => false,
+            (Scope::All, _) => true,
+            (Scope::Selected(old), Scope::None) => !old.is_empty(),
+            (Scope::Selected(old), Scope::Selected(kept)) => {
+                old.iter().any(|id| !kept.contains(id))
+            }
+        }
+    }
+}
+
+/// The commitment to one credential key (spec §3.2).
+#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
+pub struct CkCommitment {
+    /// The credential the key belongs to.
+    pub credential_id: Uuid,
+    /// The commitment to the credential key.
+    pub commitment: Commitment,
+}
+
+/// One member's credential-key commitments, as listed by a rotation.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct MemberCks {
+    /// The member.
+    pub user: Uuid,
+    /// Their new credential-key commitments, strictly ascending by id.
+    pub ck_commits: Vec<CkCommitment>,
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A Cargo.lock Cargo.toml crates/vault-log/Cargo.toml crates/vault-log/src/entry.rs crates/vault-log/src/entry/tests.rs crates/vault-log/src/error.rs crates/vault-log/src/lib.rs crates/vault-log/src/types.rs
git commit -m "$(cat <<'MSG'
feat(vault-log): add the membership log's entry format and signatures

Adds the halo-vault-log crate: the canonical, strictly decoded encoding of the
five entry kinds, the Ed25519 signing message with its domain context, strict
signature verification and SHA-256 entry hashing. Role, Scope and commitment
types, with Scope::narrowed_by, come with it.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

### Task 2: feat(vault-log): replay the membership log and check checkpoints

**Files:**
- Modify `crates/vault-log/src/lib.rs`
- Create `crates/vault-log/src/replay.rs`
- Create `crates/vault-log/src/replay/tests.rs`

**Interfaces:**
- Consumes: Task 1's types and `LogEntry`.
- Produces (`halo_vault_log`):
  - `Member { keys: PublicKeys, role: Role, scope: Scope, ck_commits: Vec<CkCommitment> }`;
  - `LogState { vault_id, creator, members: BTreeMap<Uuid, Member>, key_id: u32, vk_commit, cak_key_id: u32, cak_commit, head_seq: u64, head_hash: Hash }` with `from_genesis(&LogEntry)`, `apply(&mut self, &LogEntry) -> Result<(), LogError>` (unchanged on error), `member(Uuid)`, `is_manager(Uuid)`, `checkpoint()`, `next_entry(signer, time, body) -> UnsignedEntry`;
  - `replay(vault_id, &[LogEntry]) -> Result<LogState, LogError>`;
  - `genesis_entry(vault_id, time, creator, keys, key_id, vk_commit, cak_key_id, cak_commit) -> UnsignedEntry`;
  - `Checkpoint { seq: u64, hash: Hash }`, `check_checkpoint(&[LogEntry], Checkpoint) -> Result<(), LogError>` (`Rollback` or `Fork`).
- Rules (spec §4.3): genesis signed by its creator, who becomes a Manager with scope All; each later entry has the next seq and the previous hash, is signed by a current Manager (or is a member's own `remove`), and the signature is checked against the key the log holds for the signer; `add` names a non-member, `change` and `remove` name members; a Manager's scope is All; at least one Manager always remains; `rotate` raises both key ids by one and lists exactly the Selected members with commitments for exactly their ids.

**Tests:** One test per rule, reaching every replay error; a removed Manager can't sign; a Viewer can leave; the last Manager can't leave or be demoted; a rotate with a missing, extra or wrong member fails; a failed apply leaves the state unchanged; checkpoints give Ok, Rollback (empty, short, seq beyond the log) and Fork. A proptest builds random valid logs through `next_entry`: replaying matches step-by-step application, and dropping (any but the last) or swapping entries fails.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/vault-log/src/lib.rs b/crates/vault-log/src/lib.rs
index 8ae07e5ae47de22eedf89aac8de36bd7d72fa817..f4754e275d621295b41f8d2a69654d4f0a1af4a0 100644
--- a/crates/vault-log/src/lib.rs
+++ b/crates/vault-log/src/lib.rs
@@ -42,15 +42,26 @@
 //! The signature is Ed25519 over [`SIGNING_CONTEXT`] followed by the encoded
 //! entry without the signature. The entry's hash, which the next entry
 //! chains to, is SHA-256 of the full encoding including the signature.
+//!
+//! # Replay
+//!
+//! [`replay`] folds a log into a [`LogState`], the members with their roles,
+//! scopes and credential-key commitments, plus the current key ids and
+//! commitments and the head. [`LogState::apply`] checks the rules of spec §4.3
+//! for the next entry (chain, signer, membership, managers, rotation) and
+//! leaves the state unchanged when one fails. A [`Checkpoint`] is a remembered
+//! head; [`check_checkpoint`] detects a log that was rolled back or forked.
 
 #![forbid(unsafe_code)]
 
 mod entry;
 mod error;
+mod replay;
 mod types;
 
 pub use entry::{EntryBody, LogEntry, UnsignedEntry};
 pub use error::LogError;
+pub use replay::{check_checkpoint, genesis_entry, replay, Checkpoint, LogState, Member};
 pub use types::{CkCommitment, Commitment, MemberCks, PublicKeys, Role, Scope};
 
 /// The entry format version.
diff --git a/crates/vault-log/src/replay.rs b/crates/vault-log/src/replay.rs
new file mode 100644
index 0000000000000000000000000000000000000000..71968707772780c0c54a81d4b228c2492fc54bf5
--- /dev/null
+++ b/crates/vault-log/src/replay.rs
@@ -0,0 +1,393 @@
+//! Replaying the membership log (spec §4.3): the rules that decide whether an
+//! entry may follow the log so far, the state they build, and checkpoint
+//! checks against a remembered head.
+
+use std::collections::BTreeMap;
+
+use uuid::Uuid;
+
+use crate::types::{CkCommitment, Commitment, MemberCks, PublicKeys, Role, Scope};
+use crate::{EntryBody, Hash, LogEntry, LogError, UnsignedEntry, GENESIS_PREV_HASH};
+
+/// One member as the log has left them.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct Member {
+    /// The keys pinned when the member was added.
+    pub keys: PublicKeys,
+    /// Their role.
+    pub role: Role,
+    /// Their credential scope.
+    pub scope: Scope,
+    /// Commitments to the credential keys they hold, strictly ascending by id.
+    pub ck_commits: Vec<CkCommitment>,
+}
+
+/// The vault's membership and key commitments after some prefix of the log.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct LogState {
+    /// The vault.
+    pub vault_id: Uuid,
+    /// The creating user.
+    pub creator: Uuid,
+    /// Current members by user id.
+    pub members: BTreeMap<Uuid, Member>,
+    /// Id of the current vault key.
+    pub key_id: u32,
+    /// Commitment to the current vault key.
+    pub vk_commit: Commitment,
+    /// Id of the current credential-access key.
+    pub cak_key_id: u32,
+    /// Commitment to the current credential-access key.
+    pub cak_commit: Commitment,
+    /// Sequence number of the last applied entry.
+    pub head_seq: u64,
+    /// Hash of the last applied entry.
+    pub head_hash: Hash,
+}
+
+/// A remembered log head: the entry at `seq` has hash `hash`.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub struct Checkpoint {
+    /// Sequence number of the entry.
+    pub seq: u64,
+    /// Hash of the entry.
+    pub hash: Hash,
+}
+
+/// What a validated entry does to the state; applying it cannot fail.
+enum Effect<'a> {
+    Add(Uuid, Member),
+    Change(Uuid, Role, &'a Scope, &'a [CkCommitment]),
+    Remove(Uuid),
+    Rotate {
+        key_id: u32,
+        vk_commit: Commitment,
+        cak_key_id: u32,
+        cak_commit: Commitment,
+        members: &'a [MemberCks],
+    },
+}
+
+impl LogState {
+    /// Builds the state from a genesis entry, checking the genesis rules: a
+    /// Genesis body, seq 0, zero previous hash, signed by the creator, whose
+    /// key is in the body. The creator becomes a Manager with scope All.
+    pub fn from_genesis(entry: &LogEntry) -> Result<LogState, LogError> {
+        let EntryBody::Genesis {
+            creator,
+            keys,
+            key_id,
+            vk_commit,
+            cak_key_id,
+            cak_commit,
+        } = entry.body()
+        else {
+            return Err(LogError::NotGenesis);
+        };
+        let u = entry.unsigned();
+        if u.seq != 0 {
+            return Err(LogError::BadSequence);
+        }
+        if u.prev_hash != GENESIS_PREV_HASH {
+            return Err(LogError::BadPrevHash);
+        }
+        if u.signer != *creator {
+            return Err(LogError::NotAuthorized);
+        }
+        entry.verify_signature(&keys.ed25519)?;
+        let creator_member = Member {
+            keys: *keys,
+            role: Role::Manager,
+            scope: Scope::All,
+            ck_commits: Vec::new(),
+        };
+        Ok(LogState {
+            vault_id: u.vault_id,
+            creator: *creator,
+            members: BTreeMap::from([(*creator, creator_member)]),
+            key_id: *key_id,
+            vk_commit: *vk_commit,
+            cak_key_id: *cak_key_id,
+            cak_commit: *cak_commit,
+            head_seq: 0,
+            head_hash: entry.hash(),
+        })
+    }
+
+    /// Checks every rule for the next entry and applies it. On error the
+    /// state is unchanged.
+    pub fn apply(&mut self, entry: &LogEntry) -> Result<(), LogError> {
+        let effect = self.validate(entry)?;
+        match effect {
+            Effect::Add(user, member) => {
+                self.members.insert(user, member);
+            }
+            Effect::Change(user, role, scope, ck_commits) => {
+                if let Some(m) = self.members.get_mut(&user) {
+                    m.role = role;
+                    m.scope = scope.clone();
+                    m.ck_commits = ck_commits.to_vec();
+                }
+            }
+            Effect::Remove(user) => {
+                self.members.remove(&user);
+            }
+            Effect::Rotate {
+                key_id,
+                vk_commit,
+                cak_key_id,
+                cak_commit,
+                members,
+            } => {
+                self.key_id = key_id;
+                self.vk_commit = vk_commit;
+                self.cak_key_id = cak_key_id;
+                self.cak_commit = cak_commit;
+                for listed in members {
+                    if let Some(m) = self.members.get_mut(&listed.user) {
+                        m.ck_commits = listed.ck_commits.clone();
+                    }
+                }
+            }
+        }
+        self.head_seq = entry.seq();
+        self.head_hash = entry.hash();
+        Ok(())
+    }
+
+    /// Checks every rule without changing the state.
+    fn validate<'a>(&self, entry: &'a LogEntry) -> Result<Effect<'a>, LogError> {
+        let u = entry.unsigned();
+        if u.vault_id != self.vault_id {
+            return Err(LogError::WrongVault);
+        }
+        if self.head_seq.checked_add(1) != Some(u.seq) {
+            return Err(LogError::BadSequence);
+        }
+        if u.prev_hash != self.head_hash {
+            return Err(LogError::BadPrevHash);
+        }
+        if matches!(u.body, EntryBody::Genesis { .. }) {
+            return Err(LogError::NotGenesis);
+        }
+
+        let signer = self.members.get(&u.signer).ok_or(LogError::NotAuthorized)?;
+        let leaving = matches!(&u.body, EntryBody::Remove { user } if *user == u.signer);
+        if signer.role != Role::Manager && !leaving {
+            return Err(LogError::NotAuthorized);
+        }
+        entry.verify_signature(&signer.keys.ed25519)?;
+
+        match &u.body {
+            EntryBody::Genesis { .. } => Err(LogError::NotGenesis),
+            EntryBody::Add {
+                user,
+                keys,
+                role,
+                scope,
+                ck_commits,
+            } => {
+                if self.members.contains_key(user) {
+                    return Err(LogError::AlreadyMember);
+                }
+                check_manager_scope(*role, scope)?;
+                Ok(Effect::Add(
+                    *user,
+                    Member {
+                        keys: *keys,
+                        role: *role,
+                        scope: scope.clone(),
+                        ck_commits: ck_commits.clone(),
+                    },
+                ))
+            }
+            EntryBody::Change {
+                user,
+                role,
+                scope,
+                ck_commits,
+            } => {
+                if !self.members.contains_key(user) {
+                    return Err(LogError::UnknownMember);
+                }
+                check_manager_scope(*role, scope)?;
+                if *role != Role::Manager && self.is_last_manager(*user) {
+                    return Err(LogError::NoManager);
+                }
+                Ok(Effect::Change(*user, *role, scope, ck_commits))
+            }
+            EntryBody::Remove { user } => {
+                if !self.members.contains_key(user) {
+                    return Err(LogError::UnknownMember);
+                }
+                if self.is_last_manager(*user) {
+                    return Err(LogError::NoManager);
+                }
+                Ok(Effect::Remove(*user))
+            }
+            EntryBody::Rotate {
+                key_id,
+                vk_commit,
+                cak_key_id,
+                cak_commit,
+                members,
+            } => {
+                if self.key_id.checked_add(1) != Some(*key_id)
+                    || self.cak_key_id.checked_add(1) != Some(*cak_key_id)
+                {
+                    return Err(LogError::BadKeyId);
+                }
+                self.check_rotation_members(members)?;
+                Ok(Effect::Rotate {
+                    key_id: *key_id,
+                    vk_commit: *vk_commit,
+                    cak_key_id: *cak_key_id,
+                    cak_commit: *cak_commit,
+                    members,
+                })
+            }
+        }
+    }
+
+    /// The listed members must be exactly the members with a Selected scope,
+    /// each with commitments for exactly their scope's credentials. Only the
+    /// ids can be checked here: the log never sees keys, so a member's app
+    /// checks each commitment's value against the credential key it unseals.
+    fn check_rotation_members(&self, listed: &[MemberCks]) -> Result<(), LogError> {
+        let selected: Vec<(&Uuid, &Vec<Uuid>)> = self
+            .members
+            .iter()
+            .filter_map(|(user, m)| match &m.scope {
+                Scope::Selected(ids) => Some((user, ids)),
+                _ => None,
+            })
+            .collect();
+        if selected.len() != listed.len() {
+            return Err(LogError::BadCommitments);
+        }
+        for ((user, ids), entry) in selected.into_iter().zip(listed) {
+            let same_ids = entry.ck_commits.len() == ids.len()
+                && entry
+                    .ck_commits
+                    .iter()
+                    .zip(ids)
+                    .all(|(c, id)| c.credential_id == *id);
+            if entry.user != *user || !same_ids {
+                return Err(LogError::BadCommitments);
+            }
+        }
+        Ok(())
+    }
+
+    /// Whether `user` is the only Manager.
+    fn is_last_manager(&self, user: Uuid) -> bool {
+        self.is_manager(user)
+            && self
+                .members
+                .iter()
+                .all(|(id, m)| *id == user || m.role != Role::Manager)
+    }
+
+    /// The member `user`, if they are one.
+    pub fn member(&self, user: Uuid) -> Option<&Member> {
+        self.members.get(&user)
+    }
+
+    /// Whether `user` is a member with the Manager role.
+    pub fn is_manager(&self, user: Uuid) -> bool {
+        self.member(user).is_some_and(|m| m.role == Role::Manager)
+    }
+
+    /// The checkpoint for the current head.
+    pub fn checkpoint(&self) -> Checkpoint {
+        Checkpoint {
+            seq: self.head_seq,
+            hash: self.head_hash,
+        }
+    }
+
+    /// An unsigned entry that would follow the head: this vault, seq
+    /// `head_seq + 1`, `prev_hash` the head hash. A replayed head is always
+    /// below `u64::MAX` (`apply` refuses to overflow), so the add saturates
+    /// only for a state built by hand, whose entry `apply` then refuses.
+    pub fn next_entry(&self, signer: Uuid, time: i64, body: EntryBody) -> UnsignedEntry {
+        UnsignedEntry {
+            vault_id: self.vault_id,
+            seq: self.head_seq.saturating_add(1),
+            prev_hash: self.head_hash,
+            time,
+            signer,
+            body,
+        }
+    }
+}
+
+fn check_manager_scope(role: Role, scope: &Scope) -> Result<(), LogError> {
+    if role == Role::Manager && *scope != Scope::All {
+        return Err(LogError::ManagerScope);
+    }
+    Ok(())
+}
+
+/// Replays a whole log from its genesis. `Empty` if there are no entries,
+/// `WrongVault` if the genesis belongs to another vault.
+pub fn replay(vault_id: Uuid, entries: &[LogEntry]) -> Result<LogState, LogError> {
+    let (genesis, rest) = entries.split_first().ok_or(LogError::Empty)?;
+    if genesis.vault_id() != vault_id {
+        return Err(LogError::WrongVault);
+    }
+    let mut state = LogState::from_genesis(genesis)?;
+    for entry in rest {
+        state.apply(entry)?;
+    }
+    Ok(state)
+}
+
+/// The unsigned genesis entry for a new vault: seq 0, zero previous hash,
+/// signed (by the caller) as `creator`.
+#[allow(clippy::too_many_arguments)]
+pub fn genesis_entry(
+    vault_id: Uuid,
+    time: i64,
+    creator: Uuid,
+    keys: PublicKeys,
+    key_id: u32,
+    vk_commit: Commitment,
+    cak_key_id: u32,
+    cak_commit: Commitment,
+) -> UnsignedEntry {
+    UnsignedEntry {
+        vault_id,
+        seq: 0,
+        prev_hash: GENESIS_PREV_HASH,
+        time,
+        signer: creator,
+        body: EntryBody::Genesis {
+            creator,
+            keys,
+            key_id,
+            vk_commit,
+            cak_key_id,
+            cak_commit,
+        },
+    }
+}
+
+/// Checks a full log (seq 0 onward) against a remembered checkpoint.
+/// `Rollback` when the log ends before `checkpoint.seq`; `Fork` when the
+/// entry at that seq has another hash. This compares hashes only: run
+/// [`replay`] on the same entries first, so an unverified log a server
+/// sent is never taken as consistent.
+pub fn check_checkpoint(entries: &[LogEntry], checkpoint: Checkpoint) -> Result<(), LogError> {
+    let entry = usize::try_from(checkpoint.seq)
+        .ok()
+        .and_then(|i| entries.get(i))
+        .ok_or(LogError::Rollback)?;
+    if entry.hash() != checkpoint.hash {
+        return Err(LogError::Fork);
+    }
+    Ok(())
+}
+
+#[cfg(test)]
+mod tests;
diff --git a/crates/vault-log/src/replay/tests.rs b/crates/vault-log/src/replay/tests.rs
new file mode 100644
index 0000000000000000000000000000000000000000..fc6439b5e507ed2860f5433de6069f047c7ce249
--- /dev/null
+++ b/crates/vault-log/src/replay/tests.rs
@@ -0,0 +1,717 @@
+use ed25519_dalek::{Signer, SigningKey};
+use proptest::prelude::*;
+
+use super::*;
+use crate::MemberCks;
+
+fn id(n: u8) -> Uuid {
+    Uuid::from_bytes([n; 16])
+}
+
+fn sk(user: u8) -> SigningKey {
+    SigningKey::from_bytes(&[user; 32])
+}
+
+fn keys(user: u8) -> PublicKeys {
+    PublicKeys {
+        x25519: [user; 32],
+        ed25519: sk(user).verifying_key().to_bytes(),
+    }
+}
+
+fn cks(ids: &[u8]) -> Vec<CkCommitment> {
+    ids.iter()
+        .map(|&n| CkCommitment {
+            credential_id: id(n),
+            commitment: [n ^ 0x55; 32],
+        })
+        .collect()
+}
+
+fn selected(ids: &[u8]) -> (Scope, Vec<CkCommitment>) {
+    (
+        Scope::Selected(ids.iter().map(|&n| id(n)).collect()),
+        cks(ids),
+    )
+}
+
+const VAULT: u8 = 0xA0;
+
+fn sign_as(user: u8, u: UnsignedEntry) -> LogEntry {
+    let sig = sk(user).sign(&u.signing_message().unwrap()).to_bytes();
+    u.into_signed(sig).unwrap()
+}
+
+fn genesis_unsigned(vault: u8, creator: u8) -> UnsignedEntry {
+    genesis_entry(
+        id(vault),
+        100,
+        id(creator),
+        keys(creator),
+        1,
+        [1; 32],
+        1,
+        [2; 32],
+    )
+}
+
+fn genesis_for(vault: u8, creator: u8) -> LogEntry {
+    sign_as(creator, genesis_unsigned(vault, creator))
+}
+
+/// A vault created by user 1.
+fn fresh() -> (LogState, Vec<LogEntry>) {
+    let g = genesis_for(VAULT, 1);
+    (LogState::from_genesis(&g).unwrap(), vec![g])
+}
+
+fn add(user: u8, role: Role, scope: (Scope, Vec<CkCommitment>)) -> EntryBody {
+    EntryBody::Add {
+        user: id(user),
+        keys: keys(user),
+        role,
+        scope: scope.0,
+        ck_commits: scope.1,
+    }
+}
+
+fn change(user: u8, role: Role, scope: (Scope, Vec<CkCommitment>)) -> EntryBody {
+    EntryBody::Change {
+        user: id(user),
+        role,
+        scope: scope.0,
+        ck_commits: scope.1,
+    }
+}
+
+fn remove(user: u8) -> EntryBody {
+    EntryBody::Remove { user: id(user) }
+}
+
+fn rotate(key_id: u32, members: &[(u8, &[u8])]) -> EntryBody {
+    EntryBody::Rotate {
+        key_id,
+        vk_commit: [7; 32],
+        cak_key_id: key_id,
+        cak_commit: [8; 32],
+        members: members
+            .iter()
+            .map(|(u, ids)| MemberCks {
+                user: id(*u),
+                ck_commits: cks(ids),
+            })
+            .collect(),
+    }
+}
+
+/// Signs `body` as `signer` on top of `state` and applies it.
+fn push(
+    state: &mut LogState,
+    log: &mut Vec<LogEntry>,
+    signer: u8,
+    body: EntryBody,
+) -> Result<(), LogError> {
+    let e = sign_as(signer, state.next_entry(id(signer), 200, body));
+    state.apply(&e)?;
+    log.push(e);
+    Ok(())
+}
+
+/// Applies an entry expected to fail and checks the state is untouched.
+fn assert_apply_fails(state: &LogState, entry: &LogEntry, want: LogError) {
+    let mut s = state.clone();
+    assert_eq!(s.apply(entry), Err(want));
+    assert_eq!(&s, state, "state must be unchanged on error");
+}
+
+/// As `assert_apply_fails`, for a well-formed next entry signed by `signer`.
+fn assert_fails(state: &LogState, signer: u8, body: EntryBody, want: LogError) {
+    let e = sign_as(signer, state.next_entry(id(signer), 200, body));
+    assert_apply_fails(state, &e, want);
+}
+
+/// Users 1 (creator, Manager), 2 (Viewer, All), 3 (Editor, Selected [10, 11]).
+fn team() -> (LogState, Vec<LogEntry>) {
+    let (mut s, mut l) = fresh();
+    push(
+        &mut s,
+        &mut l,
+        1,
+        add(2, Role::Viewer, (Scope::All, vec![])),
+    )
+    .unwrap();
+    push(&mut s, &mut l, 1, add(3, Role::Editor, selected(&[10, 11]))).unwrap();
+    (s, l)
+}
+
+// Genesis
+
+#[test]
+fn genesis_builds_the_state() {
+    let g = genesis_for(VAULT, 1);
+    let s = LogState::from_genesis(&g).unwrap();
+    assert_eq!(s.vault_id, id(VAULT));
+    assert_eq!(s.creator, id(1));
+    assert_eq!((s.key_id, s.vk_commit), (1, [1; 32]));
+    assert_eq!((s.cak_key_id, s.cak_commit), (1, [2; 32]));
+    assert_eq!((s.head_seq, s.head_hash), (0, g.hash()));
+    assert_eq!(
+        s.members.get(&id(1)),
+        Some(&Member {
+            keys: keys(1),
+            role: Role::Manager,
+            scope: Scope::All,
+            ck_commits: vec![],
+        })
+    );
+    assert_eq!(s.members.len(), 1);
+    assert!(s.is_manager(id(1)));
+    assert!(!s.is_manager(id(2)));
+    assert_eq!(s.member(id(1)).map(|m| m.role), Some(Role::Manager));
+    assert_eq!(
+        s.checkpoint(),
+        Checkpoint {
+            seq: 0,
+            hash: g.hash()
+        }
+    );
+}
+
+#[test]
+fn genesis_rules() {
+    let (s, _) = fresh();
+    let not_genesis = sign_as(1, s.next_entry(id(1), 0, remove(1)));
+    assert_eq!(
+        LogState::from_genesis(&not_genesis),
+        Err(LogError::NotGenesis)
+    );
+
+    let mut u = genesis_unsigned(VAULT, 1);
+    u.seq = 1;
+    assert_eq!(
+        LogState::from_genesis(&sign_as(1, u)),
+        Err(LogError::BadSequence)
+    );
+
+    let mut u = genesis_unsigned(VAULT, 1);
+    u.prev_hash = [1; 32];
+    assert_eq!(
+        LogState::from_genesis(&sign_as(1, u)),
+        Err(LogError::BadPrevHash)
+    );
+
+    let mut u = genesis_unsigned(VAULT, 1);
+    u.signer = id(2);
+    assert_eq!(
+        LogState::from_genesis(&sign_as(1, u)),
+        Err(LogError::NotAuthorized)
+    );
+
+    // Signed by a key other than the creator's key in the body.
+    assert_eq!(
+        LogState::from_genesis(&sign_as(9, genesis_unsigned(VAULT, 1))),
+        Err(LogError::BadSignature)
+    );
+}
+
+// Chain rules
+
+#[test]
+fn later_entries_must_chain() {
+    let (s, _) = fresh();
+    let body = || add(2, Role::Viewer, (Scope::All, vec![]));
+
+    let mut u = s.next_entry(id(1), 0, body());
+    u.vault_id = id(0xA1);
+    assert_apply_fails(&s, &sign_as(1, u), LogError::WrongVault);
+
+    for seq in [0, 2, u64::MAX] {
+        let mut u = s.next_entry(id(1), 0, body());
+        u.seq = seq;
+        assert_apply_fails(&s, &sign_as(1, u), LogError::BadSequence);
+    }
+
+    let mut u = s.next_entry(id(1), 0, body());
+    u.prev_hash = [3; 32];
+    assert_apply_fails(&s, &sign_as(1, u), LogError::BadPrevHash);
+
+    // A second genesis, even one that chains correctly.
+    let genesis_again = genesis_unsigned(VAULT, 1).body;
+    assert_fails(&s, 1, genesis_again, LogError::NotGenesis);
+}
+
+#[test]
+fn head_advances_with_each_entry() {
+    let (mut s, mut l) = fresh();
+    push(
+        &mut s,
+        &mut l,
+        1,
+        add(2, Role::Viewer, (Scope::All, vec![])),
+    )
+    .unwrap();
+    assert_eq!((s.head_seq, s.head_hash), (1, l[1].hash()));
+    push(&mut s, &mut l, 1, remove(2)).unwrap();
+    assert_eq!((s.head_seq, s.head_hash), (2, l[2].hash()));
+    assert_eq!(
+        s.checkpoint(),
+        Checkpoint {
+            seq: 2,
+            hash: l[2].hash()
+        }
+    );
+    let e = s.next_entry(id(1), 5, remove(1));
+    assert_eq!(
+        (e.vault_id, e.seq, e.prev_hash, e.time, e.signer),
+        (id(VAULT), 3, l[2].hash(), 5, id(1))
+    );
+}
+
+// Signer rules
+
+#[test]
+fn signer_must_be_a_manager_member() {
+    let (s, _) = team();
+    let body = || add(4, Role::Viewer, (Scope::All, vec![]));
+    // A Viewer, an Editor and a stranger cannot manage.
+    assert_fails(&s, 2, body(), LogError::NotAuthorized);
+    assert_fails(&s, 3, body(), LogError::NotAuthorized);
+    assert_fails(&s, 9, body(), LogError::NotAuthorized);
+    assert_fails(&s, 2, remove(3), LogError::NotAuthorized);
+    assert_fails(&s, 3, rotate(2, &[(3, &[10, 11])]), LogError::NotAuthorized);
+}
+
+#[test]
+fn signature_must_match_the_signers_state_key() {
+    let (s, _) = team();
+    // Signed with user 9's key but naming user 1.
+    let u = s.next_entry(id(1), 0, add(4, Role::Viewer, (Scope::All, vec![])));
+    assert_apply_fails(&s, &sign_as(9, u), LogError::BadSignature);
+}
+
+#[test]
+fn leaving_works_for_a_viewer_and_an_editor() {
+    let (mut s, mut l) = team();
+    push(&mut s, &mut l, 2, remove(2)).unwrap();
+    assert!(s.member(id(2)).is_none());
+    push(&mut s, &mut l, 3, remove(3)).unwrap();
+    assert!(s.member(id(3)).is_none());
+    assert_eq!(replay(id(VAULT), &l).unwrap(), s);
+}
+
+#[test]
+fn a_non_manager_may_only_remove_themselves() {
+    let (s, _) = team();
+    assert_fails(&s, 2, remove(3), LogError::NotAuthorized);
+    // The exception needs the right signature too.
+    let u = s.next_entry(id(2), 0, remove(2));
+    assert_apply_fails(&s, &sign_as(3, u), LogError::BadSignature);
+}
+
+#[test]
+fn a_removed_manager_cannot_sign_later() {
+    let (mut s, mut l) = fresh();
+    push(
+        &mut s,
+        &mut l,
+        1,
+        add(2, Role::Manager, (Scope::All, vec![])),
+    )
+    .unwrap();
+    push(&mut s, &mut l, 1, remove(2)).unwrap();
+    assert_fails(
+        &s,
+        2,
+        add(4, Role::Viewer, (Scope::All, vec![])),
+        LogError::NotAuthorized,
+    );
+}
+
+// Membership rules
+
+#[test]
+fn add_applies_and_rejects_existing_members() {
+    let (mut s, mut l) = team();
+    assert_fails(
+        &s,
+        1,
+        add(2, Role::Editor, (Scope::All, vec![])),
+        LogError::AlreadyMember,
+    );
+    assert_fails(
+        &s,
+        1,
+        add(1, Role::Manager, (Scope::All, vec![])),
+        LogError::AlreadyMember,
+    );
+    push(
+        &mut s,
+        &mut l,
+        1,
+        add(4, Role::Editor, (Scope::None, vec![])),
+    )
+    .unwrap();
+    assert_eq!(
+        s.member(id(4)),
+        Some(&Member {
+            keys: keys(4),
+            role: Role::Editor,
+            scope: Scope::None,
+            ck_commits: vec![],
+        })
+    );
+    assert_eq!(s.member(id(3)).unwrap().ck_commits, cks(&[10, 11]));
+}
+
+#[test]
+fn change_applies_and_needs_a_member() {
+    let (mut s, mut l) = team();
+    assert_fails(
+        &s,
+        1,
+        change(9, Role::Viewer, (Scope::All, vec![])),
+        LogError::UnknownMember,
+    );
+    push(
+        &mut s,
+        &mut l,
+        1,
+        change(3, Role::Viewer, selected(&[10, 11, 12])),
+    )
+    .unwrap();
+    let m = s.member(id(3)).unwrap();
+    assert_eq!(m.role, Role::Viewer);
+    assert_eq!(m.scope, selected(&[10, 11, 12]).0);
+    assert_eq!(m.ck_commits, cks(&[10, 11, 12]));
+    assert_eq!(m.keys, keys(3));
+}
+
+#[test]
+fn remove_applies_and_needs_a_member() {
+    let (mut s, mut l) = team();
+    assert_fails(&s, 1, remove(9), LogError::UnknownMember);
+    push(&mut s, &mut l, 1, remove(3)).unwrap();
+    assert!(s.member(id(3)).is_none());
+    assert_eq!(s.members.len(), 2);
+}
+
+#[test]
+fn managers_need_scope_all() {
+    let (s, _) = team();
+    assert_fails(
+        &s,
+        1,
+        add(4, Role::Manager, (Scope::None, vec![])),
+        LogError::ManagerScope,
+    );
+    assert_fails(
+        &s,
+        1,
+        add(4, Role::Manager, selected(&[10])),
+        LogError::ManagerScope,
+    );
+    assert_fails(
+        &s,
+        1,
+        change(3, Role::Manager, selected(&[10, 11])),
+        LogError::ManagerScope,
+    );
+    let (mut s, mut l) = team();
+    push(
+        &mut s,
+        &mut l,
+        1,
+        change(3, Role::Manager, (Scope::All, vec![])),
+    )
+    .unwrap();
+    assert!(s.is_manager(id(3)));
+}
+
+#[test]
+fn the_last_manager_cannot_leave_or_be_demoted() {
+    let (s, _) = team();
+    assert_fails(&s, 1, remove(1), LogError::NoManager);
+    assert_fails(
+        &s,
+        1,
+        change(1, Role::Editor, (Scope::All, vec![])),
+        LogError::NoManager,
+    );
+    // Staying a Manager is fine, and with a second Manager the first may
+    // leave, after which the second is the last.
+    let (mut s, mut l) = team();
+    push(
+        &mut s,
+        &mut l,
+        1,
+        change(1, Role::Manager, (Scope::All, vec![])),
+    )
+    .unwrap();
+    push(
+        &mut s,
+        &mut l,
+        1,
+        change(2, Role::Manager, (Scope::All, vec![])),
+    )
+    .unwrap();
+    push(&mut s, &mut l, 1, remove(1)).unwrap();
+    assert_fails(&s, 2, remove(2), LogError::NoManager);
+    assert_fails(
+        &s,
+        2,
+        change(2, Role::Viewer, (Scope::All, vec![])),
+        LogError::NoManager,
+    );
+}
+
+// Rotation
+
+#[test]
+fn rotate_replaces_keys_and_commitments() {
+    let (mut s, mut l) = team();
+    let mut body = rotate(2, &[(3, &[10, 11])]);
+    if let EntryBody::Rotate { members, .. } = &mut body {
+        members[0].ck_commits[0].commitment = [0xEE; 32];
+    }
+    push(&mut s, &mut l, 1, body).unwrap();
+    assert_eq!((s.key_id, s.vk_commit), (2, [7; 32]));
+    assert_eq!((s.cak_key_id, s.cak_commit), (2, [8; 32]));
+    assert_eq!(
+        s.member(id(3)).unwrap().ck_commits[0].commitment,
+        [0xEE; 32]
+    );
+    assert_eq!(s.member(id(3)).unwrap().ck_commits[1], cks(&[10, 11])[1]);
+    assert_eq!(s.head_seq, 3);
+    assert!(s.member(id(2)).unwrap().ck_commits.is_empty());
+    push(&mut s, &mut l, 1, rotate(3, &[(3, &[10, 11])])).unwrap();
+    assert_eq!(replay(id(VAULT), &l).unwrap(), s);
+}
+
+#[test]
+fn rotate_key_ids_must_advance_by_one() {
+    let (s, _) = team();
+    let members: &[(u8, &[u8])] = &[(3, &[10, 11])];
+    for bad in [0, 1, 3] {
+        assert_fails(&s, 1, rotate(bad, members), LogError::BadKeyId);
+    }
+    for bad_cak in [1, 5] {
+        let mut body = rotate(2, members);
+        if let EntryBody::Rotate { cak_key_id, .. } = &mut body {
+            *cak_key_id = bad_cak;
+        }
+        assert_fails(&s, 1, body, LogError::BadKeyId);
+    }
+}
+
+#[test]
+fn rotate_rejects_a_missing_or_extra_selected_member() {
+    let (mut s, mut l) = team();
+    // Missing: user 3 is Selected but not listed.
+    assert_fails(&s, 1, rotate(2, &[]), LogError::BadCommitments);
+    // Extra: user 2 has scope All, user 9 is no member.
+    assert_fails(
+        &s,
+        1,
+        rotate(2, &[(2, &[]), (3, &[10, 11])]),
+        LogError::BadCommitments,
+    );
+    assert_fails(
+        &s,
+        1,
+        rotate(2, &[(3, &[10, 11]), (9, &[])]),
+        LogError::BadCommitments,
+    );
+    // Wrong member for the Selected slot.
+    assert_fails(
+        &s,
+        1,
+        rotate(2, &[(2, &[10, 11])]),
+        LogError::BadCommitments,
+    );
+    // A second Selected member must be listed too.
+    push(&mut s, &mut l, 1, add(4, Role::Viewer, selected(&[12]))).unwrap();
+    assert_fails(
+        &s,
+        1,
+        rotate(2, &[(3, &[10, 11])]),
+        LogError::BadCommitments,
+    );
+    push(&mut s, &mut l, 1, rotate(2, &[(3, &[10, 11]), (4, &[12])])).unwrap();
+}
+
+#[test]
+fn rotate_rejects_commitments_for_the_wrong_credentials() {
+    let (s, _) = team();
+    assert_fails(&s, 1, rotate(2, &[(3, &[10])]), LogError::BadCommitments);
+    assert_fails(
+        &s,
+        1,
+        rotate(2, &[(3, &[10, 11, 12])]),
+        LogError::BadCommitments,
+    );
+    assert_fails(
+        &s,
+        1,
+        rotate(2, &[(3, &[10, 12])]),
+        LogError::BadCommitments,
+    );
+}
+
+#[test]
+fn an_empty_selected_scope_is_listed_by_rotation() {
+    let (mut s, mut l) = fresh();
+    push(
+        &mut s,
+        &mut l,
+        1,
+        add(2, Role::Viewer, (Scope::Selected(vec![]), vec![])),
+    )
+    .unwrap();
+    assert_fails(&s, 1, rotate(2, &[]), LogError::BadCommitments);
+    push(&mut s, &mut l, 1, rotate(2, &[(2, &[])])).unwrap();
+}
+
+// replay and checkpoints
+
+#[test]
+fn replay_rules() {
+    assert_eq!(replay(id(VAULT), &[]), Err(LogError::Empty));
+    let g = genesis_for(0xA1, 1);
+    assert_eq!(replay(id(VAULT), &[g]), Err(LogError::WrongVault));
+    let (s, l) = team();
+    assert_eq!(replay(id(VAULT), &l).unwrap(), s);
+    // A log that does not start with a genesis.
+    assert_eq!(replay(id(VAULT), &l[1..]), Err(LogError::NotGenesis));
+}
+
+#[test]
+fn checkpoint_is_ok_rollback_or_fork() {
+    let (s, l) = team();
+    assert_eq!(check_checkpoint(&l, s.checkpoint()), Ok(()));
+    let first = Checkpoint {
+        seq: 0,
+        hash: l[0].hash(),
+    };
+    assert_eq!(check_checkpoint(&l, first), Ok(()));
+    assert_eq!(
+        check_checkpoint(&l[..2], s.checkpoint()),
+        Err(LogError::Rollback)
+    );
+    assert_eq!(
+        check_checkpoint(&[], s.checkpoint()),
+        Err(LogError::Rollback)
+    );
+    let far = Checkpoint {
+        seq: u64::MAX,
+        hash: [0; 32],
+    };
+    assert_eq!(check_checkpoint(&l, far), Err(LogError::Rollback));
+    // Another history of the same length.
+    let (mut s2, mut l2) = fresh();
+    push(
+        &mut s2,
+        &mut l2,
+        1,
+        add(2, Role::Viewer, (Scope::All, vec![])),
+    )
+    .unwrap();
+    push(
+        &mut s2,
+        &mut l2,
+        1,
+        add(4, Role::Viewer, (Scope::All, vec![])),
+    )
+    .unwrap();
+    assert_eq!(check_checkpoint(&l2, s.checkpoint()), Err(LogError::Fork));
+}
+
+// Property test: random valid histories
+
+/// Builds a valid history from random choices. Each step picks an operation
+/// and its parameters from `(op, a, b, c)`; steps that would be invalid are
+/// skipped, so every entry pushed is valid.
+fn build(steps: &[(u8, u8, u8, u8)]) -> (LogState, Vec<LogEntry>) {
+    let (mut s, mut l) = fresh();
+    for &(op, a, b, c) in steps {
+        let users: Vec<u8> = s.members.keys().map(|u| u.as_bytes()[0]).collect();
+        let managers: Vec<u8> = users
+            .iter()
+            .copied()
+            .filter(|&u| s.is_manager(id(u)))
+            .collect();
+        let manager = managers[a as usize % managers.len()];
+        let target = 1 + b % 6;
+        let role = [Role::Viewer, Role::Editor, Role::Manager][(c % 3) as usize];
+        let scope = if role == Role::Manager {
+            (Scope::All, vec![])
+        } else {
+            match (c / 3) % 3 {
+                0 => (Scope::All, vec![]),
+                1 => (Scope::None, vec![]),
+                _ => {
+                    let ids: Vec<u8> = (10..14).filter(|i| (a >> (i - 10)) & 1 == 1).collect();
+                    selected(&ids)
+                }
+            }
+        };
+        let (signer, body) = match op % 4 {
+            0 if !users.contains(&target) => (manager, add(target, role, scope)),
+            1 if users.contains(&target) && (role == Role::Manager || managers != [target]) => {
+                (manager, change(target, role, scope))
+            }
+            2 if users.contains(&target) && managers != [target] => {
+                let signer = if c % 2 == 0 { target } else { manager };
+                (signer, remove(target))
+            }
+            3 => {
+                let listed: Vec<(u8, Vec<u8>)> = s
+                    .members
+                    .iter()
+                    .filter_map(|(u, m)| match &m.scope {
+                        Scope::Selected(ids) => Some((
+                            u.as_bytes()[0],
+                            ids.iter().map(|i| i.as_bytes()[0]).collect(),
+                        )),
+                        _ => None,
+                    })
+                    .collect();
+                let members: Vec<(u8, &[u8])> =
+                    listed.iter().map(|(u, ids)| (*u, ids.as_slice())).collect();
+                (manager, rotate(s.key_id + 1, &members))
+            }
+            _ => continue,
+        };
+        push(&mut s, &mut l, signer, body).expect("generated entry is valid");
+    }
+    (s, l)
+}
+
+proptest! {
+    #![proptest_config(ProptestConfig::with_cases(32))]
+
+    #[test]
+    fn random_histories_replay_and_reject_tampering(
+        steps in prop::collection::vec(any::<(u8, u8, u8, u8)>(), 0..16),
+        i in any::<prop::sample::Index>(),
+        j in any::<prop::sample::Index>(),
+    ) {
+        let (stepwise, log) = build(&steps);
+        prop_assert_eq!(replay(id(VAULT), &log).unwrap(), stepwise);
+
+        if log.len() > 1 {
+            // Dropping any entry but the last breaks the chain (dropping the
+            // last just gives a shorter, valid log).
+            let mut shorter = log.clone();
+            shorter.remove(i.index(log.len() - 1));
+            prop_assert!(replay(id(VAULT), &shorter).is_err());
+
+            // Swapping two different entries breaks it too.
+            let a = i.index(log.len());
+            let b = (a + 1 + j.index(log.len() - 1)) % log.len();
+            prop_assert_ne!(a, b);
+            let mut swapped = log.clone();
+            swapped.swap(a, b);
+            prop_assert!(replay(id(VAULT), &swapped).is_err());
+        }
+    }
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A crates/vault-log/src/lib.rs crates/vault-log/src/replay.rs crates/vault-log/src/replay/tests.rs
git commit -m "$(cat <<'MSG'
feat(vault-log): replay the membership log and check checkpoints

LogState folds the log into members, roles, scopes and key commitments,
enforcing the spec 4.3 rules; a failed apply leaves the state unchanged.
Checkpoints detect a log that was rolled back or forked.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

### Task 3: feat(vault): add key commitments, grant sealing helpers and fingerprints

**Files:**
- Create `crates/core-vault/src/commitment.rs`
- Create `crates/core-vault/src/fingerprint.rs`
- Modify `crates/core-vault/src/lib.rs`
- Modify `crates/core-vault/src/sealed.rs`
- Modify `crates/core-vault/src/user_keys.rs`

**Interfaces:**
- Consumes: the existing `seal_to` / `open_sealed`, `UserKeyPair`, `UserPublicKeys`, `VaultKey`.
- Produces (`halo_core_vault`):
  - `commit_vault_key(&VaultKey, vault_id, key_id: u32) -> [u8; 32]`, `commit_cak(&VaultKey, vault_id, cak_key_id: u32) -> [u8; 32]`, `commit_credential_key(&VaultKey, vault_id, credential_id) -> [u8; 32]`: HKDF-SHA256(ikm = key, salt = vault id, info = `"halo key commit v1"` ‖ `"vk"`/`"cak"` ‖ key id u32 BE, or `"ck"` ‖ credential id);
  - `PURPOSE_CAK = "cak"`, `PURPOSE_CREDENTIAL_KEY = "credential-key"`;
  - `seal_cak` / `open_cak(keys, vault_id, user_id, sealed) -> Result<VaultKey, VaultError>`; `seal_credential_key` / `open_credential_key(keys, vault_id, user_id, credential_id, sealed)`;
  - `UserKeyPair::sign(&self, message: &[u8]) -> [u8; 64]` (Ed25519); `UserKeyPair::personal_key(&self, vault_id: Uuid, user_id: Uuid) -> VaultKey` = HKDF-SHA256(ikm = the X25519 secret, salt = vault id, info = `"halo personal key v1"` ‖ user id), never sent anywhere;
  - `Fingerprint(pub [u8; 32])` = SHA-256(x25519 ‖ ed25519) via `fingerprint(&UserPublicKeys)`, with `digit_groups() -> [String; 6]` (group i = bytes 5i..5i+5 as a big-endian 40-bit number mod 100000, zero-padded), `display()`, `qr_payload(user_id) -> "halo-fp:<uuid>:<64 hex>"`, `parse_qr(&str) -> Option<(Uuid, Fingerprint)>`.

**Tests:** Commitments are deterministic and separated by key, vault, key id, credential id and kind; every seal/open pair round-trips, purposes don't cross and wrong ids fail; `sign` verifies with ed25519-dalek; fingerprint digits match an independent computation and the literal `25873 60152 08055 20003 97610 98233` for the all-zero key pair; QR payloads round-trip and malformed ones (uppercase, simple-form UUIDs, wrong lengths, extra text) are refused.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/core-vault/src/commitment.rs b/crates/core-vault/src/commitment.rs
new file mode 100644
index 0000000000000000000000000000000000000000..9771708cd12b1cbb212b3f38d32b916176ff4034
--- /dev/null
+++ b/crates/core-vault/src/commitment.rs
@@ -0,0 +1,103 @@
+//! Key commitments for the membership log (spec 2026-11-09 §3.2).
+//!
+//! The log records a commitment to each key a member is granted, never the
+//! key. A commitment is HKDF-SHA256(ikm = key, salt = vault id,
+//! info = "halo key commit v1" ‖ context), so it is bound to the vault and to
+//! what the key is for: the same bytes committed as a vault key, a CAK or a
+//! credential key give unrelated values. A member checks the key they unseal
+//! against the log's commitment before using it.
+
+use hkdf::Hkdf;
+use sha2::Sha256;
+use uuid::Uuid;
+
+use crate::VaultKey;
+
+const INFO: &[u8] = b"halo key commit v1";
+
+fn commit(key: &VaultKey, vault_id: Uuid, context: &[u8]) -> [u8; 32] {
+    let mut info = Vec::with_capacity(INFO.len() + context.len());
+    info.extend_from_slice(INFO);
+    info.extend_from_slice(context);
+    let hk = Hkdf::<Sha256>::new(Some(vault_id.as_bytes()), key.as_bytes());
+    let mut out = [0u8; 32];
+    // A 32-byte output is always within HKDF-SHA256's limit.
+    if hk.expand(&info, &mut out).is_err() {
+        unreachable!("32 bytes is a valid HKDF-SHA256 output length");
+    }
+    out
+}
+
+/// Commitment to the vault key `key_id` (context `"vk" ‖ key_id` as u32 BE).
+pub fn commit_vault_key(vk: &VaultKey, vault_id: Uuid, key_id: u32) -> [u8; 32] {
+    let mut context = b"vk".to_vec();
+    context.extend_from_slice(&key_id.to_be_bytes());
+    commit(vk, vault_id, &context)
+}
+
+/// Commitment to the CAK `cak_key_id` (context `"cak" ‖ cak_key_id` as u32 BE).
+pub fn commit_cak(cak: &VaultKey, vault_id: Uuid, cak_key_id: u32) -> [u8; 32] {
+    let mut context = b"cak".to_vec();
+    context.extend_from_slice(&cak_key_id.to_be_bytes());
+    commit(cak, vault_id, &context)
+}
+
+/// Commitment to one credential's key (context `"ck" ‖ credential_id`, 16 bytes).
+pub fn commit_credential_key(ck: &VaultKey, vault_id: Uuid, credential_id: Uuid) -> [u8; 32] {
+    let mut context = b"ck".to_vec();
+    context.extend_from_slice(credential_id.as_bytes());
+    commit(ck, vault_id, &context)
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    fn key(b: u8) -> VaultKey {
+        VaultKey::from_bytes([b; 32])
+    }
+
+    #[test]
+    fn commitments_are_deterministic() {
+        let v = Uuid::from_u128(7);
+        assert_eq!(
+            commit_vault_key(&key(1), v, 1),
+            commit_vault_key(&key(1), v, 1)
+        );
+        assert_eq!(commit_cak(&key(1), v, 1), commit_cak(&key(1), v, 1));
+        let c = Uuid::from_u128(9);
+        assert_eq!(
+            commit_credential_key(&key(1), v, c),
+            commit_credential_key(&key(1), v, c)
+        );
+    }
+
+    #[test]
+    fn commitments_are_separated_by_key_vault_id_and_kind() {
+        let (v, w) = (Uuid::from_u128(7), Uuid::from_u128(8));
+        let base = commit_vault_key(&key(1), v, 1);
+        assert_ne!(base, commit_vault_key(&key(2), v, 1));
+        assert_ne!(base, commit_vault_key(&key(1), w, 1));
+        assert_ne!(base, commit_vault_key(&key(1), v, 2));
+        // Same bytes and id, different kind.
+        assert_ne!(base, commit_cak(&key(1), v, 1));
+        let cak = commit_cak(&key(1), v, 1);
+        assert_ne!(cak, commit_cak(&key(1), v, 2));
+        assert_ne!(cak, commit_cak(&key(1), w, 1));
+        assert_ne!(cak, commit_cak(&key(2), v, 1));
+
+        let (c, d) = (Uuid::from_u128(1), Uuid::from_u128(2));
+        let ck = commit_credential_key(&key(1), v, c);
+        assert_ne!(ck, commit_credential_key(&key(1), v, d));
+        assert_ne!(ck, commit_credential_key(&key(1), w, c));
+        assert_ne!(ck, commit_credential_key(&key(2), v, c));
+        assert_ne!(ck, base);
+        assert_ne!(ck, cak);
+    }
+
+    #[test]
+    fn a_commitment_is_not_the_key() {
+        let k = key(5);
+        assert_ne!(commit_vault_key(&k, Uuid::nil(), 1), *k.as_bytes());
+    }
+}
diff --git a/crates/core-vault/src/fingerprint.rs b/crates/core-vault/src/fingerprint.rs
new file mode 100644
index 0000000000000000000000000000000000000000..8bf065116865b4acc56fd43d2ba66bbc215b622f
--- /dev/null
+++ b/crates/core-vault/src/fingerprint.rs
@@ -0,0 +1,171 @@
+//! Fingerprints for verifying a member's public keys out of band
+//! (spec 2026-11-09 §4.4).
+//!
+//! The fingerprint is SHA-256(x25519 ‖ ed25519). People compare it as six
+//! groups of five digits, or scan it as a QR payload that also names the user.
+
+use data_encoding::HEXLOWER;
+use sha2::{Digest, Sha256};
+use uuid::Uuid;
+
+use crate::UserPublicKeys;
+
+const QR_PREFIX: &str = "halo-fp:";
+
+/// SHA-256 of a user's two public keys.
+#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
+pub struct Fingerprint(pub [u8; 32]);
+
+/// The fingerprint of `keys`: SHA-256(x25519 ‖ ed25519).
+pub fn fingerprint(keys: &UserPublicKeys) -> Fingerprint {
+    let mut hasher = Sha256::new();
+    hasher.update(keys.x25519);
+    hasher.update(keys.ed25519);
+    Fingerprint(hasher.finalize().into())
+}
+
+impl Fingerprint {
+    /// Six groups of five digits: group `i` is the big-endian integer of
+    /// bytes `5i..5i+5` (40 bits) modulo 100000, zero-padded.
+    pub fn digit_groups(&self) -> [String; 6] {
+        std::array::from_fn(|i| {
+            let mut wide = [0u8; 8];
+            wide[3..].copy_from_slice(&self.0[5 * i..5 * i + 5]);
+            format!("{:05}", u64::from_be_bytes(wide) % 100_000)
+        })
+    }
+
+    /// The digit groups joined by single spaces, e.g. `"12345 67890 ..."`.
+    pub fn display(&self) -> String {
+        self.digit_groups().join(" ")
+    }
+
+    /// `"halo-fp:<user id, hyphenated lowercase>:<64 lowercase hex digits>"`.
+    pub fn qr_payload(&self, user_id: Uuid) -> String {
+        format!(
+            "{QR_PREFIX}{}:{}",
+            user_id.hyphenated(),
+            HEXLOWER.encode(&self.0)
+        )
+    }
+
+    /// Reverses [`Self::qr_payload`]; anything not in exactly that form is `None`.
+    pub fn parse_qr(payload: &str) -> Option<(Uuid, Fingerprint)> {
+        let rest = payload.strip_prefix(QR_PREFIX)?;
+        let (id, hex) = rest.split_once(':')?;
+        let user_id = Uuid::parse_str(id).ok()?;
+        if user_id.hyphenated().to_string() != id {
+            return None;
+        }
+        let bytes = HEXLOWER.decode(hex.as_bytes()).ok()?;
+        let digest: [u8; 32] = bytes.try_into().ok()?;
+        Some((user_id, Fingerprint(digest)))
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    fn keys(x: u8, e: u8) -> UserPublicKeys {
+        UserPublicKeys {
+            x25519: [x; 32],
+            ed25519: [e; 32],
+        }
+    }
+
+    #[test]
+    fn digits_match_the_definition() {
+        let k = UserPublicKeys {
+            x25519: std::array::from_fn(|i| i as u8),
+            ed25519: std::array::from_fn(|i| 255 - i as u8),
+        };
+        // Independent computation from the definition.
+        let mut input = Vec::new();
+        input.extend_from_slice(&k.x25519);
+        input.extend_from_slice(&k.ed25519);
+        let digest = Sha256::digest(&input);
+        let expected: Vec<String> = (0..6)
+            .map(|i| {
+                let mut n: u64 = 0;
+                for b in &digest[5 * i..5 * i + 5] {
+                    n = (n << 8) | u64::from(*b);
+                }
+                format!("{:05}", n % 100_000)
+            })
+            .collect();
+        let fp = fingerprint(&k);
+        assert_eq!(fp.0[..], digest[..]);
+        assert_eq!(fp.digit_groups().to_vec(), expected);
+        assert_eq!(fp.display(), expected.join(" "));
+    }
+
+    #[test]
+    fn a_fixed_key_pair_has_a_fixed_display() {
+        assert_eq!(
+            fingerprint(&keys(0, 0)).display(),
+            "25873 60152 08055 20003 97610 98233"
+        );
+    }
+
+    #[test]
+    fn either_key_changes_the_fingerprint() {
+        let base = fingerprint(&keys(1, 2));
+        assert_ne!(base, fingerprint(&keys(3, 2)));
+        assert_ne!(base, fingerprint(&keys(1, 3)));
+        assert_ne!(fingerprint(&keys(1, 2)), fingerprint(&keys(2, 1)));
+    }
+
+    #[test]
+    fn groups_are_five_digits() {
+        let fp = Fingerprint([0; 32]);
+        assert_eq!(fp.display(), "00000 00000 00000 00000 00000 00000");
+        for g in fingerprint(&keys(9, 9)).digit_groups() {
+            assert_eq!(g.len(), 5);
+            assert!(g.bytes().all(|b| b.is_ascii_digit()));
+        }
+    }
+
+    #[test]
+    fn qr_payload_round_trips() {
+        let fp = fingerprint(&keys(4, 5));
+        let user = Uuid::from_u128(0xAB);
+        let payload = fp.qr_payload(user);
+        assert_eq!(
+            payload,
+            format!(
+                "halo-fp:00000000-0000-0000-0000-0000000000ab:{}",
+                HEXLOWER.encode(&fp.0)
+            )
+        );
+        assert_eq!(Fingerprint::parse_qr(&payload), Some((user, fp)));
+    }
+
+    #[test]
+    fn bad_qr_payloads_are_none() {
+        let fp = fingerprint(&keys(4, 5));
+        let user = Uuid::from_u128(0xAB);
+        let good = fp.qr_payload(user);
+        let hex = HEXLOWER.encode(&fp.0);
+        let id = user.hyphenated().to_string();
+        let bad = [
+            String::new(),
+            "halo-fp:".to_string(),
+            good.replacen("halo-fp:", "halo-fq:", 1),
+            good[..good.len() - 1].to_string(),
+            format!("{good}0"),
+            format!("{good}:"),
+            good.to_uppercase(),
+            format!("halo-fp:{}:{hex}", id.to_uppercase()),
+            format!("halo-fp:{}:{hex}", user.simple()),
+            format!("halo-fp:not-a-uuid:{hex}"),
+            format!("halo-fp:{id}:{}", hex.to_uppercase()),
+            format!("halo-fp:{id}:{}zz", &hex[..62]),
+            format!("halo-fp:{id}"),
+            format!(" {good}"),
+        ];
+        for payload in bad {
+            assert_eq!(Fingerprint::parse_qr(&payload), None, "{payload:?}");
+        }
+    }
+}
diff --git a/crates/core-vault/src/lib.rs b/crates/core-vault/src/lib.rs
index 600a156c918c1ed66f68f00f970e84a31bfe4dda..99cda5c5523461b59020a3798d1736a67d3d11b2 100644
--- a/crates/core-vault/src/lib.rs
+++ b/crates/core-vault/src/lib.rs
@@ -1,26 +1,32 @@
 #![forbid(unsafe_code)]
 
+mod commitment;
 mod credential_key;
 mod envelope;
 mod error;
+mod fingerprint;
 mod header;
 mod key;
 mod recovery;
 mod sealed;
 mod user_keys;
 
+pub use commitment::{commit_cak, commit_credential_key, commit_vault_key};
 pub use credential_key::{
     derive_cak, unwrap_credential_key, wrap_credential_key, CAK_DERIVED_KEY_ID,
 };
 pub use envelope::{open, seal, Envelope, RecordAad, ENVELOPE_VERSION};
 pub use error::VaultError;
+pub use fingerprint::{fingerprint, Fingerprint};
 pub use header::{
     create_vault, create_vault_with_id, KdfParams, NewVault, VaultHeader, HEADER_VERSION,
 };
 pub use key::VaultKey;
 pub use recovery::RecoveryKey;
 pub use sealed::{
-    open_sealed, open_vault_key, seal_to, seal_vault_key, PURPOSE_VAULT_KEY, SEALED_VERSION,
+    open_cak, open_credential_key, open_sealed, open_vault_key, seal_cak, seal_credential_key,
+    seal_to, seal_vault_key, PURPOSE_CAK, PURPOSE_CREDENTIAL_KEY, PURPOSE_VAULT_KEY,
+    SEALED_VERSION,
 };
 pub use user_keys::{
     create_user_keys, NewUserKeys, UserKeyPair, UserPublicKeys, USER_PRIVATE_KEY_LEN,
diff --git a/crates/core-vault/src/sealed.rs b/crates/core-vault/src/sealed.rs
index d437798d344c5e2ce10c204b7aff301bbc1ec720..654ffff357076bc8cefd64bb7f1071fb03b06fb0 100644
--- a/crates/core-vault/src/sealed.rs
+++ b/crates/core-vault/src/sealed.rs
@@ -33,6 +33,11 @@ const INFO: &[u8] = b"halo sealed box v1";
 
 /// The purpose of a vault key sealed to a member (ids: vault id, user id).
 pub const PURPOSE_VAULT_KEY: &str = "vault-key";
+/// The purpose of a CAK sealed to a member (ids: vault id, user id; spec 2026-11-09 §3.1).
+pub const PURPOSE_CAK: &str = "cak";
+/// The purpose of one credential's key sealed to a member
+/// (ids: vault id, user id, credential id; spec 2026-11-09 §3.1).
+pub const PURPOSE_CREDENTIAL_KEY: &str = "credential-key";
 
 fn aad(purpose: &str, ids: &[Uuid]) -> Result<Vec<u8>, VaultError> {
     let purpose_len = u16::try_from(purpose.len()).map_err(|_| VaultError::Malformed)?;
@@ -165,6 +170,61 @@ pub fn open_vault_key(
     VaultKey::from_slice(&plain)
 }
 
+/// Seals the CAK to a member (purpose `"cak"`, ids `vault_id ‖ user_id`).
+pub fn seal_cak(
+    recipient: &UserPublicKeys,
+    vault_id: Uuid,
+    user_id: Uuid,
+    cak: &VaultKey,
+) -> Result<Vec<u8>, VaultError> {
+    seal_to(recipient, PURPOSE_CAK, &[vault_id, user_id], cak.as_bytes())
+}
+
+/// Opens a CAK sealed by [`seal_cak`].
+pub fn open_cak(
+    keys: &UserKeyPair,
+    vault_id: Uuid,
+    user_id: Uuid,
+    sealed: &[u8],
+) -> Result<VaultKey, VaultError> {
+    let plain = open_sealed(keys, PURPOSE_CAK, &[vault_id, user_id], sealed)?;
+    VaultKey::from_slice(&plain)
+}
+
+/// Seals one credential's key to a member (purpose `"credential-key"`, ids
+/// `vault_id ‖ user_id ‖ credential_id`).
+pub fn seal_credential_key(
+    recipient: &UserPublicKeys,
+    vault_id: Uuid,
+    user_id: Uuid,
+    credential_id: Uuid,
+    ck: &VaultKey,
+) -> Result<Vec<u8>, VaultError> {
+    seal_to(
+        recipient,
+        PURPOSE_CREDENTIAL_KEY,
+        &[vault_id, user_id, credential_id],
+        ck.as_bytes(),
+    )
+}
+
+/// Opens a credential key sealed by [`seal_credential_key`].
+pub fn open_credential_key(
+    keys: &UserKeyPair,
+    vault_id: Uuid,
+    user_id: Uuid,
+    credential_id: Uuid,
+    sealed: &[u8],
+) -> Result<VaultKey, VaultError> {
+    let plain = open_sealed(
+        keys,
+        PURPOSE_CREDENTIAL_KEY,
+        &[vault_id, user_id, credential_id],
+        sealed,
+    )?;
+    VaultKey::from_slice(&plain)
+}
+
 #[cfg(test)]
 mod tests {
     use super::*;
@@ -208,6 +268,76 @@ mod tests {
         );
     }
 
+    #[test]
+    fn cak_and_credential_key_boxes_round_trip() {
+        let keys = UserKeyPair::generate();
+        let (v, u, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
+        let k = VaultKey::generate();
+
+        let cak = seal_cak(&keys.public(), v, u, &k).unwrap();
+        assert_eq!(
+            open_cak(&keys, v, u, &cak).unwrap().as_bytes(),
+            k.as_bytes()
+        );
+        let ck = seal_credential_key(&keys.public(), v, u, c, &k).unwrap();
+        assert_eq!(
+            open_credential_key(&keys, v, u, c, &ck).unwrap().as_bytes(),
+            k.as_bytes()
+        );
+    }
+
+    #[test]
+    fn purposes_do_not_cross() {
+        let keys = UserKeyPair::generate();
+        let (v, u, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
+        let k = VaultKey::generate();
+        let cak = seal_cak(&keys.public(), v, u, &k).unwrap();
+        let vk = seal_vault_key(&keys.public(), v, u, &k).unwrap();
+        let ck = seal_credential_key(&keys.public(), v, u, c, &k).unwrap();
+        let denied = VaultError::Decrypt;
+
+        assert_eq!(open_vault_key(&keys, v, u, &cak).unwrap_err(), denied);
+        assert_eq!(open_cak(&keys, v, u, &vk).unwrap_err(), denied);
+        assert_eq!(open_cak(&keys, v, u, &ck).unwrap_err(), denied);
+        assert_eq!(
+            open_credential_key(&keys, v, u, c, &cak).unwrap_err(),
+            denied
+        );
+    }
+
+    #[test]
+    fn wrong_ids_fail_to_open() {
+        let keys = UserKeyPair::generate();
+        let (v, u, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
+        let k = VaultKey::generate();
+        let denied = VaultError::Decrypt;
+
+        let cak = seal_cak(&keys.public(), v, u, &k).unwrap();
+        assert_eq!(open_cak(&keys, u, v, &cak).unwrap_err(), denied);
+        assert_eq!(
+            open_cak(&keys, v, Uuid::new_v4(), &cak).unwrap_err(),
+            denied
+        );
+        let ck = seal_credential_key(&keys.public(), v, u, c, &k).unwrap();
+        assert_eq!(
+            open_credential_key(&keys, v, u, Uuid::new_v4(), &ck).unwrap_err(),
+            denied
+        );
+        assert_eq!(
+            open_credential_key(&keys, v, Uuid::new_v4(), c, &ck).unwrap_err(),
+            denied
+        );
+        assert_eq!(
+            open_credential_key(&keys, Uuid::new_v4(), u, c, &ck).unwrap_err(),
+            denied
+        );
+        // Another user's key doesn't open it either.
+        assert_eq!(
+            open_cak(&UserKeyPair::generate(), v, u, &cak).unwrap_err(),
+            denied
+        );
+    }
+
     #[test]
     fn short_and_unknown_versions_are_refused() {
         let keys = UserKeyPair::generate();
diff --git a/crates/core-vault/src/user_keys.rs b/crates/core-vault/src/user_keys.rs
index 42e1d6ee9fca4f4869beadc5b40464f1e725d422..5d24dcf80a8285a17f59f01057eb6c9190c0bc46 100644
--- a/crates/core-vault/src/user_keys.rs
+++ b/crates/core-vault/src/user_keys.rs
@@ -19,13 +19,18 @@ use std::fmt;
 
 use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
 use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
-use ed25519_dalek::SigningKey;
+use ed25519_dalek::{Signer, SigningKey};
+use hkdf::Hkdf;
 use rand::RngCore;
+use sha2::Sha256;
+use uuid::Uuid;
 use x25519_dalek::{PublicKey, StaticSecret};
 use zeroize::Zeroizing;
 
 use crate::header::{derive_kek, normalize, normalize_new, random_salt};
-use crate::{KdfParams, RecoveryKey, VaultError};
+use crate::{KdfParams, RecoveryKey, VaultError, VaultKey};
+
+const PERSONAL_KEY_INFO: &[u8] = b"halo personal key v1";
 
 /// Length of [`UserKeyPair::private_bytes`].
 pub const USER_PRIVATE_KEY_LEN: usize = 64;
@@ -122,6 +127,32 @@ impl UserKeyPair {
         }
     }
 
+    /// Signs `message` with the Ed25519 key (spec 2026-11-09 §4.2); the
+    /// membership log's entries are signed this way.
+    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
+        self.ed25519.sign(message).to_bytes()
+    }
+
+    /// This user's Personal Key in one vault (it seals their `overlay`
+    /// records, "Save for me"):
+    /// HKDF-SHA256(ikm = X25519 secret, salt = vault id,
+    /// info = "halo personal key v1" ‖ user id).
+    ///
+    /// Each device computes it from the key pair; no server ever stores or
+    /// supplies it, so a server can't substitute another key for it.
+    pub fn personal_key(&self, vault_id: Uuid, user_id: Uuid) -> VaultKey {
+        let hk = Hkdf::<Sha256>::new(Some(vault_id.as_bytes()), self.x25519.as_bytes());
+        let mut info = Vec::with_capacity(PERSONAL_KEY_INFO.len() + 16);
+        info.extend_from_slice(PERSONAL_KEY_INFO);
+        info.extend_from_slice(user_id.as_bytes());
+        let mut out = VaultKey::empty();
+        // A 32-byte output is always within HKDF-SHA256's limit.
+        if hk.expand(&info, out.as_mut_bytes()).is_err() {
+            unreachable!("32 bytes is a valid HKDF-SHA256 output length");
+        }
+        out
+    }
+
     pub(crate) fn x25519_secret(&self) -> &StaticSecret {
         &self.x25519
     }
@@ -279,6 +310,40 @@ mod tests {
 
     const KDF: KdfParams = KdfParams::INSECURE_FOR_TESTS;
 
+    #[test]
+    fn the_personal_key_is_derived_and_specific() {
+        let keys = UserKeyPair::generate();
+        let (vault, user) = (Uuid::new_v4(), Uuid::new_v4());
+        let pk = keys.personal_key(vault, user);
+        // Deterministic, and the same on another device holding the same keys.
+        assert_eq!(keys.personal_key(vault, user).as_bytes(), pk.as_bytes());
+        let other_device = UserKeyPair::from_private_bytes(&keys.private_bytes()).unwrap();
+        assert_eq!(
+            other_device.personal_key(vault, user).as_bytes(),
+            pk.as_bytes()
+        );
+        // Different per vault, per user and per key pair.
+        assert_ne!(
+            keys.personal_key(Uuid::new_v4(), user).as_bytes(),
+            pk.as_bytes()
+        );
+        assert_ne!(
+            keys.personal_key(vault, Uuid::new_v4()).as_bytes(),
+            pk.as_bytes()
+        );
+        assert_ne!(
+            UserKeyPair::generate().personal_key(vault, user).as_bytes(),
+            pk.as_bytes()
+        );
+        // Known answer: HKDF-SHA256(x25519 secret, salt = vault, info ‖ user).
+        let hk = Hkdf::<Sha256>::new(Some(vault.as_bytes()), &keys.private_bytes()[..32]);
+        let mut info = b"halo personal key v1".to_vec();
+        info.extend_from_slice(user.as_bytes());
+        let mut expected = [0u8; 32];
+        hk.expand(&info, &mut expected).unwrap();
+        assert_eq!(pk.as_bytes(), &expected);
+    }
+
     #[test]
     fn private_bytes_round_trip_and_public_keys_are_stable() {
         let keys = UserKeyPair::generate();
@@ -295,6 +360,19 @@ mod tests {
         assert_eq!(format!("{keys:?}"), "UserKeyPair(***)");
     }
 
+    #[test]
+    fn signatures_verify_against_the_public_ed25519_key() {
+        use ed25519_dalek::{Signature, VerifyingKey};
+        let keys = UserKeyPair::generate();
+        let sig = keys.sign(b"a message");
+        let vk = VerifyingKey::from_bytes(&keys.public().ed25519).unwrap();
+        let signature = Signature::from_bytes(&sig);
+        assert!(vk.verify_strict(b"a message", &signature).is_ok());
+        assert!(vk.verify_strict(b"another", &signature).is_err());
+        let other = VerifyingKey::from_bytes(&UserKeyPair::generate().public().ed25519).unwrap();
+        assert!(other.verify_strict(b"a message", &signature).is_err());
+    }
+
     #[test]
     fn public_keys_from_server_fields() {
         let p = UserPublicKeys::from_slices(&[1; 32], &[2; 32]).unwrap();
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A crates/core-vault/src/commitment.rs crates/core-vault/src/fingerprint.rs crates/core-vault/src/lib.rs crates/core-vault/src/sealed.rs crates/core-vault/src/user_keys.rs
git commit -m "$(cat <<'MSG'
feat(vault): add key commitments, grant sealing helpers and fingerprints

Adds HKDF key commitments for the membership log, seal/open helpers for
CAK and credential keys, the Personal Key derived from a UserKeyPair
(HKDF of the X25519 secret with the vault and user ids; no server ever
holds or supplies it), Ed25519 signing on UserKeyPair, and
fingerprints with digit groups and a QR payload (spec §3).

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```
