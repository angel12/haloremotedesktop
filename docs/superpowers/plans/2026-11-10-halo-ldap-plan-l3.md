# Halo Server LDAP / AD — Plan L3: the client

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** the app's Rust side of slice 4. It covers:
- signing in with a directory account, with TOTP set up in the app;
- following the server's directory states;
- a Manager managing group rules;
- a Manager's device fulfilling pending group grants by itself, with every check a lying server could try to get past.

**Architecture:**
- **`sync-http`** learns:
  - the two-step sign-in answers;
  - the enrolment call;
  - the three directory GETs;
  - the `pending_grants` stream event;
  - a refresh that answers 503 `directory_unavailable`: it keeps the session and the refresh token, cools down, and reports a separate sync state.
- **`ffi`:**
  - `HaloCore.signInToServer` returns an outcome, and `enrolTotpOnServer` finishes an enrolment. The registry remembers which username asked for which enrolment token, so the app never supplies it.
  - Accounts record their source; there are new statuses and an error kind.
  - `VaultMembers` gains group rules.
  - The new `server_grants.rs` runs debounced fulfilment passes on its own thread. Each one judges every pending grant against the verified log and the device's pins before it reuses slice 3's sealing and signing.

**Tech Stack:** UniFFI, tokio, hyper/rustls (existing), the L1 and L2 crates; `sha2` becomes a direct dependency of `halo-ffi` (already in the tree).

**Spec:** `docs/superpowers/specs/2026-11-10-halo-server-ldap-design.md`, §3.3–3.5, §5, §7.1, §8 and §9.2.

**Builds on:** Plans L1 and L2 (`docs/superpowers/plans/2026-11-10-halo-ldap-plan-l1.md`, `…-plan-l2.md`), applied on this branch.

**Provenance:** every diff in this plan was written and run before the plan, on the throwaway branch `draft/ldap-l3`, one task per commit, with the gate passing after each.
- Totals with `--no-fail-fast` after each task: 1937, 1948, 1962, 1975, 1984, 1990 and 1991. Late in this plan the `halo-session` Proxmox uptime test failed by one second under sustained load; see Global Constraints.
- An independent reviewer read each task. Its findings were fixed inside the task before the next one began. The main ones:
  - a cool-down after a 503 so callers don't hammer a down directory;
  - the enrolment username comes from the sign-in, not from the app;
  - a Manager is told about rules removed on the server's word;
  - fulfilment survives panics;
  - routine passes are skipped while the log is unchanged;
  - a key is pinned only after every other check;
  - refusal texts are chosen by the client, at most five per pass;
  - a wrong code no longer spends an enrolment (Task 6, which also changes the server).
- A test-only race in pausing fulfilment was found under load and fixed (Task 7).

