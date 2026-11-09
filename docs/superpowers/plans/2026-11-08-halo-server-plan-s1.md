# Halo Server Core — Plan S1: the server

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The `halo-server` binary with everything but the web admin's HTML:
- wire types shared with the client (`halo-server-api`);
- local accounts: argon2id passwords, TOTP, invite and setup tokens, sign-in throttling (`halo-server-auth`);
- SQLite storage and migrations, config, tokens with strict refresh rotation;
- the whole `/api/v1`: auth, invite lookup, password and key pair, vaults, changes, records with conflicts;
- the `/stream` WebSocket hub;
- the admin services S2's pages call, the CLI (`serve`, `backup`, `reset-admin`, `version`), nightly backups, optional built-in TLS, and the first-run setup link.

Plan S2 adds the web admin, Docker image and CI push on top; Plan S3 adds the client. Both start from this plan's result.

**Architecture:** three new crates.
- **`halo-server-api`:** serde types and `ErrorCode`, `API_VERSION`, the `Halo-Api` header name. No logic.
- **`halo-server-auth`:** pure functions: password hashing, TOTP (RFC 6238, SHA-1, 6 digits, 30 s, ±1 step), random tokens and their SHA-256 hashes, the throttle policy over a clock; the `IdentitySource` trait with `Local`.
- **`halo-server`** (library plus binary):
  - `store` holds sync rusqlite functions, run on a small pool through `Db::run` (`spawn_blocking`);
  - `api` holds the axum handlers, and `hub` the WebSocket fan-out;
  - `admin` holds the services the web admin and CLI call;
  - `serve` / `cli` handle startup;
  - `testing::TestServer`, behind the `test-support` feature, is an in-process server for tests.

**Tech Stack:** Rust 1.94+ (1.99 locally); axum 0.8 (`ws`), tokio, rusqlite (WAL, `uuid`), argon2, hmac + sha1, toml, ipnet, chrono, tracing, tokio-rustls; tests use reqwest, tokio-tungstenite and rcgen.

**Spec:** `docs/superpowers/specs/2026-11-08-halo-server-core-design.md` (§1, §2.1, §3, the server rows of §7), under `docs/superpowers/specs/2026-11-07-halo-vault-server-design.md` §2, §5, §6.

**Builds on:** `1acab28` (`main` after slice 1, plus the slice 2 spec).

**Provenance:** every diff in this plan was written and run before the plan, in a throwaway checkout of `1acab28`, one task per commit, with the gate passing after each:
- `cargo test --workspace` totals after each task: 1064, 1089, 1120, 1150, 1159, 1173, 1189 and 1199 (1044 before);
- an independent review of the whole change found one critical issue (parallel sign-ins got past throttling and the TOTP lockout), six important ones (TOTP replay, unbounded password hashing and connections, a cursor ahead of a restored server, re-moving a deleted vault, the last-admin rule counting disabled admins, lost refresh responses revoking devices) and fourteen minor ones. Every one was fixed inside the task it belongs to, with tests, and the gate re-run on every commit;
- CI's MSRV check (`cargo +1.94.0 check --workspace --all-targets --all-features --locked`) passes, and `cargo doc` for the three crates has no warnings.

Apply the diffs exactly. If one doesn't apply, something doesn't compile, or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first. `rust-version` stays `1.94`; every new crate inherits workspace lints and MSRV.
- **Per-task gate:** after every task, these must pass:
  - `cargo build --workspace` (this updates `Cargo.lock` when a task adds dependencies; commit the lock file with the task)
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked`
  - `python3 scripts/check-rust-policy.py`
  - `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked` (CI runs it)
  - `python3 scripts/third-party-notices.py --check`. Server crates aren't linked into `halo-ffi`, so `ThirdPartyNotices.txt` must not change.
- **Applying diffs:** each task's Step 1 is a unified diff against the previous task's result. Save it to a file and run `git apply <file>`. Delete the file before committing.
- **Network:** the first build fetches axum, tracing-subscriber and their dependencies from crates.io.
- **Secrets:**
  - Never log passwords, tokens, TOTP secrets or wrapped keys. The one exception is the first-run setup link, which the spec asks to log.
  - Tokens are stored only as SHA-256 hashes.
- **Zero knowledge:** envelopes and wrapped keys are opaque blobs; the server never parses them.
- **Agents** never use MCP or connector tools, and never push.

## Deviations from the spec

Plan S2, S3 and the spec's change log record these:
- **The sign-in response adds `user_id`.** The client seals the vault key with ids `vault_id ‖ user_id` and needs its own id (Task 1).
- **`settings` is `{ access_ttl_secs, idle_limit_days, passphrase_every_days }`.** The app needs the first two to schedule renewal and show limits (Task 1).
- **The stream sends `{"ready":true}`** once the token is accepted. Sign-out reasons are `revoked`, `disabled`, `deleted` and `invalid_token` (Tasks 1, 6).
- **Two extra tables:**
  - `refresh_history`, to detect reuse of any rotated refresh token;
  - `setup_tokens`, for the first-run and `reset-admin` links. The CLI can run while the server runs, so these live in the database (Task 3).
- **Ids are 16-byte UUID blobs.** Usernames are unique, case-insensitive, 1–64 characters from `A–Z a–z 0–9 . _ - @`. Passwords are at least 8 characters (Tasks 2, 3).
- **Pushes:**
  - A record the server doesn't have is accepted whatever its `base_seq`.
  - A second write to the same id in one batch conflicts.
  - `POST /vaults` returns 409 for any id ever used, deleted vaults included. 409 on your own live vault is the "resume an interrupted move" case (Task 5).
- **`/changes` clamps `limit` to 1–500** instead of rejecting it (Task 5).
- **Errors:**
  - A wrong TOTP code says `invalid_credentials` until the fifth, which says `totp_locked` (429).
  - A disabled account is reported only after both factors check out.
  - Throttling returns 429 with `retry_after` (Tasks 2, 4).
- **Failure counters reset:** after 1 hour without failures for backoff, and 15 minutes for the TOTP lock (Task 2).
- **Idle expiry revokes the device.** Old access tokens live until their own expiry after a refresh, but stop at once on revoke or disable (Task 4).
- **Disabling the last enabled admin is refused,** as well as deleting or demoting them. A `reset-admin` link lasts 24 hours. The first-run link is replaced at each start until an admin exists (Task 7).
- **Stream limits:**
  - the first message must arrive within 10 seconds;
  - 3 silent ping intervals close the socket;
  - a socket more than 256 messages behind is dropped, and the client reconnects and pulls (Task 6).
- **Nightly backups use the container's local time,** which is UTC unless `TZ` is set. S2's guide says so (Task 8).
- **Refresh grace (your decision after review):** the device's immediately previous refresh token is accepted once within 60 seconds of its rotation and rotates again, so a lost response doesn't sign the device out. Any other reuse revokes the device. Two racing refreshes of one token both succeed, and only the later pair stays live (Task 4).
- **Re-creating a deleted vault (your decision after review):** `POST /vaults` re-creates the caller's own deleted vault id, keeping sequence numbers increasing. The caller's live vault answers 409 `vault_exists` with its summary (resume a move); anyone else's id answers 409 `vault_id_unavailable` (Task 5).
- **`/changes` returns `head`,** and a cursor beyond it answers 409 `cursor_ahead`, so a device resyncs after the server is restored from a backup (Task 5).
- **Single-use TOTP codes:** the last accepted time step is stored, and an invite's or setup's enrolment code is used up, so the first sign-in needs the next code (Tasks 2, 3, 7).
- **Limits:** password hashing runs under a semaphore sized to the CPU count, the connection pool is bounded, and the IPv6 throttle key is the /64 (Tasks 2, 3).
- **Backups** use one-pass online backup, are written with mode 0600, and stale partial files are removed (Task 8).

---


### Task 1: feat(server): add halo-server-api wire types

**Files:**
- Modify: `Cargo.lock`
- Modify: `Cargo.toml`
- Create: `crates/server-api/Cargo.toml`
- Create: `crates/server-api/src/auth.rs`
- Create: `crates/server-api/src/blob.rs`
- Create: `crates/server-api/src/error.rs`
- Create: `crates/server-api/src/lib.rs`
- Create: `crates/server-api/src/stream.rs`
- Create: `crates/server-api/src/vaults.rs`
- Create: `crates/server-api/src/version.rs`

**Interfaces:**
- Consumes: serde, uuid, data-encoding (workspace). Produces crate halo-server-api (crates/server-api): API_VERSION: ApiVersion {major:1, minor:0} (Display "1.0", FromStr, is_compatible_with(server) = same major), API_VERSION_HEADER = "Halo-Api"; Blob(pub Vec<u8>) serialized as unpadded base64url (Debug shows only length); ApiError { code: ErrorCode, message: String, retry_after: Option<u64> } + ApiError::new; ErrorCode (snake_case, #[serde(other)] Unknown) with http_status() and requires_sign_in(): BadRequest, WeakPassword, TooManyRecords 400; InvalidCredentials, Unauthorized, InvalidToken, RefreshReused, DeviceRevoked, IdleExpired 401; UserDisabled, Forbidden 403; NotFound, InviteInvalid 404; Conflict 409; PayloadTooLarge 413; Throttled, TotpLocked 429; Internal 500; Unavailable 503. Auth: DeviceInfo{name,platform}, SignInRequest{username,password,totp,device}, SignInResponse{device_id,user_id,refresh,access,expires_at,settings,has_keypair}, RefreshRequest{refresh}, RefreshResponse{refresh,access,expires_at,settings}, SessionSettings{access_ttl_secs:u64, idle_limit_days:Option<u32>, passphrase_every_days:Option<u32>}, InviteInfo{username,server}, ChangePasswordRequest{current,new,totp}, KeyPair{public_x25519,public_ed25519,wrapped_by_passphrase,wrapped_by_recovery: Blob}, PassphraseUpdate{wrapped_by_passphrase}. Vaults: Role{Viewer,Editor,Manager} (can_write), Scope{All,None,Selected(Vec<String>)}, Grant{role,scope,wrapped_vk}, VaultSummary{id,owner_id,created_at,grant}, VaultList{vaults}, CreateVaultRequest{id,wrapped_vk}, ChangesQuery{cursor:Option<u64>,limit:Option<u32>}, RecordOut{id:String,rtype,schema:u32,seq:u64,envelope:Blob,deleted}, ChangesResponse{records,next_cursor,more}, RecordIn{id,rtype,schema,base_seq,envelope,deleted(default false)}, PushRequest{records}, PushResult (tag "result": Ok{id,seq} | Conflict{id,server:RecordOut}), PushResponse{results}; MAX_BODY_BYTES=16 MiB, MAX_BATCH_RECORDS=200, MAX_CHANGES_LIMIT=500. Stream: StreamAuth{access}, StreamEvent (untagged: Changed{changed,seq} | VaultGone{vault_gone} | SignedOut{signed_out} | Ready{ready}), SignOutReason{Revoked,Disabled,Deleted,InvalidToken,Unknown(other)}. Secret-bearing types have redacting Debug. After review: ErrorCode gains VaultExists, VaultIdUnavailable, CursorAhead (all 409; Conflict now means only "key pair exists"); ApiError gains head: Option<u64> (with cursor_ahead) and vault: Option<Box<VaultSummary>> (with vault_exists), both skipped when None; ChangesResponse gains head: u64 (the vault's latest seq, 0 if none).

**Tests:** 19 unit tests: every request/response/stream type round-trips through serde_json in the exact spec wire shape (spec field names, PushResult tagged by "result", untagged stream events, scope "all"/{"selected":[...]}); Blob is unpadded base64url and refuses padded/standard base64; every ErrorCode has a stable snake_case string and HTTP status, unknown codes and sign-out reasons from a newer server parse as Unknown; ApiVersion parses/prints "major.minor" and only a different major is incompatible; Debug output never contains passwords, TOTP codes, tokens or blob bytes. After review: 20 unit tests (1064 total): codes_are_stable_snake_case covers vault_exists, vault_id_unavailable, cursor_ahead (409); new conflict_bodies_carry_head_or_vault round-trips ApiError.head and ApiError.vault and checks they are omitted when None; changes_query_and_response round-trips head.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 444210a..97ad50c 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1731,6 +1731,16 @@ dependencies = [
  "tokio-rustls",
 ]
 
+[[package]]
+name = "halo-server-api"
+version = "0.1.0"
+dependencies = [
+ "data-encoding",
+ "serde",
+ "serde_json",
+ "uuid",
+]
+
 [[package]]
 name = "halo-session"
 version = "0.1.0"
diff --git a/Cargo.toml b/Cargo.toml
index 858addd..9a383e4 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -21,6 +21,7 @@ members = [
     "crates/pikvm-testserver",
     "crates/session",
     "crates/ffi",
+    "crates/server-api",
 ]
 
 [workspace.package]
@@ -49,6 +50,7 @@ halo-rdp-testserver = { path = "crates/rdp-testserver" }
 halo-proxmox-testserver = { path = "crates/proxmox-testserver" }
 halo-pikvm-testserver = { path = "crates/pikvm-testserver" }
 halo-session = { path = "crates/session" }
+halo-server-api = { path = "crates/server-api" }
 uniffi = { version = "0.32", features = ["cli"] }
 serde = { version = "1", features = ["derive"] }
 serde_json = "1"
diff --git a/crates/server-api/Cargo.toml b/crates/server-api/Cargo.toml
new file mode 100644
index 0000000..06f1084
--- /dev/null
+++ b/crates/server-api/Cargo.toml
@@ -0,0 +1,17 @@
+[package]
+name = "halo-server-api"
+version.workspace = true
+edition.workspace = true
+rust-version.workspace = true
+publish.workspace = true
+
+[dependencies]
+serde.workspace = true
+uuid.workspace = true
+data-encoding.workspace = true
+
+[dev-dependencies]
+serde_json.workspace = true
+
+[lints]
+workspace = true
diff --git a/crates/server-api/src/auth.rs b/crates/server-api/src/auth.rs
new file mode 100644
index 0000000..4f24fb5
--- /dev/null
+++ b/crates/server-api/src/auth.rs
@@ -0,0 +1,257 @@
+use std::fmt;
+
+use serde::{Deserialize, Serialize};
+use uuid::Uuid;
+
+use crate::Blob;
+
+const REDACTED: &str = "<redacted>";
+
+/// The device being registered at sign-in, as shown in the web admin.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct DeviceInfo {
+    pub name: String,
+    /// Free text, e.g. `"macOS"` or `"iOS"`.
+    pub platform: String,
+}
+
+/// `POST /auth/signin`.
+#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct SignInRequest {
+    pub username: String,
+    pub password: String,
+    /// The current 6-digit TOTP code.
+    pub totp: String,
+    pub device: DeviceInfo,
+}
+
+impl fmt::Debug for SignInRequest {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.debug_struct("SignInRequest")
+            .field("username", &self.username)
+            .field("password", &REDACTED)
+            .field("totp", &REDACTED)
+            .field("device", &self.device)
+            .finish()
+    }
+}
+
+/// Session policy sent with every token response; the app enforces it.
+#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
+pub struct SessionSettings {
+    /// Access-token lifetime, which is also the re-check interval.
+    pub access_ttl_secs: u64,
+    /// Devices idle longer than this must sign in again; `None` = never.
+    pub idle_limit_days: Option<u32>,
+    /// Ask for the Halo passphrase every N days even with biometrics; `None` = off.
+    pub passphrase_every_days: Option<u32>,
+}
+
+/// `POST /auth/signin` → 200.
+#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct SignInResponse {
+    pub device_id: Uuid,
+    /// The caller's user id: the client binds sealed vault keys to it.
+    pub user_id: Uuid,
+    pub refresh: String,
+    pub access: String,
+    /// When `access` expires (Unix seconds).
+    pub expires_at: i64,
+    pub settings: SessionSettings,
+    pub has_keypair: bool,
+}
+
+impl fmt::Debug for SignInResponse {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.debug_struct("SignInResponse")
+            .field("device_id", &self.device_id)
+            .field("user_id", &self.user_id)
+            .field("refresh", &REDACTED)
+            .field("access", &REDACTED)
+            .field("expires_at", &self.expires_at)
+            .field("settings", &self.settings)
+            .field("has_keypair", &self.has_keypair)
+            .finish()
+    }
+}
+
+/// `POST /auth/refresh`.
+#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct RefreshRequest {
+    pub refresh: String,
+}
+
+impl fmt::Debug for RefreshRequest {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.debug_struct("RefreshRequest")
+            .field("refresh", &REDACTED)
+            .finish()
+    }
+}
+
+/// `POST /auth/refresh` → 200. The old refresh token is now spent: presenting
+/// it again revokes the device.
+#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct RefreshResponse {
+    pub refresh: String,
+    pub access: String,
+    pub expires_at: i64,
+    pub settings: SessionSettings,
+}
+
+impl fmt::Debug for RefreshResponse {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.debug_struct("RefreshResponse")
+            .field("refresh", &REDACTED)
+            .field("access", &REDACTED)
+            .field("expires_at", &self.expires_at)
+            .field("settings", &self.settings)
+            .finish()
+    }
+}
+
+/// `GET /invite/{token}` → 200: who the invite is for, and where.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct InviteInfo {
+    pub username: String,
+    /// The server's `public_url`.
+    pub server: String,
+}
+
+/// `POST /me/password`.
+#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct ChangePasswordRequest {
+    pub current: String,
+    pub new: String,
+    pub totp: String,
+}
+
+impl fmt::Debug for ChangePasswordRequest {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.write_str("ChangePasswordRequest { <redacted> }")
+    }
+}
+
+/// `GET /me/keypair` → 200 and `PUT /me/keypair` body: the user's public keys
+/// and both wraps of the private halves. All opaque to the server.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct KeyPair {
+    /// 32 bytes.
+    pub public_x25519: Blob,
+    /// 32 bytes.
+    pub public_ed25519: Blob,
+    pub wrapped_by_passphrase: Blob,
+    pub wrapped_by_recovery: Blob,
+}
+
+/// `POST /me/keypair/passphrase`: replaces `wrapped_by_passphrase` only.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct PassphraseUpdate {
+    pub wrapped_by_passphrase: Blob,
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use serde_json::json;
+
+    fn settings() -> SessionSettings {
+        SessionSettings {
+            access_ttl_secs: 3600,
+            idle_limit_days: Some(30),
+            passphrase_every_days: None,
+        }
+    }
+
+    #[test]
+    fn sign_in_request_matches_the_spec_shape() {
+        let wire = json!({
+            "username": "ada", "password": "pw", "totp": "123456",
+            "device": { "name": "Ada's Mac", "platform": "macOS" }
+        });
+        let req: SignInRequest = serde_json::from_value(wire.clone()).unwrap();
+        assert_eq!(req.device.platform, "macOS");
+        assert_eq!(serde_json::to_value(&req).unwrap(), wire);
+        let debug = format!("{req:?}");
+        assert!(!debug.contains("pw\"") && !debug.contains("123456"));
+    }
+
+    #[test]
+    fn sign_in_response_round_trips_and_redacts_tokens() {
+        let resp = SignInResponse {
+            device_id: Uuid::from_u128(1),
+            user_id: Uuid::from_u128(2),
+            refresh: "r-secret".into(),
+            access: "a-secret".into(),
+            expires_at: 1_700_000_000,
+            settings: settings(),
+            has_keypair: false,
+        };
+        let value = serde_json::to_value(&resp).unwrap();
+        assert_eq!(value["settings"]["passphrase_every_days"], json!(null));
+        assert_eq!(value["settings"]["idle_limit_days"], json!(30));
+        assert_eq!(value["has_keypair"], json!(false));
+        assert_eq!(
+            serde_json::from_value::<SignInResponse>(value).unwrap(),
+            resp
+        );
+        let debug = format!("{resp:?}");
+        assert!(!debug.contains("secret"));
+    }
+
+    #[test]
+    fn refresh_types_round_trip() {
+        let req = RefreshRequest {
+            refresh: "tok".into(),
+        };
+        assert_eq!(
+            serde_json::to_value(&req).unwrap(),
+            json!({ "refresh": "tok" })
+        );
+        assert!(!format!("{req:?}").contains("tok"));
+        let resp = RefreshResponse {
+            refresh: "r".into(),
+            access: "a".into(),
+            expires_at: 5,
+            settings: settings(),
+        };
+        let text = serde_json::to_string(&resp).unwrap();
+        assert_eq!(
+            serde_json::from_str::<RefreshResponse>(&text).unwrap(),
+            resp
+        );
+    }
+
+    #[test]
+    fn key_pair_and_password_types_round_trip() {
+        let pair = KeyPair {
+            public_x25519: Blob(vec![1; 32]),
+            public_ed25519: Blob(vec![2; 32]),
+            wrapped_by_passphrase: Blob(vec![3; 80]),
+            wrapped_by_recovery: Blob(vec![4; 80]),
+        };
+        let text = serde_json::to_string(&pair).unwrap();
+        assert_eq!(serde_json::from_str::<KeyPair>(&text).unwrap(), pair);
+        let update = PassphraseUpdate {
+            wrapped_by_passphrase: Blob(vec![9; 4]),
+        };
+        let text = serde_json::to_string(&update).unwrap();
+        assert_eq!(
+            serde_json::from_str::<PassphraseUpdate>(&text).unwrap(),
+            update
+        );
+        let change: ChangePasswordRequest =
+            serde_json::from_value(json!({ "current": "old", "new": "newer", "totp": "000000" }))
+                .unwrap();
+        assert_eq!(change.new, "newer");
+        assert!(!format!("{change:?}").contains("old"));
+        let invite = InviteInfo {
+            username: "ada".into(),
+            server: "https://halo.example".into(),
+        };
+        assert_eq!(
+            serde_json::to_value(&invite).unwrap(),
+            json!({ "username": "ada", "server": "https://halo.example" })
+        );
+    }
+}
diff --git a/crates/server-api/src/blob.rs b/crates/server-api/src/blob.rs
new file mode 100644
index 0000000..dc0753a
--- /dev/null
+++ b/crates/server-api/src/blob.rs
@@ -0,0 +1,86 @@
+use std::fmt;
+
+use data_encoding::BASE64URL_NOPAD;
+use serde::{Deserialize, Deserializer, Serialize, Serializer};
+
+/// Opaque bytes (envelopes, public and wrapped keys), sent as unpadded base64url.
+#[derive(Clone, Default, PartialEq, Eq, Hash)]
+pub struct Blob(pub Vec<u8>);
+
+impl Blob {
+    pub fn as_bytes(&self) -> &[u8] {
+        &self.0
+    }
+
+    pub fn into_bytes(self) -> Vec<u8> {
+        self.0
+    }
+
+    pub fn len(&self) -> usize {
+        self.0.len()
+    }
+
+    pub fn is_empty(&self) -> bool {
+        self.0.is_empty()
+    }
+}
+
+impl From<Vec<u8>> for Blob {
+    fn from(bytes: Vec<u8>) -> Self {
+        Blob(bytes)
+    }
+}
+
+impl From<&[u8]> for Blob {
+    fn from(bytes: &[u8]) -> Self {
+        Blob(bytes.to_vec())
+    }
+}
+
+/// Shows only the length: blobs hold wrapped keys that never go to logs.
+impl fmt::Debug for Blob {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        write!(f, "Blob({} bytes)", self.0.len())
+    }
+}
+
+impl Serialize for Blob {
+    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
+        serializer.serialize_str(&BASE64URL_NOPAD.encode(&self.0))
+    }
+}
+
+impl<'de> Deserialize<'de> for Blob {
+    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
+        let text = String::deserialize(deserializer)?;
+        BASE64URL_NOPAD
+            .decode(text.as_bytes())
+            .map(Blob)
+            .map_err(|_| serde::de::Error::custom("expected unpadded base64url"))
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn blob_is_unpadded_base64url() {
+        let blob = Blob(vec![0xfb, 0xff, 0x01]);
+        assert_eq!(serde_json::to_string(&blob).unwrap(), "\"-_8B\"");
+        let back: Blob = serde_json::from_str("\"-_8B\"").unwrap();
+        assert_eq!(back, blob);
+        assert_eq!(serde_json::to_string(&Blob::default()).unwrap(), "\"\"");
+    }
+
+    #[test]
+    fn padded_or_standard_base64_is_refused() {
+        assert!(serde_json::from_str::<Blob>("\"+/8B\"").is_err());
+        assert!(serde_json::from_str::<Blob>("\"AA==\"").is_err());
+    }
+
+    #[test]
+    fn debug_hides_the_bytes() {
+        assert_eq!(format!("{:?}", Blob(vec![1, 2, 3])), "Blob(3 bytes)");
+    }
+}
diff --git a/crates/server-api/src/error.rs b/crates/server-api/src/error.rs
new file mode 100644
index 0000000..8160153
--- /dev/null
+++ b/crates/server-api/src/error.rs
@@ -0,0 +1,234 @@
+use serde::{Deserialize, Serialize};
+
+use crate::VaultSummary;
+
+/// Every error body: `{ "code": "...", "message": "..." }`, plus a field
+/// some codes carry: `retry_after` (seconds) when throttled or locked out,
+/// `head` with `cursor_ahead`, `vault` with `vault_exists`.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct ApiError {
+    pub code: ErrorCode,
+    /// Human-readable English; clients key off `code`, never the message.
+    pub message: String,
+    #[serde(default, skip_serializing_if = "Option::is_none")]
+    pub retry_after: Option<u64>,
+    /// With `cursor_ahead`: the vault's latest `seq` (0 if it has none).
+    #[serde(default, skip_serializing_if = "Option::is_none")]
+    pub head: Option<u64>,
+    /// With `vault_exists`: the caller's existing vault, as `POST /vaults`
+    /// would have returned it.
+    #[serde(default, skip_serializing_if = "Option::is_none")]
+    pub vault: Option<Box<VaultSummary>>,
+}
+
+impl ApiError {
+    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
+        ApiError {
+            code,
+            message: message.into(),
+            retry_after: None,
+            head: None,
+            vault: None,
+        }
+    }
+}
+
+/// Stable error codes. New codes may appear in a minor version; clients map
+/// unknown ones to [`ErrorCode::Unknown`].
+#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
+#[serde(rename_all = "snake_case")]
+pub enum ErrorCode {
+    /// 400: malformed JSON, bad field values, wrong query parameters.
+    BadRequest,
+    /// 400: a password below the minimum length.
+    WeakPassword,
+    /// 400: more than [`crate::MAX_BATCH_RECORDS`] records in one push.
+    TooManyRecords,
+    /// 401: wrong username, password or TOTP code.
+    InvalidCredentials,
+    /// 401: missing, unknown or expired access token.
+    Unauthorized,
+    /// 401: unknown refresh token.
+    InvalidToken,
+    /// 401: a refresh token that was already rotated; the device is now revoked.
+    RefreshReused,
+    /// 401: the device was signed out or revoked.
+    DeviceRevoked,
+    /// 401: the device was idle past the server's idle limit.
+    IdleExpired,
+    /// 403: the account is disabled.
+    UserDisabled,
+    /// 403: the caller may not do this (e.g. delete a vault it doesn't own).
+    Forbidden,
+    /// 404: no such vault, record or key pair (or not visible to the caller).
+    NotFound,
+    /// 404: the invite link is unknown, used or expired.
+    InviteInvalid,
+    /// 409: the key pair already exists.
+    Conflict,
+    /// 409: `POST /vaults` for a live vault the caller owns; the body's
+    /// `vault` holds it (resume an interrupted move).
+    VaultExists,
+    /// 409: `POST /vaults` for an id that belongs to someone else's vault
+    /// (live or deleted). Pick a new id.
+    VaultIdUnavailable,
+    /// 409: `/changes` with a cursor past the vault's latest `seq` (the
+    /// server was restored from a backup). The body's `head` is the latest
+    /// `seq`; reset the cursor to 0 and pull everything again.
+    CursorAhead,
+    /// 413: request body over [`crate::MAX_BODY_BYTES`].
+    PayloadTooLarge,
+    /// 429: too many failures from this address or for this username.
+    Throttled,
+    /// 429: five wrong TOTP codes; the username is locked for 15 minutes.
+    TotpLocked,
+    /// 500.
+    Internal,
+    /// 503: the database doesn't answer.
+    Unavailable,
+    /// A code this client doesn't know (sent by a newer server).
+    #[serde(other)]
+    Unknown,
+}
+
+impl ErrorCode {
+    /// The HTTP status the server sends with this code.
+    pub fn http_status(self) -> u16 {
+        match self {
+            ErrorCode::BadRequest | ErrorCode::WeakPassword | ErrorCode::TooManyRecords => 400,
+            ErrorCode::InvalidCredentials
+            | ErrorCode::Unauthorized
+            | ErrorCode::InvalidToken
+            | ErrorCode::RefreshReused
+            | ErrorCode::DeviceRevoked
+            | ErrorCode::IdleExpired => 401,
+            ErrorCode::UserDisabled | ErrorCode::Forbidden => 403,
+            ErrorCode::NotFound | ErrorCode::InviteInvalid => 404,
+            ErrorCode::Conflict
+            | ErrorCode::VaultExists
+            | ErrorCode::VaultIdUnavailable
+            | ErrorCode::CursorAhead => 409,
+            ErrorCode::PayloadTooLarge => 413,
+            ErrorCode::Throttled | ErrorCode::TotpLocked => 429,
+            ErrorCode::Internal | ErrorCode::Unknown => 500,
+            ErrorCode::Unavailable => 503,
+        }
+    }
+
+    /// True for the codes after which the app must sign in again.
+    pub fn requires_sign_in(self) -> bool {
+        matches!(
+            self,
+            ErrorCode::InvalidToken
+                | ErrorCode::RefreshReused
+                | ErrorCode::DeviceRevoked
+                | ErrorCode::IdleExpired
+                | ErrorCode::UserDisabled
+        )
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn error_body_shape() {
+        let err = ApiError::new(ErrorCode::NotFound, "no such vault");
+        assert_eq!(
+            serde_json::to_value(&err).unwrap(),
+            serde_json::json!({ "code": "not_found", "message": "no such vault" })
+        );
+        let locked = ApiError {
+            retry_after: Some(900),
+            ..ApiError::new(ErrorCode::TotpLocked, "locked")
+        };
+        let text = serde_json::to_string(&locked).unwrap();
+        assert!(text.contains("\"code\":\"totp_locked\""));
+        assert!(text.contains("\"retry_after\":900"));
+        assert_eq!(serde_json::from_str::<ApiError>(&text).unwrap(), locked);
+    }
+
+    #[test]
+    fn codes_are_stable_snake_case() {
+        let all = [
+            (ErrorCode::BadRequest, "bad_request", 400),
+            (ErrorCode::WeakPassword, "weak_password", 400),
+            (ErrorCode::TooManyRecords, "too_many_records", 400),
+            (ErrorCode::InvalidCredentials, "invalid_credentials", 401),
+            (ErrorCode::Unauthorized, "unauthorized", 401),
+            (ErrorCode::InvalidToken, "invalid_token", 401),
+            (ErrorCode::RefreshReused, "refresh_reused", 401),
+            (ErrorCode::DeviceRevoked, "device_revoked", 401),
+            (ErrorCode::IdleExpired, "idle_expired", 401),
+            (ErrorCode::UserDisabled, "user_disabled", 403),
+            (ErrorCode::Forbidden, "forbidden", 403),
+            (ErrorCode::NotFound, "not_found", 404),
+            (ErrorCode::InviteInvalid, "invite_invalid", 404),
+            (ErrorCode::Conflict, "conflict", 409),
+            (ErrorCode::VaultExists, "vault_exists", 409),
+            (ErrorCode::VaultIdUnavailable, "vault_id_unavailable", 409),
+            (ErrorCode::CursorAhead, "cursor_ahead", 409),
+            (ErrorCode::PayloadTooLarge, "payload_too_large", 413),
+            (ErrorCode::Throttled, "throttled", 429),
+            (ErrorCode::TotpLocked, "totp_locked", 429),
+            (ErrorCode::Internal, "internal", 500),
+            (ErrorCode::Unavailable, "unavailable", 503),
+        ];
+        for (code, text, status) in all {
+            assert_eq!(serde_json::to_value(code).unwrap(), text);
+            assert_eq!(
+                serde_json::from_value::<ErrorCode>(text.into()).unwrap(),
+                code
+            );
+            assert_eq!(code.http_status(), status, "{text}");
+        }
+    }
+
+    #[test]
+    fn conflict_bodies_carry_head_or_vault() {
+        let ahead = ApiError {
+            head: Some(42),
+            ..ApiError::new(ErrorCode::CursorAhead, "cursor is ahead")
+        };
+        let value = serde_json::to_value(&ahead).unwrap();
+        assert_eq!(value["code"], "cursor_ahead");
+        assert_eq!(value["head"], 42);
+        assert!(value.get("vault").is_none() && value.get("retry_after").is_none());
+        assert_eq!(serde_json::from_value::<ApiError>(value).unwrap(), ahead);
+
+        let summary = crate::VaultSummary {
+            id: uuid::Uuid::from_u128(9),
+            owner_id: uuid::Uuid::from_u128(3),
+            created_at: 10,
+            grant: crate::Grant {
+                role: crate::Role::Manager,
+                scope: crate::Scope::All,
+                wrapped_vk: crate::Blob(vec![7; 4]),
+            },
+        };
+        let exists = ApiError {
+            vault: Some(Box::new(summary)),
+            ..ApiError::new(ErrorCode::VaultExists, "you already have this vault")
+        };
+        let value = serde_json::to_value(&exists).unwrap();
+        assert_eq!(value["code"], "vault_exists");
+        assert_eq!(value["vault"]["grant"]["role"], "manager");
+        assert!(value.get("head").is_none());
+        assert_eq!(serde_json::from_value::<ApiError>(value).unwrap(), exists);
+    }
+
+    #[test]
+    fn unknown_codes_from_a_newer_server_still_parse() {
+        let err: ApiError = serde_json::from_str(r#"{"code":"brand_new","message":"x"}"#).unwrap();
+        assert_eq!(err.code, ErrorCode::Unknown);
+    }
+
+    #[test]
+    fn sign_in_again_codes() {
+        assert!(ErrorCode::RefreshReused.requires_sign_in());
+        assert!(ErrorCode::UserDisabled.requires_sign_in());
+        assert!(!ErrorCode::Unauthorized.requires_sign_in());
+        assert!(!ErrorCode::Throttled.requires_sign_in());
+    }
+}
diff --git a/crates/server-api/src/lib.rs b/crates/server-api/src/lib.rs
new file mode 100644
index 0000000..54042e6
--- /dev/null
+++ b/crates/server-api/src/lib.rs
@@ -0,0 +1,27 @@
+//! Wire types of the Halo server's `/api/v1`, shared by `halo-server` and the
+//! client (`sync-http`). serde only, no logic.
+//!
+//! Binary fields (public keys, wrapped keys, envelopes) travel as unpadded
+//! base64url strings through [`Blob`]. Times are Unix seconds.
+#![forbid(unsafe_code)]
+
+mod auth;
+mod blob;
+mod error;
+mod stream;
+mod vaults;
+mod version;
+
+pub use auth::{
+    ChangePasswordRequest, DeviceInfo, InviteInfo, KeyPair, PassphraseUpdate, RefreshRequest,
+    RefreshResponse, SessionSettings, SignInRequest, SignInResponse,
+};
+pub use blob::Blob;
+pub use error::{ApiError, ErrorCode};
+pub use stream::{SignOutReason, StreamAuth, StreamEvent};
+pub use vaults::{
+    ChangesQuery, ChangesResponse, CreateVaultRequest, Grant, PushRequest, PushResponse,
+    PushResult, RecordIn, RecordOut, Role, Scope, VaultList, VaultSummary, MAX_BATCH_RECORDS,
+    MAX_BODY_BYTES, MAX_CHANGES_LIMIT,
+};
+pub use version::{ApiVersion, API_VERSION, API_VERSION_HEADER};
diff --git a/crates/server-api/src/stream.rs b/crates/server-api/src/stream.rs
new file mode 100644
index 0000000..89084b5
--- /dev/null
+++ b/crates/server-api/src/stream.rs
@@ -0,0 +1,96 @@
+use std::fmt;
+
+use serde::{Deserialize, Serialize};
+use uuid::Uuid;
+
+/// The first (text) message a client sends on `GET /stream`.
+#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct StreamAuth {
+    /// A current access token.
+    pub access: String,
+}
+
+impl fmt::Debug for StreamAuth {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.write_str("StreamAuth { access: <redacted> }")
+    }
+}
+
+/// Server → client text messages on `GET /stream`.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+#[serde(untagged)]
+pub enum StreamEvent {
+    /// `{ "changed": vault_id, "seq": n }`: pull `/changes`.
+    Changed { changed: Uuid, seq: u64 },
+    /// `{ "vault_gone": vault_id }`: the vault was deleted or access removed.
+    VaultGone { vault_gone: Uuid },
+    /// `{ "signed_out": reason }`: the server closes the socket next.
+    SignedOut { signed_out: SignOutReason },
+    /// `{ "ready": true }`: the access token was accepted and pokes follow.
+    Ready { ready: bool },
+}
+
+/// Why the server signed a device out of the stream.
+#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
+#[serde(rename_all = "snake_case")]
+pub enum SignOutReason {
+    /// The device signed out, or an admin revoked it, or its refresh token was reused.
+    Revoked,
+    /// The account was disabled.
+    Disabled,
+    /// The account was deleted or its invite re-issued.
+    Deleted,
+    /// The first message didn't carry a valid access token.
+    InvalidToken,
+    #[serde(other)]
+    Unknown,
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use serde_json::json;
+
+    #[test]
+    fn events_use_the_spec_shapes() {
+        let id = Uuid::from_u128(5);
+        let cases = [
+            (
+                StreamEvent::Changed {
+                    changed: id,
+                    seq: 9,
+                },
+                json!({ "changed": id, "seq": 9 }),
+            ),
+            (
+                StreamEvent::VaultGone { vault_gone: id },
+                json!({ "vault_gone": id }),
+            ),
+            (
+                StreamEvent::SignedOut {
+                    signed_out: SignOutReason::Revoked,
+                },
+                json!({ "signed_out": "revoked" }),
+            ),
+            (StreamEvent::Ready { ready: true }, json!({ "ready": true })),
+        ];
+        for (event, wire) in cases {
+            assert_eq!(serde_json::to_value(&event).unwrap(), wire);
+            assert_eq!(serde_json::from_value::<StreamEvent>(wire).unwrap(), event);
+        }
+    }
+
+    #[test]
+    fn unknown_reasons_parse_and_auth_redacts() {
+        let event: StreamEvent = serde_json::from_value(json!({ "signed_out": "later" })).unwrap();
+        assert_eq!(
+            event,
+            StreamEvent::SignedOut {
+                signed_out: SignOutReason::Unknown
+            }
+        );
+        let auth: StreamAuth = serde_json::from_value(json!({ "access": "tok" })).unwrap();
+        assert_eq!(auth.access, "tok");
+        assert!(!format!("{auth:?}").contains("tok"));
+    }
+}
diff --git a/crates/server-api/src/vaults.rs b/crates/server-api/src/vaults.rs
new file mode 100644
index 0000000..d9f19fd
--- /dev/null
+++ b/crates/server-api/src/vaults.rs
@@ -0,0 +1,247 @@
+use serde::{Deserialize, Serialize};
+use uuid::Uuid;
+
+use crate::Blob;
+
+/// Largest request body the server accepts (413 above it).
+pub const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
+/// Most records in one `POST /vaults/{v}/records`.
+pub const MAX_BATCH_RECORDS: usize = 200;
+/// Largest `limit` for `GET /vaults/{v}/changes` (larger values are clamped).
+pub const MAX_CHANGES_LIMIT: u32 = 500;
+
+/// A member's role in a vault. Slice 2 only creates `Manager` (the owner).
+#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
+#[serde(rename_all = "snake_case")]
+pub enum Role {
+    Viewer,
+    Editor,
+    Manager,
+}
+
+impl Role {
+    pub fn can_write(self) -> bool {
+        matches!(self, Role::Editor | Role::Manager)
+    }
+}
+
+/// Which credentials a member gets. Slice 2 only creates `All`.
+/// Wire form: `"all"`, `"none"` or `{ "selected": [record ids] }`.
+#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
+#[serde(rename_all = "snake_case")]
+pub enum Scope {
+    All,
+    None,
+    Selected(Vec<String>),
+}
+
+/// The caller's grant on a vault.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct Grant {
+    pub role: Role,
+    pub scope: Scope,
+    /// The vault key sealed to the member's X25519 public key.
+    pub wrapped_vk: Blob,
+}
+
+/// One entry of `GET /vaults`.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct VaultSummary {
+    pub id: Uuid,
+    pub owner_id: Uuid,
+    pub created_at: i64,
+    pub grant: Grant,
+}
+
+/// `GET /vaults` → 200.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct VaultList {
+    pub vaults: Vec<VaultSummary>,
+}
+
+/// `POST /vaults` → 201 with the new [`VaultSummary`]. The id may be one of
+/// the caller's own deleted vaults (it is re-created, its `seq` carrying on).
+/// 409 `vault_exists` (with the caller's [`VaultSummary`] in the error's
+/// `vault`) if the caller already has this live vault; 409
+/// `vault_id_unavailable` if the id is anyone else's.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct CreateVaultRequest {
+    pub id: Uuid,
+    pub wrapped_vk: Blob,
+}
+
+/// Query of `GET /vaults/{v}/changes`. `cursor` defaults to 0 (everything),
+/// `limit` to [`MAX_CHANGES_LIMIT`].
+#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
+pub struct ChangesQuery {
+    #[serde(default, skip_serializing_if = "Option::is_none")]
+    pub cursor: Option<u64>,
+    #[serde(default, skip_serializing_if = "Option::is_none")]
+    pub limit: Option<u32>,
+}
+
+/// A stored record as the server returns it. A tombstone has `deleted: true`
+/// and whatever envelope the deleting client sent (usually empty).
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct RecordOut {
+    pub id: String,
+    pub rtype: String,
+    pub schema: u32,
+    /// Per-vault, strictly increasing; the engine's opaque `version`.
+    pub seq: u64,
+    pub envelope: Blob,
+    pub deleted: bool,
+}
+
+/// `GET /vaults/{v}/changes` → 200: records with `seq > cursor`, ascending.
+/// A `cursor` above `head` is refused with 409 `cursor_ahead` (the server
+/// went back to a backup): the client resets its cursor to 0.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct ChangesResponse {
+    pub records: Vec<RecordOut>,
+    /// Pass as `cursor` next time (the last record's `seq`, or the old cursor).
+    pub next_cursor: u64,
+    /// More records wait past `next_cursor`.
+    pub more: bool,
+    /// The vault's latest `seq` (0 if it never had a record).
+    pub head: u64,
+}
+
+/// One record of a push. `base_seq` is the `seq` the client last saw, 0 for a
+/// record it believes is new.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct RecordIn {
+    pub id: String,
+    pub rtype: String,
+    pub schema: u32,
+    pub base_seq: u64,
+    pub envelope: Blob,
+    #[serde(default)]
+    pub deleted: bool,
+}
+
+/// `POST /vaults/{v}/records`.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct PushRequest {
+    pub records: Vec<RecordIn>,
+}
+
+/// Outcome for one pushed record.
+/// Wire form: `{ "result": "ok", "id", "seq" }` or
+/// `{ "result": "conflict", "id", "server": RecordOut }`.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+#[serde(tag = "result", rename_all = "snake_case")]
+pub enum PushResult {
+    Ok { id: String, seq: u64 },
+    Conflict { id: String, server: RecordOut },
+}
+
+/// `POST /vaults/{v}/records` → 200: one result per record, in request order.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct PushResponse {
+    pub results: Vec<PushResult>,
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use serde_json::json;
+
+    fn record() -> RecordOut {
+        RecordOut {
+            id: "host-1".into(),
+            rtype: "host".into(),
+            schema: 1,
+            seq: 7,
+            envelope: Blob(vec![1, 2, 3]),
+            deleted: false,
+        }
+    }
+
+    #[test]
+    fn grants_and_vault_list_round_trip() {
+        let list = VaultList {
+            vaults: vec![VaultSummary {
+                id: Uuid::from_u128(9),
+                owner_id: Uuid::from_u128(3),
+                created_at: 10,
+                grant: Grant {
+                    role: Role::Manager,
+                    scope: Scope::All,
+                    wrapped_vk: Blob(vec![7; 8]),
+                },
+            }],
+        };
+        let value = serde_json::to_value(&list).unwrap();
+        assert_eq!(value["vaults"][0]["grant"]["role"], json!("manager"));
+        assert_eq!(value["vaults"][0]["grant"]["scope"], json!("all"));
+        assert_eq!(serde_json::from_value::<VaultList>(value).unwrap(), list);
+    }
+
+    #[test]
+    fn scopes_have_a_stable_wire_form() {
+        assert_eq!(serde_json::to_value(Scope::None).unwrap(), json!("none"));
+        assert_eq!(
+            serde_json::to_value(Scope::Selected(vec!["c1".into()])).unwrap(),
+            json!({ "selected": ["c1"] })
+        );
+        assert!(Role::Editor.can_write() && !Role::Viewer.can_write());
+    }
+
+    #[test]
+    fn changes_query_and_response() {
+        let q: ChangesQuery = serde_json::from_value(json!({})).unwrap();
+        assert_eq!(q, ChangesQuery::default());
+        let resp = ChangesResponse {
+            records: vec![record()],
+            next_cursor: 7,
+            more: true,
+            head: 12,
+        };
+        let text = serde_json::to_string(&resp).unwrap();
+        assert!(text.contains("\"envelope\":\"AQID\""));
+        assert!(text.contains("\"head\":12"));
+        assert_eq!(
+            serde_json::from_str::<ChangesResponse>(&text).unwrap(),
+            resp
+        );
+    }
+
+    #[test]
+    fn push_round_trips_with_tagged_results() {
+        let req: PushRequest = serde_json::from_value(json!({ "records": [
+            { "id": "h", "rtype": "host", "schema": 1, "base_seq": 0, "envelope": "AQ" }
+        ]}))
+        .unwrap();
+        assert!(!req.records[0].deleted);
+        let resp = PushResponse {
+            results: vec![
+                PushResult::Ok {
+                    id: "a".into(),
+                    seq: 4,
+                },
+                PushResult::Conflict {
+                    id: "host-1".into(),
+                    server: record(),
+                },
+            ],
+        };
+        let value = serde_json::to_value(&resp).unwrap();
+        assert_eq!(
+            value["results"][0],
+            json!({ "result": "ok", "id": "a", "seq": 4 })
+        );
+        assert_eq!(value["results"][1]["result"], json!("conflict"));
+        assert_eq!(value["results"][1]["server"]["seq"], json!(7));
+        assert_eq!(serde_json::from_value::<PushResponse>(value).unwrap(), resp);
+        let create = CreateVaultRequest {
+            id: Uuid::from_u128(1),
+            wrapped_vk: Blob(vec![1]),
+        };
+        let text = serde_json::to_string(&create).unwrap();
+        assert_eq!(
+            serde_json::from_str::<CreateVaultRequest>(&text).unwrap(),
+            create
+        );
+    }
+}
diff --git a/crates/server-api/src/version.rs b/crates/server-api/src/version.rs
new file mode 100644
index 0000000..579bee2
--- /dev/null
+++ b/crates/server-api/src/version.rs
@@ -0,0 +1,69 @@
+use std::fmt;
+use std::str::FromStr;
+
+/// Response header carrying the server's [`API_VERSION`] on every response.
+pub const API_VERSION_HEADER: &str = "Halo-Api";
+
+/// The API version this crate describes. A client seeing a newer `major`
+/// pauses sync; a newer `minor` is compatible.
+pub const API_VERSION: ApiVersion = ApiVersion { major: 1, minor: 0 };
+
+/// `major.minor`, as sent in the `Halo-Api` header.
+#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
+pub struct ApiVersion {
+    pub major: u16,
+    pub minor: u16,
+}
+
+impl ApiVersion {
+    /// True when a client built against `self` can talk to a server at `server`.
+    pub fn is_compatible_with(self, server: ApiVersion) -> bool {
+        server.major == self.major
+    }
+}
+
+impl fmt::Display for ApiVersion {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        write!(f, "{}.{}", self.major, self.minor)
+    }
+}
+
+impl FromStr for ApiVersion {
+    type Err = ();
+
+    fn from_str(s: &str) -> Result<Self, ()> {
+        let (major, minor) = s.trim().split_once('.').ok_or(())?;
+        Ok(ApiVersion {
+            major: major.parse().map_err(|_| ())?,
+            minor: minor.parse().map_err(|_| ())?,
+        })
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn version_round_trips_through_its_header_text() {
+        assert_eq!(API_VERSION.to_string(), "1.0");
+        assert_eq!("1.0".parse::<ApiVersion>(), Ok(API_VERSION));
+        assert_eq!(
+            " 2.13 ".parse::<ApiVersion>(),
+            Ok(ApiVersion {
+                major: 2,
+                minor: 13
+            })
+        );
+        assert!("1".parse::<ApiVersion>().is_err());
+        assert!("a.b".parse::<ApiVersion>().is_err());
+    }
+
+    #[test]
+    fn only_a_different_major_is_incompatible() {
+        let newer_minor = ApiVersion { major: 1, minor: 7 };
+        let newer_major = ApiVersion { major: 2, minor: 0 };
+        assert!(API_VERSION.is_compatible_with(newer_minor));
+        assert!(!API_VERSION.is_compatible_with(newer_major));
+    }
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A Cargo.lock Cargo.toml crates/server-api/Cargo.toml crates/server-api/src/auth.rs crates/server-api/src/blob.rs crates/server-api/src/error.rs crates/server-api/src/lib.rs crates/server-api/src/stream.rs crates/server-api/src/vaults.rs crates/server-api/src/version.rs
git commit -m "$(cat <<'MSG'
feat(server): add halo-server-api wire types

Request, response and WebSocket message types for /api/v1, the stable
error codes, API_VERSION and the Halo-Api header name.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 2: feat(server): add halo-server-auth

**Files:**
- Modify: `Cargo.lock`
- Modify: `Cargo.toml`
- Create: `crates/server-auth/Cargo.toml`
- Create: `crates/server-auth/src/error.rs`
- Create: `crates/server-auth/src/identity.rs`
- Create: `crates/server-auth/src/lib.rs`
- Create: `crates/server-auth/src/password.rs`
- Create: `crates/server-auth/src/throttle.rs`
- Create: `crates/server-auth/src/token.rs`
- Create: `crates/server-auth/src/totp.rs`

**Interfaces:**
- Consumes: argon2, rand, sha2, data-encoding, thiserror, zeroize (workspace) plus new workspace deps hmac 0.12 and sha1 0.10 (both already in Cargo.lock). Produces crate halo-server-auth (crates/server-auth, feature test-support): AuthError{WeakPassword{min},PasswordTooLong,Hash(String),InvalidSecret}; check_password_strength(&str) -> Result<(), AuthError> (MIN_PASSWORD_LEN 8 chars, MAX_PASSWORD_LEN 1024 bytes); PasswordParams{m_cost_kib,t_cost,p_cost} with DEFAULT (19 MiB, t2, p1) and INSECURE_FOR_TESTS (cfg test or feature test-support); PasswordHasher::new(PasswordParams) -> Result<Self>, .hash(&str) -> Result<String> (argon2id PHC), .verify(&str, phc) -> bool, .verify_dummy(&str) -> bool (timing equaliser); TOTP: TOTP_STEP_SECS 30, TOTP_DIGITS 6, TOTP_SECRET_BYTES 20, TotpSecret::{generate, from_bytes(Vec<u8>), as_bytes, to_base32, from_base32}, hotp(secret,counter,digits) -> u32, totp_at(secret, unix_secs:u64) -> u32, verify_totp(secret, code:&str, unix_secs:u64) -> bool (±1 step), otpauth_uri(issuer, account, &TotpSecret) -> String; tokens: TOKEN_BYTES 32, new_token() -> NewToken{token:String, hash:TokenHash}, hash_token(&str) -> TokenHash([u8;32]; as_bytes, from_slice), INVITE_TTL_SECS (7 days), invite_is_usable(expires_at, used_at:Option<i64>, now) -> bool; throttle: ThrottleState{failures:u32, locked_until:i64}, ThrottlePolicy::{Backoff{free,cap_secs,forget_after_secs}, Lockout{after,lock_secs,forget_after_secs}} with check(state, now) -> Result<(), u64 retry_secs> and record_failure(state, now) -> ThrottleState, SIGN_IN_BACKOFF (3 free, 2^n s, cap 300, forget after 1 h), TOTP_LOCKOUT (5 → 900 s, forget after 15 min); identity: trait IdentitySource: Send+Sync { fn name(&self) -> &'static str; fn verify(&self, stored: Option<StoredCredentials<'_>>, password:&str, totp:&str, now_unix:i64) -> Verdict }, StoredCredentials{password_hash:Option<&str>, totp_secret:Option<&[u8]>}, Verdict{Ok,WrongPassword,WrongTotp}, Local::new(PasswordHasher) / .hasher(). After review: verify_totp(secret, code, unix_secs) -> Option<u64> (the matched step, newest of the ±1 window; was bool); StoredCredentials gains totp_last_step: Option<u64> and Local::verify refuses a code whose step isn't newer (RFC 6238 §5.2); Verdict::Ok is now Verdict::Ok { totp_step: u64 }; ThrottlePolicy::check_pending(state, pending: u32, now) -> Result<(), u64 retry_secs> counts attempts in flight as failures.

**Tests:** 23 unit tests: RFC 6238 Appendix B SHA-1 vectors (8 digits via hotp and their 6-digit truncation via totp_at) and RFC 4226 HOTP vectors; verify_totp accepts the current and ±1 step only, rejects malformed or 5/7-digit codes and needs leading zeros; TOTP secrets round-trip through base32 (typed lower-case with spaces) and the otpauth URI is percent-escaped; argon2id hashes are salted PHC strings that verify, reject wrong passwords and malformed hashes, verify with the params stored in the hash, and dummy verify always fails; strength rules (8 chars, 1024 bytes); tokens are 32 random bytes in base64url whose hash is SHA-256 of the text; invites are usable once and only before expiry; the backoff sequence is exactly 0,0,0,2,4,...,256,300, check reports the remaining wait, old failures are forgotten, 5 wrong TOTP codes lock for exactly 900 s and the count restarts; Local requires both factors, and unknown, unfinished or TOTP-less accounts fail; IdentitySource is object safe. After review: 25 unit tests (1089 total): verify_totp returns the matched step (±1 window) or None; new a_code_works_once (a code of the last used step or older is WrongTotp, the next step's code is Ok with its step); new pending_attempts_count_as_failures (3 in flight still allow a 4th backoff attempt, 4 lock for 2 s; 4 TOTP attempts allow a 5th, 5 lock for 900 s).

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 97ad50c..093d70c 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1741,6 +1741,20 @@ dependencies = [
  "uuid",
 ]
 
+[[package]]
+name = "halo-server-auth"
+version = "0.1.0"
+dependencies = [
+ "argon2 0.5.3",
+ "data-encoding",
+ "hmac 0.12.1",
+ "rand 0.8.8",
+ "sha1 0.10.7",
+ "sha2 0.10.9",
+ "thiserror 2.0.21",
+ "zeroize",
+]
+
 [[package]]
 name = "halo-session"
 version = "0.1.0"
diff --git a/Cargo.toml b/Cargo.toml
index 9a383e4..93e2919 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -22,6 +22,7 @@ members = [
     "crates/session",
     "crates/ffi",
     "crates/server-api",
+    "crates/server-auth",
 ]
 
 [workspace.package]
@@ -51,6 +52,7 @@ halo-proxmox-testserver = { path = "crates/proxmox-testserver" }
 halo-pikvm-testserver = { path = "crates/pikvm-testserver" }
 halo-session = { path = "crates/session" }
 halo-server-api = { path = "crates/server-api" }
+halo-server-auth = { path = "crates/server-auth" }
 uniffi = { version = "0.32", features = ["cli"] }
 serde = { version = "1", features = ["derive"] }
 serde_json = "1"
@@ -64,6 +66,8 @@ data-encoding = "2"
 unicode-normalization = "0.1"
 sha2 = "0.10"
 hkdf = "0.12"
+hmac = "0.12"
+sha1 = "0.10"
 rusqlite = { version = "0.32", features = ["bundled", "backup", "uuid"] }
 proptest = "1"
 tempfile = "3"
diff --git a/crates/server-auth/Cargo.toml b/crates/server-auth/Cargo.toml
new file mode 100644
index 0000000..8cc5c71
--- /dev/null
+++ b/crates/server-auth/Cargo.toml
@@ -0,0 +1,23 @@
+[package]
+name = "halo-server-auth"
+version.workspace = true
+edition.workspace = true
+rust-version.workspace = true
+publish.workspace = true
+
+[dependencies]
+argon2.workspace = true
+rand.workspace = true
+sha2.workspace = true
+hmac.workspace = true
+sha1.workspace = true
+data-encoding.workspace = true
+thiserror.workspace = true
+zeroize.workspace = true
+
+[features]
+# Exposes PasswordParams::INSECURE_FOR_TESTS. Never enable in a shipped server.
+test-support = []
+
+[lints]
+workspace = true
diff --git a/crates/server-auth/src/error.rs b/crates/server-auth/src/error.rs
new file mode 100644
index 0000000..9b2d34d
--- /dev/null
+++ b/crates/server-auth/src/error.rs
@@ -0,0 +1,11 @@
+#[derive(Debug, thiserror::Error, PartialEq, Eq)]
+pub enum AuthError {
+    #[error("passwords need at least {min} characters")]
+    WeakPassword { min: usize },
+    #[error("password is too long")]
+    PasswordTooLong,
+    #[error("password hashing failed: {0}")]
+    Hash(String),
+    #[error("not a valid TOTP secret")]
+    InvalidSecret,
+}
diff --git a/crates/server-auth/src/identity.rs b/crates/server-auth/src/identity.rs
new file mode 100644
index 0000000..f734f3c
--- /dev/null
+++ b/crates/server-auth/src/identity.rs
@@ -0,0 +1,202 @@
+use crate::{verify_totp, PasswordHasher};
+
+/// What the server stores for a local account. `None` fields mean "not set
+/// yet" (an invited user who hasn't finished, or a re-issued invite).
+#[derive(Clone, Copy)]
+pub struct StoredCredentials<'a> {
+    pub password_hash: Option<&'a str>,
+    pub totp_secret: Option<&'a [u8]>,
+    /// The TOTP step of the last accepted code; a code must be newer.
+    pub totp_last_step: Option<u64>,
+}
+
+/// The outcome of a password + TOTP check.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum Verdict {
+    /// Both factors are right. The caller records `totp_step` as the
+    /// account's last accepted step (only if it is still newer than the
+    /// stored one, so two requests can't both use one code).
+    Ok { totp_step: u64 },
+    /// Unknown user, no password set yet, or a wrong password.
+    WrongPassword,
+    /// The password was right, the TOTP code wasn't (or was already used).
+    WrongTotp,
+}
+
+/// Where accounts are verified. Slice 2 has only [`Local`]; LDAP arrives in
+/// slice 4 behind the same trait.
+pub trait IdentitySource: Send + Sync {
+    /// Short name for logs and the admin UI, e.g. `"local"`.
+    fn name(&self) -> &'static str;
+
+    /// Checks a sign-in. `stored` is `None` for an unknown username; the
+    /// implementation still spends the time of a real check.
+    fn verify(
+        &self,
+        stored: Option<StoredCredentials<'_>>,
+        password: &str,
+        totp: &str,
+        now_unix: i64,
+    ) -> Verdict;
+}
+
+/// Local accounts: argon2id password and a TOTP secret, both required.
+#[derive(Debug, Clone)]
+pub struct Local {
+    hasher: PasswordHasher,
+}
+
+impl Local {
+    pub fn new(hasher: PasswordHasher) -> Self {
+        Local { hasher }
+    }
+
+    pub fn hasher(&self) -> &PasswordHasher {
+        &self.hasher
+    }
+}
+
+impl IdentitySource for Local {
+    fn name(&self) -> &'static str {
+        "local"
+    }
+
+    fn verify(
+        &self,
+        stored: Option<StoredCredentials<'_>>,
+        password: &str,
+        totp: &str,
+        now_unix: i64,
+    ) -> Verdict {
+        let Some(StoredCredentials {
+            password_hash: Some(hash),
+            totp_secret,
+            totp_last_step,
+        }) = stored
+        else {
+            self.hasher.verify_dummy(password);
+            return Verdict::WrongPassword;
+        };
+        if !self.hasher.verify(password, hash) {
+            return Verdict::WrongPassword;
+        }
+        let now = u64::try_from(now_unix).unwrap_or(0);
+        // A password without TOTP can't happen through the invite flow;
+        // refuse rather than let it sign in with one factor.
+        let step = totp_secret.and_then(|secret| verify_totp(secret, totp, now));
+        match step {
+            Some(step) if totp_last_step.is_none_or(|last| step > last) => {
+                Verdict::Ok { totp_step: step }
+            }
+            _ => Verdict::WrongTotp,
+        }
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::{totp_at, PasswordParams, TotpSecret};
+
+    fn local() -> Local {
+        Local::new(PasswordHasher::new(PasswordParams::INSECURE_FOR_TESTS).unwrap())
+    }
+
+    #[test]
+    fn local_needs_both_factors() {
+        let local = local();
+        assert_eq!(local.name(), "local");
+        let hash = local.hasher().hash("password-1").unwrap();
+        let secret = TotpSecret::generate();
+        let now = 1_700_000_000i64;
+        let code = format!("{:06}", totp_at(secret.as_bytes(), now as u64));
+        let stored = StoredCredentials {
+            password_hash: Some(&hash),
+            totp_secret: Some(secret.as_bytes()),
+            totp_last_step: None,
+        };
+        let step = now as u64 / 30;
+        assert_eq!(
+            local.verify(Some(stored), "password-1", &code, now),
+            Verdict::Ok { totp_step: step }
+        );
+        assert_eq!(
+            local.verify(Some(stored), "password-2", &code, now),
+            Verdict::WrongPassword
+        );
+        let wrong = format!(
+            "{:06}",
+            (totp_at(secret.as_bytes(), now as u64) + 1) % 1_000_000
+        );
+        assert_eq!(
+            local.verify(Some(stored), "password-1", &wrong, now),
+            Verdict::WrongTotp
+        );
+        assert_eq!(
+            local.verify(Some(stored), "password-1", &code, now + 120),
+            Verdict::WrongTotp
+        );
+    }
+
+    #[test]
+    fn a_code_works_once() {
+        let local = local();
+        let hash = local.hasher().hash("password-1").unwrap();
+        let secret = TotpSecret::generate();
+        let now = 1_700_000_000i64;
+        let step = now as u64 / 30;
+        let code = |t: i64| format!("{:06}", totp_at(secret.as_bytes(), t as u64));
+        let after = |last: u64| StoredCredentials {
+            password_hash: Some(&hash),
+            totp_secret: Some(secret.as_bytes()),
+            totp_last_step: Some(last),
+        };
+        // The code of the step already used, or an older one, is refused.
+        assert_eq!(
+            local.verify(Some(after(step)), "password-1", &code(now), now),
+            Verdict::WrongTotp
+        );
+        assert_eq!(
+            local.verify(Some(after(step)), "password-1", &code(now - 30), now),
+            Verdict::WrongTotp
+        );
+        // The next step's code (still inside the window) is accepted.
+        assert_eq!(
+            local.verify(Some(after(step)), "password-1", &code(now + 30), now),
+            Verdict::Ok {
+                totp_step: step + 1
+            }
+        );
+    }
+
+    #[test]
+    fn unknown_or_unfinished_accounts_fail_as_wrong_password() {
+        let local = local();
+        assert_eq!(local.verify(None, "x", "000000", 0), Verdict::WrongPassword);
+        let unfinished = StoredCredentials {
+            password_hash: None,
+            totp_secret: None,
+            totp_last_step: None,
+        };
+        assert_eq!(
+            local.verify(Some(unfinished), "x", "000000", 0),
+            Verdict::WrongPassword
+        );
+        let hash = local.hasher().hash("password-1").unwrap();
+        let no_totp = StoredCredentials {
+            password_hash: Some(&hash),
+            totp_secret: None,
+            totp_last_step: None,
+        };
+        assert_eq!(
+            local.verify(Some(no_totp), "password-1", "000000", 0),
+            Verdict::WrongTotp
+        );
+    }
+
+    #[test]
+    fn identity_source_is_object_safe() {
+        let source: Box<dyn IdentitySource> = Box::new(local());
+        assert_eq!(source.name(), "local");
+    }
+}
diff --git a/crates/server-auth/src/lib.rs b/crates/server-auth/src/lib.rs
new file mode 100644
index 0000000..27ea444
--- /dev/null
+++ b/crates/server-auth/src/lib.rs
@@ -0,0 +1,28 @@
+//! Account checks for the Halo server: argon2id password hashes, TOTP
+//! (RFC 6238), opaque tokens stored as SHA-256 hashes, sign-in throttling
+//! policy, and the [`IdentitySource`] trait with its [`Local`] implementation.
+//!
+//! Everything here is pure: no database, no clock. Callers pass `now` (Unix
+//! seconds) in.
+#![forbid(unsafe_code)]
+
+mod error;
+mod identity;
+mod password;
+mod throttle;
+mod token;
+mod totp;
+
+pub use error::AuthError;
+pub use identity::{IdentitySource, Local, StoredCredentials, Verdict};
+pub use password::{
+    check_password_strength, PasswordHasher, PasswordParams, MAX_PASSWORD_LEN, MIN_PASSWORD_LEN,
+};
+pub use throttle::{ThrottlePolicy, ThrottleState, SIGN_IN_BACKOFF, TOTP_LOCKOUT};
+pub use token::{
+    hash_token, invite_is_usable, new_token, NewToken, TokenHash, INVITE_TTL_SECS, TOKEN_BYTES,
+};
+pub use totp::{
+    hotp, otpauth_uri, totp_at, verify_totp, TotpSecret, TOTP_DIGITS, TOTP_SECRET_BYTES,
+    TOTP_STEP_SECS,
+};
diff --git a/crates/server-auth/src/password.rs b/crates/server-auth/src/password.rs
new file mode 100644
index 0000000..8e42078
--- /dev/null
+++ b/crates/server-auth/src/password.rs
@@ -0,0 +1,176 @@
+use argon2::password_hash::{PasswordHash, PasswordHasher as _, PasswordVerifier, SaltString};
+use argon2::{Algorithm, Argon2, Params, Version};
+use rand::rngs::OsRng;
+
+use crate::AuthError;
+
+pub const MIN_PASSWORD_LEN: usize = 8;
+pub const MAX_PASSWORD_LEN: usize = 1024;
+
+/// Refuses passwords shorter than [`MIN_PASSWORD_LEN`] characters or longer
+/// than [`MAX_PASSWORD_LEN`] bytes.
+pub fn check_password_strength(password: &str) -> Result<(), AuthError> {
+    if password.chars().count() < MIN_PASSWORD_LEN {
+        return Err(AuthError::WeakPassword {
+            min: MIN_PASSWORD_LEN,
+        });
+    }
+    if password.len() > MAX_PASSWORD_LEN {
+        return Err(AuthError::PasswordTooLong);
+    }
+    Ok(())
+}
+
+/// argon2id cost for new hashes. Verification always uses the parameters
+/// stored in the hash itself.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub struct PasswordParams {
+    pub m_cost_kib: u32,
+    pub t_cost: u32,
+    pub p_cost: u32,
+}
+
+impl PasswordParams {
+    /// OWASP's argon2id baseline: 19 MiB, 2 passes, 1 lane.
+    pub const DEFAULT: PasswordParams = PasswordParams {
+        m_cost_kib: 19 * 1024,
+        t_cost: 2,
+        p_cost: 1,
+    };
+
+    /// Cheap parameters so API tests can sign in many times.
+    #[cfg(any(test, feature = "test-support"))]
+    pub const INSECURE_FOR_TESTS: PasswordParams = PasswordParams {
+        m_cost_kib: 64,
+        t_cost: 1,
+        p_cost: 1,
+    };
+}
+
+impl Default for PasswordParams {
+    fn default() -> Self {
+        PasswordParams::DEFAULT
+    }
+}
+
+/// Hashes and verifies passwords as argon2id PHC strings.
+#[derive(Debug, Clone)]
+pub struct PasswordHasher {
+    params: PasswordParams,
+    /// Verified against when the user doesn't exist, so timing doesn't tell.
+    dummy: String,
+}
+
+impl PasswordHasher {
+    pub fn new(params: PasswordParams) -> Result<Self, AuthError> {
+        let mut hasher = PasswordHasher {
+            params,
+            dummy: String::new(),
+        };
+        hasher.dummy = hasher.hash("halo-dummy-password")?;
+        Ok(hasher)
+    }
+
+    pub fn params(&self) -> PasswordParams {
+        self.params
+    }
+
+    fn argon(&self) -> Result<Argon2<'static>, AuthError> {
+        let params = Params::new(
+            self.params.m_cost_kib,
+            self.params.t_cost,
+            self.params.p_cost,
+            None,
+        )
+        .map_err(|e| AuthError::Hash(e.to_string()))?;
+        Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
+    }
+
+    /// A PHC string (`$argon2id$v=19$m=…`) with a fresh random salt.
+    pub fn hash(&self, password: &str) -> Result<String, AuthError> {
+        if password.len() > MAX_PASSWORD_LEN {
+            return Err(AuthError::PasswordTooLong);
+        }
+        let salt = SaltString::generate(&mut OsRng);
+        self.argon()?
+            .hash_password(password.as_bytes(), &salt)
+            .map(|h| h.to_string())
+            .map_err(|e| AuthError::Hash(e.to_string()))
+    }
+
+    /// False for a wrong password and for a malformed hash.
+    pub fn verify(&self, password: &str, phc: &str) -> bool {
+        if password.len() > MAX_PASSWORD_LEN {
+            return false;
+        }
+        let Ok(parsed) = PasswordHash::new(phc) else {
+            return false;
+        };
+        Argon2::default()
+            .verify_password(password.as_bytes(), &parsed)
+            .is_ok()
+    }
+
+    /// Spends the same time as [`verify`](Self::verify) and always fails.
+    pub fn verify_dummy(&self, password: &str) -> bool {
+        let _ = self.verify(password, &self.dummy);
+        false
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    fn hasher() -> PasswordHasher {
+        PasswordHasher::new(PasswordParams::INSECURE_FOR_TESTS).unwrap()
+    }
+
+    #[test]
+    fn hashes_are_argon2id_salted_and_verify() {
+        let h = hasher();
+        let a = h.hash("correct horse").unwrap();
+        let b = h.hash("correct horse").unwrap();
+        assert!(a.starts_with("$argon2id$v=19$m=64,t=1,p=1$"));
+        assert_ne!(a, b, "fresh salt per hash");
+        assert!(h.verify("correct horse", &a));
+        assert!(!h.verify("correct horsf", &a));
+        assert!(!h.verify("correct horse", "not a phc string"));
+    }
+
+    #[test]
+    fn verify_uses_the_parameters_in_the_hash() {
+        let cheap = hasher().hash("pw-123456").unwrap();
+        let default = PasswordHasher {
+            params: PasswordParams::DEFAULT,
+            dummy: String::new(),
+        };
+        assert!(default.verify("pw-123456", &cheap));
+    }
+
+    #[test]
+    fn dummy_verify_always_fails() {
+        let h = hasher();
+        assert!(!h.verify_dummy("halo-dummy-password"));
+    }
+
+    #[test]
+    fn strength_rules() {
+        assert_eq!(
+            check_password_strength("short"),
+            Err(AuthError::WeakPassword { min: 8 })
+        );
+        assert_eq!(
+            check_password_strength("ééééééé"),
+            Err(AuthError::WeakPassword { min: 8 })
+        );
+        assert!(check_password_strength("long enough").is_ok());
+        let huge = "x".repeat(MAX_PASSWORD_LEN + 1);
+        assert_eq!(
+            check_password_strength(&huge),
+            Err(AuthError::PasswordTooLong)
+        );
+        assert_eq!(hasher().hash(&huge), Err(AuthError::PasswordTooLong));
+        assert!(!hasher().verify(&huge, "$argon2id$"));
+    }
+}
diff --git a/crates/server-auth/src/throttle.rs b/crates/server-auth/src/throttle.rs
new file mode 100644
index 0000000..b6da09a
--- /dev/null
+++ b/crates/server-auth/src/throttle.rs
@@ -0,0 +1,211 @@
+//! Throttling as pure functions over a stored `(failures, locked_until)` pair
+//! (the server's `throttle` table) and the current time.
+//!
+//! `locked_until` doubles as "time of the last failure" for failures that
+//! don't lock: those set it to `now`. Failures older than the policy's
+//! `forget_after_secs` (counted from `locked_until`) are forgotten, so a typo
+//! last week doesn't count toward today's backoff. A success clears the row.
+
+/// One throttle row.
+#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
+pub struct ThrottleState {
+    pub failures: u32,
+    /// Unix seconds; attempts before this are refused.
+    pub locked_until: i64,
+}
+
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum ThrottlePolicy {
+    /// The first `free` failures cost nothing; failure `free + n` makes the
+    /// next attempt wait `2^n` seconds, capped at `cap_secs`.
+    Backoff {
+        free: u32,
+        cap_secs: i64,
+        forget_after_secs: i64,
+    },
+    /// `after` failures lock for `lock_secs`, then the count starts again.
+    Lockout {
+        after: u32,
+        lock_secs: i64,
+        forget_after_secs: i64,
+    },
+}
+
+/// Sign-in, invite and admin sign-in, per client IP and per username (§3.5).
+pub const SIGN_IN_BACKOFF: ThrottlePolicy = ThrottlePolicy::Backoff {
+    free: 3,
+    cap_secs: 300,
+    forget_after_secs: 3600,
+};
+
+/// Wrong TOTP codes per username: 5 lock it for 15 minutes (§3.5).
+pub const TOTP_LOCKOUT: ThrottlePolicy = ThrottlePolicy::Lockout {
+    after: 5,
+    lock_secs: 15 * 60,
+    forget_after_secs: 15 * 60,
+};
+
+impl ThrottlePolicy {
+    fn forget_after(self) -> i64 {
+        match self {
+            ThrottlePolicy::Backoff {
+                forget_after_secs, ..
+            }
+            | ThrottlePolicy::Lockout {
+                forget_after_secs, ..
+            } => forget_after_secs,
+        }
+    }
+
+    /// `Err(seconds to wait)` while locked.
+    pub fn check(self, state: ThrottleState, now: i64) -> Result<(), u64> {
+        if state.locked_until > now {
+            Err(u64::try_from(state.locked_until - now).unwrap_or(1))
+        } else {
+            Ok(())
+        }
+    }
+
+    /// Like [`check`](Self::check), counting `pending` attempts still being
+    /// verified as failures, so parallel requests can't each pass a check
+    /// that only the first should have passed.
+    pub fn check_pending(self, state: ThrottleState, pending: u32, now: i64) -> Result<(), u64> {
+        let mut state = state;
+        for _ in 0..pending.min(64) {
+            self.check(state, now)?;
+            state = self.record_failure(state, now);
+        }
+        self.check(state, now)
+    }
+
+    /// The state after one more failure at `now`.
+    pub fn record_failure(self, state: ThrottleState, now: i64) -> ThrottleState {
+        let previous = if state.failures > 0 && now - state.locked_until >= self.forget_after() {
+            0
+        } else {
+            state.failures
+        };
+        let failures = previous.saturating_add(1);
+        match self {
+            ThrottlePolicy::Backoff { free, cap_secs, .. } => {
+                let wait = if failures > free {
+                    let n = failures - free;
+                    if n >= 31 {
+                        cap_secs
+                    } else {
+                        (1i64 << n).min(cap_secs)
+                    }
+                } else {
+                    0
+                };
+                ThrottleState {
+                    failures,
+                    locked_until: now + wait,
+                }
+            }
+            ThrottlePolicy::Lockout {
+                after, lock_secs, ..
+            } => {
+                if failures >= after {
+                    ThrottleState {
+                        failures: 0,
+                        locked_until: now + lock_secs,
+                    }
+                } else {
+                    ThrottleState {
+                        failures,
+                        locked_until: now,
+                    }
+                }
+            }
+        }
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn three_free_failures_then_doubling_waits_capped_at_five_minutes() {
+        let mut state = ThrottleState::default();
+        let now = 1_000;
+        let mut waits = Vec::new();
+        for _ in 0..12 {
+            assert!(SIGN_IN_BACKOFF.check(state, now).is_ok() || state.locked_until > now);
+            state = SIGN_IN_BACKOFF.record_failure(state, now);
+            waits.push(state.locked_until - now);
+        }
+        assert_eq!(waits, [0, 0, 0, 2, 4, 8, 16, 32, 64, 128, 256, 300]);
+    }
+
+    #[test]
+    fn check_reports_the_remaining_wait() {
+        let state = ThrottleState {
+            failures: 5,
+            locked_until: 1_008,
+        };
+        assert_eq!(SIGN_IN_BACKOFF.check(state, 1_000), Err(8));
+        assert_eq!(SIGN_IN_BACKOFF.check(state, 1_007), Err(1));
+        assert_eq!(SIGN_IN_BACKOFF.check(state, 1_008), Ok(()));
+    }
+
+    #[test]
+    fn old_failures_are_forgotten() {
+        let mut state = ThrottleState::default();
+        for _ in 0..5 {
+            state = SIGN_IN_BACKOFF.record_failure(state, 0);
+        }
+        assert_eq!(state.failures, 5);
+        let later = state.locked_until + 3600;
+        let state = SIGN_IN_BACKOFF.record_failure(state, later);
+        assert_eq!(state.failures, 1);
+        assert_eq!(state.locked_until, later);
+    }
+
+    #[test]
+    fn five_wrong_totp_codes_lock_for_fifteen_minutes() {
+        let mut state = ThrottleState::default();
+        for i in 0..4 {
+            state = TOTP_LOCKOUT.record_failure(state, 100 + i);
+            assert!(TOTP_LOCKOUT.check(state, 100 + i).is_ok());
+        }
+        state = TOTP_LOCKOUT.record_failure(state, 104);
+        assert_eq!(TOTP_LOCKOUT.check(state, 104), Err(900));
+        assert_eq!(TOTP_LOCKOUT.check(state, 104 + 899), Err(1));
+        assert!(TOTP_LOCKOUT.check(state, 104 + 900).is_ok());
+        // After the lock the count starts again.
+        let state = TOTP_LOCKOUT.record_failure(state, 104 + 900);
+        assert_eq!(state.failures, 1);
+    }
+
+    #[test]
+    fn pending_attempts_count_as_failures() {
+        let clean = ThrottleState::default();
+        // Three free failures: a fourth attempt may run alongside three.
+        assert!(SIGN_IN_BACKOFF.check_pending(clean, 3, 50).is_ok());
+        assert_eq!(SIGN_IN_BACKOFF.check_pending(clean, 4, 50), Err(2));
+        // Four codes in flight: the fifth may still be tried; a sixth waits.
+        assert!(TOTP_LOCKOUT.check_pending(clean, 4, 50).is_ok());
+        assert_eq!(TOTP_LOCKOUT.check_pending(clean, 5, 50), Err(900));
+        let locked = SIGN_IN_BACKOFF.record_failure(
+            ThrottleState {
+                failures: 3,
+                locked_until: 50,
+            },
+            50,
+        );
+        assert_eq!(SIGN_IN_BACKOFF.check_pending(locked, 0, 50), Err(2));
+    }
+
+    #[test]
+    fn huge_failure_counts_saturate() {
+        let state = ThrottleState {
+            failures: u32::MAX,
+            locked_until: 10,
+        };
+        let next = SIGN_IN_BACKOFF.record_failure(state, 10);
+        assert_eq!(next.failures, u32::MAX);
+        assert_eq!(next.locked_until, 310);
+    }
+}
diff --git a/crates/server-auth/src/token.rs b/crates/server-auth/src/token.rs
new file mode 100644
index 0000000..637521e
--- /dev/null
+++ b/crates/server-auth/src/token.rs
@@ -0,0 +1,115 @@
+//! Opaque bearer tokens (refresh, access, invite, setup, admin session): 32
+//! random bytes as unpadded base64url. Only the SHA-256 hash is stored.
+
+use std::fmt;
+
+use data_encoding::BASE64URL_NOPAD;
+use rand::rngs::OsRng;
+use rand::RngCore;
+use sha2::{Digest, Sha256};
+
+pub const TOKEN_BYTES: usize = 32;
+
+/// Invite links last 7 days.
+pub const INVITE_TTL_SECS: i64 = 7 * 24 * 3600;
+
+/// An invite (or setup token) works once, before it expires.
+pub fn invite_is_usable(expires_at: i64, used_at: Option<i64>, now: i64) -> bool {
+    used_at.is_none() && now < expires_at
+}
+
+/// SHA-256 of a token's text, the only form the server stores.
+#[derive(Clone, Copy, PartialEq, Eq, Hash)]
+pub struct TokenHash(pub [u8; 32]);
+
+impl TokenHash {
+    pub fn as_bytes(&self) -> &[u8] {
+        &self.0
+    }
+
+    /// From a stored BLOB; `None` unless exactly 32 bytes.
+    pub fn from_slice(bytes: &[u8]) -> Option<Self> {
+        <[u8; 32]>::try_from(bytes).ok().map(TokenHash)
+    }
+}
+
+impl fmt::Debug for TokenHash {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.write_str("TokenHash(..)")
+    }
+}
+
+/// A freshly issued token: give `token` to the client, store `hash`.
+#[derive(Clone)]
+pub struct NewToken {
+    pub token: String,
+    pub hash: TokenHash,
+}
+
+impl fmt::Debug for NewToken {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.write_str("NewToken(<redacted>)")
+    }
+}
+
+pub fn new_token() -> NewToken {
+    let mut bytes = [0u8; TOKEN_BYTES];
+    OsRng.fill_bytes(&mut bytes);
+    let token = BASE64URL_NOPAD.encode(&bytes);
+    let hash = hash_token(&token);
+    NewToken { token, hash }
+}
+
+/// Hashes whatever text the client presented; unknown text just finds no row.
+pub fn hash_token(token: &str) -> TokenHash {
+    TokenHash(Sha256::digest(token.as_bytes()).into())
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn tokens_are_32_random_bytes_in_base64url() {
+        let a = new_token();
+        let b = new_token();
+        assert_eq!(a.token.len(), 43);
+        assert_eq!(
+            BASE64URL_NOPAD.decode(a.token.as_bytes()).unwrap().len(),
+            32
+        );
+        assert_ne!(a.token, b.token);
+        assert_eq!(hash_token(&a.token), a.hash);
+        assert_ne!(a.hash, b.hash);
+    }
+
+    #[test]
+    fn hash_is_sha256_of_the_text() {
+        // SHA-256("abc").
+        assert_eq!(
+            data_encoding::HEXLOWER.encode(hash_token("abc").as_bytes()),
+            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
+        );
+        assert!(TokenHash::from_slice(&[0; 31]).is_none());
+        assert_eq!(
+            TokenHash::from_slice(hash_token("abc").as_bytes()),
+            Some(hash_token("abc"))
+        );
+    }
+
+    #[test]
+    fn invites_expire_and_work_once() {
+        let issued = 1_000;
+        let expires = issued + INVITE_TTL_SECS;
+        assert!(invite_is_usable(expires, None, issued));
+        assert!(invite_is_usable(expires, None, expires - 1));
+        assert!(!invite_is_usable(expires, None, expires));
+        assert!(!invite_is_usable(expires, Some(issued + 5), issued + 6));
+    }
+
+    #[test]
+    fn debug_never_shows_the_token() {
+        let t = new_token();
+        assert!(!format!("{t:?}").contains(&t.token));
+    }
+}
diff --git a/crates/server-auth/src/totp.rs b/crates/server-auth/src/totp.rs
new file mode 100644
index 0000000..4117701
--- /dev/null
+++ b/crates/server-auth/src/totp.rs
@@ -0,0 +1,231 @@
+//! RFC 6238 TOTP: HMAC-SHA1, 6 digits, 30-second steps, ±1 step accepted.
+
+use std::fmt;
+
+use data_encoding::BASE32_NOPAD;
+use hmac::{Hmac, Mac};
+use rand::rngs::OsRng;
+use rand::RngCore;
+use sha1::Sha1;
+use zeroize::{Zeroize, ZeroizeOnDrop};
+
+use crate::AuthError;
+
+pub const TOTP_STEP_SECS: u64 = 30;
+pub const TOTP_DIGITS: u32 = 6;
+/// 160 bits, the RFC 4226 recommendation for HMAC-SHA1.
+pub const TOTP_SECRET_BYTES: usize = 20;
+
+/// A TOTP shared secret. Never logged; wiped on drop.
+#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
+pub struct TotpSecret(Vec<u8>);
+
+impl TotpSecret {
+    pub fn generate() -> Self {
+        let mut bytes = vec![0u8; TOTP_SECRET_BYTES];
+        OsRng.fill_bytes(&mut bytes);
+        TotpSecret(bytes)
+    }
+
+    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, AuthError> {
+        if bytes.len() < 10 || bytes.len() > 64 {
+            return Err(AuthError::InvalidSecret);
+        }
+        Ok(TotpSecret(bytes))
+    }
+
+    pub fn as_bytes(&self) -> &[u8] {
+        &self.0
+    }
+
+    /// Unpadded base32, the form authenticator apps take.
+    pub fn to_base32(&self) -> String {
+        BASE32_NOPAD.encode(&self.0)
+    }
+
+    /// Accepts lower case, spaces and padding, as people type them.
+    pub fn from_base32(text: &str) -> Result<Self, AuthError> {
+        let cleaned: String = text
+            .chars()
+            .filter(|c| !c.is_whitespace() && *c != '=')
+            .map(|c| c.to_ascii_uppercase())
+            .collect();
+        let bytes = BASE32_NOPAD
+            .decode(cleaned.as_bytes())
+            .map_err(|_| AuthError::InvalidSecret)?;
+        TotpSecret::from_bytes(bytes)
+    }
+}
+
+impl fmt::Debug for TotpSecret {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.write_str("TotpSecret(<redacted>)")
+    }
+}
+
+/// RFC 4226 HOTP with HMAC-SHA1, truncated to `digits` (≤ 9) decimal digits.
+pub fn hotp(secret: &[u8], counter: u64, digits: u32) -> u32 {
+    // HMAC accepts keys of any length, so this never fails.
+    let Ok(mut mac) = Hmac::<Sha1>::new_from_slice(secret) else {
+        return 0;
+    };
+    mac.update(&counter.to_be_bytes());
+    let hash = mac.finalize().into_bytes();
+    let offset = usize::from(hash[19] & 0x0f);
+    let binary = u32::from_be_bytes([
+        hash[offset] & 0x7f,
+        hash[offset + 1],
+        hash[offset + 2],
+        hash[offset + 3],
+    ]);
+    binary % 10u32.pow(digits.min(9))
+}
+
+/// The 6-digit code for the step containing `unix_secs`.
+pub fn totp_at(secret: &[u8], unix_secs: u64) -> u32 {
+    hotp(secret, unix_secs / TOTP_STEP_SECS, TOTP_DIGITS)
+}
+
+/// The step (`unix_secs / 30`) that `code` (6 ASCII digits, surrounding
+/// spaces ignored) matches: the current step or the one before or after it,
+/// the newest if several do. `None` if none does.
+///
+/// Callers store the step of the last accepted code and refuse a code whose
+/// step isn't newer (RFC 6238 §5.2: a code works once).
+pub fn verify_totp(secret: &[u8], code: &str, unix_secs: u64) -> Option<u64> {
+    let code = code.trim();
+    if code.len() != TOTP_DIGITS as usize || !code.bytes().all(|b| b.is_ascii_digit()) {
+        return None;
+    }
+    let wanted = code.parse::<u32>().ok()?;
+    let step = unix_secs / TOTP_STEP_SECS;
+    let mut matched = None;
+    for candidate in [step.wrapping_sub(1), step, step + 1] {
+        // Check every window so timing doesn't reveal which one matched.
+        if hotp(secret, candidate, TOTP_DIGITS) == wanted {
+            matched = Some(candidate);
+        }
+    }
+    matched
+}
+
+/// `otpauth://totp/Issuer:account?secret=…&issuer=…&algorithm=SHA1&digits=6&period=30`,
+/// the text of the enrolment QR code.
+pub fn otpauth_uri(issuer: &str, account: &str, secret: &TotpSecret) -> String {
+    format!(
+        "otpauth://totp/{}:{}?secret={}&issuer={}&algorithm=SHA1&digits={TOTP_DIGITS}&period={TOTP_STEP_SECS}",
+        percent_encode(issuer),
+        percent_encode(account),
+        secret.to_base32(),
+        percent_encode(issuer),
+    )
+}
+
+fn percent_encode(text: &str) -> String {
+    let mut out = String::with_capacity(text.len());
+    for byte in text.bytes() {
+        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
+            out.push(char::from(byte));
+        } else {
+            out.push_str(&format!("%{byte:02X}"));
+        }
+    }
+    out
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    const RFC_SECRET: &[u8] = b"12345678901234567890";
+
+    #[test]
+    fn rfc6238_sha1_vectors() {
+        // RFC 6238 Appendix B, SHA-1 column (8 digits).
+        let vectors = [
+            (59u64, 94_287_082u32),
+            (1_111_111_109, 7_081_804),
+            (1_111_111_111, 14_050_471),
+            (1_234_567_890, 89_005_924),
+            (2_000_000_000, 69_279_037),
+            (20_000_000_000, 65_353_130),
+        ];
+        for (time, code) in vectors {
+            assert_eq!(hotp(RFC_SECRET, time / 30, 8), code, "T={time}");
+            assert_eq!(totp_at(RFC_SECRET, time), code % 1_000_000, "T={time}");
+        }
+    }
+
+    #[test]
+    fn rfc4226_hotp_vectors() {
+        let expected = [755_224, 287_082, 359_152, 969_429, 338_314];
+        for (counter, code) in expected.into_iter().enumerate() {
+            assert_eq!(hotp(RFC_SECRET, counter as u64, 6), code);
+        }
+    }
+
+    #[test]
+    fn accepts_one_step_either_side_only() {
+        let now = 1_111_111_111;
+        let step = now / 30;
+        let code = |t: u64| format!("{:06}", totp_at(RFC_SECRET, t));
+        assert_eq!(verify_totp(RFC_SECRET, &code(now), now), Some(step));
+        assert_eq!(
+            verify_totp(RFC_SECRET, &code(now - 30), now),
+            Some(step - 1)
+        );
+        assert_eq!(
+            verify_totp(RFC_SECRET, &code(now + 30), now),
+            Some(step + 1)
+        );
+        assert_eq!(verify_totp(RFC_SECRET, &code(now - 60), now), None);
+        assert_eq!(verify_totp(RFC_SECRET, &code(now + 60), now), None);
+        assert_eq!(
+            verify_totp(RFC_SECRET, &format!(" {} ", code(now)), now),
+            Some(step)
+        );
+    }
+
+    #[test]
+    fn malformed_codes_fail() {
+        let now = 59;
+        assert_eq!(verify_totp(RFC_SECRET, "", now), None);
+        assert_eq!(verify_totp(RFC_SECRET, "28708", now), None);
+        assert_eq!(verify_totp(RFC_SECRET, "2870821", now), None);
+        assert_eq!(verify_totp(RFC_SECRET, "+87082", now), None);
+        assert_eq!(verify_totp(RFC_SECRET, "abcdef", now), None);
+    }
+
+    #[test]
+    fn leading_zero_codes_need_all_six_digits() {
+        // T=1111111109 → 081804 in 6 digits.
+        assert!(verify_totp(RFC_SECRET, "081804", 1_111_111_109).is_some());
+        assert_eq!(verify_totp(RFC_SECRET, "81804", 1_111_111_109), None);
+    }
+
+    #[test]
+    fn secrets_round_trip_through_base32() {
+        let secret = TotpSecret::generate();
+        assert_eq!(secret.as_bytes().len(), TOTP_SECRET_BYTES);
+        let text = secret.to_base32();
+        assert_eq!(text.len(), 32);
+        let typed = text.to_lowercase().replace("", " ");
+        assert_eq!(TotpSecret::from_base32(&typed).unwrap(), secret);
+        assert_eq!(TotpSecret::from_base32("!!"), Err(AuthError::InvalidSecret));
+        assert_eq!(
+            TotpSecret::from_bytes(vec![1; 4]),
+            Err(AuthError::InvalidSecret)
+        );
+        assert_eq!(format!("{secret:?}"), "TotpSecret(<redacted>)");
+    }
+
+    #[test]
+    fn otpauth_uri_is_escaped() {
+        let secret = TotpSecret::from_bytes(RFC_SECRET.to_vec()).unwrap();
+        assert_eq!(
+            otpauth_uri("Halo (home)", "ada@lab", &secret),
+            "otpauth://totp/Halo%20%28home%29:ada%40lab?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ\
+             &issuer=Halo%20%28home%29&algorithm=SHA1&digits=6&period=30"
+        );
+    }
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A Cargo.lock Cargo.toml crates/server-auth/Cargo.toml crates/server-auth/src/error.rs crates/server-auth/src/identity.rs crates/server-auth/src/lib.rs crates/server-auth/src/password.rs crates/server-auth/src/throttle.rs crates/server-auth/src/token.rs crates/server-auth/src/totp.rs
git commit -m "$(cat <<'MSG'
feat(server): add halo-server-auth

argon2id password hashing, RFC 6238 TOTP, opaque tokens stored as
SHA-256, the sign-in backoff and TOTP lockout policies as pure
functions, and the IdentitySource trait with its Local implementation.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 3: feat(server): add the halo-server crate with storage and config

**Files:**
- Modify: `Cargo.lock`
- Modify: `Cargo.toml`
- Create: `crates/server/Cargo.toml`
- Create: `crates/server/src/clock.rs`
- Create: `crates/server/src/config.rs`
- Create: `crates/server/src/db.rs`
- Create: `crates/server/src/error.rs`
- Create: `crates/server/src/lib.rs`
- Create: `crates/server/src/main.rs`
- Create: `crates/server/src/store/admin_sessions.rs`
- Create: `crates/server/src/store/devices.rs`
- Create: `crates/server/src/store/invites.rs`
- Create: `crates/server/src/store/keys.rs`
- Create: `crates/server/src/store/mod.rs`
- Create: `crates/server/src/store/records.rs`
- Create: `crates/server/src/store/settings.rs`
- Create: `crates/server/src/store/setup.rs`
- Create: `crates/server/src/store/throttle.rs`
- Create: `crates/server/src/store/users.rs`
- Create: `crates/server/src/store/vaults.rs`

**Interfaces:**
- Consumes: halo-server-api, halo-server-auth (TokenHash, ThrottleState), rusqlite (bundled, backup, uuid), tokio, toml 1 and ipnet 2 (new workspace deps, both already in Cargo.lock). Produces crate halo-server (crates/server; lib halo_server, bin halo-server placeholder; feature test-support; self dev-dependency enabling it): halo_server::VERSION; clock::{Clock trait { fn now(&self) -> i64 }, SystemClock, ManualClock::{new(i64), set, advance}}; config::{Config{public_url (no trailing slash), listen: SocketAddr, trusted_proxies: Vec<IpNet>, backup_keep: u32, backup_hour: u8, tls_cert, tls_key: Option<PathBuf>}, Config::parse(&str), Config::load_or_create(&Path) (writes DEFAULT_CONFIG when missing), Config::is_trusted_proxy(IpAddr), DataDir(pub PathBuf) with db_path()/config_path()/backups_dir(), CONFIG_FILE, DB_FILE, BACKUPS_DIR, DEFAULT_CONFIG}; db::{Db::open(&Path) (WAL, foreign keys, busy 5 s, migrations), Db::run(FnOnce(&mut Connection) -> Result<T,E>) async on spawn_blocking with E: From<StoreError>, Db::run_blocking, Db::path, open_connection, migrate, MIGRATIONS}; StoreError{Sql,Io,TooNew,Migration,InvalidUsername,UsernameTaken,InvalidSetting,Corrupt,Worker}, ConfigError; store::* (sync, over &Connection): users (User{id,username,is_admin,disabled,created_at,has_password,has_totp}, UserSecrets, validate_username, create_user, get_user, find_user_by_name, user_secrets, user_secrets_by_name, list_users, set_credentials, set_password_hash, set_disabled, set_admin, count_admins(enabled_only), delete_user), invites (Invite, create_invite, delete_invites_for, find_invite, mark_invite_used), devices and tokens (Device, TokenOwner, create_device, get_device, list_devices(Option<user>), device_by_refresh, device_by_retired_refresh, rotate_refresh, revoke_device, revoke_user_devices, set_passphrase_at, create_access_token, access_token_owner, purge_expired_access_tokens), keys (StoredKeyPair, get_key_pair, insert_key_pair -> bool, update_passphrase_wrap -> bool), vaults/grants (Vault, GrantRow, VaultStats, create_vault -> bool, get_vault, grant_for, vaults_for_user, vault_members, vaults_owned_by, delete_vault -> Option<members>, vault_stats), records (changes(conn, vault, cursor, limit) -> ChangesResponse, apply_push(conn, vault, &[RecordIn], now) -> PushOutcome{results,last_seq}), settings (ServerSettings{access_ttl_secs:i64, idle_limit_days, passphrase_every_days} + validate/idle_limit_secs/to_api, get_settings, set_settings, DEFAULT_ACCESS_TTL_SECS, ACCESS_TTL_RANGE_SECS, DEFAULT_IDLE_LIMIT_DAYS), throttle rows (get_throttle, put_throttle, clear_throttle), setup tokens (SetupToken, create_setup_token, delete_first_admin_setup_tokens, find_setup_token, mark_setup_token_used), admin sessions (AdminSession{user_id,csrf,expires_at,idle_at}, create/get/touch/delete_admin_session, delete_admin_sessions_for). After review: migration v1 changed in place: users.totp_last_step INTEGER, refresh_history.grace_until INTEGER plus index refresh_history_device; migrate() applies each step in an IMMEDIATE transaction that re-reads user_version (CLI and server can't race); Db is a bounded pool: MAX_CONNECTIONS = 16 open at most, Db::run waits for a slot on an async semaphore before taking a blocking thread, run_blocking blocks while all are lent out (never call it inside another run's closure); UserSecrets gains totp_last_step; set_credentials also clears totp_last_step; accept_totp_step(conn, user_id, step) -> bool (CAS: only a newer step); create_user maps a UNIQUE violation to UsernameTaken; REFRESH_GRACE_SECS = 60; rotate_refresh gives the retired token grace_until = now + 60 and clears every older grace; take_refresh_grace(conn, hash, now) -> Option<device_id> (once, within the grace); replace_current_refresh(conn, device_id, new, ip, now) -> bool (retires the current token without grace); revoke_device keeps refresh_hash (so device_by_refresh finds revoked devices; check revoked_at) and clears grace; purge_stale(conn, now, history_before) -> usize (expired access tokens, refresh history retired before history_before, expired invites, used/expired setup tokens); create_vault -> CreateVault{Created, Recreated, ExistsLive, Unavailable} (the owner's own deleted vault is re-created: deleted_at cleared, created_at = now, new self-grant, seq counter kept); delete_vault keeps the vault_seq row; vault_head(conn, vault) -> u64 (next_seq - 1, 0 if none); changes() fills ChangesResponse.head.

**Tests:** 26 unit tests (in-memory or temp-file SQLite): migrations create all 14 tables, reopen is a no-op, the journal is WAL, a newer schema is refused; 20 concurrent Db::run calls succeed through the pool and idle connections are reused; config defaults equal the written DEFAULT_CONFIG, values are parsed and normalised (trailing slash, single IP as /32), bad URLs/listen/CIDRs/hours/keep/half TLS/unknown keys are refused, a missing file is written and a broken one names config.toml; usernames are validated and unique ignoring case; credentials set/clear, admin counts with and without disabled users, delete cascades to invites and devices; refresh rotation keeps history and refuses a stale old hash; access tokens stop at expiry, on revoke and for disabled users; key pairs insert once and only the passphrase wrap is replaced; vaults get a Manager/All owner grant, ids stay taken after delete, stats survive a deleted owner; pushes assign increasing seqs, stale base_seq conflicts return the stored copy, missing records are accepted whatever base_seq, duplicates in a batch conflict; changes page in seq order with tombstones and correct next_cursor/more; settings default, round-trip and reject out-of-range values; throttle rows, setup tokens, invites and admin sessions round-trip and are single use. After review: 31 unit tests (1120 total). New: data_written_under_v1_survives_reopening (migration harness: apply v1, insert, migrate again from a second connection, reopen through Db); the_pool_never_opens_more_than_its_limit (64 parallel Db::run calls on a multi-thread runtime never see more than 16 at once); only_the_previous_token_has_a_one_time_grace; stale_rows_are_purged; a_recreated_vault_carries_on_above_its_old_seqs. Changed: users test covers accept_totp_step (once, newer only) and set_credentials clearing it, and that a racing duplicate insert maps to UsernameTaken; revoked devices stay findable by refresh hash; create_vault outcomes (Created/ExistsLive/Unavailable/Recreated); changes report head and keep it after delete.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 093d70c..a148e57 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1731,6 +1731,24 @@ dependencies = [
  "tokio-rustls",
 ]
 
+[[package]]
+name = "halo-server"
+version = "0.1.0"
+dependencies = [
+ "halo-server",
+ "halo-server-api",
+ "halo-server-auth",
+ "ipnet",
+ "rusqlite",
+ "serde",
+ "serde_json",
+ "tempfile",
+ "thiserror 2.0.21",
+ "tokio",
+ "toml",
+ "uuid",
+]
+
 [[package]]
 name = "halo-server-api"
 version = "0.1.0"
diff --git a/Cargo.toml b/Cargo.toml
index 93e2919..9ce8b47 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -23,6 +23,7 @@ members = [
     "crates/ffi",
     "crates/server-api",
     "crates/server-auth",
+    "crates/server",
 ]
 
 [workspace.package]
@@ -53,6 +54,7 @@ halo-pikvm-testserver = { path = "crates/pikvm-testserver" }
 halo-session = { path = "crates/session" }
 halo-server-api = { path = "crates/server-api" }
 halo-server-auth = { path = "crates/server-auth" }
+halo-server = { path = "crates/server" }
 uniffi = { version = "0.32", features = ["cli"] }
 serde = { version = "1", features = ["derive"] }
 serde_json = "1"
@@ -81,6 +83,8 @@ md-5 = "0.10"
 aes = { version = "0.8", features = ["zeroize"] }
 des = { version = "0.8", features = ["zeroize"] }
 socket2 = { version = "0.6", features = ["all"] }
+toml = "1"
+ipnet = "2"
 
 # Start with focused safety checks; expand documentation lints as APIs are documented.
 # Keep warnings-as-errors in CI, so compiler updates do not break downstream users.
diff --git a/crates/server/Cargo.toml b/crates/server/Cargo.toml
new file mode 100644
index 0000000..1b9e245
--- /dev/null
+++ b/crates/server/Cargo.toml
@@ -0,0 +1,38 @@
+[package]
+name = "halo-server"
+version.workspace = true
+edition.workspace = true
+rust-version.workspace = true
+publish.workspace = true
+
+[lib]
+name = "halo_server"
+path = "src/lib.rs"
+
+[[bin]]
+name = "halo-server"
+path = "src/main.rs"
+
+[dependencies]
+halo-server-api.workspace = true
+halo-server-auth.workspace = true
+serde.workspace = true
+serde_json.workspace = true
+uuid.workspace = true
+thiserror.workspace = true
+rusqlite.workspace = true
+tokio.workspace = true
+toml.workspace = true
+ipnet.workspace = true
+
+[features]
+# Cheap password hashing and the in-process `testing::TestServer`, for this
+# crate's tests and for client crates' end-to-end tests. Never in a release.
+test-support = ["halo-server-auth/test-support"]
+
+[dev-dependencies]
+halo-server = { path = ".", features = ["test-support"] }
+tempfile.workspace = true
+
+[lints]
+workspace = true
diff --git a/crates/server/src/clock.rs b/crates/server/src/clock.rs
new file mode 100644
index 0000000..5d79848
--- /dev/null
+++ b/crates/server/src/clock.rs
@@ -0,0 +1,61 @@
+//! Time source, in Unix seconds. Tests drive a [`ManualClock`] to cross
+//! expiry, idle and throttle boundaries without sleeping.
+
+use std::sync::atomic::{AtomicI64, Ordering};
+use std::time::{SystemTime, UNIX_EPOCH};
+
+pub trait Clock: Send + Sync + 'static {
+    fn now(&self) -> i64;
+}
+
+#[derive(Debug, Clone, Copy, Default)]
+pub struct SystemClock;
+
+impl Clock for SystemClock {
+    fn now(&self) -> i64 {
+        SystemTime::now()
+            .duration_since(UNIX_EPOCH)
+            .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
+            .unwrap_or(0)
+    }
+}
+
+/// A clock that only moves when told to.
+#[derive(Debug, Default)]
+pub struct ManualClock(AtomicI64);
+
+impl ManualClock {
+    pub fn new(now: i64) -> Self {
+        ManualClock(AtomicI64::new(now))
+    }
+
+    pub fn set(&self, now: i64) {
+        self.0.store(now, Ordering::SeqCst);
+    }
+
+    pub fn advance(&self, secs: i64) {
+        self.0.fetch_add(secs, Ordering::SeqCst);
+    }
+}
+
+impl Clock for ManualClock {
+    fn now(&self) -> i64 {
+        self.0.load(Ordering::SeqCst)
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn manual_clock_moves_only_when_told() {
+        let clock = ManualClock::new(100);
+        assert_eq!(clock.now(), 100);
+        clock.advance(30);
+        assert_eq!(clock.now(), 130);
+        clock.set(5);
+        assert_eq!(clock.now(), 5);
+        assert!(SystemClock.now() > 1_700_000_000);
+    }
+}
diff --git a/crates/server/src/config.rs b/crates/server/src/config.rs
new file mode 100644
index 0000000..5612980
--- /dev/null
+++ b/crates/server/src/config.rs
@@ -0,0 +1,267 @@
+//! `config.toml` in the data directory, written with defaults on first start.
+
+use std::net::SocketAddr;
+use std::path::{Path, PathBuf};
+
+use ipnet::IpNet;
+use serde::Deserialize;
+
+use crate::ConfigError;
+
+pub const CONFIG_FILE: &str = "config.toml";
+pub const DB_FILE: &str = "halo.db";
+pub const BACKUPS_DIR: &str = "backups";
+
+/// Written when `config.toml` is missing.
+pub const DEFAULT_CONFIG: &str = r#"# Halo server configuration. Restart the server after editing.
+
+# The address people and apps use to reach this server, without a trailing
+# slash. Invite and setup links are built from it.
+public_url = "http://localhost:8080"
+
+# Where the server listens inside the container.
+listen = "0.0.0.0:8080"
+
+# Reverse proxies whose X-Forwarded-For / X-Real-IP headers are believed.
+# The default is Docker's bridge range.
+trusted_proxies = ["172.16.0.0/12"]
+
+# Nightly backups in <data>/backups: how many to keep, and the local hour (0-23).
+backup_keep = 7
+backup_hour = 3
+
+# Optional built-in TLS. Normally the reverse proxy terminates TLS.
+# tls_cert = "/data/cert.pem"
+# tls_key = "/data/key.pem"
+"#;
+
+/// The validated configuration.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct Config {
+    /// No trailing slash.
+    pub public_url: String,
+    pub listen: SocketAddr,
+    pub trusted_proxies: Vec<IpNet>,
+    pub backup_keep: u32,
+    pub backup_hour: u8,
+    pub tls_cert: Option<PathBuf>,
+    pub tls_key: Option<PathBuf>,
+}
+
+#[derive(Deserialize)]
+#[serde(deny_unknown_fields)]
+struct RawConfig {
+    public_url: Option<String>,
+    listen: Option<String>,
+    trusted_proxies: Option<Vec<String>>,
+    backup_keep: Option<u32>,
+    backup_hour: Option<u8>,
+    tls_cert: Option<PathBuf>,
+    tls_key: Option<PathBuf>,
+}
+
+impl Default for Config {
+    fn default() -> Self {
+        Config {
+            public_url: "http://localhost:8080".into(),
+            listen: SocketAddr::from(([0, 0, 0, 0], 8080)),
+            trusted_proxies: vec![IpNet::from(ipnet::Ipv4Net::new_assert(
+                [172, 16, 0, 0].into(),
+                12,
+            ))],
+            backup_keep: 7,
+            backup_hour: 3,
+            tls_cert: None,
+            tls_key: None,
+        }
+    }
+}
+
+impl Config {
+    /// Parses and validates `config.toml` text. Missing keys take defaults.
+    pub fn parse(text: &str) -> Result<Config, ConfigError> {
+        let raw: RawConfig = toml::from_str(text).map_err(|e| ConfigError::Parse {
+            path: PathBuf::from(CONFIG_FILE),
+            message: e.to_string(),
+        })?;
+        let defaults = Config::default();
+        let public_url = match raw.public_url {
+            Some(url) => normalize_public_url(&url)?,
+            None => defaults.public_url,
+        };
+        let listen = match raw.listen {
+            Some(text) => text
+                .parse()
+                .map_err(|_| ConfigError::Invalid(format!("listen: {text:?} isn't host:port")))?,
+            None => defaults.listen,
+        };
+        let trusted_proxies = match raw.trusted_proxies {
+            Some(list) => list
+                .iter()
+                .map(|text| parse_net(text))
+                .collect::<Result<_, _>>()?,
+            None => defaults.trusted_proxies,
+        };
+        let backup_hour = raw.backup_hour.unwrap_or(defaults.backup_hour);
+        if backup_hour > 23 {
+            return Err(ConfigError::Invalid("backup_hour must be 0-23".into()));
+        }
+        let backup_keep = raw.backup_keep.unwrap_or(defaults.backup_keep);
+        if backup_keep == 0 {
+            return Err(ConfigError::Invalid(
+                "backup_keep must be at least 1".into(),
+            ));
+        }
+        if raw.tls_cert.is_some() != raw.tls_key.is_some() {
+            return Err(ConfigError::Invalid(
+                "set both tls_cert and tls_key, or neither".into(),
+            ));
+        }
+        Ok(Config {
+            public_url,
+            listen,
+            trusted_proxies,
+            backup_keep,
+            backup_hour,
+            tls_cert: raw.tls_cert,
+            tls_key: raw.tls_key,
+        })
+    }
+
+    /// Reads `<data_dir>/config.toml`, first writing [`DEFAULT_CONFIG`] there
+    /// if it's missing. Creates `data_dir` if needed.
+    pub fn load_or_create(data_dir: &Path) -> Result<Config, ConfigError> {
+        let path = data_dir.join(CONFIG_FILE);
+        let io = |source| ConfigError::Io {
+            path: path.clone(),
+            source,
+        };
+        std::fs::create_dir_all(data_dir).map_err(io)?;
+        if !path.exists() {
+            std::fs::write(&path, DEFAULT_CONFIG).map_err(io)?;
+        }
+        let text = std::fs::read_to_string(&path).map_err(io)?;
+        Config::parse(&text).map_err(|e| match e {
+            ConfigError::Parse { message, .. } => ConfigError::Parse {
+                path: path.clone(),
+                message,
+            },
+            other => other,
+        })
+    }
+
+    /// True when `ip` is one of the trusted reverse proxies.
+    pub fn is_trusted_proxy(&self, ip: std::net::IpAddr) -> bool {
+        self.trusted_proxies.iter().any(|net| net.contains(&ip))
+    }
+}
+
+fn normalize_public_url(url: &str) -> Result<String, ConfigError> {
+    let url = url.trim().trim_end_matches('/');
+    let rest = url
+        .strip_prefix("https://")
+        .or_else(|| url.strip_prefix("http://"))
+        .ok_or_else(|| {
+            ConfigError::Invalid("public_url must start with https:// or http://".into())
+        })?;
+    if rest.is_empty() || rest.contains(char::is_whitespace) {
+        return Err(ConfigError::Invalid(format!(
+            "public_url {url:?} has no host"
+        )));
+    }
+    Ok(url.to_string())
+}
+
+fn parse_net(text: &str) -> Result<IpNet, ConfigError> {
+    let text = text.trim();
+    text.parse::<IpNet>()
+        .or_else(|_| text.parse::<std::net::IpAddr>().map(IpNet::from))
+        .map_err(|_| ConfigError::Invalid(format!("trusted_proxies: {text:?} isn't a CIDR")))
+}
+
+/// The files under the data directory (`/data` in the container).
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct DataDir(pub PathBuf);
+
+impl DataDir {
+    pub fn db_path(&self) -> PathBuf {
+        self.0.join(DB_FILE)
+    }
+
+    pub fn config_path(&self) -> PathBuf {
+        self.0.join(CONFIG_FILE)
+    }
+
+    pub fn backups_dir(&self) -> PathBuf {
+        self.0.join(BACKUPS_DIR)
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn the_default_file_parses_to_the_defaults() {
+        assert_eq!(Config::parse(DEFAULT_CONFIG).unwrap(), Config::default());
+        assert_eq!(Config::parse("").unwrap(), Config::default());
+    }
+
+    #[test]
+    fn values_are_read_and_normalized() {
+        let config = Config::parse(
+            r#"
+            public_url = "https://halo.example.com/"
+            listen = "127.0.0.1:9000"
+            trusted_proxies = ["10.0.0.0/8", "192.168.1.5"]
+            backup_keep = 3
+            backup_hour = 23
+            tls_cert = "/data/c.pem"
+            tls_key = "/data/k.pem"
+            "#,
+        )
+        .unwrap();
+        assert_eq!(config.public_url, "https://halo.example.com");
+        assert_eq!(config.listen, "127.0.0.1:9000".parse().unwrap());
+        assert!(config.is_trusted_proxy("10.1.2.3".parse().unwrap()));
+        assert!(config.is_trusted_proxy("192.168.1.5".parse().unwrap()));
+        assert!(!config.is_trusted_proxy("192.168.1.6".parse().unwrap()));
+        assert_eq!((config.backup_keep, config.backup_hour), (3, 23));
+        assert_eq!(config.tls_key, Some(PathBuf::from("/data/k.pem")));
+    }
+
+    #[test]
+    fn bad_values_are_refused() {
+        for bad in [
+            "public_url = \"halo.example.com\"",
+            "public_url = \"https://\"",
+            "listen = \"nowhere\"",
+            "trusted_proxies = [\"10.0.0.0/33\"]",
+            "backup_hour = 24",
+            "backup_keep = 0",
+            "tls_cert = \"/c.pem\"",
+            "unknown_key = 1",
+            "backup_hour = \"three\"",
+        ] {
+            assert!(Config::parse(bad).is_err(), "{bad}");
+        }
+    }
+
+    #[test]
+    fn missing_file_is_written_with_defaults() {
+        let dir = tempfile::tempdir().unwrap();
+        let data = dir.path().join("data");
+        let config = Config::load_or_create(&data).unwrap();
+        assert_eq!(config, Config::default());
+        let written = std::fs::read_to_string(data.join(CONFIG_FILE)).unwrap();
+        assert_eq!(written, DEFAULT_CONFIG);
+        std::fs::write(data.join(CONFIG_FILE), "backup_keep = 2").unwrap();
+        assert_eq!(Config::load_or_create(&data).unwrap().backup_keep, 2);
+        std::fs::write(data.join(CONFIG_FILE), "backup_keep = [").unwrap();
+        let err = Config::load_or_create(&data).unwrap_err().to_string();
+        assert!(err.contains("config.toml"), "{err}");
+        let dirs = DataDir(data.clone());
+        assert_eq!(dirs.db_path(), data.join("halo.db"));
+        assert_eq!(dirs.backups_dir(), data.join("backups"));
+    }
+}
diff --git a/crates/server/src/db.rs b/crates/server/src/db.rs
new file mode 100644
index 0000000..86be262
--- /dev/null
+++ b/crates/server/src/db.rs
@@ -0,0 +1,445 @@
+//! SQLite (WAL) with a small, bounded connection pool. Async callers go
+//! through [`Db::run`], which waits for a free slot *before* taking a thread
+//! from tokio's blocking pool, then borrows a connection there.
+
+use std::path::{Path, PathBuf};
+use std::sync::{Arc, Condvar, Mutex, MutexGuard};
+
+use rusqlite::{Connection, OpenFlags, TransactionBehavior};
+use tokio::sync::Semaphore;
+
+use crate::StoreError;
+
+/// Most connections open at once. Further callers wait for one to come back.
+pub const MAX_CONNECTIONS: usize = 16;
+
+/// Numbered schema migrations; `PRAGMA user_version` is the count applied.
+/// Each runs in its own transaction. Never edit a released entry: append.
+pub const MIGRATIONS: &[&str] = &[
+    // v1: slice 2 tables (spec §3.2), plus users.totp_last_step (a TOTP code
+    // works once), refresh_history (rotated refresh token hashes, for reuse
+    // detection and the one-time retry grace) and setup_tokens (first-run
+    // setup and reset-admin links).
+    r#"
+    CREATE TABLE users (
+        id BLOB PRIMARY KEY,
+        username TEXT NOT NULL UNIQUE COLLATE NOCASE,
+        password_hash TEXT,
+        totp_secret BLOB,
+        totp_last_step INTEGER,
+        is_admin INTEGER NOT NULL DEFAULT 0,
+        disabled INTEGER NOT NULL DEFAULT 0,
+        created_at INTEGER NOT NULL
+    );
+    CREATE TABLE invites (
+        token_hash BLOB PRIMARY KEY,
+        user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
+        expires_at INTEGER NOT NULL,
+        used_at INTEGER
+    );
+    CREATE TABLE devices (
+        id BLOB PRIMARY KEY,
+        user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
+        name TEXT NOT NULL,
+        platform TEXT NOT NULL,
+        refresh_hash BLOB UNIQUE,
+        created_at INTEGER NOT NULL,
+        last_seen_at INTEGER NOT NULL,
+        last_ip TEXT,
+        revoked_at INTEGER,
+        passphrase_at INTEGER
+    );
+    CREATE INDEX devices_user ON devices(user_id);
+    CREATE TABLE refresh_history (
+        hash BLOB PRIMARY KEY,
+        device_id BLOB NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
+        retired_at INTEGER NOT NULL,
+        grace_until INTEGER
+    );
+    CREATE INDEX refresh_history_device ON refresh_history(device_id);
+    CREATE TABLE access_tokens (
+        hash BLOB PRIMARY KEY,
+        device_id BLOB NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
+        expires_at INTEGER NOT NULL
+    );
+    CREATE INDEX access_tokens_device ON access_tokens(device_id);
+    CREATE TABLE user_keys (
+        user_id BLOB PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
+        public_x25519 BLOB NOT NULL,
+        public_ed25519 BLOB NOT NULL,
+        wrapped_by_passphrase BLOB NOT NULL,
+        wrapped_by_recovery BLOB NOT NULL,
+        updated_at INTEGER NOT NULL
+    );
+    CREATE TABLE vaults (
+        id BLOB PRIMARY KEY,
+        owner_id BLOB NOT NULL,
+        created_at INTEGER NOT NULL,
+        deleted_at INTEGER
+    );
+    CREATE INDEX vaults_owner ON vaults(owner_id);
+    CREATE TABLE grants (
+        vault_id BLOB NOT NULL REFERENCES vaults(id) ON DELETE CASCADE,
+        user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
+        role TEXT NOT NULL,
+        scope TEXT NOT NULL,
+        wrapped_vk BLOB NOT NULL,
+        created_at INTEGER NOT NULL,
+        PRIMARY KEY (vault_id, user_id)
+    );
+    CREATE INDEX grants_user ON grants(user_id);
+    CREATE TABLE records (
+        vault_id BLOB NOT NULL REFERENCES vaults(id) ON DELETE CASCADE,
+        id TEXT NOT NULL,
+        rtype TEXT NOT NULL,
+        schema INTEGER NOT NULL,
+        seq INTEGER NOT NULL,
+        envelope BLOB NOT NULL,
+        deleted INTEGER NOT NULL,
+        updated_at INTEGER NOT NULL,
+        PRIMARY KEY (vault_id, id)
+    );
+    CREATE UNIQUE INDEX records_seq ON records(vault_id, seq);
+    CREATE TABLE vault_seq (
+        vault_id BLOB PRIMARY KEY REFERENCES vaults(id) ON DELETE CASCADE,
+        next_seq INTEGER NOT NULL
+    );
+    CREATE TABLE server_settings (
+        key TEXT PRIMARY KEY,
+        value TEXT NOT NULL
+    );
+    CREATE TABLE admin_sessions (
+        hash BLOB PRIMARY KEY,
+        user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
+        csrf TEXT NOT NULL,
+        expires_at INTEGER NOT NULL,
+        idle_at INTEGER NOT NULL
+    );
+    CREATE TABLE throttle (
+        key TEXT PRIMARY KEY,
+        failures INTEGER NOT NULL,
+        locked_until INTEGER NOT NULL
+    );
+    CREATE TABLE setup_tokens (
+        token_hash BLOB PRIMARY KEY,
+        user_id BLOB REFERENCES users(id) ON DELETE CASCADE,
+        expires_at INTEGER,
+        used_at INTEGER
+    );
+    "#,
+];
+
+/// Opens a connection with the server's pragmas (WAL, foreign keys, busy wait).
+pub fn open_connection(path: &Path) -> Result<Connection, StoreError> {
+    let conn = Connection::open_with_flags(
+        path,
+        OpenFlags::SQLITE_OPEN_READ_WRITE
+            | OpenFlags::SQLITE_OPEN_CREATE
+            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
+    )?;
+    conn.busy_timeout(std::time::Duration::from_secs(5))?;
+    conn.pragma_update(None, "journal_mode", "WAL")?;
+    conn.pragma_update(None, "synchronous", "NORMAL")?;
+    conn.pragma_update(None, "foreign_keys", "ON")?;
+    Ok(conn)
+}
+
+/// Applies the migrations `conn` hasn't seen. Returns the resulting version.
+///
+/// Each step runs in a write (`IMMEDIATE`) transaction that re-reads
+/// `user_version` first, so the CLI and a running server can't both apply
+/// the same migration.
+pub fn migrate(conn: &mut Connection) -> Result<u32, StoreError> {
+    let supported = u32::try_from(MIGRATIONS.len()).unwrap_or(u32::MAX);
+    loop {
+        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
+        let found: u32 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
+        if found > supported {
+            return Err(StoreError::TooNew { found, supported });
+        }
+        let Some(sql) = MIGRATIONS.get(found as usize) else {
+            return Ok(supported);
+        };
+        let version = found + 1;
+        let step = || -> rusqlite::Result<()> {
+            tx.execute_batch(sql)?;
+            tx.pragma_update(None, "user_version", version)?;
+            Ok(())
+        };
+        step()
+            .and_then(|()| tx.commit())
+            .map_err(|source| StoreError::Migration { version, source })?;
+    }
+}
+
+/// A cloneable handle to the database file and its connections.
+#[derive(Clone)]
+pub struct Db {
+    inner: Arc<DbInner>,
+}
+
+struct DbInner {
+    path: PathBuf,
+    pool: Mutex<Pool>,
+    returned: Condvar,
+    /// Slots for [`Db::run`]: waiting here holds no thread.
+    slots: Semaphore,
+}
+
+struct Pool {
+    idle: Vec<Connection>,
+    /// Connections open, idle or lent out.
+    open: usize,
+}
+
+impl std::fmt::Debug for Db {
+    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
+        f.debug_struct("Db")
+            .field("path", &self.inner.path)
+            .finish()
+    }
+}
+
+impl Db {
+    /// Opens (creating if needed) the database and runs migrations.
+    pub fn open(path: &Path) -> Result<Db, StoreError> {
+        let mut conn = open_connection(path)?;
+        migrate(&mut conn)?;
+        Ok(Db {
+            inner: Arc::new(DbInner {
+                path: path.to_path_buf(),
+                pool: Mutex::new(Pool {
+                    idle: vec![conn],
+                    open: 1,
+                }),
+                returned: Condvar::new(),
+                slots: Semaphore::new(MAX_CONNECTIONS),
+            }),
+        })
+    }
+
+    pub fn path(&self) -> &Path {
+        &self.inner.path
+    }
+
+    fn pool(&self) -> MutexGuard<'_, Pool> {
+        match self.inner.pool.lock() {
+            Ok(pool) => pool,
+            Err(poisoned) => poisoned.into_inner(),
+        }
+    }
+
+    /// An idle connection, a new one while fewer than [`MAX_CONNECTIONS`]
+    /// are open, or (blocking) the next one given back.
+    fn take(&self) -> Result<Connection, StoreError> {
+        let mut pool = self.pool();
+        loop {
+            if let Some(conn) = pool.idle.pop() {
+                return Ok(conn);
+            }
+            if pool.open < MAX_CONNECTIONS {
+                pool.open += 1;
+                drop(pool);
+                return open_connection(&self.inner.path).inspect_err(|_| {
+                    self.pool().open -= 1;
+                    self.inner.returned.notify_one();
+                });
+            }
+            pool = match self.inner.returned.wait(pool) {
+                Ok(pool) => pool,
+                Err(poisoned) => poisoned.into_inner(),
+            };
+        }
+    }
+
+    /// Keeps the connection unless a transaction was left open on it.
+    fn give_back(&self, conn: Connection) {
+        let mut pool = self.pool();
+        if conn.is_autocommit() {
+            pool.idle.push(conn);
+        } else {
+            pool.open -= 1;
+            drop(pool);
+            drop(conn);
+        }
+        self.inner.returned.notify_one();
+    }
+
+    /// Runs `f` with a pooled connection on the current thread (blocking
+    /// while all [`MAX_CONNECTIONS`] are in use). For the CLI and for code
+    /// already on a blocking thread; never call it from inside `f` of
+    /// another `run`.
+    pub fn run_blocking<T, E>(
+        &self,
+        f: impl FnOnce(&mut Connection) -> Result<T, E>,
+    ) -> Result<T, E>
+    where
+        E: From<StoreError>,
+    {
+        let mut conn = self.take()?;
+        let result = f(&mut conn);
+        self.give_back(conn);
+        result
+    }
+
+    /// Runs `f` with a pooled connection on tokio's blocking pool. Callers
+    /// beyond [`MAX_CONNECTIONS`] wait their turn (in order) without
+    /// holding a thread.
+    pub async fn run<T, E, F>(&self, f: F) -> Result<T, E>
+    where
+        F: FnOnce(&mut Connection) -> Result<T, E> + Send + 'static,
+        T: Send + 'static,
+        E: From<StoreError> + Send + 'static,
+    {
+        let permit = self
+            .inner
+            .slots
+            .acquire()
+            .await
+            .map_err(|e| E::from(StoreError::Worker(e.to_string())))?;
+        let db = self.clone();
+        let result = tokio::task::spawn_blocking(move || db.run_blocking(f))
+            .await
+            .map_err(|e| E::from(StoreError::Worker(e.to_string())))?;
+        drop(permit);
+        result
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn migrations_create_every_table_once() {
+        let dir = tempfile::tempdir().unwrap();
+        let path = dir.path().join("halo.db");
+        let db = Db::open(&path).unwrap();
+        let tables: Vec<String> = db
+            .run_blocking(|conn| -> Result<_, StoreError> {
+                let mut stmt = conn
+                    .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")?;
+                let rows = stmt.query_map([], |row| row.get(0))?;
+                Ok(rows.collect::<Result<_, _>>()?)
+            })
+            .unwrap();
+        for table in [
+            "access_tokens",
+            "admin_sessions",
+            "devices",
+            "grants",
+            "invites",
+            "records",
+            "refresh_history",
+            "server_settings",
+            "setup_tokens",
+            "throttle",
+            "user_keys",
+            "users",
+            "vault_seq",
+            "vaults",
+        ] {
+            assert!(tables.iter().any(|t| t == table), "missing {table}");
+        }
+        drop(db);
+        // Reopening applies nothing new.
+        let mut conn = open_connection(&path).unwrap();
+        assert_eq!(migrate(&mut conn).unwrap(), MIGRATIONS.len() as u32);
+        let mode: String = conn
+            .pragma_query_value(None, "journal_mode", |row| row.get(0))
+            .unwrap();
+        assert_eq!(mode, "wal");
+    }
+
+    #[test]
+    fn a_newer_schema_is_refused() {
+        let dir = tempfile::tempdir().unwrap();
+        let path = dir.path().join("halo.db");
+        let conn = open_connection(&path).unwrap();
+        conn.pragma_update(None, "user_version", 99).unwrap();
+        drop(conn);
+        assert!(matches!(
+            Db::open(&path),
+            Err(StoreError::TooNew { found: 99, .. })
+        ));
+    }
+
+    #[test]
+    fn data_written_under_v1_survives_reopening() {
+        let dir = tempfile::tempdir().unwrap();
+        let path = dir.path().join("halo.db");
+        {
+            let mut conn = open_connection(&path).unwrap();
+            assert_eq!(migrate(&mut conn).unwrap(), 1);
+            crate::store::create_user(&conn, "ada", true, 5).unwrap();
+            let version: u32 = conn
+                .pragma_query_value(None, "user_version", |row| row.get(0))
+                .unwrap();
+            assert_eq!(version, 1);
+        }
+        // A second process (the CLI) migrating at the same time finds the
+        // work done; reopening keeps the data.
+        let mut other = open_connection(&path).unwrap();
+        assert_eq!(migrate(&mut other).unwrap(), MIGRATIONS.len() as u32);
+        let db = Db::open(&path).unwrap();
+        let users = db
+            .run_blocking(|conn| crate::store::list_users(conn))
+            .unwrap();
+        assert_eq!(users.len(), 1);
+        assert_eq!(
+            (users[0].username.as_str(), users[0].is_admin),
+            ("ada", true)
+        );
+    }
+
+    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
+    async fn the_pool_never_opens_more_than_its_limit() {
+        let dir = tempfile::tempdir().unwrap();
+        let db = Db::open(&dir.path().join("halo.db")).unwrap();
+        let busy = Arc::new(std::sync::atomic::AtomicUsize::new(0));
+        let peak = Arc::new(std::sync::atomic::AtomicUsize::new(0));
+        let mut handles = Vec::new();
+        for _ in 0..(MAX_CONNECTIONS * 4) {
+            let (db, busy, peak) = (db.clone(), busy.clone(), peak.clone());
+            handles.push(tokio::spawn(async move {
+                db.run(move |_conn| -> Result<(), StoreError> {
+                    use std::sync::atomic::Ordering::SeqCst;
+                    let now = busy.fetch_add(1, SeqCst) + 1;
+                    peak.fetch_max(now, SeqCst);
+                    std::thread::sleep(std::time::Duration::from_millis(20));
+                    busy.fetch_sub(1, SeqCst);
+                    Ok(())
+                })
+                .await
+            }));
+        }
+        for handle in handles {
+            handle.await.unwrap().unwrap();
+        }
+        let peak = peak.load(std::sync::atomic::Ordering::SeqCst);
+        assert!((1..=MAX_CONNECTIONS).contains(&peak), "peak {peak}");
+        assert!(db.pool().open <= MAX_CONNECTIONS);
+    }
+
+    #[tokio::test]
+    async fn run_uses_the_blocking_pool_and_reuses_connections() {
+        let dir = tempfile::tempdir().unwrap();
+        let db = Db::open(&dir.path().join("halo.db")).unwrap();
+        let mut handles = Vec::new();
+        for i in 0..20i64 {
+            let db = db.clone();
+            handles.push(tokio::spawn(async move {
+                db.run(move |conn| -> Result<i64, StoreError> {
+                    Ok(conn.query_row("SELECT ?1 + 1", [i], |row| row.get(0))?)
+                })
+                .await
+            }));
+        }
+        for (i, handle) in handles.into_iter().enumerate() {
+            assert_eq!(handle.await.unwrap().unwrap(), i as i64 + 1);
+        }
+        let pool = db.pool();
+        assert!((1..=MAX_CONNECTIONS).contains(&pool.idle.len()));
+        assert_eq!(pool.idle.len(), pool.open);
+    }
+}
diff --git a/crates/server/src/error.rs b/crates/server/src/error.rs
new file mode 100644
index 0000000..2669514
--- /dev/null
+++ b/crates/server/src/error.rs
@@ -0,0 +1,41 @@
+use std::path::PathBuf;
+
+/// Errors from storage and the database pool.
+#[derive(Debug, thiserror::Error)]
+pub enum StoreError {
+    #[error(transparent)]
+    Sql(#[from] rusqlite::Error),
+    #[error(transparent)]
+    Io(#[from] std::io::Error),
+    #[error("database schema v{found} is newer than this server supports (v{supported})")]
+    TooNew { found: u32, supported: u32 },
+    #[error("migration to v{version} failed: {source}")]
+    Migration {
+        version: u32,
+        source: rusqlite::Error,
+    },
+    #[error("usernames are 1–64 letters, digits, '.', '_', '-' or '@'")]
+    InvalidUsername,
+    #[error("that username is taken")]
+    UsernameTaken,
+    #[error("invalid setting: {0}")]
+    InvalidSetting(&'static str),
+    #[error("corrupt row: {0}")]
+    Corrupt(&'static str),
+    #[error("database worker failed: {0}")]
+    Worker(String),
+}
+
+/// Errors loading `config.toml`.
+#[derive(Debug, thiserror::Error)]
+pub enum ConfigError {
+    #[error("reading {path}: {source}")]
+    Io {
+        path: PathBuf,
+        source: std::io::Error,
+    },
+    #[error("{path}: {message}")]
+    Parse { path: PathBuf, message: String },
+    #[error("config: {0}")]
+    Invalid(String),
+}
diff --git a/crates/server/src/lib.rs b/crates/server/src/lib.rs
new file mode 100644
index 0000000..103984f
--- /dev/null
+++ b/crates/server/src/lib.rs
@@ -0,0 +1,19 @@
+//! The Halo vault server (`halo-server`): `/api/v1`, SQLite storage and
+//! migrations, token issuing, the WebSocket hub, backups and the CLI.
+//!
+//! The web admin (plan S2) builds on the store and service functions here.
+#![forbid(unsafe_code)]
+
+pub mod clock;
+pub mod config;
+pub mod db;
+mod error;
+pub mod store;
+
+pub use clock::{Clock, ManualClock, SystemClock};
+pub use config::{Config, DataDir};
+pub use db::Db;
+pub use error::{ConfigError, StoreError};
+
+/// The server's version, as `halo-server version` prints it.
+pub const VERSION: &str = env!("CARGO_PKG_VERSION");
diff --git a/crates/server/src/main.rs b/crates/server/src/main.rs
new file mode 100644
index 0000000..57427d2
--- /dev/null
+++ b/crates/server/src/main.rs
@@ -0,0 +1,3 @@
+fn main() {
+    println!("halo-server {}", halo_server::VERSION);
+}
diff --git a/crates/server/src/store/admin_sessions.rs b/crates/server/src/store/admin_sessions.rs
new file mode 100644
index 0000000..52c965c
--- /dev/null
+++ b/crates/server/src/store/admin_sessions.rs
@@ -0,0 +1,124 @@
+//! Web admin sessions (used by the admin UI in plan S2). The cookie holds a
+//! token; only its hash is stored.
+
+use halo_server_auth::TokenHash;
+use rusqlite::{params, Connection, OptionalExtension};
+use uuid::Uuid;
+
+use crate::StoreError;
+
+#[derive(Clone, PartialEq, Eq)]
+pub struct AdminSession {
+    pub user_id: Uuid,
+    pub csrf: String,
+    /// Absolute expiry (Unix seconds).
+    pub expires_at: i64,
+    /// Idle expiry, pushed forward on each request.
+    pub idle_at: i64,
+}
+
+impl std::fmt::Debug for AdminSession {
+    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
+        f.debug_struct("AdminSession")
+            .field("user_id", &self.user_id)
+            .field("expires_at", &self.expires_at)
+            .field("idle_at", &self.idle_at)
+            .finish_non_exhaustive()
+    }
+}
+
+pub fn create_admin_session(
+    conn: &Connection,
+    hash: &TokenHash,
+    session: &AdminSession,
+) -> Result<(), StoreError> {
+    conn.execute(
+        "INSERT INTO admin_sessions (hash, user_id, csrf, expires_at, idle_at) VALUES (?1, ?2, ?3, ?4, ?5)",
+        params![
+            hash.as_bytes(),
+            session.user_id,
+            session.csrf,
+            session.expires_at,
+            session.idle_at
+        ],
+    )?;
+    Ok(())
+}
+
+/// The stored session, expired or not; callers compare against `now`.
+pub fn get_admin_session(
+    conn: &Connection,
+    hash: &TokenHash,
+) -> Result<Option<AdminSession>, StoreError> {
+    Ok(conn
+        .query_row(
+            "SELECT user_id, csrf, expires_at, idle_at FROM admin_sessions WHERE hash = ?1",
+            [hash.as_bytes()],
+            |row| {
+                Ok(AdminSession {
+                    user_id: row.get(0)?,
+                    csrf: row.get(1)?,
+                    expires_at: row.get(2)?,
+                    idle_at: row.get(3)?,
+                })
+            },
+        )
+        .optional()?)
+}
+
+pub fn touch_admin_session(
+    conn: &Connection,
+    hash: &TokenHash,
+    idle_at: i64,
+) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "UPDATE admin_sessions SET idle_at = ?2 WHERE hash = ?1",
+        params![hash.as_bytes(), idle_at],
+    )? == 1)
+}
+
+pub fn delete_admin_session(conn: &Connection, hash: &TokenHash) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "DELETE FROM admin_sessions WHERE hash = ?1",
+        [hash.as_bytes()],
+    )? == 1)
+}
+
+pub fn delete_admin_sessions_for(conn: &Connection, user_id: Uuid) -> Result<usize, StoreError> {
+    Ok(conn.execute("DELETE FROM admin_sessions WHERE user_id = ?1", [user_id])?)
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::store::{create_user, test_conn};
+    use halo_server_auth::hash_token;
+
+    #[test]
+    fn sessions_round_trip_touch_and_delete() {
+        let conn = test_conn();
+        let admin = create_user(&conn, "root", true, 0).unwrap();
+        let hash = hash_token("cookie");
+        let session = AdminSession {
+            user_id: admin.id,
+            csrf: "csrf-token".into(),
+            expires_at: 100,
+            idle_at: 30,
+        };
+        create_admin_session(&conn, &hash, &session).unwrap();
+        assert_eq!(
+            get_admin_session(&conn, &hash).unwrap(),
+            Some(session.clone())
+        );
+        assert!(!format!("{session:?}").contains("csrf-token"));
+        assert!(touch_admin_session(&conn, &hash, 60).unwrap());
+        assert_eq!(
+            get_admin_session(&conn, &hash).unwrap().unwrap().idle_at,
+            60
+        );
+        assert!(delete_admin_session(&conn, &hash).unwrap());
+        create_admin_session(&conn, &hash, &session).unwrap();
+        assert_eq!(delete_admin_sessions_for(&conn, admin.id).unwrap(), 1);
+        assert!(get_admin_session(&conn, &hash).unwrap().is_none());
+    }
+}
diff --git a/crates/server/src/store/devices.rs b/crates/server/src/store/devices.rs
new file mode 100644
index 0000000..9e28913
--- /dev/null
+++ b/crates/server/src/store/devices.rs
@@ -0,0 +1,490 @@
+//! Devices, their rotating refresh tokens, and access tokens.
+
+use halo_server_auth::TokenHash;
+use rusqlite::{params, Connection, OptionalExtension, Row};
+use uuid::Uuid;
+
+use crate::StoreError;
+
+/// How long after a rotation the device's previous refresh token still
+/// works, once, for an app whose refresh response was lost in transit.
+pub const REFRESH_GRACE_SECS: i64 = 60;
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct Device {
+    pub id: Uuid,
+    pub user_id: Uuid,
+    pub name: String,
+    pub platform: String,
+    pub created_at: i64,
+    pub last_seen_at: i64,
+    pub last_ip: Option<String>,
+    pub revoked_at: Option<i64>,
+    /// When this device last proved the Halo passphrase (key pair upload or change).
+    pub passphrase_at: Option<i64>,
+}
+
+/// Who an access token belongs to.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub struct TokenOwner {
+    pub device_id: Uuid,
+    pub user_id: Uuid,
+}
+
+const DEVICE_COLUMNS: &str =
+    "id, user_id, name, platform, created_at, last_seen_at, last_ip, revoked_at, passphrase_at";
+
+fn device_from_row(row: &Row<'_>) -> rusqlite::Result<Device> {
+    Ok(Device {
+        id: row.get(0)?,
+        user_id: row.get(1)?,
+        name: row.get(2)?,
+        platform: row.get(3)?,
+        created_at: row.get(4)?,
+        last_seen_at: row.get(5)?,
+        last_ip: row.get(6)?,
+        revoked_at: row.get(7)?,
+        passphrase_at: row.get(8)?,
+    })
+}
+
+pub fn create_device(
+    conn: &Connection,
+    user_id: Uuid,
+    name: &str,
+    platform: &str,
+    refresh: &TokenHash,
+    ip: Option<&str>,
+    now: i64,
+) -> Result<Device, StoreError> {
+    let id = Uuid::new_v4();
+    conn.execute(
+        "INSERT INTO devices (id, user_id, name, platform, refresh_hash, created_at, last_seen_at, last_ip)
+         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7)",
+        params![id, user_id, name, platform, refresh.as_bytes(), now, ip],
+    )?;
+    Ok(Device {
+        id,
+        user_id,
+        name: name.to_string(),
+        platform: platform.to_string(),
+        created_at: now,
+        last_seen_at: now,
+        last_ip: ip.map(str::to_string),
+        revoked_at: None,
+        passphrase_at: None,
+    })
+}
+
+pub fn get_device(conn: &Connection, id: Uuid) -> Result<Option<Device>, StoreError> {
+    Ok(conn
+        .query_row(
+            &format!("SELECT {DEVICE_COLUMNS} FROM devices WHERE id = ?1"),
+            [id],
+            device_from_row,
+        )
+        .optional()?)
+}
+
+/// Every device (or one user's), newest first, revoked ones included.
+pub fn list_devices(conn: &Connection, user_id: Option<Uuid>) -> Result<Vec<Device>, StoreError> {
+    let mut stmt = conn.prepare(&format!(
+        "SELECT {DEVICE_COLUMNS} FROM devices WHERE ?1 IS NULL OR user_id = ?1
+         ORDER BY created_at DESC, id"
+    ))?;
+    let rows = stmt.query_map([user_id], device_from_row)?;
+    Ok(rows.collect::<Result<_, _>>()?)
+}
+
+/// The device whose current refresh token has this hash. Revoked devices
+/// keep their last token, so a refresh can say "this device was signed out".
+pub fn device_by_refresh(
+    conn: &Connection,
+    hash: &TokenHash,
+) -> Result<Option<Device>, StoreError> {
+    Ok(conn
+        .query_row(
+            &format!("SELECT {DEVICE_COLUMNS} FROM devices WHERE refresh_hash = ?1"),
+            [hash.as_bytes()],
+            device_from_row,
+        )
+        .optional()?)
+}
+
+/// The device a rotated-away refresh token belonged to (reuse detection).
+pub fn device_by_retired_refresh(
+    conn: &Connection,
+    hash: &TokenHash,
+) -> Result<Option<Uuid>, StoreError> {
+    Ok(conn
+        .query_row(
+            "SELECT device_id FROM refresh_history WHERE hash = ?1",
+            [hash.as_bytes()],
+            |row| row.get(0),
+        )
+        .optional()?)
+}
+
+/// Replaces the device's refresh token, remembering the old hash (usable
+/// once more within [`REFRESH_GRACE_SECS`], see [`take_refresh_grace`]), and
+/// records the device as seen. Returns false if `old` is no longer current
+/// (a concurrent rotation won) or the device is revoked.
+pub fn rotate_refresh(
+    conn: &Connection,
+    device_id: Uuid,
+    old: &TokenHash,
+    new: &TokenHash,
+    ip: Option<&str>,
+    now: i64,
+) -> Result<bool, StoreError> {
+    let changed = conn.execute(
+        "UPDATE devices SET refresh_hash = ?3, last_seen_at = ?4, last_ip = COALESCE(?5, last_ip)
+         WHERE id = ?1 AND refresh_hash = ?2 AND revoked_at IS NULL",
+        params![device_id, old.as_bytes(), new.as_bytes(), now, ip],
+    )?;
+    if changed != 1 {
+        return Ok(false);
+    }
+    // Only the immediately previous token gets the grace.
+    conn.execute(
+        "UPDATE refresh_history SET grace_until = NULL WHERE device_id = ?1",
+        [device_id],
+    )?;
+    conn.execute(
+        "INSERT OR IGNORE INTO refresh_history (hash, device_id, retired_at, grace_until)
+         VALUES (?1, ?2, ?3, ?4)",
+        params![old.as_bytes(), device_id, now, now + REFRESH_GRACE_SECS],
+    )?;
+    Ok(true)
+}
+
+/// Uses up the grace of a retired refresh token: succeeds once, within
+/// [`REFRESH_GRACE_SECS`] of its rotation, and only for the device's
+/// immediately previous token. Returns its device.
+pub fn take_refresh_grace(
+    conn: &Connection,
+    hash: &TokenHash,
+    now: i64,
+) -> Result<Option<Uuid>, StoreError> {
+    Ok(conn
+        .query_row(
+            "UPDATE refresh_history SET grace_until = NULL
+             WHERE hash = ?1 AND grace_until >= ?2
+             RETURNING device_id",
+            params![hash.as_bytes(), now],
+            |row| row.get(0),
+        )
+        .optional()?)
+}
+
+/// After [`take_refresh_grace`]: retires the device's current refresh token
+/// (the one whose response was lost; presenting it later counts as reuse)
+/// and installs `new`. Returns false if the device is revoked or unknown.
+pub fn replace_current_refresh(
+    conn: &Connection,
+    device_id: Uuid,
+    new: &TokenHash,
+    ip: Option<&str>,
+    now: i64,
+) -> Result<bool, StoreError> {
+    let current: Option<Vec<u8>> = conn
+        .query_row(
+            "SELECT refresh_hash FROM devices WHERE id = ?1 AND revoked_at IS NULL",
+            [device_id],
+            |row| row.get(0),
+        )
+        .optional()?
+        .flatten();
+    let Some(current) = current else {
+        return Ok(false);
+    };
+    conn.execute(
+        "INSERT OR IGNORE INTO refresh_history (hash, device_id, retired_at, grace_until)
+         VALUES (?1, ?2, ?3, NULL)",
+        params![current, device_id, now],
+    )?;
+    conn.execute(
+        "UPDATE devices SET refresh_hash = ?2, last_seen_at = ?3, last_ip = COALESCE(?4, last_ip)
+         WHERE id = ?1",
+        params![device_id, new.as_bytes(), now, ip],
+    )?;
+    Ok(true)
+}
+
+/// Revokes the device: its refresh token stops working (it is kept, so a
+/// later refresh is told `device_revoked`) and its access tokens are
+/// deleted. Returns false if it was unknown or already revoked.
+pub fn revoke_device(conn: &Connection, id: Uuid, now: i64) -> Result<bool, StoreError> {
+    let changed = conn.execute(
+        "UPDATE devices SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL",
+        params![id, now],
+    )?;
+    conn.execute("DELETE FROM access_tokens WHERE device_id = ?1", [id])?;
+    conn.execute(
+        "UPDATE refresh_history SET grace_until = NULL WHERE device_id = ?1",
+        [id],
+    )?;
+    Ok(changed == 1)
+}
+
+/// Revokes all of a user's live devices; returns the ones that were live.
+pub fn revoke_user_devices(
+    conn: &Connection,
+    user_id: Uuid,
+    now: i64,
+) -> Result<Vec<Uuid>, StoreError> {
+    let live: Vec<Uuid> = {
+        let mut stmt =
+            conn.prepare("SELECT id FROM devices WHERE user_id = ?1 AND revoked_at IS NULL")?;
+        let rows = stmt.query_map([user_id], |row| row.get(0))?;
+        rows.collect::<Result<_, _>>()?
+    };
+    for id in &live {
+        revoke_device(conn, *id, now)?;
+    }
+    Ok(live)
+}
+
+pub fn set_passphrase_at(conn: &Connection, device_id: Uuid, now: i64) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "UPDATE devices SET passphrase_at = ?2 WHERE id = ?1",
+        params![device_id, now],
+    )? == 1)
+}
+
+pub fn create_access_token(
+    conn: &Connection,
+    device_id: Uuid,
+    hash: &TokenHash,
+    expires_at: i64,
+) -> Result<(), StoreError> {
+    conn.execute(
+        "INSERT INTO access_tokens (hash, device_id, expires_at) VALUES (?1, ?2, ?3)",
+        params![hash.as_bytes(), device_id, expires_at],
+    )?;
+    Ok(())
+}
+
+/// The owner of a live access token: unexpired, device not revoked, user
+/// not disabled. `None` otherwise.
+pub fn access_token_owner(
+    conn: &Connection,
+    hash: &TokenHash,
+    now: i64,
+) -> Result<Option<TokenOwner>, StoreError> {
+    Ok(conn
+        .query_row(
+            "SELECT d.id, d.user_id FROM access_tokens t
+             JOIN devices d ON d.id = t.device_id
+             JOIN users u ON u.id = d.user_id
+             WHERE t.hash = ?1 AND t.expires_at > ?2 AND d.revoked_at IS NULL AND u.disabled = 0",
+            params![hash.as_bytes(), now],
+            |row| {
+                Ok(TokenOwner {
+                    device_id: row.get(0)?,
+                    user_id: row.get(1)?,
+                })
+            },
+        )
+        .optional()?)
+}
+
+pub fn purge_expired_access_tokens(conn: &Connection, now: i64) -> Result<usize, StoreError> {
+    Ok(conn.execute("DELETE FROM access_tokens WHERE expires_at <= ?1", [now])?)
+}
+
+/// Housekeeping, run with refreshes: expired access tokens, rotated refresh
+/// tokens retired before `history_before` (reuse of anything older is then
+/// just an unknown token), expired invites, and used or expired setup
+/// tokens. Returns the rows removed.
+pub fn purge_stale(conn: &Connection, now: i64, history_before: i64) -> Result<usize, StoreError> {
+    let mut removed = purge_expired_access_tokens(conn, now)?;
+    removed += conn.execute(
+        "DELETE FROM refresh_history WHERE retired_at < ?1",
+        [history_before],
+    )?;
+    removed += conn.execute("DELETE FROM invites WHERE expires_at <= ?1", [now])?;
+    removed += conn.execute(
+        "DELETE FROM setup_tokens WHERE used_at IS NOT NULL OR expires_at <= ?1",
+        [now],
+    )?;
+    Ok(removed)
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::store::{create_user, delete_user, set_disabled, test_conn};
+    use halo_server_auth::hash_token;
+
+    #[test]
+    fn refresh_rotation_keeps_history() {
+        let conn = test_conn();
+        let user = create_user(&conn, "ada", false, 0).unwrap();
+        let r1 = hash_token("r1");
+        let device =
+            create_device(&conn, user.id, "Mac", "macOS", &r1, Some("10.0.0.1"), 5).unwrap();
+        assert_eq!(get_device(&conn, device.id).unwrap().unwrap(), device);
+        assert_eq!(
+            device_by_refresh(&conn, &r1).unwrap().unwrap().id,
+            device.id
+        );
+        let r2 = hash_token("r2");
+        assert!(rotate_refresh(&conn, device.id, &r1, &r2, None, 9).unwrap());
+        assert!(!rotate_refresh(&conn, device.id, &r1, &hash_token("r3"), None, 9).unwrap());
+        assert!(device_by_refresh(&conn, &r1).unwrap().is_none());
+        assert_eq!(
+            device_by_retired_refresh(&conn, &r1).unwrap(),
+            Some(device.id)
+        );
+        let seen = device_by_refresh(&conn, &r2).unwrap().unwrap();
+        assert_eq!(seen.last_seen_at, 9);
+        assert_eq!(seen.last_ip.as_deref(), Some("10.0.0.1"));
+    }
+
+    #[test]
+    fn only_the_previous_token_has_a_one_time_grace() {
+        let conn = test_conn();
+        let user = create_user(&conn, "ada", false, 0).unwrap();
+        let (r1, r2, r3) = (hash_token("r1"), hash_token("r2"), hash_token("r3"));
+        let device = create_device(&conn, user.id, "Mac", "macOS", &r1, None, 0).unwrap();
+        assert!(rotate_refresh(&conn, device.id, &r1, &r2, None, 100).unwrap());
+        assert!(rotate_refresh(&conn, device.id, &r2, &r3, None, 110).unwrap());
+        // r1 is no longer the previous token; r2 is, until 110 + 60.
+        assert_eq!(take_refresh_grace(&conn, &r1, 111).unwrap(), None);
+        assert_eq!(
+            take_refresh_grace(&conn, &r2, 171).unwrap(),
+            None,
+            "too late"
+        );
+        assert_eq!(
+            take_refresh_grace(&conn, &r2, 170).unwrap(),
+            Some(device.id)
+        );
+        assert_eq!(take_refresh_grace(&conn, &r2, 170).unwrap(), None, "once");
+        // The lost current token is retired without a grace.
+        let r4 = hash_token("r4");
+        assert!(replace_current_refresh(&conn, device.id, &r4, Some("10.0.0.2"), 170).unwrap());
+        assert_eq!(
+            device_by_retired_refresh(&conn, &r3).unwrap(),
+            Some(device.id)
+        );
+        assert_eq!(take_refresh_grace(&conn, &r3, 170).unwrap(), None);
+        let now = device_by_refresh(&conn, &r4).unwrap().unwrap();
+        assert_eq!(
+            (now.last_seen_at, now.last_ip.as_deref()),
+            (170, Some("10.0.0.2"))
+        );
+        // Revoking ends any grace and the current token, but keeps it known.
+        let r5 = hash_token("r5");
+        assert!(rotate_refresh(&conn, device.id, &r4, &r5, None, 200).unwrap());
+        revoke_device(&conn, device.id, 201).unwrap();
+        assert_eq!(take_refresh_grace(&conn, &r4, 201).unwrap(), None);
+        assert!(!replace_current_refresh(&conn, device.id, &hash_token("r6"), None, 201).unwrap());
+        let revoked = device_by_refresh(&conn, &r5).unwrap().unwrap();
+        assert_eq!(revoked.revoked_at, Some(201));
+    }
+
+    #[test]
+    fn stale_rows_are_purged() {
+        let conn = test_conn();
+        let user = create_user(&conn, "ada", false, 0).unwrap();
+        let (r1, r2, r3) = (hash_token("r1"), hash_token("r2"), hash_token("r3"));
+        let device = create_device(&conn, user.id, "Mac", "macOS", &r1, None, 0).unwrap();
+        rotate_refresh(&conn, device.id, &r1, &r2, None, 10).unwrap();
+        rotate_refresh(&conn, device.id, &r2, &r3, None, 500).unwrap();
+        create_access_token(&conn, device.id, &hash_token("a1"), 100).unwrap();
+        create_access_token(&conn, device.id, &hash_token("a2"), 900).unwrap();
+        crate::store::create_invite(&conn, user.id, &hash_token("i1"), 100).unwrap();
+        crate::store::create_invite(&conn, user.id, &hash_token("i2"), 900).unwrap();
+        let (s1, s2, s3) = (hash_token("s1"), hash_token("s2"), hash_token("s3"));
+        crate::store::create_setup_token(&conn, &s1, None, None).unwrap();
+        crate::store::create_setup_token(&conn, &s2, Some(user.id), Some(100)).unwrap();
+        crate::store::create_setup_token(&conn, &s3, None, None).unwrap();
+        crate::store::mark_setup_token_used(&conn, &s3, 50).unwrap();
+        // At 200, keeping history from 100 on: a1, r1, i1, s2 and s3 go.
+        assert_eq!(purge_stale(&conn, 200, 100).unwrap(), 5);
+        assert_eq!(device_by_retired_refresh(&conn, &r1).unwrap(), None);
+        assert_eq!(
+            device_by_retired_refresh(&conn, &r2).unwrap(),
+            Some(device.id)
+        );
+        assert!(crate::store::find_invite(&conn, &hash_token("i2"))
+            .unwrap()
+            .is_some());
+        assert!(crate::store::find_setup_token(&conn, &s1)
+            .unwrap()
+            .is_some());
+        assert!(crate::store::find_setup_token(&conn, &s3)
+            .unwrap()
+            .is_none());
+    }
+
+    #[test]
+    fn access_tokens_stop_on_expiry_revoke_and_disable() {
+        let conn = test_conn();
+        let user = create_user(&conn, "ada", false, 0).unwrap();
+        let device =
+            create_device(&conn, user.id, "Mac", "macOS", &hash_token("r"), None, 0).unwrap();
+        let access = hash_token("a");
+        create_access_token(&conn, device.id, &access, 100).unwrap();
+        let owner = TokenOwner {
+            device_id: device.id,
+            user_id: user.id,
+        };
+        assert_eq!(access_token_owner(&conn, &access, 99).unwrap(), Some(owner));
+        assert_eq!(access_token_owner(&conn, &access, 100).unwrap(), None);
+        set_disabled(&conn, user.id, true).unwrap();
+        assert_eq!(access_token_owner(&conn, &access, 50).unwrap(), None);
+        set_disabled(&conn, user.id, false).unwrap();
+        assert_eq!(purge_expired_access_tokens(&conn, 50).unwrap(), 0);
+        assert!(revoke_device(&conn, device.id, 60).unwrap());
+        assert!(!revoke_device(&conn, device.id, 61).unwrap());
+        assert_eq!(access_token_owner(&conn, &access, 50).unwrap(), None);
+        let revoked = get_device(&conn, device.id).unwrap().unwrap();
+        assert_eq!(revoked.revoked_at, Some(60));
+        // Still found, so a refresh can report the revocation.
+        assert_eq!(
+            device_by_refresh(&conn, &hash_token("r"))
+                .unwrap()
+                .unwrap()
+                .revoked_at,
+            Some(60)
+        );
+        assert!(!rotate_refresh(
+            &conn,
+            device.id,
+            &hash_token("r"),
+            &hash_token("x"),
+            None,
+            61
+        )
+        .unwrap());
+    }
+
+    #[test]
+    fn user_wide_revoke_listing_and_cascade() {
+        let conn = test_conn();
+        let ada = create_user(&conn, "ada", false, 0).unwrap();
+        let bob = create_user(&conn, "bob", false, 0).unwrap();
+        let d1 = create_device(&conn, ada.id, "Mac", "macOS", &hash_token("1"), None, 1).unwrap();
+        let d2 = create_device(&conn, ada.id, "iPhone", "iOS", &hash_token("2"), None, 2).unwrap();
+        let d3 = create_device(&conn, bob.id, "Mac", "macOS", &hash_token("3"), None, 3).unwrap();
+        revoke_device(&conn, d1.id, 4).unwrap();
+        assert_eq!(revoke_user_devices(&conn, ada.id, 5).unwrap(), vec![d2.id]);
+        let all: Vec<Uuid> = list_devices(&conn, None)
+            .unwrap()
+            .iter()
+            .map(|d| d.id)
+            .collect();
+        assert_eq!(all, [d3.id, d2.id, d1.id]);
+        assert_eq!(list_devices(&conn, Some(bob.id)).unwrap().len(), 1);
+        assert!(set_passphrase_at(&conn, d3.id, 7).unwrap());
+        assert_eq!(
+            get_device(&conn, d3.id).unwrap().unwrap().passphrase_at,
+            Some(7)
+        );
+        delete_user(&conn, bob.id).unwrap();
+        assert!(get_device(&conn, d3.id).unwrap().is_none());
+    }
+}
diff --git a/crates/server/src/store/invites.rs b/crates/server/src/store/invites.rs
new file mode 100644
index 0000000..2916167
--- /dev/null
+++ b/crates/server/src/store/invites.rs
@@ -0,0 +1,92 @@
+use halo_server_auth::TokenHash;
+use rusqlite::{params, Connection, OptionalExtension};
+use uuid::Uuid;
+
+use crate::StoreError;
+
+/// An invite row. Usable while `used_at` is `None` and `now < expires_at`
+/// (see `halo_server_auth::invite_is_usable`).
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct Invite {
+    pub user_id: Uuid,
+    pub expires_at: i64,
+    pub used_at: Option<i64>,
+}
+
+pub fn create_invite(
+    conn: &Connection,
+    user_id: Uuid,
+    hash: &TokenHash,
+    expires_at: i64,
+) -> Result<(), StoreError> {
+    conn.execute(
+        "INSERT INTO invites (token_hash, user_id, expires_at) VALUES (?1, ?2, ?3)",
+        params![hash.as_bytes(), user_id, expires_at],
+    )?;
+    Ok(())
+}
+
+/// Drops every invite of the user (before re-issuing one).
+pub fn delete_invites_for(conn: &Connection, user_id: Uuid) -> Result<usize, StoreError> {
+    Ok(conn.execute("DELETE FROM invites WHERE user_id = ?1", [user_id])?)
+}
+
+pub fn find_invite(conn: &Connection, hash: &TokenHash) -> Result<Option<Invite>, StoreError> {
+    Ok(conn
+        .query_row(
+            "SELECT user_id, expires_at, used_at FROM invites WHERE token_hash = ?1",
+            [hash.as_bytes()],
+            |row| {
+                Ok(Invite {
+                    user_id: row.get(0)?,
+                    expires_at: row.get(1)?,
+                    used_at: row.get(2)?,
+                })
+            },
+        )
+        .optional()?)
+}
+
+/// Marks the invite used. Returns false if it was already used or is unknown,
+/// so two racing completions can't both succeed.
+pub fn mark_invite_used(conn: &Connection, hash: &TokenHash, now: i64) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "UPDATE invites SET used_at = ?2 WHERE token_hash = ?1 AND used_at IS NULL",
+        params![hash.as_bytes(), now],
+    )? == 1)
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::store::{create_user, delete_user, test_conn};
+    use halo_server_auth::hash_token;
+
+    #[test]
+    fn invites_are_found_by_hash_and_used_once() {
+        let conn = test_conn();
+        let user = create_user(&conn, "ada", false, 0).unwrap();
+        let hash = hash_token("invite-token");
+        create_invite(&conn, user.id, &hash, 100).unwrap();
+        let invite = find_invite(&conn, &hash).unwrap().unwrap();
+        assert_eq!(
+            invite,
+            Invite {
+                user_id: user.id,
+                expires_at: 100,
+                used_at: None
+            }
+        );
+        assert!(find_invite(&conn, &hash_token("other")).unwrap().is_none());
+        assert!(mark_invite_used(&conn, &hash, 50).unwrap());
+        assert!(!mark_invite_used(&conn, &hash, 51).unwrap());
+        assert_eq!(
+            find_invite(&conn, &hash).unwrap().unwrap().used_at,
+            Some(50)
+        );
+        assert_eq!(delete_invites_for(&conn, user.id).unwrap(), 1);
+        create_invite(&conn, user.id, &hash, 100).unwrap();
+        delete_user(&conn, user.id).unwrap();
+        assert!(find_invite(&conn, &hash).unwrap().is_none(), "cascade");
+    }
+}
diff --git a/crates/server/src/store/keys.rs b/crates/server/src/store/keys.rs
new file mode 100644
index 0000000..7171bee
--- /dev/null
+++ b/crates/server/src/store/keys.rs
@@ -0,0 +1,113 @@
+use rusqlite::{params, Connection, OptionalExtension};
+use uuid::Uuid;
+
+use crate::StoreError;
+
+/// A user's public keys and wrapped private keys, all opaque.
+#[derive(Clone, PartialEq, Eq)]
+pub struct StoredKeyPair {
+    pub public_x25519: Vec<u8>,
+    pub public_ed25519: Vec<u8>,
+    pub wrapped_by_passphrase: Vec<u8>,
+    pub wrapped_by_recovery: Vec<u8>,
+    pub updated_at: i64,
+}
+
+impl std::fmt::Debug for StoredKeyPair {
+    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
+        f.debug_struct("StoredKeyPair")
+            .field("updated_at", &self.updated_at)
+            .finish_non_exhaustive()
+    }
+}
+
+pub fn get_key_pair(conn: &Connection, user_id: Uuid) -> Result<Option<StoredKeyPair>, StoreError> {
+    Ok(conn
+        .query_row(
+            "SELECT public_x25519, public_ed25519, wrapped_by_passphrase, wrapped_by_recovery, updated_at
+             FROM user_keys WHERE user_id = ?1",
+            [user_id],
+            |row| {
+                Ok(StoredKeyPair {
+                    public_x25519: row.get(0)?,
+                    public_ed25519: row.get(1)?,
+                    wrapped_by_passphrase: row.get(2)?,
+                    wrapped_by_recovery: row.get(3)?,
+                    updated_at: row.get(4)?,
+                })
+            },
+        )
+        .optional()?)
+}
+
+/// First upload only: returns false (and changes nothing) if one exists.
+/// `pair.updated_at` is ignored in favour of `now`.
+pub fn insert_key_pair(
+    conn: &Connection,
+    user_id: Uuid,
+    pair: &StoredKeyPair,
+    now: i64,
+) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "INSERT OR IGNORE INTO user_keys
+         (user_id, public_x25519, public_ed25519, wrapped_by_passphrase, wrapped_by_recovery, updated_at)
+         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
+        params![
+            user_id,
+            pair.public_x25519,
+            pair.public_ed25519,
+            pair.wrapped_by_passphrase,
+            pair.wrapped_by_recovery,
+            now
+        ],
+    )? == 1)
+}
+
+/// Replaces only the passphrase wrap. Returns false if the user has no key pair.
+pub fn update_passphrase_wrap(
+    conn: &Connection,
+    user_id: Uuid,
+    wrapped: &[u8],
+    now: i64,
+) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "UPDATE user_keys SET wrapped_by_passphrase = ?2, updated_at = ?3 WHERE user_id = ?1",
+        params![user_id, wrapped, now],
+    )? == 1)
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::store::{create_user, test_conn};
+
+    #[test]
+    fn key_pair_is_set_once_and_passphrase_wrap_replaced() {
+        let conn = test_conn();
+        let user = create_user(&conn, "ada", false, 0).unwrap();
+        assert!(get_key_pair(&conn, user.id).unwrap().is_none());
+        assert!(!update_passphrase_wrap(&conn, user.id, &[1], 1).unwrap());
+        let pair = StoredKeyPair {
+            public_x25519: vec![1; 32],
+            public_ed25519: vec![2; 32],
+            wrapped_by_passphrase: vec![3; 10],
+            wrapped_by_recovery: vec![4; 10],
+            updated_at: 0,
+        };
+        assert!(insert_key_pair(&conn, user.id, &pair, 5).unwrap());
+        let other = StoredKeyPair {
+            public_x25519: vec![9; 32],
+            ..pair.clone()
+        };
+        assert!(!insert_key_pair(&conn, user.id, &other, 6).unwrap());
+        let stored = get_key_pair(&conn, user.id).unwrap().unwrap();
+        assert_eq!(stored.public_x25519, vec![1; 32]);
+        assert_eq!(stored.updated_at, 5);
+        assert!(update_passphrase_wrap(&conn, user.id, &[7; 12], 8).unwrap());
+        let stored = get_key_pair(&conn, user.id).unwrap().unwrap();
+        assert_eq!(stored.wrapped_by_passphrase, vec![7; 12]);
+        assert_eq!(stored.wrapped_by_recovery, vec![4; 10]);
+        assert_eq!(stored.updated_at, 8);
+        assert!(!format!("{stored:?}").contains("[7"));
+    }
+}
diff --git a/crates/server/src/store/mod.rs b/crates/server/src/store/mod.rs
new file mode 100644
index 0000000..926cea2
--- /dev/null
+++ b/crates/server/src/store/mod.rs
@@ -0,0 +1,56 @@
+//! Synchronous store functions over a `rusqlite::Connection` (or a
+//! `Transaction`, which derefs to one). Callers pick the transaction scope;
+//! async code reaches these through [`crate::Db::run`].
+//!
+//! Ids are UUID BLOBs, times Unix seconds, tokens SHA-256 hashes only.
+
+mod admin_sessions;
+mod devices;
+mod invites;
+mod keys;
+mod records;
+mod settings;
+mod setup;
+mod throttle;
+mod users;
+mod vaults;
+
+pub use admin_sessions::{
+    create_admin_session, delete_admin_session, delete_admin_sessions_for, get_admin_session,
+    touch_admin_session, AdminSession,
+};
+pub use devices::{
+    access_token_owner, create_access_token, create_device, device_by_refresh,
+    device_by_retired_refresh, get_device, list_devices, purge_expired_access_tokens, purge_stale,
+    replace_current_refresh, revoke_device, revoke_user_devices, rotate_refresh, set_passphrase_at,
+    take_refresh_grace, Device, TokenOwner, REFRESH_GRACE_SECS,
+};
+pub use invites::{create_invite, delete_invites_for, find_invite, mark_invite_used, Invite};
+pub use keys::{get_key_pair, insert_key_pair, update_passphrase_wrap, StoredKeyPair};
+pub use records::{apply_push, changes, vault_head, PushOutcome};
+pub use settings::{
+    get_settings, set_settings, ServerSettings, ACCESS_TTL_RANGE_SECS, DEFAULT_ACCESS_TTL_SECS,
+    DEFAULT_IDLE_LIMIT_DAYS,
+};
+pub use setup::{
+    create_setup_token, delete_first_admin_setup_tokens, find_setup_token, mark_setup_token_used,
+    SetupToken,
+};
+pub use throttle::{clear_throttle, get_throttle, put_throttle};
+pub use users::{
+    accept_totp_step, count_admins, create_user, delete_user, find_user_by_name, get_user,
+    list_users, set_admin, set_credentials, set_disabled, set_password_hash, user_secrets,
+    user_secrets_by_name, validate_username, User, UserSecrets,
+};
+pub use vaults::{
+    create_vault, delete_vault, get_vault, grant_for, vault_members, vault_stats, vaults_for_user,
+    vaults_owned_by, CreateVault, GrantRow, Vault, VaultStats,
+};
+
+#[cfg(test)]
+pub(crate) fn test_conn() -> rusqlite::Connection {
+    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
+    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
+    crate::db::migrate(&mut conn).unwrap();
+    conn
+}
diff --git a/crates/server/src/store/records.rs b/crates/server/src/store/records.rs
new file mode 100644
index 0000000..9a2bf9a
--- /dev/null
+++ b/crates/server/src/store/records.rs
@@ -0,0 +1,280 @@
+//! Records with a per-vault, strictly increasing `seq`.
+
+use halo_server_api::{Blob, ChangesResponse, PushResult, RecordIn, RecordOut};
+use rusqlite::{params, Connection, OptionalExtension, Row};
+use uuid::Uuid;
+
+use crate::StoreError;
+
+/// What a push did: per-record results in request order, and the highest
+/// `seq` written (`None` if every record conflicted).
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct PushOutcome {
+    pub results: Vec<PushResult>,
+    pub last_seq: Option<u64>,
+}
+
+fn seq_out(seq: i64) -> u64 {
+    u64::try_from(seq).unwrap_or(0)
+}
+
+fn seq_in(seq: u64) -> i64 {
+    i64::try_from(seq).unwrap_or(i64::MAX)
+}
+
+fn record_from_row(row: &Row<'_>) -> rusqlite::Result<RecordOut> {
+    Ok(RecordOut {
+        id: row.get(0)?,
+        rtype: row.get(1)?,
+        schema: row.get(2)?,
+        seq: seq_out(row.get(3)?),
+        envelope: Blob(row.get(4)?),
+        deleted: row.get(5)?,
+    })
+}
+
+const RECORD_COLUMNS: &str = "id, rtype, schema, seq, envelope, deleted";
+
+/// The vault's latest `seq`: the highest ever assigned, 0 if none.
+pub fn vault_head(conn: &Connection, vault_id: Uuid) -> Result<u64, StoreError> {
+    let next: Option<i64> = conn
+        .query_row(
+            "SELECT next_seq FROM vault_seq WHERE vault_id = ?1",
+            [vault_id],
+            |row| row.get(0),
+        )
+        .optional()?;
+    Ok(next.map_or(0, |next| seq_out(next - 1)))
+}
+
+/// Records with `seq > cursor`, ascending, at most `limit` (callers clamp
+/// it), and the vault's `head`. Callers refuse a `cursor` above `head`.
+pub fn changes(
+    conn: &Connection,
+    vault_id: Uuid,
+    cursor: u64,
+    limit: u32,
+) -> Result<ChangesResponse, StoreError> {
+    let mut stmt = conn.prepare(&format!(
+        "SELECT {RECORD_COLUMNS} FROM records WHERE vault_id = ?1 AND seq > ?2
+         ORDER BY seq LIMIT ?3"
+    ))?;
+    let rows = stmt.query_map(
+        params![vault_id, seq_in(cursor), i64::from(limit) + 1],
+        record_from_row,
+    )?;
+    let mut records: Vec<RecordOut> = rows.collect::<Result<_, _>>()?;
+    let more = records.len() > limit as usize;
+    records.truncate(limit as usize);
+    let next_cursor = records.last().map_or(cursor, |r| r.seq);
+    Ok(ChangesResponse {
+        records,
+        next_cursor,
+        more,
+        head: vault_head(conn, vault_id)?,
+    })
+}
+
+/// Applies a batch. A record is written when the stored copy's `seq` equals
+/// its `base_seq`, or when there's no stored copy (whatever `base_seq` says);
+/// otherwise it's a conflict carrying the stored copy. Each write takes the
+/// vault's next `seq`. Run inside a (write) transaction.
+pub fn apply_push(
+    conn: &Connection,
+    vault_id: Uuid,
+    records: &[RecordIn],
+    now: i64,
+) -> Result<PushOutcome, StoreError> {
+    let mut next: i64 = conn.query_row(
+        "SELECT next_seq FROM vault_seq WHERE vault_id = ?1",
+        [vault_id],
+        |row| row.get(0),
+    )?;
+    let mut results = Vec::with_capacity(records.len());
+    let mut last_seq = None;
+    for record in records {
+        let stored = conn
+            .query_row(
+                &format!("SELECT {RECORD_COLUMNS} FROM records WHERE vault_id = ?1 AND id = ?2"),
+                params![vault_id, record.id],
+                record_from_row,
+            )
+            .optional()?;
+        if let Some(server) = stored {
+            if server.seq != record.base_seq {
+                results.push(PushResult::Conflict {
+                    id: record.id.clone(),
+                    server,
+                });
+                continue;
+            }
+        }
+        let seq = next;
+        next += 1;
+        conn.execute(
+            "INSERT INTO records (vault_id, id, rtype, schema, seq, envelope, deleted, updated_at)
+             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
+             ON CONFLICT (vault_id, id) DO UPDATE SET
+               rtype = excluded.rtype, schema = excluded.schema, seq = excluded.seq,
+               envelope = excluded.envelope, deleted = excluded.deleted,
+               updated_at = excluded.updated_at",
+            params![
+                vault_id,
+                record.id,
+                record.rtype,
+                record.schema,
+                seq,
+                record.envelope.as_bytes(),
+                record.deleted,
+                now
+            ],
+        )?;
+        results.push(PushResult::Ok {
+            id: record.id.clone(),
+            seq: seq_out(seq),
+        });
+        last_seq = Some(seq_out(seq));
+    }
+    conn.execute(
+        "UPDATE vault_seq SET next_seq = ?2 WHERE vault_id = ?1",
+        params![vault_id, next],
+    )?;
+    Ok(PushOutcome { results, last_seq })
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::store::{create_user, create_vault, delete_vault, test_conn, vault_stats};
+
+    fn rec(id: &str, base_seq: u64, body: u8) -> RecordIn {
+        RecordIn {
+            id: id.into(),
+            rtype: "host".into(),
+            schema: 1,
+            base_seq,
+            envelope: Blob(vec![body; 4]),
+            deleted: false,
+        }
+    }
+
+    fn setup() -> (Connection, Uuid) {
+        let conn = test_conn();
+        let ada = create_user(&conn, "ada", false, 0).unwrap();
+        let vault = Uuid::new_v4();
+        create_vault(&conn, vault, ada.id, &[1], 0).unwrap();
+        (conn, vault)
+    }
+
+    #[test]
+    fn writes_take_increasing_seqs_and_conflicts_return_the_stored_copy() {
+        let (conn, vault) = setup();
+        let out = apply_push(&conn, vault, &[rec("a", 0, 1), rec("b", 0, 2)], 10).unwrap();
+        assert_eq!(
+            out.results,
+            vec![
+                PushResult::Ok {
+                    id: "a".into(),
+                    seq: 1
+                },
+                PushResult::Ok {
+                    id: "b".into(),
+                    seq: 2
+                }
+            ]
+        );
+        assert_eq!(out.last_seq, Some(2));
+        // Stale base: conflict with the server copy; fresh base: ok.
+        let out = apply_push(&conn, vault, &[rec("a", 0, 9), rec("b", 2, 3)], 11).unwrap();
+        match &out.results[0] {
+            PushResult::Conflict { id, server } => {
+                assert_eq!(id, "a");
+                assert_eq!((server.seq, server.envelope.as_bytes()), (1, &[1u8; 4][..]));
+            }
+            other => panic!("expected conflict, got {other:?}"),
+        }
+        assert_eq!(
+            out.results[1],
+            PushResult::Ok {
+                id: "b".into(),
+                seq: 3
+            }
+        );
+        // A record the server doesn't have is accepted whatever its base.
+        let out = apply_push(&conn, vault, &[rec("c", 42, 4)], 12).unwrap();
+        assert_eq!(
+            out.results[0],
+            PushResult::Ok {
+                id: "c".into(),
+                seq: 4
+            }
+        );
+        // All conflicts: no seq written.
+        let out = apply_push(&conn, vault, &[rec("c", 1, 4)], 13).unwrap();
+        assert_eq!(out.last_seq, None);
+    }
+
+    #[test]
+    fn duplicate_ids_in_one_batch_conflict_after_the_first() {
+        let (conn, vault) = setup();
+        let out = apply_push(&conn, vault, &[rec("a", 0, 1), rec("a", 0, 2)], 1).unwrap();
+        assert!(matches!(out.results[0], PushResult::Ok { seq: 1, .. }));
+        assert!(matches!(out.results[1], PushResult::Conflict { .. }));
+    }
+
+    #[test]
+    fn changes_page_in_seq_order_with_tombstones() {
+        let (conn, vault) = setup();
+        let batch: Vec<_> = (0..5).map(|i| rec(&format!("r{i}"), 0, i)).collect();
+        apply_push(&conn, vault, &batch, 1).unwrap();
+        let mut delete = rec("r1", 2, 0);
+        delete.deleted = true;
+        delete.envelope = Blob::default();
+        apply_push(&conn, vault, &[delete], 2).unwrap();
+
+        assert_eq!(changes(&conn, vault, 0, 1).unwrap().head, 6);
+        let page = changes(&conn, vault, 0, 2).unwrap();
+        let ids: Vec<_> = page
+            .records
+            .iter()
+            .map(|r| (r.id.as_str(), r.seq))
+            .collect();
+        assert_eq!(ids, [("r0", 1), ("r2", 3)]);
+        assert_eq!((page.next_cursor, page.more), (3, true));
+        let page = changes(&conn, vault, 3, 10).unwrap();
+        let ids: Vec<_> = page.records.iter().map(|r| r.id.as_str()).collect();
+        assert_eq!(ids, ["r3", "r4", "r1"]);
+        assert!(page.records[2].deleted && page.records[2].envelope.is_empty());
+        assert_eq!((page.next_cursor, page.more), (6, false));
+        let page = changes(&conn, vault, 6, 10).unwrap();
+        assert!(page.records.is_empty());
+        assert_eq!((page.next_cursor, page.more), (6, false));
+
+        let stats = &vault_stats(&conn).unwrap()[0];
+        assert_eq!((stats.record_count, stats.size_bytes), (4, 16));
+        assert_eq!(stats.last_change, Some(2));
+        delete_vault(&conn, vault, 3).unwrap();
+        let page = changes(&conn, vault, 0, 10).unwrap();
+        assert!(page.records.is_empty());
+        assert_eq!(page.head, 6, "the counter outlives the records");
+    }
+
+    #[test]
+    fn a_recreated_vault_carries_on_above_its_old_seqs() {
+        let (conn, vault) = setup();
+        assert_eq!(vault_head(&conn, vault).unwrap(), 0);
+        apply_push(&conn, vault, &[rec("a", 0, 1), rec("b", 0, 2)], 1).unwrap();
+        let owner = crate::store::get_vault(&conn, vault)
+            .unwrap()
+            .unwrap()
+            .owner_id;
+        delete_vault(&conn, vault, 2).unwrap();
+        create_vault(&conn, vault, owner, &[1], 3).unwrap();
+        let out = apply_push(&conn, vault, &[rec("a", 0, 3)], 4).unwrap();
+        assert_eq!(out.last_seq, Some(3));
+        let page = changes(&conn, vault, 0, 10).unwrap();
+        assert_eq!(page.records.len(), 1);
+        assert_eq!((page.head, page.next_cursor), (3, 3));
+        assert_eq!(vault_head(&conn, Uuid::new_v4()).unwrap(), 0);
+    }
+}
diff --git a/crates/server/src/store/settings.rs b/crates/server/src/store/settings.rs
new file mode 100644
index 0000000..39d5a0b
--- /dev/null
+++ b/crates/server/src/store/settings.rs
@@ -0,0 +1,206 @@
+//! Server settings → Sessions, stored as `server_settings` key/value rows.
+
+use std::ops::RangeInclusive;
+
+use halo_server_api::SessionSettings;
+use rusqlite::{params, Connection, OptionalExtension};
+
+use crate::StoreError;
+
+pub const DEFAULT_ACCESS_TTL_SECS: i64 = 3600;
+/// 5 minutes to 24 hours.
+pub const ACCESS_TTL_RANGE_SECS: RangeInclusive<i64> = 300..=86_400;
+pub const DEFAULT_IDLE_LIMIT_DAYS: u32 = 30;
+const IDLE_RANGE_DAYS: RangeInclusive<u32> = 1..=3650;
+const PASSPHRASE_RANGE_DAYS: RangeInclusive<u32> = 1..=365;
+
+/// Session policy (spec §4, Server settings → Sessions).
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub struct ServerSettings {
+    /// Access-token lifetime = re-check interval.
+    pub access_ttl_secs: i64,
+    /// `None` = never expire idle devices.
+    pub idle_limit_days: Option<u32>,
+    /// `None` = off.
+    pub passphrase_every_days: Option<u32>,
+}
+
+impl Default for ServerSettings {
+    fn default() -> Self {
+        ServerSettings {
+            access_ttl_secs: DEFAULT_ACCESS_TTL_SECS,
+            idle_limit_days: Some(DEFAULT_IDLE_LIMIT_DAYS),
+            passphrase_every_days: None,
+        }
+    }
+}
+
+impl ServerSettings {
+    pub fn validate(&self) -> Result<(), StoreError> {
+        if !ACCESS_TTL_RANGE_SECS.contains(&self.access_ttl_secs) {
+            return Err(StoreError::InvalidSetting(
+                "the re-check interval must be between 5 minutes and 24 hours",
+            ));
+        }
+        if self
+            .idle_limit_days
+            .is_some_and(|d| !IDLE_RANGE_DAYS.contains(&d))
+        {
+            return Err(StoreError::InvalidSetting(
+                "the idle limit must be 1-3650 days or never",
+            ));
+        }
+        if self
+            .passphrase_every_days
+            .is_some_and(|d| !PASSPHRASE_RANGE_DAYS.contains(&d))
+        {
+            return Err(StoreError::InvalidSetting(
+                "the passphrase interval must be 1-365 days or off",
+            ));
+        }
+        Ok(())
+    }
+
+    /// The idle limit in seconds, if any.
+    pub fn idle_limit_secs(&self) -> Option<i64> {
+        self.idle_limit_days.map(|d| i64::from(d) * 86_400)
+    }
+
+    /// The copy sent with every token response.
+    pub fn to_api(&self) -> SessionSettings {
+        SessionSettings {
+            access_ttl_secs: u64::try_from(self.access_ttl_secs).unwrap_or(0),
+            idle_limit_days: self.idle_limit_days,
+            passphrase_every_days: self.passphrase_every_days,
+        }
+    }
+}
+
+fn read(conn: &Connection, key: &str) -> Result<Option<String>, StoreError> {
+    Ok(conn
+        .query_row(
+            "SELECT value FROM server_settings WHERE key = ?1",
+            [key],
+            |row| row.get(0),
+        )
+        .optional()?)
+}
+
+fn write(conn: &Connection, key: &str, value: &str) -> Result<(), StoreError> {
+    conn.execute(
+        "INSERT INTO server_settings (key, value) VALUES (?1, ?2)
+         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
+        params![key, value],
+    )?;
+    Ok(())
+}
+
+fn optional_days(text: Option<String>, default: Option<u32>) -> Option<u32> {
+    match text.as_deref() {
+        None => default,
+        Some("never") | Some("off") => None,
+        Some(n) => n.parse().ok().or(default),
+    }
+}
+
+/// Stored settings, with defaults for anything unset or unreadable.
+pub fn get_settings(conn: &Connection) -> Result<ServerSettings, StoreError> {
+    let defaults = ServerSettings::default();
+    let settings = ServerSettings {
+        access_ttl_secs: read(conn, "access_ttl_secs")?
+            .and_then(|v| v.parse().ok())
+            .filter(|v| ACCESS_TTL_RANGE_SECS.contains(v))
+            .unwrap_or(defaults.access_ttl_secs),
+        idle_limit_days: optional_days(read(conn, "idle_limit_days")?, defaults.idle_limit_days),
+        passphrase_every_days: optional_days(
+            read(conn, "passphrase_every_days")?,
+            defaults.passphrase_every_days,
+        ),
+    };
+    Ok(settings)
+}
+
+/// Validates and stores all three settings.
+pub fn set_settings(conn: &Connection, settings: &ServerSettings) -> Result<(), StoreError> {
+    settings.validate()?;
+    write(
+        conn,
+        "access_ttl_secs",
+        &settings.access_ttl_secs.to_string(),
+    )?;
+    write(
+        conn,
+        "idle_limit_days",
+        &settings
+            .idle_limit_days
+            .map_or_else(|| "never".to_string(), |d| d.to_string()),
+    )?;
+    write(
+        conn,
+        "passphrase_every_days",
+        &settings
+            .passphrase_every_days
+            .map_or_else(|| "off".to_string(), |d| d.to_string()),
+    )?;
+    Ok(())
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::store::test_conn;
+
+    #[test]
+    fn defaults_until_set_then_round_trip() {
+        let conn = test_conn();
+        let defaults = get_settings(&conn).unwrap();
+        assert_eq!(defaults, ServerSettings::default());
+        assert_eq!(defaults.idle_limit_secs(), Some(30 * 86_400));
+        let custom = ServerSettings {
+            access_ttl_secs: 600,
+            idle_limit_days: None,
+            passphrase_every_days: Some(14),
+        };
+        set_settings(&conn, &custom).unwrap();
+        assert_eq!(get_settings(&conn).unwrap(), custom);
+        assert_eq!(custom.idle_limit_secs(), None);
+        let api = custom.to_api();
+        assert_eq!(
+            (
+                api.access_ttl_secs,
+                api.idle_limit_days,
+                api.passphrase_every_days
+            ),
+            (600, None, Some(14))
+        );
+    }
+
+    #[test]
+    fn out_of_range_values_are_refused() {
+        let conn = test_conn();
+        for bad in [
+            ServerSettings {
+                access_ttl_secs: 299,
+                ..Default::default()
+            },
+            ServerSettings {
+                access_ttl_secs: 86_401,
+                ..Default::default()
+            },
+            ServerSettings {
+                idle_limit_days: Some(0),
+                ..Default::default()
+            },
+            ServerSettings {
+                passphrase_every_days: Some(0),
+                ..Default::default()
+            },
+        ] {
+            assert!(matches!(
+                set_settings(&conn, &bad),
+                Err(StoreError::InvalidSetting(_))
+            ));
+        }
+        assert_eq!(get_settings(&conn).unwrap(), ServerSettings::default());
+    }
+}
diff --git a/crates/server/src/store/setup.rs b/crates/server/src/store/setup.rs
new file mode 100644
index 0000000..4463e7e
--- /dev/null
+++ b/crates/server/src/store/setup.rs
@@ -0,0 +1,99 @@
+//! Setup tokens: the first-run link that creates the first admin
+//! (`user_id = None`, no expiry, replaced at every start while no admin
+//! exists) and `reset-admin` links (`user_id = Some`, with an expiry).
+
+use halo_server_auth::TokenHash;
+use rusqlite::{params, Connection, OptionalExtension};
+use uuid::Uuid;
+
+use crate::StoreError;
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct SetupToken {
+    /// `None`: creates the first admin. `Some`: resets that admin's password and TOTP.
+    pub user_id: Option<Uuid>,
+    pub expires_at: Option<i64>,
+    pub used_at: Option<i64>,
+}
+
+pub fn create_setup_token(
+    conn: &Connection,
+    hash: &TokenHash,
+    user_id: Option<Uuid>,
+    expires_at: Option<i64>,
+) -> Result<(), StoreError> {
+    conn.execute(
+        "INSERT INTO setup_tokens (token_hash, user_id, expires_at) VALUES (?1, ?2, ?3)",
+        params![hash.as_bytes(), user_id, expires_at],
+    )?;
+    Ok(())
+}
+
+/// Removes every first-admin token (a new one replaces them; or an admin now exists).
+pub fn delete_first_admin_setup_tokens(conn: &Connection) -> Result<usize, StoreError> {
+    Ok(conn.execute("DELETE FROM setup_tokens WHERE user_id IS NULL", [])?)
+}
+
+pub fn find_setup_token(
+    conn: &Connection,
+    hash: &TokenHash,
+) -> Result<Option<SetupToken>, StoreError> {
+    Ok(conn
+        .query_row(
+            "SELECT user_id, expires_at, used_at FROM setup_tokens WHERE token_hash = ?1",
+            [hash.as_bytes()],
+            |row| {
+                Ok(SetupToken {
+                    user_id: row.get(0)?,
+                    expires_at: row.get(1)?,
+                    used_at: row.get(2)?,
+                })
+            },
+        )
+        .optional()?)
+}
+
+/// Returns false if already used or unknown.
+pub fn mark_setup_token_used(
+    conn: &Connection,
+    hash: &TokenHash,
+    now: i64,
+) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "UPDATE setup_tokens SET used_at = ?2 WHERE token_hash = ?1 AND used_at IS NULL",
+        params![hash.as_bytes(), now],
+    )? == 1)
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::store::{create_user, test_conn};
+    use halo_server_auth::hash_token;
+
+    #[test]
+    fn first_admin_and_reset_tokens() {
+        let conn = test_conn();
+        let first = hash_token("first");
+        create_setup_token(&conn, &first, None, None).unwrap();
+        let admin = create_user(&conn, "root", true, 0).unwrap();
+        let reset = hash_token("reset");
+        create_setup_token(&conn, &reset, Some(admin.id), Some(500)).unwrap();
+        assert_eq!(
+            find_setup_token(&conn, &reset).unwrap().unwrap(),
+            SetupToken {
+                user_id: Some(admin.id),
+                expires_at: Some(500),
+                used_at: None
+            }
+        );
+        assert_eq!(delete_first_admin_setup_tokens(&conn).unwrap(), 1);
+        assert!(find_setup_token(&conn, &first).unwrap().is_none());
+        assert!(mark_setup_token_used(&conn, &reset, 10).unwrap());
+        assert!(!mark_setup_token_used(&conn, &reset, 11).unwrap());
+        assert_eq!(
+            find_setup_token(&conn, &reset).unwrap().unwrap().used_at,
+            Some(10)
+        );
+    }
+}
diff --git a/crates/server/src/store/throttle.rs b/crates/server/src/store/throttle.rs
new file mode 100644
index 0000000..5d83dfb
--- /dev/null
+++ b/crates/server/src/store/throttle.rs
@@ -0,0 +1,61 @@
+//! Rows of the `throttle` table, keyed by e.g. `"signin-ip:10.0.0.1"`.
+//! The policy itself lives in `halo_server_auth::ThrottlePolicy`.
+
+use halo_server_auth::ThrottleState;
+use rusqlite::{params, Connection, OptionalExtension};
+
+use crate::StoreError;
+
+/// The stored state, or the default (no failures) if none.
+pub fn get_throttle(conn: &Connection, key: &str) -> Result<ThrottleState, StoreError> {
+    Ok(conn
+        .query_row(
+            "SELECT failures, locked_until FROM throttle WHERE key = ?1",
+            [key],
+            |row| {
+                Ok(ThrottleState {
+                    failures: row.get(0)?,
+                    locked_until: row.get(1)?,
+                })
+            },
+        )
+        .optional()?
+        .unwrap_or_default())
+}
+
+pub fn put_throttle(conn: &Connection, key: &str, state: ThrottleState) -> Result<(), StoreError> {
+    conn.execute(
+        "INSERT INTO throttle (key, failures, locked_until) VALUES (?1, ?2, ?3)
+         ON CONFLICT (key) DO UPDATE SET failures = excluded.failures,
+                                         locked_until = excluded.locked_until",
+        params![key, state.failures, state.locked_until],
+    )?;
+    Ok(())
+}
+
+pub fn clear_throttle(conn: &Connection, key: &str) -> Result<(), StoreError> {
+    conn.execute("DELETE FROM throttle WHERE key = ?1", [key])?;
+    Ok(())
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::store::test_conn;
+    use halo_server_auth::SIGN_IN_BACKOFF;
+
+    #[test]
+    fn rows_round_trip_and_clear() {
+        let conn = test_conn();
+        assert_eq!(get_throttle(&conn, "k").unwrap(), ThrottleState::default());
+        let mut state = ThrottleState::default();
+        for _ in 0..4 {
+            state = SIGN_IN_BACKOFF.record_failure(get_throttle(&conn, "k").unwrap(), 100);
+            put_throttle(&conn, "k", state).unwrap();
+        }
+        assert_eq!(get_throttle(&conn, "k").unwrap(), state);
+        assert_eq!(SIGN_IN_BACKOFF.check(state, 100), Err(2));
+        clear_throttle(&conn, "k").unwrap();
+        assert_eq!(get_throttle(&conn, "k").unwrap(), ThrottleState::default());
+    }
+}
diff --git a/crates/server/src/store/users.rs b/crates/server/src/store/users.rs
new file mode 100644
index 0000000..bd4d0e6
--- /dev/null
+++ b/crates/server/src/store/users.rs
@@ -0,0 +1,307 @@
+use std::fmt;
+
+use rusqlite::{params, Connection, OptionalExtension, Row};
+use uuid::Uuid;
+
+use crate::StoreError;
+
+/// A user as the admin UI and API see it (no secrets).
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct User {
+    pub id: Uuid,
+    pub username: String,
+    pub is_admin: bool,
+    pub disabled: bool,
+    pub created_at: i64,
+    /// False until the invite (or setup) is completed.
+    pub has_password: bool,
+    pub has_totp: bool,
+}
+
+/// A user with the stored password hash and TOTP secret, for sign-in checks.
+#[derive(Clone)]
+pub struct UserSecrets {
+    pub user: User,
+    pub password_hash: Option<String>,
+    pub totp_secret: Option<Vec<u8>>,
+    /// The TOTP step of the last accepted code (a code works once).
+    pub totp_last_step: Option<u64>,
+}
+
+impl fmt::Debug for UserSecrets {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.debug_struct("UserSecrets")
+            .field("user", &self.user)
+            .finish_non_exhaustive()
+    }
+}
+
+const USER_COLUMNS: &str =
+    "id, username, is_admin, disabled, created_at, password_hash, totp_secret, totp_last_step";
+
+fn secrets_from_row(row: &Row<'_>) -> rusqlite::Result<UserSecrets> {
+    let password_hash: Option<String> = row.get(5)?;
+    let totp_secret: Option<Vec<u8>> = row.get(6)?;
+    let totp_last_step: Option<i64> = row.get(7)?;
+    Ok(UserSecrets {
+        user: User {
+            id: row.get(0)?,
+            username: row.get(1)?,
+            is_admin: row.get(2)?,
+            disabled: row.get(3)?,
+            created_at: row.get(4)?,
+            has_password: password_hash.is_some(),
+            has_totp: totp_secret.is_some(),
+        },
+        password_hash,
+        totp_secret,
+        totp_last_step: totp_last_step.and_then(|step| u64::try_from(step).ok()),
+    })
+}
+
+/// Trims and checks a username: 1–64 of ASCII letters, digits, `.`, `_`,
+/// `-`, `@`. Case is kept; uniqueness ignores case.
+pub fn validate_username(name: &str) -> Result<String, StoreError> {
+    let name = name.trim();
+    let ok = !name.is_empty()
+        && name.len() <= 64
+        && name
+            .bytes()
+            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'@'));
+    if ok {
+        Ok(name.to_string())
+    } else {
+        Err(StoreError::InvalidUsername)
+    }
+}
+
+/// A new user without password or TOTP (set when the invite completes).
+pub fn create_user(
+    conn: &Connection,
+    username: &str,
+    is_admin: bool,
+    now: i64,
+) -> Result<User, StoreError> {
+    let username = validate_username(username)?;
+    if find_user_by_name(conn, &username)?.is_some() {
+        return Err(StoreError::UsernameTaken);
+    }
+    let id = Uuid::new_v4();
+    // Outside a write transaction another insert can win between the check
+    // and here: report that as taken too.
+    conn.execute(
+        "INSERT INTO users (id, username, is_admin, disabled, created_at) VALUES (?1, ?2, ?3, 0, ?4)",
+        params![id, username, is_admin, now],
+    )
+    .map_err(taken_or_sql)?;
+    Ok(User {
+        id,
+        username,
+        is_admin,
+        disabled: false,
+        created_at: now,
+        has_password: false,
+        has_totp: false,
+    })
+}
+
+/// A UNIQUE violation on insert means the username is taken.
+fn taken_or_sql(err: rusqlite::Error) -> StoreError {
+    match err.sqlite_error_code() {
+        Some(rusqlite::ErrorCode::ConstraintViolation) => StoreError::UsernameTaken,
+        _ => StoreError::Sql(err),
+    }
+}
+
+pub fn user_secrets(conn: &Connection, id: Uuid) -> Result<Option<UserSecrets>, StoreError> {
+    Ok(conn
+        .query_row(
+            &format!("SELECT {USER_COLUMNS} FROM users WHERE id = ?1"),
+            [id],
+            secrets_from_row,
+        )
+        .optional()?)
+}
+
+/// Case-insensitive lookup.
+pub fn user_secrets_by_name(
+    conn: &Connection,
+    username: &str,
+) -> Result<Option<UserSecrets>, StoreError> {
+    Ok(conn
+        .query_row(
+            &format!("SELECT {USER_COLUMNS} FROM users WHERE username = ?1"),
+            [username.trim()],
+            secrets_from_row,
+        )
+        .optional()?)
+}
+
+pub fn get_user(conn: &Connection, id: Uuid) -> Result<Option<User>, StoreError> {
+    Ok(user_secrets(conn, id)?.map(|s| s.user))
+}
+
+pub fn find_user_by_name(conn: &Connection, username: &str) -> Result<Option<User>, StoreError> {
+    Ok(user_secrets_by_name(conn, username)?.map(|s| s.user))
+}
+
+/// All users, by username.
+pub fn list_users(conn: &Connection) -> Result<Vec<User>, StoreError> {
+    let mut stmt = conn.prepare(&format!(
+        "SELECT {USER_COLUMNS} FROM users ORDER BY username COLLATE NOCASE"
+    ))?;
+    let rows = stmt.query_map([], secrets_from_row)?;
+    Ok(rows.map(|r| r.map(|s| s.user)).collect::<Result<_, _>>()?)
+}
+
+/// Sets (or with `None`, clears) both factors at once, forgetting the last
+/// accepted TOTP step. Returns false if no such user.
+pub fn set_credentials(
+    conn: &Connection,
+    id: Uuid,
+    password_hash: Option<&str>,
+    totp_secret: Option<&[u8]>,
+) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "UPDATE users SET password_hash = ?2, totp_secret = ?3, totp_last_step = NULL
+         WHERE id = ?1",
+        params![id, password_hash, totp_secret],
+    )? == 1)
+}
+
+/// Records `step` as the user's last accepted TOTP step if it is newer than
+/// the stored one. False if it isn't (the code was already used, possibly
+/// by a request running at the same time) or no such user.
+pub fn accept_totp_step(conn: &Connection, id: Uuid, step: u64) -> Result<bool, StoreError> {
+    let step = i64::try_from(step).map_err(|_| StoreError::Corrupt("totp step"))?;
+    Ok(conn.execute(
+        "UPDATE users SET totp_last_step = ?2
+         WHERE id = ?1 AND (totp_last_step IS NULL OR totp_last_step < ?2)",
+        params![id, step],
+    )? == 1)
+}
+
+pub fn set_password_hash(conn: &Connection, id: Uuid, hash: &str) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "UPDATE users SET password_hash = ?2 WHERE id = ?1",
+        params![id, hash],
+    )? == 1)
+}
+
+pub fn set_disabled(conn: &Connection, id: Uuid, disabled: bool) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "UPDATE users SET disabled = ?2 WHERE id = ?1",
+        params![id, disabled],
+    )? == 1)
+}
+
+pub fn set_admin(conn: &Connection, id: Uuid, is_admin: bool) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "UPDATE users SET is_admin = ?2 WHERE id = ?1",
+        params![id, is_admin],
+    )? == 1)
+}
+
+/// Admins, optionally only those not disabled.
+pub fn count_admins(conn: &Connection, enabled_only: bool) -> Result<u32, StoreError> {
+    let sql = if enabled_only {
+        "SELECT COUNT(*) FROM users WHERE is_admin = 1 AND disabled = 0"
+    } else {
+        "SELECT COUNT(*) FROM users WHERE is_admin = 1"
+    };
+    Ok(conn.query_row(sql, [], |row| row.get(0))?)
+}
+
+/// Deletes the user; their invites, devices, tokens, key pair, grants and
+/// admin sessions go with them (foreign keys). Vaults they own are left to
+/// the caller. Returns false if no such user.
+pub fn delete_user(conn: &Connection, id: Uuid) -> Result<bool, StoreError> {
+    Ok(conn.execute("DELETE FROM users WHERE id = ?1", [id])? == 1)
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::store::test_conn;
+
+    #[test]
+    fn usernames_are_validated_and_unique_ignoring_case() {
+        let conn = test_conn();
+        assert_eq!(validate_username("  ada.l@lab ").unwrap(), "ada.l@lab");
+        for bad in ["", " ", "has space", "ünï", &"x".repeat(65)] {
+            assert!(matches!(
+                validate_username(bad),
+                Err(StoreError::InvalidUsername)
+            ));
+        }
+        let ada = create_user(&conn, "Ada", false, 10).unwrap();
+        assert!(!ada.has_password && !ada.has_totp && !ada.is_admin);
+        assert!(matches!(
+            create_user(&conn, "ada", false, 11),
+            Err(StoreError::UsernameTaken)
+        ));
+        assert_eq!(find_user_by_name(&conn, "ADA").unwrap().unwrap().id, ada.id);
+        // A racing insert that slips past the check is still "taken".
+        let raced = conn.execute(
+            "INSERT INTO users (id, username, is_admin, disabled, created_at) VALUES (?1, 'ADA', 0, 0, 0)",
+            [Uuid::new_v4()],
+        );
+        assert!(matches!(
+            taken_or_sql(raced.unwrap_err()),
+            StoreError::UsernameTaken
+        ));
+        assert_eq!(get_user(&conn, ada.id).unwrap().unwrap(), ada);
+        assert!(get_user(&conn, Uuid::new_v4()).unwrap().is_none());
+    }
+
+    #[test]
+    fn credentials_flags_and_listing() {
+        let conn = test_conn();
+        let b = create_user(&conn, "bob", false, 1).unwrap();
+        let a = create_user(&conn, "Alice", true, 2).unwrap();
+        assert!(set_credentials(&conn, b.id, Some("$argon2id$x"), Some(&[1; 20])).unwrap());
+        let secrets = user_secrets_by_name(&conn, "BOB").unwrap().unwrap();
+        assert_eq!(secrets.password_hash.as_deref(), Some("$argon2id$x"));
+        assert_eq!(secrets.totp_secret.as_deref(), Some(&[1u8; 20][..]));
+        assert!(secrets.user.has_password && secrets.user.has_totp);
+        assert!(!format!("{secrets:?}").contains("argon2id"));
+        assert!(set_password_hash(&conn, b.id, "$argon2id$y").unwrap());
+        assert_eq!(
+            user_secrets(&conn, b.id)
+                .unwrap()
+                .unwrap()
+                .password_hash
+                .as_deref(),
+            Some("$argon2id$y")
+        );
+        assert_eq!(secrets.totp_last_step, None);
+        assert!(accept_totp_step(&conn, b.id, 100).unwrap());
+        assert!(!accept_totp_step(&conn, b.id, 100).unwrap(), "used once");
+        assert!(!accept_totp_step(&conn, b.id, 99).unwrap());
+        assert!(accept_totp_step(&conn, b.id, 101).unwrap());
+        assert_eq!(
+            user_secrets(&conn, b.id).unwrap().unwrap().totp_last_step,
+            Some(101)
+        );
+        assert!(set_credentials(&conn, b.id, None, None).unwrap());
+        let cleared = user_secrets(&conn, b.id).unwrap().unwrap();
+        assert!(!cleared.user.has_password);
+        assert_eq!(cleared.totp_last_step, None, "a new secret starts over");
+
+        assert_eq!(count_admins(&conn, true).unwrap(), 1);
+        assert!(set_disabled(&conn, a.id, true).unwrap());
+        assert_eq!(count_admins(&conn, true).unwrap(), 0);
+        assert_eq!(count_admins(&conn, false).unwrap(), 1);
+        assert!(set_admin(&conn, b.id, true).unwrap());
+        assert_eq!(count_admins(&conn, false).unwrap(), 2);
+        let names: Vec<_> = list_users(&conn)
+            .unwrap()
+            .into_iter()
+            .map(|u| u.username)
+            .collect();
+        assert_eq!(names, ["Alice", "bob"]);
+        assert!(delete_user(&conn, a.id).unwrap());
+        assert!(!delete_user(&conn, a.id).unwrap());
+        assert!(!set_disabled(&conn, a.id, false).unwrap());
+    }
+}
diff --git a/crates/server/src/store/vaults.rs b/crates/server/src/store/vaults.rs
new file mode 100644
index 0000000..17d1aaf
--- /dev/null
+++ b/crates/server/src/store/vaults.rs
@@ -0,0 +1,367 @@
+//! Vaults and grants.
+
+use halo_server_api::{Role, Scope};
+use rusqlite::{params, Connection, OptionalExtension, Row};
+use uuid::Uuid;
+
+use crate::StoreError;
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct Vault {
+    pub id: Uuid,
+    pub owner_id: Uuid,
+    pub created_at: i64,
+    /// Set when the vault was deleted (its records are gone; only its owner
+    /// can use the id again).
+    pub deleted_at: Option<i64>,
+}
+
+/// What [`create_vault`] did.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum CreateVault {
+    /// A new vault.
+    Created,
+    /// The caller's own deleted vault, live again with a fresh self-grant;
+    /// its `seq` carries on from where it stopped.
+    Recreated,
+    /// The caller already has this live vault; nothing changed.
+    ExistsLive,
+    /// Someone else's vault (live or deleted); nothing changed.
+    Unavailable,
+}
+
+#[derive(Clone, PartialEq, Eq)]
+pub struct GrantRow {
+    pub vault_id: Uuid,
+    pub user_id: Uuid,
+    pub role: Role,
+    pub scope: Scope,
+    pub wrapped_vk: Vec<u8>,
+    pub created_at: i64,
+}
+
+impl std::fmt::Debug for GrantRow {
+    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
+        f.debug_struct("GrantRow")
+            .field("vault_id", &self.vault_id)
+            .field("user_id", &self.user_id)
+            .field("role", &self.role)
+            .field("scope", &self.scope)
+            .finish_non_exhaustive()
+    }
+}
+
+/// Admin listing: one live vault with its size. The vault name is encrypted
+/// and never known to the server.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct VaultStats {
+    pub id: Uuid,
+    pub owner_id: Uuid,
+    /// `None` when the owner was deleted with "keep their vaults".
+    pub owner_username: Option<String>,
+    pub created_at: i64,
+    /// Live records, tombstones excluded.
+    pub record_count: u64,
+    /// Total envelope bytes, tombstones included.
+    pub size_bytes: u64,
+    /// Latest record write, if any.
+    pub last_change: Option<i64>,
+}
+
+fn role_text(role: Role) -> &'static str {
+    match role {
+        Role::Viewer => "viewer",
+        Role::Editor => "editor",
+        Role::Manager => "manager",
+    }
+}
+
+fn role_from_text(text: &str) -> Option<Role> {
+    match text {
+        "viewer" => Some(Role::Viewer),
+        "editor" => Some(Role::Editor),
+        "manager" => Some(Role::Manager),
+        _ => None,
+    }
+}
+
+fn corrupt(index: usize, what: &'static str) -> rusqlite::Error {
+    rusqlite::Error::FromSqlConversionFailure(
+        index,
+        rusqlite::types::Type::Text,
+        Box::new(StoreError::Corrupt(what)),
+    )
+}
+
+fn grant_from_row(row: &Row<'_>, at: usize) -> rusqlite::Result<GrantRow> {
+    let role: String = row.get(at + 2)?;
+    let scope: String = row.get(at + 3)?;
+    Ok(GrantRow {
+        vault_id: row.get(at)?,
+        user_id: row.get(at + 1)?,
+        role: role_from_text(&role).ok_or_else(|| corrupt(at + 2, "grant role"))?,
+        scope: serde_json::from_str(&scope).map_err(|_| corrupt(at + 3, "grant scope"))?,
+        wrapped_vk: row.get(at + 4)?,
+        created_at: row.get(at + 5)?,
+    })
+}
+
+fn vault_from_row(row: &Row<'_>) -> rusqlite::Result<Vault> {
+    Ok(Vault {
+        id: row.get(0)?,
+        owner_id: row.get(1)?,
+        created_at: row.get(2)?,
+        deleted_at: row.get(3)?,
+    })
+}
+
+const GRANT_COLUMNS: &str = "g.vault_id, g.user_id, g.role, g.scope, g.wrapped_vk, g.created_at";
+
+/// Creates the vault, its sequence counter and the owner's self-grant
+/// (Manager, All), or re-creates the owner's own deleted vault (keeping its
+/// counter, so `seq` never goes back). Run inside a write transaction.
+pub fn create_vault(
+    conn: &Connection,
+    id: Uuid,
+    owner_id: Uuid,
+    wrapped_vk: &[u8],
+    now: i64,
+) -> Result<CreateVault, StoreError> {
+    let outcome = match get_vault(conn, id)? {
+        None => {
+            conn.execute(
+                "INSERT INTO vaults (id, owner_id, created_at) VALUES (?1, ?2, ?3)",
+                params![id, owner_id, now],
+            )?;
+            conn.execute(
+                "INSERT INTO vault_seq (vault_id, next_seq) VALUES (?1, 1)",
+                [id],
+            )?;
+            CreateVault::Created
+        }
+        Some(vault) if vault.owner_id != owner_id => return Ok(CreateVault::Unavailable),
+        Some(vault) if vault.deleted_at.is_none() => return Ok(CreateVault::ExistsLive),
+        Some(_) => {
+            conn.execute(
+                "UPDATE vaults SET deleted_at = NULL, created_at = ?2 WHERE id = ?1",
+                params![id, now],
+            )?;
+            conn.execute(
+                "INSERT OR IGNORE INTO vault_seq (vault_id, next_seq) VALUES (?1, 1)",
+                [id],
+            )?;
+            CreateVault::Recreated
+        }
+    };
+    let scope = serde_json::to_string(&Scope::All).map_err(|_| StoreError::Corrupt("scope"))?;
+    conn.execute(
+        "INSERT INTO grants (vault_id, user_id, role, scope, wrapped_vk, created_at)
+         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
+        params![
+            id,
+            owner_id,
+            role_text(Role::Manager),
+            scope,
+            wrapped_vk,
+            now
+        ],
+    )?;
+    Ok(outcome)
+}
+
+/// The vault row, deleted or not.
+pub fn get_vault(conn: &Connection, id: Uuid) -> Result<Option<Vault>, StoreError> {
+    Ok(conn
+        .query_row(
+            "SELECT id, owner_id, created_at, deleted_at FROM vaults WHERE id = ?1",
+            [id],
+            vault_from_row,
+        )
+        .optional()?)
+}
+
+/// The user's grant on a live vault.
+pub fn grant_for(
+    conn: &Connection,
+    vault_id: Uuid,
+    user_id: Uuid,
+) -> Result<Option<GrantRow>, StoreError> {
+    Ok(conn
+        .query_row(
+            &format!(
+                "SELECT {GRANT_COLUMNS} FROM grants g JOIN vaults v ON v.id = g.vault_id
+                 WHERE g.vault_id = ?1 AND g.user_id = ?2 AND v.deleted_at IS NULL"
+            ),
+            params![vault_id, user_id],
+            |row| grant_from_row(row, 0),
+        )
+        .optional()?)
+}
+
+/// Live vaults the user holds a grant on, oldest first.
+pub fn vaults_for_user(
+    conn: &Connection,
+    user_id: Uuid,
+) -> Result<Vec<(Vault, GrantRow)>, StoreError> {
+    let mut stmt = conn.prepare(&format!(
+        "SELECT v.id, v.owner_id, v.created_at, v.deleted_at, {GRANT_COLUMNS}
+         FROM grants g JOIN vaults v ON v.id = g.vault_id
+         WHERE g.user_id = ?1 AND v.deleted_at IS NULL
+         ORDER BY v.created_at, v.id"
+    ))?;
+    let rows = stmt.query_map([user_id], |row| {
+        Ok((vault_from_row(row)?, grant_from_row(row, 4)?))
+    })?;
+    Ok(rows.collect::<Result<_, _>>()?)
+}
+
+/// Users holding a grant on the vault (whom to poke).
+pub fn vault_members(conn: &Connection, vault_id: Uuid) -> Result<Vec<Uuid>, StoreError> {
+    let mut stmt = conn.prepare("SELECT user_id FROM grants WHERE vault_id = ?1")?;
+    let rows = stmt.query_map([vault_id], |row| row.get(0))?;
+    Ok(rows.collect::<Result<_, _>>()?)
+}
+
+/// Live vaults the user owns.
+pub fn vaults_owned_by(conn: &Connection, owner_id: Uuid) -> Result<Vec<Uuid>, StoreError> {
+    let mut stmt =
+        conn.prepare("SELECT id FROM vaults WHERE owner_id = ?1 AND deleted_at IS NULL")?;
+    let rows = stmt.query_map([owner_id], |row| row.get(0))?;
+    Ok(rows.collect::<Result<_, _>>()?)
+}
+
+/// Tombstones a live vault and erases its records and grants. Its `seq`
+/// counter stays, so a re-created vault carries on above every `seq` a
+/// client saw. Returns the former members, or `None` if it was unknown or
+/// already deleted. Run inside a transaction.
+pub fn delete_vault(
+    conn: &Connection,
+    id: Uuid,
+    now: i64,
+) -> Result<Option<Vec<Uuid>>, StoreError> {
+    let changed = conn.execute(
+        "UPDATE vaults SET deleted_at = ?2 WHERE id = ?1 AND deleted_at IS NULL",
+        params![id, now],
+    )?;
+    if changed == 0 {
+        return Ok(None);
+    }
+    let members = vault_members(conn, id)?;
+    conn.execute("DELETE FROM records WHERE vault_id = ?1", [id])?;
+    conn.execute("DELETE FROM grants WHERE vault_id = ?1", [id])?;
+    Ok(Some(members))
+}
+
+/// Every live vault with its owner, record count, size and last change.
+pub fn vault_stats(conn: &Connection) -> Result<Vec<VaultStats>, StoreError> {
+    let mut stmt = conn.prepare(
+        "SELECT v.id, v.owner_id, u.username, v.created_at,
+                COALESCE(SUM(CASE WHEN r.deleted = 0 THEN 1 ELSE 0 END), 0),
+                COALESCE(SUM(LENGTH(r.envelope)), 0),
+                MAX(r.updated_at)
+         FROM vaults v
+         LEFT JOIN users u ON u.id = v.owner_id
+         LEFT JOIN records r ON r.vault_id = v.id
+         WHERE v.deleted_at IS NULL
+         GROUP BY v.id
+         ORDER BY v.created_at, v.id",
+    )?;
+    let rows = stmt.query_map([], |row| {
+        Ok(VaultStats {
+            id: row.get(0)?,
+            owner_id: row.get(1)?,
+            owner_username: row.get(2)?,
+            created_at: row.get(3)?,
+            record_count: u64::try_from(row.get::<_, i64>(4)?).unwrap_or(0),
+            size_bytes: u64::try_from(row.get::<_, i64>(5)?).unwrap_or(0),
+            last_change: row.get(6)?,
+        })
+    })?;
+    Ok(rows.collect::<Result<_, _>>()?)
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::store::{create_user, delete_user, test_conn};
+
+    #[test]
+    fn create_makes_an_owner_grant_and_refuses_reuse() {
+        let conn = test_conn();
+        let ada = create_user(&conn, "ada", false, 0).unwrap();
+        let bob = create_user(&conn, "bob", false, 0).unwrap();
+        let id = Uuid::new_v4();
+        assert_eq!(
+            create_vault(&conn, id, ada.id, &[5; 40], 10).unwrap(),
+            CreateVault::Created
+        );
+        assert_eq!(
+            create_vault(&conn, id, bob.id, &[6; 40], 11).unwrap(),
+            CreateVault::Unavailable
+        );
+        assert_eq!(
+            create_vault(&conn, id, ada.id, &[6; 40], 11).unwrap(),
+            CreateVault::ExistsLive
+        );
+        let grant = grant_for(&conn, id, ada.id).unwrap().unwrap();
+        assert_eq!(
+            (grant.role, grant.scope.clone()),
+            (Role::Manager, Scope::All)
+        );
+        assert_eq!(grant.wrapped_vk, vec![5; 40]);
+        assert!(grant_for(&conn, id, bob.id).unwrap().is_none());
+        let mine = vaults_for_user(&conn, ada.id).unwrap();
+        assert_eq!(mine.len(), 1);
+        assert_eq!(mine[0].0.owner_id, ada.id);
+        assert!(vaults_for_user(&conn, bob.id).unwrap().is_empty());
+        assert_eq!(vault_members(&conn, id).unwrap(), vec![ada.id]);
+        assert_eq!(vaults_owned_by(&conn, ada.id).unwrap(), vec![id]);
+    }
+
+    #[test]
+    fn delete_tombstones_and_only_the_owner_recreates() {
+        let conn = test_conn();
+        let ada = create_user(&conn, "ada", false, 0).unwrap();
+        let bob = create_user(&conn, "bob", false, 0).unwrap();
+        let id = Uuid::new_v4();
+        create_vault(&conn, id, ada.id, &[1], 1).unwrap();
+        assert_eq!(delete_vault(&conn, id, 2).unwrap(), Some(vec![ada.id]));
+        assert_eq!(delete_vault(&conn, id, 3).unwrap(), None);
+        assert_eq!(get_vault(&conn, id).unwrap().unwrap().deleted_at, Some(2));
+        assert!(grant_for(&conn, id, ada.id).unwrap().is_none());
+        assert!(vaults_for_user(&conn, ada.id).unwrap().is_empty());
+        assert!(vault_stats(&conn).unwrap().is_empty());
+        assert_eq!(
+            create_vault(&conn, id, bob.id, &[2], 4).unwrap(),
+            CreateVault::Unavailable
+        );
+        assert_eq!(
+            create_vault(&conn, id, ada.id, &[3], 5).unwrap(),
+            CreateVault::Recreated
+        );
+        let vault = get_vault(&conn, id).unwrap().unwrap();
+        assert_eq!((vault.deleted_at, vault.created_at), (None, 5));
+        assert_eq!(
+            grant_for(&conn, id, ada.id).unwrap().unwrap().wrapped_vk,
+            vec![3]
+        );
+        assert_eq!(vault_stats(&conn).unwrap().len(), 1);
+    }
+
+    #[test]
+    fn stats_survive_a_deleted_owner() {
+        let conn = test_conn();
+        let ada = create_user(&conn, "ada", false, 0).unwrap();
+        let id = Uuid::new_v4();
+        create_vault(&conn, id, ada.id, &[1], 1).unwrap();
+        let stats = vault_stats(&conn).unwrap();
+        assert_eq!(stats[0].owner_username.as_deref(), Some("ada"));
+        assert_eq!((stats[0].record_count, stats[0].size_bytes), (0, 0));
+        assert_eq!(stats[0].last_change, None);
+        delete_user(&conn, ada.id).unwrap();
+        let stats = vault_stats(&conn).unwrap();
+        assert_eq!(stats[0].owner_username, None);
+        assert_eq!(stats[0].owner_id, ada.id);
+        assert!(vault_members(&conn, id).unwrap().is_empty());
+    }
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A Cargo.lock Cargo.toml crates/server/Cargo.toml crates/server/src/clock.rs crates/server/src/config.rs crates/server/src/db.rs crates/server/src/error.rs crates/server/src/lib.rs crates/server/src/main.rs crates/server/src/store/admin_sessions.rs crates/server/src/store/devices.rs crates/server/src/store/invites.rs crates/server/src/store/keys.rs crates/server/src/store/mod.rs crates/server/src/store/records.rs crates/server/src/store/settings.rs crates/server/src/store/setup.rs crates/server/src/store/throttle.rs crates/server/src/store/users.rs crates/server/src/store/vaults.rs
git commit -m "$(cat <<'MSG'
feat(server): add the halo-server crate with storage and config

config.toml loading (written with defaults when missing), SQLite in WAL
mode behind a small pool used through spawn_blocking, numbered
migrations creating the slice 2 tables, and store functions for users,
invites, devices and tokens, key pairs, vaults and grants, records with
per-vault seq, settings, throttle rows, setup tokens and admin sessions.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 4: feat(server): add the auth API

**Files:**
- Modify: `Cargo.lock`
- Modify: `Cargo.toml`
- Modify: `crates/server/Cargo.toml`
- Create: `crates/server/src/api/auth.rs`
- Create: `crates/server/src/api/error.rs`
- Create: `crates/server/src/api/extract.rs`
- Create: `crates/server/src/api/mod.rs`
- Modify: `crates/server/src/lib.rs`
- Create: `crates/server/src/serve.rs`
- Create: `crates/server/src/signin.rs`
- Create: `crates/server/src/state.rs`
- Create: `crates/server/src/testing.rs`
- Create: `crates/server/tests/api_auth.rs`
- Create: `crates/server/tests/common/mod.rs`

**Interfaces:**
- Consumes: store, Db, Config (task 3); halo-server-auth (Local, SIGN_IN_BACKOFF, TOTP_LOCKOUT, new_token, hash_token, check_password_strength); new workspace deps axum 0.8 (http1, json, query, tokio, ws), tracing 0.1, dev reqwest 0.12 (json only). Produces: state::{ServerParts{db, config, data_dir, clock: Arc<dyn Clock>, password_params} (ping_interval added in task 6), AppState::new(ServerParts) -> Result<AppState, AuthError>, AppState::{db, config, data_dir, now, identity, public_url, device_signed_out (stub until task 6)}}; api::{app(AppState) -> Router, app_with(AppState, extra: Router<AppState>) -> Router (Halo-Api header, DefaultBodyLimit 16 MiB, JSON 404 fallback on all routes), Failure(pub ApiError) with new/retry_after/bad_request/not_found/unauthorized/internal/code and IntoResponse (status from ErrorCode, Retry-After header), From<StoreError>}; api::extract::{ApiJson<T> (413 payload_too_large / 400 bad_request), ClientIp(pub IpAddr), client_ip(peer, &HeaderMap, &Config) -> IpAddr, Authed{user_id, device_id} (Bearer access token), authenticate_access(&AppState, &str) -> Result<Option<Authed>, Failure>}; signin::{ip_key, user_key, totp_key, invite_ip_key, check_key, fail_key, SignInCheck{Ok(Box<UserSecrets>), Throttled{retry_after}, TotpLocked{retry_after}, WrongCredentials, Disabled}, check_sign_in(conn, &dyn IdentitySource, ip, username, password, totp, now)} (S2's admin sign-in reuses this); serve::serve_on(TcpListener, Router, shutdown) (ConnectInfo<SocketAddr>); testing (feature test-support)::{TestServer::start(), start_with_config(&str), fields state/clock: Arc<ManualClock>/addr, url(), api(path), stream_url(), data_dir(), add_user(name, pw) / add_admin -> TestUser{id, username, password, totp_secret}, totp(&TestUser) -> String, stop()}, TEST_EPOCH. Routes under /api/v1: POST /auth/signin, POST /auth/refresh, POST /auth/signout, GET /invite/{token}, POST /me/password, GET+PUT /me/keypair, POST /me/keypair/passphrase; GET /healthz. After review: signin::check_sign_in is now async fn check_sign_in(state: &AppState, ip: IpAddr, username: &str, password: &str, totp: &str) -> Result<SignInCheck, StoreError> (reserve in one transaction with attempts in flight counted, argon2 on the hashing pool with no connection held, settle in one IMMEDIATE transaction; runs in its own task so a dropped request still records its failure); wrong TOTP codes now count against ip:/user: as well as totp:; a used code (totp_last_step) is invalid_credentials; signin::{SignInGate, throttle_addr(ip)} (IPv6 keyed by /64, IPv4-mapped as IPv4); AppState gains with_hasher(f: FnOnce(&Local) -> T) -> Result<T, AuthError> (one argon2 per CPU, Semaphore), hash_password(&str) -> Result<String, AuthError>, sign_in_gate(); /auth/refresh: the device's immediately previous token works once within 60 s of its rotation (new pair; the lost current token becomes retired), any other retired token or later/second use revokes (refresh_reused), a revoked device's tokens get device_revoked, and refreshes purge stale rows (history kept for the idle limit, 400 days when Never); /me/password hashes the new password with no connection held; client_ip: entries may carry ports/brackets, an all-trusted X-Forwarded-For chain uses its rightmost entry; TestServer::totp(&TestUser) returns the oldest code of the ±1 window newer than the user's last accepted step (and advances the ManualClock 30 s if all three are used).

**Tests:** 7 new unit tests (client IP from trusted proxies, rightmost untrusted X-Forwarded-For, X-Real-IP fallback, untrusted peers can't spoof; check_sign_in backoff per IP and per username, unknown users count, TOTP lockout and disabled-after-both-factors; header constant) and 13 API tests against an in-process server on 127.0.0.1:0: /healthz and 404s carry Halo-Api: 1.0; sign-in returns tokens, user_id, default settings and has_keypair, stores only hashes and the client IP; 4 wrong passwords give 429 throttled with Retry-After 2 and sign-in works after 2 s; 5 wrong codes give totp_locked for 900 s; disabled users get 403 at sign-in and refresh and 401 on access; refresh rotates, the old token's reuse revokes the device (refresh_reused, then device_revoked, access 401); idle past 30 days gives idle_expired while 'Never' allows 400 days; access tokens expire after the TTL and sign-out ends both tokens; invite lookup returns only username and public_url, used/expired/unknown links get invite_invalid and repeated failures 429; password change needs the current password and code and enforces 8 chars; the key pair uploads once (201, then 409), validates sizes, and passphrase update replaces only that wrap and sets passphrase_at; bodies over 16 MiB get 413 payload_too_large and malformed JSON 400; a trusted proxy's X-Forwarded-For becomes the device's last_ip. After review: 30 tests (1150 total). Unit (signin, extract): the three steps on one connection; a_code_works_once; wrong_codes_back_off_like_wrong_passwords_then_lock; attempts_in_flight_count_against_new_ones; ipv6_addresses_are_throttled_by_slash_64; all_trusted_chains_use_the_nearest_entry_not_the_client_supplied_one; ports_and_brackets_are_stripped. API: wrong_codes_back_off_like_wrong_passwords_and_five_lock (4 wrong codes → throttled 2 s, the 5th → totp_locked 900 s); a_code_signs_in_once; parallel_wrong_codes_get_no_more_tries_than_serial_ones (40 parallel wrong codes, then 40 parallel wrong passwords, multi-thread runtime: at most 4 get 401, the rest 429; fails without the in-flight count); refresh_rotates_and_reuse_revokes_the_device (an older-than-previous token revokes even within 60 s; afterwards every token says device_revoked); a_lost_refresh_response_can_be_retried_once_within_a_minute (the retry within 60 s gets a working pair; the lost token later is refresh_reused); the_previous_token_after_a_minute_or_twice_revokes; concurrent_refreshes_leave_one_live_token; sign-out then refresh is device_revoked.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index a148e57..4393477 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -310,6 +310,59 @@ dependencies = [
  "pkg-config",
 ]
 
+[[package]]
+name = "axum"
+version = "0.8.9"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "31b698c5f9a010f6573133b09e0de5408834d0c82f8d7475a89fc1867a71cd90"
+dependencies = [
+ "axum-core",
+ "base64 0.22.1",
+ "bytes",
+ "form_urlencoded",
+ "futures-util",
+ "http",
+ "http-body",
+ "http-body-util",
+ "hyper",
+ "hyper-util",
+ "itoa",
+ "matchit",
+ "memchr",
+ "mime",
+ "percent-encoding",
+ "pin-project-lite",
+ "serde_core",
+ "serde_json",
+ "serde_path_to_error",
+ "serde_urlencoded",
+ "sha1 0.10.7",
+ "sync_wrapper",
+ "tokio",
+ "tokio-tungstenite",
+ "tower",
+ "tower-layer",
+ "tower-service",
+]
+
+[[package]]
+name = "axum-core"
+version = "0.5.6"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "08c78f31d7b1291f7ee735c1c6780ccde7785daae9a9206026862dab7d8792d1"
+dependencies = [
+ "bytes",
+ "futures-core",
+ "http",
+ "http-body",
+ "http-body-util",
+ "mime",
+ "pin-project-lite",
+ "sync_wrapper",
+ "tower-layer",
+ "tower-service",
+]
+
 [[package]]
 name = "base16ct"
 version = "1.0.0"
@@ -1735,10 +1788,12 @@ dependencies = [
 name = "halo-server"
 version = "0.1.0"
 dependencies = [
+ "axum",
  "halo-server",
  "halo-server-api",
  "halo-server-auth",
  "ipnet",
+ "reqwest",
  "rusqlite",
  "serde",
  "serde_json",
@@ -1746,6 +1801,7 @@ dependencies = [
  "thiserror 2.0.21",
  "tokio",
  "toml",
+ "tracing",
  "uuid",
 ]
 
@@ -2946,6 +3002,12 @@ version = "0.4.34"
 source = "registry+https://github.com/rust-lang/crates.io-index"
 checksum = "f9f8bd3e56ce4dfc153cf470fffbfa98c7620958b312ca5c3a4b8d5181fd13c6"
 
+[[package]]
+name = "matchit"
+version = "0.8.4"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "47e1ffaa40ddd1f3ed91f717a33c8c0ee23fff369e3aa8772b9605cc1d22f4c3"
+
 [[package]]
 name = "md-5"
 version = "0.10.6"
@@ -2987,6 +3049,12 @@ version = "2.8.3"
 source = "registry+https://github.com/rust-lang/crates.io-index"
 checksum = "cf8baf1c55e62ffcace7a9f06f4bd9cd3f0c4beb022d3b367256b91b87513d98"
 
+[[package]]
+name = "mime"
+version = "0.3.18"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "d5848f5a9e8117cf94f2f90faac24a87ff81600ff8628c1e3deaab572e76bfa1"
+
 [[package]]
 name = "minimal-lexical"
 version = "0.2.1"
@@ -4293,6 +4361,17 @@ dependencies = [
  "zmij",
 ]
 
+[[package]]
+name = "serde_path_to_error"
+version = "0.1.20"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "10a9ff822e371bb5403e391ecd83e182e0e77ba7f6fe0160b795797109d1b457"
+dependencies = [
+ "itoa",
+ "serde",
+ "serde_core",
+]
+
 [[package]]
 name = "serde_spanned"
 version = "1.1.2"
diff --git a/Cargo.toml b/Cargo.toml
index 9ce8b47..8e0fd6b 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -85,6 +85,9 @@ des = { version = "0.8", features = ["zeroize"] }
 socket2 = { version = "0.6", features = ["all"] }
 toml = "1"
 ipnet = "2"
+axum = { version = "0.8", default-features = false, features = ["http1", "json", "query", "tokio", "ws"] }
+tracing = "0.1"
+reqwest = { version = "0.12", default-features = false, features = ["json"] }
 
 # Start with focused safety checks; expand documentation lints as APIs are documented.
 # Keep warnings-as-errors in CI, so compiler updates do not break downstream users.
diff --git a/crates/server/Cargo.toml b/crates/server/Cargo.toml
index 1b9e245..8e45666 100644
--- a/crates/server/Cargo.toml
+++ b/crates/server/Cargo.toml
@@ -24,15 +24,19 @@ rusqlite.workspace = true
 tokio.workspace = true
 toml.workspace = true
 ipnet.workspace = true
+axum.workspace = true
+tracing.workspace = true
+tempfile = { workspace = true, optional = true }
 
 [features]
 # Cheap password hashing and the in-process `testing::TestServer`, for this
 # crate's tests and for client crates' end-to-end tests. Never in a release.
-test-support = ["halo-server-auth/test-support"]
+test-support = ["halo-server-auth/test-support", "dep:tempfile"]
 
 [dev-dependencies]
 halo-server = { path = ".", features = ["test-support"] }
 tempfile.workspace = true
+reqwest.workspace = true
 
 [lints]
 workspace = true
diff --git a/crates/server/src/api/auth.rs b/crates/server/src/api/auth.rs
new file mode 100644
index 0000000..85fc171
--- /dev/null
+++ b/crates/server/src/api/auth.rs
@@ -0,0 +1,438 @@
+//! `/auth/*`, `/invite/{token}` and `/me/*`.
+
+use axum::extract::{Path, State};
+use axum::http::StatusCode;
+use axum::Json;
+use halo_server_api::{
+    ChangePasswordRequest, ErrorCode, InviteInfo, KeyPair, PassphraseUpdate, RefreshRequest,
+    RefreshResponse, SignInRequest, SignInResponse,
+};
+use halo_server_auth::{
+    check_password_strength, hash_token, invite_is_usable, new_token, AuthError, SIGN_IN_BACKOFF,
+};
+use rusqlite::{Connection, TransactionBehavior};
+use uuid::Uuid;
+
+use super::extract::{ApiJson, Authed, ClientIp};
+use super::Failure;
+use crate::signin::{self, SignInCheck};
+use crate::store::{self, ServerSettings, StoredKeyPair};
+use crate::{AppState, StoreError};
+
+const MAX_DEVICE_NAME: usize = 100;
+const MAX_PLATFORM: usize = 40;
+/// Upper bound on each wrapped private key.
+pub(crate) const MAX_WRAPPED_KEY: usize = 4096;
+
+/// Creates an access token for the device; returns it and its expiry.
+pub(crate) fn issue_access(
+    conn: &Connection,
+    device_id: Uuid,
+    settings: &ServerSettings,
+    now: i64,
+) -> Result<(String, i64), StoreError> {
+    let access = new_token();
+    let expires_at = now + settings.access_ttl_secs;
+    store::create_access_token(conn, device_id, &access.hash, expires_at)?;
+    Ok((access.token, expires_at))
+}
+
+fn clip(text: &str, max: usize, fallback: &str) -> String {
+    let text = text.trim();
+    if text.is_empty() {
+        fallback.to_string()
+    } else {
+        text.chars().take(max).collect()
+    }
+}
+
+fn immediate(conn: &mut Connection) -> Result<rusqlite::Transaction<'_>, StoreError> {
+    Ok(conn.transaction_with_behavior(TransactionBehavior::Immediate)?)
+}
+
+fn check_failure(check: SignInCheck) -> Result<Box<store::UserSecrets>, Failure> {
+    match check {
+        SignInCheck::Ok(secrets) => Ok(secrets),
+        SignInCheck::Throttled { retry_after } => Err(Failure::retry_after(
+            ErrorCode::Throttled,
+            "too many failed sign-ins; try again later",
+            retry_after,
+        )),
+        SignInCheck::TotpLocked { retry_after } => Err(Failure::retry_after(
+            ErrorCode::TotpLocked,
+            "too many wrong codes; try again in 15 minutes",
+            retry_after,
+        )),
+        SignInCheck::WrongCredentials => Err(Failure::new(
+            ErrorCode::InvalidCredentials,
+            "wrong username, password or code",
+        )),
+        SignInCheck::Disabled => Err(Failure::new(
+            ErrorCode::UserDisabled,
+            "this account is disabled",
+        )),
+    }
+}
+
+/// `POST /auth/signin`.
+pub async fn signin(
+    State(state): State<AppState>,
+    ClientIp(ip): ClientIp,
+    ApiJson(req): ApiJson<SignInRequest>,
+) -> Result<Json<SignInResponse>, Failure> {
+    let check = signin::check_sign_in(&state, ip, &req.username, &req.password, &req.totp).await?;
+    let user = check_failure(check)?.user;
+    let now = state.now();
+    let response = state
+        .db()
+        .run(move |conn| -> Result<SignInResponse, Failure> {
+            let tx = immediate(conn)?;
+            let settings = store::get_settings(&tx)?;
+            let refresh = new_token();
+            let device = store::create_device(
+                &tx,
+                user.id,
+                &clip(&req.device.name, MAX_DEVICE_NAME, "Unnamed device"),
+                &clip(&req.device.platform, MAX_PLATFORM, "unknown"),
+                &refresh.hash,
+                Some(&ip.to_string()),
+                now,
+            )?;
+            let (access, expires_at) = issue_access(&tx, device.id, &settings, now)?;
+            let has_keypair = store::get_key_pair(&tx, user.id)?.is_some();
+            tx.commit().map_err(StoreError::from)?;
+            tracing::info!(user = %user.username, device = %device.id, "device signed in");
+            Ok(SignInResponse {
+                device_id: device.id,
+                user_id: user.id,
+                refresh: refresh.token,
+                access,
+                expires_at,
+                settings: settings.to_api(),
+                has_keypair,
+            })
+        })
+        .await?;
+    Ok(Json(response))
+}
+
+/// `POST /auth/refresh`: rotates the refresh token and issues an access token.
+pub async fn refresh(
+    State(state): State<AppState>,
+    ClientIp(ip): ClientIp,
+    ApiJson(req): ApiJson<RefreshRequest>,
+) -> Result<Json<RefreshResponse>, Failure> {
+    let now = state.now();
+    let presented = hash_token(&req.refresh);
+    let (outcome, revoked) = state
+        .db()
+        .run(move |conn| -> Result<_, Failure> {
+            let tx = immediate(conn)?;
+            let result = refresh_in(&tx, &presented, &ip.to_string(), now)?;
+            tx.commit().map_err(StoreError::from)?;
+            Ok(result)
+        })
+        .await?;
+    if let Some(device) = revoked {
+        state.device_signed_out(device, halo_server_api::SignOutReason::Revoked);
+    }
+    outcome.map(Json)
+}
+
+type RefreshOutcome = (Result<RefreshResponse, Failure>, Option<Uuid>);
+
+/// Rotated refresh tokens are remembered this long when the idle limit is
+/// "Never" (otherwise for the idle limit), to recognise their reuse.
+const HISTORY_WITHOUT_IDLE_LIMIT_SECS: i64 = 400 * 86_400;
+
+fn refused(code: ErrorCode, message: &str) -> RefreshOutcome {
+    (Err(Failure::new(code, message)), None)
+}
+
+/// The refresh decision inside one write transaction. Returns the response
+/// (or refusal) and a device revoked along the way, to notify the hub.
+///
+/// - The device's current token: rotate.
+/// - Its immediately previous token, once, within
+///   [`store::REFRESH_GRACE_SECS`] of the rotation (the app never got the
+///   response): rotate again; the token that was lost becomes retired.
+/// - Any other retired token, or the previous one again or later: someone
+///   kept a copy, so the device is revoked (`refresh_reused`).
+/// - A revoked device's tokens: `device_revoked`.
+fn refresh_in(
+    conn: &Connection,
+    presented: &halo_server_auth::TokenHash,
+    ip: &str,
+    now: i64,
+) -> Result<RefreshOutcome, StoreError> {
+    let (device, current) = match store::device_by_refresh(conn, presented)? {
+        Some(device) => (device, true),
+        None => match store::device_by_retired_refresh(conn, presented)? {
+            Some(id) => match store::get_device(conn, id)? {
+                Some(device) => (device, false),
+                None => return Ok(refused(ErrorCode::InvalidToken, "unknown refresh token")),
+            },
+            None => return Ok(refused(ErrorCode::InvalidToken, "unknown refresh token")),
+        },
+    };
+    if device.revoked_at.is_some() {
+        return Ok(refused(
+            ErrorCode::DeviceRevoked,
+            "this device was signed out",
+        ));
+    }
+    let Some(user) = store::get_user(conn, device.user_id)? else {
+        return Ok(refused(ErrorCode::InvalidToken, "unknown refresh token"));
+    };
+    if user.disabled {
+        return Ok(refused(ErrorCode::UserDisabled, "this account is disabled"));
+    }
+    let settings = store::get_settings(conn)?;
+    if let Some(limit) = settings.idle_limit_secs() {
+        if now - device.last_seen_at > limit {
+            store::revoke_device(conn, device.id, now)?;
+            return Ok((
+                Err(Failure::new(
+                    ErrorCode::IdleExpired,
+                    "this device was idle too long; sign in again",
+                )),
+                Some(device.id),
+            ));
+        }
+    }
+    let next = new_token();
+    let rotated = if current {
+        store::rotate_refresh(conn, device.id, presented, &next.hash, Some(ip), now)?
+    } else if store::take_refresh_grace(conn, presented, now)?.is_some() {
+        tracing::info!(device = %device.id, "previous refresh token retried within the grace");
+        store::replace_current_refresh(conn, device.id, &next.hash, Some(ip), now)?
+    } else {
+        store::revoke_device(conn, device.id, now)?;
+        tracing::warn!(device = %device.id, "refresh token reused; device revoked");
+        return Ok((
+            Err(Failure::new(
+                ErrorCode::RefreshReused,
+                "this sign-in was used elsewhere; sign in again",
+            )),
+            Some(device.id),
+        ));
+    };
+    if !rotated {
+        return Ok(refused(ErrorCode::InvalidToken, "unknown refresh token"));
+    }
+    let keep_history = settings
+        .idle_limit_secs()
+        .unwrap_or(HISTORY_WITHOUT_IDLE_LIMIT_SECS)
+        .max(store::REFRESH_GRACE_SECS);
+    store::purge_stale(conn, now, now - keep_history)?;
+    let (access, expires_at) = issue_access(conn, device.id, &settings, now)?;
+    Ok((
+        Ok(RefreshResponse {
+            refresh: next.token,
+            access,
+            expires_at,
+            settings: settings.to_api(),
+        }),
+        None,
+    ))
+}
+
+/// `POST /auth/signout`: revokes the calling device.
+pub async fn signout(State(state): State<AppState>, auth: Authed) -> Result<StatusCode, Failure> {
+    let now = state.now();
+    state
+        .db()
+        .run(move |conn| store::revoke_device(conn, auth.device_id, now))
+        .await?;
+    state.device_signed_out(auth.device_id, halo_server_api::SignOutReason::Revoked);
+    Ok(StatusCode::NO_CONTENT)
+}
+
+/// `GET /invite/{token}`: who the invite is for. Failed lookups count
+/// against the caller's address.
+pub async fn invite(
+    State(state): State<AppState>,
+    ClientIp(ip): ClientIp,
+    Path(token): Path<String>,
+) -> Result<Json<InviteInfo>, Failure> {
+    let now = state.now();
+    let hash = hash_token(&token);
+    let server = state.public_url().to_string();
+    let info = state
+        .db()
+        .run(move |conn| -> Result<InviteInfo, Failure> {
+            let key = signin::invite_ip_key(ip);
+            if let Err(retry_after) = signin::check_key(conn, &key, SIGN_IN_BACKOFF, now)? {
+                return Err(Failure::retry_after(
+                    ErrorCode::Throttled,
+                    "too many invalid invite links; try again later",
+                    retry_after,
+                ));
+            }
+            let user = match store::find_invite(conn, &hash)? {
+                Some(inv) if invite_is_usable(inv.expires_at, inv.used_at, now) => {
+                    store::get_user(conn, inv.user_id)?
+                }
+                _ => None,
+            };
+            match user {
+                Some(user) => Ok(InviteInfo {
+                    username: user.username,
+                    server,
+                }),
+                None => {
+                    signin::fail_key(conn, &key, SIGN_IN_BACKOFF, now)?;
+                    Err(Failure::new(
+                        ErrorCode::InviteInvalid,
+                        "this invite link is invalid, used or expired",
+                    ))
+                }
+            }
+        })
+        .await?;
+    Ok(Json(info))
+}
+
+/// `POST /me/password`: needs the current password and a TOTP code.
+pub async fn change_password(
+    State(state): State<AppState>,
+    ClientIp(ip): ClientIp,
+    auth: Authed,
+    ApiJson(req): ApiJson<ChangePasswordRequest>,
+) -> Result<StatusCode, Failure> {
+    match check_password_strength(&req.new) {
+        Ok(()) => {}
+        Err(AuthError::WeakPassword { min }) => {
+            return Err(Failure::new(
+                ErrorCode::WeakPassword,
+                format!("passwords need at least {min} characters"),
+            ))
+        }
+        Err(_) => return Err(Failure::bad_request("password is too long")),
+    }
+    let username = state
+        .db()
+        .run(move |conn| store::get_user(conn, auth.user_id))
+        .await?
+        .ok_or_else(Failure::unauthorized)?
+        .username;
+    let check = signin::check_sign_in(&state, ip, &username, &req.current, &req.totp).await?;
+    check_failure(check)?;
+    // Hash with no database connection held.
+    let hash = state
+        .hash_password(&req.new)
+        .await
+        .map_err(|_| Failure::internal())?;
+    state
+        .db()
+        .run(move |conn| store::set_password_hash(conn, auth.user_id, &hash))
+        .await?;
+    tracing::info!(user = %username, "password changed");
+    Ok(StatusCode::NO_CONTENT)
+}
+
+/// `GET /me/keypair`: 404 until the first upload.
+pub async fn get_keypair(
+    State(state): State<AppState>,
+    auth: Authed,
+) -> Result<Json<KeyPair>, Failure> {
+    let pair = state
+        .db()
+        .run(move |conn| store::get_key_pair(conn, auth.user_id))
+        .await?
+        .ok_or_else(|| Failure::new(ErrorCode::NotFound, "no key pair yet"))?;
+    Ok(Json(KeyPair {
+        public_x25519: pair.public_x25519.into(),
+        public_ed25519: pair.public_ed25519.into(),
+        wrapped_by_passphrase: pair.wrapped_by_passphrase.into(),
+        wrapped_by_recovery: pair.wrapped_by_recovery.into(),
+    }))
+}
+
+fn check_wrapped(blob: &[u8], what: &str) -> Result<(), Failure> {
+    if blob.is_empty() || blob.len() > MAX_WRAPPED_KEY {
+        return Err(Failure::bad_request(format!(
+            "{what} must be 1-{MAX_WRAPPED_KEY} bytes"
+        )));
+    }
+    Ok(())
+}
+
+/// `PUT /me/keypair`: the first upload; 409 if one exists.
+pub async fn put_keypair(
+    State(state): State<AppState>,
+    auth: Authed,
+    ApiJson(pair): ApiJson<KeyPair>,
+) -> Result<StatusCode, Failure> {
+    if pair.public_x25519.len() != 32 || pair.public_ed25519.len() != 32 {
+        return Err(Failure::bad_request("public keys must be 32 bytes"));
+    }
+    check_wrapped(
+        pair.wrapped_by_passphrase.as_bytes(),
+        "wrapped_by_passphrase",
+    )?;
+    check_wrapped(pair.wrapped_by_recovery.as_bytes(), "wrapped_by_recovery")?;
+    let now = state.now();
+    let stored = StoredKeyPair {
+        public_x25519: pair.public_x25519.into_bytes(),
+        public_ed25519: pair.public_ed25519.into_bytes(),
+        wrapped_by_passphrase: pair.wrapped_by_passphrase.into_bytes(),
+        wrapped_by_recovery: pair.wrapped_by_recovery.into_bytes(),
+        updated_at: now,
+    };
+    let inserted = state
+        .db()
+        .run(move |conn| -> Result<bool, StoreError> {
+            let tx = immediate(conn)?;
+            let inserted = store::insert_key_pair(&tx, auth.user_id, &stored, now)?;
+            if inserted {
+                store::set_passphrase_at(&tx, auth.device_id, now)?;
+            }
+            tx.commit()?;
+            Ok(inserted)
+        })
+        .await?;
+    if inserted {
+        Ok(StatusCode::CREATED)
+    } else {
+        Err(Failure::new(
+            ErrorCode::Conflict,
+            "a key pair already exists",
+        ))
+    }
+}
+
+/// `POST /me/keypair/passphrase`: replaces only the passphrase wrap.
+pub async fn update_passphrase(
+    State(state): State<AppState>,
+    auth: Authed,
+    ApiJson(update): ApiJson<PassphraseUpdate>,
+) -> Result<StatusCode, Failure> {
+    check_wrapped(
+        update.wrapped_by_passphrase.as_bytes(),
+        "wrapped_by_passphrase",
+    )?;
+    let now = state.now();
+    let updated = state
+        .db()
+        .run(move |conn| -> Result<bool, StoreError> {
+            let tx = immediate(conn)?;
+            let updated = store::update_passphrase_wrap(
+                &tx,
+                auth.user_id,
+                update.wrapped_by_passphrase.as_bytes(),
+                now,
+            )?;
+            if updated {
+                store::set_passphrase_at(&tx, auth.device_id, now)?;
+            }
+            tx.commit()?;
+            Ok(updated)
+        })
+        .await?;
+    if updated {
+        Ok(StatusCode::NO_CONTENT)
+    } else {
+        Err(Failure::new(ErrorCode::NotFound, "no key pair yet"))
+    }
+}
diff --git a/crates/server/src/api/error.rs b/crates/server/src/api/error.rs
new file mode 100644
index 0000000..36d9bb2
--- /dev/null
+++ b/crates/server/src/api/error.rs
@@ -0,0 +1,66 @@
+use axum::http::{HeaderValue, StatusCode};
+use axum::response::{IntoResponse, Response};
+use axum::Json;
+use halo_server_api::{ApiError, ErrorCode};
+
+use crate::StoreError;
+
+/// An API error response: the status follows the code
+/// ([`ErrorCode::http_status`]), the body is `{ code, message }`.
+#[derive(Debug)]
+pub struct Failure(pub ApiError);
+
+impl Failure {
+    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
+        Failure(ApiError::new(code, message))
+    }
+
+    pub fn retry_after(code: ErrorCode, message: impl Into<String>, secs: u64) -> Self {
+        Failure(ApiError {
+            retry_after: Some(secs),
+            ..ApiError::new(code, message)
+        })
+    }
+
+    pub fn code(&self) -> ErrorCode {
+        self.0.code
+    }
+
+    pub fn bad_request(message: impl Into<String>) -> Self {
+        Failure::new(ErrorCode::BadRequest, message)
+    }
+
+    pub fn not_found() -> Self {
+        Failure::new(ErrorCode::NotFound, "not found")
+    }
+
+    pub fn unauthorized() -> Self {
+        Failure::new(ErrorCode::Unauthorized, "missing or expired access token")
+    }
+
+    pub fn internal() -> Self {
+        Failure::new(ErrorCode::Internal, "internal server error")
+    }
+}
+
+impl From<StoreError> for Failure {
+    fn from(err: StoreError) -> Self {
+        tracing::error!("store error: {err}");
+        Failure::internal()
+    }
+}
+
+impl IntoResponse for Failure {
+    fn into_response(self) -> Response {
+        let status = StatusCode::from_u16(self.0.code.http_status())
+            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
+        let retry = self.0.retry_after;
+        let mut response = (status, Json(self.0)).into_response();
+        if let Some(secs) = retry {
+            if let Ok(value) = HeaderValue::from_str(&secs.to_string()) {
+                response.headers_mut().insert("retry-after", value);
+            }
+        }
+        response
+    }
+}
diff --git a/crates/server/src/api/extract.rs b/crates/server/src/api/extract.rs
new file mode 100644
index 0000000..115e12d
--- /dev/null
+++ b/crates/server/src/api/extract.rs
@@ -0,0 +1,224 @@
+//! Extractors: JSON bodies with API-shaped errors, the client IP behind
+//! trusted proxies, and the bearer access token.
+
+use std::net::{IpAddr, Ipv4Addr, SocketAddr};
+
+use axum::extract::rejection::JsonRejection;
+use axum::extract::{ConnectInfo, FromRequest, FromRequestParts, Request};
+use axum::http::request::Parts;
+use axum::http::{header, HeaderMap, StatusCode};
+use halo_server_api::ErrorCode;
+use halo_server_auth::hash_token;
+use serde::de::DeserializeOwned;
+use uuid::Uuid;
+
+use super::Failure;
+use crate::{store, AppState, Config};
+
+/// `Json<T>` whose rejections are `{ code, message }`: 413
+/// `payload_too_large` over the body limit, 400 `bad_request` otherwise.
+pub struct ApiJson<T>(pub T);
+
+impl<S, T> FromRequest<S> for ApiJson<T>
+where
+    T: DeserializeOwned,
+    S: Send + Sync,
+{
+    type Rejection = Failure;
+
+    async fn from_request(req: Request, state: &S) -> Result<Self, Failure> {
+        match axum::Json::<T>::from_request(req, state).await {
+            Ok(axum::Json(value)) => Ok(ApiJson(value)),
+            Err(rejection) => Err(json_failure(&rejection)),
+        }
+    }
+}
+
+fn json_failure(rejection: &JsonRejection) -> Failure {
+    if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
+        Failure::new(ErrorCode::PayloadTooLarge, "request body is over 16 MiB")
+    } else {
+        Failure::bad_request(rejection.body_text())
+    }
+}
+
+/// The caller's address: the TCP peer, or, when the peer is a trusted
+/// proxy, the address it forwarded.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub struct ClientIp(pub IpAddr);
+
+impl FromRequestParts<AppState> for ClientIp {
+    type Rejection = Failure;
+
+    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Failure> {
+        let peer = parts
+            .extensions
+            .get::<ConnectInfo<SocketAddr>>()
+            .map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |info| info.0.ip());
+        Ok(ClientIp(client_ip(peer, &parts.headers, state.config())))
+    }
+}
+
+/// `X-Forwarded-For` is read right to left, skipping trusted proxies; the
+/// first untrusted address is the client. If every entry is trusted, the
+/// rightmost one (the address the nearest proxy saw itself, which a client
+/// can't forge) is used. `X-Real-IP` is the fallback. Entries may carry a
+/// port (`1.2.3.4:5678`, `[2001:db8::1]:443`) or brackets. Headers from
+/// untrusted peers are ignored.
+pub fn client_ip(peer: IpAddr, headers: &HeaderMap, config: &Config) -> IpAddr {
+    if !config.is_trusted_proxy(peer) {
+        return peer;
+    }
+    let forwarded: Vec<IpAddr> = headers
+        .get_all("x-forwarded-for")
+        .iter()
+        .filter_map(|v| v.to_str().ok())
+        .flat_map(|v| v.split(','))
+        .filter_map(parse_forwarded)
+        .collect();
+    if let Some(ip) = forwarded
+        .iter()
+        .rev()
+        .find(|ip| !config.is_trusted_proxy(**ip))
+    {
+        return *ip;
+    }
+    if let Some(nearest) = forwarded.last() {
+        return *nearest;
+    }
+    headers
+        .get("x-real-ip")
+        .and_then(|v| v.to_str().ok())
+        .and_then(parse_forwarded)
+        .unwrap_or(peer)
+}
+
+/// One forwarded address: bare, `ip:port`, `[v6]` or `[v6]:port`.
+fn parse_forwarded(text: &str) -> Option<IpAddr> {
+    let text = text.trim();
+    if let Ok(ip) = text.parse::<IpAddr>() {
+        return Some(ip);
+    }
+    if let Ok(addr) = text.parse::<SocketAddr>() {
+        return Some(addr.ip());
+    }
+    text.strip_prefix('[')
+        .and_then(|rest| rest.strip_suffix(']'))
+        .and_then(|inner| inner.parse().ok())
+}
+
+/// The device behind a valid `Authorization: Bearer <access token>`.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub struct Authed {
+    pub user_id: Uuid,
+    pub device_id: Uuid,
+}
+
+impl FromRequestParts<AppState> for Authed {
+    type Rejection = Failure;
+
+    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Failure> {
+        let token = parts
+            .headers
+            .get(header::AUTHORIZATION)
+            .and_then(|v| v.to_str().ok())
+            .and_then(|v| v.strip_prefix("Bearer "))
+            .map(str::trim)
+            .ok_or_else(Failure::unauthorized)?
+            .to_string();
+        authenticate_access(state, &token)
+            .await?
+            .ok_or_else(Failure::unauthorized)
+    }
+}
+
+/// Resolves an access token to its device, if it's live.
+pub async fn authenticate_access(state: &AppState, token: &str) -> Result<Option<Authed>, Failure> {
+    let hash = hash_token(token);
+    let now = state.now();
+    let owner = state
+        .db()
+        .run(move |conn| store::access_token_owner(conn, &hash, now))
+        .await?;
+    Ok(owner.map(|o| Authed {
+        user_id: o.user_id,
+        device_id: o.device_id,
+    }))
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use axum::http::HeaderValue;
+
+    fn config() -> Config {
+        Config::parse("trusted_proxies = [\"172.16.0.0/12\", \"10.0.0.1\"]").unwrap()
+    }
+
+    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
+        let mut map = HeaderMap::new();
+        for (name, value) in pairs {
+            map.append(*name, HeaderValue::from_str(value).unwrap());
+        }
+        map
+    }
+
+    #[test]
+    fn untrusted_peers_cannot_spoof() {
+        let peer: IpAddr = "203.0.113.9".parse().unwrap();
+        let h = headers(&[("x-forwarded-for", "1.2.3.4"), ("x-real-ip", "1.2.3.4")]);
+        assert_eq!(client_ip(peer, &h, &config()), peer);
+    }
+
+    #[test]
+    fn trusted_proxies_forward_the_rightmost_untrusted_address() {
+        let proxy: IpAddr = "172.18.0.2".parse().unwrap();
+        let h = headers(&[("x-forwarded-for", "6.6.6.6, 198.51.100.7, 10.0.0.1")]);
+        assert_eq!(
+            client_ip(proxy, &h, &config()),
+            "198.51.100.7".parse::<IpAddr>().unwrap()
+        );
+        let h = headers(&[("x-real-ip", "198.51.100.8")]);
+        assert_eq!(
+            client_ip(proxy, &h, &config()),
+            "198.51.100.8".parse::<IpAddr>().unwrap()
+        );
+        let h = headers(&[("x-forwarded-for", "172.17.0.1")]);
+        assert_eq!(
+            client_ip(proxy, &h, &config()),
+            "172.17.0.1".parse::<IpAddr>().unwrap()
+        );
+        assert_eq!(client_ip(proxy, &HeaderMap::new(), &config()), proxy);
+    }
+
+    #[test]
+    fn all_trusted_chains_use_the_nearest_entry_not_the_client_supplied_one() {
+        let proxy: IpAddr = "172.18.0.2".parse().unwrap();
+        // The client on the trusted network prepended a made-up entry.
+        let h = headers(&[("x-forwarded-for", "172.20.9.9, 172.17.0.5")]);
+        assert_eq!(
+            client_ip(proxy, &h, &config()),
+            "172.17.0.5".parse::<IpAddr>().unwrap()
+        );
+    }
+
+    #[test]
+    fn ports_and_brackets_are_stripped() {
+        let proxy: IpAddr = "172.18.0.2".parse().unwrap();
+        let h = headers(&[("x-forwarded-for", "198.51.100.7:51234")]);
+        assert_eq!(
+            client_ip(proxy, &h, &config()),
+            "198.51.100.7".parse::<IpAddr>().unwrap()
+        );
+        let h = headers(&[("x-forwarded-for", "[2001:db8::7]:443, 10.0.0.1")]);
+        assert_eq!(
+            client_ip(proxy, &h, &config()),
+            "2001:db8::7".parse::<IpAddr>().unwrap()
+        );
+        let h = headers(&[("x-real-ip", "[2001:db8::8]")]);
+        assert_eq!(
+            client_ip(proxy, &h, &config()),
+            "2001:db8::8".parse::<IpAddr>().unwrap()
+        );
+    }
+}
diff --git a/crates/server/src/api/mod.rs b/crates/server/src/api/mod.rs
new file mode 100644
index 0000000..87bc650
--- /dev/null
+++ b/crates/server/src/api/mod.rs
@@ -0,0 +1,90 @@
+//! The HTTP app: `/api/v1`, `/healthz`, the `Halo-Api` header on every
+//! response and the 16 MiB body limit.
+
+mod auth;
+mod error;
+pub mod extract;
+
+use axum::extract::{DefaultBodyLimit, State};
+use axum::http::{HeaderName, HeaderValue, StatusCode};
+use axum::response::{IntoResponse, Response};
+use axum::routing::{get, post};
+use axum::Router;
+use halo_server_api::{ErrorCode, API_VERSION, MAX_BODY_BYTES};
+
+pub use error::Failure;
+
+use crate::{AppState, StoreError};
+
+/// The `/api/v1` routes, relative to that prefix.
+fn api_routes() -> Router<AppState> {
+    Router::new()
+        .route("/auth/signin", post(auth::signin))
+        .route("/auth/refresh", post(auth::refresh))
+        .route("/auth/signout", post(auth::signout))
+        .route("/invite/{token}", get(auth::invite))
+        .route("/me/password", post(auth::change_password))
+        .route("/me/keypair", get(auth::get_keypair).put(auth::put_keypair))
+        .route("/me/keypair/passphrase", post(auth::update_passphrase))
+}
+
+/// The whole app. Equivalent to `app_with(state, Router::new())`.
+pub fn app(state: AppState) -> Router {
+    app_with(state, Router::new())
+}
+
+/// The app plus `extra` routes (the web admin in plan S2), all sharing the
+/// `Halo-Api` header, the body limit and the JSON 404 fallback.
+pub fn app_with(state: AppState, extra: Router<AppState>) -> Router {
+    Router::new()
+        .nest("/api/v1", api_routes())
+        .route("/healthz", get(healthz))
+        .merge(extra)
+        .fallback(not_found)
+        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
+        .layer(axum::middleware::map_response(add_api_header))
+        .with_state(state)
+}
+
+/// `halo_server_api::API_VERSION_HEADER` in the lower case `HeaderName` needs.
+const HEADER: &str = "halo-api";
+
+async fn add_api_header(mut response: Response) -> Response {
+    if let Ok(value) = HeaderValue::from_str(&API_VERSION.to_string()) {
+        response
+            .headers_mut()
+            .insert(HeaderName::from_static(HEADER), value);
+    }
+    response
+}
+
+async fn not_found() -> Failure {
+    Failure::not_found()
+}
+
+/// `GET /healthz`: 200 when the database answers.
+async fn healthz(State(state): State<AppState>) -> Response {
+    let ok = state
+        .db()
+        .run(|conn| -> Result<i64, StoreError> {
+            Ok(conn.query_row("SELECT 1", [], |row| row.get(0))?)
+        })
+        .await;
+    match ok {
+        Ok(1) => (StatusCode::OK, "ok").into_response(),
+        _ => Failure::new(ErrorCode::Unavailable, "database unavailable").into_response(),
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn header_constant_matches_the_api_crate() {
+        assert_eq!(
+            HEADER,
+            halo_server_api::API_VERSION_HEADER.to_ascii_lowercase()
+        );
+    }
+}
diff --git a/crates/server/src/lib.rs b/crates/server/src/lib.rs
index 103984f..08e9439 100644
--- a/crates/server/src/lib.rs
+++ b/crates/server/src/lib.rs
@@ -1,19 +1,28 @@
 //! The Halo vault server (`halo-server`): `/api/v1`, SQLite storage and
 //! migrations, token issuing, the WebSocket hub, backups and the CLI.
 //!
-//! The web admin (plan S2) builds on the store and service functions here.
+//! The web admin (plan S2) builds on the store and service functions here
+//! and mounts its routes with [`app_with`].
 #![forbid(unsafe_code)]
 
+pub mod api;
 pub mod clock;
 pub mod config;
 pub mod db;
 mod error;
+pub mod serve;
+pub mod signin;
+pub mod state;
 pub mod store;
+#[cfg(feature = "test-support")]
+pub mod testing;
 
+pub use api::{app, app_with};
 pub use clock::{Clock, ManualClock, SystemClock};
 pub use config::{Config, DataDir};
 pub use db::Db;
 pub use error::{ConfigError, StoreError};
+pub use state::{AppState, ServerParts};
 
 /// The server's version, as `halo-server version` prints it.
 pub const VERSION: &str = env!("CARGO_PKG_VERSION");
diff --git a/crates/server/src/serve.rs b/crates/server/src/serve.rs
new file mode 100644
index 0000000..fd475db
--- /dev/null
+++ b/crates/server/src/serve.rs
@@ -0,0 +1,22 @@
+//! Running the app on a listener.
+
+use std::future::Future;
+use std::net::SocketAddr;
+
+use axum::Router;
+use tokio::net::TcpListener;
+
+/// Serves `app` on `listener` until `shutdown` resolves. Handlers see the
+/// peer address through `ConnectInfo<SocketAddr>` (for client IPs).
+pub async fn serve_on(
+    listener: TcpListener,
+    app: Router,
+    shutdown: impl Future<Output = ()> + Send + 'static,
+) -> std::io::Result<()> {
+    axum::serve(
+        listener,
+        app.into_make_service_with_connect_info::<SocketAddr>(),
+    )
+    .with_graceful_shutdown(shutdown)
+    .await
+}
diff --git a/crates/server/src/signin.rs b/crates/server/src/signin.rs
new file mode 100644
index 0000000..aba8860
--- /dev/null
+++ b/crates/server/src/signin.rs
@@ -0,0 +1,507 @@
+//! Throttled password + TOTP checks, shared by the app's `/auth/signin`,
+//! `/me/password` and the web admin's sign-in (plan S2).
+//!
+//! Throttle keys: `ip:<addr>` (IPv6 by /64) and `user:<lowercased username>`
+//! with [`SIGN_IN_BACKOFF`], `totp:<lowercased username>` with
+//! [`TOTP_LOCKOUT`], and `invite-ip:<addr>` for invite lookups.
+//!
+//! A sign-in runs in three steps so parallel requests can't slip past the
+//! throttles and no database connection is held while argon2 runs:
+//!
+//! 1. **Reserve** (one transaction): check the three keys, counting attempts
+//!    still in flight for them as failures ([`ThrottlePolicy::check_pending`]),
+//!    register this attempt as in flight, and read the account.
+//! 2. **Verify** the password and code on the hashing pool, no connection held.
+//! 3. **Settle** (one write transaction): record the failure (a wrong
+//!    password counts against `ip:` and `user:`; a wrong code against those
+//!    and `totp:`, so both look alike from outside), or on success mark the
+//!    code's step used and clear the user's keys. Then the attempt leaves the
+//!    in-flight set.
+
+use std::collections::HashMap;
+use std::net::{IpAddr, Ipv6Addr};
+use std::sync::{Arc, Mutex, MutexGuard};
+
+use halo_server_auth::{
+    IdentitySource, Local, StoredCredentials, ThrottlePolicy, Verdict, SIGN_IN_BACKOFF,
+    TOTP_LOCKOUT,
+};
+use rusqlite::{Connection, TransactionBehavior};
+
+use crate::store::{self, UserSecrets};
+use crate::{AppState, StoreError};
+
+/// The address a throttle counts: IPv4 as is (IPv4-mapped IPv6 too), IPv6
+/// by its /64, since one host usually holds a whole /64.
+pub fn throttle_addr(ip: IpAddr) -> String {
+    match ip {
+        IpAddr::V4(v4) => v4.to_string(),
+        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
+            Some(v4) => v4.to_string(),
+            None => {
+                let prefix = u128::from(v6) & !((1u128 << 64) - 1);
+                format!("{}/64", Ipv6Addr::from(prefix))
+            }
+        },
+    }
+}
+
+pub fn ip_key(ip: IpAddr) -> String {
+    format!("ip:{}", throttle_addr(ip))
+}
+
+pub fn user_key(username: &str) -> String {
+    format!("user:{}", username.trim().to_lowercase())
+}
+
+pub fn totp_key(username: &str) -> String {
+    format!("totp:{}", username.trim().to_lowercase())
+}
+
+pub fn invite_ip_key(ip: IpAddr) -> String {
+    format!("invite-ip:{}", throttle_addr(ip))
+}
+
+/// The result of a throttled sign-in check.
+#[derive(Debug)]
+pub enum SignInCheck {
+    /// Password and TOTP are right and the account is enabled.
+    Ok(Box<UserSecrets>),
+    /// Too many failures from this address or for this username.
+    Throttled { retry_after: u64 },
+    /// Five wrong TOTP codes; locked for 15 minutes.
+    TotpLocked { retry_after: u64 },
+    /// Wrong username, password or TOTP code (or a code already used).
+    WrongCredentials,
+    /// Right password and code, but the account is disabled.
+    Disabled,
+}
+
+/// `Err(seconds)` if `key` is locked under `policy`.
+pub fn check_key(
+    conn: &Connection,
+    key: &str,
+    policy: ThrottlePolicy,
+    now: i64,
+) -> Result<Result<(), u64>, StoreError> {
+    Ok(policy.check(store::get_throttle(conn, key)?, now))
+}
+
+/// Records a failure for `key`; returns the remaining lock, if the failure locked it.
+pub fn fail_key(
+    conn: &Connection,
+    key: &str,
+    policy: ThrottlePolicy,
+    now: i64,
+) -> Result<Option<u64>, StoreError> {
+    let next = policy.record_failure(store::get_throttle(conn, key)?, now);
+    store::put_throttle(conn, key, next)?;
+    Ok(policy.check(next, now).err())
+}
+
+/// Sign-in attempts in flight, per throttle key (one per server process).
+#[derive(Debug, Default)]
+pub struct SignInGate {
+    pending: Mutex<HashMap<String, u32>>,
+}
+
+impl SignInGate {
+    pub fn new() -> Arc<SignInGate> {
+        Arc::new(SignInGate::default())
+    }
+
+    fn lock(&self) -> MutexGuard<'_, HashMap<String, u32>> {
+        match self.pending.lock() {
+            Ok(guard) => guard,
+            Err(poisoned) => poisoned.into_inner(),
+        }
+    }
+
+    /// Attempts in flight for `key`.
+    pub fn pending(&self, key: &str) -> u32 {
+        self.lock().get(key).copied().unwrap_or(0)
+    }
+}
+
+/// One attempt's place in the in-flight set; leaving it (drop) happens after
+/// the attempt's failure is recorded, or if the attempt is abandoned.
+struct Reservation {
+    gate: Arc<SignInGate>,
+    keys: [String; 3],
+}
+
+impl Drop for Reservation {
+    fn drop(&mut self) {
+        let mut pending = self.gate.lock();
+        for key in &self.keys {
+            if let Some(count) = pending.get_mut(key) {
+                *count = count.saturating_sub(1);
+                if *count == 0 {
+                    pending.remove(key);
+                }
+            }
+        }
+    }
+}
+
+enum Reserved {
+    Refused(SignInCheck),
+    Go(Reservation, Option<Box<UserSecrets>>),
+}
+
+/// The keys of one attempt: `[ip, user, totp]`.
+fn keys_for(ip: IpAddr, username: &str) -> [String; 3] {
+    [ip_key(ip), user_key(username), totp_key(username)]
+}
+
+/// Step 1: checks the throttles (attempts in flight count as failures),
+/// joins the in-flight set and reads the account.
+fn reserve(
+    conn: &mut Connection,
+    gate: &Arc<SignInGate>,
+    keys: [String; 3],
+    username: &str,
+    now: i64,
+) -> Result<Reserved, StoreError> {
+    let tx = conn.transaction()?;
+    let [ip, user, totp] = &keys;
+    {
+        let mut pending = gate.lock();
+        let state = |key: &String| -> Result<_, StoreError> {
+            Ok((
+                store::get_throttle(&tx, key)?,
+                pending.get(key).copied().unwrap_or(0),
+            ))
+        };
+        let (totp_state, totp_pending) = state(totp)?;
+        if let Err(retry_after) = TOTP_LOCKOUT.check_pending(totp_state, totp_pending, now) {
+            return Ok(Reserved::Refused(SignInCheck::TotpLocked { retry_after }));
+        }
+        for key in [ip, user] {
+            let (row, in_flight) = state(key)?;
+            if let Err(retry_after) = SIGN_IN_BACKOFF.check_pending(row, in_flight, now) {
+                return Ok(Reserved::Refused(SignInCheck::Throttled { retry_after }));
+            }
+        }
+        for key in &keys {
+            *pending.entry(key.clone()).or_default() += 1;
+        }
+    }
+    let reservation = Reservation {
+        gate: gate.clone(),
+        keys: keys.clone(),
+    };
+    let secrets = store::user_secrets_by_name(&tx, username)?.map(Box::new);
+    tx.commit()?;
+    Ok(Reserved::Go(reservation, secrets))
+}
+
+/// Step 2: the password and code check. Pure CPU (argon2); no connection.
+fn verify(
+    identity: &dyn IdentitySource,
+    secrets: Option<&UserSecrets>,
+    password: &str,
+    totp: &str,
+    now: i64,
+) -> Verdict {
+    let stored = secrets.map(|s| StoredCredentials {
+        password_hash: s.password_hash.as_deref(),
+        totp_secret: s.totp_secret.as_deref(),
+        totp_last_step: s.totp_last_step,
+    });
+    identity.verify(stored, password, totp, now)
+}
+
+/// Step 3: records the outcome in one write transaction.
+fn settle(
+    conn: &mut Connection,
+    keys: &[String; 3],
+    verdict: Verdict,
+    secrets: Option<Box<UserSecrets>>,
+    now: i64,
+) -> Result<SignInCheck, StoreError> {
+    let [ip, user, totp] = keys;
+    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
+    let check = match (verdict, secrets) {
+        (Verdict::Ok { totp_step }, Some(secrets)) => {
+            if secrets.user.disabled {
+                SignInCheck::Disabled
+            } else if store::accept_totp_step(&tx, secrets.user.id, totp_step)? {
+                store::clear_throttle(&tx, user)?;
+                store::clear_throttle(&tx, totp)?;
+                SignInCheck::Ok(secrets)
+            } else {
+                // Another request used this code a moment ago.
+                wrong_totp(&tx, ip, user, totp, now)?
+            }
+        }
+        (Verdict::WrongTotp, Some(_)) => wrong_totp(&tx, ip, user, totp, now)?,
+        _ => {
+            fail_key(&tx, ip, SIGN_IN_BACKOFF, now)?;
+            fail_key(&tx, user, SIGN_IN_BACKOFF, now)?;
+            SignInCheck::WrongCredentials
+        }
+    };
+    tx.commit()?;
+    Ok(check)
+}
+
+fn wrong_totp(
+    conn: &Connection,
+    ip: &str,
+    user: &str,
+    totp: &str,
+    now: i64,
+) -> Result<SignInCheck, StoreError> {
+    fail_key(conn, ip, SIGN_IN_BACKOFF, now)?;
+    fail_key(conn, user, SIGN_IN_BACKOFF, now)?;
+    Ok(match fail_key(conn, totp, TOTP_LOCKOUT, now)? {
+        Some(retry_after) => SignInCheck::TotpLocked { retry_after },
+        None => SignInCheck::WrongCredentials,
+    })
+}
+
+/// Checks the throttles, then the password and TOTP code, recording
+/// failures; on success marks the code used and clears the username's
+/// counters. Parallel attempts for the same address or username count
+/// against each other while they run.
+///
+/// The work runs in its own task, so a client hanging up mid-check can't
+/// skip the failure being recorded.
+pub async fn check_sign_in(
+    state: &AppState,
+    ip: IpAddr,
+    username: &str,
+    password: &str,
+    totp: &str,
+) -> Result<SignInCheck, StoreError> {
+    let state = state.clone();
+    let (username, password, totp) = (username.to_string(), password.to_string(), totp.to_string());
+    let task = tokio::spawn(async move {
+        let now = state.now();
+        let keys = keys_for(ip, &username);
+        let gate = state.sign_in_gate().clone();
+        let reserved = {
+            let keys = keys.clone();
+            state
+                .db()
+                .run(move |conn| reserve(conn, &gate, keys, &username, now))
+                .await?
+        };
+        let (reservation, secrets) = match reserved {
+            Reserved::Refused(check) => return Ok(check),
+            Reserved::Go(reservation, secrets) => (reservation, secrets),
+        };
+        let (verdict, secrets) = state
+            .with_hasher(move |local: &Local| {
+                let verdict = verify(local, secrets.as_deref(), &password, &totp, now);
+                (verdict, secrets)
+            })
+            .await
+            .map_err(|e| StoreError::Worker(e.to_string()))?;
+        let check = state
+            .db()
+            .run(move |conn| settle(conn, &keys, verdict, secrets, now))
+            .await;
+        drop(reservation);
+        check
+    });
+    task.await.map_err(|e| StoreError::Worker(e.to_string()))?
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::store::test_conn;
+    use halo_server_auth::{totp_at, PasswordHasher, PasswordParams, TotpSecret};
+
+    struct Fixture {
+        conn: Connection,
+        gate: Arc<SignInGate>,
+        local: Local,
+        secret: TotpSecret,
+    }
+
+    fn fixture() -> Fixture {
+        let conn = test_conn();
+        let local = Local::new(PasswordHasher::new(PasswordParams::INSECURE_FOR_TESTS).unwrap());
+        let secret = TotpSecret::generate();
+        let user = store::create_user(&conn, "Ada", false, 0).unwrap();
+        let hash = local.hasher().hash("password-1").unwrap();
+        store::set_credentials(&conn, user.id, Some(&hash), Some(secret.as_bytes())).unwrap();
+        Fixture {
+            conn,
+            gate: SignInGate::new(),
+            local,
+            secret,
+        }
+    }
+
+    impl Fixture {
+        /// The three steps on one connection, in order.
+        fn check(
+            &mut self,
+            ip: IpAddr,
+            username: &str,
+            password: &str,
+            totp: &str,
+            now: i64,
+        ) -> SignInCheck {
+            let keys = keys_for(ip, username);
+            match reserve(&mut self.conn, &self.gate, keys.clone(), username, now).unwrap() {
+                Reserved::Refused(check) => check,
+                Reserved::Go(reservation, secrets) => {
+                    let verdict = verify(&self.local, secrets.as_deref(), password, totp, now);
+                    let check = settle(&mut self.conn, &keys, verdict, secrets, now).unwrap();
+                    drop(reservation);
+                    check
+                }
+            }
+        }
+
+        fn code(&self, now: i64) -> String {
+            format!("{:06}", totp_at(self.secret.as_bytes(), now as u64))
+        }
+
+        fn wrong_code(&self, now: i64) -> String {
+            format!(
+                "{:06}",
+                (totp_at(self.secret.as_bytes(), now as u64) + 1) % 1_000_000
+            )
+        }
+    }
+
+    const NOW: i64 = 1_700_000_000;
+
+    fn ip() -> IpAddr {
+        "198.51.100.1".parse().unwrap()
+    }
+
+    #[test]
+    fn right_credentials_pass_and_wrong_ones_back_off() {
+        let mut f = fixture();
+        let code = f.code(NOW);
+        let ok = f.check(ip(), "ada", "password-1", &code, NOW);
+        assert!(matches!(ok, SignInCheck::Ok(s) if s.user.username == "Ada"));
+        for _ in 0..3 {
+            let r = f.check(ip(), "ada", "nope", "000000", NOW);
+            assert!(matches!(r, SignInCheck::WrongCredentials));
+        }
+        // The 4th failure sets a 2 s wait; the next attempt is refused.
+        f.check(ip(), "ada", "nope", "000000", NOW);
+        let r = f.check(ip(), "ada", "password-1", &f.code(NOW + 30), NOW);
+        assert!(matches!(r, SignInCheck::Throttled { retry_after: 2 }));
+        // Another address is still blocked by the username counter.
+        let other: IpAddr = "198.51.100.2".parse().unwrap();
+        let r = f.check(other, "ADA", "password-1", &f.code(NOW + 30), NOW);
+        assert!(matches!(r, SignInCheck::Throttled { .. }));
+        let later = NOW + 2;
+        let r = f.check(other, "ada", "password-1", &f.code(later + 30), later);
+        assert!(matches!(r, SignInCheck::Ok(_)));
+        assert_eq!(
+            store::get_throttle(&f.conn, &user_key("ada")).unwrap(),
+            Default::default()
+        );
+        assert_eq!(
+            f.gate.pending(&user_key("ada")),
+            0,
+            "nothing left in flight"
+        );
+    }
+
+    #[test]
+    fn unknown_users_count_as_failures() {
+        let mut f = fixture();
+        for _ in 0..4 {
+            let r = f.check(ip(), "ghost", "x", "000000", NOW);
+            assert!(matches!(r, SignInCheck::WrongCredentials));
+        }
+        let r = f.check(ip(), "ada", "password-1", &f.code(NOW), NOW);
+        assert!(matches!(r, SignInCheck::Throttled { .. }), "ip counter");
+    }
+
+    #[test]
+    fn a_code_works_once() {
+        let mut f = fixture();
+        let code = f.code(NOW);
+        assert!(matches!(
+            f.check(ip(), "ada", "password-1", &code, NOW),
+            SignInCheck::Ok(_)
+        ));
+        assert!(matches!(
+            f.check(ip(), "ada", "password-1", &code, NOW + 1),
+            SignInCheck::WrongCredentials
+        ));
+        // The next step's code works.
+        let next = f.code(NOW + 30);
+        assert!(matches!(
+            f.check(ip(), "ada", "password-1", &next, NOW + 1),
+            SignInCheck::Ok(_)
+        ));
+    }
+
+    #[test]
+    fn wrong_codes_back_off_like_wrong_passwords_then_lock() {
+        let mut f = fixture();
+        let mut now = NOW;
+        // Wrong codes count against the username like wrong passwords, so
+        // the backoff can't tell a right password from a wrong one.
+        for _ in 0..3 {
+            let r = f.check(ip(), "ada", "password-1", &f.wrong_code(now), now);
+            assert!(matches!(r, SignInCheck::WrongCredentials));
+        }
+        let r = f.check(ip(), "ada", "password-1", &f.wrong_code(now), now);
+        assert!(matches!(r, SignInCheck::WrongCredentials));
+        let r = f.check(ip(), "ada", "password-1", &f.code(now), now);
+        assert!(matches!(r, SignInCheck::Throttled { retry_after: 2 }));
+        // The fifth wrong code locks the username for 15 minutes.
+        now += 2;
+        let r = f.check(ip(), "ada", "password-1", &f.wrong_code(now), now);
+        assert!(matches!(r, SignInCheck::TotpLocked { retry_after: 900 }));
+        let r = f.check(ip(), "ada", "password-1", &f.code(now + 899), now + 899);
+        assert!(matches!(r, SignInCheck::TotpLocked { retry_after: 1 }));
+        now += 900;
+        let r = f.check(ip(), "ada", "password-1", &f.code(now), now);
+        assert!(matches!(r, SignInCheck::Ok(_)));
+    }
+
+    #[test]
+    fn attempts_in_flight_count_against_new_ones() {
+        let mut f = fixture();
+        // Three attempts for "ada" are being verified elsewhere.
+        for key in keys_for(ip(), "ada") {
+            f.gate.lock().insert(key, 3);
+        }
+        let other: IpAddr = "203.0.113.4".parse().unwrap();
+        let r = f.check(other, "ada", "password-1", &f.code(NOW), NOW);
+        assert!(matches!(r, SignInCheck::Ok(_)), "a fourth may run");
+        f.gate.lock().insert(user_key("ada"), 4);
+        let r = f.check(other, "ada", "password-1", &f.code(NOW + 30), NOW);
+        assert!(matches!(r, SignInCheck::Throttled { retry_after: 2 }));
+        assert_eq!(f.gate.pending(&ip_key(other)), 0);
+    }
+
+    #[test]
+    fn disabled_accounts_are_reported_only_after_both_factors() {
+        let mut f = fixture();
+        let user = store::find_user_by_name(&f.conn, "ada").unwrap().unwrap();
+        store::set_disabled(&f.conn, user.id, true).unwrap();
+        let r = f.check(ip(), "ada", "bad-password", "000000", NOW);
+        assert!(matches!(r, SignInCheck::WrongCredentials));
+        let r = f.check(ip(), "ada", "password-1", &f.code(NOW), NOW);
+        assert!(matches!(r, SignInCheck::Disabled));
+    }
+
+    #[test]
+    fn ipv6_addresses_are_throttled_by_slash_64() {
+        let a: IpAddr = "2001:db8:1:2:aaaa::1".parse().unwrap();
+        let b: IpAddr = "2001:db8:1:2:ffff::9".parse().unwrap();
+        let c: IpAddr = "2001:db8:1:3::1".parse().unwrap();
+        assert_eq!(ip_key(a), "ip:2001:db8:1:2::/64");
+        assert_eq!(ip_key(a), ip_key(b));
+        assert_ne!(ip_key(a), ip_key(c));
+        assert_eq!(invite_ip_key(b), "invite-ip:2001:db8:1:2::/64");
+        let mapped: IpAddr = "::ffff:198.51.100.1".parse().unwrap();
+        assert_eq!(ip_key(mapped), ip_key(ip()));
+    }
+}
diff --git a/crates/server/src/state.rs b/crates/server/src/state.rs
new file mode 100644
index 0000000..d810b39
--- /dev/null
+++ b/crates/server/src/state.rs
@@ -0,0 +1,125 @@
+//! Shared server state handed to every handler and service.
+
+use std::sync::Arc;
+
+use halo_server_auth::{AuthError, Local, PasswordHasher, PasswordParams};
+use tokio::sync::Semaphore;
+
+use crate::signin::SignInGate;
+use crate::{Clock, Config, DataDir, Db};
+
+/// What [`AppState::new`] is built from.
+pub struct ServerParts {
+    pub db: Db,
+    pub config: Config,
+    pub data_dir: DataDir,
+    pub clock: Arc<dyn Clock>,
+    /// `PasswordParams::DEFAULT` in production.
+    pub password_params: PasswordParams,
+}
+
+/// Cheap to clone; one per server.
+#[derive(Clone)]
+pub struct AppState {
+    inner: Arc<Inner>,
+}
+
+struct Inner {
+    db: Db,
+    config: Config,
+    data_dir: DataDir,
+    clock: Arc<dyn Clock>,
+    identity: Local,
+    /// One permit per CPU: argon2 (19 MiB each) never runs more widely.
+    hashing: Arc<Semaphore>,
+    sign_in_gate: Arc<SignInGate>,
+}
+
+impl AppState {
+    pub fn new(parts: ServerParts) -> Result<AppState, AuthError> {
+        let identity = Local::new(PasswordHasher::new(parts.password_params)?);
+        Ok(AppState {
+            inner: Arc::new(Inner {
+                db: parts.db,
+                config: parts.config,
+                data_dir: parts.data_dir,
+                clock: parts.clock,
+                identity,
+                hashing: Arc::new(Semaphore::new(
+                    std::thread::available_parallelism().map_or(2, |n| n.get()),
+                )),
+                sign_in_gate: SignInGate::new(),
+            }),
+        })
+    }
+
+    pub fn db(&self) -> &Db {
+        &self.inner.db
+    }
+
+    pub fn config(&self) -> &Config {
+        &self.inner.config
+    }
+
+    pub fn data_dir(&self) -> &DataDir {
+        &self.inner.data_dir
+    }
+
+    /// Unix seconds from the server's clock.
+    pub fn now(&self) -> i64 {
+        self.inner.clock.now()
+    }
+
+    /// The local identity source (password hashing and TOTP checks). Its
+    /// argon2 work is CPU- and memory-heavy: call it through
+    /// [`with_hasher`](Self::with_hasher) or [`hash_password`](Self::hash_password)
+    /// from async code.
+    pub fn identity(&self) -> &Local {
+        &self.inner.identity
+    }
+
+    /// Runs `f` (argon2 work) on tokio's blocking pool, at most one per CPU
+    /// at a time; callers beyond that wait without holding a thread. Hold no
+    /// database connection while calling this.
+    pub async fn with_hasher<T: Send + 'static>(
+        &self,
+        f: impl FnOnce(&Local) -> T + Send + 'static,
+    ) -> Result<T, AuthError> {
+        let permit = self
+            .inner
+            .hashing
+            .clone()
+            .acquire_owned()
+            .await
+            .map_err(|e| AuthError::Hash(e.to_string()))?;
+        let state = self.clone();
+        let result = tokio::task::spawn_blocking(move || f(state.identity()))
+            .await
+            .map_err(|e| AuthError::Hash(e.to_string()));
+        drop(permit);
+        result
+    }
+
+    /// A new argon2id hash of `password`, through [`with_hasher`](Self::with_hasher).
+    pub async fn hash_password(&self, password: &str) -> Result<String, AuthError> {
+        let password = password.to_string();
+        self.with_hasher(move |local| local.hasher().hash(&password))
+            .await?
+    }
+
+    /// Sign-in attempts in flight (see [`crate::signin`]).
+    pub fn sign_in_gate(&self) -> &Arc<SignInGate> {
+        &self.inner.sign_in_gate
+    }
+
+    /// Tells the device's open stream it was signed out (the WebSocket hub
+    /// arrives with `/stream`).
+    pub fn device_signed_out(&self, device_id: uuid::Uuid, reason: halo_server_api::SignOutReason) {
+        tracing::debug!(device = %device_id, ?reason, "device signed out");
+    }
+
+    /// `public_url` without a trailing slash.
+    pub fn public_url(&self) -> &str {
+        &self.inner.config.public_url
+    }
+}
diff --git a/crates/server/src/testing.rs b/crates/server/src/testing.rs
new file mode 100644
index 0000000..f8d8a8a
--- /dev/null
+++ b/crates/server/src/testing.rs
@@ -0,0 +1,187 @@
+//! An in-process server for tests (feature `test-support`): a temp data
+//! directory, cheap password hashing, a [`ManualClock`], and a real TCP
+//! listener on `127.0.0.1:0`.
+//!
+//! ```ignore
+//! let server = TestServer::start().await;
+//! let ada = server.add_user("ada", "password-1").await;
+//! let code = server.totp(&ada);
+//! reqwest::Client::new().post(server.api("/auth/signin")) ...
+//! ```
+
+use std::net::SocketAddr;
+use std::sync::Arc;
+
+use halo_server_auth::{totp_at, PasswordParams, TotpSecret, TOTP_STEP_SECS};
+use tokio::sync::oneshot;
+use tokio::task::JoinHandle;
+use uuid::Uuid;
+
+use crate::state::ServerParts;
+use crate::{api, serve, store, AppState, Config, DataDir, Db, ManualClock, StoreError};
+
+/// Where [`TestServer`]'s clock starts (2023-11-14).
+pub const TEST_EPOCH: i64 = 1_700_000_000;
+
+/// A user created directly in the store with password and TOTP set.
+#[derive(Debug, Clone)]
+pub struct TestUser {
+    pub id: Uuid,
+    pub username: String,
+    pub password: String,
+    pub totp_secret: TotpSecret,
+}
+
+pub struct TestServer {
+    pub state: AppState,
+    pub clock: Arc<ManualClock>,
+    pub addr: SocketAddr,
+    dir: tempfile::TempDir,
+    shutdown: Option<oneshot::Sender<()>>,
+    task: Option<JoinHandle<std::io::Result<()>>>,
+}
+
+impl TestServer {
+    /// Starts with the default config (`public_url = "http://localhost:8080"`).
+    pub async fn start() -> TestServer {
+        TestServer::start_with_config("").await
+    }
+
+    /// Starts with `config.toml` text. Panics on setup failure (tests only).
+    pub async fn start_with_config(config_toml: &str) -> TestServer {
+        let dir = tempfile::tempdir().expect("temp dir");
+        let data_dir = DataDir(dir.path().to_path_buf());
+        let config = Config::parse(config_toml).expect("test config");
+        let db = Db::open(&data_dir.db_path()).expect("open db");
+        let clock = Arc::new(ManualClock::new(TEST_EPOCH));
+        let state = AppState::new(ServerParts {
+            db,
+            config,
+            data_dir,
+            clock: clock.clone(),
+            password_params: PasswordParams::INSECURE_FOR_TESTS,
+        })
+        .expect("state");
+        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
+            .await
+            .expect("bind");
+        let addr = listener.local_addr().expect("addr");
+        let (tx, rx) = oneshot::channel();
+        let app = api::app(state.clone());
+        let task = tokio::spawn(serve::serve_on(listener, app, async {
+            let _ = rx.await;
+        }));
+        TestServer {
+            state,
+            clock,
+            addr,
+            dir,
+            shutdown: Some(tx),
+            task: Some(task),
+        }
+    }
+
+    /// `http://127.0.0.1:<port>`.
+    pub fn url(&self) -> String {
+        format!("http://{}", self.addr)
+    }
+
+    /// `http://127.0.0.1:<port>/api/v1<path>`.
+    pub fn api(&self, path: &str) -> String {
+        format!("http://{}/api/v1{path}", self.addr)
+    }
+
+    /// `ws://127.0.0.1:<port>/api/v1/stream`.
+    pub fn stream_url(&self) -> String {
+        format!("ws://{}/api/v1/stream", self.addr)
+    }
+
+    pub fn data_dir(&self) -> &std::path::Path {
+        self.dir.path()
+    }
+
+    /// Creates a user with a password and a fresh TOTP secret, as if the
+    /// invite had been completed.
+    pub async fn add_user(&self, username: &str, password: &str) -> TestUser {
+        self.add_user_with(username, password, false).await
+    }
+
+    pub async fn add_admin(&self, username: &str, password: &str) -> TestUser {
+        self.add_user_with(username, password, true).await
+    }
+
+    async fn add_user_with(&self, username: &str, password: &str, admin: bool) -> TestUser {
+        let secret = TotpSecret::generate();
+        let hash = self.state.hash_password(password).await.expect("hash");
+        let (name, bytes, now) = (
+            username.to_string(),
+            secret.as_bytes().to_vec(),
+            self.state.now(),
+        );
+        let id = self
+            .state
+            .db()
+            .run(move |conn| -> Result<Uuid, StoreError> {
+                let user = store::create_user(conn, &name, admin, now)?;
+                store::set_credentials(conn, user.id, Some(&hash), Some(&bytes))?;
+                Ok(user.id)
+            })
+            .await
+            .expect("add user");
+        TestUser {
+            id,
+            username: username.to_string(),
+            password: password.to_string(),
+            totp_secret: secret,
+        }
+    }
+
+    /// A TOTP code the server accepts now: the oldest of the three steps it
+    /// takes (the one before, the current one, the one after) that is newer
+    /// than the user's last accepted code, since each code works once. If a
+    /// user signed in three times within one 30-second step, this moves the
+    /// [`ManualClock`] on by 30 seconds to free a code.
+    pub fn totp(&self, user: &TestUser) -> String {
+        let id = user.id;
+        let last = self
+            .state
+            .db()
+            .run_blocking(|conn| store::user_secrets(conn, id))
+            .ok()
+            .flatten()
+            .and_then(|secrets| secrets.totp_last_step);
+        let step = loop {
+            let now = u64::try_from(self.state.now()).unwrap_or(0) / TOTP_STEP_SECS;
+            let usable = [now - 1, now, now + 1]
+                .into_iter()
+                .find(|step| last.is_none_or(|last| *step > last));
+            match usable {
+                Some(step) => break step,
+                None => self.clock.advance(TOTP_STEP_SECS as i64),
+            }
+        };
+        format!(
+            "{:06}",
+            totp_at(user.totp_secret.as_bytes(), step * TOTP_STEP_SECS)
+        )
+    }
+
+    /// Stops the server and waits for it.
+    pub async fn stop(mut self) {
+        if let Some(tx) = self.shutdown.take() {
+            let _ = tx.send(());
+        }
+        if let Some(task) = self.task.take() {
+            task.abort();
+            let _ = task.await;
+        }
+    }
+}
+
+impl Drop for TestServer {
+    fn drop(&mut self) {
+        if let Some(task) = self.task.take() {
+            task.abort();
+        }
+    }
+}
diff --git a/crates/server/tests/api_auth.rs b/crates/server/tests/api_auth.rs
new file mode 100644
index 0000000..3ecbd4b
--- /dev/null
+++ b/crates/server/tests/api_auth.rs
@@ -0,0 +1,722 @@
+//! `/auth`, `/invite`, `/me` and `/healthz` against an in-process server.
+
+mod common;
+
+use common::{client, expect_error, sign_in, sign_in_request};
+use halo_server::store;
+use halo_server::testing::{TestServer, TestUser};
+use halo_server_api::{
+    Blob, ErrorCode, InviteInfo, KeyPair, RefreshResponse, SignInRequest, SignInResponse,
+    MAX_BODY_BYTES,
+};
+use halo_server_auth::{hash_token, new_token, INVITE_TTL_SECS};
+use reqwest::StatusCode;
+use serde_json::json;
+
+#[tokio::test]
+async fn healthz_and_unknown_routes_carry_the_api_header() {
+    let server = TestServer::start().await;
+    let resp = client()
+        .get(format!("{}/healthz", server.url()))
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), StatusCode::OK);
+    assert_eq!(resp.headers()["halo-api"], "1.0");
+    assert_eq!(resp.text().await.unwrap(), "ok");
+    let resp = client().get(server.api("/nope")).send().await.unwrap();
+    expect_error(resp, 404, ErrorCode::NotFound).await;
+}
+
+#[tokio::test]
+async fn sign_in_returns_tokens_settings_and_key_pair_state() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let session = sign_in(&server, &ada).await;
+    assert_eq!(session.user_id, ada.id);
+    assert_eq!(session.expires_at, server.state.now() + 3600);
+    assert_eq!(session.settings.access_ttl_secs, 3600);
+    assert_eq!(session.settings.idle_limit_days, Some(30));
+    assert_eq!(session.settings.passphrase_every_days, None);
+    assert!(!session.has_keypair);
+    assert_ne!(session.access, session.refresh);
+    // Only hashes are stored.
+    let refresh_hash = hash_token(&session.refresh);
+    let device = server
+        .state
+        .db()
+        .run_blocking(|conn| store::device_by_refresh(conn, &refresh_hash))
+        .unwrap()
+        .unwrap();
+    assert_eq!(
+        (device.name.as_str(), device.platform.as_str()),
+        ("Test Mac", "macOS")
+    );
+    assert_eq!(device.last_ip.as_deref(), Some("127.0.0.1"));
+}
+
+#[tokio::test]
+async fn wrong_credentials_back_off_per_username() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    for _ in 0..4 {
+        let mut req = sign_in_request(&server, &ada);
+        req.password = "wrong-password".into();
+        let resp = client()
+            .post(server.api("/auth/signin"))
+            .json(&req)
+            .send()
+            .await
+            .unwrap();
+        expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    }
+    let resp = client()
+        .post(server.api("/auth/signin"))
+        .json(&sign_in_request(&server, &ada))
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.headers()["retry-after"], "2");
+    let err = expect_error(resp, 429, ErrorCode::Throttled).await;
+    assert_eq!(err.retry_after, Some(2));
+    server.clock.advance(2);
+    sign_in(&server, &ada).await;
+}
+
+async fn sign_in_with_code(server: &TestServer, ada: &TestUser, code: &str) -> reqwest::Response {
+    let mut req = sign_in_request(server, ada);
+    req.totp = code.to_string();
+    client()
+        .post(server.api("/auth/signin"))
+        .json(&req)
+        .send()
+        .await
+        .unwrap()
+}
+
+fn wrong_code(server: &TestServer, ada: &TestUser) -> String {
+    let good: u32 = server.totp(ada).parse().unwrap();
+    format!("{:06}", (good + 1) % 1_000_000)
+}
+
+#[tokio::test]
+async fn wrong_codes_back_off_like_wrong_passwords_and_five_lock() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let wrong = wrong_code(&server, &ada);
+    for _ in 0..4 {
+        let resp = sign_in_with_code(&server, &ada, &wrong).await;
+        expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    }
+    // Same backoff as four wrong passwords: the response can't tell them apart.
+    let resp = sign_in_with_code(&server, &ada, &server.totp(&ada)).await;
+    let err = expect_error(resp, 429, ErrorCode::Throttled).await;
+    assert_eq!(err.retry_after, Some(2));
+    server.clock.advance(2);
+    let resp = sign_in_with_code(&server, &ada, &wrong).await;
+    let err = expect_error(resp, 429, ErrorCode::TotpLocked).await;
+    assert_eq!(err.retry_after, Some(900));
+    let resp = client()
+        .post(server.api("/auth/signin"))
+        .json(&sign_in_request(&server, &ada))
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 429, ErrorCode::TotpLocked).await;
+    server.clock.advance(900);
+    sign_in(&server, &ada).await;
+}
+
+#[tokio::test]
+async fn a_code_signs_in_once() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let code = server.totp(&ada);
+    assert_eq!(
+        sign_in_with_code(&server, &ada, &code).await.status(),
+        StatusCode::OK
+    );
+    let resp = sign_in_with_code(&server, &ada, &code).await;
+    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    // A fresh code works.
+    sign_in(&server, &ada).await;
+}
+
+/// Fires `n` sign-ins at once from one address; returns how many got each status.
+async fn parallel_sign_ins(server: &TestServer, req: SignInRequest, n: usize) -> (usize, usize) {
+    let mut tasks = Vec::new();
+    for _ in 0..n {
+        let (url, req) = (server.api("/auth/signin"), req.clone());
+        tasks.push(tokio::spawn(async move {
+            client()
+                .post(url)
+                .json(&req)
+                .send()
+                .await
+                .unwrap()
+                .status()
+                .as_u16()
+        }));
+    }
+    let (mut checked, mut refused) = (0, 0);
+    for task in tasks {
+        match task.await.unwrap() {
+            401 => checked += 1,
+            429 => refused += 1,
+            other => panic!("unexpected status {other}"),
+        }
+    }
+    (checked, refused)
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
+async fn parallel_wrong_codes_get_no_more_tries_than_serial_ones() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let mut req = sign_in_request(&server, &ada);
+    req.totp = wrong_code(&server, &ada);
+    let (checked, refused) = parallel_sign_ins(&server, req.clone(), 40).await;
+    assert!(checked <= 4, "{checked} codes checked in parallel");
+    assert_eq!(checked + refused, 40);
+    // Wrong passwords from the same address, other usernames: same bound.
+    let server = TestServer::start().await;
+    server.add_user("bob", "password-2").await;
+    req.username = "bob".into();
+    req.password = "wrong-password".into();
+    let (checked, _) = parallel_sign_ins(&server, req, 40).await;
+    assert!(checked <= 4, "{checked} passwords checked in parallel");
+}
+
+#[tokio::test]
+async fn disabled_users_cannot_sign_in_or_refresh() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let session = sign_in(&server, &ada).await;
+    server
+        .state
+        .db()
+        .run_blocking(|conn| store::set_disabled(conn, ada.id, true))
+        .unwrap();
+    let resp = client()
+        .post(server.api("/auth/signin"))
+        .json(&sign_in_request(&server, &ada))
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 403, ErrorCode::UserDisabled).await;
+    let resp = client()
+        .post(server.api("/auth/refresh"))
+        .json(&json!({ "refresh": session.refresh }))
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 403, ErrorCode::UserDisabled).await;
+    let resp = client()
+        .get(server.api("/me/keypair"))
+        .bearer_auth(&session.access)
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 401, ErrorCode::Unauthorized).await;
+}
+
+async fn refresh(server: &TestServer, token: &str) -> reqwest::Response {
+    client()
+        .post(server.api("/auth/refresh"))
+        .json(&json!({ "refresh": token }))
+        .send()
+        .await
+        .unwrap()
+}
+
+#[tokio::test]
+async fn refresh_rotates_and_reuse_revokes_the_device() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let first = sign_in(&server, &ada).await;
+    server.clock.advance(60);
+    let resp = refresh(&server, &first.refresh).await;
+    assert_eq!(resp.status(), StatusCode::OK);
+    let second: RefreshResponse = resp.json().await.unwrap();
+    let third: RefreshResponse = refresh(&server, &second.refresh)
+        .await
+        .json()
+        .await
+        .unwrap();
+    assert_ne!(second.refresh, first.refresh);
+    assert_eq!(second.expires_at, server.state.now() + 3600);
+    // The new access token works.
+    let resp = client()
+        .get(server.api("/me/keypair"))
+        .bearer_auth(&third.access)
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 404, ErrorCode::NotFound).await;
+    // A token older than the previous one, even within the grace: revoked.
+    expect_error(
+        refresh(&server, &first.refresh).await,
+        401,
+        ErrorCode::RefreshReused,
+    )
+    .await;
+    // Every token of a revoked device now says so.
+    for token in [&third.refresh, &second.refresh, &first.refresh] {
+        expect_error(refresh(&server, token).await, 401, ErrorCode::DeviceRevoked).await;
+    }
+    let resp = client()
+        .get(server.api("/me/keypair"))
+        .bearer_auth(&third.access)
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 401, ErrorCode::Unauthorized).await;
+    expect_error(
+        refresh(&server, "made-up").await,
+        401,
+        ErrorCode::InvalidToken,
+    )
+    .await;
+}
+
+#[tokio::test]
+async fn a_lost_refresh_response_can_be_retried_once_within_a_minute() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let session = sign_in(&server, &ada).await;
+    // The app sent this refresh but never saw the answer.
+    let lost: RefreshResponse = refresh(&server, &session.refresh)
+        .await
+        .json()
+        .await
+        .unwrap();
+    server.clock.advance(60);
+    let resp = refresh(&server, &session.refresh).await;
+    assert_eq!(resp.status(), StatusCode::OK);
+    let retried: RefreshResponse = resp.json().await.unwrap();
+    assert_ne!(retried.refresh, lost.refresh);
+    let resp = client()
+        .get(server.api("/me/keypair"))
+        .bearer_auth(&retried.access)
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 404, ErrorCode::NotFound).await;
+    // The retried pair carries on as normal.
+    let next: RefreshResponse = refresh(&server, &retried.refresh)
+        .await
+        .json()
+        .await
+        .unwrap();
+    // The lost token is retired: showing up later means a copy was kept.
+    expect_error(
+        refresh(&server, &lost.refresh).await,
+        401,
+        ErrorCode::RefreshReused,
+    )
+    .await;
+    expect_error(
+        refresh(&server, &next.refresh).await,
+        401,
+        ErrorCode::DeviceRevoked,
+    )
+    .await;
+}
+
+#[tokio::test]
+async fn the_previous_token_after_a_minute_or_twice_revokes() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    // After 60 s.
+    let session = sign_in(&server, &ada).await;
+    let fresh: RefreshResponse = refresh(&server, &session.refresh)
+        .await
+        .json()
+        .await
+        .unwrap();
+    server.clock.advance(61);
+    expect_error(
+        refresh(&server, &session.refresh).await,
+        401,
+        ErrorCode::RefreshReused,
+    )
+    .await;
+    expect_error(
+        refresh(&server, &fresh.refresh).await,
+        401,
+        ErrorCode::DeviceRevoked,
+    )
+    .await;
+    // Twice.
+    let session = sign_in(&server, &ada).await;
+    refresh(&server, &session.refresh).await;
+    assert_eq!(
+        refresh(&server, &session.refresh).await.status(),
+        StatusCode::OK
+    );
+    expect_error(
+        refresh(&server, &session.refresh).await,
+        401,
+        ErrorCode::RefreshReused,
+    )
+    .await;
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
+async fn concurrent_refreshes_leave_one_live_token() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let session = sign_in(&server, &ada).await;
+    let (a, b) = tokio::join!(
+        refresh(&server, &session.refresh),
+        refresh(&server, &session.refresh)
+    );
+    // The second is indistinguishable from a retry, so both answer; only the
+    // later pair stays live.
+    let a: RefreshResponse = a.json().await.unwrap();
+    let b: RefreshResponse = b.json().await.unwrap();
+    let device = server
+        .state
+        .db()
+        .run_blocking(|conn| store::get_device(conn, session.device_id))
+        .unwrap()
+        .unwrap();
+    assert!(device.revoked_at.is_none());
+    let current = |token: &str| {
+        let hash = hash_token(token);
+        server
+            .state
+            .db()
+            .run_blocking(|conn| store::device_by_refresh(conn, &hash))
+            .unwrap()
+            .is_some()
+    };
+    assert_eq!(
+        usize::from(current(&a.refresh)) + usize::from(current(&b.refresh)),
+        1
+    );
+}
+
+#[tokio::test]
+async fn idle_devices_must_sign_in_again_unless_the_limit_is_never() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let session = sign_in(&server, &ada).await;
+    server.clock.advance(30 * 86_400);
+    let resp = refresh(&server, &session.refresh).await;
+    assert_eq!(
+        resp.status(),
+        StatusCode::OK,
+        "exactly at the limit is fine"
+    );
+    let fresh: RefreshResponse = resp.json().await.unwrap();
+    server.clock.advance(30 * 86_400 + 1);
+    expect_error(
+        refresh(&server, &fresh.refresh).await,
+        401,
+        ErrorCode::IdleExpired,
+    )
+    .await;
+
+    server
+        .state
+        .db()
+        .run_blocking(|conn| {
+            store::set_settings(
+                conn,
+                &store::ServerSettings {
+                    idle_limit_days: None,
+                    ..Default::default()
+                },
+            )
+        })
+        .unwrap();
+    let session = sign_in(&server, &ada).await;
+    assert_eq!(session.settings.idle_limit_days, None);
+    server.clock.advance(400 * 86_400);
+    assert_eq!(
+        refresh(&server, &session.refresh).await.status(),
+        StatusCode::OK
+    );
+}
+
+#[tokio::test]
+async fn access_tokens_expire_and_sign_out_ends_the_device() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let session = sign_in(&server, &ada).await;
+    let get = |token: String| {
+        let url = server.api("/me/keypair");
+        async move { client().get(url).bearer_auth(token).send().await.unwrap() }
+    };
+    expect_error(get(session.access.clone()).await, 404, ErrorCode::NotFound).await;
+    server.clock.advance(3600);
+    expect_error(
+        get(session.access.clone()).await,
+        401,
+        ErrorCode::Unauthorized,
+    )
+    .await;
+    let renewed: RefreshResponse = refresh(&server, &session.refresh)
+        .await
+        .json()
+        .await
+        .unwrap();
+    let resp = client()
+        .post(server.api("/auth/signout"))
+        .bearer_auth(&renewed.access)
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
+    expect_error(get(renewed.access).await, 401, ErrorCode::Unauthorized).await;
+    // The app can tell the user this device was signed out.
+    expect_error(
+        refresh(&server, &renewed.refresh).await,
+        401,
+        ErrorCode::DeviceRevoked,
+    )
+    .await;
+    let resp = client()
+        .post(server.api("/auth/signout"))
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 401, ErrorCode::Unauthorized).await;
+}
+
+#[tokio::test]
+async fn invite_lookup_shows_username_and_server_only() {
+    let server = TestServer::start_with_config("public_url = \"https://halo.example.com\"").await;
+    let now = server.state.now();
+    let token = new_token();
+    let used = new_token();
+    let hashes = (token.hash, used.hash);
+    server
+        .state
+        .db()
+        .run_blocking(move |conn| -> Result<(), halo_server::StoreError> {
+            let user = store::create_user(conn, "newbie", false, now)?;
+            store::create_invite(conn, user.id, &hashes.0, now + INVITE_TTL_SECS)?;
+            store::create_invite(conn, user.id, &hashes.1, now + INVITE_TTL_SECS)?;
+            store::mark_invite_used(conn, &hashes.1, now)?;
+            Ok(())
+        })
+        .unwrap();
+    let resp = client()
+        .get(server.api(&format!("/invite/{}", token.token)))
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), StatusCode::OK);
+    let info: InviteInfo = resp.json().await.unwrap();
+    assert_eq!(
+        info,
+        InviteInfo {
+            username: "newbie".into(),
+            server: "https://halo.example.com".into()
+        }
+    );
+    let resp = client()
+        .get(server.api(&format!("/invite/{}", used.token)))
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 404, ErrorCode::InviteInvalid).await;
+    server.clock.advance(INVITE_TTL_SECS);
+    let resp = client()
+        .get(server.api(&format!("/invite/{}", token.token)))
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 404, ErrorCode::InviteInvalid).await;
+    // The used link's failure is over an hour old and forgotten: the expired
+    // one counts 1, three guesses make 4, which sets a 2 s wait.
+    for _ in 0..3 {
+        let resp = client()
+            .get(server.api("/invite/guess"))
+            .send()
+            .await
+            .unwrap();
+        expect_error(resp, 404, ErrorCode::InviteInvalid).await;
+    }
+    let resp = client()
+        .get(server.api("/invite/guess"))
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 429, ErrorCode::Throttled).await;
+}
+
+#[tokio::test]
+async fn password_change_needs_current_password_and_code() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let session = sign_in(&server, &ada).await;
+    let change = |current: &str, new: &str, totp: String| {
+        let body = json!({ "current": current, "new": new, "totp": totp });
+        let (url, access) = (server.api("/me/password"), session.access.clone());
+        async move {
+            client()
+                .post(url)
+                .bearer_auth(access)
+                .json(&body)
+                .send()
+                .await
+                .unwrap()
+        }
+    };
+    let resp = change("password-1", "short", server.totp(&ada)).await;
+    expect_error(resp, 400, ErrorCode::WeakPassword).await;
+    let resp = change("password-x", "password-2", server.totp(&ada)).await;
+    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    let resp = change("password-1", "password-2", server.totp(&ada)).await;
+    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
+    let mut old = sign_in_request(&server, &ada);
+    old.password = "password-1".into();
+    let resp = client()
+        .post(server.api("/auth/signin"))
+        .json(&old)
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    let mut new = ada.clone();
+    new.password = "password-2".into();
+    sign_in(&server, &new).await;
+}
+
+fn key_pair(fill: u8) -> KeyPair {
+    KeyPair {
+        public_x25519: Blob(vec![fill; 32]),
+        public_ed25519: Blob(vec![fill + 1; 32]),
+        wrapped_by_passphrase: Blob(vec![fill + 2; 120]),
+        wrapped_by_recovery: Blob(vec![fill + 3; 120]),
+    }
+}
+
+#[tokio::test]
+async fn key_pair_is_uploaded_once_and_passphrase_wrap_replaced() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let session = sign_in(&server, &ada).await;
+    let c = client();
+    let url = server.api("/me/keypair");
+    let resp = c
+        .post(server.api("/me/keypair/passphrase"))
+        .bearer_auth(&session.access)
+        .json(&json!({ "wrapped_by_passphrase": "AQ" }))
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 404, ErrorCode::NotFound).await;
+    let mut bad = key_pair(1);
+    bad.public_x25519 = Blob(vec![1; 31]);
+    let resp = c
+        .put(&url)
+        .bearer_auth(&session.access)
+        .json(&bad)
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 400, ErrorCode::BadRequest).await;
+    let resp = c
+        .put(&url)
+        .bearer_auth(&session.access)
+        .json(&key_pair(1))
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), StatusCode::CREATED);
+    let resp = c
+        .put(&url)
+        .bearer_auth(&session.access)
+        .json(&key_pair(9))
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 409, ErrorCode::Conflict).await;
+    let got: KeyPair = c
+        .get(&url)
+        .bearer_auth(&session.access)
+        .send()
+        .await
+        .unwrap()
+        .json()
+        .await
+        .unwrap();
+    assert_eq!(got, key_pair(1));
+
+    server.clock.advance(10);
+    let resp = c
+        .post(server.api("/me/keypair/passphrase"))
+        .bearer_auth(&session.access)
+        .json(&json!({ "wrapped_by_passphrase": Blob(vec![42; 64]) }))
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
+    let got: KeyPair = c
+        .get(&url)
+        .bearer_auth(&session.access)
+        .send()
+        .await
+        .unwrap()
+        .json()
+        .await
+        .unwrap();
+    assert_eq!(got.wrapped_by_passphrase, Blob(vec![42; 64]));
+    assert_eq!(got.wrapped_by_recovery, key_pair(1).wrapped_by_recovery);
+    let device = server
+        .state
+        .db()
+        .run_blocking(|conn| store::get_device(conn, session.device_id))
+        .unwrap()
+        .unwrap();
+    assert_eq!(device.passphrase_at, Some(server.state.now()));
+    let again: SignInResponse = sign_in(&server, &ada).await;
+    assert!(again.has_keypair);
+}
+
+#[tokio::test]
+async fn bodies_over_16_mib_get_413_and_bad_json_400() {
+    let server = TestServer::start().await;
+    let big = vec![b' '; MAX_BODY_BYTES + 1];
+    let resp = client()
+        .post(server.api("/auth/signin"))
+        .header("content-type", "application/json")
+        .body(big)
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 413, ErrorCode::PayloadTooLarge).await;
+    let resp = client()
+        .post(server.api("/auth/signin"))
+        .header("content-type", "application/json")
+        .body("{\"username\": 1}")
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 400, ErrorCode::BadRequest).await;
+}
+
+#[tokio::test]
+async fn trusted_proxies_supply_the_client_address() {
+    let server = TestServer::start_with_config("trusted_proxies = [\"127.0.0.1\"]").await;
+    let ada = server.add_user("ada", "password-1").await;
+    let resp = client()
+        .post(server.api("/auth/signin"))
+        .header("x-forwarded-for", "203.0.113.5")
+        .json(&sign_in_request(&server, &ada))
+        .send()
+        .await
+        .unwrap();
+    let session: SignInResponse = resp.json().await.unwrap();
+    let device = server
+        .state
+        .db()
+        .run_blocking(|conn| store::get_device(conn, session.device_id))
+        .unwrap()
+        .unwrap();
+    assert_eq!(device.last_ip.as_deref(), Some("203.0.113.5"));
+}
diff --git a/crates/server/tests/common/mod.rs b/crates/server/tests/common/mod.rs
new file mode 100644
index 0000000..f81b2e1
--- /dev/null
+++ b/crates/server/tests/common/mod.rs
@@ -0,0 +1,42 @@
+//! Helpers shared by the API tests.
+#![allow(dead_code)]
+
+use halo_server::testing::{TestServer, TestUser};
+use halo_server_api::{ApiError, DeviceInfo, ErrorCode, SignInRequest, SignInResponse};
+use reqwest::{Client, Response, StatusCode};
+
+pub fn client() -> Client {
+    Client::new()
+}
+
+pub fn sign_in_request(server: &TestServer, user: &TestUser) -> SignInRequest {
+    SignInRequest {
+        username: user.username.clone(),
+        password: user.password.clone(),
+        totp: server.totp(user),
+        device: DeviceInfo {
+            name: "Test Mac".into(),
+            platform: "macOS".into(),
+        },
+    }
+}
+
+pub async fn sign_in(server: &TestServer, user: &TestUser) -> SignInResponse {
+    let resp = client()
+        .post(server.api("/auth/signin"))
+        .json(&sign_in_request(server, user))
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), StatusCode::OK);
+    resp.json().await.unwrap()
+}
+
+/// Asserts the status, the Halo-Api header and the error code.
+pub async fn expect_error(resp: Response, status: u16, code: ErrorCode) -> ApiError {
+    assert_eq!(resp.status().as_u16(), status);
+    assert_eq!(resp.headers()["halo-api"], "1.0");
+    let err: ApiError = resp.json().await.unwrap();
+    assert_eq!(err.code, code, "{}", err.message);
+    err
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A Cargo.lock Cargo.toml crates/server/Cargo.toml crates/server/src/api/auth.rs crates/server/src/api/error.rs crates/server/src/api/extract.rs crates/server/src/api/mod.rs crates/server/src/lib.rs crates/server/src/serve.rs crates/server/src/signin.rs crates/server/src/state.rs crates/server/src/testing.rs crates/server/tests/api_auth.rs crates/server/tests/common/mod.rs
git commit -m "$(cat <<'MSG'
feat(server): add the auth API

axum app with the Halo-Api header on every response, JSON errors with
stable codes, the 16 MiB body limit (413), client IPs from trusted
proxies, and /auth/signin (throttled, TOTP lockout), /auth/refresh
(rotation, reuse revokes the device, idle limit, disabled users),
/auth/signout, /invite/{token}, /me/password, /me/keypair and
/healthz. A test-support feature provides an in-process TestServer.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 5: feat(server): add the vault API

**Files:**
- Modify: `crates/server/src/api/mod.rs`
- Create: `crates/server/src/api/vaults.rs`
- Modify: `crates/server/src/state.rs`
- Create: `crates/server/tests/api_vaults.rs`

**Interfaces:**
- Consumes: Authed, ApiJson, Failure (task 4); store vaults/records (task 3). Produces routes GET /vaults, POST /vaults (201 VaultSummary, 409 conflict, wrapped_vk 1-4096 bytes), DELETE /vaults/{v} (204; 404 for unknown/not visible/non-UUID, 403 for non-owner members), GET /vaults/{v}/changes?cursor=&limit= (limit default and max 500, clamped to 1..=500), POST /vaults/{v}/records (≤200 records → else 400 too_many_records; ids 1-200 bytes, rtype 1-64 bytes; role must can_write → else 403). AppState::vault_changed(vault, seq, &members) and vault_gone(vault, &members) (stubs until task 6). api::vaults::{MAX_RECORD_ID, MAX_RECORD_TYPE}. After review: POST /vaults answers 201 for a new id or the caller's own deleted vault (re-created, seq carries on), 409 vault_exists with the caller's VaultSummary in ApiError.vault for the caller's live vault, 409 vault_id_unavailable for anyone else's id; GET /changes returns head and answers 409 cursor_ahead (ApiError.head) when cursor > head.

**Tests:** 6 API tests: create returns a Manager/All self-grant listed only for the owner, a used id is 409 for anyone, empty wrapped_vk 400, no token 401; pushes assign seqs 1..n, a stale base_seq returns conflict with the server copy while a fresh one succeeds, tombstones appear in /changes with deleted=true, cursor/limit paging returns next_cursor and more, bad cursor 400; 600 records page as 500 + more, limit=0 clamps to 1, 201 records is too_many_records and an empty id 400; a 12 MiB envelope (16 MiB+ of JSON) is 413 while just under 16 MiB is accepted; other users get 404 for changes/push/delete, a non-UUID path is 404, a viewer grant can read but gets 403 for push and delete; deleting tombstones the vault, erases its records, hides it from the list and keeps the id taken (409). After review: 9 API tests (1159 total). create: own live id → 409 vault_exists with the same VaultSummary; another user's id → 409 vault_id_unavailable. New: deleting_a_vault_erases_it_and_only_its_owner_can_recreate_it (another user gets vault_id_unavailable; the owner re-creates with 201, head stays 2, the next push gets seq 3); a_cursor_past_the_head_is_refused_with_the_head (409 cursor_ahead with head 2; cursor 0 pulls everything); parallel_pushes_get_unique_contiguous_seqs (16 parallel batches of 5 → seqs exactly 1..=80, each batch consecutive); a_delete_racing_pushes_leaves_nothing_behind (each push is 200 or 404, no records left).

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/server/src/api/mod.rs b/crates/server/src/api/mod.rs
index 87bc650..c41744f 100644
--- a/crates/server/src/api/mod.rs
+++ b/crates/server/src/api/mod.rs
@@ -4,11 +4,12 @@
 mod auth;
 mod error;
 pub mod extract;
+mod vaults;
 
 use axum::extract::{DefaultBodyLimit, State};
 use axum::http::{HeaderName, HeaderValue, StatusCode};
 use axum::response::{IntoResponse, Response};
-use axum::routing::{get, post};
+use axum::routing::{delete, get, post};
 use axum::Router;
 use halo_server_api::{ErrorCode, API_VERSION, MAX_BODY_BYTES};
 
@@ -26,6 +27,10 @@ fn api_routes() -> Router<AppState> {
         .route("/me/password", post(auth::change_password))
         .route("/me/keypair", get(auth::get_keypair).put(auth::put_keypair))
         .route("/me/keypair/passphrase", post(auth::update_passphrase))
+        .route("/vaults", get(vaults::list).post(vaults::create))
+        .route("/vaults/{vault}", delete(vaults::delete))
+        .route("/vaults/{vault}/changes", get(vaults::changes))
+        .route("/vaults/{vault}/records", post(vaults::push))
 }
 
 /// The whole app. Equivalent to `app_with(state, Router::new())`.
diff --git a/crates/server/src/api/vaults.rs b/crates/server/src/api/vaults.rs
new file mode 100644
index 0000000..58166ad
--- /dev/null
+++ b/crates/server/src/api/vaults.rs
@@ -0,0 +1,234 @@
+//! `/vaults`, `/vaults/{v}`, `/vaults/{v}/changes`, `/vaults/{v}/records`.
+
+use axum::extract::rejection::QueryRejection;
+use axum::extract::{Path, Query, State};
+use axum::http::StatusCode;
+use axum::Json;
+use halo_server_api::{
+    ApiError, ChangesQuery, ChangesResponse, CreateVaultRequest, ErrorCode, Grant, PushRequest,
+    PushResponse, VaultList, VaultSummary, MAX_BATCH_RECORDS, MAX_CHANGES_LIMIT,
+};
+use rusqlite::TransactionBehavior;
+use uuid::Uuid;
+
+use super::auth::MAX_WRAPPED_KEY;
+use super::extract::{ApiJson, Authed};
+use super::Failure;
+use crate::store::{self, CreateVault, GrantRow, Vault};
+use crate::{AppState, StoreError};
+
+/// Longest record id and record type accepted.
+pub const MAX_RECORD_ID: usize = 200;
+pub const MAX_RECORD_TYPE: usize = 64;
+
+fn summary(vault: Vault, grant: GrantRow) -> VaultSummary {
+    VaultSummary {
+        id: vault.id,
+        owner_id: vault.owner_id,
+        created_at: vault.created_at,
+        grant: Grant {
+            role: grant.role,
+            scope: grant.scope,
+            wrapped_vk: grant.wrapped_vk.into(),
+        },
+    }
+}
+
+/// A vault id from the path; anything unparsable is simply not found.
+fn vault_id(raw: &str) -> Result<Uuid, Failure> {
+    Uuid::parse_str(raw).map_err(|_| Failure::not_found())
+}
+
+fn no_vault() -> Failure {
+    Failure::new(ErrorCode::NotFound, "no such vault")
+}
+
+/// `GET /vaults`: live vaults I hold a grant on, with that grant.
+pub async fn list(State(state): State<AppState>, auth: Authed) -> Result<Json<VaultList>, Failure> {
+    let rows = state
+        .db()
+        .run(move |conn| store::vaults_for_user(conn, auth.user_id))
+        .await?;
+    Ok(Json(VaultList {
+        vaults: rows.into_iter().map(|(v, g)| summary(v, g)).collect(),
+    }))
+}
+
+/// `POST /vaults`: creates the vault with my self-grant (Manager, All), or
+/// re-creates one of my deleted vaults under the same id. 409
+/// `vault_exists` (with my vault in the body) if I already have it live,
+/// 409 `vault_id_unavailable` if the id is someone else's.
+pub async fn create(
+    State(state): State<AppState>,
+    auth: Authed,
+    ApiJson(req): ApiJson<CreateVaultRequest>,
+) -> Result<(StatusCode, Json<VaultSummary>), Failure> {
+    if req.wrapped_vk.is_empty() || req.wrapped_vk.len() > MAX_WRAPPED_KEY {
+        return Err(Failure::bad_request(format!(
+            "wrapped_vk must be 1-{MAX_WRAPPED_KEY} bytes"
+        )));
+    }
+    let now = state.now();
+    let (outcome, existing) = state
+        .db()
+        .run(
+            move |conn| -> Result<(CreateVault, Option<VaultSummary>), StoreError> {
+                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
+                let outcome =
+                    store::create_vault(&tx, req.id, auth.user_id, req.wrapped_vk.as_bytes(), now)?;
+                let vault = store::get_vault(&tx, req.id)?;
+                let grant = store::grant_for(&tx, req.id, auth.user_id)?;
+                tx.commit()?;
+                Ok((outcome, vault.zip(grant).map(|(v, g)| summary(v, g))))
+            },
+        )
+        .await?;
+    match (outcome, existing) {
+        (CreateVault::Created | CreateVault::Recreated, Some(created)) => {
+            Ok((StatusCode::CREATED, Json(created)))
+        }
+        (CreateVault::ExistsLive, Some(mine)) => Err(Failure(ApiError {
+            vault: Some(Box::new(mine)),
+            ..ApiError::new(ErrorCode::VaultExists, "you already have this vault")
+        })),
+        (CreateVault::Unavailable, _) => Err(Failure::new(
+            ErrorCode::VaultIdUnavailable,
+            "this vault id is taken; use a new one",
+        )),
+        _ => Err(Failure::internal()),
+    }
+}
+
+/// `DELETE /vaults/{v}`: owner only. Tombstones the vault, erases its
+/// records and tells every member's stream `vault_gone`.
+pub async fn delete(
+    State(state): State<AppState>,
+    auth: Authed,
+    Path(raw): Path<String>,
+) -> Result<StatusCode, Failure> {
+    let id = vault_id(&raw)?;
+    let now = state.now();
+    let members = state
+        .db()
+        .run(move |conn| -> Result<Vec<Uuid>, Failure> {
+            let tx = conn
+                .transaction_with_behavior(TransactionBehavior::Immediate)
+                .map_err(StoreError::from)?;
+            let vault = store::get_vault(&tx, id)?
+                .filter(|v| v.deleted_at.is_none())
+                .ok_or_else(no_vault)?;
+            if store::grant_for(&tx, id, auth.user_id)?.is_none() {
+                return Err(no_vault());
+            }
+            if vault.owner_id != auth.user_id {
+                return Err(Failure::new(
+                    ErrorCode::Forbidden,
+                    "only the owner can delete a vault",
+                ));
+            }
+            let members = store::delete_vault(&tx, id, now)?.unwrap_or_default();
+            tx.commit().map_err(StoreError::from)?;
+            Ok(members)
+        })
+        .await?;
+    state.vault_gone(id, &members);
+    Ok(StatusCode::NO_CONTENT)
+}
+
+/// `GET /vaults/{v}/changes?cursor=&limit=`.
+pub async fn changes(
+    State(state): State<AppState>,
+    auth: Authed,
+    Path(raw): Path<String>,
+    query: Result<Query<ChangesQuery>, QueryRejection>,
+) -> Result<Json<ChangesResponse>, Failure> {
+    let id = vault_id(&raw)?;
+    let Query(query) = query.map_err(|e| Failure::bad_request(e.body_text()))?;
+    let cursor = query.cursor.unwrap_or(0);
+    let limit = query
+        .limit
+        .unwrap_or(MAX_CHANGES_LIMIT)
+        .clamp(1, MAX_CHANGES_LIMIT);
+    let page = state
+        .db()
+        .run(move |conn| -> Result<ChangesResponse, Failure> {
+            // One read transaction: the grant check and the page see the same snapshot.
+            let tx = conn.transaction().map_err(StoreError::from)?;
+            if store::grant_for(&tx, id, auth.user_id)?.is_none() {
+                return Err(no_vault());
+            }
+            let page = store::changes(&tx, id, cursor, limit)?;
+            tx.commit().map_err(StoreError::from)?;
+            if cursor > page.head {
+                return Err(Failure(ApiError {
+                    head: Some(page.head),
+                    ..ApiError::new(
+                        ErrorCode::CursorAhead,
+                        "the server has fewer changes than this cursor; pull from 0",
+                    )
+                }));
+            }
+            Ok(page)
+        })
+        .await?;
+    Ok(Json(page))
+}
+
+fn check_batch(req: &PushRequest) -> Result<(), Failure> {
+    if req.records.len() > MAX_BATCH_RECORDS {
+        return Err(Failure::new(
+            ErrorCode::TooManyRecords,
+            format!("at most {MAX_BATCH_RECORDS} records per request"),
+        ));
+    }
+    for record in &req.records {
+        if record.id.is_empty() || record.id.len() > MAX_RECORD_ID {
+            return Err(Failure::bad_request(format!(
+                "record ids must be 1-{MAX_RECORD_ID} bytes"
+            )));
+        }
+        if record.rtype.is_empty() || record.rtype.len() > MAX_RECORD_TYPE {
+            return Err(Failure::bad_request(format!(
+                "record types must be 1-{MAX_RECORD_TYPE} bytes"
+            )));
+        }
+    }
+    Ok(())
+}
+
+/// `POST /vaults/{v}/records`: per record `ok(seq)` or `conflict(server copy)`.
+pub async fn push(
+    State(state): State<AppState>,
+    auth: Authed,
+    Path(raw): Path<String>,
+    ApiJson(req): ApiJson<PushRequest>,
+) -> Result<Json<PushResponse>, Failure> {
+    let id = vault_id(&raw)?;
+    check_batch(&req)?;
+    let now = state.now();
+    let (outcome, members) = state
+        .db()
+        .run(move |conn| -> Result<_, Failure> {
+            let tx = conn
+                .transaction_with_behavior(TransactionBehavior::Immediate)
+                .map_err(StoreError::from)?;
+            let grant = store::grant_for(&tx, id, auth.user_id)?.ok_or_else(no_vault)?;
+            if !grant.role.can_write() {
+                return Err(Failure::new(
+                    ErrorCode::Forbidden,
+                    "your role can't change this vault",
+                ));
+            }
+            let outcome = store::apply_push(&tx, id, &req.records, now)?;
+            let members = store::vault_members(&tx, id)?;
+            tx.commit().map_err(StoreError::from)?;
+            Ok((outcome, members))
+        })
+        .await?;
+    if let Some(seq) = outcome.last_seq {
+        state.vault_changed(id, seq, &members);
+    }
+    Ok(Json(PushResponse {
+        results: outcome.results,
+    }))
+}
diff --git a/crates/server/src/state.rs b/crates/server/src/state.rs
index d810b39..6031455 100644
--- a/crates/server/src/state.rs
+++ b/crates/server/src/state.rs
@@ -118,6 +118,16 @@ impl AppState {
         tracing::debug!(device = %device_id, ?reason, "device signed out");
     }
 
+    /// Pokes the members' streams: the vault has records up to `seq`.
+    pub fn vault_changed(&self, vault_id: uuid::Uuid, seq: u64, members: &[uuid::Uuid]) {
+        tracing::debug!(vault = %vault_id, seq, members = members.len(), "vault changed");
+    }
+
+    /// Tells the members' streams the vault is gone.
+    pub fn vault_gone(&self, vault_id: uuid::Uuid, members: &[uuid::Uuid]) {
+        tracing::debug!(vault = %vault_id, members = members.len(), "vault gone");
+    }
+
     /// `public_url` without a trailing slash.
     pub fn public_url(&self) -> &str {
         &self.inner.config.public_url
diff --git a/crates/server/tests/api_vaults.rs b/crates/server/tests/api_vaults.rs
new file mode 100644
index 0000000..10f91c3
--- /dev/null
+++ b/crates/server/tests/api_vaults.rs
@@ -0,0 +1,467 @@
+//! `/vaults` against an in-process server.
+
+mod common;
+
+use common::{client, expect_error, sign_in};
+use halo_server::testing::{TestServer, TestUser};
+use halo_server::StoreError;
+use halo_server_api::{
+    Blob, ChangesResponse, CreateVaultRequest, ErrorCode, PushRequest, PushResponse, PushResult,
+    RecordIn, Role, Scope, VaultList, VaultSummary, MAX_BODY_BYTES,
+};
+use reqwest::StatusCode;
+use uuid::Uuid;
+
+struct Client {
+    server_api: String,
+    access: String,
+}
+
+impl Client {
+    async fn new(server: &TestServer, user: &TestUser) -> Client {
+        Client {
+            server_api: server.api(""),
+            access: sign_in(server, user).await.access,
+        }
+    }
+
+    async fn create(&self, id: Uuid) -> reqwest::Response {
+        client()
+            .post(format!("{}/vaults", self.server_api))
+            .bearer_auth(&self.access)
+            .json(&CreateVaultRequest {
+                id,
+                wrapped_vk: Blob(vec![7; 80]),
+            })
+            .send()
+            .await
+            .unwrap()
+    }
+
+    async fn list(&self) -> VaultList {
+        client()
+            .get(format!("{}/vaults", self.server_api))
+            .bearer_auth(&self.access)
+            .send()
+            .await
+            .unwrap()
+            .json()
+            .await
+            .unwrap()
+    }
+
+    async fn push(&self, vault: Uuid, records: Vec<RecordIn>) -> reqwest::Response {
+        client()
+            .post(format!("{}/vaults/{vault}/records", self.server_api))
+            .bearer_auth(&self.access)
+            .json(&PushRequest { records })
+            .send()
+            .await
+            .unwrap()
+    }
+
+    async fn push_ok(&self, vault: Uuid, records: Vec<RecordIn>) -> Vec<PushResult> {
+        let resp = self.push(vault, records).await;
+        assert_eq!(resp.status(), StatusCode::OK);
+        resp.json::<PushResponse>().await.unwrap().results
+    }
+
+    async fn changes(&self, vault: Uuid, query: &str) -> reqwest::Response {
+        client()
+            .get(format!("{}/vaults/{vault}/changes{query}", self.server_api))
+            .bearer_auth(&self.access)
+            .send()
+            .await
+            .unwrap()
+    }
+
+    async fn changes_ok(&self, vault: Uuid, query: &str) -> ChangesResponse {
+        let resp = self.changes(vault, query).await;
+        assert_eq!(resp.status(), StatusCode::OK);
+        resp.json().await.unwrap()
+    }
+
+    async fn delete(&self, vault: &str) -> reqwest::Response {
+        client()
+            .delete(format!("{}/vaults/{vault}", self.server_api))
+            .bearer_auth(&self.access)
+            .send()
+            .await
+            .unwrap()
+    }
+}
+
+fn record(id: &str, base_seq: u64, body: u8) -> RecordIn {
+    RecordIn {
+        id: id.into(),
+        rtype: "host".into(),
+        schema: 1,
+        base_seq,
+        envelope: Blob(vec![body; 16]),
+        deleted: false,
+    }
+}
+
+async fn two_users(server: &TestServer) -> (Client, Client) {
+    let ada = server.add_user("ada", "password-1").await;
+    let bob = server.add_user("bob", "password-2").await;
+    (
+        Client::new(server, &ada).await,
+        Client::new(server, &bob).await,
+    )
+}
+
+#[tokio::test]
+async fn create_lists_my_vault_with_an_owner_grant() {
+    let server = TestServer::start().await;
+    let (ada, bob) = two_users(&server).await;
+    let id = Uuid::new_v4();
+    let resp = ada.create(id).await;
+    assert_eq!(resp.status(), StatusCode::CREATED);
+    let created: VaultSummary = resp.json().await.unwrap();
+    assert_eq!(created.id, id);
+    assert_eq!(created.grant.role, Role::Manager);
+    assert_eq!(created.grant.scope, Scope::All);
+    assert_eq!(created.grant.wrapped_vk, Blob(vec![7; 80]));
+    assert_eq!(ada.list().await.vaults, vec![created.clone()]);
+    assert!(bob.list().await.vaults.is_empty());
+    // Mine and live: "resume" with what the server has.
+    let err = expect_error(ada.create(id).await, 409, ErrorCode::VaultExists).await;
+    assert_eq!(err.vault.as_deref(), Some(&created));
+    // Someone else's: pick another id.
+    let err = expect_error(bob.create(id).await, 409, ErrorCode::VaultIdUnavailable).await;
+    assert!(err.vault.is_none());
+    let resp = client()
+        .post(server.api("/vaults"))
+        .bearer_auth(&ada.access)
+        .json(&CreateVaultRequest {
+            id: Uuid::new_v4(),
+            wrapped_vk: Blob::default(),
+        })
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 400, ErrorCode::BadRequest).await;
+    let resp = client().get(server.api("/vaults")).send().await.unwrap();
+    expect_error(resp, 401, ErrorCode::Unauthorized).await;
+}
+
+#[tokio::test]
+async fn push_assigns_seqs_and_reports_conflicts() {
+    let server = TestServer::start().await;
+    let (ada, _) = two_users(&server).await;
+    let vault = Uuid::new_v4();
+    ada.create(vault).await;
+    let results = ada
+        .push_ok(
+            vault,
+            vec![record("a", 0, 1), record("b", 0, 2), record("c", 0, 3)],
+        )
+        .await;
+    let seqs: Vec<u64> = results
+        .iter()
+        .map(|r| match r {
+            PushResult::Ok { seq, .. } => *seq,
+            other => panic!("{other:?}"),
+        })
+        .collect();
+    assert_eq!(seqs, [1, 2, 3]);
+    // b at seq 2 with a stale base 0: conflict carrying the server copy.
+    let results = ada
+        .push_ok(vault, vec![record("b", 0, 9), record("a", 1, 4)])
+        .await;
+    match &results[0] {
+        PushResult::Conflict { id, server } => {
+            assert_eq!(id, "b");
+            assert_eq!(server.seq, 2);
+            assert_eq!(server.envelope, Blob(vec![2; 16]));
+        }
+        other => panic!("{other:?}"),
+    }
+    assert_eq!(
+        results[1],
+        PushResult::Ok {
+            id: "a".into(),
+            seq: 4
+        }
+    );
+    let mut tombstone = record("c", 3, 0);
+    tombstone.deleted = true;
+    tombstone.envelope = Blob::default();
+    ada.push_ok(vault, vec![tombstone]).await;
+
+    let page = ada.changes_ok(vault, "").await;
+    let seen: Vec<(&str, u64, bool)> = page
+        .records
+        .iter()
+        .map(|r| (r.id.as_str(), r.seq, r.deleted))
+        .collect();
+    assert_eq!(seen, [("b", 2, false), ("a", 4, false), ("c", 5, true)]);
+    assert_eq!((page.next_cursor, page.more), (5, false));
+    let page = ada.changes_ok(vault, "?cursor=2&limit=1").await;
+    assert_eq!(page.records[0].id, "a");
+    assert_eq!((page.next_cursor, page.more), (4, true));
+    let page = ada.changes_ok(vault, "?cursor=5").await;
+    assert!(page.records.is_empty());
+    assert_eq!(page.next_cursor, 5);
+    let resp = ada.changes(vault, "?cursor=minus-one").await;
+    expect_error(resp, 400, ErrorCode::BadRequest).await;
+}
+
+#[tokio::test]
+async fn changes_page_at_most_500_and_batches_hold_200() {
+    let server = TestServer::start().await;
+    let (ada, _) = two_users(&server).await;
+    let vault = Uuid::new_v4();
+    ada.create(vault).await;
+    for batch in 0..3 {
+        let records = (0..200)
+            .map(|i| record(&format!("r{batch}-{i}"), 0, 1))
+            .collect();
+        ada.push_ok(vault, records).await;
+    }
+    let page = ada.changes_ok(vault, "?limit=100000").await;
+    assert_eq!(page.records.len(), 500);
+    assert_eq!((page.next_cursor, page.more), (500, true));
+    let page = ada.changes_ok(vault, "?cursor=500&limit=0").await;
+    assert_eq!(page.records.len(), 1);
+    let too_many = (0..201).map(|i| record(&format!("x{i}"), 0, 1)).collect();
+    expect_error(
+        ada.push(vault, too_many).await,
+        400,
+        ErrorCode::TooManyRecords,
+    )
+    .await;
+    let bad_id = vec![record("", 0, 1)];
+    expect_error(ada.push(vault, bad_id).await, 400, ErrorCode::BadRequest).await;
+}
+
+#[tokio::test]
+async fn bodies_over_16_mib_are_refused() {
+    let server = TestServer::start().await;
+    let (ada, _) = two_users(&server).await;
+    let vault = Uuid::new_v4();
+    ada.create(vault).await;
+    // One envelope whose base64 alone passes the limit.
+    let mut huge = record("big", 0, 1);
+    huge.envelope = Blob(vec![1; MAX_BODY_BYTES * 3 / 4 + 16]);
+    expect_error(
+        ada.push(vault, vec![huge]).await,
+        413,
+        ErrorCode::PayloadTooLarge,
+    )
+    .await;
+    // Just under the limit in total is accepted.
+    let mut big = record("big", 0, 1);
+    big.envelope = Blob(vec![1; MAX_BODY_BYTES * 3 / 4 - 4096]);
+    let results = ada.push_ok(vault, vec![big]).await;
+    assert!(matches!(results[0], PushResult::Ok { seq: 1, .. }));
+}
+
+#[tokio::test]
+async fn other_users_see_nothing_and_only_the_owner_deletes() {
+    let server = TestServer::start().await;
+    let (ada, bob) = two_users(&server).await;
+    let vault = Uuid::new_v4();
+    ada.create(vault).await;
+    ada.push_ok(vault, vec![record("a", 0, 1)]).await;
+    expect_error(bob.changes(vault, "").await, 404, ErrorCode::NotFound).await;
+    expect_error(
+        bob.push(vault, vec![record("a", 1, 2)]).await,
+        404,
+        ErrorCode::NotFound,
+    )
+    .await;
+    expect_error(
+        bob.delete(&vault.to_string()).await,
+        404,
+        ErrorCode::NotFound,
+    )
+    .await;
+    expect_error(ada.delete("not-a-uuid").await, 404, ErrorCode::NotFound).await;
+
+    // Give bob a viewer grant (slice 3 does this through the API).
+    let bob_id = server
+        .state
+        .db()
+        .run_blocking(|conn| halo_server::store::find_user_by_name(conn, "bob"))
+        .unwrap()
+        .unwrap()
+        .id;
+    server
+        .state
+        .db()
+        .run_blocking(move |conn| -> Result<usize, StoreError> {
+            Ok(conn.execute(
+                "INSERT INTO grants (vault_id, user_id, role, scope, wrapped_vk, created_at)
+                 VALUES (?1, ?2, 'viewer', '\"all\"', x'01', 0)",
+                [vault, bob_id],
+            )?)
+        })
+        .unwrap();
+    assert_eq!(bob.changes_ok(vault, "").await.records.len(), 1);
+    expect_error(
+        bob.push(vault, vec![record("a", 1, 2)]).await,
+        403,
+        ErrorCode::Forbidden,
+    )
+    .await;
+    expect_error(
+        bob.delete(&vault.to_string()).await,
+        403,
+        ErrorCode::Forbidden,
+    )
+    .await;
+    assert_eq!(bob.list().await.vaults[0].grant.role, Role::Viewer);
+}
+
+#[tokio::test]
+async fn deleting_a_vault_erases_it_and_only_its_owner_can_recreate_it() {
+    let server = TestServer::start().await;
+    let (ada, bob) = two_users(&server).await;
+    let vault = Uuid::new_v4();
+    ada.create(vault).await;
+    ada.push_ok(vault, vec![record("a", 0, 1), record("b", 0, 1)])
+        .await;
+    let resp = ada.delete(&vault.to_string()).await;
+    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
+    assert!(ada.list().await.vaults.is_empty());
+    expect_error(ada.changes(vault, "").await, 404, ErrorCode::NotFound).await;
+    expect_error(
+        ada.delete(&vault.to_string()).await,
+        404,
+        ErrorCode::NotFound,
+    )
+    .await;
+    let left: i64 = server
+        .state
+        .db()
+        .run_blocking(move |conn| -> Result<i64, StoreError> {
+            Ok(conn.query_row(
+                "SELECT COUNT(*) FROM records WHERE vault_id = ?1",
+                [vault],
+                |row| row.get(0),
+            )?)
+        })
+        .unwrap();
+    assert_eq!(left, 0);
+
+    // Someone else can't take the id over.
+    expect_error(bob.create(vault).await, 409, ErrorCode::VaultIdUnavailable).await;
+    // Moving the same vault here again re-creates it; seq carries on.
+    let resp = ada.create(vault).await;
+    assert_eq!(resp.status(), StatusCode::CREATED);
+    let again: VaultSummary = resp.json().await.unwrap();
+    assert_eq!((again.id, again.grant.role), (vault, Role::Manager));
+    assert_eq!(ada.list().await.vaults, vec![again]);
+    let page = ada.changes_ok(vault, "").await;
+    assert!(page.records.is_empty());
+    assert_eq!(page.head, 2);
+    let results = ada.push_ok(vault, vec![record("a", 0, 2)]).await;
+    assert_eq!(
+        results[0],
+        PushResult::Ok {
+            id: "a".into(),
+            seq: 3
+        }
+    );
+}
+
+#[tokio::test]
+async fn a_cursor_past_the_head_is_refused_with_the_head() {
+    let server = TestServer::start().await;
+    let (ada, _) = two_users(&server).await;
+    let vault = Uuid::new_v4();
+    ada.create(vault).await;
+    assert_eq!(ada.changes_ok(vault, "").await.head, 0);
+    ada.push_ok(vault, vec![record("a", 0, 1), record("b", 0, 1)])
+        .await;
+    let page = ada.changes_ok(vault, "?cursor=2").await;
+    assert_eq!((page.head, page.next_cursor), (2, 2));
+    // The client's cursor came from before the server went back to a backup.
+    let err = expect_error(
+        ada.changes(vault, "?cursor=7").await,
+        409,
+        ErrorCode::CursorAhead,
+    )
+    .await;
+    assert_eq!(err.head, Some(2));
+    let page = ada.changes_ok(vault, "?cursor=0").await;
+    assert_eq!(page.records.len(), 2);
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
+async fn parallel_pushes_get_unique_contiguous_seqs() {
+    let server = TestServer::start().await;
+    let (ada, _) = two_users(&server).await;
+    let ada = std::sync::Arc::new(ada);
+    let vault = Uuid::new_v4();
+    ada.create(vault).await;
+    let mut tasks = Vec::new();
+    for writer in 0..16 {
+        let ada = ada.clone();
+        tasks.push(tokio::spawn(async move {
+            let records = (0..5)
+                .map(|i| record(&format!("w{writer}-{i}"), 0, 1))
+                .collect();
+            ada.push_ok(vault, records).await
+        }));
+    }
+    let mut seqs = Vec::new();
+    for task in tasks {
+        let results = task.await.unwrap();
+        let batch: Vec<u64> = results
+            .iter()
+            .map(|r| match r {
+                PushResult::Ok { seq, .. } => *seq,
+                other => panic!("{other:?}"),
+            })
+            .collect();
+        // One batch is one transaction: its seqs are consecutive.
+        assert!(batch.windows(2).all(|w| w[1] == w[0] + 1), "{batch:?}");
+        seqs.extend(batch);
+    }
+    seqs.sort_unstable();
+    assert_eq!(seqs, (1..=80).collect::<Vec<u64>>());
+    let page = ada.changes_ok(vault, "").await;
+    assert_eq!((page.records.len(), page.head), (80, 80));
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
+async fn a_delete_racing_pushes_leaves_nothing_behind() {
+    let server = TestServer::start().await;
+    let (ada, _) = two_users(&server).await;
+    let ada = std::sync::Arc::new(ada);
+    let vault = Uuid::new_v4();
+    ada.create(vault).await;
+    let mut pushes = Vec::new();
+    for writer in 0..8 {
+        let ada = ada.clone();
+        pushes.push(tokio::spawn(async move {
+            let resp = ada
+                .push(vault, vec![record(&format!("w{writer}"), 0, 1)])
+                .await;
+            resp.status().as_u16()
+        }));
+    }
+    let deleted = ada.delete(&vault.to_string()).await.status();
+    assert_eq!(deleted, StatusCode::NO_CONTENT);
+    for push in pushes {
+        // Each push either landed before the delete or found no vault.
+        let status = push.await.unwrap();
+        assert!(status == 200 || status == 404, "{status}");
+    }
+    let left: i64 = server
+        .state
+        .db()
+        .run_blocking(move |conn| -> Result<i64, StoreError> {
+            Ok(conn.query_row(
+                "SELECT COUNT(*) FROM records WHERE vault_id = ?1",
+                [vault],
+                |row| row.get(0),
+            )?)
+        })
+        .unwrap();
+    assert_eq!(left, 0);
+    expect_error(ada.changes(vault, "").await, 404, ErrorCode::NotFound).await;
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A crates/server/src/api/mod.rs crates/server/src/api/vaults.rs crates/server/src/state.rs crates/server/tests/api_vaults.rs
git commit -m "$(cat <<'MSG'
feat(server): add the vault API

GET/POST /vaults (owner self-grant, 409 on a used id), DELETE
/vaults/{v} (owner only; tombstones and erases records), paged
/changes (limit clamped to 500, tombstones included) and batched
/records pushes (at most 200, base_seq conflicts return the server
copy, a record the server lacks is accepted).

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 6: feat(server): add the /stream WebSocket hub

**Files:**
- Modify: `Cargo.lock`
- Modify: `Cargo.toml`
- Modify: `crates/server/Cargo.toml`
- Modify: `crates/server/src/api/mod.rs`
- Create: `crates/server/src/api/stream.rs`
- Create: `crates/server/src/hub.rs`
- Modify: `crates/server/src/lib.rs`
- Modify: `crates/server/src/state.rs`
- Modify: `crates/server/src/testing.rs`
- Create: `crates/server/tests/api_stream.rs`

**Interfaces:**
- Consumes: authenticate_access (task 4), vault_changed/vault_gone/device_signed_out call sites (tasks 4-5). New dev deps tokio-tungstenite 0.29 (connect) and futures-util 0.3 (both already in Cargo.lock). Produces hub::{Hub::new() -> Arc<Hub>, Hub::subscribe(&Arc<Self>, user_id, device_id) -> Subscription{pub rx: mpsc::Receiver<HubMessage>} (unsubscribes on drop), notify_users(&[Uuid], &StreamEvent), sign_out_device(device, SignOutReason), sign_out_user(user, SignOutReason), connection_count(), HubMessage{Event(StreamEvent), SignOut(SignOutReason)}}; AppState::{hub(), ping_interval(), user_signed_out(user, reason)} and real device_signed_out/vault_changed/vault_gone; ServerParts gains ping_interval: Duration; api::stream::{stream handler, AUTH_TIMEOUT 10 s, PING_INTERVAL 30 s}; route GET /api/v1/stream; TestServer::start_with(config_toml, ping_interval). After review: Subscription's fields are private; read it with async Subscription::next() -> Option<HubMessage>, which delivers a sign-out (kept in its own oneshot slot) ahead of queued events even when the 256-message queue is full; Hub::begin_unauthenticated() -> Option<Unauthenticated> and MAX_UNAUTHENTICATED = 256 (more waiting sockets get 503 unavailable); api::stream::MAX_MESSAGE_BYTES = 4096 (message and frame cap); at each ping the stream re-checks its access token and on failure (expired, revoked, disabled) sends signed_out: invalid_token and closes.

**Tests:** 3 hub unit tests (events reach only the named users' subscribers, dropping a subscription unsubscribes; device and user sign-outs deliver SignOut and close the channel; a reader more than 256 messages behind is dropped) and 4 WebSocket tests: an invalid token or non-JSON first message gets {"signed_out":"invalid_token"} and a close; after {"access"} the client gets {"ready":true}, every stream of the vault's member gets {"changed":v,"seq":n} for each push and {"vault_gone":v} on delete while another user hears only their own vault; signing out the device and reusing a rotated refresh token each send {"signed_out":"revoked"} and close, leaving no connections; with a 100 ms interval the server sends a Ping. After review: 5 hub unit tests and 9 WebSocket tests (1173 total). New: a_full_queue_still_gets_the_sign_out_first, unauthenticated_sockets_are_capped (unit); a_slow_reader_gets_the_queue_then_is_closed (300 pokes while the socket task can't run: exactly 256 arrive, then the close); a_sign_out_overtakes_a_full_queue (256 queued, then signed_out: revoked arrives first); the_stream_ends_when_its_access_token_expires (signed_out: invalid_token); a_silent_client_is_dropped_after_three_pings; oversized_messages_close_the_socket (8 KiB message after auth closes at once; fails with a 1 MiB cap). The reuse case now advances the clock past the 60 s grace.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 4393477..ce17922 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1789,6 +1789,7 @@ name = "halo-server"
 version = "0.1.0"
 dependencies = [
  "axum",
+ "futures-util",
  "halo-server",
  "halo-server-api",
  "halo-server-auth",
@@ -1800,6 +1801,7 @@ dependencies = [
  "tempfile",
  "thiserror 2.0.21",
  "tokio",
+ "tokio-tungstenite",
  "toml",
  "tracing",
  "uuid",
diff --git a/Cargo.toml b/Cargo.toml
index 8e0fd6b..01745f9 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -88,6 +88,8 @@ ipnet = "2"
 axum = { version = "0.8", default-features = false, features = ["http1", "json", "query", "tokio", "ws"] }
 tracing = "0.1"
 reqwest = { version = "0.12", default-features = false, features = ["json"] }
+tokio-tungstenite = { version = "0.29", default-features = false, features = ["connect"] }
+futures-util = { version = "0.3", default-features = false, features = ["sink", "std"] }
 
 # Start with focused safety checks; expand documentation lints as APIs are documented.
 # Keep warnings-as-errors in CI, so compiler updates do not break downstream users.
diff --git a/crates/server/Cargo.toml b/crates/server/Cargo.toml
index 8e45666..a241569 100644
--- a/crates/server/Cargo.toml
+++ b/crates/server/Cargo.toml
@@ -37,6 +37,8 @@ test-support = ["halo-server-auth/test-support", "dep:tempfile"]
 halo-server = { path = ".", features = ["test-support"] }
 tempfile.workspace = true
 reqwest.workspace = true
+tokio-tungstenite.workspace = true
+futures-util.workspace = true
 
 [lints]
 workspace = true
diff --git a/crates/server/src/api/mod.rs b/crates/server/src/api/mod.rs
index c41744f..b564dac 100644
--- a/crates/server/src/api/mod.rs
+++ b/crates/server/src/api/mod.rs
@@ -4,6 +4,7 @@
 mod auth;
 mod error;
 pub mod extract;
+pub mod stream;
 mod vaults;
 
 use axum::extract::{DefaultBodyLimit, State};
@@ -27,6 +28,7 @@ fn api_routes() -> Router<AppState> {
         .route("/me/password", post(auth::change_password))
         .route("/me/keypair", get(auth::get_keypair).put(auth::put_keypair))
         .route("/me/keypair/passphrase", post(auth::update_passphrase))
+        .route("/stream", get(stream::stream))
         .route("/vaults", get(vaults::list).post(vaults::create))
         .route("/vaults/{vault}", delete(vaults::delete))
         .route("/vaults/{vault}/changes", get(vaults::changes))
diff --git a/crates/server/src/api/stream.rs b/crates/server/src/api/stream.rs
new file mode 100644
index 0000000..3945ab5
--- /dev/null
+++ b/crates/server/src/api/stream.rs
@@ -0,0 +1,125 @@
+//! `GET /stream`: one WebSocket per device for all of a user's vaults.
+//!
+//! The client sends `{ "access": token }` first (within
+//! [`AUTH_TIMEOUT`]); the server answers `{ "ready": true }` and then
+//! forwards hub events. It pings every `ping_interval`, drops a client that
+//! has sent nothing (not even a pong) for three intervals, and at each ping
+//! checks the access token again: once it has expired (or the device or
+//! account stopped), the stream gets `signed_out: invalid_token` and closes;
+//! the client refreshes and reconnects.
+//!
+//! Clients never need to send more than the auth message and control
+//! frames, so messages are capped at [`MAX_MESSAGE_BYTES`], and at most
+//! [`crate::hub::MAX_UNAUTHENTICATED`] sockets may be waiting to authenticate.
+
+use std::time::Duration;
+
+use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
+use axum::extract::State;
+use axum::response::{IntoResponse, Response};
+use halo_server_api::{ErrorCode, SignOutReason, StreamAuth, StreamEvent};
+use tokio::time::{interval, timeout, Instant, MissedTickBehavior};
+
+use super::extract::authenticate_access;
+use super::Failure;
+use crate::hub::{HubMessage, Unauthenticated};
+use crate::AppState;
+
+pub const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
+/// Production ping interval (spec §3.4).
+pub const PING_INTERVAL: Duration = Duration::from_secs(30);
+/// Largest message (and frame) a client may send.
+pub const MAX_MESSAGE_BYTES: usize = 4096;
+
+pub async fn stream(State(state): State<AppState>, ws: WebSocketUpgrade) -> Response {
+    let Some(waiting) = state.hub().begin_unauthenticated() else {
+        return Failure::new(ErrorCode::Unavailable, "too many connections; try again")
+            .into_response();
+    };
+    ws.max_message_size(MAX_MESSAGE_BYTES)
+        .max_frame_size(MAX_MESSAGE_BYTES)
+        .on_upgrade(move |socket| run(state, socket, waiting))
+}
+
+async fn send_event(socket: &mut WebSocket, event: &StreamEvent) -> bool {
+    let Ok(text) = serde_json::to_string(event) else {
+        return false;
+    };
+    socket.send(Message::Text(text.into())).await.is_ok()
+}
+
+async fn sign_out(mut socket: WebSocket, reason: SignOutReason) {
+    let _ = send_event(&mut socket, &StreamEvent::SignedOut { signed_out: reason }).await;
+    let _ = socket.send(Message::Close(None)).await;
+}
+
+/// Reads the first text message as `StreamAuth`.
+async fn read_auth(socket: &mut WebSocket) -> Option<String> {
+    loop {
+        match timeout(AUTH_TIMEOUT, socket.recv()).await {
+            Ok(Some(Ok(Message::Text(text)))) => {
+                return serde_json::from_str::<StreamAuth>(text.as_str())
+                    .ok()
+                    .map(|a| a.access);
+            }
+            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => continue,
+            _ => return None,
+        }
+    }
+}
+
+async fn run(state: AppState, mut socket: WebSocket, waiting: Unauthenticated) {
+    let Some(token) = read_auth(&mut socket).await else {
+        return sign_out(socket, SignOutReason::InvalidToken).await;
+    };
+    let Ok(Some(auth)) = authenticate_access(&state, &token).await else {
+        return sign_out(socket, SignOutReason::InvalidToken).await;
+    };
+    drop(waiting);
+    let mut sub = state.hub().subscribe(auth.user_id, auth.device_id);
+    // A revoke between the check and the subscription would be missed: check again.
+    if !matches!(authenticate_access(&state, &token).await, Ok(Some(_))) {
+        return sign_out(socket, SignOutReason::Revoked).await;
+    }
+    if !send_event(&mut socket, &StreamEvent::Ready { ready: true }).await {
+        return;
+    }
+    let every = state.ping_interval();
+    let mut ping = interval(every);
+    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
+    ping.tick().await;
+    let mut last_heard = Instant::now();
+    loop {
+        tokio::select! {
+            message = sub.next() => match message {
+                Some(HubMessage::Event(event)) => {
+                    if !send_event(&mut socket, &event).await {
+                        return;
+                    }
+                }
+                Some(HubMessage::SignOut(reason)) => return sign_out(socket, reason).await,
+                // Dropped by the hub as a slow reader: close; the client reconnects.
+                None => {
+                    let _ = socket.send(Message::Close(None)).await;
+                    return;
+                }
+            },
+            _ = ping.tick() => {
+                if last_heard.elapsed() > every * 3 {
+                    let _ = socket.send(Message::Close(None)).await;
+                    return;
+                }
+                if let Ok(None) = authenticate_access(&state, &token).await {
+                    return sign_out(socket, SignOutReason::InvalidToken).await;
+                }
+                if socket.send(Message::Ping(Default::default())).await.is_err() {
+                    return;
+                }
+            }
+            incoming = socket.recv() => match incoming {
+                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
+                Some(Ok(_)) => last_heard = Instant::now(),
+            },
+        }
+    }
+}
diff --git a/crates/server/src/hub.rs b/crates/server/src/hub.rs
new file mode 100644
index 0000000..73e796c
--- /dev/null
+++ b/crates/server/src/hub.rs
@@ -0,0 +1,307 @@
+//! The WebSocket hub: which devices have `/stream` open, and fan-out of
+//! `changed` / `vault_gone` pokes and `signed_out` closes.
+//!
+//! Pokes go through a bounded queue per socket; `signed_out` has its own
+//! slot, so it arrives (ahead of any queued pokes) even when the queue is full.
+
+use std::collections::HashMap;
+use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
+use std::sync::{Arc, Mutex, MutexGuard};
+
+use halo_server_api::{SignOutReason, StreamEvent};
+use tokio::sync::{mpsc, oneshot};
+use uuid::Uuid;
+
+/// Messages queued per socket before a slow reader is dropped (it reconnects
+/// and pulls).
+const QUEUE: usize = 256;
+
+/// Sockets allowed to wait for their first (auth) message at once.
+pub const MAX_UNAUTHENTICATED: usize = 256;
+
+/// What the hub sends a socket task.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub enum HubMessage {
+    /// Forward this event.
+    Event(StreamEvent),
+    /// Send `{ "signed_out": reason }` and close.
+    SignOut(SignOutReason),
+}
+
+struct Subscriber {
+    id: u64,
+    device_id: Uuid,
+    tx: mpsc::Sender<HubMessage>,
+    sign_out: oneshot::Sender<SignOutReason>,
+}
+
+impl Subscriber {
+    fn sign_out(self, reason: SignOutReason) {
+        let _ = self.sign_out.send(reason);
+    }
+}
+
+#[derive(Default)]
+pub struct Hub {
+    by_user: Mutex<HashMap<Uuid, Vec<Subscriber>>>,
+    next_id: AtomicU64,
+    unauthenticated: Arc<AtomicUsize>,
+}
+
+/// One open stream. Dropping it unsubscribes.
+pub struct Subscription {
+    hub: Arc<Hub>,
+    user_id: Uuid,
+    id: u64,
+    rx: mpsc::Receiver<HubMessage>,
+    /// `None` once it resolved.
+    sign_out: Option<oneshot::Receiver<SignOutReason>>,
+    signed_out: bool,
+}
+
+impl Subscription {
+    /// The next message: a sign-out first if there is one, else the next
+    /// queued event. `None` once the hub dropped this stream (a slow reader)
+    /// and its queue is drained, or after the sign-out was delivered.
+    pub async fn next(&mut self) -> Option<HubMessage> {
+        enum Woke {
+            SignOut(Result<SignOutReason, oneshot::error::RecvError>),
+            Queue(Option<HubMessage>),
+        }
+        if self.signed_out {
+            return None;
+        }
+        let Some(sign_out) = self.sign_out.as_mut() else {
+            return self.rx.recv().await;
+        };
+        let woke = tokio::select! {
+            biased;
+            reason = sign_out => Woke::SignOut(reason),
+            message = self.rx.recv() => Woke::Queue(message),
+        };
+        match woke {
+            Woke::SignOut(reason) => {
+                self.sign_out = None;
+                match reason {
+                    Ok(reason) => {
+                        self.signed_out = true;
+                        Some(HubMessage::SignOut(reason))
+                    }
+                    // Dropped without a sign-out: what's queued, then the end.
+                    Err(_) => self.rx.recv().await,
+                }
+            }
+            Woke::Queue(Some(message)) => Some(message),
+            // The queue's sender went with the subscriber; a sign-out sent
+            // at the same moment still counts.
+            Woke::Queue(None) => {
+                let reason = self.sign_out.take()?.try_recv().ok()?;
+                self.signed_out = true;
+                Some(HubMessage::SignOut(reason))
+            }
+        }
+    }
+}
+
+/// A socket still waiting for its auth message; dropping it frees the place.
+pub struct Unauthenticated(Arc<AtomicUsize>);
+
+impl Drop for Unauthenticated {
+    fn drop(&mut self) {
+        self.0.fetch_sub(1, Ordering::SeqCst);
+    }
+}
+
+impl Drop for Subscription {
+    fn drop(&mut self) {
+        let mut map = self.hub.lock();
+        if let Some(list) = map.get_mut(&self.user_id) {
+            list.retain(|s| s.id != self.id);
+            if list.is_empty() {
+                map.remove(&self.user_id);
+            }
+        }
+    }
+}
+
+impl Hub {
+    pub fn new() -> Arc<Hub> {
+        Arc::new(Hub::default())
+    }
+
+    fn lock(&self) -> MutexGuard<'_, HashMap<Uuid, Vec<Subscriber>>> {
+        match self.by_user.lock() {
+            Ok(guard) => guard,
+            Err(poisoned) => poisoned.into_inner(),
+        }
+    }
+
+    pub fn subscribe(self: &Arc<Self>, user_id: Uuid, device_id: Uuid) -> Subscription {
+        let (tx, rx) = mpsc::channel(QUEUE);
+        let (sign_out_tx, sign_out) = oneshot::channel();
+        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
+        self.lock().entry(user_id).or_default().push(Subscriber {
+            id,
+            device_id,
+            tx,
+            sign_out: sign_out_tx,
+        });
+        Subscription {
+            hub: self.clone(),
+            user_id,
+            id,
+            rx,
+            sign_out: Some(sign_out),
+            signed_out: false,
+        }
+    }
+
+    /// A place for a socket that hasn't authenticated yet, or `None` when
+    /// [`MAX_UNAUTHENTICATED`] are already waiting.
+    pub fn begin_unauthenticated(&self) -> Option<Unauthenticated> {
+        let counter = &self.unauthenticated;
+        if counter.fetch_add(1, Ordering::SeqCst) >= MAX_UNAUTHENTICATED {
+            counter.fetch_sub(1, Ordering::SeqCst);
+            return None;
+        }
+        Some(Unauthenticated(counter.clone()))
+    }
+
+    /// Open streams, for tests and the admin UI.
+    pub fn connection_count(&self) -> usize {
+        self.lock().values().map(Vec::len).sum()
+    }
+
+    /// Delivers to every stream of these users. A full or closed queue drops
+    /// that subscriber.
+    pub fn notify_users(&self, users: &[Uuid], event: &StreamEvent) {
+        let mut map = self.lock();
+        for user in users {
+            if let Some(list) = map.get_mut(user) {
+                list.retain(|s| s.tx.try_send(HubMessage::Event(event.clone())).is_ok());
+            }
+        }
+    }
+
+    /// Signs out one device's streams.
+    pub fn sign_out_device(&self, device_id: Uuid, reason: SignOutReason) {
+        let mut map = self.lock();
+        for list in map.values_mut() {
+            let (gone, kept) = std::mem::take(list)
+                .into_iter()
+                .partition(|s| s.device_id == device_id);
+            *list = kept;
+            for s in gone {
+                s.sign_out(reason);
+            }
+        }
+        map.retain(|_, list| !list.is_empty());
+    }
+
+    /// Signs out every stream of a user.
+    pub fn sign_out_user(&self, user_id: Uuid, reason: SignOutReason) {
+        if let Some(list) = self.lock().remove(&user_id) {
+            for s in list {
+                s.sign_out(reason);
+            }
+        }
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[tokio::test]
+    async fn events_reach_only_the_named_users() {
+        let hub = Hub::new();
+        let (ada, bob) = (Uuid::new_v4(), Uuid::new_v4());
+        let mut a1 = hub.subscribe(ada, Uuid::new_v4());
+        let mut a2 = hub.subscribe(ada, Uuid::new_v4());
+        let mut b = hub.subscribe(bob, Uuid::new_v4());
+        assert_eq!(hub.connection_count(), 3);
+        let event = StreamEvent::Changed {
+            changed: Uuid::new_v4(),
+            seq: 3,
+        };
+        hub.notify_users(&[ada], &event);
+        assert_eq!(a1.next().await, Some(HubMessage::Event(event.clone())));
+        assert_eq!(a2.next().await, Some(HubMessage::Event(event)));
+        assert!(b.rx.try_recv().is_err());
+        drop(a2);
+        assert_eq!(hub.connection_count(), 2);
+    }
+
+    #[tokio::test]
+    async fn sign_outs_close_the_right_streams() {
+        let hub = Hub::new();
+        let ada = Uuid::new_v4();
+        let mac = Uuid::new_v4();
+        let mut on_mac = hub.subscribe(ada, mac);
+        let mut on_phone = hub.subscribe(ada, Uuid::new_v4());
+        hub.sign_out_device(mac, SignOutReason::Revoked);
+        assert_eq!(
+            on_mac.next().await,
+            Some(HubMessage::SignOut(SignOutReason::Revoked))
+        );
+        assert_eq!(on_mac.next().await, None, "signed out");
+        assert!(on_phone.rx.try_recv().is_err());
+        hub.sign_out_user(ada, SignOutReason::Disabled);
+        assert_eq!(
+            on_phone.next().await,
+            Some(HubMessage::SignOut(SignOutReason::Disabled))
+        );
+        assert_eq!(hub.connection_count(), 0);
+    }
+
+    #[tokio::test]
+    async fn slow_readers_are_dropped() {
+        let hub = Hub::new();
+        let ada = Uuid::new_v4();
+        let mut sub = hub.subscribe(ada, Uuid::new_v4());
+        let event = StreamEvent::VaultGone {
+            vault_gone: Uuid::new_v4(),
+        };
+        for _ in 0..=QUEUE {
+            hub.notify_users(&[ada], &event);
+        }
+        assert_eq!(hub.connection_count(), 0);
+        let mut received = 0;
+        while sub.next().await.is_some() {
+            received += 1;
+        }
+        assert_eq!(received, QUEUE);
+    }
+
+    #[tokio::test]
+    async fn a_full_queue_still_gets_the_sign_out_first() {
+        let hub = Hub::new();
+        let ada = Uuid::new_v4();
+        let device = Uuid::new_v4();
+        let mut sub = hub.subscribe(ada, device);
+        let event = StreamEvent::VaultGone {
+            vault_gone: Uuid::new_v4(),
+        };
+        for _ in 0..QUEUE {
+            hub.notify_users(&[ada], &event);
+        }
+        assert_eq!(hub.connection_count(), 1, "full, not over");
+        hub.sign_out_device(device, SignOutReason::Revoked);
+        assert_eq!(
+            sub.next().await,
+            Some(HubMessage::SignOut(SignOutReason::Revoked))
+        );
+        assert_eq!(sub.next().await, None);
+    }
+
+    #[test]
+    fn unauthenticated_sockets_are_capped() {
+        let hub = Hub::new();
+        let held: Vec<_> = (0..MAX_UNAUTHENTICATED)
+            .map(|_| hub.begin_unauthenticated().unwrap())
+            .collect();
+        assert!(hub.begin_unauthenticated().is_none());
+        drop(held);
+        assert!(hub.begin_unauthenticated().is_some());
+    }
+}
diff --git a/crates/server/src/lib.rs b/crates/server/src/lib.rs
index 08e9439..184647e 100644
--- a/crates/server/src/lib.rs
+++ b/crates/server/src/lib.rs
@@ -10,6 +10,7 @@ pub mod clock;
 pub mod config;
 pub mod db;
 mod error;
+pub mod hub;
 pub mod serve;
 pub mod signin;
 pub mod state;
diff --git a/crates/server/src/state.rs b/crates/server/src/state.rs
index 6031455..772e885 100644
--- a/crates/server/src/state.rs
+++ b/crates/server/src/state.rs
@@ -1,11 +1,16 @@
 //! Shared server state handed to every handler and service.
 
 use std::sync::Arc;
+use std::time::Duration;
 
+use halo_server_api::{SignOutReason, StreamEvent};
 use halo_server_auth::{AuthError, Local, PasswordHasher, PasswordParams};
 use tokio::sync::Semaphore;
 
 use crate::signin::SignInGate;
+use uuid::Uuid;
+
+use crate::hub::Hub;
 use crate::{Clock, Config, DataDir, Db};
 
 /// What [`AppState::new`] is built from.
@@ -16,6 +21,8 @@ pub struct ServerParts {
     pub clock: Arc<dyn Clock>,
     /// `PasswordParams::DEFAULT` in production.
     pub password_params: PasswordParams,
+    /// `/stream` ping interval; `api::stream::PING_INTERVAL` in production.
+    pub ping_interval: Duration,
 }
 
 /// Cheap to clone; one per server.
@@ -33,6 +40,8 @@ struct Inner {
     /// One permit per CPU: argon2 (19 MiB each) never runs more widely.
     hashing: Arc<Semaphore>,
     sign_in_gate: Arc<SignInGate>,
+    hub: Arc<Hub>,
+    ping_interval: Duration,
 }
 
 impl AppState {
@@ -49,6 +58,8 @@ impl AppState {
                     std::thread::available_parallelism().map_or(2, |n| n.get()),
                 )),
                 sign_in_gate: SignInGate::new(),
+                hub: Hub::new(),
+                ping_interval: parts.ping_interval,
             }),
         })
     }
@@ -112,20 +123,44 @@ impl AppState {
         &self.inner.sign_in_gate
     }
 
-    /// Tells the device's open stream it was signed out (the WebSocket hub
-    /// arrives with `/stream`).
-    pub fn device_signed_out(&self, device_id: uuid::Uuid, reason: halo_server_api::SignOutReason) {
-        tracing::debug!(device = %device_id, ?reason, "device signed out");
+    /// The WebSocket hub.
+    pub fn hub(&self) -> &Arc<Hub> {
+        &self.inner.hub
+    }
+
+    pub fn ping_interval(&self) -> Duration {
+        self.inner.ping_interval
+    }
+
+    /// Sends `signed_out` to the device's open stream and closes it.
+    pub fn device_signed_out(&self, device_id: Uuid, reason: SignOutReason) {
+        self.inner.hub.sign_out_device(device_id, reason);
+    }
+
+    /// Sends `signed_out` to every open stream of the user and closes them.
+    pub fn user_signed_out(&self, user_id: Uuid, reason: SignOutReason) {
+        self.inner.hub.sign_out_user(user_id, reason);
     }
 
     /// Pokes the members' streams: the vault has records up to `seq`.
-    pub fn vault_changed(&self, vault_id: uuid::Uuid, seq: u64, members: &[uuid::Uuid]) {
-        tracing::debug!(vault = %vault_id, seq, members = members.len(), "vault changed");
+    pub fn vault_changed(&self, vault_id: Uuid, seq: u64, members: &[Uuid]) {
+        self.inner.hub.notify_users(
+            members,
+            &StreamEvent::Changed {
+                changed: vault_id,
+                seq,
+            },
+        );
     }
 
     /// Tells the members' streams the vault is gone.
-    pub fn vault_gone(&self, vault_id: uuid::Uuid, members: &[uuid::Uuid]) {
-        tracing::debug!(vault = %vault_id, members = members.len(), "vault gone");
+    pub fn vault_gone(&self, vault_id: Uuid, members: &[Uuid]) {
+        self.inner.hub.notify_users(
+            members,
+            &StreamEvent::VaultGone {
+                vault_gone: vault_id,
+            },
+        );
     }
 
     /// `public_url` without a trailing slash.
diff --git a/crates/server/src/testing.rs b/crates/server/src/testing.rs
index f8d8a8a..b9a6f18 100644
--- a/crates/server/src/testing.rs
+++ b/crates/server/src/testing.rs
@@ -11,12 +11,14 @@
 
 use std::net::SocketAddr;
 use std::sync::Arc;
+use std::time::Duration;
 
 use halo_server_auth::{totp_at, PasswordParams, TotpSecret, TOTP_STEP_SECS};
 use tokio::sync::oneshot;
 use tokio::task::JoinHandle;
 use uuid::Uuid;
 
+use crate::api::stream::PING_INTERVAL;
 use crate::state::ServerParts;
 use crate::{api, serve, store, AppState, Config, DataDir, Db, ManualClock, StoreError};
 
@@ -49,6 +51,11 @@ impl TestServer {
 
     /// Starts with `config.toml` text. Panics on setup failure (tests only).
     pub async fn start_with_config(config_toml: &str) -> TestServer {
+        TestServer::start_with(config_toml, PING_INTERVAL).await
+    }
+
+    /// Starts with `config.toml` text and a `/stream` ping interval.
+    pub async fn start_with(config_toml: &str, ping_interval: Duration) -> TestServer {
         let dir = tempfile::tempdir().expect("temp dir");
         let data_dir = DataDir(dir.path().to_path_buf());
         let config = Config::parse(config_toml).expect("test config");
@@ -60,6 +67,7 @@ impl TestServer {
             data_dir,
             clock: clock.clone(),
             password_params: PasswordParams::INSECURE_FOR_TESTS,
+            ping_interval,
         })
         .expect("state");
         let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
diff --git a/crates/server/tests/api_stream.rs b/crates/server/tests/api_stream.rs
new file mode 100644
index 0000000..34eb80d
--- /dev/null
+++ b/crates/server/tests/api_stream.rs
@@ -0,0 +1,325 @@
+//! `/stream` (WebSocket) against an in-process server.
+
+mod common;
+
+use std::time::Duration;
+
+use common::{client, sign_in};
+use futures_util::{SinkExt, StreamExt};
+use halo_server::testing::TestServer;
+use halo_server_api::{
+    Blob, CreateVaultRequest, PushRequest, RecordIn, SignInResponse, SignOutReason, StreamEvent,
+};
+use serde_json::json;
+use tokio::net::TcpStream;
+use tokio_tungstenite::tungstenite::Message;
+use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
+use uuid::Uuid;
+
+type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
+
+const WAIT: Duration = Duration::from_secs(5);
+
+async fn connect(server: &TestServer) -> Socket {
+    let (socket, response) = tokio_tungstenite::connect_async(server.stream_url())
+        .await
+        .unwrap();
+    assert_eq!(response.headers()["halo-api"], "1.0");
+    socket
+}
+
+/// The next text message as an event, skipping pings.
+async fn next_event(socket: &mut Socket) -> Option<StreamEvent> {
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
+async fn open_stream(server: &TestServer, session: &SignInResponse) -> Socket {
+    let mut socket = connect(server).await;
+    let auth = json!({ "access": session.access }).to_string();
+    socket.send(Message::Text(auth.into())).await.unwrap();
+    assert_eq!(
+        next_event(&mut socket).await,
+        Some(StreamEvent::Ready { ready: true })
+    );
+    socket
+}
+
+async fn create_vault(server: &TestServer, session: &SignInResponse) -> Uuid {
+    let id = Uuid::new_v4();
+    let resp = client()
+        .post(server.api("/vaults"))
+        .bearer_auth(&session.access)
+        .json(&CreateVaultRequest {
+            id,
+            wrapped_vk: Blob(vec![1; 48]),
+        })
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), 201);
+    id
+}
+
+async fn push_one(server: &TestServer, session: &SignInResponse, vault: Uuid, id: &str) {
+    let resp = client()
+        .post(server.api(&format!("/vaults/{vault}/records")))
+        .bearer_auth(&session.access)
+        .json(&PushRequest {
+            records: vec![RecordIn {
+                id: id.into(),
+                rtype: "host".into(),
+                schema: 1,
+                base_seq: 0,
+                envelope: Blob(vec![2; 8]),
+                deleted: false,
+            }],
+        })
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), 200);
+}
+
+#[tokio::test]
+async fn a_bad_first_message_is_signed_out() {
+    let server = TestServer::start().await;
+    let mut socket = connect(&server).await;
+    socket
+        .send(Message::Text(
+            json!({ "access": "nope" }).to_string().into(),
+        ))
+        .await
+        .unwrap();
+    assert_eq!(
+        next_event(&mut socket).await,
+        Some(StreamEvent::SignedOut {
+            signed_out: SignOutReason::InvalidToken
+        })
+    );
+    assert_eq!(next_event(&mut socket).await, None);
+    let mut socket = connect(&server).await;
+    socket.send(Message::Text("hello".into())).await.unwrap();
+    assert!(matches!(
+        next_event(&mut socket).await,
+        Some(StreamEvent::SignedOut { .. })
+    ));
+}
+
+#[tokio::test]
+async fn pushes_poke_every_device_of_the_member_only() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let bob = server.add_user("bob", "password-2").await;
+    let mac = sign_in(&server, &ada).await;
+    let phone = sign_in(&server, &ada).await;
+    let bobs = sign_in(&server, &bob).await;
+    let vault = create_vault(&server, &mac).await;
+    let bob_vault = create_vault(&server, &bobs).await;
+    let mut phone_stream = open_stream(&server, &phone).await;
+    let mut bob_stream = open_stream(&server, &bobs).await;
+    assert_eq!(server.state.hub().connection_count(), 2);
+
+    push_one(&server, &mac, vault, "a").await;
+    push_one(&server, &mac, vault, "b").await;
+    assert_eq!(
+        next_event(&mut phone_stream).await,
+        Some(StreamEvent::Changed {
+            changed: vault,
+            seq: 1
+        })
+    );
+    assert_eq!(
+        next_event(&mut phone_stream).await,
+        Some(StreamEvent::Changed {
+            changed: vault,
+            seq: 2
+        })
+    );
+    // Bob hears only his own vault.
+    push_one(&server, &bobs, bob_vault, "x").await;
+    assert_eq!(
+        next_event(&mut bob_stream).await,
+        Some(StreamEvent::Changed {
+            changed: bob_vault,
+            seq: 1
+        })
+    );
+
+    let resp = client()
+        .delete(server.api(&format!("/vaults/{vault}")))
+        .bearer_auth(&mac.access)
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), 204);
+    assert_eq!(
+        next_event(&mut phone_stream).await,
+        Some(StreamEvent::VaultGone { vault_gone: vault })
+    );
+}
+
+#[tokio::test]
+async fn revoking_the_device_signs_its_stream_out() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let mac = sign_in(&server, &ada).await;
+    let phone = sign_in(&server, &ada).await;
+    let mut mac_stream = open_stream(&server, &mac).await;
+    let mut phone_stream = open_stream(&server, &phone).await;
+    let resp = client()
+        .post(server.api("/auth/signout"))
+        .bearer_auth(&mac.access)
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), 204);
+    assert_eq!(
+        next_event(&mut mac_stream).await,
+        Some(StreamEvent::SignedOut {
+            signed_out: SignOutReason::Revoked
+        })
+    );
+    assert_eq!(next_event(&mut mac_stream).await, None, "closed");
+    // Reusing a rotated refresh token (past the retry grace) revokes the phone too.
+    let resp = client()
+        .post(server.api("/auth/refresh"))
+        .json(&json!({ "refresh": phone.refresh }))
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), 200);
+    server.clock.advance(61);
+    let resp = client()
+        .post(server.api("/auth/refresh"))
+        .json(&json!({ "refresh": phone.refresh }))
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), 401);
+    assert_eq!(
+        next_event(&mut phone_stream).await,
+        Some(StreamEvent::SignedOut {
+            signed_out: SignOutReason::Revoked
+        })
+    );
+    tokio::time::sleep(Duration::from_millis(50)).await;
+    assert_eq!(server.state.hub().connection_count(), 0);
+}
+
+#[tokio::test]
+async fn the_server_pings_on_its_interval() {
+    let server = TestServer::start_with("", Duration::from_millis(100)).await;
+    let ada = server.add_user("ada", "password-1").await;
+    let session = sign_in(&server, &ada).await;
+    let mut socket = open_stream(&server, &session).await;
+    let message = tokio::time::timeout(WAIT, socket.next())
+        .await
+        .unwrap()
+        .unwrap()
+        .unwrap();
+    assert!(matches!(message, Message::Ping(_)), "{message:?}");
+}
+
+#[tokio::test]
+async fn a_slow_reader_gets_the_queue_then_is_closed() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let session = sign_in(&server, &ada).await;
+    let mut socket = open_stream(&server, &session).await;
+    let vault = Uuid::new_v4();
+    // On this single-threaded runtime the socket task can't drain the queue
+    // while this loop runs: the 257th poke finds it full.
+    for seq in 1..=300 {
+        server.state.vault_changed(vault, seq, &[ada.id]);
+    }
+    let mut seen = 0;
+    while let Some(event) = next_event(&mut socket).await {
+        assert_eq!(
+            event,
+            StreamEvent::Changed {
+                changed: vault,
+                seq: seen + 1
+            }
+        );
+        seen += 1;
+    }
+    assert_eq!(seen, 256, "the queue, then the close");
+}
+
+#[tokio::test]
+async fn a_sign_out_overtakes_a_full_queue() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let session = sign_in(&server, &ada).await;
+    let mut socket = open_stream(&server, &session).await;
+    for seq in 1..=256 {
+        server.state.vault_changed(Uuid::new_v4(), seq, &[ada.id]);
+    }
+    server
+        .state
+        .device_signed_out(session.device_id, SignOutReason::Revoked);
+    assert_eq!(
+        next_event(&mut socket).await,
+        Some(StreamEvent::SignedOut {
+            signed_out: SignOutReason::Revoked
+        })
+    );
+    assert_eq!(next_event(&mut socket).await, None, "closed");
+}
+
+#[tokio::test]
+async fn the_stream_ends_when_its_access_token_expires() {
+    let server = TestServer::start_with("", Duration::from_millis(50)).await;
+    let ada = server.add_user("ada", "password-1").await;
+    let session = sign_in(&server, &ada).await;
+    let mut socket = open_stream(&server, &session).await;
+    server.clock.advance(3600);
+    assert_eq!(
+        next_event(&mut socket).await,
+        Some(StreamEvent::SignedOut {
+            signed_out: SignOutReason::InvalidToken
+        })
+    );
+    assert_eq!(next_event(&mut socket).await, None, "closed");
+}
+
+#[tokio::test]
+async fn a_silent_client_is_dropped_after_three_pings() {
+    let server = TestServer::start_with("", Duration::from_millis(50)).await;
+    let ada = server.add_user("ada", "password-1").await;
+    let session = sign_in(&server, &ada).await;
+    let mut socket = open_stream(&server, &session).await;
+    // Not reading means not answering pings.
+    tokio::time::sleep(Duration::from_millis(400)).await;
+    assert_eq!(next_event(&mut socket).await, None);
+    tokio::time::sleep(Duration::from_millis(50)).await;
+    assert_eq!(server.state.hub().connection_count(), 0);
+}
+
+#[tokio::test]
+async fn oversized_messages_close_the_socket() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let session = sign_in(&server, &ada).await;
+    let mut socket = open_stream(&server, &session).await;
+    let huge = "x".repeat(8192);
+    socket.send(Message::Text(huge.into())).await.unwrap();
+    // Closed at once (a small message would just keep the stream alive).
+    let next = tokio::time::timeout(Duration::from_secs(2), socket.next())
+        .await
+        .expect("the server closes the socket");
+    assert!(
+        matches!(next, None | Some(Err(_)) | Some(Ok(Message::Close(_)))),
+        "{next:?}"
+    );
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A Cargo.lock Cargo.toml crates/server/Cargo.toml crates/server/src/api/mod.rs crates/server/src/api/stream.rs crates/server/src/hub.rs crates/server/src/lib.rs crates/server/src/state.rs crates/server/src/testing.rs crates/server/tests/api_stream.rs
git commit -m "$(cat <<'MSG'
feat(server): add the /stream WebSocket hub

One socket per device for all of a user's vaults: the access token
comes in the first message, then changed and vault_gone pokes follow
pushes and deletes, revoking a device sends signed_out and closes, and
the server pings on an interval (30 s in production).

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 7: feat(server): add admin services for the web admin and CLI

**Files:**
- Create: `crates/server/src/admin.rs`
- Modify: `crates/server/src/lib.rs`
- Create: `crates/server/tests/admin.rs`

**Interfaces:**
- Consumes: store (task 3), AppState hub helpers (task 6), halo-server-auth (TotpSecret, verify_totp, new_token, INVITE_TTL_SECS). Produces halo_server::admin (all async, take &AppState, one write transaction each, no caller authorisation — S2 checks the session first): AdminError{Store, NoSuchUser, NoSuchDevice, NoSuchVault, LastAdmin, NotAdmin(String), AdminExists, InvalidLink, WrongCode, WeakPassword(usize), PasswordTooLong, UsernameRequired, Hash}; Link{url, expires_at: Option<i64>} (Debug hides url); invite_url(public_url, token), setup_url(public_url, token), RESET_LINK_TTL_SECS (24 h); UserSummary{user, live_devices, owned_vaults, invite_pending}; DeviceSummary{device, username}; VaultDisposition{Delete, Keep}; SetupTarget{FirstAdmin, ResetAdmin{user_id, username}}; create_user(state, username, is_admin) -> (User, Link); reissue_invite(state, user_id) -> Link; set_disabled(state, user_id, bool); set_admin(state, user_id, bool); sign_out_all(state, user_id) -> usize; delete_user(state, user_id, VaultDisposition); list_users -> Vec<UserSummary>; list_devices -> Vec<DeviceSummary>; revoke_device(state, device_id); list_vaults -> Vec<VaultStats>; delete_vault(state, vault_id); get_settings / set_settings(state, ServerSettings); ensure_setup_link(state) -> Option<Link>; reset_admin_link(state, username) -> Link and reset_admin_link_blocking(&mut Connection, public_url, username, now); check_setup_token(state, token) -> SetupTarget; complete_setup(state, token, username: Option<&str>, password, &TotpSecret, code) -> User; invite_target(state, token) -> User; complete_invite(state, token, password, &TotpSecret, code) -> User. After review: the last-admin guard counts only enabled admins (set_admin(false), set_disabled(true) and delete_user refuse for the only enabled admin; disabled admins may be removed); a reset-admin link is invalid once its user is no longer an admin; complete_setup for a reset re-enables the admin, revokes their app devices (streams get signed_out: revoked) and admin sessions; complete_setup/complete_invite hash through AppState::hash_password (no argon2 on the async executor). complete_invite and complete_setup (first admin and reset) record the enrolment code's step as users.totp_last_step (via store::accept_totp_step after set_credentials), so that code can't sign in afterwards.

**Tests:** 11 service-level tests on TestServer: create_user gives a public_url invite link valid 7 days that invite_target resolves; complete_invite refuses a wrong code and a short password, then sets both factors, uses the link up and the user can sign in through the API; invites expire after 7 days and usernames stay unique ignoring case; re-issuing clears both factors, revokes the device's refresh token and gives a fresh link; the last admin can't be demoted, disabled or deleted, and admin moves to another user; disabling stops existing access tokens and enabling restores them; devices are listed with usernames, revoke and sign_out_all end their tokens and unknown ids are NoSuchDevice; deleting a user deletes (Delete) or keeps ownerless (Keep) their vaults; vault stats show owner, record count, envelope bytes and last change and delete_vault removes them; session settings change new tokens' TTL, idle limit and passphrase interval and invalid values are refused; the first-run setup link replaces earlier ones, needs a username, creates an admin once and then no new link is issued; reset-admin refuses non-admins and unknown users, resets password and TOTP, and its link expires after 24 h. After review: 16 service-level tests (1189 total). New: disabled_admins_dont_count_as_the_last_admin; reset_admin_re_enables_and_signs_out_the_old_devices (stream gets signed_out: revoked, old refresh is device_revoked, new credentials sign in); a_reset_link_stops_working_if_the_user_is_demoted; disabling_and_deleting_sign_out_open_streams (signed_out: disabled / deleted and a close, over a real socket). Re-issuing an invite now makes the old refresh token device_revoked. Enrolment codes: new the_first_admins_enrolment_code_cannot_sign_in (the setup code gets invalid_credentials at /auth/signin, the next code works); invite_flow and reset_admin tests also check the enrolment code is refused.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/server/src/admin.rs b/crates/server/src/admin.rs
new file mode 100644
index 0000000..e4794f6
--- /dev/null
+++ b/crates/server/src/admin.rs
@@ -0,0 +1,600 @@
+//! Services behind the web admin (plan S2) and the CLI: users and invites,
+//! devices, vaults, session settings, first-run setup and `reset-admin`.
+//!
+//! Every function takes the [`AppState`], runs its database work in one
+//! transaction on the blocking pool, and pokes the WebSocket hub where a
+//! change affects open streams. None of them check who is asking: the
+//! admin UI's session and CSRF checks (S2) come first.
+
+use std::fmt;
+
+use halo_server_api::SignOutReason;
+use halo_server_auth::{
+    check_password_strength, hash_token, invite_is_usable, new_token, verify_totp, AuthError,
+    TotpSecret, INVITE_TTL_SECS,
+};
+use rusqlite::{Connection, Transaction, TransactionBehavior};
+use uuid::Uuid;
+
+use crate::store::{self, Device, ServerSettings, User, VaultStats};
+use crate::{AppState, StoreError};
+
+/// `reset-admin` links last a day.
+pub const RESET_LINK_TTL_SECS: i64 = 24 * 3600;
+
+#[derive(Debug, thiserror::Error)]
+pub enum AdminError {
+    #[error(transparent)]
+    Store(#[from] StoreError),
+    #[error("no such user")]
+    NoSuchUser,
+    #[error("no such device")]
+    NoSuchDevice,
+    #[error("no such vault")]
+    NoSuchVault,
+    #[error("the server must keep at least one admin")]
+    LastAdmin,
+    #[error("{0} is not an admin")]
+    NotAdmin(String),
+    #[error("an admin already exists")]
+    AdminExists,
+    #[error("this link is invalid, used or expired")]
+    InvalidLink,
+    #[error("that code is wrong; check the time on your phone")]
+    WrongCode,
+    #[error("passwords need at least {0} characters")]
+    WeakPassword(usize),
+    #[error("password is too long")]
+    PasswordTooLong,
+    #[error("a username is required")]
+    UsernameRequired,
+    #[error("password hashing failed")]
+    Hash,
+}
+
+impl From<AuthError> for AdminError {
+    fn from(err: AuthError) -> Self {
+        match err {
+            AuthError::WeakPassword { min } => AdminError::WeakPassword(min),
+            AuthError::PasswordTooLong => AdminError::PasswordTooLong,
+            AuthError::Hash(_) | AuthError::InvalidSecret => AdminError::Hash,
+        }
+    }
+}
+
+impl From<rusqlite::Error> for AdminError {
+    fn from(err: rusqlite::Error) -> Self {
+        AdminError::Store(StoreError::Sql(err))
+    }
+}
+
+/// A link to show once (invite, setup or reset). It embeds a secret token,
+/// so `Debug` hides it.
+#[derive(Clone, PartialEq, Eq)]
+pub struct Link {
+    pub url: String,
+    /// `None` for the first-run setup link (valid until an admin exists).
+    pub expires_at: Option<i64>,
+}
+
+impl fmt::Debug for Link {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.debug_struct("Link")
+            .field("expires_at", &self.expires_at)
+            .finish_non_exhaustive()
+    }
+}
+
+/// `<public_url>/invite/<token>`: the web page where an invited user sets
+/// their password and TOTP.
+pub fn invite_url(public_url: &str, token: &str) -> String {
+    format!("{public_url}/invite/{token}")
+}
+
+/// `<public_url>/admin/setup?token=<token>`: first-run and reset-admin page.
+pub fn setup_url(public_url: &str, token: &str) -> String {
+    format!("{public_url}/admin/setup?token={token}")
+}
+
+/// A row of the Users page.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct UserSummary {
+    pub user: User,
+    /// Devices not revoked.
+    pub live_devices: u32,
+    /// Live vaults the user owns (deleting asks what to do with them).
+    pub owned_vaults: u32,
+    /// An unused, unexpired invite is outstanding.
+    pub invite_pending: bool,
+}
+
+/// A row of the Devices page.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct DeviceSummary {
+    pub device: Device,
+    pub username: String,
+}
+
+/// What deleting a user does with the vaults they own.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum VaultDisposition {
+    /// Delete them (members get `vault_gone`).
+    Delete,
+    /// Keep them, unreachable until slice 3 can transfer ownership.
+    Keep,
+}
+
+/// What a setup token is for.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub enum SetupTarget {
+    /// Create the first admin (choose a username).
+    FirstAdmin,
+    /// Reset this admin's password and TOTP.
+    ResetAdmin { user_id: Uuid, username: String },
+}
+
+/// Runs `f` on the blocking pool with `AdminError` as the error type.
+async fn db<T: Send + 'static>(
+    state: &AppState,
+    f: impl FnOnce(&mut Connection) -> Result<T, AdminError> + Send + 'static,
+) -> Result<T, AdminError> {
+    state.db().run(f).await
+}
+
+fn write_tx(conn: &mut Connection) -> Result<Transaction<'_>, AdminError> {
+    Ok(conn.transaction_with_behavior(TransactionBehavior::Immediate)?)
+}
+
+fn require_user(conn: &Connection, user_id: Uuid) -> Result<User, AdminError> {
+    store::get_user(conn, user_id)?.ok_or(AdminError::NoSuchUser)
+}
+
+/// Fails with `LastAdmin` if `user` is the only enabled admin (disabled
+/// admins can't sign in, so they don't count).
+fn guard_last_admin(conn: &Connection, user: &User) -> Result<(), AdminError> {
+    if user.is_admin && !user.disabled && store::count_admins(conn, true)? <= 1 {
+        return Err(AdminError::LastAdmin);
+    }
+    Ok(())
+}
+
+fn new_invite(
+    conn: &Connection,
+    user_id: Uuid,
+    public_url: &str,
+    now: i64,
+) -> Result<Link, AdminError> {
+    let token = new_token();
+    let expires_at = now + INVITE_TTL_SECS;
+    store::create_invite(conn, user_id, &token.hash, expires_at)?;
+    Ok(Link {
+        url: invite_url(public_url, &token.token),
+        expires_at: Some(expires_at),
+    })
+}
+
+/// Adds a user (no password or TOTP yet) and returns their 7-day invite link.
+pub async fn create_user(
+    state: &AppState,
+    username: &str,
+    is_admin: bool,
+) -> Result<(User, Link), AdminError> {
+    let (username, now, url) = (
+        username.to_string(),
+        state.now(),
+        state.public_url().to_string(),
+    );
+    db(state, move |conn| {
+        let tx = write_tx(conn)?;
+        let user = store::create_user(&tx, &username, is_admin, now)?;
+        let link = new_invite(&tx, user.id, &url, now)?;
+        tx.commit()?;
+        tracing::info!(user = %user.username, "user created");
+        Ok((user, link))
+    })
+    .await
+}
+
+/// Clears the user's password and TOTP, signs out all their devices and
+/// admin sessions, and replaces any invite with a fresh one.
+pub async fn reissue_invite(state: &AppState, user_id: Uuid) -> Result<Link, AdminError> {
+    let (now, url) = (state.now(), state.public_url().to_string());
+    let link = db(state, move |conn| {
+        let tx = write_tx(conn)?;
+        require_user(&tx, user_id)?;
+        store::set_credentials(&tx, user_id, None, None)?;
+        store::revoke_user_devices(&tx, user_id, now)?;
+        store::delete_admin_sessions_for(&tx, user_id)?;
+        store::delete_invites_for(&tx, user_id)?;
+        let link = new_invite(&tx, user_id, &url, now)?;
+        tx.commit()?;
+        Ok(link)
+    })
+    .await?;
+    state.user_signed_out(user_id, SignOutReason::Deleted);
+    Ok(link)
+}
+
+/// Disables or enables an account. Disabling signs out its streams and admin
+/// sessions (its tokens stop working at once); the last admin can't be disabled.
+pub async fn set_disabled(
+    state: &AppState,
+    user_id: Uuid,
+    disabled: bool,
+) -> Result<(), AdminError> {
+    db(state, move |conn| {
+        let tx = write_tx(conn)?;
+        let user = require_user(&tx, user_id)?;
+        if disabled {
+            guard_last_admin(&tx, &user)?;
+        }
+        store::set_disabled(&tx, user_id, disabled)?;
+        if disabled {
+            store::delete_admin_sessions_for(&tx, user_id)?;
+        }
+        tx.commit()?;
+        Ok(())
+    })
+    .await?;
+    if disabled {
+        state.user_signed_out(user_id, SignOutReason::Disabled);
+    }
+    Ok(())
+}
+
+/// Makes or removes an admin; never removes the last one.
+pub async fn set_admin(state: &AppState, user_id: Uuid, is_admin: bool) -> Result<(), AdminError> {
+    db(state, move |conn| {
+        let tx = write_tx(conn)?;
+        let user = require_user(&tx, user_id)?;
+        if !is_admin {
+            guard_last_admin(&tx, &user)?;
+            store::delete_admin_sessions_for(&tx, user_id)?;
+        }
+        store::set_admin(&tx, user_id, is_admin)?;
+        tx.commit()?;
+        Ok(())
+    })
+    .await
+}
+
+/// Revokes all of the user's devices. Returns how many were live.
+pub async fn sign_out_all(state: &AppState, user_id: Uuid) -> Result<usize, AdminError> {
+    let now = state.now();
+    let devices = db(state, move |conn| {
+        let tx = write_tx(conn)?;
+        require_user(&tx, user_id)?;
+        let devices = store::revoke_user_devices(&tx, user_id, now)?;
+        tx.commit()?;
+        Ok::<_, AdminError>(devices)
+    })
+    .await?;
+    state.user_signed_out(user_id, SignOutReason::Revoked);
+    Ok(devices.len())
+}
+
+/// Deletes a user (never the last admin), first deleting or keeping the
+/// vaults they own.
+pub async fn delete_user(
+    state: &AppState,
+    user_id: Uuid,
+    vaults: VaultDisposition,
+) -> Result<(), AdminError> {
+    let now = state.now();
+    let gone = db(state, move |conn| {
+        let tx = write_tx(conn)?;
+        let user = require_user(&tx, user_id)?;
+        guard_last_admin(&tx, &user)?;
+        let mut gone = Vec::new();
+        if vaults == VaultDisposition::Delete {
+            for vault in store::vaults_owned_by(&tx, user_id)? {
+                if let Some(members) = store::delete_vault(&tx, vault, now)? {
+                    gone.push((vault, members));
+                }
+            }
+        }
+        store::delete_user(&tx, user_id)?;
+        tx.commit()?;
+        tracing::info!(user = %user.username, ?vaults, "user deleted");
+        Ok::<_, AdminError>(gone)
+    })
+    .await?;
+    state.user_signed_out(user_id, SignOutReason::Deleted);
+    for (vault, members) in gone {
+        state.vault_gone(vault, &members);
+    }
+    Ok(())
+}
+
+/// Every user with device and vault counts, by username.
+pub async fn list_users(state: &AppState) -> Result<Vec<UserSummary>, AdminError> {
+    let now = state.now();
+    db(state, move |conn| {
+            let users = store::list_users(conn)?;
+            let mut out = Vec::with_capacity(users.len());
+            for user in users {
+                let (live_devices, owned_vaults, invite_pending): (u32, u32, bool) = conn.query_row(
+                    "SELECT
+                        (SELECT COUNT(*) FROM devices WHERE user_id = ?1 AND revoked_at IS NULL),
+                        (SELECT COUNT(*) FROM vaults WHERE owner_id = ?1 AND deleted_at IS NULL),
+                        EXISTS (SELECT 1 FROM invites WHERE user_id = ?1 AND used_at IS NULL AND expires_at > ?2)",
+                    rusqlite::params![user.id, now],
+                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
+                )?;
+                out.push(UserSummary {
+                    user,
+                    live_devices,
+                    owned_vaults,
+                    invite_pending,
+                });
+            }
+            Ok(out)
+        })
+        .await
+}
+
+/// Every device, newest first, with its user's name.
+pub async fn list_devices(state: &AppState) -> Result<Vec<DeviceSummary>, AdminError> {
+    db(state, |conn| {
+        let users: std::collections::HashMap<Uuid, String> = store::list_users(conn)?
+            .into_iter()
+            .map(|u| (u.id, u.username))
+            .collect();
+        Ok(store::list_devices(conn, None)?
+            .into_iter()
+            .map(|device| DeviceSummary {
+                username: users.get(&device.user_id).cloned().unwrap_or_default(),
+                device,
+            })
+            .collect())
+    })
+    .await
+}
+
+/// Revokes one device and closes its stream.
+pub async fn revoke_device(state: &AppState, device_id: Uuid) -> Result<(), AdminError> {
+    let now = state.now();
+    db(state, move |conn| {
+        store::get_device(conn, device_id)?.ok_or(AdminError::NoSuchDevice)?;
+        store::revoke_device(conn, device_id, now)?;
+        Ok(())
+    })
+    .await?;
+    state.device_signed_out(device_id, SignOutReason::Revoked);
+    Ok(())
+}
+
+/// Live vaults with owner, record count, size and last change.
+pub async fn list_vaults(state: &AppState) -> Result<Vec<VaultStats>, AdminError> {
+    db(state, |conn| Ok(store::vault_stats(conn)?)).await
+}
+
+/// Deletes a vault (members get `vault_gone`).
+pub async fn delete_vault(state: &AppState, vault_id: Uuid) -> Result<(), AdminError> {
+    let now = state.now();
+    let members = db(state, move |conn| {
+        let tx = write_tx(conn)?;
+        let members = store::delete_vault(&tx, vault_id, now)?.ok_or(AdminError::NoSuchVault)?;
+        tx.commit()?;
+        Ok(members)
+    })
+    .await?;
+    state.vault_gone(vault_id, &members);
+    Ok(())
+}
+
+pub async fn get_settings(state: &AppState) -> Result<ServerSettings, AdminError> {
+    db(state, |conn| Ok(store::get_settings(conn)?)).await
+}
+
+/// Validates and stores the session settings. New values apply to the next
+/// token issued.
+pub async fn set_settings(state: &AppState, settings: ServerSettings) -> Result<(), AdminError> {
+    db(state, move |conn| Ok(store::set_settings(conn, &settings)?)).await
+}
+
+/// While no admin exists: a fresh single-use setup link (replacing earlier
+/// ones), for the log at startup. `None` once an admin exists.
+pub async fn ensure_setup_link(state: &AppState) -> Result<Option<Link>, AdminError> {
+    let url = state.public_url().to_string();
+    db(state, move |conn| {
+        let tx = write_tx(conn)?;
+        if store::count_admins(&tx, false)? > 0 {
+            store::delete_first_admin_setup_tokens(&tx)?;
+            tx.commit()?;
+            return Ok(None);
+        }
+        store::delete_first_admin_setup_tokens(&tx)?;
+        let token = new_token();
+        store::create_setup_token(&tx, &token.hash, None, None)?;
+        tx.commit()?;
+        Ok(Some(Link {
+            url: setup_url(&url, &token.token),
+            expires_at: None,
+        }))
+    })
+    .await
+}
+
+/// A setup-style link that resets an admin's password and TOTP (valid
+/// [`RESET_LINK_TTL_SECS`]). Works from the CLI while the server runs.
+pub fn reset_admin_link_blocking(
+    conn: &mut Connection,
+    public_url: &str,
+    username: &str,
+    now: i64,
+) -> Result<Link, AdminError> {
+    let tx = write_tx(conn)?;
+    let user = store::find_user_by_name(&tx, username)?.ok_or(AdminError::NoSuchUser)?;
+    if !user.is_admin {
+        return Err(AdminError::NotAdmin(user.username));
+    }
+    let token = new_token();
+    let expires_at = now + RESET_LINK_TTL_SECS;
+    store::create_setup_token(&tx, &token.hash, Some(user.id), Some(expires_at))?;
+    tx.commit()?;
+    Ok(Link {
+        url: setup_url(public_url, &token.token),
+        expires_at: Some(expires_at),
+    })
+}
+
+/// [`reset_admin_link_blocking`] on the blocking pool.
+pub async fn reset_admin_link(state: &AppState, username: &str) -> Result<Link, AdminError> {
+    let (url, username, now) = (
+        state.public_url().to_string(),
+        username.to_string(),
+        state.now(),
+    );
+    db(state, move |conn| {
+        reset_admin_link_blocking(conn, &url, &username, now)
+    })
+    .await
+}
+
+fn setup_target(conn: &Connection, token: &str, now: i64) -> Result<SetupTarget, AdminError> {
+    let row = store::find_setup_token(conn, &hash_token(token))?.ok_or(AdminError::InvalidLink)?;
+    if row.used_at.is_some() || row.expires_at.is_some_and(|at| now >= at) {
+        return Err(AdminError::InvalidLink);
+    }
+    match row.user_id {
+        None if store::count_admins(conn, false)? > 0 => Err(AdminError::InvalidLink),
+        None => Ok(SetupTarget::FirstAdmin),
+        Some(user_id) => {
+            let user = require_user(conn, user_id).map_err(|_| AdminError::InvalidLink)?;
+            // Demoted since the link was made: it no longer applies.
+            if !user.is_admin {
+                return Err(AdminError::InvalidLink);
+            }
+            Ok(SetupTarget::ResetAdmin {
+                user_id,
+                username: user.username,
+            })
+        }
+    }
+}
+
+/// What a setup link is for, if it's still usable (for the setup page's GET).
+pub async fn check_setup_token(state: &AppState, token: &str) -> Result<SetupTarget, AdminError> {
+    let (token, now) = (token.to_string(), state.now());
+    db(state, move |conn| setup_target(conn, &token, now)).await
+}
+
+/// Hashes the password after checking it and the TOTP code; returns the
+/// hash and the code's step (recorded as used, so the enrolment code can't
+/// sign in afterwards). The hash runs on the hashing pool, with no database
+/// connection held.
+async fn credentials(
+    state: &AppState,
+    password: &str,
+    totp_secret: &TotpSecret,
+    code: &str,
+    now: i64,
+) -> Result<(String, u64), AdminError> {
+    check_password_strength(password)?;
+    let step = verify_totp(
+        totp_secret.as_bytes(),
+        code,
+        u64::try_from(now).unwrap_or(0),
+    )
+    .ok_or(AdminError::WrongCode)?;
+    Ok((state.hash_password(password).await?, step))
+}
+
+/// Completes a setup link: creates the first admin (`username` required) or
+/// resets the linked admin's password and TOTP. The TOTP secret is the one
+/// the page showed; `code` proves the user enrolled it.
+///
+/// A reset also re-enables the admin (a disabled last admin is how a server
+/// ends up needing `reset-admin`), signs out their app devices and admin
+/// sessions: whoever had the old credentials loses access.
+pub async fn complete_setup(
+    state: &AppState,
+    token: &str,
+    username: Option<&str>,
+    password: &str,
+    totp_secret: &TotpSecret,
+    code: &str,
+) -> Result<User, AdminError> {
+    let now = state.now();
+    let (hash, step) = credentials(state, password, totp_secret, code, now).await?;
+    let (token, username, secret) = (
+        token.to_string(),
+        username.map(str::to_string),
+        totp_secret.as_bytes().to_vec(),
+    );
+    let (user, reset) = db(state, move |conn| {
+        let tx = write_tx(conn)?;
+        let target = setup_target(&tx, &token, now)?;
+        if !store::mark_setup_token_used(&tx, &hash_token(&token), now)? {
+            return Err(AdminError::InvalidLink);
+        }
+        let (user, reset) = match target {
+            SetupTarget::FirstAdmin => {
+                let name = username.ok_or(AdminError::UsernameRequired)?;
+                let user = store::create_user(&tx, &name, true, now)?;
+                store::delete_first_admin_setup_tokens(&tx)?;
+                (user, false)
+            }
+            SetupTarget::ResetAdmin { user_id, .. } => {
+                store::delete_admin_sessions_for(&tx, user_id)?;
+                store::revoke_user_devices(&tx, user_id, now)?;
+                store::set_disabled(&tx, user_id, false)?;
+                (require_user(&tx, user_id)?, true)
+            }
+        };
+        store::set_credentials(&tx, user.id, Some(&hash), Some(&secret))?;
+        store::accept_totp_step(&tx, user.id, step)?;
+        let user = require_user(&tx, user.id)?;
+        tx.commit()?;
+        tracing::info!(user = %user.username, "admin set up");
+        Ok((user, reset))
+    })
+    .await?;
+    if reset {
+        state.user_signed_out(user.id, SignOutReason::Revoked);
+    }
+    Ok(user)
+}
+
+/// The user an invite link is for, if it's usable (for the invite page's GET).
+pub async fn invite_target(state: &AppState, token: &str) -> Result<User, AdminError> {
+    let (hash, now) = (hash_token(token), state.now());
+    db(state, move |conn| {
+        let invite = store::find_invite(conn, &hash)?
+            .filter(|i| invite_is_usable(i.expires_at, i.used_at, now))
+            .ok_or(AdminError::InvalidLink)?;
+        require_user(conn, invite.user_id).map_err(|_| AdminError::InvalidLink)
+    })
+    .await
+}
+
+/// Completes an invite: sets the password and TOTP secret (confirmed by
+/// `code`) and uses up the link.
+pub async fn complete_invite(
+    state: &AppState,
+    token: &str,
+    password: &str,
+    totp_secret: &TotpSecret,
+    code: &str,
+) -> Result<User, AdminError> {
+    let now = state.now();
+    let (hash, step) = credentials(state, password, totp_secret, code, now).await?;
+    let (token_hash, secret) = (hash_token(token), totp_secret.as_bytes().to_vec());
+    db(state, move |conn| {
+        let tx = write_tx(conn)?;
+        let invite = store::find_invite(&tx, &token_hash)?
+            .filter(|i| invite_is_usable(i.expires_at, i.used_at, now))
+            .ok_or(AdminError::InvalidLink)?;
+        if !store::mark_invite_used(&tx, &token_hash, now)? {
+            return Err(AdminError::InvalidLink);
+        }
+        store::set_credentials(&tx, invite.user_id, Some(&hash), Some(&secret))?;
+        store::accept_totp_step(&tx, invite.user_id, step)?;
+        let user = require_user(&tx, invite.user_id)?;
+        tx.commit()?;
+        tracing::info!(user = %user.username, "invite completed");
+        Ok(user)
+    })
+    .await
+}
diff --git a/crates/server/src/lib.rs b/crates/server/src/lib.rs
index 184647e..c7aa2a2 100644
--- a/crates/server/src/lib.rs
+++ b/crates/server/src/lib.rs
@@ -5,6 +5,7 @@
 //! and mounts its routes with [`app_with`].
 #![forbid(unsafe_code)]
 
+pub mod admin;
 pub mod api;
 pub mod clock;
 pub mod config;
diff --git a/crates/server/tests/admin.rs b/crates/server/tests/admin.rs
new file mode 100644
index 0000000..16ad50c
--- /dev/null
+++ b/crates/server/tests/admin.rs
@@ -0,0 +1,689 @@
+//! Admin services (what the web admin and CLI call), at the service level.
+
+mod common;
+
+use common::{client, expect_error, sign_in};
+use halo_server::admin::{self, AdminError, SetupTarget, VaultDisposition};
+use halo_server::store::ServerSettings;
+use halo_server::testing::{TestServer, TestUser};
+use halo_server::StoreError;
+use halo_server_api::{
+    Blob, CreateVaultRequest, ErrorCode, SignInResponse, SignOutReason, StreamEvent,
+};
+use halo_server_auth::{totp_at, TotpSecret, INVITE_TTL_SECS};
+use tokio_tungstenite::tungstenite::Message;
+use uuid::Uuid;
+
+const URL: &str = "public_url = \"https://halo.example.com\"";
+
+fn code(server: &TestServer, secret: &TotpSecret) -> String {
+    format!(
+        "{:06}",
+        totp_at(secret.as_bytes(), server.state.now() as u64)
+    )
+}
+
+fn token_of(url: &str) -> &str {
+    url.rsplit(['/', '=']).next().unwrap()
+}
+
+async fn new_vault(server: &TestServer, session: &SignInResponse) -> Uuid {
+    let id = Uuid::new_v4();
+    let resp = client()
+        .post(server.api("/vaults"))
+        .bearer_auth(&session.access)
+        .json(&CreateVaultRequest {
+            id,
+            wrapped_vk: Blob(vec![1; 32]),
+        })
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), 201);
+    id
+}
+
+#[tokio::test]
+async fn invite_flow_creates_a_user_who_can_sign_in() {
+    let server = TestServer::start_with_config(URL).await;
+    let (user, link) = admin::create_user(&server.state, "newbie", false)
+        .await
+        .unwrap();
+    assert!(!user.has_password && !user.is_admin);
+    assert!(link.url.starts_with("https://halo.example.com/invite/"));
+    assert_eq!(link.expires_at, Some(server.state.now() + INVITE_TTL_SECS));
+    assert!(!format!("{link:?}").contains(token_of(&link.url)));
+    let token = token_of(&link.url).to_string();
+    assert_eq!(
+        admin::invite_target(&server.state, &token)
+            .await
+            .unwrap()
+            .id,
+        user.id
+    );
+    let users = admin::list_users(&server.state).await.unwrap();
+    assert!(users[0].invite_pending);
+
+    let secret = TotpSecret::generate();
+    let wrong = format!(
+        "{:06}",
+        (code(&server, &secret).parse::<u32>().unwrap() + 1) % 1_000_000
+    );
+    assert!(matches!(
+        admin::complete_invite(&server.state, &token, "password-1", &secret, &wrong).await,
+        Err(AdminError::WrongCode)
+    ));
+    assert!(matches!(
+        admin::complete_invite(
+            &server.state,
+            &token,
+            "short",
+            &secret,
+            &code(&server, &secret)
+        )
+        .await,
+        Err(AdminError::WeakPassword(8))
+    ));
+    let enrolment = code(&server, &secret);
+    let done = admin::complete_invite(&server.state, &token, "password-1", &secret, &enrolment)
+        .await
+        .unwrap();
+    assert!(done.has_password && done.has_totp);
+    // The enrolment code is used up: it can't sign in.
+    let newbie = TestUser {
+        id: user.id,
+        username: "newbie".into(),
+        password: "password-1".into(),
+        totp_secret: secret.clone(),
+    };
+    let mut req = common::sign_in_request(&server, &newbie);
+    req.totp = enrolment;
+    let resp = client()
+        .post(server.api("/auth/signin"))
+        .json(&req)
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    assert!(matches!(
+        admin::complete_invite(
+            &server.state,
+            &token,
+            "password-1",
+            &secret,
+            &code(&server, &secret)
+        )
+        .await,
+        Err(AdminError::InvalidLink)
+    ));
+    assert!(matches!(
+        admin::invite_target(&server.state, &token).await,
+        Err(AdminError::InvalidLink)
+    ));
+    sign_in(
+        &server,
+        &TestUser {
+            id: user.id,
+            username: "newbie".into(),
+            password: "password-1".into(),
+            totp_secret: secret,
+        },
+    )
+    .await;
+}
+
+#[tokio::test]
+async fn invites_expire_after_seven_days() {
+    let server = TestServer::start().await;
+    let (_, link) = admin::create_user(&server.state, "late", false)
+        .await
+        .unwrap();
+    server.clock.advance(INVITE_TTL_SECS);
+    let secret = TotpSecret::generate();
+    let result = admin::complete_invite(
+        &server.state,
+        token_of(&link.url),
+        "password-1",
+        &secret,
+        &code(&server, &secret),
+    )
+    .await;
+    assert!(matches!(result, Err(AdminError::InvalidLink)));
+    assert!(matches!(
+        admin::create_user(&server.state, "LATE", false).await,
+        Err(AdminError::Store(StoreError::UsernameTaken))
+    ));
+}
+
+#[tokio::test]
+async fn reissuing_an_invite_clears_credentials_and_signs_out() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let session = sign_in(&server, &ada).await;
+    let link = admin::reissue_invite(&server.state, ada.id).await.unwrap();
+    let resp = client()
+        .post(server.api("/auth/refresh"))
+        .json(&serde_json::json!({ "refresh": session.refresh }))
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 401, ErrorCode::DeviceRevoked).await;
+    let resp = client()
+        .post(server.api("/auth/signin"))
+        .json(&common::sign_in_request(&server, &ada))
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    let user = admin::invite_target(&server.state, token_of(&link.url))
+        .await
+        .unwrap();
+    assert!(!user.has_password && !user.has_totp);
+    assert!(matches!(
+        admin::reissue_invite(&server.state, Uuid::new_v4()).await,
+        Err(AdminError::NoSuchUser)
+    ));
+}
+
+#[tokio::test]
+async fn the_last_admin_is_protected() {
+    let server = TestServer::start().await;
+    let root = server.add_admin("root", "password-1").await;
+    let ada = server.add_user("ada", "password-2").await;
+    for result in [
+        admin::set_admin(&server.state, root.id, false).await,
+        admin::set_disabled(&server.state, root.id, true).await,
+        admin::delete_user(&server.state, root.id, VaultDisposition::Keep).await,
+    ] {
+        assert!(matches!(result, Err(AdminError::LastAdmin)), "{result:?}");
+    }
+    admin::set_admin(&server.state, ada.id, true).await.unwrap();
+    admin::set_admin(&server.state, root.id, false)
+        .await
+        .unwrap();
+    assert!(matches!(
+        admin::set_admin(&server.state, ada.id, false).await,
+        Err(AdminError::LastAdmin)
+    ));
+    let users = admin::list_users(&server.state).await.unwrap();
+    let flags: Vec<(&str, bool)> = users
+        .iter()
+        .map(|u| (u.user.username.as_str(), u.user.is_admin))
+        .collect();
+    assert_eq!(flags, [("ada", true), ("root", false)]);
+}
+
+#[tokio::test]
+async fn disabled_admins_dont_count_as_the_last_admin() {
+    let server = TestServer::start().await;
+    let root = server.add_admin("root", "password-1").await;
+    let spare = server.add_admin("spare", "password-2").await;
+    admin::set_disabled(&server.state, spare.id, true)
+        .await
+        .unwrap();
+    // root is the only admin who can sign in.
+    for result in [
+        admin::set_admin(&server.state, root.id, false).await,
+        admin::set_disabled(&server.state, root.id, true).await,
+        admin::delete_user(&server.state, root.id, VaultDisposition::Keep).await,
+    ] {
+        assert!(matches!(result, Err(AdminError::LastAdmin)), "{result:?}");
+    }
+    // The disabled one can go.
+    admin::delete_user(&server.state, spare.id, VaultDisposition::Keep)
+        .await
+        .unwrap();
+}
+
+#[tokio::test]
+async fn reset_admin_re_enables_and_signs_out_the_old_devices() {
+    let server = TestServer::start().await;
+    let root = server.add_admin("root", "password-1").await;
+    let session = sign_in(&server, &root).await;
+    let mut stream = open_stream(&server, &session).await;
+    // Disabled directly (the services refuse to disable the last admin).
+    server
+        .state
+        .db()
+        .run_blocking(|conn| halo_server::store::set_disabled(conn, root.id, true))
+        .unwrap();
+    let link = admin::reset_admin_link(&server.state, "root")
+        .await
+        .unwrap();
+    let secret = TotpSecret::generate();
+    let enrolment = code(&server, &secret);
+    let user = admin::complete_setup(
+        &server.state,
+        token_of(&link.url),
+        None,
+        "password-new",
+        &secret,
+        &enrolment,
+    )
+    .await
+    .unwrap();
+    assert!(user.is_admin && !user.disabled);
+    // The code that confirmed the new secret can't sign in afterwards.
+    let renewed = TestUser {
+        password: "password-new".into(),
+        totp_secret: secret.clone(),
+        ..root.clone()
+    };
+    let mut req = common::sign_in_request(&server, &renewed);
+    req.totp = enrolment;
+    let resp = client()
+        .post(server.api("/auth/signin"))
+        .json(&req)
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    assert_eq!(
+        next_event(&mut stream).await,
+        Some(StreamEvent::SignedOut {
+            signed_out: SignOutReason::Revoked
+        })
+    );
+    let resp = client()
+        .post(server.api("/auth/refresh"))
+        .json(&serde_json::json!({ "refresh": session.refresh }))
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 401, ErrorCode::DeviceRevoked).await;
+    sign_in(
+        &server,
+        &TestUser {
+            password: "password-new".into(),
+            totp_secret: secret,
+            ..root
+        },
+    )
+    .await;
+}
+
+#[tokio::test]
+async fn a_reset_link_stops_working_if_the_user_is_demoted() {
+    let server = TestServer::start().await;
+    server.add_admin("root", "password-1").await;
+    let other = server.add_admin("other", "password-2").await;
+    let link = admin::reset_admin_link(&server.state, "other")
+        .await
+        .unwrap();
+    admin::set_admin(&server.state, other.id, false)
+        .await
+        .unwrap();
+    assert!(matches!(
+        admin::check_setup_token(&server.state, token_of(&link.url)).await,
+        Err(AdminError::InvalidLink)
+    ));
+}
+
+#[tokio::test]
+async fn disabling_and_deleting_sign_out_open_streams() {
+    let server = TestServer::start().await;
+    server.add_admin("root", "password-1").await;
+    let ada = server.add_user("ada", "password-2").await;
+    let session = sign_in(&server, &ada).await;
+    let mut stream = open_stream(&server, &session).await;
+    admin::set_disabled(&server.state, ada.id, true)
+        .await
+        .unwrap();
+    assert_eq!(
+        next_event(&mut stream).await,
+        Some(StreamEvent::SignedOut {
+            signed_out: SignOutReason::Disabled
+        })
+    );
+    assert_eq!(next_event(&mut stream).await, None, "closed");
+    admin::set_disabled(&server.state, ada.id, false)
+        .await
+        .unwrap();
+    let session = sign_in(&server, &ada).await;
+    let mut stream = open_stream(&server, &session).await;
+    admin::delete_user(&server.state, ada.id, VaultDisposition::Delete)
+        .await
+        .unwrap();
+    assert_eq!(
+        next_event(&mut stream).await,
+        Some(StreamEvent::SignedOut {
+            signed_out: SignOutReason::Deleted
+        })
+    );
+    assert_eq!(next_event(&mut stream).await, None, "closed");
+}
+
+type Socket =
+    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
+
+/// Opens `/stream` with the session's access token and waits for `ready`.
+async fn open_stream(server: &TestServer, session: &SignInResponse) -> Socket {
+    use futures_util::SinkExt;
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
+/// The next text message as an event, skipping pings; `None` once closed.
+async fn next_event(socket: &mut Socket) -> Option<StreamEvent> {
+    use futures_util::StreamExt;
+    loop {
+        let message = tokio::time::timeout(std::time::Duration::from_secs(5), socket.next())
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
+#[tokio::test]
+async fn disabling_stops_tokens_and_enabling_restores_sign_in() {
+    let server = TestServer::start().await;
+    server.add_admin("root", "password-1").await;
+    let ada = server.add_user("ada", "password-2").await;
+    let session = sign_in(&server, &ada).await;
+    admin::set_disabled(&server.state, ada.id, true)
+        .await
+        .unwrap();
+    let resp = client()
+        .get(server.api("/vaults"))
+        .bearer_auth(&session.access)
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 401, ErrorCode::Unauthorized).await;
+    admin::set_disabled(&server.state, ada.id, false)
+        .await
+        .unwrap();
+    let resp = client()
+        .get(server.api("/vaults"))
+        .bearer_auth(&session.access)
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), 200);
+}
+
+#[tokio::test]
+async fn devices_are_listed_and_revoked() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let first = sign_in(&server, &ada).await;
+    let second = sign_in(&server, &ada).await;
+    let devices = admin::list_devices(&server.state).await.unwrap();
+    assert_eq!(devices.len(), 2);
+    assert!(devices.iter().all(|d| d.username == "ada"));
+    admin::revoke_device(&server.state, first.device_id)
+        .await
+        .unwrap();
+    let resp = client()
+        .get(server.api("/vaults"))
+        .bearer_auth(&first.access)
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 401, ErrorCode::Unauthorized).await;
+    assert!(matches!(
+        admin::revoke_device(&server.state, Uuid::new_v4()).await,
+        Err(AdminError::NoSuchDevice)
+    ));
+    assert_eq!(admin::sign_out_all(&server.state, ada.id).await.unwrap(), 1);
+    let resp = client()
+        .get(server.api("/vaults"))
+        .bearer_auth(&second.access)
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 401, ErrorCode::Unauthorized).await;
+    let users = admin::list_users(&server.state).await.unwrap();
+    assert_eq!(users[0].live_devices, 0);
+}
+
+#[tokio::test]
+async fn deleting_a_user_deletes_or_keeps_their_vaults() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let bob = server.add_user("bob", "password-2").await;
+    let ada_session = sign_in(&server, &ada).await;
+    let bob_session = sign_in(&server, &bob).await;
+    let ada_vault = new_vault(&server, &ada_session).await;
+    let bob_vault = new_vault(&server, &bob_session).await;
+    let summary = admin::list_users(&server.state).await.unwrap();
+    assert_eq!(summary[0].owned_vaults, 1);
+
+    admin::delete_user(&server.state, ada.id, VaultDisposition::Delete)
+        .await
+        .unwrap();
+    admin::delete_user(&server.state, bob.id, VaultDisposition::Keep)
+        .await
+        .unwrap();
+    let vaults = admin::list_vaults(&server.state).await.unwrap();
+    assert_eq!(vaults.len(), 1);
+    assert_eq!(vaults[0].id, bob_vault);
+    assert_eq!(vaults[0].owner_username, None);
+    assert_ne!(vaults[0].id, ada_vault);
+    assert!(admin::list_users(&server.state).await.unwrap().is_empty());
+    assert!(matches!(
+        admin::delete_user(&server.state, ada.id, VaultDisposition::Keep).await,
+        Err(AdminError::NoSuchUser)
+    ));
+}
+
+#[tokio::test]
+async fn vaults_are_listed_with_sizes_and_deleted() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    let session = sign_in(&server, &ada).await;
+    let vault = new_vault(&server, &session).await;
+    let resp = client()
+        .post(server.api(&format!("/vaults/{vault}/records")))
+        .bearer_auth(&session.access)
+        .json(&serde_json::json!({ "records": [
+            { "id": "a", "rtype": "host", "schema": 1, "base_seq": 0, "envelope": "AQIDBA" }
+        ]}))
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), 200);
+    let stats = admin::list_vaults(&server.state).await.unwrap();
+    assert_eq!(stats[0].owner_username.as_deref(), Some("ada"));
+    assert_eq!((stats[0].record_count, stats[0].size_bytes), (1, 4));
+    assert_eq!(stats[0].last_change, Some(server.state.now()));
+    admin::delete_vault(&server.state, vault).await.unwrap();
+    assert!(admin::list_vaults(&server.state).await.unwrap().is_empty());
+    assert!(matches!(
+        admin::delete_vault(&server.state, vault).await,
+        Err(AdminError::NoSuchVault)
+    ));
+}
+
+#[tokio::test]
+async fn session_settings_reach_new_tokens() {
+    let server = TestServer::start().await;
+    let ada = server.add_user("ada", "password-1").await;
+    assert_eq!(
+        admin::get_settings(&server.state).await.unwrap(),
+        ServerSettings::default()
+    );
+    let settings = ServerSettings {
+        access_ttl_secs: 300,
+        idle_limit_days: Some(7),
+        passphrase_every_days: Some(30),
+    };
+    admin::set_settings(&server.state, settings).await.unwrap();
+    let session = sign_in(&server, &ada).await;
+    assert_eq!(session.expires_at, server.state.now() + 300);
+    assert_eq!(session.settings.passphrase_every_days, Some(30));
+    assert_eq!(session.settings.idle_limit_days, Some(7));
+    let bad = ServerSettings {
+        access_ttl_secs: 10,
+        ..settings
+    };
+    assert!(matches!(
+        admin::set_settings(&server.state, bad).await,
+        Err(AdminError::Store(StoreError::InvalidSetting(_)))
+    ));
+}
+
+#[tokio::test]
+async fn first_run_setup_creates_the_first_admin_once() {
+    let server = TestServer::start_with_config(URL).await;
+    let first = admin::ensure_setup_link(&server.state)
+        .await
+        .unwrap()
+        .unwrap();
+    let second = admin::ensure_setup_link(&server.state)
+        .await
+        .unwrap()
+        .unwrap();
+    assert!(second
+        .url
+        .starts_with("https://halo.example.com/admin/setup?token="));
+    // Each start replaces the previous link.
+    assert!(matches!(
+        admin::check_setup_token(&server.state, token_of(&first.url)).await,
+        Err(AdminError::InvalidLink)
+    ));
+    let token = token_of(&second.url).to_string();
+    assert_eq!(
+        admin::check_setup_token(&server.state, &token)
+            .await
+            .unwrap(),
+        SetupTarget::FirstAdmin
+    );
+    let secret = TotpSecret::generate();
+    assert!(matches!(
+        admin::complete_setup(
+            &server.state,
+            &token,
+            None,
+            "password-1",
+            &secret,
+            &code(&server, &secret)
+        )
+        .await,
+        Err(AdminError::UsernameRequired)
+    ));
+    let root = admin::complete_setup(
+        &server.state,
+        &token,
+        Some("root"),
+        "password-1",
+        &secret,
+        &code(&server, &secret),
+    )
+    .await
+    .unwrap();
+    assert!(root.is_admin && root.has_totp);
+    assert!(matches!(
+        admin::check_setup_token(&server.state, &token).await,
+        Err(AdminError::InvalidLink)
+    ));
+    assert!(admin::ensure_setup_link(&server.state)
+        .await
+        .unwrap()
+        .is_none());
+}
+
+#[tokio::test]
+async fn reset_admin_links_reset_password_and_totp() {
+    let server = TestServer::start().await;
+    let root = server.add_admin("root", "password-1").await;
+    server.add_user("ada", "password-2").await;
+    assert!(matches!(
+        admin::reset_admin_link(&server.state, "ada").await,
+        Err(AdminError::NotAdmin(_))
+    ));
+    assert!(matches!(
+        admin::reset_admin_link(&server.state, "ghost").await,
+        Err(AdminError::NoSuchUser)
+    ));
+    let link = admin::reset_admin_link(&server.state, "ROOT")
+        .await
+        .unwrap();
+    assert_eq!(link.expires_at, Some(server.state.now() + 24 * 3600));
+    let token = token_of(&link.url).to_string();
+    assert_eq!(
+        admin::check_setup_token(&server.state, &token)
+            .await
+            .unwrap(),
+        SetupTarget::ResetAdmin {
+            user_id: root.id,
+            username: "root".into()
+        }
+    );
+    let secret = TotpSecret::generate();
+    admin::complete_setup(
+        &server.state,
+        &token,
+        None,
+        "password-new",
+        &secret,
+        &code(&server, &secret),
+    )
+    .await
+    .unwrap();
+    let renewed = TestUser {
+        password: "password-new".into(),
+        totp_secret: secret,
+        ..root
+    };
+    sign_in(&server, &renewed).await;
+    let expired = admin::reset_admin_link(&server.state, "root")
+        .await
+        .unwrap();
+    server.clock.advance(24 * 3600);
+    assert!(matches!(
+        admin::check_setup_token(&server.state, token_of(&expired.url)).await,
+        Err(AdminError::InvalidLink)
+    ));
+}
+
+#[tokio::test]
+async fn the_first_admins_enrolment_code_cannot_sign_in() {
+    let server = TestServer::start().await;
+    let link = admin::ensure_setup_link(&server.state)
+        .await
+        .unwrap()
+        .unwrap();
+    let secret = TotpSecret::generate();
+    let enrolment = code(&server, &secret);
+    let root = admin::complete_setup(
+        &server.state,
+        token_of(&link.url),
+        Some("root"),
+        "password-1",
+        &secret,
+        &enrolment,
+    )
+    .await
+    .unwrap();
+    let root = TestUser {
+        id: root.id,
+        username: "root".into(),
+        password: "password-1".into(),
+        totp_secret: secret,
+    };
+    let mut req = common::sign_in_request(&server, &root);
+    req.totp = enrolment;
+    let resp = client()
+        .post(server.api("/auth/signin"))
+        .json(&req)
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    // The next code works.
+    sign_in(&server, &root).await;
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A crates/server/src/admin.rs crates/server/src/lib.rs crates/server/tests/admin.rs
git commit -m "$(cat <<'MSG'
feat(server): add admin services for the web admin and CLI

Users and invites (create, re-issue, complete with password and a
confirmed TOTP secret), disable/enable, admin flag and delete with the
last-admin rule, delete-or-keep owned vaults, devices list/revoke,
vault stats and delete, session settings, the first-run setup link and
reset-admin links. Changes that affect open streams poke the hub.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```


### Task 8: feat(server): add the halo-server binary, CLI and backups

**Files:**
- Modify: `Cargo.lock`
- Modify: `Cargo.toml`
- Modify: `crates/server/Cargo.toml`
- Modify: `crates/server/src/admin.rs`
- Create: `crates/server/src/backup.rs`
- Create: `crates/server/src/cli.rs`
- Modify: `crates/server/src/lib.rs`
- Modify: `crates/server/src/main.rs`
- Modify: `crates/server/src/serve.rs`
- Create: `crates/server/src/tls.rs`
- Create: `crates/server/tests/server_run.rs`

**Interfaces:**
- Consumes: everything above. New workspace deps chrono 0.4 (clock, std; already in lock), tracing-subscriber 0.3 (fmt, std; new), tokio-rustls 0.26 (ring, tls12, logging; already in lock) and tokio feature signal; dev deps rcgen 0.13 and halo-tls. Produces backup::{BackupInfo{path, size, created_at}, backup_to(&Db, &Path) -> Result<u64, StoreError> (online backup, temp file + rename), backup_into(&Db, dir, now, keep) -> BackupInfo, prune(dir, keep), last_backup(dir) -> Option<BackupInfo>, file_name(NaiveDateTime) (halo-YYYYMMDD-HHMMSS.db), next_run(NaiveDateTime, hour), nightly(AppState)}; admin::{backup_now(state) -> BackupInfo, last_backup(state) -> Option<BackupInfo>} and AdminError::Backup(String); tls::{load_config(cert, key) -> Arc<rustls::ServerConfig>, TlsListener::new(TcpListener, config) implementing axum::serve::Listener}; serve::{ServeError, serve_on, serve_tls_on, open_state(&DataDir) -> AppState (config load-or-create, Db::open, SystemClock, PasswordParams::DEFAULT, PING_INTERVAL), run(AppState, extra: Router<AppState>, shutdown) (logs the setup link while no admin exists, spawns nightly backups, plain or TLS by config), shutdown_signal()}; cli::{parse(args, env HALO_DATA) -> Invocation{command, data_dir}, Command{Serve, Backup(PathBuf), ResetAdmin(String), Version, Help}, run(Invocation), USAGE, DEFAULT_DATA_DIR "/data"}; main.rs (tracing fmt at INFO, exit 2 on usage errors). After review: backup_to removes a stale <dest>.partial, creates the copy 0600, copies in one sqlite3_backup_step(-1) (finishes under steady writes; Busy/Locked retried after 50 ms) and renames; backup_into makes <data>/backups 0700.

**Tests:** 5 unit tests (next_run is today or tomorrow at the hour; backup names sort by time; backups are readable consistent copies, a same-second twin gets a suffix and sorts newest, pruning keeps the newest N, no .partial file is left; CLI parsing of commands, --data / --data= / HALO_DATA precedence and every usage error) and 4 integration tests: serve::run on a data dir answers /healthz with Halo-Api, issues exactly one first-run setup token and stops cleanly on shutdown; with tls_cert/tls_key from rcgen it serves HTTPS (HTTP/1.1 200 with the header through halo-tls); cli backup writes a copy, reset-admin creates a reset token and fails for unknown users, version runs; backup_now writes into backups/, prunes to backup_keep and last_backup reports the newest. After review: 6 unit tests and 4 integration tests (1199 total). New: a_backup_finishes_while_writes_keep_coming (a 4 MiB+ database backed up while another thread inserts continuously); the backup test also checks a stale .partial is replaced and modes 0600 (files) / 0700 (backups dir) on Unix.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index ce17922..4353da4 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1789,11 +1789,14 @@ name = "halo-server"
 version = "0.1.0"
 dependencies = [
  "axum",
+ "chrono",
  "futures-util",
  "halo-server",
  "halo-server-api",
  "halo-server-auth",
+ "halo-tls",
  "ipnet",
+ "rcgen",
  "reqwest",
  "rusqlite",
  "serde",
@@ -1801,9 +1804,11 @@ dependencies = [
  "tempfile",
  "thiserror 2.0.21",
  "tokio",
+ "tokio-rustls",
  "tokio-tungstenite",
  "toml",
  "tracing",
+ "tracing-subscriber",
  "uuid",
 ]
 
@@ -2939,6 +2944,12 @@ dependencies = [
  "rand_core 0.10.1",
 ]
 
+[[package]]
+name = "lazy_static"
+version = "1.5.1"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "20870f649af7073d53e38067b2a84312175d56ea15217e1b15bc83506ec50afb"
+
 [[package]]
 name = "libc"
 version = "0.2.191"
@@ -4471,12 +4482,31 @@ dependencies = [
  "sponge-cursor",
 ]
 
+[[package]]
+name = "sharded-slab"
+version = "0.1.7"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "f40ca3c46823713e0d4209592e8d6e826aa57e928f09752619fc696c499637f6"
+dependencies = [
+ "lazy_static",
+]
+
 [[package]]
 name = "shlex"
 version = "2.0.1"
 source = "registry+https://github.com/rust-lang/crates.io-index"
 checksum = "f8fadd59c855ef2080decdef8ff161eb6661b86933c9d82e5ba29dc602a55aba"
 
+[[package]]
+name = "signal-hook-registry"
+version = "1.4.8"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "c4db69cba1110affc0e9f7bcd48bbf87b3f4fc7c61fc9155afd4c469eb3d6c1b"
+dependencies = [
+ "errno",
+ "libc",
+]
+
 [[package]]
 name = "signature"
 version = "3.0.0"
@@ -4836,6 +4866,15 @@ dependencies = [
  "syn 3.0.9",
 ]
 
+[[package]]
+name = "thread_local"
+version = "1.1.10"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "1ad99c4c6d32803332c548b1af0540b357b3f5fc0be8f6c6bfe8b2e6ae784070"
+dependencies = [
+ "cfg-if",
+]
+
 [[package]]
 name = "time"
 version = "0.3.55"
@@ -4914,6 +4953,7 @@ dependencies = [
  "libc",
  "mio",
  "pin-project-lite",
+ "signal-hook-registry",
  "socket2",
  "tokio-macros",
  "windows-sys 0.61.2",
@@ -5094,6 +5134,17 @@ dependencies = [
  "once_cell",
 ]
 
+[[package]]
+name = "tracing-subscriber"
+version = "0.3.23"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "cb7f578e5945fb242538965c2d0b04418d38ec25c79d160cd279bf0731c8d319"
+dependencies = [
+ "sharded-slab",
+ "thread_local",
+ "tracing-core",
+]
+
 [[package]]
 name = "try-lock"
 version = "0.2.5"
diff --git a/Cargo.toml b/Cargo.toml
index 01745f9..cf3e9df 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -90,6 +90,10 @@ tracing = "0.1"
 reqwest = { version = "0.12", default-features = false, features = ["json"] }
 tokio-tungstenite = { version = "0.29", default-features = false, features = ["connect"] }
 futures-util = { version = "0.3", default-features = false, features = ["sink", "std"] }
+chrono = { version = "0.4", default-features = false, features = ["clock", "std"] }
+tracing-subscriber = { version = "0.3", default-features = false, features = ["fmt", "std"] }
+tokio-rustls = { version = "0.26", default-features = false, features = ["ring", "tls12", "logging"] }
+rcgen = { version = "0.13", default-features = false, features = ["ring", "pem"] }
 
 # Start with focused safety checks; expand documentation lints as APIs are documented.
 # Keep warnings-as-errors in CI, so compiler updates do not break downstream users.
diff --git a/crates/server/Cargo.toml b/crates/server/Cargo.toml
index a241569..244f846 100644
--- a/crates/server/Cargo.toml
+++ b/crates/server/Cargo.toml
@@ -21,11 +21,14 @@ serde_json.workspace = true
 uuid.workspace = true
 thiserror.workspace = true
 rusqlite.workspace = true
-tokio.workspace = true
 toml.workspace = true
 ipnet.workspace = true
 axum.workspace = true
 tracing.workspace = true
+tracing-subscriber.workspace = true
+chrono.workspace = true
+tokio = { workspace = true, features = ["signal"] }
+tokio-rustls.workspace = true
 tempfile = { workspace = true, optional = true }
 
 [features]
@@ -39,6 +42,8 @@ tempfile.workspace = true
 reqwest.workspace = true
 tokio-tungstenite.workspace = true
 futures-util.workspace = true
+rcgen.workspace = true
+halo-tls.workspace = true
 
 [lints]
 workspace = true
diff --git a/crates/server/src/admin.rs b/crates/server/src/admin.rs
index e4794f6..5761ff6 100644
--- a/crates/server/src/admin.rs
+++ b/crates/server/src/admin.rs
@@ -16,6 +16,7 @@ use halo_server_auth::{
 use rusqlite::{Connection, Transaction, TransactionBehavior};
 use uuid::Uuid;
 
+use crate::backup::{self, BackupInfo};
 use crate::store::{self, Device, ServerSettings, User, VaultStats};
 use crate::{AppState, StoreError};
 
@@ -50,6 +51,8 @@ pub enum AdminError {
     UsernameRequired,
     #[error("password hashing failed")]
     Hash,
+    #[error("backup failed: {0}")]
+    Backup(String),
 }
 
 impl From<AuthError> for AdminError {
@@ -598,3 +601,27 @@ pub async fn complete_invite(
     })
     .await
 }
+
+/// "Back up now": writes a backup into `<data>/backups` and prunes to
+/// `backup_keep`, like the nightly run.
+pub async fn backup_now(state: &AppState) -> Result<BackupInfo, AdminError> {
+    let (db, dir, now, keep) = (
+        state.db().clone(),
+        state.data_dir().backups_dir(),
+        state.now(),
+        state.config().backup_keep as usize,
+    );
+    tokio::task::spawn_blocking(move || backup::backup_into(&db, &dir, now, keep))
+        .await
+        .map_err(|e| AdminError::Backup(e.to_string()))?
+        .map_err(|e| AdminError::Backup(e.to_string()))
+}
+
+/// The newest backup in `<data>/backups` (nightly or manual), if any.
+pub async fn last_backup(state: &AppState) -> Result<Option<BackupInfo>, AdminError> {
+    let dir = state.data_dir().backups_dir();
+    tokio::task::spawn_blocking(move || backup::last_backup(&dir))
+        .await
+        .map_err(|e| AdminError::Backup(e.to_string()))?
+        .map_err(|e| AdminError::Backup(e.to_string()))
+}
diff --git a/crates/server/src/backup.rs b/crates/server/src/backup.rs
new file mode 100644
index 0000000..db38761
--- /dev/null
+++ b/crates/server/src/backup.rs
@@ -0,0 +1,325 @@
+//! Consistent SQLite online backups: on demand (`halo-server backup <path>`,
+//! "Back up now") and nightly into `<data>/backups`, keeping the newest
+//! `backup_keep`.
+//!
+//! Backups hold password hashes and TOTP secrets in the clear, so files are
+//! created owner-only (0600) and `<data>/backups` is 0700.
+
+use std::path::{Path, PathBuf};
+use std::time::Duration;
+
+use chrono::{Local, NaiveDateTime, TimeZone};
+use rusqlite::backup::{Backup, StepResult};
+use rusqlite::Connection;
+
+use crate::{AppState, Db, StoreError};
+
+const PREFIX: &str = "halo-";
+const SUFFIX: &str = ".db";
+
+/// One backup file.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct BackupInfo {
+    pub path: PathBuf,
+    pub size: u64,
+    /// Unix seconds, from the file's modification time.
+    pub created_at: i64,
+}
+
+/// Copies the live database to `dest` with SQLite's online backup API,
+/// through a temporary `<dest>.partial` (an older one left by a crash is
+/// replaced) renamed into place. The copy is taken in one step, a consistent
+/// snapshot that writers can't restart (WAL readers don't block them).
+/// Returns the size in bytes.
+pub fn backup_to(db: &Db, dest: &Path) -> Result<u64, StoreError> {
+    let partial = dest.with_extension("partial");
+    match std::fs::remove_file(&partial) {
+        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
+        _ => {}
+    }
+    create_private(&partial)?;
+    let copied = db.run_blocking(|conn| -> Result<(), StoreError> {
+        let mut out = Connection::open(&partial)?;
+        let backup = Backup::new(conn, &mut out)?;
+        loop {
+            match backup.step(-1)? {
+                StepResult::Done => return Ok(()),
+                // Retry: a lock was briefly unavailable.
+                _ => std::thread::sleep(Duration::from_millis(50)),
+            }
+        }
+    });
+    if let Err(e) = copied {
+        let _ = std::fs::remove_file(&partial);
+        return Err(e);
+    }
+    std::fs::rename(&partial, dest)?;
+    Ok(std::fs::metadata(dest)?.len())
+}
+
+/// An empty file only the owner can read and write.
+fn create_private(path: &Path) -> std::io::Result<()> {
+    let mut options = std::fs::OpenOptions::new();
+    options.write(true).create_new(true);
+    #[cfg(unix)]
+    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
+    options.open(path).map(drop)
+}
+
+/// Creates `dir` (owner-only on Unix) if needed.
+fn create_private_dir(dir: &Path) -> std::io::Result<()> {
+    std::fs::create_dir_all(dir)?;
+    #[cfg(unix)]
+    std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
+    Ok(())
+}
+
+/// `halo-YYYYMMDD-HHMMSS.db` for a local time: names sort by age.
+pub fn file_name(at: NaiveDateTime) -> String {
+    format!("{PREFIX}{}{SUFFIX}", at.format("%Y%m%d-%H%M%S"))
+}
+
+fn is_backup_name(name: &str) -> bool {
+    name.starts_with(PREFIX) && name.ends_with(SUFFIX)
+}
+
+/// Backup files in `dir`, oldest first.
+fn backups_in(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
+    let mut files: Vec<PathBuf> = match std::fs::read_dir(dir) {
+        Ok(entries) => entries
+            .filter_map(Result::ok)
+            .map(|e| e.path())
+            .filter(|p| {
+                p.file_name()
+                    .and_then(|n| n.to_str())
+                    .is_some_and(is_backup_name)
+            })
+            .collect(),
+        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
+        Err(e) => return Err(e),
+    };
+    // By stem, so `…-030000` sorts before its same-second twin `…-030000-1`.
+    files.sort_by_key(|p| p.file_stem().map(|s| s.to_os_string()));
+    Ok(files)
+}
+
+/// Deletes all but the newest `keep` backups; returns what it removed.
+pub fn prune(dir: &Path, keep: usize) -> std::io::Result<Vec<PathBuf>> {
+    let files = backups_in(dir)?;
+    let excess = files.len().saturating_sub(keep);
+    let removed: Vec<PathBuf> = files.into_iter().take(excess).collect();
+    for path in &removed {
+        std::fs::remove_file(path)?;
+    }
+    Ok(removed)
+}
+
+/// The newest backup in `dir`, if any.
+pub fn last_backup(dir: &Path) -> std::io::Result<Option<BackupInfo>> {
+    let Some(path) = backups_in(dir)?.pop() else {
+        return Ok(None);
+    };
+    let meta = std::fs::metadata(&path)?;
+    let created_at = meta
+        .modified()
+        .ok()
+        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
+        .and_then(|d| i64::try_from(d.as_secs()).ok())
+        .unwrap_or(0);
+    Ok(Some(BackupInfo {
+        path,
+        size: meta.len(),
+        created_at,
+    }))
+}
+
+/// Writes a new backup into `dir` named for local time `now`, then prunes to `keep`.
+pub fn backup_into(db: &Db, dir: &Path, now: i64, keep: usize) -> Result<BackupInfo, StoreError> {
+    create_private_dir(dir)?;
+    let local = Local
+        .timestamp_opt(now, 0)
+        .single()
+        .map(|t| t.naive_local())
+        .unwrap_or_default();
+    let mut path = dir.join(file_name(local));
+    let mut n = 1;
+    while path.exists() {
+        path = dir.join(format!(
+            "{}-{n}{SUFFIX}",
+            file_name(local).trim_end_matches(SUFFIX)
+        ));
+        n += 1;
+    }
+    let size = backup_to(db, &path)?;
+    prune(dir, keep)?;
+    Ok(BackupInfo {
+        path,
+        size,
+        created_at: now,
+    })
+}
+
+/// The next `hour:00` strictly after `now` (local wall-clock time).
+pub fn next_run(now: NaiveDateTime, hour: u8) -> NaiveDateTime {
+    let today = now
+        .date()
+        .and_hms_opt(u32::from(hour.min(23)), 0, 0)
+        .unwrap_or(now);
+    if today > now {
+        today
+    } else {
+        today + chrono::Duration::days(1)
+    }
+}
+
+/// How long to sleep from the real local time until the next backup.
+fn until_next(hour: u8) -> Duration {
+    let now = Local::now();
+    let next = next_run(now.naive_local(), hour);
+    let at = Local
+        .from_local_datetime(&next)
+        .earliest()
+        // A DST gap swallowed the hour: run an hour later.
+        .unwrap_or_else(|| now + chrono::Duration::hours(1));
+    (at - now).to_std().unwrap_or(Duration::from_secs(60))
+}
+
+/// Runs forever: a backup every night at `backup_hour`, keeping `backup_keep`.
+pub async fn nightly(state: AppState) {
+    let (hour, keep) = (
+        state.config().backup_hour,
+        state.config().backup_keep as usize,
+    );
+    loop {
+        tokio::time::sleep(until_next(hour)).await;
+        let (db, dir, now) = (
+            state.db().clone(),
+            state.data_dir().backups_dir(),
+            state.now(),
+        );
+        let result = tokio::task::spawn_blocking(move || backup_into(&db, &dir, now, keep)).await;
+        match result {
+            Ok(Ok(info)) => {
+                tracing::info!(path = %info.path.display(), size = info.size, "nightly backup written")
+            }
+            Ok(Err(e)) => tracing::error!("nightly backup failed: {e}"),
+            Err(e) => tracing::error!("nightly backup task failed: {e}"),
+        }
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use chrono::NaiveDate;
+
+    fn at(d: u32, h: u32, m: u32) -> NaiveDateTime {
+        NaiveDate::from_ymd_opt(2026, 11, d)
+            .unwrap()
+            .and_hms_opt(h, m, 0)
+            .unwrap()
+    }
+
+    #[test]
+    fn next_run_is_today_or_tomorrow_at_the_hour() {
+        assert_eq!(next_run(at(8, 1, 30), 3), at(8, 3, 0));
+        assert_eq!(next_run(at(8, 3, 0), 3), at(9, 3, 0));
+        assert_eq!(next_run(at(8, 23, 59), 3), at(9, 3, 0));
+        assert_eq!(next_run(at(8, 22, 0), 23), at(8, 23, 0));
+    }
+
+    #[test]
+    fn names_sort_by_time() {
+        assert_eq!(file_name(at(8, 3, 0)), "halo-20261108-030000.db");
+        assert!(file_name(at(8, 3, 0)) < file_name(at(9, 2, 0)));
+        assert!(is_backup_name("halo-20261108-030000-1.db"));
+        assert!(!is_backup_name("halo.db"));
+    }
+
+    #[test]
+    fn backups_are_consistent_copies_and_pruned() {
+        let dir = tempfile::tempdir().unwrap();
+        let db = Db::open(&dir.path().join("halo.db")).unwrap();
+        db.run_blocking(|conn| -> Result<(), StoreError> {
+            crate::store::create_user(conn, "ada", true, 0)?;
+            Ok(())
+        })
+        .unwrap();
+        let backups = dir.path().join("backups");
+        assert_eq!(last_backup(&backups).unwrap(), None);
+        let start = 1_800_000_000;
+        let mut written = Vec::new();
+        for i in 0..4 {
+            written.push(backup_into(&db, &backups, start + i * 86_400, 2).unwrap());
+        }
+        // Same second twice: a suffix keeps both.
+        let twin = backup_into(&db, &backups, start + 3 * 86_400, 3).unwrap();
+        assert_ne!(twin.path, written[3].path);
+        assert_eq!(last_backup(&backups).unwrap().unwrap().path, twin.path);
+        let left = backups_in(&backups).unwrap();
+        assert_eq!(left.len(), 3);
+        assert!(!written[0].path.exists() && !written[1].path.exists());
+        let last = last_backup(&backups).unwrap().unwrap();
+        assert!(last.size > 0);
+
+        let copy = Db::open(&written[3].path).unwrap();
+        let users = copy
+            .run_blocking(|conn| crate::store::list_users(conn))
+            .unwrap();
+        assert_eq!(users[0].username, "ada");
+        let manual = dir.path().join("manual.db");
+        // A crash left a partial file behind: it is replaced.
+        std::fs::write(manual.with_extension("partial"), b"junk").unwrap();
+        assert!(backup_to(&db, &manual).unwrap() > 0);
+        assert!(!manual.with_extension("partial").exists());
+        #[cfg(unix)]
+        {
+            use std::os::unix::fs::PermissionsExt;
+            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
+            assert_eq!(mode(&manual), 0o600);
+            assert_eq!(mode(&last.path), 0o600);
+            assert_eq!(mode(&backups), 0o700);
+        }
+    }
+
+    #[test]
+    fn a_backup_finishes_while_writes_keep_coming() {
+        let dir = tempfile::tempdir().unwrap();
+        let db = Db::open(&dir.path().join("halo.db")).unwrap();
+        db.run_blocking(|conn| -> Result<(), StoreError> {
+            conn.execute_batch("CREATE TABLE filler (id INTEGER PRIMARY KEY, body BLOB)")?;
+            for _ in 0..1000 {
+                conn.execute("INSERT INTO filler (body) VALUES (zeroblob(4096))", [])?;
+            }
+            Ok(())
+        })
+        .unwrap();
+        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
+        let writer = {
+            let (db, stop) = (db.clone(), stop.clone());
+            std::thread::spawn(move || {
+                let mut writes = 0u64;
+                while !stop.load(std::sync::atomic::Ordering::SeqCst) {
+                    db.run_blocking(|conn| -> Result<usize, StoreError> {
+                        Ok(conn.execute("INSERT INTO filler (body) VALUES (zeroblob(64))", [])?)
+                    })
+                    .unwrap();
+                    writes += 1;
+                }
+                writes
+            })
+        };
+        // Let the writer get going, then back up while it writes.
+        std::thread::sleep(Duration::from_millis(20));
+        let dest = dir.path().join("busy.db");
+        let size = backup_to(&db, &dest).unwrap();
+        stop.store(true, std::sync::atomic::Ordering::SeqCst);
+        assert!(writer.join().unwrap() > 0);
+        assert!(size > 4 * 1024 * 1024);
+        let copy = Connection::open(&dest).unwrap();
+        let rows: i64 = copy
+            .query_row("SELECT COUNT(*) FROM filler", [], |row| row.get(0))
+            .unwrap();
+        assert!(rows >= 1000);
+    }
+}
diff --git a/crates/server/src/cli.rs b/crates/server/src/cli.rs
new file mode 100644
index 0000000..4a09fa5
--- /dev/null
+++ b/crates/server/src/cli.rs
@@ -0,0 +1,175 @@
+//! `halo-server [--data <dir>] [serve | backup <path> | reset-admin <username> | version]`.
+
+use std::path::PathBuf;
+
+use crate::admin;
+use crate::serve::{self, ServeError};
+use crate::{backup, Config, DataDir, Db};
+
+/// Where data lives when neither `--data` nor `HALO_DATA` says otherwise.
+pub const DEFAULT_DATA_DIR: &str = "/data";
+
+pub const USAGE: &str =
+    "usage: halo-server [--data <dir>] [serve | backup <path> | reset-admin <username> | version]
+
+  serve                  run the server (default)
+  backup <path>          write a consistent copy of the database to <path>
+  reset-admin <username> print a link that resets that admin's password and TOTP
+  version                print the version
+
+The data directory (config.toml, halo.db, backups/) is --data, else $HALO_DATA, else /data.";
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub enum Command {
+    Serve,
+    Backup(PathBuf),
+    ResetAdmin(String),
+    Version,
+    Help,
+}
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct Invocation {
+    pub command: Command,
+    pub data_dir: DataDir,
+}
+
+/// Parses the arguments after the program name. `env_data` is `$HALO_DATA`.
+pub fn parse(
+    args: impl IntoIterator<Item = String>,
+    env_data: Option<String>,
+) -> Result<Invocation, String> {
+    let mut data = env_data.filter(|d| !d.is_empty()).map(PathBuf::from);
+    let mut words = Vec::new();
+    let mut args = args.into_iter();
+    while let Some(arg) = args.next() {
+        if let Some(dir) = arg.strip_prefix("--data=") {
+            data = Some(PathBuf::from(dir));
+            continue;
+        }
+        match arg.as_str() {
+            "--data" => {
+                data = Some(PathBuf::from(
+                    args.next().ok_or("--data needs a directory")?,
+                ));
+            }
+            "-h" | "--help" => words.push("help".to_string()),
+            "-V" | "--version" => words.push("version".to_string()),
+            _ if arg.starts_with('-') => return Err(format!("unknown option {arg}")),
+            _ => words.push(arg),
+        }
+    }
+    let command = match words
+        .iter()
+        .map(String::as_str)
+        .collect::<Vec<_>>()
+        .as_slice()
+    {
+        [] | ["serve"] => Command::Serve,
+        ["backup", path] => Command::Backup(PathBuf::from(path)),
+        ["backup"] => return Err("backup needs a destination path".into()),
+        ["reset-admin", name] => Command::ResetAdmin((*name).to_string()),
+        ["reset-admin"] => return Err("reset-admin needs a username".into()),
+        ["version"] => Command::Version,
+        ["help"] => Command::Help,
+        other => return Err(format!("unknown command {:?}", other.join(" "))),
+    };
+    Ok(Invocation {
+        command,
+        data_dir: DataDir(data.unwrap_or_else(|| PathBuf::from(DEFAULT_DATA_DIR))),
+    })
+}
+
+/// Runs a parsed command. Text for the user goes to stdout.
+pub async fn run(invocation: Invocation) -> Result<(), ServeError> {
+    let data = invocation.data_dir;
+    match invocation.command {
+        Command::Help => println!("{USAGE}"),
+        Command::Version => println!(
+            "halo-server {} (API {})",
+            crate::VERSION,
+            halo_server_api::API_VERSION
+        ),
+        Command::Backup(dest) => {
+            let db = Db::open(&data.db_path())?;
+            let size = tokio::task::spawn_blocking(move || {
+                backup::backup_to(&db, &dest).map(|s| (s, dest))
+            })
+            .await
+            .map_err(|e| ServeError::Io(std::io::Error::other(e.to_string())))??;
+            println!("Backed up {} bytes to {}", size.0, size.1.display());
+        }
+        Command::ResetAdmin(username) => {
+            let config = Config::load_or_create(&data.0)?;
+            let db = Db::open(&data.db_path())?;
+            let now = crate::Clock::now(&crate::SystemClock);
+            let link = db
+                .run(move |conn| {
+                    admin::reset_admin_link_blocking(conn, &config.public_url, &username, now)
+                })
+                .await?;
+            println!(
+                "Open this link within 24 hours to reset the password and TOTP:\n{}",
+                link.url
+            );
+        }
+        Command::Serve => {
+            let state = serve::open_state(&data)?;
+            serve::run(state, axum::Router::new(), serve::shutdown_signal()).await?;
+        }
+    }
+    Ok(())
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    fn args(list: &[&str]) -> Vec<String> {
+        list.iter().map(|s| s.to_string()).collect()
+    }
+
+    #[test]
+    fn commands_and_data_dir() {
+        let inv = parse(args(&[]), None).unwrap();
+        assert_eq!(inv.command, Command::Serve);
+        assert_eq!(inv.data_dir, DataDir(PathBuf::from("/data")));
+        let inv = parse(args(&["backup", "/tmp/x.db"]), Some("/srv/halo".into())).unwrap();
+        assert_eq!(inv.command, Command::Backup(PathBuf::from("/tmp/x.db")));
+        assert_eq!(inv.data_dir, DataDir(PathBuf::from("/srv/halo")));
+        let inv = parse(
+            args(&["--data", "/a", "reset-admin", "root"]),
+            Some("/b".into()),
+        )
+        .unwrap();
+        assert_eq!(inv.command, Command::ResetAdmin("root".into()));
+        assert_eq!(inv.data_dir, DataDir(PathBuf::from("/a")));
+        let inv = parse(args(&["serve", "--data=/c"]), None).unwrap();
+        assert_eq!(
+            (inv.command, inv.data_dir),
+            (Command::Serve, DataDir(PathBuf::from("/c")))
+        );
+        assert_eq!(
+            parse(args(&["version"]), None).unwrap().command,
+            Command::Version
+        );
+        assert_eq!(
+            parse(args(&["--help"]), None).unwrap().command,
+            Command::Help
+        );
+    }
+
+    #[test]
+    fn mistakes_are_reported() {
+        for bad in [
+            &["backup"][..],
+            &["reset-admin"],
+            &["--data"],
+            &["frobnicate"],
+            &["serve", "extra"],
+            &["--verbose"],
+        ] {
+            assert!(parse(args(bad), None).is_err(), "{bad:?}");
+        }
+    }
+}
diff --git a/crates/server/src/lib.rs b/crates/server/src/lib.rs
index c7aa2a2..099b059 100644
--- a/crates/server/src/lib.rs
+++ b/crates/server/src/lib.rs
@@ -7,6 +7,8 @@
 
 pub mod admin;
 pub mod api;
+pub mod backup;
+pub mod cli;
 pub mod clock;
 pub mod config;
 pub mod db;
@@ -18,6 +20,7 @@ pub mod state;
 pub mod store;
 #[cfg(feature = "test-support")]
 pub mod testing;
+pub mod tls;
 
 pub use api::{app, app_with};
 pub use clock::{Clock, ManualClock, SystemClock};
diff --git a/crates/server/src/main.rs b/crates/server/src/main.rs
index 57427d2..03c32de 100644
--- a/crates/server/src/main.rs
+++ b/crates/server/src/main.rs
@@ -1,3 +1,24 @@
-fn main() {
-    println!("halo-server {}", halo_server::VERSION);
+use std::process::ExitCode;
+
+#[tokio::main]
+async fn main() -> ExitCode {
+    tracing_subscriber::fmt()
+        .with_max_level(tracing::Level::INFO)
+        .with_target(false)
+        .init();
+    let invocation =
+        match halo_server::cli::parse(std::env::args().skip(1), std::env::var("HALO_DATA").ok()) {
+            Ok(invocation) => invocation,
+            Err(message) => {
+                eprintln!("halo-server: {message}\n\n{}", halo_server::cli::USAGE);
+                return ExitCode::from(2);
+            }
+        };
+    match halo_server::cli::run(invocation).await {
+        Ok(()) => ExitCode::SUCCESS,
+        Err(e) => {
+            eprintln!("halo-server: {e}");
+            ExitCode::FAILURE
+        }
+    }
 }
diff --git a/crates/server/src/serve.rs b/crates/server/src/serve.rs
index fd475db..3c5f298 100644
--- a/crates/server/src/serve.rs
+++ b/crates/server/src/serve.rs
@@ -1,11 +1,42 @@
-//! Running the app on a listener.
+//! Running the server: `halo-server serve`.
 
 use std::future::Future;
 use std::net::SocketAddr;
+use std::sync::Arc;
 
+use axum::serve::ListenerExt;
 use axum::Router;
+use halo_server_auth::{AuthError, PasswordParams};
 use tokio::net::TcpListener;
 
+use crate::admin::{self, AdminError};
+use crate::api::stream::PING_INTERVAL;
+use crate::state::ServerParts;
+use crate::{
+    api, backup, tls, AppState, Config, ConfigError, DataDir, Db, StoreError, SystemClock,
+};
+
+#[derive(Debug, thiserror::Error)]
+pub enum ServeError {
+    #[error(transparent)]
+    Config(#[from] ConfigError),
+    #[error(transparent)]
+    Store(#[from] StoreError),
+    #[error(transparent)]
+    Admin(#[from] AdminError),
+    #[error(transparent)]
+    Auth(#[from] AuthError),
+    #[error("listening on {addr}: {source}")]
+    Listen {
+        addr: SocketAddr,
+        source: std::io::Error,
+    },
+    #[error("TLS: {0}")]
+    Tls(String),
+    #[error(transparent)]
+    Io(#[from] std::io::Error),
+}
+
 /// Serves `app` on `listener` until `shutdown` resolves. Handlers see the
 /// peer address through `ConnectInfo<SocketAddr>` (for client IPs).
 pub async fn serve_on(
@@ -20,3 +51,100 @@ pub async fn serve_on(
     .with_graceful_shutdown(shutdown)
     .await
 }
+
+/// Like [`serve_on`], over TLS.
+pub async fn serve_tls_on(
+    listener: TcpListener,
+    config: Arc<tokio_rustls::rustls::ServerConfig>,
+    app: Router,
+    shutdown: impl Future<Output = ()> + Send + 'static,
+) -> std::io::Result<()> {
+    // `tap_io` makes axum's `ConnectInfo<SocketAddr>` work for a custom listener.
+    let listener = tls::TlsListener::new(listener, config)?.tap_io(|_| {});
+    axum::serve(
+        listener,
+        app.into_make_service_with_connect_info::<SocketAddr>(),
+    )
+    .with_graceful_shutdown(shutdown)
+    .await
+}
+
+/// Opens the data directory and builds the production state: config
+/// (written with defaults if missing), database (migrated), system clock.
+pub fn open_state(data_dir: &DataDir) -> Result<AppState, ServeError> {
+    let config = Config::load_or_create(&data_dir.0)?;
+    let db = Db::open(&data_dir.db_path())?;
+    Ok(AppState::new(ServerParts {
+        db,
+        config,
+        data_dir: data_dir.clone(),
+        clock: Arc::new(SystemClock),
+        password_params: PasswordParams::DEFAULT,
+        ping_interval: PING_INTERVAL,
+    })?)
+}
+
+/// `halo-server serve`: logs the setup link while no admin exists, starts
+/// nightly backups and serves until `shutdown`. `extra` routes (the web
+/// admin, plan S2) share the app's layers.
+pub async fn run(
+    state: AppState,
+    extra: Router<AppState>,
+    shutdown: impl Future<Output = ()> + Send + 'static,
+) -> Result<(), ServeError> {
+    if let Some(link) = admin::ensure_setup_link(&state).await? {
+        tracing::warn!("No admin yet. Create one at {}", link.url);
+    }
+    let backups = tokio::spawn(backup::nightly(state.clone()));
+    let config = state.config().clone();
+    let listener = TcpListener::bind(config.listen)
+        .await
+        .map_err(|source| ServeError::Listen {
+            addr: config.listen,
+            source,
+        })?;
+    let app = api::app_with(state, extra);
+    let result = match (&config.tls_cert, &config.tls_key) {
+        (Some(cert), Some(key)) => {
+            let tls = tls::load_config(cert, key).map_err(ServeError::Tls)?;
+            tracing::info!(
+                "halo-server {} listening on https://{}",
+                crate::VERSION,
+                config.listen
+            );
+            serve_tls_on(listener, tls, app, shutdown).await
+        }
+        _ => {
+            tracing::info!(
+                "halo-server {} listening on http://{}",
+                crate::VERSION,
+                config.listen
+            );
+            serve_on(listener, app, shutdown).await
+        }
+    };
+    backups.abort();
+    Ok(result?)
+}
+
+/// Resolves on Ctrl-C or SIGTERM (`docker stop`).
+pub async fn shutdown_signal() {
+    let ctrl_c = async {
+        let _ = tokio::signal::ctrl_c().await;
+    };
+    #[cfg(unix)]
+    let term = async {
+        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
+            Ok(mut signal) => {
+                signal.recv().await;
+            }
+            Err(_) => std::future::pending().await,
+        }
+    };
+    #[cfg(not(unix))]
+    let term = std::future::pending::<()>();
+    tokio::select! {
+        _ = ctrl_c => {}
+        _ = term => {}
+    }
+}
diff --git a/crates/server/src/tls.rs b/crates/server/src/tls.rs
new file mode 100644
index 0000000..c45aec8
--- /dev/null
+++ b/crates/server/src/tls.rs
@@ -0,0 +1,99 @@
+//! Optional built-in TLS (`tls_cert` / `tls_key` in `config.toml`). Normally
+//! the reverse proxy terminates TLS and the server speaks plain HTTP.
+
+use std::net::SocketAddr;
+use std::path::Path;
+use std::sync::Arc;
+use std::time::Duration;
+
+use tokio::net::{TcpListener, TcpStream};
+use tokio::sync::mpsc;
+use tokio_rustls::rustls::crypto::ring;
+use tokio_rustls::rustls::pki_types::pem::PemObject;
+use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
+use tokio_rustls::rustls::ServerConfig;
+use tokio_rustls::server::TlsStream;
+use tokio_rustls::TlsAcceptor;
+
+const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
+
+/// Loads a PEM certificate chain and private key into a rustls (ring) config
+/// offering HTTP/1.1.
+pub fn load_config(cert: &Path, key: &Path) -> Result<Arc<ServerConfig>, String> {
+    let read =
+        |path: &Path| std::fs::read(path).map_err(|e| format!("reading {}: {e}", path.display()));
+    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&read(cert)?)
+        .collect::<Result<_, _>>()
+        .map_err(|e| format!("{}: {e}", cert.display()))?;
+    if certs.is_empty() {
+        return Err(format!("{}: no certificates", cert.display()));
+    }
+    let key = PrivateKeyDer::from_pem_slice(&read(key)?)
+        .map_err(|e| format!("{}: {e}", key.display()))?;
+    let mut config = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
+        .with_safe_default_protocol_versions()
+        .map_err(|e| e.to_string())?
+        .with_no_client_auth()
+        .with_single_cert(certs, key)
+        .map_err(|e| e.to_string())?;
+    config.alpn_protocols = vec![b"http/1.1".to_vec()];
+    Ok(Arc::new(config))
+}
+
+/// A listener that hands axum finished TLS streams. Handshakes run
+/// concurrently, so a slow client can't stall others.
+pub struct TlsListener {
+    rx: mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
+    local: SocketAddr,
+}
+
+impl TlsListener {
+    pub fn new(tcp: TcpListener, config: Arc<ServerConfig>) -> std::io::Result<TlsListener> {
+        let local = tcp.local_addr()?;
+        let (tx, rx) = mpsc::channel(64);
+        let acceptor = TlsAcceptor::from(config);
+        tokio::spawn(async move {
+            loop {
+                let (stream, peer) = match tcp.accept().await {
+                    Ok(pair) => pair,
+                    Err(e) => {
+                        tracing::warn!("accept failed: {e}");
+                        tokio::time::sleep(Duration::from_millis(100)).await;
+                        continue;
+                    }
+                };
+                if tx.is_closed() {
+                    return;
+                }
+                let (acceptor, tx) = (acceptor.clone(), tx.clone());
+                tokio::spawn(async move {
+                    match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
+                        Ok(Ok(tls)) => {
+                            let _ = tx.send((tls, peer)).await;
+                        }
+                        Ok(Err(e)) => tracing::debug!(%peer, "TLS handshake failed: {e}"),
+                        Err(_) => tracing::debug!(%peer, "TLS handshake timed out"),
+                    }
+                });
+            }
+        });
+        Ok(TlsListener { rx, local })
+    }
+}
+
+impl axum::serve::Listener for TlsListener {
+    type Io = TlsStream<TcpStream>;
+    type Addr = SocketAddr;
+
+    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
+        match self.rx.recv().await {
+            Some(pair) => pair,
+            // The accept loop ended (the listener died): accept nothing more.
+            None => std::future::pending().await,
+        }
+    }
+
+    fn local_addr(&self) -> std::io::Result<Self::Addr> {
+        Ok(self.local)
+    }
+}
diff --git a/crates/server/tests/server_run.rs b/crates/server/tests/server_run.rs
new file mode 100644
index 0000000..689dc25
--- /dev/null
+++ b/crates/server/tests/server_run.rs
@@ -0,0 +1,182 @@
+//! `halo-server serve` end to end, built-in TLS, the CLI commands and
+//! "Back up now".
+
+use std::path::Path;
+use std::time::Duration;
+
+use halo_server::cli::{self, Command, Invocation};
+use halo_server::testing::TestServer;
+use halo_server::{admin, serve, store, DataDir, StoreError};
+use tokio::io::{AsyncReadExt, AsyncWriteExt};
+use tokio::sync::oneshot;
+
+fn free_port() -> u16 {
+    std::net::TcpListener::bind("127.0.0.1:0")
+        .unwrap()
+        .local_addr()
+        .unwrap()
+        .port()
+}
+
+fn write_config(dir: &Path, extra: &str) -> u16 {
+    let port = free_port();
+    std::fs::write(
+        dir.join("config.toml"),
+        format!("public_url = \"https://halo.test\"\nlisten = \"127.0.0.1:{port}\"\n{extra}"),
+    )
+    .unwrap();
+    port
+}
+
+async fn wait_for_port(port: u16) {
+    for _ in 0..100 {
+        if tokio::net::TcpStream::connect(("127.0.0.1", port))
+            .await
+            .is_ok()
+        {
+            return;
+        }
+        tokio::time::sleep(Duration::from_millis(20)).await;
+    }
+    panic!("server didn't start on {port}");
+}
+
+#[tokio::test]
+async fn serve_starts_answers_and_creates_a_setup_token() {
+    let dir = tempfile::tempdir().unwrap();
+    let port = write_config(dir.path(), "");
+    let data = DataDir(dir.path().to_path_buf());
+    let state = serve::open_state(&data).unwrap();
+    let (stop, stopped) = oneshot::channel::<()>();
+    let server = tokio::spawn(serve::run(state.clone(), axum::Router::new(), async {
+        let _ = stopped.await;
+    }));
+    wait_for_port(port).await;
+    let resp = reqwest::get(format!("http://127.0.0.1:{port}/healthz"))
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), 200);
+    assert_eq!(resp.headers()["halo-api"], "1.0");
+    let pending: i64 = state
+        .db()
+        .run_blocking(|conn| -> Result<i64, StoreError> {
+            Ok(conn.query_row(
+                "SELECT COUNT(*) FROM setup_tokens WHERE user_id IS NULL AND used_at IS NULL",
+                [],
+                |row| row.get(0),
+            )?)
+        })
+        .unwrap();
+    assert_eq!(pending, 1, "first-run setup link issued");
+    stop.send(()).unwrap();
+    tokio::time::timeout(Duration::from_secs(5), server)
+        .await
+        .unwrap()
+        .unwrap()
+        .unwrap();
+}
+
+#[tokio::test]
+async fn built_in_tls_serves_https() {
+    let dir = tempfile::tempdir().unwrap();
+    let key = rcgen::KeyPair::generate().unwrap();
+    let cert = rcgen::CertificateParams::new(vec!["halo.test".to_string()])
+        .unwrap()
+        .self_signed(&key)
+        .unwrap();
+    std::fs::write(dir.path().join("cert.pem"), cert.pem()).unwrap();
+    std::fs::write(dir.path().join("key.pem"), key.serialize_pem()).unwrap();
+    let extra = format!(
+        "tls_cert = {:?}\ntls_key = {:?}\n",
+        dir.path().join("cert.pem"),
+        dir.path().join("key.pem")
+    );
+    let port = write_config(dir.path(), &extra);
+    let state = serve::open_state(&DataDir(dir.path().to_path_buf())).unwrap();
+    let (stop, stopped) = oneshot::channel::<()>();
+    let server = tokio::spawn(serve::run(state, axum::Router::new(), async {
+        let _ = stopped.await;
+    }));
+    wait_for_port(port).await;
+    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port))
+        .await
+        .unwrap();
+    let (mut tls, _) = halo_tls::connect(tcp, "halo.test", &[b"http/1.1"])
+        .await
+        .unwrap();
+    tls.write_all(b"GET /healthz HTTP/1.1\r\nHost: halo.test\r\nConnection: close\r\n\r\n")
+        .await
+        .unwrap();
+    let mut response = String::new();
+    tls.read_to_string(&mut response).await.unwrap();
+    assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
+    assert!(response.contains("halo-api: 1.0"), "{response}");
+    stop.send(()).unwrap();
+    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
+}
+
+#[tokio::test]
+async fn cli_backup_and_reset_admin_work_on_a_data_dir() {
+    let dir = tempfile::tempdir().unwrap();
+    write_config(dir.path(), "");
+    let data = DataDir(dir.path().to_path_buf());
+    let state = serve::open_state(&data).unwrap();
+    state
+        .db()
+        .run_blocking(|conn| store::create_user(conn, "root", true, 0))
+        .unwrap();
+    let dest = dir.path().join("copy.db");
+    cli::run(Invocation {
+        command: Command::Backup(dest.clone()),
+        data_dir: data.clone(),
+    })
+    .await
+    .unwrap();
+    assert!(std::fs::metadata(&dest).unwrap().len() > 0);
+    cli::run(Invocation {
+        command: Command::ResetAdmin("root".into()),
+        data_dir: data.clone(),
+    })
+    .await
+    .unwrap();
+    let resets: i64 = state
+        .db()
+        .run_blocking(|conn| -> Result<i64, StoreError> {
+            Ok(conn.query_row(
+                "SELECT COUNT(*) FROM setup_tokens WHERE user_id IS NOT NULL",
+                [],
+                |row| row.get(0),
+            )?)
+        })
+        .unwrap();
+    assert_eq!(resets, 1);
+    let err = cli::run(Invocation {
+        command: Command::ResetAdmin("nobody".into()),
+        data_dir: data.clone(),
+    })
+    .await
+    .unwrap_err();
+    assert!(err.to_string().contains("no such user"), "{err}");
+    cli::run(Invocation {
+        command: Command::Version,
+        data_dir: data,
+    })
+    .await
+    .unwrap();
+}
+
+#[tokio::test]
+async fn back_up_now_and_report_the_last_backup() {
+    let server = TestServer::start_with_config("backup_keep = 2").await;
+    assert_eq!(admin::last_backup(&server.state).await.unwrap(), None);
+    let mut made = Vec::new();
+    for _ in 0..3 {
+        made.push(admin::backup_now(&server.state).await.unwrap());
+        server.clock.advance(60);
+    }
+    let last = admin::last_backup(&server.state).await.unwrap().unwrap();
+    assert_eq!(last.path, made[2].path);
+    assert_eq!(last.size, made[2].size);
+    assert!(!made[0].path.exists(), "pruned to backup_keep");
+    assert!(made[1].path.exists());
+}
````

- [ ] **Step 2: Run the gate**

Run the per-task gate from Global Constraints. Expected: every command passes.

- [ ] **Step 3: Commit**

```bash
git add -A Cargo.lock Cargo.toml crates/server/Cargo.toml crates/server/src/admin.rs crates/server/src/backup.rs crates/server/src/cli.rs crates/server/src/lib.rs crates/server/src/main.rs crates/server/src/serve.rs crates/server/src/tls.rs crates/server/tests/server_run.rs
git commit -m "$(cat <<'MSG'
feat(server): add the halo-server binary, CLI and backups

serve (logs the first-run setup link while no admin exists, nightly
backups at backup_hour keeping backup_keep, optional built-in TLS,
graceful stop on SIGTERM), backup <path>, reset-admin <username> and
version, plus Back up now and the last-backup report for the web admin.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
MSG
)"
```

