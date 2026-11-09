# Halo Server Shared Vaults — Plan P2: the server

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** everything the server does for shared vaults:
- API 2.0 wire types;
- storage migration v3 (membership logs, extended grants, rotations);
- the log, member and user endpoints, with vaults created from a signed genesis;
- role and credential-scope enforcement on every read and write;
- staged key rotation with an atomic commit;
- vault members and Remove in the web admin;
- three seeded users in `test-halo-server`.

**Architecture:**
- **`halo-server` depends on `halo-vault-log`** (Plan P1) and replays a vault's stored log on every membership change. The log is the authority. The `grants` table mirrors it and holds the sealed keys the server can't open.
- **`crates/server/src/access.rs`** holds the read/write decision for a caller (role and scope) and a record (type, owner, tombstone), as pure, unit-tested functions. `/changes` and pushes call it.
- **Rotation is staged:** a Manager uploads re-encrypted records, then one transaction swaps them in under new `seq`s, replaces every grant and appends the `rotate` entry. Any record written after it was staged fails the commit with its id.
- **The web admin** never holds keys. It shows members and removes them; the next Manager's app signs the removal and rotates.

**Tech Stack:** axum 0.8, rusqlite 0.32 (WAL, `BEGIN IMMEDIATE` for every multi-step change), askama, `halo-vault-log`, and `halo-core-vault` (fingerprints on the user page; already linked into `halo-ffi`, so `ThirdPartyNotices.txt` doesn't change).

**Spec:** `docs/superpowers/specs/2026-11-09-halo-server-shared-vaults-design.md`, §2, §4.6, §5, §6.2 (server side), §8 and the server rows of §9.

**Builds on:** Plan P1 (`docs/superpowers/plans/2026-11-09-halo-shared-plan-p1.md`), applied first.

**Provenance:** every diff in this plan was written and run before the plan, on the throwaway branch `draft/shared-p2`, one task per commit, with the full gate re-run on every commit after the review fixes were folded in.
- `cargo test --workspace` totals after each task: 1413, 1437, 1470, 1495, 1518, 1529 and 1530 (1406 before).
- An independent review found nothing critical. It found three important issues, all fixed inside their tasks:
  - a non-Manager could overwrite a tombstone with another record type (even an overlay), hiding a delete from other members;
  - rotation staging had no size cap and accepted unknown ids;
  - the membership log had no length cap and is replayed under the write lock.
- Its minor findings were also fixed:
  - rotation endpoints no longer reveal whether a vault exists;
  - disabled users can't be added;
  - a vault's only member can't be removed;
  - `members_changed` always precedes `rekeyed`.
- The review's note that overlay ids must be per user and unguessable is a client rule, carried by Plan P3.
- **Not run:** the app (Plans P3, P4), Docker, and a load test of concurrent appends (every test is sequential; all writers use `BEGIN IMMEDIATE`, and a busy database answers 503).

Apply the diffs exactly. If one doesn't apply, something doesn't compile, or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first. `rust-version` stays `1.94`.
- **Per-task gate:** after every task, these must pass:
  - `cargo build --workspace` (commit `Cargo.lock` with the task that changes it)
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked`
  - `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked`
  - `python3 scripts/check-rust-policy.py`
  - `python3 scripts/third-party-notices.py --check` (it must stay unchanged)
- **Known flaky test:** `halo-session`'s `tests/proxmox.rs` uptime test compares wall-clock time and can fail on a loaded machine. If it alone fails, rerun it once.
- **Applying diffs:** each task's Step 1 is a unified diff against the previous task's result. Save it to a file and run `git apply <file>`, then delete the file before committing.
- **Committing:** commit under zsh, because bash 3.2 can't parse an apostrophe inside `$(cat <<'MSG' … MSG)`.
- **Zero knowledge:** the server stores sealed keys, signed log entries and envelopes as opaque blobs. It parses log entries (they are signed plaintext) but never opens a sealed key or an envelope.
- **Agents** never use MCP or connector tools, and never push.

## Deviations from the spec

- **Error bodies:** `log_conflict` carries the head as `log_head` (`head` stays `cursor_ahead`'s seq), and `changed_since_stage` carries `ids` (Task 1).
- **Per-record results:** a push is never refused whole for a role. Each record answers `ok`, `conflict`, `stale_key` or the new per-record `forbidden` (Tasks 1, 4).
- **`rotations.touched_at`:** the one-hour abandonment counts from the last *successful* request (Tasks 2, 5).
- **Timestamps, not flags:** `vaults.rotation_due` and `grants.admin_removed_at` hold the time they were set, for the web admin's "pending since" (Task 2).
- **Error codes the spec left open** (Tasks 3, 5):
  - `forbidden`: a signer who isn't the caller, or a non-Manager who isn't leaving;
  - `not_a_member`: a change for an admin-removed member;
  - `bad_request`: missing or extra sealed keys, or an `add` naming a disabled user;
  - `log_invalid`: a `rotate` posted to `/log`, or a full log (10,000 entries or 64 MiB);
  - `log_conflict`: a wrong `base_seq`;
  - `not_found`: a non-member on the rotation endpoints;
  - `unavailable` (503): a busy database.
- **Record types** (Task 4):
  - `vault_settings` and `vault_header` are Manager only, as is changing a live record's type.
  - A tombstone keeps its type: a non-Manager can only overwrite it with the same type, and no row turns into or out of an overlay.
  - A tombstone is judged by the stored row's type, not the type it claims.
  - A conflict on a record the caller can't read answers `forbidden`, so the server copy never leaks.
- **`/changes` scans without a SQL limit,** up to 5,000 rows a page. Hidden rows still advance the cursor, so a page may be empty with `more: true` (Task 4).
- **Who may use a rotation:** any Manager may stage, commit or abandon an open rotation. The commit's entries must be signed by the committer. A commit may combine `change` entries with the `rotate`, which is how the §6.3 rotation moves a legacy vault to Selected or None in one step (Task 5).
- **Staging:**
  - it accepts only ids of live, non-overlay records;
  - cumulative staged bytes are capped at max(256 MiB, 2× the vault's live envelope bytes), answering `payload_too_large` (Task 5).
- **Departed members:** any log member without a live grant counts as departed. That covers an admin removal, and also a deleted user, whose grant row cascades away.
  - `GET /members` lists them with `admin_removed: true`; a deleted user has an empty username and `added_at` 0.
  - A rotation commit must `remove` every one of them (Task 6).
- **The web admin refuses to remove a vault's only member** ("Delete the vault instead"). Deleting a user removes them from shared vaults as Remove does, and slice 2's delete-or-keep choice applies only to vaults they hold alone (Task 6).
- **`test-halo-server`'s code port** hands out a code for a step later than any of the three users last used, so three sign-ins in a row can take about a minute. `bea` and `cy` have key pairs under the passphrase `halo-test-passphrase`; `ada` has none (Task 7).
- **The app sends a signed genesis from Task 3 on,** because the server requires one. It carries a fresh random CAK sealed to the creator, a stopgap until Plan P3 frames the vault's credentials under that CAK (Task 3).

---

### Task 1: feat(server-api): add the shared-vault wire types and move to API 2.0

**Files:**
- Modify `crates/ffi/src/server_account.rs`
- Modify `crates/ffi/src/server_move.rs`
- Modify `crates/ffi/src/server_vault.rs`
- Modify `crates/server-api/src/error.rs`
- Modify `crates/server-api/src/lib.rs`
- Create `crates/server-api/src/members.rs`
- Modify `crates/server-api/src/stream.rs`
- Modify `crates/server-api/src/vaults.rs`
- Modify `crates/server-api/src/version.rs`
- Modify `crates/server/src/api/vaults.rs`
- Modify `crates/server/src/store/records.rs`
- Modify `crates/server/tests/admin.rs`
- Modify `crates/server/tests/api_auth.rs`
- Modify `crates/server/tests/api_stream.rs`
- Modify `crates/server/tests/api_vaults.rs`
- Modify `crates/server/tests/common/mod.rs`
- Modify `crates/server/tests/server_run.rs`
- Modify `crates/server/tests/web_pages.rs`
- Modify `crates/server/tests/web_session.rs`
- Modify `crates/server/tests/web_users.rs`
- Modify `crates/sync-http/src/driver.rs`
- Modify `crates/sync-http/src/loops.rs`
- Modify `crates/sync-http/tests/auth.rs`
- Modify `crates/sync-http/tests/common/mod.rs`
- Modify `crates/sync-http/tests/driver.rs`

**Interfaces:**
- Consumes: `halo-vault-log` (Plan P1) only indirectly; the types are serde-only.
- Produces (`halo_server_api`):
  - `API_VERSION` 2.0;
  - `Scope::Selected(Vec<Uuid>)`, `SealedCk { credential_id, sealed }`, `LogHead { seq, hash }`;
  - `Grant { role, scope, key_id, cak_key_id, wrapped_vk, wrapped_cak?, wrapped_cks, wrapped_pk? }`, `VaultSummary { .., log_head?, rotation_due }`, `CreateVaultRequest { id, genesis, wrapped_vk, wrapped_cak }`;
  - `RecordIn`/`RecordOut` with `key_id`; `PushResult::{Ok, Conflict, StaleKey { id, key_id }, Forbidden { id }}`; `RTYPE_OVERLAY`, `RTYPE_CREDENTIAL`;
  - in `members.rs`: `UserOut`, `UsersQuery`, `UsersResponse`, `LogQuery`, `LogResponse`, `MemberOut`, `MembersResponse`, `GrantKeys`, `AppendLogRequest`, `AppendLogResponse`, `LeaveRequest`, `PersonalKeyRequest`, `StartRotationRequest`, `StartRotationResponse`, `StagedRecord`, `StageRequest`, `CommitRotationRequest`, `CommitRotationResponse`;
  - `StreamEvent::{MembersChanged { members_changed }, Rekeyed { rekeyed, key_id }}`;
  - `ErrorCode::{LogConflict, LogMissing, LogInvalid, KeyMismatch, LastManager, RotationRequired, RotationOpen, ChangedSinceStage, PersonalKeyExists, NotAMember}`, with the error body's `log_head` and `ids`.
- Behaviour is unchanged: the server fills the new fields with slice 2 values (key 1, derived CAK id 1), and clients send `key_id` 1.

**Tests:** Every new type round-trips with its JSON shape pinned; optional fields are skipped when empty; the new error codes have their HTTP statuses; existing server, sync-http and ffi tests pass with the new fields; the sync-http "newer major" tests use 3.0.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/ffi/src/server_account.rs b/crates/ffi/src/server_account.rs
index dd4c9d51af7b66c3418c9751685f1375626dabf9..16ec0faeb3fbfd62892225c94db0f153642a68d6 100644
--- a/crates/ffi/src/server_account.rs
+++ b/crates/ffi/src/server_account.rs
@@ -1094,7 +1094,11 @@ impl ServerAccount {
         let grant = seal_vault_key(&public, vault, user, &vk).map_err(vault_error)?;
         let request = CreateVaultRequest {
             id: vault,
+            // Real genesis entries arrive with the shared-vault client; the
+            // server ignores both until then.
+            genesis: Blob(Vec::new()),
             wrapped_vk: Blob(grant.clone()),
+            wrapped_cak: Blob(Vec::new()),
         };
         self.shared.call(|api, access| {
             let request = request.clone();
@@ -1818,7 +1822,11 @@ mod tests {
             seal_vault_key(&public, forged, a.shared.user_id(), &VaultKey::generate()).unwrap();
         let request = CreateVaultRequest {
             id: forged,
+            // Real genesis entries arrive with the shared-vault client; the
+            // server ignores both until then.
+            genesis: Blob(Vec::new()),
             wrapped_vk: Blob(grant),
+            wrapped_cak: Blob(Vec::new()),
         };
         a.shared
             .call(|api, access| {
@@ -1836,6 +1844,7 @@ mod tests {
                     base_seq: 0,
                     envelope: Blob(r.envelope.clone()),
                     deleted: false,
+                    key_id: 1,
                 })
                 .collect(),
         };
diff --git a/crates/ffi/src/server_move.rs b/crates/ffi/src/server_move.rs
index 248bcc4d0bfdd851e19eecdd1b54fc5cfca62974..d020cbfd13441117088b15318251d657400c1f13 100644
--- a/crates/ffi/src/server_move.rs
+++ b/crates/ffi/src/server_move.rs
@@ -181,6 +181,7 @@ fn record_in(row: &RecordRow) -> RecordIn {
         base_seq: 0,
         envelope: Blob(row.envelope.clone()),
         deleted: false,
+        key_id: 1,
     }
 }
 
@@ -208,7 +209,11 @@ impl ServerAccount {
     ) -> Result<bool, HaloError> {
         let request = CreateVaultRequest {
             id: vault,
+            // Real genesis entries arrive with the shared-vault client; the
+            // server ignores both until then.
+            genesis: Blob(Vec::new()),
             wrapped_vk: Blob(grant.to_vec()),
+            wrapped_cak: Blob(Vec::new()),
         };
         let created = self.call_raw(|api, access| {
             let request = request.clone();
@@ -303,7 +308,10 @@ impl ServerAccount {
             let matches = reply.results.len() == batch.len()
                 && reply.results.iter().zip(batch).all(|(result, row)| {
                     let id = match result {
-                        PushResult::Ok { id, .. } | PushResult::Conflict { id, .. } => id,
+                        PushResult::Ok { id, .. }
+                        | PushResult::Conflict { id, .. }
+                        | PushResult::StaleKey { id, .. }
+                        | PushResult::Forbidden { id } => id,
                     };
                     *id == row.id.to_string()
                 });
@@ -698,7 +706,11 @@ mod tests {
         .unwrap();
         let request = CreateVaultRequest {
             id: other_id,
+            // Real genesis entries arrive with the shared-vault client; the
+            // server ignores both until then.
+            genesis: Blob(Vec::new()),
             wrapped_vk: Blob(grant),
+            wrapped_cak: Blob(Vec::new()),
         };
         b.call(|api, access| {
             let request = request.clone();
@@ -851,7 +863,11 @@ mod tests {
             &signed.access,
             &CreateVaultRequest {
                 id: vault,
+                // Real genesis entries arrive with the shared-vault client; the
+                // server ignores both until then.
+                genesis: Blob(Vec::new()),
                 wrapped_vk: Blob(vec![1; 80]),
+                wrapped_cak: Blob(Vec::new()),
             },
         ))
         .unwrap();
diff --git a/crates/ffi/src/server_vault.rs b/crates/ffi/src/server_vault.rs
index 732da1c625ee124c8ff6c85e71b7895d3b4d853c..c190450bb57e4f9eb1b0a15eda1216f103884156 100644
--- a/crates/ffi/src/server_vault.rs
+++ b/crates/ffi/src/server_vault.rs
@@ -490,7 +490,11 @@ mod tests {
             &access,
             &CreateVaultRequest {
                 id: vault,
+                // Real genesis entries arrive with the shared-vault client; the
+                // server ignores both until then.
+                genesis: Blob(Vec::new()),
                 wrapped_vk: Blob(grant),
+                wrapped_cak: Blob(Vec::new()),
             },
         ))
         .unwrap();
diff --git a/crates/server-api/src/error.rs b/crates/server-api/src/error.rs
index 816015394f3b03053b5e19426fc29aee22b9c49e..0c3bbd249e3f4d2217885392c50072bc5ad16987 100644
--- a/crates/server-api/src/error.rs
+++ b/crates/server-api/src/error.rs
@@ -1,10 +1,11 @@
 use serde::{Deserialize, Serialize};
 
-use crate::VaultSummary;
+use crate::{LogHead, VaultSummary};
 
 /// Every error body: `{ "code": "...", "message": "..." }`, plus a field
 /// some codes carry: `retry_after` (seconds) when throttled or locked out,
-/// `head` with `cursor_ahead`, `vault` with `vault_exists`.
+/// `head` with `cursor_ahead`, `vault` with `vault_exists`, `log_head` with
+/// `log_conflict`, `ids` with `changed_since_stage`.
 #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
 pub struct ApiError {
     pub code: ErrorCode,
@@ -19,6 +20,14 @@ pub struct ApiError {
     /// would have returned it.
     #[serde(default, skip_serializing_if = "Option::is_none")]
     pub vault: Option<Box<VaultSummary>>,
+    /// With `log_conflict`: the log's current head. (Not `head`, which
+    /// `cursor_ahead` already uses for a record `seq`.)
+    #[serde(default, skip_serializing_if = "Option::is_none")]
+    pub log_head: Option<Box<LogHead>>,
+    /// With `changed_since_stage`: the records that are missing from the
+    /// staged set or changed since they were staged.
+    #[serde(default, skip_serializing_if = "Option::is_none")]
+    pub ids: Option<Vec<String>>,
 }
 
 impl ApiError {
@@ -29,6 +38,8 @@ impl ApiError {
             retry_after: None,
             head: None,
             vault: None,
+            log_head: None,
+            ids: None,
         }
     }
 }
@@ -76,6 +87,31 @@ pub enum ErrorCode {
     /// server was restored from a backup). The body's `head` is the latest
     /// `seq`; reset the cursor to 0 and pull everything again.
     CursorAhead,
+    /// 409: a log append whose `seq` or previous hash doesn't continue the
+    /// log; the body's `log_head` is the current head. Fetch the log, redo.
+    LogConflict,
+    /// 409: the log has entries the server cannot find (a gap or a backup
+    /// restored to an older state).
+    LogMissing,
+    /// 400: the entry or log doesn't verify; the message names the
+    /// `halo-vault-log` error.
+    LogInvalid,
+    /// 409: an entry's public keys differ from the server's keys for that user.
+    KeyMismatch,
+    /// 409: the change would leave a vault with members but no Manager.
+    LastManager,
+    /// 409: the credentials-all key is still derived from the vault key and
+    /// the change asks for `Selected` or `None`: rotate first.
+    RotationRequired,
+    /// 409: another rotation of this vault is open.
+    RotationOpen,
+    /// 409: a rotation commit where live records are missing from the staged
+    /// set or changed since staging; the body's `ids` lists them.
+    ChangedSinceStage,
+    /// 409: the member already has a Personal Key set.
+    PersonalKeyExists,
+    /// 404: the user is not a member of the vault.
+    NotAMember,
     /// 413: request body over [`crate::MAX_BODY_BYTES`].
     PayloadTooLarge,
     /// 429: too many failures from this address or for this username.
@@ -95,7 +131,10 @@ impl ErrorCode {
     /// The HTTP status the server sends with this code.
     pub fn http_status(self) -> u16 {
         match self {
-            ErrorCode::BadRequest | ErrorCode::WeakPassword | ErrorCode::TooManyRecords => 400,
+            ErrorCode::BadRequest
+            | ErrorCode::WeakPassword
+            | ErrorCode::TooManyRecords
+            | ErrorCode::LogInvalid => 400,
             ErrorCode::InvalidCredentials
             | ErrorCode::Unauthorized
             | ErrorCode::InvalidToken
@@ -103,11 +142,19 @@ impl ErrorCode {
             | ErrorCode::DeviceRevoked
             | ErrorCode::IdleExpired => 401,
             ErrorCode::UserDisabled | ErrorCode::Forbidden => 403,
-            ErrorCode::NotFound | ErrorCode::InviteInvalid => 404,
+            ErrorCode::NotFound | ErrorCode::InviteInvalid | ErrorCode::NotAMember => 404,
             ErrorCode::Conflict
             | ErrorCode::VaultExists
             | ErrorCode::VaultIdUnavailable
-            | ErrorCode::CursorAhead => 409,
+            | ErrorCode::CursorAhead
+            | ErrorCode::LogConflict
+            | ErrorCode::LogMissing
+            | ErrorCode::KeyMismatch
+            | ErrorCode::LastManager
+            | ErrorCode::RotationRequired
+            | ErrorCode::RotationOpen
+            | ErrorCode::ChangedSinceStage
+            | ErrorCode::PersonalKeyExists => 409,
             ErrorCode::PayloadTooLarge => 413,
             ErrorCode::Throttled | ErrorCode::TotpLocked => 429,
             ErrorCode::Internal | ErrorCode::Unknown => 500,
@@ -169,6 +216,16 @@ mod tests {
             (ErrorCode::VaultExists, "vault_exists", 409),
             (ErrorCode::VaultIdUnavailable, "vault_id_unavailable", 409),
             (ErrorCode::CursorAhead, "cursor_ahead", 409),
+            (ErrorCode::LogConflict, "log_conflict", 409),
+            (ErrorCode::LogMissing, "log_missing", 409),
+            (ErrorCode::LogInvalid, "log_invalid", 400),
+            (ErrorCode::KeyMismatch, "key_mismatch", 409),
+            (ErrorCode::LastManager, "last_manager", 409),
+            (ErrorCode::RotationRequired, "rotation_required", 409),
+            (ErrorCode::RotationOpen, "rotation_open", 409),
+            (ErrorCode::ChangedSinceStage, "changed_since_stage", 409),
+            (ErrorCode::PersonalKeyExists, "personal_key_exists", 409),
+            (ErrorCode::NotAMember, "not_a_member", 404),
             (ErrorCode::PayloadTooLarge, "payload_too_large", 413),
             (ErrorCode::Throttled, "throttled", 429),
             (ErrorCode::TotpLocked, "totp_locked", 429),
@@ -204,8 +261,15 @@ mod tests {
             grant: crate::Grant {
                 role: crate::Role::Manager,
                 scope: crate::Scope::All,
+                key_id: 1,
+                cak_key_id: 1,
                 wrapped_vk: crate::Blob(vec![7; 4]),
+                wrapped_cak: None,
+                wrapped_cks: vec![],
+                wrapped_pk: None,
             },
+            log_head: None,
+            rotation_due: false,
         };
         let exists = ApiError {
             vault: Some(Box::new(summary)),
@@ -218,6 +282,29 @@ mod tests {
         assert_eq!(serde_json::from_value::<ApiError>(value).unwrap(), exists);
     }
 
+    #[test]
+    fn log_conflict_and_changed_since_stage_bodies() {
+        let conflict = ApiError {
+            log_head: Some(Box::new(LogHead {
+                seq: 4,
+                hash: crate::Blob(vec![1; 32]),
+            })),
+            ..ApiError::new(ErrorCode::LogConflict, "the log moved")
+        };
+        let value = serde_json::to_value(&conflict).unwrap();
+        assert_eq!(value["log_head"]["seq"], 4);
+        assert!(value.get("head").is_none() && value.get("ids").is_none());
+        assert_eq!(serde_json::from_value::<ApiError>(value).unwrap(), conflict);
+
+        let changed = ApiError {
+            ids: Some(vec!["a".into(), "b".into()]),
+            ..ApiError::new(ErrorCode::ChangedSinceStage, "records changed")
+        };
+        let value = serde_json::to_value(&changed).unwrap();
+        assert_eq!(value["ids"], serde_json::json!(["a", "b"]));
+        assert_eq!(serde_json::from_value::<ApiError>(value).unwrap(), changed);
+    }
+
     #[test]
     fn unknown_codes_from_a_newer_server_still_parse() {
         let err: ApiError = serde_json::from_str(r#"{"code":"brand_new","message":"x"}"#).unwrap();
diff --git a/crates/server-api/src/lib.rs b/crates/server-api/src/lib.rs
index de7023fece150ca4bee66fc1a6ef0d8469b2abc4..cee5cae0ae899e988103426ef8076af087314299 100644
--- a/crates/server-api/src/lib.rs
+++ b/crates/server-api/src/lib.rs
@@ -8,6 +8,7 @@
 mod auth;
 mod blob;
 mod error;
+mod members;
 mod stream;
 mod vaults;
 mod version;
@@ -18,10 +19,17 @@ pub use auth::{
 };
 pub use blob::Blob;
 pub use error::{ApiError, ErrorCode};
+pub use members::{
+    AppendLogRequest, AppendLogResponse, CommitRotationRequest, CommitRotationResponse, GrantKeys,
+    LeaveRequest, LogQuery, LogResponse, MemberOut, MembersResponse, PersonalKeyRequest,
+    StageRequest, StagedRecord, StartRotationRequest, StartRotationResponse, UserOut, UsersQuery,
+    UsersResponse,
+};
 pub use stream::{SignOutReason, StreamAuth, StreamEvent};
 pub use vaults::{
-    ChangesQuery, ChangesResponse, CreateVaultRequest, Grant, PushRequest, PushResponse,
-    PushResult, RecordIn, RecordOut, Role, Scope, VaultList, VaultSummary, MAX_BATCH_RECORDS,
-    MAX_BODY_BYTES, MAX_CHANGES_BYTES, MAX_CHANGES_LIMIT,
+    ChangesQuery, ChangesResponse, CreateVaultRequest, Grant, LogHead, PushRequest, PushResponse,
+    PushResult, RecordIn, RecordOut, Role, Scope, SealedCk, VaultList, VaultSummary,
+    MAX_BATCH_RECORDS, MAX_BODY_BYTES, MAX_CHANGES_BYTES, MAX_CHANGES_LIMIT, RTYPE_CREDENTIAL,
+    RTYPE_OVERLAY,
 };
 pub use version::{ApiVersion, API_VERSION, API_VERSION_HEADER};
diff --git a/crates/server-api/src/members.rs b/crates/server-api/src/members.rs
new file mode 100644
index 0000000000000000000000000000000000000000..8d8da6409c60fc133367a5ee2e7d7f3c00939cfa
--- /dev/null
+++ b/crates/server-api/src/members.rs
@@ -0,0 +1,286 @@
+//! Wire types of the shared-vault endpoints: user search, the membership log,
+//! members, the personal key and key rotation.
+
+use serde::{Deserialize, Serialize};
+use uuid::Uuid;
+
+use crate::{Blob, LogHead, Role, Scope, SealedCk};
+
+/// One user found by `GET /users?q=`: enough to add them to a vault.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct UserOut {
+    pub id: Uuid,
+    pub username: String,
+    pub public_x25519: Blob,
+    pub public_ed25519: Blob,
+}
+
+/// Query of `GET /users`: usernames starting with `q`, case-insensitive.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct UsersQuery {
+    pub q: String,
+}
+
+/// `GET /users?q=` → 200: at most 50 users that have a key pair and aren't
+/// disabled.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct UsersResponse {
+    pub users: Vec<UserOut>,
+}
+
+/// Query of `GET /vaults/{v}/log`: entries with `seq > after` (all when absent).
+#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
+pub struct LogQuery {
+    #[serde(default, skip_serializing_if = "Option::is_none")]
+    pub after: Option<u64>,
+}
+
+/// `GET /vaults/{v}/log` → 200: signed entries as opaque bytes, oldest first.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct LogResponse {
+    pub entries: Vec<Blob>,
+}
+
+/// One member as `GET /vaults/{v}/members` shows them (display data only;
+/// the log is the authority).
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct MemberOut {
+    pub user_id: Uuid,
+    pub username: String,
+    pub role: Role,
+    pub scope: Scope,
+    /// A server admin cut this member off; the log still lists them.
+    pub admin_removed: bool,
+    pub added_at: i64,
+}
+
+/// `GET /vaults/{v}/members` → 200, for any member of the vault.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct MembersResponse {
+    pub members: Vec<MemberOut>,
+    pub rotation_due: bool,
+    /// The vault's current key generation.
+    pub key_id: u32,
+}
+
+/// The sealed keys a member is granted, sent with an `add` or `change` entry
+/// and in a rotation commit.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct GrantKeys {
+    pub user_id: Uuid,
+    pub wrapped_vk: Blob,
+    #[serde(default, skip_serializing_if = "Option::is_none")]
+    pub wrapped_cak: Option<Blob>,
+    #[serde(default, skip_serializing_if = "Vec::is_empty")]
+    pub wrapped_cks: Vec<SealedCk>,
+}
+
+/// `POST /vaults/{v}/log` → 200 [`AppendLogResponse`]. `grant` accompanies
+/// `add` and `change` entries.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct AppendLogRequest {
+    pub entry: Blob,
+    #[serde(default, skip_serializing_if = "Option::is_none")]
+    pub grant: Option<GrantKeys>,
+}
+
+/// The new head after an append, and whether a rotation is now due.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct AppendLogResponse {
+    pub head: LogHead,
+    pub rotation_due: bool,
+}
+
+/// `POST /vaults/{v}/leave` → 204: the caller's own signed `remove` entry.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct LeaveRequest {
+    pub entry: Blob,
+}
+
+/// `PUT /vaults/{v}/me/personal-key` → 204; 409 `personal_key_exists` if set.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct PersonalKeyRequest {
+    pub wrapped_pk: Blob,
+}
+
+/// `POST /vaults/{v}/rotations` (managers only).
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct StartRotationRequest {
+    pub new_key_id: u32,
+    /// The log head `seq` the rotation builds on.
+    pub base_seq: u64,
+}
+
+/// `POST /vaults/{v}/rotations` → 201.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct StartRotationResponse {
+    pub rotation_id: Uuid,
+}
+
+/// A record re-encrypted under the new key, waiting for the commit.
+/// `from_seq` is the live record's `seq` it was made from.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct StagedRecord {
+    pub id: String,
+    pub rtype: String,
+    pub schema: u32,
+    pub from_seq: u64,
+    pub envelope: Blob,
+    pub deleted: bool,
+}
+
+/// `PUT /vaults/{v}/rotations/{r}/records` → 204: at most
+/// [`crate::MAX_BATCH_RECORDS`] records and [`crate::MAX_BODY_BYTES`] bytes.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct StageRequest {
+    pub records: Vec<StagedRecord>,
+}
+
+/// `POST /vaults/{v}/rotations/{r}/commit`: the log entries (any `remove` or
+/// `change`, then one `rotate`) and one [`GrantKeys`] per remaining member.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct CommitRotationRequest {
+    pub entries: Vec<Blob>,
+    pub grants: Vec<GrantKeys>,
+}
+
+/// `POST /vaults/{v}/rotations/{r}/commit` → 200.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct CommitRotationResponse {
+    pub key_id: u32,
+    pub head: LogHead,
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use serde_json::json;
+
+    fn round_trip<T>(value: &T) -> serde_json::Value
+    where
+        T: Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
+    {
+        let wire = serde_json::to_value(value).unwrap();
+        assert_eq!(&serde_json::from_value::<T>(wire.clone()).unwrap(), value);
+        wire
+    }
+
+    fn head() -> LogHead {
+        LogHead {
+            seq: 3,
+            hash: Blob(vec![1; 32]),
+        }
+    }
+
+    fn keys() -> GrantKeys {
+        GrantKeys {
+            user_id: Uuid::from_u128(2),
+            wrapped_vk: Blob(vec![1]),
+            wrapped_cak: None,
+            wrapped_cks: vec![SealedCk {
+                credential_id: Uuid::from_u128(7),
+                sealed: Blob(vec![2]),
+            }],
+        }
+    }
+
+    #[test]
+    fn users_and_log_queries() {
+        let user = UserOut {
+            id: Uuid::from_u128(1),
+            username: "ana".into(),
+            public_x25519: Blob(vec![1]),
+            public_ed25519: Blob(vec![2]),
+        };
+        let wire = round_trip(&UsersResponse { users: vec![user] });
+        assert_eq!(wire["users"][0]["username"], json!("ana"));
+        assert_eq!(wire["users"][0]["public_x25519"], json!("AQ"));
+        round_trip(&UsersQuery { q: "an".into() });
+        let q: LogQuery = serde_json::from_value(json!({})).unwrap();
+        assert_eq!(q, LogQuery::default());
+        assert_eq!(serde_json::to_value(q).unwrap(), json!({}));
+        let wire = round_trip(&LogResponse {
+            entries: vec![Blob(vec![1, 2, 3])],
+        });
+        assert_eq!(wire, json!({ "entries": ["AQID"] }));
+    }
+
+    #[test]
+    fn members_response_shape() {
+        let wire = round_trip(&MembersResponse {
+            members: vec![MemberOut {
+                user_id: Uuid::from_u128(2),
+                username: "bo".into(),
+                role: Role::Viewer,
+                scope: Scope::Selected(vec![Uuid::from_u128(7)]),
+                admin_removed: false,
+                added_at: 100,
+            }],
+            rotation_due: true,
+            key_id: 2,
+        });
+        assert_eq!(wire["members"][0]["role"], json!("viewer"));
+        assert_eq!(
+            wire["members"][0]["scope"],
+            json!({ "selected": [Uuid::from_u128(7)] })
+        );
+        assert_eq!(wire["members"][0]["added_at"], json!(100));
+        assert_eq!(wire["rotation_due"], json!(true));
+        assert_eq!(wire["key_id"], json!(2));
+    }
+
+    #[test]
+    fn log_requests_and_responses() {
+        let wire = round_trip(&AppendLogRequest {
+            entry: Blob(vec![9]),
+            grant: Some(keys()),
+        });
+        assert_eq!(wire["grant"]["wrapped_vk"], json!("AQ"));
+        assert!(wire["grant"].get("wrapped_cak").is_none());
+        let bare: AppendLogRequest = serde_json::from_value(json!({ "entry": "CQ" })).unwrap();
+        assert_eq!(bare.grant, None);
+        let wire = round_trip(&AppendLogResponse {
+            head: head(),
+            rotation_due: false,
+        });
+        assert_eq!(wire["head"]["seq"], json!(3));
+        round_trip(&LeaveRequest {
+            entry: Blob(vec![1]),
+        });
+        round_trip(&PersonalKeyRequest {
+            wrapped_pk: Blob(vec![4]),
+        });
+    }
+
+    #[test]
+    fn rotation_types() {
+        round_trip(&StartRotationRequest {
+            new_key_id: 2,
+            base_seq: 5,
+        });
+        round_trip(&StartRotationResponse {
+            rotation_id: Uuid::from_u128(8),
+        });
+        let wire = round_trip(&StageRequest {
+            records: vec![StagedRecord {
+                id: "h".into(),
+                rtype: "host".into(),
+                schema: 1,
+                from_seq: 4,
+                envelope: Blob(vec![1]),
+                deleted: false,
+            }],
+        });
+        assert_eq!(wire["records"][0]["from_seq"], json!(4));
+        let wire = round_trip(&CommitRotationRequest {
+            entries: vec![Blob(vec![1])],
+            grants: vec![keys()],
+        });
+        assert_eq!(wire["grants"][0]["wrapped_cks"][0]["sealed"], json!("Ag"));
+        let wire = round_trip(&CommitRotationResponse {
+            key_id: 2,
+            head: head(),
+        });
+        assert_eq!(wire["key_id"], json!(2));
+    }
+}
diff --git a/crates/server-api/src/stream.rs b/crates/server-api/src/stream.rs
index 89084b5a4d51a33eb0da9ea00a826e1dc9995ba3..0138a00fe61b7ae4290ef5344cadea94dddb6f53 100644
--- a/crates/server-api/src/stream.rs
+++ b/crates/server-api/src/stream.rs
@@ -24,6 +24,11 @@ pub enum StreamEvent {
     Changed { changed: Uuid, seq: u64 },
     /// `{ "vault_gone": vault_id }`: the vault was deleted or access removed.
     VaultGone { vault_gone: Uuid },
+    /// `{ "members_changed": vault_id }`: refresh the member list and the log.
+    MembersChanged { members_changed: Uuid },
+    /// `{ "rekeyed": vault_id, "key_id": n }`: the vault key was rotated;
+    /// pull the new grant and everything again.
+    Rekeyed { rekeyed: Uuid, key_id: u32 },
     /// `{ "signed_out": reason }`: the server closes the socket next.
     SignedOut { signed_out: SignOutReason },
     /// `{ "ready": true }`: the access token was accepted and pokes follow.
@@ -66,6 +71,19 @@ mod tests {
                 StreamEvent::VaultGone { vault_gone: id },
                 json!({ "vault_gone": id }),
             ),
+            (
+                StreamEvent::MembersChanged {
+                    members_changed: id,
+                },
+                json!({ "members_changed": id }),
+            ),
+            (
+                StreamEvent::Rekeyed {
+                    rekeyed: id,
+                    key_id: 2,
+                },
+                json!({ "rekeyed": id, "key_id": 2 }),
+            ),
             (
                 StreamEvent::SignedOut {
                     signed_out: SignOutReason::Revoked,
diff --git a/crates/server-api/src/vaults.rs b/crates/server-api/src/vaults.rs
index aa5f867c207431dc9942e4770abd0ae659202fe7..6afa1871df31de4e2925d900c317b986dc6dac95 100644
--- a/crates/server-api/src/vaults.rs
+++ b/crates/server-api/src/vaults.rs
@@ -14,7 +14,7 @@ pub const MAX_CHANGES_LIMIT: u32 = 500;
 /// stays well under what clients read.
 pub const MAX_CHANGES_BYTES: usize = 8 * 1024 * 1024;
 
-/// A member's role in a vault. Slice 2 only creates `Manager` (the owner).
+/// A member's role in a vault.
 #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
 #[serde(rename_all = "snake_case")]
 pub enum Role {
@@ -29,14 +29,34 @@ impl Role {
     }
 }
 
-/// Which credentials a member gets. Slice 2 only creates `All`.
-/// Wire form: `"all"`, `"none"` or `{ "selected": [record ids] }`.
+/// Which credentials a member gets.
+/// Wire form: `"all"`, `"none"` or `{ "selected": [credential record ids] }`.
 #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
 #[serde(rename_all = "snake_case")]
 pub enum Scope {
     All,
     None,
-    Selected(Vec<String>),
+    Selected(Vec<Uuid>),
+}
+
+/// `rtype` of a per-member overlay record (`key_id` 0, readable by its owner).
+pub const RTYPE_OVERLAY: &str = "overlay";
+/// `rtype` of a credential record (the unit a `Scope::Selected` names).
+pub const RTYPE_CREDENTIAL: &str = "credential";
+
+/// One credential key sealed to a credential of a `Scope::Selected` member.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct SealedCk {
+    pub credential_id: Uuid,
+    pub sealed: Blob,
+}
+
+/// The tip of a vault's membership log.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct LogHead {
+    pub seq: u64,
+    /// The head entry's hash (32 bytes).
+    pub hash: Blob,
 }
 
 /// The caller's grant on a vault.
@@ -44,8 +64,22 @@ pub enum Scope {
 pub struct Grant {
     pub role: Role,
     pub scope: Scope,
+    /// The vault key generation `wrapped_vk` belongs to (1 before any rotation).
+    pub key_id: u32,
+    /// The credentials-all key generation; 1 means it is derived from the
+    /// vault key and there is no `wrapped_cak`.
+    pub cak_key_id: u32,
     /// The vault key sealed to the member's X25519 public key.
     pub wrapped_vk: Blob,
+    /// The credentials-all key, for scope `All` with `cak_key_id` of 2 or more.
+    #[serde(default, skip_serializing_if = "Option::is_none")]
+    pub wrapped_cak: Option<Blob>,
+    /// The credential keys of a `Scope::Selected` member.
+    #[serde(default, skip_serializing_if = "Vec::is_empty")]
+    pub wrapped_cks: Vec<SealedCk>,
+    /// The member's own Personal Key, sealed to themselves.
+    #[serde(default, skip_serializing_if = "Option::is_none")]
+    pub wrapped_pk: Option<Blob>,
 }
 
 /// One entry of `GET /vaults`.
@@ -55,6 +89,12 @@ pub struct VaultSummary {
     pub owner_id: Uuid,
     pub created_at: i64,
     pub grant: Grant,
+    /// The membership log's head; `None` while the vault has no log.
+    #[serde(default, skip_serializing_if = "Option::is_none")]
+    pub log_head: Option<LogHead>,
+    /// A member was removed (or narrowed) and the vault key not yet rotated.
+    #[serde(default)]
+    pub rotation_due: bool,
 }
 
 /// `GET /vaults` → 200.
@@ -71,7 +111,12 @@ pub struct VaultList {
 #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
 pub struct CreateVaultRequest {
     pub id: Uuid,
+    /// The signed genesis log entry, committing to `key_id` 1 and
+    /// `cak_key_id` 2.
+    pub genesis: Blob,
     pub wrapped_vk: Blob,
+    /// The credentials-all key (generation 2) sealed to the creator.
+    pub wrapped_cak: Blob,
 }
 
 /// Query of `GET /vaults/{v}/changes`. `cursor` defaults to 0 (everything),
@@ -95,6 +140,8 @@ pub struct RecordOut {
     pub seq: u64,
     pub envelope: Blob,
     pub deleted: bool,
+    /// The key generation the envelope is sealed under; 0 for overlay records.
+    pub key_id: u32,
 }
 
 /// `GET /vaults/{v}/changes` → 200: records with `seq > cursor`, ascending.
@@ -127,6 +174,8 @@ pub struct RecordIn {
     pub envelope: Blob,
     #[serde(default)]
     pub deleted: bool,
+    /// The key generation the envelope is sealed under; 0 for overlay records.
+    pub key_id: u32,
 }
 
 /// `POST /vaults/{v}/records`.
@@ -137,12 +186,30 @@ pub struct PushRequest {
 
 /// Outcome for one pushed record.
 /// Wire form: `{ "result": "ok", "id", "seq" }` or
-/// `{ "result": "conflict", "id", "server": RecordOut }`.
+/// `{ "result": "conflict", "id", "server": RecordOut }`,
+/// `{ "result": "stale_key", "id", "key_id" }` or
+/// `{ "result": "forbidden", "id" }`.
 #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
 #[serde(tag = "result", rename_all = "snake_case")]
 pub enum PushResult {
-    Ok { id: String, seq: u64 },
-    Conflict { id: String, server: RecordOut },
+    Ok {
+        id: String,
+        seq: u64,
+    },
+    Conflict {
+        id: String,
+        server: RecordOut,
+    },
+    /// The record's `key_id` is older than the vault's; `key_id` is the
+    /// vault's current one. Pull, re-encrypt and push again.
+    StaleKey {
+        id: String,
+        key_id: u32,
+    },
+    /// The caller's role or scope doesn't allow writing this record.
+    Forbidden {
+        id: String,
+    },
 }
 
 /// `POST /vaults/{v}/records` → 200: one result per record, in request order.
@@ -164,6 +231,7 @@ mod tests {
             seq: 7,
             envelope: Blob(vec![1, 2, 3]),
             deleted: false,
+            key_id: 1,
         }
     }
 
@@ -177,8 +245,15 @@ mod tests {
                 grant: Grant {
                     role: Role::Manager,
                     scope: Scope::All,
+                    key_id: 1,
+                    cak_key_id: 1,
                     wrapped_vk: Blob(vec![7; 8]),
+                    wrapped_cak: None,
+                    wrapped_cks: vec![],
+                    wrapped_pk: None,
                 },
+                log_head: None,
+                rotation_due: false,
             }],
         };
         let value = serde_json::to_value(&list).unwrap();
@@ -191,8 +266,8 @@ mod tests {
     fn scopes_have_a_stable_wire_form() {
         assert_eq!(serde_json::to_value(Scope::None).unwrap(), json!("none"));
         assert_eq!(
-            serde_json::to_value(Scope::Selected(vec!["c1".into()])).unwrap(),
-            json!({ "selected": ["c1"] })
+            serde_json::to_value(Scope::Selected(vec![Uuid::from_u128(1)])).unwrap(),
+            json!({ "selected": ["00000000-0000-0000-0000-000000000001"] })
         );
         assert!(Role::Editor.can_write() && !Role::Viewer.can_write());
     }
@@ -221,7 +296,7 @@ mod tests {
     #[test]
     fn push_round_trips_with_tagged_results() {
         let req: PushRequest = serde_json::from_value(json!({ "records": [
-            { "id": "h", "rtype": "host", "schema": 1, "base_seq": 0, "envelope": "AQ" }
+            { "id": "h", "rtype": "host", "schema": 1, "base_seq": 0, "envelope": "AQ", "key_id": 1 }
         ]}))
         .unwrap();
         assert!(!req.records[0].deleted);
@@ -235,6 +310,11 @@ mod tests {
                     id: "host-1".into(),
                     server: record(),
                 },
+                PushResult::StaleKey {
+                    id: "b".into(),
+                    key_id: 3,
+                },
+                PushResult::Forbidden { id: "c".into() },
             ],
         };
         let value = serde_json::to_value(&resp).unwrap();
@@ -244,10 +324,20 @@ mod tests {
         );
         assert_eq!(value["results"][1]["result"], json!("conflict"));
         assert_eq!(value["results"][1]["server"]["seq"], json!(7));
+        assert_eq!(
+            value["results"][2],
+            json!({ "result": "stale_key", "id": "b", "key_id": 3 })
+        );
+        assert_eq!(
+            value["results"][3],
+            json!({ "result": "forbidden", "id": "c" })
+        );
         assert_eq!(serde_json::from_value::<PushResponse>(value).unwrap(), resp);
         let create = CreateVaultRequest {
             id: Uuid::from_u128(1),
+            genesis: Blob(vec![9]),
             wrapped_vk: Blob(vec![1]),
+            wrapped_cak: Blob(vec![2]),
         };
         let text = serde_json::to_string(&create).unwrap();
         assert_eq!(
@@ -255,4 +345,54 @@ mod tests {
             create
         );
     }
+
+    #[test]
+    fn a_full_grant_and_summary_round_trip() {
+        let summary = VaultSummary {
+            id: Uuid::from_u128(9),
+            owner_id: Uuid::from_u128(3),
+            created_at: 10,
+            grant: Grant {
+                role: Role::Editor,
+                scope: Scope::Selected(vec![Uuid::from_u128(5)]),
+                key_id: 4,
+                cak_key_id: 2,
+                wrapped_vk: Blob(vec![1]),
+                wrapped_cak: Some(Blob(vec![2])),
+                wrapped_cks: vec![SealedCk {
+                    credential_id: Uuid::from_u128(5),
+                    sealed: Blob(vec![3]),
+                }],
+                wrapped_pk: Some(Blob(vec![4])),
+            },
+            log_head: Some(LogHead {
+                seq: 6,
+                hash: Blob(vec![8; 32]),
+            }),
+            rotation_due: true,
+        };
+        let value = serde_json::to_value(&summary).unwrap();
+        assert_eq!(value["grant"]["key_id"], json!(4));
+        assert_eq!(value["grant"]["cak_key_id"], json!(2));
+        assert_eq!(value["grant"]["wrapped_cak"], json!("Ag"));
+        assert_eq!(
+            value["grant"]["wrapped_cks"][0],
+            json!({ "credential_id": Uuid::from_u128(5), "sealed": "Aw" })
+        );
+        assert_eq!(value["grant"]["wrapped_pk"], json!("BA"));
+        assert_eq!(value["log_head"]["seq"], json!(6));
+        assert_eq!(value["rotation_due"], json!(true));
+        assert_eq!(
+            serde_json::from_value::<VaultSummary>(value).unwrap(),
+            summary
+        );
+    }
+
+    #[test]
+    fn record_key_ids_and_type_names() {
+        let value = serde_json::to_value(record()).unwrap();
+        assert_eq!(value["key_id"], json!(1));
+        assert_eq!(RTYPE_OVERLAY, "overlay");
+        assert_eq!(RTYPE_CREDENTIAL, "credential");
+    }
 }
diff --git a/crates/server-api/src/version.rs b/crates/server-api/src/version.rs
index 579bee26d4f7e92b990a925ee691c1913617cc56..a8297c375df8db9d46f127d3a2fe1dc9131ff004 100644
--- a/crates/server-api/src/version.rs
+++ b/crates/server-api/src/version.rs
@@ -6,7 +6,7 @@ pub const API_VERSION_HEADER: &str = "Halo-Api";
 
 /// The API version this crate describes. A client seeing a newer `major`
 /// pauses sync; a newer `minor` is compatible.
-pub const API_VERSION: ApiVersion = ApiVersion { major: 1, minor: 0 };
+pub const API_VERSION: ApiVersion = ApiVersion { major: 2, minor: 0 };
 
 /// `major.minor`, as sent in the `Halo-Api` header.
 #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
@@ -46,8 +46,8 @@ mod tests {
 
     #[test]
     fn version_round_trips_through_its_header_text() {
-        assert_eq!(API_VERSION.to_string(), "1.0");
-        assert_eq!("1.0".parse::<ApiVersion>(), Ok(API_VERSION));
+        assert_eq!(API_VERSION.to_string(), "2.0");
+        assert_eq!("2.0".parse::<ApiVersion>(), Ok(API_VERSION));
         assert_eq!(
             " 2.13 ".parse::<ApiVersion>(),
             Ok(ApiVersion {
@@ -61,8 +61,8 @@ mod tests {
 
     #[test]
     fn only_a_different_major_is_incompatible() {
-        let newer_minor = ApiVersion { major: 1, minor: 7 };
-        let newer_major = ApiVersion { major: 2, minor: 0 };
+        let newer_minor = ApiVersion { major: 2, minor: 7 };
+        let newer_major = ApiVersion { major: 3, minor: 0 };
         assert!(API_VERSION.is_compatible_with(newer_minor));
         assert!(!API_VERSION.is_compatible_with(newer_major));
     }
diff --git a/crates/server/src/api/vaults.rs b/crates/server/src/api/vaults.rs
index 58166ad9842cd9df666f8cd7a070c37ae3d0f283..e866ee3d164d0dfe4086b6fd8b3c4b200b8329a9 100644
--- a/crates/server/src/api/vaults.rs
+++ b/crates/server/src/api/vaults.rs
@@ -29,8 +29,15 @@ fn summary(vault: Vault, grant: GrantRow) -> VaultSummary {
         grant: Grant {
             role: grant.role,
             scope: grant.scope,
+            key_id: 1,
+            cak_key_id: 1,
             wrapped_vk: grant.wrapped_vk.into(),
+            wrapped_cak: None,
+            wrapped_cks: Vec::new(),
+            wrapped_pk: None,
         },
+        log_head: None,
+        rotation_due: false,
     }
 }
 
diff --git a/crates/server/src/store/records.rs b/crates/server/src/store/records.rs
index 52029d3539cb3d50f529165a58670d41f369d299..b18f246a2cf89b8bd7f7761d8623e15ffb86be49 100644
--- a/crates/server/src/store/records.rs
+++ b/crates/server/src/store/records.rs
@@ -30,6 +30,7 @@ fn record_from_row(row: &Row<'_>) -> rusqlite::Result<RecordOut> {
         seq: seq_out(row.get(3)?),
         envelope: Blob(row.get(4)?),
         deleted: row.get(5)?,
+        key_id: 1,
     })
 }
 
@@ -180,6 +181,7 @@ mod tests {
             base_seq,
             envelope: Blob(vec![body; 4]),
             deleted: false,
+            key_id: 1,
         }
     }
 
diff --git a/crates/server/tests/admin.rs b/crates/server/tests/admin.rs
index 16ad50c23c175a8ed3041d67ff78f70c7a6cfb78..e1b03be043613c35fda0042620d657f0d78d61cd 100644
--- a/crates/server/tests/admin.rs
+++ b/crates/server/tests/admin.rs
@@ -34,7 +34,9 @@ async fn new_vault(server: &TestServer, session: &SignInResponse) -> Uuid {
         .bearer_auth(&session.access)
         .json(&CreateVaultRequest {
             id,
+            genesis: Blob(Vec::new()),
             wrapped_vk: Blob(vec![1; 32]),
+            wrapped_cak: Blob(Vec::new()),
         })
         .send()
         .await
@@ -490,7 +492,7 @@ async fn vaults_are_listed_with_sizes_and_deleted() {
         .post(server.api(&format!("/vaults/{vault}/records")))
         .bearer_auth(&session.access)
         .json(&serde_json::json!({ "records": [
-            { "id": "a", "rtype": "host", "schema": 1, "base_seq": 0, "envelope": "AQIDBA" }
+            { "id": "a", "rtype": "host", "schema": 1, "base_seq": 0, "envelope": "AQIDBA", "key_id": 1 }
         ]}))
         .send()
         .await
diff --git a/crates/server/tests/api_auth.rs b/crates/server/tests/api_auth.rs
index 6933ab38b2e63df66c1bb2dfca3191a513889746..9b9d8120e197dbebeb1b5188648b086f384b5d7d 100644
--- a/crates/server/tests/api_auth.rs
+++ b/crates/server/tests/api_auth.rs
@@ -22,7 +22,7 @@ async fn healthz_and_unknown_routes_carry_the_api_header() {
         .await
         .unwrap();
     assert_eq!(resp.status(), StatusCode::OK);
-    assert_eq!(resp.headers()["halo-api"], "1.0");
+    assert_eq!(resp.headers()["halo-api"], "2.0");
     assert_eq!(resp.text().await.unwrap(), "ok");
     let resp = client().get(server.api("/nope")).send().await.unwrap();
     expect_error(resp, 404, ErrorCode::NotFound).await;
diff --git a/crates/server/tests/api_stream.rs b/crates/server/tests/api_stream.rs
index 9a5fd473e0dd853e746b8efa85652aba8b28f1d4..0caa11beeb27a978ad26ed3abb489fb249e2dba7 100644
--- a/crates/server/tests/api_stream.rs
+++ b/crates/server/tests/api_stream.rs
@@ -25,7 +25,7 @@ async fn connect(server: &TestServer) -> Socket {
     let (socket, response) = tokio_tungstenite::connect_async(server.stream_url())
         .await
         .unwrap();
-    assert_eq!(response.headers()["halo-api"], "1.0");
+    assert_eq!(response.headers()["halo-api"], "2.0");
     socket
 }
 
@@ -62,7 +62,9 @@ async fn create_vault(server: &TestServer, session: &SignInResponse) -> Uuid {
         .bearer_auth(&session.access)
         .json(&CreateVaultRequest {
             id,
+            genesis: Blob(Vec::new()),
             wrapped_vk: Blob(vec![1; 48]),
+            wrapped_cak: Blob(Vec::new()),
         })
         .send()
         .await
@@ -83,6 +85,7 @@ async fn push_one(server: &TestServer, session: &SignInResponse, vault: Uuid, id
                 base_seq: 0,
                 envelope: Blob(vec![2; 8]),
                 deleted: false,
+                key_id: 1,
             }],
         })
         .send()
diff --git a/crates/server/tests/api_vaults.rs b/crates/server/tests/api_vaults.rs
index b9cd296525c412e996b3648caaa7b6000b7d657e..86957ba77e5c93a2f81ce55c1a921bc05a79a570 100644
--- a/crates/server/tests/api_vaults.rs
+++ b/crates/server/tests/api_vaults.rs
@@ -31,7 +31,9 @@ impl Client {
             .bearer_auth(&self.access)
             .json(&CreateVaultRequest {
                 id,
+                genesis: Blob(Vec::new()),
                 wrapped_vk: Blob(vec![7; 80]),
+                wrapped_cak: Blob(Vec::new()),
             })
             .send()
             .await
@@ -99,6 +101,7 @@ fn record(id: &str, base_seq: u64, body: u8) -> RecordIn {
         base_seq,
         envelope: Blob(vec![body; 16]),
         deleted: false,
+        key_id: 1,
     }
 }
 
@@ -136,7 +139,11 @@ async fn create_lists_my_vault_with_an_owner_grant() {
         .bearer_auth(&ada.access)
         .json(&CreateVaultRequest {
             id: Uuid::new_v4(),
+            // Real genesis entries arrive with the shared-vault client; the
+            // server ignores both until then.
+            genesis: Blob(Vec::new()),
             wrapped_vk: Blob::default(),
+            wrapped_cak: Blob(Vec::new()),
         })
         .send()
         .await
diff --git a/crates/server/tests/common/mod.rs b/crates/server/tests/common/mod.rs
index 3438b4c663b337b637b4caea81d2886222a20c94..f769fd761ab4d16038ba5b4a515a362d5e6b49f3 100644
--- a/crates/server/tests/common/mod.rs
+++ b/crates/server/tests/common/mod.rs
@@ -37,7 +37,7 @@ pub async fn sign_in(server: &TestServer, user: &TestUser) -> SignInResponse {
 /// Asserts the status, the Halo-Api header and the error code.
 pub async fn expect_error(resp: Response, status: u16, code: ErrorCode) -> ApiError {
     assert_eq!(resp.status().as_u16(), status);
-    assert_eq!(resp.headers()["halo-api"], "1.0");
+    assert_eq!(resp.headers()["halo-api"], "2.0");
     let err: ApiError = resp.json().await.unwrap();
     assert_eq!(err.code, code, "{}", err.message);
     err
diff --git a/crates/server/tests/server_run.rs b/crates/server/tests/server_run.rs
index a691d2fdc016531d3e3be5a77597dafadfd06ca9..5e17456f3e480c010caf78b77aadb0f2d23140c3 100644
--- a/crates/server/tests/server_run.rs
+++ b/crates/server/tests/server_run.rs
@@ -56,7 +56,7 @@ async fn serve_starts_answers_and_creates_a_setup_token() {
         .await
         .unwrap();
     assert_eq!(resp.status(), 200);
-    assert_eq!(resp.headers()["halo-api"], "1.0");
+    assert_eq!(resp.headers()["halo-api"], "2.0");
     let pending: i64 = state
         .db()
         .run_blocking(|conn| -> Result<i64, StoreError> {
@@ -110,7 +110,7 @@ async fn built_in_tls_serves_https() {
     let mut response = String::new();
     tls.read_to_string(&mut response).await.unwrap();
     assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
-    assert!(response.contains("halo-api: 1.0"), "{response}");
+    assert!(response.contains("halo-api: 2.0"), "{response}");
     stop.send(()).unwrap();
     let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
 }
diff --git a/crates/server/tests/web_pages.rs b/crates/server/tests/web_pages.rs
index 77034b6b490af3bef3657363a630b1bfbc4c4add..021cac7495980211b75476be6f12fd1f0ae63701 100644
--- a/crates/server/tests/web_pages.rs
+++ b/crates/server/tests/web_pages.rs
@@ -80,7 +80,9 @@ async fn vaults_are_deleted_only_by_typing_the_short_id() {
         .bearer_auth(&session.access)
         .json(&CreateVaultRequest {
             id,
+            genesis: Blob(Vec::new()),
             wrapped_vk: Blob(vec![1; 32]),
+            wrapped_cak: Blob(Vec::new()),
         })
         .send()
         .await
diff --git a/crates/server/tests/web_session.rs b/crates/server/tests/web_session.rs
index 2d4a3087424835bcb96336bce540a3045f048cda..ac7f346a7003aff47721778fa204bd8c1962d6b4 100644
--- a/crates/server/tests/web_session.rs
+++ b/crates/server/tests/web_session.rs
@@ -546,7 +546,7 @@ async fn static_assets_and_page_headers() {
         .to_str()
         .unwrap()
         .contains("img-src 'self';"));
-    assert_eq!(page.headers["halo-api"], "1.0");
+    assert_eq!(page.headers["halo-api"], "2.0");
     assert!(field(&page.body, "csrf").is_some());
 
     browser
diff --git a/crates/server/tests/web_users.rs b/crates/server/tests/web_users.rs
index f5c6e2fb948c159ce23deaff86e6e9a8d8b689f0..a3b689f782f35810b0bc7fed8c806b5ee1cf37e3 100644
--- a/crates/server/tests/web_users.rs
+++ b/crates/server/tests/web_users.rs
@@ -59,7 +59,9 @@ async fn new_vault(server: &TestServer, access: &str) -> Uuid {
         .bearer_auth(access)
         .json(&CreateVaultRequest {
             id,
+            genesis: Blob(Vec::new()),
             wrapped_vk: Blob(vec![1; 32]),
+            wrapped_cak: Blob(Vec::new()),
         })
         .send()
         .await
diff --git a/crates/sync-http/src/driver.rs b/crates/sync-http/src/driver.rs
index 63da2138c4c5a5c0022e3c26bb9a64fc78518e47..ad58def954e44745ff21f6a7d167c7e7054825c8 100644
--- a/crates/sync-http/src/driver.rs
+++ b/crates/sync-http/src/driver.rs
@@ -367,6 +367,8 @@ async fn stream_session(shared: &Shared, connected: &mut bool) -> StreamEnd {
             }
             StreamEvent::Changed { changed, .. } => shared.poke(changed),
             StreamEvent::VaultGone { vault_gone } => shared.gone(vault_gone),
+            // Shared-vault events; the client handles them with P3.
+            StreamEvent::MembersChanged { .. } | StreamEvent::Rekeyed { .. } => {}
             StreamEvent::SignedOut { signed_out } => {
                 if signed_out == SignOutReason::InvalidToken {
                     // The access token expired (or was never accepted): renew it.
diff --git a/crates/sync-http/src/loops.rs b/crates/sync-http/src/loops.rs
index d1d0075721a71b26258943e3ba5fa417b793f57d..a7a356d4b5e5bd413a894830bd8b4b21e921c064 100644
--- a/crates/sync-http/src/loops.rs
+++ b/crates/sync-http/src/loops.rs
@@ -196,6 +196,8 @@ pub async fn push(
                 base_seq: version_to_seq(out.version.as_deref()),
                 envelope: out.envelope.into(),
                 deleted: out.deleted,
+                // Slice 3 key generations arrive with the shared-vault client.
+                key_id: 1,
             });
         }
         if records.is_empty() {
@@ -223,6 +225,9 @@ pub async fn push(
                         engine.push_succeeded(&id, seq_to_version(seq), generation)?;
                     }
                 }
+                // The server sends these only to shared-vault clients; the
+                // record stays pending and is retried on the next push.
+                PushResult::StaleKey { .. } | PushResult::Forbidden { .. } => {}
                 PushResult::Conflict { id, server } => {
                     report.conflicts += 1;
                     let deleting = meta.get(&id).is_some_and(|m| m.1);
diff --git a/crates/sync-http/tests/auth.rs b/crates/sync-http/tests/auth.rs
index 24d374a4df35b5310c556d820ccdd56f46d6fae3..3032e598a4564037d4bcb60e3f349b1b0834c946 100644
--- a/crates/sync-http/tests/auth.rs
+++ b/crates/sync-http/tests/auth.rs
@@ -226,15 +226,15 @@ async fn fake_server(reply: &'static str) -> String {
 #[tokio::test]
 async fn a_newer_major_version_pauses() {
     let url = fake_server(
-        "HTTP/1.1 200 OK\r\nHalo-Api: 2.0\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"vaults\": []}\n",
+        "HTTP/1.1 200 OK\r\nHalo-Api: 3.0\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"vaults\": []}\n",
     )
     .await;
     let api = ApiClient::new(ServerUrl::parse(&url).unwrap());
     let err = api.vaults("t").await.unwrap_err();
-    assert!(matches!(err, ClientError::UpdateRequired(v) if v.major == 2));
+    assert!(matches!(err, ClientError::UpdateRequired(v) if v.major == 3));
     // A newer minor is fine.
     let url = fake_server(
-        "HTTP/1.1 200 OK\r\nHalo-Api: 1.9\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"vaults\": []}\n",
+        "HTTP/1.1 200 OK\r\nHalo-Api: 2.9\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"vaults\": []}\n",
     )
     .await;
     let api = ApiClient::new(ServerUrl::parse(&url).unwrap());
diff --git a/crates/sync-http/tests/common/mod.rs b/crates/sync-http/tests/common/mod.rs
index 720fc447f236ecd1ef56d17dc9929a08486c352f..69e621d2d24db095e030f163eacd63b54686385c 100644
--- a/crates/sync-http/tests/common/mod.rs
+++ b/crates/sync-http/tests/common/mod.rs
@@ -246,7 +246,9 @@ pub async fn create_vault(server: &TestServer, access: &str) -> Uuid {
             access,
             &CreateVaultRequest {
                 id,
+                genesis: Blob(Vec::new()),
                 wrapped_vk: Blob(vec![7; 80]),
+                wrapped_cak: Blob(Vec::new()),
             },
         )
         .await
diff --git a/crates/sync-http/tests/driver.rs b/crates/sync-http/tests/driver.rs
index 1806a465ba27242d01b3705d214191b53867380e..4f78931faa17cf499288c411097b6320fdd43a7f 100644
--- a/crates/sync-http/tests/driver.rs
+++ b/crates/sync-http/tests/driver.rs
@@ -184,7 +184,7 @@ async fn a_newer_server_pauses_with_update_required() {
                 let _ = s.read(&mut buf).await;
                 let _ = s
                     .write_all(
-                        b"HTTP/1.1 400 Bad Request\r\nHalo-Api: 2.0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
+                        b"HTTP/1.1 400 Bad Request\r\nHalo-Api: 3.0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                     )
                     .await;
             });
@@ -200,7 +200,7 @@ async fn a_newer_server_pauses_with_update_required() {
     .await;
     assert!(matches!(
         s.halted(),
-        Some(SyncState::UpdateRequired { server }) if server.major == 2
+        Some(SyncState::UpdateRequired { server }) if server.major == 3
     ));
 }
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A crates/ffi/src/server_account.rs crates/ffi/src/server_move.rs crates/ffi/src/server_vault.rs crates/server-api/src/error.rs crates/server-api/src/lib.rs crates/server-api/src/members.rs crates/server-api/src/stream.rs crates/server-api/src/vaults.rs crates/server-api/src/version.rs crates/server/src/api/vaults.rs crates/server/src/store/records.rs crates/server/tests/admin.rs crates/server/tests/api_auth.rs crates/server/tests/api_stream.rs crates/server/tests/api_vaults.rs crates/server/tests/common/mod.rs crates/server/tests/server_run.rs crates/server/tests/web_pages.rs crates/server/tests/web_session.rs crates/server/tests/web_users.rs crates/sync-http/src/driver.rs crates/sync-http/src/loops.rs crates/sync-http/tests/auth.rs crates/sync-http/tests/common/mod.rs crates/sync-http/tests/driver.rs
git commit -m "$(cat <<'MSG'
feat(server-api): add the shared-vault wire types and move to API 2.0

API_VERSION is now 2.0. New in halo-server-api: SealedCk, LogHead,
RTYPE_OVERLAY/RTYPE_CREDENTIAL, and a members module (UserOut, UsersQuery,
UsersResponse, LogQuery, LogResponse, MemberOut, MembersResponse,
GrantKeys, AppendLogRequest/Response, LeaveRequest, PersonalKeyRequest,
StartRotationRequest/Response, StagedRecord, StageRequest,
CommitRotationRequest/Response). Scope::Selected now holds Vec<Uuid>.
Grant, VaultSummary, CreateVaultRequest, RecordIn and RecordOut gain the
slice 3 fields; PushResult gains StaleKey and Forbidden; StreamEvent gains
MembersChanged and Rekeyed; ten new ErrorCodes (log_conflict, log_missing,
log_invalid, key_mismatch, last_manager, rotation_required, rotation_open,
changed_since_stage, personal_key_exists, not_a_member). ApiError gains
log_head (boxed, for log_conflict) and ids (for changed_since_stage).

Behaviour does not change yet. The server fills the new fields with slice 2
values (key_id 1, cak_key_id 1, no wrapped_cak/cks/pk, log_head None,
rotation_due false) and stores nothing new. CreateVaultRequest gains
genesis and wrapped_cak, which the server ignores until P2 Task 3; the
sync-http and ffi clients send empty blobs for them until P3 makes them
real. Clients send key_id 1 on records and leave StaleKey/Forbidden results
pending. Tests that pinned Halo-Api 1.0 now pin 2.0, and the fake-server
"newer major" tests use 3.0.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

### Task 2: feat(server): add storage for membership logs, grants and rotations

**Files:**
- Modify `Cargo.lock`
- Modify `crates/server/Cargo.toml`
- Modify `crates/server/src/api/vaults.rs`
- Modify `crates/server/src/db.rs`
- Modify `crates/server/src/error.rs`
- Create `crates/server/src/store/log.rs`
- Create `crates/server/src/store/members.rs`
- Modify `crates/server/src/store/mod.rs`
- Modify `crates/server/src/store/records.rs`
- Create `crates/server/src/store/rotations.rs`
- Modify `crates/server/src/store/users.rs`
- Modify `crates/server/src/store/vaults.rs`
- Modify `crates/server/tests/api_vaults.rs`

**Interfaces:**
- Consumes: `halo_vault_log::{LogEntry, Hash, GENESIS_PREV_HASH}`, Task 1's types.
- Produces (`halo_server::store`, all on `&Connection` so a transaction can compose them):
  - `log.rs`: `StoredHead { seq, hash }`, `log_head`, `load_log`, `load_log_after`, `append_log(conn, vault, &[LogEntry], now) -> StoredHead` (checks seq and prev_hash only);
  - `vaults.rs`: `create_vault_with_genesis`, `set_vault_key_id`, `set_rotation_due`, `clear_rotation_due`; `Vault` gains `key_id`, `rotation_due`, `log_head`; `GrantRow` gains `key_id`, `cak_key_id`, `wrapped_cak`, `wrapped_pk`, `wrapped_cks`;
  - `members.rs`: `GrantKeys`, `NewGrant`, `MemberRow`, `insert_grant`, `update_grant`, `delete_grant`, `replace_grants`, `list_members`, `mark_admin_removed`, `admin_removed_members`, `set_personal_key`, `delete_overlays`;
  - `users.rs`: `UserWithKeys`, `MAX_USER_SEARCH` (50), `search_users`;
  - `rotations.rs`: `ROTATION_IDLE_SECS`, `Rotation`, `StagedCommit::{Committed, ChangedSinceStage}`, `create_rotation`, `open_rotation`, `find_rotation`, `touch_rotation`, `abandon_stale_rotation`, `abandon_rotation`, `stage_records`, `staged_count`, `commit_staged_rotation`.
- Migration v3 (spec §5.1, plus `grants.cak_key_id` and `rotations.touched_at`): existing grants become Manager, All, key 1, derived CAK id 1.

**Tests:** A real slice 2 (v2) database migrates with every vault, grant and record kept and the defaults set; each store function, including rotation coverage (missing, newer or extra staged ids) and the swap to new seqs; `GET /vaults` returns the new grant fields.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index aa23c87dd2310ab0f9499c42924f878a1b1e870d..a0bfdca7462eb84d6e815661297b1ec8cdf8691e 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1802,6 +1802,7 @@ dependencies = [
  "halo-server-api",
  "halo-server-auth",
  "halo-tls",
+ "halo-vault-log",
  "ipnet",
  "qrcode",
  "rcgen",
diff --git a/crates/server/Cargo.toml b/crates/server/Cargo.toml
index ec46f799dc30d02faefecfbd3340398331be2b42..0d3bf9cd8248ecc2356b5e33a7ec7cfff8528dc7 100644
--- a/crates/server/Cargo.toml
+++ b/crates/server/Cargo.toml
@@ -16,6 +16,7 @@ path = "src/main.rs"
 [dependencies]
 halo-server-api.workspace = true
 halo-server-auth.workspace = true
+halo-vault-log.workspace = true
 serde.workspace = true
 serde_json.workspace = true
 uuid.workspace = true
diff --git a/crates/server/src/api/vaults.rs b/crates/server/src/api/vaults.rs
index e866ee3d164d0dfe4086b6fd8b3c4b200b8329a9..f773030b35c65524b9b050c929186e12bf9cea77 100644
--- a/crates/server/src/api/vaults.rs
+++ b/crates/server/src/api/vaults.rs
@@ -5,8 +5,9 @@ use axum::extract::{Path, Query, State};
 use axum::http::StatusCode;
 use axum::Json;
 use halo_server_api::{
-    ApiError, ChangesQuery, ChangesResponse, CreateVaultRequest, ErrorCode, Grant, PushRequest,
-    PushResponse, VaultList, VaultSummary, MAX_BATCH_RECORDS, MAX_CHANGES_LIMIT,
+    ApiError, ChangesQuery, ChangesResponse, CreateVaultRequest, ErrorCode, Grant, LogHead,
+    PushRequest, PushResponse, SealedCk, VaultList, VaultSummary, MAX_BATCH_RECORDS,
+    MAX_CHANGES_LIMIT,
 };
 use rusqlite::TransactionBehavior;
 use uuid::Uuid;
@@ -29,15 +30,25 @@ fn summary(vault: Vault, grant: GrantRow) -> VaultSummary {
         grant: Grant {
             role: grant.role,
             scope: grant.scope,
-            key_id: 1,
-            cak_key_id: 1,
+            key_id: grant.key_id,
+            cak_key_id: grant.cak_key_id,
             wrapped_vk: grant.wrapped_vk.into(),
-            wrapped_cak: None,
-            wrapped_cks: Vec::new(),
-            wrapped_pk: None,
+            wrapped_cak: grant.wrapped_cak.map(Into::into),
+            wrapped_cks: grant
+                .wrapped_cks
+                .into_iter()
+                .map(|(credential_id, sealed)| SealedCk {
+                    credential_id,
+                    sealed: sealed.into(),
+                })
+                .collect(),
+            wrapped_pk: grant.wrapped_pk.map(Into::into),
         },
-        log_head: None,
-        rotation_due: false,
+        log_head: vault.log_head.map(|head| LogHead {
+            seq: head.seq,
+            hash: head.hash.to_vec().into(),
+        }),
+        rotation_due: vault.rotation_due.is_some(),
     }
 }
 
diff --git a/crates/server/src/db.rs b/crates/server/src/db.rs
index 3080b8aac9f9a1e4bd423851c00e23046e9f97dd..f61eb1962967a81e4c5378716138f21360abff2f 100644
--- a/crates/server/src/db.rs
+++ b/crates/server/src/db.rs
@@ -133,6 +133,68 @@ pub const MIGRATIONS: &[&str] = &[
     INSERT OR IGNORE INTO server_settings (key, value)
         VALUES ('store_epoch', lower(hex(randomblob(16))));
     "#,
+    // v3: shared vaults (slice 3, spec §5.1). Every slice 2 grant was an
+    // owner's self-grant, so it becomes Manager with scope All on key
+    // generation 1, with the credentials-all key derived from the vault key
+    // (`cak_key_id` 1, no `wrapped_cak`). Existing logs are empty (legacy
+    // vaults); existing records are on key generation 1.
+    //
+    // `rotation_due` and `admin_removed_at` hold the time they were set.
+    // `rotations.touched_at` is the last request on the rotation, which is
+    // abandoned an hour later.
+    r#"
+    ALTER TABLE vaults ADD COLUMN key_id INTEGER NOT NULL DEFAULT 1;
+    ALTER TABLE vaults ADD COLUMN log_head_seq INTEGER;
+    ALTER TABLE vaults ADD COLUMN log_head_hash BLOB;
+    ALTER TABLE vaults ADD COLUMN rotation_due INTEGER;
+
+    ALTER TABLE grants ADD COLUMN key_id INTEGER NOT NULL DEFAULT 1;
+    ALTER TABLE grants ADD COLUMN cak_key_id INTEGER NOT NULL DEFAULT 1;
+    ALTER TABLE grants ADD COLUMN wrapped_cak BLOB;
+    ALTER TABLE grants ADD COLUMN wrapped_pk BLOB;
+    ALTER TABLE grants ADD COLUMN admin_removed_at INTEGER;
+    UPDATE grants SET role = 'manager', scope = '"all"';
+
+    ALTER TABLE records ADD COLUMN owner_id BLOB;
+    ALTER TABLE records ADD COLUMN key_id INTEGER NOT NULL DEFAULT 1;
+    CREATE INDEX records_owner ON records(vault_id, owner_id) WHERE owner_id IS NOT NULL;
+
+    CREATE TABLE grant_cks (
+        vault_id BLOB NOT NULL,
+        user_id BLOB NOT NULL,
+        credential_id BLOB NOT NULL,
+        sealed_ck BLOB NOT NULL,
+        PRIMARY KEY (vault_id, user_id, credential_id),
+        FOREIGN KEY (vault_id, user_id) REFERENCES grants(vault_id, user_id) ON DELETE CASCADE
+    );
+    CREATE TABLE vault_log (
+        vault_id BLOB NOT NULL REFERENCES vaults(id) ON DELETE CASCADE,
+        seq INTEGER NOT NULL,
+        bytes BLOB NOT NULL,
+        signer BLOB NOT NULL,
+        kind TEXT NOT NULL,
+        created_at INTEGER NOT NULL,
+        PRIMARY KEY (vault_id, seq)
+    );
+    CREATE TABLE rotations (
+        id BLOB PRIMARY KEY,
+        vault_id BLOB NOT NULL UNIQUE REFERENCES vaults(id) ON DELETE CASCADE,
+        by_user BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
+        new_key_id INTEGER NOT NULL,
+        base_seq INTEGER NOT NULL,
+        started_at INTEGER NOT NULL,
+        touched_at INTEGER NOT NULL
+    );
+    CREATE TABLE staged_records (
+        rotation_id BLOB NOT NULL REFERENCES rotations(id) ON DELETE CASCADE,
+        id TEXT NOT NULL,
+        rtype TEXT NOT NULL,
+        schema INTEGER NOT NULL,
+        envelope BLOB NOT NULL,
+        staged_from_seq INTEGER NOT NULL,
+        PRIMARY KEY (rotation_id, id)
+    );
+    "#,
 ];
 
 /// Opens a connection with the server's pragmas (WAL, foreign keys, busy wait).
@@ -333,15 +395,19 @@ mod tests {
             "access_tokens",
             "admin_sessions",
             "devices",
+            "grant_cks",
             "grants",
             "invites",
             "records",
             "refresh_history",
+            "rotations",
             "server_settings",
             "setup_tokens",
+            "staged_records",
             "throttle",
             "user_keys",
             "users",
+            "vault_log",
             "vault_seq",
             "vaults",
         ] {
@@ -412,6 +478,119 @@ mod tests {
         );
     }
 
+    #[test]
+    fn a_slice_2_database_migrates_to_v3_keeping_its_vaults_grants_and_records() {
+        let dir = tempfile::tempdir().unwrap();
+        let path = dir.path().join("halo.db");
+        let (ada, vault) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
+        {
+            // A database left at v2, with one vault, its owner's grant and
+            // two records.
+            let conn = open_connection(&path).unwrap();
+            conn.execute_batch(MIGRATIONS[0]).unwrap();
+            conn.execute_batch(MIGRATIONS[1]).unwrap();
+            conn.pragma_update(None, "user_version", 2).unwrap();
+            conn.execute(
+                "INSERT INTO users (id, username, created_at) VALUES (?1, 'ada', 1)",
+                [ada],
+            )
+            .unwrap();
+            conn.execute(
+                "INSERT INTO vaults (id, owner_id, created_at) VALUES (?1, ?2, 2)",
+                rusqlite::params![vault, ada],
+            )
+            .unwrap();
+            conn.execute(
+                "INSERT INTO vault_seq (vault_id, next_seq) VALUES (?1, 3)",
+                [vault],
+            )
+            .unwrap();
+            conn.execute(
+                "INSERT INTO grants (vault_id, user_id, role, scope, wrapped_vk, created_at)
+                 VALUES (?1, ?2, 'manager', '\"all\"', x'0a0b', 2)",
+                rusqlite::params![vault, ada],
+            )
+            .unwrap();
+            for (id, seq) in [("a", 1), ("b", 2)] {
+                conn.execute(
+                    "INSERT INTO records
+                     (vault_id, id, rtype, schema, seq, envelope, deleted, updated_at)
+                     VALUES (?1, ?2, 'host', 1, ?3, x'ff', 0, 3)",
+                    rusqlite::params![vault, id, seq],
+                )
+                .unwrap();
+            }
+        }
+        let db = Db::open(&path).unwrap();
+        db.run_blocking(|conn| -> Result<(), StoreError> {
+            let version: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
+            assert_eq!(version, MIGRATIONS.len() as u32);
+
+            let vault_row = crate::store::get_vault(conn, vault)?.unwrap();
+            assert_eq!(
+                (
+                    vault_row.owner_id,
+                    vault_row.created_at,
+                    vault_row.deleted_at
+                ),
+                (ada, 2, None)
+            );
+            assert_eq!(
+                (vault_row.key_id, vault_row.rotation_due, vault_row.log_head),
+                (1, None, None)
+            );
+            assert_eq!(crate::store::vault_head(conn, vault)?, 2);
+
+            let grant = crate::store::grant_for(conn, vault, ada)?.unwrap();
+            assert_eq!(
+                (grant.role, grant.scope.clone()),
+                (halo_server_api::Role::Manager, halo_server_api::Scope::All)
+            );
+            assert_eq!(grant.wrapped_vk, vec![0x0a, 0x0b]);
+            assert_eq!((grant.key_id, grant.cak_key_id), (1, 1));
+            assert_eq!(
+                (grant.wrapped_cak, grant.wrapped_pk, grant.wrapped_cks),
+                (None, None, vec![])
+            );
+            let removed: Option<i64> = conn.query_row(
+                "SELECT admin_removed_at FROM grants WHERE vault_id = ?1",
+                [vault],
+                |r| r.get(0),
+            )?;
+            assert_eq!(removed, None);
+
+            let page = crate::store::changes(conn, vault, 0, 10)?;
+            let view: Vec<_> = page
+                .records
+                .iter()
+                .map(|r| {
+                    (
+                        r.id.as_str(),
+                        r.seq,
+                        r.key_id,
+                        r.envelope.as_bytes().to_vec(),
+                    )
+                })
+                .collect();
+            assert_eq!(view, [("a", 1, 1, vec![0xff]), ("b", 2, 1, vec![0xff])]);
+            let owners: i64 = conn.query_row(
+                "SELECT COUNT(*) FROM records WHERE owner_id IS NOT NULL",
+                [],
+                |r| r.get(0),
+            )?;
+            assert_eq!(owners, 0);
+
+            assert!(crate::store::load_log(conn, vault)?.is_empty());
+            for table in ["vault_log", "grant_cks", "rotations", "staged_records"] {
+                let rows: i64 =
+                    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?;
+                assert_eq!(rows, 0, "{table}");
+            }
+            Ok(())
+        })
+        .unwrap();
+    }
+
     #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
     async fn the_pool_never_opens_more_than_its_limit() {
         let dir = tempfile::tempdir().unwrap();
diff --git a/crates/server/src/error.rs b/crates/server/src/error.rs
index c1027a736e668b3b81ba122047078dbf7c4288e3..27244c3afdc3e2959d9a092cbda1e1604615b8fb 100644
--- a/crates/server/src/error.rs
+++ b/crates/server/src/error.rs
@@ -20,6 +20,8 @@ pub enum StoreError {
     UsernameTaken,
     #[error("invalid setting: {0}")]
     InvalidSetting(&'static str),
+    #[error("a log entry doesn't extend the stored log")]
+    LogOutOfOrder,
     #[error("corrupt row: {0}")]
     Corrupt(&'static str),
     #[error("database worker failed: {0}")]
diff --git a/crates/server/src/store/log.rs b/crates/server/src/store/log.rs
new file mode 100644
index 0000000000000000000000000000000000000000..9fe865b854c7ac9baa42aa8ebca775cac71a23d4
--- /dev/null
+++ b/crates/server/src/store/log.rs
@@ -0,0 +1,209 @@
+//! A vault's membership log: the signed entries (opaque to everything but
+//! `halo-vault-log`) in `seq` order, and the head kept on the vault row.
+
+use halo_vault_log::{Hash, LogEntry, GENESIS_PREV_HASH};
+use rusqlite::{params, Connection, OptionalExtension};
+use uuid::Uuid;
+
+use crate::StoreError;
+
+/// The newest log entry: its `seq` and hash.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub struct StoredHead {
+    pub seq: u64,
+    pub hash: Hash,
+}
+
+/// The head from the two nullable `vaults` columns.
+pub(super) fn head_from_columns(
+    seq: Option<i64>,
+    hash: Option<Vec<u8>>,
+) -> rusqlite::Result<Option<StoredHead>> {
+    let corrupt = |index, what| {
+        rusqlite::Error::FromSqlConversionFailure(
+            index,
+            rusqlite::types::Type::Blob,
+            Box::new(StoreError::Corrupt(what)),
+        )
+    };
+    match (seq, hash) {
+        (None, None) => Ok(None),
+        (Some(seq), Some(hash)) => Ok(Some(StoredHead {
+            seq: u64::try_from(seq).map_err(|_| corrupt(6, "log head seq"))?,
+            hash: Hash::try_from(hash).map_err(|_| corrupt(7, "log head hash"))?,
+        })),
+        _ => Err(corrupt(6, "log head")),
+    }
+}
+
+/// The vault's log head, `None` while its log is empty (a legacy vault, or
+/// an unknown one).
+pub fn log_head(conn: &Connection, vault_id: Uuid) -> Result<Option<StoredHead>, StoreError> {
+    let columns: Option<(Option<i64>, Option<Vec<u8>>)> = conn
+        .query_row(
+            "SELECT log_head_seq, log_head_hash FROM vaults WHERE id = ?1",
+            [vault_id],
+            |row| Ok((row.get(0)?, row.get(1)?)),
+        )
+        .optional()?;
+    match columns {
+        None => Ok(None),
+        Some((seq, hash)) => Ok(head_from_columns(seq, hash)?),
+    }
+}
+
+/// Every entry of the vault's log, oldest first.
+pub fn load_log(conn: &Connection, vault_id: Uuid) -> Result<Vec<Vec<u8>>, StoreError> {
+    load_log_after(conn, vault_id, None)
+}
+
+/// The entries with `seq` above `after` (all of them for `None`), oldest
+/// first.
+pub fn load_log_after(
+    conn: &Connection,
+    vault_id: Uuid,
+    after: Option<u64>,
+) -> Result<Vec<Vec<u8>>, StoreError> {
+    // Genesis is seq 0, so "after nothing" is below it.
+    let after = after.map_or(-1, |seq| i64::try_from(seq).unwrap_or(i64::MAX));
+    let mut stmt =
+        conn.prepare("SELECT bytes FROM vault_log WHERE vault_id = ?1 AND seq > ?2 ORDER BY seq")?;
+    let rows = stmt.query_map(params![vault_id, after], |row| row.get(0))?;
+    Ok(rows.collect::<Result<_, _>>()?)
+}
+
+/// Appends entries, in order, and moves the head. Each must belong to the
+/// vault and extend the head: the next `seq` (0 for a genesis into an empty
+/// log) chained to the head's hash; otherwise [`StoreError::LogOutOfOrder`].
+/// This is the storage invariant only: callers replay the entries first.
+/// Run inside the transaction that also changes the grants.
+pub fn append_log(
+    conn: &Connection,
+    vault_id: Uuid,
+    entries: &[LogEntry],
+    now: i64,
+) -> Result<StoredHead, StoreError> {
+    let mut head = log_head(conn, vault_id)?;
+    for entry in entries {
+        let (next_seq, prev_hash) = head.map_or((0, GENESIS_PREV_HASH), |h| (h.seq + 1, h.hash));
+        if entry.vault_id() != vault_id
+            || entry.seq() != next_seq
+            || entry.unsigned().prev_hash != prev_hash
+        {
+            return Err(StoreError::LogOutOfOrder);
+        }
+        conn.execute(
+            "INSERT INTO vault_log (vault_id, seq, bytes, signer, kind, created_at)
+             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
+            params![
+                vault_id,
+                i64::try_from(next_seq).map_err(|_| StoreError::LogOutOfOrder)?,
+                entry.to_bytes(),
+                entry.signer(),
+                entry.body().kind_name(),
+                now
+            ],
+        )?;
+        head = Some(StoredHead {
+            seq: next_seq,
+            hash: entry.hash(),
+        });
+    }
+    let head = head.ok_or(StoreError::LogOutOfOrder)?;
+    conn.execute(
+        "UPDATE vaults SET log_head_seq = ?2, log_head_hash = ?3 WHERE id = ?1",
+        params![
+            vault_id,
+            i64::try_from(head.seq).unwrap_or(i64::MAX),
+            head.hash
+        ],
+    )?;
+    Ok(head)
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::store::fixtures::{add, genesis};
+    use crate::store::{create_user, create_vault, test_conn};
+    use halo_vault_log::LogEntry;
+
+    fn setup() -> (Connection, Uuid, Uuid) {
+        let conn = test_conn();
+        let ada = create_user(&conn, "ada", false, 0).unwrap();
+        let vault = Uuid::new_v4();
+        create_vault(&conn, vault, ada.id, &[1], 0).unwrap();
+        (conn, vault, ada.id)
+    }
+
+    #[test]
+    fn a_vault_without_a_log_has_no_head() {
+        let (conn, vault, _) = setup();
+        assert_eq!(log_head(&conn, vault).unwrap(), None);
+        assert!(load_log(&conn, vault).unwrap().is_empty());
+        assert_eq!(log_head(&conn, Uuid::new_v4()).unwrap(), None);
+    }
+
+    #[test]
+    fn entries_append_in_order_and_load_back_replayable() {
+        let (conn, vault, ada) = setup();
+        let g = genesis(vault, ada);
+        let a = add(&g, ada, Uuid::new_v4());
+        let head = append_log(&conn, vault, std::slice::from_ref(&g), 5).unwrap();
+        assert_eq!((head.seq, head.hash), (0, g.hash()));
+        let head = append_log(&conn, vault, std::slice::from_ref(&a), 6).unwrap();
+        assert_eq!((head.seq, head.hash), (1, a.hash()));
+        assert_eq!(log_head(&conn, vault).unwrap(), Some(head));
+
+        let bytes = load_log(&conn, vault).unwrap();
+        assert_eq!(bytes, vec![g.to_bytes().to_vec(), a.to_bytes().to_vec()]);
+        let entries: Vec<LogEntry> = bytes
+            .iter()
+            .map(|b| LogEntry::from_bytes(b).unwrap())
+            .collect();
+        assert_eq!(entries, vec![g, a]);
+        assert_eq!(load_log_after(&conn, vault, Some(0)).unwrap(), bytes[1..]);
+        assert_eq!(load_log_after(&conn, vault, Some(1)).unwrap().len(), 0);
+        assert_eq!(load_log_after(&conn, vault, None).unwrap(), bytes);
+        let (signer, kind): (Uuid, String) = conn
+            .query_row(
+                "SELECT signer, kind FROM vault_log WHERE vault_id = ?1 AND seq = 1",
+                [vault],
+                |row| Ok((row.get(0)?, row.get(1)?)),
+            )
+            .unwrap();
+        assert_eq!((signer, kind.as_str()), (ada, "add"));
+    }
+
+    #[test]
+    fn several_entries_append_together() {
+        let (conn, vault, ada) = setup();
+        let g = genesis(vault, ada);
+        let a = add(&g, ada, Uuid::new_v4());
+        let head = append_log(&conn, vault, &[g, a.clone()], 5).unwrap();
+        assert_eq!((head.seq, head.hash), (1, a.hash()));
+        assert_eq!(load_log(&conn, vault).unwrap().len(), 2);
+    }
+
+    #[test]
+    fn entries_that_do_not_extend_the_head_are_refused_and_change_nothing() {
+        let (conn, vault, ada) = setup();
+        let g = genesis(vault, ada);
+        let a = add(&g, ada, Uuid::new_v4());
+        let refused = |r: Result<StoredHead, StoreError>| {
+            assert!(matches!(r, Err(StoreError::LogOutOfOrder)), "{r:?}");
+        };
+        // Not a genesis into an empty log; nothing at all.
+        refused(append_log(&conn, vault, std::slice::from_ref(&a), 1));
+        refused(append_log(&conn, vault, &[], 1));
+        // Another vault's genesis.
+        refused(append_log(&conn, vault, &[genesis(Uuid::new_v4(), ada)], 1));
+        append_log(&conn, vault, std::slice::from_ref(&g), 1).unwrap();
+        // A second genesis, a repeat, and a wrong previous hash.
+        refused(append_log(&conn, vault, std::slice::from_ref(&g), 1));
+        let forked = add(&genesis(vault, Uuid::new_v4()), ada, Uuid::new_v4());
+        refused(append_log(&conn, vault, &[forked], 1));
+        assert_eq!(log_head(&conn, vault).unwrap().unwrap().seq, 0);
+        assert_eq!(load_log(&conn, vault).unwrap().len(), 1);
+    }
+}
diff --git a/crates/server/src/store/members.rs b/crates/server/src/store/members.rs
new file mode 100644
index 0000000000000000000000000000000000000000..d87b2d6ff922a5dce29d4d4a67ac8a49213ee1cc
--- /dev/null
+++ b/crates/server/src/store/members.rs
@@ -0,0 +1,617 @@
+//! Grant changes and member listings of shared vaults. Each function is one
+//! step; callers combine them with [`append_log`](super::append_log) in a
+//! single transaction so the log and the grants never disagree.
+
+use halo_server_api::{Role, Scope};
+use rusqlite::{params, Connection};
+use uuid::Uuid;
+
+use super::vaults::{corrupt, role_from_text, role_text, scope_text};
+use crate::StoreError;
+
+/// The sealed keys a grant holds besides the vault key.
+#[derive(Clone, Default, PartialEq, Eq)]
+pub struct GrantKeys {
+    /// The credentials-all key, for a Manager or scope All once the vault's
+    /// `cak_key_id` is 2 or more.
+    pub wrapped_cak: Option<Vec<u8>>,
+    /// `(credential id, sealed credential key)` of a Selected scope.
+    pub wrapped_cks: Vec<(Uuid, Vec<u8>)>,
+}
+
+impl std::fmt::Debug for GrantKeys {
+    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
+        f.debug_struct("GrantKeys")
+            .field("wrapped_cak", &self.wrapped_cak.is_some())
+            .field("wrapped_cks", &self.wrapped_cks.len())
+            .finish()
+    }
+}
+
+/// A grant to write: who, what they may do and every key they hold.
+#[derive(Clone, PartialEq, Eq)]
+pub struct NewGrant {
+    pub user_id: Uuid,
+    pub role: Role,
+    pub scope: Scope,
+    pub key_id: u32,
+    pub cak_key_id: u32,
+    pub wrapped_vk: Vec<u8>,
+    pub keys: GrantKeys,
+}
+
+impl std::fmt::Debug for NewGrant {
+    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
+        f.debug_struct("NewGrant")
+            .field("user_id", &self.user_id)
+            .field("role", &self.role)
+            .field("scope", &self.scope)
+            .finish_non_exhaustive()
+    }
+}
+
+/// One member as the members listing shows them.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct MemberRow {
+    pub user_id: Uuid,
+    pub username: String,
+    pub role: Role,
+    pub scope: Scope,
+    /// An administrator removed them; the grant stays (without keys or
+    /// access) until a rotation commits their removal.
+    pub admin_removed: bool,
+    /// When the grant was made.
+    pub added_at: i64,
+}
+
+fn put_cks(
+    conn: &Connection,
+    vault_id: Uuid,
+    user_id: Uuid,
+    cks: &[(Uuid, Vec<u8>)],
+) -> Result<(), StoreError> {
+    let mut stmt = conn.prepare_cached(
+        "INSERT INTO grant_cks (vault_id, user_id, credential_id, sealed_ck)
+         VALUES (?1, ?2, ?3, ?4)",
+    )?;
+    for (credential_id, sealed) in cks {
+        stmt.execute(params![vault_id, user_id, credential_id, sealed])?;
+    }
+    Ok(())
+}
+
+/// Adds a member's grant (and its credential keys). The member must not
+/// already hold one (a constraint error otherwise).
+pub fn insert_grant(
+    conn: &Connection,
+    vault_id: Uuid,
+    grant: &NewGrant,
+    now: i64,
+) -> Result<(), StoreError> {
+    conn.execute(
+        "INSERT INTO grants (vault_id, user_id, role, scope, wrapped_vk, created_at,
+                             key_id, cak_key_id, wrapped_cak)
+         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
+        params![
+            vault_id,
+            grant.user_id,
+            role_text(grant.role),
+            scope_text(&grant.scope)?,
+            grant.wrapped_vk,
+            now,
+            grant.key_id,
+            grant.cak_key_id,
+            grant.keys.wrapped_cak,
+        ],
+    )?;
+    put_cks(conn, vault_id, grant.user_id, &grant.keys.wrapped_cks)
+}
+
+/// A member's new role and scope with the complete set of their other keys:
+/// `keys` replaces their `wrapped_cak` and credential keys (so narrowing
+/// drops what is no longer wanted). The vault key, personal key and
+/// `created_at` stay. Returns false if the member has no grant.
+pub fn update_grant(
+    conn: &Connection,
+    vault_id: Uuid,
+    user_id: Uuid,
+    role: Role,
+    scope: &Scope,
+    keys: &GrantKeys,
+) -> Result<bool, StoreError> {
+    let changed = conn.execute(
+        "UPDATE grants SET role = ?3, scope = ?4, wrapped_cak = ?5
+         WHERE vault_id = ?1 AND user_id = ?2",
+        params![
+            vault_id,
+            user_id,
+            role_text(role),
+            scope_text(scope)?,
+            keys.wrapped_cak
+        ],
+    )?;
+    if changed == 0 {
+        return Ok(false);
+    }
+    conn.execute(
+        "DELETE FROM grant_cks WHERE vault_id = ?1 AND user_id = ?2",
+        params![vault_id, user_id],
+    )?;
+    put_cks(conn, vault_id, user_id, &keys.wrapped_cks)?;
+    Ok(true)
+}
+
+/// Deletes a member's grant and credential keys. Returns false if they had
+/// none.
+pub fn delete_grant(conn: &Connection, vault_id: Uuid, user_id: Uuid) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "DELETE FROM grants WHERE vault_id = ?1 AND user_id = ?2",
+        params![vault_id, user_id],
+    )? == 1)
+}
+
+/// Replaces the vault's grants with `grants` (a committed rotation): every
+/// other grant is deleted, including those of administrator-removed
+/// members; a member who keeps one keeps their personal key and
+/// `created_at`, and gets all of the new keys.
+pub fn replace_grants(
+    conn: &Connection,
+    vault_id: Uuid,
+    grants: &[NewGrant],
+    now: i64,
+) -> Result<(), StoreError> {
+    // The credential keys are rewritten in full; a deleted grant's go with it.
+    conn.execute("DELETE FROM grant_cks WHERE vault_id = ?1", [vault_id])?;
+    let existing: Vec<Uuid> = {
+        let mut stmt = conn.prepare("SELECT user_id FROM grants WHERE vault_id = ?1")?;
+        let rows = stmt.query_map([vault_id], |row| row.get(0))?;
+        rows.collect::<Result<_, _>>()?
+    };
+    for user_id in existing {
+        if !grants.iter().any(|g| g.user_id == user_id) {
+            delete_grant(conn, vault_id, user_id)?;
+        }
+    }
+    for grant in grants {
+        conn.execute(
+            "INSERT INTO grants (vault_id, user_id, role, scope, wrapped_vk, created_at,
+                                 key_id, cak_key_id, wrapped_cak)
+             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
+             ON CONFLICT (vault_id, user_id) DO UPDATE SET
+               role = excluded.role, scope = excluded.scope,
+               wrapped_vk = excluded.wrapped_vk, key_id = excluded.key_id,
+               cak_key_id = excluded.cak_key_id, wrapped_cak = excluded.wrapped_cak",
+            params![
+                vault_id,
+                grant.user_id,
+                role_text(grant.role),
+                scope_text(&grant.scope)?,
+                grant.wrapped_vk,
+                now,
+                grant.key_id,
+                grant.cak_key_id,
+                grant.keys.wrapped_cak,
+            ],
+        )?;
+        put_cks(conn, vault_id, grant.user_id, &grant.keys.wrapped_cks)?;
+    }
+    Ok(())
+}
+
+/// Every grant of the vault with the member's username, oldest grant first,
+/// administrator-removed members included.
+pub fn list_members(conn: &Connection, vault_id: Uuid) -> Result<Vec<MemberRow>, StoreError> {
+    let mut stmt = conn.prepare(
+        "SELECT g.user_id, u.username, g.role, g.scope, g.admin_removed_at IS NOT NULL,
+                g.created_at
+         FROM grants g JOIN users u ON u.id = g.user_id
+         WHERE g.vault_id = ?1
+         ORDER BY g.created_at, u.username COLLATE NOCASE",
+    )?;
+    let rows = stmt.query_map([vault_id], |row| {
+        let role: String = row.get(2)?;
+        let scope: String = row.get(3)?;
+        Ok(MemberRow {
+            user_id: row.get(0)?,
+            username: row.get(1)?,
+            role: role_from_text(&role).ok_or_else(|| corrupt(2, "grant role"))?,
+            scope: serde_json::from_str(&scope).map_err(|_| corrupt(3, "grant scope"))?,
+            admin_removed: row.get(4)?,
+            added_at: row.get(5)?,
+        })
+    })?;
+    Ok(rows.collect::<Result<_, _>>()?)
+}
+
+/// Marks a member as removed by an administrator: they lose access and their
+/// sealed keys at once, while the grant row waits for the rotation. Returns
+/// false if they have no grant or were already marked.
+pub fn mark_admin_removed(
+    conn: &Connection,
+    vault_id: Uuid,
+    user_id: Uuid,
+    now: i64,
+) -> Result<bool, StoreError> {
+    let changed = conn.execute(
+        "UPDATE grants SET admin_removed_at = ?3, wrapped_cak = NULL
+         WHERE vault_id = ?1 AND user_id = ?2 AND admin_removed_at IS NULL",
+        params![vault_id, user_id, now],
+    )?;
+    if changed == 1 {
+        conn.execute(
+            "DELETE FROM grant_cks WHERE vault_id = ?1 AND user_id = ?2",
+            params![vault_id, user_id],
+        )?;
+    }
+    Ok(changed == 1)
+}
+
+/// Users an administrator removed whose grants still await a rotation.
+pub fn admin_removed_members(conn: &Connection, vault_id: Uuid) -> Result<Vec<Uuid>, StoreError> {
+    let mut stmt = conn.prepare(
+        "SELECT user_id FROM grants WHERE vault_id = ?1 AND admin_removed_at IS NOT NULL
+         ORDER BY user_id",
+    )?;
+    let rows = stmt.query_map([vault_id], |row| row.get(0))?;
+    Ok(rows.collect::<Result<_, _>>()?)
+}
+
+/// Stores the member's Personal Key only if none is set. Returns false when
+/// one is already set (or the member has no usable grant).
+pub fn set_personal_key(
+    conn: &Connection,
+    vault_id: Uuid,
+    user_id: Uuid,
+    wrapped_pk: &[u8],
+) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "UPDATE grants SET wrapped_pk = ?3
+         WHERE vault_id = ?1 AND user_id = ?2 AND wrapped_pk IS NULL
+           AND admin_removed_at IS NULL",
+        params![vault_id, user_id, wrapped_pk],
+    )? == 1)
+}
+
+/// Deletes the user's overlay records in the vault outright (no tombstone:
+/// nobody else can read them). Returns how many.
+pub fn delete_overlays(
+    conn: &Connection,
+    vault_id: Uuid,
+    user_id: Uuid,
+) -> Result<u64, StoreError> {
+    let removed = conn.execute(
+        "DELETE FROM records WHERE vault_id = ?1 AND owner_id = ?2 AND rtype = 'overlay'",
+        params![vault_id, user_id],
+    )?;
+    Ok(removed as u64)
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::store::fixtures::user_with_keys;
+    use crate::store::{apply_push, changes, create_vault, grant_for, test_conn, vault_members};
+    use halo_server_api::RecordIn;
+
+    fn setup() -> (Connection, Uuid, Uuid, Uuid) {
+        let conn = test_conn();
+        let ada = user_with_keys(&conn, "ada");
+        let bob = user_with_keys(&conn, "bob");
+        let vault = Uuid::new_v4();
+        create_vault(&conn, vault, ada, &[1], 1).unwrap();
+        (conn, vault, ada, bob)
+    }
+
+    fn grant(user_id: Uuid, role: Role, scope: Scope, keys: GrantKeys) -> NewGrant {
+        NewGrant {
+            user_id,
+            role,
+            scope,
+            key_id: 1,
+            cak_key_id: 2,
+            wrapped_vk: vec![user_id.as_bytes()[15]],
+            keys,
+        }
+    }
+
+    const C1: Uuid = Uuid::from_u128(1);
+    const C2: Uuid = Uuid::from_u128(2);
+
+    fn selected_keys() -> GrantKeys {
+        GrantKeys {
+            wrapped_cak: None,
+            wrapped_cks: vec![(C1, vec![10]), (C2, vec![20])],
+        }
+    }
+
+    #[test]
+    fn grants_are_inserted_updated_and_deleted_with_their_keys() {
+        let (conn, vault, ada, bob) = setup();
+        let g = grant(
+            bob,
+            Role::Editor,
+            Scope::Selected(vec![C1, C2]),
+            selected_keys(),
+        );
+        insert_grant(&conn, vault, &g, 5).unwrap();
+        assert!(insert_grant(&conn, vault, &g, 5).is_err());
+        let stored = grant_for(&conn, vault, bob).unwrap().unwrap();
+        assert_eq!(
+            (stored.role, stored.scope.clone(), stored.created_at),
+            (Role::Editor, Scope::Selected(vec![C1, C2]), 5)
+        );
+        assert_eq!(stored.wrapped_cks, vec![(C1, vec![10]), (C2, vec![20])]);
+        assert_eq!(vault_members(&conn, vault).unwrap().len(), 2);
+
+        // Narrowing replaces the keys wholesale; the vault key stays.
+        let narrowed = GrantKeys {
+            wrapped_cak: None,
+            wrapped_cks: vec![(C1, vec![10])],
+        };
+        assert!(update_grant(
+            &conn,
+            vault,
+            bob,
+            Role::Viewer,
+            &Scope::Selected(vec![C1]),
+            &narrowed
+        )
+        .unwrap());
+        let stored = grant_for(&conn, vault, bob).unwrap().unwrap();
+        assert_eq!(
+            (stored.role, stored.wrapped_vk.clone()),
+            (Role::Viewer, g.wrapped_vk.clone())
+        );
+        assert_eq!(stored.wrapped_cks, vec![(C1, vec![10])]);
+        // Widening to All with a wrapped_cak.
+        let all = GrantKeys {
+            wrapped_cak: Some(vec![99]),
+            wrapped_cks: vec![],
+        };
+        assert!(update_grant(&conn, vault, bob, Role::Editor, &Scope::All, &all).unwrap());
+        let stored = grant_for(&conn, vault, bob).unwrap().unwrap();
+        assert_eq!(
+            (stored.scope.clone(), stored.wrapped_cak.clone()),
+            (Scope::All, Some(vec![99]))
+        );
+        assert!(stored.wrapped_cks.is_empty());
+        assert!(!update_grant(
+            &conn,
+            vault,
+            Uuid::new_v4(),
+            Role::Viewer,
+            &Scope::None,
+            &GrantKeys::default()
+        )
+        .unwrap());
+
+        assert!(delete_grant(&conn, vault, bob).unwrap());
+        assert!(!delete_grant(&conn, vault, bob).unwrap());
+        assert!(grant_for(&conn, vault, bob).unwrap().is_none());
+        let keys_left: i64 = conn
+            .query_row("SELECT COUNT(*) FROM grant_cks", [], |row| row.get(0))
+            .unwrap();
+        assert_eq!(keys_left, 0);
+        assert!(grant_for(&conn, vault, ada).unwrap().is_some());
+    }
+
+    #[test]
+    fn members_list_with_usernames_and_removal_marks() {
+        let (conn, vault, ada, bob) = setup();
+        insert_grant(
+            &conn,
+            vault,
+            &grant(bob, Role::Viewer, Scope::None, GrantKeys::default()),
+            5,
+        )
+        .unwrap();
+        let members = list_members(&conn, vault).unwrap();
+        let view: Vec<_> = members
+            .iter()
+            .map(|m| (m.username.as_str(), m.role, m.admin_removed, m.added_at))
+            .collect();
+        assert_eq!(
+            view,
+            [
+                ("ada", Role::Manager, false, 1),
+                ("bob", Role::Viewer, false, 5)
+            ]
+        );
+        assert_eq!(members[1].scope, Scope::None);
+
+        assert!(mark_admin_removed(&conn, vault, bob, 9).unwrap());
+        assert!(!mark_admin_removed(&conn, vault, bob, 10).unwrap());
+        assert!(list_members(&conn, vault).unwrap()[1].admin_removed);
+        assert_eq!(admin_removed_members(&conn, vault).unwrap(), vec![bob]);
+        // No access, no poke, no personal key; but the row remains.
+        assert!(grant_for(&conn, vault, bob).unwrap().is_none());
+        assert_eq!(vault_members(&conn, vault).unwrap(), vec![ada]);
+        assert!(!set_personal_key(&conn, vault, bob, &[1]).unwrap());
+        assert!(crate::store::vaults_for_user(&conn, bob)
+            .unwrap()
+            .is_empty());
+        assert!(list_members(&conn, Uuid::new_v4()).unwrap().is_empty());
+    }
+
+    #[test]
+    fn marking_a_removal_drops_the_members_keys() {
+        let (conn, vault, _, bob) = setup();
+        insert_grant(
+            &conn,
+            vault,
+            &grant(
+                bob,
+                Role::Editor,
+                Scope::Selected(vec![C1, C2]),
+                GrantKeys {
+                    wrapped_cak: Some(vec![5]),
+                    wrapped_cks: selected_keys().wrapped_cks,
+                },
+            ),
+            5,
+        )
+        .unwrap();
+        mark_admin_removed(&conn, vault, bob, 6).unwrap();
+        let (cak, cks): (Option<Vec<u8>>, i64) = conn
+            .query_row(
+                "SELECT wrapped_cak, (SELECT COUNT(*) FROM grant_cks) FROM grants WHERE user_id = ?1",
+                [bob],
+                |row| Ok((row.get(0)?, row.get(1)?)),
+            )
+            .unwrap();
+        assert_eq!((cak, cks), (None, 0));
+    }
+
+    #[test]
+    fn the_personal_key_is_set_once() {
+        let (conn, vault, ada, bob) = setup();
+        assert!(set_personal_key(&conn, vault, ada, &[1, 2]).unwrap());
+        assert!(!set_personal_key(&conn, vault, ada, &[3]).unwrap());
+        assert_eq!(
+            grant_for(&conn, vault, ada).unwrap().unwrap().wrapped_pk,
+            Some(vec![1, 2])
+        );
+        // Not a member.
+        assert!(!set_personal_key(&conn, vault, bob, &[1]).unwrap());
+    }
+
+    #[test]
+    fn replacing_grants_swaps_keys_drops_the_rest_and_keeps_personal_keys() {
+        let (conn, vault, ada, bob) = setup();
+        let cy = user_with_keys(&conn, "cy");
+        let dee = user_with_keys(&conn, "dee");
+        insert_grant(
+            &conn,
+            vault,
+            &grant(
+                bob,
+                Role::Editor,
+                Scope::Selected(vec![C1, C2]),
+                selected_keys(),
+            ),
+            5,
+        )
+        .unwrap();
+        insert_grant(
+            &conn,
+            vault,
+            &grant(cy, Role::Viewer, Scope::All, GrantKeys::default()),
+            6,
+        )
+        .unwrap();
+        set_personal_key(&conn, vault, ada, &[7]).unwrap();
+        set_personal_key(&conn, vault, bob, &[8]).unwrap();
+        mark_admin_removed(&conn, vault, cy, 7).unwrap();
+
+        let new_keys = GrantKeys {
+            wrapped_cak: None,
+            wrapped_cks: vec![(C2, vec![21])],
+        };
+        let replacement = [
+            NewGrant {
+                key_id: 2,
+                cak_key_id: 3,
+                wrapped_vk: vec![100],
+                keys: GrantKeys {
+                    wrapped_cak: Some(vec![101]),
+                    wrapped_cks: vec![],
+                },
+                ..grant(ada, Role::Manager, Scope::All, GrantKeys::default())
+            },
+            NewGrant {
+                key_id: 2,
+                cak_key_id: 3,
+                wrapped_vk: vec![102],
+                keys: new_keys,
+                ..grant(
+                    bob,
+                    Role::Editor,
+                    Scope::Selected(vec![C2]),
+                    GrantKeys::default(),
+                )
+            },
+            NewGrant {
+                key_id: 2,
+                cak_key_id: 3,
+                keys: GrantKeys::default(),
+                ..grant(dee, Role::Viewer, Scope::None, GrantKeys::default())
+            },
+        ];
+        replace_grants(&conn, vault, &replacement, 50).unwrap();
+
+        let a = grant_for(&conn, vault, ada).unwrap().unwrap();
+        assert_eq!(
+            (a.key_id, a.cak_key_id, a.wrapped_vk.clone()),
+            (2, 3, vec![100])
+        );
+        assert_eq!(
+            (a.wrapped_cak.clone(), a.wrapped_pk.clone(), a.created_at),
+            (Some(vec![101]), Some(vec![7]), 1)
+        );
+        let b = grant_for(&conn, vault, bob).unwrap().unwrap();
+        assert_eq!(b.scope, Scope::Selected(vec![C2]));
+        assert_eq!(b.wrapped_cks, vec![(C2, vec![21])]);
+        assert_eq!((b.wrapped_pk.clone(), b.created_at), (Some(vec![8]), 5));
+        let d = grant_for(&conn, vault, dee).unwrap().unwrap();
+        assert_eq!((d.created_at, d.wrapped_pk.clone()), (50, None));
+        // The removed member's row is gone.
+        assert!(admin_removed_members(&conn, vault).unwrap().is_empty());
+        assert_eq!(list_members(&conn, vault).unwrap().len(), 3);
+        let cks: i64 = conn
+            .query_row("SELECT COUNT(*) FROM grant_cks", [], |r| r.get(0))
+            .unwrap();
+        assert_eq!(cks, 1);
+        // Replacing with nothing leaves no grants.
+        replace_grants(&conn, vault, &[], 60).unwrap();
+        assert!(list_members(&conn, vault).unwrap().is_empty());
+    }
+
+    #[test]
+    fn overlays_of_one_user_are_deleted_without_a_trace() {
+        let (conn, vault, ada, bob) = setup();
+        let mk = |id: &str, rtype: &str| RecordIn {
+            rtype: rtype.into(),
+            ..rec(id)
+        };
+        apply_push(
+            &conn,
+            vault,
+            &[
+                mk("o1", "overlay"),
+                mk("o2", "overlay"),
+                mk("o3", "overlay"),
+                mk("h", "host"),
+            ],
+            0,
+        )
+        .unwrap();
+        for (id, owner) in [("o1", ada), ("o2", ada), ("o3", bob)] {
+            conn.execute(
+                "UPDATE records SET owner_id = ?3 WHERE vault_id = ?1 AND id = ?2",
+                params![vault, id, owner],
+            )
+            .unwrap();
+        }
+        assert_eq!(delete_overlays(&conn, vault, ada).unwrap(), 2);
+        assert_eq!(delete_overlays(&conn, vault, ada).unwrap(), 0);
+        let ids: Vec<String> = changes(&conn, vault, 0, 10)
+            .unwrap()
+            .records
+            .into_iter()
+            .map(|r| r.id)
+            .collect();
+        assert_eq!(ids, ["o3", "h"]);
+    }
+
+    fn rec(id: &str) -> RecordIn {
+        RecordIn {
+            id: id.into(),
+            rtype: "host".into(),
+            schema: 1,
+            base_seq: 0,
+            envelope: halo_server_api::Blob(vec![1]),
+            deleted: false,
+            key_id: 1,
+        }
+    }
+}
diff --git a/crates/server/src/store/mod.rs b/crates/server/src/store/mod.rs
index 9ee3535491be851690c2737225452320a817cf6f..dc86f1155d354421625326d6eb7dfb619014740b 100644
--- a/crates/server/src/store/mod.rs
+++ b/crates/server/src/store/mod.rs
@@ -8,7 +8,10 @@ mod admin_sessions;
 mod devices;
 mod invites;
 mod keys;
+mod log;
+mod members;
 mod records;
+mod rotations;
 mod settings;
 mod setup;
 mod throttle;
@@ -28,7 +31,18 @@ pub use devices::{
 };
 pub use invites::{create_invite, delete_invites_for, find_invite, mark_invite_used, Invite};
 pub use keys::{get_key_pair, insert_key_pair, update_passphrase_wrap, StoredKeyPair};
+pub use log::{append_log, load_log, load_log_after, log_head, StoredHead};
+pub use members::{
+    admin_removed_members, delete_grant, delete_overlays, insert_grant, list_members,
+    mark_admin_removed, replace_grants, set_personal_key, update_grant, GrantKeys, MemberRow,
+    NewGrant,
+};
 pub use records::{apply_push, changes, vault_head, PushOutcome};
+pub use rotations::{
+    abandon_rotation, abandon_stale_rotation, commit_staged_rotation, create_rotation,
+    find_rotation, open_rotation, stage_records, staged_count, touch_rotation, Rotation,
+    StagedCommit, ROTATION_IDLE_SECS,
+};
 pub use settings::{
     get_settings, new_store_epoch, set_settings, store_epoch, ServerSettings,
     ACCESS_TTL_RANGE_SECS, DEFAULT_ACCESS_TTL_SECS, DEFAULT_IDLE_LIMIT_DAYS,
@@ -40,11 +54,13 @@ pub use setup::{
 pub use throttle::{clear_throttle, get_throttle, put_throttle};
 pub use users::{
     accept_totp_step, count_admins, create_user, delete_user, find_user_by_name, get_user,
-    list_users, set_admin, set_credentials, set_disabled, set_password_hash, user_secrets,
-    user_secrets_by_name, validate_username, User, UserSecrets,
+    list_users, search_users, set_admin, set_credentials, set_disabled, set_password_hash,
+    user_secrets, user_secrets_by_name, validate_username, User, UserSecrets, UserWithKeys,
+    MAX_USER_SEARCH,
 };
 pub use vaults::{
-    create_vault, delete_vault, get_vault, grant_for, vault_members, vault_stats, vaults_for_user,
+    clear_rotation_due, create_vault, create_vault_with_genesis, delete_vault, get_vault,
+    grant_for, set_rotation_due, set_vault_key_id, vault_members, vault_stats, vaults_for_user,
     vaults_owned_by, CreateVault, GrantRow, Vault, VaultStats,
 };
 
@@ -55,3 +71,71 @@ pub(crate) fn test_conn() -> rusqlite::Connection {
     crate::db::migrate(&mut conn).unwrap();
     conn
 }
+
+/// Entries and users for store tests. Signatures are not checked here (the
+/// store never verifies them), so entries carry a dummy one.
+#[cfg(test)]
+pub(crate) mod fixtures {
+    use halo_vault_log::{
+        genesis_entry, EntryBody, LogEntry, PublicKeys, Role, Scope, UnsignedEntry,
+    };
+    use rusqlite::Connection;
+    use uuid::Uuid;
+
+    pub fn keys(n: u8) -> PublicKeys {
+        PublicKeys {
+            x25519: [n; 32],
+            ed25519: [n.wrapping_add(1); 32],
+        }
+    }
+
+    /// A genesis for key generation 1 and credentials-all generation 2.
+    pub fn genesis(vault_id: Uuid, creator: Uuid) -> LogEntry {
+        genesis_entry(vault_id, 0, creator, keys(1), 1, [1; 32], 2, [2; 32])
+            .into_signed([0; 64])
+            .unwrap()
+    }
+
+    /// The entry after `prev`.
+    pub fn follow(prev: &LogEntry, signer: Uuid, body: EntryBody) -> LogEntry {
+        UnsignedEntry {
+            vault_id: prev.vault_id(),
+            seq: prev.seq() + 1,
+            prev_hash: prev.hash(),
+            time: 0,
+            signer,
+            body,
+        }
+        .into_signed([0; 64])
+        .unwrap()
+    }
+
+    /// An `add` of `user` as Editor with scope All.
+    pub fn add(prev: &LogEntry, signer: Uuid, user: Uuid) -> LogEntry {
+        follow(
+            prev,
+            signer,
+            EntryBody::Add {
+                user,
+                keys: keys(9),
+                role: Role::Editor,
+                scope: Scope::All,
+                ck_commits: Vec::new(),
+            },
+        )
+    }
+
+    /// A user with a key pair.
+    pub fn user_with_keys(conn: &Connection, name: &str) -> Uuid {
+        let user = super::create_user(conn, name, false, 0).unwrap();
+        let pair = super::StoredKeyPair {
+            public_x25519: vec![7; 32],
+            public_ed25519: vec![8; 32],
+            wrapped_by_passphrase: vec![1],
+            wrapped_by_recovery: vec![2],
+            updated_at: 0,
+        };
+        assert!(super::insert_key_pair(conn, user.id, &pair, 0).unwrap());
+        user.id
+    }
+}
diff --git a/crates/server/src/store/records.rs b/crates/server/src/store/records.rs
index b18f246a2cf89b8bd7f7761d8623e15ffb86be49..bd5e2b8cf2da2a0e5e3d9d273c4c1319e6d5cbbf 100644
--- a/crates/server/src/store/records.rs
+++ b/crates/server/src/store/records.rs
@@ -30,11 +30,11 @@ fn record_from_row(row: &Row<'_>) -> rusqlite::Result<RecordOut> {
         seq: seq_out(row.get(3)?),
         envelope: Blob(row.get(4)?),
         deleted: row.get(5)?,
-        key_id: 1,
+        key_id: row.get(6)?,
     })
 }
 
-const RECORD_COLUMNS: &str = "id, rtype, schema, seq, envelope, deleted";
+const RECORD_COLUMNS: &str = "id, rtype, schema, seq, envelope, deleted, key_id";
 
 /// The vault's latest `seq`: the highest ever assigned, 0 if none.
 pub fn vault_head(conn: &Connection, vault_id: Uuid) -> Result<u64, StoreError> {
@@ -138,12 +138,13 @@ pub fn apply_push(
         let seq = next;
         next += 1;
         conn.execute(
-            "INSERT INTO records (vault_id, id, rtype, schema, seq, envelope, deleted, updated_at)
-             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
+            "INSERT INTO records
+             (vault_id, id, rtype, schema, seq, envelope, deleted, updated_at, key_id)
+             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
              ON CONFLICT (vault_id, id) DO UPDATE SET
                rtype = excluded.rtype, schema = excluded.schema, seq = excluded.seq,
                envelope = excluded.envelope, deleted = excluded.deleted,
-               updated_at = excluded.updated_at",
+               updated_at = excluded.updated_at, key_id = excluded.key_id",
             params![
                 vault_id,
                 record.id,
@@ -152,7 +153,8 @@ pub fn apply_push(
                 seq,
                 record.envelope.as_bytes(),
                 record.deleted,
-                now
+                now,
+                record.key_id
             ],
         )?;
         results.push(PushResult::Ok {
@@ -335,4 +337,38 @@ mod tests {
         assert_eq!((page.head, page.next_cursor), (3, 3));
         assert_eq!(vault_head(&conn, Uuid::new_v4()).unwrap(), 0);
     }
+
+    #[test]
+    fn records_keep_their_key_id() {
+        let (conn, vault) = setup();
+        let at = |id: &str, key_id: u32| RecordIn {
+            key_id,
+            ..rec(id, 0, 1)
+        };
+        apply_push(&conn, vault, &[at("a", 1), at("b", 0), at("c", 3)], 0).unwrap();
+        let page = changes(&conn, vault, 0, 10).unwrap();
+        let ids: Vec<(&str, u32)> = page
+            .records
+            .iter()
+            .map(|r| (r.id.as_str(), r.key_id))
+            .collect();
+        assert_eq!(ids, [("a", 1), ("b", 0), ("c", 3)]);
+        // An update takes the new key id; a conflict reports the stored one.
+        let out = apply_push(
+            &conn,
+            vault,
+            &[RecordIn {
+                key_id: 5,
+                ..rec("a", 1, 2)
+            }],
+            1,
+        )
+        .unwrap();
+        assert!(matches!(out.results[0], PushResult::Ok { .. }));
+        let out = apply_push(&conn, vault, &[rec("a", 1, 3)], 2).unwrap();
+        match &out.results[0] {
+            PushResult::Conflict { server, .. } => assert_eq!(server.key_id, 5),
+            other => panic!("{other:?}"),
+        }
+    }
 }
diff --git a/crates/server/src/store/rotations.rs b/crates/server/src/store/rotations.rs
new file mode 100644
index 0000000000000000000000000000000000000000..935f4ab68830392f4189ee6b231f97b433f15ebe
--- /dev/null
+++ b/crates/server/src/store/rotations.rs
@@ -0,0 +1,562 @@
+//! Staged key rotations (spec §5.3): a Manager re-encrypts the vault's
+//! records under a new key and stages them here; the commit swaps them in.
+
+use halo_server_api::{StagedRecord, RTYPE_OVERLAY};
+use rusqlite::{params, Connection, OptionalExtension};
+use uuid::Uuid;
+
+use crate::StoreError;
+
+/// A rotation with no request for this long is abandoned.
+pub const ROTATION_IDLE_SECS: i64 = 60 * 60;
+
+/// An open rotation. A vault has at most one.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct Rotation {
+    pub id: Uuid,
+    pub vault_id: Uuid,
+    pub by_user: Uuid,
+    pub new_key_id: u32,
+    /// The membership log head `seq` the rotation was started against.
+    pub base_seq: u64,
+    pub started_at: i64,
+    /// The last request on the rotation.
+    pub touched_at: i64,
+}
+
+/// What [`commit_staged_rotation`] did.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub enum StagedCommit {
+    /// The staged records replaced the live ones.
+    Committed {
+        /// How many records were replaced.
+        records: u64,
+        /// The highest `seq` assigned, `None` if the vault had no records.
+        last_seq: Option<u64>,
+    },
+    /// Nothing changed: these live records have no staged copy of their
+    /// current version, or were staged but have since changed or been
+    /// deleted (ascending).
+    ChangedSinceStage(Vec<String>),
+}
+
+fn seq_in(seq: u64) -> i64 {
+    i64::try_from(seq).unwrap_or(i64::MAX)
+}
+
+fn rotation_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Rotation> {
+    Ok(Rotation {
+        id: row.get(0)?,
+        vault_id: row.get(1)?,
+        by_user: row.get(2)?,
+        new_key_id: row.get(3)?,
+        base_seq: u64::try_from(row.get::<_, i64>(4)?).unwrap_or(0),
+        started_at: row.get(5)?,
+        touched_at: row.get(6)?,
+    })
+}
+
+const ROTATION_COLUMNS: &str =
+    "id, vault_id, by_user, new_key_id, base_seq, started_at, touched_at";
+
+/// Opens a rotation. Returns false (and changes nothing) if the vault
+/// already has one; call [`abandon_stale_rotation`] first.
+pub fn create_rotation(
+    conn: &Connection,
+    vault_id: Uuid,
+    id: Uuid,
+    by_user: Uuid,
+    new_key_id: u32,
+    base_seq: u64,
+    now: i64,
+) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "INSERT OR IGNORE INTO rotations
+         (id, vault_id, by_user, new_key_id, base_seq, started_at, touched_at)
+         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
+        params![id, vault_id, by_user, new_key_id, seq_in(base_seq), now],
+    )? == 1)
+}
+
+/// The vault's open rotation, if any.
+pub fn open_rotation(conn: &Connection, vault_id: Uuid) -> Result<Option<Rotation>, StoreError> {
+    Ok(conn
+        .query_row(
+            &format!("SELECT {ROTATION_COLUMNS} FROM rotations WHERE vault_id = ?1"),
+            [vault_id],
+            rotation_from_row,
+        )
+        .optional()?)
+}
+
+/// The vault's rotation with this id, if it is the open one.
+pub fn find_rotation(
+    conn: &Connection,
+    vault_id: Uuid,
+    rotation_id: Uuid,
+) -> Result<Option<Rotation>, StoreError> {
+    Ok(conn
+        .query_row(
+            &format!("SELECT {ROTATION_COLUMNS} FROM rotations WHERE vault_id = ?1 AND id = ?2"),
+            params![vault_id, rotation_id],
+            rotation_from_row,
+        )
+        .optional()?)
+}
+
+/// Records a request on the rotation, keeping it open another
+/// [`ROTATION_IDLE_SECS`].
+pub fn touch_rotation(conn: &Connection, rotation_id: Uuid, now: i64) -> Result<(), StoreError> {
+    conn.execute(
+        "UPDATE rotations SET touched_at = ?2 WHERE id = ?1",
+        params![rotation_id, now],
+    )?;
+    Ok(())
+}
+
+/// Abandons the vault's rotation if it has been idle for
+/// [`ROTATION_IDLE_SECS`], staged records and all. Returns whether it did.
+pub fn abandon_stale_rotation(
+    conn: &Connection,
+    vault_id: Uuid,
+    now: i64,
+) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "DELETE FROM rotations WHERE vault_id = ?1 AND touched_at <= ?2",
+        params![vault_id, now.saturating_sub(ROTATION_IDLE_SECS)],
+    )? == 1)
+}
+
+/// Abandons the rotation and its staged records. Returns false if the vault
+/// has no such rotation.
+pub fn abandon_rotation(
+    conn: &Connection,
+    vault_id: Uuid,
+    rotation_id: Uuid,
+) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "DELETE FROM rotations WHERE vault_id = ?1 AND id = ?2",
+        params![vault_id, rotation_id],
+    )? == 1)
+}
+
+/// Stages re-encrypted records, replacing any earlier copy of the same id.
+/// A record with `deleted` set removes that id from staging instead.
+pub fn stage_records(
+    conn: &Connection,
+    rotation_id: Uuid,
+    records: &[StagedRecord],
+) -> Result<(), StoreError> {
+    let mut put = conn.prepare_cached(
+        "INSERT INTO staged_records
+         (rotation_id, id, rtype, schema, envelope, staged_from_seq)
+         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
+         ON CONFLICT (rotation_id, id) DO UPDATE SET
+           rtype = excluded.rtype, schema = excluded.schema,
+           envelope = excluded.envelope, staged_from_seq = excluded.staged_from_seq",
+    )?;
+    let mut unstage =
+        conn.prepare_cached("DELETE FROM staged_records WHERE rotation_id = ?1 AND id = ?2")?;
+    for record in records {
+        if record.deleted {
+            unstage.execute(params![rotation_id, record.id])?;
+        } else {
+            put.execute(params![
+                rotation_id,
+                record.id,
+                record.rtype,
+                record.schema,
+                record.envelope.as_bytes(),
+                seq_in(record.from_seq),
+            ])?;
+        }
+    }
+    Ok(())
+}
+
+/// How many records the rotation has staged.
+pub fn staged_count(conn: &Connection, rotation_id: Uuid) -> Result<u64, StoreError> {
+    let count: i64 = conn.query_row(
+        "SELECT COUNT(*) FROM staged_records WHERE rotation_id = ?1",
+        [rotation_id],
+        |row| row.get(0),
+    )?;
+    Ok(u64::try_from(count).unwrap_or(0))
+}
+
+/// The ids that stop a commit: live (not deleted, not overlay) records
+/// without a staged copy made from their current `seq`, and staged ids
+/// whose live record is gone, deleted or an overlay. Ascending.
+fn uncovered_ids(
+    conn: &Connection,
+    vault_id: Uuid,
+    rotation_id: Uuid,
+) -> Result<Vec<String>, StoreError> {
+    let mut stmt = conn.prepare(
+        "SELECT r.id FROM records r
+           LEFT JOIN staged_records s ON s.rotation_id = ?2 AND s.id = r.id
+           WHERE r.vault_id = ?1 AND r.deleted = 0 AND r.rtype <> ?3
+             AND (s.id IS NULL OR s.staged_from_seq <> r.seq)
+         UNION
+         SELECT s.id FROM staged_records s
+           LEFT JOIN records r ON r.vault_id = ?1 AND r.id = s.id
+           WHERE s.rotation_id = ?2
+             AND (r.id IS NULL OR r.deleted = 1 OR r.rtype = ?3)
+         ORDER BY 1",
+    )?;
+    let rows = stmt.query_map(params![vault_id, rotation_id, RTYPE_OVERLAY], |row| {
+        row.get(0)
+    })?;
+    Ok(rows.collect::<Result<_, _>>()?)
+}
+
+/// Commits the rotation's staged records, or reports why it can't.
+///
+/// If every live record has a staged copy made from its current `seq` (and
+/// nothing stale is staged), each staged record replaces its live one with a
+/// new `seq` (in id order, from the vault's counter) and the rotation's
+/// `key_id`; `vaults.key_id` becomes `new_key_id`; and the rotation and its
+/// staging are removed. Overlays and tombstones are left as they are.
+/// Otherwise nothing changes. The caller handles the log, the grants and
+/// `rotation_due`, in the same transaction, and rolls back on any error.
+pub fn commit_staged_rotation(
+    conn: &Connection,
+    rotation: &Rotation,
+    now: i64,
+) -> Result<StagedCommit, StoreError> {
+    let (vault_id, rotation_id) = (rotation.vault_id, rotation.id);
+    let uncovered = uncovered_ids(conn, vault_id, rotation_id)?;
+    if !uncovered.is_empty() {
+        return Ok(StagedCommit::ChangedSinceStage(uncovered));
+    }
+    let mut next: i64 = conn.query_row(
+        "SELECT next_seq FROM vault_seq WHERE vault_id = ?1",
+        [vault_id],
+        |row| row.get(0),
+    )?;
+    let first = next;
+    {
+        let mut staged = conn.prepare(
+            "SELECT id, rtype, schema, envelope FROM staged_records
+             WHERE rotation_id = ?1 ORDER BY id",
+        )?;
+        let mut rows = staged.query([rotation_id])?;
+        let mut write = conn.prepare_cached(
+            "UPDATE records SET rtype = ?3, schema = ?4, envelope = ?5, seq = ?6,
+                    key_id = ?7, updated_at = ?8
+             WHERE vault_id = ?1 AND id = ?2",
+        )?;
+        while let Some(row) = rows.next()? {
+            write.execute(params![
+                vault_id,
+                row.get::<_, String>(0)?,
+                row.get::<_, String>(1)?,
+                row.get::<_, u32>(2)?,
+                row.get::<_, Vec<u8>>(3)?,
+                next,
+                rotation.new_key_id,
+                now
+            ])?;
+            next += 1;
+        }
+    }
+    conn.execute(
+        "UPDATE vault_seq SET next_seq = ?2 WHERE vault_id = ?1",
+        params![vault_id, next],
+    )?;
+    super::set_vault_key_id(conn, vault_id, rotation.new_key_id)?;
+    conn.execute("DELETE FROM rotations WHERE id = ?1", [rotation_id])?;
+    let records = u64::try_from(next - first).unwrap_or(0);
+    Ok(StagedCommit::Committed {
+        records,
+        last_seq: (records > 0).then(|| u64::try_from(next - 1).unwrap_or(0)),
+    })
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::store::{
+        apply_push, changes, create_user, create_vault, get_vault, test_conn, vault_head,
+    };
+    use halo_server_api::{Blob, RecordIn};
+
+    fn setup() -> (Connection, Uuid, Uuid) {
+        let conn = test_conn();
+        let ada = create_user(&conn, "ada", false, 0).unwrap();
+        let vault = Uuid::new_v4();
+        create_vault(&conn, vault, ada.id, &[1], 0).unwrap();
+        (conn, vault, ada.id)
+    }
+
+    fn rec(id: &str, rtype: &str, base_seq: u64, body: u8) -> RecordIn {
+        RecordIn {
+            id: id.into(),
+            rtype: rtype.into(),
+            schema: 1,
+            base_seq,
+            envelope: Blob(vec![body; 3]),
+            deleted: false,
+            key_id: 1,
+        }
+    }
+
+    fn staged(id: &str, from_seq: u64, body: u8) -> StagedRecord {
+        StagedRecord {
+            id: id.into(),
+            rtype: "host".into(),
+            schema: 2,
+            from_seq,
+            envelope: Blob(vec![body; 3]),
+            deleted: false,
+        }
+    }
+
+    fn open(conn: &Connection, vault: Uuid, by: Uuid, now: i64) -> Rotation {
+        let id = Uuid::new_v4();
+        assert!(create_rotation(conn, vault, id, by, 2, 0, now).unwrap());
+        find_rotation(conn, vault, id).unwrap().unwrap()
+    }
+
+    #[test]
+    fn a_vault_has_one_rotation_found_touched_and_abandoned() {
+        let (conn, vault, ada) = setup();
+        assert!(open_rotation(&conn, vault).unwrap().is_none());
+        let rotation = open(&conn, vault, ada, 100);
+        assert_eq!(
+            rotation,
+            Rotation {
+                id: rotation.id,
+                vault_id: vault,
+                by_user: ada,
+                new_key_id: 2,
+                base_seq: 0,
+                started_at: 100,
+                touched_at: 100,
+            }
+        );
+        assert_eq!(open_rotation(&conn, vault).unwrap(), Some(rotation.clone()));
+        // A second one is refused and changes nothing.
+        assert!(!create_rotation(&conn, vault, Uuid::new_v4(), ada, 3, 7, 101).unwrap());
+        assert_eq!(open_rotation(&conn, vault).unwrap(), Some(rotation.clone()));
+        // Another vault's id finds nothing.
+        assert!(find_rotation(&conn, Uuid::new_v4(), rotation.id)
+            .unwrap()
+            .is_none());
+        assert!(find_rotation(&conn, vault, Uuid::new_v4())
+            .unwrap()
+            .is_none());
+
+        touch_rotation(&conn, rotation.id, 500).unwrap();
+        assert_eq!(
+            open_rotation(&conn, vault).unwrap().unwrap().touched_at,
+            500
+        );
+        // Abandoned only once idle for the full hour since the last touch.
+        assert!(!abandon_stale_rotation(&conn, vault, 500 + ROTATION_IDLE_SECS - 1).unwrap());
+        assert!(abandon_stale_rotation(&conn, vault, 500 + ROTATION_IDLE_SECS).unwrap());
+        assert!(open_rotation(&conn, vault).unwrap().is_none());
+        assert!(!abandon_stale_rotation(&conn, vault, 99_999).unwrap());
+
+        // Abandoning by id, and only the vault's own.
+        let rotation = open(&conn, vault, ada, 1);
+        stage_records(&conn, rotation.id, &[staged("a", 1, 1)]).unwrap();
+        assert!(!abandon_rotation(&conn, Uuid::new_v4(), rotation.id).unwrap());
+        assert!(abandon_rotation(&conn, vault, rotation.id).unwrap());
+        assert!(!abandon_rotation(&conn, vault, rotation.id).unwrap());
+        assert_eq!(staged_count(&conn, rotation.id).unwrap(), 0);
+        assert!(create_rotation(&conn, vault, Uuid::new_v4(), ada, 2, 0, 2).unwrap());
+    }
+
+    #[test]
+    fn staging_replaces_a_copy_and_deleted_drops_it() {
+        let (conn, vault, ada) = setup();
+        let rotation = open(&conn, vault, ada, 1);
+        stage_records(&conn, rotation.id, &[staged("a", 1, 1), staged("b", 2, 2)]).unwrap();
+        assert_eq!(staged_count(&conn, rotation.id).unwrap(), 2);
+        let drop_b = StagedRecord {
+            deleted: true,
+            ..staged("b", 2, 2)
+        };
+        stage_records(
+            &conn,
+            rotation.id,
+            &[staged("a", 5, 9), drop_b, staged("c", 3, 3)],
+        )
+        .unwrap();
+        assert_eq!(staged_count(&conn, rotation.id).unwrap(), 2);
+        let (seq, env): (i64, Vec<u8>) = conn
+            .query_row(
+                "SELECT staged_from_seq, envelope FROM staged_records WHERE id = 'a'",
+                [],
+                |row| Ok((row.get(0)?, row.get(1)?)),
+            )
+            .unwrap();
+        assert_eq!((seq, env), (5, vec![9; 3]));
+    }
+
+    #[test]
+    fn a_covered_vault_commits_with_new_seqs_and_key_id() {
+        let (conn, vault, ada) = setup();
+        apply_push(
+            &conn,
+            vault,
+            &[
+                rec("b", "host", 0, 1),
+                rec("a", "host", 0, 1),
+                rec("gone", "host", 0, 1),
+                rec("ov", "overlay", 0, 1),
+            ],
+            0,
+        )
+        .unwrap();
+        // Delete one, so it is a tombstone (seq 5).
+        let tomb = RecordIn {
+            deleted: true,
+            ..rec("gone", "host", 3, 0)
+        };
+        apply_push(&conn, vault, &[tomb], 1).unwrap();
+        let head = vault_head(&conn, vault).unwrap();
+        assert_eq!(head, 5);
+        let rotation = open(&conn, vault, ada, 10);
+        // Staged out of order; `a` is seq 2, `b` seq 1; the overlay and the
+        // tombstone need no copy.
+        stage_records(&conn, rotation.id, &[staged("b", 1, 7), staged("a", 2, 8)]).unwrap();
+
+        let done = commit_staged_rotation(&conn, &rotation, 20).unwrap();
+        assert_eq!(
+            done,
+            StagedCommit::Committed {
+                records: 2,
+                last_seq: Some(7)
+            }
+        );
+        let page = changes(&conn, vault, 0, 100).unwrap();
+        let view: Vec<_> = page
+            .records
+            .iter()
+            .map(|r| {
+                (
+                    r.id.as_str(),
+                    r.seq,
+                    r.key_id,
+                    r.schema,
+                    r.envelope.as_bytes()[0],
+                )
+            })
+            .collect();
+        // Untouched rows keep their seqs and key ids; staged ones move to the
+        // end in id order under the new key.
+        assert_eq!(
+            view,
+            [
+                ("ov", 4, 1, 1, 1),
+                ("gone", 5, 1, 1, 0),
+                ("a", 6, 2, 2, 8),
+                ("b", 7, 2, 2, 7)
+            ]
+        );
+        assert_eq!(vault_head(&conn, vault).unwrap(), 7);
+        assert_eq!(get_vault(&conn, vault).unwrap().unwrap().key_id, 2);
+        assert!(open_rotation(&conn, vault).unwrap().is_none());
+        assert_eq!(staged_count(&conn, rotation.id).unwrap(), 0);
+        let updated: i64 = conn
+            .query_row("SELECT updated_at FROM records WHERE id = 'a'", [], |r| {
+                r.get(0)
+            })
+            .unwrap();
+        assert_eq!(updated, 20);
+    }
+
+    #[test]
+    fn an_empty_vault_commits_nothing_but_the_key_id() {
+        let (conn, vault, ada) = setup();
+        let rotation = open(&conn, vault, ada, 1);
+        assert_eq!(
+            commit_staged_rotation(&conn, &rotation, 2).unwrap(),
+            StagedCommit::Committed {
+                records: 0,
+                last_seq: None
+            }
+        );
+        assert_eq!(get_vault(&conn, vault).unwrap().unwrap().key_id, 2);
+    }
+
+    #[test]
+    fn a_commit_names_every_record_it_does_not_cover_and_changes_nothing() {
+        let (conn, vault, ada) = setup();
+        apply_push(
+            &conn,
+            vault,
+            &[
+                rec("a", "host", 0, 1),
+                rec("b", "host", 0, 1),
+                rec("c", "host", 0, 1),
+                rec("d", "host", 0, 1),
+                rec("e", "host", 0, 1),
+                rec("ov", "overlay", 0, 1),
+            ],
+            0,
+        )
+        .unwrap();
+        let rotation = open(&conn, vault, ada, 10);
+        stage_records(
+            &conn,
+            rotation.id,
+            &[
+                staged("a", 1, 1),
+                staged("b", 2, 1),
+                staged("c", 3, 1),
+                staged("d", 4, 1),
+                // Never existed, and an overlay.
+                staged("zz", 1, 1),
+                staged("ov", 6, 1),
+            ],
+        )
+        .unwrap();
+        // b changes after staging, c is deleted; e was never staged.
+        apply_push(&conn, vault, &[rec("b", "host", 2, 2)], 11).unwrap();
+        apply_push(
+            &conn,
+            vault,
+            &[RecordIn {
+                deleted: true,
+                ..rec("c", "host", 3, 0)
+            }],
+            11,
+        )
+        .unwrap();
+        let before = changes(&conn, vault, 0, 100).unwrap().records;
+
+        assert_eq!(
+            commit_staged_rotation(&conn, &rotation, 20).unwrap(),
+            StagedCommit::ChangedSinceStage(["b", "c", "e", "ov", "zz"].map(String::from).to_vec())
+        );
+        assert_eq!(changes(&conn, vault, 0, 100).unwrap().records, before);
+        assert_eq!(get_vault(&conn, vault).unwrap().unwrap().key_id, 1);
+        assert!(open_rotation(&conn, vault).unwrap().is_some());
+        assert_eq!(staged_count(&conn, rotation.id).unwrap(), 6);
+
+        // Restaging what changed, and dropping what must not be there, fixes it.
+        let drop = |id: &str| StagedRecord {
+            deleted: true,
+            ..staged(id, 0, 0)
+        };
+        stage_records(
+            &conn,
+            rotation.id,
+            &[
+                staged("b", 7, 5),
+                staged("e", 5, 5),
+                drop("c"),
+                drop("zz"),
+                drop("ov"),
+            ],
+        )
+        .unwrap();
+        assert!(matches!(
+            commit_staged_rotation(&conn, &rotation, 21).unwrap(),
+            StagedCommit::Committed { records: 4, .. }
+        ));
+    }
+}
diff --git a/crates/server/src/store/users.rs b/crates/server/src/store/users.rs
index bd4d0e69e1acab12804291e795ac1f5303f40720..605ea5a9ec19d0abdc7e4e4105a97bc176bf6eec 100644
--- a/crates/server/src/store/users.rs
+++ b/crates/server/src/store/users.rs
@@ -36,6 +36,18 @@ impl fmt::Debug for UserSecrets {
     }
 }
 
+/// A user who has a key pair, as the member picker lists them.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct UserWithKeys {
+    pub id: Uuid,
+    pub username: String,
+    pub public_x25519: Vec<u8>,
+    pub public_ed25519: Vec<u8>,
+}
+
+/// Most users [`search_users`] returns.
+pub const MAX_USER_SEARCH: usize = 50;
+
 const USER_COLUMNS: &str =
     "id, username, is_admin, disabled, created_at, password_hash, totp_secret, totp_last_step";
 
@@ -219,6 +231,31 @@ pub fn delete_user(conn: &Connection, id: Uuid) -> Result<bool, StoreError> {
     Ok(conn.execute("DELETE FROM users WHERE id = ?1", [id])? == 1)
 }
 
+/// Users with a key pair who aren't disabled and whose username starts with
+/// `prefix` (case-insensitive; every such user for an empty prefix), by
+/// username, at most [`MAX_USER_SEARCH`].
+pub fn search_users(conn: &Connection, prefix: &str) -> Result<Vec<UserWithKeys>, StoreError> {
+    let mut stmt = conn.prepare(
+        "SELECT u.id, u.username, k.public_x25519, k.public_ed25519
+         FROM users u JOIN user_keys k ON k.user_id = u.id
+         WHERE u.disabled = 0 AND substr(u.username, 1, ?2) = ?1 COLLATE NOCASE
+         ORDER BY u.username COLLATE NOCASE
+         LIMIT ?3",
+    )?;
+    let rows = stmt.query_map(
+        params![prefix, prefix.chars().count(), MAX_USER_SEARCH],
+        |row| {
+            Ok(UserWithKeys {
+                id: row.get(0)?,
+                username: row.get(1)?,
+                public_x25519: row.get(2)?,
+                public_ed25519: row.get(3)?,
+            })
+        },
+    )?;
+    Ok(rows.collect::<Result<_, _>>()?)
+}
+
 #[cfg(test)]
 mod tests {
     use super::*;
@@ -304,4 +341,51 @@ mod tests {
         assert!(!delete_user(&conn, a.id).unwrap());
         assert!(!set_disabled(&conn, a.id, false).unwrap());
     }
+
+    use crate::store::fixtures::user_with_keys;
+
+    #[test]
+    fn search_matches_prefixes_of_enabled_users_with_keys_ignoring_case() {
+        let conn = test_conn();
+        let ada = user_with_keys(&conn, "Ada");
+        let adam = user_with_keys(&conn, "adam.k");
+        let off = user_with_keys(&conn, "adrian");
+        set_disabled(&conn, off, true).unwrap();
+        create_user(&conn, "adele", false, 0).unwrap(); // no key pair
+        user_with_keys(&conn, "bea");
+        let names = |q: &str| -> Vec<String> {
+            search_users(&conn, q)
+                .unwrap()
+                .into_iter()
+                .map(|u| u.username)
+                .collect()
+        };
+        assert_eq!(names("ad"), ["Ada", "adam.k"]);
+        assert_eq!(names("AD"), ["Ada", "adam.k"]);
+        assert_eq!(names("ada"), ["Ada", "adam.k"]);
+        assert_eq!(names("adam"), ["adam.k"]);
+        assert_eq!(names("x"), Vec::<String>::new());
+        assert_eq!(names("").len(), 3);
+        let found = search_users(&conn, "ada").unwrap();
+        assert_eq!(found[0].id, ada);
+        assert_eq!(found[1].id, adam);
+        assert_eq!(
+            (&found[0].public_x25519[..], &found[0].public_ed25519[..]),
+            (&[7u8; 32][..], &[8u8; 32][..])
+        );
+        // Wildcard characters are plain text.
+        assert_eq!(names("%"), Vec::<String>::new());
+        assert_eq!(names("_"), Vec::<String>::new());
+    }
+
+    #[test]
+    fn search_returns_at_most_fifty() {
+        let conn = test_conn();
+        for i in 0..60 {
+            user_with_keys(&conn, &format!("u{i:02}"));
+        }
+        let found = search_users(&conn, "u").unwrap();
+        assert_eq!(found.len(), MAX_USER_SEARCH);
+        assert_eq!(found[0].username, "u00");
+    }
 }
diff --git a/crates/server/src/store/vaults.rs b/crates/server/src/store/vaults.rs
index 17d1aaf3f3218df27ffee08d3a314c10240dcfb5..dd4e78f16d864f1c2e2098ee4e9476e0cb820299 100644
--- a/crates/server/src/store/vaults.rs
+++ b/crates/server/src/store/vaults.rs
@@ -1,9 +1,11 @@
 //! Vaults and grants.
 
 use halo_server_api::{Role, Scope};
+use halo_vault_log::{EntryBody, LogEntry};
 use rusqlite::{params, Connection, OptionalExtension, Row};
 use uuid::Uuid;
 
+use super::log::{append_log, head_from_columns, StoredHead};
 use crate::StoreError;
 
 #[derive(Debug, Clone, PartialEq, Eq)]
@@ -14,6 +16,12 @@ pub struct Vault {
     /// Set when the vault was deleted (its records are gone; only its owner
     /// can use the id again).
     pub deleted_at: Option<i64>,
+    /// The vault key generation (1 until a rotation).
+    pub key_id: u32,
+    /// When a removal or narrowing began awaiting a rotation, if one does.
+    pub rotation_due: Option<i64>,
+    /// The membership log's head; `None` while the log is empty.
+    pub log_head: Option<StoredHead>,
 }
 
 /// What [`create_vault`] did.
@@ -38,6 +46,14 @@ pub struct GrantRow {
     pub scope: Scope,
     pub wrapped_vk: Vec<u8>,
     pub created_at: i64,
+    /// The vault key generation `wrapped_vk` belongs to.
+    pub key_id: u32,
+    /// The credentials-all key generation; 1 is derived from the vault key.
+    pub cak_key_id: u32,
+    pub wrapped_cak: Option<Vec<u8>>,
+    pub wrapped_pk: Option<Vec<u8>>,
+    /// `(credential id, sealed credential key)`, ascending by id.
+    pub wrapped_cks: Vec<(Uuid, Vec<u8>)>,
 }
 
 impl std::fmt::Debug for GrantRow {
@@ -68,7 +84,7 @@ pub struct VaultStats {
     pub last_change: Option<i64>,
 }
 
-fn role_text(role: Role) -> &'static str {
+pub(super) fn role_text(role: Role) -> &'static str {
     match role {
         Role::Viewer => "viewer",
         Role::Editor => "editor",
@@ -76,7 +92,7 @@ fn role_text(role: Role) -> &'static str {
     }
 }
 
-fn role_from_text(text: &str) -> Option<Role> {
+pub(super) fn role_from_text(text: &str) -> Option<Role> {
     match text {
         "viewer" => Some(Role::Viewer),
         "editor" => Some(Role::Editor),
@@ -85,7 +101,7 @@ fn role_from_text(text: &str) -> Option<Role> {
     }
 }
 
-fn corrupt(index: usize, what: &'static str) -> rusqlite::Error {
+pub(super) fn corrupt(index: usize, what: &'static str) -> rusqlite::Error {
     rusqlite::Error::FromSqlConversionFailure(
         index,
         rusqlite::types::Type::Text,
@@ -103,19 +119,46 @@ fn grant_from_row(row: &Row<'_>, at: usize) -> rusqlite::Result<GrantRow> {
         scope: serde_json::from_str(&scope).map_err(|_| corrupt(at + 3, "grant scope"))?,
         wrapped_vk: row.get(at + 4)?,
         created_at: row.get(at + 5)?,
+        key_id: row.get(at + 6)?,
+        cak_key_id: row.get(at + 7)?,
+        wrapped_cak: row.get(at + 8)?,
+        wrapped_pk: row.get(at + 9)?,
+        wrapped_cks: Vec::new(),
     })
 }
 
+pub(super) fn scope_text(scope: &Scope) -> Result<String, StoreError> {
+    serde_json::to_string(scope).map_err(|_| StoreError::Corrupt("scope"))
+}
+
+fn fill_cks(conn: &Connection, grant: &mut GrantRow) -> Result<(), StoreError> {
+    let mut stmt = conn.prepare(
+        "SELECT credential_id, sealed_ck FROM grant_cks
+         WHERE vault_id = ?1 AND user_id = ?2 ORDER BY credential_id",
+    )?;
+    let rows = stmt.query_map(params![grant.vault_id, grant.user_id], |row| {
+        Ok((row.get(0)?, row.get(1)?))
+    })?;
+    grant.wrapped_cks = rows.collect::<Result<_, _>>()?;
+    Ok(())
+}
+
 fn vault_from_row(row: &Row<'_>) -> rusqlite::Result<Vault> {
     Ok(Vault {
         id: row.get(0)?,
         owner_id: row.get(1)?,
         created_at: row.get(2)?,
         deleted_at: row.get(3)?,
+        key_id: row.get(4)?,
+        rotation_due: row.get(5)?,
+        log_head: head_from_columns(row.get(6)?, row.get(7)?)?,
     })
 }
 
-const GRANT_COLUMNS: &str = "g.vault_id, g.user_id, g.role, g.scope, g.wrapped_vk, g.created_at";
+const VAULT_COLUMNS: &str = "v.id, v.owner_id, v.created_at, v.deleted_at, v.key_id,
+     v.rotation_due, v.log_head_seq, v.log_head_hash";
+const GRANT_COLUMNS: &str = "g.vault_id, g.user_id, g.role, g.scope, g.wrapped_vk, g.created_at,
+     g.key_id, g.cak_key_id, g.wrapped_cak, g.wrapped_pk";
 
 /// Creates the vault, its sequence counter and the owner's self-grant
 /// (Manager, All), or re-creates the owner's own deleted vault (keeping its
@@ -153,7 +196,7 @@ pub fn create_vault(
             CreateVault::Recreated
         }
     };
-    let scope = serde_json::to_string(&Scope::All).map_err(|_| StoreError::Corrupt("scope"))?;
+    let scope = scope_text(&Scope::All)?;
     conn.execute(
         "INSERT INTO grants (vault_id, user_id, role, scope, wrapped_vk, created_at)
          VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
@@ -173,29 +216,34 @@ pub fn create_vault(
 pub fn get_vault(conn: &Connection, id: Uuid) -> Result<Option<Vault>, StoreError> {
     Ok(conn
         .query_row(
-            "SELECT id, owner_id, created_at, deleted_at FROM vaults WHERE id = ?1",
+            &format!("SELECT {VAULT_COLUMNS} FROM vaults v WHERE v.id = ?1"),
             [id],
             vault_from_row,
         )
         .optional()?)
 }
 
-/// The user's grant on a live vault.
+/// The user's grant on a live vault. A member an administrator removed (who
+/// awaits the rotation) has none.
 pub fn grant_for(
     conn: &Connection,
     vault_id: Uuid,
     user_id: Uuid,
 ) -> Result<Option<GrantRow>, StoreError> {
-    Ok(conn
+    let grant = conn
         .query_row(
             &format!(
                 "SELECT {GRANT_COLUMNS} FROM grants g JOIN vaults v ON v.id = g.vault_id
-                 WHERE g.vault_id = ?1 AND g.user_id = ?2 AND v.deleted_at IS NULL"
+                 WHERE g.vault_id = ?1 AND g.user_id = ?2 AND v.deleted_at IS NULL
+                   AND g.admin_removed_at IS NULL"
             ),
             params![vault_id, user_id],
             |row| grant_from_row(row, 0),
         )
-        .optional()?)
+        .optional()?;
+    grant
+        .map(|mut grant| fill_cks(conn, &mut grant).map(|()| grant))
+        .transpose()
 }
 
 /// Live vaults the user holds a grant on, oldest first.
@@ -204,20 +252,28 @@ pub fn vaults_for_user(
     user_id: Uuid,
 ) -> Result<Vec<(Vault, GrantRow)>, StoreError> {
     let mut stmt = conn.prepare(&format!(
-        "SELECT v.id, v.owner_id, v.created_at, v.deleted_at, {GRANT_COLUMNS}
+        "SELECT {VAULT_COLUMNS}, {GRANT_COLUMNS}
          FROM grants g JOIN vaults v ON v.id = g.vault_id
-         WHERE g.user_id = ?1 AND v.deleted_at IS NULL
+         WHERE g.user_id = ?1 AND v.deleted_at IS NULL AND g.admin_removed_at IS NULL
          ORDER BY v.created_at, v.id"
     ))?;
     let rows = stmt.query_map([user_id], |row| {
-        Ok((vault_from_row(row)?, grant_from_row(row, 4)?))
+        Ok((vault_from_row(row)?, grant_from_row(row, 8)?))
     })?;
-    Ok(rows.collect::<Result<_, _>>()?)
+    let mut out: Vec<(Vault, GrantRow)> = rows.collect::<Result<_, _>>()?;
+    for (_, grant) in &mut out {
+        fill_cks(conn, grant)?;
+    }
+    Ok(out)
 }
 
-/// Users holding a grant on the vault (whom to poke).
+/// Users with access to the vault (whom to poke): its grants, except those of
+/// members an administrator removed.
 pub fn vault_members(conn: &Connection, vault_id: Uuid) -> Result<Vec<Uuid>, StoreError> {
-    let mut stmt = conn.prepare("SELECT user_id FROM grants WHERE vault_id = ?1")?;
+    let mut stmt = conn.prepare(
+        "SELECT user_id FROM grants WHERE vault_id = ?1 AND admin_removed_at IS NULL
+         ORDER BY user_id",
+    )?;
     let rows = stmt.query_map([vault_id], |row| row.get(0))?;
     Ok(rows.collect::<Result<_, _>>()?)
 }
@@ -249,9 +305,82 @@ pub fn delete_vault(
     let members = vault_members(conn, id)?;
     conn.execute("DELETE FROM records WHERE vault_id = ?1", [id])?;
     conn.execute("DELETE FROM grants WHERE vault_id = ?1", [id])?;
+    // A re-created vault starts over: no log, no rotation, key generation 1.
+    conn.execute("DELETE FROM vault_log WHERE vault_id = ?1", [id])?;
+    conn.execute("DELETE FROM rotations WHERE vault_id = ?1", [id])?;
+    conn.execute(
+        "UPDATE vaults SET key_id = 1, rotation_due = NULL,
+                log_head_seq = NULL, log_head_hash = NULL WHERE id = ?1",
+        [id],
+    )?;
     Ok(Some(members))
 }
 
+/// What a vault with a genesis log entry needs to start.
+///
+/// Like [`create_vault`], but the vault is created (or re-created) together
+/// with its log: the genesis (signed by the creator, who becomes the owner)
+/// is appended, and the creator's self-grant (Manager, All) takes the
+/// genesis's `key_id` and `cak_key_id` and the sealed `wrapped_cak`. Nothing
+/// is written unless the vault is created. Run inside a write transaction.
+pub fn create_vault_with_genesis(
+    conn: &Connection,
+    genesis: &LogEntry,
+    wrapped_vk: &[u8],
+    wrapped_cak: &[u8],
+    now: i64,
+) -> Result<CreateVault, StoreError> {
+    let EntryBody::Genesis {
+        key_id, cak_key_id, ..
+    } = genesis.body()
+    else {
+        return Err(StoreError::LogOutOfOrder);
+    };
+    let (vault_id, creator) = (genesis.vault_id(), genesis.signer());
+    let outcome = create_vault(conn, vault_id, creator, wrapped_vk, now)?;
+    if matches!(outcome, CreateVault::Created | CreateVault::Recreated) {
+        append_log(conn, vault_id, std::slice::from_ref(genesis), now)?;
+        conn.execute(
+            "UPDATE vaults SET key_id = ?2 WHERE id = ?1",
+            params![vault_id, key_id],
+        )?;
+        conn.execute(
+            "UPDATE grants SET key_id = ?3, cak_key_id = ?4, wrapped_cak = ?5
+             WHERE vault_id = ?1 AND user_id = ?2",
+            params![vault_id, creator, key_id, cak_key_id, wrapped_cak],
+        )?;
+    }
+    Ok(outcome)
+}
+
+/// Sets the vault key generation (a committed rotation).
+pub fn set_vault_key_id(conn: &Connection, vault_id: Uuid, key_id: u32) -> Result<(), StoreError> {
+    conn.execute(
+        "UPDATE vaults SET key_id = ?2 WHERE id = ?1",
+        params![vault_id, key_id],
+    )?;
+    Ok(())
+}
+
+/// Marks the vault as awaiting a rotation, keeping the earlier time if it
+/// already does.
+pub fn set_rotation_due(conn: &Connection, vault_id: Uuid, now: i64) -> Result<(), StoreError> {
+    conn.execute(
+        "UPDATE vaults SET rotation_due = COALESCE(rotation_due, ?2) WHERE id = ?1",
+        params![vault_id, now],
+    )?;
+    Ok(())
+}
+
+/// Clears the pending-rotation mark.
+pub fn clear_rotation_due(conn: &Connection, vault_id: Uuid) -> Result<(), StoreError> {
+    conn.execute(
+        "UPDATE vaults SET rotation_due = NULL WHERE id = ?1",
+        [vault_id],
+    )?;
+    Ok(())
+}
+
 /// Every live vault with its owner, record count, size and last change.
 pub fn vault_stats(conn: &Connection) -> Result<Vec<VaultStats>, StoreError> {
     let mut stmt = conn.prepare(
@@ -364,4 +493,133 @@ mod tests {
         assert_eq!(stats[0].owner_id, ada.id);
         assert!(vault_members(&conn, id).unwrap().is_empty());
     }
+
+    #[test]
+    fn a_vault_created_with_a_genesis_has_its_log_and_keys() {
+        use crate::store::fixtures::genesis;
+        use crate::store::log_head;
+        let conn = test_conn();
+        let ada = create_user(&conn, "ada", false, 0).unwrap();
+        let id = Uuid::new_v4();
+        let g = genesis(id, ada.id);
+        assert_eq!(
+            create_vault_with_genesis(&conn, &g, &[5; 40], &[6; 40], 10).unwrap(),
+            CreateVault::Created
+        );
+        let grant = grant_for(&conn, id, ada.id).unwrap().unwrap();
+        assert_eq!(
+            (grant.role, grant.scope.clone()),
+            (Role::Manager, Scope::All)
+        );
+        assert_eq!((grant.key_id, grant.cak_key_id), (1, 2));
+        assert_eq!(grant.wrapped_cak, Some(vec![6; 40]));
+        assert_eq!((grant.wrapped_pk, grant.wrapped_cks), (None, vec![]));
+        let vault = get_vault(&conn, id).unwrap().unwrap();
+        assert_eq!(vault.key_id, 1);
+        assert_eq!(vault.log_head, log_head(&conn, id).unwrap());
+        assert_eq!(vault.log_head.unwrap().hash, g.hash());
+        // A repeat changes nothing, and neither does someone else's id.
+        assert_eq!(
+            create_vault_with_genesis(&conn, &g, &[7], &[7], 11).unwrap(),
+            CreateVault::ExistsLive
+        );
+        let bob = create_user(&conn, "bob", false, 0).unwrap();
+        assert_eq!(
+            create_vault_with_genesis(&conn, &genesis(id, bob.id), &[7], &[7], 11).unwrap(),
+            CreateVault::Unavailable
+        );
+        assert_eq!(crate::store::load_log(&conn, id).unwrap().len(), 1);
+        // Not a genesis at all.
+        let add = crate::store::fixtures::add(&g, ada.id, bob.id);
+        assert!(matches!(
+            create_vault_with_genesis(&conn, &add, &[7], &[7], 11),
+            Err(StoreError::LogOutOfOrder)
+        ));
+    }
+
+    #[test]
+    fn grants_of_a_vault_reach_the_summary_with_their_keys() {
+        use crate::store::{insert_grant, GrantKeys, NewGrant};
+        let conn = test_conn();
+        let ada = create_user(&conn, "ada", false, 0).unwrap();
+        let bob = create_user(&conn, "bob", false, 0).unwrap();
+        let id = Uuid::new_v4();
+        create_vault(&conn, id, ada.id, &[1], 1).unwrap();
+        let (c1, c2) = (Uuid::from_u128(1), Uuid::from_u128(2));
+        insert_grant(
+            &conn,
+            id,
+            &NewGrant {
+                user_id: bob.id,
+                role: Role::Viewer,
+                scope: Scope::Selected(vec![c1, c2]),
+                key_id: 3,
+                cak_key_id: 2,
+                wrapped_vk: vec![9],
+                keys: GrantKeys {
+                    wrapped_cak: None,
+                    wrapped_cks: vec![(c2, vec![2]), (c1, vec![1])],
+                },
+            },
+            2,
+        )
+        .unwrap();
+        let mine = vaults_for_user(&conn, bob.id).unwrap();
+        let grant = &mine[0].1;
+        assert_eq!((grant.key_id, grant.cak_key_id), (3, 2));
+        assert_eq!(grant.wrapped_cks, vec![(c1, vec![1]), (c2, vec![2])]);
+        assert_eq!(
+            grant_for(&conn, id, bob.id).unwrap().unwrap().wrapped_cks,
+            grant.wrapped_cks
+        );
+        // The owner's grant is untouched by the other's keys.
+        assert!(vaults_for_user(&conn, ada.id).unwrap()[0]
+            .1
+            .wrapped_cks
+            .is_empty());
+    }
+
+    #[test]
+    fn rotation_due_keeps_its_first_time_until_cleared() {
+        let conn = test_conn();
+        let ada = create_user(&conn, "ada", false, 0).unwrap();
+        let id = Uuid::new_v4();
+        create_vault(&conn, id, ada.id, &[1], 1).unwrap();
+        assert_eq!(get_vault(&conn, id).unwrap().unwrap().rotation_due, None);
+        set_rotation_due(&conn, id, 10).unwrap();
+        set_rotation_due(&conn, id, 20).unwrap();
+        assert_eq!(
+            get_vault(&conn, id).unwrap().unwrap().rotation_due,
+            Some(10)
+        );
+        clear_rotation_due(&conn, id).unwrap();
+        assert_eq!(get_vault(&conn, id).unwrap().unwrap().rotation_due, None);
+        set_vault_key_id(&conn, id, 4).unwrap();
+        assert_eq!(get_vault(&conn, id).unwrap().unwrap().key_id, 4);
+    }
+
+    #[test]
+    fn deleting_a_vault_resets_its_log_rotation_and_keys() {
+        use crate::store::fixtures::genesis;
+        use crate::store::{create_rotation, load_log, open_rotation};
+        let conn = test_conn();
+        let ada = create_user(&conn, "ada", false, 0).unwrap();
+        let id = Uuid::new_v4();
+        let g = genesis(id, ada.id);
+        create_vault_with_genesis(&conn, &g, &[1], &[2], 1).unwrap();
+        set_rotation_due(&conn, id, 2).unwrap();
+        set_vault_key_id(&conn, id, 2).unwrap();
+        assert!(create_rotation(&conn, id, Uuid::new_v4(), ada.id, 3, 0, 3).unwrap());
+        delete_vault(&conn, id, 4).unwrap();
+        assert!(load_log(&conn, id).unwrap().is_empty());
+        assert!(open_rotation(&conn, id).unwrap().is_none());
+        // The owner can start the id over, with a new genesis.
+        assert_eq!(
+            create_vault_with_genesis(&conn, &g, &[1], &[2], 5).unwrap(),
+            CreateVault::Recreated
+        );
+        let vault = get_vault(&conn, id).unwrap().unwrap();
+        assert_eq!((vault.key_id, vault.rotation_due), (1, None));
+        assert_eq!(vault.log_head.unwrap().seq, 0);
+    }
 }
diff --git a/crates/server/tests/api_vaults.rs b/crates/server/tests/api_vaults.rs
index 86957ba77e5c93a2f81ce55c1a921bc05a79a570..082159f61327a817adc22c960fa6beecad0e1dfb 100644
--- a/crates/server/tests/api_vaults.rs
+++ b/crates/server/tests/api_vaults.rs
@@ -524,3 +524,40 @@ async fn a_delete_racing_pushes_leaves_nothing_behind() {
     assert_eq!(left, 0);
     expect_error(ada.changes(vault, "").await, 404, ErrorCode::NotFound).await;
 }
+
+#[tokio::test]
+async fn listing_and_changes_report_the_stored_key_ids_and_log_head() {
+    let server = TestServer::start().await;
+    let (ada, _bob) = two_users(&server).await;
+    let vault = Uuid::new_v4();
+    ada.create(vault).await;
+    let mut under_key_3 = record("a", 0, 1);
+    under_key_3.key_id = 3;
+    ada.push_ok(vault, vec![under_key_3, record("b", 0, 1)])
+        .await;
+    let page = ada.changes_ok(vault, "").await;
+    let keys: Vec<(&str, u32)> = page
+        .records
+        .iter()
+        .map(|r| (r.id.as_str(), r.key_id))
+        .collect();
+    assert_eq!(keys, [("a", 3), ("b", 1)]);
+
+    server
+        .state
+        .db()
+        .run_blocking(move |conn| -> Result<usize, StoreError> {
+            Ok(conn.execute(
+                "UPDATE grants SET key_id = 4, cak_key_id = 2, wrapped_cak = x'0c', wrapped_pk = x'0d'
+                 WHERE vault_id = ?1",
+                [vault],
+            )? + conn.execute("UPDATE vaults SET rotation_due = 9 WHERE id = ?1", [vault])?)
+        })
+        .unwrap();
+    let listed = ada.list().await.vaults.remove(0);
+    assert_eq!((listed.grant.key_id, listed.grant.cak_key_id), (4, 2));
+    assert_eq!(listed.grant.wrapped_cak, Some(Blob(vec![0x0c])));
+    assert_eq!(listed.grant.wrapped_pk, Some(Blob(vec![0x0d])));
+    assert!(listed.rotation_due);
+    assert_eq!(listed.log_head, None);
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A Cargo.lock crates/server/Cargo.toml crates/server/src/api/vaults.rs crates/server/src/db.rs crates/server/src/error.rs crates/server/src/store/log.rs crates/server/src/store/members.rs crates/server/src/store/mod.rs crates/server/src/store/records.rs crates/server/src/store/rotations.rs crates/server/src/store/users.rs crates/server/src/store/vaults.rs crates/server/tests/api_vaults.rs
git commit -m "$(cat <<'MSG'
feat(server): add storage for membership logs, grants and rotations

Migration v3 adds the shared-vault schema: key generations, the log head
and the pending-rotation mark on vaults; key ids, wrapped CAK and personal
key and the admin-removal mark on grants; grant_cks, vault_log, rotations
and staged_records; and owner and key ids on records. Slice 2 grants become
Manager with scope All on key generation 1, with the credentials-all key
derived (cak_key_id 1).

The store gains the steps the shared-vault endpoints compose in one
transaction: appending log entries (checked to extend the head) next to
grant inserts, updates, replacement and deletes; loading the log and its
head; member listings with usernames; user search by username prefix;
setting the personal key once; deleting a user's overlays; marking and
clearing rotation_due; creating a vault together with its genesis; and
creating, touching, abandoning, staging and committing rotations, with the
coverage check naming the offending record ids. Deleting a vault now resets
its log, rotation and key generation so the owner can start the id over.

Records read and write their key_id, and GET /vaults reports the grant's
key ids, wrapped keys, the log head and rotation_due from the tables.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

### Task 3: feat(server): add membership log, member and user endpoints

**Files:**
- Modify `Cargo.lock`
- Modify `crates/ffi/Cargo.toml`
- Modify `crates/ffi/src/server_account.rs`
- Modify `crates/ffi/src/server_move.rs`
- Modify `crates/ffi/src/server_vault.rs`
- Modify `crates/server-api/src/lib.rs`
- Modify `crates/server-api/src/members.rs`
- Modify `crates/server/Cargo.toml`
- Modify `crates/server/src/api/error.rs`
- Create `crates/server/src/api/members.rs`
- Modify `crates/server/src/api/mod.rs`
- Modify `crates/server/src/api/vaults.rs`
- Modify `crates/server/src/error.rs`
- Modify `crates/server/src/state.rs`
- Modify `crates/server/src/store/log.rs`
- Modify `crates/server/tests/admin.rs`
- Create `crates/server/tests/api_members.rs`
- Modify `crates/server/tests/api_stream.rs`
- Modify `crates/server/tests/api_vaults.rs`
- Modify `crates/server/tests/common/mod.rs`
- Create `crates/server/tests/common/shared.rs`
- Modify `crates/server/tests/web_pages.rs`
- Modify `crates/server/tests/web_users.rs`
- Modify `crates/sync-http/Cargo.toml`
- Modify `crates/sync-http/tests/common/mod.rs`
- Modify `crates/sync-http/tests/driver.rs`
- Modify `crates/sync-http/tests/loops.rs`

**Interfaces:**
- Consumes: Task 2's store API; `halo_vault_log::{replay, LogState, LogEntry, Scope}`; `halo_core_vault` (tests only, for real signatures).
- Produces:
  - routes in `crates/server/src/api/members.rs`: `GET /users`, `GET /vaults/{v}/log`, `GET /vaults/{v}/members`, `POST /vaults/{v}/log`, `POST /vaults/{v}/leave`, `PUT /vaults/{v}/me/personal-key`;
  - `POST /vaults` requires a genesis (the caller as creator, key 1, CAK id 2, the caller's own keys) and `wrapped_cak`;
  - `AppState::members_changed`;
  - log caps `MAX_LOG_ENTRIES` (10,000) and `MAX_LOG_BYTES` (64 MiB) in `halo_server_api`;
  - `StoreError::LogFull`;
  - a busy database maps to 503 `unavailable`;
  - test helpers in `crates/server/tests/common/` (`keys_for`, `sign_entry`, `genesis_for`, `create_vault_response`; `shared.rs`'s `Account` with `append`, `add_body`, `change_body`, `ck_commits`, `grant_keys`, `open_stream`, `next_event`).
- The client (`sync-http` tests, `ffi`) now sends a signed genesis with a random CAK sealed to the creator.

**Tests:** `crates/server/tests/api_members.rs`:
- appends and grant changes in one transaction;
- `log_conflict` with `log_head`;
- `log_missing`, legacy genesis rules, `key_mismatch`;
- widening needs keys, narrowing drops them and sets `rotation_due`;
- `rotation_required` while the CAK is derived;
- last-Manager refusals;
- leave;
- personal key once;
- user search;
- stream events;
- disabled users can't be added;
- the log caps (store tests).

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index a0bfdca7462eb84d6e815661297b1ec8cdf8691e..a99b4b04dea7ddd7ab93b82865cf4aa30890f205 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1603,6 +1603,7 @@ dependencies = [
  "halo-session",
  "halo-ssh-testserver",
  "halo-sync-http",
+ "halo-vault-log",
  "halo-vnc-testserver",
  "rusqlite",
  "serde",
@@ -1798,6 +1799,7 @@ dependencies = [
  "axum",
  "chrono",
  "futures-util",
+ "halo-core-vault",
  "halo-server",
  "halo-server-api",
  "halo-server-auth",
@@ -1895,8 +1897,10 @@ name = "halo-sync-http"
 version = "0.1.0"
 dependencies = [
  "futures-util",
+ "halo-core-vault",
  "halo-server",
  "halo-server-api",
+ "halo-vault-log",
  "http-body-util",
  "hyper",
  "hyper-util",
diff --git a/crates/ffi/Cargo.toml b/crates/ffi/Cargo.toml
index 498bc4f0f684c4a2d5a25a526bd974aa15bcfc88..6bcc41cc22c2638959a15039f5e922586f7ebaac 100644
--- a/crates/ffi/Cargo.toml
+++ b/crates/ffi/Cargo.toml
@@ -25,6 +25,7 @@ halo-session.workspace = true
 halo-framebuffer.workspace = true
 halo-server-api.workspace = true
 halo-sync-http.workspace = true
+halo-vault-log.workspace = true
 tokio.workspace = true
 uniffi.workspace = true
 thiserror.workspace = true
diff --git a/crates/ffi/src/server_account.rs b/crates/ffi/src/server_account.rs
index 16ec0faeb3fbfd62892225c94db0f153642a68d6..de721b43f6e8c1154b9f78e8941f1a693c3f3e9d 100644
--- a/crates/ffi/src/server_account.rs
+++ b/crates/ffi/src/server_account.rs
@@ -25,8 +25,8 @@ use std::path::{Path, PathBuf};
 use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
 
 use halo_core_vault::{
-    create_user_keys, open_vault_key, seal_vault_key, RecoveryKey, UserKeyPair, UserPublicKeys,
-    VaultKey,
+    commit_cak, commit_vault_key, create_user_keys, open_vault_key, seal_cak, seal_vault_key,
+    RecoveryKey, UserKeyPair, UserPublicKeys, VaultKey,
 };
 use halo_server_api::{
     Blob, ChangePasswordRequest, CreateVaultRequest, DeviceInfo, ErrorCode, KeyPair,
@@ -36,6 +36,7 @@ use halo_sync_http::{
     ApiClient, ClientError, ServerSync, ServerUrl, Session, SyncObserver, SyncState, Timing,
     TokenSink,
 };
+use halo_vault_log::{genesis_entry, PublicKeys};
 use serde::{Deserialize, Serialize};
 use tokio::runtime::Runtime;
 use uuid::Uuid;
@@ -46,6 +47,68 @@ use crate::halo_core::{HaloCore, KeyHandoff};
 use crate::registry::{VaultEntry, VaultRegistry};
 use crate::server_vault::ServerEngine;
 
+/// The `POST /vaults` body for a new server vault: a genesis signed by `keys`
+/// (the creator, key generation 1, credentials-all generation 2) and a fresh
+/// credentials-all key sealed to them next to the vault key `wrapped_vk`.
+///
+/// Until the shared-vault client lands nothing else uses the credentials-all
+/// key: the sealed copy on the server is the only one, which the creator can
+/// still open with their key pair.
+pub(crate) fn create_vault_request(
+    keys: &UserKeyPair,
+    user: Uuid,
+    vault: Uuid,
+    vk: &VaultKey,
+    wrapped_vk: Vec<u8>,
+) -> Result<CreateVaultRequest, HaloError> {
+    let public = keys.public();
+    let cak = VaultKey::generate();
+    let wrapped_cak = seal_cak(&public, vault, user, &cak).map_err(vault_error)?;
+    let now = std::time::SystemTime::now()
+        .duration_since(std::time::UNIX_EPOCH)
+        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
+    let unsigned = genesis_entry(
+        vault,
+        now,
+        user,
+        PublicKeys {
+            x25519: public.x25519,
+            ed25519: public.ed25519,
+        },
+        1,
+        commit_vault_key(vk, vault, 1),
+        2,
+        commit_cak(&cak, vault, 2),
+    );
+    let message = unsigned.signing_message().map_err(log_error)?;
+    let genesis = unsigned
+        .into_signed(keys.sign(&message))
+        .map_err(log_error)?;
+    Ok(CreateVaultRequest {
+        id: vault,
+        genesis: Blob(genesis.to_bytes().to_vec()),
+        wrapped_vk: Blob(wrapped_vk),
+        wrapped_cak: Blob(wrapped_cak),
+    })
+}
+
+/// The server-side record of `keys`' public halves, wrapped by placeholders:
+/// enough for the server to accept their genesis and list them.
+#[cfg(test)]
+pub(crate) fn placeholder_key_pair(keys: &UserKeyPair) -> KeyPair {
+    let public = keys.public();
+    KeyPair {
+        public_x25519: Blob(public.x25519.to_vec()),
+        public_ed25519: Blob(public.ed25519.to_vec()),
+        wrapped_by_passphrase: Blob(vec![3; 120]),
+        wrapped_by_recovery: Blob(vec![4; 120]),
+    }
+}
+
+fn log_error(err: halo_vault_log::LogError) -> HaloError {
+    HaloError::invalid(&format!("Couldn't build the vault's membership log: {err}"))
+}
+
 const ACCOUNTS_FILE: &str = "servers.json";
 const ACCOUNTS_VERSION: u32 = 1;
 
@@ -1092,14 +1155,8 @@ impl ServerAccount {
         let (vault, user) = (Uuid::new_v4(), self.shared.user_id());
         let vk = VaultKey::generate();
         let grant = seal_vault_key(&public, vault, user, &vk).map_err(vault_error)?;
-        let request = CreateVaultRequest {
-            id: vault,
-            // Real genesis entries arrive with the shared-vault client; the
-            // server ignores both until then.
-            genesis: Blob(Vec::new()),
-            wrapped_vk: Blob(grant.clone()),
-            wrapped_cak: Blob(Vec::new()),
-        };
+        let request =
+            create_vault_request(&self.shared.keys_copy()?, user, vault, &vk, grant.clone())?;
         self.shared.call(|api, access| {
             let request = request.clone();
             async move { api.create_vault(&access, &request).await }
@@ -1818,16 +1875,16 @@ mod tests {
             .unwrap();
         let forged = Uuid::new_v4();
         let public = a.shared.keys_public().unwrap();
-        let grant =
-            seal_vault_key(&public, forged, a.shared.user_id(), &VaultKey::generate()).unwrap();
-        let request = CreateVaultRequest {
-            id: forged,
-            // Real genesis entries arrive with the shared-vault client; the
-            // server ignores both until then.
-            genesis: Blob(Vec::new()),
-            wrapped_vk: Blob(grant),
-            wrapped_cak: Blob(Vec::new()),
-        };
+        let (user, other_vk) = (a.shared.user_id(), VaultKey::generate());
+        let grant = seal_vault_key(&public, forged, user, &other_vk).unwrap();
+        let request = create_vault_request(
+            &a.shared.keys_copy().unwrap(),
+            user,
+            forged,
+            &other_vk,
+            grant,
+        )
+        .unwrap();
         a.shared
             .call(|api, access| {
                 let request = request.clone();
diff --git a/crates/ffi/src/server_move.rs b/crates/ffi/src/server_move.rs
index d020cbfd13441117088b15318251d657400c1f13..ea7f1415d00d5ec53614ca2b1d4e397d35f64a9d 100644
--- a/crates/ffi/src/server_move.rs
+++ b/crates/ffi/src/server_move.rs
@@ -22,9 +22,7 @@ use std::sync::Arc;
 
 use halo_core_store::RecordRow;
 use halo_core_vault::{open_vault_key, seal_vault_key, VaultKey};
-use halo_server_api::{
-    Blob, CreateVaultRequest, ErrorCode, PushRequest, PushResult, RecordIn, MAX_BATCH_RECORDS,
-};
+use halo_server_api::{Blob, ErrorCode, PushRequest, PushResult, RecordIn, MAX_BATCH_RECORDS};
 use halo_sync_http::{ClientError, ServerUrl};
 use serde::{Deserialize, Serialize};
 use uuid::Uuid;
@@ -32,7 +30,9 @@ use uuid::Uuid;
 use crate::error::{ErrorKind, HaloError};
 use crate::halo_core::{ChangeSet, HaloCore, Phase};
 use crate::registry::{VaultEntry, VaultKind};
-use crate::server_account::{from_client, ServerAccount};
+#[cfg(test)]
+use crate::server_account::placeholder_key_pair;
+use crate::server_account::{create_vault_request, from_client, ServerAccount};
 use crate::sync::{META_MOVED_TO, META_SERVER_MOVE};
 
 /// Set on the device that moved the vault, until "Delete iCloud Copy".
@@ -207,14 +207,13 @@ impl ServerAccount {
         grant: &[u8],
         vk: &VaultKey,
     ) -> Result<bool, HaloError> {
-        let request = CreateVaultRequest {
-            id: vault,
-            // Real genesis entries arrive with the shared-vault client; the
-            // server ignores both until then.
-            genesis: Blob(Vec::new()),
-            wrapped_vk: Blob(grant.to_vec()),
-            wrapped_cak: Blob(Vec::new()),
-        };
+        let request = create_vault_request(
+            &self.keys_copy()?,
+            self.user_id(),
+            vault,
+            vk,
+            grant.to_vec(),
+        )?;
         let created = self.call_raw(|api, access| {
             let request = request.clone();
             async move { api.create_vault(&access, &request).await }
@@ -697,21 +696,17 @@ mod tests {
         b.unlock_key_pair("pw".into()).unwrap();
         let (other_entry, other) = icloud_vault(&phone, 1);
         let other_id = other.header_vault_id().unwrap();
-        let grant = seal_vault_key(
-            &b.keys_public().unwrap(),
-            other_id,
+        let other_vk = VaultKey::generate();
+        let grant =
+            seal_vault_key(&b.keys_public().unwrap(), other_id, b.user_id(), &other_vk).unwrap();
+        let request = create_vault_request(
+            &b.keys_copy().unwrap(),
             b.user_id(),
-            &VaultKey::generate(),
+            other_id,
+            &other_vk,
+            grant,
         )
         .unwrap();
-        let request = CreateVaultRequest {
-            id: other_id,
-            // Real genesis entries arrive with the shared-vault client; the
-            // server ignores both until then.
-            genesis: Blob(Vec::new()),
-            wrapped_vk: Blob(grant),
-            wrapped_cak: Blob(Vec::new()),
-        };
         b.call(|api, access| {
             let request = request.clone();
             async move { api.create_vault(&access, &request).await }
@@ -859,18 +854,18 @@ mod tests {
                 },
             }))
             .unwrap();
-        h.admin(api.create_vault(
-            &signed.access,
-            &CreateVaultRequest {
-                id: vault,
-                // Real genesis entries arrive with the shared-vault client; the
-                // server ignores both until then.
-                genesis: Blob(Vec::new()),
-                wrapped_vk: Blob(vec![1; 80]),
-                wrapped_cak: Blob(Vec::new()),
-            },
-        ))
+        let bobs_keys = halo_core_vault::UserKeyPair::generate();
+        h.admin(api.put_key_pair(&signed.access, &placeholder_key_pair(&bobs_keys)))
+            .unwrap();
+        let request = create_vault_request(
+            &bobs_keys,
+            signed.user_id,
+            vault,
+            &VaultKey::generate(),
+            vec![1; 80],
+        )
         .unwrap();
+        h.admin(api.create_vault(&signed.access, &request)).unwrap();
         let err = a.move_vault_to_server(entry.id.clone()).unwrap_err();
         assert_eq!(err.kind(), ErrorKind::Invalid);
         assert!(err.to_string().contains("already has a vault"));
diff --git a/crates/ffi/src/server_vault.rs b/crates/ffi/src/server_vault.rs
index c190450bb57e4f9eb1b0a15eda1216f103884156..157fe81cfecda57b01cc32f9d7818e3c31723ac8 100644
--- a/crates/ffi/src/server_vault.rs
+++ b/crates/ffi/src/server_vault.rs
@@ -352,10 +352,11 @@ impl Engine for ServerEngine {
 #[cfg(test)]
 mod tests {
     use super::*;
+    use crate::server_account::{create_vault_request, placeholder_key_pair};
     use crate::{ErrorKind, Position, VaultState};
     use halo_core_vault::{seal_vault_key, KdfParams};
     use halo_server::testing::TestServer;
-    use halo_server_api::{Blob, CreateVaultRequest, DeviceInfo, SignInRequest};
+    use halo_server_api::{DeviceInfo, SignInRequest};
     use halo_sync_http::{pull, push, ApiClient, ServerUrl, Session, TokenSink};
 
     fn open(dir: &std::path::Path) -> Arc<HaloCore> {
@@ -486,18 +487,10 @@ mod tests {
         let (vault, vk) = (Uuid::new_v4(), VaultKey::generate());
         let (_da, a, grant) = server_core(&keys, vault, ada.id, &vk);
         let access = rt.block_on(mac.access()).unwrap();
-        rt.block_on(api.create_vault(
-            &access,
-            &CreateVaultRequest {
-                id: vault,
-                // Real genesis entries arrive with the shared-vault client; the
-                // server ignores both until then.
-                genesis: Blob(Vec::new()),
-                wrapped_vk: Blob(grant),
-                wrapped_cak: Blob(Vec::new()),
-            },
-        ))
-        .unwrap();
+        rt.block_on(api.put_key_pair(&access, &placeholder_key_pair(&keys)))
+            .unwrap();
+        let request = create_vault_request(&keys, ada.id, vault, &vk, grant).unwrap();
+        rt.block_on(api.create_vault(&access, &request)).unwrap();
         let sa = a.clone().sync();
         sa.enable_server("test#ada").unwrap();
         let folder = a.create_folder(None, "Lab".into(), Position::End).unwrap();
diff --git a/crates/server-api/src/lib.rs b/crates/server-api/src/lib.rs
index cee5cae0ae899e988103426ef8076af087314299..a17ec5642e6c6d558537194ddde1c648d04e4955 100644
--- a/crates/server-api/src/lib.rs
+++ b/crates/server-api/src/lib.rs
@@ -23,7 +23,7 @@ pub use members::{
     AppendLogRequest, AppendLogResponse, CommitRotationRequest, CommitRotationResponse, GrantKeys,
     LeaveRequest, LogQuery, LogResponse, MemberOut, MembersResponse, PersonalKeyRequest,
     StageRequest, StagedRecord, StartRotationRequest, StartRotationResponse, UserOut, UsersQuery,
-    UsersResponse,
+    UsersResponse, MAX_LOG_BYTES, MAX_LOG_ENTRIES,
 };
 pub use stream::{SignOutReason, StreamAuth, StreamEvent};
 pub use vaults::{
diff --git a/crates/server-api/src/members.rs b/crates/server-api/src/members.rs
index 8d8da6409c60fc133367a5ee2e7d7f3c00939cfa..279b146b425f6c6c352561c08a4e2995ae61536c 100644
--- a/crates/server-api/src/members.rs
+++ b/crates/server-api/src/members.rs
@@ -6,6 +6,15 @@ use uuid::Uuid;
 
 use crate::{Blob, LogHead, Role, Scope, SealedCk};
 
+/// The most entries a vault's membership log may hold. An append that would
+/// pass it is refused with `log_invalid` ("the member log is full").
+pub const MAX_LOG_ENTRIES: usize = 10_000;
+
+/// The most bytes (the sum of the encoded entries) a vault's membership log
+/// may hold, 64 MiB. An append that would pass it is refused like one that
+/// passes [`MAX_LOG_ENTRIES`].
+pub const MAX_LOG_BYTES: usize = 64 * 1024 * 1024;
+
 /// One user found by `GET /users?q=`: enough to add them to a vault.
 #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
 pub struct UserOut {
diff --git a/crates/server/Cargo.toml b/crates/server/Cargo.toml
index 0d3bf9cd8248ecc2356b5e33a7ec7cfff8528dc7..d2dbf3a334d6cff7f67f3bda5835968d18df9967 100644
--- a/crates/server/Cargo.toml
+++ b/crates/server/Cargo.toml
@@ -48,6 +48,7 @@ tokio-tungstenite.workspace = true
 futures-util.workspace = true
 rcgen.workspace = true
 halo-tls.workspace = true
+halo-core-vault.workspace = true
 
 [lints]
 workspace = true
diff --git a/crates/server/src/api/error.rs b/crates/server/src/api/error.rs
index 36d9bb254a156ed68e71c4ee7f6bc51f14d4038a..e68d4ffc87597d1f0995f89717bf9d6af2c0aa05 100644
--- a/crates/server/src/api/error.rs
+++ b/crates/server/src/api/error.rs
@@ -44,7 +44,16 @@ impl Failure {
 }
 
 impl From<StoreError> for Failure {
+    /// A busy or locked database is `unavailable` (503): try again. A full
+    /// membership log is `log_invalid`. Everything else is a server fault.
     fn from(err: StoreError) -> Self {
+        if err.is_busy() {
+            tracing::warn!("database busy: {err}");
+            return Failure::new(ErrorCode::Unavailable, "the database is busy; try again");
+        }
+        if matches!(err, StoreError::LogFull) {
+            return Failure::new(ErrorCode::LogInvalid, err.to_string());
+        }
         tracing::error!("store error: {err}");
         Failure::internal()
     }
@@ -64,3 +73,34 @@ impl IntoResponse for Failure {
         response
     }
 }
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    fn sqlite(code: i32) -> StoreError {
+        StoreError::Sql(rusqlite::Error::SqliteFailure(
+            rusqlite::ffi::Error::new(code),
+            None,
+        ))
+    }
+
+    #[test]
+    fn busy_and_locked_databases_are_unavailable_not_internal() {
+        for code in [rusqlite::ffi::SQLITE_BUSY, rusqlite::ffi::SQLITE_LOCKED] {
+            let failure = Failure::from(sqlite(code));
+            assert_eq!(failure.code(), ErrorCode::Unavailable);
+            assert_eq!(failure.0.code.http_status(), 503);
+        }
+        // Another failure stays a server fault.
+        let failure = Failure::from(sqlite(rusqlite::ffi::SQLITE_CORRUPT));
+        assert_eq!(failure.code(), ErrorCode::Internal);
+    }
+
+    #[test]
+    fn a_full_log_is_log_invalid_with_its_message() {
+        let failure = Failure::from(StoreError::LogFull);
+        assert_eq!(failure.code(), ErrorCode::LogInvalid);
+        assert_eq!(failure.0.message, "the member log is full");
+    }
+}
diff --git a/crates/server/src/api/members.rs b/crates/server/src/api/members.rs
new file mode 100644
index 0000000000000000000000000000000000000000..b90fbe5b2116c7c856a574f78cb85209eaadd100
--- /dev/null
+++ b/crates/server/src/api/members.rs
@@ -0,0 +1,602 @@
+//! `GET /users`, `GET /vaults/{v}/log`, `GET /vaults/{v}/members`,
+//! `POST /vaults/{v}/log`, `POST /vaults/{v}/leave` and
+//! `PUT /vaults/{v}/me/personal-key` (spec §4.6, §5.2, §6.2), plus the genesis
+//! checks `POST /vaults` shares with the legacy genesis.
+//!
+//! Every append replays the stored log with `halo-vault-log` and applies the
+//! new entry to it, then updates the grants in the same transaction so the
+//! log and the grants never disagree.
+
+use axum::extract::rejection::QueryRejection;
+use axum::extract::{Path, Query, State};
+use axum::http::StatusCode;
+use axum::Json;
+use halo_server_api as api;
+use halo_server_api::{ApiError, ErrorCode};
+use halo_vault_log as vlog;
+use halo_vault_log::{EntryBody, LogEntry, LogError, LogState, PublicKeys};
+use rusqlite::{Connection, Transaction, TransactionBehavior};
+use uuid::Uuid;
+
+use super::auth::MAX_WRAPPED_KEY;
+use super::extract::{ApiJson, Authed};
+use super::vaults::{no_vault, vault_id};
+use super::Failure;
+use crate::store::{self, GrantRow, NewGrant, StoredHead};
+use crate::{AppState, StoreError};
+
+/// The API role for a log role. The one place the two enums are converted.
+pub(super) fn role_from_log(role: vlog::Role) -> api::Role {
+    match role {
+        vlog::Role::Viewer => api::Role::Viewer,
+        vlog::Role::Editor => api::Role::Editor,
+        vlog::Role::Manager => api::Role::Manager,
+    }
+}
+
+/// The API scope for a log scope. The one place the two enums are converted.
+pub(super) fn scope_from_log(scope: &vlog::Scope) -> api::Scope {
+    match scope {
+        vlog::Scope::All => api::Scope::All,
+        vlog::Scope::None => api::Scope::None,
+        vlog::Scope::Selected(ids) => api::Scope::Selected(ids.clone()),
+    }
+}
+
+/// A log error as the API reports it: `NoManager` is `last_manager`, every
+/// other error `log_invalid` naming it.
+fn log_failure(err: LogError) -> Failure {
+    match err {
+        LogError::NoManager => Failure::new(
+            ErrorCode::LastManager,
+            "the vault would be left without a manager",
+        ),
+        other => Failure::new(ErrorCode::LogInvalid, other.to_string()),
+    }
+}
+
+fn log_conflict(head: StoredHead) -> Failure {
+    Failure(ApiError {
+        log_head: Some(Box::new(api::LogHead {
+            seq: head.seq,
+            hash: head.hash.to_vec().into(),
+        })),
+        ..ApiError::new(
+            ErrorCode::LogConflict,
+            "the entry doesn't follow the log's head; fetch the log and redo it",
+        )
+    })
+}
+
+fn forbidden(message: &str) -> Failure {
+    Failure::new(ErrorCode::Forbidden, message)
+}
+
+fn decode_entry(blob: &api::Blob) -> Result<LogEntry, Failure> {
+    LogEntry::from_bytes(blob.as_bytes()).map_err(log_failure)
+}
+
+/// The vault's stored log, decoded. A stored entry that no longer decodes is
+/// a server fault, not the caller's.
+fn stored_log(conn: &Connection, vault_id: Uuid) -> Result<Vec<LogEntry>, Failure> {
+    store::load_log(conn, vault_id)?
+        .iter()
+        .map(|bytes| LogEntry::from_bytes(bytes))
+        .collect::<Result<_, _>>()
+        .map_err(|err| {
+            tracing::error!("stored log of {vault_id} doesn't decode: {err}");
+            Failure::internal()
+        })
+}
+
+/// Fails with `key_mismatch` unless `keys` are the server's keys for `user`.
+fn check_keys(conn: &Connection, user: Uuid, keys: &PublicKeys) -> Result<(), Failure> {
+    let stored = store::get_key_pair(conn, user)?;
+    let same = stored.is_some_and(|pair| {
+        pair.public_x25519 == keys.x25519 && pair.public_ed25519 == keys.ed25519
+    });
+    if same {
+        Ok(())
+    } else {
+        Err(Failure::new(
+            ErrorCode::KeyMismatch,
+            format!("the public keys for {user} are not the ones the server holds"),
+        ))
+    }
+}
+
+/// The genesis rules shared by `POST /vaults` (`cak_key_id` 2) and the legacy
+/// genesis through `POST /log` (`cak_key_id` 1): this vault, the caller as
+/// creator and signer, `key_id` 1, a verifying signature, and the creator's
+/// keys equal to the server's.
+pub(super) fn check_genesis(
+    conn: &Connection,
+    vault_id: Uuid,
+    caller: Uuid,
+    entry: &LogEntry,
+    cak_key_id: u32,
+) -> Result<(), Failure> {
+    let EntryBody::Genesis {
+        creator,
+        keys,
+        key_id,
+        cak_key_id: genesis_cak,
+        ..
+    } = entry.body()
+    else {
+        return Err(Failure::new(
+            ErrorCode::LogInvalid,
+            "the entry is not a genesis",
+        ));
+    };
+    let wrong = |message: String| Failure::new(ErrorCode::LogInvalid, message);
+    if entry.vault_id() != vault_id {
+        return Err(wrong("the genesis belongs to another vault".into()));
+    }
+    if *creator != caller || entry.signer() != caller {
+        return Err(wrong(
+            "the genesis must be created and signed by you".into(),
+        ));
+    }
+    if *key_id != 1 || *genesis_cak != cak_key_id {
+        return Err(wrong(format!(
+            "the genesis must use key_id 1 and cak_key_id {cak_key_id}"
+        )));
+    }
+    LogState::from_genesis(entry).map_err(log_failure)?;
+    check_keys(conn, caller, keys)
+}
+
+/// A sealed key within the size every wrapped key obeys.
+fn sealed(blob: &api::Blob, what: &str) -> Result<Vec<u8>, Failure> {
+    if blob.is_empty() || blob.len() > MAX_WRAPPED_KEY {
+        return Err(Failure::bad_request(format!(
+            "{what} must be 1-{MAX_WRAPPED_KEY} bytes"
+        )));
+    }
+    Ok(blob.as_bytes().to_vec())
+}
+
+/// The keys a member holds after an add or change: those `grant` brings
+/// plus, for a change, those they already `held` and still need.
+///
+/// - Scope All needs a CAK once the vault's is no longer derived
+///   (`cak_key_id` 2 or more), and none before.
+/// - Selected needs a credential key for each id of the scope, exactly one
+///   per id; none for an id outside it.
+/// - None needs nothing.
+///
+/// Anything a scope doesn't need and `grant` still carries is refused.
+fn build_keys(
+    scope: &vlog::Scope,
+    cak_key_id: u32,
+    grant: Option<&api::GrantKeys>,
+    held: Option<&GrantRow>,
+) -> Result<store::GrantKeys, Failure> {
+    let given_cak = grant.and_then(|g| g.wrapped_cak.as_ref());
+    let given_cks = grant.map_or(&[][..], |g| &g.wrapped_cks[..]);
+    let wrapped_cak = if matches!(scope, vlog::Scope::All) && cak_key_id >= 2 {
+        match (given_cak, held.and_then(|h| h.wrapped_cak.as_ref())) {
+            (Some(new), _) => Some(sealed(new, "wrapped_cak")?),
+            (None, Some(old)) => Some(old.clone()),
+            (None, None) => return Err(Failure::bad_request("the grant needs a wrapped_cak")),
+        }
+    } else if given_cak.is_some() {
+        return Err(Failure::bad_request(
+            "wrapped_cak is only for scope All once the CAK is no longer derived",
+        ));
+    } else {
+        None
+    };
+    let mut wrapped_cks = Vec::new();
+    match scope {
+        vlog::Scope::Selected(ids) => {
+            if let Some(extra) = given_cks.iter().find(|c| !ids.contains(&c.credential_id)) {
+                return Err(Failure::bad_request(format!(
+                    "a credential key for {} is outside the scope",
+                    extra.credential_id
+                )));
+            }
+            for id in ids {
+                let mut given = given_cks.iter().filter(|c| c.credential_id == *id);
+                let sealed_ck = match (given.next(), given.next()) {
+                    (Some(_), Some(_)) => {
+                        return Err(Failure::bad_request(format!(
+                            "two credential keys for {id}"
+                        )))
+                    }
+                    (Some(new), None) => sealed(&new.sealed, "a sealed credential key")?,
+                    (None, None) => held
+                        .and_then(|h| h.wrapped_cks.iter().find(|(ck, _)| ck == id))
+                        .map(|(_, old)| old.clone())
+                        .ok_or_else(|| {
+                            Failure::bad_request(format!(
+                                "the grant needs a credential key for {id}"
+                            ))
+                        })?,
+                    (None, Some(_)) => unreachable!("an iterator never yields after None"),
+                };
+                wrapped_cks.push((*id, sealed_ck));
+            }
+        }
+        _ if !given_cks.is_empty() => {
+            return Err(Failure::bad_request(
+                "credential keys are only for a Selected scope",
+            ))
+        }
+        _ => {}
+    }
+    Ok(store::GrantKeys {
+        wrapped_cak,
+        wrapped_cks,
+    })
+}
+
+/// While the CAK is derived from the vault key (`cak_key_id` 1), giving
+/// anyone less than every credential can't be done without a rotation.
+fn check_derived_cak(cak_key_id: u32, scope: &vlog::Scope) -> Result<(), Failure> {
+    if cak_key_id == 1 && !matches!(scope, vlog::Scope::All) {
+        return Err(Failure::new(
+            ErrorCode::RotationRequired,
+            "the credentials key is still derived from the vault key: rotate first",
+        ));
+    }
+    Ok(())
+}
+
+/// What an appended entry changed, for the pokes after the commit.
+struct Appended {
+    head: StoredHead,
+    rotation_due: bool,
+    /// The members after the change.
+    members: Vec<Uuid>,
+    /// Whoever lost access.
+    gone: Option<Uuid>,
+}
+
+fn finish(
+    tx: &Transaction<'_>,
+    vault_id: Uuid,
+    entry: &LogEntry,
+    gone: Option<Uuid>,
+    now: i64,
+) -> Result<Appended, Failure> {
+    let head = store::append_log(tx, vault_id, std::slice::from_ref(entry), now)?;
+    let vault = store::get_vault(tx, vault_id)?.ok_or_else(no_vault)?;
+    Ok(Appended {
+        head,
+        rotation_due: vault.rotation_due.is_some(),
+        members: store::vault_members(tx, vault_id)?,
+        gone,
+    })
+}
+
+/// The first entry of a legacy vault's log (spec §6.2): only the owner's
+/// genesis, committing to the VK as key 1 and the derived CAK as key 1.
+fn append_genesis(
+    tx: &Transaction<'_>,
+    vault_id: Uuid,
+    owner: Uuid,
+    caller: Uuid,
+    entry: &LogEntry,
+    now: i64,
+) -> Result<Appended, Failure> {
+    if !matches!(entry.body(), EntryBody::Genesis { .. }) {
+        return Err(Failure::new(
+            ErrorCode::LogMissing,
+            "this vault has no membership log yet; post its genesis first",
+        ));
+    }
+    if owner != caller {
+        return Err(forbidden("only the owner can start this vault's log"));
+    }
+    check_genesis(tx, vault_id, caller, entry, 1)?;
+    finish(tx, vault_id, entry, None, now)
+}
+
+/// Appends `entry` for `caller` and applies it to the grants.
+fn append_entry(
+    tx: &Transaction<'_>,
+    vault_id: Uuid,
+    caller: Uuid,
+    entry: &LogEntry,
+    grant: Option<&api::GrantKeys>,
+    now: i64,
+) -> Result<Appended, Failure> {
+    let vault = store::get_vault(tx, vault_id)?
+        .filter(|v| v.deleted_at.is_none())
+        .ok_or_else(no_vault)?;
+    if store::grant_for(tx, vault_id, caller)?.is_none() {
+        return Err(no_vault());
+    }
+    if entry.signer() != caller {
+        return Err(forbidden("entries must be signed by you"));
+    }
+    let stored = stored_log(tx, vault_id)?;
+    let Some(last) = stored.last() else {
+        return append_genesis(tx, vault_id, vault.owner_id, caller, entry, now);
+    };
+    let head = StoredHead {
+        seq: last.seq(),
+        hash: last.hash(),
+    };
+    if entry.unsigned().prev_hash != head.hash {
+        return Err(log_conflict(head));
+    }
+    let mut state = vlog::replay(vault_id, &stored).map_err(|err| {
+        tracing::error!("stored log of {vault_id} doesn't replay: {err}");
+        Failure::internal()
+    })?;
+    let leaving = matches!(entry.body(), EntryBody::Remove { user } if *user == caller);
+    if !state.is_manager(caller) && !leaving {
+        return Err(forbidden("only a manager can change the members"));
+    }
+    if let EntryBody::Add { user, keys, .. } = entry.body() {
+        check_keys(tx, *user, keys)?;
+    }
+    let before = match entry.body() {
+        EntryBody::Change { user, .. } => state.member(*user).cloned(),
+        _ => None,
+    };
+    state.apply(entry).map_err(log_failure)?;
+
+    let mut gone = None;
+    match entry.body() {
+        EntryBody::Add {
+            user, role, scope, ..
+        } => {
+            if store::get_user(tx, *user)?.is_some_and(|u| u.disabled) {
+                return Err(Failure::bad_request("that user is disabled"));
+            }
+            check_derived_cak(state.cak_key_id, scope)?;
+            let grant = grant
+                .filter(|g| g.user_id == *user)
+                .ok_or_else(|| Failure::bad_request("an add needs that member's sealed keys"))?;
+            store::insert_grant(
+                tx,
+                vault_id,
+                &NewGrant {
+                    user_id: *user,
+                    role: role_from_log(*role),
+                    scope: scope_from_log(scope),
+                    key_id: state.key_id,
+                    cak_key_id: state.cak_key_id,
+                    wrapped_vk: sealed(&grant.wrapped_vk, "wrapped_vk")?,
+                    keys: build_keys(scope, state.cak_key_id, Some(grant), None)?,
+                },
+                now,
+            )?;
+        }
+        EntryBody::Change {
+            user, role, scope, ..
+        } => {
+            check_derived_cak(state.cak_key_id, scope)?;
+            let held = store::grant_for(tx, vault_id, *user)?.ok_or_else(|| {
+                Failure::new(ErrorCode::NotAMember, "that member has no access to change")
+            })?;
+            let grant = match grant {
+                Some(g) if g.user_id != *user => {
+                    return Err(Failure::bad_request("the grant is for another member"))
+                }
+                other => other,
+            };
+            let keys = build_keys(scope, state.cak_key_id, grant, Some(&held))?;
+            store::update_grant(
+                tx,
+                vault_id,
+                *user,
+                role_from_log(*role),
+                &scope_from_log(scope),
+                &keys,
+            )?;
+            if before.is_some_and(|old| old.scope.narrowed_by(scope)) {
+                store::set_rotation_due(tx, vault_id, now)?;
+            }
+        }
+        EntryBody::Remove { user } => {
+            store::delete_grant(tx, vault_id, *user)?;
+            store::delete_overlays(tx, vault_id, *user)?;
+            store::set_rotation_due(tx, vault_id, now)?;
+            gone = Some(*user);
+        }
+        EntryBody::Genesis { .. } | EntryBody::Rotate { .. } => {
+            return Err(Failure::new(
+                ErrorCode::LogInvalid,
+                "rotations are committed through /rotations",
+            ))
+        }
+    }
+    finish(tx, vault_id, entry, gone, now)
+}
+
+async fn run_append(
+    state: &AppState,
+    auth: Authed,
+    vault_id: Uuid,
+    entry: LogEntry,
+    grant: Option<api::GrantKeys>,
+) -> Result<StoredHeadAndDue, Failure> {
+    let now = state.now();
+    let appended = state
+        .db()
+        .run(move |conn| -> Result<Appended, Failure> {
+            let tx = conn
+                .transaction_with_behavior(TransactionBehavior::Immediate)
+                .map_err(StoreError::from)?;
+            let appended = append_entry(&tx, vault_id, auth.user_id, &entry, grant.as_ref(), now)?;
+            tx.commit().map_err(StoreError::from)?;
+            Ok(appended)
+        })
+        .await?;
+    state.members_changed(vault_id, &appended.members);
+    if let Some(user) = appended.gone {
+        state.vault_gone(vault_id, &[user]);
+    }
+    Ok(StoredHeadAndDue {
+        head: appended.head,
+        rotation_due: appended.rotation_due,
+    })
+}
+
+struct StoredHeadAndDue {
+    head: StoredHead,
+    rotation_due: bool,
+}
+
+/// `POST /vaults/{v}/log`: a `genesis` (legacy vaults), `add`, `change` or
+/// `remove` signed by the caller, with the subject's sealed keys for an add
+/// or a widening change. 409 `log_conflict` (with `log_head`) when it doesn't
+/// follow the head, 409 `log_missing` before a genesis, 400 `log_invalid`
+/// when it doesn't replay, 409 `last_manager`, `key_mismatch` and
+/// `rotation_required` as documented on those codes.
+pub async fn append(
+    State(state): State<AppState>,
+    auth: Authed,
+    Path(raw): Path<String>,
+    ApiJson(req): ApiJson<api::AppendLogRequest>,
+) -> Result<Json<api::AppendLogResponse>, Failure> {
+    let id = vault_id(&raw)?;
+    let entry = decode_entry(&req.entry)?;
+    let done = run_append(&state, auth, id, entry, req.grant).await?;
+    Ok(Json(api::AppendLogResponse {
+        head: api::LogHead {
+            seq: done.head.seq,
+            hash: done.head.hash.to_vec().into(),
+        },
+        rotation_due: done.rotation_due,
+    }))
+}
+
+/// `POST /vaults/{v}/leave`: the caller's own signed `remove`.
+pub async fn leave(
+    State(state): State<AppState>,
+    auth: Authed,
+    Path(raw): Path<String>,
+    ApiJson(req): ApiJson<api::LeaveRequest>,
+) -> Result<StatusCode, Failure> {
+    let id = vault_id(&raw)?;
+    let entry = decode_entry(&req.entry)?;
+    if !matches!(entry.body(), EntryBody::Remove { user } if *user == auth.user_id) {
+        return Err(Failure::bad_request("a leave entry must remove yourself"));
+    }
+    run_append(&state, auth, id, entry, None).await?;
+    Ok(StatusCode::NO_CONTENT)
+}
+
+/// `GET /vaults/{v}/log?after=`: the entries after `seq`, oldest first.
+pub async fn log(
+    State(state): State<AppState>,
+    auth: Authed,
+    Path(raw): Path<String>,
+    query: Result<Query<api::LogQuery>, QueryRejection>,
+) -> Result<Json<api::LogResponse>, Failure> {
+    let id = vault_id(&raw)?;
+    let Query(query) = query.map_err(|e| Failure::bad_request(e.body_text()))?;
+    let entries = state
+        .db()
+        .run(move |conn| -> Result<Vec<Vec<u8>>, Failure> {
+            let tx = conn.transaction().map_err(StoreError::from)?;
+            if store::grant_for(&tx, id, auth.user_id)?.is_none() {
+                return Err(no_vault());
+            }
+            Ok(store::load_log_after(&tx, id, query.after)?)
+        })
+        .await?;
+    Ok(Json(api::LogResponse {
+        entries: entries.into_iter().map(Into::into).collect(),
+    }))
+}
+
+/// `GET /vaults/{v}/members`: any member sees everyone, including members an
+/// administrator removed whose rotation is pending.
+pub async fn members(
+    State(state): State<AppState>,
+    auth: Authed,
+    Path(raw): Path<String>,
+) -> Result<Json<api::MembersResponse>, Failure> {
+    let id = vault_id(&raw)?;
+    let response = state
+        .db()
+        .run(move |conn| -> Result<api::MembersResponse, Failure> {
+            let tx = conn.transaction().map_err(StoreError::from)?;
+            if store::grant_for(&tx, id, auth.user_id)?.is_none() {
+                return Err(no_vault());
+            }
+            let vault = store::get_vault(&tx, id)?.ok_or_else(no_vault)?;
+            let members = store::list_members(&tx, id)?
+                .into_iter()
+                .map(|m| api::MemberOut {
+                    user_id: m.user_id,
+                    username: m.username,
+                    role: m.role,
+                    scope: m.scope,
+                    admin_removed: m.admin_removed,
+                    added_at: m.added_at,
+                })
+                .collect();
+            Ok(api::MembersResponse {
+                members,
+                rotation_due: vault.rotation_due.is_some(),
+                key_id: vault.key_id,
+            })
+        })
+        .await?;
+    Ok(Json(response))
+}
+
+/// `PUT /vaults/{v}/me/personal-key`: stores the caller's Personal Key for
+/// this vault, once. 409 `personal_key_exists` after that.
+pub async fn personal_key(
+    State(state): State<AppState>,
+    auth: Authed,
+    Path(raw): Path<String>,
+    ApiJson(req): ApiJson<api::PersonalKeyRequest>,
+) -> Result<StatusCode, Failure> {
+    let id = vault_id(&raw)?;
+    let wrapped = sealed(&req.wrapped_pk, "wrapped_pk")?;
+    state
+        .db()
+        .run(move |conn| -> Result<(), Failure> {
+            let tx = conn
+                .transaction_with_behavior(TransactionBehavior::Immediate)
+                .map_err(StoreError::from)?;
+            if store::grant_for(&tx, id, auth.user_id)?.is_none() {
+                return Err(no_vault());
+            }
+            if !store::set_personal_key(&tx, id, auth.user_id, &wrapped)? {
+                return Err(Failure::new(
+                    ErrorCode::PersonalKeyExists,
+                    "a personal key is already set for this vault",
+                ));
+            }
+            tx.commit().map_err(StoreError::from)?;
+            Ok(())
+        })
+        .await?;
+    Ok(StatusCode::NO_CONTENT)
+}
+
+/// `GET /users?q=`: users with a key pair who aren't disabled and whose
+/// username starts with `q`, for the member picker.
+pub async fn users(
+    State(state): State<AppState>,
+    _auth: Authed,
+    query: Result<Query<api::UsersQuery>, QueryRejection>,
+) -> Result<Json<api::UsersResponse>, Failure> {
+    let Query(query) = query.map_err(|e| Failure::bad_request(e.body_text()))?;
+    let found = state
+        .db()
+        .run(move |conn| store::search_users(conn, &query.q))
+        .await?;
+    Ok(Json(api::UsersResponse {
+        users: found
+            .into_iter()
+            .map(|u| api::UserOut {
+                id: u.id,
+                username: u.username,
+                public_x25519: u.public_x25519.into(),
+                public_ed25519: u.public_ed25519.into(),
+            })
+            .collect(),
+    }))
+}
diff --git a/crates/server/src/api/mod.rs b/crates/server/src/api/mod.rs
index 9cade9502cd8fe1dbbffb40891f7bdde33c85904..3b58d520be0481e4cec8f36cf75a60a3aa91eea0 100644
--- a/crates/server/src/api/mod.rs
+++ b/crates/server/src/api/mod.rs
@@ -4,13 +4,14 @@
 mod auth;
 mod error;
 pub mod extract;
+mod members;
 pub mod stream;
 mod vaults;
 
 use axum::extract::{DefaultBodyLimit, State};
 use axum::http::{HeaderName, HeaderValue, StatusCode};
 use axum::response::{IntoResponse, Response};
-use axum::routing::{delete, get, patch, post};
+use axum::routing::{delete, get, patch, post, put};
 use axum::Router;
 use halo_server_api::{ErrorCode, API_VERSION, MAX_BODY_BYTES};
 
@@ -30,10 +31,21 @@ fn api_routes() -> Router<AppState> {
         .route("/me/keypair", get(auth::get_keypair).put(auth::put_keypair))
         .route("/me/keypair/passphrase", post(auth::update_passphrase))
         .route("/stream", get(stream::stream))
+        .route("/users", get(members::users))
         .route("/vaults", get(vaults::list).post(vaults::create))
         .route("/vaults/{vault}", delete(vaults::delete))
         .route("/vaults/{vault}/changes", get(vaults::changes))
         .route("/vaults/{vault}/records", post(vaults::push))
+        .route(
+            "/vaults/{vault}/log",
+            get(members::log).post(members::append),
+        )
+        .route("/vaults/{vault}/members", get(members::members))
+        .route("/vaults/{vault}/leave", post(members::leave))
+        .route(
+            "/vaults/{vault}/me/personal-key",
+            put(members::personal_key),
+        )
 }
 
 /// The whole app. Equivalent to `app_with(state, Router::new())`.
diff --git a/crates/server/src/api/vaults.rs b/crates/server/src/api/vaults.rs
index f773030b35c65524b9b050c929186e12bf9cea77..3ce8c7f0d8ede0e47c38d50321180a99b988f7a3 100644
--- a/crates/server/src/api/vaults.rs
+++ b/crates/server/src/api/vaults.rs
@@ -9,11 +9,13 @@ use halo_server_api::{
     PushRequest, PushResponse, SealedCk, VaultList, VaultSummary, MAX_BATCH_RECORDS,
     MAX_CHANGES_LIMIT,
 };
+use halo_vault_log::LogEntry;
 use rusqlite::TransactionBehavior;
 use uuid::Uuid;
 
 use super::auth::MAX_WRAPPED_KEY;
 use super::extract::{ApiJson, Authed};
+use super::members::check_genesis;
 use super::Failure;
 use crate::store::{self, CreateVault, GrantRow, Vault};
 use crate::{AppState, StoreError};
@@ -53,11 +55,11 @@ fn summary(vault: Vault, grant: GrantRow) -> VaultSummary {
 }
 
 /// A vault id from the path; anything unparsable is simply not found.
-fn vault_id(raw: &str) -> Result<Uuid, Failure> {
+pub(super) fn vault_id(raw: &str) -> Result<Uuid, Failure> {
     Uuid::parse_str(raw).map_err(|_| Failure::not_found())
 }
 
-fn no_vault() -> Failure {
+pub(super) fn no_vault() -> Failure {
     Failure::new(ErrorCode::NotFound, "no such vault")
 }
 
@@ -75,7 +77,9 @@ pub async fn list(State(state): State<AppState>, auth: Authed) -> Result<Json<Va
 /// `POST /vaults`: creates the vault with my self-grant (Manager, All), or
 /// re-creates one of my deleted vaults under the same id. 409
 /// `vault_exists` (with my vault in the body) if I already have it live,
-/// 409 `vault_id_unavailable` if the id is someone else's.
+/// 409 `vault_id_unavailable` if the id is someone else's. The genesis must
+/// be the caller's, for this vault, `key_id` 1 and `cak_key_id` 2, signed,
+/// with the caller's own public keys (409 `key_mismatch` otherwise).
 pub async fn create(
     State(state): State<AppState>,
     auth: Authed,
@@ -86,17 +90,32 @@ pub async fn create(
             "wrapped_vk must be 1-{MAX_WRAPPED_KEY} bytes"
         )));
     }
+    if req.wrapped_cak.is_empty() || req.wrapped_cak.len() > MAX_WRAPPED_KEY {
+        return Err(Failure::bad_request(format!(
+            "wrapped_cak must be 1-{MAX_WRAPPED_KEY} bytes"
+        )));
+    }
+    let genesis = LogEntry::from_bytes(req.genesis.as_bytes())
+        .map_err(|err| Failure::new(ErrorCode::LogInvalid, err.to_string()))?;
     let now = state.now();
     let (outcome, existing) = state
         .db()
         .run(
-            move |conn| -> Result<(CreateVault, Option<VaultSummary>), StoreError> {
-                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
-                let outcome =
-                    store::create_vault(&tx, req.id, auth.user_id, req.wrapped_vk.as_bytes(), now)?;
+            move |conn| -> Result<(CreateVault, Option<VaultSummary>), Failure> {
+                let tx = conn
+                    .transaction_with_behavior(TransactionBehavior::Immediate)
+                    .map_err(StoreError::from)?;
+                check_genesis(&tx, req.id, auth.user_id, &genesis, 2)?;
+                let outcome = store::create_vault_with_genesis(
+                    &tx,
+                    &genesis,
+                    req.wrapped_vk.as_bytes(),
+                    req.wrapped_cak.as_bytes(),
+                    now,
+                )?;
                 let vault = store::get_vault(&tx, req.id)?;
                 let grant = store::grant_for(&tx, req.id, auth.user_id)?;
-                tx.commit()?;
+                tx.commit().map_err(StoreError::from)?;
                 Ok((outcome, vault.zip(grant).map(|(v, g)| summary(v, g))))
             },
         )
diff --git a/crates/server/src/error.rs b/crates/server/src/error.rs
index 27244c3afdc3e2959d9a092cbda1e1604615b8fb..5825a48e04bd4c652a6f5240e6c4c16c01eb0764 100644
--- a/crates/server/src/error.rs
+++ b/crates/server/src/error.rs
@@ -22,6 +22,8 @@ pub enum StoreError {
     InvalidSetting(&'static str),
     #[error("a log entry doesn't extend the stored log")]
     LogOutOfOrder,
+    #[error("the member log is full")]
+    LogFull,
     #[error("corrupt row: {0}")]
     Corrupt(&'static str),
     #[error("database worker failed: {0}")]
@@ -34,6 +36,21 @@ pub enum StoreError {
     DatabaseInUse,
 }
 
+impl StoreError {
+    /// Whether SQLite gave up waiting for another connection (busy or
+    /// locked): a moment later the same request may succeed.
+    pub fn is_busy(&self) -> bool {
+        matches!(
+            self,
+            StoreError::Sql(rusqlite::Error::SqliteFailure(err, _))
+                if matches!(
+                    err.code,
+                    rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
+                )
+        )
+    }
+}
+
 /// Errors loading `config.toml`.
 #[derive(Debug, thiserror::Error)]
 pub enum ConfigError {
diff --git a/crates/server/src/state.rs b/crates/server/src/state.rs
index 772e885f4e83a757bc5aeb28d1d4619ef1b886ff..df33a70ff13abec69a3aab4a256c69be2930bccd 100644
--- a/crates/server/src/state.rs
+++ b/crates/server/src/state.rs
@@ -153,6 +153,16 @@ impl AppState {
         );
     }
 
+    /// Tells the members' streams the vault's member list changed.
+    pub fn members_changed(&self, vault_id: Uuid, members: &[Uuid]) {
+        self.inner.hub.notify_users(
+            members,
+            &StreamEvent::MembersChanged {
+                members_changed: vault_id,
+            },
+        );
+    }
+
     /// Tells the members' streams the vault is gone.
     pub fn vault_gone(&self, vault_id: Uuid, members: &[Uuid]) {
         self.inner.hub.notify_users(
diff --git a/crates/server/src/store/log.rs b/crates/server/src/store/log.rs
index 9fe865b854c7ac9baa42aa8ebca775cac71a23d4..8bed1bf2ccae4f9bb9866268c568cdad930bf859 100644
--- a/crates/server/src/store/log.rs
+++ b/crates/server/src/store/log.rs
@@ -1,6 +1,7 @@
 //! A vault's membership log: the signed entries (opaque to everything but
 //! `halo-vault-log`) in `seq` order, and the head kept on the vault row.
 
+use halo_server_api::{MAX_LOG_BYTES, MAX_LOG_ENTRIES};
 use halo_vault_log::{Hash, LogEntry, GENESIS_PREV_HASH};
 use rusqlite::{params, Connection, OptionalExtension};
 use uuid::Uuid;
@@ -52,6 +53,26 @@ pub fn log_head(conn: &Connection, vault_id: Uuid) -> Result<Option<StoredHead>,
     }
 }
 
+/// How many entries the vault's log holds.
+pub fn log_len(conn: &Connection, vault_id: Uuid) -> Result<u64, StoreError> {
+    let count: i64 = conn.query_row(
+        "SELECT COUNT(*) FROM vault_log WHERE vault_id = ?1",
+        [vault_id],
+        |row| row.get(0),
+    )?;
+    Ok(u64::try_from(count).unwrap_or(0))
+}
+
+/// The total size of the vault's stored entries.
+fn log_bytes(conn: &Connection, vault_id: Uuid) -> Result<u64, StoreError> {
+    let bytes: i64 = conn.query_row(
+        "SELECT COALESCE(SUM(LENGTH(bytes)), 0) FROM vault_log WHERE vault_id = ?1",
+        [vault_id],
+        |row| row.get(0),
+    )?;
+    Ok(u64::try_from(bytes).unwrap_or(0))
+}
+
 /// Every entry of the vault's log, oldest first.
 pub fn load_log(conn: &Connection, vault_id: Uuid) -> Result<Vec<Vec<u8>>, StoreError> {
     load_log_after(conn, vault_id, None)
@@ -75,6 +96,8 @@ pub fn load_log_after(
 /// Appends entries, in order, and moves the head. Each must belong to the
 /// vault and extend the head: the next `seq` (0 for a genesis into an empty
 /// log) chained to the head's hash; otherwise [`StoreError::LogOutOfOrder`].
+/// Refuses with [`StoreError::LogFull`] an append that would take the log
+/// past [`MAX_LOG_ENTRIES`] entries or [`MAX_LOG_BYTES`] bytes.
 /// This is the storage invariant only: callers replay the entries first.
 /// Run inside the transaction that also changes the grants.
 pub fn append_log(
@@ -84,6 +107,12 @@ pub fn append_log(
     now: i64,
 ) -> Result<StoredHead, StoreError> {
     let mut head = log_head(conn, vault_id)?;
+    let added: u64 = entries.iter().map(|e| e.to_bytes().len() as u64).sum();
+    if log_len(conn, vault_id)?.saturating_add(entries.len() as u64) > MAX_LOG_ENTRIES as u64
+        || log_bytes(conn, vault_id)?.saturating_add(added) > MAX_LOG_BYTES as u64
+    {
+        return Err(StoreError::LogFull);
+    }
     for entry in entries {
         let (next_seq, prev_hash) = head.map_or((0, GENESIS_PREV_HASH), |h| (h.seq + 1, h.hash));
         if entry.vault_id() != vault_id
@@ -175,6 +204,63 @@ mod tests {
         assert_eq!((signer, kind.as_str()), (ada, "add"));
     }
 
+    /// Fills the log's table past `seq` with rows the head ignores.
+    fn pad(conn: &Connection, vault: Uuid, rows: u64, bytes: usize) {
+        for i in 0..rows {
+            conn.execute(
+                "INSERT INTO vault_log (vault_id, seq, bytes, signer, kind, created_at)
+                 VALUES (?1, ?2, zeroblob(?3), ?4, 'add', 0)",
+                params![vault, 1_000_000 + i as i64, bytes as i64, Uuid::nil()],
+            )
+            .unwrap();
+        }
+    }
+
+    #[test]
+    fn a_log_may_not_pass_its_entry_count() {
+        let (conn, vault, ada) = setup();
+        let g = genesis(vault, ada);
+        let a = add(&g, ada, Uuid::new_v4());
+        // Room for the genesis and one more, then nothing.
+        pad(&conn, vault, MAX_LOG_ENTRIES as u64 - 2, 1);
+        append_log(&conn, vault, std::slice::from_ref(&g), 1).unwrap();
+        assert_eq!(log_len(&conn, vault).unwrap(), MAX_LOG_ENTRIES as u64 - 1);
+        append_log(&conn, vault, std::slice::from_ref(&a), 1).unwrap();
+        assert_eq!(log_len(&conn, vault).unwrap(), MAX_LOG_ENTRIES as u64);
+        let b = add(&a, ada, Uuid::new_v4());
+        let full = append_log(&conn, vault, std::slice::from_ref(&b), 1);
+        assert!(matches!(full, Err(StoreError::LogFull)), "{full:?}");
+        assert_eq!(log_head(&conn, vault).unwrap().unwrap().seq, 1);
+        assert_eq!(log_len(&conn, vault).unwrap(), MAX_LOG_ENTRIES as u64);
+    }
+
+    #[test]
+    fn a_batch_that_would_pass_the_entry_count_is_refused_whole() {
+        let (conn, vault, ada) = setup();
+        let g = genesis(vault, ada);
+        let a = add(&g, ada, Uuid::new_v4());
+        pad(&conn, vault, MAX_LOG_ENTRIES as u64 - 1, 1);
+        let full = append_log(&conn, vault, &[g, a], 1);
+        assert!(matches!(full, Err(StoreError::LogFull)), "{full:?}");
+        assert_eq!(log_head(&conn, vault).unwrap(), None);
+    }
+
+    #[test]
+    fn a_log_may_not_pass_its_byte_size() {
+        let (conn, vault, ada) = setup();
+        let g = genesis(vault, ada);
+        let a = add(&g, ada, Uuid::new_v4());
+        let size = g.to_bytes().len() + a.to_bytes().len();
+        // Exactly full after both entries is fine; one byte more is not.
+        pad(&conn, vault, 1, MAX_LOG_BYTES - size);
+        append_log(&conn, vault, std::slice::from_ref(&g), 1).unwrap();
+        append_log(&conn, vault, std::slice::from_ref(&a), 1).unwrap();
+        assert_eq!(log_bytes(&conn, vault).unwrap(), MAX_LOG_BYTES as u64);
+        let b = add(&a, ada, Uuid::new_v4());
+        let full = append_log(&conn, vault, std::slice::from_ref(&b), 1);
+        assert!(matches!(full, Err(StoreError::LogFull)), "{full:?}");
+    }
+
     #[test]
     fn several_entries_append_together() {
         let (conn, vault, ada) = setup();
diff --git a/crates/server/tests/admin.rs b/crates/server/tests/admin.rs
index e1b03be043613c35fda0042620d657f0d78d61cd..5ef6d3491316964c904a5541409f43e3de8e43c5 100644
--- a/crates/server/tests/admin.rs
+++ b/crates/server/tests/admin.rs
@@ -2,14 +2,12 @@
 
 mod common;
 
-use common::{client, expect_error, sign_in};
+use common::{client, create_vault_response, expect_error, sign_in};
 use halo_server::admin::{self, AdminError, SetupTarget, VaultDisposition};
 use halo_server::store::ServerSettings;
 use halo_server::testing::{TestServer, TestUser};
 use halo_server::StoreError;
-use halo_server_api::{
-    Blob, CreateVaultRequest, ErrorCode, SignInResponse, SignOutReason, StreamEvent,
-};
+use halo_server_api::{ErrorCode, SignInResponse, SignOutReason, StreamEvent};
 use halo_server_auth::{totp_at, TotpSecret, INVITE_TTL_SECS};
 use tokio_tungstenite::tungstenite::Message;
 use uuid::Uuid;
@@ -29,18 +27,7 @@ fn token_of(url: &str) -> &str {
 
 async fn new_vault(server: &TestServer, session: &SignInResponse) -> Uuid {
     let id = Uuid::new_v4();
-    let resp = client()
-        .post(server.api("/vaults"))
-        .bearer_auth(&session.access)
-        .json(&CreateVaultRequest {
-            id,
-            genesis: Blob(Vec::new()),
-            wrapped_vk: Blob(vec![1; 32]),
-            wrapped_cak: Blob(Vec::new()),
-        })
-        .send()
-        .await
-        .unwrap();
+    let resp = create_vault_response(server, session, id).await;
     assert_eq!(resp.status(), 201);
     id
 }
diff --git a/crates/server/tests/api_members.rs b/crates/server/tests/api_members.rs
new file mode 100644
index 0000000000000000000000000000000000000000..fc4f5c9737d213b9ab6e2d47774b948c21aa3141
--- /dev/null
+++ b/crates/server/tests/api_members.rs
@@ -0,0 +1,1113 @@
+//! The membership log, members, users, leave and personal-key endpoints, and
+//! `POST /vaults` with its genesis, against an in-process server.
+
+mod common;
+
+use common::shared::{assert_quiet, grant_keys, next_event, open_stream, Account};
+use common::{create_vault_response, expect_error, genesis_for, keys_for, log_keys, sign_entry};
+use halo_core_vault::UserKeyPair;
+use halo_server::store;
+use halo_server::testing::TestServer;
+use halo_server::StoreError;
+use halo_server_api::{Blob, CreateVaultRequest, ErrorCode, StreamEvent};
+use halo_vault_log::{genesis_entry, EntryBody, LogEntry, Role, Scope};
+use uuid::Uuid;
+
+const C1: Uuid = Uuid::from_u128(0xc1);
+const C2: Uuid = Uuid::from_u128(0xc2);
+const C3: Uuid = Uuid::from_u128(0xc3);
+
+/// Ada and bob, and ada's server vault (genesis with `cak_key_id` 2).
+async fn setup() -> (TestServer, Account, Account, Uuid) {
+    let server = TestServer::start().await;
+    let ada = Account::new(&server, "ada").await;
+    let bob = Account::new(&server, "bob").await;
+    let vault = Uuid::new_v4();
+    ada.create_vault(&server, vault).await;
+    (server, ada, bob, vault)
+}
+
+/// Ada adds `user` with the keys the scope needs (a CAK for All, a
+/// credential key per selected id).
+async fn add(ada: &Account, vault: Uuid, user: &Account, role: Role, scope: Scope) {
+    let grant = match &scope {
+        Scope::All => grant_keys(user.id(), true, &[]),
+        Scope::None => grant_keys(user.id(), false, &[]),
+        Scope::Selected(ids) => grant_keys(user.id(), false, ids),
+    };
+    let body = ada.add_body(vault, user, role, scope);
+    ada.append_ok(vault, body, Some(grant)).await;
+}
+
+/// A legacy (slice 2) vault of ada's with a genesis not yet posted.
+async fn legacy() -> (TestServer, Account, Account, Uuid) {
+    let server = TestServer::start().await;
+    let ada = Account::new(&server, "ada").await;
+    let bob = Account::new(&server, "bob").await;
+    let vault = Uuid::new_v4();
+    ada.create_legacy_vault(&server, vault).await;
+    (server, ada, bob, vault)
+}
+
+async fn grant_of(account: &Account, vault: Uuid) -> halo_server_api::Grant {
+    let list = account.vaults().await;
+    list.vaults
+        .into_iter()
+        .find(|v| v.id == vault)
+        .expect("the vault is listed")
+        .grant
+}
+
+async fn rotation_due(account: &Account, vault: Uuid) -> bool {
+    account.members(vault).await.rotation_due
+}
+
+// ---- GET /users
+
+#[tokio::test]
+async fn user_search_lists_users_with_keys_by_prefix() {
+    let (server, ada, bob, _) = setup().await;
+    Account::new(&server, "Bobby").await;
+    let off = Account::new(&server, "bozo").await;
+    server.add_user("bo-keyless", "password-1").await;
+    let off_id = off.id();
+    server
+        .state
+        .db()
+        .run_blocking(move |conn| -> Result<bool, StoreError> {
+            store::set_disabled(conn, off_id, true)
+        })
+        .unwrap();
+
+    let found = ada.search("bo").await;
+    let names: Vec<&str> = found.iter().map(|u| u.username.as_str()).collect();
+    assert_eq!(names, ["bob", "Bobby"]);
+    assert_eq!(found[0].id, bob.id());
+    let public = keys_for(bob.id()).public();
+    assert_eq!(found[0].public_x25519, Blob(public.x25519.to_vec()));
+    assert_eq!(found[0].public_ed25519, Blob(public.ed25519.to_vec()));
+    assert_eq!(ada.search("BOB").await.len(), 2);
+    assert!(ada.search("zz").await.is_empty());
+    // An empty prefix lists everyone with keys, who isn't disabled.
+    assert_eq!(ada.search("").await.len(), 3);
+
+    let resp = reqwest::get(server.api("/users?q=b")).await.unwrap();
+    expect_error(resp, 401, ErrorCode::Unauthorized).await;
+    expect_error(ada.get("/users").await, 400, ErrorCode::BadRequest).await;
+}
+
+// ---- POST /vaults with a genesis
+
+fn genesis_with(
+    signing: &UserKeyPair,
+    creator: Uuid,
+    vault: Uuid,
+    key_id: u32,
+    cak_key_id: u32,
+) -> LogEntry {
+    sign_entry(
+        signing,
+        genesis_entry(
+            vault,
+            1_700_000_000,
+            creator,
+            log_keys(signing),
+            key_id,
+            [1; 32],
+            cak_key_id,
+            [2; 32],
+        ),
+    )
+}
+
+async fn create_with(
+    account: &Account,
+    id: Uuid,
+    genesis: Vec<u8>,
+    cak: Vec<u8>,
+) -> reqwest::Response {
+    account
+        .post(
+            "/vaults",
+            &CreateVaultRequest {
+                id,
+                genesis: Blob(genesis),
+                wrapped_vk: Blob(vec![1; 32]),
+                wrapped_cak: Blob(cak),
+            },
+        )
+        .await
+}
+
+#[tokio::test]
+async fn creating_a_vault_stores_its_genesis_and_keys() {
+    let (server, ada, _, _) = setup().await;
+    let id = Uuid::new_v4();
+    let created = ada.create_vault(&server, id).await;
+    assert_eq!(created.grant.key_id, 1);
+    assert_eq!(created.grant.cak_key_id, 2);
+    assert_eq!(created.grant.wrapped_cak, Some(Blob(vec![2; 32])));
+    let log = ada.log(id).await;
+    assert_eq!(log, [genesis_for(ada.id(), id, 2)]);
+    let head = created.log_head.unwrap();
+    assert_eq!((head.seq, head.hash.as_bytes()), (0, &log[0].hash()[..]));
+    assert!(!created.rotation_due);
+}
+
+#[tokio::test]
+async fn a_genesis_that_breaks_a_rule_creates_nothing() {
+    let (server, ada, bob, _) = setup().await;
+    let (a, b) = (ada.id(), bob.id());
+    let id = Uuid::new_v4();
+    let mine = |key_id, cak| {
+        genesis_with(&ada.keys, a, id, key_id, cak)
+            .to_bytes()
+            .to_vec()
+    };
+    let cak = vec![2; 32];
+
+    // Someone else's genesis, another vault's, wrong key generations.
+    let theirs = genesis_with(&bob.keys, b, id, 1, 2).to_bytes().to_vec();
+    for genesis in [
+        theirs,
+        genesis_with(&ada.keys, a, Uuid::new_v4(), 1, 2)
+            .to_bytes()
+            .to_vec(),
+        mine(2, 2),
+        mine(1, 1),
+        mine(1, 3),
+        Vec::new(),
+        b"not an entry".to_vec(),
+    ] {
+        let resp = create_with(&ada, id, genesis, cak.clone()).await;
+        expect_error(resp, 400, ErrorCode::LogInvalid).await;
+    }
+    // A signature that doesn't verify.
+    let mut forged = mine(1, 2);
+    *forged.last_mut().unwrap() ^= 1;
+    expect_error(
+        create_with(&ada, id, forged, cak.clone()).await,
+        400,
+        ErrorCode::LogInvalid,
+    )
+    .await;
+    // The CAK is required.
+    expect_error(
+        create_with(&ada, id, mine(1, 2), Vec::new()).await,
+        400,
+        ErrorCode::BadRequest,
+    )
+    .await;
+    // Keys that aren't the server's for the caller.
+    let stranger = UserKeyPair::generate();
+    let resp = create_with(
+        &ada,
+        id,
+        genesis_with(&stranger, a, id, 1, 2).to_bytes().to_vec(),
+        cak.clone(),
+    )
+    .await;
+    expect_error(resp, 409, ErrorCode::KeyMismatch).await;
+    // No key pair on the server at all.
+    let user = server.add_user("cy", "password-1").await;
+    let cy = common::sign_in(&server, &user).await;
+    let resp = create_vault_response_without_keys(&server, &cy, id).await;
+    expect_error(resp, 409, ErrorCode::KeyMismatch).await;
+    assert!(ada.vaults().await.vaults.iter().all(|v| v.id != id));
+}
+
+/// `POST /vaults` for a user who never uploaded a key pair.
+async fn create_vault_response_without_keys(
+    server: &TestServer,
+    session: &halo_server_api::SignInResponse,
+    id: Uuid,
+) -> reqwest::Response {
+    common::client()
+        .post(server.api("/vaults"))
+        .bearer_auth(&session.access)
+        .json(&CreateVaultRequest {
+            id,
+            genesis: Blob(genesis_for(session.user_id, id, 2).to_bytes().to_vec()),
+            wrapped_vk: Blob(vec![1; 32]),
+            wrapped_cak: Blob(vec![2; 32]),
+        })
+        .send()
+        .await
+        .unwrap()
+}
+
+#[tokio::test]
+async fn creating_the_same_vault_again_still_reports_it_exists() {
+    let (server, ada, _, vault) = setup().await;
+    let resp = create_vault_response(&server, &ada.session, vault).await;
+    expect_error(resp, 409, ErrorCode::VaultExists).await;
+}
+
+// ---- GET /vaults/{v}/log and /members
+
+#[tokio::test]
+async fn the_log_is_served_to_members_after_a_seq() {
+    let (server, ada, bob, vault) = setup().await;
+    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
+    assert_eq!(ada.log(vault).await.len(), 2);
+    let resp = bob.get(&format!("/vaults/{vault}/log?after=0")).await;
+    let after: halo_server_api::LogResponse = resp.json().await.unwrap();
+    assert_eq!(after.entries.len(), 1);
+    assert_eq!(
+        after.entries[0].as_bytes(),
+        ada.log(vault).await[1].to_bytes()
+    );
+    let resp = bob.get(&format!("/vaults/{vault}/log?after=1")).await;
+    let none: halo_server_api::LogResponse = resp.json().await.unwrap();
+    assert!(none.entries.is_empty());
+
+    let cy = Account::new(&server, "cy").await;
+    for path in ["log", "members"] {
+        let resp = cy.get(&format!("/vaults/{vault}/{path}")).await;
+        expect_error(resp, 404, ErrorCode::NotFound).await;
+    }
+}
+
+#[tokio::test]
+async fn members_lists_everyone_to_any_member() {
+    let (server, ada, bob, vault) = setup().await;
+    add(&ada, vault, &bob, Role::Viewer, Scope::All).await;
+    let seen = bob.members(vault).await;
+    assert_eq!((seen.key_id, seen.rotation_due), (1, false));
+    let rows: Vec<_> = seen
+        .members
+        .iter()
+        .map(|m| (m.username.as_str(), m.role, m.admin_removed))
+        .collect();
+    assert_eq!(
+        rows,
+        [
+            ("ada", halo_server_api::Role::Manager, false),
+            ("bob", halo_server_api::Role::Viewer, false)
+        ]
+    );
+    assert_eq!(seen.members[1].scope, halo_server_api::Scope::All);
+    assert_eq!(seen.members, ada.members(vault).await.members);
+
+    // An administrator-removed member still shows, flagged.
+    let (v, b) = (vault, bob.id());
+    server
+        .state
+        .db()
+        .run_blocking(move |conn| -> Result<bool, StoreError> {
+            store::mark_admin_removed(conn, v, b, 5)
+        })
+        .unwrap();
+    let seen = ada.members(vault).await;
+    assert!(seen
+        .members
+        .iter()
+        .any(|m| m.user_id == b && m.admin_removed));
+}
+
+// ---- POST /vaults/{v}/log: rules every entry obeys
+
+#[tokio::test]
+async fn adding_a_member_grants_them_the_vault() {
+    let (_server, ada, bob, vault) = setup().await;
+    let done = ada
+        .append_ok(
+            vault,
+            ada.add_body(vault, &bob, Role::Editor, Scope::All),
+            Some(grant_keys(bob.id(), true, &[])),
+        )
+        .await;
+    let log = ada.log(vault).await;
+    assert_eq!(done.head.seq, 1);
+    assert_eq!(done.head.hash.as_bytes(), &log[1].hash()[..]);
+    assert!(!done.rotation_due);
+
+    let grant = grant_of(&bob, vault).await;
+    assert_eq!(grant.role, halo_server_api::Role::Editor);
+    assert_eq!(grant.scope, halo_server_api::Scope::All);
+    assert_eq!((grant.key_id, grant.cak_key_id), (1, 2));
+    assert_eq!(grant.wrapped_vk, Blob(vec![11; 48]));
+    assert_eq!(grant.wrapped_cak, Some(Blob(vec![12; 48])));
+    let listed = bob.vaults().await.vaults.remove(0);
+    assert_eq!(listed.log_head.unwrap().seq, 1);
+    assert_eq!(ada.members(vault).await.members.len(), 2);
+}
+
+#[tokio::test]
+async fn an_add_needs_exactly_the_keys_its_scope_needs() {
+    let (_server, ada, bob, vault) = setup().await;
+    let body = |scope: Scope| ada.add_body(vault, &bob, Role::Editor, scope);
+    let bad = |resp| expect_error(resp, 400, ErrorCode::BadRequest);
+
+    // No grant, the wrong member's, an empty vault key.
+    bad(ada.append(vault, body(Scope::All), None).await).await;
+    let other = grant_keys(ada.id(), true, &[]);
+    bad(ada.append(vault, body(Scope::All), Some(other)).await).await;
+    let mut empty = grant_keys(bob.id(), true, &[]);
+    empty.wrapped_vk = Blob::default();
+    bad(ada.append(vault, body(Scope::All), Some(empty)).await).await;
+    // All needs the CAK (the vault's is no longer derived); None and
+    // Selected take none.
+    bad(ada
+        .append(
+            vault,
+            body(Scope::All),
+            Some(grant_keys(bob.id(), false, &[])),
+        )
+        .await)
+    .await;
+    bad(ada
+        .append(
+            vault,
+            body(Scope::None),
+            Some(grant_keys(bob.id(), true, &[])),
+        )
+        .await)
+    .await;
+    let selected = Scope::Selected(vec![C1, C2]);
+    bad(ada
+        .append(
+            vault,
+            body(selected.clone()),
+            Some(grant_keys(bob.id(), true, &[C1, C2])),
+        )
+        .await)
+    .await;
+    // Selected needs a key per id: missing, extra, or twice.
+    for cks in [vec![C1], vec![C1, C2, C3], vec![C1, C1, C2], vec![C1, C3]] {
+        bad(ada
+            .append(
+                vault,
+                body(selected.clone()),
+                Some(grant_keys(bob.id(), false, &cks)),
+            )
+            .await)
+        .await;
+    }
+    // None of those changed the log.
+    assert_eq!(ada.log(vault).await.len(), 1);
+
+    ada.append_ok(
+        vault,
+        body(selected),
+        Some(grant_keys(bob.id(), false, &[C2, C1])),
+    )
+    .await;
+    let grant = grant_of(&bob, vault).await;
+    assert_eq!(grant.wrapped_cak, None);
+    let ids: Vec<Uuid> = grant.wrapped_cks.iter().map(|c| c.credential_id).collect();
+    assert_eq!(ids, [C1, C2]);
+}
+
+#[tokio::test]
+async fn an_entry_must_follow_the_head_or_conflict() {
+    let (server, ada, bob, vault) = setup().await;
+    let cy = Account::new(&server, "cy").await;
+    let first = ada
+        .entry(vault, ada.add_body(vault, &bob, Role::Viewer, Scope::All))
+        .await;
+    let stale = ada
+        .entry(vault, ada.add_body(vault, &cy, Role::Viewer, Scope::All))
+        .await;
+    let resp = ada
+        .post_log(vault, &first, Some(grant_keys(bob.id(), true, &[])))
+        .await;
+    assert_eq!(resp.status(), 200);
+    let resp = ada
+        .post_log(vault, &stale, Some(grant_keys(cy.id(), true, &[])))
+        .await;
+    let err = expect_error(resp, 409, ErrorCode::LogConflict).await;
+    let head = err.log_head.expect("the body carries the head");
+    assert_eq!((head.seq, head.hash.as_bytes()), (1, &first.hash()[..]));
+    assert_eq!(ada.log(vault).await.len(), 2);
+    // Rebuilt on the new head, it goes through.
+    add(&ada, vault, &cy, Role::Viewer, Scope::All).await;
+    assert_eq!(ada.log(vault).await.len(), 3);
+}
+
+#[tokio::test]
+async fn entries_that_do_not_replay_are_invalid() {
+    let (_server, ada, bob, vault) = setup().await;
+    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
+    let grant = || Some(grant_keys(bob.id(), true, &[]));
+
+    // Already a member.
+    let resp = ada
+        .append(
+            vault,
+            ada.add_body(vault, &bob, Role::Editor, Scope::All),
+            grant(),
+        )
+        .await;
+    let err = expect_error(resp, 400, ErrorCode::LogInvalid).await;
+    assert!(err.message.contains("already a member"), "{}", err.message);
+    // A manager with a limited scope.
+    let resp = ada
+        .append(
+            vault,
+            Account::change_body(vault, bob.id(), Role::Manager, Scope::Selected(vec![C1])),
+            grant(),
+        )
+        .await;
+    expect_error(resp, 400, ErrorCode::LogInvalid).await;
+    // Someone who isn't a member.
+    let stranger = Uuid::new_v4();
+    let resp = ada
+        .append(vault, EntryBody::Remove { user: stranger }, None)
+        .await;
+    expect_error(resp, 400, ErrorCode::LogInvalid).await;
+    // A wrong sequence number on the right previous hash, and a bad signature.
+    let state = ada.state(vault).await;
+    let mut unsigned = state.next_entry(ada.id(), 0, EntryBody::Remove { user: bob.id() });
+    unsigned.seq += 5;
+    let skipped = sign_entry(&ada.keys, unsigned);
+    expect_error(
+        ada.post_log(vault, &skipped, None).await,
+        400,
+        ErrorCode::LogInvalid,
+    )
+    .await;
+    let unsigned = state.next_entry(ada.id(), 0, EntryBody::Remove { user: bob.id() });
+    let forged = sign_entry(&bob.keys, unsigned);
+    expect_error(
+        ada.post_log(vault, &forged, None).await,
+        400,
+        ErrorCode::LogInvalid,
+    )
+    .await;
+    // Garbage, and a rotation (those go through /rotations).
+    let resp = ada
+        .post(
+            &format!("/vaults/{vault}/log"),
+            &halo_server_api::AppendLogRequest {
+                entry: Blob(vec![1, 2, 3]),
+                grant: None,
+            },
+        )
+        .await;
+    expect_error(resp, 400, ErrorCode::LogInvalid).await;
+    let rotate = EntryBody::Rotate {
+        key_id: 2,
+        vk_commit: [3; 32],
+        cak_key_id: 3,
+        cak_commit: [4; 32],
+        members: Vec::new(),
+    };
+    let resp = ada.append(vault, rotate, None).await;
+    expect_error(resp, 400, ErrorCode::LogInvalid).await;
+    assert_eq!(ada.log(vault).await.len(), 2);
+}
+
+#[tokio::test]
+async fn only_the_signer_who_is_a_manager_may_append() {
+    let (server, ada, bob, vault) = setup().await;
+    let cy = Account::new(&server, "cy").await;
+    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
+
+    // Bob's entry, posted by ada: the signer must be the caller.
+    let by_bob = ada
+        .entry_by(
+            &bob,
+            vault,
+            bob.add_body(vault, &cy, Role::Viewer, Scope::All),
+        )
+        .await;
+    let resp = ada
+        .post_log(vault, &by_bob, Some(grant_keys(cy.id(), true, &[])))
+        .await;
+    expect_error(resp, 403, ErrorCode::Forbidden).await;
+    // Bob signing his own: not a manager.
+    let resp = bob
+        .post_log(vault, &by_bob, Some(grant_keys(cy.id(), true, &[])))
+        .await;
+    expect_error(resp, 403, ErrorCode::Forbidden).await;
+    // Cy isn't a member at all.
+    let by_cy = ada
+        .entry_by(&cy, vault, EntryBody::Remove { user: bob.id() })
+        .await;
+    assert_eq!(cy.post_log(vault, &by_cy, None).await.status(), 404);
+    assert_eq!(ada.log(vault).await.len(), 2);
+}
+
+#[tokio::test]
+async fn an_added_member_whose_keys_differ_from_the_servers_is_refused() {
+    let (_server, ada, bob, vault) = setup().await;
+    let swapped = EntryBody::Add {
+        user: bob.id(),
+        keys: log_keys(&UserKeyPair::generate()),
+        role: Role::Viewer,
+        scope: Scope::All,
+        ck_commits: Vec::new(),
+    };
+    let resp = ada
+        .append(vault, swapped, Some(grant_keys(bob.id(), true, &[])))
+        .await;
+    expect_error(resp, 409, ErrorCode::KeyMismatch).await;
+    // A user the server has no keys for.
+    let nobody = EntryBody::Add {
+        user: Uuid::new_v4(),
+        keys: log_keys(&bob.keys),
+        role: Role::Viewer,
+        scope: Scope::All,
+        ck_commits: Vec::new(),
+    };
+    let ghost = grant_keys(Uuid::nil(), true, &[]);
+    let resp = ada.append(vault, nobody, Some(ghost)).await;
+    expect_error(resp, 409, ErrorCode::KeyMismatch).await;
+    assert_eq!(ada.log(vault).await.len(), 1);
+}
+
+// ---- Genesis through /log (legacy vaults)
+
+#[tokio::test]
+async fn a_legacy_vault_needs_a_genesis_before_any_other_entry() {
+    let (_server, ada, bob, vault) = legacy().await;
+    assert_eq!(ada.vaults().await.vaults[0].log_head, None);
+    assert!(ada.log(vault).await.is_empty());
+    let add = ada.add_body(vault, &bob, Role::Viewer, Scope::All);
+    // There's no state to build entries on, so sign them by hand.
+    let unsigned = |body| halo_vault_log::UnsignedEntry {
+        vault_id: vault,
+        seq: 1,
+        prev_hash: [0; 32],
+        time: 0,
+        signer: ada.id(),
+        body,
+    };
+    for body in [add, EntryBody::Remove { user: bob.id() }] {
+        let entry = sign_entry(&ada.keys, unsigned(body));
+        let resp = ada
+            .post_log(vault, &entry, Some(grant_keys(bob.id(), false, &[])))
+            .await;
+        expect_error(resp, 409, ErrorCode::LogMissing).await;
+    }
+}
+
+#[tokio::test]
+async fn the_owner_starts_a_legacy_log_with_a_derived_cak_genesis() {
+    let (server, ada, bob, vault) = legacy().await;
+    // A member who isn't the owner can't.
+    let (v, b) = (vault, bob.id());
+    server
+        .state
+        .db()
+        .run_blocking(move |conn| -> Result<(), StoreError> {
+            store::insert_grant(
+                conn,
+                v,
+                &store::NewGrant {
+                    user_id: b,
+                    role: halo_server_api::Role::Manager,
+                    scope: halo_server_api::Scope::All,
+                    key_id: 1,
+                    cak_key_id: 1,
+                    wrapped_vk: vec![9; 32],
+                    keys: store::GrantKeys::default(),
+                },
+                1,
+            )
+        })
+        .unwrap();
+    let theirs = genesis_for(bob.id(), vault, 1);
+    expect_error(
+        bob.post_log(vault, &theirs, None).await,
+        403,
+        ErrorCode::Forbidden,
+    )
+    .await;
+    // The owner's must commit to the derived CAK (generation 1) and key 1.
+    let wrong_cak = genesis_for(ada.id(), vault, 2);
+    expect_error(
+        ada.post_log(vault, &wrong_cak, None).await,
+        400,
+        ErrorCode::LogInvalid,
+    )
+    .await;
+    let wrong_key = genesis_with(&ada.keys, ada.id(), vault, 2, 1);
+    expect_error(
+        ada.post_log(vault, &wrong_key, None).await,
+        400,
+        ErrorCode::LogInvalid,
+    )
+    .await;
+    let elsewhere = genesis_for(ada.id(), Uuid::new_v4(), 1);
+    expect_error(
+        ada.post_log(vault, &elsewhere, None).await,
+        400,
+        ErrorCode::LogInvalid,
+    )
+    .await;
+    let stranger = genesis_with(&UserKeyPair::generate(), ada.id(), vault, 1, 1);
+    expect_error(
+        ada.post_log(vault, &stranger, None).await,
+        409,
+        ErrorCode::KeyMismatch,
+    )
+    .await;
+    assert!(ada.log(vault).await.is_empty());
+
+    let genesis = genesis_for(ada.id(), vault, 1);
+    let done = ada
+        .post_log(vault, &genesis, None)
+        .await
+        .json::<halo_server_api::AppendLogResponse>()
+        .await
+        .unwrap();
+    assert_eq!(done.head.seq, 0);
+    assert_eq!(ada.log(vault).await, std::slice::from_ref(&genesis));
+    let grant = grant_of(&ada, vault).await;
+    assert_eq!((grant.key_id, grant.cak_key_id), (1, 1));
+    // Only into an empty log.
+    let resp = ada.post_log(vault, &genesis, None).await;
+    let err = expect_error(resp, 409, ErrorCode::LogConflict).await;
+    assert_eq!(err.log_head.unwrap().seq, 0);
+}
+
+#[tokio::test]
+async fn while_the_cak_is_derived_a_narrow_scope_needs_a_rotation() {
+    let (_server, ada, bob, vault) = legacy().await;
+    let genesis = genesis_for(ada.id(), vault, 1);
+    assert_eq!(ada.post_log(vault, &genesis, None).await.status(), 200);
+
+    for scope in [
+        Scope::None,
+        Scope::Selected(vec![C1]),
+        Scope::Selected(Vec::new()),
+    ] {
+        let body = ada.add_body(vault, &bob, Role::Viewer, scope.clone());
+        let cks: Vec<Uuid> = match &scope {
+            Scope::Selected(ids) => ids.clone(),
+            _ => Vec::new(),
+        };
+        let resp = ada
+            .append(vault, body, Some(grant_keys(bob.id(), false, &cks)))
+            .await;
+        expect_error(resp, 409, ErrorCode::RotationRequired).await;
+    }
+    // All is fine, with no CAK of its own (a derived one is never sent).
+    let body = ada.add_body(vault, &bob, Role::Editor, Scope::All);
+    let resp = ada
+        .append(vault, body.clone(), Some(grant_keys(bob.id(), true, &[])))
+        .await;
+    expect_error(resp, 400, ErrorCode::BadRequest).await;
+    ada.append_ok(vault, body, Some(grant_keys(bob.id(), false, &[])))
+        .await;
+    let grant = grant_of(&bob, vault).await;
+    assert_eq!((grant.cak_key_id, grant.wrapped_cak), (1, None));
+    // Narrowing him would need a rotation too.
+    for scope in [Scope::None, Scope::Selected(vec![C1])] {
+        let change = Account::change_body(vault, bob.id(), Role::Editor, scope);
+        let resp = ada
+            .append(vault, change, Some(grant_keys(bob.id(), false, &[C1])))
+            .await;
+        expect_error(resp, 409, ErrorCode::RotationRequired).await;
+    }
+    // A role change is not a narrowing.
+    let change = Account::change_body(vault, bob.id(), Role::Viewer, Scope::All);
+    ada.append_ok(vault, change, None).await;
+    assert!(!rotation_due(&ada, vault).await);
+}
+
+// ---- Change
+
+#[tokio::test]
+async fn a_role_only_change_touches_no_keys() {
+    let (_server, ada, bob, vault) = setup().await;
+    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
+    let before = grant_of(&bob, vault).await;
+    let change = Account::change_body(vault, bob.id(), Role::Viewer, Scope::All);
+    let done = ada.append_ok(vault, change, None).await;
+    assert!(!done.rotation_due);
+    let after = grant_of(&bob, vault).await;
+    assert_eq!(after.role, halo_server_api::Role::Viewer);
+    assert_eq!(
+        (after.wrapped_vk, after.wrapped_cak),
+        (before.wrapped_vk, before.wrapped_cak)
+    );
+    assert!(!rotation_due(&ada, vault).await);
+}
+
+#[tokio::test]
+async fn a_widening_change_needs_the_new_sealed_keys() {
+    let (_server, ada, bob, vault) = setup().await;
+    add(&ada, vault, &bob, Role::Viewer, Scope::Selected(vec![C1])).await;
+    let change = |role, scope| Account::change_body(vault, bob.id(), role, scope);
+
+    // Selected to more ids: the new id's key is needed (the held one isn't).
+    let more = Scope::Selected(vec![C1, C2]);
+    expect_error(
+        ada.append(vault, change(Role::Viewer, more.clone()), None)
+            .await,
+        400,
+        ErrorCode::BadRequest,
+    )
+    .await;
+    let done = ada
+        .append_ok(
+            vault,
+            change(Role::Viewer, more),
+            Some(grant_keys(bob.id(), false, &[C2])),
+        )
+        .await;
+    assert!(!done.rotation_due);
+    let ids: Vec<Uuid> = grant_of(&bob, vault)
+        .await
+        .wrapped_cks
+        .iter()
+        .map(|c| c.credential_id)
+        .collect();
+    assert_eq!(ids, [C1, C2]);
+
+    // Selected to All (and Manager): the CAK is needed.
+    expect_error(
+        ada.append(vault, change(Role::Editor, Scope::All), None)
+            .await,
+        400,
+        ErrorCode::BadRequest,
+    )
+    .await;
+    ada.append_ok(
+        vault,
+        change(Role::Manager, Scope::All),
+        Some(grant_keys(bob.id(), true, &[])),
+    )
+    .await;
+    let grant = grant_of(&bob, vault).await;
+    assert_eq!(grant.wrapped_cak, Some(Blob(vec![12; 48])));
+    assert!(grant.wrapped_cks.is_empty());
+    assert!(!rotation_due(&ada, vault).await);
+    // A Manager can't have a limited scope.
+    let resp = ada
+        .append(vault, change(Role::Manager, Scope::None), None)
+        .await;
+    expect_error(resp, 400, ErrorCode::LogInvalid).await;
+}
+
+#[tokio::test]
+async fn a_narrowing_change_drops_keys_and_asks_for_a_rotation() {
+    let (server, ada, bob, vault) = setup().await;
+    let cy = Account::new(&server, "cy").await;
+    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
+    add(
+        &ada,
+        vault,
+        &cy,
+        Role::Editor,
+        Scope::Selected(vec![C1, C2]),
+    )
+    .await;
+    assert!(!rotation_due(&ada, vault).await);
+
+    // All to None drops the CAK.
+    let to_none = Account::change_body(vault, bob.id(), Role::Editor, Scope::None);
+    let done = ada.append_ok(vault, to_none, None).await;
+    assert!(done.rotation_due);
+    let grant = grant_of(&bob, vault).await;
+    assert_eq!(grant.scope, halo_server_api::Scope::None);
+    assert_eq!(grant.wrapped_cak, None);
+    // Selected to fewer drops the dropped credential's key.
+    let fewer = Account::change_body(vault, cy.id(), Role::Editor, Scope::Selected(vec![C2]));
+    ada.append_ok(vault, fewer, None).await;
+    let ids: Vec<Uuid> = grant_of(&cy, vault)
+        .await
+        .wrapped_cks
+        .iter()
+        .map(|c| c.credential_id)
+        .collect();
+    assert_eq!(ids, [C2]);
+    assert!(rotation_due(&cy, vault).await);
+}
+
+#[tokio::test]
+async fn changing_a_non_member_is_refused() {
+    let (_server, ada, bob, vault) = setup().await;
+    let change = Account::change_body(vault, bob.id(), Role::Viewer, Scope::All);
+    expect_error(
+        ada.append(vault, change, None).await,
+        400,
+        ErrorCode::LogInvalid,
+    )
+    .await;
+}
+
+#[tokio::test]
+async fn adding_a_disabled_user_is_refused() {
+    let (server, ada, bob, vault) = setup().await;
+    let bob_id = bob.id();
+    server
+        .state
+        .db()
+        .run(move |conn| store::set_disabled(conn, bob_id, true))
+        .await
+        .unwrap();
+    let body = ada.add_body(vault, &bob, Role::Viewer, Scope::All);
+    let resp = ada
+        .append(vault, body, Some(grant_keys(bob.id(), true, &[])))
+        .await;
+    let err = expect_error(resp, 400, ErrorCode::BadRequest).await;
+    assert_eq!(err.message, "that user is disabled");
+    assert_eq!(ada.log(vault).await.len(), 1);
+    assert!(ada
+        .members(vault)
+        .await
+        .members
+        .iter()
+        .all(|m| m.user_id != bob.id()));
+}
+
+// ---- Remove, leave, the last Manager
+
+/// Bob (Editor, All) in ada's vault, with an overlay and a credential
+/// record of his and one of ada's in the vault's records.
+async fn vault_with_bob_and_overlays() -> (TestServer, Account, Account, Uuid) {
+    let (server, ada, bob, vault) = setup().await;
+    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
+    let (v, b, a) = (vault, bob.id(), ada.id());
+    server
+        .state
+        .db()
+        .run_blocking(move |conn| -> Result<(), StoreError> {
+            for (seq, id, rtype, owner) in [
+                (1, "bob-overlay", "overlay", Some(b)),
+                (2, "ada-overlay", "overlay", Some(a)),
+                (3, "shared", "host", None::<Uuid>),
+            ] {
+                conn.execute(
+                    "INSERT INTO records (vault_id, id, rtype, schema, seq, envelope, deleted,
+                                          updated_at, owner_id, key_id)
+                     VALUES (?1, ?2, ?3, 1, ?4, x'01', 0, 0, ?5, 1)",
+                    rusqlite::params![v, id, rtype, seq, owner],
+                )?;
+            }
+            Ok(())
+        })
+        .unwrap();
+    (server, ada, bob, vault)
+}
+
+fn record_ids(server: &TestServer, vault: Uuid) -> Vec<String> {
+    server
+        .state
+        .db()
+        .run_blocking(move |conn| -> Result<Vec<String>, StoreError> {
+            let mut stmt =
+                conn.prepare("SELECT id FROM records WHERE vault_id = ?1 ORDER BY id")?;
+            let rows = stmt.query_map([vault], |row| row.get(0))?;
+            Ok(rows.collect::<Result<_, _>>()?)
+        })
+        .unwrap()
+}
+
+#[tokio::test]
+async fn removing_a_member_ends_their_access_and_asks_for_a_rotation() {
+    let (server, ada, bob, vault) = vault_with_bob_and_overlays().await;
+    let mut ada_stream = open_stream(&server, &ada.session).await;
+    let mut bob_stream = open_stream(&server, &bob.session).await;
+
+    let done = ada
+        .append_ok(vault, EntryBody::Remove { user: bob.id() }, None)
+        .await;
+    assert!(done.rotation_due);
+    assert!(bob.vaults().await.vaults.is_empty());
+    expect_error(
+        bob.get(&format!("/vaults/{vault}/members")).await,
+        404,
+        ErrorCode::NotFound,
+    )
+    .await;
+    let members = ada.members(vault).await;
+    assert_eq!(members.members.len(), 1);
+    assert!(members.rotation_due);
+    // His overlay is gone; ada's overlay and the shared record stay.
+    assert_eq!(record_ids(&server, vault), ["ada-overlay", "shared"]);
+    assert_eq!(ada.log(vault).await.len(), 3);
+
+    assert_eq!(
+        next_event(&mut bob_stream).await,
+        Some(StreamEvent::VaultGone { vault_gone: vault })
+    );
+    assert_eq!(
+        next_event(&mut ada_stream).await,
+        Some(StreamEvent::MembersChanged {
+            members_changed: vault
+        })
+    );
+    assert_quiet(&mut bob_stream).await;
+}
+
+#[tokio::test]
+async fn leaving_removes_you_the_same_way() {
+    let (server, ada, bob, vault) = vault_with_bob_and_overlays().await;
+    let mut ada_stream = open_stream(&server, &ada.session).await;
+    let mut bob_stream = open_stream(&server, &bob.session).await;
+
+    let resp = bob.leave(vault).await;
+    assert_eq!(resp.status(), 204);
+    assert!(bob.vaults().await.vaults.is_empty());
+    assert!(rotation_due(&ada, vault).await);
+    assert_eq!(record_ids(&server, vault), ["ada-overlay", "shared"]);
+    let log = ada.log(vault).await;
+    assert!(matches!(
+        log[2].body(),
+        EntryBody::Remove { user } if *user == bob.id()
+    ));
+    assert_eq!(
+        next_event(&mut bob_stream).await,
+        Some(StreamEvent::VaultGone { vault_gone: vault })
+    );
+    assert_eq!(
+        next_event(&mut ada_stream).await,
+        Some(StreamEvent::MembersChanged {
+            members_changed: vault
+        })
+    );
+    // He's no longer a member.
+    let again = ada
+        .entry_by(&bob, vault, EntryBody::Remove { user: bob.id() })
+        .await;
+    let resp = bob
+        .post(
+            &format!("/vaults/{vault}/leave"),
+            &halo_server_api::LeaveRequest {
+                entry: Blob(again.to_bytes().to_vec()),
+            },
+        )
+        .await;
+    assert_eq!(resp.status(), 404);
+}
+
+#[tokio::test]
+async fn leave_takes_only_your_own_remove() {
+    let (_server, ada, bob, vault) = setup().await;
+    add(&ada, vault, &bob, Role::Viewer, Scope::All).await;
+    // Ada's entry removing bob isn't a leave.
+    let entry = ada.entry(vault, EntryBody::Remove { user: bob.id() }).await;
+    let resp = ada
+        .post(
+            &format!("/vaults/{vault}/leave"),
+            &halo_server_api::LeaveRequest {
+                entry: Blob(entry.to_bytes().to_vec()),
+            },
+        )
+        .await;
+    expect_error(resp, 400, ErrorCode::BadRequest).await;
+    // Neither is an entry that isn't a remove.
+    let entry = ada
+        .entry(
+            vault,
+            Account::change_body(vault, bob.id(), Role::Editor, Scope::All),
+        )
+        .await;
+    let resp = ada
+        .post(
+            &format!("/vaults/{vault}/leave"),
+            &halo_server_api::LeaveRequest {
+                entry: Blob(entry.to_bytes().to_vec()),
+            },
+        )
+        .await;
+    expect_error(resp, 400, ErrorCode::BadRequest).await;
+    assert_eq!(ada.log(vault).await.len(), 2);
+}
+
+#[tokio::test]
+async fn the_last_manager_cannot_leave_be_removed_or_be_demoted() {
+    let (_server, ada, bob, vault) = setup().await;
+    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
+    let last = |resp| expect_error(resp, 409, ErrorCode::LastManager);
+
+    last(ada.leave(vault).await).await;
+    last(
+        ada.append(vault, EntryBody::Remove { user: ada.id() }, None)
+            .await,
+    )
+    .await;
+    let demote = Account::change_body(vault, ada.id(), Role::Editor, Scope::All);
+    last(ada.append(vault, demote, None).await).await;
+    assert_eq!(ada.log(vault).await.len(), 2);
+    assert_eq!(ada.vaults().await.vaults.len(), 1);
+
+    // With a second Manager, ada may go.
+    let promote = Account::change_body(vault, bob.id(), Role::Manager, Scope::All);
+    ada.append_ok(vault, promote, None).await;
+    assert_eq!(ada.leave(vault).await.status(), 204);
+    assert!(ada.vaults().await.vaults.is_empty());
+    assert_eq!(bob.members(vault).await.members.len(), 1);
+}
+
+#[tokio::test]
+async fn a_viewer_may_leave() {
+    let (_server, ada, bob, vault) = setup().await;
+    add(&ada, vault, &bob, Role::Viewer, Scope::All).await;
+    assert_eq!(bob.leave(vault).await.status(), 204);
+    assert_eq!(ada.members(vault).await.members.len(), 1);
+}
+
+// ---- Streams
+
+#[tokio::test]
+async fn every_member_hears_about_a_members_change() {
+    let (server, ada, bob, vault) = setup().await;
+    let cy = Account::new(&server, "cy").await;
+    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
+    let mut ada_stream = open_stream(&server, &ada.session).await;
+    let mut bob_stream = open_stream(&server, &bob.session).await;
+    let mut cy_stream = open_stream(&server, &cy.session).await;
+
+    add(&ada, vault, &cy, Role::Viewer, Scope::All).await;
+    let changed = Some(StreamEvent::MembersChanged {
+        members_changed: vault,
+    });
+    assert_eq!(next_event(&mut ada_stream).await, changed);
+    assert_eq!(next_event(&mut bob_stream).await, changed);
+    // The new member is a member by then.
+    assert_eq!(next_event(&mut cy_stream).await, changed);
+
+    let role = Account::change_body(vault, cy.id(), Role::Editor, Scope::All);
+    ada.append_ok(vault, role, None).await;
+    assert_eq!(next_event(&mut bob_stream).await, changed);
+    assert_eq!(next_event(&mut ada_stream).await, changed);
+    // A refused entry pokes nobody.
+    let refused = EntryBody::Remove {
+        user: Uuid::new_v4(),
+    };
+    assert_eq!(ada.append(vault, refused, None).await.status(), 400);
+    assert_quiet(&mut ada_stream).await;
+}
+
+// ---- Personal key
+
+#[tokio::test]
+async fn a_personal_key_is_set_once_per_member() {
+    let (_server, ada, bob, vault) = setup().await;
+    add(&ada, vault, &bob, Role::Viewer, Scope::All).await;
+    assert_eq!(grant_of(&ada, vault).await.wrapped_pk, None);
+
+    assert_eq!(ada.set_personal_key(vault, vec![7; 60]).await.status(), 204);
+    assert_eq!(
+        grant_of(&ada, vault).await.wrapped_pk,
+        Some(Blob(vec![7; 60]))
+    );
+    let again = ada.set_personal_key(vault, vec![8; 60]).await;
+    expect_error(again, 409, ErrorCode::PersonalKeyExists).await;
+    assert_eq!(
+        grant_of(&ada, vault).await.wrapped_pk,
+        Some(Blob(vec![7; 60]))
+    );
+    // Bob's is his own.
+    assert_eq!(grant_of(&bob, vault).await.wrapped_pk, None);
+    assert_eq!(bob.set_personal_key(vault, vec![9; 60]).await.status(), 204);
+    // The key can't be empty or huge.
+    let empty = bob.set_personal_key(vault, Vec::new()).await;
+    expect_error(empty, 400, ErrorCode::BadRequest).await;
+    let huge = bob.set_personal_key(vault, vec![1; 5000]).await;
+    expect_error(huge, 400, ErrorCode::BadRequest).await;
+}
+
+#[tokio::test]
+async fn only_members_set_a_personal_key() {
+    let (server, _ada, _bob, vault) = setup().await;
+    let cy = Account::new(&server, "cy").await;
+    let resp = cy.set_personal_key(vault, vec![7; 60]).await;
+    expect_error(resp, 404, ErrorCode::NotFound).await;
+}
diff --git a/crates/server/tests/api_stream.rs b/crates/server/tests/api_stream.rs
index 0caa11beeb27a978ad26ed3abb489fb249e2dba7..89e92adcdebacbc8fd73d6708279bd0b5605e377 100644
--- a/crates/server/tests/api_stream.rs
+++ b/crates/server/tests/api_stream.rs
@@ -4,12 +4,11 @@ mod common;
 
 use std::time::Duration;
 
-use common::{client, sign_in};
+use common::{client, create_vault_response, sign_in};
 use futures_util::{SinkExt, StreamExt};
 use halo_server::testing::TestServer;
 use halo_server_api::{
-    Blob, CreateVaultRequest, ErrorCode, PushRequest, RecordIn, SignInResponse, SignOutReason,
-    StreamEvent,
+    Blob, ErrorCode, PushRequest, RecordIn, SignInResponse, SignOutReason, StreamEvent,
 };
 use serde_json::json;
 use tokio::net::TcpStream;
@@ -57,18 +56,7 @@ async fn open_stream(server: &TestServer, session: &SignInResponse) -> Socket {
 
 async fn create_vault(server: &TestServer, session: &SignInResponse) -> Uuid {
     let id = Uuid::new_v4();
-    let resp = client()
-        .post(server.api("/vaults"))
-        .bearer_auth(&session.access)
-        .json(&CreateVaultRequest {
-            id,
-            genesis: Blob(Vec::new()),
-            wrapped_vk: Blob(vec![1; 48]),
-            wrapped_cak: Blob(Vec::new()),
-        })
-        .send()
-        .await
-        .unwrap();
+    let resp = create_vault_response(server, session, id).await;
     assert_eq!(resp.status(), 201);
     id
 }
diff --git a/crates/server/tests/api_vaults.rs b/crates/server/tests/api_vaults.rs
index 082159f61327a817adc22c960fa6beecad0e1dfb..03ac83119e4c44a3b13826daffb235897ab02d09 100644
--- a/crates/server/tests/api_vaults.rs
+++ b/crates/server/tests/api_vaults.rs
@@ -2,12 +2,13 @@
 
 mod common;
 
-use common::{client, expect_error, sign_in};
+use common::{client, create_vault_response_at, expect_error, sign_in};
 use halo_server::testing::{TestServer, TestUser};
 use halo_server::StoreError;
 use halo_server_api::{
     Blob, ChangesResponse, CreateVaultRequest, ErrorCode, PushRequest, PushResponse, PushResult,
-    RecordIn, Role, Scope, VaultList, VaultSummary, MAX_BODY_BYTES, MAX_CHANGES_BYTES,
+    RecordIn, Role, Scope, SignInResponse, VaultList, VaultSummary, MAX_BODY_BYTES,
+    MAX_CHANGES_BYTES,
 };
 use reqwest::StatusCode;
 use uuid::Uuid;
@@ -15,29 +16,21 @@ use uuid::Uuid;
 struct Client {
     server_api: String,
     access: String,
+    session: SignInResponse,
 }
 
 impl Client {
     async fn new(server: &TestServer, user: &TestUser) -> Client {
+        let session = sign_in(server, user).await;
         Client {
             server_api: server.api(""),
-            access: sign_in(server, user).await.access,
+            access: session.access.clone(),
+            session,
         }
     }
 
     async fn create(&self, id: Uuid) -> reqwest::Response {
-        client()
-            .post(format!("{}/vaults", self.server_api))
-            .bearer_auth(&self.access)
-            .json(&CreateVaultRequest {
-                id,
-                genesis: Blob(Vec::new()),
-                wrapped_vk: Blob(vec![7; 80]),
-                wrapped_cak: Blob(Vec::new()),
-            })
-            .send()
-            .await
-            .unwrap()
+        create_vault_response_at(&self.server_api, &self.session, id).await
     }
 
     async fn list(&self) -> VaultList {
@@ -125,7 +118,7 @@ async fn create_lists_my_vault_with_an_owner_grant() {
     assert_eq!(created.id, id);
     assert_eq!(created.grant.role, Role::Manager);
     assert_eq!(created.grant.scope, Scope::All);
-    assert_eq!(created.grant.wrapped_vk, Blob(vec![7; 80]));
+    assert_eq!(created.grant.wrapped_vk, Blob(vec![1; 32]));
     assert_eq!(ada.list().await.vaults, vec![created.clone()]);
     assert!(bob.list().await.vaults.is_empty());
     // Mine and live: "resume" with what the server has.
@@ -139,8 +132,6 @@ async fn create_lists_my_vault_with_an_owner_grant() {
         .bearer_auth(&ada.access)
         .json(&CreateVaultRequest {
             id: Uuid::new_v4(),
-            // Real genesis entries arrive with the shared-vault client; the
-            // server ignores both until then.
             genesis: Blob(Vec::new()),
             wrapped_vk: Blob::default(),
             wrapped_cak: Blob(Vec::new()),
@@ -559,5 +550,13 @@ async fn listing_and_changes_report_the_stored_key_ids_and_log_head() {
     assert_eq!(listed.grant.wrapped_cak, Some(Blob(vec![0x0c])));
     assert_eq!(listed.grant.wrapped_pk, Some(Blob(vec![0x0d])));
     assert!(listed.rotation_due);
-    assert_eq!(listed.log_head, None);
+    // The head is the genesis the vault was created with.
+    let genesis = common::genesis_for(ada.session.user_id, vault, 2);
+    assert_eq!(
+        listed.log_head,
+        Some(halo_server_api::LogHead {
+            seq: 0,
+            hash: Blob(genesis.hash().to_vec()),
+        })
+    );
 }
diff --git a/crates/server/tests/common/mod.rs b/crates/server/tests/common/mod.rs
index f769fd761ab4d16038ba5b4a515a362d5e6b49f3..cf4647ced3f0322421227b189c5517799d01f941 100644
--- a/crates/server/tests/common/mod.rs
+++ b/crates/server/tests/common/mod.rs
@@ -2,10 +2,17 @@
 #![allow(dead_code)]
 
 pub mod browser;
+pub mod shared;
 
+use halo_core_vault::UserKeyPair;
 use halo_server::testing::{TestServer, TestUser};
-use halo_server_api::{ApiError, DeviceInfo, ErrorCode, SignInRequest, SignInResponse};
+use halo_server_api::{
+    ApiError, Blob, CreateVaultRequest, DeviceInfo, ErrorCode, KeyPair, SignInRequest,
+    SignInResponse,
+};
+use halo_vault_log::{genesis_entry, LogEntry, PublicKeys, UnsignedEntry};
 use reqwest::{Client, Response, StatusCode};
+use uuid::Uuid;
 
 pub fn client() -> Client {
     Client::new()
@@ -42,3 +49,100 @@ pub async fn expect_error(resp: Response, status: u16, code: ErrorCode) -> ApiEr
     assert_eq!(err.code, code, "{}", err.message);
     err
 }
+
+/// A user's key pair, the same on every call: the private bytes are the
+/// user's id four times over. Tests need real signatures, not secrecy.
+pub fn keys_for(user: Uuid) -> UserKeyPair {
+    let seed: Vec<u8> = user.as_bytes().repeat(4);
+    UserKeyPair::from_private_bytes(&seed).expect("64 private bytes")
+}
+
+/// The log's form of a key pair's public keys.
+pub fn log_keys(keys: &UserKeyPair) -> PublicKeys {
+    let public = keys.public();
+    PublicKeys {
+        x25519: public.x25519,
+        ed25519: public.ed25519,
+    }
+}
+
+/// `unsigned` signed with `keys`.
+pub fn sign_entry(keys: &UserKeyPair, unsigned: UnsignedEntry) -> LogEntry {
+    let signature = keys.sign(&unsigned.signing_message().expect("canonical entry"));
+    unsigned.into_signed(signature).expect("canonical entry")
+}
+
+/// A genesis for `vault` created and signed by `user` with their
+/// [`keys_for`] keys, committing to dummy vault and CAK keys.
+pub fn genesis_for(user: Uuid, vault: Uuid, cak_key_id: u32) -> LogEntry {
+    let keys = keys_for(user);
+    sign_entry(
+        &keys,
+        genesis_entry(
+            vault,
+            1_700_000_000,
+            user,
+            log_keys(&keys),
+            1,
+            [1; 32],
+            cak_key_id,
+            [2; 32],
+        ),
+    )
+}
+
+/// Uploads the user's [`keys_for`] key pair (wrapped by dummy blobs), unless
+/// they have one.
+pub async fn ensure_keys(server: &TestServer, session: &SignInResponse) {
+    ensure_keys_at(&server.api(""), session).await;
+}
+
+/// [`ensure_keys`] against the API base URL `api` (`TestServer::api("")`).
+pub async fn ensure_keys_at(api: &str, session: &SignInResponse) {
+    let keys = keys_for(session.user_id);
+    let public = keys.public();
+    let resp = client()
+        .put(format!("{api}/me/keypair"))
+        .bearer_auth(&session.access)
+        .json(&KeyPair {
+            public_x25519: Blob(public.x25519.to_vec()),
+            public_ed25519: Blob(public.ed25519.to_vec()),
+            wrapped_by_passphrase: Blob(vec![3; 120]),
+            wrapped_by_recovery: Blob(vec![4; 120]),
+        })
+        .send()
+        .await
+        .unwrap();
+    assert!(
+        matches!(resp.status().as_u16(), 201 | 409),
+        "key pair upload: {}",
+        resp.status()
+    );
+}
+
+/// `POST /vaults` with a real genesis from the session's user (uploading
+/// their keys first): `wrapped_vk` is 32 bytes of 1, `wrapped_cak` 32 of 2.
+pub async fn create_vault_response(
+    server: &TestServer,
+    session: &SignInResponse,
+    id: Uuid,
+) -> Response {
+    create_vault_response_at(&server.api(""), session, id).await
+}
+
+/// [`create_vault_response`] against the API base URL `api`.
+pub async fn create_vault_response_at(api: &str, session: &SignInResponse, id: Uuid) -> Response {
+    ensure_keys_at(api, session).await;
+    client()
+        .post(format!("{api}/vaults"))
+        .bearer_auth(&session.access)
+        .json(&CreateVaultRequest {
+            id,
+            genesis: Blob(genesis_for(session.user_id, id, 2).to_bytes().to_vec()),
+            wrapped_vk: Blob(vec![1; 32]),
+            wrapped_cak: Blob(vec![2; 32]),
+        })
+        .send()
+        .await
+        .unwrap()
+}
diff --git a/crates/server/tests/common/shared.rs b/crates/server/tests/common/shared.rs
new file mode 100644
index 0000000000000000000000000000000000000000..a2ef186d5363da52d38bf3c4574c97ef6127960f
--- /dev/null
+++ b/crates/server/tests/common/shared.rs
@@ -0,0 +1,297 @@
+//! Shared-vault helpers: an account with real signing keys that builds and
+//! posts signed log entries. The sealed keys it sends are dummy bytes: the
+//! server stores them without opening them.
+#![allow(dead_code)]
+
+use std::time::Duration;
+
+use futures_util::{SinkExt, StreamExt};
+use halo_core_vault::{commit_credential_key, UserKeyPair, VaultKey};
+use halo_server::testing::TestServer;
+use halo_server_api::{
+    AppendLogRequest, AppendLogResponse, Blob, GrantKeys, LeaveRequest, LogResponse,
+    MembersResponse, PersonalKeyRequest, SealedCk, SignInResponse, StreamEvent, UserOut,
+    UsersResponse, VaultList, VaultSummary,
+};
+use halo_vault_log::{CkCommitment, EntryBody, LogEntry, LogState, Role, Scope};
+use reqwest::Response;
+use tokio::net::TcpStream;
+use tokio_tungstenite::tungstenite::Message;
+use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
+use uuid::Uuid;
+
+use super::{client, create_vault_response, ensure_keys, keys_for, sign_entry, sign_in};
+
+/// A signed-in user holding their [`keys_for`] key pair.
+pub struct Account {
+    api: String,
+    pub name: String,
+    pub session: SignInResponse,
+    pub keys: UserKeyPair,
+}
+
+impl Account {
+    /// Adds the user (password `password-1`), signs in and uploads the keys.
+    pub async fn new(server: &TestServer, name: &str) -> Account {
+        let user = server.add_user(name, "password-1").await;
+        let session = sign_in(server, &user).await;
+        ensure_keys(server, &session).await;
+        Account {
+            api: server.api(""),
+            name: name.into(),
+            keys: keys_for(session.user_id),
+            session,
+        }
+    }
+
+    pub fn id(&self) -> Uuid {
+        self.session.user_id
+    }
+
+    pub async fn get(&self, path: &str) -> Response {
+        client()
+            .get(format!("{}{path}", self.api))
+            .bearer_auth(&self.session.access)
+            .send()
+            .await
+            .unwrap()
+    }
+
+    pub async fn post<T: serde::Serialize>(&self, path: &str, body: &T) -> Response {
+        client()
+            .post(format!("{}{path}", self.api))
+            .bearer_auth(&self.session.access)
+            .json(body)
+            .send()
+            .await
+            .unwrap()
+    }
+
+    pub async fn put<T: serde::Serialize>(&self, path: &str, body: &T) -> Response {
+        client()
+            .put(format!("{}{path}", self.api))
+            .bearer_auth(&self.session.access)
+            .json(body)
+            .send()
+            .await
+            .unwrap()
+    }
+
+    /// Creates a server vault with a genesis (`cak_key_id` 2) and asserts it.
+    pub async fn create_vault(&self, server: &TestServer, id: Uuid) -> VaultSummary {
+        let resp = create_vault_response(server, &self.session, id).await;
+        assert_eq!(resp.status(), 201);
+        resp.json().await.unwrap()
+    }
+
+    /// A slice 2 vault: no log, `cak_key_id` 1, the account as owner.
+    pub async fn create_legacy_vault(&self, server: &TestServer, id: Uuid) {
+        let owner = self.id();
+        server
+            .state
+            .db()
+            .run(move |conn| halo_server::store::create_vault(conn, id, owner, &[1; 32], 1))
+            .await
+            .unwrap();
+    }
+
+    pub async fn vaults(&self) -> VaultList {
+        self.get("/vaults").await.json().await.unwrap()
+    }
+
+    pub async fn log(&self, vault: Uuid) -> Vec<LogEntry> {
+        let resp = self.get(&format!("/vaults/{vault}/log")).await;
+        assert_eq!(resp.status(), 200);
+        let log: LogResponse = resp.json().await.unwrap();
+        log.entries
+            .iter()
+            .map(|b| LogEntry::from_bytes(b.as_bytes()).unwrap())
+            .collect()
+    }
+
+    /// The vault's state after replaying the server's log.
+    pub async fn state(&self, vault: Uuid) -> LogState {
+        halo_vault_log::replay(vault, &self.log(vault).await).unwrap()
+    }
+
+    /// The entry carrying `body` that follows the server's log, signed by
+    /// this account.
+    pub async fn entry(&self, vault: Uuid, body: EntryBody) -> LogEntry {
+        let state = self.state(vault).await;
+        sign_entry(&self.keys, state.next_entry(self.id(), 1_700_000_100, body))
+    }
+
+    /// As [`entry`](Self::entry) but signed by `signer`, who needn't be able
+    /// to read the log themselves (a non-member, say). The head is read with
+    /// this account.
+    pub async fn entry_by(&self, signer: &Account, vault: Uuid, body: EntryBody) -> LogEntry {
+        let state = self.state(vault).await;
+        sign_entry(
+            &signer.keys,
+            state.next_entry(signer.id(), 1_700_000_100, body),
+        )
+    }
+
+    pub async fn post_log(
+        &self,
+        vault: Uuid,
+        entry: &LogEntry,
+        grant: Option<GrantKeys>,
+    ) -> Response {
+        self.post(
+            &format!("/vaults/{vault}/log"),
+            &AppendLogRequest {
+                entry: Blob(entry.to_bytes().to_vec()),
+                grant,
+            },
+        )
+        .await
+    }
+
+    /// Builds the entry for `body` on the server's head and posts it.
+    pub async fn append(&self, vault: Uuid, body: EntryBody, grant: Option<GrantKeys>) -> Response {
+        let entry = self.entry(vault, body).await;
+        self.post_log(vault, &entry, grant).await
+    }
+
+    /// As [`append`](Self::append), asserting 200.
+    pub async fn append_ok(
+        &self,
+        vault: Uuid,
+        body: EntryBody,
+        grant: Option<GrantKeys>,
+    ) -> AppendLogResponse {
+        let resp = self.append(vault, body, grant).await;
+        assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
+        resp.json().await.unwrap()
+    }
+
+    pub async fn leave(&self, vault: Uuid) -> Response {
+        let entry = self
+            .entry(vault, EntryBody::Remove { user: self.id() })
+            .await;
+        self.post(
+            &format!("/vaults/{vault}/leave"),
+            &LeaveRequest {
+                entry: Blob(entry.to_bytes().to_vec()),
+            },
+        )
+        .await
+    }
+
+    pub async fn members(&self, vault: Uuid) -> MembersResponse {
+        let resp = self.get(&format!("/vaults/{vault}/members")).await;
+        assert_eq!(resp.status(), 200);
+        resp.json().await.unwrap()
+    }
+
+    pub async fn set_personal_key(&self, vault: Uuid, wrapped: Vec<u8>) -> Response {
+        self.put(
+            &format!("/vaults/{vault}/me/personal-key"),
+            &PersonalKeyRequest {
+                wrapped_pk: Blob(wrapped),
+            },
+        )
+        .await
+    }
+
+    pub async fn search(&self, query: &str) -> Vec<UserOut> {
+        let resp = self.get(&format!("/users?q={query}")).await;
+        assert_eq!(resp.status(), 200);
+        resp.json::<UsersResponse>().await.unwrap().users
+    }
+
+    /// The body of an `add` of `other` with their real keys. The commitments
+    /// are real commitments to dummy credential keys.
+    pub fn add_body(&self, vault: Uuid, other: &Account, role: Role, scope: Scope) -> EntryBody {
+        EntryBody::Add {
+            user: other.id(),
+            keys: super::log_keys(&other.keys),
+            role,
+            ck_commits: ck_commits(vault, &scope),
+            scope,
+        }
+    }
+
+    pub fn change_body(vault: Uuid, user: Uuid, role: Role, scope: Scope) -> EntryBody {
+        EntryBody::Change {
+            user,
+            role,
+            ck_commits: ck_commits(vault, &scope),
+            scope,
+        }
+    }
+}
+
+/// Commitments to dummy credential keys for the ids of a Selected scope.
+pub fn ck_commits(vault: Uuid, scope: &Scope) -> Vec<CkCommitment> {
+    match scope {
+        Scope::Selected(ids) => ids
+            .iter()
+            .map(|id| CkCommitment {
+                credential_id: *id,
+                commitment: commit_credential_key(&VaultKey::from_bytes([5; 32]), vault, *id),
+            })
+            .collect(),
+        _ => Vec::new(),
+    }
+}
+
+/// Sealed keys for `user`: a vault key, a CAK when `cak`, and a credential
+/// key per id in `cks`.
+pub fn grant_keys(user: Uuid, cak: bool, cks: &[Uuid]) -> GrantKeys {
+    GrantKeys {
+        user_id: user,
+        wrapped_vk: Blob(vec![11; 48]),
+        wrapped_cak: cak.then(|| Blob(vec![12; 48])),
+        wrapped_cks: cks
+            .iter()
+            .map(|id| SealedCk {
+                credential_id: *id,
+                sealed: Blob(vec![13; 48]),
+            })
+            .collect(),
+    }
+}
+
+/// A stream connection.
+pub type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
+
+/// How long [`next_event`] waits.
+const WAIT: Duration = Duration::from_secs(5);
+
+/// Connects to `/stream`, authenticates as `session` and waits for `ready`.
+pub async fn open_stream(server: &TestServer, session: &SignInResponse) -> Socket {
+    let (mut socket, _) = tokio_tungstenite::connect_async(server.stream_url())
+        .await
+        .unwrap();
+    let auth = serde_json::json!({ "access": session.access }).to_string();
+    socket.send(Message::Text(auth.into())).await.unwrap();
+    assert_eq!(
+        next_event(&mut socket).await,
+        Some(StreamEvent::Ready { ready: true })
+    );
+    socket
+}
+
+/// The next text message as an event (skipping pings); `None` on a timeout
+/// or a closed socket.
+pub async fn next_event(socket: &mut Socket) -> Option<StreamEvent> {
+    loop {
+        let message = tokio::time::timeout(WAIT, socket.next())
+            .await
+            .ok()??
+            .ok()?;
+        match message {
+            Message::Text(text) => return Some(serde_json::from_str(text.as_str()).unwrap()),
+            Message::Ping(_) | Message::Pong(_) => continue,
+            _ => return None,
+        }
+    }
+}
+
+/// Asserts nothing arrives within a short while.
+pub async fn assert_quiet(socket: &mut Socket) {
+    let waited = tokio::time::timeout(Duration::from_millis(300), socket.next()).await;
+    assert!(waited.is_err(), "unexpected stream message: {waited:?}");
+}
diff --git a/crates/server/tests/web_pages.rs b/crates/server/tests/web_pages.rs
index 021cac7495980211b75476be6f12fd1f0ae63701..94673f7eb831ac9a84f0bcee7915afbb4fa386a4 100644
--- a/crates/server/tests/web_pages.rs
+++ b/crates/server/tests/web_pages.rs
@@ -4,11 +4,10 @@
 mod common;
 
 use common::browser::Browser;
-use common::{client, sign_in};
+use common::{client, create_vault_response, sign_in};
 use halo_server::admin;
 use halo_server::store::ServerSettings;
 use halo_server::testing::{TestServer, TestUser};
-use halo_server_api::{Blob, CreateVaultRequest};
 use uuid::Uuid;
 
 async fn signed_in_admin(server: &TestServer) -> (TestUser, Browser, String) {
@@ -75,18 +74,7 @@ async fn vaults_are_deleted_only_by_typing_the_short_id() {
     let ada = server.add_user("ada", "password-2").await;
     let session = sign_in(&server, &ada).await;
     let id = Uuid::new_v4();
-    let resp = client()
-        .post(server.api("/vaults"))
-        .bearer_auth(&session.access)
-        .json(&CreateVaultRequest {
-            id,
-            genesis: Blob(Vec::new()),
-            wrapped_vk: Blob(vec![1; 32]),
-            wrapped_cak: Blob(Vec::new()),
-        })
-        .send()
-        .await
-        .unwrap();
+    let resp = create_vault_response(&server, &session, id).await;
     assert_eq!(resp.status(), 201);
     let short = id.simple().to_string()[..8].to_string();
 
diff --git a/crates/server/tests/web_users.rs b/crates/server/tests/web_users.rs
index a3b689f782f35810b0bc7fed8c806b5ee1cf37e3..10477d06f8910813b6be7518cc1d96996f78987d 100644
--- a/crates/server/tests/web_users.rs
+++ b/crates/server/tests/web_users.rs
@@ -4,10 +4,10 @@
 mod common;
 
 use common::browser::Browser;
-use common::{client, sign_in};
+use common::{client, create_vault_response, sign_in};
 use halo_server::admin;
 use halo_server::testing::{TestServer, TestUser};
-use halo_server_api::{Blob, CreateVaultRequest};
+use halo_server_api::SignInResponse;
 use halo_server_auth::{totp_at, TotpSecret};
 use uuid::Uuid;
 
@@ -52,20 +52,9 @@ async fn signed_in_admin(server: &TestServer) -> (TestUser, Browser, String) {
     (root, browser, csrf)
 }
 
-async fn new_vault(server: &TestServer, access: &str) -> Uuid {
+async fn new_vault(server: &TestServer, session: &SignInResponse) -> Uuid {
     let id = Uuid::new_v4();
-    let resp = client()
-        .post(server.api("/vaults"))
-        .bearer_auth(access)
-        .json(&CreateVaultRequest {
-            id,
-            genesis: Blob(Vec::new()),
-            wrapped_vk: Blob(vec![1; 32]),
-            wrapped_cak: Blob(Vec::new()),
-        })
-        .send()
-        .await
-        .unwrap();
+    let resp = create_vault_response(server, session, id).await;
     assert_eq!(resp.status(), 201);
     id
 }
@@ -425,8 +414,8 @@ async fn deleting_a_user_asks_about_their_vaults() {
     let ada = server.add_user("ada", "password-2").await;
     let bob = server.add_user("bob", "password-3").await;
     let cy = server.add_user("cy", "password-4").await;
-    let ada_vault = new_vault(&server, &sign_in(&server, &ada).await.access).await;
-    let bob_vault = new_vault(&server, &sign_in(&server, &bob).await.access).await;
+    let ada_vault = new_vault(&server, &sign_in(&server, &ada).await).await;
+    let bob_vault = new_vault(&server, &sign_in(&server, &bob).await).await;
     let live = || async {
         admin::list_vaults(&server.state)
             .await
diff --git a/crates/sync-http/Cargo.toml b/crates/sync-http/Cargo.toml
index 11568741aa8274672a44ff8ca0ed4a8c2bd08433..3c48e8a3937dc29f13e81374830c4909a3cef766 100644
--- a/crates/sync-http/Cargo.toml
+++ b/crates/sync-http/Cargo.toml
@@ -24,7 +24,9 @@ futures-util.workspace = true
 socket2.workspace = true
 
 [dev-dependencies]
+halo-core-vault.workspace = true
 halo-server = { workspace = true, features = ["test-support"] }
+halo-vault-log.workspace = true
 tokio = { workspace = true, features = ["test-util"] }
 rcgen.workspace = true
 tokio-rustls.workspace = true
diff --git a/crates/sync-http/tests/common/mod.rs b/crates/sync-http/tests/common/mod.rs
index 69e621d2d24db095e030f163eacd63b54686385c..03133d67c185a52b3dc9399788cd7fe2bca8b26a 100644
--- a/crates/sync-http/tests/common/mod.rs
+++ b/crates/sync-http/tests/common/mod.rs
@@ -5,11 +5,15 @@
 use std::collections::BTreeMap;
 use std::sync::{Arc, Mutex};
 
+use halo_core_vault::UserKeyPair;
 use halo_server::testing::{TestServer, TestUser};
-use halo_server_api::{Blob, CreateVaultRequest, DeviceInfo, SignInRequest, SignInResponse};
+use halo_server_api::{
+    Blob, CreateVaultRequest, DeviceInfo, KeyPair, SignInRequest, SignInResponse,
+};
 use halo_sync_http::{
     ApiClient, Engine, EngineError, Incoming, Outgoing, ServerUrl, Session, TokenSink,
 };
+use halo_vault_log::{genesis_entry, PublicKeys};
 use uuid::Uuid;
 
 #[derive(Default)]
@@ -239,20 +243,51 @@ pub async fn session(
     (Arc::new(s), resp)
 }
 
-pub async fn create_vault(server: &TestServer, access: &str) -> Uuid {
+/// Creates a server vault for the signed-in user, with a real genesis signed
+/// by a key pair derived from their id (uploaded first when they have none).
+pub async fn create_vault(server: &TestServer, session: &SignInResponse) -> Uuid {
     let id = Uuid::new_v4();
-    client(server)
-        .create_vault(
-            access,
-            &CreateVaultRequest {
-                id,
-                genesis: Blob(Vec::new()),
-                wrapped_vk: Blob(vec![7; 80]),
-                wrapped_cak: Blob(Vec::new()),
+    let api = client(server);
+    let keys = UserKeyPair::from_private_bytes(&session.user_id.as_bytes().repeat(4)).unwrap();
+    let public = keys.public();
+    // A second vault for the same user finds the pair already there (409).
+    let _ = api
+        .put_key_pair(
+            &session.access,
+            &KeyPair {
+                public_x25519: Blob(public.x25519.to_vec()),
+                public_ed25519: Blob(public.ed25519.to_vec()),
+                wrapped_by_passphrase: Blob(vec![3; 120]),
+                wrapped_by_recovery: Blob(vec![4; 120]),
             },
         )
-        .await
-        .unwrap();
+        .await;
+    let unsigned = genesis_entry(
+        id,
+        0,
+        session.user_id,
+        PublicKeys {
+            x25519: public.x25519,
+            ed25519: public.ed25519,
+        },
+        1,
+        [1; 32],
+        2,
+        [2; 32],
+    );
+    let signature = keys.sign(&unsigned.signing_message().unwrap());
+    let genesis = unsigned.into_signed(signature).unwrap();
+    api.create_vault(
+        &session.access,
+        &CreateVaultRequest {
+            id,
+            genesis: Blob(genesis.to_bytes().to_vec()),
+            wrapped_vk: Blob(vec![7; 80]),
+            wrapped_cak: Blob(vec![8; 80]),
+        },
+    )
+    .await
+    .unwrap();
     id
 }
 
diff --git a/crates/sync-http/tests/driver.rs b/crates/sync-http/tests/driver.rs
index 4f78931faa17cf499288c411097b6320fdd43a7f..9e21cad09bc76215ae3e3ebfbaf731ac413f0f24 100644
--- a/crates/sync-http/tests/driver.rs
+++ b/crates/sync-http/tests/driver.rs
@@ -22,7 +22,7 @@ async fn pokes_pull_and_local_edits_push_after_a_quiet_period() {
     let ada = server.add_user("ada", "password-1").await;
     let (mac, resp) = session(&server, &ada, "Mac").await;
     let (phone, _) = session(&server, &ada, "iPhone").await;
-    let vault = create_vault(&server, &resp.access).await;
+    let vault = create_vault(&server, &resp).await;
     let (a, b) = (
         Arc::new(FakeEngine::default()),
         Arc::new(FakeEngine::default()),
@@ -74,7 +74,7 @@ async fn a_dropped_stream_falls_back_to_polling_then_reconnects() {
         Arc::new(Sink::default()),
     ));
     let (mac, mac_resp) = session(&server, &ada, "Mac").await;
-    let vault = create_vault(&server, &mac_resp.access).await;
+    let vault = create_vault(&server, &mac_resp).await;
     let (a, b) = (
         Arc::new(FakeEngine::default()),
         Arc::new(FakeEngine::default()),
@@ -112,7 +112,7 @@ async fn a_revoked_device_stops_with_signed_out() {
     let server = TestServer::start().await;
     let ada = server.add_user("ada", "password-1").await;
     let (mac, resp) = session(&server, &ada, "Mac").await;
-    let vault = create_vault(&server, &resp.access).await;
+    let vault = create_vault(&server, &resp).await;
     let a = Arc::new(FakeEngine::default());
     let oa = Arc::new(Observer::default());
     let sa = start(mac.clone(), &oa);
@@ -142,7 +142,7 @@ async fn an_idle_device_is_signed_out_at_its_next_refresh() {
         resp.refresh.clone(),
         Arc::new(Sink::default()),
     ));
-    let vault = create_vault(&server, &resp.access).await;
+    let vault = create_vault(&server, &resp).await;
     server.clock.advance(31 * 86_400);
     let oa = Arc::new(Observer::default());
     let sa = start(mac, &oa);
@@ -155,7 +155,7 @@ async fn a_deleted_vault_is_reported_gone_once() {
     let server = TestServer::start().await;
     let ada = server.add_user("ada", "password-1").await;
     let (mac, resp) = session(&server, &ada, "Mac").await;
-    let vault = create_vault(&server, &resp.access).await;
+    let vault = create_vault(&server, &resp).await;
     let oa = Arc::new(Observer::default());
     let sa = start(mac, &oa);
     let engine: Arc<dyn Engine> = Arc::new(FakeEngine::default());
@@ -267,7 +267,7 @@ async fn a_failed_sync_is_retried_without_a_poke() {
     let server = TestServer::start().await;
     let ada = server.add_user("ada", "password-1").await;
     let (mac, resp) = session(&server, &ada, "Mac").await;
-    let vault = create_vault(&server, &resp.access).await;
+    let vault = create_vault(&server, &resp).await;
     let a = Arc::new(FakeEngine::default());
     let oa = Arc::new(Observer::default());
     let sa = start(mac, &oa);
@@ -296,7 +296,7 @@ async fn a_token_that_cant_be_saved_shows_as_an_error() {
     let server = TestServer::start().await;
     let ada = server.add_user("ada", "password-1").await;
     let resp = sign_in(&server, &ada, "Mac").await;
-    let vault = create_vault(&server, &resp.access).await;
+    let vault = create_vault(&server, &resp).await;
     let mac = Arc::new(Session::signed_in(
         common::client(&server),
         &resp,
diff --git a/crates/sync-http/tests/loops.rs b/crates/sync-http/tests/loops.rs
index 2eecb5293486784904e6fd4aebaa88036051782b..5331b0ffdd72a3a242bb9a96479a7d5e7a1d07d0 100644
--- a/crates/sync-http/tests/loops.rs
+++ b/crates/sync-http/tests/loops.rs
@@ -12,7 +12,7 @@ async fn records_sync_both_ways_and_the_cursor_is_saved() {
     let ada = server.add_user("ada", "password-1").await;
     let (mac, resp) = session(&server, &ada, "Mac").await;
     let (phone, _) = session(&server, &ada, "iPhone").await;
-    let vault = create_vault(&server, &resp.access).await;
+    let vault = create_vault(&server, &resp).await;
     let (a, b) = (FakeEngine::default(), FakeEngine::default());
 
     a.edit("r1", b"one");
@@ -49,7 +49,7 @@ async fn a_stale_write_conflicts_and_is_merged_then_sent_again() {
     let ada = server.add_user("ada", "password-1").await;
     let (mac, resp) = session(&server, &ada, "Mac").await;
     let (phone, _) = session(&server, &ada, "iPhone").await;
-    let vault = create_vault(&server, &resp.access).await;
+    let vault = create_vault(&server, &resp).await;
     let (a, b) = (FakeEngine::default(), FakeEngine::default());
     a.edit("r1", b"base");
     push(&mac, vault, &a).await.unwrap();
@@ -74,7 +74,7 @@ async fn an_edit_to_a_record_deleted_elsewhere_follows_the_delete() {
     let ada = server.add_user("ada", "password-1").await;
     let (mac, resp) = session(&server, &ada, "Mac").await;
     let (phone, _) = session(&server, &ada, "iPhone").await;
-    let vault = create_vault(&server, &resp.access).await;
+    let vault = create_vault(&server, &resp).await;
     let (a, b) = (FakeEngine::default(), FakeEngine::default());
     a.edit("r1", b"base");
     push(&mac, vault, &a).await.unwrap();
@@ -94,7 +94,7 @@ async fn large_queues_go_in_batches_of_200() {
     let ada = server.add_user("ada", "password-1").await;
     let (mac, resp) = session(&server, &ada, "Mac").await;
     let (phone, _) = session(&server, &ada, "iPhone").await;
-    let vault = create_vault(&server, &resp.access).await;
+    let vault = create_vault(&server, &resp).await;
     let (a, b) = (FakeEngine::default(), FakeEngine::default());
     for n in 0..650 {
         a.edit(&format!("r{n:04}"), format!("v{n}").as_bytes());
@@ -113,7 +113,7 @@ async fn a_deleted_vault_is_gone_and_engine_failures_stop_the_loop() {
     let server = TestServer::start().await;
     let ada = server.add_user("ada", "password-1").await;
     let (mac, resp) = session(&server, &ada, "Mac").await;
-    let vault = create_vault(&server, &resp.access).await;
+    let vault = create_vault(&server, &resp).await;
     let a = FakeEngine::default();
     a.edit("r1", b"x");
     a.inner.lock().unwrap().fail = true;
@@ -142,7 +142,7 @@ async fn a_restored_server_gets_back_what_it_lost() {
     let (mac, resp) = session(&server, &ada, "Mac").await;
     let (phone, _) = session(&server, &ada, "iPhone").await;
     let (tablet, _) = session(&server, &ada, "iPad").await;
-    let vault = create_vault(&server, &resp.access).await;
+    let vault = create_vault(&server, &resp).await;
     let (a, b, c) = (
         FakeEngine::default(),
         FakeEngine::default(),
@@ -199,7 +199,7 @@ async fn a_new_store_epoch_restarts_a_device_whose_cursor_looks_fine() {
     let (mac, resp) = session(&server, &ada, "Mac").await;
     let (phone, _) = session(&server, &ada, "iPhone").await;
     let (tablet, _) = session(&server, &ada, "iPad").await;
-    let vault = create_vault(&server, &resp.access).await;
+    let vault = create_vault(&server, &resp).await;
     let (a, b, c) = (
         FakeEngine::default(),
         FakeEngine::default(),
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A Cargo.lock crates/ffi/Cargo.toml crates/ffi/src/server_account.rs crates/ffi/src/server_move.rs crates/ffi/src/server_vault.rs crates/server-api/src/lib.rs crates/server-api/src/members.rs crates/server/Cargo.toml crates/server/src/api/error.rs crates/server/src/api/members.rs crates/server/src/api/mod.rs crates/server/src/api/vaults.rs crates/server/src/error.rs crates/server/src/state.rs crates/server/src/store/log.rs crates/server/tests/admin.rs crates/server/tests/api_members.rs crates/server/tests/api_stream.rs crates/server/tests/api_vaults.rs crates/server/tests/common/mod.rs crates/server/tests/common/shared.rs crates/server/tests/web_pages.rs crates/server/tests/web_users.rs crates/sync-http/Cargo.toml crates/sync-http/tests/common/mod.rs crates/sync-http/tests/driver.rs crates/sync-http/tests/loops.rs
git commit -m "$(cat <<'MSG'
feat(server): add membership log, member and user endpoints

Adds GET /users, GET /vaults/{v}/log, GET /vaults/{v}/members,
POST /vaults/{v}/log, POST /vaults/{v}/leave and
PUT /vaults/{v}/me/personal-key. Every append replays the stored log
with halo-vault-log, applies the new entry and updates the grants in
the same transaction. NoManager maps to last_manager, other replay
errors to log_invalid, a stale prev_hash to log_conflict (with the
head), and public keys are checked against user_keys (key_mismatch).
A legacy vault takes its genesis only from the owner (key 1, derived
CAK 1); add, change and remove before it are log_missing. While the
CAK is derived, a Selected or None scope is rotation_required.
Removing or leaving deletes the grant and overlays, sets
rotation_due and sends vault_gone; members_changed reaches every
member after any append.

POST /vaults now requires a genesis signed by the caller (key_id 1,
cak_key_id 2, the caller's own keys) and a wrapped_cak.

Test helpers: the server tests gain signed-entry helpers
(tests/common/shared.rs). The sync-http test helper and the ffi
client now send a real genesis too; the ffi client seals a fresh CAK
that nothing else uses until the shared-vault client lands.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

### Task 4: feat(server): enforce roles and credential scopes on reads and writes

**Files:**
- Create `crates/server/src/access.rs`
- Modify `crates/server/src/api/vaults.rs`
- Modify `crates/server/src/db.rs`
- Modify `crates/server/src/lib.rs`
- Modify `crates/server/src/store/members.rs`
- Modify `crates/server/src/store/records.rs`
- Modify `crates/server/src/store/rotations.rs`
- Create `crates/server/tests/api_enforcement.rs`
- Modify `crates/server/tests/api_vaults.rs`

**Interfaces:**
- Consumes: Task 2's records store, Task 3's grants.
- Produces `crates/server/src/access.rs`: `Caller { user_id, role, scope }` (`Caller::new`, `Caller::manager`), `ExistingRow { rtype, deleted, owner_id }`, `Incoming { id, rtype, deleted, key_id }`, `WriteDecision::{Allow, Forbidden, StaleKey(u32)}`, `can_read(&Caller, rtype, id, owner) -> bool`, `check_write(&Caller, vault_key_id, Option<&ExistingRow>, &Incoming) -> WriteDecision`.
- `store::changes` and `store::apply_push` take a `&Caller`. Overlays store their owner.
- `/changes` filters per caller, and hidden rows advance the cursor (at most 5,000 rows scanned per page).

**Tests:** Unit tests for the whole matrix in `access.rs`, including tombstone retyping and overlays; `crates/server/tests/api_enforcement.rs` with a Manager, an Editor with Selected and a Viewer with None: read filters, paging with most rows hidden, every role's writes, overlay ownership and `key_id` 0, tombstones, a conflict that doesn't leak, `stale_key`, non-members.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/server/src/access.rs b/crates/server/src/access.rs
new file mode 100644
index 0000000000000000000000000000000000000000..7d6c9caeced3cba20b7e86944c735ce507263372
--- /dev/null
+++ b/crates/server/src/access.rs
@@ -0,0 +1,453 @@
+//! The role and scope rules of spec §2, as pure decisions.
+//!
+//! The server enforces the table from a record's `rtype` and `id` and the
+//! caller's grant, and never opens an envelope. [`can_read`] filters
+//! `/changes`; [`check_write`] judges each pushed record.
+//!
+//! Record types are the strings `core-store` writes: `node`, `credential`,
+//! the trust records `known_host`, `pinned_cert` and `insecure_ack`,
+//! `vault_settings`, `vault_header` and `overlay`. A sync tombstone keeps the
+//! `rtype` of the record it deletes, but the server does not trust that: a
+//! delete is judged by the `rtype` of the live row it deletes. Any other
+//! `rtype` is a record this server doesn't know, which only a Manager may
+//! write.
+
+use halo_server_api::{Role, Scope, RTYPE_CREDENTIAL, RTYPE_OVERLAY};
+use uuid::Uuid;
+
+const RTYPE_NODE: &str = "node";
+const TRUST_RTYPES: [&str; 3] = ["known_host", "pinned_cert", "insecure_ack"];
+const MANAGER_RTYPES: [&str; 2] = ["vault_settings", "vault_header"];
+
+/// Who is asking: a member's role and scope.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct Caller {
+    pub user_id: Uuid,
+    pub role: Role,
+    pub scope: Scope,
+}
+
+impl Caller {
+    pub fn new(user_id: Uuid, role: Role, scope: Scope) -> Caller {
+        Caller {
+            user_id,
+            role,
+            scope,
+        }
+    }
+
+    /// A Manager with scope All, who may do everything but touch another
+    /// member's overlays.
+    pub fn manager(user_id: Uuid) -> Caller {
+        Caller::new(user_id, Role::Manager, Scope::All)
+    }
+
+    /// Whether this caller's scope covers the credential record `id`.
+    fn covers(&self, id: &str) -> bool {
+        match &self.scope {
+            Scope::All => true,
+            Scope::None => false,
+            Scope::Selected(ids) => Uuid::parse_str(id).is_ok_and(|id| ids.contains(&id)),
+        }
+    }
+}
+
+/// The stored row a push would replace.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct ExistingRow {
+    pub rtype: String,
+    /// A tombstone: the id has no live record.
+    pub deleted: bool,
+    /// The overlay's owner; `None` for every other record.
+    pub owner_id: Option<Uuid>,
+}
+
+impl ExistingRow {
+    fn live(&self) -> bool {
+        !self.deleted
+    }
+}
+
+/// The part of a pushed record the rules look at.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub struct Incoming<'a> {
+    pub id: &'a str,
+    pub rtype: &'a str,
+    pub deleted: bool,
+    pub key_id: u32,
+}
+
+/// What to do with one pushed record.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum WriteDecision {
+    Allow,
+    Forbidden,
+    /// The record's `key_id` is older than the vault's, which is this value.
+    StaleKey(u32),
+}
+
+/// Whether `caller` may be served the record (`rtype`, `id`) whose overlay
+/// owner is `owner`. Credentials go to scope All or to a Selected list
+/// holding the id, overlays only to their owner, everything else to every
+/// member. Tombstones follow the same rule as the record they delete.
+pub fn can_read(caller: &Caller, rtype: &str, id: &str, owner: Option<Uuid>) -> bool {
+    match rtype {
+        RTYPE_OVERLAY => owner == Some(caller.user_id),
+        RTYPE_CREDENTIAL => caller.covers(id),
+        _ => true,
+    }
+}
+
+/// Judges one pushed record against the role table (spec §2), the overlay
+/// owner and the vault's current `key_id`.
+///
+/// - Overlays: any role, `key_id` 0, only where the id is unused or is the
+///   caller's own overlay (live or deleted). No one, Managers included, turns
+///   a record (live or deleted) into an overlay or back.
+/// - Everything else: `key_id` equal to `vault_key_id` (lower is
+///   [`StaleKey`](WriteDecision::StaleKey), higher is forbidden), then by role:
+///   Viewers may only create trust records; Editors may do everything except
+///   write `vault_settings` and `vault_header`, but creating or deleting a
+///   credential needs scope All and editing one needs it in their scope;
+///   Managers may do everything. Changing a live record's `rtype` and unknown
+///   `rtype`s are Manager only.
+/// - A delete is judged as the stored row it deletes; "create" means the id
+///   has no live row.
+pub fn check_write(
+    caller: &Caller,
+    vault_key_id: u32,
+    existing: Option<&ExistingRow>,
+    incoming: &Incoming<'_>,
+) -> WriteDecision {
+    let live = existing.filter(|row| row.live());
+    // Whose rules apply: a delete takes those of the row it deletes.
+    let rtype = match existing {
+        Some(row) if incoming.deleted => row.rtype.as_str(),
+        _ => incoming.rtype,
+    };
+
+    // Another member's overlay is untouchable, even as a tombstone.
+    if let Some(row) = existing {
+        if row.rtype == RTYPE_OVERLAY && row.owner_id != Some(caller.user_id) {
+            return WriteDecision::Forbidden;
+        }
+    }
+    // An overlay and a non-overlay never trade places, live or deleted, for
+    // anyone: the id's kind is fixed by its first write.
+    if let Some(row) = existing {
+        if (row.rtype == RTYPE_OVERLAY) != (rtype == RTYPE_OVERLAY) {
+            return WriteDecision::Forbidden;
+        }
+    }
+    if rtype == RTYPE_OVERLAY {
+        // Here `existing` is None or an overlay of the caller's.
+        return if incoming.key_id == 0 {
+            WriteDecision::Allow
+        } else {
+            WriteDecision::Forbidden
+        };
+    }
+    // Re-typing a record, live or deleted, is Manager only: a tombstone's
+    // type is what other members see of the delete.
+    if existing.is_some_and(|row| row.rtype != rtype) && !manages(caller) {
+        return WriteDecision::Forbidden;
+    }
+
+    if !role_allows(caller, rtype, incoming.id, live.is_some(), incoming.deleted) {
+        return WriteDecision::Forbidden;
+    }
+    match incoming.key_id.cmp(&vault_key_id) {
+        std::cmp::Ordering::Equal => WriteDecision::Allow,
+        std::cmp::Ordering::Less => WriteDecision::StaleKey(vault_key_id),
+        std::cmp::Ordering::Greater => WriteDecision::Forbidden,
+    }
+}
+
+fn manages(caller: &Caller) -> bool {
+    caller.role == Role::Manager
+}
+
+/// The role table for a non-overlay record of type `rtype`; `exists` is
+/// whether the id has a live row.
+fn role_allows(caller: &Caller, rtype: &str, id: &str, exists: bool, deleting: bool) -> bool {
+    match caller.role {
+        Role::Manager => true,
+        Role::Viewer => TRUST_RTYPES.contains(&rtype) && !exists && !deleting,
+        Role::Editor => match rtype {
+            _ if MANAGER_RTYPES.contains(&rtype) => false,
+            RTYPE_CREDENTIAL if exists && !deleting => caller.covers(id),
+            RTYPE_CREDENTIAL => caller.scope == Scope::All,
+            RTYPE_NODE => true,
+            _ => TRUST_RTYPES.contains(&rtype),
+        },
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    const ME: Uuid = Uuid::from_u128(1);
+    const OTHER: Uuid = Uuid::from_u128(2);
+    const MINE: &str = "00000000-0000-0000-0000-0000000000a1";
+    const NOT_MINE: &str = "00000000-0000-0000-0000-0000000000a2";
+
+    fn mine() -> Uuid {
+        Uuid::parse_str(MINE).unwrap()
+    }
+
+    fn viewer() -> Caller {
+        Caller::new(ME, Role::Viewer, Scope::None)
+    }
+    fn editor(scope: Scope) -> Caller {
+        Caller::new(ME, Role::Editor, scope)
+    }
+    fn selected() -> Scope {
+        Scope::Selected(vec![mine()])
+    }
+
+    fn row(rtype: &str) -> ExistingRow {
+        ExistingRow {
+            rtype: rtype.into(),
+            deleted: false,
+            owner_id: None,
+        }
+    }
+    fn tomb(rtype: &str) -> ExistingRow {
+        ExistingRow {
+            deleted: true,
+            ..row(rtype)
+        }
+    }
+    fn overlay(owner: Uuid) -> ExistingRow {
+        ExistingRow {
+            owner_id: Some(owner),
+            ..row("overlay")
+        }
+    }
+
+    fn put<'a>(id: &'a str, rtype: &'a str) -> Incoming<'a> {
+        Incoming {
+            id,
+            rtype,
+            deleted: false,
+            key_id: if rtype == "overlay" { 0 } else { 2 },
+        }
+    }
+    fn del<'a>(id: &'a str, rtype: &'a str) -> Incoming<'a> {
+        Incoming {
+            deleted: true,
+            ..put(id, rtype)
+        }
+    }
+
+    fn judge(caller: &Caller, existing: Option<&ExistingRow>, incoming: Incoming<'_>) -> bool {
+        check_write(caller, 2, existing, &incoming) == WriteDecision::Allow
+    }
+
+    #[test]
+    fn reads_follow_scope_and_overlay_owner() {
+        let manager = Caller::manager(ME);
+        let none = viewer();
+        let sel = editor(selected());
+        assert!(can_read(&manager, "credential", NOT_MINE, None));
+        assert!(!can_read(&none, "credential", MINE, None));
+        assert!(can_read(&sel, "credential", MINE, None));
+        assert!(!can_read(&sel, "credential", NOT_MINE, None));
+        assert!(!can_read(&sel, "credential", "not-a-uuid", None));
+        for rtype in ["node", "known_host", "vault_settings", "vault_header", "x"] {
+            for who in [&manager, &none, &sel] {
+                assert!(can_read(who, rtype, "n", None), "{rtype}");
+            }
+        }
+        // Overlays: only the owner, even a Manager; unowned ones nobody.
+        assert!(can_read(&manager, "overlay", "o", Some(ME)));
+        assert!(!can_read(&manager, "overlay", "o", Some(OTHER)));
+        assert!(!can_read(&manager, "overlay", "o", None));
+    }
+
+    #[test]
+    fn viewers_only_create_trust_records_and_overlays() {
+        let v = viewer();
+        for rtype in ["known_host", "pinned_cert", "insecure_ack"] {
+            assert!(judge(&v, None, put("t", rtype)));
+            assert!(judge(&v, Some(&tomb(rtype)), put("t", rtype)));
+            assert!(!judge(&v, Some(&row(rtype)), put("t", rtype)), "replace");
+            assert!(!judge(&v, Some(&row(rtype)), del("t", rtype)), "delete");
+            assert!(!judge(&v, None, del("t", rtype)), "delete of nothing");
+        }
+        for rtype in ["node", "credential", "vault_settings", "vault_header", "x"] {
+            assert!(!judge(&v, None, put(MINE, rtype)), "{rtype}");
+            assert!(!judge(&v, Some(&row(rtype)), put(MINE, rtype)), "{rtype}");
+        }
+        assert!(judge(&v, None, put("o", "overlay")));
+        assert!(judge(&v, Some(&overlay(ME)), put("o", "overlay")));
+        assert!(judge(&v, Some(&overlay(ME)), del("o", "overlay")));
+    }
+
+    #[test]
+    fn editors_write_all_but_settings_and_header() {
+        let e = editor(Scope::None);
+        for rtype in ["node", "known_host", "pinned_cert", "insecure_ack"] {
+            assert!(judge(&e, None, put("n", rtype)), "{rtype}");
+            assert!(judge(&e, Some(&row(rtype)), put("n", rtype)), "{rtype}");
+            assert!(judge(&e, Some(&row(rtype)), del("n", rtype)), "{rtype}");
+        }
+        for rtype in ["vault_settings", "vault_header", "mystery"] {
+            assert!(!judge(&e, None, put("n", rtype)), "{rtype}");
+            assert!(!judge(&e, Some(&row(rtype)), put("n", rtype)), "{rtype}");
+            assert!(!judge(&e, Some(&row(rtype)), del("n", rtype)), "{rtype}");
+        }
+    }
+
+    #[test]
+    fn editor_credentials_follow_scope() {
+        let all = editor(Scope::All);
+        let sel = editor(selected());
+        let none = editor(Scope::None);
+        let c = row("credential");
+        // Creating and deleting need scope All.
+        assert!(judge(&all, None, put(NOT_MINE, "credential")));
+        assert!(judge(
+            &all,
+            Some(&tomb("credential")),
+            put(MINE, "credential")
+        ));
+        assert!(judge(&all, Some(&c), del(NOT_MINE, "credential")));
+        for who in [&sel, &none] {
+            assert!(!judge(who, None, put(MINE, "credential")));
+            assert!(!judge(
+                who,
+                Some(&tomb("credential")),
+                put(MINE, "credential")
+            ));
+            assert!(!judge(who, Some(&c), del(MINE, "credential")));
+        }
+        // Editing needs the credential in scope.
+        assert!(judge(&all, Some(&c), put(NOT_MINE, "credential")));
+        assert!(judge(&sel, Some(&c), put(MINE, "credential")));
+        assert!(!judge(&sel, Some(&c), put(NOT_MINE, "credential")));
+        assert!(!judge(&none, Some(&c), put(MINE, "credential")));
+    }
+
+    #[test]
+    fn managers_write_everything_but_other_overlays() {
+        let m = Caller::manager(ME);
+        for rtype in [
+            "node",
+            "credential",
+            "known_host",
+            "vault_settings",
+            "vault_header",
+            "mystery",
+        ] {
+            assert!(judge(&m, None, put(MINE, rtype)), "{rtype}");
+            assert!(judge(&m, Some(&row(rtype)), put(MINE, rtype)), "{rtype}");
+            assert!(judge(&m, Some(&row(rtype)), del(MINE, rtype)), "{rtype}");
+        }
+        assert!(!judge(&m, Some(&overlay(OTHER)), put("o", "overlay")));
+        assert!(!judge(&m, Some(&overlay(OTHER)), del("o", "overlay")));
+    }
+
+    #[test]
+    fn a_delete_follows_the_live_row_not_its_own_rtype() {
+        let v = viewer();
+        let e = editor(Scope::None);
+        // A tombstone labelled as a trust record over a node, a credential
+        // or settings is judged as the node, credential or settings.
+        for (who, live) in [
+            (&v, "node"),
+            (&e, "credential"),
+            (&e, "vault_settings"),
+            (&v, "credential"),
+        ] {
+            assert!(!judge(who, Some(&row(live)), del(MINE, "known_host")));
+        }
+        // A tombstone labelled as an overlay over someone's node is judged
+        // as the node, so a Viewer cannot delete it.
+        assert!(!judge(&v, Some(&row("node")), del(MINE, "overlay")));
+        // And one labelled as a node over another's overlay is forbidden.
+        assert!(!judge(&e, Some(&overlay(OTHER)), del("o", "node")));
+        // Labelled honestly it is allowed.
+        assert!(judge(&e, Some(&row("node")), del(MINE, "node")));
+    }
+
+    #[test]
+    fn overlays_belong_to_their_owner_with_key_id_zero() {
+        let e = editor(Scope::Selected(vec![]));
+        assert!(judge(&e, None, put("o", "overlay")));
+        assert!(!judge(&e, Some(&overlay(OTHER)), put("o", "overlay")));
+        assert!(!judge(&e, Some(&overlay(OTHER)), del("o", "overlay")));
+        // An overlay row with no owner is nobody's.
+        assert!(!judge(&e, Some(&row("overlay")), put("o", "overlay")));
+        let with = |key_id| Incoming {
+            key_id,
+            ..put("o", "overlay")
+        };
+        assert!(!judge(&e, None, with(1)));
+        assert!(!judge(&e, None, with(2)));
+        // No record turns into an overlay or back.
+        assert!(!judge(&e, Some(&row("node")), put("n", "overlay")));
+        let m = Caller::manager(ME);
+        assert!(!judge(&m, Some(&row("node")), put("n", "overlay")));
+        assert!(!judge(&m, Some(&overlay(ME)), put("o", "node")));
+        // A tombstoned id may be reused by its owner.
+        let mine_tomb = ExistingRow {
+            owner_id: Some(ME),
+            ..tomb("overlay")
+        };
+        assert!(judge(&e, Some(&mine_tomb), put("o", "overlay")));
+    }
+
+    #[test]
+    fn key_id_must_match_the_vault() {
+        let m = Caller::manager(ME);
+        let at = |key_id| Incoming {
+            key_id,
+            ..put("n", "node")
+        };
+        assert_eq!(check_write(&m, 2, None, &at(2)), WriteDecision::Allow);
+        assert_eq!(check_write(&m, 2, None, &at(1)), WriteDecision::StaleKey(2));
+        assert_eq!(check_write(&m, 2, None, &at(0)), WriteDecision::StaleKey(2));
+        assert_eq!(check_write(&m, 2, None, &at(3)), WriteDecision::Forbidden);
+        // A forbidden write is forbidden, not stale.
+        assert_eq!(
+            check_write(&viewer(), 2, None, &at(1)),
+            WriteDecision::Forbidden
+        );
+        // Deletes carry the key id too.
+        let tombstone = Incoming {
+            key_id: 1,
+            ..del("n", "node")
+        };
+        assert_eq!(
+            check_write(&m, 2, Some(&row("node")), &tombstone),
+            WriteDecision::StaleKey(2)
+        );
+    }
+
+    #[test]
+    fn changing_the_rtype_of_a_live_record_is_manager_only() {
+        let e = editor(Scope::All);
+        let m = Caller::manager(ME);
+        assert!(!judge(&e, Some(&row("node")), put("n", "known_host")));
+        assert!(judge(&m, Some(&row("node")), put("n", "known_host")));
+        // A tombstone's type is kept too: a non-Manager can't re-type it.
+        assert!(!judge(&e, Some(&tomb("credential")), put("n", "node")));
+        assert!(!judge(&e, Some(&tomb("credential")), put("n", "overlay")));
+        assert!(judge(&e, Some(&tomb("credential")), put("n", "credential")));
+        assert!(judge(&m, Some(&tomb("credential")), put("n", "node")));
+        let v = viewer();
+        assert!(!judge(&v, Some(&tomb("credential")), put("n", "overlay")));
+        assert!(!judge(&v, Some(&tomb("known_host")), put("n", "overlay")));
+        assert!(!judge(&v, Some(&tomb("node")), put("n", "known_host")));
+        // Not even a Manager turns a tombstone into an overlay or back.
+        assert!(!judge(&m, Some(&tomb("credential")), put("n", "overlay")));
+        let mine_tomb = ExistingRow {
+            owner_id: Some(ME),
+            ..tomb("overlay")
+        };
+        assert!(!judge(&m, Some(&mine_tomb), put("n", "node")));
+        assert!(!judge(&e, Some(&mine_tomb), put("n", "node")));
+    }
+}
diff --git a/crates/server/src/api/vaults.rs b/crates/server/src/api/vaults.rs
index 3ce8c7f0d8ede0e47c38d50321180a99b988f7a3..8d1416ec71bdb6da34d604ff6febe7d99a785606 100644
--- a/crates/server/src/api/vaults.rs
+++ b/crates/server/src/api/vaults.rs
@@ -17,6 +17,7 @@ use super::auth::MAX_WRAPPED_KEY;
 use super::extract::{ApiJson, Authed};
 use super::members::check_genesis;
 use super::Failure;
+use crate::access::Caller;
 use crate::store::{self, CreateVault, GrantRow, Vault};
 use crate::{AppState, StoreError};
 
@@ -172,7 +173,8 @@ pub async fn delete(
     Ok(StatusCode::NO_CONTENT)
 }
 
-/// `GET /vaults/{v}/changes?cursor=&limit=`.
+/// `GET /vaults/{v}/changes?cursor=&limit=`: the records my grant may read
+/// (spec §2); the others only advance the cursor.
 pub async fn changes(
     State(state): State<AppState>,
     auth: Authed,
@@ -191,10 +193,9 @@ pub async fn changes(
         .run(move |conn| -> Result<ChangesResponse, Failure> {
             // One read transaction: the grant check and the page see the same snapshot.
             let tx = conn.transaction().map_err(StoreError::from)?;
-            if store::grant_for(&tx, id, auth.user_id)?.is_none() {
-                return Err(no_vault());
-            }
-            let page = store::changes(&tx, id, cursor, limit)?;
+            let grant = store::grant_for(&tx, id, auth.user_id)?.ok_or_else(no_vault)?;
+            let caller = Caller::new(auth.user_id, grant.role, grant.scope);
+            let page = store::changes(&tx, id, &caller, cursor, limit)?;
             tx.commit().map_err(StoreError::from)?;
             if cursor > page.head {
                 return Err(Failure(ApiError {
@@ -233,7 +234,8 @@ fn check_batch(req: &PushRequest) -> Result<(), Failure> {
     Ok(())
 }
 
-/// `POST /vaults/{v}/records`: per record `ok(seq)` or `conflict(server copy)`.
+/// `POST /vaults/{v}/records`: per record `ok(seq)`, `conflict(server copy)`,
+/// `stale_key` or `forbidden`, as my role and scope allow (spec §2).
 pub async fn push(
     State(state): State<AppState>,
     auth: Authed,
@@ -250,13 +252,8 @@ pub async fn push(
                 .transaction_with_behavior(TransactionBehavior::Immediate)
                 .map_err(StoreError::from)?;
             let grant = store::grant_for(&tx, id, auth.user_id)?.ok_or_else(no_vault)?;
-            if !grant.role.can_write() {
-                return Err(Failure::new(
-                    ErrorCode::Forbidden,
-                    "your role can't change this vault",
-                ));
-            }
-            let outcome = store::apply_push(&tx, id, &req.records, now)?;
+            let caller = Caller::new(auth.user_id, grant.role, grant.scope);
+            let outcome = store::apply_push(&tx, id, &caller, &req.records, now)?;
             let members = store::vault_members(&tx, id)?;
             tx.commit().map_err(StoreError::from)?;
             Ok((outcome, members))
diff --git a/crates/server/src/db.rs b/crates/server/src/db.rs
index f61eb1962967a81e4c5378716138f21360abff2f..413e4c50f3da79667030d77cce7d518c088a8db7 100644
--- a/crates/server/src/db.rs
+++ b/crates/server/src/db.rs
@@ -559,7 +559,13 @@ mod tests {
             )?;
             assert_eq!(removed, None);
 
-            let page = crate::store::changes(conn, vault, 0, 10)?;
+            let page = crate::store::changes(
+                conn,
+                vault,
+                &crate::access::Caller::manager(uuid::Uuid::nil()),
+                0,
+                10,
+            )?;
             let view: Vec<_> = page
                 .records
                 .iter()
diff --git a/crates/server/src/lib.rs b/crates/server/src/lib.rs
index af4fcdc20144c392e0226c09ea8f9577594d21ce..47fee6bf2bbdfe818c2f2fc8b51a39e01ad07276 100644
--- a/crates/server/src/lib.rs
+++ b/crates/server/src/lib.rs
@@ -4,6 +4,7 @@
 //! The web admin ([`web`]) is mounted next to the API with [`app_with`].
 #![forbid(unsafe_code)]
 
+pub mod access;
 pub mod admin;
 pub mod api;
 pub mod backup;
diff --git a/crates/server/src/store/members.rs b/crates/server/src/store/members.rs
index d87b2d6ff922a5dce29d4d4a67ac8a49213ee1cc..5062a161822016a0cd191953d0369bd641edf957 100644
--- a/crates/server/src/store/members.rs
+++ b/crates/server/src/store/members.rs
@@ -289,6 +289,7 @@ pub fn delete_overlays(
 #[cfg(test)]
 mod tests {
     use super::*;
+    use crate::access::Caller;
     use crate::store::fixtures::user_with_keys;
     use crate::store::{apply_push, changes, create_vault, grant_for, test_conn, vault_members};
     use halo_server_api::RecordIn;
@@ -571,36 +572,34 @@ mod tests {
         let (conn, vault, ada, bob) = setup();
         let mk = |id: &str, rtype: &str| RecordIn {
             rtype: rtype.into(),
+            key_id: u32::from(rtype != "overlay"),
             ..rec(id)
         };
         apply_push(
             &conn,
             vault,
-            &[
-                mk("o1", "overlay"),
-                mk("o2", "overlay"),
-                mk("o3", "overlay"),
-                mk("h", "host"),
-            ],
+            &Caller::manager(ada),
+            &[mk("o1", "overlay"), mk("o2", "overlay"), mk("h", "host")],
+            0,
+        )
+        .unwrap();
+        apply_push(
+            &conn,
+            vault,
+            &Caller::manager(bob),
+            &[mk("o3", "overlay")],
             0,
         )
         .unwrap();
-        for (id, owner) in [("o1", ada), ("o2", ada), ("o3", bob)] {
-            conn.execute(
-                "UPDATE records SET owner_id = ?3 WHERE vault_id = ?1 AND id = ?2",
-                params![vault, id, owner],
-            )
-            .unwrap();
-        }
         assert_eq!(delete_overlays(&conn, vault, ada).unwrap(), 2);
         assert_eq!(delete_overlays(&conn, vault, ada).unwrap(), 0);
-        let ids: Vec<String> = changes(&conn, vault, 0, 10)
+        let ids: Vec<String> = changes(&conn, vault, &Caller::manager(bob), 0, 10)
             .unwrap()
             .records
             .into_iter()
             .map(|r| r.id)
             .collect();
-        assert_eq!(ids, ["o3", "h"]);
+        assert_eq!(ids, ["h", "o3"]);
     }
 
     fn rec(id: &str) -> RecordIn {
diff --git a/crates/server/src/store/records.rs b/crates/server/src/store/records.rs
index bd5e2b8cf2da2a0e5e3d9d273c4c1319e6d5cbbf..7b5f1be162b6703adb97077f270b4aac3d8e4c20 100644
--- a/crates/server/src/store/records.rs
+++ b/crates/server/src/store/records.rs
@@ -1,9 +1,12 @@
 //! Records with a per-vault, strictly increasing `seq`.
 
-use halo_server_api::{Blob, ChangesResponse, PushResult, RecordIn, RecordOut, MAX_CHANGES_BYTES};
+use halo_server_api::{
+    Blob, ChangesResponse, PushResult, RecordIn, RecordOut, MAX_CHANGES_BYTES, RTYPE_OVERLAY,
+};
 use rusqlite::{params, Connection, OptionalExtension, Row};
 use uuid::Uuid;
 
+use crate::access::{can_read, check_write, Caller, ExistingRow, Incoming, WriteDecision};
 use crate::StoreError;
 
 /// What a push did: per-record results in request order, and the highest
@@ -48,50 +51,81 @@ pub fn vault_head(conn: &Connection, vault_id: Uuid) -> Result<u64, StoreError>
     Ok(next.map_or(0, |next| seq_out(next - 1)))
 }
 
-/// Records with `seq > cursor`, ascending, at most `limit` (callers clamp
-/// it) and, past the first, at most [`MAX_CHANGES_BYTES`] of envelopes; and
-/// the vault's `head`. Callers refuse a `cursor` above `head`.
+/// Most rows one `/changes` request examines, so a caller who may read
+/// little of a large vault can't hold the database for long. A page that
+/// hits it carries `more` and the cursor it reached, possibly with no records.
+const MAX_SCANNED: usize = 5_000;
+
+/// The records `caller` may read with `seq > cursor`, ascending, at most
+/// `limit` (callers clamp it) and, past the first, at most
+/// [`MAX_CHANGES_BYTES`] of envelopes; and the vault's `head`. Records the
+/// caller may not read (see [`can_read`]) are skipped but still advance
+/// `next_cursor`, and `head` still counts them. Callers refuse a `cursor`
+/// above `head`.
 pub fn changes(
     conn: &Connection,
     vault_id: Uuid,
+    caller: &Caller,
     cursor: u64,
     limit: u32,
 ) -> Result<ChangesResponse, StoreError> {
-    changes_within(conn, vault_id, cursor, limit, MAX_CHANGES_BYTES)
+    changes_within(
+        conn,
+        vault_id,
+        caller,
+        cursor,
+        limit,
+        MAX_CHANGES_BYTES,
+        MAX_SCANNED,
+    )
 }
 
 fn changes_within(
     conn: &Connection,
     vault_id: Uuid,
+    caller: &Caller,
     cursor: u64,
     limit: u32,
     max_bytes: usize,
+    max_scanned: usize,
 ) -> Result<ChangesResponse, StoreError> {
     let mut stmt = conn.prepare(&format!(
-        "SELECT {RECORD_COLUMNS} FROM records WHERE vault_id = ?1 AND seq > ?2
-         ORDER BY seq LIMIT ?3"
+        "SELECT {RECORD_COLUMNS}, owner_id FROM records WHERE vault_id = ?1 AND seq > ?2
+         ORDER BY seq"
     ))?;
-    let mut rows = stmt.query(params![vault_id, seq_in(cursor), i64::from(limit) + 1])?;
+    let mut rows = stmt.query(params![vault_id, seq_in(cursor)])?;
     let mut records: Vec<RecordOut> = Vec::new();
     let mut bytes = 0usize;
+    let mut scanned = 0usize;
+    let mut next_cursor = cursor;
     let mut more = false;
     // Rows are read one at a time, so a page never loads more than it sends
-    // plus one record.
+    // plus one record. `next_cursor` is the last row consumed, so a row that
+    // ends the page is read again first on the next one.
     while let Some(row) = rows.next()? {
-        if records.len() == limit as usize {
+        if scanned == max_scanned {
             more = true;
             break;
         }
         let record = record_from_row(row)?;
+        let owner: Option<Uuid> = row.get(7)?;
+        if !can_read(caller, &record.rtype, &record.id, owner) {
+            scanned += 1;
+            next_cursor = record.seq;
+            continue;
+        }
         let size = record.envelope.as_bytes().len();
-        if !records.is_empty() && bytes.saturating_add(size) > max_bytes {
+        if records.len() == limit as usize
+            || (!records.is_empty() && bytes.saturating_add(size) > max_bytes)
+        {
             more = true;
             break;
         }
+        scanned += 1;
         bytes = bytes.saturating_add(size);
+        next_cursor = record.seq;
         records.push(record);
     }
-    let next_cursor = records.last().map_or(cursor, |r| r.seq);
     Ok(ChangesResponse {
         records,
         next_cursor,
@@ -101,60 +135,110 @@ fn changes_within(
     })
 }
 
-/// Applies a batch. A record is written when the stored copy's `seq` equals
-/// its `base_seq`, or when there's no stored copy (whatever `base_seq` says);
-/// otherwise it's a conflict carrying the stored copy. Each write takes the
-/// vault's next `seq`. Run inside a (write) transaction.
+/// Applies a batch for `caller`, who holds the grant on `vault_id`. Each
+/// record is first judged by [`check_write`]: `forbidden` or `stale_key`
+/// results write nothing. Then it's written when the stored copy's `seq`
+/// equals its `base_seq`, or when there's no stored copy (whatever
+/// `base_seq` says); otherwise it's a conflict carrying the stored copy,
+/// unless the caller may not read that copy, which is `forbidden` so the
+/// copy isn't leaked. Each write takes the vault's next `seq`. Overlays are
+/// stored with the caller as owner; a delete keeps the stored `rtype`. Run
+/// inside a (write) transaction.
 pub fn apply_push(
     conn: &Connection,
     vault_id: Uuid,
+    caller: &Caller,
     records: &[RecordIn],
     now: i64,
 ) -> Result<PushOutcome, StoreError> {
-    let mut next: i64 = conn.query_row(
-        "SELECT next_seq FROM vault_seq WHERE vault_id = ?1",
+    let (mut next, vault_key_id): (i64, u32) = conn.query_row(
+        "SELECT s.next_seq, v.key_id FROM vault_seq s JOIN vaults v ON v.id = s.vault_id
+         WHERE s.vault_id = ?1",
         [vault_id],
-        |row| row.get(0),
+        |row| Ok((row.get(0)?, row.get(1)?)),
     )?;
     let mut results = Vec::with_capacity(records.len());
     let mut last_seq = None;
     for record in records {
         let stored = conn
             .query_row(
-                &format!("SELECT {RECORD_COLUMNS} FROM records WHERE vault_id = ?1 AND id = ?2"),
+                &format!(
+                    "SELECT {RECORD_COLUMNS}, owner_id FROM records
+                     WHERE vault_id = ?1 AND id = ?2"
+                ),
                 params![vault_id, record.id],
-                record_from_row,
+                |row| Ok((record_from_row(row)?, row.get::<_, Option<Uuid>>(7)?)),
             )
             .optional()?;
-        if let Some(server) = stored {
-            if server.seq != record.base_seq {
-                results.push(PushResult::Conflict {
+        let existing = stored.as_ref().map(|(server, owner)| ExistingRow {
+            rtype: server.rtype.clone(),
+            deleted: server.deleted,
+            owner_id: *owner,
+        });
+        let incoming = Incoming {
+            id: &record.id,
+            rtype: &record.rtype,
+            deleted: record.deleted,
+            key_id: record.key_id,
+        };
+        match check_write(caller, vault_key_id, existing.as_ref(), &incoming) {
+            WriteDecision::Allow => {}
+            WriteDecision::Forbidden => {
+                results.push(PushResult::Forbidden {
+                    id: record.id.clone(),
+                });
+                continue;
+            }
+            WriteDecision::StaleKey(key_id) => {
+                results.push(PushResult::StaleKey {
                     id: record.id.clone(),
-                    server,
+                    key_id,
+                });
+                continue;
+            }
+        }
+        if let Some((server, owner)) = stored {
+            if server.seq != record.base_seq {
+                results.push(if can_read(caller, &server.rtype, &server.id, owner) {
+                    PushResult::Conflict {
+                        id: record.id.clone(),
+                        server,
+                    }
+                } else {
+                    PushResult::Forbidden {
+                        id: record.id.clone(),
+                    }
                 });
                 continue;
             }
         }
+        let rtype = existing
+            .as_ref()
+            .filter(|_| record.deleted)
+            .map_or(record.rtype.as_str(), |row| row.rtype.as_str());
+        let owner = (rtype == RTYPE_OVERLAY).then_some(caller.user_id);
         let seq = next;
         next += 1;
         conn.execute(
             "INSERT INTO records
-             (vault_id, id, rtype, schema, seq, envelope, deleted, updated_at, key_id)
-             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
+             (vault_id, id, rtype, schema, seq, envelope, deleted, updated_at, key_id, owner_id)
+             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
              ON CONFLICT (vault_id, id) DO UPDATE SET
                rtype = excluded.rtype, schema = excluded.schema, seq = excluded.seq,
                envelope = excluded.envelope, deleted = excluded.deleted,
-               updated_at = excluded.updated_at, key_id = excluded.key_id",
+               updated_at = excluded.updated_at, key_id = excluded.key_id,
+               owner_id = excluded.owner_id",
             params![
                 vault_id,
                 record.id,
-                record.rtype,
+                rtype,
                 record.schema,
                 seq,
                 record.envelope.as_bytes(),
                 record.deleted,
                 now,
-                record.key_id
+                record.key_id,
+                owner
             ],
         )?;
         results.push(PushResult::Ok {
@@ -174,6 +258,7 @@ pub fn apply_push(
 mod tests {
     use super::*;
     use crate::store::{create_user, create_vault, delete_vault, test_conn, vault_stats};
+    use halo_server_api::{Role, Scope};
 
     fn rec(id: &str, base_seq: u64, body: u8) -> RecordIn {
         RecordIn {
@@ -187,6 +272,10 @@ mod tests {
         }
     }
 
+    fn manager() -> Caller {
+        Caller::manager(Uuid::nil())
+    }
+
     fn setup() -> (Connection, Uuid) {
         let conn = test_conn();
         let ada = create_user(&conn, "ada", false, 0).unwrap();
@@ -206,30 +295,38 @@ mod tests {
         apply_push(
             &conn,
             vault,
+            &Caller::manager(Uuid::nil()),
             &[big("a", 40), big("b", 40), big("c", 100), big("d", 10)],
             0,
         )
         .unwrap();
-        let page = changes_within(&conn, vault, 0, 500, 90).unwrap();
+        let page = changes_within(&conn, vault, &manager(), 0, 500, 90, 1000).unwrap();
         let ids: Vec<&str> = page.records.iter().map(|r| r.id.as_str()).collect();
         assert_eq!(ids, ["a", "b"]);
         assert_eq!((page.next_cursor, page.more), (2, true));
         // A record over the budget comes alone.
-        let page = changes_within(&conn, vault, 2, 500, 90).unwrap();
+        let page = changes_within(&conn, vault, &manager(), 2, 500, 90, 1000).unwrap();
         assert_eq!(page.records.len(), 1);
         assert_eq!((page.next_cursor, page.more), (3, true));
-        let page = changes_within(&conn, vault, 3, 500, 90).unwrap();
+        let page = changes_within(&conn, vault, &manager(), 3, 500, 90, 1000).unwrap();
         assert_eq!(page.records[0].id, "d");
         assert_eq!((page.next_cursor, page.more), (4, false));
         // The count limit still applies.
-        let page = changes_within(&conn, vault, 0, 1, 1000).unwrap();
+        let page = changes_within(&conn, vault, &manager(), 0, 1, 1000, 1000).unwrap();
         assert_eq!((page.records.len(), page.more), (1, true));
     }
 
     #[test]
     fn writes_take_increasing_seqs_and_conflicts_return_the_stored_copy() {
         let (conn, vault) = setup();
-        let out = apply_push(&conn, vault, &[rec("a", 0, 1), rec("b", 0, 2)], 10).unwrap();
+        let out = apply_push(
+            &conn,
+            vault,
+            &Caller::manager(Uuid::nil()),
+            &[rec("a", 0, 1), rec("b", 0, 2)],
+            10,
+        )
+        .unwrap();
         assert_eq!(
             out.results,
             vec![
@@ -245,7 +342,14 @@ mod tests {
         );
         assert_eq!(out.last_seq, Some(2));
         // Stale base: conflict with the server copy; fresh base: ok.
-        let out = apply_push(&conn, vault, &[rec("a", 0, 9), rec("b", 2, 3)], 11).unwrap();
+        let out = apply_push(
+            &conn,
+            vault,
+            &Caller::manager(Uuid::nil()),
+            &[rec("a", 0, 9), rec("b", 2, 3)],
+            11,
+        )
+        .unwrap();
         match &out.results[0] {
             PushResult::Conflict { id, server } => {
                 assert_eq!(id, "a");
@@ -261,7 +365,14 @@ mod tests {
             }
         );
         // A record the server doesn't have is accepted whatever its base.
-        let out = apply_push(&conn, vault, &[rec("c", 42, 4)], 12).unwrap();
+        let out = apply_push(
+            &conn,
+            vault,
+            &Caller::manager(Uuid::nil()),
+            &[rec("c", 42, 4)],
+            12,
+        )
+        .unwrap();
         assert_eq!(
             out.results[0],
             PushResult::Ok {
@@ -270,14 +381,28 @@ mod tests {
             }
         );
         // All conflicts: no seq written.
-        let out = apply_push(&conn, vault, &[rec("c", 1, 4)], 13).unwrap();
+        let out = apply_push(
+            &conn,
+            vault,
+            &Caller::manager(Uuid::nil()),
+            &[rec("c", 1, 4)],
+            13,
+        )
+        .unwrap();
         assert_eq!(out.last_seq, None);
     }
 
     #[test]
     fn duplicate_ids_in_one_batch_conflict_after_the_first() {
         let (conn, vault) = setup();
-        let out = apply_push(&conn, vault, &[rec("a", 0, 1), rec("a", 0, 2)], 1).unwrap();
+        let out = apply_push(
+            &conn,
+            vault,
+            &Caller::manager(Uuid::nil()),
+            &[rec("a", 0, 1), rec("a", 0, 2)],
+            1,
+        )
+        .unwrap();
         assert!(matches!(out.results[0], PushResult::Ok { seq: 1, .. }));
         assert!(matches!(out.results[1], PushResult::Conflict { .. }));
     }
@@ -286,14 +411,19 @@ mod tests {
     fn changes_page_in_seq_order_with_tombstones() {
         let (conn, vault) = setup();
         let batch: Vec<_> = (0..5).map(|i| rec(&format!("r{i}"), 0, i)).collect();
-        apply_push(&conn, vault, &batch, 1).unwrap();
+        apply_push(&conn, vault, &Caller::manager(Uuid::nil()), &batch, 1).unwrap();
         let mut delete = rec("r1", 2, 0);
         delete.deleted = true;
         delete.envelope = Blob::default();
-        apply_push(&conn, vault, &[delete], 2).unwrap();
+        apply_push(&conn, vault, &Caller::manager(Uuid::nil()), &[delete], 2).unwrap();
 
-        assert_eq!(changes(&conn, vault, 0, 1).unwrap().head, 6);
-        let page = changes(&conn, vault, 0, 2).unwrap();
+        assert_eq!(
+            changes(&conn, vault, &Caller::manager(Uuid::nil()), 0, 1)
+                .unwrap()
+                .head,
+            6
+        );
+        let page = changes(&conn, vault, &Caller::manager(Uuid::nil()), 0, 2).unwrap();
         let ids: Vec<_> = page
             .records
             .iter()
@@ -301,12 +431,12 @@ mod tests {
             .collect();
         assert_eq!(ids, [("r0", 1), ("r2", 3)]);
         assert_eq!((page.next_cursor, page.more), (3, true));
-        let page = changes(&conn, vault, 3, 10).unwrap();
+        let page = changes(&conn, vault, &Caller::manager(Uuid::nil()), 3, 10).unwrap();
         let ids: Vec<_> = page.records.iter().map(|r| r.id.as_str()).collect();
         assert_eq!(ids, ["r3", "r4", "r1"]);
         assert!(page.records[2].deleted && page.records[2].envelope.is_empty());
         assert_eq!((page.next_cursor, page.more), (6, false));
-        let page = changes(&conn, vault, 6, 10).unwrap();
+        let page = changes(&conn, vault, &Caller::manager(Uuid::nil()), 6, 10).unwrap();
         assert!(page.records.is_empty());
         assert_eq!((page.next_cursor, page.more), (6, false));
 
@@ -314,7 +444,7 @@ mod tests {
         assert_eq!((stats.record_count, stats.size_bytes), (4, 16));
         assert_eq!(stats.last_change, Some(2));
         delete_vault(&conn, vault, 3).unwrap();
-        let page = changes(&conn, vault, 0, 10).unwrap();
+        let page = changes(&conn, vault, &Caller::manager(Uuid::nil()), 0, 10).unwrap();
         assert!(page.records.is_empty());
         assert_eq!(page.head, 6, "the counter outlives the records");
     }
@@ -323,16 +453,30 @@ mod tests {
     fn a_recreated_vault_carries_on_above_its_old_seqs() {
         let (conn, vault) = setup();
         assert_eq!(vault_head(&conn, vault).unwrap(), 0);
-        apply_push(&conn, vault, &[rec("a", 0, 1), rec("b", 0, 2)], 1).unwrap();
+        apply_push(
+            &conn,
+            vault,
+            &Caller::manager(Uuid::nil()),
+            &[rec("a", 0, 1), rec("b", 0, 2)],
+            1,
+        )
+        .unwrap();
         let owner = crate::store::get_vault(&conn, vault)
             .unwrap()
             .unwrap()
             .owner_id;
         delete_vault(&conn, vault, 2).unwrap();
         create_vault(&conn, vault, owner, &[1], 3).unwrap();
-        let out = apply_push(&conn, vault, &[rec("a", 0, 3)], 4).unwrap();
+        let out = apply_push(
+            &conn,
+            vault,
+            &Caller::manager(Uuid::nil()),
+            &[rec("a", 0, 3)],
+            4,
+        )
+        .unwrap();
         assert_eq!(out.last_seq, Some(3));
-        let page = changes(&conn, vault, 0, 10).unwrap();
+        let page = changes(&conn, vault, &Caller::manager(Uuid::nil()), 0, 10).unwrap();
         assert_eq!(page.records.len(), 1);
         assert_eq!((page.head, page.next_cursor), (3, 3));
         assert_eq!(vault_head(&conn, Uuid::new_v4()).unwrap(), 0);
@@ -341,34 +485,205 @@ mod tests {
     #[test]
     fn records_keep_their_key_id() {
         let (conn, vault) = setup();
-        let at = |id: &str, key_id: u32| RecordIn {
+        let mgr = manager();
+        let at = |id: &str, rtype: &str, key_id: u32| RecordIn {
             key_id,
+            rtype: rtype.into(),
             ..rec(id, 0, 1)
         };
-        apply_push(&conn, vault, &[at("a", 1), at("b", 0), at("c", 3)], 0).unwrap();
-        let page = changes(&conn, vault, 0, 10).unwrap();
+        apply_push(&conn, vault, &mgr, &[at("a", "host", 1)], 0).unwrap();
+        crate::store::set_vault_key_id(&conn, vault, 3).unwrap();
+        apply_push(
+            &conn,
+            vault,
+            &mgr,
+            &[at("c", "host", 3), at("o", "overlay", 0)],
+            0,
+        )
+        .unwrap();
+        let page = changes(&conn, vault, &mgr, 0, 10).unwrap();
         let ids: Vec<(&str, u32)> = page
             .records
             .iter()
             .map(|r| (r.id.as_str(), r.key_id))
             .collect();
-        assert_eq!(ids, [("a", 1), ("b", 0), ("c", 3)]);
+        assert_eq!(ids, [("a", 1), ("c", 3), ("o", 0)]);
         // An update takes the new key id; a conflict reports the stored one.
+        let stale = RecordIn {
+            base_seq: 1,
+            ..at("a", "host", 1)
+        };
+        let out = apply_push(&conn, vault, &mgr, &[stale], 1).unwrap();
+        assert_eq!(
+            out.results[0],
+            PushResult::StaleKey {
+                id: "a".into(),
+                key_id: 3
+            }
+        );
         let out = apply_push(
             &conn,
             vault,
+            &mgr,
             &[RecordIn {
-                key_id: 5,
-                ..rec("a", 1, 2)
+                base_seq: 1,
+                ..at("a", "host", 3)
             }],
             1,
         )
         .unwrap();
         assert!(matches!(out.results[0], PushResult::Ok { .. }));
-        let out = apply_push(&conn, vault, &[rec("a", 1, 3)], 2).unwrap();
+        let out = apply_push(
+            &conn,
+            vault,
+            &mgr,
+            &[RecordIn {
+                base_seq: 1,
+                ..at("a", "host", 3)
+            }],
+            2,
+        )
+        .unwrap();
         match &out.results[0] {
-            PushResult::Conflict { server, .. } => assert_eq!(server.key_id, 5),
+            PushResult::Conflict { server, .. } => assert_eq!(server.key_id, 3),
             other => panic!("{other:?}"),
         }
     }
+
+    fn caller(role: Role, scope: Scope) -> Caller {
+        Caller::new(Uuid::from_u128(7), role, scope)
+    }
+
+    /// Credentials the caller can't read are skipped but advance the cursor
+    /// and count toward `head`.
+    #[test]
+    fn filtered_records_advance_the_cursor_and_never_stall_a_page() {
+        let (conn, vault) = setup();
+        let mine = Uuid::from_u128(1);
+        let cred = |id: &str| RecordIn {
+            rtype: "credential".into(),
+            ..rec(id, 0, 1)
+        };
+        let mut batch: Vec<RecordIn> = (10..20u128)
+            .map(|n| cred(&Uuid::from_u128(n).to_string()))
+            .collect();
+        batch.push(cred(&mine.to_string()));
+        batch.push(rec("host", 0, 2));
+        apply_push(&conn, vault, &manager(), &batch, 0).unwrap();
+        let viewer = caller(Role::Viewer, Scope::Selected(vec![mine]));
+
+        // Ten hidden credentials come first: the first page already
+        // reaches the first visible one.
+        let page = changes_within(&conn, vault, &viewer, 0, 1, 1000, 1000).unwrap();
+        let ids: Vec<&str> = page.records.iter().map(|r| r.id.as_str()).collect();
+        assert_eq!(ids, [mine.to_string()]);
+        assert_eq!((page.next_cursor, page.more, page.head), (11, true, 12));
+        // The next page resumes there and ends at the end.
+        let page = changes_within(&conn, vault, &viewer, 11, 1, 1000, 1000).unwrap();
+        assert_eq!(page.records[0].id, "host");
+        assert_eq!((page.next_cursor, page.more), (12, false));
+
+        // A scan cap returns an empty page that still moves the cursor.
+        let page = changes_within(&conn, vault, &viewer, 0, 10, 1000, 4).unwrap();
+        assert!(page.records.is_empty());
+        assert_eq!((page.next_cursor, page.more), (4, true));
+        let mut cursor = 0;
+        let mut seen = Vec::new();
+        for _ in 0..20 {
+            let page = changes_within(&conn, vault, &viewer, cursor, 10, 1000, 4).unwrap();
+            assert!(page.next_cursor > cursor || !page.more, "must progress");
+            seen.extend(page.records.iter().map(|r| r.id.clone()));
+            cursor = page.next_cursor;
+            if !page.more {
+                break;
+            }
+        }
+        assert_eq!(seen, [mine.to_string(), "host".to_string()]);
+        assert_eq!(cursor, 12);
+
+        // Only hidden records at the end: no records, cursor at the last one.
+        let page = changes_within(&conn, vault, &viewer, 12, 10, 1000, 1000).unwrap();
+        assert_eq!(
+            (page.records.len(), page.next_cursor, page.more),
+            (0, 12, false)
+        );
+        apply_push(
+            &conn,
+            vault,
+            &manager(),
+            &[cred(&Uuid::from_u128(99).to_string())],
+            1,
+        )
+        .unwrap();
+        let page = changes(&conn, vault, &viewer, 12, 10).unwrap();
+        assert_eq!(
+            (page.records.len(), page.next_cursor, page.more, page.head),
+            (0, 13, false, 13)
+        );
+    }
+
+    #[test]
+    fn overlays_are_stored_for_the_caller_and_read_only_by_them() {
+        let (conn, vault) = setup();
+        let ada = caller(Role::Editor, Scope::None);
+        let bea = Caller::new(Uuid::from_u128(8), Role::Viewer, Scope::None);
+        let overlay = |id: &str, key_id: u32| RecordIn {
+            rtype: "overlay".into(),
+            key_id,
+            ..rec(id, 0, 1)
+        };
+        let out = apply_push(&conn, vault, &ada, &[overlay("o", 0)], 0).unwrap();
+        assert!(matches!(out.results[0], PushResult::Ok { seq: 1, .. }));
+        let owner: Option<Uuid> = conn
+            .query_row("SELECT owner_id FROM records WHERE id = 'o'", [], |r| {
+                r.get(0)
+            })
+            .unwrap();
+        assert_eq!(owner, Some(ada.user_id));
+        assert_eq!(changes(&conn, vault, &ada, 0, 10).unwrap().records.len(), 1);
+        let page = changes(&conn, vault, &bea, 0, 10).unwrap();
+        assert!(page.records.is_empty());
+        assert_eq!((page.next_cursor, page.head), (1, 1));
+        // Another member's overlay, even with a stale base, is `forbidden`:
+        // the server copy stays out of the result. Same for a Manager.
+        for who in [&bea, &Caller::manager(Uuid::from_u128(9))] {
+            let out = apply_push(&conn, vault, who, &[overlay("o", 0)], 1).unwrap();
+            assert_eq!(out.results, [PushResult::Forbidden { id: "o".into() }]);
+            assert_eq!(out.last_seq, None);
+        }
+        // The owner's own stale write is a plain conflict.
+        let out = apply_push(&conn, vault, &ada, &[overlay("o", 0)], 1).unwrap();
+        assert!(matches!(out.results[0], PushResult::Conflict { .. }));
+        // An overlay needs key id 0.
+        let out = apply_push(&conn, vault, &ada, &[overlay("p", 1)], 1).unwrap();
+        assert_eq!(out.results, [PushResult::Forbidden { id: "p".into() }]);
+    }
+
+    #[test]
+    fn a_tombstone_keeps_the_rtype_it_deletes() {
+        let (conn, vault) = setup();
+        let ed = caller(Role::Editor, Scope::None);
+        apply_push(
+            &conn,
+            vault,
+            &ed,
+            &[RecordIn {
+                rtype: "node".into(),
+                ..rec("n", 0, 1)
+            }],
+            0,
+        )
+        .unwrap();
+        let tomb = RecordIn {
+            rtype: "known_host".into(),
+            deleted: true,
+            ..rec("n", 1, 0)
+        };
+        let out = apply_push(&conn, vault, &ed, &[tomb], 1).unwrap();
+        assert!(matches!(out.results[0], PushResult::Ok { .. }));
+        let rtype: String = conn
+            .query_row("SELECT rtype FROM records WHERE id = 'n'", [], |r| r.get(0))
+            .unwrap();
+        assert_eq!(rtype, "node");
+    }
 }
diff --git a/crates/server/src/store/rotations.rs b/crates/server/src/store/rotations.rs
index 935f4ab68830392f4189ee6b231f97b433f15ebe..6f24e9556c624a82655d6a0989b5c6cb87e05e72 100644
--- a/crates/server/src/store/rotations.rs
+++ b/crates/server/src/store/rotations.rs
@@ -276,6 +276,7 @@ pub fn commit_staged_rotation(
 #[cfg(test)]
 mod tests {
     use super::*;
+    use crate::access::Caller;
     use crate::store::{
         apply_push, changes, create_user, create_vault, get_vault, test_conn, vault_head,
     };
@@ -297,7 +298,7 @@ mod tests {
             base_seq,
             envelope: Blob(vec![body; 3]),
             deleted: false,
-            key_id: 1,
+            key_id: u32::from(rtype != "overlay"),
         }
     }
 
@@ -401,6 +402,7 @@ mod tests {
         apply_push(
             &conn,
             vault,
+            &Caller::manager(Uuid::nil()),
             &[
                 rec("b", "host", 0, 1),
                 rec("a", "host", 0, 1),
@@ -415,7 +417,7 @@ mod tests {
             deleted: true,
             ..rec("gone", "host", 3, 0)
         };
-        apply_push(&conn, vault, &[tomb], 1).unwrap();
+        apply_push(&conn, vault, &Caller::manager(Uuid::nil()), &[tomb], 1).unwrap();
         let head = vault_head(&conn, vault).unwrap();
         assert_eq!(head, 5);
         let rotation = open(&conn, vault, ada, 10);
@@ -431,7 +433,7 @@ mod tests {
                 last_seq: Some(7)
             }
         );
-        let page = changes(&conn, vault, 0, 100).unwrap();
+        let page = changes(&conn, vault, &Caller::manager(Uuid::nil()), 0, 100).unwrap();
         let view: Vec<_> = page
             .records
             .iter()
@@ -450,7 +452,7 @@ mod tests {
         assert_eq!(
             view,
             [
-                ("ov", 4, 1, 1, 1),
+                ("ov", 4, 0, 1, 1),
                 ("gone", 5, 1, 1, 0),
                 ("a", 6, 2, 2, 8),
                 ("b", 7, 2, 2, 7)
@@ -488,6 +490,7 @@ mod tests {
         apply_push(
             &conn,
             vault,
+            &Caller::manager(Uuid::nil()),
             &[
                 rec("a", "host", 0, 1),
                 rec("b", "host", 0, 1),
@@ -515,10 +518,18 @@ mod tests {
         )
         .unwrap();
         // b changes after staging, c is deleted; e was never staged.
-        apply_push(&conn, vault, &[rec("b", "host", 2, 2)], 11).unwrap();
         apply_push(
             &conn,
             vault,
+            &Caller::manager(Uuid::nil()),
+            &[rec("b", "host", 2, 2)],
+            11,
+        )
+        .unwrap();
+        apply_push(
+            &conn,
+            vault,
+            &Caller::manager(Uuid::nil()),
             &[RecordIn {
                 deleted: true,
                 ..rec("c", "host", 3, 0)
@@ -526,13 +537,20 @@ mod tests {
             11,
         )
         .unwrap();
-        let before = changes(&conn, vault, 0, 100).unwrap().records;
+        let before = changes(&conn, vault, &Caller::manager(Uuid::nil()), 0, 100)
+            .unwrap()
+            .records;
 
         assert_eq!(
             commit_staged_rotation(&conn, &rotation, 20).unwrap(),
             StagedCommit::ChangedSinceStage(["b", "c", "e", "ov", "zz"].map(String::from).to_vec())
         );
-        assert_eq!(changes(&conn, vault, 0, 100).unwrap().records, before);
+        assert_eq!(
+            changes(&conn, vault, &Caller::manager(Uuid::nil()), 0, 100)
+                .unwrap()
+                .records,
+            before
+        );
         assert_eq!(get_vault(&conn, vault).unwrap().unwrap().key_id, 1);
         assert!(open_rotation(&conn, vault).unwrap().is_some());
         assert_eq!(staged_count(&conn, rotation.id).unwrap(), 6);
diff --git a/crates/server/tests/api_enforcement.rs b/crates/server/tests/api_enforcement.rs
new file mode 100644
index 0000000000000000000000000000000000000000..7c989a50c6863a99ad3f69ebbbd3fce8cde84fab
--- /dev/null
+++ b/crates/server/tests/api_enforcement.rs
@@ -0,0 +1,563 @@
+//! Roles and credential scopes on `/changes` and pushes (spec §2): a
+//! Manager (`ada`), an Editor holding one credential (`bea`) and a Viewer
+//! with scope None (`cy`).
+
+mod common;
+
+use common::shared::{grant_keys, Account};
+use halo_server::testing::TestServer;
+use halo_server_api::{Blob, ChangesResponse, PushRequest, PushResponse, PushResult, RecordIn};
+use halo_vault_log::{Role, Scope};
+use uuid::Uuid;
+
+struct World {
+    server: TestServer,
+    vault: Uuid,
+    /// The credential `bea` holds, and one she doesn't.
+    held: Uuid,
+    other: Uuid,
+    ada: Account,
+    bea: Account,
+    cy: Account,
+}
+
+async fn world() -> World {
+    let server = TestServer::start().await;
+    let ada = Account::new(&server, "ada").await;
+    let bea = Account::new(&server, "bea").await;
+    let cy = Account::new(&server, "cy").await;
+    let vault = Uuid::new_v4();
+    ada.create_vault(&server, vault).await;
+    let (held, other) = (Uuid::new_v4(), Uuid::new_v4());
+    let scope = Scope::Selected(vec![held]);
+    ada.append_ok(
+        vault,
+        ada.add_body(vault, &bea, Role::Editor, scope),
+        Some(grant_keys(bea.id(), false, &[held])),
+    )
+    .await;
+    ada.append_ok(
+        vault,
+        ada.add_body(vault, &cy, Role::Viewer, Scope::None),
+        Some(grant_keys(cy.id(), false, &[])),
+    )
+    .await;
+    World {
+        server,
+        vault,
+        held,
+        other,
+        ada,
+        bea,
+        cy,
+    }
+}
+
+fn rec(id: impl ToString, rtype: &str, base_seq: u64) -> RecordIn {
+    RecordIn {
+        id: id.to_string(),
+        rtype: rtype.into(),
+        schema: 1,
+        base_seq,
+        envelope: Blob(vec![9; 8]),
+        deleted: false,
+        key_id: u32::from(rtype != "overlay"),
+    }
+}
+
+fn tomb(id: impl ToString, rtype: &str, base_seq: u64) -> RecordIn {
+    RecordIn {
+        deleted: true,
+        envelope: Blob::default(),
+        ..rec(id, rtype, base_seq)
+    }
+}
+
+impl World {
+    async fn push(&self, who: &Account, records: Vec<RecordIn>) -> Vec<PushResult> {
+        let resp = who
+            .post(
+                &format!("/vaults/{}/records", self.vault),
+                &PushRequest { records },
+            )
+            .await;
+        assert_eq!(resp.status(), 200);
+        resp.json::<PushResponse>().await.unwrap().results
+    }
+
+    /// Pushes one record and returns its result.
+    async fn push1(&self, who: &Account, record: RecordIn) -> PushResult {
+        self.push(who, vec![record]).await.remove(0)
+    }
+
+    async fn changes(&self, who: &Account, query: &str) -> ChangesResponse {
+        let resp = who
+            .get(&format!("/vaults/{}/changes{query}", self.vault))
+            .await;
+        assert_eq!(resp.status(), 200);
+        resp.json().await.unwrap()
+    }
+
+    /// The ids of everything `who` is served, following `more`.
+    async fn visible(&self, who: &Account, limit: u32) -> (Vec<String>, u64) {
+        let (mut cursor, mut ids) = (0, Vec::new());
+        for _ in 0..100 {
+            let page = self
+                .changes(who, &format!("?cursor={cursor}&limit={limit}"))
+                .await;
+            assert!(page.next_cursor > cursor || !page.more, "stalled");
+            ids.extend(page.records.iter().map(|r| r.id.clone()));
+            cursor = page.next_cursor;
+            if !page.more {
+                return (ids, cursor);
+            }
+        }
+        panic!("paging did not end");
+    }
+
+    async fn set_key_id(&self, key_id: u32) {
+        let vault = self.vault;
+        self.server
+            .state
+            .db()
+            .run(move |conn| halo_server::store::set_vault_key_id(conn, vault, key_id))
+            .await
+            .unwrap();
+    }
+}
+
+fn ok(result: &PushResult) -> bool {
+    matches!(result, PushResult::Ok { .. })
+}
+
+fn forbidden(id: impl ToString) -> PushResult {
+    PushResult::Forbidden { id: id.to_string() }
+}
+
+#[tokio::test]
+async fn reads_are_filtered_by_scope_and_overlay_owner() {
+    let w = world().await;
+    let (held, other) = (w.held.to_string(), w.other.to_string());
+    let pushed = w
+        .push(
+            &w.ada,
+            vec![
+                rec(&other, "credential", 0),
+                rec(&held, "credential", 0),
+                rec("n", "node", 0),
+                rec("ada-o", "overlay", 0),
+            ],
+        )
+        .await;
+    assert!(pushed.iter().all(ok), "{pushed:?}");
+    assert!(ok(&w.push1(&w.bea, rec("bea-o", "overlay", 0)).await));
+    assert!(ok(&w.push1(&w.cy, rec("cy-o", "overlay", 0)).await));
+
+    let (ids, cursor) = w.visible(&w.ada, 100).await;
+    assert_eq!(ids, [other.as_str(), held.as_str(), "n", "ada-o"]);
+    assert_eq!(cursor, 6);
+    let (ids, cursor) = w.visible(&w.bea, 100).await;
+    assert_eq!(ids, [held.as_str(), "n", "bea-o"]);
+    assert_eq!(cursor, 6);
+    let (ids, cursor) = w.visible(&w.cy, 100).await;
+    assert_eq!(ids, ["n", "cy-o"]);
+    assert_eq!(cursor, 6);
+    // Every member sees the same head.
+    for who in [&w.ada, &w.bea, &w.cy] {
+        assert_eq!(w.changes(who, "").await.head, 6);
+    }
+}
+
+#[tokio::test]
+async fn paging_through_mostly_filtered_records_always_finishes() {
+    let w = world().await;
+    let mut batch: Vec<RecordIn> = (0..30)
+        .map(|_| rec(Uuid::new_v4(), "credential", 0))
+        .collect();
+    batch.push(rec("n", "node", 0));
+    assert!(w.push(&w.ada, batch).await.iter().all(ok));
+    for limit in [1, 2, 50] {
+        let (ids, cursor) = w.visible(&w.cy, limit).await;
+        assert_eq!(ids, ["n"], "limit {limit}");
+        assert_eq!(cursor, 31);
+    }
+    // One request skips all the hidden records to reach the visible one.
+    let page = w.changes(&w.cy, "?cursor=0&limit=1").await;
+    assert_eq!(
+        (page.records.len(), page.next_cursor, page.more),
+        (1, 31, false)
+    );
+    let page = w.changes(&w.cy, "?cursor=31").await;
+    assert_eq!(
+        (page.records.len(), page.next_cursor, page.more),
+        (0, 31, false)
+    );
+}
+
+#[tokio::test]
+async fn viewers_create_trust_records_and_overlays_only() {
+    let w = world().await;
+    for rtype in ["known_host", "pinned_cert", "insecure_ack"] {
+        let id = format!("t-{rtype}");
+        let created = w.push1(&w.cy, rec(&id, rtype, 0)).await;
+        let PushResult::Ok { seq, .. } = created else {
+            panic!("{created:?}")
+        };
+        // Replacing or deleting needs an Editor.
+        assert_eq!(w.push1(&w.cy, rec(&id, rtype, seq)).await, forbidden(&id));
+        assert_eq!(w.push1(&w.cy, tomb(&id, rtype, seq)).await, forbidden(&id));
+        assert!(ok(&w.push1(&w.bea, rec(&id, rtype, seq)).await));
+    }
+    for rtype in [
+        "node",
+        "credential",
+        "vault_settings",
+        "vault_header",
+        "mystery",
+    ] {
+        let id = Uuid::new_v4();
+        assert_eq!(w.push1(&w.cy, rec(id, rtype, 0)).await, forbidden(id));
+    }
+    assert!(ok(&w.push1(&w.cy, rec("o", "overlay", 0)).await));
+    // A mixed batch is judged record by record.
+    let results = w
+        .push(&w.cy, vec![rec("n", "node", 0), rec("t", "known_host", 0)])
+        .await;
+    assert_eq!(results[0], forbidden("n"));
+    assert!(ok(&results[1]));
+    // Forbidden writes wrote nothing.
+    assert_eq!(w.changes(&w.ada, "").await.records.len(), 3 + 1);
+}
+
+#[tokio::test]
+async fn editors_write_everything_but_settings_header_and_unknown_types() {
+    let w = world().await;
+    let (held, other) = (w.held.to_string(), w.other.to_string());
+    for rtype in ["node", "known_host", "pinned_cert", "insecure_ack"] {
+        let id = format!("e-{rtype}");
+        let PushResult::Ok { seq, .. } = w.push1(&w.bea, rec(&id, rtype, 0)).await else {
+            panic!()
+        };
+        assert!(ok(&w.push1(&w.bea, rec(&id, rtype, seq)).await));
+        assert!(ok(&w.push1(&w.bea, tomb(&id, rtype, seq + 1)).await));
+    }
+    for rtype in ["vault_settings", "vault_header", "mystery"] {
+        assert_eq!(
+            w.push1(&w.bea, rec(rtype, rtype, 0)).await,
+            forbidden(rtype)
+        );
+    }
+    // The Manager writes them, and an Editor can't replace or delete them.
+    let PushResult::Ok { seq, .. } = w.push1(&w.ada, rec("settings", "vault_settings", 0)).await
+    else {
+        panic!()
+    };
+    assert_eq!(
+        w.push1(&w.bea, rec("settings", "vault_settings", seq))
+            .await,
+        forbidden("settings")
+    );
+    assert_eq!(
+        w.push1(&w.bea, tomb("settings", "vault_settings", seq))
+            .await,
+        forbidden("settings")
+    );
+
+    // Credentials: create and delete need scope All; edit needs the id in scope.
+    assert_eq!(
+        w.push1(&w.bea, rec(&held, "credential", 0)).await,
+        forbidden(&held),
+        "creating, even one she holds the key of"
+    );
+    let PushResult::Ok { seq: held_seq, .. } = w.push1(&w.ada, rec(&held, "credential", 0)).await
+    else {
+        panic!()
+    };
+    let PushResult::Ok { seq: other_seq, .. } = w.push1(&w.ada, rec(&other, "credential", 0)).await
+    else {
+        panic!()
+    };
+    assert!(ok(&w
+        .push1(&w.bea, rec(&held, "credential", held_seq))
+        .await));
+    assert_eq!(
+        w.push1(&w.bea, rec(&other, "credential", other_seq)).await,
+        forbidden(&other)
+    );
+    assert_eq!(
+        w.push1(&w.bea, tomb(&held, "credential", held_seq + 2))
+            .await,
+        forbidden(&held)
+    );
+    // A stale edit of a credential she can't read doesn't leak it either.
+    assert_eq!(
+        w.push1(&w.bea, rec(&other, "credential", 0)).await,
+        forbidden(&other)
+    );
+}
+
+#[tokio::test]
+async fn an_editor_with_scope_all_creates_and_deletes_credentials() {
+    let w = world().await;
+    let id = Uuid::new_v4();
+    w.ada
+        .append_ok(
+            w.vault,
+            Account::change_body(w.vault, w.bea.id(), Role::Editor, Scope::All),
+            Some(grant_keys(w.bea.id(), true, &[])),
+        )
+        .await;
+    let PushResult::Ok { seq, .. } = w.push1(&w.bea, rec(id, "credential", 0)).await else {
+        panic!()
+    };
+    assert!(ok(&w.push1(&w.bea, tomb(id, "credential", seq)).await));
+}
+
+#[tokio::test]
+async fn managers_write_everything() {
+    let w = world().await;
+    for rtype in [
+        "node",
+        "credential",
+        "known_host",
+        "vault_settings",
+        "vault_header",
+        "mystery",
+    ] {
+        let id = Uuid::new_v4();
+        let PushResult::Ok { seq, .. } = w.push1(&w.ada, rec(id, rtype, 0)).await else {
+            panic!("{rtype}")
+        };
+        assert!(ok(&w.push1(&w.ada, rec(id, rtype, seq)).await), "{rtype}");
+        assert!(
+            ok(&w.push1(&w.ada, tomb(id, rtype, seq + 1)).await),
+            "{rtype}"
+        );
+    }
+}
+
+#[tokio::test]
+async fn a_delete_is_judged_by_the_record_it_deletes() {
+    let w = world().await;
+    let held = w.held.to_string();
+    let PushResult::Ok { seq: node, .. } = w.push1(&w.ada, rec("n", "node", 0)).await else {
+        panic!()
+    };
+    let PushResult::Ok { seq: cred, .. } = w.push1(&w.ada, rec(&held, "credential", 0)).await
+    else {
+        panic!()
+    };
+    let PushResult::Ok { seq: settings, .. } = w.push1(&w.ada, rec("s", "vault_settings", 0)).await
+    else {
+        panic!()
+    };
+    // Mislabelled tombstones.
+    assert_eq!(
+        w.push1(&w.cy, tomb("n", "known_host", node)).await,
+        forbidden("n")
+    );
+    assert_eq!(
+        w.push1(&w.cy, tomb("n", "overlay", node)).await,
+        forbidden("n")
+    );
+    assert_eq!(
+        w.push1(&w.bea, tomb(&held, "node", cred)).await,
+        forbidden(&held)
+    );
+    assert_eq!(
+        w.push1(&w.bea, tomb("s", "node", settings)).await,
+        forbidden("s")
+    );
+    // Honest or not, an Editor may delete a node.
+    let result = w.push1(&w.bea, tomb("n", "known_host", node)).await;
+    assert!(ok(&result), "{result:?}");
+    // The tombstone kept the node type, so everyone still gets it.
+    let page = w.changes(&w.cy, "").await;
+    let n = page.records.iter().find(|r| r.id == "n").unwrap();
+    assert_eq!((n.rtype.as_str(), n.deleted), ("node", true));
+}
+
+#[tokio::test]
+async fn overlays_belong_to_their_owner_and_never_leak_in_conflicts() {
+    let w = world().await;
+    let PushResult::Ok { seq, .. } = w.push1(&w.bea, rec("o", "overlay", 0)).await else {
+        panic!()
+    };
+    // Another member, a Manager included, gets `forbidden`: not a conflict
+    // carrying the owner's envelope, nor an overwrite.
+    for who in [&w.cy, &w.ada] {
+        assert_eq!(w.push1(who, rec("o", "overlay", 0)).await, forbidden("o"));
+        assert_eq!(w.push1(who, rec("o", "overlay", seq)).await, forbidden("o"));
+        assert_eq!(
+            w.push1(who, tomb("o", "overlay", seq)).await,
+            forbidden("o")
+        );
+        assert_eq!(w.push1(who, rec("o", "node", seq)).await, forbidden("o"));
+    }
+    // The owner's stale write is an ordinary conflict.
+    assert!(matches!(
+        w.push1(&w.bea, rec("o", "overlay", 0)).await,
+        PushResult::Conflict { .. }
+    ));
+    assert!(ok(&w.push1(&w.bea, rec("o", "overlay", seq)).await));
+    // An overlay's key_id is 0.
+    for key_id in [1, 2] {
+        let record = RecordIn {
+            key_id,
+            ..rec("o2", "overlay", 0)
+        };
+        assert_eq!(w.push1(&w.bea, record).await, forbidden("o2"));
+    }
+    assert!(w.cy.vaults().await.vaults.len() == 1);
+    assert!(w.visible(&w.cy, 10).await.0.is_empty());
+}
+
+#[tokio::test]
+async fn a_tombstone_cannot_be_retyped_to_hide_a_delete() {
+    let w = world().await;
+    let held = w.held.to_string();
+    let PushResult::Ok { seq, .. } = w.push1(&w.ada, rec(&held, "credential", 0)).await else {
+        panic!()
+    };
+    let PushResult::Ok { seq: tomb_seq, .. } =
+        w.push1(&w.ada, tomb(&held, "credential", seq)).await
+    else {
+        panic!()
+    };
+    // A Viewer and an Editor can't turn the tombstone into a live record of
+    // another type; others would then never see the delete.
+    for who in [&w.cy, &w.bea] {
+        for rtype in ["overlay", "node", "known_host"] {
+            assert_eq!(
+                w.push1(who, rec(&held, rtype, tomb_seq)).await,
+                forbidden(&held),
+                "{rtype}"
+            );
+        }
+    }
+    // The tombstone is intact for every member who may read it.
+    for who in [&w.ada, &w.bea] {
+        let page = w.changes(who, "").await;
+        let r = page.records.iter().find(|r| r.id == held).unwrap();
+        assert_eq!((r.rtype.as_str(), r.deleted), ("credential", true));
+    }
+    // A Manager may still re-type it, but not into an overlay.
+    assert_eq!(
+        w.push1(&w.ada, rec(&held, "overlay", tomb_seq)).await,
+        forbidden(&held)
+    );
+    assert!(ok(&w.push1(&w.ada, rec(&held, "node", tomb_seq)).await));
+}
+
+#[tokio::test]
+async fn overlay_ids_are_not_reusable_across_owners_or_kinds() {
+    let w = world().await;
+    let PushResult::Ok { seq, .. } = w.push1(&w.bea, rec("o", "overlay", 0)).await else {
+        panic!()
+    };
+    let PushResult::Ok { seq: tomb_seq, .. } = w.push1(&w.bea, tomb("o", "overlay", seq)).await
+    else {
+        panic!()
+    };
+    // Another member's overlay tombstone, even for a Manager.
+    for who in [&w.cy, &w.ada] {
+        assert_eq!(
+            w.push1(who, rec("o", "overlay", tomb_seq)).await,
+            forbidden("o")
+        );
+        assert_eq!(
+            w.push1(who, rec("o", "node", tomb_seq)).await,
+            forbidden("o")
+        );
+    }
+    // Nor does the owner turn it into another kind of record.
+    assert_eq!(
+        w.push1(&w.bea, rec("o", "node", tomb_seq)).await,
+        forbidden("o")
+    );
+    // The owner may reuse it as an overlay.
+    assert!(ok(&w.push1(&w.bea, rec("o", "overlay", tomb_seq)).await));
+    // An overlay over a live non-overlay record is refused for everyone.
+    let PushResult::Ok { seq: n, .. } = w.push1(&w.ada, rec("n", "node", 0)).await else {
+        panic!()
+    };
+    for who in [&w.ada, &w.bea, &w.cy] {
+        assert_eq!(w.push1(who, rec("n", "overlay", n)).await, forbidden("n"));
+    }
+}
+
+#[tokio::test]
+async fn conflicts_on_unreadable_records_do_not_leak_the_server_copy() {
+    let w = world().await;
+    let other = w.other.to_string();
+    let PushResult::Ok { seq, .. } = w.push1(&w.ada, rec(&other, "credential", 0)).await else {
+        panic!()
+    };
+    for who in [&w.bea, &w.cy] {
+        for base in [0, seq + 5] {
+            assert_eq!(
+                w.push1(who, rec(&other, "credential", base)).await,
+                forbidden(&other)
+            );
+        }
+    }
+    // A reader of the record still gets the ordinary conflict.
+    let result = w.push1(&w.ada, rec(&other, "credential", 0)).await;
+    assert!(matches!(result, PushResult::Conflict { .. }), "{result:?}");
+}
+
+#[tokio::test]
+async fn key_ids_must_match_the_vaults() {
+    let w = world().await;
+    w.set_key_id(2).await;
+    let at = |id: &str, key_id: u32| RecordIn {
+        key_id,
+        ..rec(id, "node", 0)
+    };
+    assert!(ok(&w.push1(&w.ada, at("a", 2)).await));
+    assert_eq!(
+        w.push1(&w.ada, at("b", 1)).await,
+        PushResult::StaleKey {
+            id: "b".into(),
+            key_id: 2
+        }
+    );
+    assert_eq!(
+        w.push1(&w.ada, at("c", 0)).await,
+        PushResult::StaleKey {
+            id: "c".into(),
+            key_id: 2
+        }
+    );
+    assert_eq!(w.push1(&w.ada, at("d", 3)).await, forbidden("d"));
+    // Roles are judged first, so a Viewer's stale node is plain forbidden.
+    assert_eq!(w.push1(&w.cy, at("e", 1)).await, forbidden("e"));
+    // Overlays are exempt.
+    assert!(ok(&w.push1(&w.cy, rec("o", "overlay", 0)).await));
+    // Stale and fresh records in one batch.
+    let results = w.push(&w.bea, vec![at("f", 1), at("g", 2)]).await;
+    assert!(matches!(results[0], PushResult::StaleKey { key_id: 2, .. }));
+    assert!(ok(&results[1]));
+}
+
+#[tokio::test]
+async fn a_non_member_gets_not_found() {
+    let w = world().await;
+    let outsider = Account::new(&w.server, "dee").await;
+    let resp = outsider
+        .post(
+            &format!("/vaults/{}/records", w.vault),
+            &PushRequest {
+                records: vec![rec("n", "node", 0)],
+            },
+        )
+        .await;
+    assert_eq!(resp.status(), 404);
+    assert_eq!(
+        outsider
+            .get(&format!("/vaults/{}/changes", w.vault))
+            .await
+            .status(),
+        404
+    );
+}
diff --git a/crates/server/tests/api_vaults.rs b/crates/server/tests/api_vaults.rs
index 03ac83119e4c44a3b13826daffb235897ab02d09..e5311246110509cfab26a396c813870abc563890 100644
--- a/crates/server/tests/api_vaults.rs
+++ b/crates/server/tests/api_vaults.rs
@@ -350,12 +350,11 @@ async fn other_users_see_nothing_and_only_the_owner_deletes() {
         })
         .unwrap();
     assert_eq!(bob.changes_ok(vault, "").await.records.len(), 1);
-    expect_error(
-        bob.push(vault, vec![record("a", 1, 2)]).await,
-        403,
-        ErrorCode::Forbidden,
-    )
-    .await;
+    // A viewer's push is refused per record, not as a request.
+    assert_eq!(
+        bob.push_ok(vault, vec![record("a", 1, 2)]).await,
+        [PushResult::Forbidden { id: "a".into() }]
+    );
     expect_error(
         bob.delete(&vault.to_string()).await,
         403,
@@ -522,17 +521,22 @@ async fn listing_and_changes_report_the_stored_key_ids_and_log_head() {
     let (ada, _bob) = two_users(&server).await;
     let vault = Uuid::new_v4();
     ada.create(vault).await;
+    ada.push_ok(vault, vec![record("b", 0, 1)]).await;
+    server
+        .state
+        .db()
+        .run_blocking(move |conn| halo_server::store::set_vault_key_id(conn, vault, 3))
+        .unwrap();
     let mut under_key_3 = record("a", 0, 1);
     under_key_3.key_id = 3;
-    ada.push_ok(vault, vec![under_key_3, record("b", 0, 1)])
-        .await;
+    ada.push_ok(vault, vec![under_key_3]).await;
     let page = ada.changes_ok(vault, "").await;
     let keys: Vec<(&str, u32)> = page
         .records
         .iter()
         .map(|r| (r.id.as_str(), r.key_id))
         .collect();
-    assert_eq!(keys, [("a", 3), ("b", 1)]);
+    assert_eq!(keys, [("b", 1), ("a", 3)]);
 
     server
         .state
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A crates/server/src/access.rs crates/server/src/api/vaults.rs crates/server/src/db.rs crates/server/src/lib.rs crates/server/src/store/members.rs crates/server/src/store/records.rs crates/server/src/store/rotations.rs crates/server/tests/api_enforcement.rs crates/server/tests/api_vaults.rs
git commit -m "$(cat <<'MSG'
feat(server): enforce roles and credential scopes on reads and writes

A new pure access module holds the spec section 2 matrix: can_read filters
/changes (credentials by scope, overlays to their owner) and check_write
judges each pushed record (role, scope, overlay ownership, key_id).

- /changes skips unreadable records but still advances the cursor and counts
  them in head; a scan cap keeps one request bounded and always progresses.
- Pushes are judged per record: forbidden or stale_key, never a request-level
  403 for Viewers (who may create trust records and write overlays).
- A conflict on a record the caller cannot read is forbidden, so the server
  copy is not leaked.
- Overlays are stored with the caller as owner and key_id 0; a delete keeps
  the stored rtype and is judged by it; unknown rtypes are Manager only.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

### Task 5: feat(server): add staged key rotation with an atomic commit

**Files:**
- Modify `crates/server-api/src/error.rs`
- Modify `crates/server/src/api/members.rs`
- Modify `crates/server/src/api/mod.rs`
- Create `crates/server/src/api/rotations.rs`
- Modify `crates/server/src/api/vaults.rs`
- Modify `crates/server/src/state.rs`
- Modify `crates/server/src/store/mod.rs`
- Modify `crates/server/src/store/rotations.rs`
- Create `crates/server/tests/api_rotation.rs`

**Interfaces:**
- Consumes: Tasks 2–4.
- Produces:
  - routes in `crates/server/src/api/rotations.rs`: `POST /vaults/{v}/rotations`, `PUT /vaults/{v}/rotations/{r}/records`, `POST /vaults/{v}/rotations/{r}/commit`, `DELETE /vaults/{v}/rotations/{r}`;
  - shared helpers in `api/members.rs`: `replay_stored`, `apply_entry`, `fresh_grant`;
  - `AppState::rekeyed`.
- The commit (spec §5.3) is one transaction in a savepoint. It requires a `remove` for every departed member, then sends `vault_gone` to the departed, then `members_changed` and `rekeyed` to the rest.

**Tests:** `crates/server/tests/api_rotation.rs`:
- the happy path: new seqs and key ids, grants replaced, the removed user locked out, stream events;
- `changed_since_stage` then restaging;
- `rotation_open`;
- abandonment after an hour (manual clock);
- abandon;
- a wrong `base_seq` or `new_key_id`;
- missing departed members;
- bad grants;
- non-Managers and non-members (`not_found`);
- `stale_key` after the commit;
- legacy and narrowed vaults;
- unknown staged ids;
- the staging byte cap.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/server-api/src/error.rs b/crates/server-api/src/error.rs
index 0c3bbd249e3f4d2217885392c50072bc5ad16987..4b217f3dbc5c7e46a4bf4981d6fc0342240bc73a 100644
--- a/crates/server-api/src/error.rs
+++ b/crates/server-api/src/error.rs
@@ -106,13 +106,16 @@ pub enum ErrorCode {
     /// 409: another rotation of this vault is open.
     RotationOpen,
     /// 409: a rotation commit where live records are missing from the staged
-    /// set or changed since staging; the body's `ids` lists them.
+    /// set or changed since staging, or a staging request naming ids that are
+    /// not live non-overlay records of the vault; the body's `ids` lists them.
     ChangedSinceStage,
     /// 409: the member already has a Personal Key set.
     PersonalKeyExists,
     /// 404: the user is not a member of the vault.
     NotAMember,
-    /// 413: request body over [`crate::MAX_BODY_BYTES`].
+    /// 413: request body over [`crate::MAX_BODY_BYTES`], or a rotation
+    /// staging more envelope bytes in total than it may (the larger of 256 MiB
+    /// and twice the vault's live envelope bytes).
     PayloadTooLarge,
     /// 429: too many failures from this address or for this username.
     Throttled,
diff --git a/crates/server/src/api/members.rs b/crates/server/src/api/members.rs
index b90fbe5b2116c7c856a574f78cb85209eaadd100..09ca2bc1908814665a47df65fe26f1a4dd5e9283 100644
--- a/crates/server/src/api/members.rs
+++ b/crates/server/src/api/members.rs
@@ -45,7 +45,7 @@ pub(super) fn scope_from_log(scope: &vlog::Scope) -> api::Scope {
 
 /// A log error as the API reports it: `NoManager` is `last_manager`, every
 /// other error `log_invalid` naming it.
-fn log_failure(err: LogError) -> Failure {
+pub(super) fn log_failure(err: LogError) -> Failure {
     match err {
         LogError::NoManager => Failure::new(
             ErrorCode::LastManager,
@@ -55,7 +55,7 @@ fn log_failure(err: LogError) -> Failure {
     }
 }
 
-fn log_conflict(head: StoredHead) -> Failure {
+pub(super) fn log_conflict(head: StoredHead) -> Failure {
     Failure(ApiError {
         log_head: Some(Box::new(api::LogHead {
             seq: head.seq,
@@ -68,25 +68,36 @@ fn log_conflict(head: StoredHead) -> Failure {
     })
 }
 
-fn forbidden(message: &str) -> Failure {
+pub(super) fn forbidden(message: &str) -> Failure {
     Failure::new(ErrorCode::Forbidden, message)
 }
 
-fn decode_entry(blob: &api::Blob) -> Result<LogEntry, Failure> {
+pub(super) fn decode_entry(blob: &api::Blob) -> Result<LogEntry, Failure> {
     LogEntry::from_bytes(blob.as_bytes()).map_err(log_failure)
 }
 
-/// The vault's stored log, decoded. A stored entry that no longer decodes is
-/// a server fault, not the caller's.
-fn stored_log(conn: &Connection, vault_id: Uuid) -> Result<Vec<LogEntry>, Failure> {
-    store::load_log(conn, vault_id)?
+/// The vault's stored log replayed, or `None` while it has no genesis. A
+/// stored log that no longer decodes or replays is a server fault, not the
+/// caller's.
+pub(super) fn replay_stored(
+    conn: &Connection,
+    vault_id: Uuid,
+) -> Result<Option<LogState>, Failure> {
+    let entries: Vec<LogEntry> = store::load_log(conn, vault_id)?
         .iter()
         .map(|bytes| LogEntry::from_bytes(bytes))
         .collect::<Result<_, _>>()
         .map_err(|err| {
             tracing::error!("stored log of {vault_id} doesn't decode: {err}");
             Failure::internal()
-        })
+        })?;
+    if entries.is_empty() {
+        return Ok(None);
+    }
+    vlog::replay(vault_id, &entries).map(Some).map_err(|err| {
+        tracing::error!("stored log of {vault_id} doesn't replay: {err}");
+        Failure::internal()
+    })
 }
 
 /// Fails with `key_mismatch` unless `keys` are the server's keys for `user`.
@@ -148,7 +159,7 @@ pub(super) fn check_genesis(
 }
 
 /// A sealed key within the size every wrapped key obeys.
-fn sealed(blob: &api::Blob, what: &str) -> Result<Vec<u8>, Failure> {
+pub(super) fn sealed(blob: &api::Blob, what: &str) -> Result<Vec<u8>, Failure> {
     if blob.is_empty() || blob.len() > MAX_WRAPPED_KEY {
         return Err(Failure::bad_request(format!(
             "{what} must be 1-{MAX_WRAPPED_KEY} bytes"
@@ -167,7 +178,7 @@ fn sealed(blob: &api::Blob, what: &str) -> Result<Vec<u8>, Failure> {
 /// - None needs nothing.
 ///
 /// Anything a scope doesn't need and `grant` still carries is refused.
-fn build_keys(
+pub(super) fn build_keys(
     scope: &vlog::Scope,
     cak_key_id: u32,
     grant: Option<&api::GrantKeys>,
@@ -244,6 +255,54 @@ fn check_derived_cak(cak_key_id: u32, scope: &vlog::Scope) -> Result<(), Failure
     Ok(())
 }
 
+/// The rules every appended entry obeys, on `/log` and in a rotation's
+/// commit: it follows the state's head (409 `log_conflict`), its signer is a
+/// manager unless they are leaving (403), an `add` carries the server's keys
+/// for that user (409 `key_mismatch`), and it replays (400 `log_invalid`,
+/// 409 `last_manager`). On success `state` includes the entry.
+pub(super) fn apply_entry(
+    conn: &Connection,
+    state: &mut LogState,
+    entry: &LogEntry,
+) -> Result<(), Failure> {
+    if entry.unsigned().prev_hash != state.head_hash {
+        return Err(log_conflict(StoredHead {
+            seq: state.head_seq,
+            hash: state.head_hash,
+        }));
+    }
+    let signer = entry.signer();
+    let leaving = matches!(entry.body(), EntryBody::Remove { user } if *user == signer);
+    if !state.is_manager(signer) && !leaving {
+        return Err(forbidden("only a manager can change the members"));
+    }
+    if let EntryBody::Add { user, keys, .. } = entry.body() {
+        check_keys(conn, *user, keys)?;
+    }
+    state.apply(entry).map_err(log_failure)
+}
+
+/// A member's new grant at the state's key ids, holding exactly the keys
+/// their scope needs from `grant`.
+pub(super) fn fresh_grant(
+    user: Uuid,
+    role: vlog::Role,
+    scope: &vlog::Scope,
+    key_id: u32,
+    cak_key_id: u32,
+    grant: &api::GrantKeys,
+) -> Result<NewGrant, Failure> {
+    Ok(NewGrant {
+        user_id: user,
+        role: role_from_log(role),
+        scope: scope_from_log(scope),
+        key_id,
+        cak_key_id,
+        wrapped_vk: sealed(&grant.wrapped_vk, "wrapped_vk")?,
+        keys: build_keys(scope, cak_key_id, Some(grant), None)?,
+    })
+}
+
 /// What an appended entry changed, for the pokes after the commit.
 struct Appended {
     head: StoredHead,
@@ -312,33 +371,14 @@ fn append_entry(
     if entry.signer() != caller {
         return Err(forbidden("entries must be signed by you"));
     }
-    let stored = stored_log(tx, vault_id)?;
-    let Some(last) = stored.last() else {
+    let Some(mut state) = replay_stored(tx, vault_id)? else {
         return append_genesis(tx, vault_id, vault.owner_id, caller, entry, now);
     };
-    let head = StoredHead {
-        seq: last.seq(),
-        hash: last.hash(),
-    };
-    if entry.unsigned().prev_hash != head.hash {
-        return Err(log_conflict(head));
-    }
-    let mut state = vlog::replay(vault_id, &stored).map_err(|err| {
-        tracing::error!("stored log of {vault_id} doesn't replay: {err}");
-        Failure::internal()
-    })?;
-    let leaving = matches!(entry.body(), EntryBody::Remove { user } if *user == caller);
-    if !state.is_manager(caller) && !leaving {
-        return Err(forbidden("only a manager can change the members"));
-    }
-    if let EntryBody::Add { user, keys, .. } = entry.body() {
-        check_keys(tx, *user, keys)?;
-    }
     let before = match entry.body() {
         EntryBody::Change { user, .. } => state.member(*user).cloned(),
         _ => None,
     };
-    state.apply(entry).map_err(log_failure)?;
+    apply_entry(tx, &mut state, entry)?;
 
     let mut gone = None;
     match entry.body() {
@@ -352,20 +392,8 @@ fn append_entry(
             let grant = grant
                 .filter(|g| g.user_id == *user)
                 .ok_or_else(|| Failure::bad_request("an add needs that member's sealed keys"))?;
-            store::insert_grant(
-                tx,
-                vault_id,
-                &NewGrant {
-                    user_id: *user,
-                    role: role_from_log(*role),
-                    scope: scope_from_log(scope),
-                    key_id: state.key_id,
-                    cak_key_id: state.cak_key_id,
-                    wrapped_vk: sealed(&grant.wrapped_vk, "wrapped_vk")?,
-                    keys: build_keys(scope, state.cak_key_id, Some(grant), None)?,
-                },
-                now,
-            )?;
+            let new = fresh_grant(*user, *role, scope, state.key_id, state.cak_key_id, grant)?;
+            store::insert_grant(tx, vault_id, &new, now)?;
         }
         EntryBody::Change {
             user, role, scope, ..
diff --git a/crates/server/src/api/mod.rs b/crates/server/src/api/mod.rs
index 3b58d520be0481e4cec8f36cf75a60a3aa91eea0..b462c664dd57260d67068e41db05e6f548130ce3 100644
--- a/crates/server/src/api/mod.rs
+++ b/crates/server/src/api/mod.rs
@@ -5,6 +5,7 @@ mod auth;
 mod error;
 pub mod extract;
 mod members;
+mod rotations;
 pub mod stream;
 mod vaults;
 
@@ -46,6 +47,19 @@ fn api_routes() -> Router<AppState> {
             "/vaults/{vault}/me/personal-key",
             put(members::personal_key),
         )
+        .route("/vaults/{vault}/rotations", post(rotations::start))
+        .route(
+            "/vaults/{vault}/rotations/{rotation}",
+            delete(rotations::abandon),
+        )
+        .route(
+            "/vaults/{vault}/rotations/{rotation}/records",
+            put(rotations::stage),
+        )
+        .route(
+            "/vaults/{vault}/rotations/{rotation}/commit",
+            post(rotations::commit),
+        )
 }
 
 /// The whole app. Equivalent to `app_with(state, Router::new())`.
diff --git a/crates/server/src/api/rotations.rs b/crates/server/src/api/rotations.rs
new file mode 100644
index 0000000000000000000000000000000000000000..ae5b6d17146ea3aaefb48314e6f781e2782b4877
--- /dev/null
+++ b/crates/server/src/api/rotations.rs
@@ -0,0 +1,447 @@
+//! Staged key rotation (spec §5.2, §5.3): `POST /vaults/{v}/rotations`,
+//! `PUT .../{r}/records`, `POST .../{r}/commit` and `DELETE .../{r}`.
+//!
+//! A Manager re-encrypts the vault's records under the new key and stages
+//! them; the commit then swaps the records, the log entries and the grants in
+//! one transaction, so a vault is never half rotated.
+//!
+//! Every request on a rotation first checks, lazily, whether it has been idle
+//! for [`store::ROTATION_IDLE_SECS`] and so is abandoned. A staging request
+//! that succeeds then touches it; a refused request doesn't. Every endpoint
+//! answers 404 `not_found` to a user who isn't a member of the vault.
+
+use std::collections::BTreeSet;
+
+use axum::extract::{Path, State};
+use axum::http::StatusCode;
+use axum::Json;
+use halo_server_api as api;
+use halo_server_api::{ApiError, ErrorCode, MAX_BATCH_RECORDS, RTYPE_OVERLAY};
+use halo_vault_log as vlog;
+use halo_vault_log::{EntryBody, LogEntry};
+use rusqlite::{Connection, Transaction, TransactionBehavior};
+use uuid::Uuid;
+
+use super::extract::{ApiJson, Authed};
+use super::members::{
+    apply_entry, decode_entry, forbidden, fresh_grant, log_conflict, replay_stored,
+};
+use super::vaults::{check_id_and_type, no_vault, vault_id};
+use super::Failure;
+use crate::store::{self, NewGrant, Rotation, StagedCommit, StoredHead, Vault};
+use crate::{AppState, StoreError};
+
+fn rotation_id(raw: &str) -> Result<Uuid, Failure> {
+    Uuid::parse_str(raw).map_err(|_| Failure::not_found())
+}
+
+/// The error for a rotation that doesn't exist (any more): never opened,
+/// committed, abandoned by its owner or by idling for [`store::ROTATION_IDLE_SECS`].
+fn no_rotation() -> Failure {
+    Failure::new(ErrorCode::NotFound, "no such open rotation")
+}
+
+fn immediate(conn: &mut Connection) -> Result<Transaction<'_>, Failure> {
+    Ok(conn
+        .transaction_with_behavior(TransactionBehavior::Immediate)
+        .map_err(StoreError::from)?)
+}
+
+/// The live vault, when `user` is a Manager of it: 404 `not_found` for no such
+/// vault and for a user without a grant (a rotation endpoint is no oracle for
+/// which vaults exist), 403 `forbidden` for a member below Manager.
+fn vault_for_manager(conn: &Connection, vault_id: Uuid, user: Uuid) -> Result<Vault, Failure> {
+    let vault = store::get_vault(conn, vault_id)?
+        .filter(|v| v.deleted_at.is_none())
+        .ok_or_else(no_vault)?;
+    let grant = store::grant_for(conn, vault_id, user)?.ok_or_else(no_vault)?;
+    if grant.role != api::Role::Manager {
+        return Err(forbidden("only a manager can rotate the vault's keys"));
+    }
+    Ok(vault)
+}
+
+/// The vault's open rotation `rotation_id`, abandoning it first if it has
+/// been idle too long. `None` when there is no such rotation; the caller then
+/// commits the transaction so the abandonment sticks.
+fn live_rotation(
+    conn: &Connection,
+    vault_id: Uuid,
+    rotation_id: Uuid,
+    now: i64,
+) -> Result<Option<Rotation>, Failure> {
+    store::abandon_stale_rotation(conn, vault_id, now)?;
+    Ok(store::find_rotation(conn, vault_id, rotation_id)?)
+}
+
+/// `POST /vaults/{v}/rotations`: opens a rotation to `new_key_id` (the
+/// vault's plus one) on the log's head `base_seq`. Manager only. 409
+/// `rotation_open` while another is open (one idle over an hour is abandoned
+/// first), 409 `log_conflict` (with `log_head`) when `base_seq` isn't the head,
+/// 409 `log_missing` before a genesis, 400 for a wrong `new_key_id`.
+pub async fn start(
+    State(state): State<AppState>,
+    auth: Authed,
+    Path(raw): Path<String>,
+    ApiJson(req): ApiJson<api::StartRotationRequest>,
+) -> Result<(StatusCode, Json<api::StartRotationResponse>), Failure> {
+    let id = vault_id(&raw)?;
+    let now = state.now();
+    let rotation = Uuid::new_v4();
+    state
+        .db()
+        .run(move |conn| -> Result<(), Failure> {
+            let tx = immediate(conn)?;
+            let vault = vault_for_manager(&tx, id, auth.user_id)?;
+            let log = replay_stored(&tx, id)?.ok_or_else(|| {
+                Failure::new(
+                    ErrorCode::LogMissing,
+                    "this vault has no membership log yet; post its genesis first",
+                )
+            })?;
+            store::abandon_stale_rotation(&tx, id, now)?;
+            if store::open_rotation(&tx, id)?.is_some() {
+                return Err(Failure::new(
+                    ErrorCode::RotationOpen,
+                    "another rotation of this vault is open",
+                ));
+            }
+            if vault.key_id.checked_add(1) != Some(req.new_key_id) {
+                return Err(Failure::bad_request(format!(
+                    "new_key_id must be {}, the vault's key_id plus one",
+                    vault.key_id.saturating_add(1)
+                )));
+            }
+            if req.base_seq != log.head_seq {
+                return Err(log_conflict(StoredHead {
+                    seq: log.head_seq,
+                    hash: log.head_hash,
+                }));
+            }
+            if !store::create_rotation(
+                &tx,
+                id,
+                rotation,
+                auth.user_id,
+                req.new_key_id,
+                req.base_seq,
+                now,
+            )? {
+                return Err(Failure::new(
+                    ErrorCode::RotationOpen,
+                    "another rotation of this vault is open",
+                ));
+            }
+            tx.commit().map_err(StoreError::from)?;
+            Ok(())
+        })
+        .await?;
+    Ok((
+        StatusCode::CREATED,
+        Json(api::StartRotationResponse {
+            rotation_id: rotation,
+        }),
+    ))
+}
+
+/// `PUT /vaults/{v}/rotations/{r}/records`: stages re-encrypted records (at
+/// most [`MAX_BATCH_RECORDS`] and 16 MiB per request), replacing earlier
+/// copies of the same ids. A record with `deleted` unstages its id.
+///
+/// Every staged id must be a live, non-overlay record of the vault right now,
+/// or the request is refused whole with 409 `changed_since_stage` and the
+/// offending `ids`. The envelopes staged so far (counting each id once) may
+/// not pass [`store::staging_cap`], the larger of
+/// [`store::MIN_STAGED_BYTES`] (256 MiB) and twice the vault's live
+/// envelope bytes: past it the request is refused whole with 413
+/// `payload_too_large`. Only a request that succeeds counts as activity on the
+/// rotation.
+pub async fn stage(
+    State(state): State<AppState>,
+    auth: Authed,
+    Path((raw_vault, raw_rotation)): Path<(String, String)>,
+    ApiJson(req): ApiJson<api::StageRequest>,
+) -> Result<StatusCode, Failure> {
+    let (id, rotation_id) = (vault_id(&raw_vault)?, rotation_id(&raw_rotation)?);
+    if req.records.len() > MAX_BATCH_RECORDS {
+        return Err(Failure::new(
+            ErrorCode::TooManyRecords,
+            format!("at most {MAX_BATCH_RECORDS} records per request"),
+        ));
+    }
+    for record in &req.records {
+        check_id_and_type(&record.id, &record.rtype)?;
+        if record.rtype == RTYPE_OVERLAY {
+            return Err(Failure::bad_request(
+                "overlay records are not re-encrypted by a rotation",
+            ));
+        }
+    }
+    let now = state.now();
+    state
+        .db()
+        .run(move |conn| -> Result<(), Failure> {
+            let tx = immediate(conn)?;
+            vault_for_manager(&tx, id, auth.user_id)?;
+            let Some(rotation) = live_rotation(&tx, id, rotation_id, now)? else {
+                tx.commit().map_err(StoreError::from)?;
+                return Err(no_rotation());
+            };
+            let unknown = store::unstageable_ids(&tx, id, &req.records)?;
+            if !unknown.is_empty() {
+                return Err(Failure(ApiError {
+                    ids: Some(unknown),
+                    ..ApiError::new(
+                        ErrorCode::ChangedSinceStage,
+                        "these are not live records of the vault",
+                    )
+                }));
+            }
+            store::stage_records(&tx, rotation.id, &req.records)?;
+            if store::staged_bytes(&tx, rotation.id)? > store::staging_cap(&tx, id)? {
+                return Err(Failure::new(
+                    ErrorCode::PayloadTooLarge,
+                    "too much is staged for this rotation",
+                ));
+            }
+            store::touch_rotation(&tx, rotation.id, now)?;
+            tx.commit().map_err(StoreError::from)?;
+            Ok(())
+        })
+        .await?;
+    Ok(StatusCode::NO_CONTENT)
+}
+
+/// `DELETE /vaults/{v}/rotations/{r}`: abandons the rotation and its staged
+/// records.
+pub async fn abandon(
+    State(state): State<AppState>,
+    auth: Authed,
+    Path((raw_vault, raw_rotation)): Path<(String, String)>,
+) -> Result<StatusCode, Failure> {
+    let (id, rotation_id) = (vault_id(&raw_vault)?, rotation_id(&raw_rotation)?);
+    let now = state.now();
+    state
+        .db()
+        .run(move |conn| -> Result<(), Failure> {
+            let tx = immediate(conn)?;
+            vault_for_manager(&tx, id, auth.user_id)?;
+            let found = live_rotation(&tx, id, rotation_id, now)?.is_some()
+                && store::abandon_rotation(&tx, id, rotation_id)?;
+            tx.commit().map_err(StoreError::from)?;
+            found.then_some(()).ok_or_else(no_rotation)
+        })
+        .await?;
+    Ok(StatusCode::NO_CONTENT)
+}
+
+/// What a commit did, for the response and the pokes after it.
+struct Committed {
+    key_id: u32,
+    head: StoredHead,
+    /// The members after the rotation.
+    members: Vec<Uuid>,
+    /// Everyone who lost access: removed by the entries or by an
+    /// administrator.
+    departed: Vec<Uuid>,
+}
+
+/// The shape a commit's entries must have: any `remove` or `change` entries,
+/// then exactly one `rotate`, to the rotation's `new_key_id`.
+fn check_entry_shape(entries: &[LogEntry], new_key_id: u32) -> Result<(), Failure> {
+    let invalid = |message: &str| Failure::new(ErrorCode::LogInvalid, message.to_string());
+    let Some((last, before)) = entries.split_last() else {
+        return Err(invalid("a rotation commits at least its rotate entry"));
+    };
+    match last.body() {
+        EntryBody::Rotate { key_id, .. } if *key_id == new_key_id => {}
+        EntryBody::Rotate { .. } => {
+            return Err(invalid("the rotate entry's key_id is not the rotation's"))
+        }
+        _ => return Err(invalid("the last entry must be the rotate")),
+    }
+    if before.iter().any(|e| {
+        !matches!(
+            e.body(),
+            EntryBody::Remove { .. } | EntryBody::Change { .. }
+        )
+    }) {
+        return Err(invalid(
+            "only remove and change entries may precede the rotate",
+        ));
+    }
+    Ok(())
+}
+
+/// The grants a commit installs: exactly one per member of `state`, each
+/// holding the keys its scope needs, at the state's key ids.
+fn grants_for(state: &vlog::LogState, given: &[api::GrantKeys]) -> Result<Vec<NewGrant>, Failure> {
+    let mut seen = BTreeSet::new();
+    let mut grants = Vec::with_capacity(given.len());
+    for grant in given {
+        let member = state.member(grant.user_id).ok_or_else(|| {
+            Failure::bad_request(format!(
+                "a grant for {}, who is not a member after the rotation",
+                grant.user_id
+            ))
+        })?;
+        if !seen.insert(grant.user_id) {
+            return Err(Failure::bad_request(format!(
+                "two grants for {}",
+                grant.user_id
+            )));
+        }
+        grants.push(fresh_grant(
+            grant.user_id,
+            member.role,
+            &member.scope,
+            state.key_id,
+            state.cak_key_id,
+            grant,
+        )?);
+    }
+    if let Some(missing) = state.members.keys().find(|user| !seen.contains(user)) {
+        return Err(Failure::bad_request(format!("no grant for {missing}")));
+    }
+    Ok(grants)
+}
+
+/// The commit proper (spec §5.3). Any error leaves the caller to roll the
+/// whole thing back.
+fn commit_rotation(
+    conn: &Connection,
+    vault: &Vault,
+    rotation: &Rotation,
+    caller: Uuid,
+    req: &api::CommitRotationRequest,
+    now: i64,
+) -> Result<Committed, Failure> {
+    let vault_id = vault.id;
+    let mut state = replay_stored(conn, vault_id)?
+        .ok_or_else(|| Failure::new(ErrorCode::LogMissing, "this vault has no membership log"))?;
+    if state.head_seq != rotation.base_seq {
+        return Err(log_conflict(StoredHead {
+            seq: state.head_seq,
+            hash: state.head_hash,
+        }));
+    }
+    let entries = req
+        .entries
+        .iter()
+        .map(decode_entry)
+        .collect::<Result<Vec<_>, _>>()?;
+    check_entry_shape(&entries, rotation.new_key_id)?;
+    let mut before = store::vault_members(conn, vault_id)?;
+    let admin_removed = store::admin_removed_members(conn, vault_id)?;
+    before.extend(&admin_removed);
+    for entry in &entries {
+        if entry.signer() != caller {
+            return Err(forbidden("entries must be signed by you"));
+        }
+        apply_entry(conn, &mut state, entry)?;
+    }
+    if state.key_id != rotation.new_key_id {
+        return Err(Failure::new(
+            ErrorCode::LogInvalid,
+            "the rotate entry's key_id is not the rotation's",
+        ));
+    }
+    if let Some(kept) = admin_removed
+        .iter()
+        .find(|user| state.members.contains_key(user))
+    {
+        return Err(Failure::new(
+            ErrorCode::LogInvalid,
+            format!("{kept} was removed by an administrator: the entries must remove them"),
+        ));
+    }
+    let grants = grants_for(&state, &req.grants)?;
+
+    match store::commit_staged_rotation(conn, rotation, now)? {
+        StagedCommit::Committed { .. } => {}
+        StagedCommit::ChangedSinceStage(ids) => {
+            return Err(Failure(ApiError {
+                ids: Some(ids),
+                ..ApiError::new(
+                    ErrorCode::ChangedSinceStage,
+                    "records changed since they were staged; stage them again",
+                )
+            }))
+        }
+    }
+    let head = store::append_log(conn, vault_id, &entries, now)?;
+    store::replace_grants(conn, vault_id, &grants, now)?;
+    store::clear_rotation_due(conn, vault_id)?;
+    let departed: Vec<Uuid> = before
+        .into_iter()
+        .filter(|user| !state.members.contains_key(user))
+        .collect();
+    for user in &departed {
+        store::delete_overlays(conn, vault_id, *user)?;
+    }
+    Ok(Committed {
+        key_id: state.key_id,
+        head,
+        members: state.members.keys().copied().collect(),
+        departed,
+    })
+}
+
+/// `POST /vaults/{v}/rotations/{r}/commit`: appends the entries (any
+/// `remove` or `change`, then one `rotate`, all signed by the caller),
+/// replaces the live records with the staged ones under the new key, replaces
+/// the grants and clears `rotation_due`, in one transaction. 409
+/// `log_conflict` when the log moved since the rotation started, 409
+/// `changed_since_stage` (with `ids`) when a live record has no up-to-date
+/// staged copy, 400 `log_invalid` for entries that don't replay, don't end in
+/// the rotate or leave an administrator-removed member in, 400 `bad_request`
+/// for grants that aren't one per remaining member with the right keys. A
+/// failed commit changes nothing.
+///
+/// Afterwards every remaining member's stream gets `members_changed` and then
+/// `rekeyed` (a rotation re-keys everyone's grant, so the member list is worth
+/// refetching even when only the `rotate` was committed), and every member
+/// who lost access gets `vault_gone`.
+pub async fn commit(
+    State(state): State<AppState>,
+    auth: Authed,
+    Path((raw_vault, raw_rotation)): Path<(String, String)>,
+    ApiJson(req): ApiJson<api::CommitRotationRequest>,
+) -> Result<Json<api::CommitRotationResponse>, Failure> {
+    let (id, rotation_id) = (vault_id(&raw_vault)?, rotation_id(&raw_rotation)?);
+    let now = state.now();
+    let done = state
+        .db()
+        .run(move |conn| -> Result<Committed, Failure> {
+            let mut tx = immediate(conn)?;
+            let vault = vault_for_manager(&tx, id, auth.user_id)?;
+            let Some(rotation) = live_rotation(&tx, id, rotation_id, now)? else {
+                tx.commit().map_err(StoreError::from)?;
+                return Err(no_rotation());
+            };
+            // The commit runs in a savepoint so a refusal undoes all of it
+            // (a refused commit isn't activity on the rotation); a lazy
+            // abandonment above still sticks.
+            let mut work = tx.savepoint().map_err(StoreError::from)?;
+            let outcome = commit_rotation(&work, &vault, &rotation, auth.user_id, &req, now);
+            if outcome.is_ok() {
+                work.commit().map_err(StoreError::from)?;
+            } else {
+                work.rollback().map_err(StoreError::from)?;
+                work.commit().map_err(StoreError::from)?;
+            }
+            tx.commit().map_err(StoreError::from)?;
+            outcome
+        })
+        .await?;
+    state.vault_gone(id, &done.departed);
+    state.members_changed(id, &done.members);
+    state.rekeyed(id, done.key_id, &done.members);
+    Ok(Json(api::CommitRotationResponse {
+        key_id: done.key_id,
+        head: api::LogHead {
+            seq: done.head.seq,
+            hash: done.head.hash.to_vec().into(),
+        },
+    }))
+}
diff --git a/crates/server/src/api/vaults.rs b/crates/server/src/api/vaults.rs
index 8d1416ec71bdb6da34d604ff6febe7d99a785606..c2a64c8fe2dc279ef9e585f68b9dd5ada244bc96 100644
--- a/crates/server/src/api/vaults.rs
+++ b/crates/server/src/api/vaults.rs
@@ -212,6 +212,21 @@ pub async fn changes(
     Ok(Json(page))
 }
 
+/// A record id and type within the limits every record obeys.
+pub(super) fn check_id_and_type(id: &str, rtype: &str) -> Result<(), Failure> {
+    if id.is_empty() || id.len() > MAX_RECORD_ID {
+        return Err(Failure::bad_request(format!(
+            "record ids must be 1-{MAX_RECORD_ID} bytes"
+        )));
+    }
+    if rtype.is_empty() || rtype.len() > MAX_RECORD_TYPE {
+        return Err(Failure::bad_request(format!(
+            "record types must be 1-{MAX_RECORD_TYPE} bytes"
+        )));
+    }
+    Ok(())
+}
+
 fn check_batch(req: &PushRequest) -> Result<(), Failure> {
     if req.records.len() > MAX_BATCH_RECORDS {
         return Err(Failure::new(
@@ -219,19 +234,9 @@ fn check_batch(req: &PushRequest) -> Result<(), Failure> {
             format!("at most {MAX_BATCH_RECORDS} records per request"),
         ));
     }
-    for record in &req.records {
-        if record.id.is_empty() || record.id.len() > MAX_RECORD_ID {
-            return Err(Failure::bad_request(format!(
-                "record ids must be 1-{MAX_RECORD_ID} bytes"
-            )));
-        }
-        if record.rtype.is_empty() || record.rtype.len() > MAX_RECORD_TYPE {
-            return Err(Failure::bad_request(format!(
-                "record types must be 1-{MAX_RECORD_TYPE} bytes"
-            )));
-        }
-    }
-    Ok(())
+    req.records
+        .iter()
+        .try_for_each(|record| check_id_and_type(&record.id, &record.rtype))
 }
 
 /// `POST /vaults/{v}/records`: per record `ok(seq)`, `conflict(server copy)`,
diff --git a/crates/server/src/state.rs b/crates/server/src/state.rs
index df33a70ff13abec69a3aab4a256c69be2930bccd..8fda7f85f6675539f7f045249013249be1a75709 100644
--- a/crates/server/src/state.rs
+++ b/crates/server/src/state.rs
@@ -163,6 +163,17 @@ impl AppState {
         );
     }
 
+    /// Tells the members' streams the vault was rekeyed to `key_id`.
+    pub fn rekeyed(&self, vault_id: Uuid, key_id: u32, members: &[Uuid]) {
+        self.inner.hub.notify_users(
+            members,
+            &StreamEvent::Rekeyed {
+                rekeyed: vault_id,
+                key_id,
+            },
+        );
+    }
+
     /// Tells the members' streams the vault is gone.
     pub fn vault_gone(&self, vault_id: Uuid, members: &[Uuid]) {
         self.inner.hub.notify_users(
diff --git a/crates/server/src/store/mod.rs b/crates/server/src/store/mod.rs
index dc86f1155d354421625326d6eb7dfb619014740b..9d59d482eebbbc25f01131fb3a5846d353cd27ad 100644
--- a/crates/server/src/store/mod.rs
+++ b/crates/server/src/store/mod.rs
@@ -40,8 +40,8 @@ pub use members::{
 pub use records::{apply_push, changes, vault_head, PushOutcome};
 pub use rotations::{
     abandon_rotation, abandon_stale_rotation, commit_staged_rotation, create_rotation,
-    find_rotation, open_rotation, stage_records, staged_count, touch_rotation, Rotation,
-    StagedCommit, ROTATION_IDLE_SECS,
+    find_rotation, open_rotation, stage_records, staged_bytes, staged_count, staging_cap,
+    touch_rotation, unstageable_ids, Rotation, StagedCommit, MIN_STAGED_BYTES, ROTATION_IDLE_SECS,
 };
 pub use settings::{
     get_settings, new_store_epoch, set_settings, store_epoch, ServerSettings,
diff --git a/crates/server/src/store/rotations.rs b/crates/server/src/store/rotations.rs
index 6f24e9556c624a82655d6a0989b5c6cb87e05e72..cad30b826a3f2ecba3b2dcd0b9090b6693e6abdc 100644
--- a/crates/server/src/store/rotations.rs
+++ b/crates/server/src/store/rotations.rs
@@ -174,6 +174,56 @@ pub fn stage_records(
     Ok(())
 }
 
+/// The least a rotation may stage in total: 256 MiB of envelopes.
+pub const MIN_STAGED_BYTES: u64 = 256 * 1024 * 1024;
+
+/// Which of the `records` to be staged (those not marked `deleted`) are not a
+/// live, non-overlay record of the vault right now. Ascending, no repeats.
+pub fn unstageable_ids(
+    conn: &Connection,
+    vault_id: Uuid,
+    records: &[StagedRecord],
+) -> Result<Vec<String>, StoreError> {
+    let mut live = conn.prepare_cached(
+        "SELECT 1 FROM records
+         WHERE vault_id = ?1 AND id = ?2 AND deleted = 0 AND rtype <> ?3",
+    )?;
+    let mut unknown = std::collections::BTreeSet::new();
+    for record in records.iter().filter(|r| !r.deleted) {
+        if !live.exists(params![vault_id, record.id, RTYPE_OVERLAY])? {
+            unknown.insert(record.id.clone());
+        }
+    }
+    Ok(unknown.into_iter().collect())
+}
+
+/// The envelope bytes the rotation has staged, each id counted once.
+pub fn staged_bytes(conn: &Connection, rotation_id: Uuid) -> Result<u64, StoreError> {
+    let bytes: i64 = conn.query_row(
+        "SELECT COALESCE(SUM(LENGTH(envelope)), 0) FROM staged_records WHERE rotation_id = ?1",
+        [rotation_id],
+        |row| row.get(0),
+    )?;
+    Ok(u64::try_from(bytes).unwrap_or(0))
+}
+
+/// The most envelope bytes a rotation of the vault may stage: the larger of
+/// [`MIN_STAGED_BYTES`] and twice the envelope bytes of the vault's live
+/// non-overlay records.
+pub fn staging_cap(conn: &Connection, vault_id: Uuid) -> Result<u64, StoreError> {
+    let live: i64 = conn.query_row(
+        "SELECT COALESCE(SUM(LENGTH(envelope)), 0) FROM records
+         WHERE vault_id = ?1 AND deleted = 0 AND rtype <> ?2",
+        params![vault_id, RTYPE_OVERLAY],
+        |row| row.get(0),
+    )?;
+    Ok(cap_for(u64::try_from(live).unwrap_or(0)))
+}
+
+fn cap_for(live_bytes: u64) -> u64 {
+    MIN_STAGED_BYTES.max(live_bytes.saturating_mul(2))
+}
+
 /// How many records the rotation has staged.
 pub fn staged_count(conn: &Connection, rotation_id: Uuid) -> Result<u64, StoreError> {
     let count: i64 = conn.query_row(
@@ -577,4 +627,81 @@ mod tests {
             StagedCommit::Committed { records: 4, .. }
         ));
     }
+
+    #[test]
+    fn only_live_non_overlay_records_may_be_staged() {
+        let (conn, vault, ada) = setup();
+        let manager = Caller::manager(ada);
+        let push = |records: &[RecordIn]| {
+            apply_push(&conn, vault, &manager, records, 1).unwrap();
+        };
+        push(&[rec("live", "host", 0, 1), rec("gone", "host", 0, 1)]);
+        let gone = changes(&conn, vault, &manager, 0, 100)
+            .unwrap()
+            .records
+            .into_iter()
+            .find(|r| r.id == "gone")
+            .unwrap();
+        push(&[RecordIn {
+            deleted: true,
+            envelope: Blob::default(),
+            ..rec("gone", "host", gone.seq, 1)
+        }]);
+        let unknown = unstageable_ids(
+            &conn,
+            vault,
+            &[
+                staged("live", 1, 1),
+                staged("gone", 1, 1),
+                staged("never", 1, 1),
+                staged("never", 1, 2),
+                StagedRecord {
+                    deleted: true,
+                    ..staged("unstage-only", 1, 1)
+                },
+            ],
+        )
+        .unwrap();
+        assert_eq!(unknown, vec!["gone".to_string(), "never".to_string()]);
+        // Another vault's live record is not this vault's.
+        let other = Uuid::new_v4();
+        create_vault(&conn, other, ada, &[1], 0).unwrap();
+        assert_eq!(
+            unstageable_ids(&conn, other, &[staged("live", 1, 1)]).unwrap(),
+            vec!["live".to_string()]
+        );
+    }
+
+    #[test]
+    fn staged_bytes_count_each_id_once_and_the_cap_has_a_floor_and_scales() {
+        let (conn, vault, ada) = setup();
+        let rotation = open(&conn, vault, ada, 1);
+        assert_eq!(staged_bytes(&conn, rotation.id).unwrap(), 0);
+        stage_records(&conn, rotation.id, &[staged("a", 1, 1), staged("b", 1, 1)]).unwrap();
+        assert_eq!(staged_bytes(&conn, rotation.id).unwrap(), 6);
+        stage_records(&conn, rotation.id, &[staged("a", 1, 2)]).unwrap();
+        assert_eq!(staged_bytes(&conn, rotation.id).unwrap(), 6);
+        // A small vault has the 256 MiB floor; a large one twice its bytes.
+        assert_eq!(staging_cap(&conn, vault).unwrap(), 256 * 1024 * 1024);
+        assert_eq!(cap_for(0), MIN_STAGED_BYTES);
+        assert_eq!(cap_for(MIN_STAGED_BYTES / 2), MIN_STAGED_BYTES);
+        assert_eq!(cap_for(MIN_STAGED_BYTES), 2 * MIN_STAGED_BYTES);
+        assert_eq!(cap_for(u64::MAX), u64::MAX);
+        // A live record's bytes count toward it (far under the floor here).
+        let manager = Caller::manager(ada);
+        let big = |id: &str, rtype: &str| RecordIn {
+            envelope: Blob(vec![1; 1024]),
+            ..rec(id, rtype, 0, 1)
+        };
+        apply_push(&conn, vault, &manager, &[big("x", "host")], 1).unwrap();
+        let live: i64 = conn
+            .query_row(
+                "SELECT SUM(LENGTH(envelope)) FROM records WHERE vault_id = ?1",
+                [vault],
+                |row| row.get(0),
+            )
+            .unwrap();
+        assert_eq!(live, 1024);
+        assert_eq!(staging_cap(&conn, vault).unwrap(), MIN_STAGED_BYTES);
+    }
 }
diff --git a/crates/server/tests/api_rotation.rs b/crates/server/tests/api_rotation.rs
new file mode 100644
index 0000000000000000000000000000000000000000..539e725e331ef651173c22162519cbf5587c1217
--- /dev/null
+++ b/crates/server/tests/api_rotation.rs
@@ -0,0 +1,1272 @@
+//! Staged key rotation (spec §5.3): start, stage, commit and abandon. The
+//! cast is a Manager (`ada`), an Editor holding one credential (`bea`) and a
+//! Viewer with scope All (`cy`) in a vault with three records.
+
+mod common;
+
+use common::expect_error;
+use common::shared::{ck_commits, grant_keys, next_event, open_stream, Account};
+use common::{client, sign_entry};
+use halo_server::admin;
+use halo_server::store::ServerSettings;
+use halo_server::testing::TestServer;
+use halo_server_api::{
+    ApiError, Blob, ChangesResponse, CommitRotationRequest, CommitRotationResponse, ErrorCode,
+    GrantKeys, PushRequest, PushResponse, PushResult, RecordIn, RecordOut, StageRequest,
+    StagedRecord, StartRotationRequest, StartRotationResponse, StreamEvent,
+};
+use halo_vault_log::{EntryBody, LogState, MemberCks, Role, Scope};
+use reqwest::Response;
+use uuid::Uuid;
+
+struct World {
+    server: TestServer,
+    vault: Uuid,
+    ada: Account,
+    bea: Account,
+    cy: Account,
+}
+
+async fn world() -> World {
+    world_with(ServerSettings::default()).await
+}
+
+/// A world whose access tokens live a day, for tests that move the clock.
+async fn world_long_lived() -> World {
+    world_with(ServerSettings {
+        access_ttl_secs: 86_400,
+        ..ServerSettings::default()
+    })
+    .await
+}
+
+async fn world_with(settings: ServerSettings) -> World {
+    let server = TestServer::start().await;
+    admin::set_settings(&server.state, settings).await.unwrap();
+    let ada = Account::new(&server, "ada").await;
+    let bea = Account::new(&server, "bea").await;
+    let cy = Account::new(&server, "cy").await;
+    let vault = Uuid::new_v4();
+    ada.create_vault(&server, vault).await;
+    let c1 = Uuid::new_v4();
+    ada.append_ok(
+        vault,
+        ada.add_body(vault, &bea, Role::Editor, Scope::Selected(vec![c1])),
+        Some(grant_keys(bea.id(), false, &[c1])),
+    )
+    .await;
+    ada.append_ok(
+        vault,
+        ada.add_body(vault, &cy, Role::Viewer, Scope::All),
+        Some(grant_keys(cy.id(), true, &[])),
+    )
+    .await;
+    let w = World {
+        server,
+        vault,
+        ada,
+        bea,
+        cy,
+    };
+    let results = w
+        .push(
+            &w.ada,
+            vec![
+                rec("host-a", "host", 1),
+                rec("host-b", "host", 1),
+                rec(c1, "credential", 1),
+            ],
+        )
+        .await;
+    assert!(results.iter().all(ok), "{results:?}");
+    w
+}
+
+fn rec(id: impl ToString, rtype: &str, key_id: u32) -> RecordIn {
+    RecordIn {
+        id: id.to_string(),
+        rtype: rtype.into(),
+        schema: 1,
+        base_seq: 0,
+        envelope: Blob(vec![9; 8]),
+        deleted: false,
+        key_id,
+    }
+}
+
+fn ok(result: &PushResult) -> bool {
+    matches!(result, PushResult::Ok { .. })
+}
+
+fn pairs(grants: &[GrantKeys]) -> Vec<Uuid> {
+    grants.iter().map(|g| g.user_id).collect()
+}
+
+impl World {
+    async fn push(&self, who: &Account, records: Vec<RecordIn>) -> Vec<PushResult> {
+        let resp = who
+            .post(
+                &format!("/vaults/{}/records", self.vault),
+                &PushRequest { records },
+            )
+            .await;
+        assert_eq!(resp.status(), 200);
+        resp.json::<PushResponse>().await.unwrap().results
+    }
+
+    /// Every record `who` is served, tombstones included.
+    async fn changes(&self, who: &Account) -> Vec<RecordOut> {
+        let resp = who
+            .get(&format!("/vaults/{}/changes?cursor=0", self.vault))
+            .await;
+        assert_eq!(resp.status(), 200);
+        resp.json::<ChangesResponse>().await.unwrap().records
+    }
+
+    /// The live records, as the Manager sees them.
+    async fn live(&self) -> Vec<RecordOut> {
+        let mut records = self.changes(&self.ada).await;
+        records.retain(|r| !r.deleted);
+        records
+    }
+
+    async fn key_id(&self) -> u32 {
+        self.ada.members(self.vault).await.key_id
+    }
+
+    async fn start_with(&self, who: &Account, new_key_id: u32, base_seq: u64) -> Response {
+        who.post(
+            &format!("/vaults/{}/rotations", self.vault),
+            &StartRotationRequest {
+                new_key_id,
+                base_seq,
+            },
+        )
+        .await
+    }
+
+    /// Starts a rotation on the current head as `who`.
+    async fn start_as(&self, who: &Account) -> Response {
+        let state = self.ada.state(self.vault).await;
+        self.start_with(who, state.key_id + 1, state.head_seq).await
+    }
+
+    async fn start(&self) -> Uuid {
+        let resp = self.start_as(&self.ada).await;
+        assert_eq!(resp.status(), 201, "{:?}", resp.text().await);
+        resp.json::<StartRotationResponse>()
+            .await
+            .unwrap()
+            .rotation_id
+    }
+
+    fn staged(record: &RecordOut) -> StagedRecord {
+        StagedRecord {
+            id: record.id.clone(),
+            rtype: record.rtype.clone(),
+            schema: record.schema,
+            from_seq: record.seq,
+            envelope: Blob(vec![7; 8]),
+            deleted: false,
+        }
+    }
+
+    async fn stage_records(
+        &self,
+        who: &Account,
+        rotation: Uuid,
+        records: Vec<StagedRecord>,
+    ) -> Response {
+        who.put(
+            &format!("/vaults/{}/rotations/{rotation}/records", self.vault),
+            &StageRequest { records },
+        )
+        .await
+    }
+
+    /// Stages every live record from its current version.
+    async fn stage_all(&self, rotation: Uuid) {
+        let records = self.live().await.iter().map(Self::staged).collect();
+        let resp = self.stage_records(&self.ada, rotation, records).await;
+        assert_eq!(resp.status(), 204);
+    }
+
+    async fn abandon(&self, who: &Account, rotation: Uuid) -> Response {
+        client()
+            .delete(
+                self.server
+                    .api(&format!("/vaults/{}/rotations/{rotation}", self.vault)),
+            )
+            .bearer_auth(&who.session.access)
+            .send()
+            .await
+            .unwrap()
+    }
+
+    /// Entries for `pre` (each signed by `who`) followed by the rotate,
+    /// chained on the server's log, with the state after them.
+    async fn build(&self, who: &Account, pre: Vec<EntryBody>) -> (Vec<Blob>, LogState) {
+        self.build_rotate(who, pre, |_| {}).await
+    }
+
+    /// As [`build`](Self::build), letting `tweak` change the rotate's body.
+    async fn build_rotate(
+        &self,
+        who: &Account,
+        pre: Vec<EntryBody>,
+        tweak: impl FnOnce(&mut EntryBody),
+    ) -> (Vec<Blob>, LogState) {
+        let mut tweak = Some(tweak);
+        let mut state = self.ada.state(self.vault).await;
+        let mut entries = Vec::new();
+        let mut bodies = pre;
+        bodies.push(EntryBody::Rotate {
+            key_id: 0,
+            vk_commit: [0; 32],
+            cak_key_id: 0,
+            cak_commit: [0; 32],
+            members: Vec::new(),
+        });
+        let last = bodies.len() - 1;
+        for (i, mut body) in bodies.into_iter().enumerate() {
+            if i == last {
+                body = EntryBody::Rotate {
+                    key_id: state.key_id + 1,
+                    vk_commit: [21; 32],
+                    cak_key_id: state.cak_key_id + 1,
+                    cak_commit: [22; 32],
+                    members: state
+                        .members
+                        .iter()
+                        .filter_map(|(user, m)| match &m.scope {
+                            Scope::Selected(_) => Some(MemberCks {
+                                user: *user,
+                                ck_commits: ck_commits(self.vault, &m.scope),
+                            }),
+                            _ => None,
+                        })
+                        .collect(),
+                };
+                if let Some(tweak) = tweak.take() {
+                    tweak(&mut body);
+                }
+            }
+            let entry = sign_entry(
+                &who.keys,
+                state.next_entry(who.id(), 1_700_000_200 + i as i64, body),
+            );
+            // A tweaked rotate may not replay; the server must say so.
+            let applied = state.apply(&entry);
+            assert!(i == last || applied.is_ok());
+            entries.push(Blob(entry.to_bytes().to_vec()));
+        }
+        (entries, state)
+    }
+
+    /// One grant per member of `state`, with the keys their scope needs.
+    fn grants(&self, state: &LogState) -> Vec<GrantKeys> {
+        state
+            .members
+            .iter()
+            .map(|(user, m)| match &m.scope {
+                Scope::All => grant_keys(*user, true, &[]),
+                Scope::None => grant_keys(*user, false, &[]),
+                Scope::Selected(ids) => grant_keys(*user, false, ids),
+            })
+            .collect()
+    }
+
+    async fn commit_as(
+        &self,
+        who: &Account,
+        rotation: Uuid,
+        entries: Vec<Blob>,
+        grants: Vec<GrantKeys>,
+    ) -> Response {
+        who.post(
+            &format!("/vaults/{}/rotations/{rotation}/commit", self.vault),
+            &CommitRotationRequest { entries, grants },
+        )
+        .await
+    }
+
+    async fn commit(&self, rotation: Uuid, entries: Vec<Blob>, grants: Vec<GrantKeys>) -> Response {
+        self.commit_as(&self.ada, rotation, entries, grants).await
+    }
+
+    /// Commits `entries` with the grants for `state`, asserting 200.
+    async fn commit_ok(
+        &self,
+        rotation: Uuid,
+        entries: Vec<Blob>,
+        state: &LogState,
+    ) -> CommitRotationResponse {
+        let resp = self.commit(rotation, entries, self.grants(state)).await;
+        assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
+        resp.json().await.unwrap()
+    }
+
+    /// Asserts a refused commit changed nothing: the key, the log and every
+    /// record are as `before` and the rotation is still open.
+    async fn assert_unchanged(&self, rotation: Uuid, log_len: usize, records: &[RecordOut]) {
+        assert_eq!(self.key_id().await, 1);
+        assert_eq!(self.ada.log(self.vault).await.len(), log_len);
+        assert_eq!(&self.live().await, records);
+        assert!(self.ada.members(self.vault).await.members.len() >= 3);
+        // Still open: it can be staged on.
+        let resp = self.stage_records(&self.ada, rotation, Vec::new()).await;
+        assert_eq!(resp.status(), 204);
+    }
+}
+
+async fn error_of(resp: Response, status: u16, code: ErrorCode) -> ApiError {
+    expect_error(resp, status, code).await
+}
+
+// ---- The happy path
+
+#[tokio::test]
+async fn a_rotation_removing_a_member_swaps_records_grants_and_keys() {
+    let w = world().await;
+    let old = w.live().await;
+    assert!(old.iter().all(|r| r.key_id == 1));
+    let log_len = w.ada.log(w.vault).await.len();
+    let bea_id = w.bea.id();
+    // Bea is removed in the commit, so her access to the vault ends with it.
+    let mut ada_socket = open_stream(&w.server, &w.ada.session).await;
+    let mut bea_socket = open_stream(&w.server, &w.bea.session).await;
+    let mut cy_socket = open_stream(&w.server, &w.cy.session).await;
+
+    let rotation = w.start().await;
+    w.stage_all(rotation).await;
+    let (entries, state) = w
+        .build(&w.ada, vec![EntryBody::Remove { user: bea_id }])
+        .await;
+    assert_eq!(state.key_id, 2);
+    assert_eq!(state.cak_key_id, 3);
+    let done = w.commit_ok(rotation, entries, &state).await;
+    assert_eq!(done.key_id, 2);
+    assert_eq!(done.head.seq, log_len as u64 + 1);
+    assert_eq!(done.head.hash.as_bytes(), &state.head_hash);
+
+    // The log has the remove and the rotate; the rotation is gone.
+    let log = w.ada.log(w.vault).await;
+    assert_eq!(log.len(), log_len + 2);
+    let members = w.ada.members(w.vault).await;
+    assert_eq!(members.key_id, 2);
+    assert!(!members.rotation_due);
+    assert!(members.members.iter().all(|m| m.user_id != bea_id));
+    error_of(
+        w.commit(rotation, Vec::new(), Vec::new()).await,
+        404,
+        ErrorCode::NotFound,
+    )
+    .await;
+
+    // Every record is the staged copy at a new seq under the new key.
+    let new = w.live().await;
+    assert_eq!(new.len(), old.len());
+    let mut new = new;
+    new.sort_by(|a, b| a.id.cmp(&b.id));
+    let mut old = old;
+    old.sort_by(|a, b| a.id.cmp(&b.id));
+    for (before, after) in old.iter().zip(&new) {
+        assert_eq!(after.id, before.id);
+        assert_eq!(after.key_id, 2);
+        assert_eq!(after.envelope.as_bytes(), &[7; 8]);
+        assert!(after.seq > old.iter().map(|r| r.seq).max().unwrap());
+    }
+    let mut seqs: Vec<u64> = new.iter().map(|r| r.seq).collect();
+    seqs.dedup();
+    assert_eq!(seqs.len(), new.len());
+
+    // The grants are the new ones, at the new key ids.
+    for who in [&w.ada, &w.cy] {
+        let grant = w.vaults_grant(who).await;
+        assert_eq!((grant.key_id, grant.cak_key_id), (2, 3));
+        assert!(grant.wrapped_cak.is_some());
+    }
+    // The removed member is out: no records, no vault.
+    let gone = w
+        .bea
+        .get(&format!("/vaults/{}/changes?cursor=0", w.vault))
+        .await;
+    error_of(gone, 404, ErrorCode::NotFound).await;
+    assert!(w.bea.vaults().await.vaults.is_empty());
+
+    // The streams: the removed member is told the vault is gone, the others
+    // that the members changed and then that the vault was rekeyed.
+    assert_eq!(
+        next_event(&mut bea_socket).await,
+        Some(StreamEvent::VaultGone {
+            vault_gone: w.vault
+        })
+    );
+    for socket in [&mut ada_socket, &mut cy_socket] {
+        assert_eq!(
+            next_event(socket).await,
+            Some(StreamEvent::MembersChanged {
+                members_changed: w.vault
+            })
+        );
+        assert_eq!(
+            next_event(socket).await,
+            Some(StreamEvent::Rekeyed {
+                rekeyed: w.vault,
+                key_id: 2
+            })
+        );
+    }
+
+    // An old-key push is stale; a new-key one is fine.
+    let stale = w.push(&w.ada, vec![rec("host-a", "host", 1)]).await;
+    assert!(matches!(stale[0], PushResult::StaleKey { .. }), "{stale:?}");
+    let fresh = w.push(&w.ada, vec![rec("host-c", "host", 2)]).await;
+    assert!(ok(&fresh[0]), "{fresh:?}");
+}
+
+impl World {
+    async fn vaults_grant(&self, who: &Account) -> halo_server_api::Grant {
+        who.vaults()
+            .await
+            .vaults
+            .into_iter()
+            .find(|v| v.id == self.vault)
+            .expect("the vault is listed")
+            .grant
+    }
+}
+
+#[tokio::test]
+async fn a_rotation_with_no_records_and_no_removals_commits() {
+    let w = world().await;
+    // A vault that never had a record rotates too.
+    let empty = Uuid::new_v4();
+    w.ada.create_vault(&w.server, empty).await;
+    let mut socket = open_stream(&w.server, &w.ada.session).await;
+    let rotation = {
+        let resp = w
+            .ada
+            .post(
+                &format!("/vaults/{empty}/rotations"),
+                &StartRotationRequest {
+                    new_key_id: 2,
+                    base_seq: 0,
+                },
+            )
+            .await;
+        assert_eq!(resp.status(), 201);
+        resp.json::<StartRotationResponse>()
+            .await
+            .unwrap()
+            .rotation_id
+    };
+    let state = w.ada.state(empty).await;
+    let entry = sign_entry(
+        &w.ada.keys,
+        state.next_entry(
+            w.ada.id(),
+            1_700_000_200,
+            EntryBody::Rotate {
+                key_id: 2,
+                vk_commit: [21; 32],
+                cak_key_id: 3,
+                cak_commit: [22; 32],
+                members: Vec::new(),
+            },
+        ),
+    );
+    let resp = w
+        .ada
+        .post(
+            &format!("/vaults/{empty}/rotations/{rotation}/commit"),
+            &CommitRotationRequest {
+                entries: vec![Blob(entry.to_bytes().to_vec())],
+                grants: vec![grant_keys(w.ada.id(), true, &[])],
+            },
+        )
+        .await;
+    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
+    assert_eq!(w.ada.members(empty).await.key_id, 2);
+    // Even a bare rotate tells the members: the member list, then the key.
+    assert_eq!(
+        next_event(&mut socket).await,
+        Some(StreamEvent::MembersChanged {
+            members_changed: empty
+        })
+    );
+    assert_eq!(
+        next_event(&mut socket).await,
+        Some(StreamEvent::Rekeyed {
+            rekeyed: empty,
+            key_id: 2
+        })
+    );
+}
+
+// ---- Concurrent changes
+
+#[tokio::test]
+async fn a_push_after_staging_means_changed_since_stage_until_restaged() {
+    let w = world().await;
+    let rotation = w.start().await;
+    w.stage_all(rotation).await;
+    // Someone edits host-a and adds host-new after it was staged.
+    let live = w.live().await;
+    let a = live.iter().find(|r| r.id == "host-a").unwrap();
+    let results = w
+        .push(
+            &w.ada,
+            vec![
+                RecordIn {
+                    base_seq: a.seq,
+                    envelope: Blob(vec![8; 8]),
+                    ..rec("host-a", "host", 1)
+                },
+                rec("host-new", "host", 1),
+            ],
+        )
+        .await;
+    assert!(results.iter().all(ok), "{results:?}");
+    let log_len = w.ada.log(w.vault).await.len();
+    let records = w.live().await;
+
+    let (entries, state) = w.build(&w.ada, Vec::new()).await;
+    let resp = w.commit(rotation, entries.clone(), w.grants(&state)).await;
+    let err = error_of(resp, 409, ErrorCode::ChangedSinceStage).await;
+    assert_eq!(
+        err.ids,
+        Some(vec!["host-a".to_string(), "host-new".to_string()])
+    );
+    w.assert_unchanged(rotation, log_len, &records).await;
+
+    // Stage the two again, from their current versions, and commit.
+    let again = records
+        .iter()
+        .filter(|r| r.id == "host-a" || r.id == "host-new")
+        .map(World::staged)
+        .collect();
+    assert_eq!(w.stage_records(&w.ada, rotation, again).await.status(), 204);
+    let done = w.commit_ok(rotation, entries, &state).await;
+    assert_eq!(done.key_id, 2);
+    let after = w.live().await;
+    assert_eq!(after.len(), 4);
+    assert!(after.iter().all(|r| r.key_id == 2));
+}
+
+#[tokio::test]
+async fn a_staged_record_deleted_since_is_reported_and_unstaging_clears_it() {
+    let w = world().await;
+    let rotation = w.start().await;
+    w.stage_all(rotation).await;
+    let live = w.live().await;
+    let b = live.iter().find(|r| r.id == "host-b").unwrap();
+    let results = w
+        .push(
+            &w.ada,
+            vec![RecordIn {
+                base_seq: b.seq,
+                deleted: true,
+                envelope: Blob::default(),
+                ..rec("host-b", "host", 1)
+            }],
+        )
+        .await;
+    assert!(results.iter().all(ok), "{results:?}");
+    let (entries, state) = w.build(&w.ada, Vec::new()).await;
+    let resp = w.commit(rotation, entries.clone(), w.grants(&state)).await;
+    let err = error_of(resp, 409, ErrorCode::ChangedSinceStage).await;
+    assert_eq!(err.ids, Some(vec!["host-b".to_string()]));
+    // A staged record with `deleted` drops its id from staging.
+    let drop_b = StagedRecord {
+        deleted: true,
+        ..World::staged(b)
+    };
+    assert_eq!(
+        w.stage_records(&w.ada, rotation, vec![drop_b])
+            .await
+            .status(),
+        204
+    );
+    w.commit_ok(rotation, entries, &state).await;
+    assert_eq!(w.live().await.len(), 2);
+}
+
+#[tokio::test]
+async fn a_commit_after_the_log_moved_is_a_log_conflict() {
+    let w = world().await;
+    let rotation = w.start().await;
+    w.stage_all(rotation).await;
+    let dee = Account::new(&w.server, "dee").await;
+    w.ada
+        .append_ok(
+            w.vault,
+            w.ada.add_body(w.vault, &dee, Role::Viewer, Scope::All),
+            Some(grant_keys(dee.id(), true, &[])),
+        )
+        .await;
+    let head = w.ada.state(w.vault).await.head_seq;
+    let (entries, state) = w.build(&w.ada, Vec::new()).await;
+    let resp = w.commit(rotation, entries, w.grants(&state)).await;
+    let err = error_of(resp, 409, ErrorCode::LogConflict).await;
+    assert_eq!(err.log_head.unwrap().seq, head);
+    assert_eq!(w.key_id().await, 1);
+}
+
+// ---- Starting, abandoning
+
+#[tokio::test]
+async fn only_one_rotation_is_open_and_delete_abandons_it() {
+    let w = world().await;
+    let first = w.start().await;
+    error_of(w.start_as(&w.ada).await, 409, ErrorCode::RotationOpen).await;
+    w.stage_all(first).await;
+
+    assert_eq!(w.abandon(&w.ada, first).await.status(), 204);
+    // Gone: nothing to stage on, commit or abandon.
+    error_of(
+        w.stage_records(&w.ada, first, Vec::new()).await,
+        404,
+        ErrorCode::NotFound,
+    )
+    .await;
+    error_of(w.abandon(&w.ada, first).await, 404, ErrorCode::NotFound).await;
+    let (entries, state) = w.build(&w.ada, Vec::new()).await;
+    error_of(
+        w.commit(first, entries.clone(), w.grants(&state)).await,
+        404,
+        ErrorCode::NotFound,
+    )
+    .await;
+
+    // A new one starts clean: the abandoned staging is not carried over, so
+    // committing without staging fails until the records are staged again.
+    let second = w.start().await;
+    let resp = w.commit(second, entries.clone(), w.grants(&state)).await;
+    let err = error_of(resp, 409, ErrorCode::ChangedSinceStage).await;
+    assert_eq!(err.ids.map(|ids| ids.len()), Some(3));
+    w.stage_all(second).await;
+    w.commit_ok(second, entries, &state).await;
+}
+
+#[tokio::test]
+async fn an_unknown_or_malformed_rotation_id_is_not_found() {
+    let w = world().await;
+    w.start().await;
+    error_of(
+        w.stage_records(&w.ada, Uuid::new_v4(), Vec::new()).await,
+        404,
+        ErrorCode::NotFound,
+    )
+    .await;
+    error_of(
+        w.abandon(&w.ada, Uuid::new_v4()).await,
+        404,
+        ErrorCode::NotFound,
+    )
+    .await;
+    let resp = w
+        .ada
+        .put(
+            &format!("/vaults/{}/rotations/not-a-uuid/records", w.vault),
+            &StageRequest {
+                records: Vec::new(),
+            },
+        )
+        .await;
+    error_of(resp, 404, ErrorCode::NotFound).await;
+}
+
+#[tokio::test]
+async fn a_rotation_idle_for_an_hour_is_abandoned_lazily() {
+    let w = world_long_lived().await;
+    let first = w.start().await;
+    // Just under an hour: still open.
+    w.server.clock.advance(3599);
+    error_of(w.start_as(&w.ada).await, 409, ErrorCode::RotationOpen).await;
+    // A request on the rotation keeps it open another hour.
+    w.stage_all(first).await;
+    // A request that is refused is no activity: it doesn't keep it open.
+    let (entries, state) = w.build(&w.ada, Vec::new()).await;
+    w.server.clock.advance(1800);
+    let bad = w.commit(first, entries.clone(), Vec::new()).await;
+    error_of(bad, 400, ErrorCode::BadRequest).await;
+    let unknown = StagedRecord {
+        id: "never-existed".into(),
+        ..World::staged(&w.live().await[0])
+    };
+    let refused = w.stage_records(&w.ada, first, vec![unknown]).await;
+    error_of(refused, 409, ErrorCode::ChangedSinceStage).await;
+    w.server.clock.advance(1700);
+    error_of(w.start_as(&w.ada).await, 409, ErrorCode::RotationOpen).await;
+    // An hour since the last good request, and the refused ones didn't move
+    // that: the next start abandons it.
+    w.server.clock.advance(100);
+
+    let second = w.start().await;
+    assert_ne!(first, second);
+    error_of(
+        w.stage_records(&w.ada, first, Vec::new()).await,
+        404,
+        ErrorCode::NotFound,
+    )
+    .await;
+    w.stage_all(second).await;
+
+    // A commit on a stale rotation finds it abandoned.
+    w.server.clock.advance(3600);
+    error_of(
+        w.commit(second, entries, w.grants(&state)).await,
+        404,
+        ErrorCode::NotFound,
+    )
+    .await;
+    // And a stale one doesn't block a new start.
+    w.start().await;
+}
+
+#[tokio::test]
+async fn start_checks_new_key_id_and_base_seq() {
+    let w = world().await;
+    let state = w.ada.state(w.vault).await;
+    for wrong in [0, 1, 3] {
+        error_of(
+            w.start_with(&w.ada, wrong, state.head_seq).await,
+            400,
+            ErrorCode::BadRequest,
+        )
+        .await;
+    }
+    for wrong in [0, state.head_seq - 1, state.head_seq + 1] {
+        let resp = w.start_with(&w.ada, 2, wrong).await;
+        let err = error_of(resp, 409, ErrorCode::LogConflict).await;
+        assert_eq!(err.log_head.unwrap().seq, state.head_seq);
+    }
+    // None of those left a rotation open.
+    w.start().await;
+}
+
+#[tokio::test]
+async fn a_vault_without_a_log_cannot_start_a_rotation() {
+    let server = TestServer::start().await;
+    let ada = Account::new(&server, "ada").await;
+    let vault = Uuid::new_v4();
+    ada.create_legacy_vault(&server, vault).await;
+    let resp = ada
+        .post(
+            &format!("/vaults/{vault}/rotations"),
+            &StartRotationRequest {
+                new_key_id: 2,
+                base_seq: 0,
+            },
+        )
+        .await;
+    error_of(resp, 409, ErrorCode::LogMissing).await;
+}
+
+// ---- Roles
+
+#[tokio::test]
+async fn only_a_manager_rotates_and_a_stranger_gets_not_found() {
+    let w = world().await;
+    let rotation = w.start().await;
+    let (entries, state) = w.build(&w.ada, Vec::new()).await;
+    for who in [&w.bea, &w.cy] {
+        error_of(w.start_as(who).await, 403, ErrorCode::Forbidden).await;
+        error_of(
+            w.stage_records(who, rotation, Vec::new()).await,
+            403,
+            ErrorCode::Forbidden,
+        )
+        .await;
+        error_of(w.abandon(who, rotation).await, 403, ErrorCode::Forbidden).await;
+        error_of(
+            w.commit_as(who, rotation, entries.clone(), w.grants(&state))
+                .await,
+            403,
+            ErrorCode::Forbidden,
+        )
+        .await;
+    }
+    // A stranger learns nothing about the vault: `not_found`, never
+    // `not_a_member`.
+    let eve = Account::new(&w.server, "eve").await;
+    error_of(w.start_as(&eve).await, 404, ErrorCode::NotFound).await;
+    error_of(
+        w.stage_records(&eve, rotation, Vec::new()).await,
+        404,
+        ErrorCode::NotFound,
+    )
+    .await;
+    error_of(w.abandon(&eve, rotation).await, 404, ErrorCode::NotFound).await;
+    error_of(
+        w.commit_as(&eve, rotation, entries, w.grants(&state)).await,
+        404,
+        ErrorCode::NotFound,
+    )
+    .await;
+    // Still open and untouched.
+    assert_eq!(w.key_id().await, 1);
+    w.stage_all(rotation).await;
+}
+
+#[tokio::test]
+async fn staging_obeys_the_push_limits() {
+    let w = world().await;
+    let rotation = w.start().await;
+    let staged = |id: String, rtype: &str| StagedRecord {
+        id,
+        rtype: rtype.into(),
+        schema: 1,
+        from_seq: 1,
+        envelope: Blob(vec![1]),
+        deleted: false,
+    };
+    let many = (0..201).map(|i| staged(format!("r{i}"), "host")).collect();
+    error_of(
+        w.stage_records(&w.ada, rotation, many).await,
+        400,
+        ErrorCode::TooManyRecords,
+    )
+    .await;
+    for bad in [
+        staged(String::new(), "host"),
+        staged("x".repeat(201), "host"),
+        staged("a".into(), ""),
+        staged("a".into(), "overlay"),
+    ] {
+        error_of(
+            w.stage_records(&w.ada, rotation, vec![bad]).await,
+            400,
+            ErrorCode::BadRequest,
+        )
+        .await;
+    }
+    // Exactly the limit is fine, for live records.
+    let pushed = w
+        .push(
+            &w.ada,
+            (0..200).map(|i| rec(format!("r{i}"), "host", 1)).collect(),
+        )
+        .await;
+    assert!(pushed.iter().all(ok), "{pushed:?}");
+    let exactly = (0..200).map(|i| staged(format!("r{i}"), "host")).collect();
+    assert_eq!(
+        w.stage_records(&w.ada, rotation, exactly).await.status(),
+        204
+    );
+}
+
+#[tokio::test]
+async fn only_live_non_overlay_records_can_be_staged() {
+    let w = world().await;
+    let rotation = w.start().await;
+    // An overlay (of ada's) and a deleted record.
+    let results = w.push(&w.ada, vec![rec("mine", "overlay", 0)]).await;
+    assert!(results.iter().all(ok), "{results:?}");
+    let live = w.live().await;
+    let b = live.iter().find(|r| r.id == "host-b").unwrap();
+    let results = w
+        .push(
+            &w.ada,
+            vec![RecordIn {
+                base_seq: b.seq,
+                deleted: true,
+                envelope: Blob::default(),
+                ..rec("host-b", "host", 1)
+            }],
+        )
+        .await;
+    assert!(results.iter().all(ok), "{results:?}");
+    let a = live.iter().find(|r| r.id == "host-a").unwrap();
+    let named = |id: &str| StagedRecord {
+        id: id.into(),
+        ..World::staged(a)
+    };
+    // The whole request is refused, naming each offender once, and the good
+    // record in it isn't staged either.
+    let resp = w
+        .stage_records(
+            &w.ada,
+            rotation,
+            vec![
+                named("host-a"),
+                named("host-b"),
+                named("mine"),
+                named("never"),
+                named("never"),
+            ],
+        )
+        .await;
+    let err = error_of(resp, 409, ErrorCode::ChangedSinceStage).await;
+    assert_eq!(
+        err.ids,
+        Some(vec![
+            "host-b".to_string(),
+            "mine".to_string(),
+            "never".to_string()
+        ])
+    );
+    let count = w
+        .server
+        .state
+        .db()
+        .run(move |conn| halo_server::store::staged_count(conn, rotation))
+        .await
+        .unwrap();
+    assert_eq!(count, 0);
+    // Unstaging an id that was never staged is harmless.
+    let drop_never = StagedRecord {
+        deleted: true,
+        ..named("never")
+    };
+    let resp = w.stage_records(&w.ada, rotation, vec![drop_never]).await;
+    assert_eq!(resp.status(), 204);
+}
+
+#[tokio::test]
+async fn a_rotation_may_not_stage_more_than_its_cap() {
+    let w = world().await;
+    let rotation = w.start().await;
+    let live = w.live().await;
+    let (a, b) = (
+        live.iter().find(|r| r.id == "host-a").unwrap(),
+        live.iter().find(|r| r.id == "host-b").unwrap(),
+    );
+    // Fill the staging to the cap with one big copy of host-a (the 16 MiB
+    // request limit makes a real one slow to send).
+    let cap = halo_server::store::MIN_STAGED_BYTES;
+    w.server
+        .state
+        .db()
+        .run(move |conn| -> Result<(), halo_server::StoreError> {
+            conn.execute(
+                "INSERT INTO staged_records
+                 (rotation_id, id, rtype, schema, envelope, staged_from_seq)
+                 VALUES (?1, 'host-a', 'host', 1, zeroblob(?2), 0)",
+                rusqlite::params![rotation, cap as i64],
+            )?;
+            Ok(())
+        })
+        .await
+        .unwrap();
+    // One more byte is too much.
+    let resp = w
+        .stage_records(&w.ada, rotation, vec![World::staged(b)])
+        .await;
+    error_of(resp, 413, ErrorCode::PayloadTooLarge).await;
+    let count = w
+        .server
+        .state
+        .db()
+        .run(move |conn| halo_server::store::staged_count(conn, rotation))
+        .await
+        .unwrap();
+    assert_eq!(count, 1);
+    // Replacing the big copy with a small one makes room.
+    let resp = w
+        .stage_records(&w.ada, rotation, vec![World::staged(a), World::staged(b)])
+        .await;
+    assert_eq!(resp.status(), 204);
+}
+
+// ---- Commit validation
+
+#[tokio::test]
+async fn every_admin_removed_member_must_be_removed_by_the_entries() {
+    let w = world().await;
+    let (vault, bea) = (w.vault, w.bea.id());
+    let now = w.server.state.now();
+    w.server
+        .state
+        .db()
+        .run(move |conn| -> Result<(), halo_server::StoreError> {
+            halo_server::store::mark_admin_removed(conn, vault, bea, now)?;
+            halo_server::store::set_rotation_due(conn, vault, now)?;
+            Ok(())
+        })
+        .await
+        .unwrap();
+    let members = w.ada.members(vault).await;
+    assert!(members.rotation_due);
+    assert!(members.members.iter().any(|m| m.admin_removed));
+
+    let rotation = w.start().await;
+    w.stage_all(rotation).await;
+    let log_len = w.ada.log(vault).await.len();
+    let records = w.live().await;
+    // Bea is still a member after these entries: refused.
+    let (entries, state) = w.build(&w.ada, Vec::new()).await;
+    let resp = w.commit(rotation, entries, w.grants(&state)).await;
+    error_of(resp, 400, ErrorCode::LogInvalid).await;
+    w.assert_unchanged(rotation, log_len, &records).await;
+
+    let (entries, state) = w.build(&w.ada, vec![EntryBody::Remove { user: bea }]).await;
+    w.commit_ok(rotation, entries, &state).await;
+    let members = w.ada.members(vault).await;
+    assert!(!members.rotation_due);
+    assert!(members.members.iter().all(|m| m.user_id != bea));
+}
+
+#[tokio::test]
+async fn grants_must_be_one_per_remaining_member_with_matching_keys() {
+    let w = world().await;
+    let (ada, bea, cy) = (w.ada.id(), w.bea.id(), w.cy.id());
+    let rotation = w.start().await;
+    w.stage_all(rotation).await;
+    let log_len = w.ada.log(w.vault).await.len();
+    let records = w.live().await;
+    let (entries, state) = w.build(&w.ada, Vec::new()).await;
+    let good = w.grants(&state);
+    assert_eq!(pairs(&good), {
+        let mut ids = vec![ada, bea, cy];
+        ids.sort();
+        ids
+    });
+    let other = Uuid::new_v4();
+    let mut cases: Vec<(&str, Vec<GrantKeys>)> = Vec::new();
+    let without = |user: Uuid| -> Vec<GrantKeys> {
+        good.iter().filter(|g| g.user_id != user).cloned().collect()
+    };
+    let with = |user: Uuid, f: &dyn Fn(&mut GrantKeys)| -> Vec<GrantKeys> {
+        let mut grants = good.clone();
+        grants.iter_mut().filter(|g| g.user_id == user).for_each(f);
+        grants
+    };
+    cases.push(("no grants", Vec::new()));
+    cases.push(("a member without a grant", without(cy)));
+    cases.push((
+        "a grant for a stranger",
+        [good.clone(), vec![grant_keys(other, true, &[])]].concat(),
+    ));
+    cases.push((
+        "a duplicate grant",
+        [good.clone(), vec![grant_keys(cy, true, &[])]].concat(),
+    ));
+    cases.push((
+        "an All grant without a CAK",
+        with(cy, &|g| g.wrapped_cak = None),
+    ));
+    cases.push((
+        "a Manager grant without a CAK",
+        with(ada, &|g| g.wrapped_cak = None),
+    ));
+    cases.push((
+        "a Selected grant with a CAK",
+        with(bea, &|g| g.wrapped_cak = Some(Blob(vec![12; 48]))),
+    ));
+    cases.push((
+        "a Selected grant without its credential key",
+        with(bea, &|g| g.wrapped_cks.clear()),
+    ));
+    cases.push((
+        "a Selected grant with an extra credential key",
+        with(bea, &|g| {
+            let mut extra = g.wrapped_cks[0].clone();
+            extra.credential_id = Uuid::new_v4();
+            g.wrapped_cks.push(extra);
+        }),
+    ));
+    cases.push((
+        "an empty wrapped_vk",
+        with(cy, &|g| g.wrapped_vk = Blob::default()),
+    ));
+    for (name, grants) in cases {
+        let resp = w.commit(rotation, entries.clone(), grants).await;
+        let err = error_of(resp, 400, ErrorCode::BadRequest).await;
+        assert!(!err.message.is_empty(), "{name}");
+        w.assert_unchanged(rotation, log_len, &records).await;
+    }
+    w.commit_ok(rotation, entries, &state).await;
+}
+
+#[tokio::test]
+async fn a_removed_member_needs_no_grant_and_may_not_have_one() {
+    let w = world().await;
+    let rotation = w.start().await;
+    w.stage_all(rotation).await;
+    let (entries, state) = w
+        .build(&w.ada, vec![EntryBody::Remove { user: w.cy.id() }])
+        .await;
+    let mut grants = w.grants(&state);
+    grants.push(grant_keys(w.cy.id(), true, &[]));
+    error_of(
+        w.commit(rotation, entries.clone(), grants).await,
+        400,
+        ErrorCode::BadRequest,
+    )
+    .await;
+    w.commit_ok(rotation, entries, &state).await;
+}
+
+#[tokio::test]
+async fn the_entries_must_be_removes_and_changes_then_one_matching_rotate() {
+    let w = world().await;
+    let rotation = w.start().await;
+    w.stage_all(rotation).await;
+    let log_len = w.ada.log(w.vault).await.len();
+    let records = w.live().await;
+    let dee = Account::new(&w.server, "dee").await;
+    let (_, state) = w.build(&w.ada, Vec::new()).await;
+    let grants = w.grants(&state);
+
+    // No entries, the rotate to a wrong key, a rotate that skips a key, and
+    // entries not ending in the rotate.
+    let (good, _) = w.build(&w.ada, Vec::new()).await;
+    let (wrong_key, _) = w
+        .build_rotate(&w.ada, Vec::new(), |body| {
+            if let EntryBody::Rotate { key_id, .. } = body {
+                *key_id += 1;
+            }
+        })
+        .await;
+    let (wrong_cak, _) = w
+        .build_rotate(&w.ada, Vec::new(), |body| {
+            if let EntryBody::Rotate { cak_key_id, .. } = body {
+                *cak_key_id += 1;
+            }
+        })
+        .await;
+    let (with_add, _) = w
+        .build(
+            &w.ada,
+            vec![w.ada.add_body(w.vault, &dee, Role::Viewer, Scope::None)],
+        )
+        .await;
+    let (twice, _) = {
+        let (mut first, _) = w.build(&w.ada, Vec::new()).await;
+        first.extend(good.clone());
+        (first, ())
+    };
+    let remove_last = {
+        let mut entries = w
+            .build(&w.ada, vec![EntryBody::Remove { user: w.cy.id() }])
+            .await
+            .0;
+        entries.reverse();
+        entries
+    };
+    let cases = [
+        ("no entries", Vec::new()),
+        ("a wrong key id", wrong_key),
+        ("a wrong cak id", wrong_cak),
+        ("an add before the rotate", with_add),
+        ("two rotates", twice),
+        ("the rotate first", remove_last),
+    ];
+    for (name, entries) in cases {
+        let resp = w.commit(rotation, entries, grants.clone()).await;
+        assert_eq!(resp.status(), 400, "{name}: {:?}", resp.text().await);
+        w.assert_unchanged(rotation, log_len, &records).await;
+    }
+    w.commit(rotation, good, grants).await;
+}
+
+#[tokio::test]
+async fn entries_must_be_signed_by_the_committing_manager() {
+    let w = world().await;
+    // A second Manager signs the entries, ada commits them.
+    let dee = Account::new(&w.server, "dee").await;
+    w.ada
+        .append_ok(
+            w.vault,
+            w.ada.add_body(w.vault, &dee, Role::Manager, Scope::All),
+            Some(grant_keys(dee.id(), true, &[])),
+        )
+        .await;
+    let rotation = w.start().await;
+    w.stage_all(rotation).await;
+    let (entries, state) = w.build(&dee, Vec::new()).await;
+    error_of(
+        w.commit(rotation, entries, w.grants(&state)).await,
+        403,
+        ErrorCode::Forbidden,
+    )
+    .await;
+    // The other Manager can take the rotation over and commit it.
+    let (entries, state) = w.build(&dee, Vec::new()).await;
+    let resp = w.commit_as(&dee, rotation, entries, w.grants(&state)).await;
+    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
+}
+
+// ---- From other starting points
+
+#[tokio::test]
+async fn a_legacy_vault_rotates_from_cak_one_to_two() {
+    let server = TestServer::start().await;
+    let ada = Account::new(&server, "ada").await;
+    let bea = Account::new(&server, "bea").await;
+    let vault = Uuid::new_v4();
+    ada.create_legacy_vault(&server, vault).await;
+    let genesis = common::genesis_for(ada.id(), vault, 1);
+    assert_eq!(ada.post_log(vault, &genesis, None).await.status(), 200);
+    // While the CAK is derived, an All member needs no CAK of their own.
+    let c1 = Uuid::new_v4();
+    ada.append_ok(
+        vault,
+        ada.add_body(vault, &bea, Role::Editor, Scope::All),
+        Some(grant_keys(bea.id(), false, &[])),
+    )
+    .await;
+    let cy = Account::new(&server, "cy").await;
+    let w = World {
+        server,
+        vault,
+        ada,
+        bea,
+        cy,
+    };
+    let results = w.push(&w.ada, vec![rec("host-a", "host", 1)]).await;
+    assert!(results.iter().all(ok), "{results:?}");
+    assert_eq!(w.vaults_grant(&w.bea).await.cak_key_id, 1);
+
+    // The rotation is also how Bea becomes a Selected member: the change
+    // rides in the commit, ahead of the rotate.
+    let rotation = w.start().await;
+    w.stage_all(rotation).await;
+    let narrow = Account::change_body(vault, w.bea.id(), Role::Editor, Scope::Selected(vec![c1]));
+    let (entries, state) = w.build(&w.ada, vec![narrow]).await;
+    assert_eq!((state.key_id, state.cak_key_id), (2, 2));
+    let done = w.commit_ok(rotation, entries, &state).await;
+    assert_eq!(done.key_id, 2);
+
+    let ada_grant = w.vaults_grant(&w.ada).await;
+    assert_eq!((ada_grant.key_id, ada_grant.cak_key_id), (2, 2));
+    assert!(ada_grant.wrapped_cak.is_some());
+    let bea_grant = w.vaults_grant(&w.bea).await;
+    assert_eq!(bea_grant.scope, halo_server_api::Scope::Selected(vec![c1]));
+    assert_eq!(bea_grant.cak_key_id, 2);
+    assert!(bea_grant.wrapped_cak.is_none());
+    assert_eq!(bea_grant.wrapped_cks.len(), 1);
+    assert!(w.live().await.iter().all(|r| r.key_id == 2));
+    // The vault can now share Selected and None.
+    assert!(!w.ada.members(vault).await.rotation_due);
+}
+
+#[tokio::test]
+async fn a_rotation_after_the_last_selected_member_was_narrowed_lists_no_selected_members() {
+    let w = world().await;
+    // Bea, the only Selected member, goes to None: the CAK-only keys she held
+    // must be replaced.
+    w.ada
+        .append_ok(
+            w.vault,
+            Account::change_body(w.vault, w.bea.id(), Role::Editor, Scope::None),
+            Some(grant_keys(w.bea.id(), false, &[])),
+        )
+        .await;
+    assert!(w.ada.members(w.vault).await.rotation_due);
+    let rotation = w.start().await;
+    w.stage_all(rotation).await;
+    let (entries, state) = w.build(&w.ada, Vec::new()).await;
+    let rotate = halo_vault_log::LogEntry::from_bytes(entries[0].as_bytes()).unwrap();
+    assert!(matches!(rotate.body(), EntryBody::Rotate { members, .. } if members.is_empty()));
+    w.commit_ok(rotation, entries, &state).await;
+    assert!(!w.ada.members(w.vault).await.rotation_due);
+    let grant = w.vaults_grant(&w.bea).await;
+    assert_eq!(grant.scope, halo_server_api::Scope::None);
+    assert_eq!(grant.key_id, 2);
+    assert!(grant.wrapped_cak.is_none() && grant.wrapped_cks.is_empty());
+    let cy = w.vaults_grant(&w.cy).await;
+    assert!(cy.wrapped_cak.is_some());
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A crates/server-api/src/error.rs crates/server/src/api/members.rs crates/server/src/api/mod.rs crates/server/src/api/rotations.rs crates/server/src/api/vaults.rs crates/server/src/state.rs crates/server/src/store/mod.rs crates/server/src/store/rotations.rs crates/server/tests/api_rotation.rs
git commit -m "$(cat <<'MSG'
feat(server): add staged key rotation with an atomic commit

Add POST /vaults/{v}/rotations, PUT .../{r}/records, POST .../{r}/commit
and DELETE .../{r}. A Manager starts a rotation on the log head, stages
re-encrypted records, and commits the log entries (removes and changes,
then one rotate), the staged records and fresh grants in one transaction.
A refused commit changes nothing but the rotation's idle time, and a
rotation idle for an hour is abandoned lazily. The commit reuses the /log
replay, signer, key and sealed-key checks through shared helpers in
api/members.rs, and sends rekeyed, vault_gone and members_changed after
it commits.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

### Task 6: feat(server): show vault members and remove them in the web admin

**Files:**
- Modify `crates/server-api/src/members.rs`
- Modify `crates/server/Cargo.toml`
- Modify `crates/server/src/admin.rs`
- Modify `crates/server/src/api/members.rs`
- Modify `crates/server/src/api/rotations.rs`
- Modify `crates/server/src/store/mod.rs`
- Modify `crates/server/src/store/records.rs`
- Modify `crates/server/src/store/vaults.rs`
- Modify `crates/server/src/web/mod.rs`
- Modify `crates/server/src/web/snapshots.rs`
- Modify `crates/server/src/web/users.rs`
- Modify `crates/server/src/web/vaults.rs`
- Create `crates/server/templates/user.html`
- Modify `crates/server/templates/user_delete.html`
- Modify `crates/server/templates/users.html`
- Create `crates/server/templates/vault.html`
- Modify `crates/server/templates/vaults.html`
- Modify `crates/server/tests/api_rotation.rs`
- Create `crates/server/tests/snapshots/user.html`
- Modify `crates/server/tests/snapshots/user_delete.html`
- Modify `crates/server/tests/snapshots/user_delete_no_vaults.html`
- Create `crates/server/tests/snapshots/user_no_keys.html`
- Modify `crates/server/tests/snapshots/users.html`
- Modify `crates/server/tests/snapshots/users_error.html`
- Modify `crates/server/tests/snapshots/users_invite_link.html`
- Create `crates/server/tests/snapshots/vault.html`
- Create `crates/server/tests/snapshots/vault_rotation_pending.html`
- Modify `crates/server/tests/snapshots/vaults.html`
- Modify `crates/server/tests/web_pages.rs`
- Create `crates/server/tests/web_shared.rs`
- Modify `crates/server/tests/web_users.rs`

**Interfaces:**
- Consumes: Tasks 2–5; `halo_core_vault::fingerprint`.
- Produces:
  - `admin::{remove_member, vault_detail, user_detail}`, plus a single removal rule `remove_in_tx`, which refuses the last Manager while others remain, and the only member;
  - `delete_user` removes the user from shared vaults the same way;
  - pages `GET /admin/vaults/{id}` (members, scope "N of M credentials", pending rotation, log size, Remove) and `GET /admin/users/{id}` (vaults, roles, the fingerprint labelled "For reference. Compare fingerprints in Halo, not here.");
  - `POST /admin/vaults/{id}/members/{user}/remove`;
  - a Members column on the vaults list.
- Departed members (admin-removed, or deleted users) are listed by `GET /vaults/{v}/members` and on the vault page.

**Tests:** Snapshot tests for the vault, vault-with-rotation-pending, user and user-without-keys pages and the updated lists; `crates/server/tests/web_shared.rs`: Remove with and without CSRF, stream events, the last-Manager and only-member refusals, the deletion rules, a deleted user shown as departed; a rotation commit that must remove a deleted user.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/server-api/src/members.rs b/crates/server-api/src/members.rs
index 279b146b425f6c6c352561c08a4e2995ae61536c..43aad1d10e5a135ac7694ad53f6705d116fba545 100644
--- a/crates/server-api/src/members.rs
+++ b/crates/server-api/src/members.rs
@@ -55,11 +55,15 @@ pub struct LogResponse {
 #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
 pub struct MemberOut {
     pub user_id: Uuid,
+    /// Empty for a member whose user was deleted.
     pub username: String,
     pub role: Role,
     pub scope: Scope,
-    /// A server admin cut this member off; the log still lists them.
+    /// The member is *departed*: the log still lists them but they hold no
+    /// live grant, because a server admin cut them off or their user was
+    /// deleted. A Manager's app signs their `remove`.
     pub admin_removed: bool,
+    /// When the grant was made; 0 for a deleted user (no grant remains).
     pub added_at: i64,
 }
 
diff --git a/crates/server/Cargo.toml b/crates/server/Cargo.toml
index d2dbf3a334d6cff7f67f3bda5835968d18df9967..b1318a6824e24e06407fe6f95310ce269e4dbbd9 100644
--- a/crates/server/Cargo.toml
+++ b/crates/server/Cargo.toml
@@ -16,6 +16,7 @@ path = "src/main.rs"
 [dependencies]
 halo-server-api.workspace = true
 halo-server-auth.workspace = true
+halo-core-vault.workspace = true
 halo-vault-log.workspace = true
 serde.workspace = true
 serde_json.workspace = true
@@ -48,7 +49,6 @@ tokio-tungstenite.workspace = true
 futures-util.workspace = true
 rcgen.workspace = true
 halo-tls.workspace = true
-halo-core-vault.workspace = true
 
 [lints]
 workspace = true
diff --git a/crates/server/src/admin.rs b/crates/server/src/admin.rs
index 0f78f9fc5862efb8704b79ee5455f1d402be4eb6..d54069c24bed4ec039349aade7b7a8b6650bc71e 100644
--- a/crates/server/src/admin.rs
+++ b/crates/server/src/admin.rs
@@ -6,13 +6,16 @@
 //! change affects open streams. None of them check who is asking: the
 //! admin UI's session and CSRF checks (S2) come first.
 
+use std::collections::HashSet;
 use std::fmt;
 
-use halo_server_api::SignOutReason;
+use halo_core_vault::{fingerprint, UserPublicKeys};
+use halo_server_api::{Role, Scope, SignOutReason};
 use halo_server_auth::{
     check_password_strength, hash_token, invite_is_usable, new_token, verify_totp, AuthError,
     TotpSecret, INVITE_TTL_SECS,
 };
+use halo_vault_log as vlog;
 use rusqlite::{Connection, Transaction, TransactionBehavior};
 use uuid::Uuid;
 
@@ -35,6 +38,12 @@ pub enum AdminError {
     NoSuchVault,
     #[error("the server must keep at least one admin")]
     LastAdmin,
+    #[error("make another member a Manager in Halo first, or delete the vault")]
+    LastManager,
+    #[error("this is the vault's only member. Delete the vault instead")]
+    OnlyMember,
+    #[error("that user is not a member of this vault")]
+    NotAMember,
     #[error("{0} is not an admin")]
     NotAdmin(String),
     #[error("an admin already exists")]
@@ -105,8 +114,11 @@ pub struct UserSummary {
     pub user: User,
     /// Devices not revoked.
     pub live_devices: u32,
-    /// Live vaults the user owns (deleting asks what to do with them).
+    /// Live vaults the user owns.
     pub owned_vaults: u32,
+    /// Live vaults in which the user is the only member (deleting asks what
+    /// to do with them).
+    pub solo_vaults: u32,
     /// An unused, unexpired invite is outstanding.
     pub invite_pending: bool,
 }
@@ -118,15 +130,67 @@ pub struct DeviceSummary {
     pub username: String,
 }
 
-/// What deleting a user does with the vaults they own.
+/// What deleting a user does with the vaults they hold alone. In vaults with
+/// other members they are removed instead, as by [`remove_member`].
 #[derive(Debug, Clone, Copy, PartialEq, Eq)]
 pub enum VaultDisposition {
-    /// Delete them (members get `vault_gone`).
+    /// Delete them.
     Delete,
-    /// Keep them, unreachable until slice 3 can transfer ownership.
+    /// Keep them, unreachable until ownership can be transferred.
     Keep,
 }
 
+/// What a member's scope covers, for display.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum ScopeView {
+    All,
+    None,
+    /// Selected credentials: how many of them are live records of the vault.
+    Selected {
+        covered: usize,
+    },
+}
+
+/// A member of a vault, as the vault page lists them.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct MemberDetail {
+    pub user_id: Uuid,
+    /// `None` for a member whose user was deleted.
+    pub username: Option<String>,
+    pub role: Role,
+    pub scope: ScopeView,
+    pub added_at: i64,
+    /// Departed: the log still lists them but they hold no live grant (an
+    /// administrator removed them, or their user was deleted); the rotation
+    /// that completes it is pending.
+    pub admin_removed: bool,
+}
+
+/// The vault page.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct VaultDetail {
+    pub id: Uuid,
+    pub owner_username: Option<String>,
+    pub created_at: i64,
+    /// When a key rotation became due, if one is pending.
+    pub rotation_due: Option<i64>,
+    /// Entries in the membership log.
+    pub log_entries: u64,
+    /// Live credential records, the denominator of a Selected scope.
+    pub credentials: usize,
+    pub members: Vec<MemberDetail>,
+}
+
+/// The user page.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct UserDetail {
+    pub user: User,
+    /// Live vaults the user can access, with their role.
+    pub vaults: Vec<(Uuid, Role)>,
+    /// The key fingerprint as six groups of five digits; `None` without a key pair.
+    pub fingerprint: Option<String>,
+}
+
 /// What a setup token is for.
 #[derive(Debug, Clone, PartialEq, Eq)]
 pub enum SetupTarget {
@@ -282,36 +346,111 @@ pub async fn sign_out_all(state: &AppState, user_id: Uuid) -> Result<usize, Admi
     Ok(devices.len())
 }
 
-/// Deletes a user (never the last admin), first deleting or keeping the
-/// vaults they own.
+/// Removes `user_id` from the vault as an administrator: they lose access at
+/// once (the grant is marked, with its sealed keys and overlays gone) and a
+/// key rotation becomes due. Refused for the last Manager while other members
+/// remain, and for a vault's only live member ([`AdminError::OnlyMember`]:
+/// the vault is deleted instead; [`delete_user`] decides about a user's solo
+/// vaults itself and never gets here for them). Returns the members who
+/// remain, to be told. Run in a transaction.
+fn remove_in_tx(
+    conn: &Connection,
+    vault_id: Uuid,
+    user_id: Uuid,
+    now: i64,
+) -> Result<Vec<Uuid>, AdminError> {
+    let live: Vec<_> = store::list_members(conn, vault_id)?
+        .into_iter()
+        .filter(|m| !m.admin_removed)
+        .collect();
+    let target = live
+        .iter()
+        .find(|m| m.user_id == user_id)
+        .ok_or(AdminError::NotAMember)?;
+    let others: Vec<_> = live.iter().filter(|m| m.user_id != user_id).collect();
+    if others.is_empty() {
+        return Err(AdminError::OnlyMember);
+    }
+    if target.role == Role::Manager
+        && !others.is_empty()
+        && !others.iter().any(|m| m.role == Role::Manager)
+    {
+        return Err(AdminError::LastManager);
+    }
+    store::mark_admin_removed(conn, vault_id, user_id, now)?;
+    store::delete_overlays(conn, vault_id, user_id)?;
+    store::set_rotation_due(conn, vault_id, now)?;
+    Ok(others.iter().map(|m| m.user_id).collect())
+}
+
+/// Removes a member from a vault (the web admin's Remove). The member's
+/// streams get `vault_gone` and the others `members_changed`.
+pub async fn remove_member(
+    state: &AppState,
+    vault_id: Uuid,
+    user_id: Uuid,
+) -> Result<(), AdminError> {
+    let now = state.now();
+    let remaining = db(state, move |conn| {
+        let tx = write_tx(conn)?;
+        store::get_vault(&tx, vault_id)?
+            .filter(|v| v.deleted_at.is_none())
+            .ok_or(AdminError::NoSuchVault)?;
+        let remaining = remove_in_tx(&tx, vault_id, user_id, now)?;
+        tx.commit()?;
+        tracing::info!(vault = %vault_id, %user_id, "member removed by an admin");
+        Ok(remaining)
+    })
+    .await?;
+    state.vault_gone(vault_id, &[user_id]);
+    state.members_changed(vault_id, &remaining);
+    Ok(())
+}
+
+/// Deletes a user (never the last admin). Refused while they are the last
+/// Manager of a vault with other members. In vaults with other members they
+/// are removed as by [`remove_member`]; the vaults they hold alone are
+/// deleted or kept as `vaults` says.
 pub async fn delete_user(
     state: &AppState,
     user_id: Uuid,
     vaults: VaultDisposition,
 ) -> Result<(), AdminError> {
     let now = state.now();
-    let gone = db(state, move |conn| {
+    let (gone, removed) = db(state, move |conn| {
         let tx = write_tx(conn)?;
         let user = require_user(&tx, user_id)?;
         guard_last_admin(&tx, &user)?;
         let mut gone = Vec::new();
-        if vaults == VaultDisposition::Delete {
-            for vault in store::vaults_owned_by(&tx, user_id)? {
-                if let Some(members) = store::delete_vault(&tx, vault, now)? {
-                    gone.push((vault, members));
+        let mut removed = Vec::new();
+        for (vault, _) in store::vaults_for_user(&tx, user_id)? {
+            let others = store::vault_members(&tx, vault.id)?
+                .into_iter()
+                .filter(|member| *member != user_id)
+                .count();
+            if others > 0 {
+                let remaining = remove_in_tx(&tx, vault.id, user_id, now)?;
+                removed.push((vault.id, remaining));
+            } else if vaults == VaultDisposition::Delete {
+                if let Some(members) = store::delete_vault(&tx, vault.id, now)? {
+                    gone.push((vault.id, members));
                 }
             }
         }
         store::delete_user(&tx, user_id)?;
         tx.commit()?;
         tracing::info!(user = %user.username, ?vaults, "user deleted");
-        Ok::<_, AdminError>(gone)
+        Ok::<_, AdminError>((gone, removed))
     })
     .await?;
     state.user_signed_out(user_id, SignOutReason::Deleted);
     for (vault, members) in gone {
         state.vault_gone(vault, &members);
     }
+    for (vault, remaining) in removed {
+        state.vault_gone(vault, &[user_id]);
+        state.members_changed(vault, &remaining);
+    }
     Ok(())
 }
 
@@ -322,18 +461,24 @@ pub async fn list_users(state: &AppState) -> Result<Vec<UserSummary>, AdminError
             let users = store::list_users(conn)?;
             let mut out = Vec::with_capacity(users.len());
             for user in users {
-                let (live_devices, owned_vaults, invite_pending): (u32, u32, bool) = conn.query_row(
+                let (live_devices, owned_vaults, solo_vaults, invite_pending): (u32, u32, u32, bool) = conn.query_row(
                     "SELECT
                         (SELECT COUNT(*) FROM devices WHERE user_id = ?1 AND revoked_at IS NULL),
                         (SELECT COUNT(*) FROM vaults WHERE owner_id = ?1 AND deleted_at IS NULL),
+                        (SELECT COUNT(*) FROM grants g JOIN vaults v ON v.id = g.vault_id
+                         WHERE g.user_id = ?1 AND g.admin_removed_at IS NULL AND v.deleted_at IS NULL
+                           AND NOT EXISTS (SELECT 1 FROM grants o
+                                           WHERE o.vault_id = g.vault_id AND o.user_id <> g.user_id
+                                             AND o.admin_removed_at IS NULL)),
                         EXISTS (SELECT 1 FROM invites WHERE user_id = ?1 AND used_at IS NULL AND expires_at > ?2)",
                     rusqlite::params![user.id, now],
-                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
+                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                 )?;
                 out.push(UserSummary {
                     user,
                     live_devices,
                     owned_vaults,
+                    solo_vaults,
                     invite_pending,
                 });
             }
@@ -378,6 +523,110 @@ pub async fn list_vaults(state: &AppState) -> Result<Vec<VaultStats>, AdminError
     db(state, |conn| Ok(store::vault_stats(conn)?)).await
 }
 
+/// The members of the vault's replayed membership log (empty without a log).
+fn log_members(
+    conn: &Connection,
+    vault_id: Uuid,
+) -> Result<std::collections::BTreeMap<Uuid, vlog::Member>, AdminError> {
+    let corrupt = |_| AdminError::Store(StoreError::Corrupt("membership log"));
+    let entries = store::load_log(conn, vault_id)?
+        .iter()
+        .map(|bytes| vlog::LogEntry::from_bytes(bytes))
+        .collect::<Result<Vec<_>, _>>()
+        .map_err(corrupt)?;
+    if entries.is_empty() {
+        return Ok(Default::default());
+    }
+    Ok(vlog::replay(vault_id, &entries).map_err(corrupt)?.members)
+}
+
+/// One vault's members, key-rotation state and log size, for its page.
+pub async fn vault_detail(state: &AppState, vault_id: Uuid) -> Result<VaultDetail, AdminError> {
+    db(state, move |conn| {
+        let vault = store::get_vault(conn, vault_id)?
+            .filter(|v| v.deleted_at.is_none())
+            .ok_or(AdminError::NoSuchVault)?;
+        let live: HashSet<Uuid> = store::live_credential_ids(conn, vault_id)?
+            .iter()
+            .filter_map(|id| Uuid::parse_str(id).ok())
+            .collect();
+        let covered = |ids: &[Uuid]| ids.iter().filter(|id| live.contains(id)).count();
+        let mut members: Vec<MemberDetail> = store::list_members(conn, vault_id)?
+            .into_iter()
+            .map(|m| MemberDetail {
+                scope: match &m.scope {
+                    Scope::All => ScopeView::All,
+                    Scope::None => ScopeView::None,
+                    Scope::Selected(ids) => ScopeView::Selected {
+                        covered: covered(ids),
+                    },
+                },
+                user_id: m.user_id,
+                username: Some(m.username),
+                role: m.role,
+                added_at: m.added_at,
+                admin_removed: m.admin_removed,
+            })
+            .collect();
+        // Log members with no grant row: their user was deleted.
+        for (user, member) in log_members(conn, vault_id)? {
+            if members.iter().any(|m| m.user_id == user) {
+                continue;
+            }
+            members.push(MemberDetail {
+                user_id: user,
+                username: store::get_user(conn, user)?.map(|u| u.username),
+                role: match member.role {
+                    vlog::Role::Viewer => Role::Viewer,
+                    vlog::Role::Editor => Role::Editor,
+                    vlog::Role::Manager => Role::Manager,
+                },
+                scope: match &member.scope {
+                    vlog::Scope::All => ScopeView::All,
+                    vlog::Scope::None => ScopeView::None,
+                    vlog::Scope::Selected(ids) => ScopeView::Selected {
+                        covered: covered(ids),
+                    },
+                },
+                added_at: 0,
+                admin_removed: true,
+            });
+        }
+        Ok(VaultDetail {
+            id: vault.id,
+            owner_username: store::get_user(conn, vault.owner_id)?.map(|u| u.username),
+            created_at: vault.created_at,
+            rotation_due: vault.rotation_due,
+            log_entries: store::log_len(conn, vault_id)?,
+            credentials: live.len(),
+            members,
+        })
+    })
+    .await
+}
+
+/// A user's vaults and roles and their key fingerprint, for their page.
+pub async fn user_detail(state: &AppState, user_id: Uuid) -> Result<UserDetail, AdminError> {
+    db(state, move |conn| {
+        let user = require_user(conn, user_id)?;
+        let vaults = store::vaults_for_user(conn, user_id)?
+            .into_iter()
+            .map(|(vault, grant)| (vault.id, grant.role))
+            .collect();
+        let fingerprint = store::get_key_pair(conn, user_id)?
+            .and_then(|pair| {
+                UserPublicKeys::from_slices(&pair.public_x25519, &pair.public_ed25519).ok()
+            })
+            .map(|keys| fingerprint(&keys).display());
+        Ok(UserDetail {
+            user,
+            vaults,
+            fingerprint,
+        })
+    })
+    .await
+}
+
 /// Deletes a vault (members get `vault_gone`).
 pub async fn delete_vault(state: &AppState, vault_id: Uuid) -> Result<(), AdminError> {
     let now = state.now();
diff --git a/crates/server/src/api/members.rs b/crates/server/src/api/members.rs
index 09ca2bc1908814665a47df65fe26f1a4dd5e9283..2235ce5fa53f8d8a6f69d0ac097ae9fb8d5e30e4 100644
--- a/crates/server/src/api/members.rs
+++ b/crates/server/src/api/members.rs
@@ -100,6 +100,20 @@ pub(super) fn replay_stored(
     })
 }
 
+/// The members of the replayed log who hold no live grant: those an
+/// administrator removed (their grant row waits for the rotation) and those
+/// whose user was deleted (no row at all). Each still needs a `remove` in
+/// the log.
+pub(super) fn departed_members(conn: &Connection, state: &LogState) -> Result<Vec<Uuid>, Failure> {
+    let live = store::vault_members(conn, state.vault_id)?;
+    Ok(state
+        .members
+        .keys()
+        .filter(|user| !live.contains(user))
+        .copied()
+        .collect())
+}
+
 /// Fails with `key_mismatch` unless `keys` are the server's keys for `user`.
 fn check_keys(conn: &Connection, user: Uuid, keys: &PublicKeys) -> Result<(), Failure> {
     let stored = store::get_key_pair(conn, user)?;
@@ -535,8 +549,9 @@ pub async fn log(
     }))
 }
 
-/// `GET /vaults/{v}/members`: any member sees everyone, including members an
-/// administrator removed whose rotation is pending.
+/// `GET /vaults/{v}/members`: any member sees everyone, including departed
+/// members (an administrator removed them, or their user was deleted) whose
+/// `remove` is still owed to the log.
 pub async fn members(
     State(state): State<AppState>,
     auth: Authed,
@@ -551,7 +566,7 @@ pub async fn members(
                 return Err(no_vault());
             }
             let vault = store::get_vault(&tx, id)?.ok_or_else(no_vault)?;
-            let members = store::list_members(&tx, id)?
+            let mut members: Vec<api::MemberOut> = store::list_members(&tx, id)?
                 .into_iter()
                 .map(|m| api::MemberOut {
                     user_id: m.user_id,
@@ -562,6 +577,24 @@ pub async fn members(
                     added_at: m.added_at,
                 })
                 .collect();
+            // Log members with no grant row (their user was deleted).
+            if let Some(log) = replay_stored(&tx, id)? {
+                for (user, member) in &log.members {
+                    if members.iter().any(|m| m.user_id == *user) {
+                        continue;
+                    }
+                    members.push(api::MemberOut {
+                        user_id: *user,
+                        username: store::get_user(&tx, *user)?
+                            .map(|u| u.username)
+                            .unwrap_or_default(),
+                        role: role_from_log(member.role),
+                        scope: scope_from_log(&member.scope),
+                        admin_removed: true,
+                        added_at: 0,
+                    });
+                }
+            }
             Ok(api::MembersResponse {
                 members,
                 rotation_due: vault.rotation_due.is_some(),
diff --git a/crates/server/src/api/rotations.rs b/crates/server/src/api/rotations.rs
index ae5b6d17146ea3aaefb48314e6f781e2782b4877..b1f950144181878f1415de0ed15adf75755c2bcd 100644
--- a/crates/server/src/api/rotations.rs
+++ b/crates/server/src/api/rotations.rs
@@ -24,7 +24,8 @@ use uuid::Uuid;
 
 use super::extract::{ApiJson, Authed};
 use super::members::{
-    apply_entry, decode_entry, forbidden, fresh_grant, log_conflict, replay_stored,
+    apply_entry, decode_entry, departed_members, forbidden, fresh_grant, log_conflict,
+    replay_stored,
 };
 use super::vaults::{check_id_and_type, no_vault, vault_id};
 use super::Failure;
@@ -332,8 +333,8 @@ fn commit_rotation(
         .collect::<Result<Vec<_>, _>>()?;
     check_entry_shape(&entries, rotation.new_key_id)?;
     let mut before = store::vault_members(conn, vault_id)?;
-    let admin_removed = store::admin_removed_members(conn, vault_id)?;
-    before.extend(&admin_removed);
+    let departed = departed_members(conn, &state)?;
+    before.extend(&departed);
     for entry in &entries {
         if entry.signer() != caller {
             return Err(forbidden("entries must be signed by you"));
@@ -346,13 +347,13 @@ fn commit_rotation(
             "the rotate entry's key_id is not the rotation's",
         ));
     }
-    if let Some(kept) = admin_removed
+    if let Some(kept) = departed
         .iter()
         .find(|user| state.members.contains_key(user))
     {
         return Err(Failure::new(
             ErrorCode::LogInvalid,
-            format!("{kept} was removed by an administrator: the entries must remove them"),
+            format!("{kept} no longer has access (removed by an administrator or deleted): the entries must remove them"),
         ));
     }
     let grants = grants_for(&state, &req.grants)?;
diff --git a/crates/server/src/store/mod.rs b/crates/server/src/store/mod.rs
index 9d59d482eebbbc25f01131fb3a5846d353cd27ad..cfaf75a596ebeaf055fe10b5e3dc4d93586b74c1 100644
--- a/crates/server/src/store/mod.rs
+++ b/crates/server/src/store/mod.rs
@@ -31,13 +31,13 @@ pub use devices::{
 };
 pub use invites::{create_invite, delete_invites_for, find_invite, mark_invite_used, Invite};
 pub use keys::{get_key_pair, insert_key_pair, update_passphrase_wrap, StoredKeyPair};
-pub use log::{append_log, load_log, load_log_after, log_head, StoredHead};
+pub use log::{append_log, load_log, load_log_after, log_head, log_len, StoredHead};
 pub use members::{
     admin_removed_members, delete_grant, delete_overlays, insert_grant, list_members,
     mark_admin_removed, replace_grants, set_personal_key, update_grant, GrantKeys, MemberRow,
     NewGrant,
 };
-pub use records::{apply_push, changes, vault_head, PushOutcome};
+pub use records::{apply_push, changes, live_credential_ids, vault_head, PushOutcome};
 pub use rotations::{
     abandon_rotation, abandon_stale_rotation, commit_staged_rotation, create_rotation,
     find_rotation, open_rotation, stage_records, staged_bytes, staged_count, staging_cap,
diff --git a/crates/server/src/store/records.rs b/crates/server/src/store/records.rs
index 7b5f1be162b6703adb97077f270b4aac3d8e4c20..c2c511b40c7e15d5fe6a4ccd6630d2d852ed6ca3 100644
--- a/crates/server/src/store/records.rs
+++ b/crates/server/src/store/records.rs
@@ -80,6 +80,17 @@ pub fn changes(
     )
 }
 
+/// The ids of the vault's live credential records (tombstones excluded).
+pub fn live_credential_ids(conn: &Connection, vault_id: Uuid) -> Result<Vec<String>, StoreError> {
+    let mut stmt = conn.prepare(
+        "SELECT id FROM records
+         WHERE vault_id = ?1 AND rtype = 'credential' AND deleted = 0
+         ORDER BY id",
+    )?;
+    let rows = stmt.query_map([vault_id], |row| row.get(0))?;
+    Ok(rows.collect::<Result<_, _>>()?)
+}
+
 fn changes_within(
     conn: &Connection,
     vault_id: Uuid,
diff --git a/crates/server/src/store/vaults.rs b/crates/server/src/store/vaults.rs
index dd4e78f16d864f1c2e2098ee4e9476e0cb820299..81db8fff87b7b53c78edce259ed8634b29c42287 100644
--- a/crates/server/src/store/vaults.rs
+++ b/crates/server/src/store/vaults.rs
@@ -82,6 +82,8 @@ pub struct VaultStats {
     pub size_bytes: u64,
     /// Latest record write, if any.
     pub last_change: Option<i64>,
+    /// Members with access (administrator-removed ones excluded).
+    pub member_count: u32,
 }
 
 pub(super) fn role_text(role: Role) -> &'static str {
@@ -387,7 +389,9 @@ pub fn vault_stats(conn: &Connection) -> Result<Vec<VaultStats>, StoreError> {
         "SELECT v.id, v.owner_id, u.username, v.created_at,
                 COALESCE(SUM(CASE WHEN r.deleted = 0 THEN 1 ELSE 0 END), 0),
                 COALESCE(SUM(LENGTH(r.envelope)), 0),
-                MAX(r.updated_at)
+                MAX(r.updated_at),
+                (SELECT COUNT(*) FROM grants g
+                 WHERE g.vault_id = v.id AND g.admin_removed_at IS NULL)
          FROM vaults v
          LEFT JOIN users u ON u.id = v.owner_id
          LEFT JOIN records r ON r.vault_id = v.id
@@ -404,6 +408,7 @@ pub fn vault_stats(conn: &Connection) -> Result<Vec<VaultStats>, StoreError> {
             record_count: u64::try_from(row.get::<_, i64>(4)?).unwrap_or(0),
             size_bytes: u64::try_from(row.get::<_, i64>(5)?).unwrap_or(0),
             last_change: row.get(6)?,
+            member_count: row.get(7)?,
         })
     })?;
     Ok(rows.collect::<Result<_, _>>()?)
diff --git a/crates/server/src/web/mod.rs b/crates/server/src/web/mod.rs
index 536fd7ca540d17621418cacaf99626321336aa89..5b69858ec37fb0b79e16fd20cfc6a24fb7f8f9ef 100644
--- a/crates/server/src/web/mod.rs
+++ b/crates/server/src/web/mod.rs
@@ -95,6 +95,7 @@ pub fn router() -> Router<AppState> {
         .route("/admin/setup", get(setup::setup_page).post(setup::setup))
         .route("/admin/setup/done", get(setup::setup_done))
         .route("/admin/users", get(users::list).post(users::add))
+        .route("/admin/users/{id}", get(users::detail))
         .route("/admin/users/{id}/invite", post(users::reissue))
         .route("/admin/users/{id}/disable", post(users::disable))
         .route("/admin/users/{id}/enable", post(users::enable))
@@ -109,7 +110,12 @@ pub fn router() -> Router<AppState> {
         .route("/admin/devices", get(devices::list))
         .route("/admin/devices/{id}/revoke", post(devices::revoke))
         .route("/admin/vaults", get(vaults::list))
+        .route("/admin/vaults/{id}", get(vaults::detail))
         .route("/admin/vaults/{id}/delete", post(vaults::delete))
+        .route(
+            "/admin/vaults/{id}/members/{user}/remove",
+            post(vaults::remove_member),
+        )
         .route("/admin/settings", get(settings::page))
         .route("/admin/settings/sessions", post(settings::save_sessions))
         .route("/admin/settings/backup", post(settings::backup_now))
@@ -276,7 +282,11 @@ pub(crate) fn error_status(err: &AdminError) -> StatusCode {
         | AdminError::NoSuchDevice
         | AdminError::NoSuchVault
         | AdminError::InvalidLink => StatusCode::NOT_FOUND,
-        AdminError::LastAdmin | AdminError::AdminExists => StatusCode::CONFLICT,
+        AdminError::NotAMember => StatusCode::NOT_FOUND,
+        AdminError::LastAdmin
+        | AdminError::LastManager
+        | AdminError::OnlyMember
+        | AdminError::AdminExists => StatusCode::CONFLICT,
         AdminError::Store(StoreError::UsernameTaken) => StatusCode::CONFLICT,
         AdminError::NotAdmin(_)
         | AdminError::WrongCode
@@ -328,6 +338,10 @@ mod tests {
             error_text(&AdminError::LastAdmin),
             "The server must keep at least one admin."
         );
+        assert_eq!(
+            error_text(&AdminError::OnlyMember),
+            "This is the vault's only member. Delete the vault instead."
+        );
         assert_eq!(
             error_text(&AdminError::Store(StoreError::UsernameTaken)),
             "That username is taken."
diff --git a/crates/server/src/web/snapshots.rs b/crates/server/src/web/snapshots.rs
index 4e0f4d6175906e0fdfaf171caad1ae528fbc49a1..963dd5d0628d63ed2510b042c8e89dcd0d9d5e67 100644
--- a/crates/server/src/web/snapshots.rs
+++ b/crates/server/src/web/snapshots.rs
@@ -17,8 +17,8 @@ use super::devices::{DeviceRow, DevicesPage};
 use super::invite::{InviteDonePage, InvitePage};
 use super::settings::{BackupView, SettingsPage};
 use super::setup::{SetupPage, SignInPage, RESET_DONE, SETUP_DONE};
-use super::users::{DeletePage, LinkView, UserRow, UsersPage};
-use super::vaults::{VaultRow, VaultsPage};
+use super::users::{DeletePage, LinkView, UserPage, UserRow, UserVaultRow, UsersPage};
+use super::vaults::{MemberView, VaultPage, VaultRow, VaultsPage};
 use super::{MessagePage, Nav};
 
 /// Set to `1` to rewrite the golden files instead of comparing.
@@ -249,7 +249,7 @@ fn user_delete() {
             nav: nav("users"),
             id: id(2),
             username: "bob".into(),
-            owned_vaults: 1,
+            solo_vaults: 1,
         },
     );
     assert_snapshot(
@@ -258,7 +258,7 @@ fn user_delete() {
             nav: nav("users"),
             id: id(1),
             username: "ada".into(),
-            owned_vaults: 0,
+            solo_vaults: 0,
         },
     );
 }
@@ -344,6 +344,7 @@ fn vaults() {
             id: id(6),
             owner: Some("ada".into()),
             short_id: "00000006".into(),
+            members: 3,
             records: 42,
             size: "18.3 KiB".into(),
             last_change: "2023-11-15 09:30 UTC".into(),
@@ -352,6 +353,7 @@ fn vaults() {
             id: id(7),
             owner: None,
             short_id: "00000007".into(),
+            members: 0,
             records: 0,
             size: "0 B".into(),
             last_change: "never".into(),
@@ -369,6 +371,85 @@ fn vaults() {
     );
 }
 
+fn member(n: u8, name: &str, role: &'static str, scope: &str, removed: bool) -> MemberView {
+    MemberView {
+        user_id: id(n),
+        username: name.into(),
+        role,
+        scope: scope.into(),
+        added: "2023-11-14 22:13 UTC".into(),
+        admin_removed: removed,
+    }
+}
+
+#[test]
+fn vault() {
+    let page = |rotation_due: Option<&str>, members| VaultPage {
+        nav: nav("vaults"),
+        id: id(6),
+        short_id: "00000006".into(),
+        owner: Some("ada".into()),
+        created: "2023-11-14 22:13 UTC".into(),
+        rotation_due: rotation_due.map(str::to_string),
+        log_entries: 4,
+        members,
+    };
+    assert_snapshot(
+        "vault",
+        &page(
+            None,
+            vec![
+                member(1, "ada", "Manager", "All", false),
+                member(2, "bob", "Editor", "3 of 12 credentials", false),
+                member(3, "cy", "Viewer", "None", false),
+            ],
+        ),
+    );
+    assert_snapshot(
+        "vault_rotation_pending",
+        &page(
+            Some("2023-11-16 08:00 UTC"),
+            vec![
+                member(1, "ada", "Manager", "All", false),
+                member(2, "bob<b>", "Editor", "All", true),
+                member(3, "(deleted user)", "Viewer", "None", true),
+            ],
+        ),
+    );
+}
+
+#[test]
+fn user() {
+    let page = |fingerprint: Option<&str>, vaults| UserPage {
+        nav: nav("users"),
+        username: "bob".into(),
+        status: "Active",
+        is_admin: false,
+        created: "2023-11-14 22:13 UTC".into(),
+        vaults,
+        fingerprint: fingerprint.map(str::to_string),
+    };
+    assert_snapshot(
+        "user",
+        &page(
+            Some("12345 67890 01234 56789 00042 99999"),
+            vec![
+                UserVaultRow {
+                    id: id(6),
+                    short_id: "00000006".into(),
+                    role: "Manager",
+                },
+                UserVaultRow {
+                    id: id(7),
+                    short_id: "00000007".into(),
+                    role: "Viewer",
+                },
+            ],
+        ),
+    );
+    assert_snapshot("user_no_keys", &page(None, Vec::new()));
+}
+
 #[test]
 fn settings() {
     assert_snapshot(
diff --git a/crates/server/src/web/users.rs b/crates/server/src/web/users.rs
index 05fe0607893b730464f03ccdb3f57ced985ebd0b..faca78b57925726389f6da002e1d7e0241781ee6 100644
--- a/crates/server/src/web/users.rs
+++ b/crates/server/src/web/users.rs
@@ -13,8 +13,9 @@ use serde::Deserialize;
 use uuid::Uuid;
 
 use super::flash::Flash;
-use super::format::when;
+use super::format::{short_id, when};
 use super::session::{AdminAuth, AdminPost, NoFields};
+use super::vaults::role_label;
 use super::{error_text, redirect_with, render, service_error_page, Flashes, Nav};
 use crate::admin::{self, AdminError, Link, UserSummary, VaultDisposition};
 use crate::AppState;
@@ -295,17 +296,81 @@ action_handler!(
     "`POST /admin/users/{id}/sign-out`: revokes all the user's devices."
 );
 
+/// A vault on the user page.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub(crate) struct UserVaultRow {
+    pub id: Uuid,
+    pub short_id: String,
+    pub role: &'static str,
+}
+
+#[derive(Template)]
+#[template(path = "user.html")]
+pub(crate) struct UserPage {
+    pub nav: Nav,
+    pub username: String,
+    pub status: &'static str,
+    pub is_admin: bool,
+    pub created: String,
+    pub vaults: Vec<UserVaultRow>,
+    /// Six groups of five digits, or `None` without a key pair.
+    pub fingerprint: Option<String>,
+}
+
+/// `GET /admin/users/{id}`: the user's vaults and roles and their key
+/// fingerprint.
+pub async fn detail(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    Path(id): Path<String>,
+    auth: AdminAuth,
+) -> Response {
+    let (nav, _) = Nav::with_flash(&state, &flashes, &auth, "users");
+    let found = match user_id(&id) {
+        Ok(id) => admin::user_detail(&state, id).await,
+        Err(err) => Err(err),
+    };
+    match found {
+        Ok(detail) => render(
+            StatusCode::OK,
+            &UserPage {
+                nav,
+                username: detail.user.username.clone(),
+                status: if detail.user.disabled {
+                    "Disabled"
+                } else {
+                    "Active"
+                },
+                is_admin: detail.user.is_admin,
+                created: when(detail.user.created_at),
+                vaults: detail
+                    .vaults
+                    .iter()
+                    .map(|(id, role)| UserVaultRow {
+                        id: *id,
+                        short_id: short_id(*id),
+                        role: role_label(*role),
+                    })
+                    .collect(),
+                fingerprint: detail.fingerprint,
+            },
+        ),
+        Err(err) => service_error_page(&err),
+    }
+}
+
 #[derive(Template)]
 #[template(path = "user_delete.html")]
 pub(crate) struct DeletePage {
     pub nav: Nav,
     pub id: Uuid,
     pub username: String,
-    pub owned_vaults: u32,
+    /// Vaults in which they are the only member.
+    pub solo_vaults: u32,
 }
 
 /// `GET /admin/users/{id}/delete`: asks for confirmation, and what to do
-/// with the user's vaults.
+/// with the vaults they hold alone.
 pub async fn confirm_delete(
     State(state): State<AppState>,
     Extension(flashes): Extension<Flashes>,
@@ -328,7 +393,7 @@ pub async fn confirm_delete(
                     nav,
                     id: summary.user.id,
                     username: summary.user.username,
-                    owned_vaults: summary.owned_vaults,
+                    solo_vaults: summary.solo_vaults,
                 },
             )
         }
@@ -343,7 +408,9 @@ pub struct DeleteForm {
 }
 
 /// `POST /admin/users/{id}/delete`: `vaults` is `delete` or `keep`; it's
-/// required when the user owns vaults (otherwise back to the confirmation).
+/// required when the user is the only member of vaults (otherwise back to
+/// the confirmation). Refused while they are the last Manager of a vault
+/// with other members.
 pub async fn delete(
     State(state): State<AppState>,
     Extension(flashes): Extension<Flashes>,
@@ -361,7 +428,7 @@ pub async fn delete(
             return Ok(Some(Flash::error(NOT_YOURSELF)));
         }
         let summary = summary(&state, uid).await?;
-        let disposition = match (disposition, summary.owned_vaults) {
+        let disposition = match (disposition, summary.solo_vaults) {
             (Some(d), _) => d,
             (None, 0) => VaultDisposition::Keep,
             (None, _) => return Ok(None),
diff --git a/crates/server/src/web/vaults.rs b/crates/server/src/web/vaults.rs
index 00fbc20d16857b4e5513616c9efafd5f3fe0a767..813d2204d3d12f2e12112b4c5044b1e09de35a76 100644
--- a/crates/server/src/web/vaults.rs
+++ b/crates/server/src/web/vaults.rs
@@ -1,5 +1,6 @@
-//! Vaults: owner, short id, record count, size and last change; deleting one
-//! takes typing its short id.
+//! Vaults: owner, short id, members, record count, size and last change;
+//! deleting one takes typing its short id. A vault's page lists its members
+//! and removes them.
 
 use askama::Template;
 use axum::extract::{Path, State};
@@ -10,18 +11,20 @@ use serde::Deserialize;
 use uuid::Uuid;
 
 use super::flash::Flash;
-use super::format::{short_id, size, when_opt};
-use super::session::{AdminAuth, AdminPost};
+use super::format::{short_id, size, when, when_opt};
+use super::session::{AdminAuth, AdminPost, NoFields};
 use super::{error_text, redirect_with, render, service_error_page, Flashes, Nav};
-use crate::admin::{self, AdminError};
+use crate::admin::{self, AdminError, MemberDetail, ScopeView, VaultDetail};
 use crate::store::VaultStats;
 use crate::AppState;
+use halo_server_api::Role;
 
 #[derive(Debug, Clone, PartialEq, Eq)]
 pub(crate) struct VaultRow {
     pub id: Uuid,
     pub owner: Option<String>,
     pub short_id: String,
+    pub members: u32,
     pub records: u64,
     pub size: String,
     pub last_change: String,
@@ -33,6 +36,7 @@ impl VaultRow {
             id: stats.id,
             owner: stats.owner_username.clone(),
             short_id: short_id(stats.id),
+            members: stats.member_count,
             records: stats.record_count,
             size: size(stats.size_bytes),
             last_change: when_opt(stats.last_change, "never"),
@@ -96,3 +100,127 @@ pub async fn delete(
     };
     redirect_with(&state, &flashes, &auth, "/admin/vaults", flash)
 }
+
+/// A role as the pages name it.
+pub(super) fn role_label(role: Role) -> &'static str {
+    match role {
+        Role::Viewer => "Viewer",
+        Role::Editor => "Editor",
+        Role::Manager => "Manager",
+    }
+}
+
+/// A member as the vault page shows them.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub(crate) struct MemberView {
+    pub user_id: Uuid,
+    pub username: String,
+    pub role: &'static str,
+    pub scope: String,
+    pub added: String,
+    pub admin_removed: bool,
+}
+
+impl MemberView {
+    fn new(member: &MemberDetail, credentials: usize) -> MemberView {
+        MemberView {
+            user_id: member.user_id,
+            username: member
+                .username
+                .clone()
+                .unwrap_or_else(|| "(deleted user)".to_string()),
+            role: role_label(member.role),
+            scope: match member.scope {
+                ScopeView::All => "All".to_string(),
+                ScopeView::None => "None".to_string(),
+                ScopeView::Selected { covered } => {
+                    format!("{covered} of {credentials} credentials")
+                }
+            },
+            added: when(member.added_at),
+            admin_removed: member.admin_removed,
+        }
+    }
+}
+
+#[derive(Template)]
+#[template(path = "vault.html")]
+pub(crate) struct VaultPage {
+    pub nav: Nav,
+    pub id: Uuid,
+    pub short_id: String,
+    pub owner: Option<String>,
+    pub created: String,
+    /// "Key rotation pending since" this time.
+    pub rotation_due: Option<String>,
+    pub log_entries: u64,
+    pub members: Vec<MemberView>,
+}
+
+impl VaultPage {
+    fn new(nav: Nav, vault: &VaultDetail) -> VaultPage {
+        VaultPage {
+            nav,
+            id: vault.id,
+            short_id: short_id(vault.id),
+            owner: vault.owner_username.clone(),
+            created: when(vault.created_at),
+            rotation_due: vault.rotation_due.map(when),
+            log_entries: vault.log_entries,
+            members: vault
+                .members
+                .iter()
+                .map(|m| MemberView::new(m, vault.credentials))
+                .collect(),
+        }
+    }
+}
+
+/// `GET /admin/vaults/{id}`: the vault's members and key-rotation state.
+pub async fn detail(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    Path(id): Path<String>,
+    auth: AdminAuth,
+) -> Response {
+    let (nav, _) = Nav::with_flash(&state, &flashes, &auth, "vaults");
+    let Ok(id) = Uuid::parse_str(&id) else {
+        return service_error_page(&AdminError::NoSuchVault);
+    };
+    match admin::vault_detail(&state, id).await {
+        Ok(vault) => render(StatusCode::OK, &VaultPage::new(nav, &vault)),
+        Err(err) => service_error_page(&err),
+    }
+}
+
+/// `POST /admin/vaults/{id}/members/{user}/remove`: cuts the member off at
+/// once and makes a key rotation due; then back to the vault's page.
+pub async fn remove_member(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    Path((id, user)): Path<(String, String)>,
+    AdminPost { auth, .. }: AdminPost<NoFields>,
+) -> Response {
+    let (Ok(vault), Ok(user_id)) = (Uuid::parse_str(&id), Uuid::parse_str(&user)) else {
+        let flash = Flash::error(error_text(&AdminError::NoSuchVault));
+        return redirect_with(&state, &flashes, &auth, "/admin/vaults", flash);
+    };
+    let name = admin::vault_detail(&state, vault)
+        .await
+        .ok()
+        .and_then(|v| v.members.into_iter().find(|m| m.user_id == user_id))
+        .and_then(|m| m.username);
+    let flash = match admin::remove_member(&state, vault, user_id).await {
+        Ok(()) => Flash::notice(format!(
+            "Removed {} from vault {}. A key rotation is now due.",
+            name.unwrap_or_default(),
+            short_id(vault)
+        )),
+        Err(err) => Flash::error(error_text(&err)),
+    };
+    let to = match admin::vault_detail(&state, vault).await {
+        Ok(_) => format!("/admin/vaults/{vault}"),
+        Err(_) => "/admin/vaults".to_string(),
+    };
+    redirect_with(&state, &flashes, &auth, &to, flash)
+}
diff --git a/crates/server/templates/user.html b/crates/server/templates/user.html
new file mode 100644
index 0000000000000000000000000000000000000000..086a03c4c79ec87f1076175bfe2693ed462d1da2
--- /dev/null
+++ b/crates/server/templates/user.html
@@ -0,0 +1,41 @@
+{% extends "admin.html" %}
+{% block title %}{{ username }}{% endblock %}
+{% block content %}
+<h1>{{ username }}{% if is_admin %} <span class="badge">admin</span>{% endif %}</h1>
+<p class="muted"><a href="/admin/users">All users</a></p>
+<section>
+<dl>
+<dt>Status</dt>
+<dd>{{ status }}</dd>
+<dt>Created</dt>
+<dd>{{ created }}</dd>
+</dl>
+</section>
+<section>
+<h2>Vaults</h2>
+{% if vaults.is_empty() %}
+<p class="muted">Not a member of any vault.</p>
+{% else %}
+<table>
+<thead><tr><th>Vault</th><th>Role</th></tr></thead>
+<tbody>
+{% for vault in vaults %}
+<tr>
+<td><a href="/admin/vaults/{{ vault.id }}"><code>{{ vault.short_id }}</code></a></td>
+<td>{{ vault.role }}</td>
+</tr>
+{% endfor %}
+</tbody>
+</table>
+{% endif %}
+</section>
+<section>
+<h2>Key fingerprint</h2>
+{% if let Some(fingerprint) = fingerprint %}
+<p><code>{{ fingerprint }}</code></p>
+<p class="muted">For reference. Compare fingerprints in Halo, not here.</p>
+{% else %}
+<p class="muted">No key pair yet</p>
+{% endif %}
+</section>
+{% endblock %}
diff --git a/crates/server/templates/user_delete.html b/crates/server/templates/user_delete.html
index 790c83b0cb36d3a8a7b045b1f94fa08def56b58a..67b5b8ebcf6521b0138b5b5356ac25b754b306aa 100644
--- a/crates/server/templates/user_delete.html
+++ b/crates/server/templates/user_delete.html
@@ -5,9 +5,9 @@
 <section>
 <form method="post" action="/admin/users/{{ id }}/delete">
 <input type="hidden" name="csrf" value="{{ nav.csrf }}">
-<p>{{ username }} is signed out everywhere and can no longer sign in. This can't be undone.</p>
-{% if owned_vaults > 0 %}
-<p>{{ username }} owns {{ owned_vaults }} {% if owned_vaults == 1 %}vault{% else %}vaults{% endif %}. What should happen to {% if owned_vaults == 1 %}it{% else %}them{% endif %}?</p>
+<p>{{ username }} is signed out everywhere and can no longer sign in. This can't be undone. In vaults shared with others, {{ username }} is removed as by an admin and a key rotation becomes due.</p>
+{% if solo_vaults > 0 %}
+<p>{{ username }} is the only member of {{ solo_vaults }} {% if solo_vaults == 1 %}vault{% else %}vaults{% endif %}. What should happen to {% if solo_vaults == 1 %}it{% else %}them{% endif %}?</p>
 <label class="inline"><input type="radio" name="vaults" value="delete" required> Delete their vaults</label><br>
 <label class="inline"><input type="radio" name="vaults" value="keep" required> Keep them (unreachable until ownership can be transferred)</label><br>
 {% endif %}
diff --git a/crates/server/templates/users.html b/crates/server/templates/users.html
index a9f90b2f98dc7d7bf1974ff42607d5a154b25a1e..4c17e0a4a284c6c7879841e5557a0accb98a89d5 100644
--- a/crates/server/templates/users.html
+++ b/crates/server/templates/users.html
@@ -9,7 +9,7 @@
 <tbody>
 {% for row in rows %}
 <tr id="user-{{ row.id }}">
-<td>{{ row.username }}{% if row.is_admin %} <span class="badge">admin</span>{% endif %}</td>
+<td><a href="/admin/users/{{ row.id }}">{{ row.username }}</a>{% if row.is_admin %} <span class="badge">admin</span>{% endif %}</td>
 <td>{{ row.status }}</td>
 <td>{{ row.devices }}</td>
 <td>{{ row.vaults }}</td>
diff --git a/crates/server/templates/vault.html b/crates/server/templates/vault.html
new file mode 100644
index 0000000000000000000000000000000000000000..eb17c6639d514d05f9328d91a2842bb9a20d3961
--- /dev/null
+++ b/crates/server/templates/vault.html
@@ -0,0 +1,50 @@
+{% extends "admin.html" %}
+{% block title %}Vault {{ short_id }}{% endblock %}
+{% block content %}
+<h1>Vault <code>{{ short_id }}</code></h1>
+<p class="muted"><a href="/admin/vaults">All vaults</a></p>
+<section>
+<dl>
+<dt>Owner</dt>
+<dd>{% if let Some(owner) = owner %}{{ owner }}{% else %}<span class="muted">deleted user</span>{% endif %}</dd>
+<dt>Created</dt>
+<dd>{{ created }}</dd>
+<dt>Membership log</dt>
+<dd>{{ log_entries }} {% if log_entries == 1 %}entry{% else %}entries{% endif %}</dd>
+{% if let Some(since) = rotation_due %}
+<dt>Key rotation</dt>
+<dd>Key rotation pending since {{ since }}</dd>
+{% endif %}
+</dl>
+</section>
+<section>
+<h2>Members</h2>
+{% if members.is_empty() %}
+<p class="muted">No members.</p>
+{% else %}
+<table>
+<thead><tr><th>Username</th><th>Role</th><th>Scope</th><th>Added</th><th>Remove</th></tr></thead>
+<tbody>
+{% for member in members %}
+<tr id="member-{{ member.user_id }}">
+<td>{{ member.username }}</td>
+<td>{{ member.role }}</td>
+<td>{{ member.scope }}</td>
+<td>{{ member.added }}</td>
+<td class="actions">
+{% if member.admin_removed %}
+<span class="muted">Removed by an admin, rotation pending</span>
+{% else %}
+<form method="post" action="/admin/vaults/{{ id }}/members/{{ member.user_id }}/remove" data-confirm="Remove {{ member.username }} from vault {{ short_id }}? They lose access at once and the vault's keys must be rotated.">
+<input type="hidden" name="csrf" value="{{ nav.csrf }}">
+<button class="small danger" type="submit">Remove</button>
+</form>
+{% endif %}
+</td>
+</tr>
+{% endfor %}
+</tbody>
+</table>
+{% endif %}
+</section>
+{% endblock %}
diff --git a/crates/server/templates/vaults.html b/crates/server/templates/vaults.html
index 33cd86dd8b1ef453bb47ba92379f91301d47c202..dae104bdc60a05a5e3f1713b60829d8f53067deb 100644
--- a/crates/server/templates/vaults.html
+++ b/crates/server/templates/vaults.html
@@ -8,12 +8,13 @@
 <p class="muted">No vaults yet.</p>
 {% else %}
 <table>
-<thead><tr><th>Owner</th><th>Id</th><th>Records</th><th>Size</th><th>Last change</th><th>Delete</th></tr></thead>
+<thead><tr><th>Owner</th><th>Id</th><th>Members</th><th>Records</th><th>Size</th><th>Last change</th><th>Delete</th></tr></thead>
 <tbody>
 {% for row in rows %}
 <tr id="vault-{{ row.id }}">
 <td>{% if let Some(owner) = row.owner %}{{ owner }}{% else %}<span class="muted">deleted user</span>{% endif %}</td>
-<td><code>{{ row.short_id }}</code></td>
+<td><a href="/admin/vaults/{{ row.id }}"><code>{{ row.short_id }}</code></a></td>
+<td>{{ row.members }}</td>
 <td>{{ row.records }}</td>
 <td>{{ row.size }}</td>
 <td>{{ row.last_change }}</td>
diff --git a/crates/server/tests/api_rotation.rs b/crates/server/tests/api_rotation.rs
index 539e725e331ef651173c22162519cbf5587c1217..eca1a18ff30236866057b735751b4d701475333e 100644
--- a/crates/server/tests/api_rotation.rs
+++ b/crates/server/tests/api_rotation.rs
@@ -1008,6 +1008,57 @@ async fn every_admin_removed_member_must_be_removed_by_the_entries() {
     assert!(members.members.iter().all(|m| m.user_id != bea));
 }
 
+/// Deletes bea through the admin service: no grant row remains, but the log
+/// still lists her.
+async fn delete_bea(w: &World) {
+    admin::delete_user(&w.server.state, w.bea.id(), admin::VaultDisposition::Keep)
+        .await
+        .unwrap();
+}
+
+#[tokio::test]
+async fn a_deleted_user_is_departed_and_the_commit_must_remove_them() {
+    let w = world().await;
+    let (vault, bea) = (w.vault, w.bea.id());
+    delete_bea(&w).await;
+    let members = w.ada.members(vault).await;
+    assert!(members.rotation_due);
+    let departed = members.members.iter().find(|m| m.user_id == bea).unwrap();
+    assert!(departed.admin_removed);
+    assert_eq!(departed.username, "");
+    assert_eq!(departed.added_at, 0);
+    assert_eq!(departed.role, halo_server_api::Role::Editor);
+
+    let rotation = w.start().await;
+    w.stage_all(rotation).await;
+    let log_len = w.ada.log(vault).await.len();
+    let records = w.live().await;
+    let (entries, state) = w.build(&w.ada, Vec::new()).await;
+    let resp = w.commit(rotation, entries, w.grants(&state)).await;
+    error_of(resp, 400, ErrorCode::LogInvalid).await;
+    w.assert_unchanged(rotation, log_len, &records).await;
+
+    let (entries, state) = w.build(&w.ada, vec![EntryBody::Remove { user: bea }]).await;
+    w.commit_ok(rotation, entries, &state).await;
+    let members = w.ada.members(vault).await;
+    assert!(!members.rotation_due);
+    assert!(members.members.iter().all(|m| m.user_id != bea));
+}
+
+#[tokio::test]
+async fn a_manager_can_post_the_remove_of_a_deleted_user() {
+    let w = world().await;
+    let (vault, bea) = (w.vault, w.bea.id());
+    delete_bea(&w).await;
+    w.ada
+        .append_ok(vault, EntryBody::Remove { user: bea }, None)
+        .await;
+    let members = w.ada.members(vault).await;
+    assert!(members.members.iter().all(|m| m.user_id != bea));
+    // The rotation is still owed.
+    assert!(members.rotation_due);
+}
+
 #[tokio::test]
 async fn grants_must_be_one_per_remaining_member_with_matching_keys() {
     let w = world().await;
diff --git a/crates/server/tests/snapshots/user.html b/crates/server/tests/snapshots/user.html
new file mode 100644
index 0000000000000000000000000000000000000000..16e72536eb5152e4fffc10da228402675f951846
--- /dev/null
+++ b/crates/server/tests/snapshots/user.html
@@ -0,0 +1,71 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>bob · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users" class="active">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/settings">Server settings</a>
+</nav>
+<span class="muted">root</span>
+<form method="post" action="/admin/signout">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="secondary small" type="submit">Sign out</button>
+</form>
+</header>
+<main>
+
+
+
+<h1>bob</h1>
+<p class="muted"><a href="/admin/users">All users</a></p>
+<section>
+<dl>
+<dt>Status</dt>
+<dd>Active</dd>
+<dt>Created</dt>
+<dd>2023-11-14 22:13 UTC</dd>
+</dl>
+</section>
+<section>
+<h2>Vaults</h2>
+
+<table>
+<thead><tr><th>Vault</th><th>Role</th></tr></thead>
+<tbody>
+
+<tr>
+<td><a href="/admin/vaults/00000006-0000-4000-8000-000000000006"><code>00000006</code></a></td>
+<td>Manager</td>
+</tr>
+
+<tr>
+<td><a href="/admin/vaults/00000007-0000-4000-8000-000000000007"><code>00000007</code></a></td>
+<td>Viewer</td>
+</tr>
+
+</tbody>
+</table>
+
+</section>
+<section>
+<h2>Key fingerprint</h2>
+
+<p><code>12345 67890 01234 56789 00042 99999</code></p>
+<p class="muted">For reference. Compare fingerprints in Halo, not here.</p>
+
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/user_delete.html b/crates/server/tests/snapshots/user_delete.html
index 9e4e52de566646b2032eae6e61f5f2daa7cb45ef..bd1eaaa03a47a8f1a420bb9f814e817d2f665100 100644
--- a/crates/server/tests/snapshots/user_delete.html
+++ b/crates/server/tests/snapshots/user_delete.html
@@ -31,9 +31,9 @@
 <section>
 <form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/delete">
 <input type="hidden" name="csrf" value="csrf-token-for-snapshots">
-<p>bob is signed out everywhere and can no longer sign in. This can't be undone.</p>
+<p>bob is signed out everywhere and can no longer sign in. This can't be undone. In vaults shared with others, bob is removed as by an admin and a key rotation becomes due.</p>
 
-<p>bob owns 1 vault. What should happen to it?</p>
+<p>bob is the only member of 1 vault. What should happen to it?</p>
 <label class="inline"><input type="radio" name="vaults" value="delete" required> Delete their vaults</label><br>
 <label class="inline"><input type="radio" name="vaults" value="keep" required> Keep them (unreachable until ownership can be transferred)</label><br>
 
diff --git a/crates/server/tests/snapshots/user_delete_no_vaults.html b/crates/server/tests/snapshots/user_delete_no_vaults.html
index 32b370e70c3fd5ec3ebbde1eea03106a76d35f21..c6b4330ed23ee539f0dfa5f2b70c07d0dbbd60d4 100644
--- a/crates/server/tests/snapshots/user_delete_no_vaults.html
+++ b/crates/server/tests/snapshots/user_delete_no_vaults.html
@@ -31,7 +31,7 @@
 <section>
 <form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/delete">
 <input type="hidden" name="csrf" value="csrf-token-for-snapshots">
-<p>ada is signed out everywhere and can no longer sign in. This can't be undone.</p>
+<p>ada is signed out everywhere and can no longer sign in. This can't be undone. In vaults shared with others, ada is removed as by an admin and a key rotation becomes due.</p>
 
 <button class="danger" type="submit">Delete ada</button>
 <a href="/admin/users">Cancel</a>
diff --git a/crates/server/tests/snapshots/user_no_keys.html b/crates/server/tests/snapshots/user_no_keys.html
new file mode 100644
index 0000000000000000000000000000000000000000..6ce36dd345f8d30687245f3b4df87e9d9f48f883
--- /dev/null
+++ b/crates/server/tests/snapshots/user_no_keys.html
@@ -0,0 +1,55 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>bob · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users" class="active">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/settings">Server settings</a>
+</nav>
+<span class="muted">root</span>
+<form method="post" action="/admin/signout">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="secondary small" type="submit">Sign out</button>
+</form>
+</header>
+<main>
+
+
+
+<h1>bob</h1>
+<p class="muted"><a href="/admin/users">All users</a></p>
+<section>
+<dl>
+<dt>Status</dt>
+<dd>Active</dd>
+<dt>Created</dt>
+<dd>2023-11-14 22:13 UTC</dd>
+</dl>
+</section>
+<section>
+<h2>Vaults</h2>
+
+<p class="muted">Not a member of any vault.</p>
+
+</section>
+<section>
+<h2>Key fingerprint</h2>
+
+<p class="muted">No key pair yet</p>
+
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/users.html b/crates/server/tests/snapshots/users.html
index 5d302cc9b3b7cb619b842e354f375f260446d295..dcedb43c9cb3dc7dd36e6506d87c38db44644a4b 100644
--- a/crates/server/tests/snapshots/users.html
+++ b/crates/server/tests/snapshots/users.html
@@ -35,7 +35,7 @@
 <tbody>
 
 <tr id="user-00000001-0000-4000-8000-000000000001">
-<td>ada</td>
+<td><a href="/admin/users/00000001-0000-4000-8000-000000000001">ada</a></td>
 <td>Invite pending</td>
 <td>0</td>
 <td>0</td>
@@ -56,7 +56,7 @@
 </tr>
 
 <tr id="user-00000002-0000-4000-8000-000000000002">
-<td>bob&#34;&#60;script&#62;&#39;</td>
+<td><a href="/admin/users/00000002-0000-4000-8000-000000000002">bob&#34;&#60;script&#62;&#39;</a></td>
 <td>Disabled</td>
 <td>2</td>
 <td>1</td>
@@ -77,7 +77,7 @@
 </tr>
 
 <tr id="user-00000003-0000-4000-8000-000000000003">
-<td>root <span class="badge">admin</span></td>
+<td><a href="/admin/users/00000003-0000-4000-8000-000000000003">root</a> <span class="badge">admin</span></td>
 <td>Active</td>
 <td>1</td>
 <td>3</td>
diff --git a/crates/server/tests/snapshots/users_error.html b/crates/server/tests/snapshots/users_error.html
index bbf22d48fe6b3617b16ec90eeaa320ffd82f82d3..21a36f4d19520256995ed28cad2e61ee09d4e4f1 100644
--- a/crates/server/tests/snapshots/users_error.html
+++ b/crates/server/tests/snapshots/users_error.html
@@ -35,7 +35,7 @@
 <tbody>
 
 <tr id="user-00000001-0000-4000-8000-000000000001">
-<td>ada</td>
+<td><a href="/admin/users/00000001-0000-4000-8000-000000000001">ada</a></td>
 <td>Invite pending</td>
 <td>0</td>
 <td>0</td>
@@ -56,7 +56,7 @@
 </tr>
 
 <tr id="user-00000002-0000-4000-8000-000000000002">
-<td>bob&#34;&#60;script&#62;&#39;</td>
+<td><a href="/admin/users/00000002-0000-4000-8000-000000000002">bob&#34;&#60;script&#62;&#39;</a></td>
 <td>Disabled</td>
 <td>2</td>
 <td>1</td>
@@ -77,7 +77,7 @@
 </tr>
 
 <tr id="user-00000003-0000-4000-8000-000000000003">
-<td>root <span class="badge">admin</span></td>
+<td><a href="/admin/users/00000003-0000-4000-8000-000000000003">root</a> <span class="badge">admin</span></td>
 <td>Active</td>
 <td>1</td>
 <td>3</td>
diff --git a/crates/server/tests/snapshots/users_invite_link.html b/crates/server/tests/snapshots/users_invite_link.html
index 2411dfa065d9482ecc347b68b9ed531aeda7a1e7..04b013caf1d472d17ae6c32977783c6b2cad318c 100644
--- a/crates/server/tests/snapshots/users_invite_link.html
+++ b/crates/server/tests/snapshots/users_invite_link.html
@@ -43,7 +43,7 @@
 <tbody>
 
 <tr id="user-00000001-0000-4000-8000-000000000001">
-<td>ada</td>
+<td><a href="/admin/users/00000001-0000-4000-8000-000000000001">ada</a></td>
 <td>Invite pending</td>
 <td>0</td>
 <td>0</td>
@@ -64,7 +64,7 @@
 </tr>
 
 <tr id="user-00000002-0000-4000-8000-000000000002">
-<td>bob&#34;&#60;script&#62;&#39;</td>
+<td><a href="/admin/users/00000002-0000-4000-8000-000000000002">bob&#34;&#60;script&#62;&#39;</a></td>
 <td>Disabled</td>
 <td>2</td>
 <td>1</td>
@@ -85,7 +85,7 @@
 </tr>
 
 <tr id="user-00000003-0000-4000-8000-000000000003">
-<td>root <span class="badge">admin</span></td>
+<td><a href="/admin/users/00000003-0000-4000-8000-000000000003">root</a> <span class="badge">admin</span></td>
 <td>Active</td>
 <td>1</td>
 <td>3</td>
diff --git a/crates/server/tests/snapshots/vault.html b/crates/server/tests/snapshots/vault.html
new file mode 100644
index 0000000000000000000000000000000000000000..9b8b31c4571debe5853e554cc5e40fe13cc039b3
--- /dev/null
+++ b/crates/server/tests/snapshots/vault.html
@@ -0,0 +1,102 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Vault 00000006 · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults" class="active">Vaults</a>
+<a href="/admin/settings">Server settings</a>
+</nav>
+<span class="muted">root</span>
+<form method="post" action="/admin/signout">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="secondary small" type="submit">Sign out</button>
+</form>
+</header>
+<main>
+
+
+
+<h1>Vault <code>00000006</code></h1>
+<p class="muted"><a href="/admin/vaults">All vaults</a></p>
+<section>
+<dl>
+<dt>Owner</dt>
+<dd>ada</dd>
+<dt>Created</dt>
+<dd>2023-11-14 22:13 UTC</dd>
+<dt>Membership log</dt>
+<dd>4 entries</dd>
+
+</dl>
+</section>
+<section>
+<h2>Members</h2>
+
+<table>
+<thead><tr><th>Username</th><th>Role</th><th>Scope</th><th>Added</th><th>Remove</th></tr></thead>
+<tbody>
+
+<tr id="member-00000001-0000-4000-8000-000000000001">
+<td>ada</td>
+<td>Manager</td>
+<td>All</td>
+<td>2023-11-14 22:13 UTC</td>
+<td class="actions">
+
+<form method="post" action="/admin/vaults/00000006-0000-4000-8000-000000000006/members/00000001-0000-4000-8000-000000000001/remove" data-confirm="Remove ada from vault 00000006? They lose access at once and the vault's keys must be rotated.">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="small danger" type="submit">Remove</button>
+</form>
+
+</td>
+</tr>
+
+<tr id="member-00000002-0000-4000-8000-000000000002">
+<td>bob</td>
+<td>Editor</td>
+<td>3 of 12 credentials</td>
+<td>2023-11-14 22:13 UTC</td>
+<td class="actions">
+
+<form method="post" action="/admin/vaults/00000006-0000-4000-8000-000000000006/members/00000002-0000-4000-8000-000000000002/remove" data-confirm="Remove bob from vault 00000006? They lose access at once and the vault's keys must be rotated.">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="small danger" type="submit">Remove</button>
+</form>
+
+</td>
+</tr>
+
+<tr id="member-00000003-0000-4000-8000-000000000003">
+<td>cy</td>
+<td>Viewer</td>
+<td>None</td>
+<td>2023-11-14 22:13 UTC</td>
+<td class="actions">
+
+<form method="post" action="/admin/vaults/00000006-0000-4000-8000-000000000006/members/00000003-0000-4000-8000-000000000003/remove" data-confirm="Remove cy from vault 00000006? They lose access at once and the vault's keys must be rotated.">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="small danger" type="submit">Remove</button>
+</form>
+
+</td>
+</tr>
+
+</tbody>
+</table>
+
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/vault_rotation_pending.html b/crates/server/tests/snapshots/vault_rotation_pending.html
new file mode 100644
index 0000000000000000000000000000000000000000..cc466acf242f898b631a8d413b6f8d0228d35d5d
--- /dev/null
+++ b/crates/server/tests/snapshots/vault_rotation_pending.html
@@ -0,0 +1,99 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Vault 00000006 · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults" class="active">Vaults</a>
+<a href="/admin/settings">Server settings</a>
+</nav>
+<span class="muted">root</span>
+<form method="post" action="/admin/signout">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="secondary small" type="submit">Sign out</button>
+</form>
+</header>
+<main>
+
+
+
+<h1>Vault <code>00000006</code></h1>
+<p class="muted"><a href="/admin/vaults">All vaults</a></p>
+<section>
+<dl>
+<dt>Owner</dt>
+<dd>ada</dd>
+<dt>Created</dt>
+<dd>2023-11-14 22:13 UTC</dd>
+<dt>Membership log</dt>
+<dd>4 entries</dd>
+
+<dt>Key rotation</dt>
+<dd>Key rotation pending since 2023-11-16 08:00 UTC</dd>
+
+</dl>
+</section>
+<section>
+<h2>Members</h2>
+
+<table>
+<thead><tr><th>Username</th><th>Role</th><th>Scope</th><th>Added</th><th>Remove</th></tr></thead>
+<tbody>
+
+<tr id="member-00000001-0000-4000-8000-000000000001">
+<td>ada</td>
+<td>Manager</td>
+<td>All</td>
+<td>2023-11-14 22:13 UTC</td>
+<td class="actions">
+
+<form method="post" action="/admin/vaults/00000006-0000-4000-8000-000000000006/members/00000001-0000-4000-8000-000000000001/remove" data-confirm="Remove ada from vault 00000006? They lose access at once and the vault's keys must be rotated.">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="small danger" type="submit">Remove</button>
+</form>
+
+</td>
+</tr>
+
+<tr id="member-00000002-0000-4000-8000-000000000002">
+<td>bob&#60;b&#62;</td>
+<td>Editor</td>
+<td>All</td>
+<td>2023-11-14 22:13 UTC</td>
+<td class="actions">
+
+<span class="muted">Removed by an admin, rotation pending</span>
+
+</td>
+</tr>
+
+<tr id="member-00000003-0000-4000-8000-000000000003">
+<td>(deleted user)</td>
+<td>Viewer</td>
+<td>None</td>
+<td>2023-11-14 22:13 UTC</td>
+<td class="actions">
+
+<span class="muted">Removed by an admin, rotation pending</span>
+
+</td>
+</tr>
+
+</tbody>
+</table>
+
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/vaults.html b/crates/server/tests/snapshots/vaults.html
index ef2e14018c6b29d56eb2fc4e9e7c9ae7058c725d..79cc70f2e47356fd9348523a9219055972460764 100644
--- a/crates/server/tests/snapshots/vaults.html
+++ b/crates/server/tests/snapshots/vaults.html
@@ -32,12 +32,13 @@
 <section>
 
 <table>
-<thead><tr><th>Owner</th><th>Id</th><th>Records</th><th>Size</th><th>Last change</th><th>Delete</th></tr></thead>
+<thead><tr><th>Owner</th><th>Id</th><th>Members</th><th>Records</th><th>Size</th><th>Last change</th><th>Delete</th></tr></thead>
 <tbody>
 
 <tr id="vault-00000006-0000-4000-8000-000000000006">
 <td>ada</td>
-<td><code>00000006</code></td>
+<td><a href="/admin/vaults/00000006-0000-4000-8000-000000000006"><code>00000006</code></a></td>
+<td>3</td>
 <td>42</td>
 <td>18.3 KiB</td>
 <td>2023-11-15 09:30 UTC</td>
@@ -52,7 +53,8 @@
 
 <tr id="vault-00000007-0000-4000-8000-000000000007">
 <td><span class="muted">deleted user</span></td>
-<td><code>00000007</code></td>
+<td><a href="/admin/vaults/00000007-0000-4000-8000-000000000007"><code>00000007</code></a></td>
+<td>0</td>
 <td>0</td>
 <td>0 B</td>
 <td>never</td>
diff --git a/crates/server/tests/web_pages.rs b/crates/server/tests/web_pages.rs
index 94673f7eb831ac9a84f0bcee7915afbb4fa386a4..19a6153ac8c924c2282f087d822a7f76b7d3ea00 100644
--- a/crates/server/tests/web_pages.rs
+++ b/crates/server/tests/web_pages.rs
@@ -81,7 +81,9 @@ async fn vaults_are_deleted_only_by_typing_the_short_id() {
     let page = browser.get("/admin/vaults").await;
     page.assert_status(200)
         .assert_contains("<td>ada</td>")
-        .assert_contains(&format!("<td><code>{short}</code></td>"))
+        .assert_contains(&format!(
+            "<td><a href=\"/admin/vaults/{id}\"><code>{short}</code></a></td>\n<td>1</td>"
+        ))
         .assert_contains("<td>never</td>");
     let delete = format!("/admin/vaults/{id}/delete");
     browser
diff --git a/crates/server/tests/web_shared.rs b/crates/server/tests/web_shared.rs
new file mode 100644
index 0000000000000000000000000000000000000000..4640c5227bee143afaf7284e275c0475c5c59b7b
--- /dev/null
+++ b/crates/server/tests/web_shared.rs
@@ -0,0 +1,380 @@
+//! Web admin for shared vaults: the Members column, the vault page, Remove,
+//! the user page and the deletion rules, end to end.
+
+mod common;
+
+use common::browser::Browser;
+use common::shared::{assert_quiet, grant_keys, next_event, open_stream, Account};
+use halo_core_vault::fingerprint;
+use halo_server::admin::{self, VaultDisposition};
+use halo_server::testing::TestServer;
+use halo_server_api::StreamEvent;
+use halo_vault_log::{Role, Scope};
+use uuid::Uuid;
+
+const C1: Uuid = Uuid::from_u128(0xc1);
+const C2: Uuid = Uuid::from_u128(0xc2);
+const C3: Uuid = Uuid::from_u128(0xc3);
+
+async fn admin_browser(server: &TestServer) -> (Browser, String) {
+    let root = server.add_admin("root", "password-1").await;
+    let mut browser = Browser::new(server);
+    browser.sign_in(server, &root).await;
+    let csrf = browser.csrf("/admin/users").await;
+    (browser, csrf)
+}
+
+/// Ada adds `user` with the keys the scope needs.
+async fn add(ada: &Account, vault: Uuid, user: &Account, role: Role, scope: Scope) {
+    let grant = match &scope {
+        Scope::All => grant_keys(user.id(), true, &[]),
+        Scope::None => grant_keys(user.id(), false, &[]),
+        Scope::Selected(ids) => grant_keys(user.id(), false, ids),
+    };
+    let body = ada.add_body(vault, user, role, scope);
+    ada.append_ok(vault, body, Some(grant)).await;
+}
+
+/// Writes credential records straight into the store: `(id, deleted)`.
+async fn put_credentials(server: &TestServer, vault: Uuid, credentials: &[(Uuid, bool)]) {
+    let rows: Vec<(String, bool)> = credentials
+        .iter()
+        .map(|(id, deleted)| (id.to_string(), *deleted))
+        .collect();
+    server
+        .state
+        .db()
+        .run(move |conn| {
+            for (seq, (id, deleted)) in rows.iter().enumerate() {
+                conn.execute(
+                    "INSERT INTO records (vault_id, id, rtype, schema, seq, envelope, deleted, updated_at)
+                     VALUES (?1, ?2, 'credential', 1, ?3, x'00', ?4, 0)",
+                    rusqlite::params![vault, id, seq + 1, deleted],
+                )?;
+            }
+            Ok::<_, admin::AdminError>(())
+        })
+        .await
+        .unwrap();
+}
+
+#[tokio::test]
+async fn the_vault_page_lists_members_and_remove_cuts_one_off() {
+    let server = TestServer::start().await;
+    let (mut browser, csrf) = admin_browser(&server).await;
+    let ada = Account::new(&server, "ada").await;
+    let bob = Account::new(&server, "bob").await;
+    let cy = Account::new(&server, "cy").await;
+    let vault = Uuid::new_v4();
+    ada.create_vault(&server, vault).await;
+    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
+    add(
+        &ada,
+        vault,
+        &cy,
+        Role::Viewer,
+        Scope::Selected(vec![C1, C3]),
+    )
+    .await;
+    put_credentials(&server, vault, &[(C1, false), (C2, false), (C3, true)]).await;
+    let short = vault.simple().to_string()[..8].to_string();
+
+    let list = browser.get("/admin/vaults").await;
+    list.assert_status(200)
+        .assert_contains("<th>Members</th>")
+        .assert_contains(&format!("<a href=\"/admin/vaults/{vault}\">"))
+        .assert_contains("<td>3</td>");
+    let page = browser.get(&format!("/admin/vaults/{vault}")).await;
+    page.assert_status(200)
+        .assert_contains(&format!("<code>{short}</code>"))
+        .assert_contains("<td>ada</td>")
+        .assert_contains("<td>Manager</td>")
+        .assert_contains("<td>Editor</td>")
+        .assert_contains("<td>All</td>")
+        .assert_contains("<td>1 of 2 credentials</td>")
+        .assert_contains("3 entries")
+        .assert_contains("data-confirm=\"Remove bob from vault");
+    assert!(!page.body.contains("Key rotation pending"));
+    browser
+        .get(&format!("/admin/vaults/{}", Uuid::new_v4()))
+        .await
+        .assert_status(404);
+
+    let mut bob_stream = open_stream(&server, &bob.session).await;
+    let mut ada_stream = open_stream(&server, &ada.session).await;
+    let remove = format!("/admin/vaults/{vault}/members/{}/remove", bob.id());
+    // Without the CSRF token nothing happens.
+    browser.post(&remove, &[]).await.assert_status(403);
+    assert_eq!(bob.vaults().await.vaults.len(), 1);
+    assert_quiet(&mut bob_stream).await;
+
+    let page = browser.submit(&remove, &[("csrf", &csrf)]).await;
+    page.assert_status(200)
+        .assert_contains("Removed bob from vault")
+        .assert_contains("Key rotation pending since")
+        .assert_contains("Removed by an admin, rotation pending");
+    assert!(bob.vaults().await.vaults.is_empty());
+    assert_eq!(
+        next_event(&mut bob_stream).await,
+        Some(StreamEvent::VaultGone { vault_gone: vault })
+    );
+    assert_eq!(
+        next_event(&mut ada_stream).await,
+        Some(StreamEvent::MembersChanged {
+            members_changed: vault
+        })
+    );
+    let detail = admin::vault_detail(&server.state, vault).await.unwrap();
+    assert!(detail.rotation_due.is_some());
+    let list = browser.get("/admin/vaults").await;
+    list.assert_contains("<td>2</td>");
+
+    // Already removed: refused.
+    browser
+        .submit(&remove, &[("csrf", &csrf)])
+        .await
+        .assert_contains("That user is not a member of this vault.");
+}
+
+#[tokio::test]
+async fn the_last_manager_cannot_be_removed_while_others_remain() {
+    let server = TestServer::start().await;
+    let (mut browser, csrf) = admin_browser(&server).await;
+    let ada = Account::new(&server, "ada").await;
+    let bob = Account::new(&server, "bob").await;
+    let vault = Uuid::new_v4();
+    ada.create_vault(&server, vault).await;
+    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
+
+    let remove = format!("/admin/vaults/{vault}/members/{}/remove", ada.id());
+    browser
+        .submit(&remove, &[("csrf", &csrf)])
+        .await
+        .assert_status(200)
+        .assert_contains("Make another member a Manager in Halo first, or delete the vault.");
+    let detail = admin::vault_detail(&server.state, vault).await.unwrap();
+    assert!(detail.rotation_due.is_none());
+    assert!(detail.members.iter().all(|m| !m.admin_removed));
+
+    // With a second Manager, the first can go.
+    let cy = Account::new(&server, "cy").await;
+    add(&ada, vault, &cy, Role::Manager, Scope::All).await;
+    browser
+        .submit(&remove, &[("csrf", &csrf)])
+        .await
+        .assert_contains("Removed ada from vault");
+    // The sole remaining Manager (cy) is again protected.
+    let remove_cy = format!("/admin/vaults/{vault}/members/{}/remove", cy.id());
+    browser
+        .submit(&remove_cy, &[("csrf", &csrf)])
+        .await
+        .assert_contains("Make another member a Manager in Halo first");
+}
+
+#[tokio::test]
+async fn the_user_page_shows_vaults_roles_and_the_fingerprint() {
+    let server = TestServer::start().await;
+    let (mut browser, _) = admin_browser(&server).await;
+    let ada = Account::new(&server, "ada").await;
+    let plain = server.add_user("plain", "password-9").await;
+    let vault = Uuid::new_v4();
+    ada.create_vault(&server, vault).await;
+    let short = vault.simple().to_string()[..8].to_string();
+
+    let page = browser.get(&format!("/admin/users/{}", ada.id())).await;
+    page.assert_status(200)
+        .assert_contains(&format!("<code>{short}</code>"))
+        .assert_contains("<td>Manager</td>")
+        .assert_contains(&fingerprint(&ada.keys.public()).display())
+        .assert_contains("For reference. Compare fingerprints in Halo, not here.");
+    let page = browser.get(&format!("/admin/users/{}", plain.id)).await;
+    page.assert_status(200)
+        .assert_contains("No key pair yet")
+        .assert_contains("Not a member of any vault.");
+    assert!(!page.body.contains("Compare fingerprints"));
+    browser
+        .get("/admin/users/not-a-uuid")
+        .await
+        .assert_status(404);
+}
+
+#[tokio::test]
+async fn deleting_a_user_follows_the_shared_vault_rules() {
+    let server = TestServer::start().await;
+    let (mut browser, csrf) = admin_browser(&server).await;
+    let ada = Account::new(&server, "ada").await;
+    let bob = Account::new(&server, "bob").await;
+    let delete = |id: Uuid| format!("/admin/users/{id}/delete");
+
+    // Ada is the last Manager of a vault bob is in: refused, nothing changes.
+    let shared = Uuid::new_v4();
+    ada.create_vault(&server, shared).await;
+    add(&ada, shared, &bob, Role::Editor, Scope::All).await;
+    let alone = Uuid::new_v4();
+    ada.create_vault(&server, alone).await;
+    browser
+        .submit(&delete(ada.id()), &[("csrf", &csrf), ("vaults", "delete")])
+        .await
+        .assert_status(200)
+        .assert_contains("Make another member a Manager in Halo first, or delete the vault.");
+    let users = admin::list_users(&server.state).await.unwrap();
+    assert!(users.iter().any(|u| u.user.id == ada.id()));
+    assert_eq!(
+        admin::vault_detail(&server.state, alone)
+            .await
+            .unwrap()
+            .members
+            .len(),
+        1
+    );
+
+    // Bob is not: removed from the shared vault, which now awaits a rotation;
+    // they hold nothing alone, so they aren't asked about vaults.
+    let page = browser.get(&delete(bob.id())).await;
+    assert!(!page.body.contains("value=\"keep\""));
+    let mut ada_stream = open_stream(&server, &ada.session).await;
+    browser
+        .submit(&delete(bob.id()), &[("csrf", &csrf)])
+        .await
+        .assert_contains("Deleted bob.");
+    assert_eq!(
+        next_event(&mut ada_stream).await,
+        Some(StreamEvent::MembersChanged {
+            members_changed: shared
+        })
+    );
+    let detail = admin::vault_detail(&server.state, shared).await.unwrap();
+    assert!(detail.rotation_due.is_some());
+    // The deleted user stays listed as departed until the rotation removes them.
+    let (departed, live): (Vec<_>, Vec<_>) = detail.members.iter().partition(|m| m.admin_removed);
+    assert_eq!((live.len(), departed.len()), (1, 1));
+    assert_eq!(departed[0].username, None);
+
+    // Ada now holds both vaults alone and is asked about them.
+    browser
+        .get(&delete(ada.id()))
+        .await
+        .assert_contains("ada is the only member of 2 vaults.");
+    browser
+        .submit(&delete(ada.id()), &[("csrf", &csrf)])
+        .await
+        .assert_contains("Choose what happens to their vaults.");
+    browser
+        .submit(&delete(ada.id()), &[("csrf", &csrf), ("vaults", "delete")])
+        .await
+        .assert_contains("Deleted ada.");
+    assert!(admin::list_vaults(&server.state).await.unwrap().is_empty());
+}
+
+#[tokio::test]
+async fn a_co_managed_vault_survives_its_manager_and_solo_vaults_follow_the_choice() {
+    let server = TestServer::start().await;
+    let ada = Account::new(&server, "ada").await;
+    let bob = Account::new(&server, "bob").await;
+    let shared = Uuid::new_v4();
+    ada.create_vault(&server, shared).await;
+    add(&ada, shared, &bob, Role::Manager, Scope::All).await;
+    let solo = Uuid::new_v4();
+    ada.create_vault(&server, solo).await;
+    let kept = Uuid::new_v4();
+    // A second solo vault, to keep.
+    ada.create_vault(&server, kept).await;
+
+    admin::delete_user(&server.state, ada.id(), VaultDisposition::Keep)
+        .await
+        .unwrap();
+    let live: Vec<Uuid> = admin::list_vaults(&server.state)
+        .await
+        .unwrap()
+        .into_iter()
+        .map(|v| v.id)
+        .collect();
+    // Shared stays for bob; both solo vaults are kept (unreachable).
+    assert!(live.contains(&shared) && live.contains(&solo) && live.contains(&kept));
+    let detail = admin::vault_detail(&server.state, shared).await.unwrap();
+    assert_eq!(detail.members.len(), 2);
+    assert_eq!(detail.members[0].username.as_deref(), Some("bob"));
+    assert!(!detail.members[0].admin_removed && detail.members[1].admin_removed);
+    assert!(detail.rotation_due.is_some());
+    assert!(admin::vault_detail(&server.state, solo)
+        .await
+        .unwrap()
+        .rotation_due
+        .is_none());
+
+    // The service enforces the rule itself, not just the page.
+    let cy = Account::new(&server, "cy").await;
+    add(&bob, shared, &cy, Role::Viewer, Scope::None).await;
+    let err = admin::delete_user(&server.state, bob.id(), VaultDisposition::Delete)
+        .await
+        .unwrap_err();
+    assert!(matches!(err, admin::AdminError::LastManager));
+}
+
+#[tokio::test]
+async fn a_vaults_only_member_cannot_be_removed_but_the_user_can_be_deleted() {
+    let server = TestServer::start().await;
+    let (mut browser, csrf) = admin_browser(&server).await;
+    let ada = Account::new(&server, "ada").await;
+    let bob = Account::new(&server, "bob").await;
+    let vault = Uuid::new_v4();
+    ada.create_vault(&server, vault).await;
+
+    let remove = format!("/admin/vaults/{vault}/members/{}/remove", ada.id());
+    browser
+        .submit(&remove, &[("csrf", &csrf)])
+        .await
+        .assert_status(200)
+        .assert_contains("This is the vault&#39;s only member. Delete the vault instead.");
+    let err = admin::remove_member(&server.state, vault, ada.id())
+        .await
+        .unwrap_err();
+    assert!(matches!(err, admin::AdminError::OnlyMember), "{err:?}");
+    let detail = admin::vault_detail(&server.state, vault).await.unwrap();
+    assert!(detail.rotation_due.is_none());
+    assert!(detail.members.iter().all(|m| !m.admin_removed));
+
+    // Still so when everyone else was removed earlier: ada is the only live
+    // member, whoever is waiting on the rotation.
+    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
+    admin::remove_member(&server.state, vault, bob.id())
+        .await
+        .unwrap();
+    let err = admin::remove_member(&server.state, vault, ada.id())
+        .await
+        .unwrap_err();
+    assert!(matches!(err, admin::AdminError::OnlyMember), "{err:?}");
+
+    // Deleting ada never goes through that rule: her solo vault follows the
+    // keep-or-delete choice.
+    admin::delete_user(&server.state, ada.id(), VaultDisposition::Keep)
+        .await
+        .unwrap();
+    assert_eq!(admin::list_vaults(&server.state).await.unwrap().len(), 1);
+}
+
+#[tokio::test]
+async fn the_vault_page_shows_a_deleted_member_as_departed() {
+    let server = TestServer::start().await;
+    let (mut browser, _) = admin_browser(&server).await;
+    let ada = Account::new(&server, "ada").await;
+    let bob = Account::new(&server, "bob").await;
+    let vault = Uuid::new_v4();
+    ada.create_vault(&server, vault).await;
+    add(&ada, vault, &bob, Role::Editor, Scope::All).await;
+    admin::delete_user(&server.state, bob.id(), VaultDisposition::Keep)
+        .await
+        .unwrap();
+
+    let page = browser.get(&format!("/admin/vaults/{vault}")).await;
+    page.assert_status(200)
+        .assert_contains("<td>(deleted user)</td>")
+        .assert_contains("Removed by an admin, rotation pending")
+        .assert_contains("Key rotation pending since");
+    assert!(!page.body.contains("data-confirm=\"Remove (deleted"));
+    // The Members column counts only live members.
+    browser
+        .get("/admin/vaults")
+        .await
+        .assert_contains("<td>1</td>");
+}
diff --git a/crates/server/tests/web_users.rs b/crates/server/tests/web_users.rs
index 10477d06f8910813b6be7518cc1d96996f78987d..b0074da6a41be896bff3e399cb37e43f0b4f4c15 100644
--- a/crates/server/tests/web_users.rs
+++ b/crates/server/tests/web_users.rs
@@ -430,7 +430,7 @@ async fn deleting_a_user_asks_about_their_vaults() {
         .await;
     page.assert_status(200)
         .assert_contains("<h1>Delete ada</h1>")
-        .assert_contains("ada owns 1 vault.")
+        .assert_contains("ada is the only member of 1 vault.")
         .assert_contains("value=\"delete\"")
         .assert_contains("value=\"keep\"");
     // No choice: asked again, nothing deleted.
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A crates/server-api/src/members.rs crates/server/Cargo.toml crates/server/src/admin.rs crates/server/src/api/members.rs crates/server/src/api/rotations.rs crates/server/src/store/mod.rs crates/server/src/store/records.rs crates/server/src/store/vaults.rs crates/server/src/web/mod.rs crates/server/src/web/snapshots.rs crates/server/src/web/users.rs crates/server/src/web/vaults.rs crates/server/templates/user.html crates/server/templates/user_delete.html crates/server/templates/users.html crates/server/templates/vault.html crates/server/templates/vaults.html crates/server/tests/api_rotation.rs crates/server/tests/snapshots/user.html crates/server/tests/snapshots/user_delete.html crates/server/tests/snapshots/user_delete_no_vaults.html crates/server/tests/snapshots/user_no_keys.html crates/server/tests/snapshots/users.html crates/server/tests/snapshots/users_error.html crates/server/tests/snapshots/users_invite_link.html crates/server/tests/snapshots/vault.html crates/server/tests/snapshots/vault_rotation_pending.html crates/server/tests/snapshots/vaults.html crates/server/tests/web_pages.rs crates/server/tests/web_shared.rs crates/server/tests/web_users.rs
git commit -m "$(cat <<'MSG'
feat(server): show vault members and remove them in the web admin

The vaults list gains a Members column and each vault a page with its
members (role, scope, added date), the pending key rotation and the log
entry count. Remove is a CSRF-protected POST with an admin.js
confirmation, an admin service refused for the last Manager while others
remain. The user page shows the user's vaults and key fingerprint.
Deleting a user follows the same rule; the delete-or-keep choice now
applies only to vaults they hold alone.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

### Task 7: feat(server): seed three users in test-halo-server

**Files:**
- Modify `Cargo.lock`
- Modify `crates/server-testserver/Cargo.toml`
- Modify `crates/server-testserver/src/bin/test-halo-server.rs`
- Modify `crates/server-testserver/src/lib.rs`
- Modify `crates/server-testserver/tests/sign_in.rs`

**Interfaces:**
- Consumes: `halo_core_vault::create_user_keys`, the server store.
- Produces (`halo_server_testserver`): users `ada`, `bea`, `cy` (`USERNAME` stays `ada`; new `BEA`, `CY`, `USERNAMES`), all with `PASSWORD` and the shared TOTP secret; `bea` and `cy` have key pairs wrapped by `PASSPHRASE` (`halo-test-passphrase`); the code port hands out a code no user has used yet.

**Tests:** All three sign in one after another with codes from the code port; `GET /users?q=b` finds only `bea` with her keys; `ada` (no key pair) isn't listed; `bea`'s wrapped key opens with the passphrase.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index a99b4b04dea7ddd7ab93b82865cf4aa30890f205..09d7a83dd2712000f51885fbe30e327b39b61f7a 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1852,10 +1852,12 @@ dependencies = [
 name = "halo-server-testserver"
 version = "0.1.0"
 dependencies = [
+ "halo-core-vault",
  "halo-server",
  "halo-server-api",
  "halo-server-auth",
  "halo-sync-http",
+ "reqwest",
  "tempfile",
  "tokio",
 ]
diff --git a/crates/server-testserver/Cargo.toml b/crates/server-testserver/Cargo.toml
index 329cfca63a77420328a041cf140786ae4c8c8848..52c1935d7a6714060f3b6aba653fc2d20c21abf2 100644
--- a/crates/server-testserver/Cargo.toml
+++ b/crates/server-testserver/Cargo.toml
@@ -8,6 +8,7 @@ description = "The test-halo-server binary for Halo's UI tests: a seeded Halo se
 
 [dependencies]
 halo-server.workspace = true
+halo-core-vault.workspace = true
 halo-server-auth.workspace = true
 tokio = { workspace = true, features = ["signal"] }
 tempfile.workspace = true
@@ -15,6 +16,7 @@ tempfile.workspace = true
 [dev-dependencies]
 halo-sync-http.workspace = true
 halo-server-api.workspace = true
+reqwest.workspace = true
 
 [[bin]]
 name = "test-halo-server"
diff --git a/crates/server-testserver/src/bin/test-halo-server.rs b/crates/server-testserver/src/bin/test-halo-server.rs
index 1c7fdd105cf3fd56f1578f3333e070f5c9a1f71f..4db8b54c181e060e0f30b008e777acf5bb75e443 100644
--- a/crates/server-testserver/src/bin/test-halo-server.rs
+++ b/crates/server-testserver/src/bin/test-halo-server.rs
@@ -1,9 +1,11 @@
 //! TEST-ONLY Halo server for the app's UI tests:
 //! `test-halo-server [--port N]` (default 8787, or `HALO_TEST_SERVER_PORT`).
 //! Listens on 127.0.0.1 only, in a temporary folder deleted on exit.
-//! Sign in with user `ada`, password `halo-test-password`, and a code from
-//! the code port (N + 1): each connection gets a TOTP code the server hasn't
-//! accepted yet (waiting up to 30 s for the next one). Read it for every sign-in.
+//! Users `ada`, `bea` and `cy` all have password `halo-test-password`. `bea`
+//! and `cy` have key pairs (passphrase `halo-test-passphrase`); `ada` has none.
+//! Sign in with a code from the code port (N + 1): each connection gets a TOTP
+//! code unused for all three users (waiting up to 30 s for the next one).
+//! Read it for every sign-in.
 //! TOTP secret (base32): JBQWY3ZAORSXG5BAKRHVIUBANNSXSIJB.
 
 use halo_server_testserver::{TestHaloServer, DEFAULT_PORT};
diff --git a/crates/server-testserver/src/lib.rs b/crates/server-testserver/src/lib.rs
index f78eae1a252a91f35a0c90c56278f53f910875dc..bdfa313a8ba3ee603a58f6f26c3b40c903095592 100644
--- a/crates/server-testserver/src/lib.rs
+++ b/crates/server-testserver/src/lib.rs
@@ -1,29 +1,37 @@
-//! TEST-ONLY Halo server for the app's UI tests (spec 2026-11-08 §7).
+//! TEST-ONLY Halo server for the app's UI tests (spec 2026-11-08 §7, and the
+//! shared-vault slice 3 spec §10).
 //!
 //! A real `halo-server` (system clock, default password hashing) in a
-//! temporary data folder, listening on `127.0.0.1` only, seeded with one
-//! user whose password and TOTP secret are fixed and public:
+//! temporary data folder, listening on `127.0.0.1` only, seeded with three
+//! users whose password, TOTP secret and passphrase are fixed and public:
 //!
 //! | | |
 //! |---|---|
-//! | username | [`USERNAME`] (`ada`) |
-//! | password | [`PASSWORD`] (`halo-test-password`) |
-//! | TOTP secret (base32) | [`TOTP_SECRET_BASE32`] |
+//! | usernames | [`USERNAMES`]: [`USERNAME`] (`ada`, the user the app signs in as), [`BEA`] (`bea`), [`CY`] (`cy`) |
+//! | password (all three) | [`PASSWORD`] (`halo-test-password`) |
+//! | TOTP secret (all three, base32) | [`TOTP_SECRET_BASE32`] |
+//! | key pair of `bea` and `cy` | made by `create_user_keys` with [`PASSPHRASE`] (`halo-test-passphrase`) and the app's default Argon2 parameters (`KdfParams::DEFAULT`), so they show up in `GET /users` and can be added to vaults; their Recovery Keys are discarded |
+//! | key pair of `ada` | none: the app creates it on first sign-in |
 //!
 //! UI tests get a six-digit code from the **code port** (the API port + 1):
 //! every connection receives a code and a newline, then is closed
-//! (`nc 127.0.0.1 8788`). The server accepts each code only once, so the
-//! port hands out only a code the server hasn't accepted yet: when the
-//! current one was used, it waits for the next 30-second step (up to 30 s).
-//! **Read the port again for every sign-in** (and every password change).
-//! Computing codes from the secret (RFC 6238, HMAC-SHA1, 30-second steps,
-//! 6 digits) works too, with the same once-per-step rule.
+//! (`nc 127.0.0.1 8788`). The server accepts a code only once per user (it
+//! stores the last accepted 30-second step for each user), so the port hands
+//! out a code for a step that is later than the last step accepted for **any**
+//! of the three users: a code that is unused for all of them, whoever signs
+//! in next. When the current step isn't past all of those, it waits for the
+//! next step (up to 30 s per sign-in; three sign-ins one after another take up
+//! to a minute). This is deliberately simple, and a code never depends on
+//! which user will use it. **Read the port again for every sign-in** (and every
+//! password change). Computing codes from the secret (RFC 6238, HMAC-SHA1,
+//! 30-second steps, 6 digits) works too, with the same once-per-step rule per user.
 #![forbid(unsafe_code)]
 
 use std::net::SocketAddr;
 use std::sync::Arc;
 use std::time::{Duration, SystemTime, UNIX_EPOCH};
 
+use halo_core_vault::{create_user_keys, KdfParams};
 use halo_server::state::ServerParts;
 use halo_server::{api, serve, store, AppState, Config, DataDir, Db, SystemClock};
 use halo_server_auth::{totp_at, PasswordParams, TotpSecret, TOTP_STEP_SECS};
@@ -31,7 +39,17 @@ use tokio::io::AsyncWriteExt;
 use tokio::net::TcpListener;
 use tokio::task::JoinHandle;
 
+/// The user the app signs in as; has no key pair.
 pub const USERNAME: &str = "ada";
+/// A second user with a key pair.
+pub const BEA: &str = "bea";
+/// A third user with a key pair.
+pub const CY: &str = "cy";
+/// All seeded users, `ada` first.
+pub const USERNAMES: [&str; 3] = [USERNAME, BEA, CY];
+/// The passphrase that opens the wrapped key pair of [`BEA`] and [`CY`].
+pub const PASSPHRASE: &str = "halo-test-passphrase";
+/// The password of every seeded user.
 pub const PASSWORD: &str = "halo-test-password";
 /// 20 bytes: "Halo test TOTP key!!".
 pub const TOTP_SECRET_BASE32: &str = "JBQWY3ZAORSXG5BAKRHVIUBANNSXSIJB";
@@ -69,20 +87,26 @@ fn code_at(step: u64) -> String {
     )
 }
 
-/// A code for [`USERNAME`] that the server hasn't accepted yet: the current
-/// step's, or (when that one was used) the next step's, after waiting for it.
+/// A code that is unused for every seeded user: the current step's, or, when
+/// that step isn't later than the last one any of them used, the step after
+/// the latest used one, after waiting for it.
 pub async fn next_code(state: &AppState) -> String {
     let last = state
         .db()
         .run(|conn| -> Result<Option<u64>, halo_server::StoreError> {
-            Ok(store::user_secrets_by_name(conn, USERNAME)?.and_then(|s| s.totp_last_step))
+            let mut latest = None;
+            for name in USERNAMES {
+                let step = store::user_secrets_by_name(conn, name)?.and_then(|s| s.totp_last_step);
+                latest = latest.max(step);
+            }
+            Ok(latest)
         })
         .await
         .ok()
         .flatten();
     let mut step = now_secs() / TOTP_STEP_SECS;
-    if last.is_some_and(|used| step <= used) {
-        step = last.unwrap_or(step) + 1;
+    if let Some(used) = last.filter(|used| step <= *used) {
+        step = used + 1;
         let wait = (step * TOTP_STEP_SECS).saturating_sub(now_secs());
         tokio::time::sleep(Duration::from_secs(wait)).await;
     }
@@ -180,14 +204,36 @@ async fn seed(state: &AppState) -> Result<(), StartError> {
         .map_err(|e| fail("TOTP secret")(e.to_string()))?
         .as_bytes()
         .to_vec();
+    // Two Argon2 derivations each at the real cost: off the async threads.
+    let mut pairs = Vec::new();
+    for name in [BEA, CY] {
+        let keys = tokio::task::spawn_blocking(|| create_user_keys(PASSPHRASE, KdfParams::DEFAULT))
+            .await
+            .map_err(|e| fail("key pair")(e.to_string()))?
+            .map_err(|e| fail("key pair")(e.to_string()))?;
+        pairs.push((name, keys));
+    }
     let now = state.now();
     state
         .db()
         .run(move |conn| -> Result<(), halo_server::StoreError> {
-            let user = store::create_user(conn, USERNAME, false, now)?;
-            store::set_credentials(conn, user.id, Some(&hash), Some(&secret))?;
+            for name in USERNAMES {
+                let user = store::create_user(conn, name, false, now)?;
+                store::set_credentials(conn, user.id, Some(&hash), Some(&secret))?;
+                if let Some((_, keys)) = pairs.iter().find(|(n, _)| *n == name) {
+                    let public = keys.keys.public();
+                    let stored = store::StoredKeyPair {
+                        public_x25519: public.x25519.to_vec(),
+                        public_ed25519: public.ed25519.to_vec(),
+                        wrapped_by_passphrase: keys.wrapped_by_passphrase.clone(),
+                        wrapped_by_recovery: keys.wrapped_by_recovery.clone(),
+                        updated_at: now,
+                    };
+                    store::insert_key_pair(conn, user.id, &stored, now)?;
+                }
+            }
             Ok(())
         })
         .await
-        .map_err(|e| fail("seed the user")(e.to_string()))
+        .map_err(|e| fail("seed the users")(e.to_string()))
 }
diff --git a/crates/server-testserver/tests/sign_in.rs b/crates/server-testserver/tests/sign_in.rs
index 6881a9b3894e4fd8082a673e5089779b7773b1b2..e50203be8fc5f0f430256f821e6a8aae0a07c58e 100644
--- a/crates/server-testserver/tests/sign_in.rs
+++ b/crates/server-testserver/tests/sign_in.rs
@@ -1,7 +1,8 @@
 //! The seeded account works with the app's client, using the code port.
 
-use halo_server_api::{DeviceInfo, SignInRequest};
-use halo_server_testserver::{TestHaloServer, PASSWORD, USERNAME};
+use halo_core_vault::{UserKeyPair, UserPublicKeys};
+use halo_server_api::{DeviceInfo, SignInRequest, UsersResponse};
+use halo_server_testserver::{TestHaloServer, BEA, PASSPHRASE, PASSWORD, USERNAME, USERNAMES};
 use halo_sync_http::{ApiClient, ServerUrl};
 use tokio::io::AsyncReadExt;
 
@@ -51,3 +52,85 @@ async fn a_fixed_port_gets_the_code_port_above_it() {
     assert_eq!(server.codes.port(), port + 1);
     assert_eq!(server.url(), format!("http://127.0.0.1:{port}"));
 }
+
+async fn read_code(server: &TestHaloServer) -> String {
+    let mut stream = tokio::net::TcpStream::connect(server.codes).await.unwrap();
+    let mut text = String::new();
+    stream.read_to_string(&mut text).await.unwrap();
+    text.trim().to_owned()
+}
+
+async fn sign_in_as(
+    api: &ApiClient,
+    server: &TestHaloServer,
+    name: &str,
+) -> halo_server_api::SignInResponse {
+    api.sign_in(&SignInRequest {
+        username: name.into(),
+        password: PASSWORD.into(),
+        totp: read_code(server).await,
+        device: DeviceInfo {
+            name: "UI test".into(),
+            platform: "test".into(),
+        },
+    })
+    .await
+    .unwrap()
+}
+
+/// `GET /users?q=` (the app's client has no call for it yet).
+async fn search_users(server: &TestHaloServer, access: &str, q: &str) -> UsersResponse {
+    reqwest::Client::new()
+        .get(format!("{}/api/v1/users", server.url()))
+        .query(&[("q", q)])
+        .bearer_auth(access)
+        .send()
+        .await
+        .unwrap()
+        .error_for_status()
+        .unwrap()
+        .json()
+        .await
+        .unwrap()
+}
+
+#[tokio::test]
+async fn all_three_users_sign_in_one_after_another_and_bea_is_findable() {
+    let server = TestHaloServer::start(0).await.unwrap();
+    let api = ApiClient::new(ServerUrl::parse(&server.url()).unwrap());
+    let mut sessions = Vec::new();
+    for name in USERNAMES {
+        sessions.push(sign_in_as(&api, &server, name).await);
+    }
+    let has_keypair: Vec<bool> = sessions.iter().map(|s| s.has_keypair).collect();
+    assert_eq!(has_keypair, [false, true, true]);
+
+    let ada = &sessions[0];
+    let found = search_users(&server, &ada.access, "b").await;
+    assert_eq!(found.users.len(), 1);
+    assert_eq!(found.users[0].username, BEA);
+
+    // Without a key pair ada isn't listed, even for her own prefix.
+    let everyone = search_users(&server, &ada.access, "").await;
+    let mut names: Vec<_> = everyone.users.iter().map(|u| u.username.as_str()).collect();
+    names.sort_unstable();
+    assert_eq!(names, ["bea", "cy"]);
+
+    // Bea's wrapped key pair opens with the public passphrase, and matches
+    // the public keys the directory lists.
+    let pair = api.key_pair(&sessions[1].access).await.unwrap().unwrap();
+    assert_eq!(pair.public_x25519, found.users[0].public_x25519);
+    assert_eq!(pair.public_ed25519, found.users[0].public_ed25519);
+    let public = UserPublicKeys::from_slices(
+        found.users[0].public_x25519.as_bytes(),
+        found.users[0].public_ed25519.as_bytes(),
+    )
+    .unwrap();
+    let opened = UserKeyPair::unwrap_with_passphrase(
+        pair.wrapped_by_passphrase.as_bytes(),
+        PASSPHRASE,
+        &public,
+    )
+    .unwrap();
+    assert_eq!(opened.public(), public);
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A Cargo.lock crates/server-testserver/Cargo.toml crates/server-testserver/src/bin/test-halo-server.rs crates/server-testserver/src/lib.rs crates/server-testserver/tests/sign_in.rs
git commit -m "$(cat <<'MSG'
feat(server): seed three users in test-halo-server

Seeds ada, bea and cy with one public password and the shared TOTP
secret. bea and cy get key pairs wrapped by the public passphrase with
the app's default KDF parameters, so GET /users lists them; ada has none.
The code port now hands out a code for a step later than the last one
accepted for any of the three users, so sign-ins by different users in a
row each get a fresh code. Documented in the crate doc.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```