Apply the diffs exactly. If one doesn't apply, something doesn't compile, or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first. `rust-version` stays `1.94`.
- **Per-task gate:** after every task, these must pass:
  - `cargo build --workspace` (commit `Cargo.lock` with the task that changes it)
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked --no-fail-fast`
  - `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked`
  - `python3 scripts/check-rust-policy.py`
  - `python3 scripts/third-party-notices.py --check` (it must stay unchanged)
- **Known flaky test:** `halo-session`'s `tests/proxmox.rs` compares the test Proxmox server's uptime with wall-clock time. Under sustained load it reports 86413–86420 seconds instead of 86412. When that assertion is the only failure, the gate counts as passed (slice 3's ruling). No task here touches `crates/session` or `crates/proxmox-testserver`. Never run the gate while another process edits the same worktree.
- **Applying diffs:** each task's Step 1 is a unified diff against the previous task's result. Save it to a file and run `git apply <file>`, then delete the file before committing.
- **Committing:** commit under zsh, because bash 3.2 can't parse an apostrophe inside `$(cat <<'MSG' … MSG)`.
- **Secrets:** passwords, TOTP codes, enrolment tokens and secrets are redacted in `Debug` and zeroized after use where practical. The registry keeps only a hash of an enrolment token.
- **Agents** never use MCP or connector tools, and never push.

## Deviations from the spec and the brief

These are recorded in the spec's change log when the slice is finished.

- **The registry remembers the enrolment** (§7.1). `ServerTotpEnrolment` carries no username. The registry keeps a hash of the token with its server and username (the last 8, for 10 minutes), so a wrong username can't reach the account record.
- **Errors and statuses:**
  - a new `ErrorKind.directoryUnavailable` covers sign-in while the directory is down;
  - `ServerStatus.directoryUnavailable(host:)` covers renewal while it is down, per vault through `vaultStatus`;
  - `directory_disabled` signs out.
- **Rules removed by an administrator** (§5.8) are signed out by a Manager's device at unlock on the server's word. This is bounded to removing rules, and announced through a new listener method, `groupRulesRemovedByAdmin`.
- **Duplicate and unnamed rules:**
  - an exact duplicate rule (same group, role and scope) is refused;
  - a rule with no name takes the first RDN value of its group's DN.
- **Fulfilment** (§7.1):
  - **Triggers:** the `pending_grants` event, unlock, a vault reaching Synced, a reconnect, and the end of a rotation. They are debounced (150 ms), and routine triggers skip a vault whose verified log head hasn't moved.
  - **Refusals:**
    - refusal reasons are fixed client texts, at most five per pass plus a summary;
    - a Selected credential not yet pulled is retried silently rather than refused.
  - **Listener methods:** three new required ones, `groupGrantsProgress`, `groupGrantRefused` and `membersLeftGroups`. Directory-departed members are reported through `membersLeftGroups`, which also covers a scope narrowing that departs and re-adds someone.
- **An accepted limit** (§5.6): a user the device has never seen is pinned on first use when the server says they are in a ruled group. They get exactly that rule's access, never more and never Manager.
- **Enrolment survives wrong codes** (§3.3). Migration v6 lets a token take up to 5 wrong codes before it is spent. The client keeps its memory of the token on a wrong code or a network failure, so the person retypes the code instead of scanning a new QR code.

## File Structure

| File | Responsibility |
|---|---|
| `crates/sync-http/src/{api,auth,driver,error}.rs` | Directory sign-in answers, enrolment, GETs, refresh outcomes, `pending_grants` event |
| `crates/ffi/src/server_account.rs` | Sign-in outcome, enrolment, account source, statuses, listener methods, triggers |
| `crates/ffi/src/server_rules.rs` | Group rules in `VaultMembers`; signing administrator removals |
| `crates/ffi/src/server_grants.rs` | Fulfilment passes and their checks |
| `crates/ffi/src/server_members.rs` | `grant_step` shared with fulfilment; `MemberInfo.via_groups` |
| `crates/ffi/src/server_rotation.rs` | Directory-departed members reported apart |
| `crates/ffi/src/{directory_e2e,server_rules_tests,server_grants_tests,server_grants_lying_tests}.rs` | Tests |
| `crates/server/src/{db,signin,store/directory,web/setup,testing}.rs` | Task 6: enrolment retries (migration v6) |
| `docs/superpowers/plans/2026-11-10-halo-ffi-ldap-swift-api.txt` | The Swift API record for Plan L4 |

## Tasks

### Task 1: feat(sync-http): sign in with directory accounts and follow pending grants

**Draft commit:** `81963f0` (the tree this task must reproduce outside `docs/`).

**Files:**
- Modify `Cargo.lock`
- Modify `crates/ffi/src/server_account.rs`
- Modify `crates/sync-http/Cargo.toml`
- Modify `crates/sync-http/src/api.rs`
- Modify `crates/sync-http/src/auth.rs`
- Modify `crates/sync-http/src/driver.rs`
- Modify `crates/sync-http/src/error.rs`
- Modify `crates/sync-http/src/lib.rs`
- Modify `crates/sync-http/tests/common/mod.rs`
- Create `crates/sync-http/tests/directory.rs`

**Interfaces:**
- Produces (`halo_sync_http`): `SignInAnswer::{SignedIn, TotpRequired, TotpEnrolment(EnrolmentInfo)}`; `ApiClient::{sign_in_answer, enrol_totp, directory_groups, rules, pending_grants}`; `ClientError::DirectoryUnavailable` and `is_directory_unavailable`; `SyncState::DirectoryUnavailable { host }`; `SyncObserver::pending_grants(vault)` (default no-op).
- A 503 `directory_unavailable` at refresh keeps the session and token and starts a cool-down; `directory_disabled` ends the session.

**Tests:** Sign-in answers and enrolment; local sign-in unchanged; the 503 keeps the session and recovers with the same token; the cool-down makes one request for several callers; the driver doesn't spin; a 401 then 503 through `call`; `directory_disabled` halts the driver; the event reaches the observer but not for a gone vault; the three GETs.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 866b5e6ade59c1bd929ce6f5e7329088aa42c5c2..a120162d732d67f9f319d53fc5816ea6cadfb55d 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1941,8 +1941,11 @@ version = "0.1.0"
 dependencies = [
  "futures-util",
  "halo-core-vault",
+ "halo-ldap-testserver",
  "halo-server",
  "halo-server-api",
+ "halo-server-auth",
+ "halo-server-ldap",
  "halo-vault-log",
  "http-body-util",
  "hyper",
diff --git a/crates/ffi/src/server_account.rs b/crates/ffi/src/server_account.rs
index 2c2805e80a4375aef132c7f94fe8241dc378566f..70a7f2ff845541f7c2562d0b9001a3d4a6fd1e3d 100644
--- a/crates/ffi/src/server_account.rs
+++ b/crates/ffi/src/server_account.rs
@@ -204,6 +204,9 @@ impl From<SyncState> for ServerStatus {
             SyncState::Synced => ServerStatus::Synced,
             SyncState::Syncing => ServerStatus::Syncing,
             SyncState::Offline { host } => ServerStatus::Offline { host },
+            // Plan L3 Task 2 gives this its own status; until then the app
+            // sees it as the server being out of reach.
+            SyncState::DirectoryUnavailable { host } => ServerStatus::Offline { host },
             SyncState::SignedOut => ServerStatus::SignedOut,
             SyncState::UpdateRequired { .. } => ServerStatus::UpdateRequired,
             SyncState::Error { message } => ServerStatus::Error { message },
@@ -356,6 +359,11 @@ pub(crate) fn from_client(e: ClientError, host: &str) -> HaloError {
             format!("Can't reach {host}. Check the address and your connection."),
             true,
         ),
+        ClientError::DirectoryUnavailable => HaloError::new(
+            K::ServerUnreachable,
+            format!("{host} can't reach its directory. Try again later."),
+            true,
+        ),
         ClientError::Certificate(_) => HaloError::new(
             K::ServerUnreachable,
             format!("{host}'s certificate isn't trusted by this device."),
diff --git a/crates/sync-http/Cargo.toml b/crates/sync-http/Cargo.toml
index 3c48e8a3937dc29f13e81374830c4909a3cef766..17983c4634655056be5db70ae4766087a66269ec 100644
--- a/crates/sync-http/Cargo.toml
+++ b/crates/sync-http/Cargo.toml
@@ -29,6 +29,9 @@ halo-server = { workspace = true, features = ["test-support"] }
 halo-vault-log.workspace = true
 tokio = { workspace = true, features = ["test-util"] }
 rcgen.workspace = true
+halo-ldap-testserver.workspace = true
+halo-server-ldap.workspace = true
+halo-server-auth.workspace = true
 tokio-rustls.workspace = true
 
 [lints]
diff --git a/crates/sync-http/src/api.rs b/crates/sync-http/src/api.rs
index 06c2de6be08d827ff5588be2da80b9112bf721ee..04ff0a502b81911276d223f705ef7caab956e285 100644
--- a/crates/sync-http/src/api.rs
+++ b/crates/sync-http/src/api.rs
@@ -7,8 +7,9 @@ use std::time::Duration;
 use halo_server_api::{
     ApiError, ApiVersion, AppendLogRequest, AppendLogResponse, ChangePasswordRequest,
     ChangesResponse, CommitRotationRequest, CommitRotationResponse, CreateVaultRequest,
-    DeviceRename, ErrorCode, InviteInfo, KeyPair, LeaveRequest, LogResponse, MembersResponse,
-    PassphraseUpdate, PushRequest, PushResponse, RefreshRequest, RefreshResponse, SignInRequest,
+    DeviceRename, EnrolTotpRequest, EnrolmentInfo, ErrorCode, GroupsResponse, InviteInfo, KeyPair,
+    LeaveRequest, LogResponse, MembersResponse, PassphraseUpdate, PendingGrantsResponse,
+    PushRequest, PushResponse, RefreshRequest, RefreshResponse, RulesResponse, SignInRequest,
     SignInResponse, StageRequest, StartRotationRequest, StartRotationResponse, UsersResponse,
     VaultList, VaultSummary, API_VERSION, API_VERSION_HEADER,
 };
@@ -60,6 +61,18 @@ pub struct ApiClient {
     timeout: Duration,
 }
 
+/// What `POST /auth/signin` answered: a session, or what a directory or
+/// TOTP-protected account still has to do.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub enum SignInAnswer {
+    SignedIn(SignInResponse),
+    /// 401 `totp_required`: ask for the authenticator code and send it again.
+    TotpRequired,
+    /// 401 `totp_enrolment_required`: show the secret, then
+    /// [`ApiClient::enrol_totp`] with the first code.
+    TotpEnrolment(EnrolmentInfo),
+}
+
 /// A raw reply: status and body, after the version check.
 struct Reply {
     status: u16,
@@ -204,6 +217,39 @@ impl ApiClient {
             .await
     }
 
+    /// `POST /auth/signin`, with the two "one more step" answers typed instead
+    /// of errors. Any other failure is the same error [`Self::sign_in`] gives.
+    pub async fn sign_in_answer(
+        &self,
+        request: &SignInRequest,
+    ) -> Result<SignInAnswer, ClientError> {
+        match self.sign_in(request).await {
+            Ok(response) => Ok(SignInAnswer::SignedIn(response)),
+            Err(ClientError::Api { error, .. }) if error.code == ErrorCode::TotpRequired => {
+                Ok(SignInAnswer::TotpRequired)
+            }
+            Err(ClientError::Api { error, status })
+                if error.code == ErrorCode::TotpEnrolmentRequired =>
+            {
+                match error.enrolment {
+                    Some(info) => Ok(SignInAnswer::TotpEnrolment(*info)),
+                    None => Err(ClientError::Api { status, error }),
+                }
+            }
+            Err(e) => Err(e),
+        }
+    }
+
+    /// `POST /auth/signin/enrol`: confirms the first code of a new secret.
+    /// `enrolment_expired` is [`ClientError::Api`] (start over).
+    pub async fn enrol_totp(
+        &self,
+        request: &EnrolTotpRequest,
+    ) -> Result<SignInResponse, ClientError> {
+        self.json(Method::POST, "/auth/signin/enrol", None, Some(request))
+            .await
+    }
+
     /// `POST /auth/refresh`. The presented token is spent on success.
     pub async fn refresh(&self, refresh: &str) -> Result<RefreshResponse, ClientError> {
         let body = RefreshRequest {
@@ -371,6 +417,48 @@ impl ApiClient {
             .await
     }
 
+    /// `GET /directory/groups?q=`: at most 50 groups whose name starts with
+    /// `query`. `no_directory` (404) when the server has none enabled.
+    pub async fn directory_groups(
+        &self,
+        access: &str,
+        query: &str,
+    ) -> Result<GroupsResponse, ClientError> {
+        self.json(
+            Method::GET,
+            &format!("/directory/groups?q={}", query_escape(query)),
+            Some(access),
+            None::<&()>,
+        )
+        .await
+    }
+
+    /// `GET /vaults/{v}/rules`: the vault's group rules with display data.
+    pub async fn rules(&self, access: &str, vault: Uuid) -> Result<RulesResponse, ClientError> {
+        self.json(
+            Method::GET,
+            &format!("/vaults/{vault}/rules"),
+            Some(access),
+            None::<&()>,
+        )
+        .await
+    }
+
+    /// `GET /vaults/{v}/pending-grants` (Managers only).
+    pub async fn pending_grants(
+        &self,
+        access: &str,
+        vault: Uuid,
+    ) -> Result<PendingGrantsResponse, ClientError> {
+        self.json(
+            Method::GET,
+            &format!("/vaults/{vault}/pending-grants"),
+            Some(access),
+            None::<&()>,
+        )
+        .await
+    }
+
     /// `GET /vaults/{v}/members`.
     pub async fn members(&self, access: &str, vault: Uuid) -> Result<MembersResponse, ClientError> {
         self.json(
diff --git a/crates/sync-http/src/auth.rs b/crates/sync-http/src/auth.rs
index 131ad1e8a75e621e6c7785ccf0622152a80d45d4..26de374545563504b69534382e9986f0cdd92a1a 100644
--- a/crates/sync-http/src/auth.rs
+++ b/crates/sync-http/src/auth.rs
@@ -33,6 +33,12 @@ pub trait TokenSink: Send + Sync {
     fn save_refresh_token(&self, token: &str) -> Result<(), String>;
 }
 
+/// The codes after which the device must sign in again: the server's list
+/// plus `directory_disabled` (the directory no longer lets the account in).
+fn ends_session(code: ErrorCode) -> bool {
+    code.requires_sign_in() || code == ErrorCode::DirectoryDisabled
+}
+
 /// An access token is renewed this long before its lifetime ends.
 const EARLY: Duration = Duration::from_secs(60);
 
@@ -69,6 +75,9 @@ struct Tokens {
     /// The last refresh gave up without knowing whether the server rotated
     /// (and when): the next one waits a backoff before presenting the token.
     outcome_unknown_at: Option<Instant>,
+    /// The server's directory was down at the last refresh: until then
+    /// callers get `DirectoryUnavailable` without another request.
+    directory_down_until: Option<Instant>,
 }
 
 /// One device's session with one server.
@@ -120,6 +129,11 @@ async fn refresh_task(
             return Ok(access.clone());
         }
     }
+    if t.directory_down_until
+        .is_some_and(|until| Instant::now() < until)
+    {
+        return Err(ClientError::DirectoryUnavailable);
+    }
     if let Some(at) = t.outcome_unknown_at {
         // Don't hammer a server whose answer we never saw.
         tokio::time::sleep_until(at + timing.backoff).await;
@@ -140,7 +154,13 @@ async fn refresh_task(
                 tokio::time::sleep(delay).await;
                 delay *= 2;
             }
-            Err(e) if e.code().is_some_and(ErrorCode::requires_sign_in) => {
+            // The server's directory is down: nothing was rotated, the token
+            // is still good. Keep the session and let the caller back off.
+            Err(e) if e.code() == Some(ErrorCode::DirectoryUnavailable) => {
+                t.directory_down_until = Some(Instant::now() + timing.backoff);
+                return Err(ClientError::DirectoryUnavailable);
+            }
+            Err(e) if e.code().is_some_and(ends_session) => {
                 t.access = None;
                 t.signed_out = Some(e.code());
                 return Err(ClientError::SignedOut(e.code()));
@@ -149,6 +169,7 @@ async fn refresh_task(
         }
     };
     t.outcome_unknown_at = None;
+    t.directory_down_until = None;
     t.refresh = Zeroizing::new(reply.refresh.clone());
     t.access = None;
     t.settings = Some(reply.settings);
@@ -185,6 +206,7 @@ impl Session {
             settings: None,
             signed_out: None,
             outcome_unknown_at: None,
+            directory_down_until: None,
         };
         Session::new(api, sink, tokens, None)
     }
@@ -202,6 +224,7 @@ impl Session {
             settings: Some(signed_in.settings),
             signed_out: None,
             outcome_unknown_at: None,
+            directory_down_until: None,
         };
         Session::new(api, sink, tokens, Some(signed_in.settings))
     }
@@ -294,7 +317,7 @@ impl Session {
                 let fresh = self.refresh_after(&access).await?;
                 call(fresh).await
             }
-            Err(e) if e.code().is_some_and(ErrorCode::requires_sign_in) => {
+            Err(e) if e.code().is_some_and(ends_session) => {
                 self.mark_signed_out(e.code()).await;
                 Err(ClientError::SignedOut(e.code()))
             }
diff --git a/crates/sync-http/src/driver.rs b/crates/sync-http/src/driver.rs
index 006e7a9bc153f44e658dccb02d37313bf02637a1..9aea727adfdd182b1ff1ec6360a0a679b1b9e178 100644
--- a/crates/sync-http/src/driver.rs
+++ b/crates/sync-http/src/driver.rs
@@ -62,6 +62,12 @@ pub enum SyncState {
     },
     /// "Sign in again": the session was refused; queued edits are kept.
     SignedOut,
+    /// "Can't reach the directory": the server couldn't re-check this
+    /// account with its LDAP/AD server at refresh. The session stays and
+    /// retries with backoff; vaults keep working offline.
+    DirectoryUnavailable {
+        host: String,
+    },
     /// "Update Halo to keep syncing": the server speaks a newer major API.
     UpdateRequired {
         server: ApiVersion,
@@ -109,6 +115,14 @@ pub trait SyncObserver: Send + Sync {
     /// each shared vault as on [`VaultEvent::MembersChanged`]). The default
     /// does nothing.
     fn stream_ready(&self) {}
+    /// The server says `vault` has pending group grants (directory users a
+    /// rule admits whose keys nobody has sealed yet): a Manager's device
+    /// should fulfil them. Sent to every device (the server doesn't know
+    /// which are Managers) and not tied to a worker, like [`VaultEvent`]s.
+    /// Not delivered for vaults reported gone. The default does nothing.
+    fn pending_grants(&self, vault: Uuid) {
+        let _ = vault;
+    }
 }
 
 /// See [`Shared::key_wait`].
@@ -198,6 +212,12 @@ impl Shared {
         }
     }
 
+    fn pending_grants(&self, vault: Uuid) {
+        if !lock(&self.gone).contains(&vault) {
+            self.observer.pending_grants(vault);
+        }
+    }
+
     fn vault_event(&self, vault: Uuid, event: VaultEvent) {
         if !lock(&self.gone).contains(&vault) {
             self.observer.vault_event(vault, event);
@@ -284,6 +304,12 @@ impl Shared {
                         host: self.host.clone(),
                     },
                 ),
+            SyncError::Client(ClientError::DirectoryUnavailable) => self.set_vault_state(
+                vault,
+                SyncState::DirectoryUnavailable {
+                    host: self.host.clone(),
+                },
+            ),
             SyncError::Client(ClientError::Persist(_)) => {
                 let state = SyncState::Error {
                     message: "Halo couldn't save the server sign-in on this device.".into(),
@@ -401,6 +427,9 @@ enum StreamEnd {
     Lost,
     /// The access token was refused: refresh and reconnect at once.
     TokenRefused,
+    /// The server's directory is down (refresh answered 503
+    /// `directory_unavailable`): reconnect after the backoff.
+    DirectoryDown,
     /// Signed out or update required: stop.
     Halted,
 }
@@ -416,6 +445,7 @@ async fn stream_session(shared: &Shared, connected: &mut bool) -> StreamEnd {
             shared.halt(SyncState::UpdateRequired { server });
             return StreamEnd::Halted;
         }
+        Err(ClientError::DirectoryUnavailable) => return StreamEnd::DirectoryDown,
         Err(_) => return StreamEnd::Lost,
     };
     let url = shared.session.api().url().clone();
@@ -488,8 +518,7 @@ async fn stream_session(shared: &Shared, connected: &mut bool) -> StreamEnd {
                 shared.observer.stream_ready();
             }
             StreamEvent::Changed { changed, .. } => shared.poke(changed),
-            // Pending grants are for a Manager's app (Plan L3); ignored for now.
-            StreamEvent::PendingGrants { .. } => {}
+            StreamEvent::PendingGrants { pending_grants } => shared.pending_grants(pending_grants),
             StreamEvent::VaultGone { vault_gone } => shared.gone(vault_gone),
             StreamEvent::MembersChanged { members_changed } => {
                 shared.vault_event(members_changed, VaultEvent::MembersChanged)
@@ -509,6 +538,7 @@ async fn stream_session(shared: &Shared, connected: &mut bool) -> StreamEnd {
                             shared.halt(SyncState::SignedOut);
                             StreamEnd::Halted
                         }
+                        Err(ClientError::DirectoryUnavailable) => StreamEnd::DirectoryDown,
                         Err(_) => StreamEnd::Lost,
                     };
                 }
@@ -547,13 +577,19 @@ async fn stream_loop(shared: Arc<Shared>) {
                 refused_in_a_row += 1;
                 continue;
             }
-            StreamEnd::TokenRefused | StreamEnd::Lost => {}
+            StreamEnd::TokenRefused | StreamEnd::Lost | StreamEnd::DirectoryDown => {}
         }
         if shared.halted().is_some() {
             return;
         }
-        shared.set_server_state(SyncState::Offline {
-            host: shared.host.clone(),
+        shared.set_server_state(if matches!(end, StreamEnd::DirectoryDown) {
+            SyncState::DirectoryUnavailable {
+                host: shared.host.clone(),
+            }
+        } else {
+            SyncState::Offline {
+                host: shared.host.clone(),
+            }
         });
         // Down: poll on schedule until the next reconnect attempt.
         let reconnect_at = Instant::now() + backoff;
diff --git a/crates/sync-http/src/error.rs b/crates/sync-http/src/error.rs
index c125315d5714c8c49f86aed3e16c3e68189d84b1..9b95442daf6d3a6a2a6011644b3b640569603905 100644
--- a/crates/sync-http/src/error.rs
+++ b/crates/sync-http/src/error.rs
@@ -23,6 +23,12 @@ pub enum ClientError {
     /// The device must sign in again (refresh refused, or signed out here).
     #[error("signed out of the server")]
     SignedOut(Option<ErrorCode>),
+    /// The server's directory (LDAP/AD) can't be reached, so it couldn't
+    /// re-check this account at refresh. The session and its refresh token
+    /// are kept (the token wasn't spent): retry later; vaults keep working
+    /// from the local copy.
+    #[error("can't reach the directory")]
+    DirectoryUnavailable,
     /// A rotated refresh token couldn't be saved; it is kept in memory and
     /// saving is retried before the next use.
     #[error("couldn't save the server sign-in: {0}")]
@@ -72,6 +78,11 @@ impl ClientError {
         matches!(self, ClientError::Unreachable(_))
     }
 
+    /// The server couldn't reach its directory ([`ClientError::DirectoryUnavailable`]).
+    pub fn is_directory_unavailable(&self) -> bool {
+        matches!(self, ClientError::DirectoryUnavailable)
+    }
+
     pub fn is_signed_out(&self) -> bool {
         matches!(self, ClientError::SignedOut(_))
     }
diff --git a/crates/sync-http/src/lib.rs b/crates/sync-http/src/lib.rs
index 08ead0667e8d12baa0b5b00e40ee0ef1e2665533..ff91f63872939d0f09edc591c7139a207b8e1b5d 100644
--- a/crates/sync-http/src/lib.rs
+++ b/crates/sync-http/src/lib.rs
@@ -13,7 +13,7 @@ mod loops;
 mod transport;
 mod url;
 
-pub use api::{ApiClient, REQUEST_TIMEOUT};
+pub use api::{ApiClient, SignInAnswer, REQUEST_TIMEOUT};
 pub use auth::{RefreshTiming, Session, TokenSink};
 pub use driver::{ServerSync, SyncObserver, SyncState, Timing, VaultEvent};
 pub use engine::{
diff --git a/crates/sync-http/tests/common/mod.rs b/crates/sync-http/tests/common/mod.rs
index e4a78072c5068aa8598702a213d3a8a624bce6b4..7e35c848573158a4eb914a70403aeec681859a86 100644
--- a/crates/sync-http/tests/common/mod.rs
+++ b/crates/sync-http/tests/common/mod.rs
@@ -352,6 +352,8 @@ pub struct Observer {
     pub vaults: Mutex<Vec<(Uuid, halo_sync_http::SyncState)>>,
     pub gone: Mutex<Vec<Uuid>>,
     pub events: Mutex<Vec<(Uuid, halo_sync_http::VaultEvent)>>,
+    /// Vaults the server said have pending grants, in order.
+    pub pending: Mutex<Vec<Uuid>>,
     /// How many times the stream became ready.
     pub ready: std::sync::atomic::AtomicUsize,
 }
@@ -369,6 +371,9 @@ impl halo_sync_http::SyncObserver for Observer {
     fn vault_event(&self, vault: Uuid, event: halo_sync_http::VaultEvent) {
         self.events.lock().unwrap().push((vault, event));
     }
+    fn pending_grants(&self, vault: Uuid) {
+        self.pending.lock().unwrap().push(vault);
+    }
     fn stream_ready(&self) {
         self.ready.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
     }
@@ -416,6 +421,8 @@ pub fn quick() -> halo_sync_http::Timing {
 pub struct Proxy {
     pub url: String,
     block_ws: Arc<std::sync::atomic::AtomicBool>,
+    /// Requests seen for `/auth/refresh`.
+    pub refreshes: Arc<std::sync::atomic::AtomicUsize>,
     conns: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
     accept: tokio::task::JoinHandle<()>,
 }
@@ -428,16 +435,20 @@ impl Proxy {
         let url = format!("http://{}", listener.local_addr().unwrap());
         let block_ws = Arc::new(std::sync::atomic::AtomicBool::new(false));
         let conns: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>> = Arc::default();
-        let (b, c) = (block_ws.clone(), conns.clone());
+        let refreshes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
+        let (b, c, r) = (block_ws.clone(), conns.clone(), refreshes.clone());
         let accept = tokio::spawn(async move {
             while let Ok((mut down, _)) = listener.accept().await {
-                let b = b.clone();
+                let (b, r) = (b.clone(), r.clone());
                 let task = tokio::spawn(async move {
                     let mut buf = vec![0u8; 8192];
                     let Ok(n) = down.read(&mut buf).await else {
                         return;
                     };
                     let head = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
+                    if head.contains("/auth/refresh") {
+                        r.fetch_add(1, Ordering::SeqCst);
+                    }
                     if b.load(Ordering::SeqCst) && head.contains("upgrade: websocket") {
                         return;
                     }
@@ -455,6 +466,7 @@ impl Proxy {
         Proxy {
             url,
             block_ws,
+            refreshes,
             conns,
             accept,
         }
diff --git a/crates/sync-http/tests/directory.rs b/crates/sync-http/tests/directory.rs
new file mode 100644
index 0000000000000000000000000000000000000000..6a2532916cbdc9b26b4f05071e1facba9de3491c
--- /dev/null
+++ b/crates/sync-http/tests/directory.rs
@@ -0,0 +1,527 @@
+//! Directory sign-in, the directory calls, the refresh outcomes and the
+//! `pending_grants` event, against an in-process server and
+//! `halo-ldap-testserver`.
+
+mod common;
+
+use std::sync::Arc;
+
+use common::{blob, client, eventually, keys_for, quick, Member, Observer, Sink};
+use halo_ldap_testserver::{Directory, LdapTestServer, Profile, SEED_PASSWORD, SERVICE_PASSWORD};
+use halo_server::store;
+use halo_server::testing::TestServer;
+use halo_server_api::{
+    AppendLogRequest, Blob, DeviceInfo, EnrolTotpRequest, ErrorCode, KeyPair, SignInRequest,
+};
+use halo_server_auth::{totp_at, TotpSecret};
+use halo_server_ldap::{LdapSettings, Preset};
+use halo_sync_http::{ClientError, ServerSync, Session, SignInAnswer, SyncState};
+use halo_vault_log::{EntryBody, Role, Rule, Scope};
+use tokio::runtime::Handle;
+use uuid::Uuid;
+
+/// Past the server's directory re-check interval (the access lifetime).
+const STALE: i64 = 3601;
+
+struct Env {
+    server: TestServer,
+    ldap: LdapTestServer,
+    dir: Directory,
+}
+
+async fn env(require_totp: bool) -> Env {
+    let server = TestServer::start().await;
+    let dir = Directory::seeded(Profile::ActiveDirectory);
+    let ldap = LdapTestServer::start(dir.clone()).await.unwrap();
+    let mut s = LdapSettings::preset_defaults(Preset::ActiveDirectory);
+    s.enabled = true;
+    s.urls = vec![ldap.url()];
+    s.allow_unencrypted = true;
+    s.bind_dn = dir.service_dn();
+    s.bind_password = SERVICE_PASSWORD.to_string();
+    s.user_base = format!("ou=people,{}", dir.base_dn());
+    s.group_base = format!("ou=groups,{}", dir.base_dn());
+    s.require_totp = require_totp;
+    save(&server, &s).await;
+    Env { server, ldap, dir }
+}
+
+async fn save(server: &TestServer, s: &LdapSettings) {
+    let s = s.clone();
+    server
+        .state
+        .db()
+        .run(move |conn| store::put_ldap_settings(conn, &s))
+        .await
+        .unwrap();
+    server.state.reload_directory().await.unwrap();
+}
+
+fn request(username: &str, password: &str, totp: &str) -> SignInRequest {
+    SignInRequest {
+        username: username.into(),
+        password: password.into(),
+        totp: totp.into(),
+        device: DeviceInfo {
+            name: "Test Mac".into(),
+            platform: "macOS".into(),
+        },
+    }
+}
+
+fn code(server: &TestServer, secret_base32: &str) -> String {
+    let secret = TotpSecret::from_base32(secret_base32).unwrap();
+    format!(
+        "{:06}",
+        totp_at(secret.as_bytes(), server.state.now() as u64)
+    )
+}
+
+/// Signs `dana` in (TOTP not required).
+async fn dana(server: &TestServer) -> halo_server_api::SignInResponse {
+    match client(server)
+        .sign_in_answer(&request("dana", SEED_PASSWORD, ""))
+        .await
+        .unwrap()
+    {
+        SignInAnswer::SignedIn(r) => r,
+        other => panic!("{other:?}"),
+    }
+}
+
+#[tokio::test]
+async fn sign_in_answers_enrolment_then_totp_required_then_signed_in() {
+    let e = env(true).await;
+    let api = client(&e.server);
+    let SignInAnswer::TotpEnrolment(info) = api
+        .sign_in_answer(&request("dana", SEED_PASSWORD, ""))
+        .await
+        .unwrap()
+    else {
+        panic!("expected an enrolment");
+    };
+    assert!(info.otpauth_uri.contains(&info.secret_base32));
+    // The enrolment's own debug output hides the secret.
+    assert!(!format!("{info:?}").contains(&info.secret_base32));
+
+    let enrolled = api
+        .enrol_totp(&EnrolTotpRequest {
+            enrolment_token: info.token.clone(),
+            totp: code(&e.server, &info.secret_base32),
+            device: DeviceInfo {
+                name: "Test Mac".into(),
+                platform: "macOS".into(),
+            },
+        })
+        .await
+        .unwrap();
+    assert!(!enrolled.access.is_empty() && !enrolled.has_keypair);
+
+    // Enrolled: a sign-in without a code now asks for one.
+    assert_eq!(
+        api.sign_in_answer(&request("dana", SEED_PASSWORD, ""))
+            .await
+            .unwrap(),
+        SignInAnswer::TotpRequired
+    );
+    // The enrolment's code is spent for this step: the next one works.
+    e.server.clock.advance(30);
+    let answer = api
+        .sign_in_answer(&request(
+            "dana",
+            SEED_PASSWORD,
+            &code(&e.server, &info.secret_base32),
+        ))
+        .await
+        .unwrap();
+    assert!(matches!(answer, SignInAnswer::SignedIn(_)));
+
+    // A wrong password stays an ordinary error; the token is single use.
+    let err = api
+        .sign_in_answer(&request("dana", "nope", ""))
+        .await
+        .unwrap_err();
+    assert_eq!(err.code(), Some(ErrorCode::InvalidCredentials));
+    let err = api
+        .enrol_totp(&EnrolTotpRequest {
+            enrolment_token: info.token,
+            totp: code(&e.server, &info.secret_base32),
+            device: DeviceInfo {
+                name: "x".into(),
+                platform: "y".into(),
+            },
+        })
+        .await
+        .unwrap_err();
+    assert_eq!(err.code(), Some(ErrorCode::EnrolmentExpired));
+}
+
+#[tokio::test]
+async fn local_sign_in_is_unchanged_by_the_answer_method() {
+    let e = env(false).await;
+    let ada = e.server.add_user("ada", "password-1").await;
+    let answer = client(&e.server)
+        .sign_in_answer(&request("ada", "password-1", &e.server.totp(&ada)))
+        .await
+        .unwrap();
+    assert!(matches!(answer, SignInAnswer::SignedIn(r) if r.user_id == ada.id));
+}
+
+#[tokio::test]
+async fn refresh_with_the_directory_down_keeps_the_session_and_recovers() {
+    let e = env(false).await;
+    let first = dana(&e.server).await;
+    let sink = Arc::new(Sink::default());
+    let session = Session::resume(client(&e.server), first.refresh.clone(), sink.clone());
+    e.ldap.set_unreachable(true);
+    e.server.clock.advance(STALE);
+    let err = session.access().await.unwrap_err();
+    assert_eq!(err, ClientError::DirectoryUnavailable);
+    assert!(err.is_directory_unavailable() && !err.is_offline());
+    assert!(!session.is_signed_out().await);
+    assert!(sink.saved.lock().unwrap().is_empty(), "nothing rotated");
+    // Still down: the same answer, still signed in.
+    assert_eq!(
+        session.access().await.unwrap_err(),
+        ClientError::DirectoryUnavailable
+    );
+    // Back: the very same refresh token is accepted.
+    e.ldap.set_unreachable(false);
+    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
+    session.access().await.unwrap();
+    assert_eq!(sink.saved.lock().unwrap().len(), 1);
+}
+
+#[tokio::test]
+async fn refresh_after_the_directory_is_switched_off_signs_out() {
+    let e = env(false).await;
+    let first = dana(&e.server).await;
+    let session = Session::resume(
+        client(&e.server),
+        first.refresh.clone(),
+        Arc::new(Sink::default()),
+    );
+    let mut off = LdapSettings::preset_defaults(Preset::ActiveDirectory);
+    off.enabled = false;
+    save(&e.server, &off).await;
+    let err = session.access().await.unwrap_err();
+    assert_eq!(
+        err,
+        ClientError::SignedOut(Some(ErrorCode::DirectoryDisabled))
+    );
+    assert!(session.is_signed_out().await);
+    // Stays signed out without asking the server again.
+    assert!(session.access().await.unwrap_err().is_signed_out());
+}
+
+#[tokio::test]
+async fn a_user_the_directory_disabled_is_signed_out_at_refresh() {
+    let e = env(false).await;
+    let first = dana(&e.server).await;
+    let session = Session::resume(
+        client(&e.server),
+        first.refresh.clone(),
+        Arc::new(Sink::default()),
+    );
+    e.dir.set_disabled("dana", true);
+    e.server.clock.advance(STALE);
+    let err = session.access().await.unwrap_err();
+    assert!(err.is_signed_out(), "{err:?}");
+    assert!(session.is_signed_out().await);
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
+async fn the_driver_reports_the_directory_down_and_recovers() {
+    let e = env(false).await;
+    let first = dana(&e.server).await;
+    let session = Arc::new(Session::resume(
+        client(&e.server),
+        first.refresh.clone(),
+        Arc::new(Sink::default()),
+    ));
+    e.ldap.set_unreachable(true);
+    e.server.clock.advance(STALE);
+    let observer = Arc::new(Observer::default());
+    let sync = ServerSync::start(&Handle::current(), session, observer.clone(), quick());
+    let host = client(&e.server).url().host().to_owned();
+    eventually("directory unavailable", || {
+        sync.state() == SyncState::DirectoryUnavailable { host: host.clone() }
+    })
+    .await;
+    assert!(sync.halted().is_none(), "the session stays");
+    e.ldap.set_unreachable(false);
+    eventually("synced again", || sync.state() == SyncState::Synced).await;
+}
+
+#[tokio::test]
+async fn the_three_directory_reads() {
+    let e = env(false).await;
+    let ada = Member::new(&e.server, "ada").await;
+    let vault = ada.create_vault().await;
+    let group = format!("cn=halo-ops,ou=groups,{}", e.dir.base_dn());
+
+    let groups = ada
+        .api
+        .directory_groups(ada.access(), "halo-o")
+        .await
+        .unwrap();
+    assert!(groups
+        .groups
+        .iter()
+        .any(|g| g.dn == group && g.name == "halo-ops"));
+    assert!(groups.groups.iter().all(|g| g.name.starts_with("halo-o")));
+
+    assert!(ada
+        .api
+        .rules(ada.access(), vault)
+        .await
+        .unwrap()
+        .rules
+        .is_empty());
+    let rule = Rule {
+        id: Uuid::from_u128(1),
+        group_dn: group.clone(),
+        group_name: "halo-ops".into(),
+        role: Role::Viewer,
+        scope: Scope::None,
+    };
+    let entry = ada.entry(vault, EntryBody::RuleAdd { rule }).await;
+    ada.api
+        .append_log(
+            ada.access(),
+            vault,
+            &AppendLogRequest {
+                entry: blob(&entry),
+                grant: None,
+            },
+        )
+        .await
+        .unwrap();
+    let rules = ada.api.rules(ada.access(), vault).await.unwrap().rules;
+    assert_eq!(rules.len(), 1);
+    assert_eq!(rules[0].group_dn, group);
+    assert_eq!(rules[0].rule_id, Uuid::from_u128(1));
+
+    // dana (in halo-ops) signs in and sets up a key pair: pending.
+    assert!(ada
+        .api
+        .pending_grants(ada.access(), vault)
+        .await
+        .unwrap()
+        .pending
+        .is_empty());
+    let d = dana(&e.server).await;
+    put_keys(&e.server, &d).await;
+    let pending = ada
+        .api
+        .pending_grants(ada.access(), vault)
+        .await
+        .unwrap()
+        .pending;
+    assert_eq!(pending.len(), 1);
+    assert_eq!(pending[0].username, "dana");
+    assert_eq!(pending[0].rule_ids, [Uuid::from_u128(1)]);
+}
+
+async fn put_keys(server: &TestServer, who: &halo_server_api::SignInResponse) {
+    let keys = keys_for(who.user_id);
+    let public = keys.public();
+    client(server)
+        .put_key_pair(
+            &who.access,
+            &KeyPair {
+                public_x25519: Blob(public.x25519.to_vec()),
+                public_ed25519: Blob(public.ed25519.to_vec()),
+                wrapped_by_passphrase: Blob(vec![3; 120]),
+                wrapped_by_recovery: Blob(vec![4; 120]),
+            },
+        )
+        .await
+        .unwrap();
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
+async fn the_pending_grants_event_reaches_the_observer() {
+    let e = env(false).await;
+    let ada = Member::new(&e.server, "ada").await;
+    let vault = ada.create_vault().await;
+    let d = dana(&e.server).await;
+    put_keys(&e.server, &d).await;
+    let observer = Arc::new(Observer::default());
+    let sync = ServerSync::start(
+        &Handle::current(),
+        ada.session(&e.server),
+        observer.clone(),
+        quick(),
+    );
+    eventually("stream ready", || sync.state() == SyncState::Synced).await;
+    assert!(observer.pending.lock().unwrap().is_empty());
+
+    let rule = Rule {
+        id: Uuid::from_u128(1),
+        group_dn: format!("cn=halo-ops,ou=groups,{}", e.dir.base_dn()),
+        group_name: "halo-ops".into(),
+        role: Role::Viewer,
+        scope: Scope::None,
+    };
+    let entry = ada.entry(vault, EntryBody::RuleAdd { rule }).await;
+    ada.api
+        .append_log(
+            ada.access(),
+            vault,
+            &AppendLogRequest {
+                entry: blob(&entry),
+                grant: None,
+            },
+        )
+        .await
+        .unwrap();
+    eventually("pending_grants", || {
+        observer.pending.lock().unwrap().contains(&vault)
+    })
+    .await;
+}
+
+#[tokio::test]
+async fn a_cool_down_keeps_callers_from_hammering_a_down_directory() {
+    let e = env(false).await;
+    let first = dana(&e.server).await;
+    let proxy = common::Proxy::start(e.server.addr).await;
+    let api = halo_sync_http::ApiClient::new(halo_sync_http::ServerUrl::parse(&proxy.url).unwrap());
+    let session = Session::resume(api, first.refresh.clone(), Arc::new(Sink::default()));
+    e.ldap.set_unreachable(true);
+    e.server.clock.advance(STALE);
+    for _ in 0..5 {
+        assert_eq!(
+            session.access().await.unwrap_err(),
+            ClientError::DirectoryUnavailable
+        );
+    }
+    assert_eq!(proxy.refreshes.load(std::sync::atomic::Ordering::SeqCst), 1);
+    // After the cool-down the next call asks again, and recovery clears it.
+    e.ldap.set_unreachable(false);
+    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
+    session.access().await.unwrap();
+    session.access().await.unwrap();
+    assert_eq!(proxy.refreshes.load(std::sync::atomic::Ordering::SeqCst), 2);
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
+async fn the_driver_does_not_spin_while_the_directory_is_down() {
+    let e = env(false).await;
+    let first = dana(&e.server).await;
+    let proxy = common::Proxy::start(e.server.addr).await;
+    let api = halo_sync_http::ApiClient::new(halo_sync_http::ServerUrl::parse(&proxy.url).unwrap());
+    let session = Arc::new(Session::resume(
+        api,
+        first.refresh.clone(),
+        Arc::new(Sink::default()),
+    ));
+    e.ldap.set_unreachable(true);
+    e.server.clock.advance(STALE);
+    let sync = ServerSync::start(
+        &Handle::current(),
+        session,
+        Arc::new(Observer::default()),
+        quick(),
+    );
+    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
+    let n = proxy.refreshes.load(std::sync::atomic::Ordering::SeqCst);
+    // One per cool-down (1 s) at most, never one per reconnect attempt.
+    assert!((1..=4).contains(&n), "{n} refresh requests in 3 s");
+    drop(sync);
+}
+
+#[tokio::test]
+async fn a_refused_token_then_a_down_directory_surfaces_through_call() {
+    let e = env(false).await;
+    let first = dana(&e.server).await;
+    let session = Session::signed_in(client(&e.server), &first, Arc::new(Sink::default()));
+    // The access token expires on the server; the directory is down at the refresh.
+    e.ldap.set_unreachable(true);
+    e.server.clock.advance(STALE);
+    let api = client(&e.server);
+    let err = session
+        .call(|access| {
+            let api = api.clone();
+            async move { api.vaults(&access).await }
+        })
+        .await
+        .unwrap_err();
+    assert_eq!(err, ClientError::DirectoryUnavailable);
+    assert!(!session.is_signed_out().await);
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
+async fn directory_disabled_halts_the_driver() {
+    let e = env(false).await;
+    let first = dana(&e.server).await;
+    let session = Arc::new(Session::resume(
+        client(&e.server),
+        first.refresh.clone(),
+        Arc::new(Sink::default()),
+    ));
+    let mut off = LdapSettings::preset_defaults(Preset::ActiveDirectory);
+    off.enabled = false;
+    save(&e.server, &off).await;
+    let sync = ServerSync::start(
+        &Handle::current(),
+        session,
+        Arc::new(Observer::default()),
+        quick(),
+    );
+    eventually("signed out", || sync.state() == SyncState::SignedOut).await;
+    assert_eq!(sync.halted(), Some(SyncState::SignedOut));
+}
+
+/// Answers every request with a Halo 401 `totp_enrolment_required` that has
+/// no `enrolment` body.
+#[tokio::test]
+async fn enrolment_required_without_a_body_is_an_api_error() {
+    use tokio::io::{AsyncReadExt, AsyncWriteExt};
+    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
+    let url = format!("http://{}", listener.local_addr().unwrap());
+    tokio::spawn(async move {
+        while let Ok((mut s, _)) = listener.accept().await {
+            let mut buf = vec![0u8; 8192];
+            let _ = s.read(&mut buf).await;
+            let body = r#"{"code":"totp_enrolment_required","message":"enrol"}"#;
+            let reply = format!(
+                "HTTP/1.1 401 Unauthorized\r\nHalo-Api: 3.0\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
+                body.len()
+            );
+            let _ = s.write_all(reply.as_bytes()).await;
+        }
+    });
+    let api = halo_sync_http::ApiClient::new(halo_sync_http::ServerUrl::parse(&url).unwrap());
+    let err = api
+        .sign_in_answer(&request("dana", "x", ""))
+        .await
+        .unwrap_err();
+    assert_eq!(err.code(), Some(ErrorCode::TotpEnrolmentRequired));
+    assert!(matches!(err, ClientError::Api { status: 401, .. }));
+}
+
+#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
+async fn pending_grants_for_a_gone_vault_are_not_delivered() {
+    let e = env(false).await;
+    let ada = Member::new(&e.server, "ada").await;
+    let (gone, live) = (ada.create_vault().await, ada.create_vault().await);
+    let observer = Arc::new(Observer::default());
+    let sync = ServerSync::start(
+        &Handle::current(),
+        ada.session(&e.server),
+        observer.clone(),
+        quick(),
+    );
+    eventually("stream ready", || sync.state() == SyncState::Synced).await;
+    e.server.state.vault_gone(gone, &[ada.id()]);
+    eventually("gone", || observer.gone.lock().unwrap().contains(&gone)).await;
+    e.server.state.pending_grants_changed(gone, &[ada.id()]);
+    e.server.state.pending_grants_changed(live, &[ada.id()]);
+    eventually("the live vault's event", || {
+        observer.pending.lock().unwrap().contains(&live)
+    })
+    .await;
+    assert!(!observer.pending.lock().unwrap().contains(&gone));
+}
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
feat(sync-http): sign in with directory accounts and follow pending grants

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````

### Task 2: feat(ffi): sign in with directory accounts and enrol TOTP in the app

**Draft commit:** `2020f48` (the tree this task must reproduce outside `docs/`).

**Files:**
- Modify `Cargo.lock`
- Modify `crates/ffi/Cargo.toml`
- Create `crates/ffi/src/directory_e2e.rs`
- Modify `crates/ffi/src/error.rs`
- Modify `crates/ffi/src/lib.rs`
- Modify `crates/ffi/src/server_account.rs`
- Modify `crates/ffi/src/server_testing.rs`

**Interfaces:**
- Produces (Swift via UniFFI): `signInToServer` → `ServerSignInOutcome { signedIn(signedIn:), totpRequired, totpEnrolment(info:) }`; `TotpEnrolmentInfo`; `enrolTotpOnServer(request: ServerTotpEnrolment { url, token, totp, deviceName, platform })`; `AccountSource { local, directory }` on `ServerAccountInfo.source`; `ServerStatus.directoryUnavailable(host:)`; `ErrorKind.directoryUnavailable`; `changePassword` refused for directory accounts.

**Tests:** Local sign-in with and without a code; directory enrolment, key pair and vault; a token the registry never issued is refused locally; enrolment for another account, and of a signed-in account; the password refusal and the server's 409; the refresh 503 and recovery; `directory_disabled`; an old record loads as local; redaction.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index a120162d732d67f9f319d53fc5816ea6cadfb55d..74cc70050339d60f363cb886e0062169ecd446e0 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1594,6 +1594,7 @@ dependencies = [
  "halo-core-vault",
  "halo-framebuffer",
  "halo-h264",
+ "halo-ldap-testserver",
  "halo-pikvm-testserver",
  "halo-proto-pikvm",
  "halo-proto-proxmox",
@@ -1602,6 +1603,8 @@ dependencies = [
  "halo-rdp-testserver",
  "halo-server",
  "halo-server-api",
+ "halo-server-auth",
+ "halo-server-ldap",
  "halo-session",
  "halo-ssh-testserver",
  "halo-sync-http",
@@ -1610,6 +1613,7 @@ dependencies = [
  "rusqlite",
  "serde",
  "serde_json",
+ "sha2 0.10.9",
  "tempfile",
  "thiserror 2.0.21",
  "tokio",
diff --git a/crates/ffi/Cargo.toml b/crates/ffi/Cargo.toml
index 6bcc41cc22c2638959a15039f5e922586f7ebaac..e9a50afc04f71a6247a671e26714386926c9d663 100644
--- a/crates/ffi/Cargo.toml
+++ b/crates/ffi/Cargo.toml
@@ -30,6 +30,7 @@ tokio.workspace = true
 uniffi.workspace = true
 thiserror.workspace = true
 zeroize.workspace = true
+sha2.workspace = true
 uuid.workspace = true
 serde.workspace = true
 serde_json.workspace = true
@@ -45,6 +46,9 @@ halo-proxmox-testserver.workspace = true
 halo-pikvm-testserver.workspace = true
 tempfile.workspace = true
 halo-server = { workspace = true, features = ["test-support"] }
+halo-ldap-testserver.workspace = true
+halo-server-ldap.workspace = true
+halo-server-auth.workspace = true
 
 [lints]
 workspace = true
diff --git a/crates/ffi/src/directory_e2e.rs b/crates/ffi/src/directory_e2e.rs
new file mode 100644
index 0000000000000000000000000000000000000000..afd02aa1c9c62712e94191007ec54c1c2033097d
--- /dev/null
+++ b/crates/ffi/src/directory_e2e.rs
@@ -0,0 +1,482 @@
+//! Directory accounts through the FFI against an in-process server and
+//! `halo-ldap-testserver` (spec 2026-11-10 §3.3, §3.4, §7.1): the two-step
+//! sign-in, enrolment, the account's source, and the directory statuses.
+
+use halo_ldap_testserver::{Directory, LdapTestServer, Profile, SEED_PASSWORD, SERVICE_PASSWORD};
+use halo_server::store;
+use halo_server_auth::{totp_at, TotpSecret};
+use halo_server_ldap::{LdapSettings, Preset};
+
+use crate::error::ErrorKind;
+use crate::server_testing::{eventually, Device, Harness};
+use crate::{
+    AccountSource, ServerSignIn, ServerSignInOutcome, ServerStatus, ServerTotpEnrolment,
+    TotpEnrolmentInfo,
+};
+
+/// Past the server's directory re-check interval (the access lifetime).
+const STALE: i64 = 3601;
+
+struct Env {
+    h: Harness,
+    ldap: LdapTestServer,
+}
+
+fn env(require_totp: bool) -> Env {
+    let h = Harness::new();
+    let dir = Directory::seeded(Profile::ActiveDirectory);
+    let ldap = h.rt.block_on(LdapTestServer::start(dir.clone())).unwrap();
+    let mut s = LdapSettings::preset_defaults(Preset::ActiveDirectory);
+    s.enabled = true;
+    s.urls = vec![ldap.url()];
+    s.allow_unencrypted = true;
+    s.bind_dn = dir.service_dn();
+    s.bind_password = SERVICE_PASSWORD.to_string();
+    s.user_base = format!("ou=people,{}", dir.base_dn());
+    s.group_base = format!("ou=groups,{}", dir.base_dn());
+    s.require_totp = require_totp;
+    save(&h, &s);
+    Env { h, ldap }
+}
+
+fn save(h: &Harness, s: &LdapSettings) {
+    let s = s.clone();
+    h.rt.block_on(async {
+        h.server
+            .state
+            .db()
+            .run(move |conn| store::put_ldap_settings(conn, &s))
+            .await
+            .unwrap();
+        h.server.state.reload_directory().await.unwrap();
+    });
+}
+
+fn code(h: &Harness, secret_base32: &str) -> String {
+    let secret = TotpSecret::from_base32(secret_base32).unwrap();
+    format!(
+        "{:06}",
+        totp_at(secret.as_bytes(), h.server.state.now() as u64)
+    )
+}
+
+fn dana_form(h: &Harness, totp: &str) -> ServerSignIn {
+    form_for(h, "dana", totp)
+}
+
+fn form_for(h: &Harness, username: &str, totp: &str) -> ServerSignIn {
+    ServerSignIn {
+        url: h.server.url(),
+        username: username.into(),
+        password: SEED_PASSWORD.into(),
+        totp: totp.into(),
+        device_name: "Mac".into(),
+        platform: "test".into(),
+    }
+}
+
+fn enrolment_info(outcome: ServerSignInOutcome) -> TotpEnrolmentInfo {
+    match outcome {
+        ServerSignInOutcome::TotpEnrolment { info } => info,
+        other => panic!("expected an enrolment, got {other:?}"),
+    }
+}
+
+#[test]
+fn local_sign_in_is_unchanged_when_a_code_is_sent_and_asks_for_one_when_not() {
+    let e = env(false);
+    let mac = Device::new("Mac");
+    let mut form = e.h.sign_in_form("Mac");
+    let code = std::mem::take(&mut form.totp);
+    let outcome = mac
+        .registry
+        .clone()
+        .sign_in_to_server(form.clone())
+        .unwrap();
+    assert!(matches!(outcome, ServerSignInOutcome::TotpRequired));
+    assert!(mac.registry.clone().server_accounts().unwrap().is_empty());
+
+    form.totp = code;
+    let signed = mac
+        .registry
+        .clone()
+        .sign_in_to_server(form)
+        .unwrap()
+        .signed_in();
+    assert!(!signed.has_key_pair);
+    assert_eq!(signed.account.info().source, AccountSource::Local);
+}
+
+#[test]
+fn a_directory_user_enrols_totp_in_the_app_and_cannot_change_the_password() {
+    let e = env(true);
+    let mac = Device::new("Mac");
+    let info = enrolment_info(
+        mac.registry
+            .clone()
+            .sign_in_to_server(dana_form(&e.h, ""))
+            .unwrap(),
+    );
+    assert!(info.otpauth_uri.contains(&info.secret_base32));
+    // Nothing is stored until the enrolment completes.
+    assert!(mac.registry.clone().server_accounts().unwrap().is_empty());
+
+    let wrong = ServerTotpEnrolment {
+        url: e.h.server.url(),
+        token: info.token.clone(),
+        totp: "000000".into(),
+        device_name: "Mac".into(),
+        platform: "test".into(),
+    };
+    assert_eq!(
+        mac.registry
+            .clone()
+            .enrol_totp_on_server(wrong)
+            .unwrap_err()
+            .kind(),
+        ErrorKind::SignInFailed
+    );
+    // A wrong code spends the token: start over.
+    let info = enrolment_info(
+        mac.registry
+            .clone()
+            .sign_in_to_server(dana_form(&e.h, ""))
+            .unwrap(),
+    );
+    let signed = mac
+        .registry
+        .clone()
+        .enrol_totp_on_server(ServerTotpEnrolment {
+            url: e.h.server.url(),
+            token: info.token.clone(),
+            totp: code(&e.h, &info.secret_base32),
+            device_name: "Mac".into(),
+            platform: "test".into(),
+        })
+        .unwrap();
+    let a = signed.account.clone();
+    a.set_listener(Some(mac.listener.clone()));
+    assert!(!signed.has_key_pair);
+    assert_eq!(a.info().source, AccountSource::Directory);
+    assert_eq!(a.info().username, "dana");
+    // The key pair is set up as for any account.
+    a.setup_key_pair("pw".into()).unwrap();
+    a.create_vault("Home".into()).unwrap();
+    eventually("synced", || a.status() == ServerStatus::Synced);
+
+    // Change password: refused, with the directory's message.
+    let err = a
+        .change_password("x".into(), "y".into(), "000000".into())
+        .unwrap_err();
+    assert_eq!(err.kind(), ErrorKind::NotAllowed);
+    assert_eq!(
+        err.to_string(),
+        "Your password is managed by your organisation's directory."
+    );
+
+    // The account survives a relaunch with its source.
+    let mut mac = mac;
+    mac.relaunch();
+    let again = mac.registry.clone().server_accounts().unwrap();
+    assert_eq!(again[0].info().source, AccountSource::Directory);
+
+    // The token is single use; the next sign-in is asked for a code.
+    assert!(mac
+        .registry
+        .clone()
+        .enrol_totp_on_server(ServerTotpEnrolment {
+            url: e.h.server.url(),
+            token: info.token,
+            totp: "123456".into(),
+            device_name: "Mac".into(),
+            platform: "test".into(),
+        })
+        .is_err());
+    assert!(matches!(
+        mac.registry
+            .clone()
+            .sign_in_to_server(dana_form(&e.h, ""))
+            .unwrap(),
+        ServerSignInOutcome::TotpRequired
+    ));
+}
+
+#[test]
+fn a_server_409_for_the_password_maps_to_the_same_refusal() {
+    use halo_server_api::{ApiError, ErrorCode};
+    let err = crate::server_account::from_client(
+        halo_sync_http::ClientError::Api {
+            status: 409,
+            error: ApiError::new(ErrorCode::PasswordManagedByDirectory, "managed"),
+        },
+        "halo.test",
+    );
+    assert_eq!(err.kind(), ErrorKind::NotAllowed);
+    assert_eq!(
+        err.to_string(),
+        "Your password is managed by your organisation's directory."
+    );
+}
+
+#[test]
+fn a_down_directory_at_refresh_shows_its_own_status_and_recovers() {
+    let e = env(false);
+    let mac = Device::new("Mac");
+    let signed = mac
+        .registry
+        .clone()
+        .sign_in_to_server(dana_form(&e.h, ""))
+        .unwrap()
+        .signed_in();
+    let a = signed.account;
+    a.set_listener(Some(mac.listener.clone()));
+    // A vault gives the driver something to pull.
+    a.setup_key_pair("pw".into()).unwrap();
+    let entry = a.create_vault("Home".into()).unwrap();
+    eventually("synced", || a.status() == ServerStatus::Synced);
+
+    e.ldap.set_unreachable(true);
+    e.h.server.clock.advance(STALE);
+    a.sync_now();
+    let host = a.info().host;
+    // The vault's pull hit the refresh; the sign-in stays (no sign-out).
+    eventually("directory unavailable", || {
+        a.vault_status(entry.id.clone())
+            == Some(ServerStatus::DirectoryUnavailable { host: host.clone() })
+    });
+    assert_ne!(a.status(), ServerStatus::SignedOut);
+
+    e.ldap.set_unreachable(false);
+    eventually("synced again", || {
+        a.sync_now();
+        a.status() == ServerStatus::Synced
+            && a.vault_status(entry.id.clone()) == Some(ServerStatus::Synced)
+    });
+}
+
+#[test]
+fn directory_disabled_signs_the_account_out() {
+    let e = env(false);
+    let mac = Device::new("Mac");
+    let a = mac
+        .registry
+        .clone()
+        .sign_in_to_server(dana_form(&e.h, ""))
+        .unwrap()
+        .signed_in()
+        .account;
+    a.set_listener(Some(mac.listener.clone()));
+    a.setup_key_pair("pw".into()).unwrap();
+    a.create_vault("Home".into()).unwrap();
+    eventually("synced", || a.status() == ServerStatus::Synced);
+
+    let mut off = LdapSettings::preset_defaults(Preset::ActiveDirectory);
+    off.enabled = false;
+    save(&e.h, &off);
+    e.h.server.clock.advance(STALE);
+    a.sync_now();
+    eventually("signed out", || a.status() == ServerStatus::SignedOut);
+}
+
+#[test]
+fn records_written_before_directory_accounts_load_as_local() {
+    let e = env(false);
+    let mac = Device::new("Mac");
+    let signed = mac
+        .registry
+        .clone()
+        .sign_in_to_server(e.h.sign_in_form("Mac"))
+        .unwrap()
+        .signed_in();
+    signed.account.sign_out();
+    let path = mac.dir.path().join("servers.json");
+    let mut file: serde_json::Value =
+        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
+    assert_eq!(file["accounts"][0]["source"], "local");
+    file["accounts"][0]
+        .as_object_mut()
+        .unwrap()
+        .remove("source");
+    std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
+    let mut mac = mac;
+    mac.relaunch();
+    let accounts = mac.registry.clone().server_accounts().unwrap();
+    assert_eq!(accounts[0].info().source, AccountSource::Local);
+}
+
+#[test]
+fn the_enrolment_secrets_are_redacted_in_debug_output() {
+    let info = TotpEnrolmentInfo {
+        token: "tok-secret".into(),
+        secret_base32: "SECRETBASE32".into(),
+        otpauth_uri: "otpauth://totp/x?secret=SECRETBASE32".into(),
+    };
+    let request = ServerTotpEnrolment {
+        url: "https://halo.test".into(),
+        token: "tok-secret".into(),
+        totp: "123456".into(),
+        device_name: "Mac".into(),
+        platform: "test".into(),
+    };
+    let outcome = ServerSignInOutcome::TotpEnrolment { info: info.clone() };
+    for text in [
+        format!("{info:?}"),
+        format!("{request:?}"),
+        format!("{outcome:?}"),
+    ] {
+        assert!(!text.contains("tok-secret"), "{text}");
+        assert!(!text.contains("SECRETBASE32"), "{text}");
+        assert!(!text.contains("123456"), "{text}");
+    }
+}
+
+fn enrolment(h: &Harness, info: &TotpEnrolmentInfo) -> ServerTotpEnrolment {
+    ServerTotpEnrolment {
+        url: h.server.url(),
+        token: info.token.clone(),
+        totp: code(h, &info.secret_base32),
+        device_name: "Mac".into(),
+        platform: "test".into(),
+    }
+}
+
+/// Live (not revoked) devices of `username` on the server.
+fn live_devices(h: &Harness, username: &str) -> usize {
+    h.rt.block_on(halo_server::admin::list_devices(&h.server.state))
+        .unwrap()
+        .iter()
+        .filter(|d| d.username == username && d.device.revoked_at.is_none())
+        .count()
+}
+
+#[test]
+fn a_token_this_registry_never_issued_is_refused_without_the_server() {
+    let e = env(true);
+    let mac = Device::new("Mac");
+    let other = Device::new("iPhone");
+    // The token is real, but another registry (device) issued it.
+    let info = enrolment_info(
+        other
+            .registry
+            .clone()
+            .sign_in_to_server(dana_form(&e.h, ""))
+            .unwrap(),
+    );
+    let err = mac
+        .registry
+        .clone()
+        .enrol_totp_on_server(enrolment(&e.h, &info))
+        .unwrap_err();
+    assert_eq!(err.kind(), ErrorKind::SignInFailed);
+    assert_eq!(
+        err.to_string(),
+        "The authenticator setup expired. Sign in again to start over."
+    );
+    // Nothing was spent: the issuing registry can still finish it, and the
+    // account is named as signed in with (trimmed).
+    let signed = other
+        .registry
+        .clone()
+        .enrol_totp_on_server(enrolment(&e.h, &info))
+        .unwrap();
+    assert_eq!(signed.account.info().username, "dana");
+    // A made-up token is refused too.
+    let fake = TotpEnrolmentInfo {
+        token: "made-up".into(),
+        ..info
+    };
+    assert_eq!(
+        mac.registry
+            .clone()
+            .enrol_totp_on_server(enrolment(&e.h, &fake))
+            .unwrap_err()
+            .kind(),
+        ErrorKind::SignInFailed
+    );
+}
+
+#[test]
+fn enrolling_for_another_account_on_the_same_server_is_refused() {
+    let e = env(true);
+    let mac = Device::new("Mac");
+    let ada = mac
+        .registry
+        .clone()
+        .sign_in_to_server(e.h.sign_in_form("Mac"))
+        .unwrap()
+        .signed_in();
+    let info = enrolment_info(
+        mac.registry
+            .clone()
+            .sign_in_to_server(form_for(&e.h, "eli", ""))
+            .unwrap(),
+    );
+    let err = mac
+        .registry
+        .clone()
+        .enrol_totp_on_server(enrolment(&e.h, &info))
+        .unwrap_err();
+    assert_eq!(err.kind(), ErrorKind::Invalid);
+    assert!(err.to_string().contains("already has an account"), "{err}");
+    // The device the enrolment registered was removed again.
+    assert_eq!(live_devices(&e.h, "eli"), 0);
+    let accounts = mac.registry.clone().server_accounts().unwrap();
+    assert_eq!(accounts.len(), 1);
+    assert_eq!(accounts[0].info().account_id, ada.account.info().account_id);
+}
+
+#[test]
+fn enrolling_an_already_signed_in_account_revokes_its_old_session() {
+    let e = env(false);
+    let mac = Device::new("Mac");
+    let first = mac
+        .registry
+        .clone()
+        .sign_in_to_server(dana_form(&e.h, ""))
+        .unwrap()
+        .signed_in();
+    let old_device = first.account.info().device_id;
+    assert_eq!(live_devices(&e.h, "dana"), 1);
+
+    // The server now wants a second factor dana hasn't enrolled.
+    let mut on = LdapSettings::preset_defaults(Preset::ActiveDirectory);
+    on.enabled = true;
+    on.urls = vec![e.ldap.url()];
+    on.allow_unencrypted = true;
+    let dir = Directory::seeded(Profile::ActiveDirectory);
+    on.bind_dn = dir.service_dn();
+    on.bind_password = SERVICE_PASSWORD.to_string();
+    on.user_base = format!("ou=people,{}", dir.base_dn());
+    on.group_base = format!("ou=groups,{}", dir.base_dn());
+    on.require_totp = true;
+    save(&e.h, &on);
+    let info = enrolment_info(
+        mac.registry
+            .clone()
+            .sign_in_to_server(dana_form(&e.h, ""))
+            .unwrap(),
+    );
+    let again = mac
+        .registry
+        .clone()
+        .enrol_totp_on_server(enrolment(&e.h, &info))
+        .unwrap();
+    assert!(std::sync::Arc::ptr_eq(&again.account, &first.account));
+    assert_ne!(again.account.info().device_id, old_device);
+    eventually("the old device is revoked", || {
+        live_devices(&e.h, "dana") == 1
+    });
+}
+
+#[test]
+fn a_directory_down_at_sign_in_has_its_own_error_kind() {
+    let e = env(false);
+    e.ldap.set_unreachable(true);
+    let mac = Device::new("Mac");
+    let err = mac
+        .registry
+        .clone()
+        .sign_in_to_server(dana_form(&e.h, ""))
+        .unwrap_err();
+    assert_eq!(err.kind(), ErrorKind::DirectoryUnavailable);
+}
diff --git a/crates/ffi/src/error.rs b/crates/ffi/src/error.rs
index 89451ccb75d85a79f3b501deadcae4d9180fc0b0..cba6d77aed1c253da50c78713d397ce986aded2f 100644
--- a/crates/ffi/src/error.rs
+++ b/crates/ffi/src/error.rs
@@ -35,6 +35,9 @@ pub enum ErrorKind {
     ServerUnreachable,
     /// The server refused this device's session: sign in again.
     SignedOut,
+    /// The server is up but can't reach its LDAP / Active Directory server
+    /// (at sign-in or enrolment). Retryable; the sign-in is not rejected.
+    DirectoryUnavailable,
     /// The server needs a newer version of Halo.
     UpdateRequired,
     /// Another device set up the key pair first: unlock it with the passphrase.
diff --git a/crates/ffi/src/lib.rs b/crates/ffi/src/lib.rs
index 22fedf4b6e20c9670dd9966d1078daddcc1a13a6..504561008a7591ded7054d1ddd09da51ef110ed4 100644
--- a/crates/ffi/src/lib.rs
+++ b/crates/ffi/src/lib.rs
@@ -7,6 +7,8 @@ uniffi::setup_scaffolding!();
 
 mod backup;
 mod credentials;
+#[cfg(test)]
+mod directory_e2e;
 mod error;
 mod fb;
 mod graphical;
@@ -67,8 +69,9 @@ pub use proxmox::{GuestSummaryRecord, PowerActionRecord, ProxmoxListError, Serve
 pub use registry::{BackupAdd, VaultEntry, VaultKind, VaultRegistry};
 pub use server_access::{SavedSignIn, VaultAccess};
 pub use server_account::{
-    server_invite_info, KeyPairSetup, ServerAccount, ServerAccountInfo, ServerAccountListener,
-    ServerInvite, ServerSignIn, ServerSignedIn, ServerStatus, ServerVaultInfo,
+    server_invite_info, AccountSource, KeyPairSetup, ServerAccount, ServerAccountInfo,
+    ServerAccountListener, ServerInvite, ServerSignIn, ServerSignInOutcome, ServerSignedIn,
+    ServerStatus, ServerTotpEnrolment, ServerVaultInfo, TotpEnrolmentInfo,
 };
 pub use server_members::{
     CredentialChoice, CredentialScope, FingerprintInfo, KeyTrust, MemberInfo, MemberRole,
diff --git a/crates/ffi/src/server_account.rs b/crates/ffi/src/server_account.rs
index 70a7f2ff845541f7c2562d0b9001a3d4a6fd1e3d..5d6d8aaa0392480930d5405d30c314bcd1b2fa1e 100644
--- a/crates/ffi/src/server_account.rs
+++ b/crates/ffi/src/server_account.rs
@@ -29,11 +29,12 @@ use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
 use halo_core_store::VaultKeys;
 use halo_core_vault::{create_user_keys, RecoveryKey, UserKeyPair, UserPublicKeys, VaultKey};
 use halo_server_api::{
-    Blob, ChangePasswordRequest, DeviceInfo, ErrorCode, KeyPair, PassphraseUpdate, SignInRequest,
+    Blob, ChangePasswordRequest, DeviceInfo, EnrolTotpRequest, ErrorCode, KeyPair,
+    PassphraseUpdate, SignInRequest, SignInResponse,
 };
 use halo_sync_http::{
-    ApiClient, ClientError, ServerSync, ServerUrl, Session, SyncObserver, SyncState, Timing,
-    TokenSink, VaultEvent,
+    ApiClient, ClientError, ServerSync, ServerUrl, Session, SignInAnswer, SyncObserver, SyncState,
+    Timing, TokenSink, VaultEvent,
 };
 use serde::{Deserialize, Serialize};
 use tokio::runtime::Runtime;
@@ -104,8 +105,36 @@ struct AccountRecord {
     username: String,
     user_id: Uuid,
     device_id: Uuid,
+    /// Records written before directory accounts existed have none: local.
+    #[serde(default)]
+    source: AccountSource,
 }
 
+/// Where an account's password lives.
+#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
+#[serde(rename_all = "snake_case")]
+pub enum AccountSource {
+    /// A Halo account with its own password.
+    #[default]
+    Local,
+    /// The organisation's directory (LDAP / Active Directory) checks the
+    /// password: Halo can't change it.
+    Directory,
+}
+
+impl From<halo_server_api::AccountSource> for AccountSource {
+    fn from(s: halo_server_api::AccountSource) -> Self {
+        match s {
+            halo_server_api::AccountSource::Local => AccountSource::Local,
+            halo_server_api::AccountSource::Ldap => AccountSource::Directory,
+        }
+    }
+}
+
+/// Shown when a directory account tries to change its password, here or at
+/// the server (409).
+const PASSWORD_MANAGED: &str = "Your password is managed by your organisation's directory.";
+
 #[derive(Serialize, Deserialize)]
 struct AccountsFile {
     version: u32,
@@ -176,6 +205,9 @@ pub struct ServerAccountInfo {
     pub key_pair_unlocked: bool,
     /// From the last token response: ask for the passphrase every N days.
     pub passphrase_every_days: Option<u32>,
+    /// `Directory`: the password is the organisation's; `change_password`
+    /// is refused, so hide it.
+    pub source: AccountSource,
 }
 
 /// Sync state shown per server and per vault.
@@ -189,6 +221,12 @@ pub enum ServerStatus {
     },
     /// "Sign in again". Queued edits are kept.
     SignedOut,
+    /// "Can't reach the directory": the server is up but can't check the
+    /// organisation's directory. The sign-in is kept; retried with backoff,
+    /// and vaults keep working offline.
+    DirectoryUnavailable {
+        host: String,
+    },
     /// "Update Halo to keep syncing".
     UpdateRequired,
     /// A local problem keeps sync from working (e.g. the Keychain refused the
@@ -204,9 +242,7 @@ impl From<SyncState> for ServerStatus {
             SyncState::Synced => ServerStatus::Synced,
             SyncState::Syncing => ServerStatus::Syncing,
             SyncState::Offline { host } => ServerStatus::Offline { host },
-            // Plan L3 Task 2 gives this its own status; until then the app
-            // sees it as the server being out of reach.
-            SyncState::DirectoryUnavailable { host } => ServerStatus::Offline { host },
+            SyncState::DirectoryUnavailable { host } => ServerStatus::DirectoryUnavailable { host },
             SyncState::SignedOut => ServerStatus::SignedOut,
             SyncState::UpdateRequired { .. } => ServerStatus::UpdateRequired,
             SyncState::Error { message } => ServerStatus::Error { message },
@@ -255,6 +291,69 @@ impl fmt::Debug for ServerSignedIn {
     }
 }
 
+/// A directory account's new authenticator secret, to show as a QR code
+/// and as text. Secret: give the token back with the first code
+/// (`enrol_totp_on_server`); never log or store it.
+#[derive(Clone, PartialEq, Eq, uniffi::Record)]
+pub struct TotpEnrolmentInfo {
+    pub token: String,
+    pub secret_base32: String,
+    pub otpauth_uri: String,
+}
+
+impl fmt::Debug for TotpEnrolmentInfo {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.write_str("TotpEnrolmentInfo(***)")
+    }
+}
+
+/// What signing in came to.
+#[derive(Debug, Clone, uniffi::Enum)]
+pub enum ServerSignInOutcome {
+    SignedIn {
+        signed_in: ServerSignedIn,
+    },
+    /// Ask for the authenticator code and sign in again with it.
+    TotpRequired,
+    /// A directory account's first sign-in: show the secret, ask for the
+    /// first code, then `enrol_totp_on_server`.
+    TotpEnrolment {
+        info: TotpEnrolmentInfo,
+    },
+}
+
+#[cfg(test)]
+impl ServerSignInOutcome {
+    /// The signed-in result; anything else fails the test.
+    pub(crate) fn signed_in(self) -> ServerSignedIn {
+        match self {
+            ServerSignInOutcome::SignedIn { signed_in } => signed_in,
+            other => panic!("expected SignedIn, got {other:?}"),
+        }
+    }
+}
+
+/// Completes an enrolment.
+#[derive(Clone, uniffi::Record)]
+pub struct ServerTotpEnrolment {
+    /// The server, as in `ServerSignIn`.
+    pub url: String,
+    /// `TotpEnrolmentInfo.token`.
+    pub token: String,
+    /// The first code from the authenticator.
+    pub totp: String,
+    pub device_name: String,
+    pub platform: String,
+}
+
+impl fmt::Debug for ServerTotpEnrolment {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.debug_struct("ServerTotpEnrolment")
+            .field("url", &self.url)
+            .finish_non_exhaustive()
+    }
+}
+
 /// A first device's new key pair.
 #[derive(Clone, uniffi::Record)]
 pub struct KeyPairSetup {
@@ -348,19 +447,33 @@ pub trait ServerAccountListener: Send + Sync {
 /// back once an admin enables it.
 const ACCOUNT_DISABLED: &str = "This account is disabled. Ask your server's admin.";
 
+const DIRECTORY_DISABLED: &str =
+    "Your organisation's directory no longer lets this account sign in. Ask your admin.";
+
+fn enrolment_expired() -> HaloError {
+    HaloError::new(
+        ErrorKind::SignInFailed,
+        "The authenticator setup expired. Sign in again to start over.",
+        true,
+    )
+}
+
 pub(crate) fn from_client(e: ClientError, host: &str) -> HaloError {
     use ErrorKind as K;
     match e {
         ClientError::SignedOut(Some(ErrorCode::UserDisabled)) => {
             HaloError::new(K::SignedOut, ACCOUNT_DISABLED, false)
         }
+        ClientError::SignedOut(Some(ErrorCode::DirectoryDisabled)) => {
+            HaloError::new(K::SignedOut, DIRECTORY_DISABLED, false)
+        }
         ClientError::Unreachable(_) => HaloError::new(
             K::ServerUnreachable,
             format!("Can't reach {host}. Check the address and your connection."),
             true,
         ),
         ClientError::DirectoryUnavailable => HaloError::new(
-            K::ServerUnreachable,
+            K::DirectoryUnavailable,
             format!("{host} can't reach its directory. Try again later."),
             true,
         ),
@@ -407,6 +520,14 @@ pub(crate) fn from_client(e: ClientError, host: &str) -> HaloError {
                 true,
             ),
             ErrorCode::UserDisabled => HaloError::new(K::SignedOut, ACCOUNT_DISABLED, false),
+            ErrorCode::DirectoryDisabled => HaloError::new(K::SignedOut, DIRECTORY_DISABLED, false),
+            ErrorCode::PasswordManagedByDirectory => HaloError::not_allowed(PASSWORD_MANAGED),
+            ErrorCode::EnrolmentExpired => enrolment_expired(),
+            ErrorCode::DirectoryUnavailable => HaloError::new(
+                K::DirectoryUnavailable,
+                format!("{host} can't reach its directory. Try again later."),
+                true,
+            ),
             code if code.requires_sign_in() => {
                 HaloError::new(K::SignedOut, format!("Sign in to {host} again."), false)
             }
@@ -1021,6 +1142,7 @@ impl ServerAccount {
             plain_http: self.shared.url.is_plain_http(),
             key_pair_unlocked: inner.keys.is_some(),
             passphrase_every_days: settings.and_then(|s| s.passphrase_every_days),
+            source: inner.record.source,
         }
     }
 
@@ -1198,6 +1320,9 @@ impl ServerAccount {
         new: String,
         totp: String,
     ) -> Result<(), HaloError> {
+        if lock(&self.shared.inner).record.source == AccountSource::Directory {
+            return Err(HaloError::not_allowed(PASSWORD_MANAGED));
+        }
         let request = ChangePasswordRequest { current, new, totp };
         let result = self.shared.call(|api, access| {
             let request = request.clone();
@@ -1513,6 +1638,62 @@ impl ServerAccount {
 #[derive(Default)]
 pub(crate) struct Accounts {
     map: HashMap<String, Arc<ServerAccount>>,
+    /// Enrolments `sign_in_to_server` handed out and not yet finished.
+    enrolments: Vec<PendingEnrolment>,
+}
+
+/// How long the server keeps an enrolment token.
+const ENROLMENT_LIFETIME: std::time::Duration = std::time::Duration::from_secs(600);
+/// How many unfinished enrolments are remembered.
+const ENROLMENTS_KEPT: usize = 8;
+
+/// Who an enrolment token was issued to. Only the token's hash is kept.
+struct PendingEnrolment {
+    token_hash: [u8; 32],
+    url: String,
+    username: String,
+    issued: std::time::Instant,
+}
+
+impl Drop for PendingEnrolment {
+    fn drop(&mut self) {
+        self.token_hash.zeroize();
+        self.username.zeroize();
+    }
+}
+
+fn hash_token(token: &str) -> [u8; 32] {
+    use sha2::{Digest, Sha256};
+    Sha256::digest(token.as_bytes()).into()
+}
+
+impl Accounts {
+    fn remember_enrolment(&mut self, token: &str, url: &str, username: &str) {
+        self.enrolments
+            .retain(|e| e.issued.elapsed() < ENROLMENT_LIFETIME);
+        while self.enrolments.len() >= ENROLMENTS_KEPT {
+            self.enrolments.remove(0);
+        }
+        self.enrolments.push(PendingEnrolment {
+            token_hash: hash_token(token),
+            url: url.to_owned(),
+            username: username.to_owned(),
+            issued: std::time::Instant::now(),
+        });
+    }
+
+    /// The username the token was issued to, if this registry issued it for
+    /// `url` and it's still fresh. Single use: the entry is removed.
+    fn take_enrolment(&mut self, token: &str, url: &str) -> Option<String> {
+        self.enrolments
+            .retain(|e| e.issued.elapsed() < ENROLMENT_LIFETIME);
+        let hash = hash_token(token);
+        let at = self
+            .enrolments
+            .iter()
+            .position(|e| e.token_hash == hash && e.url == url)?;
+        Some(self.enrolments.remove(at).username.clone())
+    }
 }
 
 impl Accounts {
@@ -1522,6 +1703,70 @@ impl Accounts {
 }
 
 impl VaultRegistry {
+    /// Everything after the server accepted a sign-in: the account record,
+    /// the new session, the old session's revocation, the sync driver.
+    fn finish_sign_in(
+        self: &Arc<Self>,
+        api: ApiClient,
+        url: &ServerUrl,
+        username: &str,
+        resp: SignInResponse,
+    ) -> Result<ServerSignedIn, HaloError> {
+        let record = AccountRecord {
+            account_id: resp.user_id.to_string(),
+            url: url.to_string(),
+            username: username.to_owned(),
+            user_id: resp.user_id,
+            device_id: resp.device_id,
+            source: resp.source.into(),
+        };
+        let existing = read_accounts(self.root())?;
+        if let Some(other) = existing
+            .iter()
+            .find(|a| a.url == record.url && a.account_id != record.account_id)
+        {
+            // Don't leave a registered device behind.
+            let _ = block_on(api.sign_out(&resp.access));
+            return Err(HaloError::invalid(&format!(
+                "This server already has an account on this Mac or iPhone ({}). Sign out of it and remove it first.",
+                other.username
+            )));
+        }
+        let account = {
+            let mut accounts = self.accounts()?;
+            self.account_from(&mut accounts, record.clone())?
+        };
+        lock(&account.shared.inner).record = record;
+        account.save_record()?;
+        let session = Arc::new(Session::signed_in(
+            api,
+            &resp,
+            Arc::new(Sink {
+                shared: Arc::downgrade(&account.shared),
+            }),
+        ));
+        // The new session replaces the old one; the keys stay if unlocked. A
+        // device still signed in is revoked on the server first (best effort),
+        // so signing in again leaves no live device behind. Its sync stops
+        // before that, so its own sign-out doesn't lock this account's vaults.
+        let (old, driver) = {
+            let mut inner = lock(&account.shared.inner);
+            (inner.session.take(), inner.sync.take())
+        };
+        if let Some(driver) = driver {
+            driver.stop();
+        }
+        if let Some(old) = old {
+            account.shared.revoke_session(&old);
+        }
+        account.shared.start(session)?;
+        Ok(ServerSignedIn {
+            account,
+            refresh_token: resp.refresh.clone(),
+            has_key_pair: resp.has_keypair,
+        })
+    }
+
     fn account_from(
         self: &Arc<Self>,
         accounts: &mut Accounts,
@@ -1566,10 +1811,15 @@ impl VaultRegistry {
     /// signed in there is revoked on the server first. Another user on
     /// a server that already has an account is refused: sign that one out
     /// and remove it first.
+    ///
+    /// Without a code, an account that needs one answers `TotpRequired`; a
+    /// directory account that hasn't set up an authenticator answers
+    /// `TotpEnrolment` (finish with `enrol_totp_on_server`). Nothing is
+    /// stored until the sign-in succeeds.
     pub fn sign_in_to_server(
         self: Arc<Self>,
         request: ServerSignIn,
-    ) -> Result<ServerSignedIn, HaloError> {
+    ) -> Result<ServerSignInOutcome, HaloError> {
         let url = ServerUrl::parse(&request.url).map_err(|e| HaloError::invalid(&e.to_string()))?;
         let api = ApiClient::new(url.clone());
         let mut wire = SignInRequest {
@@ -1581,61 +1831,63 @@ impl VaultRegistry {
                 platform: request.platform,
             },
         };
-        let result = block_on(api.sign_in(&wire))?;
+        let result = block_on(api.sign_in_answer(&wire))?;
         wire.password.zeroize();
-        let resp = result.map_err(|e| from_client(e, url.host()))?;
-        let record = AccountRecord {
-            account_id: resp.user_id.to_string(),
-            url: url.to_string(),
-            username: wire.username.clone(),
-            user_id: resp.user_id,
-            device_id: resp.device_id,
-        };
-        let existing = read_accounts(self.root())?;
-        if let Some(other) = existing
-            .iter()
-            .find(|a| a.url == record.url && a.account_id != record.account_id)
-        {
-            // Don't leave a registered device behind.
-            let _ = block_on(api.sign_out(&resp.access));
-            return Err(HaloError::invalid(&format!(
-                "This server already has an account on this Mac or iPhone ({}). Sign out of it and remove it first.",
-                other.username
-            )));
+        match result.map_err(|e| from_client(e, url.host()))? {
+            SignInAnswer::SignedIn(resp) => {
+                let signed_in = self.finish_sign_in(api, &url, &wire.username, resp)?;
+                Ok(ServerSignInOutcome::SignedIn { signed_in })
+            }
+            SignInAnswer::TotpRequired => Ok(ServerSignInOutcome::TotpRequired),
+            SignInAnswer::TotpEnrolment(info) => {
+                self.accounts()?
+                    .remember_enrolment(&info.token, &url.to_string(), &wire.username);
+                Ok(ServerSignInOutcome::TotpEnrolment {
+                    info: TotpEnrolmentInfo {
+                        token: info.token,
+                        secret_base32: info.secret_base32,
+                        otpauth_uri: info.otpauth_uri,
+                    },
+                })
+            }
         }
-        let account = {
-            let mut accounts = self.accounts()?;
-            self.account_from(&mut accounts, record.clone())?
+    }
+
+    /// Confirms a directory account's first authenticator code and signs in
+    /// (registering this device), exactly as `sign_in_to_server` does when it
+    /// signs in. An expired or used token is `signInFailed`: sign in again.
+    pub fn enrol_totp_on_server(
+        self: Arc<Self>,
+        request: ServerTotpEnrolment,
+    ) -> Result<ServerSignedIn, HaloError> {
+        let url = ServerUrl::parse(&request.url).map_err(|e| HaloError::invalid(&e.to_string()))?;
+        // Only a token this registry issued for this server is sent: the
+        // reply names no user, so the username comes from that sign-in. The
+        // token is single use here as on the server.
+        let username = self
+            .accounts()?
+            .take_enrolment(&request.token, &url.to_string());
+        let mut request = request;
+        let Some(username) = username else {
+            request.token.zeroize();
+            request.totp.zeroize();
+            return Err(enrolment_expired());
         };
-        lock(&account.shared.inner).record = record;
-        account.save_record()?;
-        let session = Arc::new(Session::signed_in(
-            api,
-            &resp,
-            Arc::new(Sink {
-                shared: Arc::downgrade(&account.shared),
-            }),
-        ));
-        // The new session replaces the old one; the keys stay if unlocked. A
-        // device still signed in is revoked on the server first (best effort),
-        // so signing in again leaves no live device behind. Its sync stops
-        // before that, so its own sign-out doesn't lock this account's vaults.
-        let (old, driver) = {
-            let mut inner = lock(&account.shared.inner);
-            (inner.session.take(), inner.sync.take())
+        let api = ApiClient::new(url.clone());
+        let mut wire = EnrolTotpRequest {
+            enrolment_token: std::mem::take(&mut request.token),
+            totp: request.totp.trim().to_owned(),
+            device: DeviceInfo {
+                name: request.device_name,
+                platform: request.platform,
+            },
         };
-        if let Some(driver) = driver {
-            driver.stop();
-        }
-        if let Some(old) = old {
-            account.shared.revoke_session(&old);
-        }
-        account.shared.start(session)?;
-        Ok(ServerSignedIn {
-            account,
-            refresh_token: resp.refresh.clone(),
-            has_key_pair: resp.has_keypair,
-        })
+        request.totp.zeroize();
+        let result = block_on(api.enrol_totp(&wire))?;
+        wire.enrolment_token.zeroize();
+        wire.totp.zeroize();
+        let resp = result.map_err(|e| from_client(e, url.host()))?;
+        self.finish_sign_in(api, &url, &username, resp)
     }
 
     /// Forgets an account that no vault uses any more. A signed-in device is
@@ -1989,7 +2241,12 @@ mod tests {
         // Signing in again (new password) reuses the account and its vault.
         let mut form = h.sign_in_form("Mac");
         form.password = "password-2".into();
-        let again = mac.registry.clone().sign_in_to_server(form).unwrap();
+        let again = mac
+            .registry
+            .clone()
+            .sign_in_to_server(form)
+            .unwrap()
+            .signed_in();
         assert!(Arc::ptr_eq(&again.account, &a));
         assert!(again.has_key_pair);
         a.unlock_key_pair("pw".into()).unwrap();
@@ -2039,7 +2296,8 @@ mod tests {
                 device_name: "Mac".into(),
                 platform: "test".into(),
             })
-            .unwrap();
+            .unwrap()
+            .signed_in();
         let a = signed.account;
         a.set_listener(Some(mac.listener.clone()));
         a.setup_key_pair("pw".into()).unwrap();
diff --git a/crates/ffi/src/server_testing.rs b/crates/ffi/src/server_testing.rs
index 7ae69299f9785bcfba60c7a7bf1316570a514c10..65023bea925f174ec7f6ac912f5d6f64108914fc 100644
--- a/crates/ffi/src/server_testing.rs
+++ b/crates/ffi/src/server_testing.rs
@@ -53,7 +53,8 @@ impl Harness {
             .registry
             .clone()
             .sign_in_to_server(self.sign_in_form_for(user, &device.name))
-            .unwrap();
+            .unwrap()
+            .signed_in();
         signed.account.set_listener(Some(device.listener.clone()));
         signed
     }
@@ -63,7 +64,8 @@ impl Harness {
             .registry
             .clone()
             .sign_in_to_server(self.sign_in_form(&device.name))
-            .unwrap();
+            .unwrap()
+            .signed_in();
         signed.account.set_listener(Some(device.listener.clone()));
         signed
     }
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
feat(ffi): sign in with directory accounts and enrol TOTP in the app

sign_in_to_server now returns an outcome (signed in, TOTP required, or
TOTP enrolment); enrol_totp_on_server completes an enrolment through the
same post-sign-in path. Accounts persist their source (older records load
as local), directory accounts can't change their password, and a down
directory at refresh shows ServerStatus::DirectoryUnavailable.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````

### Task 3: feat(ffi): manage directory group rules from a vault's members

**Draft commit:** `3452f67` (the tree this task must reproduce outside `docs/`).

**Files:**
- Modify `crates/ffi/src/lib.rs`
- Modify `crates/ffi/src/server_account.rs`
- Modify `crates/ffi/src/server_lying_tests.rs`
- Modify `crates/ffi/src/server_members.rs`
- Create `crates/ffi/src/server_rules.rs`
- Create `crates/ffi/src/server_rules_tests.rs`
- Modify `crates/ffi/src/server_testing.rs`

**Interfaces:**
- Produces: `VaultMembers.{rules(), searchGroups(query:), addRule(groupDn:groupName:role:scope:), removeRule(ruleId:)}`; `GroupRuleInfo`, `DirectoryGroupInfo`; `MemberInfo.viaGroups`; listener `groupRulesRemovedByAdmin(entryId:groupNames:)`.

**Tests:** Rules of each scope; §6.3 before a None or Selected rule on a legacy vault; refusals (Manager rule, bad names, unknown credentials, non-Manager, duplicates); removal and no-op; administrator removals signed once at unlock and announced; a lying server flagging a live rule; one pass per vault for concurrent unlocks; group search.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/ffi/src/lib.rs b/crates/ffi/src/lib.rs
index 504561008a7591ded7054d1ddd09da51ef110ed4..2f976e751703984bcc5c2455c06c6b3b67d36f71 100644
--- a/crates/ffi/src/lib.rs
+++ b/crates/ffi/src/lib.rs
@@ -34,6 +34,9 @@ mod server_move;
 mod server_rotation;
 #[cfg(test)]
 mod server_rotation_tests;
+mod server_rules;
+#[cfg(test)]
+mod server_rules_tests;
 #[cfg(test)]
 mod server_testing;
 mod server_trust;
@@ -79,6 +82,7 @@ pub use server_members::{
 };
 pub use server_move::ServerMoveProgress;
 pub use server_rotation::TrustProblem;
+pub use server_rules::{DirectoryGroupInfo, GroupRuleInfo};
 pub use session::{
     CertificateKind, CloseReason, CredentialAnswer, CredentialPromptKind, InsecureKind,
     KbdQuestion, NetworkKind, PromptReason, SessionEvent, SessionState, SshSession, TrustKind,
diff --git a/crates/ffi/src/server_account.rs b/crates/ffi/src/server_account.rs
index 5d6d8aaa0392480930d5405d30c314bcd1b2fa1e..f5ef5422bd4736558333ab4c518c11fcc65ce58c 100644
--- a/crates/ffi/src/server_account.rs
+++ b/crates/ffi/src/server_account.rs
@@ -438,6 +438,12 @@ pub trait ServerAccountListener: Send + Sync {
     /// (shared-vault spec §5.4): show a notice for each, such as "bob was
     /// removed by the server administrator".
     fn members_removed_by_admin(&self, entry_id: String, usernames: Vec<String>);
+    /// This device, as a Manager, signed the removal of group rules (their
+    /// group names, from the verified log) that the server reported as
+    /// deleted by an administrator. Called only when at least one was
+    /// signed. The removal was signed on the server's word alone: that is
+    /// bounded to removing rules, which can never grant anyone access.
+    fn group_rules_removed_by_admin(&self, entry_id: String, group_names: Vec<String>);
 }
 
 // --- errors ----------------------------------------------------------------------
@@ -1495,6 +1501,7 @@ impl ServerAccount {
             driver.keys_changed(vault);
         }
         crate::server_rotation::rotate_if_due(&self.handle(), &core, &entry_id);
+        crate::server_rules::sign_admin_removed_in_background(&self.handle(), &entry_id);
         Ok(handoff)
     }
 }
diff --git a/crates/ffi/src/server_lying_tests.rs b/crates/ffi/src/server_lying_tests.rs
index ddf321a98128c8b8d9aa158055199e9517a0a6d4..d7d023de8ef12244b6818a8d4f7233dc9ad17bc4 100644
--- a/crates/ffi/src/server_lying_tests.rs
+++ b/crates/ffi/src/server_lying_tests.rs
@@ -338,3 +338,61 @@ fn a_server_that_hides_the_rotation_a_signed_remove_needs_still_gets_one() {
         Some("rotate")
     );
 }
+
+#[test]
+fn a_server_that_flags_a_live_rule_gets_only_that_rule_removed() {
+    use halo_vault_log::{Role, Rule, Scope};
+    let t = trio();
+    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
+    let rule = Uuid::parse_str(
+        &t.m.add_rule(
+            "cn=eng,dc=x".into(),
+            "eng".into(),
+            MemberRole::Editor,
+            all(),
+        )
+        .unwrap(),
+    )
+    .unwrap();
+    let lie = liar(&t);
+    let vault = lie.vault;
+    // No administrator removed it, and the server also invents a rule.
+    let invented = Rule {
+        id: Uuid::new_v4(),
+        group_dn: "cn=made-up,dc=x".into(),
+        group_name: "made-up".into(),
+        role: Role::Viewer,
+        scope: Scope::All,
+    };
+    tamper(&t.h, move |conn| {
+        halo_server::store::insert_rule(conn, vault, &invented, 1_700_000_100)?;
+        halo_server::store::admin_remove_rule(conn, vault, invented.id, 1_700_000_101)?;
+        halo_server::store::admin_remove_rule(conn, vault, rule, 1_700_000_101)?;
+        Ok(())
+    });
+    let members_before = t.info().members; // also refreshes the cached log
+    let before: Vec<&'static str> = log_of(&t.ada_core)
+        .iter()
+        .map(|e| e.body().kind_name())
+        .collect();
+
+    t.ada_core.lock();
+    t.ada.unlock_vault(t.entry.id.clone()).unwrap();
+    eventually("the manager was told", || {
+        !t.d_ada.listener.rules_removed.lock().unwrap().is_empty()
+    });
+    assert_eq!(
+        t.d_ada.listener.rules_removed.lock().unwrap()[0],
+        (t.entry.id.clone(), vec!["eng".to_string()])
+    );
+    t.m.list().unwrap();
+    let after: Vec<&'static str> = log_of(&t.ada_core)
+        .iter()
+        .map(|e| e.body().kind_name())
+        .collect();
+    assert_eq!(after[..before.len()], before[..]);
+    assert_eq!(after[before.len()..], ["rule_remove"]);
+    assert_eq!(t.info().members, members_before);
+    assert!(t.m.rules().unwrap().is_empty());
+    assert!(problems(&t.d_ada).is_empty());
+}
diff --git a/crates/ffi/src/server_members.rs b/crates/ffi/src/server_members.rs
index 68498dd3e5858e0a97205168ae5681a615649314..b2c6703c4e80ccf67b7adc0f8b8f755efca6ccca 100644
--- a/crates/ffi/src/server_members.rs
+++ b/crates/ffi/src/server_members.rs
@@ -106,6 +106,9 @@ pub struct MemberInfo {
     pub is_me: bool,
     /// An administrator cut this member off; their removal is pending.
     pub departed: bool,
+    /// The names of the directory groups whose rules keep this membership
+    /// (empty for a membership made by hand).
+    pub via_groups: Vec<String>,
 }
 
 #[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
@@ -143,7 +146,7 @@ pub(crate) fn role_out(role: Role) -> MemberRole {
     }
 }
 
-fn role_in(role: MemberRole) -> Role {
+pub(crate) fn role_in(role: MemberRole) -> Role {
     match role {
         MemberRole::Viewer => Role::Viewer,
         MemberRole::Editor => Role::Editor,
@@ -163,7 +166,7 @@ pub(crate) fn scope_out(scope: &Scope) -> CredentialScope {
 
 /// The log's scope for what the app chose: ids parsed, sorted and de-duplicated
 /// (the log's canonical form).
-fn scope_in(scope: CredentialScope) -> Result<Scope, HaloError> {
+pub(crate) fn scope_in(scope: CredentialScope) -> Result<Scope, HaloError> {
     Ok(match scope {
         CredentialScope::All => Scope::All,
         CredentialScope::None => Scope::None,
@@ -316,7 +319,7 @@ impl VaultMembers {
     /// with the unlocked vault's keys. A vault whose keys fall behind the
     /// log's (another Manager rotated and this device hasn't followed yet) is
     /// "try again".
-    fn refresh(&self) -> Result<Fresh, HaloError> {
+    pub(crate) fn refresh(&self) -> Result<Fresh, HaloError> {
         let fresh = self.refresh_unchecked()?;
         if fresh.keys.key_id != fresh.state.key_id {
             return Err(stale());
@@ -732,6 +735,7 @@ impl VaultMembers {
             .map(|m| (m.user_id, (m.username, m.admin_removed)))
             .collect();
         let me = self.my_id();
+        let group_names = crate::server_rules::group_names(&fresh.log);
         let mut members = Vec::new();
         for (id, member) in &fresh.state.members {
             let pin = fresh.pins.get(*id)?;
@@ -756,6 +760,7 @@ impl VaultMembers {
                 fingerprint: fingerprint_info(*id, &public_of(&member.keys)),
                 is_me: *id == me,
                 departed,
+                via_groups: crate::server_rules::via_groups(&group_names, &member.via_rules),
             });
         }
         members.sort_by(|a, b| {
diff --git a/crates/ffi/src/server_rules.rs b/crates/ffi/src/server_rules.rs
new file mode 100644
index 0000000000000000000000000000000000000000..961dca895b2773e116a6ff13f3efb03ed9c480db
--- /dev/null
+++ b/crates/ffi/src/server_rules.rs
@@ -0,0 +1,390 @@
+//! Directory group rules in a vault's members screen (LDAP spec §5.1-§5.3,
+//! §5.7, §7.1): which groups grant access, adding and removing a rule, and
+//! signing the removal of rules a server administrator deleted.
+//!
+//! A rule is a signed `rule_add` / `rule_remove` log entry, posted like any
+//! member change ([`VaultMembers::mutate`]: verified fresh head, one retry on
+//! `log_conflict`). The verified log is authoritative for which rules are
+//! live and what they grant; the server's `GET /rules` only adds the number
+//! of matching users and whether an administrator deleted the rule. A rule
+//! names credential ids only: the `add` or `change` that fulfils it carries
+//! the key commitments.
+
+use std::collections::{HashMap, HashSet};
+use std::sync::{Arc, Mutex, OnceLock};
+
+use halo_server_api::{AppendLogRequest, Blob};
+use halo_vault_log::{
+    EntryBody, LogEntry, Role, Rule, Scope, MAX_GROUP_DN_LEN, MAX_GROUP_NAME_LEN,
+};
+use uuid::Uuid;
+
+use crate::error::HaloError;
+use crate::server_account::ServerAccount;
+use crate::server_members::{
+    role_in, role_out, scope_in, scope_out, sign, CredentialScope, MemberRole, Posting,
+    RotationReason, Step, VaultMembers,
+};
+use crate::server_trust::now_secs;
+
+/// One group rule of a vault.
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct GroupRuleInfo {
+    pub rule_id: String,
+    pub group_dn: String,
+    pub group_name: String,
+    pub role: MemberRole,
+    pub scope: CredentialScope,
+    /// Active directory users in the group now, as the server counts them.
+    pub matching_users: u32,
+    /// A server administrator deleted the rule; a Manager's app signs its
+    /// removal the next time it opens the vault.
+    pub removed_by_admin: bool,
+}
+
+/// A directory group found by [`VaultMembers::search_groups`].
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct DirectoryGroupInfo {
+    pub dn: String,
+    pub name: String,
+}
+
+/// Display names of every rule the log ever added (removed ones included, a
+/// member can still cite a dead rule).
+pub(crate) fn group_names(log: &[LogEntry]) -> HashMap<Uuid, String> {
+    log.iter()
+        .filter_map(|e| match e.body() {
+            EntryBody::RuleAdd { rule } => Some((rule.id, rule.group_name.clone())),
+            _ => None,
+        })
+        .collect()
+}
+
+/// The group names behind a membership's rules, sorted, without repeats.
+pub(crate) fn via_groups(names: &HashMap<Uuid, String>, via_rules: &[Uuid]) -> Vec<String> {
+    let mut out: Vec<String> = via_rules
+        .iter()
+        .filter_map(|id| names.get(id).cloned())
+        .collect();
+    out.sort_by_key(|n| n.to_lowercase());
+    out.dedup();
+    out
+}
+
+/// Vaults with an admin-removal pass under way (at most one per vault).
+fn passes() -> &'static Mutex<HashSet<Uuid>> {
+    static PASSES: OnceLock<Mutex<HashSet<Uuid>>> = OnceLock::new();
+    PASSES.get_or_init(Mutex::default)
+}
+
+struct PassGuard(Uuid);
+
+impl PassGuard {
+    fn claim(vault: Uuid) -> Option<PassGuard> {
+        let mut held = passes().lock().unwrap_or_else(|e| e.into_inner());
+        held.insert(vault).then(|| PassGuard(vault))
+    }
+}
+
+impl Drop for PassGuard {
+    fn drop(&mut self) {
+        let mut held = passes().lock().unwrap_or_else(|e| e.into_inner());
+        held.remove(&self.0);
+    }
+}
+
+/// Holds a vault's pass as a running one would (tests).
+#[cfg(test)]
+pub(crate) fn claim_for_tests(vault: Uuid) -> impl Drop {
+    PassGuard::claim(vault).expect("no pass was running")
+}
+
+/// A DN compared loosely: case and the spaces around `,` and `=` ignored.
+fn normal_dn(dn: &str) -> String {
+    dn.split(',')
+        .map(|rdn| {
+            rdn.split('=')
+                .map(|p| p.trim().to_lowercase())
+                .collect::<Vec<_>>()
+                .join("=")
+        })
+        .collect::<Vec<_>>()
+        .join(",")
+}
+
+/// A group's display name when none was given: the value of the DN's first
+/// RDN (the CN), else the DN itself, cut to the name limit.
+fn name_from_dn(dn: &str) -> String {
+    let mut first = dn;
+    let mut escaped = false;
+    for (i, c) in dn.char_indices() {
+        match c {
+            '\\' if !escaped => escaped = true,
+            ',' if !escaped => {
+                first = &dn[..i];
+                break;
+            }
+            _ => escaped = false,
+        }
+    }
+    let value = first.split_once('=').map_or(first, |(_, v)| v).trim();
+    let name = if value.is_empty() { dn } else { value };
+    let mut end = name.len().min(MAX_GROUP_NAME_LEN);
+    while !name.is_char_boundary(end) {
+        end -= 1;
+    }
+    name[..end].to_owned()
+}
+
+impl VaultMembers {
+    /// Signs `rule_remove` for one rule, if it is still live.
+    fn remove_rule_entry(&self, rule_id: Uuid) -> Result<bool, HaloError> {
+        self.mutate(|fresh| {
+            self.require_manager(fresh)?;
+            if !fresh.state.rules.contains_key(&rule_id) {
+                // Already gone (another Manager signed it first).
+                return Ok(Step::Nothing);
+            }
+            let entry = sign(
+                &fresh.me,
+                fresh
+                    .state
+                    .next_entry(self.my_id(), now_secs(), EntryBody::RuleRemove { rule_id }),
+            )?;
+            Ok(Step::Post(
+                Posting::Append(AppendLogRequest {
+                    entry: Blob(entry.to_bytes().to_vec()),
+                    grant: None,
+                }),
+                None,
+            ))
+        })
+    }
+
+    /// Signs the removal of every rule the server reports as deleted by an
+    /// administrator and the verified log still holds. Best effort: returns
+    /// the group names (from the log) of those signed and ignores failures
+    /// (retried at the next open). Rule ids the log doesn't hold are ignored.
+    pub(crate) fn sign_admin_removed_rules(&self) -> Vec<String> {
+        let Ok(fresh) = self.refresh_unchecked() else {
+            return Vec::new();
+        };
+        if !fresh.state.is_manager(self.my_id()) || fresh.state.rules.is_empty() {
+            return Vec::new();
+        }
+        let vault = self.vault;
+        let Ok(listed) = self
+            .account
+            .call(|api, access| async move { api.rules(&access, vault).await })
+        else {
+            return Vec::new();
+        };
+        let mut signed = Vec::new();
+        for rule in listed.rules {
+            let Some(live) = fresh.state.rules.get(&rule.rule_id) else {
+                continue;
+            };
+            if rule.admin_removed && matches!(self.remove_rule_entry(rule.rule_id), Ok(true)) {
+                signed.push(live.group_name.clone());
+            }
+        }
+        signed
+    }
+}
+
+/// After a Manager's unlock: signs the removal of administrator-deleted rules
+/// on a thread of its own, so the unlock never waits for the network. Skipped
+/// unless the cached log holds a live rule and this device manages the vault.
+pub(crate) fn sign_admin_removed_in_background(account: &Arc<ServerAccount>, entry_id: &str) {
+    let Some(core) = account
+        .registry()
+        .ok()
+        .and_then(|r| r.core(entry_id.to_owned()).ok())
+    else {
+        return;
+    };
+    let Some(vault) = core.header_vault_id() else {
+        return;
+    };
+    let has_rules = core
+        .stored_trust()
+        .ok()
+        .and_then(|t| halo_vault_log::replay(vault, &t.log).ok())
+        .is_some_and(|s| s.is_manager(account.user_id()) && !s.rules.is_empty());
+    if !has_rules {
+        return;
+    }
+    // One pass per vault: a second unlock meanwhile starts none.
+    let Some(pass) = PassGuard::claim(vault) else {
+        return;
+    };
+    let (account, entry_id) = (account.clone(), entry_id.to_owned());
+    // If the thread can't start, the next open tries again.
+    let _ = std::thread::Builder::new()
+        .name("halo-rules".to_owned())
+        .spawn(move || {
+            let _pass = pass;
+            let Ok(members) = account.vault_members(entry_id.clone()) else {
+                return;
+            };
+            let names = members.sign_admin_removed_rules();
+            if !names.is_empty() {
+                if let Some(l) = account.listener() {
+                    l.members_changed(entry_id.clone());
+                    l.group_rules_removed_by_admin(entry_id, names);
+                }
+            }
+        });
+}
+
+#[uniffi::export]
+impl VaultMembers {
+    /// The vault's group rules: the verified log's live rules with the
+    /// server's counts and admin-removal flags. Sorted by group name.
+    pub fn rules(&self) -> Result<Vec<GroupRuleInfo>, HaloError> {
+        let fresh = self.refresh_unchecked()?;
+        let vault = self.vault;
+        let served: HashMap<Uuid, (u32, bool)> = self
+            .account
+            .call(|api, access| async move { api.rules(&access, vault).await })?
+            .rules
+            .into_iter()
+            .map(|r| (r.rule_id, (r.matching_users, r.admin_removed)))
+            .collect();
+        let mut out: Vec<GroupRuleInfo> = fresh
+            .state
+            .rules
+            .values()
+            .map(|r| {
+                let (matching, removed) = served.get(&r.id).copied().unwrap_or_default();
+                GroupRuleInfo {
+                    rule_id: r.id.to_string(),
+                    group_dn: r.group_dn.clone(),
+                    group_name: r.group_name.clone(),
+                    role: role_out(r.role),
+                    scope: scope_out(&r.scope),
+                    matching_users: matching,
+                    removed_by_admin: removed,
+                }
+            })
+            .collect();
+        out.sort_by(|a, b| {
+            a.group_name
+                .to_lowercase()
+                .cmp(&b.group_name.to_lowercase())
+                .then(a.rule_id.cmp(&b.rule_id))
+        });
+        Ok(out)
+    }
+
+    /// Directory groups whose names start with `query` (an empty query lists
+    /// the first ones). Fails like the server's search: `NotAllowed` for
+    /// someone who manages no vault, and an error when the server has no
+    /// directory or can't reach it.
+    pub fn search_groups(&self, query: String) -> Result<Vec<DirectoryGroupInfo>, HaloError> {
+        let query = query.trim().to_owned();
+        let found = self.account.call(|api, access| {
+            let query = query.clone();
+            async move { api.directory_groups(&access, &query).await }
+        })?;
+        Ok(found
+            .groups
+            .into_iter()
+            .map(|g| DirectoryGroupInfo {
+                dn: g.dn,
+                name: g.name,
+            })
+            .collect())
+    }
+
+    /// Adds a rule: members of the directory group get `role` (Viewer or
+    /// Editor, never Manager) with `scope`. Returns the rule's id. Managers
+    /// only (`NotAllowed`). A Selected or None scope on a vault whose
+    /// credentials key is still derived rotates first, as `add` does (§6.3).
+    pub fn add_rule(
+        &self,
+        group_dn: String,
+        group_name: String,
+        role: MemberRole,
+        scope: CredentialScope,
+    ) -> Result<String, HaloError> {
+        let group_dn = group_dn.trim().to_owned();
+        let mut group_name = group_name.trim().to_owned();
+        if group_dn.is_empty() {
+            return Err(HaloError::invalid("Choose a directory group."));
+        }
+        if group_name.is_empty() {
+            group_name = name_from_dn(&group_dn);
+        }
+        if group_dn.len() > MAX_GROUP_DN_LEN || group_name.len() > MAX_GROUP_NAME_LEN {
+            return Err(HaloError::invalid("That group's name is too long."));
+        }
+        if role == MemberRole::Manager {
+            return Err(HaloError::invalid(
+                "A group rule can give Viewer or Editor, not Manager. Add Managers one by one.",
+            ));
+        }
+        let (role, scope): (Role, Scope) = (role_in(role), scope_in(scope)?);
+        if matches!(&scope, Scope::Selected(ids) if ids.is_empty()) {
+            return Err(HaloError::invalid("Pick at least one credential."));
+        }
+        let rule = Rule {
+            id: Uuid::new_v4(),
+            group_dn,
+            group_name,
+            role,
+            scope,
+        };
+        self.mutate(|fresh| {
+            self.require_manager(fresh)?;
+            let dn = normal_dn(&rule.group_dn);
+            if fresh.state.rules.values().any(|r| {
+                normal_dn(&r.group_dn) == dn && r.role == rule.role && r.scope == rule.scope
+            }) {
+                return Err(HaloError::invalid("This group already has that rule."));
+            }
+            if let Scope::Selected(ids) = &rule.scope {
+                // Ids only, but each must be a credential this device can
+                // open: it will seal their keys when it fulfils the rule.
+                self.core.with_unlocked(|repo, _, _, _| {
+                    repo.credential_keys(ids).map(|_| ()).map_err(|_| {
+                        HaloError::invalid(
+                            "One of those credentials can't be shared. Pick from the vault's credentials.",
+                        )
+                    })
+                })?;
+            }
+            if fresh.state.cak_key_id == halo_core_vault::CAK_DERIVED_KEY_ID
+                && rule.scope != Scope::All
+            {
+                // §6.3: everyone with the VK can derive this CAK.
+                self.rotate_vault(RotationReason::DerivedCak)?;
+                return Ok(Step::Again);
+            }
+            let entry = sign(
+                &fresh.me,
+                fresh.state.next_entry(
+                    self.my_id(),
+                    now_secs(),
+                    EntryBody::RuleAdd { rule: rule.clone() },
+                ),
+            )?;
+            Ok(Step::Post(
+                Posting::Append(AppendLogRequest {
+                    entry: Blob(entry.to_bytes().to_vec()),
+                    grant: None,
+                }),
+                None,
+            ))
+        })?;
+        Ok(rule.id.to_string())
+    }
+
+    /// Removes a rule (signs `rule_remove`). Members it admitted stay until
+    /// the server finds they no longer match a live rule. Managers only.
+    pub fn remove_rule(&self, rule_id: String) -> Result<(), HaloError> {
+        let id = Uuid::parse_str(&rule_id).map_err(|_| HaloError::not_found())?;
+        self.remove_rule_entry(id)?;
+        Ok(())
+    }
+}
diff --git a/crates/ffi/src/server_rules_tests.rs b/crates/ffi/src/server_rules_tests.rs
new file mode 100644
index 0000000000000000000000000000000000000000..f855202e5331e88cba5caa5b4585669a6ac7a231
--- /dev/null
+++ b/crates/ffi/src/server_rules_tests.rs
@@ -0,0 +1,440 @@
+//! Group rules in the members screen, against the in-process server with
+//! ada (Manager), bob and cy (see `server_members_tests::trio`).
+
+use halo_core_store::VaultKeys;
+use halo_core_vault::{derive_cak, VaultKey};
+use halo_server::store;
+use halo_vault_log::{replay, Role, Scope};
+use uuid::Uuid;
+
+use crate::server_members_tests::{add_credential, all, kind, selected, trio, Trio};
+use crate::server_testing::eventually;
+use crate::server_trust::test_vault;
+use crate::server_trust_tests::{create_legacy_vault, sealed_vk_for};
+use crate::server_vault::{META_SERVER_GRANT, META_SERVER_USER};
+use crate::{CredentialScope, ErrorKind, MemberRole};
+
+fn live_rules(t: &Trio) -> Vec<(Uuid, String, Role, Scope)> {
+    // Reading the members verifies the log and refreshes the cached copy.
+    t.m.list().unwrap();
+    let vault = t.ada_core.header_vault_id().unwrap();
+    let log = t.ada_core.stored_trust().unwrap().log;
+    replay(vault, &log)
+        .unwrap()
+        .rules
+        .values()
+        .map(|r| (r.id, r.group_dn.clone(), r.role, r.scope.clone()))
+        .collect()
+}
+
+fn cak_key_id(t: &Trio) -> u32 {
+    t.m.list().unwrap();
+    let vault = t.ada_core.header_vault_id().unwrap();
+    let log = t.ada_core.stored_trust().unwrap().log;
+    replay(vault, &log).unwrap().cak_key_id
+}
+
+fn add(t: &Trio, name: &str, role: MemberRole, scope: CredentialScope) -> String {
+    t.m.add_rule(
+        format!("cn={name},ou=groups,dc=x"),
+        name.into(),
+        role,
+        scope,
+    )
+    .unwrap()
+}
+
+fn admin_delete(t: &Trio, rule: &str) {
+    let vault = t.ada_core.header_vault_id().unwrap();
+    let rule = Uuid::parse_str(rule).unwrap();
+    let done = t.h.rt.block_on(
+        t.h.server
+            .state
+            .db()
+            .run(move |conn| store::admin_remove_rule(conn, vault, rule, 1_000)),
+    );
+    assert!(done.unwrap());
+}
+
+#[test]
+fn rules_are_added_with_all_none_and_selected_scopes_and_listed() {
+    let t = trio();
+    assert!(t.m.rules().unwrap().is_empty());
+    let eng = add(&t, "eng", MemberRole::Editor, all());
+    let ops = add(&t, "Ops", MemberRole::Viewer, CredentialScope::None);
+    let db = add(&t, "dba", MemberRole::Viewer, selected(&[&t.db, &t.root]));
+    assert_eq!(live_rules(&t).len(), 3);
+
+    let rules = t.m.rules().unwrap();
+    let names: Vec<&str> = rules.iter().map(|r| r.group_name.as_str()).collect();
+    assert_eq!(names, ["dba", "eng", "Ops"]);
+    let by = |id: &String| rules.iter().find(|r| &r.rule_id == id).unwrap();
+    assert_eq!(
+        (by(&eng).role, &by(&eng).scope),
+        (MemberRole::Editor, &CredentialScope::All)
+    );
+    assert_eq!(by(&ops).scope, CredentialScope::None);
+    assert_eq!(by(&eng).group_dn, "cn=eng,ou=groups,dc=x");
+    match &by(&db).scope {
+        CredentialScope::Selected { credential_ids } => {
+            let mut want = vec![t.db.clone(), t.root.clone()];
+            want.sort();
+            assert_eq!(credential_ids, &want);
+        }
+        other => panic!("{other:?}"),
+    }
+    assert!(rules
+        .iter()
+        .all(|r| r.matching_users == 0 && !r.removed_by_admin));
+}
+
+/// A slice 2 vault of ada's whose credentials key is derived (as in the
+/// rotation tests); returns its members screen and core.
+fn legacy_vault(
+    t: &Trio,
+) -> (
+    std::sync::Arc<crate::VaultMembers>,
+    std::sync::Arc<crate::HaloCore>,
+    Uuid,
+) {
+    let ada = t.ada.user_id();
+    let me = t.ada.keys_copy().unwrap();
+    let (vault, vk) = (Uuid::new_v4(), VaultKey::generate());
+    create_legacy_vault(&t.h, vault, ada, sealed_vk_for(&t.ada, vault, &vk));
+    let registry = t.ada.registry().unwrap();
+    let entry = registry
+        .add_server_entry(vault, &t.h.server.url(), &t.ada.account_id(), "Legacy")
+        .unwrap();
+    let core = registry.core(entry.id.clone()).unwrap();
+    let (_, cache) = test_vault(&me, ada, vault);
+    let derived = VaultKeys::new(vk.clone(), 1).with_derived_cak(derive_cak(&vk, vault));
+    core.create_server_vault(vault, derived, &cache, ada)
+        .unwrap();
+    add_credential(&core, "old login");
+    core.set_meta(META_SERVER_GRANT, Some(&sealed_vk_for(&t.ada, vault, &vk)))
+        .unwrap();
+    core.set_meta(META_SERVER_USER, Some(ada.as_bytes()))
+        .unwrap();
+    core.set_meta(crate::server_trust::META_SERVER_LOG, None)
+        .unwrap();
+    core.set_meta(crate::server_trust::META_SERVER_CHECKPOINT, None)
+        .unwrap();
+    core.clone()
+        .sync()
+        .enable_server(&t.ada.sync_label())
+        .unwrap();
+    t.ada.attach(&entry.id, &core).unwrap();
+    eventually("the credential reached the server", || {
+        core.clone().sync().status().unwrap().pending == 0
+    });
+    core.lock();
+    t.ada.unlock_vault(entry.id.clone()).unwrap();
+    (t.ada.vault_members(entry.id).unwrap(), core, vault)
+}
+
+fn kinds(core: &crate::HaloCore) -> Vec<&'static str> {
+    core.stored_trust()
+        .unwrap()
+        .log
+        .iter()
+        .map(|e| e.body().kind_name())
+        .collect()
+}
+
+#[test]
+fn a_none_or_selected_rule_rotates_a_derived_cak_first_and_an_all_rule_does_not() {
+    let t = trio();
+    let (m, core, vault) = legacy_vault(&t);
+    m.add_rule("cn=eng".into(), "eng".into(), MemberRole::Editor, all())
+        .unwrap();
+    m.list().unwrap();
+    assert_eq!(kinds(&core), ["genesis", "rule_add"]);
+
+    let cred = m.credentials().unwrap()[0].id.clone();
+    m.add_rule(
+        "cn=ops".into(),
+        "ops".into(),
+        MemberRole::Viewer,
+        selected(&[&cred]),
+    )
+    .unwrap();
+    m.list().unwrap();
+    assert_eq!(kinds(&core), ["genesis", "rule_add", "rotate", "rule_add"]);
+    let state = replay(vault, &core.stored_trust().unwrap().log).unwrap();
+    assert_eq!((state.key_id, state.cak_key_id), (2, 2));
+    assert_eq!(state.rules.len(), 2);
+    assert_eq!(m.rules().unwrap().len(), 2);
+}
+
+#[test]
+fn a_manager_rule_or_bad_input_is_refused_before_anything_is_signed() {
+    let t = trio();
+    let go = |dn: &str, name: &str, role, scope| t.m.add_rule(dn.into(), name.into(), role, scope);
+    let manager = go("cn=a,dc=x", "a", MemberRole::Manager, all()).unwrap_err();
+    assert_eq!(manager.kind(), ErrorKind::Invalid);
+    assert!(manager.to_string().contains("not Manager"));
+    assert_eq!(
+        kind(go("", "a", MemberRole::Viewer, all())),
+        ErrorKind::Invalid
+    );
+    assert_eq!(
+        kind(go(&"d".repeat(1025), "a", MemberRole::Viewer, all())),
+        ErrorKind::Invalid
+    );
+    assert_eq!(
+        kind(go("cn=a", &"n".repeat(257), MemberRole::Viewer, all())),
+        ErrorKind::Invalid
+    );
+    // Credentials this vault doesn't have, or none at all.
+    let ghost = Uuid::new_v4().to_string();
+    assert_eq!(
+        kind(go("cn=a", "a", MemberRole::Viewer, selected(&[&ghost]))),
+        ErrorKind::Invalid
+    );
+    assert_eq!(
+        kind(go("cn=a", "a", MemberRole::Viewer, selected(&[]))),
+        ErrorKind::Invalid
+    );
+    assert!(live_rules(&t).is_empty());
+    assert_eq!(cak_key_id(&t), 2);
+    // The limits themselves are fine.
+    go(
+        &"d".repeat(1024),
+        &"n".repeat(256),
+        MemberRole::Viewer,
+        all(),
+    )
+    .unwrap();
+}
+
+#[test]
+fn only_a_manager_manages_rules_but_any_member_reads_them() {
+    let t = trio();
+    let id = add(&t, "eng", MemberRole::Editor, all());
+    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
+    let (entry, _core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
+    let bob_m = t.bob.vault_members(entry.id).unwrap();
+    assert_eq!(bob_m.rules().unwrap().len(), 1);
+    assert_eq!(
+        kind(bob_m.add_rule("cn=x".into(), "x".into(), MemberRole::Viewer, all())),
+        ErrorKind::NotAllowed
+    );
+    assert_eq!(kind(bob_m.remove_rule(id)), ErrorKind::NotAllowed);
+    assert_eq!(live_rules(&t).len(), 1);
+}
+
+#[test]
+fn a_rule_is_removed_and_removing_it_again_is_harmless() {
+    let t = trio();
+    let a = add(&t, "eng", MemberRole::Editor, all());
+    let b = add(&t, "ops", MemberRole::Viewer, all());
+    t.m.remove_rule(a.clone()).unwrap();
+    let left = t.m.rules().unwrap();
+    assert_eq!(left.len(), 1);
+    assert_eq!(left[0].rule_id, b);
+    let len = t.log_len();
+    t.m.remove_rule(a).unwrap();
+    assert_eq!(t.log_len(), len);
+    assert_eq!(kind(t.m.remove_rule("nope".into())), ErrorKind::NotFound);
+}
+
+#[test]
+fn the_server_reports_a_deleted_rule_and_the_search_needs_a_directory() {
+    let t = trio();
+    let id = add(&t, "eng", MemberRole::Editor, all());
+    admin_delete(&t, &id);
+    let rules = t.m.rules().unwrap();
+    assert!(rules[0].removed_by_admin);
+    // No directory is configured on this server.
+    assert!(t.m.search_groups("e".into()).is_err());
+}
+
+#[test]
+fn opening_the_vault_signs_the_removal_of_rules_an_admin_deleted() {
+    let t = trio();
+    let gone = add(&t, "eng", MemberRole::Editor, all());
+    let kept = add(&t, "ops", MemberRole::Viewer, all());
+    admin_delete(&t, &gone);
+    assert_eq!(live_rules(&t).len(), 2);
+
+    t.ada_core.lock();
+    t.ada.unlock_vault(t.entry.id.clone()).unwrap();
+    eventually("the rule_remove was signed", || live_rules(&t).len() == 1);
+    assert_eq!(live_rules(&t)[0].0.to_string(), kept);
+    let rules = t.m.rules().unwrap();
+    assert_eq!(rules.len(), 1);
+    assert_eq!(rules[0].rule_id, kept);
+
+    // Nothing left to do: another open posts nothing.
+    let len = t.log_len();
+    assert!(t.m.sign_admin_removed_rules().is_empty());
+    assert_eq!(t.log_len(), len);
+}
+
+#[test]
+fn a_non_manager_never_signs_an_admin_removal() {
+    let t = trio();
+    let id = add(&t, "eng", MemberRole::Editor, all());
+    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
+    let (entry, _core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
+    admin_delete(&t, &id);
+    let bob_m = t.bob.vault_members(entry.id).unwrap();
+    assert!(bob_m.sign_admin_removed_rules().is_empty());
+    assert_eq!(live_rules(&t).len(), 1);
+    assert_eq!(t.m.sign_admin_removed_rules(), ["eng"]);
+}
+
+#[test]
+fn members_list_the_groups_that_keep_them() {
+    let t = trio();
+    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
+    assert!(t.member(&t.bob).unwrap().via_groups.is_empty());
+    assert!(t.member(&t.ada).unwrap().via_groups.is_empty());
+    // Rules show in a membership only once a fulfilling add or change cites
+    // them, which is Task 4's job; the name lookup still covers removed rules.
+    let id = add(&t, "eng", MemberRole::Editor, all());
+    t.m.remove_rule(id.clone()).unwrap();
+    t.m.list().unwrap();
+    let log = t.ada_core.stored_trust().unwrap().log;
+    let names = crate::server_rules::group_names(&log);
+    let id = Uuid::parse_str(&id).unwrap();
+    assert_eq!(names[&id], "eng");
+    let other = Uuid::new_v4();
+    assert_eq!(
+        crate::server_rules::via_groups(&names, &[other, id, id]),
+        ["eng"]
+    );
+}
+
+#[test]
+fn managers_search_the_directory_for_groups() {
+    use halo_ldap_testserver::{Directory, LdapTestServer, Profile, SERVICE_PASSWORD};
+    use halo_server_ldap::{LdapSettings, Preset};
+
+    let t = trio();
+    let dir = Directory::seeded(Profile::ActiveDirectory);
+    let ldap = t.h.rt.block_on(LdapTestServer::start(dir.clone())).unwrap();
+    let mut s = LdapSettings::preset_defaults(Preset::ActiveDirectory);
+    s.enabled = true;
+    s.urls = vec![ldap.url()];
+    s.allow_unencrypted = true;
+    s.bind_dn = dir.service_dn();
+    s.bind_password = SERVICE_PASSWORD.to_string();
+    s.user_base = format!("ou=people,{}", dir.base_dn());
+    s.group_base = format!("ou=groups,{}", dir.base_dn());
+    t.h.rt.block_on(async {
+        t.h.server
+            .state
+            .db()
+            .run(move |conn| store::put_ldap_settings(conn, &s))
+            .await
+            .unwrap();
+        t.h.server.state.reload_directory().await.unwrap();
+    });
+
+    let all_groups = t.m.search_groups("".into()).unwrap();
+    assert!(!all_groups.is_empty());
+    assert!(all_groups.iter().all(|g| g.dn.contains("ou=groups")));
+    let first = &all_groups[0];
+    let prefix: String = first.name.chars().take(2).collect();
+    let found = t.m.search_groups(format!("  {prefix} ")).unwrap();
+    assert!(found.iter().any(|g| g == first));
+    assert!(t
+        .m
+        .search_groups("zzz-no-such-group".into())
+        .unwrap()
+        .is_empty());
+    // A rule can be made from a result.
+    t.m.add_rule(
+        first.dn.clone(),
+        first.name.clone(),
+        MemberRole::Viewer,
+        all(),
+    )
+    .unwrap();
+    assert_eq!(t.m.rules().unwrap()[0].group_dn, first.dn);
+
+    // Someone who manages no vault may not search.
+    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
+    let (entry, _core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
+    let bob_m = t.bob.vault_members(entry.id).unwrap();
+    assert!(bob_m.search_groups("".into()).is_err());
+}
+
+#[test]
+fn an_exact_duplicate_rule_is_refused_but_another_role_or_scope_is_not() {
+    let t = trio();
+    let dn = "CN=Eng, OU=Groups,DC=x";
+    t.m.add_rule(dn.into(), "eng".into(), MemberRole::Editor, all())
+        .unwrap();
+    let dup =
+        t.m.add_rule(
+            "cn=eng,ou=groups,dc=x".into(),
+            "Eng".into(),
+            MemberRole::Editor,
+            all(),
+        )
+        .unwrap_err();
+    assert_eq!(dup.kind(), ErrorKind::Invalid);
+    assert!(dup.to_string().contains("already has that rule"));
+    t.m.add_rule(dn.into(), "eng".into(), MemberRole::Viewer, all())
+        .unwrap();
+    t.m.add_rule(
+        dn.into(),
+        "eng".into(),
+        MemberRole::Editor,
+        CredentialScope::None,
+    )
+    .unwrap();
+    assert_eq!(t.m.rules().unwrap().len(), 3);
+}
+
+#[test]
+fn an_empty_group_name_falls_back_to_the_first_rdn_value() {
+    let t = trio();
+    t.m.add_rule(
+        "cn=Platform Eng,ou=groups,dc=x".into(),
+        " ".into(),
+        MemberRole::Viewer,
+        all(),
+    )
+    .unwrap();
+    t.m.add_rule(
+        "ou=Ops\\,East,dc=x".into(),
+        "".into(),
+        MemberRole::Viewer,
+        all(),
+    )
+    .unwrap();
+    let names: Vec<String> =
+        t.m.rules()
+            .unwrap()
+            .into_iter()
+            .map(|r| r.group_name)
+            .collect();
+    assert_eq!(names, ["Ops\\,East", "Platform Eng"]);
+}
+
+#[test]
+fn concurrent_unlocks_start_one_pass_and_the_manager_is_told() {
+    let t = trio();
+    let gone = add(&t, "eng", MemberRole::Editor, all());
+    admin_delete(&t, &gone);
+    let vault = t.ada_core.header_vault_id().unwrap();
+    let held = crate::server_rules::claim_for_tests(vault);
+    t.ada_core.lock();
+    t.ada.unlock_vault(t.entry.id.clone()).unwrap();
+    std::thread::sleep(std::time::Duration::from_millis(300));
+    assert_eq!(live_rules(&t).len(), 1, "a pass was already running");
+    drop(held);
+    t.ada_core.lock();
+    t.ada.unlock_vault(t.entry.id.clone()).unwrap();
+    eventually("the pass ran", || live_rules(&t).is_empty());
+    eventually("the manager was told", || {
+        !t.d_ada.listener.rules_removed.lock().unwrap().is_empty()
+    });
+    assert_eq!(
+        t.d_ada.listener.rules_removed.lock().unwrap()[0],
+        (t.entry.id.clone(), vec!["eng".to_string()])
+    );
+}
diff --git a/crates/ffi/src/server_testing.rs b/crates/ffi/src/server_testing.rs
index 65023bea925f174ec7f6ac912f5d6f64108914fc..01deb91cdad486f4506dfcd6a7962253ca50fc92 100644
--- a/crates/ffi/src/server_testing.rs
+++ b/crates/ffi/src/server_testing.rs
@@ -90,6 +90,8 @@ pub(crate) struct Recorder {
     pub(crate) forbidden: Mutex<Vec<(String, String)>>,
     /// `(entry id, usernames)` of each removal signed on the server's word.
     pub(crate) admin_removed: Mutex<Vec<(String, Vec<String>)>>,
+    /// `(entry id, group names)` of each rule removal signed on the server's word.
+    pub(crate) rules_removed: Mutex<Vec<(String, Vec<String>)>>,
 }
 
 impl ServerAccountListener for Recorder {
@@ -124,6 +126,12 @@ impl ServerAccountListener for Recorder {
             .unwrap()
             .push((entry_id, usernames));
     }
+    fn group_rules_removed_by_admin(&self, entry_id: String, group_names: Vec<String>) {
+        self.rules_removed
+            .lock()
+            .unwrap()
+            .push((entry_id, group_names));
+    }
 }
 
 pub(crate) struct Device {
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
feat(ffi): manage directory group rules from a vault's members

VaultMembers gains rules(), search_groups(), add_rule() and remove_rule(),
and MemberInfo.via_groups. Rules are signed rule_add/rule_remove entries
posted through the existing mutate path; a Manager's unlock signs the
removal of rules the server reports as deleted by an administrator, on a
background thread and best effort.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````

### Task 4: feat(ffi): fulfil pending group grants on a Manager's device

**Draft commit:** `1a64b9f` (the tree this task must reproduce outside `docs/`).

**Files:**
- Modify `crates/ffi/src/lib.rs`
- Modify `crates/ffi/src/server_account.rs`
- Create `crates/ffi/src/server_grants.rs`
- Create `crates/ffi/src/server_grants_tests.rs`
- Modify `crates/ffi/src/server_members.rs`
- Modify `crates/ffi/src/server_rotation.rs`
- Modify `crates/ffi/src/server_testing.rs`

**Interfaces:**
- Produces: fulfilment passes in `server_grants.rs`; listener `groupGrantsProgress(entryId:adding:)`, `groupGrantRefused(entryId:username:reason:)`, `membersLeftGroups(entryId:usernames:)`; `grant_step` takes a `Grant` with `via_rules`.

**Tests:** A directory user is added and attaches; strongest of two rules; an unopenable Selected credential refused once and no pin; leaving a group; scope and role narrowing; two Managers racing; a changed key; a server refusal; a burst runs one pass; Editors run none; a panicking listener doesn't wedge the vault; routine triggers skip an unchanged log.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/ffi/src/lib.rs b/crates/ffi/src/lib.rs
index 2f976e751703984bcc5c2455c06c6b3b67d36f71..e8b6532cb4a790dd75096c433273fe0de97e472e 100644
--- a/crates/ffi/src/lib.rs
+++ b/crates/ffi/src/lib.rs
@@ -25,6 +25,9 @@ mod server_access_tests;
 mod server_account;
 #[cfg(test)]
 mod server_e2e;
+mod server_grants;
+#[cfg(test)]
+mod server_grants_tests;
 #[cfg(test)]
 mod server_lying_tests;
 mod server_members;
diff --git a/crates/ffi/src/server_account.rs b/crates/ffi/src/server_account.rs
index f5ef5422bd4736558333ab4c518c11fcc65ce58c..e5671777cee45e29fe3e3abfc2db6984e68c9754 100644
--- a/crates/ffi/src/server_account.rs
+++ b/crates/ffi/src/server_account.rs
@@ -444,6 +444,22 @@ pub trait ServerAccountListener: Send + Sync {
     /// signed. The removal was signed on the server's word alone: that is
     /// bounded to removing rules, which can never grant anyone access.
     fn group_rules_removed_by_admin(&self, entry_id: String, group_names: Vec<String>);
+    /// This device, as a Manager, is fulfilling the vault's pending group
+    /// grants (directory users a rule admits): `adding` is how many are
+    /// still to do, counting down to 0 when the pass is done. Show it as
+    /// "Adding N people from directory groups".
+    fn group_grants_progress(&self, entry_id: String, adding: u32);
+    /// This device, as a Manager, could not or would not fulfil the pending
+    /// grant of `username`: `reason` says why (their key changed, a rule
+    /// names a credential this device can't share, the server refused). A
+    /// Manager can fix the rule or the person's key and the grant is tried
+    /// again. Reported once per distinct reason while it stays pending.
+    fn group_grant_refused(&self, entry_id: String, username: String, reason: String);
+    /// This device, as a Manager, signed the removal of members the
+    /// directory cut off (their usernames: they no longer belong to any
+    /// group a rule names), and the rotation that goes with it landed. Show
+    /// a notice such as "dana left the groups that gave access".
+    fn members_left_groups(&self, entry_id: String, usernames: Vec<String>);
 }
 
 // --- errors ----------------------------------------------------------------------
@@ -657,10 +673,20 @@ impl SyncObserver for Observer {
         }
     }
 
-    fn vault_state(&self, vault: Uuid, _state: SyncState) {
+    fn vault_state(&self, vault: Uuid, state: SyncState) {
         let Some(shared) = self.shared.upgrade() else {
             return;
         };
+        if state == SyncState::Synced {
+            // A pull finished: pending grants may have appeared with it.
+            crate::server_grants::request(
+                &Arc::new(ServerAccount {
+                    shared: shared.clone(),
+                }),
+                vault,
+                crate::server_grants::Trigger::Routine,
+            );
+        }
         if let (Some(entry), Some(l)) = (shared.entry_for_vault(vault), shared.listener()) {
             l.vault_status_changed(entry);
         }
@@ -695,6 +721,17 @@ impl SyncObserver for Observer {
         );
     }
 
+    fn pending_grants(&self, vault: Uuid) {
+        let Some(shared) = self.shared.upgrade() else {
+            return;
+        };
+        crate::server_grants::request(
+            &Arc::new(ServerAccount { shared }),
+            vault,
+            crate::server_grants::Trigger::Event,
+        );
+    }
+
     fn stream_ready(&self) {
         let Some(shared) = self.shared.upgrade() else {
             return;
@@ -1502,6 +1539,13 @@ impl ServerAccount {
         }
         crate::server_rotation::rotate_if_due(&self.handle(), &core, &entry_id);
         crate::server_rules::sign_admin_removed_in_background(&self.handle(), &entry_id);
+        if let Some(vault) = vault {
+            crate::server_grants::request(
+                &self.handle(),
+                vault,
+                crate::server_grants::Trigger::Routine,
+            );
+        }
         Ok(handoff)
     }
 }
diff --git a/crates/ffi/src/server_grants.rs b/crates/ffi/src/server_grants.rs
new file mode 100644
index 0000000000000000000000000000000000000000..48f20dd16a8f0d78abb1a61d689f9eb82fc2bf88
--- /dev/null
+++ b/crates/ffi/src/server_grants.rs
@@ -0,0 +1,652 @@
+//! Fulfilling pending group grants on a Manager's device (LDAP spec §5.4,
+//! §7.1).
+//!
+//! A directory user a group rule admits has no keys sealed to them until a
+//! Manager's app signs the `add` (or a `change` for a member whose result of
+//! the rules moved). The server only lists them (`GET /pending-grants`) and
+//! checks the entry it is given; it can't seal anything. So each Manager
+//! device, with the vault unlocked, runs a *fulfilment pass*:
+//!
+//! - when the server's `pending_grants` event arrives, when a Manager unlocks
+//!   the vault, after each pull of a vault with rules, when the stream
+//!   reconnects, and after a rotation (a member it removed may be waiting to
+//!   be granted again) — see [`request`];
+//! - on a thread of Halo's own (never the caller's, never inside a listener
+//!   callback), at most one pass per vault and account; triggers that arrive
+//!   in a burst are answered by one pass ([`DEBOUNCE`]), those that arrive
+//!   while a pass runs by one more after it;
+//! - stopping when the account locks, signs out or stops syncing the vault.
+//!
+//! The server's list is a hint. For every grant the device checks, against
+//! the *verified* log, before it signs anything: the user's keys against
+//! their pin (a changed key refuses); every cited rule is live in the log;
+//! the role and scope are exactly [`rule_result`] of those rules; never a
+//! Manager; a member already present is rule-managed and not a Manager and
+//! keeps the keys the log pinned; and, for a Selected scope, this device can
+//! open every credential it names (the log needs a key commitment for each).
+//! What fails a check is reported ([`ServerAccountListener::group_grant_refused`])
+//! and nothing is signed. The entry is the slice 3 `add` / `change`
+//! ([`VaultMembers::grant_step`]: same sealing, commitments, signing) with
+//! `via_rules` naming the rules.
+//!
+//! A member another Manager already fulfilled is skipped silently, and so is
+//! one the server shows as departed (the rotation that removes them runs
+//! first and a pass follows it, which then adds them with their new result).
+
+use std::cell::{Cell, RefCell};
+use std::collections::{BTreeMap, HashMap, HashSet};
+use std::sync::{Arc, Mutex, MutexGuard};
+use std::time::Duration;
+
+use halo_server_api::PendingGrantOut;
+use halo_vault_log::{replay, rule_result, Checkpoint, PublicKeys, Role, Scope};
+use uuid::Uuid;
+
+use crate::error::{ErrorKind, HaloError};
+use crate::halo_core::VaultState;
+use crate::server_account::{ServerAccount, ServerStatus};
+use crate::server_members::{Fresh, Grant, Step, VaultMembers};
+use crate::server_rotation::{is_retryable, TrustProblem};
+use crate::server_trust::PinCheck;
+
+/// How long a trigger waits for others to join it before the pass starts.
+const DEBOUNCE: Duration = Duration::from_millis(150);
+
+/// Most refusals announced by one pass; the rest are counted in one more.
+const MAX_REFUSAL_NOTICES: usize = 5;
+
+/// Attempts of one pass when it fails with something worth retrying.
+const MAX_ATTEMPTS: u32 = 4;
+
+fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
+    m.lock().unwrap_or_else(|e| e.into_inner())
+}
+
+/// What asked for a pass.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub(crate) enum Trigger {
+    /// The server said there are pending grants (or an event may have been
+    /// lost): look whenever this device manages the vault.
+    Event,
+    /// Routine moments (unlock, a pull, a rotation's end): look only when the
+    /// cached log holds a live rule, so a vault without rules costs nothing.
+    Routine,
+}
+
+#[derive(Debug, Clone, Copy)]
+enum Phase {
+    /// Waiting out the debounce.
+    Queued { event: bool },
+    /// Running; `again` is set when a trigger came meanwhile (with whether
+    /// any of those was an event).
+    Running { again: Option<bool> },
+}
+
+/// An account's fulfilment passes in flight.
+#[derive(Default)]
+pub(crate) struct GrantPasses {
+    phases: Mutex<HashMap<Uuid, Phase>>,
+    /// Refusals already reported per vault: `(user, reason)`, so a grant that
+    /// stays pending is not announced again at every pass.
+    reported: Mutex<HashMap<Uuid, HashSet<(Uuid, String)>>>,
+    /// The verified log head each vault had when a pass last ran to its end
+    /// with nothing left undecided: routine triggers skip a vault whose head
+    /// is still this one.
+    heads: Mutex<HashMap<Uuid, Checkpoint>>,
+    /// Passes that got past the cheap checks (tests).
+    #[cfg(test)]
+    pub(crate) runs: std::sync::atomic::AtomicUsize,
+    /// Tests that look at the pending grants before a pass touches them.
+    #[cfg(test)]
+    paused: std::sync::atomic::AtomicBool,
+}
+
+impl GrantPasses {
+    #[cfg(test)]
+    pub(crate) fn pause(&self, paused: bool) {
+        self.paused
+            .store(paused, std::sync::atomic::Ordering::SeqCst);
+    }
+
+    fn is_paused(&self) -> bool {
+        #[cfg(test)]
+        {
+            self.paused.load(std::sync::atomic::Ordering::SeqCst)
+        }
+        #[cfg(not(test))]
+        {
+            false
+        }
+    }
+
+    /// No pass is queued or running for `vault` (tests).
+    #[cfg(test)]
+    pub(crate) fn idle(&self, vault: Uuid) -> bool {
+        !lock(&self.phases).contains_key(&vault)
+    }
+}
+
+/// Asks for a fulfilment pass of `vault`, on a thread of its own. Returns at
+/// once; a pass already queued or running absorbs the request (a running one
+/// is followed by one more).
+pub(crate) fn request(account: &Arc<ServerAccount>, vault: Uuid, trigger: Trigger) {
+    let passes = &account.follow().grants;
+    if passes.is_paused() {
+        return;
+    }
+    let event = trigger == Trigger::Event;
+    {
+        let mut phases = lock(&passes.phases);
+        match phases.get_mut(&vault) {
+            Some(Phase::Queued { event: e }) => {
+                *e |= event;
+                return;
+            }
+            Some(Phase::Running { again }) => {
+                *again = Some(again.unwrap_or(false) | event);
+                return;
+            }
+            None => {
+                phases.insert(vault, Phase::Queued { event });
+            }
+        }
+    }
+    if !spawn_loop(account, vault) {
+        lock(&passes.phases).remove(&vault);
+    }
+}
+
+fn spawn_loop(account: &Arc<ServerAccount>, vault: Uuid) -> bool {
+    let worker = account.clone();
+    std::thread::Builder::new()
+        .name("halo-grants".to_owned())
+        .spawn(move || pass_loop(&worker, vault))
+        .is_ok()
+}
+
+/// Ends a pass, whether `run` returned or unwound: the vault's phase is
+/// cleared (so a panic can't leave it looking busy for good), and a trigger
+/// that came meanwhile gets its pass. Returns whether one is queued.
+fn finish(account: &Arc<ServerAccount>, vault: Uuid) -> bool {
+    let mut phases = lock(&account.follow().grants.phases);
+    match phases.remove(&vault) {
+        Some(Phase::Running { again: Some(event) }) => {
+            phases.insert(vault, Phase::Queued { event });
+            true
+        }
+        _ => false,
+    }
+}
+
+struct RunGuard<'a> {
+    account: &'a Arc<ServerAccount>,
+    vault: Uuid,
+}
+
+impl Drop for RunGuard<'_> {
+    fn drop(&mut self) {
+        // Only reached with work queued when the pass panicked: the loop's
+        // thread is unwinding, so the queued pass gets a thread of its own.
+        if finish(self.account, self.vault) && !spawn_loop(self.account, self.vault) {
+            lock(&self.account.follow().grants.phases).remove(&self.vault);
+        }
+    }
+}
+
+fn pass_loop(account: &Arc<ServerAccount>, vault: Uuid) {
+    let passes = &account.follow().grants;
+    loop {
+        std::thread::sleep(DEBOUNCE);
+        let event = {
+            let mut phases = lock(&passes.phases);
+            let event = match phases.get(&vault) {
+                Some(Phase::Queued { event }) => *event,
+                _ => true,
+            };
+            phases.insert(vault, Phase::Running { again: None });
+            event
+        };
+        let guard = RunGuard { account, vault };
+        run(account, vault, event);
+        std::mem::forget(guard);
+        if !finish(account, vault) {
+            return;
+        }
+    }
+}
+
+/// One pass with its cheap checks and its retries.
+fn run(account: &Arc<ServerAccount>, vault: Uuid, event: bool) {
+    let Some(entry_id) = account.entry_for_vault(vault) else {
+        return;
+    };
+    let Some(core) = account
+        .registry()
+        .ok()
+        .and_then(|r| r.core(entry_id.clone()).ok())
+    else {
+        return;
+    };
+    if core.state() != VaultState::Unlocked {
+        return;
+    }
+    let managed = core
+        .stored_trust()
+        .ok()
+        .and_then(|t| replay(vault, &t.log).ok())
+        .filter(|s| s.is_manager(account.user_id()));
+    let Some(state) = managed else {
+        return;
+    };
+    if !event && state.rules.is_empty() {
+        return;
+    }
+    // Nothing in the log moved since a pass last settled everything it saw,
+    // and no `pending_grants` event came: nothing new to look at.
+    if !event && lock(&account.follow().grants.heads).get(&vault) == Some(&state.checkpoint()) {
+        return;
+    }
+    #[cfg(test)]
+    account
+        .follow()
+        .grants
+        .runs
+        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
+    let Ok(members) = account.vault_members(entry_id.clone()) else {
+        return;
+    };
+    let timing = account.timing();
+    let mut delay = timing.backoff_initial;
+    for attempt in 0..MAX_ATTEMPTS {
+        if !members.still_running() {
+            return;
+        }
+        let Err(e) = members.fulfil_pending() else {
+            return;
+        };
+        if let Some(problem) = TrustProblem::of(&e) {
+            if let Some(l) = account.listener() {
+                l.vault_trust_problem(entry_id, problem);
+            }
+            return;
+        }
+        if !is_retryable(&e) || attempt + 1 == MAX_ATTEMPTS {
+            return;
+        }
+        std::thread::sleep(delay);
+        delay = (delay * 2).min(timing.backoff_max);
+    }
+}
+
+/// What a pass did with one pending grant.
+#[derive(Debug, PartialEq, Eq)]
+enum Outcome {
+    /// An entry was posted.
+    Posted,
+    /// Nothing to do (fulfilled already).
+    Skipped,
+    /// Can't be decided yet (this device hasn't finished syncing): the next
+    /// pass looks again.
+    Deferred,
+    /// Not fulfilled, and why.
+    Refused(String),
+}
+
+/// What the checks decided for one grant.
+enum Verdict {
+    Refuse(String),
+    Skip,
+    /// Can't be decided yet.
+    Defer,
+    Go {
+        keys: PublicKeys,
+        role: Role,
+        scope: Scope,
+        via: Vec<Uuid>,
+        adding: bool,
+    },
+}
+
+fn role_of(role: halo_server_api::Role) -> Role {
+    match role {
+        halo_server_api::Role::Viewer => Role::Viewer,
+        halo_server_api::Role::Editor => Role::Editor,
+        halo_server_api::Role::Manager => Role::Manager,
+    }
+}
+
+/// The log's canonical form of the server's scope.
+fn scope_of(scope: &halo_server_api::Scope) -> Scope {
+    match scope {
+        halo_server_api::Scope::All => Scope::All,
+        halo_server_api::Scope::None => Scope::None,
+        halo_server_api::Scope::Selected(ids) => {
+            let mut ids = ids.clone();
+            ids.sort_unstable();
+            ids.dedup();
+            Scope::Selected(ids)
+        }
+    }
+}
+
+fn key_bytes(blob: &halo_server_api::Blob) -> Option<[u8; 32]> {
+    blob.as_bytes().try_into().ok()
+}
+
+fn refuse(reason: &str) -> Result<Verdict, HaloError> {
+    Ok(Verdict::Refuse(reason.to_owned()))
+}
+
+impl VaultMembers {
+    /// Whether this device should go on with a pass: the account's keys are
+    /// unlocked, the vault is open and still syncing.
+    fn still_running(&self) -> bool {
+        self.account.keys_copy().is_ok()
+            && self.account.is_syncing(self.vault)
+            && self.core.state() == VaultState::Unlocked
+    }
+
+    /// Checks one pending grant against the verified vault (see the module
+    /// docs). Pure but for pinning the user's keys.
+    fn judge(&self, fresh: &Fresh, grant: &PendingGrantOut) -> Result<Verdict, HaloError> {
+        let user = grant.user_id;
+        if user == self.my_id() {
+            return Ok(Verdict::Skip);
+        }
+        let mut via = grant.rule_ids.clone();
+        via.sort_unstable();
+        via.dedup();
+        let mut rules = Vec::new();
+        for id in &via {
+            match fresh.state.rules.get(id) {
+                Some(rule) => rules.push(rule),
+                None => return refuse("It names group rules this vault doesn't have."),
+            }
+        }
+        let Some((role, scope)) = rule_result(rules) else {
+            return refuse("It names group rules this vault doesn't have.");
+        };
+        if role == Role::Manager {
+            return refuse("It would make someone a Manager.");
+        }
+        if role_of(grant.role) != role || scope_of(&grant.scope) != scope {
+            return refuse("It asks for more access than the vault's group rules give.");
+        }
+        let (Some(x25519), Some(ed25519)) = (
+            key_bytes(&grant.public_x25519),
+            key_bytes(&grant.public_ed25519),
+        ) else {
+            return refuse("The server's keys for that person can't be used.");
+        };
+        let keys = PublicKeys { x25519, ed25519 };
+
+        let member = fresh.state.member(user);
+        if let Some(m) = member {
+            if m.role == Role::Manager {
+                return refuse("It would make someone a Manager.");
+            }
+            if !m.rule_managed() {
+                return refuse("It asks for more access than the vault's group rules give.");
+            }
+            let mut held = m.via_rules.clone();
+            held.sort_unstable();
+            if m.role == role && m.scope == scope && held == via {
+                // Another Manager got there first.
+                return Ok(Verdict::Skip);
+            }
+            if m.keys != keys {
+                return refuse("That person's key changed.");
+            }
+        }
+
+        if let Scope::Selected(ids) = &scope {
+            // The log needs a commitment for each credential: this device must
+            // hold their keys. Ones the member already holds are left to the
+            // sealing (a deleted one gets a key nobody uses).
+            let kept: &[Uuid] = match member.map(|m| &m.scope) {
+                Some(Scope::Selected(kept)) => kept,
+                _ => &[],
+            };
+            let wanted: Vec<Uuid> = ids
+                .iter()
+                .filter(|id| !kept.contains(id))
+                .copied()
+                .collect();
+            let openable = self
+                .core
+                .with_unlocked(|repo, _, _, _| Ok(repo.credential_keys(&wanted).is_ok()))?;
+            if !openable {
+                // A credential this device hasn't pulled yet isn't a reason to
+                // tell anyone: decided once the vault is in sync.
+                if self.account.vault_status(self.entry_id.clone()) != Some(ServerStatus::Synced) {
+                    return Ok(Verdict::Defer);
+                }
+                return refuse("A credential in this rule can't be opened on this device.");
+            }
+        }
+        // Last, so a grant refused for any other reason leaves no pin behind.
+        let pins = self.account.pins()?;
+        let seen = BTreeMap::from([(user, keys)]);
+        let names = HashMap::from([(user, grant.username.clone())]);
+        if pins.observe_all(&seen, &names)?.get(&user) == Some(&PinCheck::Changed) {
+            return refuse("That person's key changed.");
+        }
+        Ok(Verdict::Go {
+            keys,
+            role,
+            scope,
+            via,
+            adding: member.is_none(),
+        })
+    }
+
+    /// Fulfils one grant: checks it against a fresh, verified vault, signs the
+    /// entry and posts it; a `log_conflict` is retried from a fresh fetch
+    /// (so a grant another Manager fulfilled meanwhile ends as a skip).
+    fn fulfil_one(&self, grant: &PendingGrantOut) -> Result<Outcome, HaloError> {
+        let refused: RefCell<Option<String>> = RefCell::new(None);
+        let deferred = Cell::new(false);
+        let lost_role = Cell::new(false);
+        let posted = self.mutate(|fresh| {
+            *refused.borrow_mut() = None;
+            deferred.set(false);
+            if let Err(e) = self.require_manager(fresh) {
+                lost_role.set(true);
+                return Err(e);
+            }
+            match self.judge(fresh, grant)? {
+                Verdict::Skip => Ok(Step::Nothing),
+                Verdict::Defer => {
+                    deferred.set(true);
+                    Ok(Step::Nothing)
+                }
+                Verdict::Refuse(reason) => {
+                    *refused.borrow_mut() = Some(reason);
+                    Ok(Step::Nothing)
+                }
+                Verdict::Go {
+                    keys,
+                    role,
+                    scope,
+                    via,
+                    adding,
+                } => self.grant_step(
+                    fresh,
+                    Grant {
+                        user: grant.user_id,
+                        keys,
+                        role,
+                        scope,
+                        adding,
+                        via_rules: via,
+                    },
+                ),
+            }
+        });
+        match posted {
+            Ok(true) => Ok(Outcome::Posted),
+            Ok(false) => Ok(match refused.take() {
+                Some(reason) => Outcome::Refused(reason),
+                None if deferred.get() => Outcome::Deferred,
+                None => Outcome::Skipped,
+            }),
+            // The server checks every fulfilment against its own computation
+            // and said no.
+            Err(e) if e.kind() == ErrorKind::NotAllowed && !lost_role.get() => Ok(
+                Outcome::Refused("The server refused this grant.".to_owned()),
+            ),
+            Err(e) if e.kind() == ErrorKind::NotAllowed => Err(e),
+            // Something about the grant itself that retrying won't change.
+            Err(e)
+                if !is_retryable(&e)
+                    && !matches!(
+                        e.kind(),
+                        ErrorKind::Locked | ErrorKind::SignedOut | ErrorKind::NotFound
+                    )
+                    && TrustProblem::of(&e).is_none() =>
+            {
+                Ok(Outcome::Refused(
+                    "Halo couldn't sign this grant.".to_owned(),
+                ))
+            }
+            Err(e) => Err(e),
+        }
+    }
+
+    /// One fulfilment pass on this thread: every pending grant the server
+    /// lists, checked and fulfilled or refused. `Ok` when the pass ran to its
+    /// end; an error (retryable or not) when it could not.
+    pub(crate) fn fulfil_pending(&self) -> Result<(), HaloError> {
+        let fresh = self.refresh()?;
+        if !fresh.state.is_manager(self.my_id()) {
+            return Ok(());
+        }
+        let head = fresh.state.checkpoint();
+        let vault = self.vault;
+        let passes = &self.account.follow().grants;
+        let pending = match self
+            .account
+            .call(|api, access| async move { api.pending_grants(&access, vault).await })
+        {
+            Ok(listed) => listed.pending,
+            // The server doesn't see a Manager here (yet).
+            Err(e) if e.kind() == ErrorKind::NotAllowed => return Ok(()),
+            Err(e) => return Err(e),
+        };
+        if pending.is_empty() {
+            lock(&passes.reported).remove(&vault);
+            lock(&passes.heads).insert(vault, head);
+            return Ok(());
+        }
+        let listed = self
+            .account
+            .call(|api, access| async move { api.members(&access, vault).await })?;
+        let departed: HashSet<Uuid> = listed
+            .members
+            .iter()
+            .filter(|m| m.admin_removed)
+            .map(|m| m.user_id)
+            .collect();
+        let todo: Vec<&PendingGrantOut> = pending
+            .iter()
+            .filter(|g| !departed.contains(&g.user_id))
+            .collect();
+        // Departed members wait for their rotation; deferred grants for a sync.
+        let mut settled = todo.len() == pending.len();
+
+        let mut remaining = u32::try_from(todo.len()).unwrap_or(u32::MAX);
+        let counted = remaining > 0;
+        if counted {
+            self.grants_progress(remaining);
+        }
+        let mut refusals: Vec<(Uuid, String, String)> = Vec::new();
+        let mut posted = false;
+        let mut result = Ok(());
+        for grant in todo {
+            if !self.still_running() {
+                result = Err(HaloError::new(
+                    ErrorKind::Locked,
+                    "The vault was locked.",
+                    false,
+                ));
+                break;
+            }
+            match self.fulfil_one(grant) {
+                Ok(Outcome::Posted) => posted = true,
+                Ok(Outcome::Skipped) => {}
+                Ok(Outcome::Deferred) => settled = false,
+                Ok(Outcome::Refused(reason)) => {
+                    refusals.push((grant.user_id, grant.username.clone(), reason));
+                }
+                Err(e) => {
+                    result = Err(e);
+                    break;
+                }
+            }
+            remaining = remaining.saturating_sub(1);
+            if remaining > 0 {
+                self.grants_progress(remaining);
+            }
+        }
+        // Say it is done, whichever way it ended.
+        if counted {
+            self.grants_progress(0);
+        }
+        if posted {
+            if let Some(l) = self.account.listener() {
+                l.members_changed(self.entry_id.clone());
+            }
+        }
+        // What was refused is reported even when the pass ended early. A pass
+        // that ran to its end replaces the remembered refusals (a grant no
+        // longer refused can be refused again later); an aborted one adds.
+        let now: HashSet<(Uuid, String)> =
+            refusals.iter().map(|(u, _, r)| (*u, r.clone())).collect();
+        let before = {
+            let mut reported = lock(&passes.reported);
+            if result.is_ok() {
+                reported.insert(vault, now).unwrap_or_default()
+            } else {
+                let held = reported.entry(vault).or_default();
+                let before = held.clone();
+                held.extend(now);
+                before
+            }
+        };
+        let fresh_refusals: Vec<(Uuid, String, String)> = refusals
+            .into_iter()
+            .filter(|(u, _, r)| !before.contains(&(*u, r.clone())))
+            .collect();
+        if let Some(l) = self.account.listener() {
+            let more = fresh_refusals.len().saturating_sub(MAX_REFUSAL_NOTICES);
+            for (_, name, reason) in fresh_refusals.into_iter().take(MAX_REFUSAL_NOTICES) {
+                l.group_grant_refused(self.entry_id.clone(), name, reason);
+            }
+            if more > 0 {
+                l.group_grant_refused(
+                    self.entry_id.clone(),
+                    String::new(),
+                    format!("…and {more} more group grants were refused."),
+                );
+            }
+        }
+        if result.is_ok() && settled {
+            // Remember where the log stood when everything was decided, after
+            // this pass's own entries.
+            let head = if posted {
+                self.refresh_unchecked()
+                    .map_or(head, |f| f.state.checkpoint())
+            } else {
+                head
+            };
+            lock(&passes.heads).insert(vault, head);
+        }
+        result
+    }
+
+    fn grants_progress(&self, adding: u32) {
+        if let Some(l) = self.account.listener() {
+            l.group_grants_progress(self.entry_id.clone(), adding);
+        }
+    }
+}
diff --git a/crates/ffi/src/server_grants_tests.rs b/crates/ffi/src/server_grants_tests.rs
new file mode 100644
index 0000000000000000000000000000000000000000..597844e887da77b0c160b2f4e426e96f23e38085
--- /dev/null
+++ b/crates/ffi/src/server_grants_tests.rs
@@ -0,0 +1,548 @@
+//! Fulfilling pending group grants on a Manager's device, against the
+//! in-process server with `halo-ldap-testserver` (spec 2026-11-10 §5, §7.1):
+//! ada (a local Manager, see `server_members_tests::trio`) holds the vault,
+//! and the seed directory's `dana`, `eli` and `fay` sign in with their
+//! directory passwords. `dana` is in `halo-ops` directly and in `halo-users`;
+//! `eli` is in `halo-ops` through the nested `ops-inner`.
+
+use std::collections::{BTreeMap, HashMap};
+use std::sync::{Arc, Barrier};
+use std::time::Duration;
+
+use halo_ldap_testserver::{Directory, LdapTestServer, Profile, SEED_PASSWORD, SERVICE_PASSWORD};
+use halo_server::directory_sync::{self, RunResult};
+use halo_server::store;
+use halo_server_ldap::{LdapSettings, Preset};
+use halo_vault_log::{replay, PublicKeys};
+use uuid::Uuid;
+
+use crate::server_grants::{request, Trigger};
+use crate::server_members_tests::{all, selected, trio, Trio};
+use crate::server_testing::{eventually, Device};
+use crate::{CredentialScope, KeyTrust, MemberInfo, MemberRole, ServerAccount, ServerSignIn};
+
+struct World {
+    t: Trio,
+    // Keeps the directory's server running.
+    _ldap: LdapTestServer,
+    dir: Directory,
+}
+
+/// Waits until no pass is queued or running and none has started for 400 ms.
+fn quiet(account: &ServerAccount, vault: Uuid) {
+    let grants = &account.follow().grants;
+    let runs = || grants.runs.load(std::sync::atomic::Ordering::SeqCst);
+    let (mut seen, mut since) = (runs(), std::time::Instant::now());
+    eventually("the passes to settle", || {
+        let now = runs();
+        if now != seen || !grants.idle(vault) {
+            (seen, since) = (now, std::time::Instant::now());
+        }
+        since.elapsed() >= Duration::from_millis(400)
+    });
+}
+
+fn world() -> World {
+    let t = trio();
+    t.ada.follow().pause_rotations(false);
+    let dir = Directory::seeded(Profile::ActiveDirectory);
+    let ldap = t.h.rt.block_on(LdapTestServer::start(dir.clone())).unwrap();
+    let mut s = LdapSettings::preset_defaults(Preset::ActiveDirectory);
+    s.enabled = true;
+    s.urls = vec![ldap.url()];
+    s.allow_unencrypted = true;
+    s.bind_dn = dir.service_dn();
+    s.bind_password = SERVICE_PASSWORD.to_string();
+    s.user_base = format!("ou=people,{}", dir.base_dn());
+    s.group_base = format!("ou=groups,{}", dir.base_dn());
+    s.require_totp = false;
+    t.h.rt.block_on(async {
+        t.h.server
+            .state
+            .db()
+            .run(move |conn| store::put_ldap_settings(conn, &s))
+            .await
+            .unwrap();
+        t.h.server.state.reload_directory().await.unwrap();
+    });
+    World {
+        t,
+        _ldap: ldap,
+        dir,
+    }
+}
+
+impl World {
+    fn group(&self, name: &str) -> String {
+        format!("cn={name},ou=groups,{}", self.dir.base_dn())
+    }
+
+    fn add_rule(&self, group: &str, role: MemberRole, scope: CredentialScope) -> Uuid {
+        let id = self
+            .t
+            .m
+            .add_rule(self.group(group), group.into(), role, scope)
+            .unwrap();
+        Uuid::parse_str(&id).unwrap()
+    }
+
+    /// A directory user signs in on a device of their own and sets up their keys.
+    fn user(&self, name: &str) -> (Arc<ServerAccount>, Device) {
+        let device = Device::new(&format!("{name}'s Mac"));
+        let account = device
+            .registry
+            .clone()
+            .sign_in_to_server(ServerSignIn {
+                url: self.t.h.server.url(),
+                username: name.into(),
+                password: SEED_PASSWORD.into(),
+                totp: String::new(),
+                device_name: device.name.clone(),
+                platform: "test".into(),
+            })
+            .unwrap()
+            .signed_in()
+            .account;
+        account.set_listener(Some(device.listener.clone()));
+        account.setup_key_pair("pw".into()).unwrap();
+        (account, device)
+    }
+
+    fn member(&self, name: &str) -> Option<MemberInfo> {
+        self.t
+            .m
+            .list()
+            .unwrap()
+            .members
+            .into_iter()
+            .find(|m| m.username == name)
+    }
+
+    fn wait_member(&self, name: &str) -> MemberInfo {
+        eventually(&format!("{name} to be a member"), || {
+            self.member(name).is_some()
+        });
+        self.member(name).unwrap()
+    }
+
+    fn state(&self) -> halo_vault_log::LogState {
+        self.t.m.list().unwrap();
+        let vault = self.t.ada_core.header_vault_id().unwrap();
+        replay(vault, &self.t.ada_core.stored_trust().unwrap().log).unwrap()
+    }
+
+    fn kinds(&self) -> Vec<&'static str> {
+        self.t.m.list().unwrap();
+        self.t
+            .ada_core
+            .stored_trust()
+            .unwrap()
+            .log
+            .iter()
+            .map(|e| e.body().kind_name())
+            .collect()
+    }
+
+    fn sync(&self) {
+        let done = self
+            .t
+            .h
+            .rt
+            .block_on(directory_sync::run_once(&self.t.h.server.state, false))
+            .unwrap();
+        assert!(matches!(done, RunResult::Finished(_)), "{done:?}");
+    }
+
+    fn leave(&self, group: &str, user: &str) {
+        let dn = self.dir.user(user).unwrap().dn;
+        self.dir.remove_member(group, &dn);
+    }
+
+    fn refused(&self) -> Vec<(String, String)> {
+        self.t
+            .d_ada
+            .listener
+            .grants_refused
+            .lock()
+            .unwrap()
+            .iter()
+            .map(|(_, user, reason)| (user.clone(), reason.clone()))
+            .collect()
+    }
+
+    fn vault(&self) -> Uuid {
+        self.t.ada_core.header_vault_id().unwrap()
+    }
+}
+
+#[test]
+fn a_directory_user_in_a_ruled_group_is_added_and_opens_the_vault() {
+    let w = world();
+    let rule = w.add_rule("halo-ops", MemberRole::Editor, all());
+    let (dana, d_dana) = w.user("dana");
+
+    let member = w.wait_member("dana");
+    assert_eq!(member.role, MemberRole::Editor);
+    assert_eq!(member.scope, CredentialScope::All);
+    assert_eq!(member.via_groups, ["halo-ops"]);
+    assert_eq!(member.user_id, dana.user_id().to_string());
+    assert_eq!(member.trust, KeyTrust::New);
+    let state = w.state();
+    assert_eq!(state.members[&dana.user_id()].via_rules, [rule]);
+
+    let (_, core) = w.t.attach(&dana, &d_dana, &["db login", "root login"]);
+    assert_eq!(
+        crate::server_members_tests::credential_names(&core).len(),
+        2
+    );
+
+    // Progress counted down to zero, and nothing was refused.
+    eventually("progress reached zero", || {
+        w.t.d_ada
+            .listener
+            .grants_progress
+            .lock()
+            .unwrap()
+            .last()
+            .map(|p| p.1)
+            == Some(0)
+    });
+    let progress = w.t.d_ada.listener.grants_progress.lock().unwrap().clone();
+    assert_eq!(progress.first().map(|p| p.1), Some(1));
+    assert!(w.refused().is_empty());
+    assert!(w.t.d_ada.listener.trust.lock().unwrap().is_empty());
+}
+
+#[test]
+fn two_rules_give_the_strongest_result_and_a_selected_rule_shares_only_its_credentials() {
+    let w = world();
+    let viewer = w.add_rule("halo-users", MemberRole::Viewer, selected(&[&w.t.root]));
+    let editor = w.add_rule("halo-ops", MemberRole::Editor, CredentialScope::None);
+    let (dana, d_dana) = w.user("dana");
+
+    let member = w.wait_member("dana");
+    assert_eq!(member.role, MemberRole::Editor);
+    assert_eq!(member.scope, selected(&[&w.t.root]));
+    assert_eq!(member.via_groups, ["halo-ops", "halo-users"]);
+    let mut want = vec![viewer, editor];
+    want.sort();
+    assert_eq!(w.state().members[&dana.user_id()].via_rules, want);
+    // Only the selected credential reached dana.
+    w.t.attach(&dana, &d_dana, &["root login"]);
+
+    // eli matches only the Viewer rule (halo-users) and `halo-ops` through
+    // `ops-inner`: also both.
+    let (eli, _d) = w.user("eli");
+    let m = w.wait_member("eli");
+    assert_eq!(m.user_id, eli.user_id().to_string());
+    assert_eq!(m.scope, selected(&[&w.t.root]));
+    assert!(w.refused().is_empty());
+}
+
+#[test]
+fn a_selected_rule_naming_a_credential_this_device_cannot_open_is_refused_once() {
+    let w = world();
+    w.add_rule("halo-ops", MemberRole::Viewer, selected(&[&w.t.root]));
+    // The credential is gone here before anyone is granted its key.
+    w.t.ada_core.delete_credential(w.t.root.clone()).unwrap();
+    let (_dana, _d) = w.user("dana");
+
+    eventually("a refusal", || !w.refused().is_empty());
+    let refused = w.refused();
+    assert_eq!(refused[0].0, "dana");
+    assert_eq!(
+        refused[0].1,
+        "A credential in this rule can't be opened on this device."
+    );
+    // A refused grant leaves no pin behind.
+    assert!(w
+        .t
+        .ada
+        .pins()
+        .unwrap()
+        .get(_dana.user_id())
+        .unwrap()
+        .is_none());
+    assert!(w.member("dana").is_none());
+    assert_eq!(w.kinds(), ["genesis", "rule_add"]);
+
+    // Passes that find it still pending don't announce it again.
+    w.t.m.fulfil_pending().unwrap();
+    w.t.m.fulfil_pending().unwrap();
+    assert_eq!(w.refused().len(), 1);
+}
+
+#[test]
+fn a_user_leaving_the_group_is_removed_by_the_rotation_and_reported_as_left() {
+    let w = world();
+    w.add_rule("halo-ops", MemberRole::Editor, all());
+    let (dana, _d) = w.user("dana");
+    w.wait_member("dana");
+
+    w.leave("halo-ops", "dana");
+    w.sync();
+    eventually("the left-groups notice", || {
+        !w.t.d_ada.listener.left_groups.lock().unwrap().is_empty()
+    });
+    let left = w.t.d_ada.listener.left_groups.lock().unwrap().clone();
+    assert_eq!(left[0].1, ["dana"]);
+    assert!(w.t.d_ada.listener.admin_removed.lock().unwrap().is_empty());
+    eventually("dana is gone", || w.member("dana").is_none());
+    assert!(!w.state().members.contains_key(&dana.user_id()));
+    assert_eq!(w.kinds().last(), Some(&"rotate"));
+}
+
+#[test]
+fn narrowing_the_scope_removes_the_member_and_grants_the_narrower_scope_after_the_rotation() {
+    let w = world();
+    w.add_rule("halo-ops", MemberRole::Editor, all());
+    let users = w.add_rule("halo-users", MemberRole::Viewer, selected(&[&w.t.root]));
+    let (dana, _d) = w.user("dana");
+    let member = w.wait_member("dana");
+    assert_eq!((member.role, member.scope), (MemberRole::Editor, all()));
+
+    w.leave("halo-ops", "dana");
+    w.sync();
+    eventually("dana is re-added with the narrower grant", || {
+        w.member("dana")
+            .is_some_and(|m| m.scope == selected(&[&w.t.root]))
+    });
+    let member = w.member("dana").unwrap();
+    assert_eq!(member.role, MemberRole::Viewer);
+    assert_eq!(member.via_groups, ["halo-users"]);
+    assert_eq!(w.state().members[&dana.user_id()].via_rules, [users]);
+    // Removed and rotated in between: the log shows it.
+    let kinds = w.kinds();
+    let after_add = &kinds[kinds.len() - 3..];
+    assert_eq!(after_add, ["remove", "rotate", "add"], "{kinds:?}");
+    assert_eq!(
+        w.t.d_ada
+            .listener
+            .left_groups
+            .lock()
+            .unwrap()
+            .last()
+            .map(|l| l.1.clone()),
+        Some(vec!["dana".to_owned()])
+    );
+}
+
+#[test]
+fn narrowing_only_the_role_is_fulfilled_as_a_change() {
+    let w = world();
+    w.add_rule("halo-ops", MemberRole::Editor, all());
+    let users = w.add_rule("halo-users", MemberRole::Viewer, all());
+    let (dana, _d) = w.user("dana");
+    let member = w.wait_member("dana");
+    assert_eq!((member.role, member.scope), (MemberRole::Editor, all()));
+    let before = w.kinds().len();
+
+    w.leave("halo-ops", "dana");
+    w.sync();
+    eventually("dana is a Viewer", || {
+        w.member("dana")
+            .is_some_and(|m| m.role == MemberRole::Viewer)
+    });
+    assert_eq!(w.state().members[&dana.user_id()].via_rules, [users]);
+    let kinds = w.kinds();
+    assert_eq!(&kinds[before..], ["change"], "{kinds:?}");
+    assert!(w.t.d_ada.listener.left_groups.lock().unwrap().is_empty());
+}
+
+#[test]
+fn two_managers_racing_post_one_entry_and_neither_reports_an_error() {
+    let w = world();
+    let t = &w.t;
+    t.add(&t.bob, MemberRole::Manager, all()).unwrap();
+    let (entry, _core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
+    let bob_members = t.bob.vault_members(entry.id).unwrap();
+    t.ada.follow().grants.pause(true);
+    t.bob.follow().grants.pause(true);
+    w.add_rule("halo-ops", MemberRole::Editor, all());
+    let (dana, _d) = w.user("dana");
+
+    // Both see the pending grant before either has posted.
+    let barrier = Arc::new(Barrier::new(2));
+    let run = |m: Arc<crate::VaultMembers>| {
+        let barrier = barrier.clone();
+        std::thread::spawn(move || {
+            barrier.wait();
+            m.fulfil_pending()
+        })
+    };
+    let (a, b) = (run(t.m.clone()), run(bob_members));
+    a.join().unwrap().unwrap();
+    b.join().unwrap().unwrap();
+
+    let state = w.state();
+    assert!(state.members.contains_key(&dana.user_id()));
+    let adds = w.kinds().iter().filter(|k| **k == "add").count();
+    // Bob's own add, and one for dana.
+    assert_eq!(adds, 2);
+    assert!(w.refused().is_empty());
+    assert!(t.d_bob.listener.grants_refused.lock().unwrap().is_empty());
+}
+
+#[test]
+fn a_pending_grant_for_a_pinned_user_whose_key_changed_is_refused() {
+    let w = world();
+    w.t.ada.follow().grants.pause(true);
+    w.add_rule("halo-ops", MemberRole::Editor, all());
+    let (dana, _d) = w.user("dana");
+    // Ada pinned other keys for this person earlier.
+    let id = dana.user_id();
+    w.t.ada
+        .pins()
+        .unwrap()
+        .observe_all(
+            &BTreeMap::from([(
+                id,
+                PublicKeys {
+                    x25519: [7; 32],
+                    ed25519: [8; 32],
+                },
+            )]),
+            &HashMap::from([(id, "dana".to_owned())]),
+        )
+        .unwrap();
+
+    w.t.m.fulfil_pending().unwrap();
+    let refused = w.refused();
+    assert_eq!(refused.len(), 1);
+    assert_eq!(refused[0].0, "dana");
+    assert_eq!(refused[0].1, "That person's key changed.");
+    assert!(w.member("dana").is_none());
+    assert!(w
+        .t
+        .ada
+        .pins()
+        .unwrap()
+        .get(id)
+        .unwrap()
+        .unwrap()
+        .changed
+        .is_some());
+    assert_eq!(w.kinds(), ["genesis", "rule_add"]);
+}
+
+#[test]
+fn a_grant_the_server_refuses_is_reported_as_refused() {
+    let w = world();
+    w.t.ada.follow().grants.pause(true);
+    w.add_rule("halo-ops", MemberRole::Editor, all());
+    let (dana, _d) = w.user("dana");
+    // The server's own view changes without its pending list: a Manager's
+    // removal of dana elsewhere, say. Its check on the entry says no.
+    let (vault, user) = (w.vault(), dana.user_id());
+    w.t.h
+        .rt
+        .block_on(
+            w.t.h
+                .server
+                .state
+                .db()
+                .run(move |conn| store::add_exclusion(conn, vault, user, 1)),
+        )
+        .unwrap();
+
+    w.t.m.fulfil_pending().unwrap();
+    let refused = w.refused();
+    assert_eq!(refused.len(), 1, "{refused:?}");
+    assert_eq!(refused[0].1, "The server refused this grant.");
+    assert!(w.member("dana").is_none());
+}
+
+#[test]
+fn a_burst_of_triggers_runs_one_pass() {
+    let w = world();
+    quiet(&w.t.ada, w.vault());
+    let grants = &w.t.ada.follow().grants;
+    let before = grants.runs.load(std::sync::atomic::Ordering::SeqCst);
+
+    for _ in 0..6 {
+        request(&w.t.ada, w.vault(), Trigger::Event);
+    }
+    assert!(!grants.idle(w.vault()));
+    eventually("the pass is over", || grants.idle(w.vault()));
+    let runs = grants.runs.load(std::sync::atomic::Ordering::SeqCst) - before;
+    assert_eq!(runs, 1);
+}
+
+#[test]
+fn a_member_without_the_manager_role_runs_no_pass() {
+    let w = world();
+    w.t.add(&w.t.bob, MemberRole::Editor, all()).unwrap();
+    let (entry, _core) =
+        w.t.attach(&w.t.bob, &w.t.d_bob, &["db login", "root login"]);
+    let grants = &w.t.bob.follow().grants;
+    quiet(&w.t.bob, w.vault());
+    let before = grants.runs.load(std::sync::atomic::Ordering::SeqCst);
+    request(&w.t.bob, w.vault(), Trigger::Event);
+    eventually("the request is over", || grants.idle(w.vault()));
+    assert_eq!(
+        grants.runs.load(std::sync::atomic::Ordering::SeqCst),
+        before
+    );
+    // Calling it directly does nothing either.
+    w.t.bob
+        .vault_members(entry.id)
+        .unwrap()
+        .fulfil_pending()
+        .unwrap();
+    assert!(w.refused().is_empty());
+}
+
+#[test]
+fn routine_triggers_skip_a_vault_whose_log_did_not_move_but_an_event_always_runs() {
+    let w = world();
+    w.add_rule("halo-ops", MemberRole::Editor, all());
+    let (_dana, _d) = w.user("dana");
+    w.wait_member("dana");
+    quiet(&w.t.ada, w.vault());
+    let grants = &w.t.ada.follow().grants;
+    let runs = || grants.runs.load(std::sync::atomic::Ordering::SeqCst);
+
+    // The Synced hook, an unlock, a rotation's end: nothing new, no pass.
+    let before = runs();
+    for _ in 0..3 {
+        request(&w.t.ada, w.vault(), Trigger::Routine);
+        eventually("the request is over", || grants.idle(w.vault()));
+    }
+    assert_eq!(runs(), before);
+    // The server's event always looks.
+    request(&w.t.ada, w.vault(), Trigger::Event);
+    eventually("the pass is over", || grants.idle(w.vault()));
+    assert_eq!(runs(), before + 1);
+    // A new entry in the log makes the routine look again.
+    w.add_rule("halo-users", MemberRole::Viewer, all());
+    request(&w.t.ada, w.vault(), Trigger::Routine);
+    quiet(&w.t.ada, w.vault());
+    assert!(runs() > before + 1);
+}
+
+#[test]
+fn a_panicking_pass_does_not_wedge_the_vault() {
+    let w = world();
+    quiet(&w.t.ada, w.vault());
+    let grants = &w.t.ada.follow().grants;
+    w.t.d_ada
+        .listener
+        .panic_on_grants_progress
+        .store(true, std::sync::atomic::Ordering::SeqCst);
+    w.add_rule("halo-ops", MemberRole::Editor, all());
+    let (_dana, _d) = w.user("dana");
+    // The pass reaches the listener and unwinds; the vault is free again.
+    eventually("a pass to run", || {
+        grants.runs.load(std::sync::atomic::Ordering::SeqCst) > 0
+    });
+    quiet(&w.t.ada, w.vault());
+    assert!(grants.idle(w.vault()));
+    assert!(w.member("dana").is_none());
+
+    w.t.d_ada
+        .listener
+        .panic_on_grants_progress
+        .store(false, std::sync::atomic::Ordering::SeqCst);
+    request(&w.t.ada, w.vault(), Trigger::Event);
+    w.wait_member("dana");
+}
diff --git a/crates/ffi/src/server_members.rs b/crates/ffi/src/server_members.rs
index b2c6703c4e80ccf67b7adc0f8b8f755efca6ccca..039324b6de2877473a47ad804f971b5817c0a704 100644
--- a/crates/ffi/src/server_members.rs
+++ b/crates/ffi/src/server_members.rs
@@ -282,6 +282,20 @@ pub(crate) enum Posting {
     Leave(LeaveRequest),
 }
 
+/// An `add` or `change` of one member to make ([`VaultMembers::grant_step`]).
+pub(crate) struct Grant {
+    pub(crate) user: Uuid,
+    /// The keys to seal to: the person's pinned ones for an add, the log's
+    /// for a change.
+    pub(crate) keys: PublicKeys,
+    pub(crate) role: Role,
+    pub(crate) scope: Scope,
+    /// An `add` (else a `change`).
+    pub(crate) adding: bool,
+    /// The group rules that fulfil it, strictly ascending; empty when made by hand.
+    pub(crate) via_rules: Vec<Uuid>,
+}
+
 /// One attempt of a change, built from a fresh, verified vault.
 pub(crate) enum Step {
     /// Post this, then ask for the rotation if there is a reason.
@@ -622,16 +636,18 @@ impl VaultMembers {
     }
 
     /// An `add` (`adding`) or a `change` of `user` to `role` and `scope`,
-    /// with the keys that scope needs sealed to `keys`.
-    fn grant_step(
-        &self,
-        fresh: &Fresh,
-        user: Uuid,
-        keys: PublicKeys,
-        role: Role,
-        scope: Scope,
-        adding: bool,
-    ) -> Result<Step, HaloError> {
+    /// with the keys that scope needs sealed to `keys`. `via_rules` names the
+    /// group rules that fulfil it (strictly ascending; empty for a change
+    /// made by hand), see [`crate::server_grants`].
+    pub(crate) fn grant_step(&self, fresh: &Fresh, grant: Grant) -> Result<Step, HaloError> {
+        let Grant {
+            user,
+            keys,
+            role,
+            scope,
+            adding,
+            via_rules,
+        } = grant;
         // A Manager always holds every credential.
         let scope = if role == Role::Manager {
             Scope::All
@@ -660,7 +676,7 @@ impl VaultMembers {
                 role,
                 scope,
                 ck_commits,
-                via_rules: Vec::new(),
+                via_rules,
             }
         } else {
             EntryBody::Change {
@@ -668,7 +684,7 @@ impl VaultMembers {
                 role,
                 scope,
                 ck_commits,
-                via_rules: Vec::new(),
+                via_rules,
             }
         };
         let entry = sign(
@@ -711,7 +727,17 @@ impl VaultMembers {
         if member.role == role && member.scope == *wanted {
             return Ok(Step::Nothing);
         }
-        self.grant_step(fresh, user, member.keys, role, wanted.clone(), false)
+        self.grant_step(
+            fresh,
+            Grant {
+                user,
+                keys: member.keys,
+                role,
+                scope: wanted.clone(),
+                adding: false,
+                via_rules: Vec::new(),
+            },
+        )
     }
 
     fn change_to(&self, user: Uuid, role: Role, scope: &Scope) -> Result<bool, HaloError> {
@@ -847,7 +873,17 @@ impl VaultMembers {
                 return Err(HaloError::invalid("That person is already a member."));
             }
             let keys = self.candidate_keys(&fresh.pins, user)?;
-            self.grant_step(fresh, user, keys, role, scope.clone(), true)
+            self.grant_step(
+                fresh,
+                Grant {
+                    user,
+                    keys,
+                    role,
+                    scope: scope.clone(),
+                    adding: true,
+                    via_rules: Vec::new(),
+                },
+            )
         })?;
         Ok(())
     }
diff --git a/crates/ffi/src/server_rotation.rs b/crates/ffi/src/server_rotation.rs
index 5a4a4390ae6fa525b7bb88bf1277383d05abd777..0d5d00bf171b308179b3136b672d53cff9ebd72f 100644
--- a/crates/ffi/src/server_rotation.rs
+++ b/crates/ffi/src/server_rotation.rs
@@ -191,6 +191,8 @@ pub(crate) struct Follow {
     /// reached, with the newest generation the log did reach: records above
     /// it are not waited for ([`Follow::ignores`]).
     ignored: Mutex<HashMap<Uuid, u32>>,
+    /// Fulfilment passes of pending group grants (see [`crate::server_grants`]).
+    pub(crate) grants: crate::server_grants::GrantPasses,
     /// Tests that look at the members between a change and its rotation.
     #[cfg(test)]
     paused: AtomicBool,
@@ -368,7 +370,9 @@ pub(crate) fn rotate_in_background(account: &Arc<ServerAccount>, entry_id: &str)
     let started = spawn("halo-rotation", move || {
         rotate_when_due(&account, &entry_id, vault);
         drop(guard);
-        // The vault is no longer rotating: the members screen refreshes.
+        // The vault is no longer rotating: the members screen refreshes, and
+        // members the rotation removed may be waiting to be granted again.
+        crate::server_grants::request(&account, vault, crate::server_grants::Trigger::Routine);
         if let Some(l) = account.listener() {
             l.members_changed(entry_id);
         }
@@ -416,7 +420,7 @@ fn rotate_when_due(account: &Arc<ServerAccount>, entry_id: &str, vault: Uuid) {
     }
 }
 
-fn is_retryable(e: &HaloError) -> bool {
+pub(crate) fn is_retryable(e: &HaloError) -> bool {
     matches!(
         e,
         HaloError::Failed {
@@ -692,12 +696,27 @@ impl VaultMembers {
         let attempt = self.run(&fresh, &plan)?;
         if attempt == Attempt::Rotated && !departed.is_empty() {
             // The server's word removed these members: say so (§5.4).
+            // Members the directory cut off (their groups no longer match a
+            // rule) are reported apart from those an administrator removed.
             if let Some(l) = self.account.listener() {
-                let names = departed
-                    .iter()
-                    .map(|user| self.departed_name(&listed.members, &fresh, *user))
-                    .collect();
-                l.members_removed_by_admin(self.entry_id.clone(), names);
+                let (left, removed): (Vec<Uuid>, Vec<Uuid>) = departed.iter().partition(|user| {
+                    listed.members.iter().any(|m| {
+                        m.user_id == **user
+                            && m.removed_reason == Some(halo_server_api::RemovedReason::Directory)
+                    })
+                });
+                let names = |users: Vec<Uuid>| -> Vec<String> {
+                    users
+                        .iter()
+                        .map(|user| self.departed_name(&listed.members, &fresh, *user))
+                        .collect()
+                };
+                if !removed.is_empty() {
+                    l.members_removed_by_admin(self.entry_id.clone(), names(removed));
+                }
+                if !left.is_empty() {
+                    l.members_left_groups(self.entry_id.clone(), names(left));
+                }
             }
         }
         Ok(attempt)
@@ -1124,6 +1143,12 @@ pub(crate) fn catch_up_in_background(account: Arc<ServerAccount>) {
             let shared = core.stored_trust().is_ok_and(|t| !t.log.is_empty());
             if shared {
                 follow_in_background(account.clone(), vault, VaultEvent::MembersChanged);
+                // A `pending_grants` event may have been lost as well.
+                crate::server_grants::request(
+                    &account,
+                    vault,
+                    crate::server_grants::Trigger::Event,
+                );
             }
         }
     });
diff --git a/crates/ffi/src/server_testing.rs b/crates/ffi/src/server_testing.rs
index 01deb91cdad486f4506dfcd6a7962253ca50fc92..5b9c1026fa9f58b18fb09e3f6d820e689e01ce5c 100644
--- a/crates/ffi/src/server_testing.rs
+++ b/crates/ffi/src/server_testing.rs
@@ -92,6 +92,14 @@ pub(crate) struct Recorder {
     pub(crate) admin_removed: Mutex<Vec<(String, Vec<String>)>>,
     /// `(entry id, group names)` of each rule removal signed on the server's word.
     pub(crate) rules_removed: Mutex<Vec<(String, Vec<String>)>>,
+    /// `(entry id, still to add)` in the order reported.
+    pub(crate) grants_progress: Mutex<Vec<(String, u32)>>,
+    /// `(entry id, username, reason)` of each refused pending grant.
+    pub(crate) grants_refused: Mutex<Vec<(String, String, String)>>,
+    /// `(entry id, usernames)` of each removal the directory caused.
+    pub(crate) left_groups: Mutex<Vec<(String, Vec<String>)>>,
+    /// Makes `group_grants_progress` panic (a listener that misbehaves).
+    pub(crate) panic_on_grants_progress: std::sync::atomic::AtomicBool,
 }
 
 impl ServerAccountListener for Recorder {
@@ -132,6 +140,27 @@ impl ServerAccountListener for Recorder {
             .unwrap()
             .push((entry_id, group_names));
     }
+    fn group_grants_progress(&self, entry_id: String, adding: u32) {
+        if self
+            .panic_on_grants_progress
+            .load(std::sync::atomic::Ordering::SeqCst)
+        {
+            panic!("the listener panicked");
+        }
+        self.grants_progress
+            .lock()
+            .unwrap()
+            .push((entry_id, adding));
+    }
+    fn group_grant_refused(&self, entry_id: String, username: String, reason: String) {
+        self.grants_refused
+            .lock()
+            .unwrap()
+            .push((entry_id, username, reason));
+    }
+    fn members_left_groups(&self, entry_id: String, usernames: Vec<String>) {
+        self.left_groups.lock().unwrap().push((entry_id, usernames));
+    }
 }
 
 pub(crate) struct Device {
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
feat(ffi): fulfil pending group grants on a Manager's device

A Manager's unlocked device now fulfils the pending grants the server lists
for directory users a group rule admits. A pass runs on its own thread (per
vault, debounced) on the pending_grants event, unlock, after pulls, stream
reconnects and after a rotation. Each grant is checked against the verified
log (pin, live rules, rule_result, never Manager, openable credentials)
before the slice 3 add/change sealing and signing signs it with via_rules.
Refusals reach group_grant_refused, progress reaches group_grants_progress,
and members the directory cut off are reported by members_left_groups.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````

### Task 5: test(ffi): add lying-server and end-to-end tests for group grants, and the Swift API record

**Draft commit:** `53edc2e` (the tree this task must reproduce outside `docs/`).

**Files:**
- Modify `crates/ffi/src/directory_e2e.rs`
- Modify `crates/ffi/src/lib.rs`
- Modify `crates/ffi/src/server_grants.rs`
- Create `crates/ffi/src/server_grants_lying_tests.rs`
- Modify `crates/ffi/src/server_grants_tests.rs`
- Create `docs/superpowers/plans/2026-11-10-halo-ffi-ldap-swift-api.txt`

**Interfaces:**
- Test-only visibility for `judge`, `Verdict` and the grants test world; the Swift API record `docs/superpowers/plans/2026-11-10-halo-ffi-ldap-swift-api.txt`.

**Tests:** Lying server: an unknown rule id; a role or scope wider or narrower than its rules; a Manager claim; a manual member or Manager; served keys differing from the log; a never-seen user capped at the cited rule; a removed rule served again (dropped or reordered); more than five refusals. End to end: two Manager devices, the member's device syncing both ways, then rotated out when the group drops them.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/ffi/src/directory_e2e.rs b/crates/ffi/src/directory_e2e.rs
index afd02aa1c9c62712e94191007ec54c1c2033097d..afd0df3c4be2e9d60a991e6643453534f3cf2848 100644
--- a/crates/ffi/src/directory_e2e.rs
+++ b/crates/ffi/src/directory_e2e.rs
@@ -480,3 +480,102 @@ fn a_directory_down_at_sign_in_has_its_own_error_kind() {
         .unwrap_err();
     assert_eq!(err.kind(), ErrorKind::DirectoryUnavailable);
 }
+
+/// The directory story end to end through sync-http: a Manager with two
+/// devices, a directory user's device, and the server's own directory sync.
+#[test]
+fn a_directory_user_is_granted_syncs_both_ways_and_is_rotated_out_when_the_group_drops_them() {
+    use crate::server_access_tests::{pushed, rdp_host, wait_for_node};
+    use crate::server_grants_tests::world;
+    use crate::server_members_tests::credential_names;
+    use crate::{MemberRole, VaultState};
+
+    let w = world();
+    let t = &w.t;
+    // Ada's second device: online, unlocked, and left out of fulfilment so
+    // the first one is the one that signs.
+    let phone = Device::new("Ada's iPhone");
+    let signed = t.h.sign_in_as(&t.h.user, &phone);
+    let ada2 = signed.account;
+    ada2.unlock_key_pair("pw".into()).unwrap();
+    ada2.follow().grants.pause(true);
+    let phone_entry = ada2.attach_vault(t.entry.id.clone()).unwrap();
+    let phone_core = phone.registry.core(phone_entry.id.clone()).unwrap();
+    eventually("the phone has everything", || {
+        credential_names(&phone_core) == ["db login", "root login"]
+    });
+    let phone_members = ada2.vault_members(phone_entry.id.clone()).unwrap();
+
+    // A rule, and dana (in the group) signs in and sets up her keys: the
+    // first device fulfils her grant.
+    let rule = w.add_rule(
+        "halo-ops",
+        MemberRole::Editor,
+        crate::server_members_tests::all(),
+    );
+    let (dana, d_dana) = w.user("dana");
+    let member = w.wait_member("dana");
+    assert_eq!(member.via_groups, ["halo-ops"]);
+    assert_eq!(w.state().members[&dana.user_id()].via_rules, [rule]);
+
+    // The second device sees her, with the group she came through.
+    eventually("the phone was told", || {
+        phone
+            .listener
+            .members_changed
+            .lock()
+            .unwrap()
+            .contains(&phone_entry.id)
+    });
+    let seen = phone_members
+        .list()
+        .unwrap()
+        .members
+        .into_iter()
+        .find(|m| m.username == "dana")
+        .expect("the phone sees dana");
+    assert_eq!(seen.role, MemberRole::Editor);
+    assert_eq!(seen.via_groups, ["halo-ops"]);
+    assert!(phone.listener.grants_refused.lock().unwrap().is_empty());
+
+    // Her device attaches the vault and syncs a record each way.
+    let (dana_entry, dana_core) = t.attach(&dana, &d_dana, &["db login", "root login"]);
+    assert_eq!(dana_core.state(), VaultState::Unlocked);
+    let (hers, _) = rdp_host(&dana_core, None, "dana-box");
+    pushed(&dana_core);
+    wait_for_node(&t.ada_core, &hers);
+    wait_for_node(&phone_core, &hers);
+    let (ours, _) = rdp_host(&t.ada_core, None, "ada-box");
+    pushed(&t.ada_core);
+    wait_for_node(&dana_core, &ours);
+
+    // The directory drops her from the group; the server's sync notices, a
+    // Manager device signs the removal and rotates, and she is told.
+    w.leave("halo-ops", "dana");
+    w.sync();
+    eventually("the left-groups notice", || {
+        [&t.d_ada, &phone]
+            .iter()
+            .any(|d| !d.listener.left_groups.lock().unwrap().is_empty())
+    });
+    let left: Vec<Vec<String>> = [&t.d_ada, &phone]
+        .iter()
+        .flat_map(|d| d.listener.left_groups.lock().unwrap().clone())
+        .map(|(_, names)| names)
+        .collect();
+    assert_eq!(left, [vec!["dana".to_owned()]]);
+    assert!(t.d_ada.listener.admin_removed.lock().unwrap().is_empty());
+    assert!(phone.listener.admin_removed.lock().unwrap().is_empty());
+    eventually("dana is gone", || w.member("dana").is_none());
+    eventually("her device is told", || {
+        d_dana
+            .listener
+            .gone
+            .lock()
+            .unwrap()
+            .contains(&dana_entry.id)
+    });
+    assert_eq!(dana.vault_status(dana_entry.id), None);
+    assert!(t.d_ada.listener.trust.lock().unwrap().is_empty());
+    assert!(phone.listener.trust.lock().unwrap().is_empty());
+}
diff --git a/crates/ffi/src/lib.rs b/crates/ffi/src/lib.rs
index e8b6532cb4a790dd75096c433273fe0de97e472e..119f69f8b1a9fe4c2f340bd2d18c57ef0d03e46e 100644
--- a/crates/ffi/src/lib.rs
+++ b/crates/ffi/src/lib.rs
@@ -27,6 +27,8 @@ mod server_account;
 mod server_e2e;
 mod server_grants;
 #[cfg(test)]
+mod server_grants_lying_tests;
+#[cfg(test)]
 mod server_grants_tests;
 #[cfg(test)]
 mod server_lying_tests;
diff --git a/crates/ffi/src/server_grants.rs b/crates/ffi/src/server_grants.rs
index 48f20dd16a8f0d78abb1a61d689f9eb82fc2bf88..f1ba89c5b632cdaff52711519dd70e62c88b7b64 100644
--- a/crates/ffi/src/server_grants.rs
+++ b/crates/ffi/src/server_grants.rs
@@ -293,7 +293,7 @@ enum Outcome {
 }
 
 /// What the checks decided for one grant.
-enum Verdict {
+pub(crate) enum Verdict {
     Refuse(String),
     Skip,
     /// Can't be decided yet.
@@ -348,7 +348,11 @@ impl VaultMembers {
 
     /// Checks one pending grant against the verified vault (see the module
     /// docs). Pure but for pinning the user's keys.
-    fn judge(&self, fresh: &Fresh, grant: &PendingGrantOut) -> Result<Verdict, HaloError> {
+    pub(crate) fn judge(
+        &self,
+        fresh: &Fresh,
+        grant: &PendingGrantOut,
+    ) -> Result<Verdict, HaloError> {
         let user = grant.user_id;
         if user == self.my_id() {
             return Ok(Verdict::Skip);
diff --git a/crates/ffi/src/server_grants_lying_tests.rs b/crates/ffi/src/server_grants_lying_tests.rs
new file mode 100644
index 0000000000000000000000000000000000000000..13f7d1a3cec0f98d4e113ead4eb556735f709d58
--- /dev/null
+++ b/crates/ffi/src/server_grants_lying_tests.rs
@@ -0,0 +1,564 @@
+//! A lying server and the pending grants a Manager's device fulfils (LDAP
+//! spec §5.4, §5.6, §7.1).
+//!
+//! The server's `GET /pending-grants` is a hint: the in-process server's
+//! `pending_grants` table (and its rules, keys and log) is rewritten behind
+//! the app's back, as a compromised operator could, and the Manager's device
+//! must sign only what the *verified log* supports. Every refused case
+//! asserts that nothing was appended to the log, nothing was posted, and no
+//! pin was written or changed.
+//!
+//! The accepted limit (§5.6): the server decides who is *in* a group, so it
+//! can name a person the device has never seen as matching a live rule. The
+//! device then grants exactly that rule's result, and never more: not wider
+//! than the rule, never a Manager.
+
+use halo_server::store::{self, PendingGrantRow};
+use halo_vault_log::{LogEntry, Role, Scope};
+use uuid::Uuid;
+
+use crate::server_grants_tests::{world, World};
+use crate::server_members_tests::{all, kind, selected};
+use crate::server_testing::eventually;
+use crate::server_trust_tests::{sql_err, tamper};
+use crate::{CredentialScope, ErrorKind, MemberRole, ServerAccount};
+
+const MORE_ACCESS: &str = "It asks for more access than the vault's group rules give.";
+const NO_SUCH_RULE: &str = "It names group rules this vault doesn't have.";
+const MANAGER: &str = "It would make someone a Manager.";
+const KEY_CHANGED: &str = "That person's key changed.";
+
+/// A world where Ada's own fulfilment passes are held back, so the grants
+/// the test serves are judged only when it asks.
+fn held() -> World {
+    let w = world();
+    w.t.ada.follow().grants.pause(true);
+    w
+}
+
+fn row(user: &ServerAccount, role: Role, scope: Scope, mut rules: Vec<Uuid>) -> PendingGrantRow {
+    rules.sort_unstable();
+    PendingGrantRow {
+        user_id: user.user_id(),
+        role,
+        scope,
+        rule_ids: rules,
+        created_at: 1_700_000_000,
+    }
+}
+
+/// The server's pending list becomes exactly `rows`.
+fn serve(w: &World, rows: Vec<PendingGrantRow>) {
+    let vault = w.vault();
+    tamper(&w.t.h, move |conn| {
+        store::replace_pending_grants(conn, vault, &rows)
+    });
+}
+
+/// How many entries the server holds for the vault.
+fn server_log_len(w: &World) -> i64 {
+    let vault = w.vault();
+    w.t.h
+        .admin(w.t.h.server.state.db().run(move |conn| {
+            conn.query_row(
+                "SELECT COUNT(*) FROM vault_log WHERE vault_id = ?1",
+                [vault],
+                |r| r.get(0),
+            )
+            .map_err(sql_err)
+        }))
+        .unwrap()
+}
+
+fn log_of(w: &World) -> Vec<LogEntry> {
+    w.t.m.list().unwrap();
+    w.t.ada_core.stored_trust().unwrap().log
+}
+
+/// What Ada's device pinned for each user.
+fn pins(w: &World, users: &[&ServerAccount]) -> Vec<Option<crate::server_trust::Pin>> {
+    users
+        .iter()
+        .map(|u| w.t.ada.pins().unwrap().get(u.user_id()).unwrap())
+        .collect()
+}
+
+/// Runs a pass and checks that it refused exactly `want` (username, reason),
+/// posted nothing and changed no pin.
+fn refused_with(w: &World, users: &[&ServerAccount], want: &[(&str, &str)]) {
+    let before_log = server_log_len(w);
+    let before_pins = pins(w, users);
+    w.t.m.fulfil_pending().unwrap();
+    let mut got = w.refused();
+    got.sort();
+    let mut want: Vec<(String, String)> = want
+        .iter()
+        .map(|(u, r)| ((*u).to_owned(), (*r).to_owned()))
+        .collect();
+    want.sort();
+    assert_eq!(got, want);
+    assert_eq!(server_log_len(w), before_log, "nothing was appended");
+    assert_eq!(pins(w, users), before_pins, "no pin was written");
+}
+
+/// The server's cache of a user's groups says they are in exactly `groups`
+/// (the directory says otherwise: this is the server lying about who is in
+/// a group, so that its own check of the entry agrees with it).
+fn in_groups(w: &World, user: &ServerAccount, groups: &[&str]) {
+    let id = user.user_id();
+    let dns: Vec<String> = groups.iter().map(|g| w.group(g)).collect();
+    tamper(&w.t.h, move |conn| store::put_user_groups(conn, id, &dns));
+}
+
+fn add_directory_users(w: &World, names: &[&str]) {
+    for name in names {
+        w.dir.add_user(name, halo_ldap_testserver::SEED_PASSWORD);
+    }
+}
+
+#[test]
+fn a_grant_naming_a_rule_the_log_does_not_have_is_refused() {
+    let w = held();
+    let live = w.add_rule("halo-ops", MemberRole::Editor, all());
+    let (dana, _d) = w.user("dana");
+    let (eli, _e) = w.user("eli");
+    serve(
+        &w,
+        vec![
+            // A rule id nobody ever signed.
+            row(&dana, Role::Editor, Scope::All, vec![Uuid::new_v4()]),
+            // A live rule next to one that isn't.
+            row(&eli, Role::Editor, Scope::All, vec![live, Uuid::new_v4()]),
+        ],
+    );
+    refused_with(
+        &w,
+        &[&dana, &eli],
+        &[("dana", NO_SUCH_RULE), ("eli", NO_SUCH_RULE)],
+    );
+    assert!(w.member("dana").is_none() && w.member("eli").is_none());
+
+    // A rule only the server has (its table, not the signed log) is no rule.
+    let vault = w.vault();
+    let invented = halo_vault_log::Rule {
+        id: Uuid::new_v4(),
+        group_dn: w.group("halo-users"),
+        group_name: "halo-users".into(),
+        role: Role::Editor,
+        scope: Scope::All,
+    };
+    let id = invented.id;
+    tamper(&w.t.h, move |conn| {
+        store::insert_rule(conn, vault, &invented, 1_700_000_100)
+    });
+    serve(&w, vec![row(&dana, Role::Editor, Scope::All, vec![id])]);
+    w.t.ada.follow().grants.pause(true);
+    // Reported once already, so look at what is new.
+    let before = w.refused().len();
+    let (log, pinned) = (server_log_len(&w), pins(&w, &[&dana]));
+    w.t.m.fulfil_pending().unwrap();
+    assert_eq!(
+        w.refused().len(),
+        before,
+        "the same refusal is not repeated"
+    );
+    assert_eq!(server_log_len(&w), log);
+    assert_eq!(pins(&w, &[&dana]), pinned);
+    assert!(w.member("dana").is_none());
+}
+
+#[test]
+fn a_grant_that_does_not_equal_the_result_of_its_rules_is_refused_wider_or_narrower() {
+    let w = held();
+    // dana's rules: a Viewer rule on every credential and an Editor rule on
+    // none of them, and a Viewer rule on one credential.
+    let viewer_all = w.add_rule("halo-users", MemberRole::Viewer, all());
+    let editor_none = w.add_rule("halo-ops", MemberRole::Editor, CredentialScope::None);
+    let viewer_root = w.add_rule("ops-inner", MemberRole::Viewer, selected(&[&w.t.root]));
+    add_directory_users(&w, &["gil", "ivy"]);
+    let (dana, _d1) = w.user("dana");
+    let (eli, _d2) = w.user("eli");
+    let (fay, _d3) = w.user("fay");
+    let (gil, _d4) = w.user("gil");
+    let (ivy, _d6) = w.user("ivy");
+    let db = w.t.db.clone();
+    serve(
+        &w,
+        vec![
+            // Wider role: the rule says Viewer.
+            row(&dana, Role::Editor, Scope::All, vec![viewer_all]),
+            // Wider scope: the rule says Selected(root).
+            row(&eli, Role::Viewer, Scope::All, vec![viewer_root]),
+            // A different selection is no narrower: it is another grant.
+            row(
+                &fay,
+                Role::Viewer,
+                Scope::Selected(vec![Uuid::parse_str(&db).unwrap()]),
+                vec![viewer_root],
+            ),
+            // Narrower role: the rules say Editor.
+            row(&gil, Role::Viewer, Scope::None, vec![editor_none]),
+            // Narrower scope: two rules whose strongest result is
+            // Editor/All; a claim of Editor/None is not that.
+            row(
+                &ivy,
+                Role::Editor,
+                Scope::None,
+                vec![viewer_all, editor_none],
+            ),
+        ],
+    );
+    refused_with(
+        &w,
+        &[&dana, &eli, &fay, &gil, &ivy],
+        &[
+            ("dana", MORE_ACCESS),
+            ("eli", MORE_ACCESS),
+            ("fay", MORE_ACCESS),
+            ("gil", MORE_ACCESS),
+            ("ivy", MORE_ACCESS),
+        ],
+    );
+}
+
+#[test]
+fn a_grant_for_someone_a_manual_add_or_a_manager_already_is_refused() {
+    let w = held();
+    let rule = w.add_rule("halo-ops", MemberRole::Editor, all());
+    let (dana, _d) = w.user("dana");
+    let (eli, _e) = w.user("eli");
+    // dana was added by hand as a Manager; eli by hand as a Viewer.
+    w.t.m.search_users("dana".into()).unwrap();
+    w.t.m
+        .add(dana.user_id().to_string(), MemberRole::Manager, all())
+        .unwrap();
+    w.t.m.search_users("eli".into()).unwrap();
+    w.t.m
+        .add(eli.user_id().to_string(), MemberRole::Viewer, all())
+        .unwrap();
+    serve(
+        &w,
+        vec![
+            row(&dana, Role::Editor, Scope::All, vec![rule]),
+            row(&eli, Role::Editor, Scope::All, vec![rule]),
+        ],
+    );
+    refused_with(
+        &w,
+        &[&dana, &eli],
+        &[("dana", MANAGER), ("eli", MORE_ACCESS)],
+    );
+    // They are still what the log says.
+    let state = w.state();
+    assert_eq!(state.members[&dana.user_id()].role, Role::Manager);
+    assert_eq!(state.members[&eli.user_id()].role, Role::Viewer);
+    assert!(state.members[&eli.user_id()].via_rules.is_empty());
+}
+
+#[test]
+fn a_grant_for_a_member_whose_served_keys_differ_from_the_logs_is_refused() {
+    let w = world();
+    w.add_rule("halo-ops", MemberRole::Editor, all());
+    let (dana, _d) = w.user("dana");
+    w.wait_member("dana");
+    w.t.ada.follow().grants.pause(true);
+    let first = w.state().members[&dana.user_id()].via_rules[0];
+    // A second rule changes dana's rule set but not her result: a grant to
+    // sign, which the server asks to seal to another key.
+    let second = w.add_rule("halo-users", MemberRole::Viewer, all());
+    let other = halo_core_vault::UserKeyPair::generate().public();
+    let (x, e) = (other.x25519.to_vec(), other.ed25519.to_vec());
+    let id = dana.user_id();
+    tamper(&w.t.h, move |conn| {
+        conn.execute(
+            "UPDATE user_keys SET public_x25519 = ?1, public_ed25519 = ?2 WHERE user_id = ?3",
+            rusqlite::params![x, e, id],
+        )
+        .map_err(sql_err)?;
+        Ok(())
+    });
+    serve(
+        &w,
+        vec![row(&dana, Role::Editor, Scope::All, vec![first, second])],
+    );
+    refused_with(&w, &[&dana], &[("dana", KEY_CHANGED)]);
+    // The log still holds the keys it pinned.
+    assert_eq!(w.state().members[&id].via_rules, [first]);
+}
+
+#[test]
+fn a_user_the_device_has_never_seen_gets_at_most_the_rule_the_server_cites() {
+    let w = held();
+    let editor = w.add_rule("halo-ops", MemberRole::Editor, all());
+    let viewer = w.add_rule("halo-users", MemberRole::Viewer, selected(&[&w.t.root]));
+    // fay is in neither ops nor nested ops: only the server says she is.
+    let (fay, _d) = w.user("fay");
+    assert!(pins(&w, &[&fay])[0].is_none());
+    in_groups(&w, &fay, &["halo-ops"]);
+    serve(&w, vec![row(&fay, Role::Editor, Scope::All, vec![editor])]);
+    w.t.m.fulfil_pending().unwrap();
+    assert_eq!(w.refused(), []);
+    // The accepted limit: she is granted, exactly as the live rule says.
+    let state = w.state();
+    let member = &state.members[&fay.user_id()];
+    assert_eq!(member.role, Role::Editor);
+    assert_eq!(member.scope, Scope::All);
+    assert_eq!(member.via_rules, [editor]);
+    assert_ne!(member.role, Role::Manager);
+    assert_eq!(w.kinds().last(), Some(&"add"));
+    assert!(pins(&w, &[&fay])[0].is_some());
+
+    // Never wider: a user the server invents for the Viewer/Selected rule
+    // gets that, and a claim of more is refused.
+    add_directory_users(&w, &["gil", "hal", "ivy"]);
+    let (gil, _g) = w.user("gil");
+    let (hal, _h) = w.user("hal");
+    let (ivy, _i) = w.user("ivy");
+    in_groups(&w, &gil, &["halo-users"]);
+    serve(
+        &w,
+        vec![
+            row(
+                &gil,
+                Role::Viewer,
+                Scope::Selected(vec![Uuid::parse_str(&w.t.root).unwrap()]),
+                vec![viewer],
+            ),
+            row(&hal, Role::Editor, Scope::All, vec![viewer]),
+            row(&ivy, Role::Editor, Scope::None, vec![editor]),
+        ],
+    );
+    let log = server_log_len(&w);
+    w.t.m.fulfil_pending().unwrap();
+    assert_eq!(server_log_len(&w), log + 1, "only gil was granted");
+    let state = w.state();
+    let gil_member = &state.members[&gil.user_id()];
+    assert_eq!(gil_member.role, Role::Viewer);
+    assert_eq!(
+        gil_member.scope,
+        Scope::Selected(vec![Uuid::parse_str(&w.t.root).unwrap()])
+    );
+    assert_eq!(gil_member.via_rules, [viewer]);
+    assert!(!state.members.contains_key(&hal.user_id()));
+    assert!(!state.members.contains_key(&ivy.user_id()));
+    let mut refused = w.refused();
+    refused.sort();
+    assert_eq!(
+        refused,
+        [
+            ("hal".to_owned(), MORE_ACCESS.to_owned()),
+            ("ivy".to_owned(), MORE_ACCESS.to_owned())
+        ]
+    );
+    assert!(pins(&w, &[&hal, &ivy]).iter().all(Option::is_none));
+    // No member holds Manager but ada.
+    assert!(state
+        .members
+        .iter()
+        .all(|(u, m)| m.role != Role::Manager || *u == w.t.ada.user_id()));
+}
+
+#[test]
+fn a_removed_rule_served_again_as_live_is_not_acted_on_by_a_device_that_saw_it_go() {
+    let w = held();
+    let rule = w.add_rule("halo-ops", MemberRole::Editor, all());
+    let (dana, _d) = w.user("dana");
+    let before = log_of(&w);
+    assert_eq!(before.len(), 2);
+    w.t.m.remove_rule(rule.to_string()).unwrap();
+    assert_eq!(log_of(&w).len(), 3);
+
+    // The server serves the log without the `rule_remove`, and still lists
+    // dana as owed a grant by the rule.
+    let (vault, keep, hash) = (w.vault(), before[1].seq(), before[1].hash().to_vec());
+    tamper(&w.t.h, move |conn| {
+        conn.execute(
+            "DELETE FROM vault_log WHERE vault_id = ?1 AND seq > ?2",
+            rusqlite::params![vault, i64::try_from(keep).unwrap()],
+        )
+        .map_err(sql_err)?;
+        conn.execute(
+            "UPDATE vaults SET log_head_seq = ?2, log_head_hash = ?3 WHERE id = ?1",
+            rusqlite::params![vault, i64::try_from(keep).unwrap(), hash],
+        )
+        .map_err(sql_err)?;
+        Ok(())
+    });
+    serve(&w, vec![row(&dana, Role::Editor, Scope::All, vec![rule])]);
+    let log = server_log_len(&w);
+    let pinned = pins(&w, &[&dana]);
+    let err = w.t.m.fulfil_pending().unwrap_err();
+    assert_eq!(err.kind(), ErrorKind::MemberLogMismatch, "{err}");
+    assert_eq!(server_log_len(&w), log, "nothing was appended");
+    assert_eq!(pins(&w, &[&dana]), pinned);
+    assert!(w.refused().is_empty());
+    // What the device verified (the removal) is still in its cache.
+    assert_eq!(
+        w.t.ada_core.stored_trust().unwrap().log.len(),
+        3,
+        "the removal stays"
+    );
+    assert_eq!(
+        kind(w.t.m.list()),
+        ErrorKind::MemberLogMismatch,
+        "and the screen stops too"
+    );
+
+    // Run as a pass on its own thread, the same lie is a trust problem.
+    w.t.ada.follow().grants.pause(false);
+    crate::server_grants::request(&w.t.ada, w.vault(), crate::server_grants::Trigger::Event);
+    eventually("the trust problem", || {
+        !w.t.d_ada.listener.trust.lock().unwrap().is_empty()
+    });
+    assert_eq!(server_log_len(&w), log);
+
+    // Reordered: the same entries with the `rule_remove` ahead of its
+    // `rule_add`, rule served live in the table.
+    let full = w.t.ada_core.stored_trust().unwrap().log;
+    assert_eq!(full.len(), 3);
+    let reordered = [full[0].clone(), full[2].clone(), full[1].clone()];
+    let vault = w.vault();
+    tamper(&w.t.h, move |conn| {
+        conn.execute(
+            "DELETE FROM vault_log WHERE vault_id = ?1",
+            rusqlite::params![vault],
+        )
+        .map_err(sql_err)?;
+        conn.execute(
+            "UPDATE vaults SET log_head_seq = NULL, log_head_hash = NULL WHERE id = ?1",
+            rusqlite::params![vault],
+        )
+        .map_err(sql_err)?;
+        // Raw rows: the server's own append check would refuse this order.
+        for (at, entry) in reordered.iter().enumerate() {
+            conn.execute(
+                "INSERT INTO vault_log (vault_id, seq, bytes, signer, kind, created_at)
+                 VALUES (?1, ?2, ?3, ?4, ?5, 1700000100)",
+                rusqlite::params![
+                    vault,
+                    i64::try_from(at).unwrap() + 1,
+                    entry.to_bytes().to_vec(),
+                    entry.signer(),
+                    entry.body().kind_name()
+                ],
+            )
+            .map_err(sql_err)?;
+        }
+        let last = reordered.last().unwrap();
+        conn.execute(
+            "UPDATE vaults SET log_head_seq = ?2, log_head_hash = ?3 WHERE id = ?1",
+            rusqlite::params![vault, 2_i64, last.hash().to_vec()],
+        )
+        .map_err(sql_err)?;
+        Ok(())
+    });
+    serve(&w, vec![row(&dana, Role::Editor, Scope::All, vec![rule])]);
+    let (log, pinned) = (server_log_len(&w), pins(&w, &[&dana]));
+    let err = w.t.m.fulfil_pending().unwrap_err();
+    assert!(
+        matches!(
+            err.kind(),
+            ErrorKind::MemberLogMismatch | ErrorKind::KeysMismatch | ErrorKind::KeyChanged
+        ),
+        "{err}"
+    );
+    assert_eq!(server_log_len(&w), log, "nothing was appended");
+    assert_eq!(pins(&w, &[&dana]), pinned);
+    assert_eq!(kind(w.t.m.list()), ErrorKind::MemberLogMismatch);
+}
+
+#[test]
+fn more_than_five_refusals_in_one_pass_give_five_notices_and_a_summary() {
+    let w = held();
+    let rule = w.add_rule("halo-ops", MemberRole::Editor, all());
+    let names = ["dana", "eli", "fay", "gil", "hal", "ivy", "jon"];
+    add_directory_users(&w, &["gil", "hal", "ivy", "jon"]);
+    let devices: Vec<_> = names.iter().map(|n| w.user(n)).collect();
+    let rows = devices
+        .iter()
+        .map(|(a, _)| row(a, Role::Viewer, Scope::All, vec![rule]))
+        .collect();
+    serve(&w, rows);
+    let accounts: Vec<&ServerAccount> = devices.iter().map(|(a, _)| a.as_ref()).collect();
+    let (log, pinned) = (server_log_len(&w), pins(&w, &accounts));
+    w.t.m.fulfil_pending().unwrap();
+    let notices = w.t.d_ada.listener.grants_refused.lock().unwrap().clone();
+    assert_eq!(notices.len(), 6, "{notices:?}");
+    assert!(notices[..5]
+        .iter()
+        .all(|(_, user, reason)| !user.is_empty() && reason == MORE_ACCESS));
+    assert_eq!(
+        (notices[5].1.as_str(), notices[5].2.as_str()),
+        ("", "…and 2 more group grants were refused.")
+    );
+    assert_eq!(server_log_len(&w), log);
+    assert_eq!(pins(&w, &accounts), pinned);
+    for name in names {
+        assert!(w.member(name).is_none());
+    }
+    // The same pass again says nothing new.
+    w.t.m.fulfil_pending().unwrap();
+    assert_eq!(w.t.d_ada.listener.grants_refused.lock().unwrap().len(), 6);
+}
+
+/// The server's own store can't even hold a Manager grant (and a log with a
+/// Manager rule doesn't replay), so a Manager claim can't be served from its
+/// database. The judge, given one as a hostile server's reply would carry it,
+/// refuses it with nothing signed or pinned.
+#[test]
+fn a_manager_role_claim_is_refused_by_the_judge() {
+    use halo_server_api::{Blob, PendingGrantOut};
+    let w = held();
+    let rule = w.add_rule("halo-ops", MemberRole::Editor, all());
+    let (dana, _d) = w.user("dana");
+    let keys = dana.keys_copy().unwrap().public();
+    let claim = |role, scope, rules: Vec<Uuid>| PendingGrantOut {
+        user_id: dana.user_id(),
+        username: "dana".into(),
+        public_x25519: Blob(keys.x25519.to_vec()),
+        public_ed25519: Blob(keys.ed25519.to_vec()),
+        role,
+        scope,
+        rule_ids: rules,
+    };
+    let fresh = w.t.m.refresh().unwrap();
+    let (log, pinned) = (server_log_len(&w), pins(&w, &[&dana]));
+    for rules in [vec![rule], vec![], vec![Uuid::new_v4()]] {
+        let verdict =
+            w.t.m
+                .judge(
+                    &fresh,
+                    &claim(
+                        halo_server_api::Role::Manager,
+                        halo_server_api::Scope::All,
+                        rules,
+                    ),
+                )
+                .unwrap();
+        assert!(
+            matches!(&verdict, crate::server_grants::Verdict::Refuse(_)),
+            "a Manager claim was not refused"
+        );
+    }
+    assert_eq!(pins(&w, &[&dana]), pinned, "no pin was written");
+    // The same claim at the Editor result the rule gives is let through.
+    let ok =
+        w.t.m
+            .judge(
+                &fresh,
+                &claim(
+                    halo_server_api::Role::Editor,
+                    halo_server_api::Scope::All,
+                    vec![rule],
+                ),
+            )
+            .unwrap();
+    assert!(matches!(
+        ok,
+        crate::server_grants::Verdict::Go {
+            role: Role::Editor,
+            ..
+        }
+    ));
+    assert_eq!(server_log_len(&w), log);
+}
diff --git a/crates/ffi/src/server_grants_tests.rs b/crates/ffi/src/server_grants_tests.rs
index 597844e887da77b0c160b2f4e426e96f23e38085..6276126a54630bfac1191bb07b9d588cf56de852 100644
--- a/crates/ffi/src/server_grants_tests.rs
+++ b/crates/ffi/src/server_grants_tests.rs
@@ -21,11 +21,11 @@ use crate::server_members_tests::{all, selected, trio, Trio};
 use crate::server_testing::{eventually, Device};
 use crate::{CredentialScope, KeyTrust, MemberInfo, MemberRole, ServerAccount, ServerSignIn};
 
-struct World {
-    t: Trio,
+pub(crate) struct World {
+    pub(crate) t: Trio,
     // Keeps the directory's server running.
     _ldap: LdapTestServer,
-    dir: Directory,
+    pub(crate) dir: Directory,
 }
 
 /// Waits until no pass is queued or running and none has started for 400 ms.
@@ -42,7 +42,7 @@ fn quiet(account: &ServerAccount, vault: Uuid) {
     });
 }
 
-fn world() -> World {
+pub(crate) fn world() -> World {
     let t = trio();
     t.ada.follow().pause_rotations(false);
     let dir = Directory::seeded(Profile::ActiveDirectory);
@@ -73,11 +73,11 @@ fn world() -> World {
 }
 
 impl World {
-    fn group(&self, name: &str) -> String {
+    pub(crate) fn group(&self, name: &str) -> String {
         format!("cn={name},ou=groups,{}", self.dir.base_dn())
     }
 
-    fn add_rule(&self, group: &str, role: MemberRole, scope: CredentialScope) -> Uuid {
+    pub(crate) fn add_rule(&self, group: &str, role: MemberRole, scope: CredentialScope) -> Uuid {
         let id = self
             .t
             .m
@@ -87,7 +87,7 @@ impl World {
     }
 
     /// A directory user signs in on a device of their own and sets up their keys.
-    fn user(&self, name: &str) -> (Arc<ServerAccount>, Device) {
+    pub(crate) fn user(&self, name: &str) -> (Arc<ServerAccount>, Device) {
         let device = Device::new(&format!("{name}'s Mac"));
         let account = device
             .registry
@@ -108,7 +108,7 @@ impl World {
         (account, device)
     }
 
-    fn member(&self, name: &str) -> Option<MemberInfo> {
+    pub(crate) fn member(&self, name: &str) -> Option<MemberInfo> {
         self.t
             .m
             .list()
@@ -118,20 +118,20 @@ impl World {
             .find(|m| m.username == name)
     }
 
-    fn wait_member(&self, name: &str) -> MemberInfo {
+    pub(crate) fn wait_member(&self, name: &str) -> MemberInfo {
         eventually(&format!("{name} to be a member"), || {
             self.member(name).is_some()
         });
         self.member(name).unwrap()
     }
 
-    fn state(&self) -> halo_vault_log::LogState {
+    pub(crate) fn state(&self) -> halo_vault_log::LogState {
         self.t.m.list().unwrap();
         let vault = self.t.ada_core.header_vault_id().unwrap();
         replay(vault, &self.t.ada_core.stored_trust().unwrap().log).unwrap()
     }
 
-    fn kinds(&self) -> Vec<&'static str> {
+    pub(crate) fn kinds(&self) -> Vec<&'static str> {
         self.t.m.list().unwrap();
         self.t
             .ada_core
@@ -143,7 +143,7 @@ impl World {
             .collect()
     }
 
-    fn sync(&self) {
+    pub(crate) fn sync(&self) {
         let done = self
             .t
             .h
@@ -153,12 +153,12 @@ impl World {
         assert!(matches!(done, RunResult::Finished(_)), "{done:?}");
     }
 
-    fn leave(&self, group: &str, user: &str) {
+    pub(crate) fn leave(&self, group: &str, user: &str) {
         let dn = self.dir.user(user).unwrap().dn;
         self.dir.remove_member(group, &dn);
     }
 
-    fn refused(&self) -> Vec<(String, String)> {
+    pub(crate) fn refused(&self) -> Vec<(String, String)> {
         self.t
             .d_ada
             .listener
@@ -170,7 +170,7 @@ impl World {
             .collect()
     }
 
-    fn vault(&self) -> Uuid {
+    pub(crate) fn vault(&self) -> Uuid {
         self.t.ada_core.header_vault_id().unwrap()
     }
 }
diff --git a/docs/superpowers/plans/2026-11-10-halo-ffi-ldap-swift-api.txt b/docs/superpowers/plans/2026-11-10-halo-ffi-ldap-swift-api.txt
new file mode 100644
index 0000000000000000000000000000000000000000..7635f609e0d1e4ac92e57f7194f6326e0d4169c8
--- /dev/null
+++ b/docs/superpowers/plans/2026-11-10-halo-ffi-ldap-swift-api.txt
@@ -0,0 +1,202 @@
+# Swift API added by the LDAP / Active Directory client FFI (slice 4, plan L3, tasks 1-5), on the final slice 3 API
+#   (see 2026-11-09-halo-ffi-shared-swift-api.txt for everything before it, and ...-server-swift-api.txt before that).
+# Generated: `cargo build --locked -p halo-ffi --lib` (debug host build), then
+#   `cargo run --locked -p halo-ffi --bin uniffi-bindgen -- generate --library target/debug/libhalo_ffi.dylib
+#   --language swift --out-dir <dir>` (the command scripts/build-xcframework.sh runs, on the release build),
+#   then grepped for the new declarations. Line numbers are those of that generated halo_ffi.swift (15412 lines).
+#   The set of additions was taken from the Rust diff of crates/ffi since the slice 3 chain and checked against the
+#   generated file.
+#
+# THE APP DOES NOT COMPILE until:
+#  1. app/Halo/Core/ServerStore.swift `ServerBridge` (a ServerAccountListener) gets the FOUR new REQUIRED listener
+#     methods: groupRulesRemovedByAdmin, groupGrantsProgress, groupGrantRefused, membersLeftGroups (the protocol has no
+#     default implementations; slice 3's five are membersChanged, rotationProgress, vaultTrustProblem, recordForbidden,
+#     membersRemovedByAdmin; with saveRefreshToken, statusChanged, vaultStatusChanged and vaultGone the listener now
+#     has THIRTEEN required methods).
+#  2. Every call of VaultRegistry.signInToServer(request:) handles its new return type ServerSignInOutcome (it used to
+#     return ServerSignedIn).
+#  3. Every exhaustive `switch` over ServerStatus handles the new case .directoryUnavailable(host:), every switch over
+#     ErrorKind handles .directoryUnavailable, and every ServerAccountInfo / MemberInfo memberwise construction (tests,
+#     previews, fixtures) passes the new `source` / `viaGroups` argument (a new last parameter in each).
+#
+# Not generated Swift: semantics the app relies on.
+# Threads and blocking
+# - signInToServer and enrolTotpOnServer block on the network (and the directory behind the server: a sign-in of a
+#   directory account asks the organisation's LDAP server, so it can take several seconds): background task only.
+# - VaultMembers.rules(), searchGroups(query:), addRule(...) and removeRule(ruleId:) block on the network like the other
+#   VaultMembers calls (they fetch and verify the member log first; rules() and searchGroups also ask the server).
+#   addRule with scope .none or .selected on an older vault whose credentials key is still derived runs the §6.3 key
+#   rotation on the CALLING thread first, exactly as add(...) does: never call it on the main thread. removeRule is
+#   a single signed entry (no rotation).
+# - Fulfilment of pending grants (below) runs on a thread of Halo's own, never on the caller's thread and never inside a
+#   listener callback. The four new listener methods arrive on Halo's own threads, with no lock held, like the
+#   existing ones: do not call blocking ServerAccount / VaultMembers / HaloCore methods inside them (hop to a Task).
+#   Callbacks for one vault are not ordered against callbacks of another.
+# Sign-in and enrolment (R11)
+# - VaultRegistry.signInToServer(request:) -> ServerSignInOutcome:
+#     .signedIn(signedIn:)      as before; the ServerSignedIn holds the account and the refresh token to store.
+#     .totpRequired             the account needs an authenticator code and none was sent: ask for it and call again
+#                               with ServerSignIn.totp set.
+#     .totpEnrolment(info:)     a DIRECTORY account that has no authenticator yet (the server requires a second factor
+#                               for directory accounts). Show info.secretBase32 / info.otpauthUri as a QR code and as
+#                               text, ask for the first code, then call enrolTotpOnServer. Nothing is stored yet.
+# - The enrolment flow: signInToServer(username, password, totp "") -> .totpEnrolment -> the person adds the secret to
+#   their authenticator app and types the first code -> enrolTotpOnServer(ServerTotpEnrolment(url:, token: info.token,
+#   totp:, deviceName:, platform:)) -> ServerSignedIn (the sign-in is complete; same as .signedIn).
+# - Username memory: ServerTotpEnrolment has NO username. The registry remembers, in memory only, which username and
+#   url each enrolment token was issued for (the last 8, 10 minutes, single use, only the token's hash kept), so the
+#   account that is created is the one that signed in. A token this registry did not issue (another launch, another
+#   url, already used) is refused with .signInFailed: start again from the sign-in form. An expired token at the
+#   server is also .signInFailed. Keep info.token and the secret only as long as the sheet is open; never log or store
+#   them (they are redacted in Rust debug output and zeroized there; Swift strings are the app's to clear).
+# - Directory down at sign-in or enrolment: ErrorKind .directoryUnavailable (retryable; "the server can't reach the
+#   organisation's directory"). The credentials were not rejected: offer "Try again", not "wrong password".
+#   A rejected directory password is .signInFailed as for any account.
+# Account source (R12)
+# - ServerAccountInfo.source: .local (a Halo account) or .directory (the organisation's directory checks the
+#   password). Existing stored accounts load as .local. For a .directory account HIDE "Change password":
+#   ServerAccount.changePassword throws .notAllowed ("Your password is managed by your organisation's directory.")
+#   without any network call, and the same text comes back when the server answers 409.
+# Statuses versus errors (R13)
+# - ServerStatus.directoryUnavailable(host:) ("Can't reach the directory") is a STATUS, not an error: the server is up
+#   but cannot check the directory when this device refreshes its session. The device stays signed in, keeps its
+#   refresh token, vaults keep working offline and edits keep queuing; Rust retries with the usual offline backoff
+#   and the status returns to .synced on the next successful refresh. Show a quiet banner, never a sign-in sheet.
+#   .signedOut is what the server's directory_disabled (an administrator turned the directory off) and user_disabled
+#   (the account was disabled or left the directory) produce: "Sign in again", queued edits kept.
+# - ErrorKind.directoryUnavailable is the ERROR form of the same condition, only for signInToServer and
+#   enrolTotpOnServer (and VaultMembers.searchGroups, which asks the directory through the server).
+# Group rules (R14)
+# - VaultMembers.rules() -> [GroupRuleInfo], sorted by group name: the rules the SIGNED log says are live, joined to
+#   the server's display data. The log is authoritative for the rule set, role and scope; the server only supplies
+#   matchingUsers (active directory users in the group now) and removedByAdmin. A rule the server flags removedByAdmin
+#   is shown as "removed by an administrator": a Manager's app signs its removal on opening the vault (see
+#   groupRulesRemovedByAdmin below).
+# - searchGroups(query:) -> [DirectoryGroupInfo] (dn, name): groups whose name starts with the query; "" lists the
+#   first ones (at most 50). Throws .notAllowed for someone who manages no vault, and an error when the server has no
+#   directory or can't reach it (.directoryUnavailable).
+# - addRule(groupDn:groupName:role:scope:) -> String (the rule id). Managers only (.notAllowed). role must be
+#   .viewer or .editor: .manager is .invalid (a rule never makes a Manager; add Managers by hand). scope .all, .none or
+#   .selected(credentialIds:). Takes the group from searchGroups (dn and name as returned). removeRule(ruleId:) signs
+#   the removal; members the rule admitted stay until the server finds they match no live rule, then the normal
+#   departure (below) applies.
+# - MemberInfo.viaGroups: the names of the groups whose rules keep this membership; EMPTY means added by hand.
+#   A member can have both; a member with viaGroups is rule-managed: editing them by hand is refused, and their
+#   access follows the groups. Show "via halo-ops, halo-users".
+# Fulfilment of pending grants (R15): what Halo does by itself
+# - A directory user a rule admits has no keys sealed to them until a Manager's app signs the add (or a change when
+#   their result moved). The server only lists them. A Manager's DEVICE does it, automatically, with the vault unlocked:
+#   on the server's pending_grants event, on unlock, after a pull of a vault with rules, when the stream reconnects,
+#   and after a rotation. At most one pass per vault at a time; bursts collapse into one pass. Several Manager devices
+#   may race: one wins, the others skip silently (not an error).
+# - For every pending grant the device checks the SIGNED log, not the server's word: the person's keys against their
+#   pin (first sight pins; a changed key refuses); every cited rule is live in the log; role and scope are exactly
+#   the strongest result of those rules; never a Manager; a member already there must be rule-managed and not a
+#   Manager; and for a .selected scope this device must be able to open every credential the rule names. Then it
+#   seals the vault key (and the credentials key, or the selected credential keys), signs an add (a change for an
+#   existing member) naming exactly those rules, and posts it. A log conflict is refetched and retried (bounded).
+# - Narrowing: a person whose scope narrows is removed (rotated out) and added again with the narrower scope after
+#   the rotation; a role-only narrowing is a change. A person who leaves all groups is removed by the rotation
+#   (see membersLeftGroups). Rotation follows the slice 3 rules.
+# - THE ACCEPTED TRUST LIMIT (spec 5.6). The server decides who is IN a directory group: a malicious or compromised
+#   server can name a person the device has never seen as matching a live rule, and the device (which cannot ask the
+#   directory) will grant that person exactly what the rule gives. The cap is hard: never more than the cited live
+#   rule results give (never wider scope, never a higher role), never a Manager, only rules in the signed log, never a
+#   change to someone added by hand, never keys different from the pinned ones. Nothing the server serves can make
+#   anyone a Manager or widen a rule. Managers who need more assurance verify fingerprints (a new directory member
+#   shows KeyTrust.new until compared) and keep rules narrow (.selected, Viewer). The app should show directory
+#   members' "via group" and trust prominently; do not describe the directory as a cryptographic guarantee.
+# - Refusals (groupGrantRefused reasons; the client's own texts):
+#     "It names group rules this vault doesn't have."
+#     "It would make someone a Manager."
+#     "It asks for more access than the vault's group rules give."
+#     "The server's keys for that person can't be used."
+#     "That person's key changed."
+#     "A credential in this rule can't be opened on this device."   (a Manager edits the rule or opens the vault where it can)
+#     "The server refused this grant."                              (the server's own check said no)
+#     "Halo couldn't sign this grant."
+#   A Selected rule naming a credential this device has not pulled yet is not a refusal: the grant is retried
+#   silently at the next pass, and "can't be opened" is only reported once the vault is synced.
+#   Nothing is signed or pinned for a refused grant. A refusal is announced once per (person, reason) while it stays
+#   pending, at most FIVE per pass; beyond that ONE more call arrives with username "" and a reason like
+#   "...and 2 more group grants were refused." (render it as a line without a name).
+#   A log the device can't verify while fulfilling (rolled back, forked, a rule_remove dropped) is not a refusal: it is
+#   reported as vaultTrustProblem like any following failure.
+# Departure by the directory (R16)
+# - A member whose last matching rule stops matching (they left the group or the directory) is cut off by the SERVER
+#   (admin_removed with reason directory). A Manager's device rotates them out exactly like a slice 3 departure; the
+#   only difference is which listener method reports it: membersLeftGroups instead of membersRemovedByAdmin. The
+#   member's own device gets vaultGone. MemberInfo.departed is true meanwhile.
+# Listener (ServerAccountListener; the four new REQUIRED methods, all on Manager devices)
+# - groupRulesRemovedByAdmin(entryId:groupNames:): this device signed rule_remove for rules the server reported as
+#   deleted by an administrator (on opening the vault as a Manager; best effort; once with at least one). It is
+#   signed on the server's word and bounded to REMOVING rules, which can never give anyone access. Notice: "The rule
+#   for <group> was removed by the server administrator". Reload rules().
+# - groupGrantsProgress(entryId:adding:): adding = people still to add, counting down, then 0 when the pass is done.
+#   "Adding N people from directory groups". It may arrive with 0 even if the pass did nothing visible.
+# - groupGrantRefused(entryId:username:reason:): see Refusals. Show a dismissible notice per call; reload list().
+# - membersLeftGroups(entryId:usernames:): the rotation signed the removal of members the directory cut off. Notice:
+#   "dana left the groups that gave access". It comes from the rotation that signs the removal, after it landed (the rotation's own
+#   rotationProgress and membersChanged are as in slice 3).
+# - membersChanged(entryId:) also fires on a Manager's device after fulfilment posted something, and on every member's
+#   device when a grant lands: reload list() (the new member shows viaGroups) and access().
+# Errors (HaloError kinds), by call
+# - signInToServer / enrolTotpOnServer: .signInFailed (bad credentials, expired or unknown enrolment token),
+#   .directoryUnavailable (directory unreachable), .signedOut (account or directory disabled), .serverUnreachable.
+# - changePassword on a directory account: .notAllowed (no network call).
+# - addRule: .notAllowed (not a Manager), .invalid (role .manager, unknown credential id, over-long group name or dn),
+#   plus the §6.3 rotation's errors. removeRule: .notAllowed, .notFound only for text that is not a
+#   UUID; a well-formed id the log doesn't hold (already removed, e.g. by another Manager) succeeds as a no-op.
+# - rules(): the usual vault-open errors (.keyChanged, .memberLogMismatch, .keysMismatch, .serverUnreachable).
+# What the app MUST change to compile and to be correct
+# - Implement the four listener methods (above). Handle the ServerSignInOutcome and the new ServerStatus and ErrorKind
+#   cases. Add `source` and `viaGroups` to anything that constructs ServerAccountInfo / MemberInfo.
+# - Sign-in sheet: the TOTP step (.totpRequired) and the enrolment sheet (.totpEnrolment: QR + text + code field).
+# - Settings: hide Change password for .directory accounts; show a "Can't reach the directory" status line.
+# - Members screen: a "Groups" section (rules(), add via searchGroups + role Viewer/Editor + scope, remove), "via
+#   <groups>" on directory members, and the notices for refusals, progress and departures.
+#
+# ServerAccountListener (foreign protocol; implement in Swift; four new REQUIRED methods, after membersRemovedByAdmin):
+3042: public protocol ServerAccountListener: AnyObject, Sendable {
+3112:     func groupRulesRemovedByAdmin(entryId: String, groupNames: [String])
+3120:     func groupGrantsProgress(entryId: String, adding: UInt32)
+3129:     func groupGrantRefused(entryId: String, username: String, reason: String)
+3137:     func membersLeftGroups(entryId: String, usernames: [String])
+# (ServerAccountListenerImpl, the Rust-side proxy class, gains the same four at 3335, 3351, 3368, 3385.)
+#
+# VaultRegistry (existing class; one signature CHANGED, one added):
+5492:     func signInToServer(request: ServerSignIn) throws  -> ServerSignInOutcome      (was -> ServerSignedIn)
+5463:     func enrolTotpOnServer(request: ServerTotpEnrolment) throws  -> ServerSignedIn   (new)
+5807: open func signInToServer(request: ServerSignIn)throws  -> ServerSignInOutcome  {
+5748: open func enrolTotpOnServer(request: ServerTotpEnrolment)throws  -> ServerSignedIn  {
+#
+# VaultMembers (existing object; four methods added to the protocol at 4931 and the class):
+5025:     func rules() throws  -> [GroupRuleInfo]
+5033:     func searchGroups(query: String) throws  -> [DirectoryGroupInfo]
+5013:     func addRule(groupDn: String, groupName: String, role: MemberRole, scope: CredentialScope) throws  -> String
+5019:     func removeRule(ruleId: String) throws
+5298: open func rules()throws  -> [GroupRuleInfo]
+5313: open func searchGroups(query: String)throws  -> [DirectoryGroupInfo]
+5268: open func addRule(groupDn: String, groupName: String, role: MemberRole, scope: CredentialScope)throws  -> String
+5285: open func removeRule(ruleId: String)throws
+#
+# Records (new unless marked changed):
+6530: public struct DirectoryGroupInfo: Equatable, Hashable { dn: String; name: String }
+6953: public struct GroupRuleInfo: Equatable, Hashable { ruleId: String; groupDn: String; groupName: String;
+          role: MemberRole; scope: CredentialScope; matchingUsers: UInt32; removedByAdmin: Bool }
+7456: public struct MemberInfo: Equatable, Hashable { ...slice 3 fields...; viaGroups: [String] }   (CHANGED: one field appended;
+          the memberwise init gains it last)
+8273: public struct ServerAccountInfo: Equatable, Hashable { ...slice 2 fields...; source: AccountSource }   (CHANGED: one field
+          appended; the memberwise init gains it last)
+8781: public struct ServerTotpEnrolment: Equatable, Hashable { url: String; token: String; totp: String;
+          deviceName: String; platform: String }
+9212: public struct TotpEnrolmentInfo: Equatable, Hashable { token: String; secretBase32: String; otpauthUri: String }
+#
+# Enums:
+9596: public enum AccountSource: Equatable, Hashable { case local; case directory }
+12624: public enum ServerSignInOutcome { case signedIn(signedIn: ServerSignedIn); case totpRequired;
+          case totpEnrolment(info: TotpEnrolmentInfo) }          (not Equatable: ServerSignedIn is not)
+12713: public enum ServerStatus: Equatable, Hashable { ... ; case directoryUnavailable(host: String) }   (CHANGED: new case at 12731,
+          after .signedOut and before .updateRequired)
+10292: public enum ErrorKind: Equatable, Hashable { ... ; case directoryUnavailable }   (CHANGED: new case at 10345, after
+          .signedOut and before .updateRequired)
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
test(ffi): add lying-server and end-to-end tests for group grants, and the Swift API record

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````

### Task 6: fix: let a wrong code retry TOTP enrolment instead of spending it

**Draft commit:** `05f60ff` (the tree this task must reproduce outside `docs/`).

**Files:**
- Modify `crates/ffi/src/directory_e2e.rs`
- Modify `crates/ffi/src/server_account.rs`
- Modify `crates/server/src/db.rs`
- Modify `crates/server/src/signin.rs`
- Modify `crates/server/src/store/directory.rs`
- Modify `crates/server/src/store/mod.rs`
- Modify `crates/server/src/testing.rs`
- Modify `crates/server/src/web/setup.rs`
- Modify `crates/server/tests/api_directory_signin.rs`
- Modify `docs/superpowers/plans/2026-11-10-halo-ffi-ldap-swift-api.txt`

**Interfaces:**
- Migration v6 (`totp_enrolments.wrong_codes`); store `find_enrolment`, `delete_enrolment`, `record_wrong_enrolment_code`, `ENROLMENT_MAX_WRONG_CODES` (5); `TestServer::{pause, resume}`.
- A wrong code answers `invalid_credentials` and keeps the token (the web admin re-renders "That code didn't work. Try again."); the client keeps its memory of the token on a wrong code or a network failure and says "That code didn't work. Check the time on your device and try again."

**Tests:** Wrong then right code; five wrong codes spend it; wrong codes count against the address throttle; two right codes make one device; expiry; the web admin retry; client retry after a wrong code and after the server was unreachable; the expiry message forgets the token.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/ffi/src/directory_e2e.rs b/crates/ffi/src/directory_e2e.rs
index afd0df3c4be2e9d60a991e6643453534f3cf2848..fc4c26862847aa98a4c59c67eed3c4e7f2ca6d94 100644
--- a/crates/ffi/src/directory_e2e.rs
+++ b/crates/ffi/src/directory_e2e.rs
@@ -579,3 +579,97 @@ fn a_directory_user_is_granted_syncs_both_ways_and_is_rotated_out_when_the_group
     assert!(t.d_ada.listener.trust.lock().unwrap().is_empty());
     assert!(phone.listener.trust.lock().unwrap().is_empty());
 }
+
+#[test]
+fn a_wrong_code_keeps_the_enrolment_so_the_same_token_can_be_retried() {
+    let e = env(true);
+    let mac = Device::new("Mac");
+    let info = enrolment_info(
+        mac.registry
+            .clone()
+            .sign_in_to_server(dana_form(&e.h, ""))
+            .unwrap(),
+    );
+    let mut bad = enrolment(&e.h, &info);
+    bad.totp = format!("{:06}", (bad.totp.parse::<u32>().unwrap() + 3) % 1_000_000);
+    let err = mac.registry.clone().enrol_totp_on_server(bad).unwrap_err();
+    assert_eq!(err.kind(), ErrorKind::SignInFailed);
+    assert_eq!(
+        err.to_string(),
+        "That code didn't work. Check the time on your device and try again."
+    );
+    let signed = mac
+        .registry
+        .clone()
+        .enrol_totp_on_server(enrolment(&e.h, &info))
+        .unwrap();
+    assert_eq!(signed.account.info().username, "dana");
+    // Spent now: a third try is the expiry message and the entry is gone.
+    let err = mac
+        .registry
+        .clone()
+        .enrol_totp_on_server(enrolment(&e.h, &info))
+        .unwrap_err();
+    assert_eq!(
+        err.to_string(),
+        "The authenticator setup expired. Sign in again to start over."
+    );
+}
+
+#[test]
+fn a_network_failure_keeps_the_enrolment_until_the_server_is_back() {
+    let mut e = env(true);
+    let mac = Device::new("Mac");
+    let info = enrolment_info(
+        mac.registry
+            .clone()
+            .sign_in_to_server(dana_form(&e.h, ""))
+            .unwrap(),
+    );
+    let request = enrolment(&e.h, &info);
+    e.h.rt.block_on(e.h.server.pause());
+    let err = mac
+        .registry
+        .clone()
+        .enrol_totp_on_server(request.clone())
+        .unwrap_err();
+    assert_eq!(err.kind(), ErrorKind::ServerUnreachable);
+    e.h.rt.block_on(e.h.server.resume());
+    let signed = mac.registry.clone().enrol_totp_on_server(request).unwrap();
+    assert_eq!(signed.account.info().username, "dana");
+}
+
+#[test]
+fn an_expired_enrolment_gives_the_expiry_message_and_is_forgotten() {
+    let mut e = env(true);
+    let mac = Device::new("Mac");
+    let info = enrolment_info(
+        mac.registry
+            .clone()
+            .sign_in_to_server(dana_form(&e.h, ""))
+            .unwrap(),
+    );
+    // The server's clock passes the token's life; this registry's doesn't.
+    e.h.server.clock.advance(601);
+    let err = mac
+        .registry
+        .clone()
+        .enrol_totp_on_server(enrolment(&e.h, &info))
+        .unwrap_err();
+    assert_eq!(
+        err.to_string(),
+        "The authenticator setup expired. Sign in again to start over."
+    );
+    // Forgotten locally: the next try never reaches the server, so with the
+    // server stopped it is still the expiry message, not "can't reach".
+    e.h.rt.block_on(e.h.server.pause());
+    let err = mac
+        .registry
+        .clone()
+        .enrol_totp_on_server(enrolment(&e.h, &info))
+        .unwrap_err();
+    assert_eq!(
+        err.to_string(),
+        "The authenticator setup expired. Sign in again to start over."
+    );
+}
diff --git a/crates/ffi/src/server_account.rs b/crates/ffi/src/server_account.rs
index e5671777cee45e29fe3e3abfc2db6984e68c9754..a4361755e9e5c775e9522c27cb2936c298cd89af 100644
--- a/crates/ffi/src/server_account.rs
+++ b/crates/ffi/src/server_account.rs
@@ -480,6 +480,30 @@ fn enrolment_expired() -> HaloError {
     )
 }
 
+fn wrong_enrolment_code() -> HaloError {
+    HaloError::new(
+        ErrorKind::SignInFailed,
+        "That code didn't work. Check the time on your device and try again.",
+        true,
+    )
+}
+
+/// Whether the server's enrolment token is still good after this failure:
+/// a wrong code, or the server couldn't be reached or answered unusably.
+fn enrolment_survives(e: &ClientError) -> bool {
+    match e {
+        ClientError::Api { error, .. } => matches!(
+            error.code,
+            ErrorCode::InvalidCredentials | ErrorCode::Throttled | ErrorCode::DirectoryUnavailable
+        ),
+        ClientError::Unreachable(_)
+        | ClientError::DirectoryUnavailable
+        | ClientError::Certificate(_)
+        | ClientError::Protocol(_) => true,
+        _ => false,
+    }
+}
+
 pub(crate) fn from_client(e: ClientError, host: &str) -> HaloError {
     use ErrorKind as K;
     match e {
@@ -1734,16 +1758,24 @@ impl Accounts {
     }
 
     /// The username the token was issued to, if this registry issued it for
-    /// `url` and it's still fresh. Single use: the entry is removed.
-    fn take_enrolment(&mut self, token: &str, url: &str) -> Option<String> {
+    /// `url` and it's still fresh. The entry stays: a wrong code or a network
+    /// failure leaves the server's token usable, so call `forget_enrolment`
+    /// once the token is spent.
+    fn find_enrolment(&mut self, token: &str, url: &str) -> Option<String> {
         self.enrolments
             .retain(|e| e.issued.elapsed() < ENROLMENT_LIFETIME);
         let hash = hash_token(token);
-        let at = self
-            .enrolments
+        self.enrolments
             .iter()
-            .position(|e| e.token_hash == hash && e.url == url)?;
-        Some(self.enrolments.remove(at).username.clone())
+            .find(|e| e.token_hash == hash && e.url == url)
+            .map(|e| e.username.clone())
+    }
+
+    /// Drops the remembered enrolment (spent or expired on the server).
+    fn forget_enrolment(&mut self, token: &str, url: &str) {
+        let hash = hash_token(token);
+        self.enrolments
+            .retain(|e| !(e.token_hash == hash && e.url == url));
     }
 }
 
@@ -1914,10 +1946,10 @@ impl VaultRegistry {
         let url = ServerUrl::parse(&request.url).map_err(|e| HaloError::invalid(&e.to_string()))?;
         // Only a token this registry issued for this server is sent: the
         // reply names no user, so the username comes from that sign-in. The
-        // token is single use here as on the server.
-        let username = self
-            .accounts()?
-            .take_enrolment(&request.token, &url.to_string());
+        // entry is kept until the server says the token is spent: a wrong
+        // code or a network failure leaves it usable.
+        let url_text = url.to_string();
+        let username = self.accounts()?.find_enrolment(&request.token, &url_text);
         let mut request = request;
         let Some(username) = username else {
             request.token.zeroize();
@@ -1934,10 +1966,29 @@ impl VaultRegistry {
             },
         };
         request.totp.zeroize();
-        let result = block_on(api.enrol_totp(&wire))?;
+        let result = block_on(api.enrol_totp(&wire));
+        let keep = match &result {
+            Err(_) => true,
+            Ok(Ok(_)) => false,
+            Ok(Err(e)) => enrolment_survives(e),
+        };
+        // Forget before zeroizing (it hashes the token), and zeroize even if
+        // the account list can't be read.
+        let forgotten = if keep {
+            Ok(())
+        } else {
+            self.accounts()
+                .map(|mut accounts| accounts.forget_enrolment(&wire.enrolment_token, &url_text))
+        };
         wire.enrolment_token.zeroize();
         wire.totp.zeroize();
-        let resp = result.map_err(|e| from_client(e, url.host()))?;
+        forgotten?;
+        let resp = result?.map_err(|e| match e {
+            ClientError::Api { ref error, .. } if error.code == ErrorCode::InvalidCredentials => {
+                wrong_enrolment_code()
+            }
+            e => from_client(e, url.host()),
+        })?;
         self.finish_sign_in(api, &url, &username, resp)
     }
 
diff --git a/crates/server/src/db.rs b/crates/server/src/db.rs
index 331ebd2fed11d21f4081a6036a6786119f7d0a97..d10dd6d0751cdefe4f98a4d7c441d255fe4eec52 100644
--- a/crates/server/src/db.rs
+++ b/crates/server/src/db.rs
@@ -282,6 +282,10 @@ pub const MIGRATIONS: &[&str] = &[
         PRIMARY KEY (vault_id, user_id)
     );
     "#,
+    // v6: wrong codes an in-app TOTP enrolment has survived.
+    r#"
+    ALTER TABLE totp_enrolments ADD COLUMN wrong_codes INTEGER NOT NULL DEFAULT 0;
+    "#,
 ];
 
 /// Opens a connection with the server's pragmas (WAL, foreign keys, busy wait).
diff --git a/crates/server/src/signin.rs b/crates/server/src/signin.rs
index c126089e6057227341fc3e2ad6ef9af3f8c9a483..974b621ed35e50285663542f7e0e9422eed43f80 100644
--- a/crates/server/src/signin.rs
+++ b/crates/server/src/signin.rs
@@ -539,13 +539,14 @@ pub async fn check_sign_in(
 
 /// Finishes an in-app enrolment (`POST /auth/signin/enrol`, the web
 /// enrolment page): takes the single-use token, checks `code` against its
-/// secret and stores secret and step. The caller has checked the `ip:`
+/// secret and stores secret and step. A right code spends the token. The caller has checked the `ip:`
 /// throttle. `Ok(None)` is an expired or used token, or one that can no
 /// longer be honoured: the account isn't a directory account, the directory
 /// is off, or it already has a TOTP secret (which is never overwritten). A
-/// wrong or empty code is [`SignInCheck::WrongCredentials`] (the token is
-/// used up either way, so the user signs in again) and counts against `ip:`
-/// only. The account must still be enabled.
+/// wrong or empty code is [`SignInCheck::WrongCredentials`]: the token
+/// stays usable for the person to retype, up to
+/// [`store::ENROLMENT_MAX_WRONG_CODES`] wrong codes (the last spends it, and
+/// the next try is `Ok(None)`). It counts against `ip:` only. The account must still be enabled.
 ///
 /// With `admin_only` a non-admin gets `Ok(Some(SignInCheck::Ok(..)))` with
 /// nothing stored and the token left unused (the web admin refuses them).
@@ -565,7 +566,7 @@ pub async fn complete_enrolment(
         .db()
         .run(move |conn| -> Result<Option<SignInCheck>, StoreError> {
             let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
-            let Some((user_id, secret)) = store::take_enrolment(&tx, &hash, now)? else {
+            let Some((user_id, secret)) = store::find_enrolment(&tx, &hash, now)? else {
                 tx.commit()?;
                 return Ok(None);
             };
@@ -573,6 +574,7 @@ pub async fn complete_enrolment(
                 directory_on && u.user.source == AccountSource::Ldap && u.totp_secret.is_none()
             });
             let Some(user) = usable else {
+                store::delete_enrolment(&tx, &hash)?;
                 tx.commit()?;
                 return Ok(None);
             };
@@ -580,15 +582,22 @@ pub async fn complete_enrolment(
                 // Dropped, not committed: the token stays usable.
                 return Ok(Some(SignInCheck::Ok(Box::new(user))));
             }
+            // The check and the delete share this write transaction, so of
+            // two requests with the right code only one gets here.
             let check = match check_totp(Some(&secret), None, &code, now) {
                 TotpCheck::Ok(step) if !user.user.disabled => {
+                    store::delete_enrolment(&tx, &hash)?;
                     store::set_totp_secret(&tx, user_id, &secret, Some(step))?;
                     let enrolled = store::user_secrets(&tx, user_id)?
                         .ok_or(StoreError::Corrupt("enrolled user"))?;
                     SignInCheck::Ok(Box::new(enrolled))
                 }
-                TotpCheck::Ok(_) => SignInCheck::Disabled,
+                TotpCheck::Ok(_) => {
+                    store::delete_enrolment(&tx, &hash)?;
+                    SignInCheck::Disabled
+                }
                 TotpCheck::Missing | TotpCheck::Wrong => {
+                    store::record_wrong_enrolment_code(&tx, &hash)?;
                     fail_key(&tx, &ip, SIGN_IN_BACKOFF, now)?;
                     SignInCheck::WrongCredentials
                 }
diff --git a/crates/server/src/store/directory.rs b/crates/server/src/store/directory.rs
index d4c868539b3ce7467a421c11487e3a306d167f57..c7db91cba58e3f72c136c39207c51bad0918cd33 100644
--- a/crates/server/src/store/directory.rs
+++ b/crates/server/src/store/directory.rs
@@ -163,10 +163,18 @@ pub fn pending_enrolment_secret(
         .optional()?)
 }
 
-/// Consumes an enrolment (single use: a wrong code afterwards starts over):
-/// `(user id, secret)` if the token is known and not expired. An expired row
-/// is deleted and reported as `None`.
-pub fn take_enrolment(
+/// How many wrong codes an enrolment token survives; the last one spends it.
+/// A convenience for typos, not a security limit: whoever holds the token
+/// was handed its secret and can compute the code. Guessing is bounded by
+/// the `ip:` throttle and by needing the directory password for each token.
+pub const ENROLMENT_MAX_WRONG_CODES: i64 = 5;
+
+/// The `(user id, secret)` of the enrolment `hash` names, if it is known and
+/// not expired at `now`. An expired row is deleted and reported as `None`.
+/// Doesn't consume it: call inside a write transaction together with
+/// [`delete_enrolment`] or [`record_wrong_enrolment_code`], so that of two
+/// racing requests only one can win.
+pub fn find_enrolment(
     conn: &Connection,
     hash: &TokenHash,
     now: i64,
@@ -181,12 +189,38 @@ pub fn take_enrolment(
     let Some((user, secret, expires_at)) = row else {
         return Ok(None);
     };
-    // Delete first: of two racing takers only one deletes the row.
-    let deleted = conn.execute(
+    if now < expires_at {
+        Ok(Some((user, secret)))
+    } else {
+        delete_enrolment(conn, hash)?;
+        Ok(None)
+    }
+}
+
+/// Spends the enrolment. True if the row existed.
+pub fn delete_enrolment(conn: &Connection, hash: &TokenHash) -> Result<bool, StoreError> {
+    Ok(conn.execute(
         "DELETE FROM totp_enrolments WHERE token_hash = ?1",
         [hash.as_bytes()],
+    )? == 1)
+}
+
+/// Counts a wrong code against the enrolment; the
+/// [`ENROLMENT_MAX_WRONG_CODES`]th deletes it. Returns whether the token is
+/// still alive afterwards.
+pub fn record_wrong_enrolment_code(
+    conn: &Connection,
+    hash: &TokenHash,
+) -> Result<bool, StoreError> {
+    conn.execute(
+        "UPDATE totp_enrolments SET wrong_codes = wrong_codes + 1 WHERE token_hash = ?1",
+        [hash.as_bytes()],
+    )?;
+    let deleted = conn.execute(
+        "DELETE FROM totp_enrolments WHERE token_hash = ?1 AND wrong_codes >= ?2",
+        params![hash.as_bytes(), ENROLMENT_MAX_WRONG_CODES],
     )?;
-    Ok((deleted == 1 && now < expires_at).then_some((user, secret)))
+    Ok(deleted == 0)
 }
 
 // ---- sync status ----
@@ -543,6 +577,32 @@ mod tests {
     use crate::store::{create_vault, delete_user, test_conn};
     use halo_server_auth::hash_token;
 
+    /// Find and spend, as a right code does.
+    fn take_enrolment(
+        conn: &Connection,
+        hash: &TokenHash,
+        now: i64,
+    ) -> Result<Option<(Uuid, Vec<u8>)>, StoreError> {
+        let found = find_enrolment(conn, hash, now)?;
+        if found.is_some() {
+            delete_enrolment(conn, hash)?;
+        }
+        Ok(found)
+    }
+
+    #[test]
+    fn the_fifth_wrong_code_spends_an_enrolment() {
+        let conn = test_conn();
+        let ada = user_with_keys(&conn, "ada");
+        let t = create_enrolment(&conn, ada, &[1; 20], 100).unwrap();
+        for _ in 1..ENROLMENT_MAX_WRONG_CODES {
+            assert!(record_wrong_enrolment_code(&conn, &t.hash).unwrap());
+            assert!(find_enrolment(&conn, &t.hash, 101).unwrap().is_some());
+        }
+        assert!(!record_wrong_enrolment_code(&conn, &t.hash).unwrap());
+        assert!(find_enrolment(&conn, &t.hash, 101).unwrap().is_none());
+    }
+
     fn rule(n: u128, dn: &str, role: Role, scope: Scope) -> Rule {
         Rule {
             id: Uuid::from_u128(n),
diff --git a/crates/server/src/store/mod.rs b/crates/server/src/store/mod.rs
index 1ba0415b0399e26a0f86f6104277938a639ab2fc..5732f74ae8c1c4fbb6253cc9e0b9fb4f01ff0f5e 100644
--- a/crates/server/src/store/mod.rs
+++ b/crates/server/src/store/mod.rs
@@ -32,11 +32,11 @@ pub use devices::{
 };
 pub use directory::{
     add_exclusion, admin_remove_rule, all_rules, count_active_users_in_group, create_enrolment,
-    delete_exclusion, delete_pending_grant, exclusions, get_sync_status, insert_rule,
-    pending_enrolment_secret, pending_grants, put_sync_status, put_user_groups, remove_rule,
-    replace_pending_grants, take_enrolment, user_groups, users_in_group, vault_rules,
-    vaults_with_rule_activity, PendingGrantRow, RuleRow, SyncCounts, SyncOutcome, SyncStatus,
-    ENROLMENT_TTL_SECS,
+    delete_enrolment, delete_exclusion, delete_pending_grant, exclusions, find_enrolment,
+    get_sync_status, insert_rule, pending_enrolment_secret, pending_grants, put_sync_status,
+    put_user_groups, record_wrong_enrolment_code, remove_rule, replace_pending_grants, user_groups,
+    users_in_group, vault_rules, vaults_with_rule_activity, PendingGrantRow, RuleRow, SyncCounts,
+    SyncOutcome, SyncStatus, ENROLMENT_MAX_WRONG_CODES, ENROLMENT_TTL_SECS,
 };
 pub use invites::{create_invite, delete_invites_for, find_invite, mark_invite_used, Invite};
 pub use keys::{get_key_pair, insert_key_pair, update_passphrase_wrap, StoredKeyPair};
diff --git a/crates/server/src/testing.rs b/crates/server/src/testing.rs
index 41b955419228409d2f5bfc41ba3383f3640c355b..5c64b4c6f0fb1f0e2f1caa9adde3bd7abf6fc01f 100644
--- a/crates/server/src/testing.rs
+++ b/crates/server/src/testing.rs
@@ -41,6 +41,7 @@ pub struct TestServer {
     dir: tempfile::TempDir,
     shutdown: Option<oneshot::Sender<()>>,
     task: Option<JoinHandle<std::io::Result<()>>>,
+    app: axum::Router,
 }
 
 impl TestServer {
@@ -92,7 +93,7 @@ impl TestServer {
         let addr = listener.local_addr().expect("addr");
         let (tx, rx) = oneshot::channel();
         let app = api::app_with(state.clone(), web::router());
-        let task = tokio::spawn(serve::serve_on(listener, app, async {
+        let task = tokio::spawn(serve::serve_on(listener, app.clone(), async {
             let _ = rx.await;
         }));
         TestServer {
@@ -102,9 +103,38 @@ impl TestServer {
             dir,
             shutdown: Some(tx),
             task: Some(task),
+            app,
         }
     }
 
+    /// Stops answering (connections are refused) but keeps the state, so
+    /// [`TestServer::resume`] brings the same server back on the same address.
+    pub async fn pause(&mut self) {
+        if let Some(tx) = self.shutdown.take() {
+            let _ = tx.send(());
+        }
+        if let Some(task) = self.task.take() {
+            task.abort();
+            let _ = task.await;
+        }
+    }
+
+    /// Answers again on the address it had before [`TestServer::pause`].
+    pub async fn resume(&mut self) {
+        let listener = tokio::net::TcpListener::bind(self.addr)
+            .await
+            .expect("rebind");
+        let (tx, rx) = oneshot::channel();
+        self.task = Some(tokio::spawn(serve::serve_on(
+            listener,
+            self.app.clone(),
+            async {
+                let _ = rx.await;
+            },
+        )));
+        self.shutdown = Some(tx);
+    }
+
     /// `http://127.0.0.1:<port>`.
     pub fn url(&self) -> String {
         format!("http://{}", self.addr)
diff --git a/crates/server/src/web/setup.rs b/crates/server/src/web/setup.rs
index d8df5e54b5cc47f4e992800f9961c1608718c409..f9e15ce8861c432888fca8271e44ce8f5a0ff91f 100644
--- a/crates/server/src/web/setup.rs
+++ b/crates/server/src/web/setup.rs
@@ -14,6 +14,7 @@ use super::{error_status, error_text, message_page, render};
 use crate::admin::{self, AdminError, SetupTarget};
 use crate::api::extract::ClientIp;
 use crate::signin::{self, SignInCheck};
+use crate::store;
 use crate::{AppState, StoreError};
 
 /// A 303 to `to`, with an optional `Set-Cookie`.
@@ -175,8 +176,8 @@ pub struct EnrolForm {
 }
 
 /// `POST /admin/signin/enrol`: the code that proves the new authenticator;
-/// completes the sign-in. The token is single use, so a wrong code sends the
-/// admin back to the sign-in page.
+/// completes the sign-in. A wrong code re-renders this page while the token
+/// lives (five wrong codes spend it, then the admin signs in again).
 pub async fn signin_enrol(
     State(state): State<AppState>,
     ClientIp(ip): ClientIp,
@@ -215,10 +216,42 @@ pub async fn signin_enrol(
         Ok(Some(SignInCheck::Disabled)) => {
             again(StatusCode::FORBIDDEN, "This account is disabled.")
         }
-        Ok(Some(_)) => again(
-            StatusCode::UNAUTHORIZED,
-            "That code is wrong. Sign in again to get a new key.",
-        ),
+        Ok(Some(_)) => {
+            // A wrong code leaves the token alive (up to five times): show
+            // the same page and key again. The token is only in the POST body.
+            let hash = halo_server_auth::hash_token(&form.token);
+            let now = state.now();
+            let live = state
+                .db()
+                .run(move |conn| -> Result<_, StoreError> {
+                    let Some((user_id, secret)) = store::find_enrolment(conn, &hash, now)? else {
+                        return Ok(None);
+                    };
+                    Ok(store::user_secrets(conn, user_id)?
+                        .map(|u| (u.user.username.to_string(), secret)))
+                })
+                .await;
+            match live {
+                Ok(Some((username, secret))) => match TotpSecret::from_bytes(secret) {
+                    Ok(secret) => render(
+                        StatusCode::UNAUTHORIZED,
+                        &SignInEnrolPage {
+                            csrf,
+                            totp: TotpView::new(&username, &secret),
+                            username,
+                            token: form.token,
+                            error: Some("That code didn't work. Try again.".into()),
+                        },
+                    ),
+                    Err(_) => server_error(&StoreError::Corrupt("enrolment secret")),
+                },
+                Ok(None) => again(
+                    StatusCode::UNAUTHORIZED,
+                    "That code didn't work too many times. Sign in again to get a new key.",
+                ),
+                Err(err) => server_error(&err),
+            }
+        }
         Ok(None) => again(
             StatusCode::UNAUTHORIZED,
             "That setup link expired or was used. Sign in again.",
diff --git a/crates/server/tests/api_directory_signin.rs b/crates/server/tests/api_directory_signin.rs
index 177fc44676a582c03193267764f6bb23b301a849..5ec3ba1009e4b90c5733ac49e17cf6d2ad36d6a6 100644
--- a/crates/server/tests/api_directory_signin.rs
+++ b/crates/server/tests/api_directory_signin.rs
@@ -376,14 +376,7 @@ async fn local_users_get_totp_required_for_an_empty_code() {
 #[tokio::test]
 async fn enrolment_tokens_are_single_use_and_expire() {
     let e = env(|s, _| s.require_totp = true).await;
-    // Single use: a wrong code spends it.
-    let (token, secret) = start_enrolment(&e.server, "dana").await;
-    let resp = enrol(&e.server, &token, &wrong(&code(&e.server, &secret))).await;
-    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
-    let resp = enrol(&e.server, &token, &code(&e.server, &secret)).await;
-    expect_error(resp, 401, ErrorCode::EnrolmentExpired).await;
-    assert!(!user_named(&e.server, "dana").await.unwrap().has_totp);
-    // A used one can't be replayed after success either.
+    // A used one can't be replayed after success.
     let (token, secret) = start_enrolment(&e.server, "dana").await;
     let c = code(&e.server, &secret);
     assert_eq!(enrol(&e.server, &token, &c).await.status(), StatusCode::OK);
@@ -398,6 +391,64 @@ async fn enrolment_tokens_are_single_use_and_expire() {
     expect_error(resp, 401, ErrorCode::EnrolmentExpired).await;
 }
 
+#[tokio::test]
+async fn a_wrong_code_leaves_the_enrolment_so_the_right_one_still_works() {
+    let e = env(|s, _| s.require_totp = true).await;
+    let (token, secret) = start_enrolment(&e.server, "dana").await;
+    let resp = enrol(&e.server, &token, &wrong(&code(&e.server, &secret))).await;
+    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    assert!(!user_named(&e.server, "dana").await.unwrap().has_totp);
+    let resp = enrol(&e.server, &token, &code(&e.server, &secret)).await;
+    assert_eq!(resp.status(), StatusCode::OK);
+    assert!(user_named(&e.server, "dana").await.unwrap().has_totp);
+}
+
+#[tokio::test]
+async fn five_wrong_codes_spend_the_enrolment() {
+    let e = env(|s, _| s.require_totp = true).await;
+    let (token, secret) = start_enrolment(&e.server, "dana").await;
+    for _ in 0..5 {
+        // Past the address throttle's backoff between tries.
+        e.server.clock.advance(20);
+        let resp = enrol(&e.server, &token, &wrong(&code(&e.server, &secret))).await;
+        expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    }
+    e.server.clock.advance(20);
+    let resp = enrol(&e.server, &token, &code(&e.server, &secret)).await;
+    expect_error(resp, 401, ErrorCode::EnrolmentExpired).await;
+    assert!(!user_named(&e.server, "dana").await.unwrap().has_totp);
+}
+
+#[tokio::test]
+async fn wrong_codes_count_against_the_address_throttle() {
+    let e = env(|s, _| s.require_totp = true).await;
+    let (token, _) = start_enrolment(&e.server, "dana").await;
+    for _ in 0..4 {
+        let resp = enrol(&e.server, &token, "000000").await;
+        expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    }
+    let resp = enrol(&e.server, &token, "000000").await;
+    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
+}
+
+#[tokio::test]
+async fn two_concurrent_right_codes_register_exactly_one_device() {
+    let e = env(|s, _| s.require_totp = true).await;
+    let (token, secret) = start_enrolment(&e.server, "dana").await;
+    let c = code(&e.server, &secret);
+    let (a, b) = tokio::join!(enrol(&e.server, &token, &c), enrol(&e.server, &token, &c));
+    let mut statuses = [a.status().as_u16(), b.status().as_u16()];
+    statuses.sort_unstable();
+    assert_eq!(statuses, [200, 401]);
+    let devices = halo_server::admin::list_devices(&e.server.state)
+        .await
+        .unwrap()
+        .iter()
+        .filter(|d| d.username == "dana" && d.device.revoked_at.is_none())
+        .count();
+    assert_eq!(devices, 1);
+}
+
 #[tokio::test]
 async fn enrolment_never_overwrites_a_secret_set_meanwhile() {
     let e = env(|s, _| s.require_totp = true).await;
@@ -583,7 +634,7 @@ async fn a_directory_admin_enrols_on_the_web_page_and_signs_in() {
     let token = page.field("token");
     let secret = key_from(&page);
 
-    // A wrong code spends the token and goes back to the sign-in page.
+    // A wrong code shows the same page and key again; the token is still good.
     let bad = browser
         .post(
             "/admin/signin/enrol",
@@ -594,22 +645,13 @@ async fn a_directory_admin_enrols_on_the_web_page_and_signs_in() {
             ],
         )
         .await;
-    bad.assert_status(401).assert_contains("Sign in again");
+    bad.assert_status(401)
+        .assert_contains("That code didn&#39;t work. Try again.")
+        .assert_contains("action=\"/admin/signin/enrol\"")
+        .assert_contains("<svg");
+    assert_eq!(bad.field("token"), token);
+    assert_eq!(key_from(&bad), secret);
 
-    // Start over and finish.
-    let page = browser
-        .post(
-            "/admin/signin",
-            &[
-                ("csrf", &csrf),
-                ("username", "fay"),
-                ("password", SEED_PASSWORD),
-                ("code", ""),
-            ],
-        )
-        .await;
-    page.assert_status(200);
-    let (token, secret) = (page.field("token"), key_from(&page));
     // The CSRF token is enforced.
     let refused = browser
         .post(
diff --git a/docs/superpowers/plans/2026-11-10-halo-ffi-ldap-swift-api.txt b/docs/superpowers/plans/2026-11-10-halo-ffi-ldap-swift-api.txt
index 7635f609e0d1e4ac92e57f7194f6326e0d4169c8..a635b6b3f4934bb82bd3d30b4986158bb50fba1a 100644
--- a/docs/superpowers/plans/2026-11-10-halo-ffi-ldap-swift-api.txt
+++ b/docs/superpowers/plans/2026-11-10-halo-ffi-ldap-swift-api.txt
@@ -43,10 +43,17 @@
 # - The enrolment flow: signInToServer(username, password, totp "") -> .totpEnrolment -> the person adds the secret to
 #   their authenticator app and types the first code -> enrolTotpOnServer(ServerTotpEnrolment(url:, token: info.token,
 #   totp:, deviceName:, platform:)) -> ServerSignedIn (the sign-in is complete; same as .signedIn).
+# - A wrong code does NOT spend the enrolment: enrolTotpOnServer throws .signInFailed with "That code didn't work.
+#   Check the time on your device and try again." Keep the sheet open and let the person retype the code with the same
+#   info.token and the same QR (the server allows 5 wrong codes per token; the 5th spends it, and the next try is the
+#   expiry message). A network failure (.serverUnreachable and similar) also keeps it: retry the same request. Start
+#   over from the sign-in form ONLY after the expiry message: "The authenticator setup expired. Sign in again to start
+#   over." (also .signInFailed; the token is 10 minutes old, used, or unknown to this launch). Tell the two apart by
+#   the message text (or keep the sheet's own retry count): the kind is .signInFailed for both.
 # - Username memory: ServerTotpEnrolment has NO username. The registry remembers, in memory only, which username and
-#   url each enrolment token was issued for (the last 8, 10 minutes, single use, only the token's hash kept), so the
+#   url each enrolment token was issued for (the last 8, 10 minutes, kept until the server spends or expires it, only the token's hash kept), so the
 #   account that is created is the one that signed in. A token this registry did not issue (another launch, another
-#   url, already used) is refused with .signInFailed: start again from the sign-in form. An expired token at the
+#   url, already finished) is refused with .signInFailed: start again from the sign-in form. An expired token at the
 #   server is also .signInFailed. Keep info.token and the secret only as long as the sheet is open; never log or store
 #   them (they are redacted in Rust debug output and zeroized there; Swift strings are the app's to clear).
 # - Directory down at sign-in or enrolment: ErrorKind .directoryUnavailable (retryable; "the server can't reach the
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
fix: let a wrong code retry TOTP enrolment instead of spending it

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````

### Task 7: test(ffi): make paused group-grant passes deterministic in tests

**Draft commit:** `017a396` (the tree this task must reproduce outside `docs/`).

**Files:**
- Modify `crates/ffi/src/directory_e2e.rs`
- Modify `crates/ffi/src/server_grants.rs`
- Modify `crates/ffi/src/server_grants_lying_tests.rs`
- Modify `crates/ffi/src/server_grants_tests.rs`

**Interfaces:**
- A paused vault's fulfilment pass returns at once (test builds only); test helper `GrantPasses::pause_and_drain()` used wherever tests pause passes.

**Tests:** The grants and lying-server tests ran 20 times under load without a failure.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/ffi/src/directory_e2e.rs b/crates/ffi/src/directory_e2e.rs
index fc4c26862847aa98a4c59c67eed3c4e7f2ca6d94..69123cea1e44574404acb1ca5597445d17788871 100644
--- a/crates/ffi/src/directory_e2e.rs
+++ b/crates/ffi/src/directory_e2e.rs
@@ -498,7 +498,7 @@ fn a_directory_user_is_granted_syncs_both_ways_and_is_rotated_out_when_the_group
     let signed = t.h.sign_in_as(&t.h.user, &phone);
     let ada2 = signed.account;
     ada2.unlock_key_pair("pw".into()).unwrap();
-    ada2.follow().grants.pause(true);
+    ada2.follow().grants.pause_and_drain();
     let phone_entry = ada2.attach_vault(t.entry.id.clone()).unwrap();
     let phone_core = phone.registry.core(phone_entry.id.clone()).unwrap();
     eventually("the phone has everything", || {
diff --git a/crates/ffi/src/server_grants.rs b/crates/ffi/src/server_grants.rs
index f1ba89c5b632cdaff52711519dd70e62c88b7b64..ee5bac3c985f388994f9a1260d3061f5f8a75e15 100644
--- a/crates/ffi/src/server_grants.rs
+++ b/crates/ffi/src/server_grants.rs
@@ -108,6 +108,21 @@ impl GrantPasses {
             .store(paused, std::sync::atomic::Ordering::SeqCst);
     }
 
+    /// Pauses the passes and waits until none is queued or running (one
+    /// already running can't be stopped, and a queued one then does nothing).
+    #[cfg(test)]
+    pub(crate) fn pause_and_drain(&self) {
+        self.pause(true);
+        let deadline = std::time::Instant::now() + Duration::from_secs(10);
+        while !lock(&self.phases).is_empty() {
+            assert!(
+                std::time::Instant::now() < deadline,
+                "timed out waiting for the passes to drain"
+            );
+            std::thread::sleep(Duration::from_millis(10));
+        }
+    }
+
     fn is_paused(&self) -> bool {
         #[cfg(test)]
         {
@@ -217,6 +232,9 @@ fn pass_loop(account: &Arc<ServerAccount>, vault: Uuid) {
 
 /// One pass with its cheap checks and its retries.
 fn run(account: &Arc<ServerAccount>, vault: Uuid, event: bool) {
+    if account.follow().grants.is_paused() {
+        return;
+    }
     let Some(entry_id) = account.entry_for_vault(vault) else {
         return;
     };
diff --git a/crates/ffi/src/server_grants_lying_tests.rs b/crates/ffi/src/server_grants_lying_tests.rs
index 13f7d1a3cec0f98d4e113ead4eb556735f709d58..f0fff9dcfa4ebc04fba69a563242617c5fbb57c4 100644
--- a/crates/ffi/src/server_grants_lying_tests.rs
+++ b/crates/ffi/src/server_grants_lying_tests.rs
@@ -32,7 +32,7 @@ const KEY_CHANGED: &str = "That person's key changed.";
 /// the test serves are judged only when it asks.
 fn held() -> World {
     let w = world();
-    w.t.ada.follow().grants.pause(true);
+    w.t.ada.follow().grants.pause_and_drain();
     w
 }
 
@@ -152,7 +152,7 @@ fn a_grant_naming_a_rule_the_log_does_not_have_is_refused() {
         store::insert_rule(conn, vault, &invented, 1_700_000_100)
     });
     serve(&w, vec![row(&dana, Role::Editor, Scope::All, vec![id])]);
-    w.t.ada.follow().grants.pause(true);
+    w.t.ada.follow().grants.pause_and_drain();
     // Reported once already, so look at what is new.
     let before = w.refused().len();
     let (log, pinned) = (server_log_len(&w), pins(&w, &[&dana]));
@@ -261,7 +261,7 @@ fn a_grant_for_a_member_whose_served_keys_differ_from_the_logs_is_refused() {
     w.add_rule("halo-ops", MemberRole::Editor, all());
     let (dana, _d) = w.user("dana");
     w.wait_member("dana");
-    w.t.ada.follow().grants.pause(true);
+    w.t.ada.follow().grants.pause_and_drain();
     let first = w.state().members[&dana.user_id()].via_rules[0];
     // A second rule changes dana's rule set but not her result: a grant to
     // sign, which the server asks to seal to another key.
diff --git a/crates/ffi/src/server_grants_tests.rs b/crates/ffi/src/server_grants_tests.rs
index 6276126a54630bfac1191bb07b9d588cf56de852..65f332a6e2f776eaafee43d878df0b359d5a474d 100644
--- a/crates/ffi/src/server_grants_tests.rs
+++ b/crates/ffi/src/server_grants_tests.rs
@@ -356,8 +356,8 @@ fn two_managers_racing_post_one_entry_and_neither_reports_an_error() {
     t.add(&t.bob, MemberRole::Manager, all()).unwrap();
     let (entry, _core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
     let bob_members = t.bob.vault_members(entry.id).unwrap();
-    t.ada.follow().grants.pause(true);
-    t.bob.follow().grants.pause(true);
+    t.ada.follow().grants.pause_and_drain();
+    t.bob.follow().grants.pause_and_drain();
     w.add_rule("halo-ops", MemberRole::Editor, all());
     let (dana, _d) = w.user("dana");
 
@@ -386,7 +386,7 @@ fn two_managers_racing_post_one_entry_and_neither_reports_an_error() {
 #[test]
 fn a_pending_grant_for_a_pinned_user_whose_key_changed_is_refused() {
     let w = world();
-    w.t.ada.follow().grants.pause(true);
+    w.t.ada.follow().grants.pause_and_drain();
     w.add_rule("halo-ops", MemberRole::Editor, all());
     let (dana, _d) = w.user("dana");
     // Ada pinned other keys for this person earlier.
@@ -428,7 +428,7 @@ fn a_pending_grant_for_a_pinned_user_whose_key_changed_is_refused() {
 #[test]
 fn a_grant_the_server_refuses_is_reported_as_refused() {
     let w = world();
-    w.t.ada.follow().grants.pause(true);
+    w.t.ada.follow().grants.pause_and_drain();
     w.add_rule("halo-ops", MemberRole::Editor, all());
     let (dana, _d) = w.user("dana");
     // The server's own view changes without its pending list: a Manager's
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
test(ffi): make paused group-grant passes deterministic in tests

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````
