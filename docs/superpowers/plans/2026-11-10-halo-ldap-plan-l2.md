# Halo Server LDAP / AD — Plan L2: the server

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** the server side of slice 4. It covers:
- directory sign-in, with TOTP enrolment in the app;
- the refresh re-check and the background directory sync;
- group rules and pending grants;
- the web admin's LDAP, users and group rules pages;
- `test-halo-server` with a directory beside it.

**Architecture:**
- **`server-api`** moves to API 3.0. It carries `source`, the new error codes, the enrolment answer, rule, group and pending-grant types, and the `pending_grants` stream event.
- **Migrations v4 and v5** add:
  - directory columns on `users`;
  - the group cache `user_groups`;
  - pending TOTP enrolments;
  - the sync status;
  - mirrored rules (`vault_rules`), pending grants and `grants.via_rules`;
  - rule exclusions.
- **Sign-in** keeps slice 2's reserve → verify → settle and its throttles. Verify binds against the directory for a username no local account has, so no database connection is held during the bind. `directory_check.rs` applies a directory answer to an account (spec §4.1, §4.2) for sign-in, refresh and the sync alike.
- **`rules.rs`** recomputes a vault's pending grants and cut-offs from the replayed log, the cached groups and the grants. It runs in the same transaction as every change that can affect them, and announces after commit.
- **The sync** (`directory_sync.rs`) looks every directory user up in batches outside any transaction. It applies all of them in one transaction or none, behind a safety brake, and never runs twice at once or on a stale configuration.

**Tech Stack:** axum, rusqlite, askama, tokio, plus the L1 crates (`halo-server-ldap`, `halo-ldap-testserver` for tests, `halo-vault-log`'s rules). No new third-party crates.

**Spec:** `docs/superpowers/specs/2026-11-10-halo-server-ldap-design.md`, §3–§6, §8 and §9.2.

**Builds on:** Plan L1 (`docs/superpowers/plans/2026-11-10-halo-ldap-plan-l1.md`), applied on this branch.

**Provenance:** every diff in this plan was written and run before the plan, on the throwaway branch `draft/ldap-l2`, one task per commit, with the gate passing after each.
- Totals with `cargo test --workspace --locked --no-fail-fast` after each task: 1772, 1787, 1818, 1833, 1853, 1882, 1903, 1921 and 1923, with no failures.
- An independent reviewer read each task. Its findings were fixed inside the task before the next one began. The main ones:
  - **Admin lock-out guards:**
    - the directory never removes or disables the last enabled admin, even one currently disabled;
    - clearing the admin group changes nobody;
    - a hand-demoted group admin isn't silently promoted back; the group decides, and the web admin says so.
  - **Enrolment:**
    - enrolment never overwrites an existing TOTP secret;
    - it needs the directory still on;
    - a non-admin can't enrol through the web admin.
  - **Enabled-but-unusable settings** give 503, never a sign-out.
  - **The sync:**
    - it survives panics and discards a run made with settings that changed under it;
    - its brake also counts newly disabled users.
  - **Removals:** a removal by a Manager or an admin sticks, with no automatic re-add; exclusions are cleared with their vault.
  - **Fulfilment** must name exactly the rules the user matches.
  - **The bind password:** the stored or environment password is never sent to a server or account the admin has just typed.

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
- **Known flaky test:** `halo-session`'s `tests/proxmox.rs` uptime test compares wall-clock time and can fail on a loaded machine. If it alone fails, rerun it once. Never run the gate while another process edits the same worktree.
- **Applying diffs:** each task's Step 1 is a unified diff against the previous task's result. Save it to a file and run `git apply <file>`, then delete the file before committing.
- **Committing:** commit under zsh, because bash 3.2 can't parse an apostrophe inside `$(cat <<'MSG' … MSG)`.
- **Secrets:** the bind password, TOTP secrets and enrolment tokens never appear in logs, `Debug` output, URLs or HTML. Enrolment tokens are stored hashed.
- **`HALO_LDAP_BIND_PASSWORD`** must not be set while the tests run (`test-halo-server` refuses to start with it).
- **Agents** never use MCP or connector tools, and never push.

## Deviations from the spec

These are recorded in the spec's change log when the slice is finished.

- **One TOTP flow for everyone** (§3.3). An empty code answers `totp_required` for local users too, and isn't counted as a failure. The web admin now asks for the code in a second step.
- **Directory failures at sign-in are all 503 `directory_unavailable`** (§3.2, §8): unreachable, TLS, a refused service bind, a protocol error. Each is logged.
- **A disabled directory account** (§3.2, §4.1):
  - AD refuses its bind, so it gets `invalid_credentials`;
  - one the server sees as disabled is told so after the password and, when enrolled, the code;
  - without a TOTP secret it is told at once.
- **The refresh re-check** (§3.5):
  - `directory_disabled` only when the stored settings are off;
  - enabled but unusable settings give 503;
  - a `directory_checked_at` in the future counts as stale.
- **The admin group is authoritative** (§4.2). An admin who is admin through the group can't be demoted in the web admin, which says to remove them from the group. "Make admin by hand" hands the flag to Halo.
- **The brake also counts newly disabled users** (§4.4): users who are disabled or outside the required group and still enabled in Halo. A wrong required group can't disable everyone. The paused message names both counts.
- **Rule-managed narrowing** (§5.5):
  - a narrower *scope* departs the member (reason `directory`, `rotation_due`) and leaves a pending grant for the narrower result;
  - a narrower *role* alone updates `grants.role` at once and leaves a pending `change`.
- **Manual removals stick** (§5.4). A `remove` signed by a Manager, a member leaving, or an admin's removal records a rule exclusion (migration v5). The user isn't offered again until they stop matching every rule of the vault, or a Manager adds them by hand.
- **Fulfilment is checked at append** (§5.4). An `add` or `change` with rules must name exactly the live rules the user matches and carry their result; the user must be eligible and not excluded. Otherwise it gets 403 `forbidden` and nothing is written.
- **Recompute runs everywhere it can matter:** append, leave, rotation commit, sync, directory sign-in and refresh re-check (when groups or the account changed), key pair upload, the web admin's disable, enable and delete of a user, and rule deletion.
- **The web admin's LDAP form needs the password re-typed** (§6.3) whenever the URLs, bind DN, TLS or CA settings differ from the stored ones. With `HALO_LDAP_BIND_PASSWORD` set, the typed one must equal it.
- **`test-halo-server`'s code port** also answers for a named user. A client that sends `dana\n` gets the next code for that user's secret or pending enrolment. A client that sends nothing gets today's answer.

## File Structure

| File | Responsibility |
|---|---|
| `crates/server-api/src/{auth,error,members,stream,version,directory}.rs` | API 3.0 wire types |
| `crates/server/src/db.rs` | Migrations v4 and v5 |
| `crates/server/src/store/{users,directory,members,settings,vaults}.rs` | Directory accounts, group cache, enrolments, sync status, rules, pending grants, exclusions |
| `crates/server-auth/src/identity.rs` | `check_totp`, `Verdict::MissingTotp` |
| `crates/server/src/signin.rs` | Directory sign-in, TOTP rules, enrolment |
| `crates/server/src/directory_check.rs` | Applying a directory answer to an account |
| `crates/server/src/api/auth.rs` | Enrolment endpoint, refresh re-check, password refusal |
| `crates/server/src/directory_sync.rs` | The background sync and its brake |
| `crates/server/src/rules.rs` | Pending grants, cut-offs, exclusions, fulfilment checks |
| `crates/server/src/api/directory.rs` | Group search, rules and pending grants endpoints |
| `crates/server/src/web/{ldap,rules,users,vaults,settings,setup}.rs` | Web admin pages |
| `crates/server-testserver/src/lib.rs` | The test server with a directory |

## Tasks

### Task 1: feat(server-api): add the directory wire types and move to API 3.0

**Draft commit:** `130a7a6` (the tree this task must reproduce outside `docs/`).

**Files:**
- Modify `crates/ffi/src/server_rotation.rs`
- Modify `crates/server-api/src/auth.rs`
- Create `crates/server-api/src/directory.rs`
- Modify `crates/server-api/src/error.rs`
- Modify `crates/server-api/src/lib.rs`
- Modify `crates/server-api/src/members.rs`
- Modify `crates/server-api/src/stream.rs`
- Modify `crates/server-api/src/version.rs`
- Modify `crates/server/src/api/auth.rs`
- Modify `crates/server/src/api/members.rs`
- Modify `crates/server/tests/api_auth.rs`
- Modify `crates/server/tests/api_stream.rs`
- Modify `crates/server/tests/common/mod.rs`
- Modify `crates/server/tests/server_run.rs`
- Modify `crates/server/tests/web_session.rs`
- Modify `crates/sync-http/src/driver.rs`
- Modify `crates/sync-http/tests/auth.rs`
- Modify `crates/sync-http/tests/driver.rs`

**Interfaces:**
- Produces (`halo_server_api`): `API_VERSION` 3.0; `AccountSource::{Local, Ldap}` on `SignInResponse` and `RefreshResponse`; `SignInRequest.totp` defaults to empty; `EnrolmentInfo { token, secret_base32, otpauth_uri }` (in `ApiError.enrolment`), `EnrolTotpRequest { enrolment_token, totp, device }`; `ErrorCode::{TotpRequired, TotpEnrolmentRequired, EnrolmentExpired, DirectoryDisabled, DirectoryUnavailable, PasswordManagedByDirectory, NoDirectory}`; `RemovedReason::{Admin, Directory}` and `MemberOut.{via_rules, removed_reason}`; `StreamEvent::PendingGrants`; `GroupOut`, `GroupsQuery`, `GroupsResponse`, `RuleOut`, `RulesResponse`, `PendingGrantOut`, `PendingGrantsResponse`.
- Behaviour is unchanged; "newer major" tests move to 4.0.

**Tests:** JSON shapes and defaults pinned for every new type; status codes for the new errors; secrets redacted in `Debug`; 3.0 version checks.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/ffi/src/server_rotation.rs b/crates/ffi/src/server_rotation.rs
index 79a04fc081f1ec7f2dffac45057c810f4edbef6b..5a4a4390ae6fa525b7bb88bf1277383d05abd777 100644
--- a/crates/ffi/src/server_rotation.rs
+++ b/crates/ffi/src/server_rotation.rs
@@ -1564,6 +1564,8 @@ mod tests {
             scope: halo_server_api::Scope::All,
             admin_removed,
             added_at: 0,
+            via_rules: Vec::new(),
+            removed_reason: None,
         }
     }
 
diff --git a/crates/server-api/src/auth.rs b/crates/server-api/src/auth.rs
index 817bbad8b4e1272ca3124a443fc4544da80d96d4..5aa768e45caeccb3d2f78599b8498c33ba1b52d2 100644
--- a/crates/server-api/src/auth.rs
+++ b/crates/server-api/src/auth.rs
@@ -20,7 +20,9 @@ pub struct DeviceInfo {
 pub struct SignInRequest {
     pub username: String,
     pub password: String,
-    /// The current 6-digit TOTP code.
+    /// The current 6-digit TOTP code. Empty (or absent) when none is given:
+    /// a directory account that must enrol, or a first attempt.
+    #[serde(default)]
     pub totp: String,
     pub device: DeviceInfo,
 }
@@ -59,6 +61,9 @@ pub struct SignInResponse {
     pub expires_at: i64,
     pub settings: SessionSettings,
     pub has_keypair: bool,
+    /// Where the account lives; `Local` when a server omits it.
+    #[serde(default)]
+    pub source: AccountSource,
 }
 
 impl fmt::Debug for SignInResponse {
@@ -71,6 +76,7 @@ impl fmt::Debug for SignInResponse {
             .field("expires_at", &self.expires_at)
             .field("settings", &self.settings)
             .field("has_keypair", &self.has_keypair)
+            .field("source", &self.source)
             .finish()
     }
 }
@@ -97,6 +103,9 @@ pub struct RefreshResponse {
     pub access: String,
     pub expires_at: i64,
     pub settings: SessionSettings,
+    /// Where the account lives; `Local` when a server omits it.
+    #[serde(default)]
+    pub source: AccountSource,
 }
 
 impl fmt::Debug for RefreshResponse {
@@ -106,6 +115,55 @@ impl fmt::Debug for RefreshResponse {
             .field("access", &REDACTED)
             .field("expires_at", &self.expires_at)
             .field("settings", &self.settings)
+            .field("source", &self.source)
+            .finish()
+    }
+}
+
+/// Where an account lives.
+#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
+#[serde(rename_all = "snake_case")]
+pub enum AccountSource {
+    /// A Halo account with its own password.
+    #[default]
+    Local,
+    /// An account whose password the LDAP / Active Directory server checks.
+    Ldap,
+}
+
+/// What a `totp_enrolment_required` error carries so the app can show the
+/// QR code and finish with [`EnrolTotpRequest`].
+#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct EnrolmentInfo {
+    /// Short-lived token to send back in [`EnrolTotpRequest`].
+    pub token: String,
+    /// The new TOTP secret, unpadded base32.
+    pub secret_base32: String,
+    /// `otpauth://` URI for the QR code.
+    pub otpauth_uri: String,
+}
+
+impl fmt::Debug for EnrolmentInfo {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.write_str("EnrolmentInfo { <redacted> }")
+    }
+}
+
+/// `POST /auth/signin/enrol` → 200 [`SignInResponse`]: confirm the first code
+/// of a freshly generated secret and sign in.
+#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct EnrolTotpRequest {
+    pub enrolment_token: String,
+    pub totp: String,
+    pub device: DeviceInfo,
+}
+
+impl fmt::Debug for EnrolTotpRequest {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.debug_struct("EnrolTotpRequest")
+            .field("enrolment_token", &REDACTED)
+            .field("totp", &REDACTED)
+            .field("device", &self.device)
             .finish()
     }
 }
@@ -194,11 +252,13 @@ mod tests {
             expires_at: 1_700_000_000,
             settings: settings(),
             has_keypair: false,
+            source: AccountSource::Ldap,
         };
         let value = serde_json::to_value(&resp).unwrap();
         assert_eq!(value["settings"]["passphrase_every_days"], json!(null));
         assert_eq!(value["settings"]["idle_limit_days"], json!(30));
         assert_eq!(value["has_keypair"], json!(false));
+        assert_eq!(value["source"], json!("ldap"));
         assert_eq!(
             serde_json::from_value::<SignInResponse>(value).unwrap(),
             resp
@@ -222,7 +282,12 @@ mod tests {
             access: "a".into(),
             expires_at: 5,
             settings: settings(),
+            source: AccountSource::Local,
         };
+        assert_eq!(
+            serde_json::to_value(&resp).unwrap()["source"],
+            json!("local")
+        );
         let text = serde_json::to_string(&resp).unwrap();
         assert_eq!(
             serde_json::from_str::<RefreshResponse>(&text).unwrap(),
@@ -230,6 +295,63 @@ mod tests {
         );
     }
 
+    #[test]
+    fn totp_and_source_default_when_absent() {
+        let req: SignInRequest = serde_json::from_value(json!({
+            "username": "ada", "password": "pw",
+            "device": { "name": "Mac", "platform": "macOS" }
+        }))
+        .unwrap();
+        assert_eq!(req.totp, "");
+        let resp: SignInResponse = serde_json::from_value(json!({
+            "device_id": Uuid::from_u128(1), "user_id": Uuid::from_u128(2),
+            "refresh": "r", "access": "a", "expires_at": 1,
+            "settings": { "access_ttl_secs": 1, "idle_limit_days": null, "passphrase_every_days": null },
+            "has_keypair": true
+        }))
+        .unwrap();
+        assert_eq!(resp.source, AccountSource::Local);
+        let refresh: RefreshResponse = serde_json::from_value(json!({
+            "refresh": "r", "access": "a", "expires_at": 1,
+            "settings": { "access_ttl_secs": 1, "idle_limit_days": null, "passphrase_every_days": null }
+        }))
+        .unwrap();
+        assert_eq!(refresh.source, AccountSource::Local);
+    }
+
+    #[test]
+    fn enrolment_types_pin_their_shape_and_redact() {
+        let info = EnrolmentInfo {
+            token: "tok-secret".into(),
+            secret_base32: "JBSWY3DP".into(),
+            otpauth_uri: "otpauth://totp/Halo:ada?secret=JBSWY3DP".into(),
+        };
+        assert_eq!(
+            serde_json::to_value(&info).unwrap(),
+            json!({
+                "token": "tok-secret", "secret_base32": "JBSWY3DP",
+                "otpauth_uri": "otpauth://totp/Halo:ada?secret=JBSWY3DP"
+            })
+        );
+        assert!(!format!("{info:?}").contains("JBSWY3DP"));
+        let wire = json!({
+            "enrolment_token": "tok-secret", "totp": "123456",
+            "device": { "name": "Mac", "platform": "macOS" }
+        });
+        let req: EnrolTotpRequest = serde_json::from_value(wire.clone()).unwrap();
+        assert_eq!(serde_json::to_value(&req).unwrap(), wire);
+        let debug = format!("{req:?}");
+        assert!(!debug.contains("tok-secret") && !debug.contains("123456"));
+        assert_eq!(
+            serde_json::to_value(AccountSource::Ldap).unwrap(),
+            json!("ldap")
+        );
+        assert_eq!(
+            serde_json::to_value(AccountSource::Local).unwrap(),
+            json!("local")
+        );
+    }
+
     #[test]
     fn key_pair_and_password_types_round_trip() {
         let pair = KeyPair {
diff --git a/crates/server-api/src/directory.rs b/crates/server-api/src/directory.rs
new file mode 100644
index 0000000000000000000000000000000000000000..557d7c121a56bfebf1589e91755b55ba9d67f79c
--- /dev/null
+++ b/crates/server-api/src/directory.rs
@@ -0,0 +1,157 @@
+use serde::{Deserialize, Serialize};
+use uuid::Uuid;
+
+use crate::{Blob, Role, Scope};
+
+/// One directory group, as `GET /directory/groups` lists it.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct GroupOut {
+    /// The group's distinguished name.
+    pub dn: String,
+    /// Display name.
+    pub name: String,
+}
+
+/// `GET /directory/groups?q=`.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct GroupsQuery {
+    /// Name prefix; empty (or absent) lists the first 50 groups.
+    #[serde(default)]
+    pub q: String,
+}
+
+/// `GET /directory/groups` → 200 (at most 50).
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct GroupsResponse {
+    pub groups: Vec<GroupOut>,
+}
+
+/// One group rule of a vault, as `GET /vaults/{v}/rules` shows it.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct RuleOut {
+    pub rule_id: Uuid,
+    pub group_dn: String,
+    pub group_name: String,
+    pub role: Role,
+    pub scope: Scope,
+    /// Active directory users currently in the group.
+    pub matching_users: u32,
+    /// A server admin deleted the rule; a Manager's app signs `rule_remove`.
+    pub admin_removed: bool,
+}
+
+/// `GET /vaults/{v}/rules` → 200, for any member.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct RulesResponse {
+    pub rules: Vec<RuleOut>,
+}
+
+/// A directory user a rule says should be a member but whose grant no
+/// Manager has made yet.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct PendingGrantOut {
+    pub user_id: Uuid,
+    pub username: String,
+    pub public_x25519: Blob,
+    pub public_ed25519: Blob,
+    pub role: Role,
+    pub scope: Scope,
+    /// The rules that produce this grant.
+    pub rule_ids: Vec<Uuid>,
+}
+
+/// `GET /vaults/{v}/pending-grants` → 200, for Managers.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct PendingGrantsResponse {
+    pub pending: Vec<PendingGrantOut>,
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use serde_json::json;
+
+    fn round_trip<T: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug>(
+        value: &T,
+    ) -> serde_json::Value {
+        let wire = serde_json::to_value(value).unwrap();
+        assert_eq!(&serde_json::from_value::<T>(wire.clone()).unwrap(), value);
+        wire
+    }
+
+    #[test]
+    fn group_types_shapes() {
+        assert_eq!(
+            round_trip(&GroupsQuery { q: "eng".into() }),
+            json!({ "q": "eng" })
+        );
+        assert_eq!(
+            round_trip(&GroupsResponse {
+                groups: vec![GroupOut {
+                    dn: "cn=eng,ou=groups,dc=x".into(),
+                    name: "eng".into()
+                }]
+            }),
+            json!({ "groups": [{ "dn": "cn=eng,ou=groups,dc=x", "name": "eng" }] })
+        );
+    }
+
+    #[test]
+    fn groups_query_q_defaults_to_empty() {
+        let q: GroupsQuery = serde_json::from_value(json!({})).unwrap();
+        assert_eq!(q.q, "");
+    }
+
+    #[test]
+    fn rules_shape() {
+        let id = Uuid::from_u128(4);
+        assert_eq!(
+            round_trip(&RulesResponse {
+                rules: vec![RuleOut {
+                    rule_id: id,
+                    group_dn: "cn=eng,dc=x".into(),
+                    group_name: "eng".into(),
+                    role: Role::Editor,
+                    scope: Scope::All,
+                    matching_users: 3,
+                    admin_removed: false,
+                }]
+            }),
+            json!({ "rules": [{
+                "rule_id": id, "group_dn": "cn=eng,dc=x", "group_name": "eng",
+                "role": "editor", "scope": "all", "matching_users": 3, "admin_removed": false
+            }] })
+        );
+    }
+
+    #[test]
+    fn pending_grants_shape() {
+        let user = Uuid::from_u128(2);
+        let rule = Uuid::from_u128(4);
+        let wire = round_trip(&PendingGrantsResponse {
+            pending: vec![PendingGrantOut {
+                user_id: user,
+                username: "dana".into(),
+                public_x25519: Blob(vec![1; 32]),
+                public_ed25519: Blob(vec![2; 32]),
+                role: Role::Viewer,
+                scope: Scope::Selected(vec![Uuid::from_u128(7)]),
+                rule_ids: vec![rule],
+            }],
+        });
+        let p = &wire["pending"][0];
+        assert_eq!(p["user_id"], json!(user));
+        assert_eq!(p["username"], json!("dana"));
+        assert_eq!(p["role"], json!("viewer"));
+        assert_eq!(p["scope"], json!({ "selected": [Uuid::from_u128(7)] }));
+        assert_eq!(p["rule_ids"], json!([rule]));
+        assert_eq!(
+            p["public_x25519"],
+            json!("AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE")
+        );
+        assert_eq!(
+            p["public_ed25519"],
+            json!("AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI")
+        );
+    }
+}
diff --git a/crates/server-api/src/error.rs b/crates/server-api/src/error.rs
index 4d91f747fdfdb1d0bb7ee90fd35978f5d134292c..462a67fe47dbecef5e2de03bdc9f6dd8db5d87ba 100644
--- a/crates/server-api/src/error.rs
+++ b/crates/server-api/src/error.rs
@@ -1,6 +1,6 @@
 use serde::{Deserialize, Serialize};
 
-use crate::{LogHead, VaultSummary};
+use crate::{EnrolmentInfo, LogHead, VaultSummary};
 
 /// Every error body: `{ "code": "...", "message": "..." }`, plus a field
 /// some codes carry: `retry_after` (seconds) when throttled or locked out,
@@ -28,6 +28,10 @@ pub struct ApiError {
     /// staged set or changed since they were staged.
     #[serde(default, skip_serializing_if = "Option::is_none")]
     pub ids: Option<Vec<String>>,
+    /// With `totp_enrolment_required`: the secret to enrol and the token to
+    /// finish with.
+    #[serde(default, skip_serializing_if = "Option::is_none")]
+    pub enrolment: Option<Box<EnrolmentInfo>>,
 }
 
 impl ApiError {
@@ -40,6 +44,7 @@ impl ApiError {
             vault: None,
             log_head: None,
             ids: None,
+            enrolment: None,
         }
     }
 }
@@ -119,6 +124,22 @@ pub enum ErrorCode {
     Throttled,
     /// 429: five wrong TOTP codes; the username is locked for 15 minutes.
     TotpLocked,
+    /// 401: a directory account must give its TOTP code (none was sent).
+    TotpRequired,
+    /// 401: a directory account must enrol TOTP first; the body's `enrolment`
+    /// carries the secret and token for `POST /auth/signin/enrol`.
+    TotpEnrolmentRequired,
+    /// 401: the enrolment token is unknown or expired; sign in again.
+    EnrolmentExpired,
+    /// 503: the directory server cannot be reached; `retry_after` is set.
+    DirectoryUnavailable,
+    /// 401: the directory no longer lets this account sign in (disabled,
+    /// removed, or outside the required group).
+    DirectoryDisabled,
+    /// 409: the password of a directory account is managed by the directory.
+    PasswordManagedByDirectory,
+    /// 404: the server has no directory configured (or it is switched off).
+    NoDirectory,
     /// 500.
     Internal,
     /// 503: the database doesn't answer.
@@ -141,9 +162,16 @@ impl ErrorCode {
             | ErrorCode::InvalidToken
             | ErrorCode::RefreshReused
             | ErrorCode::DeviceRevoked
-            | ErrorCode::IdleExpired => 401,
+            | ErrorCode::IdleExpired
+            | ErrorCode::TotpRequired
+            | ErrorCode::TotpEnrolmentRequired
+            | ErrorCode::EnrolmentExpired
+            | ErrorCode::DirectoryDisabled => 401,
             ErrorCode::UserDisabled | ErrorCode::Forbidden => 403,
-            ErrorCode::NotFound | ErrorCode::InviteInvalid | ErrorCode::NotAMember => 404,
+            ErrorCode::NotFound
+            | ErrorCode::InviteInvalid
+            | ErrorCode::NotAMember
+            | ErrorCode::NoDirectory => 404,
             ErrorCode::Conflict
             | ErrorCode::VaultExists
             | ErrorCode::VaultIdUnavailable
@@ -154,11 +182,12 @@ impl ErrorCode {
             | ErrorCode::LastManager
             | ErrorCode::RotationRequired
             | ErrorCode::RotationOpen
-            | ErrorCode::ChangedSinceStage => 409,
+            | ErrorCode::ChangedSinceStage
+            | ErrorCode::PasswordManagedByDirectory => 409,
             ErrorCode::PayloadTooLarge => 413,
             ErrorCode::Throttled | ErrorCode::TotpLocked => 429,
             ErrorCode::Internal | ErrorCode::Unknown => 500,
-            ErrorCode::Unavailable => 503,
+            ErrorCode::Unavailable | ErrorCode::DirectoryUnavailable => 503,
         }
     }
 
@@ -228,6 +257,25 @@ mod tests {
             (ErrorCode::PayloadTooLarge, "payload_too_large", 413),
             (ErrorCode::Throttled, "throttled", 429),
             (ErrorCode::TotpLocked, "totp_locked", 429),
+            (ErrorCode::TotpRequired, "totp_required", 401),
+            (
+                ErrorCode::TotpEnrolmentRequired,
+                "totp_enrolment_required",
+                401,
+            ),
+            (ErrorCode::EnrolmentExpired, "enrolment_expired", 401),
+            (
+                ErrorCode::DirectoryUnavailable,
+                "directory_unavailable",
+                503,
+            ),
+            (ErrorCode::DirectoryDisabled, "directory_disabled", 401),
+            (
+                ErrorCode::PasswordManagedByDirectory,
+                "password_managed_by_directory",
+                409,
+            ),
+            (ErrorCode::NoDirectory, "no_directory", 404),
             (ErrorCode::Internal, "internal", 500),
             (ErrorCode::Unavailable, "unavailable", 503),
         ];
@@ -303,6 +351,43 @@ mod tests {
         assert_eq!(serde_json::from_value::<ApiError>(value).unwrap(), changed);
     }
 
+    #[test]
+    fn directory_error_bodies() {
+        let unavailable = ApiError {
+            retry_after: Some(30),
+            ..ApiError::new(ErrorCode::DirectoryUnavailable, "directory down")
+        };
+        let value = serde_json::to_value(&unavailable).unwrap();
+        assert_eq!(value["code"], "directory_unavailable");
+        assert_eq!(value["retry_after"], 30);
+        assert!(value.get("enrolment").is_none());
+
+        let enrol = ApiError {
+            enrolment: Some(Box::new(EnrolmentInfo {
+                token: "t".into(),
+                secret_base32: "S".into(),
+                otpauth_uri: "otpauth://x".into(),
+            })),
+            ..ApiError::new(ErrorCode::TotpEnrolmentRequired, "enrol")
+        };
+        let value = serde_json::to_value(&enrol).unwrap();
+        assert_eq!(
+            value["enrolment"],
+            serde_json::json!({ "token": "t", "secret_base32": "S", "otpauth_uri": "otpauth://x" })
+        );
+        assert_eq!(serde_json::from_value::<ApiError>(value).unwrap(), enrol);
+        let secret = ApiError {
+            enrolment: Some(Box::new(EnrolmentInfo {
+                token: "tok-SECRET".into(),
+                secret_base32: "SECRETBASE32".into(),
+                otpauth_uri: "otpauth://totp/x?secret=SECRETBASE32".into(),
+            })),
+            ..ApiError::new(ErrorCode::TotpEnrolmentRequired, "enrol")
+        };
+        let debug = format!("{secret:?}");
+        assert!(!debug.contains("SECRET"), "{debug}");
+    }
+
     #[test]
     fn unknown_codes_from_a_newer_server_still_parse() {
         let err: ApiError = serde_json::from_str(r#"{"code":"brand_new","message":"x"}"#).unwrap();
diff --git a/crates/server-api/src/lib.rs b/crates/server-api/src/lib.rs
index 5d89dd456bea96e27eac457050918dc375ce4a28..0e5273f3d586a290776acf618f75b6c9a24c7ed2 100644
--- a/crates/server-api/src/lib.rs
+++ b/crates/server-api/src/lib.rs
@@ -7,6 +7,7 @@
 
 mod auth;
 mod blob;
+mod directory;
 mod error;
 mod members;
 mod stream;
@@ -14,16 +15,21 @@ mod vaults;
 mod version;
 
 pub use auth::{
-    ChangePasswordRequest, DeviceInfo, DeviceRename, InviteInfo, KeyPair, PassphraseUpdate,
-    RefreshRequest, RefreshResponse, SessionSettings, SignInRequest, SignInResponse,
+    AccountSource, ChangePasswordRequest, DeviceInfo, DeviceRename, EnrolTotpRequest,
+    EnrolmentInfo, InviteInfo, KeyPair, PassphraseUpdate, RefreshRequest, RefreshResponse,
+    SessionSettings, SignInRequest, SignInResponse,
 };
 pub use blob::Blob;
+pub use directory::{
+    GroupOut, GroupsQuery, GroupsResponse, PendingGrantOut, PendingGrantsResponse, RuleOut,
+    RulesResponse,
+};
 pub use error::{ApiError, ErrorCode};
 pub use members::{
     AppendLogRequest, AppendLogResponse, CommitRotationRequest, CommitRotationResponse, GrantKeys,
-    LeaveRequest, LogQuery, LogResponse, MemberOut, MembersResponse, StageRequest, StagedRecord,
-    StartRotationRequest, StartRotationResponse, UserOut, UsersQuery, UsersResponse, MAX_LOG_BYTES,
-    MAX_LOG_ENTRIES,
+    LeaveRequest, LogQuery, LogResponse, MemberOut, MembersResponse, RemovedReason, StageRequest,
+    StagedRecord, StartRotationRequest, StartRotationResponse, UserOut, UsersQuery, UsersResponse,
+    MAX_LOG_BYTES, MAX_LOG_ENTRIES,
 };
 pub use stream::{SignOutReason, StreamAuth, StreamEvent};
 pub use vaults::{
diff --git a/crates/server-api/src/members.rs b/crates/server-api/src/members.rs
index 54bfab8947c78a7e5cb3c78722326fe410002133..cf1730b90fad05f0198af0a02a143edb804d1af5 100644
--- a/crates/server-api/src/members.rs
+++ b/crates/server-api/src/members.rs
@@ -65,6 +65,22 @@ pub struct MemberOut {
     pub admin_removed: bool,
     /// When the grant was made; 0 for a deleted user (no grant remains).
     pub added_at: i64,
+    /// Group rules that grant this member access (empty for a manual member).
+    #[serde(default, skip_serializing_if = "Vec::is_empty")]
+    pub via_rules: Vec<Uuid>,
+    /// With `admin_removed`: who cut the member off.
+    #[serde(default, skip_serializing_if = "Option::is_none")]
+    pub removed_reason: Option<RemovedReason>,
+}
+
+/// Why a member is departed.
+#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
+#[serde(rename_all = "snake_case")]
+pub enum RemovedReason {
+    /// A server admin removed them (or deleted their user).
+    Admin,
+    /// The directory no longer lets them in (left the group, disabled, gone).
+    Directory,
 }
 
 /// `GET /vaults/{v}/members` → 200, for any member of the vault.
@@ -222,6 +238,8 @@ mod tests {
                 scope: Scope::Selected(vec![Uuid::from_u128(7)]),
                 admin_removed: false,
                 added_at: 100,
+                via_rules: vec![Uuid::from_u128(8)],
+                removed_reason: Some(RemovedReason::Directory),
             }],
             rotation_due: true,
             key_id: 2,
@@ -232,6 +250,20 @@ mod tests {
             json!({ "selected": [Uuid::from_u128(7)] })
         );
         assert_eq!(wire["members"][0]["added_at"], json!(100));
+        assert_eq!(wire["members"][0]["via_rules"], json!([Uuid::from_u128(8)]));
+        assert_eq!(wire["members"][0]["removed_reason"], json!("directory"));
+        let plain: MemberOut = serde_json::from_value(json!({
+            "user_id": Uuid::from_u128(2), "username": "bo", "role": "viewer",
+            "scope": "all", "admin_removed": true, "added_at": 1
+        }))
+        .unwrap();
+        assert!(plain.via_rules.is_empty() && plain.removed_reason.is_none());
+        let value = serde_json::to_value(&plain).unwrap();
+        assert!(value.get("via_rules").is_none() && value.get("removed_reason").is_none());
+        assert_eq!(
+            serde_json::to_value(RemovedReason::Admin).unwrap(),
+            json!("admin")
+        );
         assert_eq!(wire["rotation_due"], json!(true));
         assert_eq!(wire["key_id"], json!(2));
     }
diff --git a/crates/server-api/src/stream.rs b/crates/server-api/src/stream.rs
index 0138a00fe61b7ae4290ef5344cadea94dddb6f53..58cc14cc00575782e245dc0ae6e929fe2c678e1e 100644
--- a/crates/server-api/src/stream.rs
+++ b/crates/server-api/src/stream.rs
@@ -29,6 +29,9 @@ pub enum StreamEvent {
     /// `{ "rekeyed": vault_id, "key_id": n }`: the vault key was rotated;
     /// pull the new grant and everything again.
     Rekeyed { rekeyed: Uuid, key_id: u32 },
+    /// `{ "pending_grants": vault_id }`: the vault's pending grants changed;
+    /// a Manager's app refreshes `GET /vaults/{v}/pending-grants`.
+    PendingGrants { pending_grants: Uuid },
     /// `{ "signed_out": reason }`: the server closes the socket next.
     SignedOut { signed_out: SignOutReason },
     /// `{ "ready": true }`: the access token was accepted and pokes follow.
@@ -84,6 +87,10 @@ mod tests {
                 },
                 json!({ "rekeyed": id, "key_id": 2 }),
             ),
+            (
+                StreamEvent::PendingGrants { pending_grants: id },
+                json!({ "pending_grants": id }),
+            ),
             (
                 StreamEvent::SignedOut {
                     signed_out: SignOutReason::Revoked,
diff --git a/crates/server-api/src/version.rs b/crates/server-api/src/version.rs
index a8297c375df8db9d46f127d3a2fe1dc9131ff004..e27d939f69922f5fb517cd76b32dcd3f65a0b839 100644
--- a/crates/server-api/src/version.rs
+++ b/crates/server-api/src/version.rs
@@ -6,7 +6,7 @@ pub const API_VERSION_HEADER: &str = "Halo-Api";
 
 /// The API version this crate describes. A client seeing a newer `major`
 /// pauses sync; a newer `minor` is compatible.
-pub const API_VERSION: ApiVersion = ApiVersion { major: 2, minor: 0 };
+pub const API_VERSION: ApiVersion = ApiVersion { major: 3, minor: 0 };
 
 /// `major.minor`, as sent in the `Halo-Api` header.
 #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
@@ -46,8 +46,8 @@ mod tests {
 
     #[test]
     fn version_round_trips_through_its_header_text() {
-        assert_eq!(API_VERSION.to_string(), "2.0");
-        assert_eq!("2.0".parse::<ApiVersion>(), Ok(API_VERSION));
+        assert_eq!(API_VERSION.to_string(), "3.0");
+        assert_eq!("3.0".parse::<ApiVersion>(), Ok(API_VERSION));
         assert_eq!(
             " 2.13 ".parse::<ApiVersion>(),
             Ok(ApiVersion {
@@ -61,9 +61,11 @@ mod tests {
 
     #[test]
     fn only_a_different_major_is_incompatible() {
-        let newer_minor = ApiVersion { major: 2, minor: 7 };
-        let newer_major = ApiVersion { major: 3, minor: 0 };
+        let newer_minor = ApiVersion { major: 3, minor: 7 };
+        let newer_major = ApiVersion { major: 4, minor: 0 };
+        let older_major = ApiVersion { major: 2, minor: 0 };
         assert!(API_VERSION.is_compatible_with(newer_minor));
         assert!(!API_VERSION.is_compatible_with(newer_major));
+        assert!(!API_VERSION.is_compatible_with(older_major));
     }
 }
diff --git a/crates/server/src/api/auth.rs b/crates/server/src/api/auth.rs
index 5c5bd9ff6c29e4f8bd332379408c385cc81735f2..084ae369612c444435defb996fa6765c393c0484 100644
--- a/crates/server/src/api/auth.rs
+++ b/crates/server/src/api/auth.rs
@@ -110,6 +110,7 @@ pub async fn signin(
                 expires_at,
                 settings: settings.to_api(),
                 has_keypair,
+                source: halo_server_api::AccountSource::Local,
             })
         })
         .await?;
@@ -232,6 +233,7 @@ fn refresh_in(
             access,
             expires_at,
             settings: settings.to_api(),
+            source: halo_server_api::AccountSource::Local,
         }),
         None,
     ))
diff --git a/crates/server/src/api/members.rs b/crates/server/src/api/members.rs
index 50d42611a8be72572eedf7b34a1d2e70b47036e0..48551291b5a487e5af2d5ab838f3fa565ead7f05 100644
--- a/crates/server/src/api/members.rs
+++ b/crates/server/src/api/members.rs
@@ -591,6 +591,8 @@ pub async fn members(
                     scope: m.scope,
                     admin_removed: m.admin_removed,
                     added_at: m.added_at,
+                    via_rules: Vec::new(),
+                    removed_reason: m.admin_removed.then_some(api::RemovedReason::Admin),
                 })
                 .collect();
             // Log members with no grant row (their user was deleted).
@@ -608,6 +610,8 @@ pub async fn members(
                         scope: scope_from_log(&member.scope),
                         admin_removed: true,
                         added_at: 0,
+                        via_rules: Vec::new(),
+                        removed_reason: Some(api::RemovedReason::Admin),
                     });
                 }
             }
diff --git a/crates/server/tests/api_auth.rs b/crates/server/tests/api_auth.rs
index 9b9d8120e197dbebeb1b5188648b086f384b5d7d..9fbe3d5db1c25621774b679b9f981698f5e838ab 100644
--- a/crates/server/tests/api_auth.rs
+++ b/crates/server/tests/api_auth.rs
@@ -22,7 +22,7 @@ async fn healthz_and_unknown_routes_carry_the_api_header() {
         .await
         .unwrap();
     assert_eq!(resp.status(), StatusCode::OK);
-    assert_eq!(resp.headers()["halo-api"], "2.0");
+    assert_eq!(resp.headers()["halo-api"], "3.0");
     assert_eq!(resp.text().await.unwrap(), "ok");
     let resp = client().get(server.api("/nope")).send().await.unwrap();
     expect_error(resp, 404, ErrorCode::NotFound).await;
diff --git a/crates/server/tests/api_stream.rs b/crates/server/tests/api_stream.rs
index 89e92adcdebacbc8fd73d6708279bd0b5605e377..e968f714e391dd258a692486fa10c619464ffbf0 100644
--- a/crates/server/tests/api_stream.rs
+++ b/crates/server/tests/api_stream.rs
@@ -24,7 +24,7 @@ async fn connect(server: &TestServer) -> Socket {
     let (socket, response) = tokio_tungstenite::connect_async(server.stream_url())
         .await
         .unwrap();
-    assert_eq!(response.headers()["halo-api"], "2.0");
+    assert_eq!(response.headers()["halo-api"], "3.0");
     socket
 }
 
diff --git a/crates/server/tests/common/mod.rs b/crates/server/tests/common/mod.rs
index cf4647ced3f0322421227b189c5517799d01f941..eb159df824cc9cf6aab26c652781a8029c914131 100644
--- a/crates/server/tests/common/mod.rs
+++ b/crates/server/tests/common/mod.rs
@@ -44,7 +44,7 @@ pub async fn sign_in(server: &TestServer, user: &TestUser) -> SignInResponse {
 /// Asserts the status, the Halo-Api header and the error code.
 pub async fn expect_error(resp: Response, status: u16, code: ErrorCode) -> ApiError {
     assert_eq!(resp.status().as_u16(), status);
-    assert_eq!(resp.headers()["halo-api"], "2.0");
+    assert_eq!(resp.headers()["halo-api"], "3.0");
     let err: ApiError = resp.json().await.unwrap();
     assert_eq!(err.code, code, "{}", err.message);
     err
diff --git a/crates/server/tests/server_run.rs b/crates/server/tests/server_run.rs
index 5e17456f3e480c010caf78b77aadb0f2d23140c3..4c02e9f0ae73e17134ce600aecf03df2f3f8f267 100644
--- a/crates/server/tests/server_run.rs
+++ b/crates/server/tests/server_run.rs
@@ -56,7 +56,7 @@ async fn serve_starts_answers_and_creates_a_setup_token() {
         .await
         .unwrap();
     assert_eq!(resp.status(), 200);
-    assert_eq!(resp.headers()["halo-api"], "2.0");
+    assert_eq!(resp.headers()["halo-api"], "3.0");
     let pending: i64 = state
         .db()
         .run_blocking(|conn| -> Result<i64, StoreError> {
@@ -110,7 +110,7 @@ async fn built_in_tls_serves_https() {
     let mut response = String::new();
     tls.read_to_string(&mut response).await.unwrap();
     assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
-    assert!(response.contains("halo-api: 2.0"), "{response}");
+    assert!(response.contains("halo-api: 3.0"), "{response}");
     stop.send(()).unwrap();
     let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
 }
diff --git a/crates/server/tests/web_session.rs b/crates/server/tests/web_session.rs
index ac7f346a7003aff47721778fa204bd8c1962d6b4..cca40201c79151d04196419d8e7f74cd9d8af1ad 100644
--- a/crates/server/tests/web_session.rs
+++ b/crates/server/tests/web_session.rs
@@ -546,7 +546,7 @@ async fn static_assets_and_page_headers() {
         .to_str()
         .unwrap()
         .contains("img-src 'self';"));
-    assert_eq!(page.headers["halo-api"], "2.0");
+    assert_eq!(page.headers["halo-api"], "3.0");
     assert!(field(&page.body, "csrf").is_some());
 
     browser
diff --git a/crates/sync-http/src/driver.rs b/crates/sync-http/src/driver.rs
index f6a76268b8618749409e78ce50e6aa9b8a55df7f..006e7a9bc153f44e658dccb02d37313bf02637a1 100644
--- a/crates/sync-http/src/driver.rs
+++ b/crates/sync-http/src/driver.rs
@@ -488,6 +488,8 @@ async fn stream_session(shared: &Shared, connected: &mut bool) -> StreamEnd {
                 shared.observer.stream_ready();
             }
             StreamEvent::Changed { changed, .. } => shared.poke(changed),
+            // Pending grants are for a Manager's app (Plan L3); ignored for now.
+            StreamEvent::PendingGrants { .. } => {}
             StreamEvent::VaultGone { vault_gone } => shared.gone(vault_gone),
             StreamEvent::MembersChanged { members_changed } => {
                 shared.vault_event(members_changed, VaultEvent::MembersChanged)
diff --git a/crates/sync-http/tests/auth.rs b/crates/sync-http/tests/auth.rs
index 3032e598a4564037d4bcb60e3f349b1b0834c946..8556dc0acdaeec3cd896088977129803641474df 100644
--- a/crates/sync-http/tests/auth.rs
+++ b/crates/sync-http/tests/auth.rs
@@ -226,15 +226,15 @@ async fn fake_server(reply: &'static str) -> String {
 #[tokio::test]
 async fn a_newer_major_version_pauses() {
     let url = fake_server(
-        "HTTP/1.1 200 OK\r\nHalo-Api: 3.0\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"vaults\": []}\n",
+        "HTTP/1.1 200 OK\r\nHalo-Api: 4.0\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"vaults\": []}\n",
     )
     .await;
     let api = ApiClient::new(ServerUrl::parse(&url).unwrap());
     let err = api.vaults("t").await.unwrap_err();
-    assert!(matches!(err, ClientError::UpdateRequired(v) if v.major == 3));
+    assert!(matches!(err, ClientError::UpdateRequired(v) if v.major == 4));
     // A newer minor is fine.
     let url = fake_server(
-        "HTTP/1.1 200 OK\r\nHalo-Api: 2.9\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"vaults\": []}\n",
+        "HTTP/1.1 200 OK\r\nHalo-Api: 3.9\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"vaults\": []}\n",
     )
     .await;
     let api = ApiClient::new(ServerUrl::parse(&url).unwrap());
diff --git a/crates/sync-http/tests/driver.rs b/crates/sync-http/tests/driver.rs
index d8bab75e7d0ca4dc1502add84dd8197584e3a84f..e45cf6e688a9edd5e04bb455b5376bd824bb24d7 100644
--- a/crates/sync-http/tests/driver.rs
+++ b/crates/sync-http/tests/driver.rs
@@ -192,7 +192,7 @@ async fn a_newer_server_pauses_with_update_required() {
                 let _ = s.read(&mut buf).await;
                 let _ = s
                     .write_all(
-                        b"HTTP/1.1 400 Bad Request\r\nHalo-Api: 3.0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
+                        b"HTTP/1.1 400 Bad Request\r\nHalo-Api: 4.0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                     )
                     .await;
             });
@@ -208,7 +208,7 @@ async fn a_newer_server_pauses_with_update_required() {
     .await;
     assert!(matches!(
         s.halted(),
-        Some(SyncState::UpdateRequired { server }) if server.major == 3
+        Some(SyncState::UpdateRequired { server }) if server.major == 4
     ));
 }
 
@@ -250,6 +250,7 @@ async fn a_silent_stream_is_dropped_and_reopened() {
             passphrase_every_days: None,
         },
         has_keypair: true,
+        source: halo_server_api::AccountSource::Local,
     };
     let session = Arc::new(Session::signed_in(api, &resp, Arc::new(Sink::default())));
     let o = Arc::new(Observer::default());
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
feat(server-api): add the directory wire types and move to API 3.0

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````

### Task 2: feat(server): store directory accounts, group rules and pending grants (migration v4)

**Draft commit:** `99088ba` (the tree this task must reproduce outside `docs/`).

**Files:**
- Modify `Cargo.lock`
- Modify `crates/server/Cargo.toml`
- Modify `crates/server/src/api/members.rs`
- Modify `crates/server/src/db.rs`
- Create `crates/server/src/store/directory.rs`
- Modify `crates/server/src/store/members.rs`
- Modify `crates/server/src/store/mod.rs`
- Modify `crates/server/src/store/settings.rs`
- Modify `crates/server/src/store/users.rs`
- Modify `crates/server/src/store/vaults.rs`
- Modify `crates/server/src/web/settings.rs`
- Modify `crates/server/tests/admin.rs`
- Modify `crates/server/tests/web_pages.rs`

**Interfaces:**
- Migration v4 (spec §3.1, R6, R7). Store: `create_directory_user`, `user_by_directory_id`, `directory_users`, `apply_directory_check(conn, user, &DirectoryCheck, now) -> CheckEffect` with `FoundEntry { dn, username, disabled, groups, allowed, admin: Option<bool> }`, `set_user_disabled`, `set_totp_secret`, `clear_totp`; `put_user_groups`, `user_groups`; `create_enrolment`, `take_enrolment`; `SyncStatus`, `get_sync_status`, `put_sync_status`; `RuleRow`, `vault_rules`, `all_rules`, `insert_rule`, `remove_rule`, `admin_remove_rule`; `PendingGrantRow`, `replace_pending_grants`, `pending_grants`, `delete_pending_grant`; `ServerSettings.directory_sync_secs`; `get_ldap_settings`, `put_ldap_settings`; `mark_departed`, `set_via_rules`.

**Tests:** A real v3 database migrates; `apply_directory_check` table (§4.1, §4.2, last admin, admin group unset); enrolments single use and expiry; cascades on user and vault deletion; the other store functions.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 05d357552c30277c6ee436203426f738d00acfcb..51bc40931dc574938f02420946fc7ddb4c3d1663 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1823,6 +1823,7 @@ dependencies = [
  "halo-server",
  "halo-server-api",
  "halo-server-auth",
+ "halo-server-ldap",
  "halo-tls",
  "halo-vault-log",
  "ipnet",
diff --git a/crates/server/Cargo.toml b/crates/server/Cargo.toml
index b1318a6824e24e06407fe6f95310ce269e4dbbd9..9080653b11546bf763935bdf259a586af9cac74a 100644
--- a/crates/server/Cargo.toml
+++ b/crates/server/Cargo.toml
@@ -18,6 +18,7 @@ halo-server-api.workspace = true
 halo-server-auth.workspace = true
 halo-core-vault.workspace = true
 halo-vault-log.workspace = true
+halo-server-ldap.workspace = true
 serde.workspace = true
 serde_json.workspace = true
 uuid.workspace = true
diff --git a/crates/server/src/api/members.rs b/crates/server/src/api/members.rs
index 48551291b5a487e5af2d5ab838f3fa565ead7f05..20b3963a9898d59ff414661621f9b1c8fae8ee5a 100644
--- a/crates/server/src/api/members.rs
+++ b/crates/server/src/api/members.rs
@@ -591,8 +591,8 @@ pub async fn members(
                     scope: m.scope,
                     admin_removed: m.admin_removed,
                     added_at: m.added_at,
-                    via_rules: Vec::new(),
-                    removed_reason: m.admin_removed.then_some(api::RemovedReason::Admin),
+                    via_rules: m.via_rules,
+                    removed_reason: m.removed_reason,
                 })
                 .collect();
             // Log members with no grant row (their user was deleted).
diff --git a/crates/server/src/db.rs b/crates/server/src/db.rs
index 61c0a6dc8a8405ef893fe2dae704f433d14bfc22..a4c336f2561d4a0112b317a37625993e6336fdd6 100644
--- a/crates/server/src/db.rs
+++ b/crates/server/src/db.rs
@@ -194,6 +194,85 @@ pub const MIGRATIONS: &[&str] = &[
         PRIMARY KEY (rotation_id, id)
     );
     "#,
+    // v4: LDAP / Active Directory (slice 4, spec §3.1, §5.4, §5.5).
+    //
+    // `users.source` is `local` | `ldap`; `directory_id` is the directory's
+    // immutable id (unique); `disabled_by` is `admin` | `directory` while
+    // `disabled = 1` (the `disabled` flag stays the single truth, so every
+    // slice 1-3 query still works); `directory_state` is `active` |
+    // `disabled` | `gone`. Existing disabled users were disabled by an admin.
+    //
+    // `user_groups` caches each directory user's groups (normalised DNs,
+    // written at every directory check); `vault_rules` mirrors the live rules
+    // of each vault's log (`role` is `viewer` | `editor`; `scope` is the JSON
+    // `"all"` | `"none"` | `{"selected":[uuid,...]}`, the same text `grants`
+    // uses; `admin_removed_at` is set when an admin deleted the rule);
+    // `pending_grants.rule_ids` is a JSON array of rule uuids.
+    // `grants.removed_reason` is `admin` | `directory` when `admin_removed_at`
+    // is set (earlier removals were by an admin); `grants.via_rules` is a JSON
+    // array of the rule uuids the member's latest `add`/`change` named, NULL
+    // for a manual member (kept in step when entries are appended, instead of
+    // replaying the log on every members listing).
+    // `ldap_sync` holds the one row `put_sync_status` writes.
+    r#"
+    ALTER TABLE users ADD COLUMN source TEXT NOT NULL DEFAULT 'local';
+    ALTER TABLE users ADD COLUMN directory_id TEXT;
+    ALTER TABLE users ADD COLUMN directory_dn TEXT;
+    ALTER TABLE users ADD COLUMN disabled_by TEXT;
+    ALTER TABLE users ADD COLUMN directory_state TEXT;
+    ALTER TABLE users ADD COLUMN directory_checked_at INTEGER;
+    ALTER TABLE users ADD COLUMN admin_from_directory INTEGER NOT NULL DEFAULT 0;
+    UPDATE users SET disabled_by = 'admin' WHERE disabled = 1;
+    CREATE UNIQUE INDEX users_directory_id ON users(directory_id)
+        WHERE directory_id IS NOT NULL;
+
+    CREATE TABLE user_groups (
+        user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
+        group_dn TEXT NOT NULL,
+        PRIMARY KEY (user_id, group_dn)
+    );
+    CREATE INDEX user_groups_group ON user_groups(group_dn);
+    CREATE TABLE totp_enrolments (
+        token_hash BLOB PRIMARY KEY,
+        user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
+        secret BLOB NOT NULL,
+        expires_at INTEGER NOT NULL
+    );
+    CREATE TABLE ldap_sync (
+        id INTEGER PRIMARY KEY CHECK (id = 1),
+        started_at INTEGER,
+        finished_at INTEGER,
+        outcome TEXT,
+        counts TEXT,
+        error TEXT,
+        paused_gone INTEGER
+    );
+    CREATE TABLE vault_rules (
+        vault_id BLOB NOT NULL REFERENCES vaults(id) ON DELETE CASCADE,
+        rule_id BLOB NOT NULL,
+        group_dn TEXT NOT NULL,
+        group_name TEXT NOT NULL,
+        role TEXT NOT NULL,
+        scope TEXT NOT NULL,
+        created_at INTEGER NOT NULL,
+        admin_removed_at INTEGER,
+        PRIMARY KEY (vault_id, rule_id)
+    );
+    CREATE INDEX vault_rules_group ON vault_rules(group_dn);
+    CREATE TABLE pending_grants (
+        vault_id BLOB NOT NULL REFERENCES vaults(id) ON DELETE CASCADE,
+        user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
+        role TEXT NOT NULL,
+        scope TEXT NOT NULL,
+        rule_ids TEXT NOT NULL,
+        created_at INTEGER NOT NULL,
+        PRIMARY KEY (vault_id, user_id)
+    );
+
+    ALTER TABLE grants ADD COLUMN removed_reason TEXT;
+    ALTER TABLE grants ADD COLUMN via_rules TEXT;
+    UPDATE grants SET removed_reason = 'admin' WHERE admin_removed_at IS NOT NULL;
+    "#,
 ];
 
 /// Opens a connection with the server's pragmas (WAL, foreign keys, busy wait).
@@ -403,10 +482,15 @@ mod tests {
             "server_settings",
             "setup_tokens",
             "staged_records",
+            "ldap_sync",
+            "pending_grants",
             "throttle",
+            "totp_enrolments",
+            "user_groups",
             "user_keys",
             "users",
             "vault_log",
+            "vault_rules",
             "vault_seq",
             "vaults",
         ] {
@@ -444,7 +528,11 @@ mod tests {
             let conn = open_connection(&path).unwrap();
             conn.execute_batch(MIGRATIONS[0]).unwrap();
             conn.pragma_update(None, "user_version", 1).unwrap();
-            crate::store::create_user(&conn, "ada", true, 5).unwrap();
+            conn.execute(
+                "INSERT INTO users (id, username, is_admin, created_at) VALUES (?1, 'ada', 1, 5)",
+                [uuid::Uuid::new_v4()],
+            )
+            .unwrap();
             let version: u32 = conn
                 .pragma_query_value(None, "user_version", |row| row.get(0))
                 .unwrap();
@@ -593,6 +681,114 @@ mod tests {
         .unwrap();
     }
 
+    #[test]
+    fn a_v3_database_migrates_to_v4_keeping_users_and_marking_disabled_ones_admin() {
+        let dir = tempfile::tempdir().unwrap();
+        let path = dir.path().join("halo.db");
+        let (ada, bob, vault) = (
+            uuid::Uuid::new_v4(),
+            uuid::Uuid::new_v4(),
+            uuid::Uuid::new_v4(),
+        );
+        {
+            let conn = open_connection(&path).unwrap();
+            for sql in &MIGRATIONS[..3] {
+                conn.execute_batch(sql).unwrap();
+            }
+            conn.pragma_update(None, "user_version", 3).unwrap();
+            for (id, name, admin, disabled) in [(ada, "ada", 1, 0), (bob, "bob", 0, 1)] {
+                conn.execute(
+                    "INSERT INTO users (id, username, is_admin, disabled, created_at)
+                     VALUES (?1, ?2, ?3, ?4, 1)",
+                    rusqlite::params![id, name, admin, disabled],
+                )
+                .unwrap();
+            }
+            conn.execute(
+                "INSERT INTO vaults (id, owner_id, created_at) VALUES (?1, ?2, 2)",
+                rusqlite::params![vault, ada],
+            )
+            .unwrap();
+            for (user, removed) in [(ada, None), (bob, Some(7))] {
+                conn.execute(
+                    "INSERT INTO grants (vault_id, user_id, role, scope, wrapped_vk, created_at,
+                                         admin_removed_at)
+                     VALUES (?1, ?2, 'viewer', '\"all\"', x'01', 2, ?3)",
+                    rusqlite::params![vault, user, removed],
+                )
+                .unwrap();
+            }
+        }
+        let db = Db::open(&path).unwrap();
+        db.run_blocking(|conn| -> Result<(), StoreError> {
+            let version: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
+            assert_eq!(version, MIGRATIONS.len() as u32);
+            let users = crate::store::list_users(conn)?;
+            let view: Vec<_> = users
+                .iter()
+                .map(|u| {
+                    (
+                        u.username.as_str(),
+                        u.is_admin,
+                        u.disabled,
+                        u.source,
+                        u.disabled_by,
+                        u.directory_state,
+                        u.admin_from_directory,
+                    )
+                })
+                .collect();
+            assert_eq!(
+                view,
+                [
+                    (
+                        "ada",
+                        true,
+                        false,
+                        halo_server_api::AccountSource::Local,
+                        None,
+                        None,
+                        false
+                    ),
+                    (
+                        "bob",
+                        false,
+                        true,
+                        halo_server_api::AccountSource::Local,
+                        Some(crate::store::DisabledBy::Admin),
+                        None,
+                        false
+                    ),
+                ]
+            );
+            let members = crate::store::list_members(conn, vault)?;
+            let reasons: Vec<_> = members
+                .iter()
+                .map(|m| (m.admin_removed, m.removed_reason, m.via_rules.len()))
+                .collect();
+            assert_eq!(
+                reasons,
+                [
+                    (false, None, 0),
+                    (true, Some(halo_server_api::RemovedReason::Admin), 0)
+                ]
+            );
+            for table in [
+                "user_groups",
+                "totp_enrolments",
+                "ldap_sync",
+                "vault_rules",
+                "pending_grants",
+            ] {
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
diff --git a/crates/server/src/store/directory.rs b/crates/server/src/store/directory.rs
new file mode 100644
index 0000000000000000000000000000000000000000..703f9ccb726a5927f5d19eec7408d72f87ebbea6
--- /dev/null
+++ b/crates/server/src/store/directory.rs
@@ -0,0 +1,743 @@
+//! Directory state: cached group membership, TOTP enrolments, the sync
+//! status, the mirror of each vault's group rules, and pending grants.
+//!
+//! Stored forms (documented here so later tasks agree):
+//! - Group DNs are stored through [`halo_server_ldap::normalize_dn`], so
+//!   comparisons are plain string equality.
+//! - A rule's or pending grant's `role` is `"viewer"` or `"editor"` (the
+//!   same text `grants.role` uses; `"manager"` is never stored here).
+//! - `scope` is JSON: `"all"`, `"none"` or `{"selected":["<uuid>",...]}`
+//!   (the same text `grants.scope` uses).
+//! - `rule_ids` is a JSON array of rule UUID strings, ascending.
+
+use halo_server_auth::{new_token, NewToken, TokenHash};
+use halo_server_ldap::normalize_dn;
+use halo_vault_log::{Role, Rule, Scope};
+use rusqlite::{params, Connection, OptionalExtension};
+use serde::{Deserialize, Serialize};
+use uuid::Uuid;
+
+use crate::StoreError;
+
+/// How long an in-app TOTP enrolment token lives.
+pub const ENROLMENT_TTL_SECS: i64 = 600;
+
+// ---- group cache (R6) ----
+
+/// Replaces the cached groups of a directory user (DNs are normalised;
+/// duplicates collapse).
+pub fn put_user_groups(
+    conn: &Connection,
+    user_id: Uuid,
+    groups: &[String],
+) -> Result<(), StoreError> {
+    conn.execute("DELETE FROM user_groups WHERE user_id = ?1", [user_id])?;
+    let mut stmt = conn
+        .prepare_cached("INSERT OR IGNORE INTO user_groups (user_id, group_dn) VALUES (?1, ?2)")?;
+    for group in groups {
+        stmt.execute(params![user_id, normalize_dn(group)])?;
+    }
+    Ok(())
+}
+
+/// The user's cached group DNs (normalised), sorted.
+pub fn user_groups(conn: &Connection, user_id: Uuid) -> Result<Vec<String>, StoreError> {
+    let mut stmt =
+        conn.prepare("SELECT group_dn FROM user_groups WHERE user_id = ?1 ORDER BY group_dn")?;
+    let rows = stmt.query_map([user_id], |row| row.get(0))?;
+    Ok(rows.collect::<Result<_, _>>()?)
+}
+
+// ---- TOTP enrolments ----
+
+/// Starts an enrolment for the user with a fresh `secret`, replacing any
+/// earlier one of theirs. The returned token goes to the client; only its
+/// hash is stored. Valid for [`ENROLMENT_TTL_SECS`].
+pub fn create_enrolment(
+    conn: &Connection,
+    user_id: Uuid,
+    secret: &[u8],
+    now: i64,
+) -> Result<NewToken, StoreError> {
+    conn.execute("DELETE FROM totp_enrolments WHERE user_id = ?1", [user_id])?;
+    conn.execute("DELETE FROM totp_enrolments WHERE expires_at <= ?1", [now])?;
+    let token = new_token();
+    conn.execute(
+        "INSERT INTO totp_enrolments (token_hash, user_id, secret, expires_at)
+         VALUES (?1, ?2, ?3, ?4)",
+        params![
+            token.hash.as_bytes(),
+            user_id,
+            secret,
+            now + ENROLMENT_TTL_SECS
+        ],
+    )?;
+    Ok(token)
+}
+
+/// Consumes an enrolment (single use: a wrong code afterwards starts over):
+/// `(user id, secret)` if the token is known and not expired. An expired row
+/// is deleted and reported as `None`.
+pub fn take_enrolment(
+    conn: &Connection,
+    hash: &TokenHash,
+    now: i64,
+) -> Result<Option<(Uuid, Vec<u8>)>, StoreError> {
+    let row: Option<(Uuid, Vec<u8>, i64)> = conn
+        .query_row(
+            "SELECT user_id, secret, expires_at FROM totp_enrolments WHERE token_hash = ?1",
+            [hash.as_bytes()],
+            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
+        )
+        .optional()?;
+    let Some((user, secret, expires_at)) = row else {
+        return Ok(None);
+    };
+    // Delete first: of two racing takers only one deletes the row.
+    let deleted = conn.execute(
+        "DELETE FROM totp_enrolments WHERE token_hash = ?1",
+        [hash.as_bytes()],
+    )?;
+    Ok((deleted == 1 && now < expires_at).then_some((user, secret)))
+}
+
+// ---- sync status ----
+
+/// How a sync run ended.
+#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
+#[serde(rename_all = "snake_case")]
+pub enum SyncOutcome {
+    Ok,
+    Failed,
+    /// The safety brake stopped it with nothing applied (`paused_gone` users
+    /// would have been marked gone).
+    Paused,
+}
+
+/// What a sync run did or would do.
+#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
+pub struct SyncCounts {
+    pub checked: u32,
+    pub disabled: u32,
+    pub enabled: u32,
+    pub gone: u32,
+    pub pending: u32,
+    pub removed: u32,
+}
+
+/// The single `ldap_sync` row.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct SyncStatus {
+    pub started_at: Option<i64>,
+    pub finished_at: Option<i64>,
+    pub outcome: SyncOutcome,
+    pub counts: SyncCounts,
+    pub error: Option<String>,
+    /// With `Paused`: how many users would be marked gone.
+    pub paused_gone: Option<u32>,
+}
+
+fn outcome_text(outcome: SyncOutcome) -> &'static str {
+    match outcome {
+        SyncOutcome::Ok => "ok",
+        SyncOutcome::Failed => "failed",
+        SyncOutcome::Paused => "paused",
+    }
+}
+
+/// The last sync run's status, or `None` if none ever ran.
+pub fn get_sync_status(conn: &Connection) -> Result<Option<SyncStatus>, StoreError> {
+    let row = conn
+        .query_row(
+            "SELECT started_at, finished_at, outcome, counts, error, paused_gone
+             FROM ldap_sync WHERE id = 1",
+            [],
+            |row| {
+                Ok((
+                    row.get::<_, Option<i64>>(0)?,
+                    row.get::<_, Option<i64>>(1)?,
+                    row.get::<_, Option<String>>(2)?,
+                    row.get::<_, Option<String>>(3)?,
+                    row.get::<_, Option<String>>(4)?,
+                    row.get::<_, Option<u32>>(5)?,
+                ))
+            },
+        )
+        .optional()?;
+    let Some((started_at, finished_at, outcome, counts, error, paused_gone)) = row else {
+        return Ok(None);
+    };
+    let outcome = match outcome.as_deref() {
+        Some("ok") => SyncOutcome::Ok,
+        Some("failed") => SyncOutcome::Failed,
+        Some("paused") => SyncOutcome::Paused,
+        _ => return Err(StoreError::Corrupt("sync outcome")),
+    };
+    let counts = match counts {
+        Some(text) => {
+            serde_json::from_str(&text).map_err(|_| StoreError::Corrupt("sync counts"))?
+        }
+        None => SyncCounts::default(),
+    };
+    Ok(Some(SyncStatus {
+        started_at,
+        finished_at,
+        outcome,
+        counts,
+        error,
+        paused_gone,
+    }))
+}
+
+/// Replaces the status row.
+pub fn put_sync_status(conn: &Connection, status: &SyncStatus) -> Result<(), StoreError> {
+    let counts =
+        serde_json::to_string(&status.counts).map_err(|_| StoreError::Corrupt("sync counts"))?;
+    conn.execute(
+        "INSERT INTO ldap_sync (id, started_at, finished_at, outcome, counts, error, paused_gone)
+         VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6)
+         ON CONFLICT (id) DO UPDATE SET
+           started_at = excluded.started_at, finished_at = excluded.finished_at,
+           outcome = excluded.outcome, counts = excluded.counts, error = excluded.error,
+           paused_gone = excluded.paused_gone",
+        params![
+            status.started_at,
+            status.finished_at,
+            outcome_text(status.outcome),
+            counts,
+            status.error,
+            status.paused_gone
+        ],
+    )?;
+    Ok(())
+}
+
+// ---- role / scope text ----
+
+fn role_text(role: Role) -> Result<&'static str, StoreError> {
+    match role {
+        Role::Viewer => Ok("viewer"),
+        Role::Editor => Ok("editor"),
+        // A Manager rule is refused by the log.
+        Role::Manager => Err(StoreError::Corrupt("manager rule")),
+    }
+}
+
+fn role_parse(text: &str) -> Result<Role, StoreError> {
+    match text {
+        "viewer" => Ok(Role::Viewer),
+        "editor" => Ok(Role::Editor),
+        _ => Err(StoreError::Corrupt("rule role")),
+    }
+}
+
+fn scope_text(scope: &Scope) -> String {
+    match scope {
+        Scope::All => "\"all\"".to_string(),
+        Scope::None => "\"none\"".to_string(),
+        Scope::Selected(ids) => serde_json::json!({ "selected": ids }).to_string(),
+    }
+}
+
+fn scope_parse(text: &str) -> Result<Scope, StoreError> {
+    #[derive(Deserialize)]
+    #[serde(rename_all = "snake_case")]
+    enum Wire {
+        All,
+        None,
+        Selected(Vec<Uuid>),
+    }
+    Ok(
+        match serde_json::from_str(text).map_err(|_| StoreError::Corrupt("rule scope"))? {
+            Wire::All => Scope::All,
+            Wire::None => Scope::None,
+            Wire::Selected(ids) => Scope::Selected(ids),
+        },
+    )
+}
+
+// ---- rules (R7) ----
+
+/// A group rule as mirrored from the vault's log.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct RuleRow {
+    pub rule_id: Uuid,
+    /// Normalised DN.
+    pub group_dn: String,
+    pub group_name: String,
+    pub role: Role,
+    pub scope: Scope,
+    pub created_at: i64,
+    /// Set when a server admin deleted the rule: it produces no pending
+    /// grants and counts as not matching, until a Manager signs
+    /// `rule_remove` (which deletes the row).
+    pub admin_removed_at: Option<i64>,
+}
+
+const RULE_COLUMNS: &str =
+    "rule_id, group_dn, group_name, role, scope, created_at, admin_removed_at";
+
+fn rule_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<RuleRow, StoreError>> {
+    let role: String = row.get(3)?;
+    let scope: String = row.get(4)?;
+    let base = (
+        row.get(0)?,
+        row.get(1)?,
+        row.get(2)?,
+        row.get(5)?,
+        row.get(6)?,
+    );
+    Ok((|| {
+        Ok(RuleRow {
+            rule_id: base.0,
+            group_dn: base.1,
+            group_name: base.2,
+            role: role_parse(&role)?,
+            scope: scope_parse(&scope)?,
+            created_at: base.3,
+            admin_removed_at: base.4,
+        })
+    })())
+}
+
+/// The vault's rules (admin-removed ones included), oldest first.
+pub fn vault_rules(conn: &Connection, vault_id: Uuid) -> Result<Vec<RuleRow>, StoreError> {
+    let mut stmt = conn.prepare(&format!(
+        "SELECT {RULE_COLUMNS} FROM vault_rules WHERE vault_id = ?1 ORDER BY created_at, rule_id"
+    ))?;
+    let rows = stmt.query_map([vault_id], rule_from_row)?;
+    rows.map(|r| r?).collect()
+}
+
+/// Every vault's rules, by vault then age.
+pub fn all_rules(conn: &Connection) -> Result<Vec<(Uuid, RuleRow)>, StoreError> {
+    let mut stmt = conn.prepare(&format!(
+        "SELECT {RULE_COLUMNS}, vault_id FROM vault_rules
+         ORDER BY vault_id, created_at, rule_id"
+    ))?;
+    let rows = stmt.query_map([], |row| Ok((row.get::<_, Uuid>(7)?, rule_from_row(row)?)))?;
+    let mut out = Vec::new();
+    for row in rows {
+        let (vault, rule) = row?;
+        out.push((vault, rule?));
+    }
+    Ok(out)
+}
+
+/// Mirrors a `rule_add` entry (the DN is normalised). A rule id already
+/// present is a constraint error (the log refuses reuse).
+pub fn insert_rule(
+    conn: &Connection,
+    vault_id: Uuid,
+    rule: &Rule,
+    now: i64,
+) -> Result<(), StoreError> {
+    conn.execute(
+        "INSERT INTO vault_rules (vault_id, rule_id, group_dn, group_name, role, scope, created_at)
+         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
+        params![
+            vault_id,
+            rule.id,
+            normalize_dn(&rule.group_dn),
+            rule.group_name,
+            role_text(rule.role)?,
+            scope_text(&rule.scope),
+            now
+        ],
+    )?;
+    Ok(())
+}
+
+/// Mirrors a `rule_remove` entry. False if there was no such rule.
+pub fn remove_rule(conn: &Connection, vault_id: Uuid, rule_id: Uuid) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "DELETE FROM vault_rules WHERE vault_id = ?1 AND rule_id = ?2",
+        params![vault_id, rule_id],
+    )? == 1)
+}
+
+/// A server admin's deletion of a rule: sets `admin_removed_at`. False if no
+/// such rule or already marked.
+pub fn admin_remove_rule(
+    conn: &Connection,
+    vault_id: Uuid,
+    rule_id: Uuid,
+    now: i64,
+) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "UPDATE vault_rules SET admin_removed_at = ?3
+         WHERE vault_id = ?1 AND rule_id = ?2 AND admin_removed_at IS NULL",
+        params![vault_id, rule_id, now],
+    )? == 1)
+}
+
+// ---- pending grants (§5.4) ----
+
+/// A grant a Manager's app should sign for a directory user.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct PendingGrantRow {
+    pub user_id: Uuid,
+    pub role: Role,
+    pub scope: Scope,
+    /// The rules behind the result, ascending.
+    pub rule_ids: Vec<Uuid>,
+    pub created_at: i64,
+}
+
+/// Replaces the vault's pending grants with `rows`.
+pub fn replace_pending_grants(
+    conn: &Connection,
+    vault_id: Uuid,
+    rows: &[PendingGrantRow],
+) -> Result<(), StoreError> {
+    conn.execute("DELETE FROM pending_grants WHERE vault_id = ?1", [vault_id])?;
+    let mut stmt = conn.prepare_cached(
+        "INSERT INTO pending_grants (vault_id, user_id, role, scope, rule_ids, created_at)
+         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
+    )?;
+    for row in rows {
+        stmt.execute(params![
+            vault_id,
+            row.user_id,
+            role_text(row.role)?,
+            scope_text(&row.scope),
+            serde_json::to_string(&row.rule_ids).map_err(|_| StoreError::Corrupt("rule ids"))?,
+            row.created_at
+        ])?;
+    }
+    Ok(())
+}
+
+/// The vault's pending grants, oldest first.
+pub fn pending_grants(
+    conn: &Connection,
+    vault_id: Uuid,
+) -> Result<Vec<PendingGrantRow>, StoreError> {
+    let mut stmt = conn.prepare(
+        "SELECT user_id, role, scope, rule_ids, created_at FROM pending_grants
+         WHERE vault_id = ?1 ORDER BY created_at, user_id",
+    )?;
+    let rows = stmt.query_map([vault_id], |row| {
+        let role: String = row.get(1)?;
+        let scope: String = row.get(2)?;
+        let ids: String = row.get(3)?;
+        Ok((|| {
+            Ok(PendingGrantRow {
+                user_id: row.get(0)?,
+                role: role_parse(&role)?,
+                scope: scope_parse(&scope)?,
+                rule_ids: serde_json::from_str(&ids)
+                    .map_err(|_| StoreError::Corrupt("rule ids"))?,
+                created_at: row.get(4)?,
+            })
+        })())
+    })?;
+    rows.map(|r: rusqlite::Result<Result<PendingGrantRow, StoreError>>| r?)
+        .collect()
+}
+
+/// Drops one pending grant (it was fulfilled). False if none.
+pub fn delete_pending_grant(
+    conn: &Connection,
+    vault_id: Uuid,
+    user_id: Uuid,
+) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "DELETE FROM pending_grants WHERE vault_id = ?1 AND user_id = ?2",
+        params![vault_id, user_id],
+    )? == 1)
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+    use crate::store::fixtures::user_with_keys;
+    use crate::store::{create_vault, delete_user, test_conn};
+    use halo_server_auth::hash_token;
+
+    fn rule(n: u128, dn: &str, role: Role, scope: Scope) -> Rule {
+        Rule {
+            id: Uuid::from_u128(n),
+            group_dn: dn.into(),
+            group_name: "Ops".into(),
+            role,
+            scope,
+        }
+    }
+
+    #[test]
+    fn groups_are_cached_normalised_and_replaced() {
+        let conn = test_conn();
+        let ada = user_with_keys(&conn, "ada");
+        let bob = user_with_keys(&conn, "bob");
+        put_user_groups(
+            &conn,
+            ada,
+            &[
+                "CN=Ops, OU=Groups,DC=Halo,DC=Test".into(),
+                "cn=ops,ou=groups,dc=halo,dc=test".into(),
+                "cn=dev,ou=groups,dc=halo,dc=test".into(),
+            ],
+        )
+        .unwrap();
+        put_user_groups(&conn, bob, &["cn=x,dc=t".into()]).unwrap();
+        let groups = user_groups(&conn, ada).unwrap();
+        assert_eq!(groups.len(), 2, "duplicates collapse: {groups:?}");
+        assert!(groups.iter().all(|g| *g == normalize_dn(g)));
+        put_user_groups(&conn, ada, &[]).unwrap();
+        assert!(user_groups(&conn, ada).unwrap().is_empty());
+        assert_eq!(user_groups(&conn, bob).unwrap().len(), 1);
+        delete_user(&conn, bob).unwrap();
+        let left: i64 = conn
+            .query_row("SELECT COUNT(*) FROM user_groups", [], |r| r.get(0))
+            .unwrap();
+        assert_eq!(left, 0, "deleting the user drops the cache");
+    }
+
+    #[test]
+    fn enrolments_are_single_use_expire_and_are_replaced() {
+        let conn = test_conn();
+        let ada = user_with_keys(&conn, "ada");
+        let first = create_enrolment(&conn, ada, &[1; 20], 100).unwrap();
+        let second = create_enrolment(&conn, ada, &[2; 20], 101).unwrap();
+        assert!(take_enrolment(&conn, &first.hash, 102).unwrap().is_none());
+        assert_eq!(
+            take_enrolment(&conn, &second.hash, 102).unwrap(),
+            Some((ada, vec![2; 20]))
+        );
+        assert!(
+            take_enrolment(&conn, &second.hash, 102).unwrap().is_none(),
+            "single use"
+        );
+        assert!(take_enrolment(&conn, &hash_token("nope"), 0)
+            .unwrap()
+            .is_none());
+        // Ten minutes, exclusive.
+        let t = create_enrolment(&conn, ada, &[3; 20], 1000).unwrap();
+        assert!(take_enrolment(&conn, &t.hash, 1000 + ENROLMENT_TTL_SECS)
+            .unwrap()
+            .is_none());
+        assert!(
+            take_enrolment(&conn, &t.hash, 1001).unwrap().is_none(),
+            "an expired take still consumed it"
+        );
+        let t = create_enrolment(&conn, ada, &[4; 20], 2000).unwrap();
+        assert!(
+            take_enrolment(&conn, &t.hash, 2000 + ENROLMENT_TTL_SECS - 1)
+                .unwrap()
+                .is_some()
+        );
+    }
+
+    #[test]
+    fn sync_status_round_trips_and_is_one_row() {
+        let conn = test_conn();
+        assert!(get_sync_status(&conn).unwrap().is_none());
+        let ok = SyncStatus {
+            started_at: Some(10),
+            finished_at: Some(12),
+            outcome: SyncOutcome::Ok,
+            counts: SyncCounts {
+                checked: 5,
+                disabled: 1,
+                enabled: 2,
+                gone: 3,
+                pending: 4,
+                removed: 6,
+            },
+            error: None,
+            paused_gone: None,
+        };
+        put_sync_status(&conn, &ok).unwrap();
+        assert_eq!(get_sync_status(&conn).unwrap().unwrap(), ok);
+        let paused = SyncStatus {
+            outcome: SyncOutcome::Paused,
+            paused_gone: Some(40),
+            error: Some("boom".into()),
+            ..ok.clone()
+        };
+        put_sync_status(&conn, &paused).unwrap();
+        assert_eq!(get_sync_status(&conn).unwrap().unwrap(), paused);
+        let failed = SyncStatus {
+            outcome: SyncOutcome::Failed,
+            finished_at: None,
+            ..paused
+        };
+        put_sync_status(&conn, &failed).unwrap();
+        assert_eq!(get_sync_status(&conn).unwrap().unwrap(), failed);
+        let rows: i64 = conn
+            .query_row("SELECT COUNT(*) FROM ldap_sync", [], |r| r.get(0))
+            .unwrap();
+        assert_eq!(rows, 1);
+    }
+
+    fn vault(conn: &Connection) -> Uuid {
+        let owner = user_with_keys(conn, "owner");
+        let vault = Uuid::new_v4();
+        create_vault(conn, vault, owner, &[1], 1).unwrap();
+        vault
+    }
+
+    #[test]
+    fn rules_are_mirrored_removed_and_admin_removed() {
+        let conn = test_conn();
+        let (v1, v2) = (vault(&conn), {
+            let o = user_with_keys(&conn, "o2");
+            let v = Uuid::new_v4();
+            create_vault(&conn, v, o, &[1], 1).unwrap();
+            v
+        });
+        let selected = Scope::Selected(vec![Uuid::from_u128(5), Uuid::from_u128(6)]);
+        insert_rule(
+            &conn,
+            v1,
+            &rule(1, "CN=Ops, DC=Halo", Role::Viewer, Scope::All),
+            10,
+        )
+        .unwrap();
+        insert_rule(
+            &conn,
+            v1,
+            &rule(2, "cn=dev,dc=halo", Role::Editor, selected.clone()),
+            11,
+        )
+        .unwrap();
+        insert_rule(
+            &conn,
+            v2,
+            &rule(3, "cn=x,dc=halo", Role::Editor, Scope::None),
+            12,
+        )
+        .unwrap();
+        assert!(insert_rule(&conn, v1, &rule(1, "cn=y", Role::Viewer, Scope::All), 13).is_err());
+        assert!(
+            insert_rule(&conn, v1, &rule(9, "cn=y", Role::Manager, Scope::All), 13).is_err(),
+            "no Manager rules"
+        );
+
+        let rows = vault_rules(&conn, v1).unwrap();
+        assert_eq!(
+            rows.iter().map(|r| r.rule_id.as_u128()).collect::<Vec<_>>(),
+            [1, 2]
+        );
+        assert_eq!(rows[0].group_dn, normalize_dn("CN=Ops, DC=Halo"));
+        assert_eq!(
+            (rows[0].role, rows[0].scope.clone(), rows[0].created_at),
+            (Role::Viewer, Scope::All, 10)
+        );
+        assert_eq!(
+            (rows[1].role, rows[1].scope.clone()),
+            (Role::Editor, selected)
+        );
+        assert_eq!(rows[0].group_name, "Ops");
+        assert_eq!(vault_rules(&conn, v2).unwrap()[0].scope, Scope::None);
+        assert_eq!(all_rules(&conn).unwrap().len(), 3);
+        assert!(all_rules(&conn)
+            .unwrap()
+            .iter()
+            .any(|(v, r)| *v == v2 && r.rule_id.as_u128() == 3));
+
+        assert!(admin_remove_rule(&conn, v1, rows[0].rule_id, 20).unwrap());
+        assert!(!admin_remove_rule(&conn, v1, rows[0].rule_id, 21).unwrap());
+        assert!(!admin_remove_rule(&conn, v1, Uuid::new_v4(), 21).unwrap());
+        assert_eq!(
+            vault_rules(&conn, v1).unwrap()[0].admin_removed_at,
+            Some(20)
+        );
+        assert!(remove_rule(&conn, v1, rows[0].rule_id).unwrap());
+        assert!(!remove_rule(&conn, v1, rows[0].rule_id).unwrap());
+        assert_eq!(vault_rules(&conn, v1).unwrap().len(), 1);
+    }
+
+    #[test]
+    fn pending_grants_are_replaced_listed_and_deleted() {
+        let conn = test_conn();
+        let v = vault(&conn);
+        let (a, b) = (user_with_keys(&conn, "a"), user_with_keys(&conn, "b"));
+        let row = |user, role, scope, ids: &[u128], at| PendingGrantRow {
+            user_id: user,
+            role,
+            scope,
+            rule_ids: ids.iter().map(|n| Uuid::from_u128(*n)).collect(),
+            created_at: at,
+        };
+        let first = [
+            row(b, Role::Viewer, Scope::All, &[1], 20),
+            row(
+                a,
+                Role::Editor,
+                Scope::Selected(vec![Uuid::from_u128(7)]),
+                &[1, 2],
+                10,
+            ),
+        ];
+        replace_pending_grants(&conn, v, &first).unwrap();
+        let listed = pending_grants(&conn, v).unwrap();
+        assert_eq!(listed, [first[1].clone(), first[0].clone()]);
+        replace_pending_grants(&conn, v, &first[..1]).unwrap();
+        assert_eq!(pending_grants(&conn, v).unwrap(), [first[0].clone()]);
+        assert!(delete_pending_grant(&conn, v, b).unwrap());
+        assert!(!delete_pending_grant(&conn, v, b).unwrap());
+        assert!(pending_grants(&conn, v).unwrap().is_empty());
+        replace_pending_grants(&conn, v, &first).unwrap();
+        delete_user(&conn, a).unwrap();
+        assert_eq!(
+            pending_grants(&conn, v).unwrap().len(),
+            1,
+            "a user's go with them"
+        );
+        insert_rule(&conn, v, &rule(1, "cn=a", Role::Viewer, Scope::All), 1).unwrap();
+        crate::store::delete_vault(&conn, v, 50).unwrap().unwrap();
+        assert!(vault_rules(&conn, v).unwrap().is_empty());
+        assert!(pending_grants(&conn, v).unwrap().is_empty());
+    }
+
+    #[test]
+    fn deleting_a_user_cascades_and_tombstoning_a_vault_clears_its_rules_and_pending() {
+        let conn = test_conn();
+        let v = vault(&conn);
+        let (a, b) = (user_with_keys(&conn, "a"), user_with_keys(&conn, "b"));
+        let count = |table: &str| -> i64 {
+            conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
+                .unwrap()
+        };
+        for user in [a, b] {
+            put_user_groups(&conn, user, &["cn=g,dc=t".into()]).unwrap();
+            create_enrolment(&conn, user, &[1; 20], 1).unwrap();
+        }
+        let pending = |user| PendingGrantRow {
+            user_id: user,
+            role: Role::Viewer,
+            scope: Scope::All,
+            rule_ids: vec![Uuid::from_u128(1)],
+            created_at: 1,
+        };
+        replace_pending_grants(&conn, v, &[pending(a), pending(b)]).unwrap();
+        insert_rule(&conn, v, &rule(1, "cn=g,dc=t", Role::Viewer, Scope::All), 1).unwrap();
+        assert_eq!(
+            (
+                count("user_groups"),
+                count("pending_grants"),
+                count("totp_enrolments")
+            ),
+            (2, 2, 2)
+        );
+        delete_user(&conn, a).unwrap();
+        assert_eq!(
+            (
+                count("user_groups"),
+                count("pending_grants"),
+                count("totp_enrolments")
+            ),
+            (1, 1, 1)
+        );
+        assert_eq!(
+            count("vault_rules"),
+            1,
+            "rules belong to the vault, not users"
+        );
+        crate::store::delete_vault(&conn, v, 9).unwrap().unwrap();
+        assert_eq!((count("vault_rules"), count("pending_grants")), (0, 0));
+        assert_eq!(count("user_groups"), 1, "group cache is the user's");
+    }
+}
diff --git a/crates/server/src/store/members.rs b/crates/server/src/store/members.rs
index f6acbc818376c02f3cb45fa32150b8481315d0c7..0e583db34a4ec478543e2c9d8c8edc14c1428eff 100644
--- a/crates/server/src/store/members.rs
+++ b/crates/server/src/store/members.rs
@@ -2,7 +2,7 @@
 //! step; callers combine them with [`append_log`](super::append_log) in a
 //! single transaction so the log and the grants never disagree.
 
-use halo_server_api::{Role, Scope};
+use halo_server_api::{RemovedReason, Role, Scope};
 use rusqlite::{params, Connection};
 use uuid::Uuid;
 
@@ -62,6 +62,11 @@ pub struct MemberRow {
     pub admin_removed: bool,
     /// When the grant was made.
     pub added_at: i64,
+    /// The group rules that grant this member access (empty: a manual
+    /// member). See [`set_via_rules`].
+    pub via_rules: Vec<Uuid>,
+    /// With `admin_removed`: who cut the member off.
+    pub removed_reason: Option<RemovedReason>,
 }
 
 fn put_cks(
@@ -110,7 +115,9 @@ pub fn insert_grant(
 /// A member's new role and scope with the complete set of their other keys:
 /// `keys` replaces their `wrapped_cak` and credential keys (so narrowing
 /// drops what is no longer wanted). The vault key and `created_at`
-/// stay. Returns false if the member has no grant.
+/// stay. A `change` entry without `via_rule` makes the member manual, so
+/// this also clears `via_rules`; a rule-managed change calls [`set_via_rules`]
+/// after it. Returns false if the member has no grant.
 pub fn update_grant(
     conn: &Connection,
     vault_id: Uuid,
@@ -120,7 +127,7 @@ pub fn update_grant(
     keys: &GrantKeys,
 ) -> Result<bool, StoreError> {
     let changed = conn.execute(
-        "UPDATE grants SET role = ?3, scope = ?4, wrapped_cak = ?5
+        "UPDATE grants SET role = ?3, scope = ?4, wrapped_cak = ?5, via_rules = NULL
          WHERE vault_id = ?1 AND user_id = ?2",
         params![
             vault_id,
@@ -141,6 +148,32 @@ pub fn update_grant(
     Ok(true)
 }
 
+/// Records the rules named by the member's latest `add` or `change` (empty:
+/// manual). `grants.via_rules` is the mirror of the replayed log's
+/// "rule-managed" state, kept in step where the entry is appended:
+/// [`insert_grant`] leaves it manual, [`update_grant`] resets it, and the
+/// caller appending a rule-managed `add`/`change` calls this in the same
+/// transaction. A rotation ([`replace_grants`]) keeps it. (Chosen over
+/// replaying the log per listing: the store has no log state, and the
+/// members listing and sync both read it for every member.) Returns false if
+/// the member has no grant.
+pub fn set_via_rules(
+    conn: &Connection,
+    vault_id: Uuid,
+    user_id: Uuid,
+    rules: &[Uuid],
+) -> Result<bool, StoreError> {
+    let text = if rules.is_empty() {
+        None
+    } else {
+        Some(serde_json::to_string(rules).map_err(|_| StoreError::Corrupt("via_rules"))?)
+    };
+    Ok(conn.execute(
+        "UPDATE grants SET via_rules = ?3 WHERE vault_id = ?1 AND user_id = ?2",
+        params![vault_id, user_id, text],
+    )? == 1)
+}
+
 /// Deletes a member's grant and credential keys. Returns false if they had
 /// none.
 pub fn delete_grant(conn: &Connection, vault_id: Uuid, user_id: Uuid) -> Result<bool, StoreError> {
@@ -203,7 +236,7 @@ pub fn replace_grants(
 pub fn list_members(conn: &Connection, vault_id: Uuid) -> Result<Vec<MemberRow>, StoreError> {
     let mut stmt = conn.prepare(
         "SELECT g.user_id, u.username, g.role, g.scope, g.admin_removed_at IS NOT NULL,
-                g.created_at
+                g.created_at, g.removed_reason, g.via_rules
          FROM grants g JOIN users u ON u.id = g.user_id
          WHERE g.vault_id = ?1
          ORDER BY g.created_at, u.username COLLATE NOCASE",
@@ -211,31 +244,63 @@ pub fn list_members(conn: &Connection, vault_id: Uuid) -> Result<Vec<MemberRow>,
     let rows = stmt.query_map([vault_id], |row| {
         let role: String = row.get(2)?;
         let scope: String = row.get(3)?;
+        let admin_removed: bool = row.get(4)?;
+        let reason: Option<String> = row.get(6)?;
+        let via: Option<String> = row.get(7)?;
         Ok(MemberRow {
             user_id: row.get(0)?,
             username: row.get(1)?,
             role: role_from_text(&role).ok_or_else(|| corrupt(2, "grant role"))?,
             scope: serde_json::from_str(&scope).map_err(|_| corrupt(3, "grant scope"))?,
-            admin_removed: row.get(4)?,
+            admin_removed,
             added_at: row.get(5)?,
+            via_rules: match via {
+                None => Vec::new(),
+                Some(text) => {
+                    serde_json::from_str(&text).map_err(|_| corrupt(7, "grant via_rules"))?
+                }
+            },
+            removed_reason: admin_removed.then_some(match reason.as_deref() {
+                Some("directory") => RemovedReason::Directory,
+                _ => RemovedReason::Admin,
+            }),
         })
     })?;
     Ok(rows.collect::<Result<_, _>>()?)
 }
 
-/// Marks a member as removed by an administrator: they lose access and their
-/// sealed keys at once, while the grant row waits for the rotation. Returns
-/// false if they have no grant or were already marked.
+/// Marks a member as removed by an administrator ([`mark_departed`] with
+/// [`RemovedReason::Admin`]).
 pub fn mark_admin_removed(
     conn: &Connection,
     vault_id: Uuid,
     user_id: Uuid,
     now: i64,
 ) -> Result<bool, StoreError> {
+    mark_departed(conn, vault_id, user_id, RemovedReason::Admin, now)
+}
+
+/// Marks a member as departed (clearing `via_rules`): an administrator removed them, or the
+/// directory no longer lets them in (`reason`). They lose access and their
+/// sealed keys at once (and `via_rules` is cleared: a departed member is no
+/// longer rule-managed), while the grant row waits for the rotation. Returns
+/// false if they have no grant or were already marked.
+pub fn mark_departed(
+    conn: &Connection,
+    vault_id: Uuid,
+    user_id: Uuid,
+    reason: RemovedReason,
+    now: i64,
+) -> Result<bool, StoreError> {
+    let reason = match reason {
+        RemovedReason::Admin => "admin",
+        RemovedReason::Directory => "directory",
+    };
     let changed = conn.execute(
-        "UPDATE grants SET admin_removed_at = ?3, wrapped_cak = NULL
+        "UPDATE grants SET admin_removed_at = ?3, removed_reason = ?4, wrapped_cak = NULL,
+             via_rules = NULL
          WHERE vault_id = ?1 AND user_id = ?2 AND admin_removed_at IS NULL",
-        params![vault_id, user_id, now],
+        params![vault_id, user_id, now, reason],
     )?;
     if changed == 1 {
         conn.execute(
@@ -578,4 +643,71 @@ mod tests {
             key_id: 1,
         }
     }
+
+    #[test]
+    fn departed_members_report_why_and_via_rules_follow_the_entries() {
+        let (conn, vault, ada, bob) = setup();
+        let cat = user_with_keys(&conn, "cat");
+        let (r1, r2) = (Uuid::from_u128(11), Uuid::from_u128(12));
+        for (user, at) in [(bob, 5), (cat, 6)] {
+            insert_grant(
+                &conn,
+                vault,
+                &grant(user, Role::Editor, Scope::All, GrantKeys::default()),
+                at,
+            )
+            .unwrap();
+        }
+        assert!(set_via_rules(&conn, vault, bob, &[r1, r2]).unwrap());
+        assert!(!set_via_rules(&conn, vault, Uuid::new_v4(), &[r1]).unwrap());
+        let view = |conn: &Connection| {
+            list_members(conn, vault)
+                .unwrap()
+                .into_iter()
+                .map(|m| (m.user_id, m.via_rules, m.admin_removed, m.removed_reason))
+                .collect::<Vec<_>>()
+        };
+        assert_eq!(
+            view(&conn),
+            [
+                (ada, vec![], false, None),
+                (bob, vec![r1, r2], false, None),
+                (cat, vec![], false, None)
+            ]
+        );
+        // A manual change clears them; a rotation keeps them.
+        assert!(update_grant(
+            &conn,
+            vault,
+            bob,
+            Role::Viewer,
+            &Scope::All,
+            &GrantKeys::default()
+        )
+        .unwrap());
+        assert!(view(&conn)[1].1.is_empty());
+        set_via_rules(&conn, vault, bob, &[r1]).unwrap();
+        let keep = [
+            grant(ada, Role::Manager, Scope::All, GrantKeys::default()),
+            grant(bob, Role::Viewer, Scope::All, GrantKeys::default()),
+        ];
+        replace_grants(&conn, vault, &keep, 9).unwrap();
+        assert_eq!(view(&conn)[1].1, vec![r1]);
+        set_via_rules(&conn, vault, bob, &[]).unwrap();
+        assert!(view(&conn)[1].1.is_empty());
+
+        set_via_rules(&conn, vault, bob, &[r1]).unwrap();
+        assert_eq!(view(&conn)[1].1, vec![r1]);
+        assert!(mark_departed(&conn, vault, bob, RemovedReason::Directory, 10).unwrap());
+        assert!(!mark_departed(&conn, vault, bob, RemovedReason::Admin, 11).unwrap());
+        assert!(mark_admin_removed(&conn, vault, ada, 12).unwrap());
+        assert_eq!(
+            view(&conn),
+            [
+                (ada, vec![], true, Some(RemovedReason::Admin)),
+                (bob, vec![], true, Some(RemovedReason::Directory)),
+            ]
+        );
+        assert_eq!(admin_removed_members(&conn, vault).unwrap().len(), 2);
+    }
 }
diff --git a/crates/server/src/store/mod.rs b/crates/server/src/store/mod.rs
index a06600c35436dfdefb2c5354746db7f957be67d6..ea65352f413149f60bf401f3f68a8004a1c2ce32 100644
--- a/crates/server/src/store/mod.rs
+++ b/crates/server/src/store/mod.rs
@@ -6,6 +6,7 @@
 
 mod admin_sessions;
 mod devices;
+mod directory;
 mod invites;
 mod keys;
 mod log;
@@ -29,12 +30,19 @@ pub use devices::{
     revoke_user_devices, rotate_refresh, set_passphrase_at, take_refresh_grace, Device, TokenOwner,
     REFRESH_GRACE_SECS,
 };
+pub use directory::{
+    admin_remove_rule, all_rules, create_enrolment, delete_pending_grant, get_sync_status,
+    insert_rule, pending_grants, put_sync_status, put_user_groups, remove_rule,
+    replace_pending_grants, take_enrolment, user_groups, vault_rules, PendingGrantRow, RuleRow,
+    SyncCounts, SyncOutcome, SyncStatus, ENROLMENT_TTL_SECS,
+};
 pub use invites::{create_invite, delete_invites_for, find_invite, mark_invite_used, Invite};
 pub use keys::{get_key_pair, insert_key_pair, update_passphrase_wrap, StoredKeyPair};
 pub use log::{append_log, load_log, load_log_after, log_head, log_len, StoredHead};
 pub use members::{
     admin_removed_members, delete_grant, delete_overlays, insert_grant, list_members,
-    mark_admin_removed, replace_grants, update_grant, GrantKeys, MemberRow, NewGrant,
+    mark_admin_removed, mark_departed, replace_grants, set_via_rules, update_grant, GrantKeys,
+    MemberRow, NewGrant,
 };
 pub use records::{apply_push, changes, live_credential_ids, vault_head, PushOutcome};
 pub use rotations::{
@@ -43,8 +51,9 @@ pub use rotations::{
     touch_rotation, unstageable_ids, Rotation, StagedCommit, MIN_STAGED_BYTES, ROTATION_IDLE_SECS,
 };
 pub use settings::{
-    get_settings, new_store_epoch, set_settings, store_epoch, ServerSettings,
-    ACCESS_TTL_RANGE_SECS, DEFAULT_ACCESS_TTL_SECS, DEFAULT_IDLE_LIMIT_DAYS,
+    get_ldap_settings, get_settings, new_store_epoch, put_ldap_settings, set_settings, store_epoch,
+    ServerSettings, ACCESS_TTL_RANGE_SECS, DEFAULT_ACCESS_TTL_SECS, DEFAULT_DIRECTORY_SYNC_SECS,
+    DEFAULT_IDLE_LIMIT_DAYS, DIRECTORY_SYNC_RANGE_SECS,
 };
 pub use setup::{
     create_setup_token, delete_first_admin_setup_tokens, find_setup_token, mark_setup_token_used,
@@ -52,10 +61,12 @@ pub use setup::{
 };
 pub use throttle::{clear_throttle, get_throttle, put_throttle};
 pub use users::{
-    accept_totp_step, count_admins, create_user, delete_user, find_user_by_name, get_user,
-    list_users, search_users, set_admin, set_credentials, set_disabled, set_password_hash,
-    user_secrets, user_secrets_by_name, validate_username, User, UserSecrets, UserWithKeys,
-    MAX_USER_SEARCH,
+    accept_totp_step, apply_directory_check, clear_totp, count_admins, create_directory_user,
+    create_user, delete_user, directory_users, find_user_by_name, get_user, list_users,
+    search_users, set_admin, set_credentials, set_disabled, set_password_hash, set_totp_secret,
+    set_user_disabled, user_by_directory_id, user_secrets, user_secrets_by_name, validate_username,
+    CheckEffect, DirectoryCheck, DirectoryState, DirectoryUserRow, DisabledBy, FoundEntry, User,
+    UserSecrets, UserWithKeys, MAX_USER_SEARCH,
 };
 pub use vaults::{
     clear_rotation_due, create_vault, create_vault_with_genesis, delete_vault, get_vault,
diff --git a/crates/server/src/store/settings.rs b/crates/server/src/store/settings.rs
index 9d42bc9f20743e937d312c7de4723c493634f991..f9d173c5f5085ff330114831c1407acbb3a89bb0 100644
--- a/crates/server/src/store/settings.rs
+++ b/crates/server/src/store/settings.rs
@@ -3,6 +3,7 @@
 use std::ops::RangeInclusive;
 
 use halo_server_api::SessionSettings;
+use halo_server_ldap::LdapSettings;
 use rusqlite::{params, Connection, OptionalExtension};
 
 use crate::StoreError;
@@ -11,6 +12,9 @@ pub const DEFAULT_ACCESS_TTL_SECS: i64 = 3600;
 /// 5 minutes to 24 hours.
 pub const ACCESS_TTL_RANGE_SECS: RangeInclusive<i64> = 300..=86_400;
 pub const DEFAULT_IDLE_LIMIT_DAYS: u32 = 30;
+pub const DEFAULT_DIRECTORY_SYNC_SECS: i64 = 3600;
+/// 5 minutes to 24 hours.
+pub const DIRECTORY_SYNC_RANGE_SECS: RangeInclusive<i64> = 300..=86_400;
 const IDLE_RANGE_DAYS: RangeInclusive<u32> = 1..=3650;
 const PASSPHRASE_RANGE_DAYS: RangeInclusive<u32> = 1..=365;
 
@@ -23,6 +27,9 @@ pub struct ServerSettings {
     pub idle_limit_days: Option<u32>,
     /// `None` = off.
     pub passphrase_every_days: Option<u32>,
+    /// How often the directory sync runs (not part of the session policy
+    /// sent to clients).
+    pub directory_sync_secs: i64,
 }
 
 impl Default for ServerSettings {
@@ -31,6 +38,7 @@ impl Default for ServerSettings {
             access_ttl_secs: DEFAULT_ACCESS_TTL_SECS,
             idle_limit_days: Some(DEFAULT_IDLE_LIMIT_DAYS),
             passphrase_every_days: None,
+            directory_sync_secs: DEFAULT_DIRECTORY_SYNC_SECS,
         }
     }
 }
@@ -58,6 +66,11 @@ impl ServerSettings {
                 "the passphrase interval must be 1-365 days or off",
             ));
         }
+        if !DIRECTORY_SYNC_RANGE_SECS.contains(&self.directory_sync_secs) {
+            return Err(StoreError::InvalidSetting(
+                "the directory sync interval must be between 5 minutes and 24 hours",
+            ));
+        }
         Ok(())
     }
 
@@ -134,11 +147,15 @@ pub fn get_settings(conn: &Connection) -> Result<ServerSettings, StoreError> {
             read(conn, "passphrase_every_days")?,
             defaults.passphrase_every_days,
         ),
+        directory_sync_secs: read(conn, "directory_sync_secs")?
+            .and_then(|v| v.parse().ok())
+            .filter(|v| DIRECTORY_SYNC_RANGE_SECS.contains(v))
+            .unwrap_or(defaults.directory_sync_secs),
     };
     Ok(settings)
 }
 
-/// Validates and stores all three settings.
+/// Validates and stores all the settings.
 pub fn set_settings(conn: &Connection, settings: &ServerSettings) -> Result<(), StoreError> {
     settings.validate()?;
     write(
@@ -160,9 +177,31 @@ pub fn set_settings(conn: &Connection, settings: &ServerSettings) -> Result<(),
             .passphrase_every_days
             .map_or_else(|| "off".to_string(), |d| d.to_string()),
     )?;
+    write(
+        conn,
+        "directory_sync_secs",
+        &settings.directory_sync_secs.to_string(),
+    )?;
     Ok(())
 }
 
+const LDAP_KEY: &str = "ldap";
+
+/// The stored LDAP settings (JSON under `server_settings.ldap`, bind
+/// password included), or `None` if never saved. Unreadable JSON is
+/// [`StoreError::Corrupt`].
+pub fn get_ldap_settings(conn: &Connection) -> Result<Option<LdapSettings>, StoreError> {
+    read(conn, LDAP_KEY)?
+        .map(|text| serde_json::from_str(&text).map_err(|_| StoreError::Corrupt("ldap settings")))
+        .transpose()
+}
+
+/// Stores the LDAP settings as given (the caller validates them).
+pub fn put_ldap_settings(conn: &Connection, settings: &LdapSettings) -> Result<(), StoreError> {
+    let text = serde_json::to_string(settings).map_err(|_| StoreError::Corrupt("ldap settings"))?;
+    write(conn, LDAP_KEY, &text)
+}
+
 #[cfg(test)]
 mod tests {
     use super::*;
@@ -178,6 +217,7 @@ mod tests {
             access_ttl_secs: 600,
             idle_limit_days: None,
             passphrase_every_days: Some(14),
+            directory_sync_secs: 7200,
         };
         set_settings(&conn, &custom).unwrap();
         assert_eq!(get_settings(&conn).unwrap(), custom);
@@ -213,6 +253,14 @@ mod tests {
                 passphrase_every_days: Some(0),
                 ..Default::default()
             },
+            ServerSettings {
+                directory_sync_secs: 299,
+                ..Default::default()
+            },
+            ServerSettings {
+                directory_sync_secs: 86_401,
+                ..Default::default()
+            },
         ] {
             assert!(matches!(
                 set_settings(&conn, &bad),
@@ -221,4 +269,31 @@ mod tests {
         }
         assert_eq!(get_settings(&conn).unwrap(), ServerSettings::default());
     }
+
+    #[test]
+    fn ldap_settings_round_trip_as_json_under_one_key() {
+        let conn = test_conn();
+        assert!(get_ldap_settings(&conn).unwrap().is_none());
+        let mut ldap = LdapSettings::preset_defaults(halo_server_ldap::Preset::ActiveDirectory);
+        ldap.enabled = true;
+        ldap.bind_password = "s3cret".into();
+        put_ldap_settings(&conn, &ldap).unwrap();
+        assert!(get_ldap_settings(&conn).unwrap().unwrap() == ldap);
+        ldap.enabled = false;
+        put_ldap_settings(&conn, &ldap).unwrap();
+        assert!(!get_ldap_settings(&conn).unwrap().unwrap().enabled);
+        let rows: i64 = conn
+            .query_row(
+                "SELECT COUNT(*) FROM server_settings WHERE key = 'ldap'",
+                [],
+                |r| r.get(0),
+            )
+            .unwrap();
+        assert_eq!(rows, 1);
+        write(&conn, "ldap", "not json").unwrap();
+        assert!(matches!(
+            get_ldap_settings(&conn),
+            Err(StoreError::Corrupt(_))
+        ));
+    }
 }
diff --git a/crates/server/src/store/users.rs b/crates/server/src/store/users.rs
index 605ea5a9ec19d0abdc7e4e4105a97bc176bf6eec..445958b6e7371dc0b8507f9989542d11ac4c058a 100644
--- a/crates/server/src/store/users.rs
+++ b/crates/server/src/store/users.rs
@@ -1,10 +1,67 @@
 use std::fmt;
 
+use halo_server_api::AccountSource;
 use rusqlite::{params, Connection, OptionalExtension, Row};
 use uuid::Uuid;
 
+use super::directory::put_user_groups;
 use crate::StoreError;
 
+/// Who disabled an account (`users.disabled_by`, set while `disabled`).
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum DisabledBy {
+    /// A server admin. Sticks: the directory never re-enables it.
+    Admin,
+    /// A directory check (disabled, gone, or outside the required group).
+    Directory,
+}
+
+impl DisabledBy {
+    fn text(self) -> &'static str {
+        match self {
+            DisabledBy::Admin => "admin",
+            DisabledBy::Directory => "directory",
+        }
+    }
+
+    fn parse(text: &str) -> Option<Self> {
+        match text {
+            "admin" => Some(DisabledBy::Admin),
+            "directory" => Some(DisabledBy::Directory),
+            _ => None,
+        }
+    }
+}
+
+/// What the last directory check said (`users.directory_state`).
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum DirectoryState {
+    Active,
+    /// Disabled in the directory, or outside the required group.
+    Disabled,
+    /// Not found by `directory_id` under the user base.
+    Gone,
+}
+
+impl DirectoryState {
+    fn text(self) -> &'static str {
+        match self {
+            DirectoryState::Active => "active",
+            DirectoryState::Disabled => "disabled",
+            DirectoryState::Gone => "gone",
+        }
+    }
+
+    fn parse(text: &str) -> Option<Self> {
+        match text {
+            "active" => Some(DirectoryState::Active),
+            "disabled" => Some(DirectoryState::Disabled),
+            "gone" => Some(DirectoryState::Gone),
+            _ => None,
+        }
+    }
+}
+
 /// A user as the admin UI and API see it (no secrets).
 #[derive(Debug, Clone, PartialEq, Eq)]
 pub struct User {
@@ -16,6 +73,13 @@ pub struct User {
     /// False until the invite (or setup) is completed.
     pub has_password: bool,
     pub has_totp: bool,
+    pub source: AccountSource,
+    /// Who disabled the account; `Some` exactly while `disabled`.
+    pub disabled_by: Option<DisabledBy>,
+    /// `None` for a local user.
+    pub directory_state: Option<DirectoryState>,
+    /// The admin flag follows the directory's admin group.
+    pub admin_from_directory: bool,
 }
 
 /// A user with the stored password hash and TOTP secret, for sign-in checks.
@@ -48,13 +112,16 @@ pub struct UserWithKeys {
 /// Most users [`search_users`] returns.
 pub const MAX_USER_SEARCH: usize = 50;
 
-const USER_COLUMNS: &str =
-    "id, username, is_admin, disabled, created_at, password_hash, totp_secret, totp_last_step";
+const USER_COLUMNS: &str = "id, username, is_admin, disabled, created_at, password_hash, \
+     totp_secret, totp_last_step, source, disabled_by, directory_state, admin_from_directory";
 
 fn secrets_from_row(row: &Row<'_>) -> rusqlite::Result<UserSecrets> {
     let password_hash: Option<String> = row.get(5)?;
     let totp_secret: Option<Vec<u8>> = row.get(6)?;
     let totp_last_step: Option<i64> = row.get(7)?;
+    let source: String = row.get(8)?;
+    let disabled_by: Option<String> = row.get(9)?;
+    let directory_state: Option<String> = row.get(10)?;
     Ok(UserSecrets {
         user: User {
             id: row.get(0)?,
@@ -64,6 +131,14 @@ fn secrets_from_row(row: &Row<'_>) -> rusqlite::Result<UserSecrets> {
             created_at: row.get(4)?,
             has_password: password_hash.is_some(),
             has_totp: totp_secret.is_some(),
+            source: if source == "ldap" {
+                AccountSource::Ldap
+            } else {
+                AccountSource::Local
+            },
+            disabled_by: disabled_by.as_deref().and_then(DisabledBy::parse),
+            directory_state: directory_state.as_deref().and_then(DirectoryState::parse),
+            admin_from_directory: row.get(11)?,
         },
         password_hash,
         totp_secret,
@@ -114,9 +189,273 @@ pub fn create_user(
         created_at: now,
         has_password: false,
         has_totp: false,
+        source: AccountSource::Local,
+        disabled_by: None,
+        directory_state: None,
+        admin_from_directory: false,
     })
 }
 
+/// A new account linked to a directory entry: no password or TOTP (the
+/// directory checks the password; the app enrols the TOTP at first sign-in),
+/// `directory_state = active`, checked at `now`. `directory_id` is the
+/// directory's immutable id and `dn` the entry's DN as the directory
+/// returned it. [`StoreError::UsernameTaken`] if the name or the directory
+/// id is already linked.
+pub fn create_directory_user(
+    conn: &Connection,
+    username: &str,
+    directory_id: &str,
+    dn: &str,
+    now: i64,
+) -> Result<User, StoreError> {
+    let username = validate_username(username)?;
+    if find_user_by_name(conn, &username)?.is_some()
+        || user_by_directory_id(conn, directory_id)?.is_some()
+    {
+        return Err(StoreError::UsernameTaken);
+    }
+    let id = Uuid::new_v4();
+    conn.execute(
+        "INSERT INTO users (id, username, is_admin, disabled, created_at, source,
+                            directory_id, directory_dn, directory_state, directory_checked_at)
+         VALUES (?1, ?2, 0, 0, ?3, 'ldap', ?4, ?5, 'active', ?3)",
+        params![id, username, now, directory_id, dn],
+    )
+    .map_err(taken_or_sql)?;
+    Ok(user_secrets(conn, id)?
+        .ok_or(StoreError::Corrupt("new directory user"))?
+        .user)
+}
+
+/// The user linked to the directory id, if any.
+pub fn user_by_directory_id(
+    conn: &Connection,
+    directory_id: &str,
+) -> Result<Option<User>, StoreError> {
+    Ok(conn
+        .query_row(
+            &format!("SELECT {USER_COLUMNS} FROM users WHERE directory_id = ?1"),
+            [directory_id],
+            secrets_from_row,
+        )
+        .optional()?
+        .map(|s| s.user))
+}
+
+/// One directory user, as the sync walks them.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct DirectoryUserRow {
+    pub id: Uuid,
+    pub username: String,
+    pub directory_id: String,
+    pub disabled: bool,
+    pub disabled_by: Option<DisabledBy>,
+    pub is_admin: bool,
+    pub admin_from_directory: bool,
+}
+
+/// Every user with `source = ldap`, by username.
+pub fn directory_users(conn: &Connection) -> Result<Vec<DirectoryUserRow>, StoreError> {
+    let mut stmt = conn.prepare(
+        "SELECT id, username, directory_id, disabled, disabled_by, is_admin, admin_from_directory
+         FROM users WHERE source = 'ldap' AND directory_id IS NOT NULL
+         ORDER BY username COLLATE NOCASE",
+    )?;
+    let rows = stmt.query_map([], |row| {
+        let disabled_by: Option<String> = row.get(4)?;
+        Ok(DirectoryUserRow {
+            id: row.get(0)?,
+            username: row.get(1)?,
+            directory_id: row.get(2)?,
+            disabled: row.get(3)?,
+            disabled_by: disabled_by.as_deref().and_then(DisabledBy::parse),
+            is_admin: row.get(5)?,
+            admin_from_directory: row.get(6)?,
+        })
+    })?;
+    Ok(rows.collect::<Result<_, _>>()?)
+}
+
+/// A directory entry found for a user, as the check reports it.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct FoundEntry {
+    /// The entry's DN as returned (stored as `directory_dn`).
+    pub dn: String,
+    /// The entry's username attribute.
+    pub username: String,
+    /// The directory marks the account disabled.
+    pub disabled: bool,
+    /// The user's groups (DNs; normalised when cached).
+    pub groups: Vec<String>,
+    /// In the required group, or none is required.
+    pub allowed: bool,
+    /// In the admin group; `None` when no admin group is configured (the
+    /// admin flag is then left alone entirely).
+    pub admin: Option<bool>,
+}
+
+/// The directory's answer for one user: `None` = not found by `directory_id`.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct DirectoryCheck {
+    pub found: Option<FoundEntry>,
+}
+
+/// What [`apply_directory_check`] changed, so the caller can sign devices out
+/// and tell streams.
+#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
+pub struct CheckEffect {
+    /// Was enabled, now disabled by the directory.
+    pub disabled_now: bool,
+    /// Was disabled by the directory, now enabled.
+    pub enabled_now: bool,
+    /// `is_admin` changed.
+    pub admin_changed: bool,
+    /// The username changed.
+    pub renamed: bool,
+    /// A disable or an admin demotion was skipped because this is the last
+    /// enabled admin.
+    pub kept_last_admin: bool,
+}
+
+/// Applies a directory check to a directory user (spec §4.1, §4.2) and
+/// stamps `directory_checked_at`. Run in a transaction.
+///
+/// - Not found: `directory_state = gone`; disabled by the directory if
+///   enabled. Groups and the admin flag stay as they were.
+/// - Found: the DN is stored; the username follows the directory only if
+///   the new one is valid and no *other* user holds it (case-insensitive;
+///   a case-only change of one's own name is a rename). Disabled or not
+///   `allowed` gives `directory_state = disabled` and disables an enabled
+///   account (`disabled_by = directory`); otherwise `active`, and the
+///   account is re-enabled only if `disabled_by = directory` (an admin's
+///   disable sticks). The group cache is replaced (R6).
+/// - Admin flag (found only): `Some(true)` grants admin with
+///   `admin_from_directory = 1`; `Some(false)` removes it only when
+///   `admin_from_directory = 1`; `None` (no admin group) changes nothing.
+///   A hand-set flag is never changed.
+/// - The directory never disables the last enabled admin, and never removes
+///   admin when no *other* enabled admin would remain (even if this user is
+///   currently disabled): `kept_last_admin`. The state still records what the
+///   directory said.
+///
+/// A missing user is a no-op (default effect).
+pub fn apply_directory_check(
+    conn: &Connection,
+    user_id: Uuid,
+    check: &DirectoryCheck,
+    now: i64,
+) -> Result<CheckEffect, StoreError> {
+    let mut effect = CheckEffect::default();
+    let Some(user) = get_user(conn, user_id)? else {
+        return Ok(effect);
+    };
+    let is_last_enabled_admin = |conn: &Connection, user: &User| -> Result<bool, StoreError> {
+        Ok(user.is_admin && !user.disabled && count_admins(conn, true)? <= 1)
+    };
+
+    let (state, should_disable) = match &check.found {
+        None => (DirectoryState::Gone, true),
+        Some(entry) if entry.disabled || !entry.allowed => (DirectoryState::Disabled, true),
+        Some(_) => (DirectoryState::Active, false),
+    };
+    conn.execute(
+        "UPDATE users SET directory_state = ?2, directory_checked_at = ?3 WHERE id = ?1",
+        params![user_id, state.text(), now],
+    )?;
+
+    let mut disabled = user.disabled;
+    if should_disable {
+        if !disabled {
+            if is_last_enabled_admin(conn, &user)? {
+                effect.kept_last_admin = true;
+            } else {
+                set_user_disabled(conn, user_id, true, DisabledBy::Directory)?;
+                disabled = true;
+                effect.disabled_now = true;
+            }
+        }
+    } else if disabled && user.disabled_by == Some(DisabledBy::Directory) {
+        set_user_disabled(conn, user_id, false, DisabledBy::Directory)?;
+        disabled = false;
+        effect.enabled_now = true;
+    }
+
+    if let Some(entry) = &check.found {
+        conn.execute(
+            "UPDATE users SET directory_dn = ?2 WHERE id = ?1",
+            params![user_id, entry.dn],
+        )?;
+        put_user_groups(conn, user_id, &entry.groups)?;
+
+        if entry.username != user.username {
+            if let Ok(name) = validate_username(&entry.username) {
+                let held_by_other =
+                    find_user_by_name(conn, &name)?.is_some_and(|other| other.id != user_id);
+                if !held_by_other {
+                    conn.execute(
+                        "UPDATE users SET username = ?2 WHERE id = ?1",
+                        params![user_id, name],
+                    )
+                    .map_err(taken_or_sql)?;
+                    effect.renamed = true;
+                }
+            }
+        }
+
+        let current = User {
+            disabled,
+            ..user.clone()
+        };
+        if entry.admin == Some(true) && !user.is_admin {
+            conn.execute(
+                "UPDATE users SET is_admin = 1, admin_from_directory = 1 WHERE id = ?1",
+                [user_id],
+            )?;
+            effect.admin_changed = true;
+        } else if entry.admin == Some(false) && user.is_admin && user.admin_from_directory {
+            let others = count_admins(conn, true)?
+                .saturating_sub(u32::from(current.is_admin && !current.disabled));
+            if others == 0 {
+                effect.kept_last_admin = true;
+            } else {
+                conn.execute(
+                    "UPDATE users SET is_admin = 0, admin_from_directory = 0 WHERE id = ?1",
+                    [user_id],
+                )?;
+                effect.admin_changed = true;
+            }
+        }
+    }
+    Ok(effect)
+}
+
+/// Sets the TOTP secret and the step of the code that proved it (enrolment),
+/// so that code can't be replayed. Returns false if no such user.
+pub fn set_totp_secret(
+    conn: &Connection,
+    id: Uuid,
+    secret: &[u8],
+    last_step: Option<u64>,
+) -> Result<bool, StoreError> {
+    let step = last_step
+        .map(|s| i64::try_from(s).map_err(|_| StoreError::Corrupt("totp step")))
+        .transpose()?;
+    Ok(conn.execute(
+        "UPDATE users SET totp_secret = ?2, totp_last_step = ?3 WHERE id = ?1",
+        params![id, secret, step],
+    )? == 1)
+}
+
+/// Forgets the TOTP secret and last step (a directory user enrols again at
+/// next sign-in). Returns false if no such user.
+pub fn clear_totp(conn: &Connection, id: Uuid) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "UPDATE users SET totp_secret = NULL, totp_last_step = NULL WHERE id = ?1",
+        [id],
+    )? == 1)
+}
+
 /// A UNIQUE violation on insert means the username is taken.
 fn taken_or_sql(err: rusqlite::Error) -> StoreError {
     match err.sqlite_error_code() {
@@ -200,10 +539,22 @@ pub fn set_password_hash(conn: &Connection, id: Uuid, hash: &str) -> Result<bool
     )? == 1)
 }
 
+/// An administrator's disable / enable: `disabled_by = admin` / NULL.
 pub fn set_disabled(conn: &Connection, id: Uuid, disabled: bool) -> Result<bool, StoreError> {
+    set_user_disabled(conn, id, disabled, DisabledBy::Admin)
+}
+
+/// Disables (recording `by`) or enables (clearing `disabled_by`, `by`
+/// ignored). Returns false if no such user.
+pub fn set_user_disabled(
+    conn: &Connection,
+    id: Uuid,
+    disabled: bool,
+    by: DisabledBy,
+) -> Result<bool, StoreError> {
     Ok(conn.execute(
-        "UPDATE users SET disabled = ?2 WHERE id = ?1",
-        params![id, disabled],
+        "UPDATE users SET disabled = ?2, disabled_by = ?3 WHERE id = ?1",
+        params![id, disabled, disabled.then(|| by.text())],
     )? == 1)
 }
 
@@ -259,7 +610,7 @@ pub fn search_users(conn: &Connection, prefix: &str) -> Result<Vec<UserWithKeys>
 #[cfg(test)]
 mod tests {
     use super::*;
-    use crate::store::test_conn;
+    use crate::store::{test_conn, user_groups};
 
     #[test]
     fn usernames_are_validated_and_unique_ignoring_case() {
@@ -388,4 +739,539 @@ mod tests {
         assert_eq!(found.len(), MAX_USER_SEARCH);
         assert_eq!(found[0].username, "u00");
     }
+
+    #[test]
+    fn directory_users_are_created_found_listed_and_credentials_cleared() {
+        let conn = test_conn();
+        create_user(&conn, "local", false, 1).unwrap();
+        let dana = create_directory_user(&conn, "dana", "id-1", "cn=dana,dc=t", 5).unwrap();
+        assert_eq!(
+            (
+                dana.source,
+                dana.directory_state,
+                dana.disabled_by,
+                dana.admin_from_directory
+            ),
+            (
+                AccountSource::Ldap,
+                Some(DirectoryState::Active),
+                None,
+                false
+            )
+        );
+        assert!(!dana.has_password && !dana.has_totp && !dana.is_admin);
+        assert_eq!(user_by_directory_id(&conn, "id-1").unwrap().unwrap(), dana);
+        assert!(user_by_directory_id(&conn, "id-2").unwrap().is_none());
+        for (name, id) in [("DANA", "id-9"), ("eli", "id-1")] {
+            assert!(matches!(
+                create_directory_user(&conn, name, id, "dn", 6),
+                Err(StoreError::UsernameTaken)
+            ));
+        }
+        assert!(matches!(
+            create_directory_user(&conn, "bad name", "id-3", "dn", 6),
+            Err(StoreError::InvalidUsername)
+        ));
+        let rows = directory_users(&conn).unwrap();
+        assert_eq!(rows.len(), 1, "local users aren't listed");
+        assert_eq!(
+            (
+                rows[0].id,
+                rows[0].username.as_str(),
+                rows[0].directory_id.as_str()
+            ),
+            (dana.id, "dana", "id-1")
+        );
+
+        assert!(set_totp_secret(&conn, dana.id, &[7; 20], Some(55)).unwrap());
+        let s = user_secrets(&conn, dana.id).unwrap().unwrap();
+        assert_eq!(
+            (s.totp_secret, s.totp_last_step),
+            (Some(vec![7; 20]), Some(55))
+        );
+        assert!(clear_totp(&conn, dana.id).unwrap());
+        let s = user_secrets(&conn, dana.id).unwrap().unwrap();
+        assert_eq!(
+            (s.totp_secret, s.totp_last_step, s.user.has_totp),
+            (None, None, false)
+        );
+        assert!(!set_totp_secret(&conn, Uuid::new_v4(), &[1], None).unwrap());
+        assert!(!clear_totp(&conn, Uuid::new_v4()).unwrap());
+    }
+
+    #[test]
+    fn disabling_records_who_and_enabling_clears_it() {
+        let conn = test_conn();
+        let u = create_user(&conn, "u", false, 0).unwrap();
+        let by = |conn: &Connection| {
+            let u = get_user(conn, u.id).unwrap().unwrap();
+            (u.disabled, u.disabled_by)
+        };
+        assert_eq!(by(&conn), (false, None));
+        set_disabled(&conn, u.id, true).unwrap();
+        assert_eq!(by(&conn), (true, Some(DisabledBy::Admin)));
+        set_user_disabled(&conn, u.id, true, DisabledBy::Directory).unwrap();
+        assert_eq!(by(&conn), (true, Some(DisabledBy::Directory)));
+        set_disabled(&conn, u.id, false).unwrap();
+        assert_eq!(by(&conn), (false, None));
+    }
+
+    /// A user's state before a check.
+    #[derive(Clone, Copy)]
+    struct Before {
+        disabled_by: Option<DisabledBy>,
+        is_admin: bool,
+        admin_from_directory: bool,
+    }
+    const ENABLED: Before = Before {
+        disabled_by: None,
+        is_admin: false,
+        admin_from_directory: false,
+    };
+
+    fn entry() -> FoundEntry {
+        FoundEntry {
+            dn: "cn=dana,dc=t".into(),
+            username: "dana".into(),
+            disabled: false,
+            groups: vec!["cn=g,dc=t".into()],
+            allowed: true,
+            admin: Some(false),
+        }
+    }
+
+    /// What the table expects afterwards.
+    struct After {
+        disabled: bool,
+        disabled_by: Option<DisabledBy>,
+        state: DirectoryState,
+        is_admin: bool,
+        admin_from_directory: bool,
+        effect: CheckEffect,
+    }
+
+    fn fx(f: impl FnOnce(&mut CheckEffect)) -> CheckEffect {
+        let mut e = CheckEffect::default();
+        f(&mut e);
+        e
+    }
+
+    #[test]
+    fn apply_directory_check_follows_the_state_tables() {
+        use DirectoryState::{Active, Disabled, Gone};
+        let dir = Some(DisabledBy::Directory);
+        let adm = Some(DisabledBy::Admin);
+        // (name, before, other enabled admins, directory says, after)
+        let cases: Vec<(&str, Before, u32, Option<FoundEntry>, After)> = vec![
+            (
+                "active stays enabled",
+                ENABLED,
+                0,
+                Some(entry()),
+                After {
+                    disabled: false,
+                    disabled_by: None,
+                    state: Active,
+                    is_admin: false,
+                    admin_from_directory: false,
+                    effect: CheckEffect::default(),
+                },
+            ),
+            (
+                "disabled in the directory disables",
+                ENABLED,
+                0,
+                Some(FoundEntry { disabled: true, ..entry() }),
+                After {
+                    disabled: true,
+                    disabled_by: dir,
+                    state: Disabled,
+                    is_admin: false,
+                    admin_from_directory: false,
+                    effect: fx(|e| e.disabled_now = true),
+                },
+            ),
+            (
+                "outside the required group disables",
+                ENABLED,
+                0,
+                Some(FoundEntry { allowed: false, ..entry() }),
+                After {
+                    disabled: true,
+                    disabled_by: dir,
+                    state: Disabled,
+                    is_admin: false,
+                    admin_from_directory: false,
+                    effect: fx(|e| e.disabled_now = true),
+                },
+            ),
+            (
+                "gone disables",
+                ENABLED,
+                0,
+                None,
+                After {
+                    disabled: true,
+                    disabled_by: dir,
+                    state: Gone,
+                    is_admin: false,
+                    admin_from_directory: false,
+                    effect: fx(|e| e.disabled_now = true),
+                },
+            ),
+            (
+                "active again re-enables a directory disable",
+                Before { disabled_by: dir, ..ENABLED },
+                0,
+                Some(entry()),
+                After {
+                    disabled: false,
+                    disabled_by: None,
+                    state: Active,
+                    is_admin: false,
+                    admin_from_directory: false,
+                    effect: fx(|e| e.enabled_now = true),
+                },
+            ),
+            (
+                "an admin's disable sticks when the directory says active",
+                Before { disabled_by: adm, ..ENABLED },
+                0,
+                Some(entry()),
+                After {
+                    disabled: true,
+                    disabled_by: adm,
+                    state: Active,
+                    is_admin: false,
+                    admin_from_directory: false,
+                    effect: CheckEffect::default(),
+                },
+            ),
+            (
+                "an admin's disable stays an admin's when the directory disables too",
+                Before { disabled_by: adm, ..ENABLED },
+                0,
+                Some(FoundEntry { disabled: true, ..entry() }),
+                After {
+                    disabled: true,
+                    disabled_by: adm,
+                    state: Disabled,
+                    is_admin: false,
+                    admin_from_directory: false,
+                    effect: CheckEffect::default(),
+                },
+            ),
+            (
+                "still disabled by the directory: nothing to do",
+                Before { disabled_by: dir, ..ENABLED },
+                0,
+                None,
+                After {
+                    disabled: true,
+                    disabled_by: dir,
+                    state: Gone,
+                    is_admin: false,
+                    admin_from_directory: false,
+                    effect: CheckEffect::default(),
+                },
+            ),
+            (
+                "the admin group grants admin",
+                ENABLED,
+                0,
+                Some(FoundEntry { admin: Some(true), ..entry() }),
+                After {
+                    disabled: false,
+                    disabled_by: None,
+                    state: Active,
+                    is_admin: true,
+                    admin_from_directory: true,
+                    effect: fx(|e| e.admin_changed = true),
+                },
+            ),
+            (
+                "leaving the admin group removes a directory admin",
+                Before { is_admin: true, admin_from_directory: true, ..ENABLED },
+                1,
+                Some(entry()),
+                After {
+                    disabled: false,
+                    disabled_by: None,
+                    state: Active,
+                    is_admin: false,
+                    admin_from_directory: false,
+                    effect: fx(|e| e.admin_changed = true),
+                },
+            ),
+            (
+                "a hand-made admin is never demoted",
+                Before { is_admin: true, ..ENABLED },
+                1,
+                Some(entry()),
+                After {
+                    disabled: false,
+                    disabled_by: None,
+                    state: Active,
+                    is_admin: true,
+                    admin_from_directory: false,
+                    effect: CheckEffect::default(),
+                },
+            ),
+            (
+                "a hand-made admin in the admin group stays hand-made",
+                Before { is_admin: true, ..ENABLED },
+                1,
+                Some(FoundEntry { admin: Some(true), ..entry() }),
+                After {
+                    disabled: false,
+                    disabled_by: None,
+                    state: Active,
+                    is_admin: true,
+                    admin_from_directory: false,
+                    effect: CheckEffect::default(),
+                },
+            ),
+            (
+                "the last enabled admin is not demoted",
+                Before { is_admin: true, admin_from_directory: true, ..ENABLED },
+                0,
+                Some(entry()),
+                After {
+                    disabled: false,
+                    disabled_by: None,
+                    state: Active,
+                    is_admin: true,
+                    admin_from_directory: true,
+                    effect: fx(|e| e.kept_last_admin = true),
+                },
+            ),
+            (
+                "the last enabled admin is not disabled",
+                Before { is_admin: true, ..ENABLED },
+                0,
+                Some(FoundEntry { disabled: true, ..entry() }),
+                After {
+                    disabled: false,
+                    disabled_by: None,
+                    state: Disabled,
+                    is_admin: true,
+                    admin_from_directory: false,
+                    effect: fx(|e| e.kept_last_admin = true),
+                },
+            ),
+            (
+                "gone: the last enabled admin is not disabled",
+                Before { is_admin: true, admin_from_directory: true, ..ENABLED },
+                0,
+                None,
+                After {
+                    disabled: false,
+                    disabled_by: None,
+                    state: Gone,
+                    is_admin: true,
+                    admin_from_directory: true,
+                    effect: fx(|e| e.kept_last_admin = true),
+                },
+            ),
+            (
+                "an admin is disabled when another enabled admin remains",
+                Before { is_admin: true, ..ENABLED },
+                1,
+                Some(FoundEntry { disabled: true, ..entry() }),
+                After {
+                    disabled: true,
+                    disabled_by: dir,
+                    state: Disabled,
+                    is_admin: true,
+                    admin_from_directory: false,
+                    effect: fx(|e| e.disabled_now = true),
+                },
+            ),
+            (
+                "a disabled directory admin who left the group is kept when no other enabled admin remains",
+                Before {
+                    disabled_by: dir,
+                    is_admin: true,
+                    admin_from_directory: true,
+                },
+                0,
+                Some(FoundEntry { disabled: true, admin: Some(false), ..entry() }),
+                After {
+                    disabled: true,
+                    disabled_by: dir,
+                    state: Disabled,
+                    is_admin: true,
+                    admin_from_directory: true,
+                    effect: fx(|e| e.kept_last_admin = true),
+                },
+            ),
+            (
+                "a disabled directory admin who left the group loses admin when another enabled admin remains",
+                Before {
+                    disabled_by: dir,
+                    is_admin: true,
+                    admin_from_directory: true,
+                },
+                1,
+                Some(FoundEntry { disabled: true, admin: Some(false), ..entry() }),
+                After {
+                    disabled: true,
+                    disabled_by: dir,
+                    state: Disabled,
+                    is_admin: false,
+                    admin_from_directory: false,
+                    effect: fx(|e| e.admin_changed = true),
+                },
+            ),
+            (
+                "no admin group configured leaves a directory admin alone",
+                Before { is_admin: true, admin_from_directory: true, ..ENABLED },
+                0,
+                Some(FoundEntry { admin: None, ..entry() }),
+                After {
+                    disabled: false,
+                    disabled_by: None,
+                    state: Active,
+                    is_admin: true,
+                    admin_from_directory: true,
+                    effect: CheckEffect::default(),
+                },
+            ),
+            (
+                "no admin group configured grants nothing",
+                ENABLED,
+                0,
+                Some(FoundEntry { admin: None, ..entry() }),
+                After {
+                    disabled: false,
+                    disabled_by: None,
+                    state: Active,
+                    is_admin: false,
+                    admin_from_directory: false,
+                    effect: CheckEffect::default(),
+                },
+            ),
+            (
+                "gone leaves the admin flag alone",
+                Before {
+                    disabled_by: dir,
+                    is_admin: true,
+                    admin_from_directory: true,
+                },
+                0,
+                None,
+                After {
+                    disabled: true,
+                    disabled_by: dir,
+                    state: Gone,
+                    is_admin: true,
+                    admin_from_directory: true,
+                    effect: CheckEffect::default(),
+                },
+            ),
+        ];
+        for (name, before, other_admins, found, after) in cases {
+            let conn = test_conn();
+            for i in 0..other_admins {
+                create_user(&conn, &format!("admin{i}"), true, 0).unwrap();
+            }
+            let dana = create_directory_user(&conn, "dana", "id-1", "cn=old,dc=t", 1).unwrap();
+            conn.execute(
+                "UPDATE users SET is_admin = ?2, admin_from_directory = ?3,
+                        disabled = ?4, disabled_by = ?5 WHERE id = ?1",
+                params![
+                    dana.id,
+                    before.is_admin,
+                    before.admin_from_directory,
+                    before.disabled_by.is_some(),
+                    before.disabled_by.map(DisabledBy::text)
+                ],
+            )
+            .unwrap();
+            put_user_groups(&conn, dana.id, &["cn=old,dc=t".to_string()]).unwrap();
+
+            let effect = apply_directory_check(
+                &conn,
+                dana.id,
+                &DirectoryCheck {
+                    found: found.clone(),
+                },
+                99,
+            )
+            .unwrap();
+            let got = get_user(&conn, dana.id).unwrap().unwrap();
+            assert_eq!(effect, after.effect, "{name}: effect");
+            assert_eq!(got.disabled, after.disabled, "{name}: disabled");
+            assert_eq!(got.disabled_by, after.disabled_by, "{name}: disabled_by");
+            assert_eq!(got.directory_state, Some(after.state), "{name}: state");
+            assert_eq!(got.is_admin, after.is_admin, "{name}: is_admin");
+            assert_eq!(
+                got.admin_from_directory, after.admin_from_directory,
+                "{name}: admin_from_directory"
+            );
+            let (dn, checked): (String, i64) = conn
+                .query_row(
+                    "SELECT directory_dn, directory_checked_at FROM users WHERE id = ?1",
+                    [dana.id],
+                    |r| Ok((r.get(0)?, r.get(1)?)),
+                )
+                .unwrap();
+            assert_eq!(checked, 99, "{name}: checked_at");
+            let groups = user_groups(&conn, dana.id).unwrap();
+            match found {
+                Some(entry) => {
+                    assert_eq!(dn, entry.dn, "{name}: dn");
+                    assert_eq!(groups, ["cn=g,dc=t"], "{name}: groups");
+                }
+                None => {
+                    assert_eq!(dn, "cn=old,dc=t", "{name}: dn kept");
+                    assert_eq!(groups, ["cn=old,dc=t"], "{name}: groups kept");
+                }
+            }
+        }
+    }
+
+    #[test]
+    fn apply_directory_check_renames_only_to_a_free_valid_name() {
+        let cases: [(&str, &str, bool, &str); 6] = [
+            ("free name", "dana.k", true, "dana.k"),
+            ("case-only change of its own name", "DANA", true, "DANA"),
+            ("taken by another (case-insensitive)", "BOB", false, "dana"),
+            ("invalid characters", "dana k", false, "dana"),
+            ("empty", "", false, "dana"),
+            ("unchanged", "dana", false, "dana"),
+        ];
+        for (name, new, renamed, expect) in cases {
+            let conn = test_conn();
+            create_user(&conn, "bob", false, 0).unwrap();
+            let dana = create_directory_user(&conn, "dana", "id-1", "dn", 1).unwrap();
+            let effect = apply_directory_check(
+                &conn,
+                dana.id,
+                &DirectoryCheck {
+                    found: Some(FoundEntry {
+                        username: new.into(),
+                        ..entry()
+                    }),
+                },
+                5,
+            )
+            .unwrap();
+            assert_eq!(effect.renamed, renamed, "{name}");
+            assert_eq!(
+                get_user(&conn, dana.id).unwrap().unwrap().username,
+                expect,
+                "{name}"
+            );
+        }
+    }
+
+    #[test]
+    fn apply_directory_check_on_a_missing_user_does_nothing() {
+        let conn = test_conn();
+        let effect =
+            apply_directory_check(&conn, Uuid::new_v4(), &DirectoryCheck { found: None }, 1)
+                .unwrap();
+        assert_eq!(effect, CheckEffect::default());
+    }
 }
diff --git a/crates/server/src/store/vaults.rs b/crates/server/src/store/vaults.rs
index 5b564f5cefc5a53e4a9cdceb22c2d0581598a91e..eec465027300e15d1cfbea6cd5543ff5faeb995e 100644
--- a/crates/server/src/store/vaults.rs
+++ b/crates/server/src/store/vaults.rs
@@ -308,6 +308,9 @@ pub fn delete_vault(
     // A re-created vault starts over: no log, no rotation, key generation 1.
     conn.execute("DELETE FROM vault_log WHERE vault_id = ?1", [id])?;
     conn.execute("DELETE FROM rotations WHERE vault_id = ?1", [id])?;
+    // The rules came from the log; the pending grants from the rules.
+    conn.execute("DELETE FROM vault_rules WHERE vault_id = ?1", [id])?;
+    conn.execute("DELETE FROM pending_grants WHERE vault_id = ?1", [id])?;
     conn.execute(
         "UPDATE vaults SET key_id = 1, rotation_due = NULL,
                 log_head_seq = NULL, log_head_hash = NULL WHERE id = ?1",
diff --git a/crates/server/src/web/settings.rs b/crates/server/src/web/settings.rs
index c408597401560bf57e5ae993ae0302a11dfe24f7..5f137649bcedf6543af054a0f849afd0e7fce2b0 100644
--- a/crates/server/src/web/settings.rs
+++ b/crates/server/src/web/settings.rs
@@ -14,7 +14,7 @@ use super::session::{AdminAuth, AdminPost, NoFields};
 use super::{error_text, redirect_with, render, Flashes, Nav};
 use crate::admin;
 use crate::backup::BackupInfo;
-use crate::store::ServerSettings;
+use crate::store::{ServerSettings, DEFAULT_DIRECTORY_SYNC_SECS};
 use crate::AppState;
 
 #[derive(Debug, Clone, PartialEq, Eq)]
@@ -118,6 +118,7 @@ impl SessionsForm {
             access_ttl_secs: minutes.saturating_mul(60),
             idle_limit_days: days(&self.idle_limit_days, "idle limit")?,
             passphrase_every_days: days(&self.passphrase_every_days, "passphrase interval")?,
+            directory_sync_secs: DEFAULT_DIRECTORY_SYNC_SECS,
         })
     }
 }
@@ -170,9 +171,18 @@ pub async fn save_sessions(
     AdminPost { auth, form }: AdminPost<SessionsForm>,
 ) -> Response {
     let saved = match form.parse() {
-        Ok(settings) => admin::set_settings(&state, settings)
-            .await
-            .map_err(|err| error_text(&err)),
+        Ok(mut settings) => {
+            // This form doesn't carry the directory sync interval (yet).
+            match admin::get_settings(&state).await {
+                Ok(current) => {
+                    settings.directory_sync_secs = current.directory_sync_secs;
+                    admin::set_settings(&state, settings)
+                        .await
+                        .map_err(|err| error_text(&err))
+                }
+                Err(err) => Err(error_text(&err)),
+            }
+        }
         Err(error) => Err(error),
     };
     let flash = match saved {
diff --git a/crates/server/tests/admin.rs b/crates/server/tests/admin.rs
index 5ef6d3491316964c904a5541409f43e3de8e43c5..ff91c7f1da029c3918d2e4f0bb41136f33644971 100644
--- a/crates/server/tests/admin.rs
+++ b/crates/server/tests/admin.rs
@@ -509,6 +509,7 @@ async fn session_settings_reach_new_tokens() {
         access_ttl_secs: 300,
         idle_limit_days: Some(7),
         passphrase_every_days: Some(30),
+        ..ServerSettings::default()
     };
     admin::set_settings(&server.state, settings).await.unwrap();
     let session = sign_in(&server, &ada).await;
diff --git a/crates/server/tests/web_pages.rs b/crates/server/tests/web_pages.rs
index 19a6153ac8c924c2282f087d822a7f76b7d3ea00..39762c62498503af9a58a492bce050d8e5424e9a 100644
--- a/crates/server/tests/web_pages.rs
+++ b/crates/server/tests/web_pages.rs
@@ -204,6 +204,7 @@ async fn session_settings_are_validated_and_saved() {
             access_ttl_secs: 600,
             idle_limit_days: None,
             passphrase_every_days: Some(14),
+            ..ServerSettings::default()
         }
     );
     // The next token issued follows the new interval.
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
feat(server): store directory accounts, group rules and pending grants (migration v4)

Migration v4 adds the directory columns on users, user_groups, TOTP
enrolments, the sync status row, the vault_rules mirror, pending_grants and
grants.removed_reason / via_rules. New store functions for directory users
(apply_directory_check implements spec 4.1/4.2), enrolments, sync status,
rules and pending grants, plus LDAP settings and the directory sync interval.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````

### Task 3: feat(server): sign in directory users, with TOTP enrolment in the app

**Draft commit:** `d3d8067` (the tree this task must reproduce outside `docs/`).

**Files:**
- Modify `Cargo.lock`
- Modify `crates/server-auth/src/identity.rs`
- Modify `crates/server-auth/src/lib.rs`
- Modify `crates/server/Cargo.toml`
- Modify `crates/server/src/api/auth.rs`
- Modify `crates/server/src/api/mod.rs`
- Modify `crates/server/src/serve.rs`
- Modify `crates/server/src/signin.rs`
- Modify `crates/server/src/state.rs`
- Modify `crates/server/src/web/mod.rs`
- Modify `crates/server/src/web/setup.rs`
- Modify `crates/server/src/web/snapshots.rs`
- Create `crates/server/templates/signin_enrol.html`
- Create `crates/server/tests/api_directory_signin.rs`
- Create `crates/server/tests/snapshots/signin_enrol.html`
- Create `crates/server/tests/snapshots/signin_enrol_error.html`
- Modify `crates/server/tests/web_session.rs`

**Interfaces:**
- Produces: `AppState::{directory, set_directory, reload_directory}`; `check_sign_in(state, ip, username, password, totp, require_totp_override)` with `SignInCheck::{TotpRequired, TotpEnrolment, DirectoryUnavailable}`; `complete_enrolment`; `halo_server_auth::{check_totp, TotpCheck}`, `Verdict::MissingTotp`; `POST /api/v1/auth/signin/enrol`; `POST /admin/signin/enrol`.

**Tests:** Against `halo-ldap-testserver`: provisioning modes, required and admin groups, local name wins, rename, empty password makes no bind, backoff, disabled accounts in both profiles, TOTP off, enrolment then `totp_required`, used and expired tokens, no overwrite of a secret, the directory turned off before enrolment, 503 without counting a failure, `/me/password` refused, `source`, StartTLS, the web admin's enrolment page.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 51bc40931dc574938f02420946fc7ddb4c3d1663..59ffb8f53248f8e5f3cdd98e655dcd6567f3e228 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1820,6 +1820,7 @@ dependencies = [
  "chrono",
  "futures-util",
  "halo-core-vault",
+ "halo-ldap-testserver",
  "halo-server",
  "halo-server-api",
  "halo-server-auth",
diff --git a/crates/server-auth/src/identity.rs b/crates/server-auth/src/identity.rs
index f734f3c96515cb73d6e840cf3cff1d595a83da9d..dd664190a6b3710f5294215a4bb444a32b3089e8 100644
--- a/crates/server-auth/src/identity.rs
+++ b/crates/server-auth/src/identity.rs
@@ -21,6 +21,39 @@ pub enum Verdict {
     WrongPassword,
     /// The password was right, the TOTP code wasn't (or was already used).
     WrongTotp,
+    /// The password was right and no code was given (an empty field): the
+    /// caller asks for one. Not a failed attempt.
+    MissingTotp,
+}
+
+/// The outcome of checking a TOTP code against a stored secret.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum TotpCheck {
+    /// The code is right and newer than the last accepted one; the caller
+    /// stores this step.
+    Ok(u64),
+    /// The code is empty (or only spaces).
+    Missing,
+    /// No secret, a wrong code, or a code already used.
+    Wrong,
+}
+
+/// Checks `code` against `secret` at `now`; a code whose step isn't newer
+/// than `last_step` is wrong (a code works once).
+pub fn check_totp(
+    secret: Option<&[u8]>,
+    last_step: Option<u64>,
+    code: &str,
+    now: i64,
+) -> TotpCheck {
+    if code.trim().is_empty() {
+        return TotpCheck::Missing;
+    }
+    let now = u64::try_from(now).unwrap_or(0);
+    match secret.and_then(|secret| verify_totp(secret, code, now)) {
+        Some(step) if last_step.is_none_or(|last| step > last) => TotpCheck::Ok(step),
+        _ => TotpCheck::Wrong,
+    }
 }
 
 /// Where accounts are verified. Slice 2 has only [`Local`]; LDAP arrives in
@@ -80,15 +113,12 @@ impl IdentitySource for Local {
         if !self.hasher.verify(password, hash) {
             return Verdict::WrongPassword;
         }
-        let now = u64::try_from(now_unix).unwrap_or(0);
         // A password without TOTP can't happen through the invite flow;
         // refuse rather than let it sign in with one factor.
-        let step = totp_secret.and_then(|secret| verify_totp(secret, totp, now));
-        match step {
-            Some(step) if totp_last_step.is_none_or(|last| step > last) => {
-                Verdict::Ok { totp_step: step }
-            }
-            _ => Verdict::WrongTotp,
+        match check_totp(totp_secret, totp_last_step, totp, now_unix) {
+            TotpCheck::Ok(step) => Verdict::Ok { totp_step: step },
+            TotpCheck::Missing => Verdict::MissingTotp,
+            TotpCheck::Wrong => Verdict::WrongTotp,
         }
     }
 }
@@ -194,6 +224,45 @@ mod tests {
         );
     }
 
+    #[test]
+    fn an_empty_code_is_reported_as_missing() {
+        let local = local();
+        let hash = local.hasher().hash("password-1").unwrap();
+        let secret = TotpSecret::generate();
+        let stored = StoredCredentials {
+            password_hash: Some(&hash),
+            totp_secret: Some(secret.as_bytes()),
+            totp_last_step: None,
+        };
+        for empty in ["", "  "] {
+            assert_eq!(
+                local.verify(Some(stored), "password-1", empty, 0),
+                Verdict::MissingTotp
+            );
+        }
+        // A wrong password with no code is still a wrong password.
+        assert_eq!(
+            local.verify(Some(stored), "nope", "", 0),
+            Verdict::WrongPassword
+        );
+    }
+
+    #[test]
+    fn check_totp_distinguishes_missing_wrong_and_used() {
+        let secret = TotpSecret::generate();
+        let now = 1_700_000_000i64;
+        let step = now as u64 / 30;
+        let code = format!("{:06}", totp_at(secret.as_bytes(), now as u64));
+        let s = Some(secret.as_bytes());
+        assert_eq!(check_totp(s, None, &code, now), TotpCheck::Ok(step));
+        assert_eq!(check_totp(s, Some(step), &code, now), TotpCheck::Wrong);
+        assert_eq!(check_totp(s, None, "", now), TotpCheck::Missing);
+        assert_eq!(check_totp(s, None, " ", now), TotpCheck::Missing);
+        assert_eq!(check_totp(s, None, "12345", now), TotpCheck::Wrong);
+        assert_eq!(check_totp(None, None, &code, now), TotpCheck::Wrong);
+        assert_eq!(check_totp(None, None, "", now), TotpCheck::Missing);
+    }
+
     #[test]
     fn identity_source_is_object_safe() {
         let source: Box<dyn IdentitySource> = Box::new(local());
diff --git a/crates/server-auth/src/lib.rs b/crates/server-auth/src/lib.rs
index 27ea444eb620574aabbb32f289193504b12a3f7d..4bbe554abf089b08e955ca1cc0b1bc6afbfee8a4 100644
--- a/crates/server-auth/src/lib.rs
+++ b/crates/server-auth/src/lib.rs
@@ -14,7 +14,7 @@ mod token;
 mod totp;
 
 pub use error::AuthError;
-pub use identity::{IdentitySource, Local, StoredCredentials, Verdict};
+pub use identity::{check_totp, IdentitySource, Local, StoredCredentials, TotpCheck, Verdict};
 pub use password::{
     check_password_strength, PasswordHasher, PasswordParams, MAX_PASSWORD_LEN, MIN_PASSWORD_LEN,
 };
diff --git a/crates/server/Cargo.toml b/crates/server/Cargo.toml
index 9080653b11546bf763935bdf259a586af9cac74a..a14c324fc6ac6008c0991c818471eb0a7e7783fa 100644
--- a/crates/server/Cargo.toml
+++ b/crates/server/Cargo.toml
@@ -50,6 +50,7 @@ tokio-tungstenite.workspace = true
 futures-util.workspace = true
 rcgen.workspace = true
 halo-tls.workspace = true
+halo-ldap-testserver.workspace = true
 
 [lints]
 workspace = true
diff --git a/crates/server/src/api/auth.rs b/crates/server/src/api/auth.rs
index 084ae369612c444435defb996fa6765c393c0484..4f90495fa02a7213beadef9d5f65492511ff58fb 100644
--- a/crates/server/src/api/auth.rs
+++ b/crates/server/src/api/auth.rs
@@ -4,11 +4,13 @@ use axum::extract::{Path, State};
 use axum::http::StatusCode;
 use axum::Json;
 use halo_server_api::{
-    ChangePasswordRequest, DeviceRename, ErrorCode, InviteInfo, KeyPair, PassphraseUpdate,
-    RefreshRequest, RefreshResponse, SignInRequest, SignInResponse,
+    AccountSource, ApiError, ChangePasswordRequest, DeviceInfo, DeviceRename, EnrolTotpRequest,
+    EnrolmentInfo, ErrorCode, InviteInfo, KeyPair, PassphraseUpdate, RefreshRequest,
+    RefreshResponse, SignInRequest, SignInResponse,
 };
 use halo_server_auth::{
-    check_password_strength, hash_token, invite_is_usable, new_token, AuthError, SIGN_IN_BACKOFF,
+    check_password_strength, hash_token, invite_is_usable, new_token, otpauth_uri, AuthError,
+    TotpSecret, SIGN_IN_BACKOFF,
 };
 use rusqlite::{Connection, TransactionBehavior};
 use uuid::Uuid;
@@ -71,19 +73,48 @@ fn check_failure(check: SignInCheck) -> Result<Box<store::UserSecrets>, Failure>
             ErrorCode::UserDisabled,
             "this account is disabled",
         )),
+        SignInCheck::TotpRequired => Err(Failure::new(
+            ErrorCode::TotpRequired,
+            "enter the code from your authenticator",
+        )),
+        SignInCheck::TotpEnrolment {
+            token,
+            secret,
+            username,
+        } => {
+            let secret = TotpSecret::from_bytes(secret).map_err(|_| Failure::internal())?;
+            Err(Failure(ApiError {
+                enrolment: Some(Box::new(EnrolmentInfo {
+                    token,
+                    secret_base32: secret.to_base32(),
+                    otpauth_uri: otpauth_uri("Halo", &username, &secret),
+                })),
+                ..ApiError::new(
+                    ErrorCode::TotpEnrolmentRequired,
+                    "set up an authenticator to finish signing in",
+                )
+            }))
+        }
+        SignInCheck::DirectoryUnavailable => Err(Failure::retry_after(
+            ErrorCode::DirectoryUnavailable,
+            "can't reach the directory; try again later",
+            DIRECTORY_RETRY_SECS,
+        )),
     }
 }
 
-/// `POST /auth/signin`.
-pub async fn signin(
-    State(state): State<AppState>,
-    ClientIp(ip): ClientIp,
-    ApiJson(req): ApiJson<SignInRequest>,
-) -> Result<Json<SignInResponse>, Failure> {
-    let check = signin::check_sign_in(&state, ip, &req.username, &req.password, &req.totp).await?;
-    let user = check_failure(check)?.user;
+/// The `retry_after` of a `directory_unavailable` answer.
+pub(crate) const DIRECTORY_RETRY_SECS: u64 = 60;
+
+/// Creates the device and its tokens for a signed-in user.
+async fn start_device(
+    state: &AppState,
+    user: store::User,
+    device: DeviceInfo,
+    ip: std::net::IpAddr,
+) -> Result<SignInResponse, Failure> {
     let now = state.now();
-    let response = state
+    state
         .db()
         .run(move |conn| -> Result<SignInResponse, Failure> {
             let tx = immediate(conn)?;
@@ -92,8 +123,8 @@ pub async fn signin(
             let device = store::create_device(
                 &tx,
                 user.id,
-                &clip(&req.device.name, MAX_DEVICE_NAME, "Unnamed device"),
-                &clip(&req.device.platform, MAX_PLATFORM, "unknown"),
+                &clip(&device.name, MAX_DEVICE_NAME, "Unnamed device"),
+                &clip(&device.platform, MAX_PLATFORM, "unknown"),
                 &refresh.hash,
                 Some(&ip.to_string()),
                 now,
@@ -110,11 +141,54 @@ pub async fn signin(
                 expires_at,
                 settings: settings.to_api(),
                 has_keypair,
-                source: halo_server_api::AccountSource::Local,
+                source: user.source,
             })
         })
-        .await?;
-    Ok(Json(response))
+        .await
+}
+
+/// `POST /auth/signin`.
+pub async fn signin(
+    State(state): State<AppState>,
+    ClientIp(ip): ClientIp,
+    ApiJson(req): ApiJson<SignInRequest>,
+) -> Result<Json<SignInResponse>, Failure> {
+    let check =
+        signin::check_sign_in(&state, ip, &req.username, &req.password, &req.totp, false).await?;
+    let user = check_failure(check)?.user;
+    Ok(Json(start_device(&state, user, req.device, ip).await?))
+}
+
+/// `POST /auth/signin/enrol`: finishes a directory user's first TOTP
+/// enrolment (the token from `totp_enrolment_required`) and signs the
+/// device in. Throttled by `ip:`.
+pub async fn enrol(
+    State(state): State<AppState>,
+    ClientIp(ip): ClientIp,
+    ApiJson(req): ApiJson<EnrolTotpRequest>,
+) -> Result<Json<SignInResponse>, Failure> {
+    let (key, now) = (signin::ip_key(ip), state.now());
+    if let Err(retry_after) = state
+        .db()
+        .run(move |conn| signin::check_key(conn, &key, SIGN_IN_BACKOFF, now))
+        .await?
+    {
+        return Err(Failure::retry_after(
+            ErrorCode::Throttled,
+            "too many failed sign-ins; try again later",
+            retry_after,
+        ));
+    }
+    let check = signin::complete_enrolment(&state, ip, &req.enrolment_token, &req.totp, false)
+        .await?
+        .ok_or_else(|| {
+            Failure::new(
+                ErrorCode::EnrolmentExpired,
+                "this enrolment expired or was used; sign in again",
+            )
+        })?;
+    let user = check_failure(check)?.user;
+    Ok(Json(start_device(&state, user, req.device, ip).await?))
 }
 
 /// `POST /auth/refresh`: rotates the refresh token and issues an access token.
@@ -233,7 +307,7 @@ fn refresh_in(
             access,
             expires_at,
             settings: settings.to_api(),
-            source: halo_server_api::AccountSource::Local,
+            source: user.source,
         }),
         None,
     ))
@@ -326,13 +400,20 @@ pub async fn change_password(
         }
         Err(_) => return Err(Failure::bad_request("password is too long")),
     }
-    let username = state
+    let account = state
         .db()
         .run(move |conn| store::get_user(conn, auth.user_id))
         .await?
-        .ok_or_else(Failure::unauthorized)?
-        .username;
-    let check = signin::check_sign_in(&state, ip, &username, &req.current, &req.totp).await?;
+        .ok_or_else(Failure::unauthorized)?;
+    if account.source == AccountSource::Ldap {
+        return Err(Failure::new(
+            ErrorCode::PasswordManagedByDirectory,
+            "this account's password is managed by the directory",
+        ));
+    }
+    let username = account.username;
+    let check =
+        signin::check_sign_in(&state, ip, &username, &req.current, &req.totp, false).await?;
     check_failure(check)?;
     // Hash with no database connection held.
     let hash = state
diff --git a/crates/server/src/api/mod.rs b/crates/server/src/api/mod.rs
index eee53ff67f51f77a017989716625afcda6caeeee..c1359802ade5545b7d6a525155bf9b6bac5e0328 100644
--- a/crates/server/src/api/mod.rs
+++ b/crates/server/src/api/mod.rs
@@ -24,6 +24,7 @@ use crate::{AppState, StoreError};
 fn api_routes() -> Router<AppState> {
     Router::new()
         .route("/auth/signin", post(auth::signin))
+        .route("/auth/signin/enrol", post(auth::enrol))
         .route("/auth/refresh", post(auth::refresh))
         .route("/auth/signout", post(auth::signout))
         .route("/invite/{token}", get(auth::invite))
diff --git a/crates/server/src/serve.rs b/crates/server/src/serve.rs
index 2beec24e7eea94ce1c0c689a3aeab22b33f5a62f..9ad85e34689380496c8464315ba8f8c65681bd7e 100644
--- a/crates/server/src/serve.rs
+++ b/crates/server/src/serve.rs
@@ -146,6 +146,7 @@ pub async fn run(
     extra: Router<AppState>,
     shutdown: impl Future<Output = ()> + Send + 'static,
 ) -> Result<(), ServeError> {
+    state.reload_directory().await?;
     if let Some(link) = admin::ensure_setup_link(&state).await? {
         tracing::warn!("No admin yet. Create one at {}", link.url);
     }
diff --git a/crates/server/src/signin.rs b/crates/server/src/signin.rs
index aba8860db57acc06cc07c82a009dd69cd85e5dce..92e8e66ede00b9f63ecb5cf29c8bf3405bc9a053 100644
--- a/crates/server/src/signin.rs
+++ b/crates/server/src/signin.rs
@@ -10,25 +10,36 @@
 //!
 //! 1. **Reserve** (one transaction): check the three keys, counting attempts
 //!    still in flight for them as failures ([`ThrottlePolicy::check_pending`]),
-//!    register this attempt as in flight, and read the account.
-//! 2. **Verify** the password and code on the hashing pool, no connection held.
+//!    register this attempt as in flight, and read the account (only a
+//!    `source = local` account is kept).
+//! 2. **Verify**, no connection held: a local account's password and code on
+//!    the hashing pool; any other username through the directory (search,
+//!    then the user's own bind) when one is configured, else a dummy hash.
 //! 3. **Settle** (one write transaction): record the failure (a wrong
 //!    password counts against `ip:` and `user:`; a wrong code against those
 //!    and `totp:`, so both look alike from outside), or on success mark the
-//!    code's step used and clear the user's keys. Then the attempt leaves the
-//!    in-flight set.
+//!    code's step used and clear the user's keys. For a directory user this
+//!    also finds or creates the account, applies the directory's state
+//!    (spec §4.1, §4.2) and checks the code (spec §3.3). Then the attempt
+//!    leaves the in-flight set.
+//!
+//! An empty code is asked for ([`SignInCheck::TotpRequired`]) and counts as
+//! no failure; a directory that can't answer is no failure either.
 
 use std::collections::HashMap;
 use std::net::{IpAddr, Ipv6Addr};
 use std::sync::{Arc, Mutex, MutexGuard};
 
+use halo_server_api::{AccountSource, SignOutReason};
 use halo_server_auth::{
-    IdentitySource, Local, StoredCredentials, ThrottlePolicy, Verdict, SIGN_IN_BACKOFF,
-    TOTP_LOCKOUT,
+    check_totp, IdentitySource, Local, StoredCredentials, ThrottlePolicy, TotpCheck, TotpSecret,
+    Verdict, SIGN_IN_BACKOFF, TOTP_LOCKOUT,
 };
+use halo_server_ldap::{BindOutcome, DirectoryUser, LdapSettings, Provisioning};
 use rusqlite::{Connection, TransactionBehavior};
+use uuid::Uuid;
 
-use crate::store::{self, UserSecrets};
+use crate::store::{self, DirectoryCheck, FoundEntry, UserSecrets};
 use crate::{AppState, StoreError};
 
 /// The address a throttle counts: IPv4 as is (IPv4-mapped IPv6 too), IPv6
@@ -75,8 +86,36 @@ pub enum SignInCheck {
     WrongCredentials,
     /// Right password and code, but the account is disabled.
     Disabled,
+    /// Right password; the account needs a code and none was given.
+    TotpRequired,
+    /// Right password; a directory account that must enrol an authenticator
+    /// first. `token` finishes it ([`complete_enrolment`]); `secret` is the
+    /// new TOTP secret; `username` is the account's name for the QR label.
+    TotpEnrolment {
+        token: String,
+        secret: Vec<u8>,
+        username: String,
+    },
+    /// The directory couldn't be asked. Not counted as a failure.
+    DirectoryUnavailable,
+}
+
+/// What step 2 found out.
+enum Verified {
+    /// A local account's check (or the dummy check for an unknown name).
+    Local(Verdict),
+    /// The directory accepted the user's own bind.
+    Directory {
+        user: Box<DirectoryUser>,
+        settings: Box<LdapSettings>,
+    },
+    /// The directory couldn't be asked.
+    Unavailable,
 }
 
+/// A user to sign out of every stream once the transaction committed.
+type SignOut = Option<Uuid>;
+
 /// `Err(seconds)` if `key` is locked under `policy`.
 pub fn check_key(
     conn: &Connection,
@@ -191,7 +230,11 @@ fn reserve(
         gate: gate.clone(),
         keys: keys.clone(),
     };
-    let secrets = store::user_secrets_by_name(&tx, username)?.map(Box::new);
+    // Only a local account is verified locally; a directory account (or an
+    // unknown name) goes to the directory.
+    let secrets = store::user_secrets_by_name(&tx, username)?
+        .filter(|s| s.user.source == AccountSource::Local)
+        .map(Box::new);
     tx.commit()?;
     Ok(Reserved::Go(reservation, secrets))
 }
@@ -212,18 +255,40 @@ fn verify(
     identity.verify(stored, password, totp, now)
 }
 
-/// Step 3: records the outcome in one write transaction.
+/// Step 3: records the outcome in one write transaction. The second value
+/// is a user whose streams to sign out after the commit (the directory
+/// disabled them).
 fn settle(
     conn: &mut Connection,
     keys: &[String; 3],
-    verdict: Verdict,
+    verified: Verified,
     secrets: Option<Box<UserSecrets>>,
+    code: &str,
+    require_totp_override: bool,
     now: i64,
-) -> Result<SignInCheck, StoreError> {
+) -> Result<(SignInCheck, SignOut), StoreError> {
     let [ip, user, totp] = keys;
     let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
-    let check = match (verdict, secrets) {
-        (Verdict::Ok { totp_step }, Some(secrets)) => {
+    let mut signed_out = None;
+    let check = match (verified, secrets) {
+        (Verified::Unavailable, _) => SignInCheck::DirectoryUnavailable,
+        (
+            Verified::Directory {
+                user: found,
+                settings,
+            },
+            _,
+        ) => settle_directory(
+            &tx,
+            keys,
+            &found,
+            &settings,
+            code,
+            require_totp_override,
+            now,
+            &mut signed_out,
+        )?,
+        (Verified::Local(Verdict::Ok { totp_step }), Some(secrets)) => {
             if secrets.user.disabled {
                 SignInCheck::Disabled
             } else if store::accept_totp_step(&tx, secrets.user.id, totp_step)? {
@@ -235,15 +300,144 @@ fn settle(
                 wrong_totp(&tx, ip, user, totp, now)?
             }
         }
-        (Verdict::WrongTotp, Some(_)) => wrong_totp(&tx, ip, user, totp, now)?,
-        _ => {
-            fail_key(&tx, ip, SIGN_IN_BACKOFF, now)?;
-            fail_key(&tx, user, SIGN_IN_BACKOFF, now)?;
-            SignInCheck::WrongCredentials
-        }
+        (Verified::Local(Verdict::WrongTotp), Some(_)) => wrong_totp(&tx, ip, user, totp, now)?,
+        (Verified::Local(Verdict::MissingTotp), Some(_)) => SignInCheck::TotpRequired,
+        _ => wrong_password(&tx, ip, user, now)?,
     };
     tx.commit()?;
-    Ok(check)
+    Ok((check, signed_out))
+}
+
+fn wrong_password(
+    conn: &Connection,
+    ip: &str,
+    user: &str,
+    now: i64,
+) -> Result<SignInCheck, StoreError> {
+    fail_key(conn, ip, SIGN_IN_BACKOFF, now)?;
+    fail_key(conn, user, SIGN_IN_BACKOFF, now)?;
+    Ok(SignInCheck::WrongCredentials)
+}
+
+/// Spec §3.2 steps 5–7 for a user the directory just authenticated.
+#[allow(clippy::too_many_arguments)]
+fn settle_directory(
+    tx: &Connection,
+    keys: &[String; 3],
+    found: &DirectoryUser,
+    settings: &LdapSettings,
+    code: &str,
+    require_totp_override: bool,
+    now: i64,
+    signed_out: &mut SignOut,
+) -> Result<SignInCheck, StoreError> {
+    let [ip, user, totp] = keys;
+    let allowed = settings
+        .required_group
+        .as_deref()
+        .is_none_or(|group| found.in_group(group));
+    let admin = settings
+        .admin_group
+        .as_deref()
+        .map(|group| found.in_group(group));
+
+    let id = match store::user_by_directory_id(tx, &found.directory_id)? {
+        Some(existing) => existing.id,
+        None => {
+            if settings.provisioning != Provisioning::Automatic || !allowed {
+                tracing::info!(
+                    user = %found.username,
+                    "directory user refused: no Halo account and none may be created"
+                );
+                return wrong_password(tx, ip, user, now);
+            }
+            match store::create_directory_user(
+                tx,
+                &found.username,
+                &found.directory_id,
+                &found.dn,
+                now,
+            ) {
+                Ok(created) => {
+                    tracing::info!(user = %created.username, "directory user created at sign-in");
+                    created.id
+                }
+                Err(StoreError::UsernameTaken | StoreError::InvalidUsername) => {
+                    tracing::info!(
+                        user = %found.username,
+                        "directory user refused: the name is taken by another account or not a valid username"
+                    );
+                    return wrong_password(tx, ip, user, now);
+                }
+                Err(err) => return Err(err),
+            }
+        }
+    };
+
+    let effect = store::apply_directory_check(
+        tx,
+        id,
+        &DirectoryCheck {
+            found: Some(FoundEntry {
+                dn: found.dn.clone(),
+                username: found.username.clone(),
+                disabled: found.disabled,
+                groups: found.groups.clone(),
+                allowed,
+                admin,
+            }),
+        },
+        now,
+    )?;
+    if effect.kept_last_admin {
+        tracing::warn!(user = %found.username, "directory change skipped: last enabled admin");
+    }
+    if effect.disabled_now {
+        store::revoke_user_devices(tx, id, now)?;
+        store::delete_admin_sessions_for(tx, id)?;
+        *signed_out = Some(id);
+    }
+    let secrets = store::user_secrets(tx, id)?.ok_or(StoreError::Corrupt("directory user"))?;
+    let disabled = secrets.user.disabled;
+
+    // A disabled account is reported only after what a sign-in needs
+    // passed (the password, and the code if one can be asked for), as for
+    // local accounts; it is never enrolled or marked as having used a code.
+    if !(settings.require_totp || require_totp_override) {
+        return if disabled {
+            Ok(SignInCheck::Disabled)
+        } else {
+            store::clear_throttle(tx, user)?;
+            store::clear_throttle(tx, totp)?;
+            Ok(SignInCheck::Ok(Box::new(secrets)))
+        };
+    }
+    let Some(secret) = secrets.totp_secret.as_deref() else {
+        if disabled {
+            return Ok(SignInCheck::Disabled);
+        }
+        let fresh = TotpSecret::generate();
+        let token = store::create_enrolment(tx, id, fresh.as_bytes(), now)?;
+        return Ok(SignInCheck::TotpEnrolment {
+            token: token.token,
+            secret: fresh.as_bytes().to_vec(),
+            username: secrets.user.username,
+        });
+    };
+    match check_totp(Some(secret), secrets.totp_last_step, code, now) {
+        TotpCheck::Missing => Ok(SignInCheck::TotpRequired),
+        TotpCheck::Wrong => wrong_totp(tx, ip, user, totp, now),
+        TotpCheck::Ok(_) if disabled => Ok(SignInCheck::Disabled),
+        TotpCheck::Ok(step) => {
+            if store::accept_totp_step(tx, id, step)? {
+                store::clear_throttle(tx, user)?;
+                store::clear_throttle(tx, totp)?;
+                Ok(SignInCheck::Ok(Box::new(secrets)))
+            } else {
+                wrong_totp(tx, ip, user, totp, now)
+            }
+        }
+    }
 }
 
 fn wrong_totp(
@@ -266,6 +460,11 @@ fn wrong_totp(
 /// counters. Parallel attempts for the same address or username count
 /// against each other while they run.
 ///
+/// A local username is checked locally; any other through the directory,
+/// if one is configured (no database connection is held meanwhile).
+/// `require_totp_override` makes a directory user need a code even when the
+/// directory settings don't (the web admin passes `true`).
+///
 /// The work runs in its own task, so a client hanging up mid-check can't
 /// skip the failure being recorded.
 pub async fn check_sign_in(
@@ -274,6 +473,7 @@ pub async fn check_sign_in(
     username: &str,
     password: &str,
     totp: &str,
+    require_totp_override: bool,
 ) -> Result<SignInCheck, StoreError> {
     let state = state.clone();
     let (username, password, totp) = (username.to_string(), password.to_string(), totp.to_string());
@@ -283,32 +483,134 @@ pub async fn check_sign_in(
         let gate = state.sign_in_gate().clone();
         let reserved = {
             let keys = keys.clone();
+            let name = username.clone();
             state
                 .db()
-                .run(move |conn| reserve(conn, &gate, keys, &username, now))
+                .run(move |conn| reserve(conn, &gate, keys, &name, now))
                 .await?
         };
         let (reservation, secrets) = match reserved {
             Reserved::Refused(check) => return Ok(check),
             Reserved::Go(reservation, secrets) => (reservation, secrets),
         };
-        let (verdict, secrets) = state
-            .with_hasher(move |local: &Local| {
-                let verdict = verify(local, secrets.as_deref(), &password, &totp, now);
-                (verdict, secrets)
-            })
-            .await
-            .map_err(|e| StoreError::Worker(e.to_string()))?;
-        let check = state
+        let directory = if secrets.is_none() {
+            state.directory()
+        } else {
+            None
+        };
+        let (verified, secrets) = match directory {
+            Some(directory) => {
+                let verified = match directory.authenticate(username.trim(), &password).await {
+                    Ok(BindOutcome::Ok(user)) => Verified::Directory {
+                        user: Box::new(user),
+                        settings: Box::new(directory.settings().clone()),
+                    },
+                    Ok(BindOutcome::WrongCredentials) => Verified::Local(Verdict::WrongPassword),
+                    Err(err) => {
+                        tracing::warn!("directory sign-in failed: {err}");
+                        Verified::Unavailable
+                    }
+                };
+                (verified, None)
+            }
+            None => {
+                let code = totp.clone();
+                let (verdict, secrets) = state
+                    .with_hasher(move |local: &Local| {
+                        let verdict = verify(local, secrets.as_deref(), &password, &code, now);
+                        (verdict, secrets)
+                    })
+                    .await
+                    .map_err(|e| StoreError::Worker(e.to_string()))?;
+                (Verified::Local(verdict), secrets)
+            }
+        };
+        let settled = state
             .db()
-            .run(move |conn| settle(conn, &keys, verdict, secrets, now))
+            .run(move |conn| {
+                settle(
+                    conn,
+                    &keys,
+                    verified,
+                    secrets,
+                    &totp,
+                    require_totp_override,
+                    now,
+                )
+            })
             .await;
         drop(reservation);
-        check
+        let (check, signed_out) = settled?;
+        if let Some(user) = signed_out {
+            state.user_signed_out(user, SignOutReason::Disabled);
+        }
+        Ok(check)
     });
     task.await.map_err(|e| StoreError::Worker(e.to_string()))?
 }
 
+/// Finishes an in-app enrolment (`POST /auth/signin/enrol`, the web
+/// enrolment page): takes the single-use token, checks `code` against its
+/// secret and stores secret and step. The caller has checked the `ip:`
+/// throttle. `Ok(None)` is an expired or used token, or one that can no
+/// longer be honoured: the account isn't a directory account, the directory
+/// is off, or it already has a TOTP secret (which is never overwritten). A
+/// wrong or empty code is [`SignInCheck::WrongCredentials`] (the token is
+/// used up either way, so the user signs in again) and counts against `ip:`
+/// only. The account must still be enabled.
+///
+/// With `admin_only` a non-admin gets `Ok(Some(SignInCheck::Ok(..)))` with
+/// nothing stored and the token left unused (the web admin refuses them).
+pub async fn complete_enrolment(
+    state: &AppState,
+    ip: IpAddr,
+    token: &str,
+    code: &str,
+    admin_only: bool,
+) -> Result<Option<SignInCheck>, StoreError> {
+    let now = state.now();
+    let hash = halo_server_auth::hash_token(token);
+    let code = code.to_string();
+    let ip = ip_key(ip);
+    let directory_on = state.directory().is_some();
+    state
+        .db()
+        .run(move |conn| -> Result<Option<SignInCheck>, StoreError> {
+            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
+            let Some((user_id, secret)) = store::take_enrolment(&tx, &hash, now)? else {
+                tx.commit()?;
+                return Ok(None);
+            };
+            let usable = store::user_secrets(&tx, user_id)?.filter(|u| {
+                directory_on && u.user.source == AccountSource::Ldap && u.totp_secret.is_none()
+            });
+            let Some(user) = usable else {
+                tx.commit()?;
+                return Ok(None);
+            };
+            if admin_only && !user.user.is_admin {
+                // Dropped, not committed: the token stays usable.
+                return Ok(Some(SignInCheck::Ok(Box::new(user))));
+            }
+            let check = match check_totp(Some(&secret), None, &code, now) {
+                TotpCheck::Ok(step) if !user.user.disabled => {
+                    store::set_totp_secret(&tx, user_id, &secret, Some(step))?;
+                    let enrolled = store::user_secrets(&tx, user_id)?
+                        .ok_or(StoreError::Corrupt("enrolled user"))?;
+                    SignInCheck::Ok(Box::new(enrolled))
+                }
+                TotpCheck::Ok(_) => SignInCheck::Disabled,
+                TotpCheck::Missing | TotpCheck::Wrong => {
+                    fail_key(&tx, &ip, SIGN_IN_BACKOFF, now)?;
+                    SignInCheck::WrongCredentials
+                }
+            };
+            tx.commit()?;
+            Ok(Some(check))
+        })
+        .await
+}
+
 #[cfg(test)]
 mod tests {
     use super::*;
@@ -352,7 +654,16 @@ mod tests {
                 Reserved::Refused(check) => check,
                 Reserved::Go(reservation, secrets) => {
                     let verdict = verify(&self.local, secrets.as_deref(), password, totp, now);
-                    let check = settle(&mut self.conn, &keys, verdict, secrets, now).unwrap();
+                    let (check, _) = settle(
+                        &mut self.conn,
+                        &keys,
+                        Verified::Local(verdict),
+                        secrets,
+                        totp,
+                        false,
+                        now,
+                    )
+                    .unwrap();
                     drop(reservation);
                     check
                 }
@@ -492,6 +803,55 @@ mod tests {
         assert!(matches!(r, SignInCheck::Disabled));
     }
 
+    #[test]
+    fn an_empty_code_is_asked_for_and_never_counted() {
+        let mut f = fixture();
+        for _ in 0..10 {
+            let r = f.check(ip(), "ada", "password-1", "", NOW);
+            assert!(matches!(r, SignInCheck::TotpRequired));
+        }
+        for key in keys_for(ip(), "ada") {
+            assert_eq!(
+                store::get_throttle(&f.conn, &key).unwrap(),
+                Default::default()
+            );
+        }
+        // A wrong password with an empty code is still a wrong password.
+        let r = f.check(ip(), "ada", "nope", "", NOW);
+        assert!(matches!(r, SignInCheck::WrongCredentials));
+        let r = f.check(ip(), "ada", "password-1", &f.code(NOW), NOW);
+        assert!(matches!(r, SignInCheck::Ok(_)));
+    }
+
+    #[test]
+    fn a_directory_that_cannot_answer_counts_as_nothing() {
+        let mut f = fixture();
+        let keys = keys_for(ip(), "dana");
+        let Reserved::Go(reservation, None) =
+            reserve(&mut f.conn, &f.gate, keys.clone(), "dana", NOW).unwrap()
+        else {
+            panic!("an unknown name is reserved without an account");
+        };
+        let (check, _) = settle(
+            &mut f.conn,
+            &keys,
+            Verified::Unavailable,
+            None,
+            "",
+            false,
+            NOW,
+        )
+        .unwrap();
+        drop(reservation);
+        assert!(matches!(check, SignInCheck::DirectoryUnavailable));
+        for key in &keys {
+            assert_eq!(
+                store::get_throttle(&f.conn, key).unwrap(),
+                Default::default()
+            );
+        }
+    }
+
     #[test]
     fn ipv6_addresses_are_throttled_by_slash_64() {
         let a: IpAddr = "2001:db8:1:2:aaaa::1".parse().unwrap();
diff --git a/crates/server/src/state.rs b/crates/server/src/state.rs
index b7c8fd678488783db342035498806f99b1c0d9a1..e56d0021ba7a333f633a5dfd7a57f66b382bfaa0 100644
--- a/crates/server/src/state.rs
+++ b/crates/server/src/state.rs
@@ -1,17 +1,18 @@
 //! Shared server state handed to every handler and service.
 
-use std::sync::Arc;
+use std::sync::{Arc, RwLock};
 use std::time::Duration;
 
 use halo_server_api::{SignOutReason, StreamEvent};
 use halo_server_auth::{AuthError, Local, PasswordHasher, PasswordParams};
+use halo_server_ldap::Directory;
 use tokio::sync::Semaphore;
 
 use crate::signin::SignInGate;
 use uuid::Uuid;
 
 use crate::hub::Hub;
-use crate::{Clock, Config, DataDir, Db};
+use crate::{store, Clock, Config, DataDir, Db, StoreError};
 
 /// What [`AppState::new`] is built from.
 pub struct ServerParts {
@@ -45,6 +46,8 @@ struct Inner {
     hub: Arc<Hub>,
     ping_interval: Duration,
     min_staged_bytes: u64,
+    /// The directory client (R9): `None` while the LDAP source is off.
+    directory: RwLock<Option<Directory>>,
 }
 
 impl AppState {
@@ -64,6 +67,7 @@ impl AppState {
                 hub: Hub::new(),
                 ping_interval: parts.ping_interval,
                 min_staged_bytes: parts.min_staged_bytes,
+                directory: RwLock::new(None),
             }),
         })
     }
@@ -122,6 +126,48 @@ impl AppState {
             .await?
     }
 
+    /// The directory client, if the LDAP source is enabled. A cheap clone
+    /// out of the lock; never held across an await.
+    pub fn directory(&self) -> Option<Directory> {
+        match self.inner.directory.read() {
+            Ok(guard) => guard.clone(),
+            Err(poisoned) => poisoned.into_inner().clone(),
+        }
+    }
+
+    /// Replaces the directory client (`None` turns the LDAP source off).
+    pub fn set_directory(&self, directory: Option<Directory>) {
+        match self.inner.directory.write() {
+            Ok(mut guard) => *guard = directory,
+            Err(poisoned) => *poisoned.into_inner() = directory,
+        }
+    }
+
+    /// Rebuilds the directory client from the stored settings: `None` when
+    /// they are missing, disabled or unusable (logged). The
+    /// `HALO_LDAP_BIND_PASSWORD` environment variable overrides the stored
+    /// bind password. Run at start and after every settings save.
+    pub async fn reload_directory(&self) -> Result<(), StoreError> {
+        let settings = self.db().run(|conn| store::get_ldap_settings(conn)).await?;
+        let directory = settings.filter(|s| s.enabled).and_then(|mut settings| {
+            if let Some(password) = std::env::var("HALO_LDAP_BIND_PASSWORD")
+                .ok()
+                .filter(|p| !p.is_empty())
+            {
+                settings.bind_password = password;
+            }
+            match Directory::new(settings) {
+                Ok(directory) => Some(directory),
+                Err(err) => {
+                    tracing::warn!("LDAP settings unusable, directory sign-in is off: {err}");
+                    None
+                }
+            }
+        });
+        self.set_directory(directory);
+        Ok(())
+    }
+
     /// Sign-in attempts in flight (see [`crate::signin`]).
     pub fn sign_in_gate(&self) -> &Arc<SignInGate> {
         &self.inner.sign_in_gate
diff --git a/crates/server/src/web/mod.rs b/crates/server/src/web/mod.rs
index 5b69858ec37fb0b79e16fd20cfc6a24fb7f8f9ef..472e18846c589520bd41c77f2c09ff8872c66e72 100644
--- a/crates/server/src/web/mod.rs
+++ b/crates/server/src/web/mod.rs
@@ -91,6 +91,7 @@ pub fn router() -> Router<AppState> {
     Router::new()
         .route("/admin", get(home))
         .route("/admin/signin", get(setup::signin_page).post(setup::signin))
+        .route("/admin/signin/enrol", post(setup::signin_enrol))
         .route("/admin/signout", post(setup::signout))
         .route("/admin/setup", get(setup::setup_page).post(setup::setup))
         .route("/admin/setup/done", get(setup::setup_done))
diff --git a/crates/server/src/web/setup.rs b/crates/server/src/web/setup.rs
index e8b4c13e8d6c655a421da4649115599ab1d95ddd..d8df5e54b5cc47f4e992800f9961c1608718c409 100644
--- a/crates/server/src/web/setup.rs
+++ b/crates/server/src/web/setup.rs
@@ -80,9 +80,24 @@ pub struct SignInForm {
     code: String,
 }
 
+#[derive(Template)]
+#[template(path = "signin_enrol.html")]
+pub(crate) struct SignInEnrolPage {
+    pub csrf: String,
+    pub username: String,
+    pub token: String,
+    pub totp: TotpView,
+    pub error: Option<String>,
+}
+
+/// What the sign-in pages say when the directory can't answer.
+const DIRECTORY_DOWN: &str = "Can't reach the directory. Try again later.";
+
 /// `POST /admin/signin`: password and TOTP through the app's throttled
 /// sign-in check (`signin::check_sign_in`); the account must be an enabled
-/// admin. A session the browser already had is ended first.
+/// admin. A session the browser already had is ended first. Admins always
+/// need a code: an empty one is asked for, and a directory admin who has
+/// none yet is taken to the enrolment page.
 pub async fn signin(
     State(state): State<AppState>,
     ClientIp(ip): ClientIp,
@@ -94,7 +109,7 @@ pub async fn signin(
         password,
         code,
     } = form;
-    let check = signin::check_sign_in(&state, ip, &username, &password, code.trim()).await;
+    let check = signin::check_sign_in(&state, ip, &username, &password, code.trim(), true).await;
     let error = |status: StatusCode, text: &str| {
         let page = SignInPage {
             csrf: csrf.clone(),
@@ -117,6 +132,30 @@ pub async fn signin(
             StatusCode::UNAUTHORIZED,
             "Wrong username, password or code.",
         ),
+        Ok(SignInCheck::TotpRequired) => error(
+            StatusCode::UNAUTHORIZED,
+            "Enter the code from your authenticator.",
+        ),
+        Ok(SignInCheck::TotpEnrolment {
+            token,
+            secret,
+            username,
+        }) => match TotpSecret::from_bytes(secret) {
+            Ok(secret) => render(
+                StatusCode::OK,
+                &SignInEnrolPage {
+                    csrf,
+                    totp: TotpView::new(&username, &secret),
+                    username,
+                    token,
+                    error: None,
+                },
+            ),
+            Err(_) => server_error(&StoreError::Corrupt("enrolment secret")),
+        },
+        Ok(SignInCheck::DirectoryUnavailable) => {
+            error(StatusCode::SERVICE_UNAVAILABLE, DIRECTORY_DOWN)
+        }
         Ok(SignInCheck::Throttled { retry_after } | SignInCheck::TotpLocked { retry_after }) => {
             error(
                 StatusCode::TOO_MANY_REQUESTS,
@@ -127,6 +166,67 @@ pub async fn signin(
     }
 }
 
+#[derive(Deserialize)]
+pub struct EnrolForm {
+    #[serde(default)]
+    token: String,
+    #[serde(default)]
+    code: String,
+}
+
+/// `POST /admin/signin/enrol`: the code that proves the new authenticator;
+/// completes the sign-in. The token is single use, so a wrong code sends the
+/// admin back to the sign-in page.
+pub async fn signin_enrol(
+    State(state): State<AppState>,
+    ClientIp(ip): ClientIp,
+    headers: HeaderMap,
+    PublicPost { form, csrf }: PublicPost<EnrolForm>,
+) -> Response {
+    let again = |status: StatusCode, text: &str| {
+        let page = SignInPage {
+            csrf: csrf.clone(),
+            username: String::new(),
+            error: Some(text.to_string()),
+        };
+        render(status, &page)
+    };
+    let (key, now) = (signin::ip_key(ip), state.now());
+    match state
+        .db()
+        .run(move |conn| signin::check_key(conn, &key, SIGN_IN_BACKOFF, now))
+        .await
+    {
+        Ok(Ok(())) => {}
+        Ok(Err(retry_after)) => return too_many(retry_after),
+        Err(err) => return server_error(&err),
+    }
+    match signin::complete_enrolment(&state, ip, &form.token, form.code.trim(), true).await {
+        Ok(Some(SignInCheck::Ok(secrets))) if secrets.user.is_admin => {
+            tracing::info!(user = %secrets.user.username, "admin enrolled an authenticator and signed in");
+            if let Err(err) = session::end_presented_session(&state, &headers).await {
+                return server_error(&err);
+            }
+            signed_in(&state, secrets.user.id).await
+        }
+        Ok(Some(SignInCheck::Ok(_))) => {
+            again(StatusCode::FORBIDDEN, "This account is not an admin.")
+        }
+        Ok(Some(SignInCheck::Disabled)) => {
+            again(StatusCode::FORBIDDEN, "This account is disabled.")
+        }
+        Ok(Some(_)) => again(
+            StatusCode::UNAUTHORIZED,
+            "That code is wrong. Sign in again to get a new key.",
+        ),
+        Ok(None) => again(
+            StatusCode::UNAUTHORIZED,
+            "That setup link expired or was used. Sign in again.",
+        ),
+        Err(err) => server_error(&err),
+    }
+}
+
 /// `POST /admin/signout`.
 pub async fn signout(
     State(state): State<AppState>,
diff --git a/crates/server/src/web/snapshots.rs b/crates/server/src/web/snapshots.rs
index 963dd5d0628d63ed2510b042c8e89dcd0d9d5e67..d4f7593c6dfff96fffd081dbf39f9fcabbf94cb9 100644
--- a/crates/server/src/web/snapshots.rs
+++ b/crates/server/src/web/snapshots.rs
@@ -16,7 +16,7 @@ use uuid::Uuid;
 use super::devices::{DeviceRow, DevicesPage};
 use super::invite::{InviteDonePage, InvitePage};
 use super::settings::{BackupView, SettingsPage};
-use super::setup::{SetupPage, SignInPage, RESET_DONE, SETUP_DONE};
+use super::setup::{SetupPage, SignInEnrolPage, SignInPage, RESET_DONE, SETUP_DONE};
 use super::users::{DeletePage, LinkView, UserPage, UserRow, UserVaultRow, UsersPage};
 use super::vaults::{MemberView, VaultPage, VaultRow, VaultsPage};
 use super::{MessagePage, Nav};
@@ -103,6 +103,30 @@ fn signin() {
     );
 }
 
+#[test]
+fn signin_enrol() {
+    assert_snapshot(
+        "signin_enrol",
+        &SignInEnrolPage {
+            csrf: CSRF.into(),
+            username: "dana".into(),
+            token: "enrol-token".into(),
+            totp: fixed_totp("dana"),
+            error: None,
+        },
+    );
+    assert_snapshot(
+        "signin_enrol_error",
+        &SignInEnrolPage {
+            csrf: CSRF.into(),
+            username: "dana".into(),
+            token: "enrol-token".into(),
+            totp: fixed_totp("dana"),
+            error: Some("That code is wrong; check the time on your phone.".into()),
+        },
+    );
+}
+
 #[test]
 fn setup_first_admin() {
     assert_snapshot(
diff --git a/crates/server/templates/signin_enrol.html b/crates/server/templates/signin_enrol.html
new file mode 100644
index 0000000000000000000000000000000000000000..35f52ed76f6e3c0182314f03c315eae492f11298
--- /dev/null
+++ b/crates/server/templates/signin_enrol.html
@@ -0,0 +1,18 @@
+{% extends "public.html" %}
+{% block title %}Set up your authenticator{% endblock %}
+{% block content %}
+<h1>Set up your authenticator</h1>
+<p>{{ username }}, your password was right. Halo also needs a code from an authenticator app. Add this key to one, then enter the code it shows.</p>
+{% if let Some(error) = error %}<div class="error" role="alert">{{ error }}</div>{% endif %}
+<form method="post" action="/admin/signin/enrol" class="card">
+<input type="hidden" name="csrf" value="{{ csrf }}">
+<input type="hidden" name="token" value="{{ token }}">
+<h2>Authenticator</h2>
+<p>Scan this code with your authenticator app, or enter the key by hand.</p>
+<div class="qr">{{ totp.qr_svg|safe }}</div>
+<p>Key: <code>{{ totp.grouped }}</code></p>
+<label for="code">Code from the app</label>
+<input id="code" name="code" type="text" inputmode="numeric" pattern="[0-9 ]*" autocomplete="one-time-code" required autofocus>
+<button type="submit">Finish signing in</button>
+</form>
+{% endblock %}
diff --git a/crates/server/tests/api_directory_signin.rs b/crates/server/tests/api_directory_signin.rs
new file mode 100644
index 0000000000000000000000000000000000000000..177fc44676a582c03193267764f6bb23b301a849
--- /dev/null
+++ b/crates/server/tests/api_directory_signin.rs
@@ -0,0 +1,722 @@
+//! Directory sign-in (`/auth/signin`, `/auth/signin/enrol`, `/me/password`
+//! and the web admin's sign-in) against `halo-ldap-testserver`.
+
+mod common;
+
+use common::browser::Browser;
+use common::{client, expect_error};
+use halo_ldap_testserver::{
+    Directory as TestDir, LdapTestServer, Profile, TestCa, SEED_PASSWORD, SERVICE_PASSWORD,
+};
+use halo_server::store;
+use halo_server::testing::TestServer;
+use halo_server_api::{
+    AccountSource, ApiError, DeviceInfo, EnrolTotpRequest, ErrorCode, RefreshRequest,
+    RefreshResponse, SignInRequest, SignInResponse,
+};
+use halo_server_auth::{totp_at, TotpSecret};
+use halo_server_ldap::{LdapSettings, Preset, Provisioning};
+use reqwest::StatusCode;
+
+struct Env {
+    server: TestServer,
+    ldap: LdapTestServer,
+    dir: TestDir,
+}
+
+fn settings(profile: Profile, td: &TestDir, url: &str) -> LdapSettings {
+    let preset = match profile {
+        Profile::ActiveDirectory => Preset::ActiveDirectory,
+        Profile::Generic => Preset::Generic,
+    };
+    let mut s = LdapSettings::preset_defaults(preset);
+    s.enabled = true;
+    s.urls = vec![url.to_string()];
+    s.allow_unencrypted = true;
+    s.bind_dn = td.service_dn();
+    s.bind_password = SERVICE_PASSWORD.to_string();
+    s.user_base = format!("ou=people,{}", td.base_dn());
+    s.group_base = format!("ou=groups,{}", td.base_dn());
+    s.require_totp = false;
+    s
+}
+
+fn group_dn(td: &TestDir, name: &str) -> String {
+    format!("cn={name},ou=groups,{}", td.base_dn())
+}
+
+async fn env_with(profile: Profile, tweak: impl FnOnce(&mut LdapSettings, &TestDir)) -> Env {
+    let server = TestServer::start().await;
+    let dir = TestDir::seeded(profile);
+    let ldap = LdapTestServer::start(dir.clone()).await.unwrap();
+    let mut s = settings(profile, &dir, &ldap.url());
+    tweak(&mut s, &dir);
+    save(&server, &s).await;
+    Env { server, ldap, dir }
+}
+
+async fn env(tweak: impl FnOnce(&mut LdapSettings, &TestDir)) -> Env {
+    env_with(Profile::ActiveDirectory, tweak).await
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
+async fn post_signin(server: &TestServer, req: &SignInRequest) -> reqwest::Response {
+    client()
+        .post(server.api("/auth/signin"))
+        .json(req)
+        .send()
+        .await
+        .unwrap()
+}
+
+async fn signed_in(server: &TestServer, username: &str, password: &str) -> SignInResponse {
+    let resp = post_signin(server, &request(username, password, "")).await;
+    assert_eq!(resp.status(), StatusCode::OK);
+    resp.json().await.unwrap()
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
+fn wrong(code: &str) -> String {
+    format!("{:06}", (code.parse::<u32>().unwrap() + 3) % 1_000_000)
+}
+
+/// Starts an enrolment for `username` and returns `(token, secret_base32)`.
+async fn start_enrolment(server: &TestServer, username: &str) -> (String, String) {
+    let resp = post_signin(server, &request(username, SEED_PASSWORD, "")).await;
+    let err = expect_error(resp, 401, ErrorCode::TotpEnrolmentRequired).await;
+    let info = err.enrolment.expect("enrolment info");
+    assert!(info.otpauth_uri.starts_with("otpauth://totp/Halo:"));
+    assert!(info.otpauth_uri.contains(&info.secret_base32));
+    (info.token, info.secret_base32)
+}
+
+async fn enrol(server: &TestServer, token: &str, totp: &str) -> reqwest::Response {
+    client()
+        .post(server.api("/auth/signin/enrol"))
+        .json(&EnrolTotpRequest {
+            enrolment_token: token.into(),
+            totp: totp.into(),
+            device: DeviceInfo {
+                name: "Test Mac".into(),
+                platform: "macOS".into(),
+            },
+        })
+        .send()
+        .await
+        .unwrap()
+}
+
+async fn user_named(server: &TestServer, name: &str) -> Option<store::User> {
+    let name = name.to_string();
+    server
+        .state
+        .db()
+        .run(move |conn| store::find_user_by_name(conn, &name))
+        .await
+        .unwrap()
+}
+
+#[tokio::test]
+async fn automatic_provisioning_creates_the_user_and_ignores_totp_when_off() {
+    let e = env(|_, _| {}).await;
+    let session = signed_in(&e.server, "dana", SEED_PASSWORD).await;
+    assert_eq!(session.source, AccountSource::Ldap);
+    assert!(!session.has_keypair);
+    let user = user_named(&e.server, "dana").await.unwrap();
+    assert_eq!(user.id, session.user_id);
+    assert_eq!(user.source, AccountSource::Ldap);
+    assert!(!user.has_password && !user.has_totp && !user.is_admin);
+    // The group cache was written; the directory's case is normalised.
+    let id = user.id;
+    let groups = e
+        .server
+        .state
+        .db()
+        .run(move |conn| store::user_groups(conn, id))
+        .await
+        .unwrap();
+    assert!(groups.contains(&halo_server_ldap::normalize_dn(&group_dn(
+        &e.dir,
+        "halo-users"
+    ))));
+    // A second sign-in finds the same user.
+    let again = signed_in(&e.server, "dana", SEED_PASSWORD).await;
+    assert_eq!(again.user_id, session.user_id);
+    // A directory code is ignored with Require TOTP off.
+    let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, "123456")).await;
+    assert_eq!(resp.status(), StatusCode::OK);
+}
+
+#[tokio::test]
+async fn generic_profile_signs_in_too() {
+    let e = env_with(Profile::Generic, |_, _| {}).await;
+    let session = signed_in(&e.server, "eli", SEED_PASSWORD).await;
+    assert_eq!(session.source, AccountSource::Ldap);
+}
+
+#[tokio::test]
+async fn admin_added_provisioning_refuses_unknown_users() {
+    let e = env(|s, _| s.provisioning = Provisioning::AdminAdded).await;
+    let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, "")).await;
+    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    assert!(user_named(&e.server, "dana").await.is_none());
+}
+
+#[tokio::test]
+async fn the_required_group_gates_creation_and_the_admin_group_sets_admin() {
+    let e = env(|s, d| {
+        s.required_group = Some(group_dn(d, "halo-ops"));
+        s.admin_group = Some(group_dn(d, "halo-admins"));
+    })
+    .await;
+    // `fay` is in halo-admins but not halo-ops: refused, nothing created.
+    let resp = post_signin(&e.server, &request("fay", SEED_PASSWORD, "")).await;
+    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    assert!(user_named(&e.server, "fay").await.is_none());
+    // `dana` (in halo-ops) is in; not an admin.
+    signed_in(&e.server, "dana", SEED_PASSWORD).await;
+    let dana = user_named(&e.server, "dana").await.unwrap();
+    assert!(!dana.is_admin);
+    // `eli` is in halo-ops through the nested group (AD matches the chain).
+    signed_in(&e.server, "eli", SEED_PASSWORD).await;
+    // Once `fay` is in the required group too, they are made an admin.
+    let fay_dn = e.dir.user("fay").unwrap().dn;
+    e.dir.add_member("halo-ops", &fay_dn);
+    signed_in(&e.server, "fay", SEED_PASSWORD).await;
+    let fay = user_named(&e.server, "fay").await.unwrap();
+    assert!(fay.is_admin && fay.admin_from_directory);
+}
+
+#[tokio::test]
+async fn a_local_name_wins_and_the_directory_is_not_asked() {
+    let e = env(|_, _| {}).await;
+    let local = e.server.add_user("dana", "password-1").await;
+    let before = e.dir.bind_count();
+    // The directory password is wrong for the local account.
+    let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, "")).await;
+    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    assert_eq!(e.dir.bind_count(), before, "no directory bind");
+    // The local account signs in as before, and is local.
+    let session = common::sign_in(&e.server, &local).await;
+    assert_eq!(session.source, AccountSource::Local);
+    let dana = user_named(&e.server, "dana").await.unwrap();
+    assert_eq!(dana.source, AccountSource::Local);
+}
+
+#[tokio::test]
+async fn a_directory_user_whose_name_is_taken_is_refused() {
+    // The directory renames dana and creates a different entry named dana
+    // (another id). Halo still has "dana" for the old entry until it is
+    // checked, so the new entry can't take the name.
+    let e = env(|_, _| {}).await;
+    signed_in(&e.server, "dana", SEED_PASSWORD).await;
+    e.dir.rename("dana", "dana-old");
+    e.dir.add_user("dana", SEED_PASSWORD);
+    let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, "")).await;
+    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+}
+
+#[tokio::test]
+async fn a_rename_in_the_directory_is_followed() {
+    let e = env(|_, _| {}).await;
+    let first = signed_in(&e.server, "dana", SEED_PASSWORD).await;
+    e.dir.rename("dana", "dana2");
+    let second = signed_in(&e.server, "dana2", SEED_PASSWORD).await;
+    assert_eq!(second.user_id, first.user_id);
+    assert!(user_named(&e.server, "dana").await.is_none());
+    assert_eq!(
+        user_named(&e.server, "dana2").await.unwrap().id,
+        first.user_id
+    );
+}
+
+#[tokio::test]
+async fn an_empty_password_is_refused_without_a_bind() {
+    let e = env(|_, _| {}).await;
+    let before = e.dir.bind_count();
+    let resp = post_signin(&e.server, &request("dana", "", "")).await;
+    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    assert_eq!(e.dir.bind_count(), before);
+}
+
+#[tokio::test]
+async fn wrong_directory_passwords_back_off_like_local_ones() {
+    let e = env(|_, _| {}).await;
+    for _ in 0..4 {
+        let resp = post_signin(&e.server, &request("dana", "wrong-password", "")).await;
+        expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    }
+    let before = e.dir.bind_count();
+    let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, "")).await;
+    assert_eq!(resp.headers()["retry-after"], "2");
+    expect_error(resp, 429, ErrorCode::Throttled).await;
+    assert_eq!(e.dir.bind_count(), before, "throttled before any bind");
+    e.server.clock.advance(2);
+    signed_in(&e.server, "dana", SEED_PASSWORD).await;
+}
+
+#[tokio::test]
+async fn an_ad_disabled_user_is_refused_by_the_bind_itself() {
+    let e = env(|_, _| {}).await;
+    e.dir.set_disabled("dana", true);
+    let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, "")).await;
+    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+}
+
+#[tokio::test]
+async fn a_disabled_filter_that_does_not_block_binds_reports_user_disabled() {
+    // Generic profile: the "disabled" filter matches eli by an attribute that
+    // doesn't stop the bind, so the check itself finds the account disabled.
+    let e = env_with(Profile::Generic, |s, _| {
+        s.disabled_filter = "(uid=eli)".into()
+    })
+    .await;
+    let resp = post_signin(&e.server, &request("eli", SEED_PASSWORD, "")).await;
+    expect_error(resp, 403, ErrorCode::UserDisabled).await;
+    let eli = user_named(&e.server, "eli").await.unwrap();
+    assert!(eli.disabled);
+    assert_eq!(eli.disabled_by, Some(store::DisabledBy::Directory));
+    // Others are unaffected.
+    signed_in(&e.server, "dana", SEED_PASSWORD).await;
+}
+
+#[tokio::test]
+async fn totp_on_enrols_in_the_app_then_asks_for_codes() {
+    let e = env(|s, _| s.require_totp = true).await;
+    let (token, secret) = start_enrolment(&e.server, "dana").await;
+    let resp = enrol(&e.server, &token, &code(&e.server, &secret)).await;
+    assert_eq!(resp.status(), StatusCode::OK);
+    let session: SignInResponse = resp.json().await.unwrap();
+    assert_eq!(session.source, AccountSource::Ldap);
+    let dana = user_named(&e.server, "dana").await.unwrap();
+    assert!(dana.has_totp);
+
+    // The enrolment code is used up: a sign-in in the same step needs the next.
+    let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, "")).await;
+    let err: ApiError = {
+        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
+        resp.json().await.unwrap()
+    };
+    assert_eq!(err.code, ErrorCode::TotpRequired);
+    assert!(err.enrolment.is_none());
+    let resp = post_signin(
+        &e.server,
+        &request("dana", SEED_PASSWORD, &code(&e.server, &secret)),
+    )
+    .await;
+    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    e.server.clock.advance(30);
+    let good = code(&e.server, &secret);
+    let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, &wrong(&good))).await;
+    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    e.server.clock.advance(2);
+    let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, &good)).await;
+    assert_eq!(resp.status(), StatusCode::OK);
+}
+
+#[tokio::test]
+async fn an_empty_code_is_not_a_failure() {
+    let e = env(|s, _| s.require_totp = true).await;
+    let (token, secret) = start_enrolment(&e.server, "dana").await;
+    enrol(&e.server, &token, &code(&e.server, &secret)).await;
+    for _ in 0..8 {
+        let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, "")).await;
+        expect_error(resp, 401, ErrorCode::TotpRequired).await;
+    }
+    e.server.clock.advance(30);
+    let resp = post_signin(
+        &e.server,
+        &request("dana", SEED_PASSWORD, &code(&e.server, &secret)),
+    )
+    .await;
+    assert_eq!(resp.status(), StatusCode::OK, "never throttled or locked");
+}
+
+#[tokio::test]
+async fn local_users_get_totp_required_for_an_empty_code() {
+    let e = env(|_, _| {}).await;
+    let ada = e.server.add_user("ada", "password-1").await;
+    let resp = post_signin(&e.server, &request("ada", "password-1", "")).await;
+    expect_error(resp, 401, ErrorCode::TotpRequired).await;
+    let resp = post_signin(&e.server, &request("ada", "wrong-password", "")).await;
+    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    let session = common::sign_in(&e.server, &ada).await;
+    assert_eq!(session.source, AccountSource::Local);
+}
+
+#[tokio::test]
+async fn enrolment_tokens_are_single_use_and_expire() {
+    let e = env(|s, _| s.require_totp = true).await;
+    // Single use: a wrong code spends it.
+    let (token, secret) = start_enrolment(&e.server, "dana").await;
+    let resp = enrol(&e.server, &token, &wrong(&code(&e.server, &secret))).await;
+    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    let resp = enrol(&e.server, &token, &code(&e.server, &secret)).await;
+    expect_error(resp, 401, ErrorCode::EnrolmentExpired).await;
+    assert!(!user_named(&e.server, "dana").await.unwrap().has_totp);
+    // A used one can't be replayed after success either.
+    let (token, secret) = start_enrolment(&e.server, "dana").await;
+    let c = code(&e.server, &secret);
+    assert_eq!(enrol(&e.server, &token, &c).await.status(), StatusCode::OK);
+    let resp = enrol(&e.server, &token, &c).await;
+    expect_error(resp, 401, ErrorCode::EnrolmentExpired).await;
+    // Expiry after 10 minutes.
+    let (token, secret) = start_enrolment(&e.server, "eli").await;
+    e.server.clock.advance(601);
+    let resp = enrol(&e.server, &token, &code(&e.server, &secret)).await;
+    expect_error(resp, 401, ErrorCode::EnrolmentExpired).await;
+    let resp = enrol(&e.server, "not-a-token", "123456").await;
+    expect_error(resp, 401, ErrorCode::EnrolmentExpired).await;
+}
+
+#[tokio::test]
+async fn enrolment_never_overwrites_a_secret_set_meanwhile() {
+    let e = env(|s, _| s.require_totp = true).await;
+    let (token, secret) = start_enrolment(&e.server, "dana").await;
+    let id = user_named(&e.server, "dana").await.unwrap().id;
+    e.server
+        .state
+        .db()
+        .run(move |conn| store::set_totp_secret(conn, id, &[9; 20], None))
+        .await
+        .unwrap();
+    let resp = enrol(&e.server, &token, &code(&e.server, &secret)).await;
+    expect_error(resp, 401, ErrorCode::EnrolmentExpired).await;
+    let stored = e
+        .server
+        .state
+        .db()
+        .run(move |conn| store::user_secrets(conn, id))
+        .await
+        .unwrap()
+        .unwrap();
+    assert_eq!(stored.totp_secret, Some(vec![9; 20]));
+}
+
+#[tokio::test]
+async fn enrolment_needs_the_directory_to_be_on() {
+    let e = env(|s, _| s.require_totp = true).await;
+    let (token, secret) = start_enrolment(&e.server, "dana").await;
+    let mut off = settings(Profile::ActiveDirectory, &e.dir, &e.ldap.url());
+    off.enabled = false;
+    save(&e.server, &off).await;
+    let resp = enrol(&e.server, &token, &code(&e.server, &secret)).await;
+    expect_error(resp, 401, ErrorCode::EnrolmentExpired).await;
+    assert!(!user_named(&e.server, "dana").await.unwrap().has_totp);
+}
+
+#[tokio::test]
+async fn enrolment_attempts_are_throttled_by_address() {
+    let e = env(|s, _| s.require_totp = true).await;
+    for _ in 0..4 {
+        let resp = enrol(&e.server, "bad-token", "000000").await;
+        expect_error(resp, 401, ErrorCode::EnrolmentExpired).await;
+    }
+    // Unknown tokens aren't counted, but wrong codes are: spend four.
+    for _ in 0..4 {
+        let (token, _) = start_enrolment(&e.server, "dana").await;
+        let resp = enrol(&e.server, &token, "000000").await;
+        expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+    }
+    let resp = client()
+        .post(e.server.api("/auth/signin/enrol"))
+        .json(&serde_json::json!({
+            "enrolment_token": "x", "totp": "000000",
+            "device": {"name": "n", "platform": "p"}
+        }))
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
+}
+
+#[tokio::test]
+async fn an_unreachable_directory_is_503_and_no_failure() {
+    let e = env(|_, _| {}).await;
+    e.ldap.set_unreachable(true);
+    for _ in 0..6 {
+        let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, "")).await;
+        let retry = resp.headers()["retry-after"].to_str().unwrap().to_string();
+        let err = expect_error(resp, 503, ErrorCode::DirectoryUnavailable).await;
+        assert_eq!(err.retry_after, Some(60));
+        assert_eq!(retry, "60");
+    }
+    e.ldap.set_unreachable(false);
+    signed_in(&e.server, "dana", SEED_PASSWORD).await;
+}
+
+#[tokio::test]
+async fn directory_users_cannot_change_their_password() {
+    let e = env(|_, _| {}).await;
+    let session = signed_in(&e.server, "dana", SEED_PASSWORD).await;
+    let resp = client()
+        .post(e.server.api("/me/password"))
+        .bearer_auth(&session.access)
+        .json(&serde_json::json!({
+            "current": SEED_PASSWORD, "new": "a-new-password-1", "totp": ""
+        }))
+        .send()
+        .await
+        .unwrap();
+    expect_error(resp, 409, ErrorCode::PasswordManagedByDirectory).await;
+}
+
+#[tokio::test]
+async fn refresh_responses_carry_the_source() {
+    let e = env(|_, _| {}).await;
+    let session = signed_in(&e.server, "dana", SEED_PASSWORD).await;
+    let resp = client()
+        .post(e.server.api("/auth/refresh"))
+        .json(&RefreshRequest {
+            refresh: session.refresh,
+        })
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), StatusCode::OK);
+    let refreshed: RefreshResponse = resp.json().await.unwrap();
+    assert_eq!(refreshed.source, AccountSource::Ldap);
+    let ada = e.server.add_user("ada", "password-1").await;
+    let local = common::sign_in(&e.server, &ada).await;
+    let resp = client()
+        .post(e.server.api("/auth/refresh"))
+        .json(&RefreshRequest {
+            refresh: local.refresh,
+        })
+        .send()
+        .await
+        .unwrap();
+    let refreshed: RefreshResponse = resp.json().await.unwrap();
+    assert_eq!(refreshed.source, AccountSource::Local);
+}
+
+#[tokio::test]
+async fn an_ldap_user_cannot_sign_in_while_the_source_is_off() {
+    let e = env(|_, _| {}).await;
+    signed_in(&e.server, "dana", SEED_PASSWORD).await;
+    let mut off = settings(Profile::ActiveDirectory, &e.dir, &e.ldap.url());
+    off.enabled = false;
+    save(&e.server, &off).await;
+    let resp = post_signin(&e.server, &request("dana", SEED_PASSWORD, "")).await;
+    expect_error(resp, 401, ErrorCode::InvalidCredentials).await;
+}
+
+#[tokio::test]
+async fn directory_sign_in_works_over_starttls() {
+    let server = TestServer::start().await;
+    let dir = TestDir::seeded(Profile::ActiveDirectory);
+    let ca = TestCa::new();
+    let ldap = LdapTestServer::start_with_starttls(dir.clone(), ca.server_config("localhost"))
+        .await
+        .unwrap();
+    let mut s = settings(Profile::ActiveDirectory, &dir, &ldap.url());
+    s.allow_unencrypted = false;
+    s.custom_ca_pem = Some(ca.cert_pem());
+    save(&server, &s).await;
+    let session = signed_in(&server, "dana", SEED_PASSWORD).await;
+    assert_eq!(session.source, AccountSource::Ldap);
+    assert!(ldap.starttls_used());
+}
+
+// ---- web admin ----
+
+fn key_from(page: &common::browser::Page) -> String {
+    let at = page.body.find("Key: <code>").expect("key on the page") + "Key: <code>".len();
+    let end = at + page.body[at..].find("</code>").unwrap();
+    page.body[at..end].replace(' ', "")
+}
+
+async fn web_signin_form(browser: &mut Browser) -> String {
+    browser.get("/admin/signin").await.field("csrf")
+}
+
+#[tokio::test]
+async fn a_directory_admin_enrols_on_the_web_page_and_signs_in() {
+    // Require TOTP is off for the app; the web admin needs a code anyway.
+    let e = env(|s, d| s.admin_group = Some(group_dn(d, "halo-admins"))).await;
+    let mut browser = Browser::new(&e.server);
+    let csrf = web_signin_form(&mut browser).await;
+    let page = browser
+        .post(
+            "/admin/signin",
+            &[
+                ("csrf", &csrf),
+                ("username", "fay"),
+                ("password", SEED_PASSWORD),
+                ("code", ""),
+            ],
+        )
+        .await;
+    page.assert_status(200)
+        .assert_contains("Set up your authenticator")
+        .assert_contains("action=\"/admin/signin/enrol\"")
+        .assert_contains("<svg");
+    let token = page.field("token");
+    let secret = key_from(&page);
+
+    // A wrong code spends the token and goes back to the sign-in page.
+    let bad = browser
+        .post(
+            "/admin/signin/enrol",
+            &[
+                ("csrf", &csrf),
+                ("token", &token),
+                ("code", &wrong(&code(&e.server, &secret))),
+            ],
+        )
+        .await;
+    bad.assert_status(401).assert_contains("Sign in again");
+
+    // Start over and finish.
+    let page = browser
+        .post(
+            "/admin/signin",
+            &[
+                ("csrf", &csrf),
+                ("username", "fay"),
+                ("password", SEED_PASSWORD),
+                ("code", ""),
+            ],
+        )
+        .await;
+    page.assert_status(200);
+    let (token, secret) = (page.field("token"), key_from(&page));
+    // The CSRF token is enforced.
+    let refused = browser
+        .post(
+            "/admin/signin/enrol",
+            &[
+                ("csrf", "nope"),
+                ("token", &token),
+                ("code", &code(&e.server, &secret)),
+            ],
+        )
+        .await;
+    refused.assert_status(403);
+    let done = browser
+        .post(
+            "/admin/signin/enrol",
+            &[
+                ("csrf", &csrf),
+                ("token", &token),
+                ("code", &code(&e.server, &secret)),
+            ],
+        )
+        .await;
+    done.assert_status(303);
+    assert_eq!(done.location(), "/admin");
+    assert!(browser.cookies.contains_key("halo_admin"));
+
+    // Next time: the password and the next code; an empty one is asked for.
+    let mut again = Browser::new(&e.server);
+    let csrf = web_signin_form(&mut again).await;
+    let page = again
+        .post(
+            "/admin/signin",
+            &[
+                ("csrf", &csrf),
+                ("username", "fay"),
+                ("password", SEED_PASSWORD),
+                ("code", ""),
+            ],
+        )
+        .await;
+    page.assert_status(401)
+        .assert_contains("Enter the code from your authenticator");
+    e.server.clock.advance(30);
+    let page = again
+        .post(
+            "/admin/signin",
+            &[
+                ("csrf", &csrf),
+                ("username", "fay"),
+                ("password", SEED_PASSWORD),
+                ("code", &code(&e.server, &secret)),
+            ],
+        )
+        .await;
+    page.assert_status(303);
+}
+
+#[tokio::test]
+async fn a_directory_user_who_is_not_an_admin_cannot_use_the_web_admin() {
+    let e = env(|s, d| s.admin_group = Some(group_dn(d, "halo-admins"))).await;
+    let mut browser = Browser::new(&e.server);
+    let csrf = web_signin_form(&mut browser).await;
+    let page = browser
+        .post(
+            "/admin/signin",
+            &[
+                ("csrf", &csrf),
+                ("username", "dana"),
+                ("password", SEED_PASSWORD),
+                ("code", ""),
+            ],
+        )
+        .await;
+    page.assert_status(200);
+    let (token, secret) = (page.field("token"), key_from(&page));
+    let done = browser
+        .post(
+            "/admin/signin/enrol",
+            &[
+                ("csrf", &csrf),
+                ("token", &token),
+                ("code", &code(&e.server, &secret)),
+            ],
+        )
+        .await;
+    done.assert_status(403).assert_contains("not an admin");
+    assert!(!browser.cookies.contains_key("halo_admin"));
+    assert!(!user_named(&e.server, "dana").await.unwrap().has_totp);
+}
+
+#[tokio::test]
+async fn the_web_admin_reports_an_unreachable_directory() {
+    let e = env(|_, _| {}).await;
+    e.ldap.set_unreachable(true);
+    let mut browser = Browser::new(&e.server);
+    let csrf = web_signin_form(&mut browser).await;
+    let page = browser
+        .post(
+            "/admin/signin",
+            &[
+                ("csrf", &csrf),
+                ("username", "fay"),
+                ("password", SEED_PASSWORD),
+                ("code", "123456"),
+            ],
+        )
+        .await;
+    page.assert_status(503)
+        .assert_contains("reach the directory");
+}
diff --git a/crates/server/tests/snapshots/signin_enrol.html b/crates/server/tests/snapshots/signin_enrol.html
new file mode 100644
index 0000000000000000000000000000000000000000..eb73d5e60002888ee1fac015fe9e693cbd8ac316
--- /dev/null
+++ b/crates/server/tests/snapshots/signin_enrol.html
@@ -0,0 +1,31 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Set up your authenticator · Halo</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+</head>
+<body>
+<main class="narrow">
+<p class="brand"><strong>Halo</strong></p>
+
+<h1>Set up your authenticator</h1>
+<p>dana, your password was right. Halo also needs a code from an authenticator app. Add this key to one, then enter the code it shows.</p>
+
+<form method="post" action="/admin/signin/enrol" class="card">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<input type="hidden" name="token" value="enrol-token">
+<h2>Authenticator</h2>
+<p>Scan this code with your authenticator app, or enter the key by hand.</p>
+<div class="qr"><svg xmlns="http://www.w3.org/2000/svg" version="1.1" width="245" height="245" viewBox="0 0 245 245" shape-rendering="crispEdges"><rect x="0" y="0" width="245" height="245" fill="#fff"/><path fill="#000" d="M20 20h5v5H20V20M25 20h5v5H25V20M30 20h5v5H30V20M35 20h5v5H35V20M40 20h5v5H40V20M45 20h5v5H45V20M50 20h5v5H50V20M60 20h5v5H60V20M70 20h5v5H70V20M80 20h5v5H80V20M85 20h5v5H85V20M90 20h5v5H90V20M95 20h5v5H95V20M105 20h5v5H105V20M120 20h5v5H120V20M125 20h5v5H125V20M140 20h5v5H140V20M145 20h5v5H145V20M160 20h5v5H160V20M165 20h5v5H165V20M180 20h5v5H180V20M190 20h5v5H190V20M195 20h5v5H195V20M200 20h5v5H200V20M205 20h5v5H205V20M210 20h5v5H210V20M215 20h5v5H215V20M220 20h5v5H220V20M20 25h5v5H20V25M50 25h5v5H50V25M60 25h5v5H60V25M90 25h5v5H90V25M95 25h5v5H95V25M110 25h5v5H110V25M115 25h5v5H115V25M120 25h5v5H120V25M125 25h5v5H125V25M130 25h5v5H130V25M140 25h5v5H140V25M150 25h5v5H150V25M155 25h5v5H155V25M180 25h5v5H180V25M190 25h5v5H190V25M220 25h5v5H220V25M20 30h5v5H20V30M30 30h5v5H30V30M35 30h5v5H35V30M40 30h5v5H40V30M50 30h5v5H50V30M60 30h5v5H60V30M70 30h5v5H70V30M80 30h5v5H80V30M85 30h5v5H85V30M110 30h5v5H110V30M135 30h5v5H135V30M145 30h5v5H145V30M150 30h5v5H150V30M155 30h5v5H155V30M160 30h5v5H160V30M165 30h5v5H165V30M170 30h5v5H170V30M190 30h5v5H190V30M200 30h5v5H200V30M205 30h5v5H205V30M210 30h5v5H210V30M220 30h5v5H220V30M20 35h5v5H20V35M30 35h5v5H30V35M35 35h5v5H35V35M40 35h5v5H40V35M50 35h5v5H50V35M65 35h5v5H65V35M75 35h5v5H75V35M95 35h5v5H95V35M100 35h5v5H100V35M110 35h5v5H110V35M115 35h5v5H115V35M120 35h5v5H120V35M125 35h5v5H125V35M130 35h5v5H130V35M140 35h5v5H140V35M145 35h5v5H145V35M150 35h5v5H150V35M160 35h5v5H160V35M165 35h5v5H165V35M170 35h5v5H170V35M175 35h5v5H175V35M190 35h5v5H190V35M200 35h5v5H200V35M205 35h5v5H205V35M210 35h5v5H210V35M220 35h5v5H220V35M20 40h5v5H20V40M30 40h5v5H30V40M35 40h5v5H35V40M40 40h5v5H40V40M50 40h5v5H50V40M60 40h5v5H60V40M65 40h5v5H65V40M75 40h5v5H75V40M85 40h5v5H85V40M90 40h5v5H90V40M100 40h5v5H100V40M105 40h5v5H105V40M110 40h5v5H110V40M115 40h5v5H115V40M120 40h5v5H120V40M130 40h5v5H130V40M135 40h5v5H135V40M140 40h5v5H140V40M155 40h5v5H155V40M160 40h5v5H160V40M175 40h5v5H175V40M180 40h5v5H180V40M190 40h5v5H190V40M200 40h5v5H200V40M205 40h5v5H205V40M210 40h5v5H210V40M220 40h5v5H220V40M20 45h5v5H20V45M50 45h5v5H50V45M70 45h5v5H70V45M90 45h5v5H90V45M105 45h5v5H105V45M110 45h5v5H110V45M115 45h5v5H115V45M120 45h5v5H120V45M125 45h5v5H125V45M135 45h5v5H135V45M140 45h5v5H140V45M160 45h5v5H160V45M190 45h5v5H190V45M220 45h5v5H220V45M20 50h5v5H20V50M25 50h5v5H25V50M30 50h5v5H30V50M35 50h5v5H35V50M40 50h5v5H40V50M45 50h5v5H45V50M50 50h5v5H50V50M60 50h5v5H60V50M70 50h5v5H70V50M80 50h5v5H80V50M90 50h5v5H90V50M100 50h5v5H100V50M110 50h5v5H110V50M120 50h5v5H120V50M130 50h5v5H130V50M140 50h5v5H140V50M150 50h5v5H150V50M160 50h5v5H160V50M170 50h5v5H170V50M180 50h5v5H180V50M190 50h5v5H190V50M195 50h5v5H195V50M200 50h5v5H200V50M205 50h5v5H205V50M210 50h5v5H210V50M215 50h5v5H215V50M220 50h5v5H220V50M70 55h5v5H70V55M75 55h5v5H75V55M85 55h5v5H85V55M115 55h5v5H115V55M130 55h5v5H130V55M135 55h5v5H135V55M140 55h5v5H140V55M145 55h5v5H145V55M150 55h5v5H150V55M155 55h5v5H155V55M160 55h5v5H160V55M175 55h5v5H175V55M180 55h5v5H180V55M20 60h5v5H20V60M35 60h5v5H35V60M40 60h5v5H40V60M45 60h5v5H45V60M50 60h5v5H50V60M55 60h5v5H55V60M60 60h5v5H60V60M70 60h5v5H70V60M75 60h5v5H75V60M100 60h5v5H100V60M105 60h5v5H105V60M110 60h5v5H110V60M115 60h5v5H115V60M130 60h5v5H130V60M140 60h5v5H140V60M165 60h5v5H165V60M170 60h5v5H170V60M175 60h5v5H175V60M185 60h5v5H185V60M200 60h5v5H200V60M210 60h5v5H210V60M215 60h5v5H215V60M220 60h5v5H220V60M20 65h5v5H20V65M25 65h5v5H25V65M55 65h5v5H55V65M75 65h5v5H75V65M100 65h5v5H100V65M115 65h5v5H115V65M135 65h5v5H135V65M150 65h5v5H150V65M155 65h5v5H155V65M165 65h5v5H165V65M170 65h5v5H170V65M175 65h5v5H175V65M180 65h5v5H180V65M185 65h5v5H185V65M200 65h5v5H200V65M205 65h5v5H205V65M25 70h5v5H25V70M35 70h5v5H35V70M45 70h5v5H45V70M50 70h5v5H50V70M60 70h5v5H60V70M70 70h5v5H70V70M75 70h5v5H75V70M85 70h5v5H85V70M90 70h5v5H90V70M110 70h5v5H110V70M120 70h5v5H120V70M125 70h5v5H125V70M130 70h5v5H130V70M135 70h5v5H135V70M140 70h5v5H140V70M155 70h5v5H155V70M180 70h5v5H180V70M185 70h5v5H185V70M205 70h5v5H205V70M215 70h5v5H215V70M220 70h5v5H220V70M30 75h5v5H30V75M45 75h5v5H45V75M55 75h5v5H55V75M75 75h5v5H75V75M85 75h5v5H85V75M105 75h5v5H105V75M110 75h5v5H110V75M115 75h5v5H115V75M120 75h5v5H120V75M135 75h5v5H135V75M145 75h5v5H145V75M165 75h5v5H165V75M175 75h5v5H175V75M185 75h5v5H185V75M195 75h5v5H195V75M200 75h5v5H200V75M205 75h5v5H205V75M215 75h5v5H215V75M220 75h5v5H220V75M20 80h5v5H20V80M30 80h5v5H30V80M35 80h5v5H35V80M40 80h5v5H40V80M45 80h5v5H45V80M50 80h5v5H50V80M55 80h5v5H55V80M60 80h5v5H60V80M65 80h5v5H65V80M75 80h5v5H75V80M80 80h5v5H80V80M90 80h5v5H90V80M95 80h5v5H95V80M100 80h5v5H100V80M120 80h5v5H120V80M125 80h5v5H125V80M145 80h5v5H145V80M155 80h5v5H155V80M170 80h5v5H170V80M185 80h5v5H185V80M190 80h5v5H190V80M215 80h5v5H215V80M40 85h5v5H40V85M45 85h5v5H45V85M55 85h5v5H55V85M60 85h5v5H60V85M80 85h5v5H80V85M85 85h5v5H85V85M90 85h5v5H90V85M95 85h5v5H95V85M100 85h5v5H100V85M110 85h5v5H110V85M115 85h5v5H115V85M120 85h5v5H120V85M130 85h5v5H130V85M135 85h5v5H135V85M140 85h5v5H140V85M145 85h5v5H145V85M150 85h5v5H150V85M170 85h5v5H170V85M180 85h5v5H180V85M185 85h5v5H185V85M190 85h5v5H190V85M200 85h5v5H200V85M205 85h5v5H205V85M210 85h5v5H210V85M215 85h5v5H215V85M220 85h5v5H220V85M20 90h5v5H20V90M25 90h5v5H25V90M40 90h5v5H40V90M45 90h5v5H45V90M50 90h5v5H50V90M75 90h5v5H75V90M85 90h5v5H85V90M115 90h5v5H115V90M130 90h5v5H130V90M135 90h5v5H135V90M140 90h5v5H140V90M150 90h5v5H150V90M155 90h5v5H155V90M165 90h5v5H165V90M170 90h5v5H170V90M180 90h5v5H180V90M190 90h5v5H190V90M200 90h5v5H200V90M210 90h5v5H210V90M215 90h5v5H215V90M220 90h5v5H220V90M20 95h5v5H20V95M25 95h5v5H25V95M40 95h5v5H40V95M60 95h5v5H60V95M65 95h5v5H65V95M90 95h5v5H90V95M95 95h5v5H95V95M100 95h5v5H100V95M110 95h5v5H110V95M120 95h5v5H120V95M125 95h5v5H125V95M150 95h5v5H150V95M155 95h5v5H155V95M160 95h5v5H160V95M165 95h5v5H165V95M170 95h5v5H170V95M175 95h5v5H175V95M180 95h5v5H180V95M185 95h5v5H185V95M190 95h5v5H190V95M195 95h5v5H195V95M200 95h5v5H200V95M205 95h5v5H205V95M210 95h5v5H210V95M215 95h5v5H215V95M220 95h5v5H220V95M20 100h5v5H20V100M30 100h5v5H30V100M35 100h5v5H35V100M40 100h5v5H40V100M45 100h5v5H45V100M50 100h5v5H50V100M60 100h5v5H60V100M65 100h5v5H65V100M75 100h5v5H75V100M85 100h5v5H85V100M90 100h5v5H90V100M95 100h5v5H95V100M100 100h5v5H100V100M110 100h5v5H110V100M115 100h5v5H115V100M135 100h5v5H135V100M145 100h5v5H145V100M150 100h5v5H150V100M160 100h5v5H160V100M170 100h5v5H170V100M205 100h5v5H205V100M215 100h5v5H215V100M35 105h5v5H35V105M40 105h5v5H40V105M45 105h5v5H45V105M55 105h5v5H55V105M65 105h5v5H65V105M80 105h5v5H80V105M90 105h5v5H90V105M100 105h5v5H100V105M115 105h5v5H115V105M140 105h5v5H140V105M145 105h5v5H145V105M150 105h5v5H150V105M155 105h5v5H155V105M160 105h5v5H160V105M175 105h5v5H175V105M185 105h5v5H185V105M200 105h5v5H200V105M25 110h5v5H25V110M35 110h5v5H35V110M40 110h5v5H40V110M50 110h5v5H50V110M65 110h5v5H65V110M70 110h5v5H70V110M80 110h5v5H80V110M90 110h5v5H90V110M95 110h5v5H95V110M120 110h5v5H120V110M130 110h5v5H130V110M140 110h5v5H140V110M145 110h5v5H145V110M150 110h5v5H150V110M155 110h5v5H155V110M160 110h5v5H160V110M170 110h5v5H170V110M200 110h5v5H200V110M205 110h5v5H205V110M210 110h5v5H210V110M220 110h5v5H220V110M40 115h5v5H40V115M45 115h5v5H45V115M55 115h5v5H55V115M70 115h5v5H70V115M75 115h5v5H75V115M90 115h5v5H90V115M105 115h5v5H105V115M110 115h5v5H110V115M115 115h5v5H115V115M140 115h5v5H140V115M145 115h5v5H145V115M150 115h5v5H150V115M160 115h5v5H160V115M170 115h5v5H170V115M175 115h5v5H175V115M180 115h5v5H180V115M185 115h5v5H185V115M200 115h5v5H200V115M215 115h5v5H215V115M25 120h5v5H25V120M30 120h5v5H30V120M35 120h5v5H35V120M40 120h5v5H40V120M45 120h5v5H45V120M50 120h5v5H50V120M60 120h5v5H60V120M65 120h5v5H65V120M70 120h5v5H70V120M80 120h5v5H80V120M85 120h5v5H85V120M115 120h5v5H115V120M120 120h5v5H120V120M125 120h5v5H125V120M130 120h5v5H130V120M155 120h5v5H155V120M165 120h5v5H165V120M170 120h5v5H170V120M180 120h5v5H180V120M185 120h5v5H185V120M190 120h5v5H190V120M195 120h5v5H195V120M200 120h5v5H200V120M205 120h5v5H205V120M220 120h5v5H220V120M25 125h5v5H25V125M30 125h5v5H30V125M35 125h5v5H35V125M45 125h5v5H45V125M65 125h5v5H65V125M70 125h5v5H70V125M75 125h5v5H75V125M80 125h5v5H80V125M90 125h5v5H90V125M95 125h5v5H95V125M105 125h5v5H105V125M110 125h5v5H110V125M125 125h5v5H125V125M135 125h5v5H135V125M145 125h5v5H145V125M160 125h5v5H160V125M165 125h5v5H165V125M205 125h5v5H205V125M210 125h5v5H210V125M25 130h5v5H25V130M30 130h5v5H30V130M40 130h5v5H40V130M45 130h5v5H45V130M50 130h5v5H50V130M65 130h5v5H65V130M70 130h5v5H70V130M75 130h5v5H75V130M90 130h5v5H90V130M95 130h5v5H95V130M100 130h5v5H100V130M120 130h5v5H120V130M145 130h5v5H145V130M175 130h5v5H175V130M195 130h5v5H195V130M200 130h5v5H200V130M210 130h5v5H210V130M20 135h5v5H20V135M30 135h5v5H30V135M40 135h5v5H40V135M45 135h5v5H45V135M60 135h5v5H60V135M70 135h5v5H70V135M90 135h5v5H90V135M105 135h5v5H105V135M115 135h5v5H115V135M120 135h5v5H120V135M130 135h5v5H130V135M135 135h5v5H135V135M140 135h5v5H140V135M150 135h5v5H150V135M160 135h5v5H160V135M165 135h5v5H165V135M190 135h5v5H190V135M195 135h5v5H195V135M220 135h5v5H220V135M20 140h5v5H20V140M25 140h5v5H25V140M35 140h5v5H35V140M45 140h5v5H45V140M50 140h5v5H50V140M55 140h5v5H55V140M90 140h5v5H90V140M95 140h5v5H95V140M120 140h5v5H120V140M140 140h5v5H140V140M145 140h5v5H145V140M175 140h5v5H175V140M185 140h5v5H185V140M200 140h5v5H200V140M205 140h5v5H205V140M215 140h5v5H215V140M220 140h5v5H220V140M20 145h5v5H20V145M35 145h5v5H35V145M40 145h5v5H40V145M45 145h5v5H45V145M60 145h5v5H60V145M70 145h5v5H70V145M75 145h5v5H75V145M85 145h5v5H85V145M90 145h5v5H90V145M125 145h5v5H125V145M135 145h5v5H135V145M145 145h5v5H145V145M150 145h5v5H150V145M155 145h5v5H155V145M160 145h5v5H160V145M165 145h5v5H165V145M180 145h5v5H180V145M185 145h5v5H185V145M190 145h5v5H190V145M200 145h5v5H200V145M210 145h5v5H210V145M220 145h5v5H220V145M30 150h5v5H30V150M35 150h5v5H35V150M40 150h5v5H40V150M45 150h5v5H45V150M50 150h5v5H50V150M55 150h5v5H55V150M60 150h5v5H60V150M65 150h5v5H65V150M70 150h5v5H70V150M80 150h5v5H80V150M90 150h5v5H90V150M95 150h5v5H95V150M105 150h5v5H105V150M115 150h5v5H115V150M120 150h5v5H120V150M130 150h5v5H130V150M150 150h5v5H150V150M155 150h5v5H155V150M165 150h5v5H165V150M170 150h5v5H170V150M175 150h5v5H175V150M185 150h5v5H185V150M190 150h5v5H190V150M195 150h5v5H195V150M205 150h5v5H205V150M215 150h5v5H215V150M20 155h5v5H20V155M25 155h5v5H25V155M30 155h5v5H30V155M40 155h5v5H40V155M60 155h5v5H60V155M80 155h5v5H80V155M85 155h5v5H85V155M90 155h5v5H90V155M100 155h5v5H100V155M105 155h5v5H105V155M110 155h5v5H110V155M120 155h5v5H120V155M140 155h5v5H140V155M155 155h5v5H155V155M180 155h5v5H180V155M195 155h5v5H195V155M200 155h5v5H200V155M205 155h5v5H205V155M210 155h5v5H210V155M20 160h5v5H20V160M25 160h5v5H25V160M30 160h5v5H30V160M35 160h5v5H35V160M50 160h5v5H50V160M70 160h5v5H70V160M85 160h5v5H85V160M100 160h5v5H100V160M105 160h5v5H105V160M110 160h5v5H110V160M125 160h5v5H125V160M130 160h5v5H130V160M135 160h5v5H135V160M145 160h5v5H145V160M150 160h5v5H150V160M160 160h5v5H160V160M175 160h5v5H175V160M185 160h5v5H185V160M205 160h5v5H205V160M220 160h5v5H220V160M20 165h5v5H20V165M25 165h5v5H25V165M40 165h5v5H40V165M45 165h5v5H45V165M55 165h5v5H55V165M60 165h5v5H60V165M70 165h5v5H70V165M75 165h5v5H75V165M80 165h5v5H80V165M95 165h5v5H95V165M100 165h5v5H100V165M105 165h5v5H105V165M110 165h5v5H110V165M130 165h5v5H130V165M140 165h5v5H140V165M160 165h5v5H160V165M170 165h5v5H170V165M175 165h5v5H175V165M185 165h5v5H185V165M200 165h5v5H200V165M20 170h5v5H20V170M25 170h5v5H25V170M35 170h5v5H35V170M40 170h5v5H40V170M45 170h5v5H45V170M50 170h5v5H50V170M65 170h5v5H65V170M80 170h5v5H80V170M90 170h5v5H90V170M95 170h5v5H95V170M135 170h5v5H135V170M160 170h5v5H160V170M165 170h5v5H165V170M170 170h5v5H170V170M180 170h5v5H180V170M190 170h5v5H190V170M200 170h5v5H200V170M205 170h5v5H205V170M215 170h5v5H215V170M20 175h5v5H20V175M25 175h5v5H25V175M35 175h5v5H35V175M40 175h5v5H40V175M45 175h5v5H45V175M55 175h5v5H55V175M60 175h5v5H60V175M70 175h5v5H70V175M75 175h5v5H75V175M80 175h5v5H80V175M85 175h5v5H85V175M90 175h5v5H90V175M105 175h5v5H105V175M110 175h5v5H110V175M115 175h5v5H115V175M120 175h5v5H120V175M125 175h5v5H125V175M130 175h5v5H130V175M140 175h5v5H140V175M155 175h5v5H155V175M160 175h5v5H160V175M175 175h5v5H175V175M195 175h5v5H195V175M200 175h5v5H200V175M210 175h5v5H210V175M220 175h5v5H220V175M20 180h5v5H20V180M25 180h5v5H25V180M30 180h5v5H30V180M40 180h5v5H40V180M45 180h5v5H45V180M50 180h5v5H50V180M65 180h5v5H65V180M70 180h5v5H70V180M85 180h5v5H85V180M90 180h5v5H90V180M100 180h5v5H100V180M110 180h5v5H110V180M120 180h5v5H120V180M130 180h5v5H130V180M135 180h5v5H135V180M145 180h5v5H145V180M160 180h5v5H160V180M170 180h5v5H170V180M175 180h5v5H175V180M180 180h5v5H180V180M185 180h5v5H185V180M190 180h5v5H190V180M195 180h5v5H195V180M200 180h5v5H200V180M205 180h5v5H205V180M210 180h5v5H210V180M215 180h5v5H215V180M60 185h5v5H60V185M80 185h5v5H80V185M85 185h5v5H85V185M90 185h5v5H90V185M95 185h5v5H95V185M115 185h5v5H115V185M120 185h5v5H120V185M125 185h5v5H125V185M135 185h5v5H135V185M140 185h5v5H140V185M155 185h5v5H155V185M160 185h5v5H160V185M165 185h5v5H165V185M175 185h5v5H175V185M180 185h5v5H180V185M200 185h5v5H200V185M210 185h5v5H210V185M20 190h5v5H20V190M25 190h5v5H25V190M30 190h5v5H30V190M35 190h5v5H35V190M40 190h5v5H40V190M45 190h5v5H45V190M50 190h5v5H50V190M60 190h5v5H60V190M75 190h5v5H75V190M85 190h5v5H85V190M90 190h5v5H90V190M95 190h5v5H95V190M100 190h5v5H100V190M105 190h5v5H105V190M110 190h5v5H110V190M130 190h5v5H130V190M135 190h5v5H135V190M145 190h5v5H145V190M150 190h5v5H150V190M165 190h5v5H165V190M170 190h5v5H170V190M175 190h5v5H175V190M180 190h5v5H180V190M190 190h5v5H190V190M200 190h5v5H200V190M20 195h5v5H20V195M50 195h5v5H50V195M60 195h5v5H60V195M65 195h5v5H65V195M70 195h5v5H70V195M85 195h5v5H85V195M90 195h5v5H90V195M105 195h5v5H105V195M125 195h5v5H125V195M130 195h5v5H130V195M140 195h5v5H140V195M145 195h5v5H145V195M155 195h5v5H155V195M180 195h5v5H180V195M200 195h5v5H200V195M215 195h5v5H215V195M20 200h5v5H20V200M30 200h5v5H30V200M35 200h5v5H35V200M40 200h5v5H40V200M50 200h5v5H50V200M60 200h5v5H60V200M70 200h5v5H70V200M80 200h5v5H80V200M95 200h5v5H95V200M100 200h5v5H100V200M105 200h5v5H105V200M110 200h5v5H110V200M125 200h5v5H125V200M130 200h5v5H130V200M135 200h5v5H135V200M150 200h5v5H150V200M160 200h5v5H160V200M165 200h5v5H165V200M170 200h5v5H170V200M180 200h5v5H180V200M185 200h5v5H185V200M190 200h5v5H190V200M195 200h5v5H195V200M200 200h5v5H200V200M210 200h5v5H210V200M215 200h5v5H215V200M220 200h5v5H220V200M20 205h5v5H20V205M30 205h5v5H30V205M35 205h5v5H35V205M40 205h5v5H40V205M50 205h5v5H50V205M60 205h5v5H60V205M75 205h5v5H75V205M95 205h5v5H95V205M115 205h5v5H115V205M120 205h5v5H120V205M130 205h5v5H130V205M140 205h5v5H140V205M155 205h5v5H155V205M160 205h5v5H160V205M180 205h5v5H180V205M185 205h5v5H185V205M205 205h5v5H205V205M210 205h5v5H210V205M220 205h5v5H220V205M20 210h5v5H20V210M30 210h5v5H30V210M35 210h5v5H35V210M40 210h5v5H40V210M50 210h5v5H50V210M75 210h5v5H75V210M80 210h5v5H80V210M85 210h5v5H85V210M90 210h5v5H90V210M95 210h5v5H95V210M100 210h5v5H100V210M110 210h5v5H110V210M120 210h5v5H120V210M125 210h5v5H125V210M135 210h5v5H135V210M145 210h5v5H145V210M160 210h5v5H160V210M175 210h5v5H175V210M180 210h5v5H180V210M185 210h5v5H185V210M195 210h5v5H195V210M200 210h5v5H200V210M205 210h5v5H205V210M215 210h5v5H215V210M220 210h5v5H220V210M20 215h5v5H20V215M50 215h5v5H50V215M65 215h5v5H65V215M70 215h5v5H70V215M75 215h5v5H75V215M85 215h5v5H85V215M90 215h5v5H90V215M100 215h5v5H100V215M110 215h5v5H110V215M120 215h5v5H120V215M130 215h5v5H130V215M135 215h5v5H135V215M150 215h5v5H150V215M170 215h5v5H170V215M180 215h5v5H180V215M190 215h5v5H190V215M200 215h5v5H200V215M220 215h5v5H220V215M20 220h5v5H20V220M25 220h5v5H25V220M30 220h5v5H30V220M35 220h5v5H35V220M40 220h5v5H40V220M45 220h5v5H45V220M50 220h5v5H50V220M60 220h5v5H60V220M70 220h5v5H70V220M80 220h5v5H80V220M85 220h5v5H85V220M95 220h5v5H95V220M105 220h5v5H105V220M120 220h5v5H120V220M130 220h5v5H130V220M135 220h5v5H135V220M140 220h5v5H140V220M145 220h5v5H145V220M180 220h5v5H180V220M195 220h5v5H195V220M200 220h5v5H200V220M205 220h5v5H205V220M210 220h5v5H210V220"/></svg></div>
+<p>Key: <code>AEBA GBAF AYDQ QCIK BMGA 2DQP CAIR EEYU</code></p>
+<label for="code">Code from the app</label>
+<input id="code" name="code" type="text" inputmode="numeric" pattern="[0-9 ]*" autocomplete="one-time-code" required autofocus>
+<button type="submit">Finish signing in</button>
+</form>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/signin_enrol_error.html b/crates/server/tests/snapshots/signin_enrol_error.html
new file mode 100644
index 0000000000000000000000000000000000000000..7aa7f59ca99d596e385d691bb47624d6cd3d2c9f
--- /dev/null
+++ b/crates/server/tests/snapshots/signin_enrol_error.html
@@ -0,0 +1,31 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Set up your authenticator · Halo</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+</head>
+<body>
+<main class="narrow">
+<p class="brand"><strong>Halo</strong></p>
+
+<h1>Set up your authenticator</h1>
+<p>dana, your password was right. Halo also needs a code from an authenticator app. Add this key to one, then enter the code it shows.</p>
+<div class="error" role="alert">That code is wrong; check the time on your phone.</div>
+<form method="post" action="/admin/signin/enrol" class="card">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<input type="hidden" name="token" value="enrol-token">
+<h2>Authenticator</h2>
+<p>Scan this code with your authenticator app, or enter the key by hand.</p>
+<div class="qr"><svg xmlns="http://www.w3.org/2000/svg" version="1.1" width="245" height="245" viewBox="0 0 245 245" shape-rendering="crispEdges"><rect x="0" y="0" width="245" height="245" fill="#fff"/><path fill="#000" d="M20 20h5v5H20V20M25 20h5v5H25V20M30 20h5v5H30V20M35 20h5v5H35V20M40 20h5v5H40V20M45 20h5v5H45V20M50 20h5v5H50V20M60 20h5v5H60V20M70 20h5v5H70V20M80 20h5v5H80V20M85 20h5v5H85V20M90 20h5v5H90V20M95 20h5v5H95V20M105 20h5v5H105V20M120 20h5v5H120V20M125 20h5v5H125V20M140 20h5v5H140V20M145 20h5v5H145V20M160 20h5v5H160V20M165 20h5v5H165V20M180 20h5v5H180V20M190 20h5v5H190V20M195 20h5v5H195V20M200 20h5v5H200V20M205 20h5v5H205V20M210 20h5v5H210V20M215 20h5v5H215V20M220 20h5v5H220V20M20 25h5v5H20V25M50 25h5v5H50V25M60 25h5v5H60V25M90 25h5v5H90V25M95 25h5v5H95V25M110 25h5v5H110V25M115 25h5v5H115V25M120 25h5v5H120V25M125 25h5v5H125V25M130 25h5v5H130V25M140 25h5v5H140V25M150 25h5v5H150V25M155 25h5v5H155V25M180 25h5v5H180V25M190 25h5v5H190V25M220 25h5v5H220V25M20 30h5v5H20V30M30 30h5v5H30V30M35 30h5v5H35V30M40 30h5v5H40V30M50 30h5v5H50V30M60 30h5v5H60V30M70 30h5v5H70V30M80 30h5v5H80V30M85 30h5v5H85V30M110 30h5v5H110V30M135 30h5v5H135V30M145 30h5v5H145V30M150 30h5v5H150V30M155 30h5v5H155V30M160 30h5v5H160V30M165 30h5v5H165V30M170 30h5v5H170V30M190 30h5v5H190V30M200 30h5v5H200V30M205 30h5v5H205V30M210 30h5v5H210V30M220 30h5v5H220V30M20 35h5v5H20V35M30 35h5v5H30V35M35 35h5v5H35V35M40 35h5v5H40V35M50 35h5v5H50V35M65 35h5v5H65V35M75 35h5v5H75V35M95 35h5v5H95V35M100 35h5v5H100V35M110 35h5v5H110V35M115 35h5v5H115V35M120 35h5v5H120V35M125 35h5v5H125V35M130 35h5v5H130V35M140 35h5v5H140V35M145 35h5v5H145V35M150 35h5v5H150V35M160 35h5v5H160V35M165 35h5v5H165V35M170 35h5v5H170V35M175 35h5v5H175V35M190 35h5v5H190V35M200 35h5v5H200V35M205 35h5v5H205V35M210 35h5v5H210V35M220 35h5v5H220V35M20 40h5v5H20V40M30 40h5v5H30V40M35 40h5v5H35V40M40 40h5v5H40V40M50 40h5v5H50V40M60 40h5v5H60V40M65 40h5v5H65V40M75 40h5v5H75V40M85 40h5v5H85V40M90 40h5v5H90V40M100 40h5v5H100V40M105 40h5v5H105V40M110 40h5v5H110V40M115 40h5v5H115V40M120 40h5v5H120V40M130 40h5v5H130V40M135 40h5v5H135V40M140 40h5v5H140V40M155 40h5v5H155V40M160 40h5v5H160V40M175 40h5v5H175V40M180 40h5v5H180V40M190 40h5v5H190V40M200 40h5v5H200V40M205 40h5v5H205V40M210 40h5v5H210V40M220 40h5v5H220V40M20 45h5v5H20V45M50 45h5v5H50V45M70 45h5v5H70V45M90 45h5v5H90V45M105 45h5v5H105V45M110 45h5v5H110V45M115 45h5v5H115V45M120 45h5v5H120V45M125 45h5v5H125V45M135 45h5v5H135V45M140 45h5v5H140V45M160 45h5v5H160V45M190 45h5v5H190V45M220 45h5v5H220V45M20 50h5v5H20V50M25 50h5v5H25V50M30 50h5v5H30V50M35 50h5v5H35V50M40 50h5v5H40V50M45 50h5v5H45V50M50 50h5v5H50V50M60 50h5v5H60V50M70 50h5v5H70V50M80 50h5v5H80V50M90 50h5v5H90V50M100 50h5v5H100V50M110 50h5v5H110V50M120 50h5v5H120V50M130 50h5v5H130V50M140 50h5v5H140V50M150 50h5v5H150V50M160 50h5v5H160V50M170 50h5v5H170V50M180 50h5v5H180V50M190 50h5v5H190V50M195 50h5v5H195V50M200 50h5v5H200V50M205 50h5v5H205V50M210 50h5v5H210V50M215 50h5v5H215V50M220 50h5v5H220V50M70 55h5v5H70V55M75 55h5v5H75V55M85 55h5v5H85V55M115 55h5v5H115V55M130 55h5v5H130V55M135 55h5v5H135V55M140 55h5v5H140V55M145 55h5v5H145V55M150 55h5v5H150V55M155 55h5v5H155V55M160 55h5v5H160V55M175 55h5v5H175V55M180 55h5v5H180V55M20 60h5v5H20V60M35 60h5v5H35V60M40 60h5v5H40V60M45 60h5v5H45V60M50 60h5v5H50V60M55 60h5v5H55V60M60 60h5v5H60V60M70 60h5v5H70V60M75 60h5v5H75V60M100 60h5v5H100V60M105 60h5v5H105V60M110 60h5v5H110V60M115 60h5v5H115V60M130 60h5v5H130V60M140 60h5v5H140V60M165 60h5v5H165V60M170 60h5v5H170V60M175 60h5v5H175V60M185 60h5v5H185V60M200 60h5v5H200V60M210 60h5v5H210V60M215 60h5v5H215V60M220 60h5v5H220V60M20 65h5v5H20V65M25 65h5v5H25V65M55 65h5v5H55V65M75 65h5v5H75V65M100 65h5v5H100V65M115 65h5v5H115V65M135 65h5v5H135V65M150 65h5v5H150V65M155 65h5v5H155V65M165 65h5v5H165V65M170 65h5v5H170V65M175 65h5v5H175V65M180 65h5v5H180V65M185 65h5v5H185V65M200 65h5v5H200V65M205 65h5v5H205V65M25 70h5v5H25V70M35 70h5v5H35V70M45 70h5v5H45V70M50 70h5v5H50V70M60 70h5v5H60V70M70 70h5v5H70V70M75 70h5v5H75V70M85 70h5v5H85V70M90 70h5v5H90V70M110 70h5v5H110V70M120 70h5v5H120V70M125 70h5v5H125V70M130 70h5v5H130V70M135 70h5v5H135V70M140 70h5v5H140V70M155 70h5v5H155V70M180 70h5v5H180V70M185 70h5v5H185V70M205 70h5v5H205V70M215 70h5v5H215V70M220 70h5v5H220V70M30 75h5v5H30V75M45 75h5v5H45V75M55 75h5v5H55V75M75 75h5v5H75V75M85 75h5v5H85V75M105 75h5v5H105V75M110 75h5v5H110V75M115 75h5v5H115V75M120 75h5v5H120V75M135 75h5v5H135V75M145 75h5v5H145V75M165 75h5v5H165V75M175 75h5v5H175V75M185 75h5v5H185V75M195 75h5v5H195V75M200 75h5v5H200V75M205 75h5v5H205V75M215 75h5v5H215V75M220 75h5v5H220V75M20 80h5v5H20V80M30 80h5v5H30V80M35 80h5v5H35V80M40 80h5v5H40V80M45 80h5v5H45V80M50 80h5v5H50V80M55 80h5v5H55V80M60 80h5v5H60V80M65 80h5v5H65V80M75 80h5v5H75V80M80 80h5v5H80V80M90 80h5v5H90V80M95 80h5v5H95V80M100 80h5v5H100V80M120 80h5v5H120V80M125 80h5v5H125V80M145 80h5v5H145V80M155 80h5v5H155V80M170 80h5v5H170V80M185 80h5v5H185V80M190 80h5v5H190V80M215 80h5v5H215V80M40 85h5v5H40V85M45 85h5v5H45V85M55 85h5v5H55V85M60 85h5v5H60V85M80 85h5v5H80V85M85 85h5v5H85V85M90 85h5v5H90V85M95 85h5v5H95V85M100 85h5v5H100V85M110 85h5v5H110V85M115 85h5v5H115V85M120 85h5v5H120V85M130 85h5v5H130V85M135 85h5v5H135V85M140 85h5v5H140V85M145 85h5v5H145V85M150 85h5v5H150V85M170 85h5v5H170V85M180 85h5v5H180V85M185 85h5v5H185V85M190 85h5v5H190V85M200 85h5v5H200V85M205 85h5v5H205V85M210 85h5v5H210V85M215 85h5v5H215V85M220 85h5v5H220V85M20 90h5v5H20V90M25 90h5v5H25V90M40 90h5v5H40V90M45 90h5v5H45V90M50 90h5v5H50V90M75 90h5v5H75V90M85 90h5v5H85V90M115 90h5v5H115V90M130 90h5v5H130V90M135 90h5v5H135V90M140 90h5v5H140V90M150 90h5v5H150V90M155 90h5v5H155V90M165 90h5v5H165V90M170 90h5v5H170V90M180 90h5v5H180V90M190 90h5v5H190V90M200 90h5v5H200V90M210 90h5v5H210V90M215 90h5v5H215V90M220 90h5v5H220V90M20 95h5v5H20V95M25 95h5v5H25V95M40 95h5v5H40V95M60 95h5v5H60V95M65 95h5v5H65V95M90 95h5v5H90V95M95 95h5v5H95V95M100 95h5v5H100V95M110 95h5v5H110V95M120 95h5v5H120V95M125 95h5v5H125V95M150 95h5v5H150V95M155 95h5v5H155V95M160 95h5v5H160V95M165 95h5v5H165V95M170 95h5v5H170V95M175 95h5v5H175V95M180 95h5v5H180V95M185 95h5v5H185V95M190 95h5v5H190V95M195 95h5v5H195V95M200 95h5v5H200V95M205 95h5v5H205V95M210 95h5v5H210V95M215 95h5v5H215V95M220 95h5v5H220V95M20 100h5v5H20V100M30 100h5v5H30V100M35 100h5v5H35V100M40 100h5v5H40V100M45 100h5v5H45V100M50 100h5v5H50V100M60 100h5v5H60V100M65 100h5v5H65V100M75 100h5v5H75V100M85 100h5v5H85V100M90 100h5v5H90V100M95 100h5v5H95V100M100 100h5v5H100V100M110 100h5v5H110V100M115 100h5v5H115V100M135 100h5v5H135V100M145 100h5v5H145V100M150 100h5v5H150V100M160 100h5v5H160V100M170 100h5v5H170V100M205 100h5v5H205V100M215 100h5v5H215V100M35 105h5v5H35V105M40 105h5v5H40V105M45 105h5v5H45V105M55 105h5v5H55V105M65 105h5v5H65V105M80 105h5v5H80V105M90 105h5v5H90V105M100 105h5v5H100V105M115 105h5v5H115V105M140 105h5v5H140V105M145 105h5v5H145V105M150 105h5v5H150V105M155 105h5v5H155V105M160 105h5v5H160V105M175 105h5v5H175V105M185 105h5v5H185V105M200 105h5v5H200V105M25 110h5v5H25V110M35 110h5v5H35V110M40 110h5v5H40V110M50 110h5v5H50V110M65 110h5v5H65V110M70 110h5v5H70V110M80 110h5v5H80V110M90 110h5v5H90V110M95 110h5v5H95V110M120 110h5v5H120V110M130 110h5v5H130V110M140 110h5v5H140V110M145 110h5v5H145V110M150 110h5v5H150V110M155 110h5v5H155V110M160 110h5v5H160V110M170 110h5v5H170V110M200 110h5v5H200V110M205 110h5v5H205V110M210 110h5v5H210V110M220 110h5v5H220V110M40 115h5v5H40V115M45 115h5v5H45V115M55 115h5v5H55V115M70 115h5v5H70V115M75 115h5v5H75V115M90 115h5v5H90V115M105 115h5v5H105V115M110 115h5v5H110V115M115 115h5v5H115V115M140 115h5v5H140V115M145 115h5v5H145V115M150 115h5v5H150V115M160 115h5v5H160V115M170 115h5v5H170V115M175 115h5v5H175V115M180 115h5v5H180V115M185 115h5v5H185V115M200 115h5v5H200V115M215 115h5v5H215V115M25 120h5v5H25V120M30 120h5v5H30V120M35 120h5v5H35V120M40 120h5v5H40V120M45 120h5v5H45V120M50 120h5v5H50V120M60 120h5v5H60V120M65 120h5v5H65V120M70 120h5v5H70V120M80 120h5v5H80V120M85 120h5v5H85V120M115 120h5v5H115V120M120 120h5v5H120V120M125 120h5v5H125V120M130 120h5v5H130V120M155 120h5v5H155V120M165 120h5v5H165V120M170 120h5v5H170V120M180 120h5v5H180V120M185 120h5v5H185V120M190 120h5v5H190V120M195 120h5v5H195V120M200 120h5v5H200V120M205 120h5v5H205V120M220 120h5v5H220V120M25 125h5v5H25V125M30 125h5v5H30V125M35 125h5v5H35V125M45 125h5v5H45V125M65 125h5v5H65V125M70 125h5v5H70V125M75 125h5v5H75V125M80 125h5v5H80V125M90 125h5v5H90V125M95 125h5v5H95V125M105 125h5v5H105V125M110 125h5v5H110V125M125 125h5v5H125V125M135 125h5v5H135V125M145 125h5v5H145V125M160 125h5v5H160V125M165 125h5v5H165V125M205 125h5v5H205V125M210 125h5v5H210V125M25 130h5v5H25V130M30 130h5v5H30V130M40 130h5v5H40V130M45 130h5v5H45V130M50 130h5v5H50V130M65 130h5v5H65V130M70 130h5v5H70V130M75 130h5v5H75V130M90 130h5v5H90V130M95 130h5v5H95V130M100 130h5v5H100V130M120 130h5v5H120V130M145 130h5v5H145V130M175 130h5v5H175V130M195 130h5v5H195V130M200 130h5v5H200V130M210 130h5v5H210V130M20 135h5v5H20V135M30 135h5v5H30V135M40 135h5v5H40V135M45 135h5v5H45V135M60 135h5v5H60V135M70 135h5v5H70V135M90 135h5v5H90V135M105 135h5v5H105V135M115 135h5v5H115V135M120 135h5v5H120V135M130 135h5v5H130V135M135 135h5v5H135V135M140 135h5v5H140V135M150 135h5v5H150V135M160 135h5v5H160V135M165 135h5v5H165V135M190 135h5v5H190V135M195 135h5v5H195V135M220 135h5v5H220V135M20 140h5v5H20V140M25 140h5v5H25V140M35 140h5v5H35V140M45 140h5v5H45V140M50 140h5v5H50V140M55 140h5v5H55V140M90 140h5v5H90V140M95 140h5v5H95V140M120 140h5v5H120V140M140 140h5v5H140V140M145 140h5v5H145V140M175 140h5v5H175V140M185 140h5v5H185V140M200 140h5v5H200V140M205 140h5v5H205V140M215 140h5v5H215V140M220 140h5v5H220V140M20 145h5v5H20V145M35 145h5v5H35V145M40 145h5v5H40V145M45 145h5v5H45V145M60 145h5v5H60V145M70 145h5v5H70V145M75 145h5v5H75V145M85 145h5v5H85V145M90 145h5v5H90V145M125 145h5v5H125V145M135 145h5v5H135V145M145 145h5v5H145V145M150 145h5v5H150V145M155 145h5v5H155V145M160 145h5v5H160V145M165 145h5v5H165V145M180 145h5v5H180V145M185 145h5v5H185V145M190 145h5v5H190V145M200 145h5v5H200V145M210 145h5v5H210V145M220 145h5v5H220V145M30 150h5v5H30V150M35 150h5v5H35V150M40 150h5v5H40V150M45 150h5v5H45V150M50 150h5v5H50V150M55 150h5v5H55V150M60 150h5v5H60V150M65 150h5v5H65V150M70 150h5v5H70V150M80 150h5v5H80V150M90 150h5v5H90V150M95 150h5v5H95V150M105 150h5v5H105V150M115 150h5v5H115V150M120 150h5v5H120V150M130 150h5v5H130V150M150 150h5v5H150V150M155 150h5v5H155V150M165 150h5v5H165V150M170 150h5v5H170V150M175 150h5v5H175V150M185 150h5v5H185V150M190 150h5v5H190V150M195 150h5v5H195V150M205 150h5v5H205V150M215 150h5v5H215V150M20 155h5v5H20V155M25 155h5v5H25V155M30 155h5v5H30V155M40 155h5v5H40V155M60 155h5v5H60V155M80 155h5v5H80V155M85 155h5v5H85V155M90 155h5v5H90V155M100 155h5v5H100V155M105 155h5v5H105V155M110 155h5v5H110V155M120 155h5v5H120V155M140 155h5v5H140V155M155 155h5v5H155V155M180 155h5v5H180V155M195 155h5v5H195V155M200 155h5v5H200V155M205 155h5v5H205V155M210 155h5v5H210V155M20 160h5v5H20V160M25 160h5v5H25V160M30 160h5v5H30V160M35 160h5v5H35V160M50 160h5v5H50V160M70 160h5v5H70V160M85 160h5v5H85V160M100 160h5v5H100V160M105 160h5v5H105V160M110 160h5v5H110V160M125 160h5v5H125V160M130 160h5v5H130V160M135 160h5v5H135V160M145 160h5v5H145V160M150 160h5v5H150V160M160 160h5v5H160V160M175 160h5v5H175V160M185 160h5v5H185V160M205 160h5v5H205V160M220 160h5v5H220V160M20 165h5v5H20V165M25 165h5v5H25V165M40 165h5v5H40V165M45 165h5v5H45V165M55 165h5v5H55V165M60 165h5v5H60V165M70 165h5v5H70V165M75 165h5v5H75V165M80 165h5v5H80V165M95 165h5v5H95V165M100 165h5v5H100V165M105 165h5v5H105V165M110 165h5v5H110V165M130 165h5v5H130V165M140 165h5v5H140V165M160 165h5v5H160V165M170 165h5v5H170V165M175 165h5v5H175V165M185 165h5v5H185V165M200 165h5v5H200V165M20 170h5v5H20V170M25 170h5v5H25V170M35 170h5v5H35V170M40 170h5v5H40V170M45 170h5v5H45V170M50 170h5v5H50V170M65 170h5v5H65V170M80 170h5v5H80V170M90 170h5v5H90V170M95 170h5v5H95V170M135 170h5v5H135V170M160 170h5v5H160V170M165 170h5v5H165V170M170 170h5v5H170V170M180 170h5v5H180V170M190 170h5v5H190V170M200 170h5v5H200V170M205 170h5v5H205V170M215 170h5v5H215V170M20 175h5v5H20V175M25 175h5v5H25V175M35 175h5v5H35V175M40 175h5v5H40V175M45 175h5v5H45V175M55 175h5v5H55V175M60 175h5v5H60V175M70 175h5v5H70V175M75 175h5v5H75V175M80 175h5v5H80V175M85 175h5v5H85V175M90 175h5v5H90V175M105 175h5v5H105V175M110 175h5v5H110V175M115 175h5v5H115V175M120 175h5v5H120V175M125 175h5v5H125V175M130 175h5v5H130V175M140 175h5v5H140V175M155 175h5v5H155V175M160 175h5v5H160V175M175 175h5v5H175V175M195 175h5v5H195V175M200 175h5v5H200V175M210 175h5v5H210V175M220 175h5v5H220V175M20 180h5v5H20V180M25 180h5v5H25V180M30 180h5v5H30V180M40 180h5v5H40V180M45 180h5v5H45V180M50 180h5v5H50V180M65 180h5v5H65V180M70 180h5v5H70V180M85 180h5v5H85V180M90 180h5v5H90V180M100 180h5v5H100V180M110 180h5v5H110V180M120 180h5v5H120V180M130 180h5v5H130V180M135 180h5v5H135V180M145 180h5v5H145V180M160 180h5v5H160V180M170 180h5v5H170V180M175 180h5v5H175V180M180 180h5v5H180V180M185 180h5v5H185V180M190 180h5v5H190V180M195 180h5v5H195V180M200 180h5v5H200V180M205 180h5v5H205V180M210 180h5v5H210V180M215 180h5v5H215V180M60 185h5v5H60V185M80 185h5v5H80V185M85 185h5v5H85V185M90 185h5v5H90V185M95 185h5v5H95V185M115 185h5v5H115V185M120 185h5v5H120V185M125 185h5v5H125V185M135 185h5v5H135V185M140 185h5v5H140V185M155 185h5v5H155V185M160 185h5v5H160V185M165 185h5v5H165V185M175 185h5v5H175V185M180 185h5v5H180V185M200 185h5v5H200V185M210 185h5v5H210V185M20 190h5v5H20V190M25 190h5v5H25V190M30 190h5v5H30V190M35 190h5v5H35V190M40 190h5v5H40V190M45 190h5v5H45V190M50 190h5v5H50V190M60 190h5v5H60V190M75 190h5v5H75V190M85 190h5v5H85V190M90 190h5v5H90V190M95 190h5v5H95V190M100 190h5v5H100V190M105 190h5v5H105V190M110 190h5v5H110V190M130 190h5v5H130V190M135 190h5v5H135V190M145 190h5v5H145V190M150 190h5v5H150V190M165 190h5v5H165V190M170 190h5v5H170V190M175 190h5v5H175V190M180 190h5v5H180V190M190 190h5v5H190V190M200 190h5v5H200V190M20 195h5v5H20V195M50 195h5v5H50V195M60 195h5v5H60V195M65 195h5v5H65V195M70 195h5v5H70V195M85 195h5v5H85V195M90 195h5v5H90V195M105 195h5v5H105V195M125 195h5v5H125V195M130 195h5v5H130V195M140 195h5v5H140V195M145 195h5v5H145V195M155 195h5v5H155V195M180 195h5v5H180V195M200 195h5v5H200V195M215 195h5v5H215V195M20 200h5v5H20V200M30 200h5v5H30V200M35 200h5v5H35V200M40 200h5v5H40V200M50 200h5v5H50V200M60 200h5v5H60V200M70 200h5v5H70V200M80 200h5v5H80V200M95 200h5v5H95V200M100 200h5v5H100V200M105 200h5v5H105V200M110 200h5v5H110V200M125 200h5v5H125V200M130 200h5v5H130V200M135 200h5v5H135V200M150 200h5v5H150V200M160 200h5v5H160V200M165 200h5v5H165V200M170 200h5v5H170V200M180 200h5v5H180V200M185 200h5v5H185V200M190 200h5v5H190V200M195 200h5v5H195V200M200 200h5v5H200V200M210 200h5v5H210V200M215 200h5v5H215V200M220 200h5v5H220V200M20 205h5v5H20V205M30 205h5v5H30V205M35 205h5v5H35V205M40 205h5v5H40V205M50 205h5v5H50V205M60 205h5v5H60V205M75 205h5v5H75V205M95 205h5v5H95V205M115 205h5v5H115V205M120 205h5v5H120V205M130 205h5v5H130V205M140 205h5v5H140V205M155 205h5v5H155V205M160 205h5v5H160V205M180 205h5v5H180V205M185 205h5v5H185V205M205 205h5v5H205V205M210 205h5v5H210V205M220 205h5v5H220V205M20 210h5v5H20V210M30 210h5v5H30V210M35 210h5v5H35V210M40 210h5v5H40V210M50 210h5v5H50V210M75 210h5v5H75V210M80 210h5v5H80V210M85 210h5v5H85V210M90 210h5v5H90V210M95 210h5v5H95V210M100 210h5v5H100V210M110 210h5v5H110V210M120 210h5v5H120V210M125 210h5v5H125V210M135 210h5v5H135V210M145 210h5v5H145V210M160 210h5v5H160V210M175 210h5v5H175V210M180 210h5v5H180V210M185 210h5v5H185V210M195 210h5v5H195V210M200 210h5v5H200V210M205 210h5v5H205V210M215 210h5v5H215V210M220 210h5v5H220V210M20 215h5v5H20V215M50 215h5v5H50V215M65 215h5v5H65V215M70 215h5v5H70V215M75 215h5v5H75V215M85 215h5v5H85V215M90 215h5v5H90V215M100 215h5v5H100V215M110 215h5v5H110V215M120 215h5v5H120V215M130 215h5v5H130V215M135 215h5v5H135V215M150 215h5v5H150V215M170 215h5v5H170V215M180 215h5v5H180V215M190 215h5v5H190V215M200 215h5v5H200V215M220 215h5v5H220V215M20 220h5v5H20V220M25 220h5v5H25V220M30 220h5v5H30V220M35 220h5v5H35V220M40 220h5v5H40V220M45 220h5v5H45V220M50 220h5v5H50V220M60 220h5v5H60V220M70 220h5v5H70V220M80 220h5v5H80V220M85 220h5v5H85V220M95 220h5v5H95V220M105 220h5v5H105V220M120 220h5v5H120V220M130 220h5v5H130V220M135 220h5v5H135V220M140 220h5v5H140V220M145 220h5v5H145V220M180 220h5v5H180V220M195 220h5v5H195V220M200 220h5v5H200V220M205 220h5v5H205V220M210 220h5v5H210V220"/></svg></div>
+<p>Key: <code>AEBA GBAF AYDQ QCIK BMGA 2DQP CAIR EEYU</code></p>
+<label for="code">Code from the app</label>
+<input id="code" name="code" type="text" inputmode="numeric" pattern="[0-9 ]*" autocomplete="one-time-code" required autofocus>
+<button type="submit">Finish signing in</button>
+</form>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/web_session.rs b/crates/server/tests/web_session.rs
index cca40201c79151d04196419d8e7f74cd9d8af1ad..68ff650ae0653cdf85911115785a3d1dfe2cfd38 100644
--- a/crates/server/tests/web_session.rs
+++ b/crates/server/tests/web_session.rs
@@ -189,9 +189,13 @@ async fn sign_in_needs_password_and_totp_and_an_admin() {
         browser.post_owned("/admin/signin", &fields).await
     }
 
-    // No code, a wrong code, a wrong password: all refused the same way.
+    // No code (once the password is right) is asked for, not refused.
+    let page = post(&mut browser, attempt(&root, "password-1", String::new())).await;
+    page.assert_status(401)
+        .assert_contains("Enter the code from your authenticator.");
+    assert_eq!(page.field("username"), "root", "username kept");
+    // A wrong code and a wrong password are refused the same way.
     for fields in [
-        attempt(&root, "password-1", String::new()),
         attempt(&root, "password-1", wrong(&server.totp(&root))),
         attempt(&root, "password-x", server.totp(&root)),
     ] {
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
feat(server): sign in directory users, with TOTP enrolment in the app

Directory sign-in joins check_sign_in (same throttle keys, in-flight
reservations, no connection held during the bind). Local names win;
other names go through the directory handle now held in AppState (R9).
A directory user is found or created, checked (spec 4.1, 4.2) and
asked for a code per spec 3.3. An empty code answers totp_required for
local users too and counts as no failure; an unreachable directory is
503 directory_unavailable and no failure. POST /auth/signin/enrol
finishes the in-app enrolment, /me/password refuses directory users,
responses carry source, and the web admin always requires a code and
gains the /admin/signin/enrol page.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````

### Task 4: feat(server): re-check directory users when their devices renew

**Draft commit:** `522031b` (the tree this task must reproduce outside `docs/`).

**Files:**
- Modify `crates/server/src/api/auth.rs`
- Create `crates/server/src/directory_check.rs`
- Modify `crates/server/src/lib.rs`
- Modify `crates/server/src/signin.rs`
- Modify `crates/server/src/store/mod.rs`
- Modify `crates/server/src/store/users.rs`
- Create `crates/server/tests/api_directory_refresh.rs`

**Interfaces:**
- Produces: `directory_check::{check_user, apply_found, in_required_group, is_allowed}`, `CheckError`; `store::directory_link`.
- Refresh: a stale directory user is looked up before the token rotates; 503 on any directory problem with the device untouched; `directory_disabled` only when the stored settings are off.

**Tests:** Fresh and stale checks; disabled, gone and out of the required group; re-enabled; the directory down and back with the same token; unusable settings; the LDAP source off; a future check time; the last admin kept; the admin group on and off; the grace path.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/server/src/api/auth.rs b/crates/server/src/api/auth.rs
index 4f90495fa02a7213beadef9d5f65492511ff58fb..22f397e3cadf295a26cd753eeaae549ec39574e6 100644
--- a/crates/server/src/api/auth.rs
+++ b/crates/server/src/api/auth.rs
@@ -17,6 +17,7 @@ use uuid::Uuid;
 
 use super::extract::{ApiJson, Authed, ClientIp};
 use super::Failure;
+use crate::directory_check::{self, CheckError};
 use crate::signin::{self, SignInCheck};
 use crate::store::{self, ServerSettings, StoredKeyPair};
 use crate::{AppState, StoreError};
@@ -197,8 +198,9 @@ pub async fn refresh(
     ClientIp(ip): ClientIp,
     ApiJson(req): ApiJson<RefreshRequest>,
 ) -> Result<Json<RefreshResponse>, Failure> {
-    let now = state.now();
     let presented = hash_token(&req.refresh);
+    recheck_directory(&state, &presented).await?;
+    let now = state.now();
     let (outcome, revoked) = state
         .db()
         .run(move |conn| -> Result<_, Failure> {
@@ -214,6 +216,140 @@ pub async fn refresh(
     outcome.map(Json)
 }
 
+/// What a refresh needs to know before deciding whether to ask the
+/// directory.
+struct RecheckPeek {
+    device: Uuid,
+    user: Uuid,
+    checked_at: Option<i64>,
+    recheck_secs: i64,
+    /// The stored LDAP settings say the source is on.
+    ldap_enabled: bool,
+}
+
+/// Reads (no transaction kept) the live device a refresh token belongs to
+/// (current or retired) and, for an enabled directory user, when they were
+/// last checked. `None`: nothing to re-check (the refresh decision itself
+/// handles unknown tokens, revoked devices and disabled accounts).
+fn peek_recheck(
+    conn: &Connection,
+    presented: &halo_server_auth::TokenHash,
+) -> Result<Option<RecheckPeek>, StoreError> {
+    let device = match store::device_by_refresh(conn, presented)? {
+        Some(device) => device,
+        None => match store::device_by_retired_refresh(conn, presented)? {
+            Some(id) => match store::get_device(conn, id)? {
+                Some(device) => device,
+                None => return Ok(None),
+            },
+            None => return Ok(None),
+        },
+    };
+    if device.revoked_at.is_some() {
+        return Ok(None);
+    }
+    let Some(user) = store::get_user(conn, device.user_id)? else {
+        return Ok(None);
+    };
+    if user.disabled || user.source != AccountSource::Ldap {
+        return Ok(None);
+    }
+    let Some(link) = store::directory_link(conn, user.id)? else {
+        return Ok(None);
+    };
+    Ok(Some(RecheckPeek {
+        device: device.id,
+        user: user.id,
+        checked_at: link.checked_at,
+        recheck_secs: store::get_settings(conn)?.access_ttl_secs,
+        ldap_enabled: store::get_ldap_settings(conn)?.is_some_and(|s| s.enabled),
+    }))
+}
+
+/// Directory users are checked again when their devices renew, at most once
+/// per access-token lifetime (spec §4.1). Runs before the refresh decision
+/// and outside any transaction. A directory that can't answer is a 503 that
+/// leaves the device and its refresh token untouched.
+async fn recheck_directory(
+    state: &AppState,
+    presented: &halo_server_auth::TokenHash,
+) -> Result<(), Failure> {
+    let peeked = {
+        let presented = *presented;
+        state
+            .db()
+            .run(move |conn| peek_recheck(conn, &presented))
+            .await?
+    };
+    let Some(peek) = peeked else {
+        return Ok(());
+    };
+    let unavailable = || {
+        Failure::retry_after(
+            ErrorCode::DirectoryUnavailable,
+            "can't reach the directory; try again later",
+            DIRECTORY_RETRY_SECS,
+        )
+    };
+    // Off in the stored settings: sign the device out. Enabled but without
+    // a usable handle (unusable settings, or between a save and the
+    // rebuild) is an outage, not a switch-off: the device stays.
+    let off_or_unavailable = |enabled: bool| async move {
+        if enabled {
+            return unavailable();
+        }
+        let now = state.now();
+        let device = peek.device;
+        match state
+            .db()
+            .run(move |conn| store::revoke_device(conn, device, now))
+            .await
+        {
+            Ok(_) => {
+                state.device_signed_out(device, halo_server_api::SignOutReason::Revoked);
+                Failure::new(
+                    ErrorCode::DirectoryDisabled,
+                    "the directory sign-in was turned off; sign in again",
+                )
+            }
+            Err(err) => Failure::from(err),
+        }
+    };
+    if state.directory().is_none() {
+        return Err(off_or_unavailable(peek.ldap_enabled).await);
+    }
+    let now = state.now();
+    let fresh = peek
+        .checked_at
+        .is_some_and(|at| (0..=peek.recheck_secs).contains(&(now - at)));
+    if fresh {
+        return Ok(());
+    }
+    match directory_check::check_user(state, peek.user).await {
+        // Disabled by this very check: its devices are revoked already, so
+        // say why rather than "device revoked".
+        Ok(effect) if effect.disabled_now => Err(Failure::new(
+            ErrorCode::UserDisabled,
+            "this account is disabled",
+        )),
+        Ok(_) | Err(CheckError::NotDirectoryUser) => Ok(()),
+        Err(CheckError::NoDirectory) => {
+            // The handle vanished meanwhile: decide by the stored flag.
+            let enabled = state
+                .db()
+                .run(|conn| store::get_ldap_settings(conn))
+                .await?
+                .is_some_and(|s| s.enabled);
+            Err(off_or_unavailable(enabled).await)
+        }
+        Err(CheckError::Directory(err)) => {
+            tracing::warn!("directory re-check at refresh failed: {err}");
+            Err(unavailable())
+        }
+        Err(CheckError::Store(err)) => Err(err.into()),
+    }
+}
+
 type RefreshOutcome = (Result<RefreshResponse, Failure>, Option<Uuid>);
 
 /// Rotated refresh tokens are remembered this long when the idle limit is
diff --git a/crates/server/src/directory_check.rs b/crates/server/src/directory_check.rs
new file mode 100644
index 0000000000000000000000000000000000000000..04de9c7ea2e2546ce360a00c4c8afcc47c4d7c70
--- /dev/null
+++ b/crates/server/src/directory_check.rs
@@ -0,0 +1,126 @@
+//! Checking one directory user against the directory (spec §4.1, §4.2):
+//! shared by sign-in, the refresh re-check and the sync task.
+//!
+//! [`apply_found`] is the one place that turns what the directory said
+//! into database changes inside a caller's write transaction, including
+//! revoking devices and ending admin sessions when the account was just
+//! disabled; the caller tells the streams ([`AppState::user_signed_out`])
+//! after the commit. [`check_user`] does a whole check: the directory
+//! lookup (no transaction held), then [`apply_found`] in one write
+//! transaction, then the sign-outs.
+
+use halo_server_api::SignOutReason;
+use halo_server_ldap::{DirectoryError, DirectoryUser, LdapSettings};
+use rusqlite::{Connection, TransactionBehavior};
+use uuid::Uuid;
+
+use crate::store::{self, CheckEffect, DirectoryCheck, FoundEntry};
+use crate::{AppState, StoreError};
+
+/// Why a check couldn't be made.
+#[derive(Debug, thiserror::Error)]
+pub enum CheckError {
+    /// The directory couldn't answer; nothing was changed.
+    #[error(transparent)]
+    Directory(#[from] DirectoryError),
+    /// The LDAP source is off.
+    #[error("the directory is not enabled")]
+    NoDirectory,
+    /// The user is missing or not a directory account.
+    #[error("not a directory user")]
+    NotDirectoryUser,
+    #[error(transparent)]
+    Store(#[from] StoreError),
+}
+
+/// In the required group, or none is required.
+pub fn in_required_group(found: &DirectoryUser, settings: &LdapSettings) -> bool {
+    settings
+        .required_group
+        .as_deref()
+        .is_none_or(|group| found.in_group(group))
+}
+
+/// Whether the user may have an enabled Halo account: not disabled in the
+/// directory and in the required group (if one is set).
+pub fn is_allowed(found: &DirectoryUser, settings: &LdapSettings) -> bool {
+    !found.disabled && in_required_group(found, settings)
+}
+
+fn entry_for(found: &DirectoryUser, settings: &LdapSettings) -> FoundEntry {
+    FoundEntry {
+        dn: found.dn.clone(),
+        username: found.username.clone(),
+        disabled: found.disabled,
+        groups: found.groups.clone(),
+        allowed: is_allowed(found, settings),
+        admin: settings
+            .admin_group
+            .as_deref()
+            .map(|group| found.in_group(group)),
+    }
+}
+
+/// Applies the directory's answer for `user_id` (`None` = not found) in the
+/// caller's transaction: state, group cache, admin flag, and when the
+/// account was just disabled its devices are revoked and its admin sessions
+/// ended. Returns the effect; if `disabled_now` the caller must call
+/// `state.user_signed_out(user_id, SignOutReason::Disabled)` after commit.
+pub fn apply_found(
+    conn: &Connection,
+    user_id: Uuid,
+    found: Option<&DirectoryUser>,
+    settings: &LdapSettings,
+    now: i64,
+) -> Result<CheckEffect, StoreError> {
+    let effect = store::apply_directory_check(
+        conn,
+        user_id,
+        &DirectoryCheck {
+            found: found.map(|f| entry_for(f, settings)),
+        },
+        now,
+    )?;
+    if effect.kept_last_admin {
+        tracing::warn!(user = %user_id, "directory change skipped: last enabled admin");
+    }
+    if effect.disabled_now {
+        store::revoke_user_devices(conn, user_id, now)?;
+        store::delete_admin_sessions_for(conn, user_id)?;
+    }
+    Ok(effect)
+}
+
+/// Looks the user up in the directory by id (with their groups) and applies
+/// the result. The lookup runs outside any transaction; any directory error
+/// leaves everything untouched.
+pub async fn check_user(state: &AppState, user_id: Uuid) -> Result<CheckEffect, CheckError> {
+    let directory = state.directory().ok_or(CheckError::NoDirectory)?;
+    let link = state
+        .db()
+        .run(move |conn| store::directory_link(conn, user_id))
+        .await?
+        .ok_or(CheckError::NotDirectoryUser)?;
+    let mut found = directory
+        .find_by_ids(std::slice::from_ref(&link.directory_id))
+        .await?;
+    let found = found.remove(&link.directory_id);
+    let settings = directory.settings().clone();
+    let now = state.now();
+    // The answer may be a little stale by now (another check or an admin may
+    // have changed the user meanwhile). That heals itself: the next check
+    // overwrites it, and the refresh decision re-reads `disabled` itself.
+    let effect = state
+        .db()
+        .run(move |conn| -> Result<_, StoreError> {
+            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
+            let effect = apply_found(&tx, user_id, found.as_ref(), &settings, now)?;
+            tx.commit()?;
+            Ok(effect)
+        })
+        .await?;
+    if effect.disabled_now {
+        state.user_signed_out(user_id, SignOutReason::Disabled);
+    }
+    Ok(effect)
+}
diff --git a/crates/server/src/lib.rs b/crates/server/src/lib.rs
index 47fee6bf2bbdfe818c2f2fc8b51a39e01ad07276..cb0cbc083c5ff24da3a92ef41c0b6637d4752795 100644
--- a/crates/server/src/lib.rs
+++ b/crates/server/src/lib.rs
@@ -12,6 +12,7 @@ pub mod cli;
 pub mod clock;
 pub mod config;
 pub mod db;
+pub mod directory_check;
 mod error;
 pub mod hub;
 pub mod serve;
diff --git a/crates/server/src/signin.rs b/crates/server/src/signin.rs
index 92e8e66ede00b9f63ecb5cf29c8bf3405bc9a053..cb84e116d09cade8df24f1a93341d69527e63d3d 100644
--- a/crates/server/src/signin.rs
+++ b/crates/server/src/signin.rs
@@ -39,7 +39,8 @@ use halo_server_ldap::{BindOutcome, DirectoryUser, LdapSettings, Provisioning};
 use rusqlite::{Connection, TransactionBehavior};
 use uuid::Uuid;
 
-use crate::store::{self, DirectoryCheck, FoundEntry, UserSecrets};
+use crate::directory_check;
+use crate::store::{self, UserSecrets};
 use crate::{AppState, StoreError};
 
 /// The address a throttle counts: IPv4 as is (IPv4-mapped IPv6 too), IPv6
@@ -332,14 +333,7 @@ fn settle_directory(
     signed_out: &mut SignOut,
 ) -> Result<SignInCheck, StoreError> {
     let [ip, user, totp] = keys;
-    let allowed = settings
-        .required_group
-        .as_deref()
-        .is_none_or(|group| found.in_group(group));
-    let admin = settings
-        .admin_group
-        .as_deref()
-        .map(|group| found.in_group(group));
+    let allowed = directory_check::in_required_group(found, settings);
 
     let id = match store::user_by_directory_id(tx, &found.directory_id)? {
         Some(existing) => existing.id,
@@ -374,27 +368,8 @@ fn settle_directory(
         }
     };
 
-    let effect = store::apply_directory_check(
-        tx,
-        id,
-        &DirectoryCheck {
-            found: Some(FoundEntry {
-                dn: found.dn.clone(),
-                username: found.username.clone(),
-                disabled: found.disabled,
-                groups: found.groups.clone(),
-                allowed,
-                admin,
-            }),
-        },
-        now,
-    )?;
-    if effect.kept_last_admin {
-        tracing::warn!(user = %found.username, "directory change skipped: last enabled admin");
-    }
+    let effect = directory_check::apply_found(tx, id, Some(found), settings, now)?;
     if effect.disabled_now {
-        store::revoke_user_devices(tx, id, now)?;
-        store::delete_admin_sessions_for(tx, id)?;
         *signed_out = Some(id);
     }
     let secrets = store::user_secrets(tx, id)?.ok_or(StoreError::Corrupt("directory user"))?;
diff --git a/crates/server/src/store/mod.rs b/crates/server/src/store/mod.rs
index ea65352f413149f60bf401f3f68a8004a1c2ce32..448cec82f23a86626b9193f7d805acded65c7ac9 100644
--- a/crates/server/src/store/mod.rs
+++ b/crates/server/src/store/mod.rs
@@ -62,11 +62,11 @@ pub use setup::{
 pub use throttle::{clear_throttle, get_throttle, put_throttle};
 pub use users::{
     accept_totp_step, apply_directory_check, clear_totp, count_admins, create_directory_user,
-    create_user, delete_user, directory_users, find_user_by_name, get_user, list_users,
-    search_users, set_admin, set_credentials, set_disabled, set_password_hash, set_totp_secret,
-    set_user_disabled, user_by_directory_id, user_secrets, user_secrets_by_name, validate_username,
-    CheckEffect, DirectoryCheck, DirectoryState, DirectoryUserRow, DisabledBy, FoundEntry, User,
-    UserSecrets, UserWithKeys, MAX_USER_SEARCH,
+    create_user, delete_user, directory_link, directory_users, find_user_by_name, get_user,
+    list_users, search_users, set_admin, set_credentials, set_disabled, set_password_hash,
+    set_totp_secret, set_user_disabled, user_by_directory_id, user_secrets, user_secrets_by_name,
+    validate_username, CheckEffect, DirectoryCheck, DirectoryLink, DirectoryState,
+    DirectoryUserRow, DisabledBy, FoundEntry, User, UserSecrets, UserWithKeys, MAX_USER_SEARCH,
 };
 pub use vaults::{
     clear_rotation_due, create_vault, create_vault_with_genesis, delete_vault, get_vault,
diff --git a/crates/server/src/store/users.rs b/crates/server/src/store/users.rs
index 445958b6e7371dc0b8507f9989542d11ac4c058a..78d29d4ad7ee3d35a0f3807dc66922a4e583c3d6 100644
--- a/crates/server/src/store/users.rs
+++ b/crates/server/src/store/users.rs
@@ -243,6 +243,31 @@ pub fn user_by_directory_id(
         .map(|s| s.user))
 }
 
+/// A directory user's link to the directory and when it was last checked.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct DirectoryLink {
+    pub directory_id: String,
+    /// `None` until the first check is recorded.
+    pub checked_at: Option<i64>,
+}
+
+/// The user's directory link; `None` for a local user or a missing one.
+pub fn directory_link(conn: &Connection, id: Uuid) -> Result<Option<DirectoryLink>, StoreError> {
+    Ok(conn
+        .query_row(
+            "SELECT directory_id, directory_checked_at FROM users
+             WHERE id = ?1 AND source = 'ldap' AND directory_id IS NOT NULL",
+            [id],
+            |row| {
+                Ok(DirectoryLink {
+                    directory_id: row.get(0)?,
+                    checked_at: row.get(1)?,
+                })
+            },
+        )
+        .optional()?)
+}
+
 /// One directory user, as the sync walks them.
 #[derive(Debug, Clone, PartialEq, Eq)]
 pub struct DirectoryUserRow {
diff --git a/crates/server/tests/api_directory_refresh.rs b/crates/server/tests/api_directory_refresh.rs
new file mode 100644
index 0000000000000000000000000000000000000000..7717e33b01a62e00b9423c070909f512f4927662
--- /dev/null
+++ b/crates/server/tests/api_directory_refresh.rs
@@ -0,0 +1,401 @@
+//! The directory re-check when a directory user's device refreshes
+//! (spec §4.1), against `halo-ldap-testserver`.
+
+mod common;
+
+use common::shared::{next_event, open_stream};
+use common::{client, expect_error};
+use halo_ldap_testserver::{
+    Directory as TestDir, LdapTestServer, Profile, SEED_PASSWORD, SERVICE_PASSWORD,
+};
+use halo_server::store;
+use halo_server::testing::TestServer;
+use halo_server_api::{
+    DeviceInfo, ErrorCode, RefreshResponse, SignInRequest, SignInResponse, SignOutReason,
+    StreamEvent,
+};
+use halo_server_ldap::{LdapSettings, Preset};
+use reqwest::StatusCode;
+
+struct Env {
+    server: TestServer,
+    ldap: LdapTestServer,
+    dir: TestDir,
+}
+
+async fn env(tweak: impl FnOnce(&mut LdapSettings, &TestDir)) -> Env {
+    let server = TestServer::start().await;
+    let dir = TestDir::seeded(Profile::ActiveDirectory);
+    let ldap = LdapTestServer::start(dir.clone()).await.unwrap();
+    let mut s = LdapSettings::preset_defaults(Preset::ActiveDirectory);
+    s.enabled = true;
+    s.urls = vec![ldap.url()];
+    s.allow_unencrypted = true;
+    s.bind_dn = dir.service_dn();
+    s.bind_password = SERVICE_PASSWORD.to_string();
+    s.user_base = format!("ou=people,{}", dir.base_dn());
+    s.group_base = format!("ou=groups,{}", dir.base_dn());
+    s.require_totp = false;
+    tweak(&mut s, &dir);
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
+async fn sign_in(server: &TestServer, username: &str, password: &str) -> SignInResponse {
+    let resp = client()
+        .post(server.api("/auth/signin"))
+        .json(&SignInRequest {
+            username: username.into(),
+            password: password.into(),
+            totp: String::new(),
+            device: DeviceInfo {
+                name: "Test Mac".into(),
+                platform: "macOS".into(),
+            },
+        })
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), StatusCode::OK);
+    resp.json().await.unwrap()
+}
+
+async fn refresh(server: &TestServer, token: &str) -> reqwest::Response {
+    client()
+        .post(server.api("/auth/refresh"))
+        .json(&serde_json::json!({ "refresh": token }))
+        .send()
+        .await
+        .unwrap()
+}
+
+async fn refreshed(server: &TestServer, token: &str) -> RefreshResponse {
+    let resp = refresh(server, token).await;
+    assert_eq!(resp.status(), StatusCode::OK);
+    resp.json().await.unwrap()
+}
+
+async fn user_named(server: &TestServer, name: &str) -> store::User {
+    let name = name.to_string();
+    server
+        .state
+        .db()
+        .run(move |conn| store::find_user_by_name(conn, &name))
+        .await
+        .unwrap()
+        .unwrap()
+}
+
+/// Past the re-check interval (the access token lifetime, 3600 s).
+const STALE: i64 = 3601;
+
+async fn checked_at(server: &TestServer, name: &str) -> Option<i64> {
+    let id = user_named(server, name).await.id;
+    server
+        .state
+        .db()
+        .run(move |conn| store::directory_link(conn, id))
+        .await
+        .unwrap()
+        .unwrap()
+        .checked_at
+}
+
+#[tokio::test]
+async fn a_fresh_check_makes_no_directory_call_and_a_stale_one_does() {
+    // The service connection is pooled, so the bind count can't tell; the
+    // directory being down does: a fresh check refreshes without it.
+    let e = env(|_, _| {}).await;
+    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
+    let signed_in_at = checked_at(&e.server, "dana").await.unwrap();
+    e.ldap.set_unreachable(true);
+    e.server.clock.advance(STALE - 600);
+    let next = refreshed(&e.server, &session.refresh).await;
+    assert_eq!(checked_at(&e.server, "dana").await, Some(signed_in_at));
+    // Stale: the check runs (and here finds the directory down).
+    e.server.clock.advance(600);
+    let resp = refresh(&e.server, &next.refresh).await;
+    expect_error(resp, 503, ErrorCode::DirectoryUnavailable).await;
+    e.ldap.set_unreachable(false);
+    let next = refreshed(&e.server, &next.refresh).await;
+    let now = e.server.state.now();
+    assert_eq!(checked_at(&e.server, "dana").await, Some(now));
+    // The check restarted the interval.
+    e.ldap.set_unreachable(true);
+    e.server.clock.advance(STALE - 600);
+    refreshed(&e.server, &next.refresh).await;
+}
+
+#[tokio::test]
+async fn disabled_in_the_directory_refuses_the_refresh_and_signs_streams_out() {
+    let e = env(|_, _| {}).await;
+    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
+    let mut stream = open_stream(&e.server, &session).await;
+    e.dir.set_disabled("dana", true);
+    e.server.clock.advance(STALE);
+    let resp = refresh(&e.server, &session.refresh).await;
+    expect_error(resp, 403, ErrorCode::UserDisabled).await;
+    assert_eq!(
+        next_event(&mut stream).await,
+        Some(StreamEvent::SignedOut {
+            signed_out: SignOutReason::Disabled
+        })
+    );
+    let dana = user_named(&e.server, "dana").await;
+    assert!(dana.disabled);
+    assert_eq!(dana.disabled_by, Some(store::DisabledBy::Directory));
+    assert_eq!(dana.directory_state, Some(store::DirectoryState::Disabled));
+    // The device is gone for good.
+    let resp = refresh(&e.server, &session.refresh).await;
+    expect_error(resp, 401, ErrorCode::DeviceRevoked).await;
+}
+
+#[tokio::test]
+async fn gone_from_the_directory_is_disabled_and_marked_gone() {
+    let e = env(|_, _| {}).await;
+    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
+    e.dir.delete_user("dana");
+    e.server.clock.advance(STALE);
+    let resp = refresh(&e.server, &session.refresh).await;
+    expect_error(resp, 403, ErrorCode::UserDisabled).await;
+    let dana = user_named(&e.server, "dana").await;
+    assert!(dana.disabled);
+    assert_eq!(dana.directory_state, Some(store::DirectoryState::Gone));
+}
+
+#[tokio::test]
+async fn leaving_the_required_group_is_disabled() {
+    let e = env(|s, d| {
+        s.required_group = Some(format!("cn=halo-ops,ou=groups,{}", d.base_dn()));
+    })
+    .await;
+    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
+    let dn = e.dir.user("dana").unwrap().dn;
+    e.dir.remove_member("halo-ops", &dn);
+    e.server.clock.advance(STALE);
+    let resp = refresh(&e.server, &session.refresh).await;
+    expect_error(resp, 403, ErrorCode::UserDisabled).await;
+    assert!(user_named(&e.server, "dana").await.disabled);
+}
+
+#[tokio::test]
+async fn re_enabled_in_the_directory_works_after_a_new_sign_in() {
+    let e = env(|_, _| {}).await;
+    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
+    e.dir.set_disabled("dana", true);
+    e.server.clock.advance(STALE);
+    let resp = refresh(&e.server, &session.refresh).await;
+    expect_error(resp, 403, ErrorCode::UserDisabled).await;
+    e.dir.set_disabled("dana", false);
+    let again = sign_in(&e.server, "dana", SEED_PASSWORD).await;
+    assert!(!user_named(&e.server, "dana").await.disabled);
+    e.server.clock.advance(STALE);
+    refreshed(&e.server, &again.refresh).await;
+}
+
+#[tokio::test]
+async fn a_directory_that_is_down_is_a_503_and_the_same_token_works_later() {
+    let e = env(|_, _| {}).await;
+    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
+    e.server.clock.advance(STALE);
+    let before = checked_at(&e.server, "dana").await;
+    e.ldap.set_unreachable(true);
+    for _ in 0..2 {
+        let resp = refresh(&e.server, &session.refresh).await;
+        let err = expect_error(resp, 503, ErrorCode::DirectoryUnavailable).await;
+        assert_eq!(err.retry_after, Some(60));
+    }
+    assert_eq!(checked_at(&e.server, "dana").await, before);
+    e.ldap.set_unreachable(false);
+    refreshed(&e.server, &session.refresh).await;
+    assert!(!user_named(&e.server, "dana").await.disabled);
+}
+
+#[tokio::test]
+async fn a_directory_that_is_down_does_not_touch_fresh_checks_or_local_users() {
+    let e = env(|_, _| {}).await;
+    let local = e.server.add_user("ada", "password-1").await;
+    let local = common::sign_in(&e.server, &local).await;
+    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
+    e.ldap.set_unreachable(true);
+    refreshed(&e.server, &session.refresh).await;
+    e.server.clock.advance(STALE);
+    refreshed(&e.server, &local.refresh).await;
+}
+
+#[tokio::test]
+async fn with_the_directory_off_a_directory_device_is_revoked() {
+    let e = env(|_, _| {}).await;
+    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
+    let mut stream = open_stream(&e.server, &session).await;
+    let mut s = LdapSettings::preset_defaults(Preset::ActiveDirectory);
+    s.enabled = false;
+    save(&e.server, &s).await;
+    let resp = refresh(&e.server, &session.refresh).await;
+    expect_error(resp, 401, ErrorCode::DirectoryDisabled).await;
+    assert_eq!(
+        next_event(&mut stream).await,
+        Some(StreamEvent::SignedOut {
+            signed_out: SignOutReason::Revoked
+        })
+    );
+    let resp = refresh(&e.server, &session.refresh).await;
+    expect_error(resp, 401, ErrorCode::DeviceRevoked).await;
+}
+
+#[tokio::test]
+async fn the_previous_token_still_follows_the_grace_rules_after_a_check() {
+    let e = env(|_, _| {}).await;
+    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
+    e.server.clock.advance(STALE);
+    let first = refreshed(&e.server, &session.refresh).await;
+    // The response was lost: the previous token works once more...
+    let retry = refreshed(&e.server, &session.refresh).await;
+    assert_ne!(retry.refresh, first.refresh);
+    // ...and then it counts as reuse.
+    let resp = refresh(&e.server, &session.refresh).await;
+    expect_error(resp, 401, ErrorCode::RefreshReused).await;
+}
+
+async fn set_checked_at(server: &TestServer, name: &str, at: i64) {
+    let id = user_named(server, name).await.id;
+    server
+        .state
+        .db()
+        .run(move |conn| -> Result<_, halo_server::StoreError> {
+            conn.execute(
+                "UPDATE users SET directory_checked_at = ?2 WHERE id = ?1",
+                rusqlite::params![id, at],
+            )?;
+            Ok(())
+        })
+        .await
+        .unwrap();
+}
+
+#[tokio::test]
+async fn enabled_but_unusable_settings_are_an_outage_not_a_switch_off() {
+    let e = env(|_, _| {}).await;
+    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
+    let mut s = LdapSettings::preset_defaults(Preset::ActiveDirectory);
+    s.enabled = true;
+    s.urls = vec![e.ldap.url()];
+    s.allow_unencrypted = true;
+    s.custom_ca_pem = Some("this is not a certificate".into());
+    save(&e.server, &s).await;
+    assert!(
+        e.server.state.directory().is_none(),
+        "handle failed to build"
+    );
+    let resp = refresh(&e.server, &session.refresh).await;
+    let err = expect_error(resp, 503, ErrorCode::DirectoryUnavailable).await;
+    assert_eq!(err.retry_after, Some(60));
+    // The device survived.
+    s.enabled = false;
+    save(&e.server, &s).await;
+    let resp = refresh(&e.server, &session.refresh).await;
+    expect_error(resp, 401, ErrorCode::DirectoryDisabled).await;
+}
+
+#[tokio::test]
+async fn a_check_stamped_in_the_future_is_stale() {
+    let e = env(|_, _| {}).await;
+    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
+    let now = e.server.state.now();
+    set_checked_at(&e.server, "dana", now + 100_000).await;
+    e.ldap.set_unreachable(true);
+    let resp = refresh(&e.server, &session.refresh).await;
+    expect_error(resp, 503, ErrorCode::DirectoryUnavailable).await;
+    e.ldap.set_unreachable(false);
+    refreshed(&e.server, &session.refresh).await;
+    assert_eq!(checked_at(&e.server, "dana").await, Some(now));
+}
+
+#[tokio::test]
+async fn the_last_enabled_admin_is_kept_when_the_directory_disables_them() {
+    let e = env(|_, _| {}).await;
+    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
+    let id = session.user_id;
+    e.server
+        .state
+        .db()
+        .run(move |conn| store::set_admin(conn, id, true))
+        .await
+        .unwrap();
+    e.dir.set_disabled("dana", true);
+    e.server.clock.advance(STALE);
+    refreshed(&e.server, &session.refresh).await;
+    let dana = user_named(&e.server, "dana").await;
+    assert!(!dana.disabled && dana.is_admin);
+    assert_eq!(dana.directory_state, Some(store::DirectoryState::Disabled));
+}
+
+#[tokio::test]
+async fn without_an_admin_group_the_admin_flag_is_left_alone() {
+    let e = env(|_, _| {}).await;
+    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
+    let id = session.user_id;
+    e.server
+        .state
+        .db()
+        .run(move |conn| store::set_admin(conn, id, true))
+        .await
+        .unwrap();
+    e.server.clock.advance(STALE);
+    refreshed(&e.server, &session.refresh).await;
+    let dana = user_named(&e.server, "dana").await;
+    assert!(dana.is_admin && !dana.admin_from_directory);
+}
+
+#[tokio::test]
+async fn the_admin_group_sets_and_clears_the_flag_on_refresh() {
+    let e = env(|s, d| {
+        s.admin_group = Some(format!("cn=halo-admins,ou=groups,{}", d.base_dn()));
+    })
+    .await;
+    // Another enabled admin, so the directory may demote dana.
+    e.server.add_admin("root", "password-1").await;
+    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
+    assert!(!user_named(&e.server, "dana").await.is_admin);
+    let dn = e.dir.user("dana").unwrap().dn;
+    e.dir.add_member("halo-admins", &dn);
+    e.server.clock.advance(STALE);
+    let next = refreshed(&e.server, &session.refresh).await;
+    let dana = user_named(&e.server, "dana").await;
+    assert!(dana.is_admin && dana.admin_from_directory);
+    e.dir.remove_member("halo-admins", &dn);
+    e.server.clock.advance(STALE);
+    refreshed(&e.server, &next.refresh).await;
+    let dana = user_named(&e.server, "dana").await;
+    assert!(!dana.is_admin && !dana.admin_from_directory);
+}
+
+#[tokio::test]
+async fn a_stale_check_is_also_reached_through_the_previous_token() {
+    let e = env(|_, _| {}).await;
+    let session = sign_in(&e.server, "dana", SEED_PASSWORD).await;
+    e.server.clock.advance(STALE);
+    let first = refreshed(&e.server, &session.refresh).await;
+    // Make the check stale again without moving the clock, then retry the
+    // previous token (inside its grace) while the directory is down.
+    let now = e.server.state.now();
+    set_checked_at(&e.server, "dana", now - STALE).await;
+    e.ldap.set_unreachable(true);
+    let resp = refresh(&e.server, &session.refresh).await;
+    expect_error(resp, 503, ErrorCode::DirectoryUnavailable).await;
+    e.ldap.set_unreachable(false);
+    let retry = refreshed(&e.server, &session.refresh).await;
+    assert_ne!(retry.refresh, first.refresh);
+    assert_eq!(checked_at(&e.server, "dana").await, Some(now));
+}
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
feat(server): re-check directory users when their devices renew

Add directory_check (check_user, apply_found) shared by sign-in and the
refresh re-check. Refresh now checks a stale directory user outside any
transaction; a directory error is a 503 with the device and token untouched.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````

### Task 5: feat(server): sync directory accounts in the background

**Draft commit:** `c39d763` (the tree this task must reproduce outside `docs/`).

**Files:**
- Create `crates/server/src/directory_sync.rs`
- Modify `crates/server/src/lib.rs`
- Create `crates/server/src/rules.rs`
- Modify `crates/server/src/serve.rs`
- Modify `crates/server/src/state.rs`
- Modify `crates/server/src/store/users.rs`
- Create `crates/server/tests/api_directory_sync.rs`

**Interfaces:**
- Produces: `directory_sync::{run_once, run_with_timeout, run_hooked, run_guarded, scheduler, Timing, RunResult::{NoDirectory, AlreadyRunning, Discarded, Finished}}`; `AppState::{request_directory_sync, directory_generation}`; `rules::recompute_all` (stub, filled by Task 6).

**Tests:** Every outcome through the sync; re-enable only directory disables; admin group both ways; the last admin warning; the brake (gone and disabled) and apply-anyway; a directory error or timeout applies nothing; runs don't overlap; a panicking run; settings reloaded or a user deleted mid-run; the scheduler.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/server/src/directory_sync.rs b/crates/server/src/directory_sync.rs
new file mode 100644
index 0000000000000000000000000000000000000000..d45271d711dd2ace30d49b5597b17d63b742f81a
--- /dev/null
+++ b/crates/server/src/directory_sync.rs
@@ -0,0 +1,438 @@
+//! The directory sync task (spec §4.4): re-checks every directory user
+//! against the directory, all or nothing.
+//!
+//! A run, [`run_once`]:
+//! 1. loads the directory users (`source = ldap`);
+//! 2. looks them all up by directory id ([`halo_server_ldap::Directory::find_by_ids`],
+//!    50 per query, groups included) under a 10 minute limit. Any directory
+//!    error, or the timeout, ends the run: status `Failed` with the error,
+//!    nothing written to the users;
+//! 3. applies the safety brake: if at least 3 users **would newly become
+//!    gone or disabled in this run** (a wrong user base and a wrong required
+//!    group look alike) and they are more than 10% of all directory users, and the
+//!    run was not started with `apply_anyway`, the status is `Paused`
+//!    (`paused_gone` = the gone count; `error` holds the message naming both counts) and nothing is applied. Users already
+//!    marked gone by an earlier run or check are not counted: the brake
+//!    guards against a wrong search base, which shows as a sudden wave of
+//!    newly missing users;
+//! 4. otherwise one write transaction applies every user
+//!    (`directory_check::apply_found`), runs the
+//!    pending-grant recompute hook ([`crate::rules::recompute_all`], a stub
+//!    until Task 6) and stores the status `Ok`; after commit the users
+//!    disabled by the run get their streams signed out.
+//!
+//! A kept last enabled admin (§4.2) is a warning, not a failure: the status
+//! is `Ok` and its `error` field carries the warning text
+//! ("Kept the last enabled admin ..."). Counts `gone` and `disabled` count
+//! what changed in this run.
+//!
+//! Runs never overlap ([`AppState`] holds a guard; a second caller gets
+//! [`RunResult::AlreadyRunning`]). The [`scheduler`] starts the first run a
+//! minute after start, then every `directory_sync_secs` (read from the
+//! settings each time), and on [`AppState::request_directory_sync`].
+
+use std::collections::HashMap;
+use std::time::Duration;
+
+use halo_server_api::SignOutReason;
+use halo_server_ldap::{DirectoryUser, LdapSettings};
+
+use rusqlite::TransactionBehavior;
+use uuid::Uuid;
+
+use crate::directory_check::{apply_found, is_allowed};
+use crate::store::{self, DirectoryState, DirectoryUserRow, SyncCounts, SyncOutcome, SyncStatus};
+use crate::{rules, AppState, StoreError};
+
+/// A run is abandoned after this long.
+pub const RUN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
+/// The safety brake needs at least this many newly gone users...
+pub const BRAKE_MIN_GONE: usize = 3;
+/// ...and more than this share (percent) of all directory users.
+pub const BRAKE_PERCENT: usize = 10;
+
+/// What a call of [`run_once`] did.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub enum RunResult {
+    /// No directory handle (LDAP source disabled): nothing ran, status unchanged.
+    NoDirectory,
+    /// Another run holds the guard: nothing ran, status unchanged.
+    AlreadyRunning,
+    /// The directory settings changed during the run: nothing was written
+    /// and another run was requested.
+    Discarded,
+    /// A run finished; this is the status it stored.
+    Finished(SyncStatus),
+}
+
+/// When the scheduler runs.
+#[derive(Debug, Clone, Copy)]
+pub struct Timing {
+    /// Wait before the first run.
+    pub first_delay: Duration,
+    /// Wait between runs; `None` reads `directory_sync_secs` from the
+    /// settings before each wait (production).
+    pub interval: Option<Duration>,
+}
+
+impl Timing {
+    pub fn production() -> Timing {
+        Timing {
+            first_delay: Duration::from_secs(60),
+            interval: None,
+        }
+    }
+}
+
+/// What a run with these lookup results would newly do to `users`:
+/// `(gone, disabled)`. Gone: not found and not already marked `gone`.
+/// Disabled: found, no longer allowed (disabled in the directory or outside
+/// the required group) and still enabled in Halo.
+pub fn newly_affected(
+    users: &[DirectoryUserRow],
+    found: &HashMap<String, DirectoryUser>,
+    settings: &LdapSettings,
+) -> (usize, usize) {
+    let mut gone = 0;
+    let mut disabled = 0;
+    for u in users {
+        match found.get(&u.directory_id) {
+            None => {
+                if u.directory_state != Some(DirectoryState::Gone) {
+                    gone += 1;
+                }
+            }
+            Some(f) => {
+                if !u.disabled && !is_allowed(f, settings) {
+                    disabled += 1;
+                }
+            }
+        }
+    }
+    (gone, disabled)
+}
+
+/// Whether the safety brake stops a run (spec §4.4): `affected` is the
+/// newly gone plus newly disabled users. A wrong user base (everyone gone)
+/// and a wrong required group (everyone disabled) both look like this.
+pub fn brake_trips(affected: usize, total: usize, apply_anyway: bool) -> bool {
+    !apply_anyway && affected >= BRAKE_MIN_GONE && affected * 100 > total * BRAKE_PERCENT
+}
+
+/// The warning stored when the last enabled admin was kept.
+pub fn last_admin_warning(skipped: u32) -> String {
+    format!(
+        "Kept the last enabled admin: {skipped} directory change(s) to the last enabled admin were skipped."
+    )
+}
+
+/// One sync run with the production time limit.
+pub async fn run_once(state: &AppState, apply_anyway: bool) -> Result<RunResult, StoreError> {
+    run_with_timeout(state, apply_anyway, RUN_TIMEOUT).await
+}
+
+/// One sync run, abandoned after `timeout` in the directory phase.
+pub async fn run_with_timeout(
+    state: &AppState,
+    apply_anyway: bool,
+    timeout: Duration,
+) -> Result<RunResult, StoreError> {
+    run_hooked(state, apply_anyway, timeout, async {}).await
+}
+
+/// [`run_with_timeout`] with a test seam: `after_lookup` is awaited between
+/// the directory phase and the write transaction (where a settings save or a
+/// user deletion could happen in real life).
+pub async fn run_hooked(
+    state: &AppState,
+    apply_anyway: bool,
+    timeout: Duration,
+    after_lookup: impl std::future::Future<Output = ()>,
+) -> Result<RunResult, StoreError> {
+    let Ok(_running) = state.directory_sync_guard().try_lock() else {
+        return Ok(RunResult::AlreadyRunning);
+    };
+    // Generation first: a save in between only makes the run look stale.
+    let generation = state.directory_generation();
+    let Some(directory) = state.directory() else {
+        return Ok(RunResult::NoDirectory);
+    };
+    let started_at = state.now();
+    let users = match state.db().run(|conn| store::directory_users(conn)).await {
+        Ok(users) => users,
+        Err(err) => {
+            let message = format!("loading the directory users failed: {err}");
+            return finish(state, failed(started_at, state.now(), message)).await;
+        }
+    };
+    let ids: Vec<String> = users.iter().map(|u| u.directory_id.clone()).collect();
+
+    let lookup = tokio::time::timeout(timeout, directory.find_by_ids(&ids)).await;
+    let found = match lookup {
+        Ok(Ok(found)) => found,
+        Ok(Err(err)) => {
+            return finish(state, failed(started_at, state.now(), err.to_string())).await;
+        }
+        Err(_) => {
+            let message = format!(
+                "the sync was abandoned after {} minutes",
+                timeout.as_secs() / 60
+            );
+            return finish(state, failed(started_at, state.now(), message)).await;
+        }
+    };
+    after_lookup.await;
+
+    let settings = directory.settings().clone();
+    let (gone, newly_disabled) = newly_affected(&users, &found, &settings);
+    if brake_trips(gone + newly_disabled, users.len(), apply_anyway) {
+        let status = SyncStatus {
+            started_at: Some(started_at),
+            finished_at: Some(state.now()),
+            outcome: SyncOutcome::Paused,
+            counts: SyncCounts {
+                checked: u32::try_from(users.len()).unwrap_or(u32::MAX),
+                gone: u32::try_from(gone).unwrap_or(u32::MAX),
+                disabled: u32::try_from(newly_disabled).unwrap_or(u32::MAX),
+                ..SyncCounts::default()
+            },
+            error: Some(format!(
+                "{} users would be removed from Halo ({gone} gone from the directory, \
+                 {newly_disabled} disabled or outside the required group).",
+                gone + newly_disabled
+            )),
+            paused_gone: Some(u32::try_from(gone).unwrap_or(u32::MAX)),
+        };
+        return discard_if_stale(state, generation, apply_anyway, status).await;
+    }
+
+    let now = state.now();
+    let tx_state = state.clone();
+    let applied = state
+        .db()
+        .run(move |conn| -> Result<_, StoreError> {
+            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
+            if tx_state.directory_generation() != generation {
+                return Ok(None);
+            }
+            // Users deleted or relinked since the snapshot are skipped.
+            let current = store::directory_users(&tx)?;
+            let mut counts = SyncCounts::default();
+            let mut kept_last_admin = 0u32;
+            let mut signed_out: Vec<Uuid> = Vec::new();
+            for user in current {
+                let Some(snap) = users
+                    .iter()
+                    .find(|u| u.id == user.id && u.directory_id == user.directory_id)
+                else {
+                    continue;
+                };
+                let entry = found.get(&user.directory_id);
+                let effect = apply_found(&tx, user.id, entry, &settings, now)?;
+                counts.checked += 1;
+                if effect.disabled_now {
+                    counts.disabled += 1;
+                    signed_out.push(user.id);
+                }
+                if effect.enabled_now {
+                    counts.enabled += 1;
+                }
+                if entry.is_none() && snap.directory_state != Some(DirectoryState::Gone) {
+                    counts.gone += 1;
+                }
+                if effect.kept_last_admin {
+                    kept_last_admin += 1;
+                }
+            }
+            let rules_effect = rules::recompute_all(&tx, now)?;
+            counts.pending = rules_effect.pending;
+            counts.removed = rules_effect.removed;
+            let status = SyncStatus {
+                started_at: Some(started_at),
+                finished_at: Some(now),
+                outcome: SyncOutcome::Ok,
+                counts,
+                error: (kept_last_admin > 0).then(|| last_admin_warning(kept_last_admin)),
+                paused_gone: None,
+            };
+            store::put_sync_status(&tx, &status)?;
+            tx.commit()?;
+            Ok(Some((status, signed_out)))
+        })
+        .await;
+    match applied {
+        Ok(Some((status, signed_out))) => {
+            for user in signed_out {
+                state.user_signed_out(user, SignOutReason::Disabled);
+            }
+            Ok(RunResult::Finished(status))
+        }
+        Ok(None) => {
+            state.request_directory_sync(apply_anyway);
+            Ok(RunResult::Discarded)
+        }
+        // Nothing was committed; say so on the LDAP page.
+        Err(err) => {
+            tracing::error!("directory sync failed: {err}");
+            finish(state, failed(started_at, state.now(), err.to_string())).await
+        }
+    }
+}
+
+/// Stores `status` unless the directory settings changed since the run began
+/// (then the run is discarded and another requested).
+async fn discard_if_stale(
+    state: &AppState,
+    generation: u64,
+    apply_anyway: bool,
+    status: SyncStatus,
+) -> Result<RunResult, StoreError> {
+    if state.directory_generation() != generation {
+        state.request_directory_sync(apply_anyway);
+        return Ok(RunResult::Discarded);
+    }
+    finish(state, status).await
+}
+
+fn failed(started_at: i64, finished_at: i64, error: String) -> SyncStatus {
+    SyncStatus {
+        started_at: Some(started_at),
+        finished_at: Some(finished_at),
+        outcome: SyncOutcome::Failed,
+        counts: SyncCounts::default(),
+        error: Some(error),
+        paused_gone: None,
+    }
+}
+
+async fn finish(state: &AppState, status: SyncStatus) -> Result<RunResult, StoreError> {
+    let stored = status.clone();
+    state
+        .db()
+        .run(move |conn| store::put_sync_status(conn, &stored))
+        .await?;
+    Ok(RunResult::Finished(status))
+}
+
+/// Runs `run` on its own task so a panic can't end the scheduler: a panic
+/// is logged and stored as a `Failed` status ("sync run panicked").
+pub async fn run_guarded<F, Fut>(state: &AppState, apply_anyway: bool, run: F)
+where
+    F: FnOnce(AppState, bool) -> Fut,
+    Fut: std::future::Future<Output = Result<RunResult, StoreError>> + Send + 'static,
+{
+    match tokio::spawn(run(state.clone(), apply_anyway)).await {
+        Ok(Ok(RunResult::Finished(status))) => {
+            tracing::info!(outcome = ?status.outcome, counts = ?status.counts, "directory sync finished");
+        }
+        Ok(Ok(_)) => {}
+        Ok(Err(err)) => tracing::error!("directory sync could not record its status: {err}"),
+        Err(join) => {
+            tracing::error!("directory sync run ended abnormally: {join}");
+            let now = state.now();
+            let status = failed(now, now, "sync run panicked".to_string());
+            if let Err(err) = finish(state, status).await {
+                tracing::error!("directory sync could not record its status: {err}");
+            }
+        }
+    }
+}
+
+/// Runs forever: the first run after `timing.first_delay`, then after each
+/// run one interval (`directory_sync_secs`, read each time), and at once
+/// whenever [`AppState::request_directory_sync`] is called. Does nothing
+/// (status unchanged) while the LDAP source is off.
+pub async fn scheduler(state: AppState, timing: Timing) {
+    let mut wait = timing.first_delay;
+    loop {
+        let apply_anyway = tokio::select! {
+            () = tokio::time::sleep(wait) => false,
+            apply = state.directory_sync_requested() => apply,
+        };
+        run_guarded(&state, apply_anyway, |state, apply| async move {
+            run_once(&state, apply).await
+        })
+        .await;
+        wait = match timing.interval {
+            Some(interval) => interval,
+            None => state
+                .db()
+                .run(|conn| store::get_settings(conn))
+                .await
+                .map(|s| Duration::from_secs(u64::try_from(s.directory_sync_secs).unwrap_or(3600)))
+                .unwrap_or(Duration::from_secs(3600)),
+        };
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    fn row(id: &str, state: Option<DirectoryState>) -> DirectoryUserRow {
+        DirectoryUserRow {
+            id: Uuid::new_v4(),
+            username: id.into(),
+            directory_id: id.into(),
+            disabled: false,
+            disabled_by: None,
+            is_admin: false,
+            admin_from_directory: false,
+            directory_state: state,
+        }
+    }
+
+    #[test]
+    fn the_brake_needs_three_and_more_than_ten_percent() {
+        assert!(!brake_trips(2, 5, false), "fewer than 3");
+        assert!(brake_trips(3, 10, false));
+        assert!(!brake_trips(3, 30, false), "exactly 10% is not more");
+        assert!(brake_trips(4, 30, false));
+        assert!(!brake_trips(3, 10, true), "apply anyway");
+        assert!(!brake_trips(0, 0, false));
+    }
+
+    fn found(id: &str, disabled: bool) -> (String, DirectoryUser) {
+        (
+            id.to_string(),
+            DirectoryUser {
+                directory_id: id.into(),
+                dn: format!("cn={id}"),
+                username: id.into(),
+                disabled,
+                groups: vec![],
+            },
+        )
+    }
+
+    #[test]
+    fn only_users_that_would_newly_change_count() {
+        let settings = LdapSettings::preset_defaults(halo_server_ldap::Preset::ActiveDirectory);
+        let mut already_disabled = row("e", Some(DirectoryState::Disabled));
+        already_disabled.disabled = true;
+        let users = vec![
+            row("a", Some(DirectoryState::Active)),
+            row("b", Some(DirectoryState::Gone)),
+            row("c", None),
+            row("d", Some(DirectoryState::Active)),
+            already_disabled,
+            row("f", Some(DirectoryState::Active)),
+        ];
+        let found: HashMap<_, _> = [found("d", true), found("e", true), found("f", false)].into();
+        // a and c missing and not yet gone; b already gone; d newly
+        // disabled; e already disabled; f fine.
+        assert_eq!(newly_affected(&users, &found, &settings), (2, 1));
+    }
+
+    #[test]
+    fn the_warning_names_the_last_admin() {
+        assert!(last_admin_warning(1).starts_with("Kept the last enabled admin"));
+    }
+
+    #[test]
+    fn production_timing_is_a_minute_then_the_setting() {
+        let t = Timing::production();
+        assert_eq!(t.first_delay, Duration::from_secs(60));
+        assert!(t.interval.is_none());
+    }
+}
diff --git a/crates/server/src/lib.rs b/crates/server/src/lib.rs
index cb0cbc083c5ff24da3a92ef41c0b6637d4752795..413ebe4d83e1d8b284394889aee6f245211ce669 100644
--- a/crates/server/src/lib.rs
+++ b/crates/server/src/lib.rs
@@ -13,8 +13,10 @@ pub mod clock;
 pub mod config;
 pub mod db;
 pub mod directory_check;
+pub mod directory_sync;
 mod error;
 pub mod hub;
+pub mod rules;
 pub mod serve;
 pub mod signin;
 pub mod state;
diff --git a/crates/server/src/rules.rs b/crates/server/src/rules.rs
new file mode 100644
index 0000000000000000000000000000000000000000..3d5491a10ca67031c9da45b03452a1c069fd0fd1
--- /dev/null
+++ b/crates/server/src/rules.rs
@@ -0,0 +1,22 @@
+//! Group rules and pending grants (spec §5). Task 6 of the LDAP plan fills
+//! this in; until then only the hook the directory sync calls exists.
+
+use rusqlite::Connection;
+
+use crate::StoreError;
+
+/// What [`recompute_all`] changed.
+#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
+pub struct SyncRulesEffect {
+    /// Pending grants outstanding across all vaults afterwards.
+    pub pending: u32,
+    /// Rule-managed members cut off (§5.5).
+    pub removed: u32,
+}
+
+/// Recomputes pending grants and rule-managed removals for every vault
+/// with rules. Called by the directory sync inside its write transaction,
+/// after every user was applied. A stub for now: does nothing.
+pub fn recompute_all(_conn: &Connection, _now: i64) -> Result<SyncRulesEffect, StoreError> {
+    Ok(SyncRulesEffect::default())
+}
diff --git a/crates/server/src/serve.rs b/crates/server/src/serve.rs
index 9ad85e34689380496c8464315ba8f8c65681bd7e..85a4fe745cfcc75da4d48119b9b42efa7c9ab6db 100644
--- a/crates/server/src/serve.rs
+++ b/crates/server/src/serve.rs
@@ -13,7 +13,8 @@ use crate::admin::{self, AdminError};
 use crate::api::stream::PING_INTERVAL;
 use crate::state::ServerParts;
 use crate::{
-    api, backup, tls, AppState, Config, ConfigError, DataDir, Db, StoreError, SystemClock,
+    api, backup, directory_sync, tls, AppState, Config, ConfigError, DataDir, Db, StoreError,
+    SystemClock,
 };
 
 #[derive(Debug, thiserror::Error)]
@@ -151,6 +152,10 @@ pub async fn run(
         tracing::warn!("No admin yet. Create one at {}", link.url);
     }
     let backups = tokio::spawn(backup::nightly(state.clone()));
+    let sync = tokio::spawn(directory_sync::scheduler(
+        state.clone(),
+        directory_sync::Timing::production(),
+    ));
     let config = state.config().clone();
     let listener = TcpListener::bind(config.listen)
         .await
@@ -179,6 +184,7 @@ pub async fn run(
         }
     };
     backups.abort();
+    sync.abort();
     Ok(result?)
 }
 
diff --git a/crates/server/src/state.rs b/crates/server/src/state.rs
index e56d0021ba7a333f633a5dfd7a57f66b382bfaa0..853e573ea0ebd0580e12b0ede554355a7b237af6 100644
--- a/crates/server/src/state.rs
+++ b/crates/server/src/state.rs
@@ -6,7 +6,8 @@ use std::time::Duration;
 use halo_server_api::{SignOutReason, StreamEvent};
 use halo_server_auth::{AuthError, Local, PasswordHasher, PasswordParams};
 use halo_server_ldap::Directory;
-use tokio::sync::Semaphore;
+use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
+use tokio::sync::{Mutex, Notify, Semaphore};
 
 use crate::signin::SignInGate;
 use uuid::Uuid;
@@ -48,6 +49,15 @@ struct Inner {
     min_staged_bytes: u64,
     /// The directory client (R9): `None` while the LDAP source is off.
     directory: RwLock<Option<Directory>>,
+    /// Bumped by every [`AppState::set_directory`]: a sync run that started
+    /// under an older one is stale.
+    directory_generation: AtomicU64,
+    /// Held for the whole of a directory sync run: runs never overlap.
+    sync_guard: Mutex<()>,
+    /// "Sync now": wakes the sync scheduler.
+    sync_request: Notify,
+    /// Set by a request that asks to apply a paused run anyway.
+    sync_apply_anyway: AtomicBool,
 }
 
 impl AppState {
@@ -68,6 +78,10 @@ impl AppState {
                 ping_interval: parts.ping_interval,
                 min_staged_bytes: parts.min_staged_bytes,
                 directory: RwLock::new(None),
+                directory_generation: AtomicU64::new(0),
+                sync_guard: Mutex::new(()),
+                sync_request: Notify::new(),
+                sync_apply_anyway: AtomicBool::new(false),
             }),
         })
     }
@@ -135,8 +149,16 @@ impl AppState {
         }
     }
 
+    /// Counts the directory client replacements (settings saves, reloads).
+    pub fn directory_generation(&self) -> u64 {
+        self.inner.directory_generation.load(Ordering::SeqCst)
+    }
+
     /// Replaces the directory client (`None` turns the LDAP source off).
     pub fn set_directory(&self, directory: Option<Directory>) {
+        self.inner
+            .directory_generation
+            .fetch_add(1, Ordering::SeqCst);
         match self.inner.directory.write() {
             Ok(mut guard) => *guard = directory,
             Err(poisoned) => *poisoned.into_inner() = directory,
@@ -168,6 +190,29 @@ impl AppState {
         Ok(())
     }
 
+    /// Asks the directory sync task to run now (the LDAP page's "Sync now",
+    /// or "Apply anyway" with `apply_anyway`, which skips the safety brake).
+    /// Requests made while a run is in progress or before the task waits are
+    /// remembered and run next.
+    pub fn request_directory_sync(&self, apply_anyway: bool) {
+        if apply_anyway {
+            self.inner.sync_apply_anyway.store(true, Ordering::SeqCst);
+        }
+        self.inner.sync_request.notify_one();
+    }
+
+    /// Resolves when a sync was requested; the value is whether it asks to
+    /// apply anyway. Used by the sync scheduler.
+    pub(crate) async fn directory_sync_requested(&self) -> bool {
+        self.inner.sync_request.notified().await;
+        self.inner.sync_apply_anyway.swap(false, Ordering::SeqCst)
+    }
+
+    /// The guard a sync run holds while it runs.
+    pub(crate) fn directory_sync_guard(&self) -> &Mutex<()> {
+        &self.inner.sync_guard
+    }
+
     /// Sign-in attempts in flight (see [`crate::signin`]).
     pub fn sign_in_gate(&self) -> &Arc<SignInGate> {
         &self.inner.sign_in_gate
diff --git a/crates/server/src/store/users.rs b/crates/server/src/store/users.rs
index 78d29d4ad7ee3d35a0f3807dc66922a4e583c3d6..f0b0feaf447cebbe8b1c54474c46020402bbf5c2 100644
--- a/crates/server/src/store/users.rs
+++ b/crates/server/src/store/users.rs
@@ -278,17 +278,20 @@ pub struct DirectoryUserRow {
     pub disabled_by: Option<DisabledBy>,
     pub is_admin: bool,
     pub admin_from_directory: bool,
+    pub directory_state: Option<DirectoryState>,
 }
 
 /// Every user with `source = ldap`, by username.
 pub fn directory_users(conn: &Connection) -> Result<Vec<DirectoryUserRow>, StoreError> {
     let mut stmt = conn.prepare(
-        "SELECT id, username, directory_id, disabled, disabled_by, is_admin, admin_from_directory
+        "SELECT id, username, directory_id, disabled, disabled_by, is_admin, admin_from_directory,
+                directory_state
          FROM users WHERE source = 'ldap' AND directory_id IS NOT NULL
          ORDER BY username COLLATE NOCASE",
     )?;
     let rows = stmt.query_map([], |row| {
         let disabled_by: Option<String> = row.get(4)?;
+        let state: Option<String> = row.get(7)?;
         Ok(DirectoryUserRow {
             id: row.get(0)?,
             username: row.get(1)?,
@@ -297,6 +300,7 @@ pub fn directory_users(conn: &Connection) -> Result<Vec<DirectoryUserRow>, Store
             disabled_by: disabled_by.as_deref().and_then(DisabledBy::parse),
             is_admin: row.get(5)?,
             admin_from_directory: row.get(6)?,
+            directory_state: state.as_deref().and_then(DirectoryState::parse),
         })
     })?;
     Ok(rows.collect::<Result<_, _>>()?)
diff --git a/crates/server/tests/api_directory_sync.rs b/crates/server/tests/api_directory_sync.rs
new file mode 100644
index 0000000000000000000000000000000000000000..37236e4c784305f120f5adfd89e62c9e1ea484de
--- /dev/null
+++ b/crates/server/tests/api_directory_sync.rs
@@ -0,0 +1,471 @@
+//! The directory sync task (spec §4.4), against `halo-ldap-testserver`.
+
+mod common;
+
+use std::time::Duration;
+
+use common::client;
+use common::shared::{next_event, open_stream};
+use halo_ldap_testserver::{
+    Directory as TestDir, LdapTestServer, Profile, SEED_PASSWORD, SERVICE_PASSWORD,
+};
+use halo_server::directory_sync::{self, RunResult, Timing};
+use halo_server::store::SyncCounts;
+use halo_server::store::{self, DirectoryState, SyncOutcome, SyncStatus};
+use halo_server::testing::TestServer;
+use halo_server_api::{DeviceInfo, SignInRequest, SignInResponse, SignOutReason, StreamEvent};
+use halo_server_ldap::{LdapSettings, Preset};
+
+struct Env {
+    server: TestServer,
+    ldap: LdapTestServer,
+    dir: TestDir,
+}
+
+async fn env(tweak: impl FnOnce(&mut LdapSettings, &TestDir)) -> Env {
+    let server = TestServer::start().await;
+    let dir = TestDir::seeded(Profile::ActiveDirectory);
+    let ldap = LdapTestServer::start(dir.clone()).await.unwrap();
+    let mut s = LdapSettings::preset_defaults(Preset::ActiveDirectory);
+    s.enabled = true;
+    s.urls = vec![ldap.url()];
+    s.allow_unencrypted = true;
+    s.bind_dn = dir.service_dn();
+    s.bind_password = SERVICE_PASSWORD.to_string();
+    s.user_base = format!("ou=people,{}", dir.base_dn());
+    s.group_base = format!("ou=groups,{}", dir.base_dn());
+    s.require_totp = false;
+    tweak(&mut s, &dir);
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
+async fn sign_in(server: &TestServer, username: &str) -> SignInResponse {
+    let resp = client()
+        .post(server.api("/auth/signin"))
+        .json(&SignInRequest {
+            username: username.into(),
+            password: SEED_PASSWORD.into(),
+            totp: String::new(),
+            device: DeviceInfo {
+                name: "Test Mac".into(),
+                platform: "macOS".into(),
+            },
+        })
+        .send()
+        .await
+        .unwrap();
+    assert_eq!(resp.status(), reqwest::StatusCode::OK);
+    resp.json().await.unwrap()
+}
+
+async fn user_named(server: &TestServer, name: &str) -> store::User {
+    let name = name.to_string();
+    server
+        .state
+        .db()
+        .run(move |conn| store::find_user_by_name(conn, &name))
+        .await
+        .unwrap()
+        .unwrap()
+}
+
+async fn status(server: &TestServer) -> Option<SyncStatus> {
+    server
+        .state
+        .db()
+        .run(|conn| store::get_sync_status(conn))
+        .await
+        .unwrap()
+}
+
+async fn sync(server: &TestServer, apply_anyway: bool) -> SyncStatus {
+    match directory_sync::run_once(&server.state, apply_anyway)
+        .await
+        .unwrap()
+    {
+        RunResult::Finished(status) => status,
+        other => panic!("expected a finished run, got {other:?}"),
+    }
+}
+
+/// Polls until `done` holds (the scheduler runs on its own task).
+async fn eventually<F: std::future::Future<Output = bool>>(mut done: impl FnMut() -> F) {
+    for _ in 0..200 {
+        if done().await {
+            return;
+        }
+        tokio::time::sleep(Duration::from_millis(25)).await;
+    }
+    panic!("condition not reached");
+}
+
+#[tokio::test]
+async fn a_sync_finds_every_outcome_and_stores_counts() {
+    let e = env(|_, _| {}).await;
+    for name in ["dana", "eli", "fay"] {
+        sign_in(&e.server, name).await;
+    }
+    // dana disabled, eli deleted (1 of 3 gone: under the brake), fay fine.
+    e.dir.set_disabled("dana", true);
+    e.dir.delete_user("eli");
+    let st = sync(&e.server, false).await;
+    assert_eq!(st.outcome, SyncOutcome::Ok);
+    assert_eq!(st.counts.checked, 3);
+    assert_eq!(st.counts.disabled, 2);
+    assert_eq!(st.counts.gone, 1);
+    assert_eq!(st.error, None);
+    assert_eq!(status(&e.server).await, Some(st));
+    let dana = user_named(&e.server, "dana").await;
+    assert!(dana.disabled);
+    assert_eq!(dana.directory_state, Some(DirectoryState::Disabled));
+    let eli = user_named(&e.server, "eli").await;
+    assert!(eli.disabled);
+    assert_eq!(eli.directory_state, Some(DirectoryState::Gone));
+    assert!(!user_named(&e.server, "fay").await.disabled);
+}
+
+#[tokio::test]
+async fn disabling_signs_streams_out_and_revokes_devices() {
+    let e = env(|_, _| {}).await;
+    let session = sign_in(&e.server, "dana").await;
+    let mut stream = open_stream(&e.server, &session).await;
+    e.dir.set_disabled("dana", true);
+    sync(&e.server, false).await;
+    assert_eq!(
+        next_event(&mut stream).await,
+        Some(StreamEvent::SignedOut {
+            signed_out: SignOutReason::Disabled
+        })
+    );
+}
+
+#[tokio::test]
+async fn re_enable_only_undoes_a_directory_disable() {
+    let e = env(|_, _| {}).await;
+    sign_in(&e.server, "dana").await;
+    sign_in(&e.server, "eli").await;
+    let eli_id = user_named(&e.server, "eli").await.id;
+    e.dir.set_disabled("dana", true);
+    sync(&e.server, false).await;
+    // An admin disables eli by hand.
+    e.server
+        .state
+        .db()
+        .run(move |conn| store::set_user_disabled(conn, eli_id, true, store::DisabledBy::Admin))
+        .await
+        .unwrap();
+    e.dir.set_disabled("dana", false);
+    let st = sync(&e.server, false).await;
+    assert_eq!(st.counts.enabled, 1);
+    assert!(!user_named(&e.server, "dana").await.disabled);
+    let eli = user_named(&e.server, "eli").await;
+    assert!(eli.disabled);
+    assert_eq!(eli.disabled_by, Some(store::DisabledBy::Admin));
+}
+
+#[tokio::test]
+async fn admin_group_membership_is_followed_both_ways() {
+    let e = env(|s, d| {
+        s.admin_group = Some(format!("cn=halo-admins,ou=groups,{}", d.base_dn()));
+    })
+    .await;
+    e.server.add_admin("root", "password-1").await;
+    sign_in(&e.server, "dana").await;
+    let dana_dn = e.dir.user("dana").unwrap().dn;
+    e.dir.add_member("halo-admins", &dana_dn);
+    sync(&e.server, false).await;
+    let dana = user_named(&e.server, "dana").await;
+    assert!(dana.is_admin && dana.admin_from_directory);
+    e.dir.remove_member("halo-admins", &dana_dn);
+    sync(&e.server, false).await;
+    assert!(!user_named(&e.server, "dana").await.is_admin);
+}
+
+#[tokio::test]
+async fn the_last_admin_is_kept_with_a_warning_in_the_status() {
+    let e = env(|s, d| {
+        s.admin_group = Some(format!("cn=halo-admins,ou=groups,{}", d.base_dn()));
+    })
+    .await;
+    // fay is in the admin group, so she signs in as the only admin.
+    sign_in(&e.server, "fay").await;
+    sync(&e.server, false).await;
+    assert!(user_named(&e.server, "fay").await.is_admin);
+    let fay_dn = e.dir.user("fay").unwrap().dn;
+    e.dir.remove_member("halo-admins", &fay_dn);
+    e.dir.set_disabled("fay", true);
+    let st = sync(&e.server, false).await;
+    assert_eq!(st.outcome, SyncOutcome::Ok);
+    let warning = st.error.expect("a warning");
+    assert!(warning.contains("last enabled admin"), "{warning}");
+    let fay = user_named(&e.server, "fay").await;
+    assert!(fay.is_admin && !fay.disabled);
+}
+
+#[tokio::test]
+async fn the_brake_pauses_and_apply_anyway_applies() {
+    let e = env(|_, _| {}).await;
+    for name in ["dana", "eli", "fay"] {
+        sign_in(&e.server, name).await;
+    }
+    for name in ["dana", "eli", "fay"] {
+        e.dir.delete_user(name);
+    }
+    let st = sync(&e.server, false).await;
+    assert_eq!(st.outcome, SyncOutcome::Paused);
+    assert_eq!(st.paused_gone, Some(3));
+    for name in ["dana", "eli", "fay"] {
+        let u = user_named(&e.server, name).await;
+        assert!(!u.disabled, "{name} untouched while paused");
+    }
+    // "Keep paused" is just not applying: another normal run pauses again.
+    assert_eq!(sync(&e.server, false).await.outcome, SyncOutcome::Paused);
+    let st = sync(&e.server, true).await;
+    assert_eq!(st.outcome, SyncOutcome::Ok);
+    assert_eq!(st.counts.gone, 3);
+    assert_eq!(st.paused_gone, None);
+    for name in ["dana", "eli", "fay"] {
+        let u = user_named(&e.server, name).await;
+        assert!(u.disabled);
+        assert_eq!(u.directory_state, Some(DirectoryState::Gone));
+    }
+    // Already-gone users no longer count towards the brake.
+    assert_eq!(sync(&e.server, false).await.outcome, SyncOutcome::Ok);
+}
+
+#[tokio::test]
+async fn a_directory_error_applies_nothing() {
+    let e = env(|_, _| {}).await;
+    sign_in(&e.server, "dana").await;
+    sign_in(&e.server, "eli").await;
+    e.dir.set_disabled("dana", true);
+    e.dir.delete_user("eli");
+    e.ldap.set_unreachable(true);
+    let st = sync(&e.server, false).await;
+    assert_eq!(st.outcome, SyncOutcome::Failed);
+    assert!(st.error.is_some());
+    assert_eq!(st.counts, Default::default());
+    for name in ["dana", "eli"] {
+        let u = user_named(&e.server, name).await;
+        assert!(!u.disabled, "{name}");
+        assert_eq!(u.directory_state, Some(DirectoryState::Active));
+    }
+    e.ldap.set_unreachable(false);
+    assert_eq!(sync(&e.server, false).await.outcome, SyncOutcome::Ok);
+    assert!(user_named(&e.server, "dana").await.disabled);
+}
+
+#[tokio::test]
+async fn a_run_over_its_time_limit_is_abandoned() {
+    let e = env(|_, _| {}).await;
+    sign_in(&e.server, "dana").await;
+    e.dir.set_disabled("dana", true);
+    let result = directory_sync::run_with_timeout(&e.server.state, false, Duration::ZERO)
+        .await
+        .unwrap();
+    let RunResult::Finished(st) = result else {
+        panic!("{result:?}")
+    };
+    assert_eq!(st.outcome, SyncOutcome::Failed);
+    assert!(st.error.unwrap().contains("abandoned"));
+    assert!(!user_named(&e.server, "dana").await.disabled);
+}
+
+#[tokio::test]
+async fn runs_never_overlap() {
+    let e = env(|_, _| {}).await;
+    sign_in(&e.server, "dana").await;
+    let (a, b) = tokio::join!(
+        directory_sync::run_once(&e.server.state, false),
+        directory_sync::run_once(&e.server.state, false),
+    );
+    let (a, b) = (a.unwrap(), b.unwrap());
+    assert!(matches!(a, RunResult::Finished(_)), "{a:?}");
+    assert_eq!(b, RunResult::AlreadyRunning);
+}
+
+#[tokio::test]
+async fn nothing_runs_without_a_directory() {
+    let e = env(|s, _| s.enabled = false).await;
+    assert_eq!(
+        directory_sync::run_once(&e.server.state, false)
+            .await
+            .unwrap(),
+        RunResult::NoDirectory
+    );
+    assert_eq!(status(&e.server).await, None);
+}
+
+#[tokio::test]
+async fn the_scheduler_runs_first_then_on_request_and_apply_anyway() {
+    let e = env(|_, _| {}).await;
+    for name in ["dana", "eli", "fay"] {
+        sign_in(&e.server, name).await;
+    }
+    let task = tokio::spawn(directory_sync::scheduler(
+        e.server.state.clone(),
+        Timing {
+            first_delay: Duration::from_millis(50),
+            interval: Some(Duration::from_secs(3600)),
+        },
+    ));
+    eventually(|| async { status(&e.server).await.is_some() }).await;
+    assert_eq!(status(&e.server).await.unwrap().outcome, SyncOutcome::Ok);
+
+    // Sync now picks up a change long before the interval.
+    e.dir.set_disabled("dana", true);
+    e.server.state.request_directory_sync(false);
+    eventually(|| async { user_named(&e.server, "dana").await.disabled }).await;
+
+    // A brake pause, then "Apply anyway".
+    for name in ["eli", "fay"] {
+        e.dir.delete_user(name);
+    }
+    e.dir.delete_user("dana");
+    e.server.state.request_directory_sync(false);
+    eventually(|| async {
+        status(&e.server).await.map(|s| s.outcome) == Some(SyncOutcome::Paused)
+    })
+    .await;
+    assert!(!user_named(&e.server, "eli").await.disabled);
+    e.server.state.request_directory_sync(true);
+    eventually(|| async { user_named(&e.server, "eli").await.disabled }).await;
+    assert_eq!(status(&e.server).await.unwrap().outcome, SyncOutcome::Ok);
+    task.abort();
+}
+
+#[tokio::test]
+async fn the_scheduler_leaves_the_status_alone_while_the_source_is_off() {
+    let e = env(|s, _| s.enabled = false).await;
+    let task = tokio::spawn(directory_sync::scheduler(
+        e.server.state.clone(),
+        Timing {
+            first_delay: Duration::from_millis(20),
+            interval: Some(Duration::from_millis(20)),
+        },
+    ));
+    e.server.state.request_directory_sync(false);
+    tokio::time::sleep(Duration::from_millis(200)).await;
+    assert_eq!(status(&e.server).await, None);
+    assert_eq!(
+        directory_sync::run_once(&e.server.state, false)
+            .await
+            .unwrap(),
+        RunResult::NoDirectory
+    );
+    task.abort();
+}
+
+#[tokio::test]
+async fn a_panicking_run_is_recorded_and_the_caller_survives() {
+    let e = env(|_, _| {}).await;
+    directory_sync::run_guarded(&e.server.state, false, |_, _| async move {
+        if true {
+            panic!("boom");
+        }
+        Ok(RunResult::NoDirectory)
+    })
+    .await;
+    let st = status(&e.server).await.expect("a status");
+    assert_eq!(st.outcome, SyncOutcome::Failed);
+    assert_eq!(st.error.as_deref(), Some("sync run panicked"));
+    // The guard is free again.
+    assert_eq!(sync(&e.server, false).await.outcome, SyncOutcome::Ok);
+}
+
+#[tokio::test]
+async fn settings_reloaded_mid_run_discard_the_run() {
+    let e = env(|_, _| {}).await;
+    sign_in(&e.server, "dana").await;
+    e.dir.set_disabled("dana", true);
+    let mut s = store_settings(&e.server).await;
+    s.required_group = None;
+    let result =
+        directory_sync::run_hooked(&e.server.state, false, directory_sync::RUN_TIMEOUT, async {
+            save(&e.server, &s).await
+        })
+        .await
+        .unwrap();
+    assert_eq!(result, RunResult::Discarded);
+    assert_eq!(status(&e.server).await, None);
+    assert!(!user_named(&e.server, "dana").await.disabled);
+    // The next run, under the new settings, applies.
+    assert_eq!(sync(&e.server, false).await.outcome, SyncOutcome::Ok);
+    assert!(user_named(&e.server, "dana").await.disabled);
+}
+
+async fn store_settings(server: &TestServer) -> LdapSettings {
+    server
+        .state
+        .db()
+        .run(|conn| store::get_ldap_settings(conn))
+        .await
+        .unwrap()
+        .unwrap()
+}
+
+#[tokio::test]
+async fn a_user_deleted_mid_run_is_skipped_and_the_others_applied() {
+    let e = env(|_, _| {}).await;
+    sign_in(&e.server, "dana").await;
+    sign_in(&e.server, "eli").await;
+    let eli = user_named(&e.server, "eli").await.id;
+    e.dir.set_disabled("dana", true);
+    let result =
+        directory_sync::run_hooked(&e.server.state, false, directory_sync::RUN_TIMEOUT, async {
+            e.server
+                .state
+                .db()
+                .run(move |conn| store::delete_user(conn, eli))
+                .await
+                .unwrap();
+        })
+        .await
+        .unwrap();
+    let RunResult::Finished(st) = result else {
+        panic!("{result:?}")
+    };
+    assert_eq!(st.outcome, SyncOutcome::Ok);
+    assert_eq!(st.counts.checked, 1);
+    assert_eq!(st.counts.disabled, 1);
+    assert!(user_named(&e.server, "dana").await.disabled);
+}
+
+#[tokio::test]
+async fn a_wrong_required_group_is_braked_like_a_wrong_user_base() {
+    let e = env(|_, _| {}).await;
+    for name in ["dana", "eli", "fay"] {
+        sign_in(&e.server, name).await;
+    }
+    let mut s = store_settings(&e.server).await;
+    s.required_group = Some(format!("cn=no-such-group,ou=groups,{}", e.dir.base_dn()));
+    save(&e.server, &s).await;
+    let st = sync(&e.server, false).await;
+    assert_eq!(st.outcome, SyncOutcome::Paused);
+    assert_eq!(st.paused_gone, Some(0));
+    assert_eq!(st.counts.disabled, 3);
+    let message = st.error.unwrap();
+    assert!(
+        message.contains("0 gone") && message.contains("3 disabled"),
+        "{message}"
+    );
+    for name in ["dana", "eli", "fay"] {
+        assert!(!user_named(&e.server, name).await.disabled, "{name}");
+    }
+    let st = sync(&e.server, true).await;
+    assert_eq!(st.outcome, SyncOutcome::Ok);
+    assert_eq!(st.counts.disabled, 3);
+    let _: SyncCounts = st.counts;
+}
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
feat(server): sync directory accounts in the background

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````

### Task 6: feat(server): accept group rules and keep pending grants for Managers

**Draft commit:** `61df1bf` (the tree this task must reproduce outside `docs/`).

**Files:**
- Modify `crates/server/src/admin.rs`
- Modify `crates/server/src/api/auth.rs`
- Create `crates/server/src/api/directory.rs`
- Modify `crates/server/src/api/members.rs`
- Modify `crates/server/src/api/mod.rs`
- Modify `crates/server/src/api/rotations.rs`
- Modify `crates/server/src/db.rs`
- Modify `crates/server/src/directory_check.rs`
- Modify `crates/server/src/directory_sync.rs`
- Modify `crates/server/src/rules.rs`
- Modify `crates/server/src/signin.rs`
- Modify `crates/server/src/state.rs`
- Modify `crates/server/src/store/directory.rs`
- Modify `crates/server/src/store/members.rs`
- Modify `crates/server/src/store/mod.rs`
- Modify `crates/server/src/store/vaults.rs`
- Create `crates/server/tests/api_rules.rs`
- Modify `crates/server/tests/common/shared.rs`

**Interfaces:**
- Produces: `rules::{recompute, recompute_all, admin_delete_rule, fulfilment_allowed}`, `RecomputeEffect`, `SyncRulesEffect::announce`; `GET /directory/groups`, `GET /vaults/{v}/rules`, `GET /vaults/{v}/pending-grants`; migration v5 (`rule_exclusions`) and its store functions; `AppState::pending_grants_changed`.
- `POST /vaults/{v}/log` accepts rule entries and rule-granted memberships (replacing Plan L1's interim refusal).

**Tests:** Rule entries through the API with signed entries; pending grants only for eligible users; several rules; fulfilment exactly as the rules say; leaving a group departs a rule-managed member and the rotation removes her; scope and role narrowing; manual, self and admin removals stick until the user leaves and re-joins; admin rule deletion; groups search; departed members can't read rules or pending grants; admin disable, enable and delete; recompute at refresh and after rotation.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/server/src/admin.rs b/crates/server/src/admin.rs
index d54069c24bed4ec039349aade7b7a8b6650bc71e..588e3b1e16776468c427944b69162375146eed58 100644
--- a/crates/server/src/admin.rs
+++ b/crates/server/src/admin.rs
@@ -295,7 +295,8 @@ pub async fn set_disabled(
     user_id: Uuid,
     disabled: bool,
 ) -> Result<(), AdminError> {
-    db(state, move |conn| {
+    let now = state.now();
+    let rules = db(state, move |conn| {
         let tx = write_tx(conn)?;
         let user = require_user(&tx, user_id)?;
         if disabled {
@@ -305,10 +306,13 @@ pub async fn set_disabled(
         if disabled {
             store::delete_admin_sessions_for(&tx, user_id)?;
         }
+        // Only enabled users are offered pending grants.
+        let rules = crate::rules::recompute_all(&tx, now)?;
         tx.commit()?;
-        Ok(())
+        Ok::<_, AdminError>(rules)
     })
     .await?;
+    rules.announce(state);
     if disabled {
         state.user_signed_out(user_id, SignOutReason::Disabled);
     }
@@ -378,6 +382,8 @@ fn remove_in_tx(
         return Err(AdminError::LastManager);
     }
     store::mark_admin_removed(conn, vault_id, user_id, now)?;
+    // An administrator's removal sticks while rules would bring them back.
+    store::add_exclusion(conn, vault_id, user_id, now)?;
     store::delete_overlays(conn, vault_id, user_id)?;
     store::set_rotation_due(conn, vault_id, now)?;
     Ok(others.iter().map(|m| m.user_id).collect())
@@ -417,7 +423,7 @@ pub async fn delete_user(
     vaults: VaultDisposition,
 ) -> Result<(), AdminError> {
     let now = state.now();
-    let (gone, removed) = db(state, move |conn| {
+    let (gone, removed, rules) = db(state, move |conn| {
         let tx = write_tx(conn)?;
         let user = require_user(&tx, user_id)?;
         guard_last_admin(&tx, &user)?;
@@ -438,11 +444,13 @@ pub async fn delete_user(
             }
         }
         store::delete_user(&tx, user_id)?;
+        let rules = crate::rules::recompute_all(&tx, now)?;
         tx.commit()?;
         tracing::info!(user = %user.username, ?vaults, "user deleted");
-        Ok::<_, AdminError>((gone, removed))
+        Ok::<_, AdminError>((gone, removed, rules))
     })
     .await?;
+    rules.announce(state);
     state.user_signed_out(user_id, SignOutReason::Deleted);
     for (vault, members) in gone {
         state.vault_gone(vault, &members);
diff --git a/crates/server/src/api/auth.rs b/crates/server/src/api/auth.rs
index 22f397e3cadf295a26cd753eeaae549ec39574e6..a9a714882b7eb08430a3ebc7a6085d299ddd1990 100644
--- a/crates/server/src/api/auth.rs
+++ b/crates/server/src/api/auth.rs
@@ -626,18 +626,25 @@ pub async fn put_keypair(
         wrapped_by_recovery: pair.wrapped_by_recovery.into_bytes(),
         updated_at: now,
     };
-    let inserted = state
+    let (inserted, rules) = state
         .db()
-        .run(move |conn| -> Result<bool, StoreError> {
+        .run(move |conn| -> Result<_, StoreError> {
             let tx = immediate(conn)?;
             let inserted = store::insert_key_pair(&tx, auth.user_id, &stored, now)?;
+            let mut rules = crate::rules::SyncRulesEffect::default();
             if inserted {
                 store::set_passphrase_at(&tx, auth.device_id, now)?;
+                // A directory user with a key pair can now get pending grants.
+                // Only a user in some directory group can be affected.
+                if !store::user_groups(&tx, auth.user_id)?.is_empty() {
+                    rules = crate::rules::recompute_all(&tx, now)?;
+                }
             }
             tx.commit()?;
-            Ok(inserted)
+            Ok((inserted, rules))
         })
         .await?;
+    rules.announce(&state);
     if inserted {
         Ok(StatusCode::CREATED)
     } else {
diff --git a/crates/server/src/api/directory.rs b/crates/server/src/api/directory.rs
new file mode 100644
index 0000000000000000000000000000000000000000..761a19ac9e895f671f91484353e50f0474be8243
--- /dev/null
+++ b/crates/server/src/api/directory.rs
@@ -0,0 +1,145 @@
+//! `GET /directory/groups`, `GET /vaults/{v}/rules` and
+//! `GET /vaults/{v}/pending-grants` (spec §5, §5.7): the data a Manager's app
+//! needs to edit group rules and fulfil pending grants.
+
+use axum::extract::rejection::QueryRejection;
+use axum::extract::{Path, Query, State};
+use axum::Json;
+use halo_server_api as api;
+use halo_server_api::ErrorCode;
+use uuid::Uuid;
+
+use super::auth::DIRECTORY_RETRY_SECS;
+use super::extract::Authed;
+use super::members::{forbidden, role_from_log, scope_from_log};
+use super::vaults::{no_vault, vault_id};
+use super::Failure;
+use crate::store;
+use crate::{AppState, StoreError};
+
+/// Most groups `GET /directory/groups` returns.
+pub const MAX_GROUPS: usize = 50;
+
+/// `GET /directory/groups?q=`: directory groups whose name starts with `q`
+/// (empty lists the first ones), at most [`MAX_GROUPS`]. Only a Manager of at
+/// least one vault may search (403 `forbidden`); 404 `no_directory` without a
+/// directory, 503 `directory_unavailable` when it can't answer.
+pub async fn groups(
+    State(state): State<AppState>,
+    auth: Authed,
+    query: Result<Query<api::GroupsQuery>, QueryRejection>,
+) -> Result<Json<api::GroupsResponse>, Failure> {
+    let Query(query) = query.map_err(|e| Failure::bad_request(e.body_text()))?;
+    let user = auth.user_id;
+    let manager = state
+        .db()
+        .run(move |conn| store::is_manager_anywhere(conn, user))
+        .await?;
+    if !manager {
+        return Err(forbidden(
+            "only a vault manager can search directory groups",
+        ));
+    }
+    let directory = state
+        .directory()
+        .ok_or_else(|| Failure::new(ErrorCode::NoDirectory, "no directory is configured"))?;
+    let found = directory
+        .search_groups(query.q.trim(), MAX_GROUPS)
+        .await
+        .map_err(|err| {
+            tracing::warn!("directory group search failed: {err}");
+            Failure::retry_after(
+                ErrorCode::DirectoryUnavailable,
+                "can't reach the directory; try again later",
+                DIRECTORY_RETRY_SECS,
+            )
+        })?;
+    Ok(Json(api::GroupsResponse {
+        groups: found
+            .into_iter()
+            .take(MAX_GROUPS)
+            .map(|g| api::GroupOut {
+                dn: g.dn,
+                name: g.name,
+            })
+            .collect(),
+    }))
+}
+
+/// `GET /vaults/{v}/rules`: the vault's rules for any member, with the number
+/// of enabled directory users in each group. A rule an administrator deleted
+/// shows `admin_removed: true` until a Manager's app signs its `rule_remove`.
+pub async fn rules(
+    State(state): State<AppState>,
+    auth: Authed,
+    Path(raw): Path<String>,
+) -> Result<Json<api::RulesResponse>, Failure> {
+    let id = vault_id(&raw)?;
+    let response = state
+        .db()
+        .run(move |conn| -> Result<api::RulesResponse, Failure> {
+            let tx = conn.transaction().map_err(StoreError::from)?;
+            if store::grant_for(&tx, id, auth.user_id)?.is_none() {
+                return Err(no_vault());
+            }
+            let mut rules = Vec::new();
+            for rule in store::vault_rules(&tx, id)? {
+                rules.push(api::RuleOut {
+                    rule_id: rule.rule_id,
+                    matching_users: store::count_active_users_in_group(&tx, &rule.group_dn)?,
+                    group_dn: rule.group_dn,
+                    group_name: rule.group_name,
+                    role: role_from_log(rule.role),
+                    scope: scope_from_log(&rule.scope),
+                    admin_removed: rule.admin_removed_at.is_some(),
+                });
+            }
+            Ok(api::RulesResponse { rules })
+        })
+        .await?;
+    Ok(Json(response))
+}
+
+/// `GET /vaults/{v}/pending-grants`: Managers only (403 for another member,
+/// 404 for a non-member). Each entry carries the user's public keys, which
+/// the Manager's app pins before it seals anything.
+pub async fn pending_grants(
+    State(state): State<AppState>,
+    auth: Authed,
+    Path(raw): Path<String>,
+) -> Result<Json<api::PendingGrantsResponse>, Failure> {
+    let id = vault_id(&raw)?;
+    let response = state
+        .db()
+        .run(move |conn| -> Result<api::PendingGrantsResponse, Failure> {
+            let tx = conn.transaction().map_err(StoreError::from)?;
+            let grant = store::grant_for(&tx, id, auth.user_id)?.ok_or_else(no_vault)?;
+            if grant.role != api::Role::Manager {
+                return Err(forbidden("only a manager can see the pending grants"));
+            }
+            let mut pending = Vec::new();
+            for row in store::pending_grants(&tx, id)? {
+                let user: Uuid = row.user_id;
+                let (Some(account), Some(keys)) =
+                    (store::get_user(&tx, user)?, store::get_key_pair(&tx, user)?)
+                else {
+                    continue;
+                };
+                if account.source != api::AccountSource::Ldap || account.disabled {
+                    continue;
+                }
+                pending.push(api::PendingGrantOut {
+                    user_id: user,
+                    username: account.username,
+                    public_x25519: keys.public_x25519.into(),
+                    public_ed25519: keys.public_ed25519.into(),
+                    role: role_from_log(row.role),
+                    scope: scope_from_log(&row.scope),
+                    rule_ids: row.rule_ids,
+                });
+            }
+            Ok(api::PendingGrantsResponse { pending })
+        })
+        .await?;
+    Ok(Json(response))
+}
diff --git a/crates/server/src/api/members.rs b/crates/server/src/api/members.rs
index 20b3963a9898d59ff414661621f9b1c8fae8ee5a..25dab8a98f523fb5938c4220355b86e48557fc4c 100644
--- a/crates/server/src/api/members.rs
+++ b/crates/server/src/api/members.rs
@@ -22,7 +22,7 @@ use super::extract::{ApiJson, Authed};
 use super::vaults::{no_vault, vault_id};
 use super::Failure;
 use crate::store::{self, GrantRow, NewGrant, StoredHead};
-use crate::{AppState, StoreError};
+use crate::{rules, AppState, StoreError};
 
 /// The API role for a log role. The one place the two enums are converted.
 pub(super) fn role_from_log(role: vlog::Role) -> api::Role {
@@ -324,6 +324,8 @@ struct Appended {
     members: Vec<Uuid>,
     /// Whoever lost access.
     gone: Option<Uuid>,
+    /// What recomputing the vault's pending grants changed (spec §5.4).
+    rules: rules::RecomputeEffect,
 }
 
 fn finish(
@@ -334,12 +336,16 @@ fn finish(
     now: i64,
 ) -> Result<Appended, Failure> {
     let head = store::append_log(tx, vault_id, std::slice::from_ref(entry), now)?;
+    // After any append: pending grants follow the log, and members who no
+    // longer match a rule are cut off (which can set `rotation_due`).
+    let rules = rules::recompute(tx, vault_id, now)?;
     let vault = store::get_vault(tx, vault_id)?.ok_or_else(no_vault)?;
     Ok(Appended {
         head,
         rotation_due: vault.rotation_due.is_some(),
         members: store::vault_members(tx, vault_id)?,
         gone,
+        rules,
     })
 }
 
@@ -387,14 +393,30 @@ fn append_entry(
     let Some(mut state) = replay_stored(tx, vault_id)? else {
         return append_genesis(tx, vault_id, vault.owner_id, caller, entry, now);
     };
-    // Group rules arrive with the directory slice; until then the server
-    // accepts only manual entries, as before.
-    if matches!(
-        entry.body(),
-        EntryBody::Add { via_rules, .. } | EntryBody::Change { via_rules, .. }
-            if !via_rules.is_empty()
-    ) {
-        return Err(rules_unsupported());
+    // A fulfilment must be what the server's own rules computation gives
+    // that user (403), before anything is written.
+    if let EntryBody::Add {
+        user,
+        role,
+        scope,
+        via_rules,
+        ..
+    }
+    | EntryBody::Change {
+        user,
+        role,
+        scope,
+        via_rules,
+        ..
+    } = entry.body()
+    {
+        if !via_rules.is_empty()
+            && !rules::fulfilment_allowed(tx, vault_id, *user, *role, scope, via_rules)?
+        {
+            return Err(forbidden(
+                "the rules don't give that user this role and scope",
+            ));
+        }
     }
     let before = match entry.body() {
         EntryBody::Change { user, .. } => state.member(*user).cloned(),
@@ -405,7 +427,11 @@ fn append_entry(
     let mut gone = None;
     match entry.body() {
         EntryBody::Add {
-            user, role, scope, ..
+            user,
+            role,
+            scope,
+            via_rules,
+            ..
         } => {
             if store::get_user(tx, *user)?.is_some_and(|u| u.disabled) {
                 return Err(Failure::bad_request("that user is disabled"));
@@ -416,9 +442,20 @@ fn append_entry(
                 .ok_or_else(|| Failure::bad_request("an add needs that member's sealed keys"))?;
             let new = fresh_grant(*user, *role, scope, state.key_id, state.cak_key_id, grant)?;
             store::insert_grant(tx, vault_id, &new, now)?;
+            // Added by hand (or by the rules): any exclusion is over.
+            store::delete_exclusion(tx, vault_id, *user)?;
+            // After the insert (which leaves the member manual). Replay has
+            // checked the rules are live and give exactly this role and scope.
+            if !via_rules.is_empty() {
+                store::set_via_rules(tx, vault_id, *user, via_rules)?;
+            }
         }
         EntryBody::Change {
-            user, role, scope, ..
+            user,
+            role,
+            scope,
+            via_rules,
+            ..
         } => {
             check_derived_cak(state.cak_key_id, scope)?;
             let held = store::grant_for(tx, vault_id, *user)?.ok_or_else(|| {
@@ -439,11 +476,25 @@ fn append_entry(
                 &scope_from_log(scope),
                 &keys,
             )?;
+            // After the update (which makes the member manual).
+            if !via_rules.is_empty() {
+                store::set_via_rules(tx, vault_id, *user, via_rules)?;
+            }
             if before.is_some_and(|old| old.scope.narrowed_by(scope)) {
                 store::set_rotation_due(tx, vault_id, now)?;
             }
         }
         EntryBody::Remove { user } => {
+            // Removing a live member (or leaving) sticks while rules would
+            // bring them back, and so does an administrator's removal; a
+            // directory-departed member's remove is only the log catching up
+            // (they are offered again).
+            let by_admin = store::list_members(tx, vault_id)?
+                .iter()
+                .any(|m| m.user_id == *user && m.removed_reason == Some(api::RemovedReason::Admin));
+            if by_admin || store::grant_for(tx, vault_id, *user)?.is_some() {
+                store::add_exclusion(tx, vault_id, *user, now)?;
+            }
             store::delete_grant(tx, vault_id, *user)?;
             store::delete_overlays(tx, vault_id, *user)?;
             store::set_rotation_due(tx, vault_id, now)?;
@@ -455,18 +506,15 @@ fn append_entry(
                 "rotations are committed through /rotations",
             ))
         }
-        EntryBody::RuleAdd { .. } | EntryBody::RuleRemove { .. } => return Err(rules_unsupported()),
+        // Mirror the rule (R7); replay has validated the entry.
+        EntryBody::RuleAdd { rule } => store::insert_rule(tx, vault_id, rule, now)?,
+        EntryBody::RuleRemove { rule_id } => {
+            store::remove_rule(tx, vault_id, *rule_id)?;
+        }
     }
     finish(tx, vault_id, entry, gone, now)
 }
 
-fn rules_unsupported() -> Failure {
-    Failure::new(
-        ErrorCode::LogInvalid,
-        "group rules are not supported by this server",
-    )
-}
-
 async fn run_append(
     state: &AppState,
     auth: Authed,
@@ -490,6 +538,7 @@ async fn run_append(
     if let Some(user) = appended.gone {
         state.vault_gone(vault_id, &[user]);
     }
+    appended.rules.announce(state, vault_id, false);
     Ok(StoredHeadAndDue {
         head: appended.head,
         rotation_due: appended.rotation_due,
@@ -501,9 +550,13 @@ struct StoredHeadAndDue {
     rotation_due: bool,
 }
 
-/// `POST /vaults/{v}/log`: a `genesis` (legacy vaults), `add`, `change` or
-/// `remove` signed by the caller, with the subject's sealed keys for an add
-/// or a widening change. 409 `log_conflict` (with `log_head`) when it doesn't
+/// `POST /vaults/{v}/log`: a `genesis` (legacy vaults), `add`, `change`,
+/// `rule_add`, `rule_remove` or `remove` signed by the caller, with the
+/// subject's sealed keys for an add or a widening change. An `add` or
+/// `change` with `via_rules` is accepted like any other (the log checks the
+/// rules); a rule entry is mirrored into `vault_rules`; afterwards the
+/// vault's pending grants are recomputed (spec §5.4) and members matching no
+/// rule are cut off (§5.5). 409 `log_conflict` (with `log_head`) when it doesn't
 /// follow the head, 409 `log_missing` before a genesis, 400 `log_invalid`
 /// when it doesn't replay, 409 `last_manager`, `key_mismatch` and
 /// `rotation_required` as documented on those codes.
diff --git a/crates/server/src/api/mod.rs b/crates/server/src/api/mod.rs
index c1359802ade5545b7d6a525155bf9b6bac5e0328..c42840a0ff131aecdba795ea17449e2a0e49f1fa 100644
--- a/crates/server/src/api/mod.rs
+++ b/crates/server/src/api/mod.rs
@@ -2,6 +2,7 @@
 //! response and the 16 MiB body limit.
 
 mod auth;
+mod directory;
 mod error;
 pub mod extract;
 mod members;
@@ -43,6 +44,12 @@ fn api_routes() -> Router<AppState> {
             get(members::log).post(members::append),
         )
         .route("/vaults/{vault}/members", get(members::members))
+        .route("/vaults/{vault}/rules", get(directory::rules))
+        .route(
+            "/vaults/{vault}/pending-grants",
+            get(directory::pending_grants),
+        )
+        .route("/directory/groups", get(directory::groups))
         .route("/vaults/{vault}/leave", post(members::leave))
         .route("/vaults/{vault}/rotations", post(rotations::start))
         .route(
diff --git a/crates/server/src/api/rotations.rs b/crates/server/src/api/rotations.rs
index 618bfc8b2b332f7e234659bbb5b54e60622c3722..6fc7ca1c7ae3345723f38cd61a68ad67e83677d3 100644
--- a/crates/server/src/api/rotations.rs
+++ b/crates/server/src/api/rotations.rs
@@ -246,6 +246,8 @@ struct Committed {
     /// Everyone who lost access: removed by the entries or by an
     /// administrator.
     departed: Vec<Uuid>,
+    /// What recomputing the pending grants after the rotation changed.
+    rules: crate::rules::RecomputeEffect,
 }
 
 /// The shape a commit's entries must have: any `remove` or `change` entries,
@@ -334,6 +336,12 @@ fn commit_rotation(
         .collect::<Result<Vec<_>, _>>()?;
     check_entry_shape(&entries, rotation.new_key_id)?;
     let mut before = store::vault_members(conn, vault_id)?;
+    let live_before = before.clone();
+    let admin_removed: Vec<Uuid> = store::list_members(conn, vault_id)?
+        .into_iter()
+        .filter(|m| m.removed_reason == Some(api::RemovedReason::Admin))
+        .map(|m| m.user_id)
+        .collect();
     let departed = departed_members(conn, &state)?;
     before.extend(&departed);
     for entry in &entries {
@@ -380,8 +388,16 @@ fn commit_rotation(
         .collect();
     for user in &departed {
         store::delete_overlays(conn, vault_id, *user)?;
+        // A Manager removing a member with live access sticks (like `/log`);
+        // removing one the directory or an administrator already cut off
+        // is only the log catching up.
+        if live_before.contains(user) || admin_removed.contains(user) {
+            store::add_exclusion(conn, vault_id, *user, now)?;
+        }
     }
+    let rules = crate::rules::recompute(conn, vault_id, now)?;
     Ok(Committed {
+        rules,
         key_id: state.key_id,
         head,
         members: state.members.keys().copied().collect(),
@@ -436,6 +452,7 @@ pub async fn commit(
             outcome
         })
         .await?;
+    done.rules.announce(&state, id, false);
     state.vault_gone(id, &done.departed);
     state.members_changed(id, &done.members);
     state.rekeyed(id, done.key_id, &done.members);
diff --git a/crates/server/src/db.rs b/crates/server/src/db.rs
index a4c336f2561d4a0112b317a37625993e6336fdd6..331ebd2fed11d21f4081a6036a6786119f7d0a97 100644
--- a/crates/server/src/db.rs
+++ b/crates/server/src/db.rs
@@ -273,6 +273,15 @@ pub const MIGRATIONS: &[&str] = &[
     ALTER TABLE grants ADD COLUMN via_rules TEXT;
     UPDATE grants SET removed_reason = 'admin' WHERE admin_removed_at IS NOT NULL;
     "#,
+    // v5: a manual removal sticks while the user still matches a rule.
+    r#"
+    CREATE TABLE rule_exclusions (
+        vault_id   BLOB NOT NULL,
+        user_id    BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
+        created_at INTEGER NOT NULL,
+        PRIMARY KEY (vault_id, user_id)
+    );
+    "#,
 ];
 
 /// Opens a connection with the server's pragmas (WAL, foreign keys, busy wait).
@@ -484,6 +493,7 @@ mod tests {
             "staged_records",
             "ldap_sync",
             "pending_grants",
+            "rule_exclusions",
             "throttle",
             "totp_enrolments",
             "user_groups",
diff --git a/crates/server/src/directory_check.rs b/crates/server/src/directory_check.rs
index 04de9c7ea2e2546ce360a00c4c8afcc47c4d7c70..d6e8ebe35170eaf0f80fc69f36e8b1917ff08268 100644
--- a/crates/server/src/directory_check.rs
+++ b/crates/server/src/directory_check.rs
@@ -114,11 +114,24 @@ pub async fn check_user(state: &AppState, user_id: Uuid) -> Result<CheckEffect,
         .db()
         .run(move |conn| -> Result<_, StoreError> {
             let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
+            let groups_before = store::user_groups(&tx, user_id)?;
             let effect = apply_found(&tx, user_id, found.as_ref(), &settings, now)?;
+            // Pending grants and cut-offs follow a change of groups or of
+            // whether the account is enabled; otherwise nothing moved.
+            let moved = effect.disabled_now
+                || effect.enabled_now
+                || groups_before != store::user_groups(&tx, user_id)?;
+            let rules = if moved {
+                crate::rules::recompute_all(&tx, now)?
+            } else {
+                crate::rules::SyncRulesEffect::default()
+            };
             tx.commit()?;
-            Ok(effect)
+            Ok((effect, rules))
         })
         .await?;
+    let (effect, rules) = effect;
+    rules.announce(state);
     if effect.disabled_now {
         state.user_signed_out(user_id, SignOutReason::Disabled);
     }
diff --git a/crates/server/src/directory_sync.rs b/crates/server/src/directory_sync.rs
index d45271d711dd2ace30d49b5597b17d63b742f81a..a87cd951fc016d28ff358dadc9c84e294225c112 100644
--- a/crates/server/src/directory_sync.rs
+++ b/crates/server/src/directory_sync.rs
@@ -17,9 +17,10 @@
 //!    newly missing users;
 //! 4. otherwise one write transaction applies every user
 //!    (`directory_check::apply_found`), runs the
-//!    pending-grant recompute hook ([`crate::rules::recompute_all`], a stub
-//!    until Task 6) and stores the status `Ok`; after commit the users
-//!    disabled by the run get their streams signed out.
+//!    pending-grant recompute ([`crate::rules::recompute_all`]: pending
+//!    grants and the cut-offs of spec §5.5) and stores the status `Ok`; after commit the users
+//!    disabled by the run get their streams signed out and the rules'
+//!    pokes (`vault_gone`, `members_changed`, `pending_grants`) go out.
 //!
 //! A kept last enabled admin (§4.2) is a warning, not a failure: the status
 //! is `Ok` and its `error` field carries the warning text
@@ -257,14 +258,15 @@ pub async fn run_hooked(
             };
             store::put_sync_status(&tx, &status)?;
             tx.commit()?;
-            Ok(Some((status, signed_out)))
+            Ok(Some((status, signed_out, rules_effect)))
         })
         .await;
     match applied {
-        Ok(Some((status, signed_out))) => {
+        Ok(Some((status, signed_out, rules_effect))) => {
             for user in signed_out {
                 state.user_signed_out(user, SignOutReason::Disabled);
             }
+            rules_effect.announce(state);
             Ok(RunResult::Finished(status))
         }
         Ok(None) => {
diff --git a/crates/server/src/rules.rs b/crates/server/src/rules.rs
index 3d5491a10ca67031c9da45b03452a1c069fd0fd1..d010b1c369afeee539ea194ab1354a5a10db1f86 100644
--- a/crates/server/src/rules.rs
+++ b/crates/server/src/rules.rs
@@ -1,22 +1,394 @@
-//! Group rules and pending grants (spec §5). Task 6 of the LDAP plan fills
-//! this in; until then only the hook the directory sync calls exists.
+//! Group rules and pending grants (spec §5).
+//!
+//! The server mirrors each vault's live rules in `vault_rules` (maintained
+//! where `rule_add` / `rule_remove` entries are appended) and caches every
+//! directory user's groups in `user_groups`. [`recompute`] turns those into
+//! the vault's pending grants and applies the cut-offs of §5.5, from the
+//! database alone (R6): it never asks the directory.
+//!
+//! What counts as the truth for a member:
+//! - whether they are **rule-managed**, and the role and scope the log
+//!   vouches for, come from the replayed log (the signed state);
+//! - whether they are departed, and why, come from the grant row
+//!   (`admin_removed_at`, `removed_reason`).
+//!
+//! The cases for a vault, per user matching a live (not admin-removed) rule,
+//! with `result` = [`rule_result`] of the rules they match:
+//! - not a member: a pending `add` if the user is a directory user, enabled
+//!   and has a key pair;
+//! - a manual member: never touched;
+//! - a rule-managed member whose `result` is the log's role and scope:
+//!   nothing;
+//! - one whose scope narrows (R5): departed with reason `directory`,
+//!   `rotation_due` set, and a pending grant for the narrower result;
+//! - one whose role alone narrows (R5): `grants.role` is set to the
+//!   narrower role at once (the server enforces it) and a pending `change`
+//!   waits for a Manager's app; when the result is no longer narrower the
+//!   grant role is restored to the log's;
+//! - otherwise a pending `change`.
+//!
+//! A user a Manager removed by hand (or who left) stays out, with no pending
+//! grant, while they still match a rule (`rule_exclusions`); the exclusion
+//! ends when they match none, or when a Manager adds them by hand.
+//!
+//! A rule-managed member matching no live rule is departed (reason
+//! `directory`, `rotation_due`). A member who is already departed for the
+//! directory's reason and still matches gets the pending grant that follows
+//! the rotation which removes them; one an administrator removed gets none.
+//! Users without a key pair, disabled users and local users never get a
+//! pending grant (a disabled directory user who already is a member stays
+//! one until they match no rule, §5.5).
 
+use std::collections::{BTreeMap, BTreeSet, HashMap};
+
+use halo_server_api::{AccountSource, RemovedReason};
+use halo_vault_log::{self as vlog, rule_result, LogEntry, LogState, Rule};
 use rusqlite::Connection;
+use uuid::Uuid;
+
+use crate::store::{self, MemberRow, PendingGrantRow};
+use crate::{AppState, StoreError};
+
+/// What [`recompute`] changed in one vault.
+#[derive(Debug, Clone, Default, PartialEq, Eq)]
+pub struct RecomputeEffect {
+    /// Pending grants outstanding in the vault afterwards.
+    pub pending: usize,
+    /// Rule-managed members cut off in this recompute (§5.5).
+    pub departed: Vec<Uuid>,
+    /// Members whose role alone was narrowed in this recompute.
+    pub role_narrowed: Vec<Uuid>,
+    /// The pending set differs from before.
+    pub pending_changed: bool,
+    /// For the pokes after commit, filled only when there is something to
+    /// announce: the users with live access afterwards...
+    pub members: Vec<Uuid>,
+    /// ...and the live Managers among them.
+    pub managers: Vec<Uuid>,
+}
+
+impl RecomputeEffect {
+    fn announces(&self) -> bool {
+        !self.departed.is_empty()
+            || !self.role_narrowed.is_empty()
+            || (self.pending_changed && self.pending > 0)
+    }
 
-use crate::StoreError;
+    /// Tells the streams what changed, after the transaction committed:
+    /// `vault_gone` to the departed, `members_changed` to the members when
+    /// someone departed or was narrowed (and `members_poke`), and
+    /// `{ pending_grants }` to the Managers when the pending set changed and
+    /// isn't empty.
+    pub fn announce(&self, state: &AppState, vault_id: Uuid, members_poke: bool) {
+        if !self.departed.is_empty() {
+            state.vault_gone(vault_id, &self.departed);
+        }
+        if members_poke && (!self.departed.is_empty() || !self.role_narrowed.is_empty()) {
+            state.members_changed(vault_id, &self.members);
+        }
+        if self.pending_changed && self.pending > 0 {
+            state.pending_grants_changed(vault_id, &self.managers);
+        }
+    }
+}
 
 /// What [`recompute_all`] changed.
-#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
+#[derive(Debug, Clone, Default, PartialEq, Eq)]
 pub struct SyncRulesEffect {
     /// Pending grants outstanding across all vaults afterwards.
     pub pending: u32,
     /// Rule-managed members cut off (§5.5).
     pub removed: u32,
+    /// Per vault that has something to announce.
+    pub vaults: Vec<(Uuid, RecomputeEffect)>,
+}
+
+impl SyncRulesEffect {
+    /// Sends every vault's pokes (see [`RecomputeEffect::announce`]).
+    pub fn announce(&self, state: &AppState) {
+        for (vault, effect) in &self.vaults {
+            effect.announce(state, *vault, true);
+        }
+    }
+}
+
+/// Recomputes every vault with rules, pending grants or rule-managed
+/// members, in the caller's write transaction. Called by the directory sync
+/// after every user was applied, and after a directory user's sign-in; the
+/// caller announces the effect after the commit.
+pub fn recompute_all(conn: &Connection, now: i64) -> Result<SyncRulesEffect, StoreError> {
+    let mut all = SyncRulesEffect::default();
+    for vault in store::vaults_with_rule_activity(conn)? {
+        let effect = recompute(conn, vault, now)?;
+        all.pending = all
+            .pending
+            .saturating_add(u32::try_from(effect.pending).unwrap_or(u32::MAX));
+        all.removed = all
+            .removed
+            .saturating_add(u32::try_from(effect.departed.len()).unwrap_or(u32::MAX));
+        if effect.announces() {
+            all.vaults.push((vault, effect));
+        }
+    }
+    Ok(all)
+}
+
+/// A server admin deletes a rule: it stops producing pending grants, its
+/// rule-managed members are cut off (§5.5) and the Managers learn of it.
+/// Returns false if the vault has no such live rule.
+pub async fn admin_delete_rule(
+    state: &AppState,
+    vault_id: Uuid,
+    rule_id: Uuid,
+) -> Result<bool, StoreError> {
+    let now = state.now();
+    let done = state
+        .db()
+        .run(move |conn| -> Result<_, StoreError> {
+            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
+            if !store::admin_remove_rule(&tx, vault_id, rule_id, now)? {
+                return Ok(None);
+            }
+            let effect = recompute(&tx, vault_id, now)?;
+            tx.commit()?;
+            Ok(Some(effect))
+        })
+        .await?;
+    match done {
+        Some(effect) => {
+            effect.announce(state, vault_id, true);
+            Ok(true)
+        }
+        None => Ok(false),
+    }
 }
 
-/// Recomputes pending grants and rule-managed removals for every vault
-/// with rules. Called by the directory sync inside its write transaction,
-/// after every user was applied. A stub for now: does nothing.
-pub fn recompute_all(_conn: &Connection, _now: i64) -> Result<SyncRulesEffect, StoreError> {
-    Ok(SyncRulesEffect::default())
+fn replay(conn: &Connection, vault_id: Uuid) -> Result<Option<LogState>, StoreError> {
+    let entries: Vec<LogEntry> = store::load_log(conn, vault_id)?
+        .iter()
+        .map(|bytes| LogEntry::from_bytes(bytes))
+        .collect::<Result<_, _>>()
+        .map_err(|err| {
+            tracing::error!("stored log of {vault_id} doesn't decode: {err}");
+            StoreError::Corrupt("membership log")
+        })?;
+    if entries.is_empty() {
+        return Ok(None);
+    }
+    vlog::replay(vault_id, &entries).map(Some).map_err(|err| {
+        tracing::error!("stored log of {vault_id} doesn't replay: {err}");
+        StoreError::Corrupt("membership log")
+    })
+}
+
+fn api_role(role: vlog::Role) -> halo_server_api::Role {
+    match role {
+        vlog::Role::Viewer => halo_server_api::Role::Viewer,
+        vlog::Role::Editor => halo_server_api::Role::Editor,
+        vlog::Role::Manager => halo_server_api::Role::Manager,
+    }
+}
+
+/// Whether the user may be given a pending grant: a directory user, enabled,
+/// with a key pair.
+fn eligible(conn: &Connection, user: Uuid) -> Result<bool, StoreError> {
+    let Some(account) = store::get_user(conn, user)? else {
+        return Ok(false);
+    };
+    Ok(account.source == AccountSource::Ldap
+        && !account.disabled
+        && store::get_key_pair(conn, user)?.is_some())
+}
+
+/// Whether an `add` or `change` with `via_rules` giving `user` this role and
+/// scope is what the server's own computation says: the user is a directory
+/// user, enabled, with a key pair, not excluded, and the live rules their
+/// groups match have exactly this [`rule_result`], and `via` names exactly
+/// those rules (the ids the pending grant lists).
+pub fn fulfilment_allowed(
+    conn: &Connection,
+    vault_id: Uuid,
+    user: Uuid,
+    role: vlog::Role,
+    scope: &vlog::Scope,
+    via: &[Uuid],
+) -> Result<bool, StoreError> {
+    if !eligible(conn, user)? || store::exclusions(conn, vault_id)?.contains(&user) {
+        return Ok(false);
+    }
+    let groups = store::user_groups(conn, user)?;
+    let rules: Vec<Rule> = store::vault_rules(conn, vault_id)?
+        .into_iter()
+        .filter(|r| r.admin_removed_at.is_none() && groups.contains(&r.group_dn))
+        .map(|r| Rule {
+            id: r.rule_id,
+            group_dn: r.group_dn,
+            group_name: r.group_name,
+            role: r.role,
+            scope: r.scope,
+        })
+        .collect();
+    let mut ids: Vec<Uuid> = rules.iter().map(|r| r.id).collect();
+    ids.sort_unstable();
+    let mut named = via.to_vec();
+    named.sort_unstable();
+    Ok(ids == named && rule_result(&rules).is_some_and(|(r, s)| r == role && s == *scope))
+}
+
+/// Recomputes the vault's pending grants and applies §5.5 (see the module
+/// docs), in the caller's write transaction. Replaces the vault's pending
+/// set. A vault without a log (or deleted) is left alone.
+pub fn recompute(
+    conn: &Connection,
+    vault_id: Uuid,
+    now: i64,
+) -> Result<RecomputeEffect, StoreError> {
+    let mut effect = RecomputeEffect::default();
+    let Some(_vault) = store::get_vault(conn, vault_id)?.filter(|v| v.deleted_at.is_none()) else {
+        return Ok(effect);
+    };
+    let Some(state) = replay(conn, vault_id)? else {
+        return Ok(effect);
+    };
+    let rules: Vec<Rule> = store::vault_rules(conn, vault_id)?
+        .into_iter()
+        .filter(|r| r.admin_removed_at.is_none())
+        .map(|r| Rule {
+            id: r.rule_id,
+            group_dn: r.group_dn,
+            group_name: r.group_name,
+            role: r.role,
+            scope: r.scope,
+        })
+        .collect();
+    let mut matched: BTreeMap<Uuid, Vec<&Rule>> = BTreeMap::new();
+    for rule in &rules {
+        for user in store::users_in_group(conn, &rule.group_dn)? {
+            matched.entry(user).or_default().push(rule);
+        }
+    }
+    // A manual removal sticks while the user still matches a rule; once they
+    // match none, the exclusion is lifted so leaving and re-joining the
+    // group offers them again.
+    let mut excluded: BTreeSet<Uuid> = BTreeSet::new();
+    for user in store::exclusions(conn, vault_id)? {
+        if matched.contains_key(&user) {
+            excluded.insert(user);
+        } else {
+            store::delete_exclusion(conn, vault_id, user)?;
+        }
+    }
+    let grants: HashMap<Uuid, MemberRow> = store::list_members(conn, vault_id)?
+        .into_iter()
+        .map(|m| (m.user_id, m))
+        .collect();
+
+    let mut subjects: BTreeSet<Uuid> = matched.keys().copied().collect();
+    subjects.extend(
+        state
+            .members
+            .iter()
+            .filter(|(_, m)| m.rule_managed())
+            .map(|(user, _)| *user),
+    );
+
+    let mut pending: Vec<PendingGrantRow> = Vec::new();
+    for user in subjects {
+        let rules_of = matched.get(&user).map_or(&[][..], |r| &r[..]);
+        let result = rule_result(rules_of.iter().copied());
+        let mut rule_ids: Vec<Uuid> = rules_of.iter().map(|r| r.id).collect();
+        rule_ids.sort_unstable();
+        let mut want_pending = |conn: &Connection| -> Result<(), StoreError> {
+            if let Some((role, scope)) = &result {
+                if eligible(conn, user)? {
+                    pending.push(PendingGrantRow {
+                        user_id: user,
+                        role: *role,
+                        scope: scope.clone(),
+                        rule_ids: rule_ids.clone(),
+                        created_at: now,
+                    });
+                }
+            }
+            Ok(())
+        };
+        let Some(member) = state.members.get(&user) else {
+            if !excluded.contains(&user) {
+                want_pending(conn)?;
+            }
+            continue;
+        };
+        if !member.rule_managed() {
+            continue;
+        }
+        let Some(grant) = grants.get(&user) else {
+            // Their user was deleted: the log awaits a `remove`.
+            continue;
+        };
+        if grant.admin_removed {
+            if grant.removed_reason == Some(RemovedReason::Directory) {
+                want_pending(conn)?;
+            }
+            continue;
+        }
+        let depart = |effect: &mut RecomputeEffect| -> Result<(), StoreError> {
+            if store::mark_departed(conn, vault_id, user, RemovedReason::Directory, now)? {
+                store::delete_overlays(conn, vault_id, user)?;
+                store::set_rotation_due(conn, vault_id, now)?;
+                effect.departed.push(user);
+            }
+            Ok(())
+        };
+        match &result {
+            None => depart(&mut effect)?,
+            Some((_, scope)) if member.scope.narrowed_by(scope) => {
+                depart(&mut effect)?;
+                want_pending(conn)?;
+            }
+            Some((role, scope)) => {
+                let effective = api_role((*role).min(member.role));
+                if effective != grant.role {
+                    store::set_grant_role(conn, vault_id, user, effective)?;
+                    if effective != api_role(member.role) {
+                        effect.role_narrowed.push(user);
+                    }
+                }
+                if *role != member.role || *scope != member.scope {
+                    want_pending(conn)?;
+                }
+            }
+        }
+    }
+
+    pending.sort_by_key(|p| p.user_id);
+    let before = store::pending_grants(conn, vault_id)?;
+    let same = |a: &PendingGrantRow, b: &PendingGrantRow| {
+        (a.user_id, a.role, &a.scope, &a.rule_ids) == (b.user_id, b.role, &b.scope, &b.rule_ids)
+    };
+    for row in &mut pending {
+        if let Some(old) = before.iter().find(|old| same(old, row)) {
+            row.created_at = old.created_at;
+        }
+    }
+    effect.pending_changed =
+        before.len() != pending.len() || !pending.iter().all(|p| before.iter().any(|o| same(o, p)));
+    if effect.pending_changed {
+        store::replace_pending_grants(conn, vault_id, &pending)?;
+    }
+    effect.pending = pending.len();
+
+    if effect.announces() {
+        let live = store::list_members(conn, vault_id)?;
+        effect.members = live
+            .iter()
+            .filter(|m| !m.admin_removed)
+            .map(|m| m.user_id)
+            .collect();
+        effect.managers = live
+            .iter()
+            .filter(|m| !m.admin_removed && m.role == halo_server_api::Role::Manager)
+            .map(|m| m.user_id)
+            .collect();
+    }
+    Ok(effect)
 }
diff --git a/crates/server/src/signin.rs b/crates/server/src/signin.rs
index cb84e116d09cade8df24f1a93341d69527e63d3d..c126089e6057227341fc3e2ad6ef9af3f8c9a483 100644
--- a/crates/server/src/signin.rs
+++ b/crates/server/src/signin.rs
@@ -114,8 +114,14 @@ enum Verified {
     Unavailable,
 }
 
-/// A user to sign out of every stream once the transaction committed.
-type SignOut = Option<Uuid>;
+/// What to tell the streams once the transaction committed.
+#[derive(Default)]
+struct SignOut {
+    /// A user to sign out of every stream (the directory disabled them).
+    user: Option<Uuid>,
+    /// Pending grants and cut-offs the user's groups changed.
+    rules: crate::rules::SyncRulesEffect,
+}
 
 /// `Err(seconds)` if `key` is locked under `policy`.
 pub fn check_key(
@@ -270,7 +276,7 @@ fn settle(
 ) -> Result<(SignInCheck, SignOut), StoreError> {
     let [ip, user, totp] = keys;
     let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
-    let mut signed_out = None;
+    let mut signed_out = SignOut::default();
     let check = match (verified, secrets) {
         (Verified::Unavailable, _) => SignInCheck::DirectoryUnavailable,
         (
@@ -368,9 +374,15 @@ fn settle_directory(
         }
     };
 
+    let groups_before = store::user_groups(tx, id)?;
     let effect = directory_check::apply_found(tx, id, Some(found), settings, now)?;
     if effect.disabled_now {
-        *signed_out = Some(id);
+        signed_out.user = Some(id);
+    }
+    // Pending grants and cut-offs follow a change of groups or of whether
+    // the account is enabled (§5.4); otherwise nothing they depend on moved.
+    if effect.disabled_now || effect.enabled_now || groups_before != store::user_groups(tx, id)? {
+        signed_out.rules = crate::rules::recompute_all(tx, now)?;
     }
     let secrets = store::user_secrets(tx, id)?.ok_or(StoreError::Corrupt("directory user"))?;
     let disabled = secrets.user.disabled;
@@ -516,9 +528,10 @@ pub async fn check_sign_in(
             .await;
         drop(reservation);
         let (check, signed_out) = settled?;
-        if let Some(user) = signed_out {
+        if let Some(user) = signed_out.user {
             state.user_signed_out(user, SignOutReason::Disabled);
         }
+        signed_out.rules.announce(&state);
         Ok(check)
     });
     task.await.map_err(|e| StoreError::Worker(e.to_string()))?
diff --git a/crates/server/src/state.rs b/crates/server/src/state.rs
index 853e573ea0ebd0580e12b0ede554355a7b237af6..85ab448cfb187516f3d876316ec5d9f17ce940fd 100644
--- a/crates/server/src/state.rs
+++ b/crates/server/src/state.rs
@@ -263,6 +263,16 @@ impl AppState {
         );
     }
 
+    /// Tells a vault's Managers its pending grants changed.
+    pub fn pending_grants_changed(&self, vault_id: Uuid, managers: &[Uuid]) {
+        self.inner.hub.notify_users(
+            managers,
+            &StreamEvent::PendingGrants {
+                pending_grants: vault_id,
+            },
+        );
+    }
+
     /// Tells the members' streams the vault was rekeyed to `key_id`.
     pub fn rekeyed(&self, vault_id: Uuid, key_id: u32, members: &[Uuid]) {
         self.inner.hub.notify_users(
diff --git a/crates/server/src/store/directory.rs b/crates/server/src/store/directory.rs
index 703f9ccb726a5927f5d19eec7408d72f87ebbea6..1c543c9f1f7b12879c01c48553330193577bd868 100644
--- a/crates/server/src/store/directory.rs
+++ b/crates/server/src/store/directory.rs
@@ -48,6 +48,78 @@ pub fn user_groups(conn: &Connection, user_id: Uuid) -> Result<Vec<String>, Stor
     Ok(rows.collect::<Result<_, _>>()?)
 }
 
+/// Users whose cached groups contain `group_dn` (normalised here).
+pub fn users_in_group(conn: &Connection, group_dn: &str) -> Result<Vec<Uuid>, StoreError> {
+    let mut stmt =
+        conn.prepare("SELECT user_id FROM user_groups WHERE group_dn = ?1 ORDER BY user_id")?;
+    let rows = stmt.query_map([normalize_dn(group_dn)], |row| row.get(0))?;
+    Ok(rows.collect::<Result<_, _>>()?)
+}
+
+/// How many enabled directory users are in the group (a rule's
+/// `matching_users`).
+pub fn count_active_users_in_group(conn: &Connection, group_dn: &str) -> Result<u32, StoreError> {
+    Ok(conn.query_row(
+        "SELECT COUNT(*) FROM user_groups g JOIN users u ON u.id = g.user_id
+         WHERE g.group_dn = ?1 AND u.source = 'ldap' AND u.disabled = 0",
+        [normalize_dn(group_dn)],
+        |row| row.get(0),
+    )?)
+}
+
+/// Vaults where rules may have something to do: those with rules, pending
+/// grants or rule-managed members.
+pub fn vaults_with_rule_activity(conn: &Connection) -> Result<Vec<Uuid>, StoreError> {
+    let mut stmt = conn.prepare(
+        "SELECT vault_id FROM vault_rules
+         UNION SELECT vault_id FROM pending_grants
+         UNION SELECT vault_id FROM rule_exclusions
+         UNION SELECT vault_id FROM grants WHERE via_rules IS NOT NULL
+         ORDER BY 1",
+    )?;
+    let rows = stmt.query_map([], |row| row.get(0))?;
+    Ok(rows.collect::<Result<_, _>>()?)
+}
+
+// ---- exclusions: manual removals stick (§5.5) ----
+
+/// Remembers that a Manager removed the user (or they left) while rules
+/// could still give them access: no pending grant until they stop matching
+/// every rule of the vault.
+pub fn add_exclusion(
+    conn: &Connection,
+    vault_id: Uuid,
+    user_id: Uuid,
+    now: i64,
+) -> Result<(), StoreError> {
+    conn.execute(
+        "INSERT OR IGNORE INTO rule_exclusions (vault_id, user_id, created_at)
+         VALUES (?1, ?2, ?3)",
+        params![vault_id, user_id, now],
+    )?;
+    Ok(())
+}
+
+/// The vault's excluded users.
+pub fn exclusions(conn: &Connection, vault_id: Uuid) -> Result<Vec<Uuid>, StoreError> {
+    let mut stmt =
+        conn.prepare("SELECT user_id FROM rule_exclusions WHERE vault_id = ?1 ORDER BY user_id")?;
+    let rows = stmt.query_map([vault_id], |row| row.get(0))?;
+    Ok(rows.collect::<Result<_, _>>()?)
+}
+
+/// Lifts the exclusion. False if there was none.
+pub fn delete_exclusion(
+    conn: &Connection,
+    vault_id: Uuid,
+    user_id: Uuid,
+) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "DELETE FROM rule_exclusions WHERE vault_id = ?1 AND user_id = ?2",
+        params![vault_id, user_id],
+    )? == 1)
+}
+
 // ---- TOTP enrolments ----
 
 /// Starts an enrolment for the user with a fresh `secret`, replacing any
@@ -740,4 +812,105 @@ mod tests {
         assert_eq!((count("vault_rules"), count("pending_grants")), (0, 0));
         assert_eq!(count("user_groups"), 1, "group cache is the user's");
     }
+
+    #[test]
+    fn group_lookups_count_only_enabled_directory_users() {
+        let conn = test_conn();
+        let dana = crate::store::create_directory_user(&conn, "dana", "d", "cn=dana", 0).unwrap();
+        let eli = crate::store::create_directory_user(&conn, "eli", "e", "cn=eli", 0).unwrap();
+        let local = user_with_keys(&conn, "lou");
+        for user in [dana.id, eli.id, local] {
+            put_user_groups(&conn, user, &["CN=Ops, DC=t".to_string()]).unwrap();
+        }
+        let mut both = vec![dana.id, eli.id, local];
+        both.sort();
+        // The DN is normalised on the way in.
+        assert_eq!(users_in_group(&conn, "cn=ops,dc=t").unwrap(), both);
+        assert!(users_in_group(&conn, "cn=other,dc=t").unwrap().is_empty());
+        assert_eq!(
+            count_active_users_in_group(&conn, "cn=ops,dc=t").unwrap(),
+            2
+        );
+        crate::store::set_user_disabled(&conn, eli.id, true, crate::store::DisabledBy::Directory)
+            .unwrap();
+        assert_eq!(
+            count_active_users_in_group(&conn, "cn=ops,dc=t").unwrap(),
+            1
+        );
+    }
+
+    #[test]
+    fn rule_activity_covers_rules_pending_grants_exclusions_and_rule_managed_members() {
+        let conn = test_conn();
+        let ada = user_with_keys(&conn, "ada");
+        let dana = user_with_keys(&conn, "dana");
+        let (v1, v2, v3, v4, v5) = (
+            Uuid::from_u128(1),
+            Uuid::from_u128(2),
+            Uuid::from_u128(3),
+            Uuid::from_u128(4),
+            Uuid::from_u128(5),
+        );
+        for v in [v1, v2, v3, v4, v5] {
+            create_vault(&conn, v, ada, &[1], 1).unwrap();
+        }
+        assert!(vaults_with_rule_activity(&conn).unwrap().is_empty());
+        insert_rule(
+            &conn,
+            v1,
+            &rule(9, "cn=g,dc=t", Role::Viewer, Scope::None),
+            1,
+        )
+        .unwrap();
+        replace_pending_grants(
+            &conn,
+            v2,
+            &[PendingGrantRow {
+                user_id: dana,
+                role: Role::Viewer,
+                scope: Scope::None,
+                rule_ids: vec![Uuid::from_u128(9)],
+                created_at: 1,
+            }],
+        )
+        .unwrap();
+        add_exclusion(&conn, v3, dana, 1).unwrap();
+        conn.execute(
+            "INSERT INTO grants (vault_id, user_id, role, scope, wrapped_vk, created_at, key_id,
+                                 cak_key_id, via_rules)
+             VALUES (?1, ?2, 'viewer', '\"none\"', x'01', 1, 1, 2, '[]')",
+            params![v4, dana],
+        )
+        .unwrap();
+        conn.execute(
+            "UPDATE grants SET via_rules = NULL WHERE vault_id = ?1",
+            [v4],
+        )
+        .unwrap();
+        let mut expected = vec![v1, v2, v3];
+        expected.sort();
+        assert_eq!(vaults_with_rule_activity(&conn).unwrap(), expected);
+        // A rule-managed member counts.
+        crate::store::set_via_rules(&conn, v4, dana, &[Uuid::from_u128(9)]).unwrap();
+        assert!(vaults_with_rule_activity(&conn).unwrap().contains(&v4));
+        assert!(!vaults_with_rule_activity(&conn).unwrap().contains(&v5));
+    }
+
+    #[test]
+    fn exclusions_are_added_once_listed_and_deleted() {
+        let conn = test_conn();
+        let dana = user_with_keys(&conn, "dana");
+        let vault = Uuid::from_u128(1);
+        assert!(exclusions(&conn, vault).unwrap().is_empty());
+        add_exclusion(&conn, vault, dana, 1).unwrap();
+        add_exclusion(&conn, vault, dana, 2).unwrap();
+        assert_eq!(exclusions(&conn, vault).unwrap(), [dana]);
+        assert!(exclusions(&conn, Uuid::from_u128(2)).unwrap().is_empty());
+        assert!(delete_exclusion(&conn, vault, dana).unwrap());
+        assert!(!delete_exclusion(&conn, vault, dana).unwrap());
+        // They go with the user.
+        add_exclusion(&conn, vault, dana, 1).unwrap();
+        delete_user(&conn, dana).unwrap();
+        assert!(exclusions(&conn, vault).unwrap().is_empty());
+    }
 }
diff --git a/crates/server/src/store/members.rs b/crates/server/src/store/members.rs
index 0e583db34a4ec478543e2c9d8c8edc14c1428eff..0fa3f359b161912d9a1f40d5fa1e71089f117e5d 100644
--- a/crates/server/src/store/members.rs
+++ b/crates/server/src/store/members.rs
@@ -174,6 +174,23 @@ pub fn set_via_rules(
     )? == 1)
 }
 
+/// Sets a live member's role in the grant mirror, leaving the keys alone:
+/// the server's enforcement of a rule narrowing a role (spec §5.5) until a
+/// Manager's `change` makes the log say the same. False if the member has no
+/// live grant.
+pub fn set_grant_role(
+    conn: &Connection,
+    vault_id: Uuid,
+    user_id: Uuid,
+    role: Role,
+) -> Result<bool, StoreError> {
+    Ok(conn.execute(
+        "UPDATE grants SET role = ?3
+         WHERE vault_id = ?1 AND user_id = ?2 AND admin_removed_at IS NULL",
+        params![vault_id, user_id, role_text(role)],
+    )? == 1)
+}
+
 /// Deletes a member's grant and credential keys. Returns false if they had
 /// none.
 pub fn delete_grant(conn: &Connection, vault_id: Uuid, user_id: Uuid) -> Result<bool, StoreError> {
@@ -710,4 +727,30 @@ mod tests {
         );
         assert_eq!(admin_removed_members(&conn, vault).unwrap().len(), 2);
     }
+
+    #[test]
+    fn set_grant_role_changes_only_a_live_members_role() {
+        let conn = test_conn();
+        let (ada, bea) = (user_with_keys(&conn, "ada"), user_with_keys(&conn, "bea"));
+        let vault = Uuid::from_u128(1);
+        create_vault(&conn, vault, ada, &[1], 1).unwrap();
+        let grant = NewGrant {
+            user_id: bea,
+            role: Role::Editor,
+            scope: Scope::All,
+            key_id: 1,
+            cak_key_id: 2,
+            wrapped_vk: vec![1],
+            keys: GrantKeys::default(),
+        };
+        insert_grant(&conn, vault, &grant, 1).unwrap();
+        assert!(set_grant_role(&conn, vault, bea, Role::Viewer).unwrap());
+        let held = grant_for(&conn, vault, bea).unwrap().unwrap();
+        assert_eq!((held.role, held.scope), (Role::Viewer, Scope::All));
+        assert_eq!(held.wrapped_vk, vec![1]);
+        // No grant, or a departed one: nothing.
+        assert!(!set_grant_role(&conn, vault, Uuid::from_u128(7), Role::Viewer).unwrap());
+        mark_departed(&conn, vault, bea, RemovedReason::Directory, 2).unwrap();
+        assert!(!set_grant_role(&conn, vault, bea, Role::Editor).unwrap());
+    }
 }
diff --git a/crates/server/src/store/mod.rs b/crates/server/src/store/mod.rs
index 448cec82f23a86626b9193f7d805acded65c7ac9..adb111fcaa72dfe692dd55855557b38564fdf3d3 100644
--- a/crates/server/src/store/mod.rs
+++ b/crates/server/src/store/mod.rs
@@ -31,18 +31,19 @@ pub use devices::{
     REFRESH_GRACE_SECS,
 };
 pub use directory::{
-    admin_remove_rule, all_rules, create_enrolment, delete_pending_grant, get_sync_status,
-    insert_rule, pending_grants, put_sync_status, put_user_groups, remove_rule,
-    replace_pending_grants, take_enrolment, user_groups, vault_rules, PendingGrantRow, RuleRow,
-    SyncCounts, SyncOutcome, SyncStatus, ENROLMENT_TTL_SECS,
+    add_exclusion, admin_remove_rule, all_rules, count_active_users_in_group, create_enrolment,
+    delete_exclusion, delete_pending_grant, exclusions, get_sync_status, insert_rule,
+    pending_grants, put_sync_status, put_user_groups, remove_rule, replace_pending_grants,
+    take_enrolment, user_groups, users_in_group, vault_rules, vaults_with_rule_activity,
+    PendingGrantRow, RuleRow, SyncCounts, SyncOutcome, SyncStatus, ENROLMENT_TTL_SECS,
 };
 pub use invites::{create_invite, delete_invites_for, find_invite, mark_invite_used, Invite};
 pub use keys::{get_key_pair, insert_key_pair, update_passphrase_wrap, StoredKeyPair};
 pub use log::{append_log, load_log, load_log_after, log_head, log_len, StoredHead};
 pub use members::{
     admin_removed_members, delete_grant, delete_overlays, insert_grant, list_members,
-    mark_admin_removed, mark_departed, replace_grants, set_via_rules, update_grant, GrantKeys,
-    MemberRow, NewGrant,
+    mark_admin_removed, mark_departed, replace_grants, set_grant_role, set_via_rules, update_grant,
+    GrantKeys, MemberRow, NewGrant,
 };
 pub use records::{apply_push, changes, live_credential_ids, vault_head, PushOutcome};
 pub use rotations::{
@@ -70,8 +71,8 @@ pub use users::{
 };
 pub use vaults::{
     clear_rotation_due, create_vault, create_vault_with_genesis, delete_vault, get_vault,
-    grant_for, set_rotation_due, set_vault_key_id, vault_members, vault_stats, vaults_for_user,
-    vaults_owned_by, CreateVault, GrantRow, Vault, VaultStats,
+    grant_for, is_manager_anywhere, set_rotation_due, set_vault_key_id, vault_members, vault_stats,
+    vaults_for_user, vaults_owned_by, CreateVault, GrantRow, Vault, VaultStats,
 };
 
 #[cfg(test)]
diff --git a/crates/server/src/store/vaults.rs b/crates/server/src/store/vaults.rs
index eec465027300e15d1cfbea6cd5543ff5faeb995e..6876359527e73aab663d085108caef1c16ff5f66 100644
--- a/crates/server/src/store/vaults.rs
+++ b/crates/server/src/store/vaults.rs
@@ -278,6 +278,17 @@ pub fn vault_members(conn: &Connection, vault_id: Uuid) -> Result<Vec<Uuid>, Sto
     Ok(rows.collect::<Result<_, _>>()?)
 }
 
+/// Whether the user is a live Manager of at least one live vault.
+pub fn is_manager_anywhere(conn: &Connection, user_id: Uuid) -> Result<bool, StoreError> {
+    Ok(conn.query_row(
+        "SELECT EXISTS (SELECT 1 FROM grants g JOIN vaults v ON v.id = g.vault_id
+                        WHERE g.user_id = ?1 AND g.role = ?2 AND g.admin_removed_at IS NULL
+                          AND v.deleted_at IS NULL)",
+        params![user_id, role_text(Role::Manager)],
+        |row| row.get(0),
+    )?)
+}
+
 /// Live vaults the user owns.
 pub fn vaults_owned_by(conn: &Connection, owner_id: Uuid) -> Result<Vec<Uuid>, StoreError> {
     let mut stmt =
@@ -311,6 +322,7 @@ pub fn delete_vault(
     // The rules came from the log; the pending grants from the rules.
     conn.execute("DELETE FROM vault_rules WHERE vault_id = ?1", [id])?;
     conn.execute("DELETE FROM pending_grants WHERE vault_id = ?1", [id])?;
+    conn.execute("DELETE FROM rule_exclusions WHERE vault_id = ?1", [id])?;
     conn.execute(
         "UPDATE vaults SET key_id = 1, rotation_due = NULL,
                 log_head_seq = NULL, log_head_hash = NULL WHERE id = ?1",
@@ -616,7 +628,9 @@ mod tests {
         set_rotation_due(&conn, id, 2).unwrap();
         set_vault_key_id(&conn, id, 2).unwrap();
         assert!(create_rotation(&conn, id, Uuid::new_v4(), ada.id, 3, 0, 3).unwrap());
+        crate::store::add_exclusion(&conn, id, ada.id, 3).unwrap();
         delete_vault(&conn, id, 4).unwrap();
+        assert!(crate::store::exclusions(&conn, id).unwrap().is_empty());
         assert!(load_log(&conn, id).unwrap().is_empty());
         assert!(open_rotation(&conn, id).unwrap().is_none());
         // The owner can start the id over, with a new genesis.
@@ -628,4 +642,37 @@ mod tests {
         assert_eq!((vault.key_id, vault.rotation_due), (1, None));
         assert_eq!(vault.log_head.unwrap().seq, 0);
     }
+
+    #[test]
+    fn a_manager_anywhere_is_a_live_manager_of_a_live_vault() {
+        let conn = test_conn();
+        let ada = create_user(&conn, "ada", false, 0).unwrap();
+        let bob = create_user(&conn, "bob", false, 0).unwrap();
+        assert!(!is_manager_anywhere(&conn, ada.id).unwrap());
+        let id = Uuid::new_v4();
+        create_vault(&conn, id, ada.id, &[5; 40], 10).unwrap();
+        assert!(is_manager_anywhere(&conn, ada.id).unwrap());
+        assert!(!is_manager_anywhere(&conn, bob.id).unwrap(), "no grant");
+        // An Editor isn't one.
+        conn.execute(
+            "INSERT INTO grants (vault_id, user_id, role, scope, wrapped_vk, created_at, key_id,
+                                 cak_key_id)
+             VALUES (?1, ?2, 'editor', '\"all\"', x'01', 1, 1, 1)",
+            params![id, bob.id],
+        )
+        .unwrap();
+        assert!(!is_manager_anywhere(&conn, bob.id).unwrap());
+        // Nor is the Manager of a deleted vault, or a removed Manager.
+        conn.execute("UPDATE vaults SET deleted_at = 5 WHERE id = ?1", [id])
+            .unwrap();
+        assert!(!is_manager_anywhere(&conn, ada.id).unwrap());
+        conn.execute("UPDATE vaults SET deleted_at = NULL WHERE id = ?1", [id])
+            .unwrap();
+        conn.execute(
+            "UPDATE grants SET admin_removed_at = 5 WHERE user_id = ?1",
+            [ada.id],
+        )
+        .unwrap();
+        assert!(!is_manager_anywhere(&conn, ada.id).unwrap());
+    }
 }
diff --git a/crates/server/tests/api_rules.rs b/crates/server/tests/api_rules.rs
new file mode 100644
index 0000000000000000000000000000000000000000..1b6658dddb0484aca20fcc722e8f9c7b391da488
--- /dev/null
+++ b/crates/server/tests/api_rules.rs
@@ -0,0 +1,1216 @@
+//! Group rules and pending grants (spec §5) through the API, with real
+//! signed log entries and `halo-ldap-testserver` for group membership.
+//!
+//! The cast: `ada` a local Manager of the vault, `bea` a local Editor, and
+//! the directory's `dana`, `eli` and `fay`. In the seed directory `dana` is
+//! in `halo-ops` directly, `eli` through the nested `ops-inner`, and all
+//! three are in `halo-users`.
+
+mod common;
+
+use common::expect_error;
+use common::shared::{grant_keys, next_event, open_stream, Account, Socket};
+use common::{client, sign_entry};
+use halo_ldap_testserver::{
+    Directory as TestDir, LdapTestServer, Profile, SEED_PASSWORD, SERVICE_PASSWORD,
+};
+use halo_server::directory_sync::{self, RunResult};
+use halo_server::store::{self, SyncStatus};
+use halo_server::testing::TestServer;
+use halo_server_api as api;
+use halo_server_api::{
+    Blob, CommitRotationRequest, DeviceInfo, ErrorCode, PendingGrantOut, PendingGrantsResponse,
+    PushRequest, PushResponse, PushResult, RecordIn, RemovedReason, RulesResponse, SignInRequest,
+    SignInResponse, StartRotationRequest, StartRotationResponse, StreamEvent,
+};
+use halo_server_ldap::{LdapSettings, Preset};
+use halo_vault_log::{EntryBody, Role, Rule, Scope};
+use uuid::Uuid;
+
+struct World {
+    server: TestServer,
+    ldap: LdapTestServer,
+    dir: TestDir,
+    vault: Uuid,
+    ada: Account,
+}
+
+fn ldap_settings(ldap: &LdapTestServer, dir: &TestDir) -> LdapSettings {
+    let mut s = LdapSettings::preset_defaults(Preset::ActiveDirectory);
+    s.enabled = true;
+    s.urls = vec![ldap.url()];
+    s.allow_unencrypted = true;
+    s.bind_dn = dir.service_dn();
+    s.bind_password = SERVICE_PASSWORD.to_string();
+    s.user_base = format!("ou=people,{}", dir.base_dn());
+    s.group_base = format!("ou=groups,{}", dir.base_dn());
+    s.require_totp = false;
+    s
+}
+
+/// A server with the directory on, and `ada` managing a fresh vault.
+async fn world() -> World {
+    let server = TestServer::start().await;
+    let dir = TestDir::seeded(Profile::ActiveDirectory);
+    let ldap = LdapTestServer::start(dir.clone()).await.unwrap();
+    let settings = ldap_settings(&ldap, &dir);
+    server
+        .state
+        .db()
+        .run(move |conn| store::put_ldap_settings(conn, &settings))
+        .await
+        .unwrap();
+    server.state.reload_directory().await.unwrap();
+    let ada = Account::new(&server, "ada").await;
+    let vault = Uuid::new_v4();
+    ada.create_vault(&server, vault).await;
+    World {
+        server,
+        ldap,
+        dir,
+        vault,
+        ada,
+    }
+}
+
+impl World {
+    fn group(&self, name: &str) -> String {
+        format!("cn={name},ou=groups,{}", self.dir.base_dn())
+    }
+
+    /// A directory user signs in (creating their account) and, with
+    /// `keys`, uploads their key pair.
+    async fn directory_user(&self, name: &str, keys: bool) -> Account {
+        let resp = client()
+            .post(self.server.api("/auth/signin"))
+            .json(&SignInRequest {
+                username: name.into(),
+                password: SEED_PASSWORD.into(),
+                totp: String::new(),
+                device: DeviceInfo {
+                    name: "Test Mac".into(),
+                    platform: "macOS".into(),
+                },
+            })
+            .send()
+            .await
+            .unwrap();
+        assert_eq!(resp.status(), 200, "{name}: {:?}", resp.text().await);
+        let session: SignInResponse = resp.json().await.unwrap();
+        Account::adopt(&self.server, name, session, keys).await
+    }
+
+    fn rule(&self, n: u128, group: &str, role: Role, scope: Scope) -> Rule {
+        Rule {
+            id: Uuid::from_u128(n),
+            group_dn: self.group(group),
+            group_name: group.into(),
+            role,
+            scope,
+        }
+    }
+
+    async fn add_rule(&self, rule: Rule) {
+        self.ada
+            .append_ok(self.vault, EntryBody::RuleAdd { rule }, None)
+            .await;
+    }
+
+    async fn remove_rule(&self, id: u128) -> reqwest::Response {
+        self.ada
+            .append(
+                self.vault,
+                EntryBody::RuleRemove {
+                    rule_id: Uuid::from_u128(id),
+                },
+                None,
+            )
+            .await
+    }
+
+    async fn pending(&self, who: &Account) -> Vec<PendingGrantOut> {
+        let resp = who
+            .get(&format!("/vaults/{}/pending-grants", self.vault))
+            .await;
+        assert_eq!(resp.status(), 200);
+        resp.json::<PendingGrantsResponse>().await.unwrap().pending
+    }
+
+    async fn pending_users(&self) -> Vec<String> {
+        let mut names: Vec<String> = self
+            .pending(&self.ada)
+            .await
+            .into_iter()
+            .map(|p| p.username)
+            .collect();
+        names.sort();
+        names
+    }
+
+    async fn rules(&self, who: &Account) -> RulesResponse {
+        let resp = who.get(&format!("/vaults/{}/rules", self.vault)).await;
+        assert_eq!(resp.status(), 200);
+        resp.json().await.unwrap()
+    }
+
+    /// The `add` fulfilling a pending grant, with the given rules.
+    async fn fulfil(
+        &self,
+        user: &Account,
+        role: Role,
+        scope: Scope,
+        via: &[u128],
+    ) -> reqwest::Response {
+        let mut body = self.ada.add_body(self.vault, user, role, scope.clone());
+        if let EntryBody::Add { via_rules, .. } = &mut body {
+            *via_rules = via.iter().map(|n| Uuid::from_u128(*n)).collect();
+        }
+        let grant = grant_keys(user.id(), matches!(scope, Scope::All), &[]);
+        self.ada.append(self.vault, body, Some(grant)).await
+    }
+
+    async fn sync(&self) -> SyncStatus {
+        match directory_sync::run_once(&self.server.state, false)
+            .await
+            .unwrap()
+        {
+            RunResult::Finished(status) => status,
+            other => panic!("expected a finished run, got {other:?}"),
+        }
+    }
+
+    fn remove_from(&self, group: &str, user: &str) {
+        let dn = self.dir.user(user).unwrap().dn;
+        self.dir.remove_member(group, &dn);
+    }
+
+    async fn member(&self, who: &Account, user: Uuid) -> api::MemberOut {
+        who.members(self.vault)
+            .await
+            .members
+            .into_iter()
+            .find(|m| m.user_id == user)
+            .expect("a member row")
+    }
+}
+
+/// Reads events until one satisfies `want`; fails after a few others.
+async fn expect_event(socket: &mut Socket, want: impl Fn(&StreamEvent) -> bool) {
+    for _ in 0..6 {
+        match next_event(socket).await {
+            Some(event) if want(&event) => return,
+            Some(_) => continue,
+            None => break,
+        }
+    }
+    panic!("the expected stream event never came");
+}
+
+fn rec(id: &str, rtype: &str) -> RecordIn {
+    RecordIn {
+        id: id.into(),
+        rtype: rtype.into(),
+        schema: 1,
+        base_seq: 0,
+        envelope: Blob(vec![9; 8]),
+        deleted: false,
+        key_id: 1,
+    }
+}
+
+async fn push(who: &Account, vault: Uuid, record: RecordIn) -> PushResult {
+    let resp = who
+        .post(
+            &format!("/vaults/{vault}/records"),
+            &PushRequest {
+                records: vec![record],
+            },
+        )
+        .await;
+    assert_eq!(resp.status(), 200);
+    resp.json::<PushResponse>().await.unwrap().results.remove(0)
+}
+
+// ---- Appending rules
+
+#[tokio::test]
+async fn rules_are_accepted_mirrored_and_listed() {
+    let w = world().await;
+    let dana = w.directory_user("dana", true).await;
+    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::None))
+        .await;
+    let rules = w.rules(&w.ada).await.rules;
+    assert_eq!(rules.len(), 1);
+    assert_eq!(rules[0].rule_id, Uuid::from_u128(1));
+    assert_eq!(rules[0].group_name, "halo-ops");
+    assert_eq!(rules[0].role, api::Role::Viewer);
+    assert_eq!(rules[0].scope, api::Scope::None);
+    assert_eq!(rules[0].matching_users, 1, "dana, signed in");
+    assert!(!rules[0].admin_removed);
+    // Stored with the normalised DN.
+    let stored = w
+        .server
+        .state
+        .db()
+        .run({
+            let vault = w.vault;
+            move |conn| store::vault_rules(conn, vault)
+        })
+        .await
+        .unwrap();
+    assert_eq!(
+        stored[0].group_dn,
+        halo_server_ldap::normalize_dn(&w.group("halo-ops"))
+    );
+
+    // Only a member sees the rules.
+    expect_error(
+        dana.get(&format!("/vaults/{}/rules", w.vault)).await,
+        404,
+        ErrorCode::NotFound,
+    )
+    .await;
+
+    // The rule is removable by a signed rule_remove, once.
+    assert_eq!(w.remove_rule(1).await.status(), 200);
+    assert!(w.rules(&w.ada).await.rules.is_empty());
+    expect_error(w.remove_rule(1).await, 400, ErrorCode::LogInvalid).await;
+}
+
+#[tokio::test]
+async fn rule_entries_the_log_refuses_are_refused() {
+    let w = world().await;
+    // A Manager rule.
+    let resp = w
+        .ada
+        .append(
+            w.vault,
+            EntryBody::RuleAdd {
+                rule: w.rule(1, "halo-ops", Role::Manager, Scope::All),
+            },
+            None,
+        )
+        .await;
+    expect_error(resp, 400, ErrorCode::LogInvalid).await;
+    // A signer who isn't a Manager: an Editor, then a stranger.
+    let bea = Account::new(&w.server, "bea").await;
+    let body = w.ada.add_body(w.vault, &bea, Role::Editor, Scope::All);
+    w.ada
+        .append_ok(w.vault, body, Some(grant_keys(bea.id(), true, &[])))
+        .await;
+    let rule = EntryBody::RuleAdd {
+        rule: w.rule(2, "halo-ops", Role::Viewer, Scope::None),
+    };
+    let resp = bea.append(w.vault, rule.clone(), None).await;
+    expect_error(resp, 403, ErrorCode::Forbidden).await;
+    let cy = Account::new(&w.server, "cy").await;
+    let entry = w.ada.entry_by(&cy, w.vault, rule).await;
+    expect_error(
+        cy.post_log(w.vault, &entry, None).await,
+        404,
+        ErrorCode::NotFound,
+    )
+    .await;
+    // A reused rule id.
+    w.add_rule(w.rule(3, "halo-ops", Role::Viewer, Scope::None))
+        .await;
+    assert_eq!(w.remove_rule(3).await.status(), 200);
+    let resp = w
+        .ada
+        .append(
+            w.vault,
+            EntryBody::RuleAdd {
+                rule: w.rule(3, "halo-ops", Role::Viewer, Scope::None),
+            },
+            None,
+        )
+        .await;
+    expect_error(resp, 400, ErrorCode::LogInvalid).await;
+    assert!(w.rules(&w.ada).await.rules.is_empty());
+}
+
+// ---- Pending grants
+
+#[tokio::test]
+async fn pending_grants_need_a_key_pair_an_enabled_directory_user_and_a_match() {
+    let w = world().await;
+    let (_dana, eli, fay) = (
+        w.directory_user("dana", true).await,
+        w.directory_user("eli", false).await,
+        w.directory_user("fay", true).await,
+    );
+    let mut stream = open_stream(&w.server, &w.ada.session).await;
+    w.add_rule(w.rule(1, "halo-users", Role::Viewer, Scope::None))
+        .await;
+    // eli has no key pair; a local user is in no group at all.
+    assert_eq!(w.pending_users().await, ["dana", "fay"]);
+    expect_event(&mut stream, |e| {
+        matches!(e, StreamEvent::PendingGrants { pending_grants } if *pending_grants == w.vault)
+    })
+    .await;
+
+    // Uploading the key pair makes eli pending, and tells the Managers.
+    eli.upload_keys().await;
+    assert_eq!(w.pending_users().await, ["dana", "eli", "fay"]);
+    expect_event(&mut stream, |e| {
+        matches!(e, StreamEvent::PendingGrants { pending_grants } if *pending_grants == w.vault)
+    })
+    .await;
+
+    // A user the directory disables loses their pending grant.
+    w.dir.set_disabled("fay", true);
+    let status = w.sync().await;
+    assert_eq!(status.counts.disabled, 1);
+    assert_eq!(status.counts.pending, 2);
+    assert_eq!(w.pending_users().await, ["dana", "eli"]);
+    let _ = fay;
+
+    // The entry carries the public keys the server holds, and the result.
+    let pending = w.pending(&w.ada).await;
+    let dana_row = pending.iter().find(|p| p.username == "dana").unwrap();
+    let public = common::keys_for(dana_row.user_id).public();
+    assert_eq!(dana_row.public_x25519.as_bytes(), &public.x25519);
+    assert_eq!(dana_row.public_ed25519.as_bytes(), &public.ed25519);
+    assert_eq!(dana_row.role, api::Role::Viewer);
+    assert_eq!(dana_row.scope, api::Scope::None);
+    assert_eq!(dana_row.rule_ids, [Uuid::from_u128(1)]);
+}
+
+#[tokio::test]
+async fn only_managers_see_pending_grants() {
+    let w = world().await;
+    let bea = Account::new(&w.server, "bea").await;
+    let body = w.ada.add_body(w.vault, &bea, Role::Editor, Scope::All);
+    w.ada
+        .append_ok(w.vault, body, Some(grant_keys(bea.id(), true, &[])))
+        .await;
+    let cy = Account::new(&w.server, "cy").await;
+    let path = format!("/vaults/{}/pending-grants", w.vault);
+    expect_error(bea.get(&path).await, 403, ErrorCode::Forbidden).await;
+    expect_error(cy.get(&path).await, 404, ErrorCode::NotFound).await;
+    assert_eq!(w.ada.get(&path).await.status(), 200);
+    // Members of any role see the rules.
+    assert!(w.rules(&bea).await.rules.is_empty());
+}
+
+#[tokio::test]
+async fn several_rules_give_the_strongest_result_and_fulfilment_clears_it() {
+    let w = world().await;
+    let dana = w.directory_user("dana", true).await;
+    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::None))
+        .await;
+    w.add_rule(w.rule(2, "halo-users", Role::Editor, Scope::All))
+        .await;
+    let pending = w.pending(&w.ada).await;
+    assert_eq!(pending.len(), 1);
+    assert_eq!(pending[0].role, api::Role::Editor);
+    assert_eq!(pending[0].scope, api::Scope::All);
+    assert_eq!(
+        pending[0].rule_ids,
+        [Uuid::from_u128(1), Uuid::from_u128(2)]
+    );
+
+    // An add that isn't the rules' result is refused (the log wouldn't
+    // replay it either).
+    let resp = w.fulfil(&dana, Role::Viewer, Scope::None, &[1, 2]).await;
+    expect_error(resp, 403, ErrorCode::Forbidden).await;
+    assert_eq!(w.pending(&w.ada).await.len(), 1);
+
+    let resp = w.fulfil(&dana, Role::Editor, Scope::All, &[1, 2]).await;
+    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
+    assert!(w.pending(&w.ada).await.is_empty());
+    let row = w.member(&w.ada, dana.id()).await;
+    assert_eq!(row.role, api::Role::Editor);
+    assert_eq!(row.via_rules, [Uuid::from_u128(1), Uuid::from_u128(2)]);
+    assert_eq!(row.removed_reason, None);
+    // The member is in, and the rules' scope is the grant's.
+    assert_eq!(dana.vaults().await.vaults.len(), 1);
+}
+
+#[tokio::test]
+async fn a_manual_change_makes_a_rule_managed_member_manual() {
+    let w = world().await;
+    let dana = w.directory_user("dana", true).await;
+    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::All))
+        .await;
+    w.fulfil(&dana, Role::Viewer, Scope::All, &[1]).await;
+    assert_eq!(
+        w.member(&w.ada, dana.id()).await.via_rules,
+        [Uuid::from_u128(1)]
+    );
+    let body = Account::change_body(w.vault, dana.id(), Role::Editor, Scope::All);
+    w.ada.append_ok(w.vault, body, None).await;
+    assert!(w.member(&w.ada, dana.id()).await.via_rules.is_empty());
+    // Leaving the group no longer touches her.
+    w.remove_from("halo-ops", "dana");
+    w.sync().await;
+    assert_eq!(w.member(&w.ada, dana.id()).await.removed_reason, None);
+}
+
+// ---- Leaving a group (§5.5)
+
+#[tokio::test]
+async fn leaving_the_group_cuts_off_a_rule_managed_member_but_not_a_manual_one() {
+    let w = world().await;
+    let dana = w.directory_user("dana", true).await;
+    let eli = w.directory_user("eli", true).await;
+    w.add_rule(w.rule(1, "halo-ops", Role::Editor, Scope::All))
+        .await;
+    assert_eq!(
+        w.pending_users().await,
+        ["dana", "eli"],
+        "eli via ops-inner"
+    );
+    assert_eq!(
+        w.fulfil(&dana, Role::Editor, Scope::All, &[1])
+            .await
+            .status(),
+        200
+    );
+    // Eli is added by hand.
+    let body = w.ada.add_body(w.vault, &eli, Role::Editor, Scope::All);
+    w.ada
+        .append_ok(w.vault, body, Some(grant_keys(eli.id(), true, &[])))
+        .await;
+    assert!(w.pending_users().await.is_empty());
+
+    let mut dana_stream = open_stream(&w.server, &dana.session).await;
+    let mut ada_stream = open_stream(&w.server, &w.ada.session).await;
+    w.remove_from("halo-ops", "dana");
+    w.remove_from("ops-inner", "eli");
+    let status = w.sync().await;
+    assert_eq!(status.counts.removed, 1);
+
+    let members = w.ada.members(w.vault).await;
+    assert!(members.rotation_due);
+    let row = w.member(&w.ada, dana.id()).await;
+    assert!(row.admin_removed);
+    assert_eq!(row.removed_reason, Some(RemovedReason::Directory));
+    let row = w.member(&w.ada, eli.id()).await;
+    assert!(!row.admin_removed, "a manual member is never touched");
+    assert!(row.via_rules.is_empty());
+    assert!(w.pending_users().await.is_empty());
+    // Dana has lost access at once.
+    assert_eq!(dana.vaults().await.vaults.len(), 0);
+    for path in ["rules", "pending-grants"] {
+        expect_error(
+            dana.get(&format!("/vaults/{}/{path}", w.vault)).await,
+            404,
+            ErrorCode::NotFound,
+        )
+        .await;
+    }
+    expect_error(
+        dana.get(&format!("/vaults/{}/members", w.vault)).await,
+        404,
+        ErrorCode::NotFound,
+    )
+    .await;
+    expect_event(
+        &mut dana_stream,
+        |e| matches!(e, StreamEvent::VaultGone { vault_gone } if *vault_gone == w.vault),
+    )
+    .await;
+    expect_event(&mut ada_stream, |e| {
+        matches!(e, StreamEvent::MembersChanged { members_changed } if *members_changed == w.vault)
+    })
+    .await;
+
+    // The Manager's rotation removes her, like an administrator-removed
+    // member.
+    let rotation = w
+        .ada
+        .post(
+            &format!("/vaults/{}/rotations", w.vault),
+            &StartRotationRequest {
+                new_key_id: 2,
+                base_seq: w.ada.state(w.vault).await.head_seq,
+            },
+        )
+        .await
+        .json::<StartRotationResponse>()
+        .await
+        .unwrap()
+        .rotation_id;
+    let mut state = w.ada.state(w.vault).await;
+    // Without removing her, the commit is refused.
+    let rotate = |state: &halo_vault_log::LogState| EntryBody::Rotate {
+        key_id: state.key_id + 1,
+        vk_commit: [21; 32],
+        cak_key_id: state.cak_key_id + 1,
+        cak_commit: [22; 32],
+        members: Vec::new(),
+    };
+    let entry = sign_entry(
+        &w.ada.keys,
+        state.next_entry(w.ada.id(), 1_700_000_200, rotate(&state)),
+    );
+    let grants = [
+        grant_keys(w.ada.id(), true, &[]),
+        grant_keys(eli.id(), true, &[]),
+        grant_keys(dana.id(), true, &[]),
+    ];
+    let resp = w
+        .ada
+        .post(
+            &format!("/vaults/{}/rotations/{rotation}/commit", w.vault),
+            &CommitRotationRequest {
+                entries: vec![Blob(entry.to_bytes().to_vec())],
+                grants: grants[..2].to_vec(),
+            },
+        )
+        .await;
+    expect_error(resp, 400, ErrorCode::LogInvalid).await;
+    let remove = sign_entry(
+        &w.ada.keys,
+        state.next_entry(
+            w.ada.id(),
+            1_700_000_201,
+            EntryBody::Remove { user: dana.id() },
+        ),
+    );
+    state.apply(&remove).unwrap();
+    let mut entries = vec![Blob(remove.to_bytes().to_vec())];
+    let entry = sign_entry(
+        &w.ada.keys,
+        state.next_entry(w.ada.id(), 1_700_000_202, rotate(&state)),
+    );
+    entries.push(Blob(entry.to_bytes().to_vec()));
+    let resp = w
+        .ada
+        .post(
+            &format!("/vaults/{}/rotations/{rotation}/commit", w.vault),
+            &CommitRotationRequest {
+                entries,
+                grants: grants[..2].to_vec(),
+            },
+        )
+        .await;
+    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
+    let members = w.ada.members(w.vault).await;
+    assert!(!members.rotation_due);
+    assert!(members.members.iter().all(|m| m.user_id != dana.id()));
+}
+
+/// `Some(true)` for an accepted push, `Some(false)` for a forbidden one.
+trait PushResultExt {
+    fn is_ok_or_forbidden(&self) -> Option<bool>;
+}
+impl PushResultExt for PushResult {
+    fn is_ok_or_forbidden(&self) -> Option<bool> {
+        match self {
+            PushResult::Ok { .. } => Some(true),
+            PushResult::Forbidden { .. } => Some(false),
+            _ => None,
+        }
+    }
+}
+
+#[tokio::test]
+async fn a_directory_users_sign_in_applies_their_new_groups_at_once() {
+    let w = world().await;
+    let dana = w.directory_user("dana", true).await;
+    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::All))
+        .await;
+    w.fulfil(&dana, Role::Viewer, Scope::All, &[1]).await;
+    w.remove_from("halo-ops", "dana");
+    // No sync: the sign-in itself re-reads her groups.
+    let _again = w.directory_user("dana", false).await;
+    let row = w.member(&w.ada, dana.id()).await;
+    assert_eq!(row.removed_reason, Some(RemovedReason::Directory));
+    assert!(w.ada.members(w.vault).await.rotation_due);
+}
+
+// ---- Narrowing (R5)
+
+#[tokio::test]
+async fn a_scope_that_narrows_departs_the_member_and_leaves_a_pending_grant() {
+    let w = world().await;
+    let dana = w.directory_user("dana", true).await;
+    w.add_rule(w.rule(1, "halo-ops", Role::Editor, Scope::All))
+        .await;
+    w.add_rule(w.rule(2, "halo-users", Role::Viewer, Scope::None))
+        .await;
+    assert_eq!(
+        w.fulfil(&dana, Role::Editor, Scope::All, &[1, 2])
+            .await
+            .status(),
+        200
+    );
+    assert!(w.pending_users().await.is_empty());
+
+    // Rule 1 goes: the result narrows from Editor/All to Viewer/None.
+    let resp = w.remove_rule(1).await;
+    assert_eq!(resp.status(), 200);
+    let done: api::AppendLogResponse = resp.json().await.unwrap();
+    assert!(done.rotation_due);
+    let row = w.member(&w.ada, dana.id()).await;
+    assert_eq!(row.removed_reason, Some(RemovedReason::Directory));
+    let pending = w.pending(&w.ada).await;
+    assert_eq!(pending.len(), 1);
+    assert_eq!(pending[0].role, api::Role::Viewer);
+    assert_eq!(pending[0].scope, api::Scope::None);
+    assert_eq!(pending[0].rule_ids, [Uuid::from_u128(2)]);
+    assert_eq!(dana.vaults().await.vaults.len(), 0);
+}
+
+#[tokio::test]
+async fn a_role_that_narrows_alone_updates_the_grant_and_waits_for_a_change() {
+    let w = world().await;
+    let dana = w.directory_user("dana", true).await;
+    w.add_rule(w.rule(1, "halo-ops", Role::Editor, Scope::All))
+        .await;
+    w.add_rule(w.rule(2, "halo-users", Role::Viewer, Scope::All))
+        .await;
+    assert_eq!(
+        w.fulfil(&dana, Role::Editor, Scope::All, &[1, 2])
+            .await
+            .status(),
+        200
+    );
+    assert_eq!(
+        push(&dana, w.vault, rec("n1", "node"))
+            .await
+            .is_ok_or_forbidden(),
+        Some(true)
+    );
+
+    let mut dana_stream = open_stream(&w.server, &dana.session).await;
+    w.remove_from("halo-ops", "dana");
+    let status = w.sync().await;
+    assert_eq!(status.counts.removed, 0);
+    assert_eq!(status.counts.pending, 1);
+
+    // Not departed, no rotation: the role is simply the narrower one.
+    let row = w.member(&w.ada, dana.id()).await;
+    assert_eq!(row.role, api::Role::Viewer);
+    assert_eq!(row.removed_reason, None);
+    assert!(!w.ada.members(w.vault).await.rotation_due);
+    assert_eq!(
+        push(&dana, w.vault, rec("n2", "node"))
+            .await
+            .is_ok_or_forbidden(),
+        Some(false),
+        "a Viewer can't write nodes"
+    );
+    expect_event(&mut dana_stream, |e| {
+        matches!(e, StreamEvent::MembersChanged { members_changed } if *members_changed == w.vault)
+    })
+    .await;
+    // A pending change to Viewer/All via rule 2 awaits a Manager.
+    let pending = w.pending(&w.ada).await;
+    assert_eq!(pending.len(), 1);
+    assert_eq!(pending[0].role, api::Role::Viewer);
+    assert_eq!(pending[0].rule_ids, [Uuid::from_u128(2)]);
+    // A second recompute neither repeats nor loses it.
+    w.sync().await;
+    assert_eq!(w.pending(&w.ada).await.len(), 1);
+    assert_eq!(w.member(&w.ada, dana.id()).await.role, api::Role::Viewer);
+
+    // The Manager's change makes the log agree and clears it.
+    let mut body = Account::change_body(w.vault, dana.id(), Role::Viewer, Scope::All);
+    if let EntryBody::Change { via_rules, .. } = &mut body {
+        *via_rules = vec![Uuid::from_u128(2)];
+    }
+    w.ada.append_ok(w.vault, body, None).await;
+    assert!(w.pending(&w.ada).await.is_empty());
+    let row = w.member(&w.ada, dana.id()).await;
+    assert_eq!(row.role, api::Role::Viewer);
+    assert_eq!(row.via_rules, [Uuid::from_u128(2)]);
+}
+
+#[tokio::test]
+async fn a_role_returning_to_the_logs_is_restored() {
+    let w = world().await;
+    let dana = w.directory_user("dana", true).await;
+    w.add_rule(w.rule(1, "halo-ops", Role::Editor, Scope::All))
+        .await;
+    w.add_rule(w.rule(2, "halo-users", Role::Viewer, Scope::All))
+        .await;
+    w.fulfil(&dana, Role::Editor, Scope::All, &[1, 2]).await;
+    let dn = w.dir.user("dana").unwrap().dn;
+    w.dir.remove_member("halo-ops", &dn);
+    w.sync().await;
+    assert_eq!(w.member(&w.ada, dana.id()).await.role, api::Role::Viewer);
+    w.dir.add_member("halo-ops", &dn);
+    w.sync().await;
+    assert_eq!(w.member(&w.ada, dana.id()).await.role, api::Role::Editor);
+    assert!(w.pending(&w.ada).await.is_empty());
+}
+
+// ---- An administrator deletes a rule (R7)
+
+#[tokio::test]
+async fn an_admin_deleting_a_rule_stops_its_grants_and_cuts_off_its_members() {
+    let w = world().await;
+    let dana = w.directory_user("dana", true).await;
+    let _eli = w.directory_user("eli", true).await;
+    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::None))
+        .await;
+    assert_eq!(
+        w.fulfil(&dana, Role::Viewer, Scope::None, &[1])
+            .await
+            .status(),
+        200
+    );
+    assert_eq!(w.pending_users().await, ["eli"]);
+
+    let mut stream = open_stream(&w.server, &w.ada.session).await;
+    assert!(
+        halo_server::rules::admin_delete_rule(&w.server.state, w.vault, Uuid::from_u128(1))
+            .await
+            .unwrap()
+    );
+    assert!(
+        !halo_server::rules::admin_delete_rule(&w.server.state, w.vault, Uuid::from_u128(1))
+            .await
+            .unwrap(),
+        "already deleted"
+    );
+    let rules = w.rules(&w.ada).await.rules;
+    assert!(rules[0].admin_removed);
+    assert!(w.pending_users().await.is_empty());
+    let row = w.member(&w.ada, dana.id()).await;
+    assert_eq!(row.removed_reason, Some(RemovedReason::Directory));
+    assert!(w.ada.members(w.vault).await.rotation_due);
+    expect_event(&mut stream, |e| {
+        matches!(e, StreamEvent::MembersChanged { members_changed } if *members_changed == w.vault)
+    })
+    .await;
+
+    // The Manager's app signs the rule_remove; the row goes.
+    assert_eq!(w.remove_rule(1).await.status(), 200);
+    assert!(w.rules(&w.ada).await.rules.is_empty());
+}
+
+// ---- The group search
+
+#[tokio::test]
+async fn the_group_search_is_for_managers_and_needs_a_directory() {
+    let w = world().await;
+    let nobody = Account::new(&w.server, "nobody").await;
+    expect_error(
+        nobody.get("/directory/groups?q=halo").await,
+        403,
+        ErrorCode::Forbidden,
+    )
+    .await;
+
+    let resp = w.ada.get("/directory/groups?q=halo").await;
+    assert_eq!(resp.status(), 200);
+    let found: api::GroupsResponse = resp.json().await.unwrap();
+    let mut names: Vec<_> = found.groups.iter().map(|g| g.name.clone()).collect();
+    names.sort();
+    assert_eq!(names, ["halo-admins", "halo-ops", "halo-users"]);
+    assert!(found.groups.iter().all(|g| g.dn.starts_with("cn=halo-")));
+
+    // An empty prefix lists them all, at most 50.
+    for n in 0..60 {
+        w.dir.add_group(&format!("team-{n:02}"));
+    }
+    let all: api::GroupsResponse = w
+        .ada
+        .get("/directory/groups?q=")
+        .await
+        .json()
+        .await
+        .unwrap();
+    assert_eq!(all.groups.len(), 50);
+    let all: api::GroupsResponse = w.ada.get("/directory/groups").await.json().await.unwrap();
+    assert_eq!(all.groups.len(), 50);
+
+    // The directory down is a 503.
+    w.ldap.set_unreachable(true);
+    expect_error(
+        w.ada.get("/directory/groups?q=halo").await,
+        503,
+        ErrorCode::DirectoryUnavailable,
+    )
+    .await;
+}
+
+#[tokio::test]
+async fn the_group_search_without_a_directory_is_not_found() {
+    let server = TestServer::start().await;
+    let ada = Account::new(&server, "ada").await;
+    let nobody = Account::new(&server, "nobody").await;
+    ada.create_vault(&server, Uuid::new_v4()).await;
+    expect_error(
+        ada.get("/directory/groups?q=x").await,
+        404,
+        ErrorCode::NoDirectory,
+    )
+    .await;
+    // Authorisation first: a non-Manager learns nothing about the directory.
+    expect_error(
+        nobody.get("/directory/groups?q=x").await,
+        403,
+        ErrorCode::Forbidden,
+    )
+    .await;
+}
+
+// ---- Manual removals stick
+
+#[tokio::test]
+async fn a_manual_removal_sticks_until_the_user_leaves_and_rejoins_the_group() {
+    let w = world().await;
+    let dana = w.directory_user("dana", true).await;
+    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::None))
+        .await;
+    assert_eq!(
+        w.fulfil(&dana, Role::Viewer, Scope::None, &[1])
+            .await
+            .status(),
+        200
+    );
+    // The Manager removes her by hand while she is still in the group.
+    w.ada
+        .append_ok(w.vault, EntryBody::Remove { user: dana.id() }, None)
+        .await;
+    assert!(w.pending_users().await.is_empty());
+    w.sync().await;
+    assert!(w.pending_users().await.is_empty(), "still in the group");
+    // Leaving the group lifts the exclusion; re-joining offers her again.
+    w.remove_from("halo-ops", "dana");
+    w.sync().await;
+    assert!(w.pending_users().await.is_empty());
+    let dn = w.dir.user("dana").unwrap().dn;
+    w.dir.add_member("halo-ops", &dn);
+    w.sync().await;
+    assert_eq!(w.pending_users().await, ["dana"]);
+}
+
+#[tokio::test]
+async fn leaving_by_yourself_sticks_the_same_way() {
+    let w = world().await;
+    let dana = w.directory_user("dana", true).await;
+    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::None))
+        .await;
+    assert_eq!(
+        w.fulfil(&dana, Role::Viewer, Scope::None, &[1])
+            .await
+            .status(),
+        200
+    );
+    assert_eq!(dana.leave(w.vault).await.status(), 204);
+    w.sync().await;
+    assert!(w.pending_users().await.is_empty());
+    w.remove_from("halo-ops", "dana");
+    w.sync().await;
+    let dn = w.dir.user("dana").unwrap().dn;
+    w.dir.add_member("halo-ops", &dn);
+    w.sync().await;
+    assert_eq!(w.pending_users().await, ["dana"]);
+}
+
+#[tokio::test]
+async fn adding_an_excluded_user_by_hand_lifts_the_exclusion() {
+    let w = world().await;
+    let dana = w.directory_user("dana", true).await;
+    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::None))
+        .await;
+    w.fulfil(&dana, Role::Viewer, Scope::None, &[1]).await;
+    w.ada
+        .append_ok(w.vault, EntryBody::Remove { user: dana.id() }, None)
+        .await;
+    assert_eq!(excluded(&w).await, [dana.id()]);
+    let body = w.ada.add_body(w.vault, &dana, Role::Editor, Scope::All);
+    w.ada
+        .append_ok(w.vault, body, Some(grant_keys(dana.id(), true, &[])))
+        .await;
+    assert!(excluded(&w).await.is_empty());
+}
+
+// ---- Fulfilments the server's rules don't support (403)
+
+#[tokio::test]
+async fn a_fulfilment_other_than_the_computed_result_is_refused_before_anything_is_written() {
+    let w = world().await;
+    let dana = w.directory_user("dana", true).await;
+    let eli = w.directory_user("eli", false).await; // no key pair
+    let fay = w.directory_user("fay", true).await; // not in halo-ops
+    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::None))
+        .await;
+    w.add_rule(w.rule(2, "halo-users", Role::Editor, Scope::All))
+        .await;
+    let head = w.ada.state(w.vault).await.head_seq;
+    // Dana's result is Editor/All; rule 1 alone is a valid entry but not hers.
+    let resp = w.fulfil(&dana, Role::Viewer, Scope::None, &[1]).await;
+    expect_error(resp, 403, ErrorCode::Forbidden).await;
+    // A user without a key pair, and one outside the rule's group.
+    let resp = w.fulfil(&eli, Role::Viewer, Scope::None, &[1]).await;
+    expect_error(resp, 403, ErrorCode::Forbidden).await;
+    let resp = w.fulfil(&fay, Role::Viewer, Scope::None, &[1]).await;
+    expect_error(resp, 403, ErrorCode::Forbidden).await;
+    // Nothing was written.
+    assert_eq!(w.ada.state(w.vault).await.head_seq, head);
+    assert_eq!(w.ada.members(w.vault).await.members.len(), 1);
+    // The computed result goes through.
+    let resp = w.fulfil(&dana, Role::Editor, Scope::All, &[1, 2]).await;
+    assert_eq!(resp.status(), 200);
+    // A change to anything else is refused too.
+    let mut body = Account::change_body(w.vault, dana.id(), Role::Viewer, Scope::None);
+    if let EntryBody::Change { via_rules, .. } = &mut body {
+        *via_rules = vec![Uuid::from_u128(1)];
+    }
+    let resp = w.ada.append(w.vault, body, None).await;
+    expect_error(resp, 403, ErrorCode::Forbidden).await;
+}
+
+// ---- Recomputes after a refresh re-check and a rotation
+
+#[tokio::test]
+async fn the_refresh_recheck_applies_new_groups() {
+    let w = world().await;
+    let dana = w.directory_user("dana", true).await;
+    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::All))
+        .await;
+    w.fulfil(&dana, Role::Viewer, Scope::All, &[1]).await;
+    let mut stream = open_stream(&w.server, &dana.session).await;
+    w.remove_from("halo-ops", "dana");
+    halo_server::directory_check::check_user(&w.server.state, dana.id())
+        .await
+        .unwrap();
+    let row = w.member(&w.ada, dana.id()).await;
+    assert_eq!(row.removed_reason, Some(RemovedReason::Directory));
+    expect_event(
+        &mut stream,
+        |e| matches!(e, StreamEvent::VaultGone { vault_gone } if *vault_gone == w.vault),
+    )
+    .await;
+}
+
+#[tokio::test]
+async fn a_rotation_removing_a_narrowed_member_keeps_her_pending_grant() {
+    let w = world().await;
+    let dana = w.directory_user("dana", true).await;
+    w.add_rule(w.rule(1, "halo-ops", Role::Editor, Scope::All))
+        .await;
+    w.add_rule(w.rule(2, "halo-users", Role::Viewer, Scope::None))
+        .await;
+    w.fulfil(&dana, Role::Editor, Scope::All, &[1, 2]).await;
+    w.remove_rule(1).await; // narrows: departed + pending Viewer/None
+    assert_eq!(w.pending_users().await, ["dana"]);
+
+    let rotation = w
+        .ada
+        .post(
+            &format!("/vaults/{}/rotations", w.vault),
+            &StartRotationRequest {
+                new_key_id: 2,
+                base_seq: w.ada.state(w.vault).await.head_seq,
+            },
+        )
+        .await
+        .json::<StartRotationResponse>()
+        .await
+        .unwrap()
+        .rotation_id;
+    let mut state = w.ada.state(w.vault).await;
+    let remove = sign_entry(
+        &w.ada.keys,
+        state.next_entry(
+            w.ada.id(),
+            1_700_000_201,
+            EntryBody::Remove { user: dana.id() },
+        ),
+    );
+    state.apply(&remove).unwrap();
+    let rotate = sign_entry(
+        &w.ada.keys,
+        state.next_entry(
+            w.ada.id(),
+            1_700_000_202,
+            EntryBody::Rotate {
+                key_id: state.key_id + 1,
+                vk_commit: [21; 32],
+                cak_key_id: state.cak_key_id + 1,
+                cak_commit: [22; 32],
+                members: Vec::new(),
+            },
+        ),
+    );
+    let resp = w
+        .ada
+        .post(
+            &format!("/vaults/{}/rotations/{rotation}/commit", w.vault),
+            &CommitRotationRequest {
+                entries: vec![
+                    Blob(remove.to_bytes().to_vec()),
+                    Blob(rotate.to_bytes().to_vec()),
+                ],
+                grants: vec![grant_keys(w.ada.id(), true, &[])],
+            },
+        )
+        .await;
+    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
+    // Cut off by the directory, not removed by hand: she is offered again.
+    assert_eq!(w.pending_users().await, ["dana"]);
+    let resp = w.fulfil(&dana, Role::Viewer, Scope::None, &[2]).await;
+    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
+    assert!(w.pending_users().await.is_empty());
+}
+
+async fn excluded(w: &World) -> Vec<Uuid> {
+    let vault = w.vault;
+    w.server
+        .state
+        .db()
+        .run(move |conn| store::exclusions(conn, vault))
+        .await
+        .unwrap()
+}
+
+/// Starts a rotation and commits it removing `user` (a departed member),
+/// leaving `keep` (all scope All) and `ada`.
+async fn rotate_removing(w: &World, user: Uuid, keep: &[Uuid]) {
+    let rotation = w
+        .ada
+        .post(
+            &format!("/vaults/{}/rotations", w.vault),
+            &StartRotationRequest {
+                new_key_id: w.ada.members(w.vault).await.key_id + 1,
+                base_seq: w.ada.state(w.vault).await.head_seq,
+            },
+        )
+        .await
+        .json::<StartRotationResponse>()
+        .await
+        .unwrap()
+        .rotation_id;
+    let mut state = w.ada.state(w.vault).await;
+    let remove = sign_entry(
+        &w.ada.keys,
+        state.next_entry(w.ada.id(), 1_700_000_301, EntryBody::Remove { user }),
+    );
+    state.apply(&remove).unwrap();
+    let rotate = sign_entry(
+        &w.ada.keys,
+        state.next_entry(
+            w.ada.id(),
+            1_700_000_302,
+            EntryBody::Rotate {
+                key_id: state.key_id + 1,
+                vk_commit: [21; 32],
+                cak_key_id: state.cak_key_id + 1,
+                cak_commit: [22; 32],
+                members: Vec::new(),
+            },
+        ),
+    );
+    let mut grants = vec![grant_keys(w.ada.id(), true, &[])];
+    grants.extend(keep.iter().map(|u| grant_keys(*u, true, &[])));
+    let resp = w
+        .ada
+        .post(
+            &format!("/vaults/{}/rotations/{rotation}/commit", w.vault),
+            &CommitRotationRequest {
+                entries: vec![
+                    Blob(remove.to_bytes().to_vec()),
+                    Blob(rotate.to_bytes().to_vec()),
+                ],
+                grants,
+            },
+        )
+        .await;
+    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
+}
+
+#[tokio::test]
+async fn an_admin_removal_sticks_like_a_managers() {
+    let w = world().await;
+    let dana = w.directory_user("dana", true).await;
+    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::All))
+        .await;
+    assert_eq!(
+        w.fulfil(&dana, Role::Viewer, Scope::All, &[1])
+            .await
+            .status(),
+        200
+    );
+    halo_server::admin::remove_member(&w.server.state, w.vault, dana.id())
+        .await
+        .unwrap();
+    assert!(w.pending_users().await.is_empty());
+    rotate_removing(&w, dana.id(), &[]).await;
+    w.sync().await;
+    assert!(w.pending_users().await.is_empty(), "still in the group");
+    w.remove_from("halo-ops", "dana");
+    w.sync().await;
+    let dn = w.dir.user("dana").unwrap().dn;
+    w.dir.add_member("halo-ops", &dn);
+    w.sync().await;
+    assert_eq!(w.pending_users().await, ["dana"]);
+}
+
+#[tokio::test]
+async fn deleting_a_vault_clears_its_exclusions() {
+    let w = world().await;
+    let dana = w.directory_user("dana", true).await;
+    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::All))
+        .await;
+    w.fulfil(&dana, Role::Viewer, Scope::All, &[1]).await;
+    w.ada
+        .append_ok(w.vault, EntryBody::Remove { user: dana.id() }, None)
+        .await;
+    assert_eq!(excluded(&w).await, [dana.id()]);
+    let (vault, now) = (w.vault, w.server.state.now());
+    w.server
+        .state
+        .db()
+        .run(move |conn| store::delete_vault(conn, vault, now))
+        .await
+        .unwrap();
+    assert!(excluded(&w).await.is_empty());
+}
+
+#[tokio::test]
+async fn an_admin_disabling_a_user_withdraws_their_pending_grant() {
+    let w = world().await;
+    let dana = w.directory_user("dana", true).await;
+    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::All))
+        .await;
+    assert_eq!(w.pending_users().await, ["dana"]);
+    let mut stream = open_stream(&w.server, &w.ada.session).await;
+    halo_server::admin::set_disabled(&w.server.state, dana.id(), true)
+        .await
+        .unwrap();
+    assert!(w.pending_users().await.is_empty());
+    halo_server::admin::set_disabled(&w.server.state, dana.id(), false)
+        .await
+        .unwrap();
+    assert_eq!(w.pending_users().await, ["dana"]);
+    expect_event(&mut stream, |e| {
+        matches!(e, StreamEvent::PendingGrants { pending_grants } if *pending_grants == w.vault)
+    })
+    .await;
+    // Deleting the user clears it too.
+    halo_server::admin::delete_user(
+        &w.server.state,
+        dana.id(),
+        halo_server::admin::VaultDisposition::Keep,
+    )
+    .await
+    .unwrap();
+    assert!(w.pending_users().await.is_empty());
+}
+
+#[tokio::test]
+async fn a_fulfilment_names_exactly_the_rules_the_user_matches() {
+    let w = world().await;
+    let dana = w.directory_user("dana", true).await;
+    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::None))
+        .await;
+    w.add_rule(w.rule(2, "halo-users", Role::Viewer, Scope::None))
+        .await;
+    // Rule 3's group isn't hers.
+    w.add_rule(w.rule(3, "halo-admins", Role::Viewer, Scope::None))
+        .await;
+    for via in [&[1][..], &[1, 2, 3][..]] {
+        let resp = w.fulfil(&dana, Role::Viewer, Scope::None, via).await;
+        expect_error(resp, 403, ErrorCode::Forbidden).await;
+    }
+    let resp = w.fulfil(&dana, Role::Viewer, Scope::None, &[1, 2]).await;
+    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
+}
diff --git a/crates/server/tests/common/shared.rs b/crates/server/tests/common/shared.rs
index 30d9d6e9f6abae1490252da3e68ee20154e0eb79..fdc5e4ff4509d289d10cc1b508af2fca3739f312 100644
--- a/crates/server/tests/common/shared.rs
+++ b/crates/server/tests/common/shared.rs
@@ -44,6 +44,30 @@ impl Account {
         }
     }
 
+    /// An account for a session that already exists (a directory user's),
+    /// uploading its [`keys_for`] key pair only when `upload_keys`.
+    pub async fn adopt(
+        server: &TestServer,
+        name: &str,
+        session: SignInResponse,
+        upload_keys: bool,
+    ) -> Account {
+        if upload_keys {
+            ensure_keys(server, &session).await;
+        }
+        Account {
+            api: server.api(""),
+            name: name.into(),
+            keys: keys_for(session.user_id),
+            session,
+        }
+    }
+
+    /// Uploads this account's key pair (if it has none).
+    pub async fn upload_keys(&self) {
+        super::ensure_keys_at(&self.api, &self.session).await;
+    }
+
     pub fn id(&self) -> Uuid {
         self.session.user_id
     }
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
feat(server): accept group rules and keep pending grants for Managers

Rule entries and via_rules adds/changes are accepted and mirrored; rules::recompute
keeps each vault's pending grants and applies the spec 5.5 cut-offs (departed
for the directory, role-only narrowing, admin rule deletion), run after appends,
sign-in, refresh re-check, key pair upload, rotation commit and the sync. A
manual removal or leave sticks (rule_exclusions, migration v5) until the user
stops matching every rule or is added by hand; fulfilments that differ from the
server's computed result are refused with 403. Adds GET /directory/groups,
/vaults/{v}/rules and /vaults/{v}/pending-grants and the pending_grants poke.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````

### Task 7: feat(server): add the LDAP page to the web admin

**Draft commit:** `0127e2a` (the tree this task must reproduce outside `docs/`).

**Files:**
- Create `crates/server/src/web/ldap.rs`
- Modify `crates/server/src/web/mod.rs`
- Modify `crates/server/src/web/session.rs`
- Modify `crates/server/src/web/settings.rs`
- Modify `crates/server/src/web/snapshots.rs`
- Modify `crates/server/static/admin.css`
- Modify `crates/server/templates/admin.html`
- Create `crates/server/templates/ldap.html`
- Modify `crates/server/templates/settings.html`
- Modify `crates/server/tests/snapshots/devices.html`
- Modify `crates/server/tests/snapshots/devices_empty.html`
- Modify `crates/server/tests/snapshots/invite.html`
- Modify `crates/server/tests/snapshots/invite_done.html`
- Create `crates/server/tests/snapshots/ldap_empty.html`
- Create `crates/server/tests/snapshots/ldap_env_password.html`
- Create `crates/server/tests/snapshots/ldap_filled.html`
- Create `crates/server/tests/snapshots/ldap_sync_failed.html`
- Create `crates/server/tests/snapshots/ldap_sync_paused.html`
- Create `crates/server/tests/snapshots/ldap_test_fail.html`
- Create `crates/server/tests/snapshots/ldap_test_pass.html`
- Modify `crates/server/tests/snapshots/message.html`
- Modify `crates/server/tests/snapshots/settings.html`
- Modify `crates/server/tests/snapshots/settings_error.html`
- Modify `crates/server/tests/snapshots/setup_done.html`
- Modify `crates/server/tests/snapshots/setup_done_reset.html`
- Modify `crates/server/tests/snapshots/setup_first_admin.html`
- Modify `crates/server/tests/snapshots/setup_reset_admin.html`
- Modify `crates/server/tests/snapshots/signin.html`
- Modify `crates/server/tests/snapshots/signin_enrol.html`
- Modify `crates/server/tests/snapshots/signin_enrol_error.html`
- Modify `crates/server/tests/snapshots/signin_error.html`
- Modify `crates/server/tests/snapshots/user.html`
- Modify `crates/server/tests/snapshots/user_delete.html`
- Modify `crates/server/tests/snapshots/user_delete_no_vaults.html`
- Modify `crates/server/tests/snapshots/user_no_keys.html`
- Modify `crates/server/tests/snapshots/users.html`
- Modify `crates/server/tests/snapshots/users_error.html`
- Modify `crates/server/tests/snapshots/users_invite_link.html`
- Modify `crates/server/tests/snapshots/vault.html`
- Modify `crates/server/tests/snapshots/vault_rotation_pending.html`
- Modify `crates/server/tests/snapshots/vaults.html`
- Modify `crates/server/tests/snapshots/vaults_empty.html`
- Create `crates/server/tests/web_ldap.rs`
- Create `crates/server/tests/web_ldap_env.rs`

**Interfaces:**
- Routes: `GET/POST /admin/ldap`, `POST /admin/ldap/test`, `/admin/ldap/preset`, `/admin/ldap/sync`, `/admin/ldap/sync/apply`; the sessions form gains the directory sync interval.

**Tests:** Snapshots of the page states; the bind password never rendered; CSRF; enabling refused when the test fails; a changed target needs the password re-typed (no bind reaches the new server otherwise), also with `HALO_LDAP_BIND_PASSWORD`; a failed reload warns; directory strings escaped; interval bounds.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/server/src/web/ldap.rs b/crates/server/src/web/ldap.rs
new file mode 100644
index 0000000000000000000000000000000000000000..41184ba8286e137548f79af53307993a071ba6e0
--- /dev/null
+++ b/crates/server/src/web/ldap.rs
@@ -0,0 +1,811 @@
+//! The Directory page (`/admin/ldap`): the LDAP / Active Directory settings
+//! form, "Test connection", preset defaults, and the sync panel (spec §6).
+//!
+//! The bind password is never rendered back: the field is always empty, an
+//! empty submission keeps the stored password, and `HALO_LDAP_BIND_PASSWORD`
+//! (when set) overrides it and disables the field. Test connection, preset
+//! fill and a refused save re-render the page with the unsaved form values
+//! (no redirect); a successful save and the sync buttons redirect.
+
+use std::time::Duration;
+
+use askama::Template;
+use axum::extract::State;
+use axum::http::StatusCode;
+use axum::response::Response;
+use axum::Extension;
+use halo_server_ldap::{
+    test_connection, LdapSettings, Preset, Provisioning, StepStatus, TestReport,
+};
+use serde::Deserialize;
+
+use super::flash::Flash;
+use super::format::when_opt;
+use super::session::{same_secret, AdminAuth, AdminPost, NoFields};
+use super::{error_text, redirect_with, render, Flashes, Nav};
+use crate::admin::AdminError;
+use crate::store::{self, SyncOutcome, SyncStatus};
+use crate::AppState;
+
+const LDAP: &str = "/admin/ldap";
+
+/// Bounds "Test connection" and the test before enabling, so the page can't
+/// hang: the client times out each connect at 5 s and each operation at 10 s,
+/// and a test makes a handful of operations per URL.
+const TEST_TIMEOUT: Duration = Duration::from_secs(60);
+
+/// The form's fields as typed.
+#[derive(Debug, Clone, Default, Deserialize)]
+pub struct LdapForm {
+    #[serde(default)]
+    enabled: Option<String>,
+    #[serde(default)]
+    urls: String,
+    #[serde(default)]
+    allow_unencrypted: Option<String>,
+    #[serde(default)]
+    custom_ca_pem: String,
+    #[serde(default)]
+    custom_ca_only: Option<String>,
+    #[serde(default)]
+    bind_dn: String,
+    #[serde(default)]
+    bind_password: String,
+    #[serde(default)]
+    preset: String,
+    #[serde(default)]
+    user_base: String,
+    #[serde(default)]
+    user_filter: String,
+    #[serde(default)]
+    username_attr: String,
+    #[serde(default)]
+    id_attr: String,
+    #[serde(default)]
+    disabled_filter: String,
+    #[serde(default)]
+    group_base: String,
+    #[serde(default)]
+    membership_filter: String,
+    #[serde(default)]
+    group_name_attr: String,
+    #[serde(default)]
+    required_group: String,
+    #[serde(default)]
+    admin_group: String,
+    #[serde(default)]
+    provisioning: String,
+    #[serde(default)]
+    require_totp: Option<String>,
+    #[serde(default)]
+    test_username: String,
+    /// The preset button pressed (`/admin/ldap/preset`).
+    #[serde(default)]
+    fill: String,
+}
+
+fn preset_from(text: &str) -> Preset {
+    if text == "generic" {
+        Preset::Generic
+    } else {
+        Preset::ActiveDirectory
+    }
+}
+
+fn non_empty(text: &str) -> Option<String> {
+    let text = text.trim();
+    (!text.is_empty()).then(|| text.to_string())
+}
+
+impl LdapForm {
+    /// The settings the form describes. The password is left empty here
+    /// ([`Self::bind_password`] is applied by the caller).
+    fn to_settings(&self) -> LdapSettings {
+        let mut settings = LdapSettings::preset_defaults(preset_from(&self.preset));
+        settings.enabled = self.enabled.is_some();
+        settings.urls = self
+            .urls
+            .lines()
+            .map(str::trim)
+            .filter(|l| !l.is_empty())
+            .map(str::to_string)
+            .collect();
+        settings.allow_unencrypted = self.allow_unencrypted.is_some();
+        settings.custom_ca_pem = non_empty(&self.custom_ca_pem);
+        settings.custom_ca_only = self.custom_ca_only.is_some();
+        settings.bind_dn = self.bind_dn.trim().to_string();
+        settings.user_base = self.user_base.trim().to_string();
+        settings.user_filter = self.user_filter.trim().to_string();
+        settings.username_attr = self.username_attr.trim().to_string();
+        settings.id_attr = self.id_attr.trim().to_string();
+        settings.disabled_filter = self.disabled_filter.trim().to_string();
+        settings.group_base = self.group_base.trim().to_string();
+        settings.membership_filter = self.membership_filter.trim().to_string();
+        settings.group_name_attr = self.group_name_attr.trim().to_string();
+        settings.required_group = non_empty(&self.required_group);
+        settings.admin_group = non_empty(&self.admin_group);
+        settings.provisioning = if self.provisioning == "admin_added" {
+            Provisioning::AdminAdded
+        } else {
+            Provisioning::Automatic
+        };
+        settings.require_totp = self.require_totp.is_some();
+        settings
+    }
+
+    fn test_user(&self) -> Option<String> {
+        non_empty(&self.test_username)
+    }
+}
+
+/// The form fields as the template shows them. Never holds the password.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub(crate) struct FormView {
+    pub enabled: bool,
+    /// One per line.
+    pub urls: String,
+    pub allow_unencrypted: bool,
+    pub custom_ca_pem: String,
+    pub custom_ca_only: bool,
+    pub bind_dn: String,
+    /// `active_directory` or `generic`.
+    pub preset: &'static str,
+    pub user_base: String,
+    pub user_filter: String,
+    pub username_attr: String,
+    pub id_attr: String,
+    pub disabled_filter: String,
+    pub group_base: String,
+    pub membership_filter: String,
+    pub group_name_attr: String,
+    pub required_group: String,
+    pub admin_group: String,
+    /// `automatic` or `admin_added`.
+    pub provisioning: &'static str,
+    pub require_totp: bool,
+}
+
+impl FormView {
+    pub(crate) fn from_settings(s: &LdapSettings) -> FormView {
+        FormView {
+            enabled: s.enabled,
+            urls: s.urls.join("\n"),
+            allow_unencrypted: s.allow_unencrypted,
+            custom_ca_pem: s.custom_ca_pem.clone().unwrap_or_default(),
+            custom_ca_only: s.custom_ca_only,
+            bind_dn: s.bind_dn.clone(),
+            preset: match s.preset {
+                Preset::ActiveDirectory => "active_directory",
+                Preset::Generic => "generic",
+            },
+            user_base: s.user_base.clone(),
+            user_filter: s.user_filter.clone(),
+            username_attr: s.username_attr.clone(),
+            id_attr: s.id_attr.clone(),
+            disabled_filter: s.disabled_filter.clone(),
+            group_base: s.group_base.clone(),
+            membership_filter: s.membership_filter.clone(),
+            group_name_attr: s.group_name_attr.clone(),
+            required_group: s.required_group.clone().unwrap_or_default(),
+            admin_group: s.admin_group.clone().unwrap_or_default(),
+            provisioning: match s.provisioning {
+                Provisioning::Automatic => "automatic",
+                Provisioning::AdminAdded => "admin_added",
+            },
+            require_totp: s.require_totp,
+        }
+    }
+
+    /// Whether to show the red "plain LDAP" banner.
+    fn unencrypted(&self) -> bool {
+        self.allow_unencrypted
+            && self
+                .urls
+                .lines()
+                .any(|l| l.trim().to_ascii_lowercase().starts_with("ldap://"))
+    }
+}
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub(crate) struct StepView {
+    pub symbol: &'static str,
+    pub class: &'static str,
+    pub name: String,
+    pub millis: u64,
+    pub detail: String,
+}
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub(crate) struct CertView {
+    pub subject: String,
+    pub issuer: String,
+    pub not_after: String,
+}
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub(crate) struct TestUserView {
+    pub username: String,
+    pub dn: String,
+    pub allowed: bool,
+    pub admin: bool,
+    pub disabled: bool,
+    pub groups: usize,
+}
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub(crate) struct ReportView {
+    pub passed: bool,
+    pub steps: Vec<StepView>,
+    pub certificate: Option<CertView>,
+    pub test_user: Option<TestUserView>,
+}
+
+impl ReportView {
+    /// `secret` (the bind password) is scrubbed from every detail text.
+    pub(crate) fn new(report: &TestReport, secret: &str) -> ReportView {
+        let scrub = |text: &str| {
+            if secret.is_empty() {
+                text.to_string()
+            } else {
+                text.replace(secret, "***")
+            }
+        };
+        ReportView {
+            passed: report.passed(),
+            steps: report
+                .steps
+                .iter()
+                .map(|s| StepView {
+                    symbol: match s.status {
+                        StepStatus::Ok => "\u{2713}",
+                        StepStatus::Failed => "\u{2717}",
+                        StepStatus::Skipped => "\u{2013}",
+                    },
+                    class: match s.status {
+                        StepStatus::Ok => "step-ok",
+                        StepStatus::Failed => "step-failed",
+                        StepStatus::Skipped => "step-skipped",
+                    },
+                    name: s.name.to_string(),
+                    millis: s.millis,
+                    detail: scrub(&s.detail),
+                })
+                .collect(),
+            certificate: report.certificate.as_ref().map(|c| CertView {
+                subject: scrub(&c.subject),
+                issuer: scrub(&c.issuer),
+                not_after: c.not_after.clone(),
+            }),
+            test_user: report.test_user.as_ref().map(|t| TestUserView {
+                username: scrub(&t.user.username),
+                dn: scrub(&t.user.dn),
+                allowed: t.allowed,
+                admin: t.admin,
+                disabled: t.user.disabled,
+                groups: t.user.groups.len(),
+            }),
+        }
+    }
+}
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub(crate) struct SyncView {
+    /// `Ok`, `Failed` or `Paused`.
+    pub outcome: &'static str,
+    pub class: &'static str,
+    pub finished: String,
+    pub checked: u32,
+    pub disabled: u32,
+    pub enabled: u32,
+    pub gone: u32,
+    pub pending: u32,
+    pub removed: u32,
+    /// Failed: the reason. Paused: what would change. Ok: a warning, if any.
+    pub message: Option<String>,
+    pub paused: bool,
+}
+
+impl SyncView {
+    pub(crate) fn new(status: &SyncStatus) -> SyncView {
+        let (outcome, class) = match status.outcome {
+            SyncOutcome::Ok => ("Ok", "step-ok"),
+            SyncOutcome::Failed => ("Failed", "step-failed"),
+            SyncOutcome::Paused => ("Paused", "step-failed"),
+        };
+        SyncView {
+            outcome,
+            class,
+            finished: when_opt(status.finished_at.or(status.started_at), "never"),
+            checked: status.counts.checked,
+            disabled: status.counts.disabled,
+            enabled: status.counts.enabled,
+            gone: status.counts.gone,
+            pending: status.counts.pending,
+            removed: status.counts.removed,
+            message: status.error.clone().filter(|e| !e.is_empty()),
+            paused: status.outcome == SyncOutcome::Paused,
+        }
+    }
+}
+
+#[derive(Template)]
+#[template(path = "ldap.html")]
+pub(crate) struct LdapPage {
+    pub nav: Nav,
+    pub form: FormView,
+    /// The typed test user name.
+    pub test_username: String,
+    /// A password is stored (the field stays empty).
+    pub password_stored: bool,
+    /// `HALO_LDAP_BIND_PASSWORD` is set: the field is disabled.
+    pub password_from_env: bool,
+    /// The shown form points at a different server or account than the
+    /// stored one, so the password must be typed again.
+    pub target_changed: bool,
+    pub unencrypted: bool,
+    pub report: Option<ReportView>,
+    pub sync: Option<SyncView>,
+    /// The saved settings have the directory enabled (sync buttons show).
+    pub directory_enabled: bool,
+}
+
+fn env_password() -> Option<String> {
+    std::env::var("HALO_LDAP_BIND_PASSWORD")
+        .ok()
+        .filter(|p| !p.is_empty())
+}
+
+struct Stored {
+    settings: Option<LdapSettings>,
+    sync: Option<SyncStatus>,
+}
+
+async fn load(state: &AppState) -> Result<Stored, AdminError> {
+    state
+        .db()
+        .run(|conn| {
+            Ok::<_, AdminError>(Stored {
+                settings: store::get_ldap_settings(conn)?,
+                sync: store::get_sync_status(conn)?,
+            })
+        })
+        .await
+}
+
+/// Builds the page. `form` is `None` to show the stored settings (or the
+/// Active Directory defaults when nothing was saved).
+fn build_page(
+    stored: &Stored,
+    nav: Nav,
+    form: Option<&LdapSettings>,
+    test_username: String,
+    report: Option<ReportView>,
+) -> LdapPage {
+    let default = LdapSettings::preset_defaults(Preset::ActiveDirectory);
+    let shown = form.or(stored.settings.as_ref()).unwrap_or(&default);
+    let form = FormView::from_settings(shown);
+    LdapPage {
+        nav,
+        unencrypted: form.unencrypted(),
+        form,
+        test_username,
+        password_stored: stored
+            .settings
+            .as_ref()
+            .is_some_and(|s| !s.bind_password.is_empty()),
+        password_from_env: env_password().is_some(),
+        target_changed: credentials_target_changed(shown, stored.settings.as_ref()),
+        report,
+        sync: stored.sync.as_ref().map(SyncView::new),
+        directory_enabled: stored.settings.as_ref().is_some_and(|s| s.enabled),
+    }
+}
+
+/// `GET /admin/ldap`.
+pub async fn page(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    auth: AdminAuth,
+) -> Response {
+    let (nav, _) = Nav::with_flash(&state, &flashes, &auth, "ldap");
+    let stored = match load(&state).await {
+        Ok(stored) => stored,
+        Err(err) => return super::service_error_page(&err),
+    };
+    render(
+        StatusCode::OK,
+        &build_page(&stored, nav, None, String::new(), None),
+    )
+}
+
+const REENTER: &str = "Re-enter the service account password to use a different server or account.";
+
+/// Whether the form points the service account at a different place than
+/// the stored settings (URLs, bind DN, TLS policy or CA). The stored (or
+/// environment) password must never be sent to such a target: only a password
+/// typed in the same request may be.
+pub(crate) fn credentials_target_changed(
+    form: &LdapSettings,
+    stored: Option<&LdapSettings>,
+) -> bool {
+    let Some(stored) = stored else {
+        return true;
+    };
+    let ca = |s: &LdapSettings| {
+        s.custom_ca_pem
+            .as_deref()
+            .map(str::trim)
+            .filter(|c| !c.is_empty())
+            .map(str::to_string)
+    };
+    form.urls != stored.urls
+        || form.bind_dn != stored.bind_dn
+        || form.allow_unencrypted != stored.allow_unencrypted
+        || ca(form) != ca(stored)
+        || form.custom_ca_only != stored.custom_ca_only
+}
+
+/// The password a test or an enabling save may send: unchanged target, the
+/// environment's else the typed else the stored one; changed target, only a
+/// typed one (which must equal the environment's, if that is set).
+fn password_to_send(form: &LdapForm, stored: &Stored) -> Result<String, &'static str> {
+    let changed = credentials_target_changed(&form.to_settings(), stored.settings.as_ref());
+    let env = env_password();
+    if !changed {
+        return Ok(env
+            .or_else(|| (!form.bind_password.is_empty()).then(|| form.bind_password.clone()))
+            .or_else(|| stored.settings.as_ref().map(|s| s.bind_password.clone()))
+            .unwrap_or_default());
+    }
+    if form.bind_password.is_empty() {
+        return Err(REENTER);
+    }
+    if let Some(env) = env {
+        if !same_secret(&form.bind_password, &env) {
+            return Err(REENTER);
+        }
+    }
+    Ok(form.bind_password.clone())
+}
+
+/// The password to store with a save: never the environment's; the typed
+/// one; or the stored one while the target is unchanged.
+fn password_to_store(form: &LdapForm, stored: &Stored) -> String {
+    let changed = credentials_target_changed(&form.to_settings(), stored.settings.as_ref());
+    let kept = || {
+        if changed {
+            String::new()
+        } else {
+            stored
+                .settings
+                .as_ref()
+                .map(|s| s.bind_password.clone())
+                .unwrap_or_default()
+        }
+    };
+    if env_password().is_some() || form.bind_password.is_empty() {
+        kept()
+    } else {
+        form.bind_password.clone()
+    }
+}
+
+async fn run_test(settings: &LdapSettings, test_user: Option<&str>) -> Result<TestReport, String> {
+    tokio::time::timeout(TEST_TIMEOUT, test_connection(settings, test_user))
+        .await
+        .map_err(|_| "The connection test took too long and was stopped.".to_string())
+}
+
+/// What a re-rendered page shows besides the form.
+#[derive(Default)]
+struct Msgs {
+    error: Option<String>,
+    notice: Option<String>,
+    report: Option<ReportView>,
+}
+
+impl Msgs {
+    fn error(text: impl Into<String>) -> Msgs {
+        Msgs {
+            error: Some(text.into()),
+            ..Msgs::default()
+        }
+    }
+}
+
+/// Re-renders the page with the typed values (never the password).
+fn rerender(
+    status: StatusCode,
+    stored: &Stored,
+    mut nav: Nav,
+    settings: &LdapSettings,
+    form: &LdapForm,
+    msgs: Msgs,
+) -> Response {
+    nav.error = msgs.error;
+    nav.notice = msgs.notice;
+    render(
+        status,
+        &build_page(
+            stored,
+            nav,
+            Some(settings),
+            form.test_username.clone(),
+            msgs.report,
+        ),
+    )
+}
+
+/// `POST /admin/ldap/test`: runs the connection test against the typed
+/// values. Nothing is saved.
+pub async fn test(
+    State(state): State<AppState>,
+    AdminPost { auth, form }: AdminPost<LdapForm>,
+) -> Response {
+    let stored = match load(&state).await {
+        Ok(stored) => stored,
+        Err(err) => return super::service_error_page(&err),
+    };
+    let nav = Nav::new(&auth, "ldap");
+    let shown = form.to_settings();
+    // Incomplete settings can't be tested; say what is missing.
+    if let Err(err) = shown.check_for_test() {
+        return rerender(
+            StatusCode::BAD_REQUEST,
+            &stored,
+            nav,
+            &shown,
+            &form,
+            Msgs::error(err),
+        );
+    }
+    let password = match password_to_send(&form, &stored) {
+        Ok(password) => password,
+        Err(text) => {
+            return rerender(
+                StatusCode::BAD_REQUEST,
+                &stored,
+                nav,
+                &shown,
+                &form,
+                Msgs::error(text),
+            );
+        }
+    };
+    let settings = LdapSettings {
+        bind_password: password,
+        ..shown.clone()
+    };
+    match run_test(&settings, form.test_user().as_deref()).await {
+        Ok(report) => {
+            let view = ReportView::new(&report, &settings.bind_password);
+            let (notice, error) = if view.passed {
+                (
+                    Some("The connection test passed. Nothing was saved.".to_string()),
+                    None,
+                )
+            } else {
+                (
+                    None,
+                    Some("The connection test failed. Nothing was saved.".to_string()),
+                )
+            };
+            let msgs = Msgs {
+                error,
+                notice,
+                report: Some(view),
+            };
+            rerender(StatusCode::OK, &stored, nav, &shown, &form, msgs)
+        }
+        Err(error) => rerender(
+            StatusCode::OK,
+            &stored,
+            nav,
+            &shown,
+            &form,
+            Msgs::error(error),
+        ),
+    }
+}
+
+/// `POST /admin/ldap/preset`: fills the preset's attribute names and
+/// filters into the typed values and shows them again, unsaved.
+pub async fn preset(
+    State(state): State<AppState>,
+    AdminPost { auth, form }: AdminPost<LdapForm>,
+) -> Response {
+    let stored = match load(&state).await {
+        Ok(stored) => stored,
+        Err(err) => return super::service_error_page(&err),
+    };
+    let mut settings = form.to_settings();
+    let defaults = LdapSettings::preset_defaults(preset_from(&form.fill));
+    settings.preset = defaults.preset;
+    settings.user_filter = defaults.user_filter;
+    settings.username_attr = defaults.username_attr;
+    settings.id_attr = defaults.id_attr;
+    settings.disabled_filter = defaults.disabled_filter;
+    settings.membership_filter = defaults.membership_filter;
+    settings.group_name_attr = defaults.group_name_attr;
+    rerender(
+        StatusCode::OK,
+        &stored,
+        Nav::new(&auth, "ldap"),
+        &settings,
+        &form,
+        Msgs {
+            notice: Some("Preset filled in. Nothing is saved until you press Save.".to_string()),
+            ..Msgs::default()
+        },
+    )
+}
+
+/// `POST /admin/ldap`: validates and saves. With Enabled on, the connection
+/// test must pass first. Then the directory handle is rebuilt and a sync
+/// requested.
+pub async fn save(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    AdminPost { auth, form }: AdminPost<LdapForm>,
+) -> Response {
+    let stored = match load(&state).await {
+        Ok(stored) => stored,
+        Err(err) => return super::service_error_page(&err),
+    };
+    let nav = Nav::new(&auth, "ldap");
+    let mut settings = form.to_settings();
+    settings.bind_password = password_to_store(&form, &stored);
+    let shown = LdapSettings {
+        bind_password: String::new(),
+        ..settings.clone()
+    };
+    if let Err(err) = settings.validate() {
+        let text = format!("{}.", capitalise(&err.to_string()));
+        return rerender(
+            StatusCode::BAD_REQUEST,
+            &stored,
+            nav,
+            &shown,
+            &form,
+            Msgs::error(text),
+        );
+    }
+    if settings.enabled {
+        let password = match password_to_send(&form, &stored) {
+            Ok(password) => password,
+            Err(text) => {
+                return rerender(
+                    StatusCode::UNPROCESSABLE_ENTITY,
+                    &stored,
+                    nav,
+                    &shown,
+                    &form,
+                    Msgs::error(text),
+                );
+            }
+        };
+        let effective = LdapSettings {
+            bind_password: password,
+            ..settings.clone()
+        };
+        match run_test(&effective, form.test_user().as_deref()).await {
+            Ok(report) if report.passed() => {}
+            Ok(report) => {
+                let view = ReportView::new(&report, &effective.bind_password);
+                return rerender(
+                    StatusCode::UNPROCESSABLE_ENTITY,
+                    &stored,
+                    nav,
+                    &shown,
+                    &form,
+                    Msgs {
+                        report: Some(view),
+                        ..Msgs::error("The connection test failed, so the directory was not enabled. Nothing was saved.")
+                    },
+                );
+            }
+            Err(error) => {
+                return rerender(
+                    StatusCode::UNPROCESSABLE_ENTITY,
+                    &stored,
+                    nav,
+                    &shown,
+                    &form,
+                    Msgs::error(error),
+                );
+            }
+        }
+    }
+    let to_store = settings.clone();
+    let saved = state
+        .db()
+        .run(move |conn| Ok::<_, AdminError>(store::put_ldap_settings(conn, &to_store)?))
+        .await;
+    if let Err(err) = saved {
+        return rerender(
+            StatusCode::INTERNAL_SERVER_ERROR,
+            &stored,
+            nav,
+            &shown,
+            &form,
+            Msgs::error(error_text(&err)),
+        );
+    }
+    let reloaded = state.reload_directory().await;
+    state.request_directory_sync(false);
+    tracing::info!(admin = %auth.user.username, enabled = settings.enabled, "LDAP settings saved");
+    if let Err(err) = reloaded {
+        tracing::error!("reloading the directory failed: {err}");
+        return redirect_with(
+            &state,
+            &flashes,
+            &auth,
+            LDAP,
+            Flash::error(
+                "Saved, but the directory connection could not be rebuilt, so the change is not in effect yet. See the server log.",
+            ),
+        );
+    }
+    let notice = if settings.enabled {
+        "Saved. The directory is on and a sync was requested."
+    } else {
+        "Saved. The directory is off."
+    };
+    redirect_with(&state, &flashes, &auth, LDAP, Flash::notice(notice))
+}
+
+/// `POST /admin/ldap/sync`: "Sync now".
+pub async fn sync_now(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    AdminPost { auth, .. }: AdminPost<NoFields>,
+) -> Response {
+    state.request_directory_sync(false);
+    redirect_with(
+        &state,
+        &flashes,
+        &auth,
+        LDAP,
+        Flash::notice("Sync requested. Reload this page in a moment to see the result."),
+    )
+}
+
+/// `POST /admin/ldap/sync/apply`: "Apply anyway" for a paused sync.
+pub async fn sync_apply(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    AdminPost { auth, .. }: AdminPost<NoFields>,
+) -> Response {
+    state.request_directory_sync(true);
+    tracing::info!(admin = %auth.user.username, "paused directory sync applied anyway");
+    redirect_with(
+        &state,
+        &flashes,
+        &auth,
+        LDAP,
+        Flash::notice("Applying the paused sync. Reload this page in a moment to see the result."),
+    )
+}
+
+fn capitalise(text: &str) -> String {
+    let mut chars = text.chars();
+    chars
+        .next()
+        .map(|c| c.to_uppercase().chain(chars).collect())
+        .unwrap_or_default()
+}
+
+/// What "Test connection" needs before it can run.
+trait CheckForTest {
+    fn check_for_test(&self) -> Result<(), String>;
+}
+
+impl CheckForTest for LdapSettings {
+    fn check_for_test(&self) -> Result<(), String> {
+        let mut complete = self.clone();
+        complete.enabled = true;
+        complete
+            .validate()
+            .map_err(|err| format!("{}.", capitalise(&err.to_string())))
+    }
+}
diff --git a/crates/server/src/web/mod.rs b/crates/server/src/web/mod.rs
index 472e18846c589520bd41c77f2c09ff8872c66e72..d67fa1670b9a27adbde5c433e045fc626aab65d8 100644
--- a/crates/server/src/web/mod.rs
+++ b/crates/server/src/web/mod.rs
@@ -15,6 +15,7 @@ mod devices;
 mod flash;
 mod format;
 mod invite;
+mod ldap;
 mod qr;
 pub mod session;
 mod settings;
@@ -117,6 +118,11 @@ pub fn router() -> Router<AppState> {
             "/admin/vaults/{id}/members/{user}/remove",
             post(vaults::remove_member),
         )
+        .route("/admin/ldap", get(ldap::page).post(ldap::save))
+        .route("/admin/ldap/test", post(ldap::test))
+        .route("/admin/ldap/preset", post(ldap::preset))
+        .route("/admin/ldap/sync", post(ldap::sync_now))
+        .route("/admin/ldap/sync/apply", post(ldap::sync_apply))
         .route("/admin/settings", get(settings::page))
         .route("/admin/settings/sessions", post(settings::save_sessions))
         .route("/admin/settings/backup", post(settings::backup_now))
diff --git a/crates/server/src/web/session.rs b/crates/server/src/web/session.rs
index 9c2a694ba680aa04d472be8fe64a0b7d46c40d67..a99cb6ea0a045157788a344181c8d9b4560ddc8c 100644
--- a/crates/server/src/web/session.rs
+++ b/crates/server/src/web/session.rs
@@ -89,7 +89,7 @@ fn set_cookie(state: &AppState, base: &str, value: &str, max_age: Option<i64>) -
 }
 
 /// Compares secrets without an early exit.
-fn same_secret(a: &str, b: &str) -> bool {
+pub(super) fn same_secret(a: &str, b: &str) -> bool {
     if a.is_empty() || a.len() != b.len() {
         return false;
     }
diff --git a/crates/server/src/web/settings.rs b/crates/server/src/web/settings.rs
index 5f137649bcedf6543af054a0f849afd0e7fce2b0..ea3257f467e00195a17443b31d1c598bf2ea4860 100644
--- a/crates/server/src/web/settings.rs
+++ b/crates/server/src/web/settings.rs
@@ -14,7 +14,7 @@ use super::session::{AdminAuth, AdminPost, NoFields};
 use super::{error_text, redirect_with, render, Flashes, Nav};
 use crate::admin;
 use crate::backup::BackupInfo;
-use crate::store::{ServerSettings, DEFAULT_DIRECTORY_SYNC_SECS};
+use crate::store::ServerSettings;
 use crate::AppState;
 
 #[derive(Debug, Clone, PartialEq, Eq)]
@@ -47,6 +47,7 @@ pub(crate) struct SettingsPage {
     pub idle_limit_days: String,
     /// Empty for off.
     pub passphrase_every_days: String,
+    pub directory_sync_minutes: String,
     pub backup: Option<BackupView>,
     /// `03`.
     pub backup_hour: String,
@@ -62,6 +63,9 @@ pub struct SessionsForm {
     idle_limit_days: String,
     #[serde(default)]
     passphrase_every_days: String,
+    /// Empty (a form without the field) keeps the current interval.
+    #[serde(default)]
+    directory_sync_minutes: String,
 }
 
 impl SessionsForm {
@@ -71,6 +75,7 @@ impl SessionsForm {
             access_ttl_minutes: (settings.access_ttl_secs / 60).to_string(),
             idle_limit_days: days(settings.idle_limit_days),
             passphrase_every_days: days(settings.passphrase_every_days),
+            directory_sync_minutes: (settings.directory_sync_secs / 60).to_string(),
         }
     }
 
@@ -87,6 +92,10 @@ impl SessionsForm {
                 .field("passphrase_every_days")
                 .unwrap_or_default()
                 .to_string(),
+            directory_sync_minutes: flash
+                .field("directory_sync_minutes")
+                .unwrap_or_default()
+                .to_string(),
         })
     }
 
@@ -96,11 +105,12 @@ impl SessionsForm {
             ("access_ttl_minutes".into(), self.access_ttl_minutes),
             ("idle_limit_days".into(), self.idle_limit_days),
             ("passphrase_every_days".into(), self.passphrase_every_days),
+            ("directory_sync_minutes".into(), self.directory_sync_minutes),
         ]
     }
 
     /// Parses the fields; ranges are checked by `ServerSettings::validate`.
-    fn parse(&self) -> Result<ServerSettings, String> {
+    fn parse(&self, current: &ServerSettings) -> Result<ServerSettings, String> {
         let minutes: i64 =
             self.access_ttl_minutes.trim().parse().map_err(|_| {
                 "The re-check interval must be a whole number of minutes.".to_string()
@@ -114,11 +124,20 @@ impl SessionsForm {
                 .map(Some)
                 .map_err(|_| format!("The {what} must be a whole number of days, or empty."))
         };
+        let sync_minutes = self.directory_sync_minutes.trim();
+        let directory_sync_secs = if sync_minutes.is_empty() {
+            current.directory_sync_secs
+        } else {
+            let minutes: i64 = sync_minutes.parse().map_err(|_| {
+                "The directory sync interval must be a whole number of minutes.".to_string()
+            })?;
+            minutes.saturating_mul(60)
+        };
         Ok(ServerSettings {
             access_ttl_secs: minutes.saturating_mul(60),
             idle_limit_days: days(&self.idle_limit_days, "idle limit")?,
             passphrase_every_days: days(&self.passphrase_every_days, "passphrase interval")?,
-            directory_sync_secs: DEFAULT_DIRECTORY_SYNC_SECS,
+            directory_sync_secs,
         })
     }
 }
@@ -155,6 +174,7 @@ pub async fn page(
             access_ttl_minutes: form.access_ttl_minutes,
             idle_limit_days: form.idle_limit_days,
             passphrase_every_days: form.passphrase_every_days,
+            directory_sync_minutes: form.directory_sync_minutes,
             backup,
             backup_hour: format!("{:02}", config.backup_hour),
             backup_keep: config.backup_keep,
@@ -170,20 +190,14 @@ pub async fn save_sessions(
     Extension(flashes): Extension<Flashes>,
     AdminPost { auth, form }: AdminPost<SessionsForm>,
 ) -> Response {
-    let saved = match form.parse() {
-        Ok(mut settings) => {
-            // This form doesn't carry the directory sync interval (yet).
-            match admin::get_settings(&state).await {
-                Ok(current) => {
-                    settings.directory_sync_secs = current.directory_sync_secs;
-                    admin::set_settings(&state, settings)
-                        .await
-                        .map_err(|err| error_text(&err))
-                }
-                Err(err) => Err(error_text(&err)),
-            }
-        }
-        Err(error) => Err(error),
+    let saved = match admin::get_settings(&state).await {
+        Ok(current) => match form.parse(&current) {
+            Ok(settings) => admin::set_settings(&state, settings)
+                .await
+                .map_err(|err| error_text(&err)),
+            Err(error) => Err(error),
+        },
+        Err(err) => Err(error_text(&err)),
     };
     let flash = match saved {
         Ok(()) => {
diff --git a/crates/server/src/web/snapshots.rs b/crates/server/src/web/snapshots.rs
index d4f7593c6dfff96fffd081dbf39f9fcabbf94cb9..3d2053c71a597283b90725549775e3bff0a8e38c 100644
--- a/crates/server/src/web/snapshots.rs
+++ b/crates/server/src/web/snapshots.rs
@@ -15,6 +15,7 @@ use uuid::Uuid;
 
 use super::devices::{DeviceRow, DevicesPage};
 use super::invite::{InviteDonePage, InvitePage};
+use super::ldap::{CertView, FormView, LdapPage, ReportView, StepView, SyncView, TestUserView};
 use super::settings::{BackupView, SettingsPage};
 use super::setup::{SetupPage, SignInEnrolPage, SignInPage, RESET_DONE, SETUP_DONE};
 use super::users::{DeletePage, LinkView, UserPage, UserRow, UserVaultRow, UsersPage};
@@ -483,6 +484,7 @@ fn settings() {
             access_ttl_minutes: "60".into(),
             idle_limit_days: "30".into(),
             passphrase_every_days: String::new(),
+            directory_sync_minutes: "60".into(),
             backup: Some(BackupView {
                 name: "halo-20231115-030000.db".into(),
                 size: "96.0 KiB".into(),
@@ -501,9 +503,216 @@ fn settings() {
             access_ttl_minutes: "4".into(),
             idle_limit_days: String::new(),
             passphrase_every_days: "14".into(),
+            directory_sync_minutes: "3".into(),
             backup: None,
             backup_hour: "03".into(),
             backup_keep: 7,
         },
     );
 }
+
+fn ldap_form() -> FormView {
+    let s =
+        halo_server_ldap::LdapSettings::preset_defaults(halo_server_ldap::Preset::ActiveDirectory);
+    FormView::from_settings(&s)
+}
+
+fn filled_form() -> FormView {
+    FormView {
+        enabled: true,
+        urls: "ldaps://dc1.example.com\nldaps://dc2.example.com".into(),
+        bind_dn: "cn=halo,ou=service,dc=example,dc=com".into(),
+        user_base: "ou=people,dc=example,dc=com".into(),
+        group_base: "ou=groups,dc=example,dc=com".into(),
+        required_group: "cn=halo-users,ou=groups,dc=example,dc=com".into(),
+        admin_group: "cn=halo-admins,ou=groups,dc=example,dc=com".into(),
+        ..ldap_form()
+    }
+}
+
+fn ldap_page(form: FormView) -> LdapPage {
+    LdapPage {
+        nav: nav("ldap"),
+        unencrypted: false,
+        form,
+        test_username: String::new(),
+        password_stored: false,
+        password_from_env: false,
+        target_changed: false,
+        report: None,
+        sync: None,
+        directory_enabled: false,
+    }
+}
+
+fn step(
+    symbol: &'static str,
+    class: &'static str,
+    name: &str,
+    millis: u64,
+    detail: &str,
+) -> StepView {
+    StepView {
+        symbol,
+        class,
+        name: name.into(),
+        millis,
+        detail: detail.into(),
+    }
+}
+
+fn sync_view(outcome: &'static str, message: Option<&str>, paused: bool) -> SyncView {
+    SyncView {
+        outcome,
+        class: if outcome == "Ok" {
+            "step-ok"
+        } else {
+            "step-failed"
+        },
+        finished: "2023-11-15 03:00 UTC".into(),
+        checked: 120,
+        disabled: 2,
+        enabled: 1,
+        gone: 3,
+        pending: 0,
+        removed: 0,
+        message: message.map(str::to_string),
+        paused,
+    }
+}
+
+#[test]
+fn ldap_empty() {
+    assert_snapshot("ldap_empty", &ldap_page(ldap_form()));
+}
+
+#[test]
+fn ldap_filled() {
+    let mut page = ldap_page(filled_form());
+    page.password_stored = true;
+    page.directory_enabled = true;
+    page.sync = Some(sync_view("Ok", None, false));
+    assert_snapshot("ldap_filled", &page);
+}
+
+#[test]
+fn ldap_env_password_and_plain_banner() {
+    let mut page = ldap_page(FormView {
+        urls: "ldap://dc1.example.com".into(),
+        allow_unencrypted: true,
+        ..filled_form()
+    });
+    page.password_from_env = true;
+    page.unencrypted = true;
+    page.sync = Some(sync_view(
+        "Ok",
+        Some("The last admin was kept enabled."),
+        false,
+    ));
+    assert_snapshot("ldap_env_password", &page);
+}
+
+#[test]
+fn ldap_test_report() {
+    let mut page = ldap_page(filled_form());
+    page.test_username = "dana".into();
+    page.report = Some(ReportView {
+        passed: true,
+        steps: vec![
+            step(
+                "\u{2713}",
+                "step-ok",
+                "Connect and TLS",
+                31,
+                "ldaps://dc1.example.com",
+            ),
+            step(
+                "\u{2713}",
+                "step-ok",
+                "Service bind",
+                12,
+                "bound as the service account",
+            ),
+            step(
+                "\u{2713}",
+                "step-ok",
+                "User base readable",
+                8,
+                "found 120 entries",
+            ),
+            step("\u{2713}", "step-ok", "Test user", 9, "found dana"),
+            step("\u{2713}", "step-ok", "Group search", 11, "3 groups"),
+        ],
+        certificate: Some(CertView {
+            subject: "CN=dc1.example.com".into(),
+            issuer: "CN=Example CA".into(),
+            not_after: "2027-01-01T00:00:00Z".into(),
+        }),
+        test_user: Some(TestUserView {
+            username: "dana".into(),
+            dn: "cn=dana,ou=people,dc=example,dc=com".into(),
+            allowed: true,
+            admin: false,
+            disabled: false,
+            groups: 3,
+        }),
+    });
+    assert_snapshot("ldap_test_pass", &page);
+
+    let mut page = ldap_page(filled_form());
+    page.nav.error = Some(
+        "The connection test failed, so the directory was not enabled. Nothing was saved.".into(),
+    );
+    page.report = Some(ReportView {
+        passed: false,
+        steps: vec![
+            step(
+                "\u{2713}",
+                "step-ok",
+                "Connect and TLS",
+                31,
+                "ldaps://dc1.example.com",
+            ),
+            step(
+                "\u{2717}",
+                "step-failed",
+                "Service bind",
+                14,
+                "invalid credentials",
+            ),
+            step(
+                "\u{2013}",
+                "step-skipped",
+                "User base readable",
+                0,
+                "Skipped",
+            ),
+            step(
+                "\u{2013}",
+                "step-skipped",
+                "Test user",
+                0,
+                "No test user given",
+            ),
+            step("\u{2013}", "step-skipped", "Group search", 0, "Skipped"),
+        ],
+        certificate: None,
+        test_user: None,
+    });
+    assert_snapshot("ldap_test_fail", &page);
+}
+
+#[test]
+fn ldap_sync_paused() {
+    let mut page = ldap_page(filled_form());
+    page.directory_enabled = true;
+    page.password_stored = true;
+    page.sync = Some(sync_view(
+        "Paused",
+        Some("Paused: 40 users are gone from the directory and 5 would be newly disabled."),
+        true,
+    ));
+    assert_snapshot("ldap_sync_paused", &page);
+    page.sync = Some(sync_view("Failed", Some("directory unreachable"), false));
+    assert_snapshot("ldap_sync_failed", &page);
+}
diff --git a/crates/server/static/admin.css b/crates/server/static/admin.css
index 798612e6785750de7a0a23f350b55f9aac124c0e..54ef2f176c8335b64b8e7cf3c74a5de7987a41de 100644
--- a/crates/server/static/admin.css
+++ b/crates/server/static/admin.css
@@ -62,7 +62,7 @@ td.actions { white-space: nowrap; }
 td.actions form { display: inline; }
 label { display: block; margin: 0.75rem 0 0.25rem; font-weight: 600; }
 label.inline { display: inline-flex; gap: 0.4rem; font-weight: 400; }
-input[type=text], input[type=password], input[type=number] {
+input[type=text], input[type=password], input[type=number], select, textarea {
   width: 100%;
   padding: 0.5rem 0.6rem;
   border: 1px solid var(--line);
@@ -72,6 +72,10 @@ input[type=text], input[type=password], input[type=number] {
   font: inherit;
 }
 input.short { width: 8rem; }
+textarea { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 0.9em; }
+.step-ok, strong.step-ok { color: var(--ok); }
+.step-failed, strong.step-failed { color: var(--danger); }
+.step-skipped { color: var(--muted); }
 button, .button {
   display: inline-block;
   margin-top: 0.75rem;
diff --git a/crates/server/templates/admin.html b/crates/server/templates/admin.html
index 5cfec687eb11c76ea836b37f44cba07e9347af35..aaaf9e8b4d243bd2b2d204eeccbad26934c85d16 100644
--- a/crates/server/templates/admin.html
+++ b/crates/server/templates/admin.html
@@ -15,6 +15,7 @@
 <a href="/admin/users"{% if nav.active == "users" %} class="active"{% endif %}>Users</a>
 <a href="/admin/devices"{% if nav.active == "devices" %} class="active"{% endif %}>Devices</a>
 <a href="/admin/vaults"{% if nav.active == "vaults" %} class="active"{% endif %}>Vaults</a>
+<a href="/admin/ldap"{% if nav.active == "ldap" %} class="active"{% endif %}>Directory</a>
 <a href="/admin/settings"{% if nav.active == "settings" %} class="active"{% endif %}>Server settings</a>
 </nav>
 <span class="muted">{{ nav.username }}</span>
diff --git a/crates/server/templates/ldap.html b/crates/server/templates/ldap.html
new file mode 100644
index 0000000000000000000000000000000000000000..ababb2d2f2255118c1258eae3ce5c12663325f66
--- /dev/null
+++ b/crates/server/templates/ldap.html
@@ -0,0 +1,101 @@
+{% extends "admin.html" %}
+{% block title %}Directory{% endblock %}
+{% block content %}
+<h1>Directory</h1>
+{% if unencrypted %}<div class="error" role="alert">Plain ldap:// is allowed: passwords and directory data cross the network unencrypted. Use ldaps:// or StartTLS.</div>{% endif %}
+{% if let Some(report) = report %}
+<section>
+<h2>Connection test: {% if report.passed %}passed{% else %}failed{% endif %}</h2>
+<table>
+<tr><th></th><th>Step</th><th>Time</th><th>Detail</th></tr>
+{% for step in report.steps %}<tr class="{{ step.class }}"><td>{{ step.symbol }}</td><td>{{ step.name }}</td><td>{{ step.millis }} ms</td><td>{{ step.detail }}</td></tr>
+{% endfor %}</table>
+{% if let Some(cert) = report.certificate %}<p>Certificate: <code>{{ cert.subject }}</code>, issued by <code>{{ cert.issuer }}</code>, expires {{ cert.not_after }}.</p>{% endif %}
+{% if let Some(user) = report.test_user %}<p>Test user <code>{{ user.username }}</code> (<code>{{ user.dn }}</code>): {% if user.disabled %}disabled in the directory, {% endif %}{% if user.allowed %}allowed to sign in{% else %}not allowed to sign in{% endif %}{% if user.admin %}, would be an admin{% endif %}; in {{ user.groups }} group(s).</p>{% endif %}
+</section>
+{% endif %}
+<section>
+<h2>Directory settings</h2>
+<form method="post" action="/admin/ldap">
+<input type="hidden" name="csrf" value="{{ nav.csrf }}">
+<label class="inline"><input type="checkbox" name="enabled" value="on"{% if form.enabled %} checked{% endif %}> Enabled (the connection is tested before it is turned on)</label>
+<label for="preset">Preset</label>
+<select id="preset" name="preset">
+<option value="active_directory"{% if form.preset == "active_directory" %} selected{% endif %}>Active Directory</option>
+<option value="generic"{% if form.preset == "generic" %} selected{% endif %}>Generic LDAP (OpenLDAP, 389 DS, FreeIPA)</option>
+</select>
+<p><button class="secondary small" type="submit" name="fill" value="active_directory" formaction="/admin/ldap/preset">Fill Active Directory defaults</button>
+<button class="secondary small" type="submit" name="fill" value="generic" formaction="/admin/ldap/preset">Fill generic LDAP defaults</button></p>
+<label for="urls">Directory URLs (one per line, tried in order)</label>
+<textarea id="urls" name="urls" rows="2">{{ form.urls }}</textarea>
+<label class="inline"><input type="checkbox" name="allow_unencrypted" value="on"{% if form.allow_unencrypted %} checked{% endif %}> Allow plain ldap:// without TLS</label>
+<label for="custom_ca_pem">Custom CA certificate (PEM, optional)</label>
+<textarea id="custom_ca_pem" name="custom_ca_pem" rows="3">{{ form.custom_ca_pem }}</textarea>
+<label class="inline"><input type="checkbox" name="custom_ca_only" value="on"{% if form.custom_ca_only %} checked{% endif %}> Trust only this CA</label>
+<label for="bind_dn">Service account (bind DN)</label>
+<input id="bind_dn" name="bind_dn" type="text" value="{{ form.bind_dn }}" autocomplete="off">
+<label for="bind_password">Service account password</label>
+{% if password_from_env && !target_changed %}<input id="bind_password" name="bind_password" type="password" value="" disabled>
+<p class="muted">Set by HALO_LDAP_BIND_PASSWORD</p>
+{% else if password_from_env %}<input id="bind_password" name="bind_password" type="password" value="" autocomplete="new-password">
+<p class="muted">Set by HALO_LDAP_BIND_PASSWORD. Type it again to use a different server or account.</p>
+{% else %}<input id="bind_password" name="bind_password" type="password" value="" autocomplete="new-password">
+<p class="muted">{% if password_stored %}A password is stored. Leave empty to keep it.{% else %}No password is stored yet.{% endif %}</p>
+{% endif %}
+<label for="user_base">User base DN</label>
+<input id="user_base" name="user_base" type="text" value="{{ form.user_base }}">
+<label for="user_filter">User filter</label>
+<input id="user_filter" name="user_filter" type="text" value="{{ form.user_filter }}">
+<label for="username_attr">Username attribute</label>
+<input id="username_attr" name="username_attr" type="text" value="{{ form.username_attr }}">
+<label for="id_attr">Stable id attribute</label>
+<input id="id_attr" name="id_attr" type="text" value="{{ form.id_attr }}">
+<label for="disabled_filter">Disabled-account filter</label>
+<input id="disabled_filter" name="disabled_filter" type="text" value="{{ form.disabled_filter }}">
+<label for="group_base">Group base DN (empty: the user base)</label>
+<input id="group_base" name="group_base" type="text" value="{{ form.group_base }}">
+<label for="membership_filter">Group membership filter (uses {user_dn})</label>
+<input id="membership_filter" name="membership_filter" type="text" value="{{ form.membership_filter }}">
+<label for="group_name_attr">Group name attribute</label>
+<input id="group_name_attr" name="group_name_attr" type="text" value="{{ form.group_name_attr }}">
+<label for="required_group">Required group DN (empty: any user under the base)</label>
+<input id="required_group" name="required_group" type="text" value="{{ form.required_group }}">
+<label for="admin_group">Admin group DN (optional)</label>
+<input id="admin_group" name="admin_group" type="text" value="{{ form.admin_group }}">
+<label for="provisioning">Provisioning</label>
+<select id="provisioning" name="provisioning">
+<option value="automatic"{% if form.provisioning == "automatic" %} selected{% endif %}>Automatic: users are created at first sign-in</option>
+<option value="admin_added"{% if form.provisioning == "admin_added" %} selected{% endif %}>Admin added: only users an admin adds</option>
+</select>
+<label class="inline"><input type="checkbox" name="require_totp" value="on"{% if form.require_totp %} checked{% endif %}> Require a one-time code (TOTP) for directory users</label>
+<label for="test_username">Test user (optional, for the connection test)</label>
+<input id="test_username" name="test_username" type="text" value="{{ test_username }}" autocomplete="off">
+<p><button type="submit">Save</button>
+<button class="secondary" type="submit" formaction="/admin/ldap/test">Test connection</button></p>
+</form>
+</section>
+<section>
+<h2>Sync</h2>
+{% if let Some(sync) = sync %}
+<p>Last sync: <strong class="{{ sync.class }}">{{ sync.outcome }}</strong>, {{ sync.finished }}.</p>
+<p class="muted">Checked {{ sync.checked }}, disabled {{ sync.disabled }}, re-enabled {{ sync.enabled }}, gone {{ sync.gone }}, pending {{ sync.pending }}, removed {{ sync.removed }}.</p>
+{% if let Some(message) = sync.message %}<div class="{% if sync.outcome == "Ok" %}notice{% else %}error{% endif %}" role="alert">{{ message }}</div>{% endif %}
+{% if sync.paused %}
+<p>The sync is paused: applying it would mark users gone. Nothing was changed.</p>
+<form method="post" action="/admin/ldap/sync/apply" data-confirm="Apply the paused sync and mark these users gone?">
+<input type="hidden" name="csrf" value="{{ nav.csrf }}">
+<button class="danger" type="submit">Apply anyway</button>
+<a class="button secondary" href="/admin/ldap">Keep paused</a>
+</form>
+{% endif %}
+{% else %}
+<p class="muted">No sync has run yet.</p>
+{% endif %}
+{% if directory_enabled %}
+<form method="post" action="/admin/ldap/sync">
+<input type="hidden" name="csrf" value="{{ nav.csrf }}">
+<button type="submit">Sync now</button>
+</form>
+{% endif %}
+</section>
+{% endblock %}
diff --git a/crates/server/templates/settings.html b/crates/server/templates/settings.html
index d318657b1b07f7f6c734e94b967c948260f0fbce..d269e765c880fabf280944006869c94fa3035c38 100644
--- a/crates/server/templates/settings.html
+++ b/crates/server/templates/settings.html
@@ -15,6 +15,9 @@
 <label for="passphrase_every_days">Ask for the Halo passphrase every (days)</label>
 <input class="short" id="passphrase_every_days" name="passphrase_every_days" type="number" min="1" max="365" value="{{ passphrase_every_days }}">
 <p class="muted">Leave empty for off (the default). The app asks for the passphrase again after this many days.</p>
+<label for="directory_sync_minutes">Directory sync interval (minutes)</label>
+<input class="short" id="directory_sync_minutes" name="directory_sync_minutes" type="number" min="5" max="1440" value="{{ directory_sync_minutes }}" required>
+<p class="muted">How often the server re-reads the LDAP / Active Directory: 5 minutes to 24 hours. Default 60.</p>
 <button type="submit">Save</button>
 </form>
 </section>
diff --git a/crates/server/tests/snapshots/devices.html b/crates/server/tests/snapshots/devices.html
index acde49e75f31d63de129f236e3210b50de83e824..8e4b31b09331bc4ae0d338907d6d1289205c7710 100644
--- a/crates/server/tests/snapshots/devices.html
+++ b/crates/server/tests/snapshots/devices.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Devices · Halo admin</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 <script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
 </head>
 <body>
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices" class="active">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
 <span class="muted">root</span>
diff --git a/crates/server/tests/snapshots/devices_empty.html b/crates/server/tests/snapshots/devices_empty.html
index dc6104dc7c62e0beb33669de9f0dc049e67ccb98..36436940b83cd44845f6694ce63b63e02e3023bb 100644
--- a/crates/server/tests/snapshots/devices_empty.html
+++ b/crates/server/tests/snapshots/devices_empty.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Devices · Halo admin</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 <script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
 </head>
 <body>
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices" class="active">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
 <span class="muted">root</span>
diff --git a/crates/server/tests/snapshots/invite.html b/crates/server/tests/snapshots/invite.html
index 97118a51a04214f318982bd6f0f25ab9eda2b867..400366da8b2351ffaae3be0a6f1b3edbef6c21f0 100644
--- a/crates/server/tests/snapshots/invite.html
+++ b/crates/server/tests/snapshots/invite.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Join Halo · Halo</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 </head>
 <body>
 <main class="narrow">
diff --git a/crates/server/tests/snapshots/invite_done.html b/crates/server/tests/snapshots/invite_done.html
index dd57df1b7ebcd29a44e45748986aaefdfc2b4f96..c70a2afdec385a450470cc3dbe237e01e994e031 100644
--- a/crates/server/tests/snapshots/invite_done.html
+++ b/crates/server/tests/snapshots/invite_done.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>You're all set · Halo</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 </head>
 <body>
 <main class="narrow">
diff --git a/crates/server/tests/snapshots/ldap_empty.html b/crates/server/tests/snapshots/ldap_empty.html
new file mode 100644
index 0000000000000000000000000000000000000000..5b5dd8d44983f8894de4eba167a3429c21cd8888
--- /dev/null
+++ b/crates/server/tests/snapshots/ldap_empty.html
@@ -0,0 +1,100 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Directory · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/ldap" class="active">Directory</a>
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
+<h1>Directory</h1>
+
+
+<section>
+<h2>Directory settings</h2>
+<form method="post" action="/admin/ldap">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<label class="inline"><input type="checkbox" name="enabled" value="on"> Enabled (the connection is tested before it is turned on)</label>
+<label for="preset">Preset</label>
+<select id="preset" name="preset">
+<option value="active_directory" selected>Active Directory</option>
+<option value="generic">Generic LDAP (OpenLDAP, 389 DS, FreeIPA)</option>
+</select>
+<p><button class="secondary small" type="submit" name="fill" value="active_directory" formaction="/admin/ldap/preset">Fill Active Directory defaults</button>
+<button class="secondary small" type="submit" name="fill" value="generic" formaction="/admin/ldap/preset">Fill generic LDAP defaults</button></p>
+<label for="urls">Directory URLs (one per line, tried in order)</label>
+<textarea id="urls" name="urls" rows="2"></textarea>
+<label class="inline"><input type="checkbox" name="allow_unencrypted" value="on"> Allow plain ldap:// without TLS</label>
+<label for="custom_ca_pem">Custom CA certificate (PEM, optional)</label>
+<textarea id="custom_ca_pem" name="custom_ca_pem" rows="3"></textarea>
+<label class="inline"><input type="checkbox" name="custom_ca_only" value="on"> Trust only this CA</label>
+<label for="bind_dn">Service account (bind DN)</label>
+<input id="bind_dn" name="bind_dn" type="text" value="" autocomplete="off">
+<label for="bind_password">Service account password</label>
+<input id="bind_password" name="bind_password" type="password" value="" autocomplete="new-password">
+<p class="muted">No password is stored yet.</p>
+
+<label for="user_base">User base DN</label>
+<input id="user_base" name="user_base" type="text" value="">
+<label for="user_filter">User filter</label>
+<input id="user_filter" name="user_filter" type="text" value="(&#38;(objectCategory=person)(objectClass=user))">
+<label for="username_attr">Username attribute</label>
+<input id="username_attr" name="username_attr" type="text" value="sAMAccountName">
+<label for="id_attr">Stable id attribute</label>
+<input id="id_attr" name="id_attr" type="text" value="objectGUID">
+<label for="disabled_filter">Disabled-account filter</label>
+<input id="disabled_filter" name="disabled_filter" type="text" value="(userAccountControl:1.2.840.113556.1.4.803:=2)">
+<label for="group_base">Group base DN (empty: the user base)</label>
+<input id="group_base" name="group_base" type="text" value="">
+<label for="membership_filter">Group membership filter (uses {user_dn})</label>
+<input id="membership_filter" name="membership_filter" type="text" value="(&#38;(objectClass=group)(member:1.2.840.113556.1.4.1941:={user_dn}))">
+<label for="group_name_attr">Group name attribute</label>
+<input id="group_name_attr" name="group_name_attr" type="text" value="cn">
+<label for="required_group">Required group DN (empty: any user under the base)</label>
+<input id="required_group" name="required_group" type="text" value="">
+<label for="admin_group">Admin group DN (optional)</label>
+<input id="admin_group" name="admin_group" type="text" value="">
+<label for="provisioning">Provisioning</label>
+<select id="provisioning" name="provisioning">
+<option value="automatic" selected>Automatic: users are created at first sign-in</option>
+<option value="admin_added">Admin added: only users an admin adds</option>
+</select>
+<label class="inline"><input type="checkbox" name="require_totp" value="on" checked> Require a one-time code (TOTP) for directory users</label>
+<label for="test_username">Test user (optional, for the connection test)</label>
+<input id="test_username" name="test_username" type="text" value="" autocomplete="off">
+<p><button type="submit">Save</button>
+<button class="secondary" type="submit" formaction="/admin/ldap/test">Test connection</button></p>
+</form>
+</section>
+<section>
+<h2>Sync</h2>
+
+<p class="muted">No sync has run yet.</p>
+
+
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/ldap_env_password.html b/crates/server/tests/snapshots/ldap_env_password.html
new file mode 100644
index 0000000000000000000000000000000000000000..b2f269826d31647548a7911b9d480c4b0aa88f1c
--- /dev/null
+++ b/crates/server/tests/snapshots/ldap_env_password.html
@@ -0,0 +1,103 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Directory · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/ldap" class="active">Directory</a>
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
+<h1>Directory</h1>
+<div class="error" role="alert">Plain ldap:// is allowed: passwords and directory data cross the network unencrypted. Use ldaps:// or StartTLS.</div>
+
+<section>
+<h2>Directory settings</h2>
+<form method="post" action="/admin/ldap">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<label class="inline"><input type="checkbox" name="enabled" value="on" checked> Enabled (the connection is tested before it is turned on)</label>
+<label for="preset">Preset</label>
+<select id="preset" name="preset">
+<option value="active_directory" selected>Active Directory</option>
+<option value="generic">Generic LDAP (OpenLDAP, 389 DS, FreeIPA)</option>
+</select>
+<p><button class="secondary small" type="submit" name="fill" value="active_directory" formaction="/admin/ldap/preset">Fill Active Directory defaults</button>
+<button class="secondary small" type="submit" name="fill" value="generic" formaction="/admin/ldap/preset">Fill generic LDAP defaults</button></p>
+<label for="urls">Directory URLs (one per line, tried in order)</label>
+<textarea id="urls" name="urls" rows="2">ldap://dc1.example.com</textarea>
+<label class="inline"><input type="checkbox" name="allow_unencrypted" value="on" checked> Allow plain ldap:// without TLS</label>
+<label for="custom_ca_pem">Custom CA certificate (PEM, optional)</label>
+<textarea id="custom_ca_pem" name="custom_ca_pem" rows="3"></textarea>
+<label class="inline"><input type="checkbox" name="custom_ca_only" value="on"> Trust only this CA</label>
+<label for="bind_dn">Service account (bind DN)</label>
+<input id="bind_dn" name="bind_dn" type="text" value="cn=halo,ou=service,dc=example,dc=com" autocomplete="off">
+<label for="bind_password">Service account password</label>
+<input id="bind_password" name="bind_password" type="password" value="" disabled>
+<p class="muted">Set by HALO_LDAP_BIND_PASSWORD</p>
+
+<label for="user_base">User base DN</label>
+<input id="user_base" name="user_base" type="text" value="ou=people,dc=example,dc=com">
+<label for="user_filter">User filter</label>
+<input id="user_filter" name="user_filter" type="text" value="(&#38;(objectCategory=person)(objectClass=user))">
+<label for="username_attr">Username attribute</label>
+<input id="username_attr" name="username_attr" type="text" value="sAMAccountName">
+<label for="id_attr">Stable id attribute</label>
+<input id="id_attr" name="id_attr" type="text" value="objectGUID">
+<label for="disabled_filter">Disabled-account filter</label>
+<input id="disabled_filter" name="disabled_filter" type="text" value="(userAccountControl:1.2.840.113556.1.4.803:=2)">
+<label for="group_base">Group base DN (empty: the user base)</label>
+<input id="group_base" name="group_base" type="text" value="ou=groups,dc=example,dc=com">
+<label for="membership_filter">Group membership filter (uses {user_dn})</label>
+<input id="membership_filter" name="membership_filter" type="text" value="(&#38;(objectClass=group)(member:1.2.840.113556.1.4.1941:={user_dn}))">
+<label for="group_name_attr">Group name attribute</label>
+<input id="group_name_attr" name="group_name_attr" type="text" value="cn">
+<label for="required_group">Required group DN (empty: any user under the base)</label>
+<input id="required_group" name="required_group" type="text" value="cn=halo-users,ou=groups,dc=example,dc=com">
+<label for="admin_group">Admin group DN (optional)</label>
+<input id="admin_group" name="admin_group" type="text" value="cn=halo-admins,ou=groups,dc=example,dc=com">
+<label for="provisioning">Provisioning</label>
+<select id="provisioning" name="provisioning">
+<option value="automatic" selected>Automatic: users are created at first sign-in</option>
+<option value="admin_added">Admin added: only users an admin adds</option>
+</select>
+<label class="inline"><input type="checkbox" name="require_totp" value="on" checked> Require a one-time code (TOTP) for directory users</label>
+<label for="test_username">Test user (optional, for the connection test)</label>
+<input id="test_username" name="test_username" type="text" value="" autocomplete="off">
+<p><button type="submit">Save</button>
+<button class="secondary" type="submit" formaction="/admin/ldap/test">Test connection</button></p>
+</form>
+</section>
+<section>
+<h2>Sync</h2>
+
+<p>Last sync: <strong class="step-ok">Ok</strong>, 2023-11-15 03:00 UTC.</p>
+<p class="muted">Checked 120, disabled 2, re-enabled 1, gone 3, pending 0, removed 0.</p>
+<div class="notice" role="alert">The last admin was kept enabled.</div>
+
+
+
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/ldap_filled.html b/crates/server/tests/snapshots/ldap_filled.html
new file mode 100644
index 0000000000000000000000000000000000000000..9d681f82705c7605762590f14d662aabb9da5a6e
--- /dev/null
+++ b/crates/server/tests/snapshots/ldap_filled.html
@@ -0,0 +1,109 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Directory · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/ldap" class="active">Directory</a>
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
+<h1>Directory</h1>
+
+
+<section>
+<h2>Directory settings</h2>
+<form method="post" action="/admin/ldap">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<label class="inline"><input type="checkbox" name="enabled" value="on" checked> Enabled (the connection is tested before it is turned on)</label>
+<label for="preset">Preset</label>
+<select id="preset" name="preset">
+<option value="active_directory" selected>Active Directory</option>
+<option value="generic">Generic LDAP (OpenLDAP, 389 DS, FreeIPA)</option>
+</select>
+<p><button class="secondary small" type="submit" name="fill" value="active_directory" formaction="/admin/ldap/preset">Fill Active Directory defaults</button>
+<button class="secondary small" type="submit" name="fill" value="generic" formaction="/admin/ldap/preset">Fill generic LDAP defaults</button></p>
+<label for="urls">Directory URLs (one per line, tried in order)</label>
+<textarea id="urls" name="urls" rows="2">ldaps://dc1.example.com
+ldaps://dc2.example.com</textarea>
+<label class="inline"><input type="checkbox" name="allow_unencrypted" value="on"> Allow plain ldap:// without TLS</label>
+<label for="custom_ca_pem">Custom CA certificate (PEM, optional)</label>
+<textarea id="custom_ca_pem" name="custom_ca_pem" rows="3"></textarea>
+<label class="inline"><input type="checkbox" name="custom_ca_only" value="on"> Trust only this CA</label>
+<label for="bind_dn">Service account (bind DN)</label>
+<input id="bind_dn" name="bind_dn" type="text" value="cn=halo,ou=service,dc=example,dc=com" autocomplete="off">
+<label for="bind_password">Service account password</label>
+<input id="bind_password" name="bind_password" type="password" value="" autocomplete="new-password">
+<p class="muted">A password is stored. Leave empty to keep it.</p>
+
+<label for="user_base">User base DN</label>
+<input id="user_base" name="user_base" type="text" value="ou=people,dc=example,dc=com">
+<label for="user_filter">User filter</label>
+<input id="user_filter" name="user_filter" type="text" value="(&#38;(objectCategory=person)(objectClass=user))">
+<label for="username_attr">Username attribute</label>
+<input id="username_attr" name="username_attr" type="text" value="sAMAccountName">
+<label for="id_attr">Stable id attribute</label>
+<input id="id_attr" name="id_attr" type="text" value="objectGUID">
+<label for="disabled_filter">Disabled-account filter</label>
+<input id="disabled_filter" name="disabled_filter" type="text" value="(userAccountControl:1.2.840.113556.1.4.803:=2)">
+<label for="group_base">Group base DN (empty: the user base)</label>
+<input id="group_base" name="group_base" type="text" value="ou=groups,dc=example,dc=com">
+<label for="membership_filter">Group membership filter (uses {user_dn})</label>
+<input id="membership_filter" name="membership_filter" type="text" value="(&#38;(objectClass=group)(member:1.2.840.113556.1.4.1941:={user_dn}))">
+<label for="group_name_attr">Group name attribute</label>
+<input id="group_name_attr" name="group_name_attr" type="text" value="cn">
+<label for="required_group">Required group DN (empty: any user under the base)</label>
+<input id="required_group" name="required_group" type="text" value="cn=halo-users,ou=groups,dc=example,dc=com">
+<label for="admin_group">Admin group DN (optional)</label>
+<input id="admin_group" name="admin_group" type="text" value="cn=halo-admins,ou=groups,dc=example,dc=com">
+<label for="provisioning">Provisioning</label>
+<select id="provisioning" name="provisioning">
+<option value="automatic" selected>Automatic: users are created at first sign-in</option>
+<option value="admin_added">Admin added: only users an admin adds</option>
+</select>
+<label class="inline"><input type="checkbox" name="require_totp" value="on" checked> Require a one-time code (TOTP) for directory users</label>
+<label for="test_username">Test user (optional, for the connection test)</label>
+<input id="test_username" name="test_username" type="text" value="" autocomplete="off">
+<p><button type="submit">Save</button>
+<button class="secondary" type="submit" formaction="/admin/ldap/test">Test connection</button></p>
+</form>
+</section>
+<section>
+<h2>Sync</h2>
+
+<p>Last sync: <strong class="step-ok">Ok</strong>, 2023-11-15 03:00 UTC.</p>
+<p class="muted">Checked 120, disabled 2, re-enabled 1, gone 3, pending 0, removed 0.</p>
+
+
+
+
+<form method="post" action="/admin/ldap/sync">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button type="submit">Sync now</button>
+</form>
+
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/ldap_sync_failed.html b/crates/server/tests/snapshots/ldap_sync_failed.html
new file mode 100644
index 0000000000000000000000000000000000000000..8aee725b0d11da3bbc67708e49c037b35ca6dffd
--- /dev/null
+++ b/crates/server/tests/snapshots/ldap_sync_failed.html
@@ -0,0 +1,109 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Directory · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/ldap" class="active">Directory</a>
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
+<h1>Directory</h1>
+
+
+<section>
+<h2>Directory settings</h2>
+<form method="post" action="/admin/ldap">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<label class="inline"><input type="checkbox" name="enabled" value="on" checked> Enabled (the connection is tested before it is turned on)</label>
+<label for="preset">Preset</label>
+<select id="preset" name="preset">
+<option value="active_directory" selected>Active Directory</option>
+<option value="generic">Generic LDAP (OpenLDAP, 389 DS, FreeIPA)</option>
+</select>
+<p><button class="secondary small" type="submit" name="fill" value="active_directory" formaction="/admin/ldap/preset">Fill Active Directory defaults</button>
+<button class="secondary small" type="submit" name="fill" value="generic" formaction="/admin/ldap/preset">Fill generic LDAP defaults</button></p>
+<label for="urls">Directory URLs (one per line, tried in order)</label>
+<textarea id="urls" name="urls" rows="2">ldaps://dc1.example.com
+ldaps://dc2.example.com</textarea>
+<label class="inline"><input type="checkbox" name="allow_unencrypted" value="on"> Allow plain ldap:// without TLS</label>
+<label for="custom_ca_pem">Custom CA certificate (PEM, optional)</label>
+<textarea id="custom_ca_pem" name="custom_ca_pem" rows="3"></textarea>
+<label class="inline"><input type="checkbox" name="custom_ca_only" value="on"> Trust only this CA</label>
+<label for="bind_dn">Service account (bind DN)</label>
+<input id="bind_dn" name="bind_dn" type="text" value="cn=halo,ou=service,dc=example,dc=com" autocomplete="off">
+<label for="bind_password">Service account password</label>
+<input id="bind_password" name="bind_password" type="password" value="" autocomplete="new-password">
+<p class="muted">A password is stored. Leave empty to keep it.</p>
+
+<label for="user_base">User base DN</label>
+<input id="user_base" name="user_base" type="text" value="ou=people,dc=example,dc=com">
+<label for="user_filter">User filter</label>
+<input id="user_filter" name="user_filter" type="text" value="(&#38;(objectCategory=person)(objectClass=user))">
+<label for="username_attr">Username attribute</label>
+<input id="username_attr" name="username_attr" type="text" value="sAMAccountName">
+<label for="id_attr">Stable id attribute</label>
+<input id="id_attr" name="id_attr" type="text" value="objectGUID">
+<label for="disabled_filter">Disabled-account filter</label>
+<input id="disabled_filter" name="disabled_filter" type="text" value="(userAccountControl:1.2.840.113556.1.4.803:=2)">
+<label for="group_base">Group base DN (empty: the user base)</label>
+<input id="group_base" name="group_base" type="text" value="ou=groups,dc=example,dc=com">
+<label for="membership_filter">Group membership filter (uses {user_dn})</label>
+<input id="membership_filter" name="membership_filter" type="text" value="(&#38;(objectClass=group)(member:1.2.840.113556.1.4.1941:={user_dn}))">
+<label for="group_name_attr">Group name attribute</label>
+<input id="group_name_attr" name="group_name_attr" type="text" value="cn">
+<label for="required_group">Required group DN (empty: any user under the base)</label>
+<input id="required_group" name="required_group" type="text" value="cn=halo-users,ou=groups,dc=example,dc=com">
+<label for="admin_group">Admin group DN (optional)</label>
+<input id="admin_group" name="admin_group" type="text" value="cn=halo-admins,ou=groups,dc=example,dc=com">
+<label for="provisioning">Provisioning</label>
+<select id="provisioning" name="provisioning">
+<option value="automatic" selected>Automatic: users are created at first sign-in</option>
+<option value="admin_added">Admin added: only users an admin adds</option>
+</select>
+<label class="inline"><input type="checkbox" name="require_totp" value="on" checked> Require a one-time code (TOTP) for directory users</label>
+<label for="test_username">Test user (optional, for the connection test)</label>
+<input id="test_username" name="test_username" type="text" value="" autocomplete="off">
+<p><button type="submit">Save</button>
+<button class="secondary" type="submit" formaction="/admin/ldap/test">Test connection</button></p>
+</form>
+</section>
+<section>
+<h2>Sync</h2>
+
+<p>Last sync: <strong class="step-failed">Failed</strong>, 2023-11-15 03:00 UTC.</p>
+<p class="muted">Checked 120, disabled 2, re-enabled 1, gone 3, pending 0, removed 0.</p>
+<div class="error" role="alert">directory unreachable</div>
+
+
+
+<form method="post" action="/admin/ldap/sync">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button type="submit">Sync now</button>
+</form>
+
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/ldap_sync_paused.html b/crates/server/tests/snapshots/ldap_sync_paused.html
new file mode 100644
index 0000000000000000000000000000000000000000..a6a7bc2f4e1cefd59280571a77e6125e5f0d77ad
--- /dev/null
+++ b/crates/server/tests/snapshots/ldap_sync_paused.html
@@ -0,0 +1,116 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Directory · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/ldap" class="active">Directory</a>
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
+<h1>Directory</h1>
+
+
+<section>
+<h2>Directory settings</h2>
+<form method="post" action="/admin/ldap">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<label class="inline"><input type="checkbox" name="enabled" value="on" checked> Enabled (the connection is tested before it is turned on)</label>
+<label for="preset">Preset</label>
+<select id="preset" name="preset">
+<option value="active_directory" selected>Active Directory</option>
+<option value="generic">Generic LDAP (OpenLDAP, 389 DS, FreeIPA)</option>
+</select>
+<p><button class="secondary small" type="submit" name="fill" value="active_directory" formaction="/admin/ldap/preset">Fill Active Directory defaults</button>
+<button class="secondary small" type="submit" name="fill" value="generic" formaction="/admin/ldap/preset">Fill generic LDAP defaults</button></p>
+<label for="urls">Directory URLs (one per line, tried in order)</label>
+<textarea id="urls" name="urls" rows="2">ldaps://dc1.example.com
+ldaps://dc2.example.com</textarea>
+<label class="inline"><input type="checkbox" name="allow_unencrypted" value="on"> Allow plain ldap:// without TLS</label>
+<label for="custom_ca_pem">Custom CA certificate (PEM, optional)</label>
+<textarea id="custom_ca_pem" name="custom_ca_pem" rows="3"></textarea>
+<label class="inline"><input type="checkbox" name="custom_ca_only" value="on"> Trust only this CA</label>
+<label for="bind_dn">Service account (bind DN)</label>
+<input id="bind_dn" name="bind_dn" type="text" value="cn=halo,ou=service,dc=example,dc=com" autocomplete="off">
+<label for="bind_password">Service account password</label>
+<input id="bind_password" name="bind_password" type="password" value="" autocomplete="new-password">
+<p class="muted">A password is stored. Leave empty to keep it.</p>
+
+<label for="user_base">User base DN</label>
+<input id="user_base" name="user_base" type="text" value="ou=people,dc=example,dc=com">
+<label for="user_filter">User filter</label>
+<input id="user_filter" name="user_filter" type="text" value="(&#38;(objectCategory=person)(objectClass=user))">
+<label for="username_attr">Username attribute</label>
+<input id="username_attr" name="username_attr" type="text" value="sAMAccountName">
+<label for="id_attr">Stable id attribute</label>
+<input id="id_attr" name="id_attr" type="text" value="objectGUID">
+<label for="disabled_filter">Disabled-account filter</label>
+<input id="disabled_filter" name="disabled_filter" type="text" value="(userAccountControl:1.2.840.113556.1.4.803:=2)">
+<label for="group_base">Group base DN (empty: the user base)</label>
+<input id="group_base" name="group_base" type="text" value="ou=groups,dc=example,dc=com">
+<label for="membership_filter">Group membership filter (uses {user_dn})</label>
+<input id="membership_filter" name="membership_filter" type="text" value="(&#38;(objectClass=group)(member:1.2.840.113556.1.4.1941:={user_dn}))">
+<label for="group_name_attr">Group name attribute</label>
+<input id="group_name_attr" name="group_name_attr" type="text" value="cn">
+<label for="required_group">Required group DN (empty: any user under the base)</label>
+<input id="required_group" name="required_group" type="text" value="cn=halo-users,ou=groups,dc=example,dc=com">
+<label for="admin_group">Admin group DN (optional)</label>
+<input id="admin_group" name="admin_group" type="text" value="cn=halo-admins,ou=groups,dc=example,dc=com">
+<label for="provisioning">Provisioning</label>
+<select id="provisioning" name="provisioning">
+<option value="automatic" selected>Automatic: users are created at first sign-in</option>
+<option value="admin_added">Admin added: only users an admin adds</option>
+</select>
+<label class="inline"><input type="checkbox" name="require_totp" value="on" checked> Require a one-time code (TOTP) for directory users</label>
+<label for="test_username">Test user (optional, for the connection test)</label>
+<input id="test_username" name="test_username" type="text" value="" autocomplete="off">
+<p><button type="submit">Save</button>
+<button class="secondary" type="submit" formaction="/admin/ldap/test">Test connection</button></p>
+</form>
+</section>
+<section>
+<h2>Sync</h2>
+
+<p>Last sync: <strong class="step-failed">Paused</strong>, 2023-11-15 03:00 UTC.</p>
+<p class="muted">Checked 120, disabled 2, re-enabled 1, gone 3, pending 0, removed 0.</p>
+<div class="error" role="alert">Paused: 40 users are gone from the directory and 5 would be newly disabled.</div>
+
+<p>The sync is paused: applying it would mark users gone. Nothing was changed.</p>
+<form method="post" action="/admin/ldap/sync/apply" data-confirm="Apply the paused sync and mark these users gone?">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="danger" type="submit">Apply anyway</button>
+<a class="button secondary" href="/admin/ldap">Keep paused</a>
+</form>
+
+
+
+<form method="post" action="/admin/ldap/sync">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button type="submit">Sync now</button>
+</form>
+
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/ldap_test_fail.html b/crates/server/tests/snapshots/ldap_test_fail.html
new file mode 100644
index 0000000000000000000000000000000000000000..773c32275ad83290e4a885606300596c3bded1c6
--- /dev/null
+++ b/crates/server/tests/snapshots/ldap_test_fail.html
@@ -0,0 +1,115 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Directory · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/ldap" class="active">Directory</a>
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
+<div class="error" role="alert">The connection test failed, so the directory was not enabled. Nothing was saved.</div>
+
+<h1>Directory</h1>
+
+
+<section>
+<h2>Connection test: failed</h2>
+<table>
+<tr><th></th><th>Step</th><th>Time</th><th>Detail</th></tr>
+<tr class="step-ok"><td>✓</td><td>Connect and TLS</td><td>31 ms</td><td>ldaps://dc1.example.com</td></tr>
+<tr class="step-failed"><td>✗</td><td>Service bind</td><td>14 ms</td><td>invalid credentials</td></tr>
+<tr class="step-skipped"><td>–</td><td>User base readable</td><td>0 ms</td><td>Skipped</td></tr>
+<tr class="step-skipped"><td>–</td><td>Test user</td><td>0 ms</td><td>No test user given</td></tr>
+<tr class="step-skipped"><td>–</td><td>Group search</td><td>0 ms</td><td>Skipped</td></tr>
+</table>
+
+
+</section>
+
+<section>
+<h2>Directory settings</h2>
+<form method="post" action="/admin/ldap">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<label class="inline"><input type="checkbox" name="enabled" value="on" checked> Enabled (the connection is tested before it is turned on)</label>
+<label for="preset">Preset</label>
+<select id="preset" name="preset">
+<option value="active_directory" selected>Active Directory</option>
+<option value="generic">Generic LDAP (OpenLDAP, 389 DS, FreeIPA)</option>
+</select>
+<p><button class="secondary small" type="submit" name="fill" value="active_directory" formaction="/admin/ldap/preset">Fill Active Directory defaults</button>
+<button class="secondary small" type="submit" name="fill" value="generic" formaction="/admin/ldap/preset">Fill generic LDAP defaults</button></p>
+<label for="urls">Directory URLs (one per line, tried in order)</label>
+<textarea id="urls" name="urls" rows="2">ldaps://dc1.example.com
+ldaps://dc2.example.com</textarea>
+<label class="inline"><input type="checkbox" name="allow_unencrypted" value="on"> Allow plain ldap:// without TLS</label>
+<label for="custom_ca_pem">Custom CA certificate (PEM, optional)</label>
+<textarea id="custom_ca_pem" name="custom_ca_pem" rows="3"></textarea>
+<label class="inline"><input type="checkbox" name="custom_ca_only" value="on"> Trust only this CA</label>
+<label for="bind_dn">Service account (bind DN)</label>
+<input id="bind_dn" name="bind_dn" type="text" value="cn=halo,ou=service,dc=example,dc=com" autocomplete="off">
+<label for="bind_password">Service account password</label>
+<input id="bind_password" name="bind_password" type="password" value="" autocomplete="new-password">
+<p class="muted">No password is stored yet.</p>
+
+<label for="user_base">User base DN</label>
+<input id="user_base" name="user_base" type="text" value="ou=people,dc=example,dc=com">
+<label for="user_filter">User filter</label>
+<input id="user_filter" name="user_filter" type="text" value="(&#38;(objectCategory=person)(objectClass=user))">
+<label for="username_attr">Username attribute</label>
+<input id="username_attr" name="username_attr" type="text" value="sAMAccountName">
+<label for="id_attr">Stable id attribute</label>
+<input id="id_attr" name="id_attr" type="text" value="objectGUID">
+<label for="disabled_filter">Disabled-account filter</label>
+<input id="disabled_filter" name="disabled_filter" type="text" value="(userAccountControl:1.2.840.113556.1.4.803:=2)">
+<label for="group_base">Group base DN (empty: the user base)</label>
+<input id="group_base" name="group_base" type="text" value="ou=groups,dc=example,dc=com">
+<label for="membership_filter">Group membership filter (uses {user_dn})</label>
+<input id="membership_filter" name="membership_filter" type="text" value="(&#38;(objectClass=group)(member:1.2.840.113556.1.4.1941:={user_dn}))">
+<label for="group_name_attr">Group name attribute</label>
+<input id="group_name_attr" name="group_name_attr" type="text" value="cn">
+<label for="required_group">Required group DN (empty: any user under the base)</label>
+<input id="required_group" name="required_group" type="text" value="cn=halo-users,ou=groups,dc=example,dc=com">
+<label for="admin_group">Admin group DN (optional)</label>
+<input id="admin_group" name="admin_group" type="text" value="cn=halo-admins,ou=groups,dc=example,dc=com">
+<label for="provisioning">Provisioning</label>
+<select id="provisioning" name="provisioning">
+<option value="automatic" selected>Automatic: users are created at first sign-in</option>
+<option value="admin_added">Admin added: only users an admin adds</option>
+</select>
+<label class="inline"><input type="checkbox" name="require_totp" value="on" checked> Require a one-time code (TOTP) for directory users</label>
+<label for="test_username">Test user (optional, for the connection test)</label>
+<input id="test_username" name="test_username" type="text" value="" autocomplete="off">
+<p><button type="submit">Save</button>
+<button class="secondary" type="submit" formaction="/admin/ldap/test">Test connection</button></p>
+</form>
+</section>
+<section>
+<h2>Sync</h2>
+
+<p class="muted">No sync has run yet.</p>
+
+
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/ldap_test_pass.html b/crates/server/tests/snapshots/ldap_test_pass.html
new file mode 100644
index 0000000000000000000000000000000000000000..2a0a5086f1d488596da28c38ffae2999e4b605af
--- /dev/null
+++ b/crates/server/tests/snapshots/ldap_test_pass.html
@@ -0,0 +1,115 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Directory · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/ldap" class="active">Directory</a>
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
+<h1>Directory</h1>
+
+
+<section>
+<h2>Connection test: passed</h2>
+<table>
+<tr><th></th><th>Step</th><th>Time</th><th>Detail</th></tr>
+<tr class="step-ok"><td>✓</td><td>Connect and TLS</td><td>31 ms</td><td>ldaps://dc1.example.com</td></tr>
+<tr class="step-ok"><td>✓</td><td>Service bind</td><td>12 ms</td><td>bound as the service account</td></tr>
+<tr class="step-ok"><td>✓</td><td>User base readable</td><td>8 ms</td><td>found 120 entries</td></tr>
+<tr class="step-ok"><td>✓</td><td>Test user</td><td>9 ms</td><td>found dana</td></tr>
+<tr class="step-ok"><td>✓</td><td>Group search</td><td>11 ms</td><td>3 groups</td></tr>
+</table>
+<p>Certificate: <code>CN=dc1.example.com</code>, issued by <code>CN=Example CA</code>, expires 2027-01-01T00:00:00Z.</p>
+<p>Test user <code>dana</code> (<code>cn=dana,ou=people,dc=example,dc=com</code>): allowed to sign in; in 3 group(s).</p>
+</section>
+
+<section>
+<h2>Directory settings</h2>
+<form method="post" action="/admin/ldap">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<label class="inline"><input type="checkbox" name="enabled" value="on" checked> Enabled (the connection is tested before it is turned on)</label>
+<label for="preset">Preset</label>
+<select id="preset" name="preset">
+<option value="active_directory" selected>Active Directory</option>
+<option value="generic">Generic LDAP (OpenLDAP, 389 DS, FreeIPA)</option>
+</select>
+<p><button class="secondary small" type="submit" name="fill" value="active_directory" formaction="/admin/ldap/preset">Fill Active Directory defaults</button>
+<button class="secondary small" type="submit" name="fill" value="generic" formaction="/admin/ldap/preset">Fill generic LDAP defaults</button></p>
+<label for="urls">Directory URLs (one per line, tried in order)</label>
+<textarea id="urls" name="urls" rows="2">ldaps://dc1.example.com
+ldaps://dc2.example.com</textarea>
+<label class="inline"><input type="checkbox" name="allow_unencrypted" value="on"> Allow plain ldap:// without TLS</label>
+<label for="custom_ca_pem">Custom CA certificate (PEM, optional)</label>
+<textarea id="custom_ca_pem" name="custom_ca_pem" rows="3"></textarea>
+<label class="inline"><input type="checkbox" name="custom_ca_only" value="on"> Trust only this CA</label>
+<label for="bind_dn">Service account (bind DN)</label>
+<input id="bind_dn" name="bind_dn" type="text" value="cn=halo,ou=service,dc=example,dc=com" autocomplete="off">
+<label for="bind_password">Service account password</label>
+<input id="bind_password" name="bind_password" type="password" value="" autocomplete="new-password">
+<p class="muted">No password is stored yet.</p>
+
+<label for="user_base">User base DN</label>
+<input id="user_base" name="user_base" type="text" value="ou=people,dc=example,dc=com">
+<label for="user_filter">User filter</label>
+<input id="user_filter" name="user_filter" type="text" value="(&#38;(objectCategory=person)(objectClass=user))">
+<label for="username_attr">Username attribute</label>
+<input id="username_attr" name="username_attr" type="text" value="sAMAccountName">
+<label for="id_attr">Stable id attribute</label>
+<input id="id_attr" name="id_attr" type="text" value="objectGUID">
+<label for="disabled_filter">Disabled-account filter</label>
+<input id="disabled_filter" name="disabled_filter" type="text" value="(userAccountControl:1.2.840.113556.1.4.803:=2)">
+<label for="group_base">Group base DN (empty: the user base)</label>
+<input id="group_base" name="group_base" type="text" value="ou=groups,dc=example,dc=com">
+<label for="membership_filter">Group membership filter (uses {user_dn})</label>
+<input id="membership_filter" name="membership_filter" type="text" value="(&#38;(objectClass=group)(member:1.2.840.113556.1.4.1941:={user_dn}))">
+<label for="group_name_attr">Group name attribute</label>
+<input id="group_name_attr" name="group_name_attr" type="text" value="cn">
+<label for="required_group">Required group DN (empty: any user under the base)</label>
+<input id="required_group" name="required_group" type="text" value="cn=halo-users,ou=groups,dc=example,dc=com">
+<label for="admin_group">Admin group DN (optional)</label>
+<input id="admin_group" name="admin_group" type="text" value="cn=halo-admins,ou=groups,dc=example,dc=com">
+<label for="provisioning">Provisioning</label>
+<select id="provisioning" name="provisioning">
+<option value="automatic" selected>Automatic: users are created at first sign-in</option>
+<option value="admin_added">Admin added: only users an admin adds</option>
+</select>
+<label class="inline"><input type="checkbox" name="require_totp" value="on" checked> Require a one-time code (TOTP) for directory users</label>
+<label for="test_username">Test user (optional, for the connection test)</label>
+<input id="test_username" name="test_username" type="text" value="dana" autocomplete="off">
+<p><button type="submit">Save</button>
+<button class="secondary" type="submit" formaction="/admin/ldap/test">Test connection</button></p>
+</form>
+</section>
+<section>
+<h2>Sync</h2>
+
+<p class="muted">No sync has run yet.</p>
+
+
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/message.html b/crates/server/tests/snapshots/message.html
index 6cb9e3d852d562bd1d67fd8a038c97839ba313d2..66508e144e61a2b758cdfde4b8c03df17dadcaae 100644
--- a/crates/server/tests/snapshots/message.html
+++ b/crates/server/tests/snapshots/message.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Link not valid · Halo</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 </head>
 <body>
 <main class="narrow">
diff --git a/crates/server/tests/snapshots/settings.html b/crates/server/tests/snapshots/settings.html
index 9f2c393cf5f7e4908422849e33d9ab76aafd4112..9360b8d2e8e4089efa9aad3cecc09833d0eb650e 100644
--- a/crates/server/tests/snapshots/settings.html
+++ b/crates/server/tests/snapshots/settings.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Server settings · Halo admin</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 <script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
 </head>
 <body>
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/ldap">Directory</a>
 <a href="/admin/settings" class="active">Server settings</a>
 </nav>
 <span class="muted">root</span>
@@ -41,6 +42,9 @@
 <label for="passphrase_every_days">Ask for the Halo passphrase every (days)</label>
 <input class="short" id="passphrase_every_days" name="passphrase_every_days" type="number" min="1" max="365" value="">
 <p class="muted">Leave empty for off (the default). The app asks for the passphrase again after this many days.</p>
+<label for="directory_sync_minutes">Directory sync interval (minutes)</label>
+<input class="short" id="directory_sync_minutes" name="directory_sync_minutes" type="number" min="5" max="1440" value="60" required>
+<p class="muted">How often the server re-reads the LDAP / Active Directory: 5 minutes to 24 hours. Default 60.</p>
 <button type="submit">Save</button>
 </form>
 </section>
diff --git a/crates/server/tests/snapshots/settings_error.html b/crates/server/tests/snapshots/settings_error.html
index 7b7496f2796046dd64f1261398db2982ba3ee20f..0bb174145d2bf91171f28f569a5a78e1fb45e356 100644
--- a/crates/server/tests/snapshots/settings_error.html
+++ b/crates/server/tests/snapshots/settings_error.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Server settings · Halo admin</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 <script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
 </head>
 <body>
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/ldap">Directory</a>
 <a href="/admin/settings" class="active">Server settings</a>
 </nav>
 <span class="muted">root</span>
@@ -41,6 +42,9 @@
 <label for="passphrase_every_days">Ask for the Halo passphrase every (days)</label>
 <input class="short" id="passphrase_every_days" name="passphrase_every_days" type="number" min="1" max="365" value="14">
 <p class="muted">Leave empty for off (the default). The app asks for the passphrase again after this many days.</p>
+<label for="directory_sync_minutes">Directory sync interval (minutes)</label>
+<input class="short" id="directory_sync_minutes" name="directory_sync_minutes" type="number" min="5" max="1440" value="3" required>
+<p class="muted">How often the server re-reads the LDAP / Active Directory: 5 minutes to 24 hours. Default 60.</p>
 <button type="submit">Save</button>
 </form>
 </section>
diff --git a/crates/server/tests/snapshots/setup_done.html b/crates/server/tests/snapshots/setup_done.html
index b36cae9f1ab509c5a07e1fac4d97cf7d3992912f..1cbc5199045e14e8f5fc66e5a2741461fd921803 100644
--- a/crates/server/tests/snapshots/setup_done.html
+++ b/crates/server/tests/snapshots/setup_done.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Admin created · Halo</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 </head>
 <body>
 <main class="narrow">
diff --git a/crates/server/tests/snapshots/setup_done_reset.html b/crates/server/tests/snapshots/setup_done_reset.html
index 4274480a57c866989e210b36ad60df166094fbb9..1d3862c06d4293470f437126e56a97cf8cf6b92b 100644
--- a/crates/server/tests/snapshots/setup_done_reset.html
+++ b/crates/server/tests/snapshots/setup_done_reset.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Admin reset · Halo</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 </head>
 <body>
 <main class="narrow">
diff --git a/crates/server/tests/snapshots/setup_first_admin.html b/crates/server/tests/snapshots/setup_first_admin.html
index b4170d31aad5c5ad0723ada0df6e7d593d8b7606..c27424767565b2a562de66c23fb61ea8f5357b0b 100644
--- a/crates/server/tests/snapshots/setup_first_admin.html
+++ b/crates/server/tests/snapshots/setup_first_admin.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Set up Halo · Halo</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 </head>
 <body>
 <main class="narrow">
diff --git a/crates/server/tests/snapshots/setup_reset_admin.html b/crates/server/tests/snapshots/setup_reset_admin.html
index 89d0579aaa49d6a293d0dc2d114295e426dbebdc..32fde538438f24d68476a25bc4f9f910aac9e04b 100644
--- a/crates/server/tests/snapshots/setup_reset_admin.html
+++ b/crates/server/tests/snapshots/setup_reset_admin.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Reset admin · Halo</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 </head>
 <body>
 <main class="narrow">
diff --git a/crates/server/tests/snapshots/signin.html b/crates/server/tests/snapshots/signin.html
index 8355228e77b80fec9fe18c3e5b36a9990370b3a2..7087ae1db72a2af3f3f114e5c4b86052bb9ec3c8 100644
--- a/crates/server/tests/snapshots/signin.html
+++ b/crates/server/tests/snapshots/signin.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Sign in · Halo</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 </head>
 <body>
 <main class="narrow">
diff --git a/crates/server/tests/snapshots/signin_enrol.html b/crates/server/tests/snapshots/signin_enrol.html
index eb73d5e60002888ee1fac015fe9e693cbd8ac316..29b208b0ef8359ed1cf90252a34d8f46eac159b0 100644
--- a/crates/server/tests/snapshots/signin_enrol.html
+++ b/crates/server/tests/snapshots/signin_enrol.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Set up your authenticator · Halo</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 </head>
 <body>
 <main class="narrow">
diff --git a/crates/server/tests/snapshots/signin_enrol_error.html b/crates/server/tests/snapshots/signin_enrol_error.html
index 7aa7f59ca99d596e385d691bb47624d6cd3d2c9f..5d579aa65a1800a8457bcad64f7d9dc5d91efe86 100644
--- a/crates/server/tests/snapshots/signin_enrol_error.html
+++ b/crates/server/tests/snapshots/signin_enrol_error.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Set up your authenticator · Halo</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 </head>
 <body>
 <main class="narrow">
diff --git a/crates/server/tests/snapshots/signin_error.html b/crates/server/tests/snapshots/signin_error.html
index 0b7a6630f0e1a77cb815b4ae698d0f0dae23d0aa..67b95d91ebed168a402f1332692a133a258e5072 100644
--- a/crates/server/tests/snapshots/signin_error.html
+++ b/crates/server/tests/snapshots/signin_error.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Sign in · Halo</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 </head>
 <body>
 <main class="narrow">
diff --git a/crates/server/tests/snapshots/user.html b/crates/server/tests/snapshots/user.html
index 16e72536eb5152e4fffc10da228402675f951846..89c4f31f0d22f17a60358331e9630ab3a919e57d 100644
--- a/crates/server/tests/snapshots/user.html
+++ b/crates/server/tests/snapshots/user.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>bob · Halo admin</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 <script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
 </head>
 <body>
@@ -15,6 +15,7 @@
 <a href="/admin/users" class="active">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
 <span class="muted">root</span>
diff --git a/crates/server/tests/snapshots/user_delete.html b/crates/server/tests/snapshots/user_delete.html
index bd1eaaa03a47a8f1a420bb9f814e817d2f665100..ea3e029c9dad270645c8d14f0f4887a817fc84de 100644
--- a/crates/server/tests/snapshots/user_delete.html
+++ b/crates/server/tests/snapshots/user_delete.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Delete bob · Halo admin</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 <script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
 </head>
 <body>
@@ -15,6 +15,7 @@
 <a href="/admin/users" class="active">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
 <span class="muted">root</span>
diff --git a/crates/server/tests/snapshots/user_delete_no_vaults.html b/crates/server/tests/snapshots/user_delete_no_vaults.html
index c6b4330ed23ee539f0dfa5f2b70c07d0dbbd60d4..dcf9bd90674647685d972b48c5c97a63e2caab23 100644
--- a/crates/server/tests/snapshots/user_delete_no_vaults.html
+++ b/crates/server/tests/snapshots/user_delete_no_vaults.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Delete ada · Halo admin</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 <script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
 </head>
 <body>
@@ -15,6 +15,7 @@
 <a href="/admin/users" class="active">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
 <span class="muted">root</span>
diff --git a/crates/server/tests/snapshots/user_no_keys.html b/crates/server/tests/snapshots/user_no_keys.html
index 6ce36dd345f8d30687245f3b4df87e9d9f48f883..cae1920d23b33ca65ec360b594fb1b749e3d0ddd 100644
--- a/crates/server/tests/snapshots/user_no_keys.html
+++ b/crates/server/tests/snapshots/user_no_keys.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>bob · Halo admin</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 <script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
 </head>
 <body>
@@ -15,6 +15,7 @@
 <a href="/admin/users" class="active">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
 <span class="muted">root</span>
diff --git a/crates/server/tests/snapshots/users.html b/crates/server/tests/snapshots/users.html
index dcedb43c9cb3dc7dd36e6506d87c38db44644a4b..9c8fad8f41eb9bd590dc0dcd40f0345f16e6434f 100644
--- a/crates/server/tests/snapshots/users.html
+++ b/crates/server/tests/snapshots/users.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Users · Halo admin</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 <script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
 </head>
 <body>
@@ -15,6 +15,7 @@
 <a href="/admin/users" class="active">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
 <span class="muted">root</span>
diff --git a/crates/server/tests/snapshots/users_error.html b/crates/server/tests/snapshots/users_error.html
index 21a36f4d19520256995ed28cad2e61ee09d4e4f1..87012504b08a14634b9255fe7ff034cd3044eeaf 100644
--- a/crates/server/tests/snapshots/users_error.html
+++ b/crates/server/tests/snapshots/users_error.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Users · Halo admin</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 <script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
 </head>
 <body>
@@ -15,6 +15,7 @@
 <a href="/admin/users" class="active">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
 <span class="muted">root</span>
diff --git a/crates/server/tests/snapshots/users_invite_link.html b/crates/server/tests/snapshots/users_invite_link.html
index 04b013caf1d472d17ae6c32977783c6b2cad318c..d7f61c7e73a242dc0f2bd1352ea09da83ebbdc1b 100644
--- a/crates/server/tests/snapshots/users_invite_link.html
+++ b/crates/server/tests/snapshots/users_invite_link.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Users · Halo admin</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 <script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
 </head>
 <body>
@@ -15,6 +15,7 @@
 <a href="/admin/users" class="active">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
 <span class="muted">root</span>
diff --git a/crates/server/tests/snapshots/vault.html b/crates/server/tests/snapshots/vault.html
index 9b8b31c4571debe5853e554cc5e40fe13cc039b3..0917f2237a99e637cf6589cf56b08101ebd3d70e 100644
--- a/crates/server/tests/snapshots/vault.html
+++ b/crates/server/tests/snapshots/vault.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Vault 00000006 · Halo admin</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 <script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
 </head>
 <body>
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults" class="active">Vaults</a>
+<a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
 <span class="muted">root</span>
diff --git a/crates/server/tests/snapshots/vault_rotation_pending.html b/crates/server/tests/snapshots/vault_rotation_pending.html
index cc466acf242f898b631a8d413b6f8d0228d35d5d..504f4704873082f4ea349b4112eb51932447388d 100644
--- a/crates/server/tests/snapshots/vault_rotation_pending.html
+++ b/crates/server/tests/snapshots/vault_rotation_pending.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Vault 00000006 · Halo admin</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 <script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
 </head>
 <body>
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults" class="active">Vaults</a>
+<a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
 <span class="muted">root</span>
diff --git a/crates/server/tests/snapshots/vaults.html b/crates/server/tests/snapshots/vaults.html
index 79cc70f2e47356fd9348523a9219055972460764..485d3769096e697bf7b393f3327af217297fff37 100644
--- a/crates/server/tests/snapshots/vaults.html
+++ b/crates/server/tests/snapshots/vaults.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Vaults · Halo admin</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 <script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
 </head>
 <body>
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults" class="active">Vaults</a>
+<a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
 <span class="muted">root</span>
diff --git a/crates/server/tests/snapshots/vaults_empty.html b/crates/server/tests/snapshots/vaults_empty.html
index a47c47540b9c2d4d29ce7417025ab3f9efac89a3..37d92f0fce27f161468146dffd167b80ccd18997 100644
--- a/crates/server/tests/snapshots/vaults_empty.html
+++ b/crates/server/tests/snapshots/vaults_empty.html
@@ -5,7 +5,7 @@
 <meta name="viewport" content="width=device-width, initial-scale=1">
 <meta name="referrer" content="no-referrer">
 <title>Vaults · Halo admin</title>
-<link rel="stylesheet" href="/admin/static/admin.css?v=0ae60807fea9ba15">
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
 <script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
 </head>
 <body>
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults" class="active">Vaults</a>
+<a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
 <span class="muted">root</span>
diff --git a/crates/server/tests/web_ldap.rs b/crates/server/tests/web_ldap.rs
new file mode 100644
index 0000000000000000000000000000000000000000..96c61c20c549a70e1a1285ff7ec4541838a48f71
--- /dev/null
+++ b/crates/server/tests/web_ldap.rs
@@ -0,0 +1,506 @@
+//! Web admin: the Directory page (LDAP settings, test connection, presets
+//! and the sync panel), against the in-process server and the test directory.
+
+mod common;
+
+use common::browser::Browser;
+use halo_ldap_testserver::{Directory as TestDir, LdapTestServer, Profile, SERVICE_PASSWORD};
+use halo_server::admin;
+use halo_server::store::{self, SyncCounts, SyncOutcome, SyncStatus};
+use halo_server::testing::TestServer;
+use halo_server_ldap::{LdapSettings, Preset};
+
+struct Env {
+    server: TestServer,
+    browser: Browser,
+    csrf: String,
+    ldap: LdapTestServer,
+    dir: TestDir,
+}
+
+async fn env() -> Env {
+    let server = TestServer::start().await;
+    let root = server.add_admin("root", "password-1").await;
+    let mut browser = Browser::new(&server);
+    browser.sign_in(&server, &root).await;
+    let csrf = browser.csrf("/admin/users").await;
+    let dir = TestDir::seeded(Profile::ActiveDirectory);
+    let ldap = LdapTestServer::start(dir.clone()).await.unwrap();
+    Env {
+        server,
+        browser,
+        csrf,
+        ldap,
+        dir,
+    }
+}
+
+impl Env {
+    /// The form's fields for the test directory; `tweak` edits them by name.
+    fn fields(&self, tweak: &[(&str, &str)]) -> Vec<(String, String)> {
+        let base = self.dir.base_dn();
+        let mut fields: Vec<(String, String)> = [
+            ("csrf", self.csrf.clone()),
+            ("enabled", "on".into()),
+            ("preset", "active_directory".into()),
+            ("urls", self.ldap.url()),
+            ("allow_unencrypted", "on".into()),
+            ("bind_dn", self.dir.service_dn()),
+            ("bind_password", SERVICE_PASSWORD.into()),
+            ("user_base", format!("ou=people,{base}")),
+            (
+                "user_filter",
+                "(&(objectCategory=person)(objectClass=user))".into(),
+            ),
+            ("username_attr", "sAMAccountName".into()),
+            ("id_attr", "objectGUID".into()),
+            (
+                "disabled_filter",
+                "(userAccountControl:1.2.840.113556.1.4.803:=2)".into(),
+            ),
+            ("group_base", format!("ou=groups,{base}")),
+            (
+                "membership_filter",
+                "(&(objectClass=group)(member:1.2.840.113556.1.4.1941:={user_dn}))".into(),
+            ),
+            ("group_name_attr", "cn".into()),
+            ("provisioning", "automatic".into()),
+            ("require_totp", "on".into()),
+        ]
+        .into_iter()
+        .map(|(k, v)| (k.to_string(), v))
+        .collect();
+        for (name, value) in tweak {
+            fields.retain(|(k, _)| k != name);
+            if !value.is_empty() || *name == "bind_password" {
+                fields.push((name.to_string(), value.to_string()));
+            }
+        }
+        fields
+    }
+
+    async fn post(&mut self, path: &str, fields: Vec<(String, String)>) -> common::browser::Page {
+        let refs: Vec<(&str, &str)> = fields
+            .iter()
+            .map(|(k, v)| (k.as_str(), v.as_str()))
+            .collect();
+        self.browser.post(path, &refs).await
+    }
+
+    async fn stored(&self) -> Option<LdapSettings> {
+        self.server
+            .state
+            .db()
+            .run(|conn| store::get_ldap_settings(conn))
+            .await
+            .unwrap()
+    }
+}
+
+#[tokio::test]
+async fn page_needs_a_session_and_shows_the_empty_form() {
+    let server = TestServer::start().await;
+    let mut anon = Browser::new(&server);
+    let page = anon.get("/admin/ldap").await;
+    assert_ne!(page.status, 200);
+
+    let mut e = env().await;
+    let page = e.browser.get("/admin/ldap").await;
+    page.assert_status(200)
+        .assert_contains(">Directory</a>")
+        .assert_contains("No password is stored yet.")
+        .assert_contains("No sync has run yet.");
+    assert_eq!(
+        page.headers.get("cache-control").unwrap().to_str().unwrap(),
+        "no-store"
+    );
+    assert!(!page.body.contains("<script>"));
+    assert_eq!(page.field("username_attr"), "sAMAccountName");
+}
+
+#[tokio::test]
+async fn every_post_needs_the_csrf_token() {
+    let mut e = env().await;
+    for path in [
+        "/admin/ldap",
+        "/admin/ldap/test",
+        "/admin/ldap/preset",
+        "/admin/ldap/sync",
+        "/admin/ldap/sync/apply",
+    ] {
+        e.browser.post(path, &[]).await.assert_status(403);
+        e.browser
+            .post(path, &[("csrf", "wrong")])
+            .await
+            .assert_status(403);
+    }
+    assert!(e.stored().await.is_none());
+}
+
+#[tokio::test]
+async fn saving_enables_the_directory_and_never_shows_the_password() {
+    let mut e = env().await;
+    let fields = e.fields(&[]);
+    let page = e.post("/admin/ldap", fields).await;
+    assert_eq!(page.status, 303, "{}", page.body);
+    let page = e.browser.get(page.location()).await;
+    page.assert_status(200)
+        .assert_contains("Saved.")
+        .assert_contains("A password is stored. Leave empty to keep it.");
+    assert!(!page.body.contains(SERVICE_PASSWORD));
+    let stored = e.stored().await.unwrap();
+    assert!(stored.enabled);
+    assert_eq!(stored.bind_password, SERVICE_PASSWORD);
+    assert_eq!(stored.preset, Preset::ActiveDirectory);
+    assert!(e.server.state.directory_generation() > 0);
+
+    // An empty password field keeps the stored one.
+    let fields = e.fields(&[("bind_password", ""), ("require_totp", "")]);
+    let page = e.post("/admin/ldap", fields).await;
+    assert_eq!(page.status, 303);
+    let stored = e.stored().await.unwrap();
+    assert_eq!(stored.bind_password, SERVICE_PASSWORD);
+    assert!(!stored.require_totp);
+}
+
+#[tokio::test]
+async fn enabling_is_refused_when_the_connection_test_fails() {
+    let mut e = env().await;
+    let fields = e.fields(&[("bind_password", "wrong-password"), ("bind_dn", "cn=halo")]);
+    let page = e.post("/admin/ldap", fields).await;
+    page.assert_status(422)
+        .assert_contains("The connection test failed, so the directory was not enabled.")
+        .assert_contains("Connect and TLS")
+        .assert_contains("Service bind");
+    assert!(!page.body.contains("wrong-password"));
+    // Unsaved form values come back; nothing was stored.
+    assert_eq!(page.field("bind_dn"), "cn=halo");
+    assert_eq!(
+        page.field("user_base"),
+        format!("ou=people,{}", e.dir.base_dn())
+    );
+    assert!(e.stored().await.is_none());
+
+    // Unreachable directory: fails fast and still re-renders.
+    let fields = e.fields(&[("urls", "ldap://127.0.0.1:1")]);
+    let page = e.post("/admin/ldap", fields).await;
+    page.assert_status(422);
+    assert!(e.stored().await.is_none());
+
+    // Saving with Enabled off needs no passing test.
+    let fields = e.fields(&[("urls", "ldap://127.0.0.1:1"), ("enabled", "")]);
+    let page = e.post("/admin/ldap", fields).await;
+    assert_eq!(page.status, 303);
+    assert!(!e.stored().await.unwrap().enabled);
+}
+
+#[tokio::test]
+async fn invalid_settings_are_rejected_with_the_form_kept() {
+    let mut e = env().await;
+    let fields = e.fields(&[("membership_filter", "(member={x})"), ("enabled", "")]);
+    let page = e.post("/admin/ldap", fields).await;
+    page.assert_status(400)
+        .assert_contains("The membership filter must contain {user_dn}.");
+    assert_eq!(page.field("membership_filter"), "(member={x})");
+    assert!(e.stored().await.is_none());
+}
+
+#[tokio::test]
+async fn test_connection_renders_the_report_and_saves_nothing() {
+    let mut e = env().await;
+    let fields = e.fields(&[("test_username", "dana")]);
+    let page = e.post("/admin/ldap/test", fields).await;
+    page.assert_status(200)
+        .assert_contains("Connection test: passed")
+        .assert_contains("Connect and TLS")
+        .assert_contains("Service bind")
+        .assert_contains("Test user")
+        .assert_contains("<td>\u{2713}</td>")
+        .assert_contains(" ms</td>");
+    assert!(!page.body.contains(SERVICE_PASSWORD));
+    assert_eq!(page.field("test_username"), "dana");
+    assert!(e.stored().await.is_none());
+
+    // A failing test is shown as a failure.
+    let fields = e.fields(&[("bind_password", "nope")]);
+    let page = e.post("/admin/ldap/test", fields).await;
+    page.assert_status(200)
+        .assert_contains("Connection test: failed")
+        .assert_contains("The connection test failed. Nothing was saved.");
+    assert!(!page.body.contains("nope</"));
+    assert!(e.stored().await.is_none());
+}
+
+#[tokio::test]
+async fn test_connection_uses_the_stored_password_when_the_field_is_empty() {
+    let mut e = env().await;
+    let fields = e.fields(&[]);
+    assert_eq!(e.post("/admin/ldap", fields).await.status, 303);
+    let fields = e.fields(&[("bind_password", "")]);
+    let page = e.post("/admin/ldap/test", fields).await;
+    page.assert_status(200)
+        .assert_contains("Connection test: passed");
+}
+
+#[tokio::test]
+async fn preset_buttons_fill_the_fields_unsaved() {
+    let mut e = env().await;
+    let mut fields = e.fields(&[("username_attr", "x"), ("bind_dn", "cn=typed")]);
+    fields.push(("fill".into(), "generic".into()));
+    let page = e.post("/admin/ldap/preset", fields).await;
+    page.assert_status(200).assert_contains("Preset filled in.");
+    assert_eq!(page.field("username_attr"), "uid");
+    assert_eq!(page.field("id_attr"), "entryUUID");
+    assert_eq!(page.field("bind_dn"), "cn=typed", "other fields are kept");
+    assert!(page.body.contains("<option value=\"generic\" selected>"));
+    assert!(e.stored().await.is_none());
+
+    let mut fields = e.fields(&[("username_attr", "x")]);
+    fields.push(("fill".into(), "active_directory".into()));
+    let page = e.post("/admin/ldap/preset", fields).await;
+    assert_eq!(page.field("username_attr"), "sAMAccountName");
+}
+
+#[tokio::test]
+async fn plain_ldap_shows_a_red_banner() {
+    let mut e = env().await;
+    let fields = e.fields(&[("enabled", "")]);
+    let page = e.post("/admin/ldap", fields).await;
+    assert_eq!(page.status, 303);
+    let page = e.browser.get("/admin/ldap").await;
+    page.assert_contains("Plain ldap:// is allowed");
+    let fields = e.fields(&[("enabled", ""), ("allow_unencrypted", "")]);
+    e.post("/admin/ldap", fields).await;
+    let page = e.browser.get("/admin/ldap").await;
+    assert!(!page.body.contains("Plain ldap:// is allowed"));
+}
+
+async fn put_status(e: &Env, status: SyncStatus) {
+    e.server
+        .state
+        .db()
+        .run(move |conn| {
+            conn.execute(
+                "INSERT OR REPLACE INTO ldap_sync (id, started_at, finished_at, outcome, counts, error, paused_gone)
+                 VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6)",
+                rusqlite::params![
+                    status.started_at,
+                    status.finished_at,
+                    match status.outcome {
+                        SyncOutcome::Ok => "ok",
+                        SyncOutcome::Failed => "failed",
+                        SyncOutcome::Paused => "paused",
+                    },
+                    serde_json::to_string(&status.counts).unwrap(),
+                    status.error,
+                    status.paused_gone,
+                ],
+            )
+            .map(|_| ())
+            .map_err(halo_server::StoreError::from)
+        })
+        .await
+        .unwrap();
+}
+
+fn status(outcome: SyncOutcome, error: Option<&str>) -> SyncStatus {
+    SyncStatus {
+        started_at: Some(1_700_000_000),
+        finished_at: Some(1_700_000_060),
+        outcome,
+        counts: SyncCounts {
+            checked: 12,
+            disabled: 1,
+            ..SyncCounts::default()
+        },
+        error: error.map(str::to_string),
+        paused_gone: None,
+    }
+}
+
+#[tokio::test]
+async fn sync_panel_shows_each_outcome() {
+    let mut e = env().await;
+    let fields = e.fields(&[]);
+    assert_eq!(e.post("/admin/ldap", fields).await.status, 303);
+
+    put_status(&e, status(SyncOutcome::Ok, None)).await;
+    let page = e.browser.get("/admin/ldap").await;
+    page.assert_contains("<strong class=\"step-ok\">Ok</strong>")
+        .assert_contains("Checked 12, disabled 1")
+        .assert_contains("Sync now");
+    assert!(!page.body.contains("Apply anyway"));
+
+    put_status(
+        &e,
+        status(SyncOutcome::Ok, Some("The last admin was kept enabled.")),
+    )
+    .await;
+    e.browser
+        .get("/admin/ldap")
+        .await
+        .assert_contains("The last admin was kept enabled.");
+
+    put_status(
+        &e,
+        status(SyncOutcome::Failed, Some("directory unreachable")),
+    )
+    .await;
+    e.browser
+        .get("/admin/ldap")
+        .await
+        .assert_contains("Failed")
+        .assert_contains("directory unreachable");
+
+    let mut paused = status(
+        SyncOutcome::Paused,
+        Some("Paused: 40 users are gone and 2 would be newly disabled."),
+    );
+    paused.paused_gone = Some(0);
+    put_status(&e, paused).await;
+    e.browser
+        .get("/admin/ldap")
+        .await
+        .assert_contains("Paused: 40 users are gone and 2 would be newly disabled.")
+        .assert_contains("Apply anyway")
+        .assert_contains("Keep paused")
+        .assert_contains("action=\"/admin/ldap/sync/apply\"");
+}
+
+#[tokio::test]
+async fn sync_buttons_request_runs() {
+    let mut e = env().await;
+    let csrf = e.csrf.clone();
+    let page = e
+        .browser
+        .submit("/admin/ldap/sync", &[("csrf", &csrf)])
+        .await;
+    page.assert_status(200).assert_contains("Sync requested.");
+    let page = e
+        .browser
+        .submit("/admin/ldap/sync/apply", &[("csrf", &csrf)])
+        .await;
+    page.assert_status(200)
+        .assert_contains("Applying the paused sync.");
+}
+
+#[tokio::test]
+async fn sync_interval_is_set_on_the_sessions_form_within_bounds() {
+    let mut e = env().await;
+    let csrf = e.csrf.clone();
+    let page = e.browser.get("/admin/settings").await;
+    assert_eq!(page.field("directory_sync_minutes"), "60");
+    for (value, ok) in [
+        ("4", false),
+        ("1441", false),
+        ("abc", false),
+        ("5", true),
+        ("1440", true),
+    ] {
+        let page = e
+            .browser
+            .submit(
+                "/admin/settings/sessions",
+                &[
+                    ("csrf", &csrf),
+                    ("access_ttl_minutes", "60"),
+                    ("idle_limit_days", "30"),
+                    ("passphrase_every_days", ""),
+                    ("directory_sync_minutes", value),
+                ],
+            )
+            .await;
+        if ok {
+            page.assert_contains("Saved.");
+            let stored = admin::get_settings(&e.server.state).await.unwrap();
+            assert_eq!(
+                stored.directory_sync_secs,
+                value.parse::<i64>().unwrap() * 60
+            );
+        } else {
+            page.assert_contains("directory sync interval");
+            assert_eq!(page.field("directory_sync_minutes"), value);
+        }
+    }
+}
+
+const REENTER: &str = "Re-enter the service account password to use a different server or account.";
+
+async fn save_stored(e: &mut Env) {
+    let fields = e.fields(&[]);
+    assert_eq!(e.post("/admin/ldap", fields).await.status, 303);
+}
+
+#[tokio::test]
+async fn the_stored_password_is_never_sent_to_a_changed_target() {
+    let mut e = env().await;
+    save_stored(&mut e).await;
+    let other = LdapTestServer::start(TestDir::seeded(Profile::ActiveDirectory))
+        .await
+        .unwrap();
+    let before = other.directory().bind_count();
+
+    // New URL, empty password field: refused, no network call.
+    let fields = e.fields(&[("urls", &other.url()), ("bind_password", "")]);
+    e.post("/admin/ldap/test", fields.clone())
+        .await
+        .assert_status(400)
+        .assert_contains(REENTER);
+    e.post("/admin/ldap", fields)
+        .await
+        .assert_status(422)
+        .assert_contains(REENTER);
+    assert_eq!(other.directory().bind_count(), before);
+    // Nothing was saved over the stored settings.
+    assert_eq!(e.stored().await.unwrap().urls, vec![e.ldap.url()]);
+
+    // New bind DN: refused too.
+    let binds = e.ldap.directory().bind_count();
+    let fields = e.fields(&[
+        ("bind_dn", "cn=someone-else,dc=halo,dc=test"),
+        ("bind_password", ""),
+    ]);
+    e.post("/admin/ldap/test", fields)
+        .await
+        .assert_status(400)
+        .assert_contains(REENTER);
+    assert_eq!(e.ldap.directory().bind_count(), binds);
+
+    // A typed password works against the new server.
+    let fields = e.fields(&[("urls", &other.url())]);
+    e.post("/admin/ldap/test", fields.clone())
+        .await
+        .assert_status(200)
+        .assert_contains("Connection test: passed");
+    assert!(other.directory().bind_count() > before);
+    assert_eq!(e.post("/admin/ldap", fields).await.status, 303);
+    let stored = e.stored().await.unwrap();
+    assert_eq!(stored.urls, vec![other.url()]);
+    assert_eq!(stored.bind_password, SERVICE_PASSWORD);
+}
+
+#[tokio::test]
+async fn a_changed_target_saved_disabled_stores_an_empty_password() {
+    let mut e = env().await;
+    save_stored(&mut e).await;
+    let fields = e.fields(&[
+        ("urls", "ldap://127.0.0.1:1"),
+        ("bind_password", ""),
+        ("enabled", ""),
+    ]);
+    assert_eq!(e.post("/admin/ldap", fields).await.status, 303);
+    let stored = e.stored().await.unwrap();
+    assert!(!stored.enabled);
+    assert_eq!(stored.bind_password, "");
+}
+
+#[tokio::test]
+async fn directory_text_is_escaped_in_the_report() {
+    let e0 = env().await;
+    let mut e = e0;
+    let fields = e.fields(&[("test_username", "<script>alert(1)</script>")]);
+    let page = e.post("/admin/ldap/test", fields).await;
+    page.assert_status(200);
+    assert!(!page.body.contains("<script>alert"));
+    page.assert_contains("&#60;script&#62;alert(1)&#60;/script&#62;");
+}
diff --git a/crates/server/tests/web_ldap_env.rs b/crates/server/tests/web_ldap_env.rs
new file mode 100644
index 0000000000000000000000000000000000000000..3bc211334d678497d7138a69f47dcee380c526e3
--- /dev/null
+++ b/crates/server/tests/web_ldap_env.rs
@@ -0,0 +1,127 @@
+//! The Directory page with `HALO_LDAP_BIND_PASSWORD` set. Its own test
+//! binary: the variable is process-wide.
+
+mod common;
+
+use common::browser::Browser;
+use halo_ldap_testserver::{Directory as TestDir, LdapTestServer, Profile, SERVICE_PASSWORD};
+use halo_server::testing::TestServer;
+
+#[tokio::test]
+async fn the_environment_password_goes_only_to_an_unchanged_target() {
+    std::env::set_var("HALO_LDAP_BIND_PASSWORD", SERVICE_PASSWORD);
+    let server = TestServer::start().await;
+    let root = server.add_admin("root", "password-1").await;
+    let mut browser = Browser::new(&server);
+    browser.sign_in(&server, &root).await;
+    let csrf = browser.csrf("/admin/users").await;
+    let dir = TestDir::seeded(Profile::ActiveDirectory);
+    let ldap = LdapTestServer::start(dir.clone()).await.unwrap();
+    let other = LdapTestServer::start(TestDir::seeded(Profile::ActiveDirectory))
+        .await
+        .unwrap();
+    let base = dir.base_dn();
+    let user_base = format!("ou=people,{base}");
+    let group_base = format!("ou=groups,{base}");
+    let bind_dn = dir.service_dn();
+
+    let fields = |url: &str, password: &str| -> Vec<(String, String)> {
+        let mut f = vec![
+            ("csrf", csrf.as_str()),
+            ("enabled", "on"),
+            ("preset", "active_directory"),
+            ("urls", url),
+            ("allow_unencrypted", "on"),
+            ("bind_dn", bind_dn.as_str()),
+            ("user_base", user_base.as_str()),
+            (
+                "user_filter",
+                "(&(objectCategory=person)(objectClass=user))",
+            ),
+            ("username_attr", "sAMAccountName"),
+            ("id_attr", "objectGUID"),
+            ("group_base", group_base.as_str()),
+            (
+                "membership_filter",
+                "(&(objectClass=group)(member:1.2.840.113556.1.4.1941:={user_dn}))",
+            ),
+            ("group_name_attr", "cn"),
+            ("provisioning", "automatic"),
+        ]
+        .into_iter()
+        .map(|(k, v)| (k.to_string(), v.to_string()))
+        .collect::<Vec<_>>();
+        if !password.is_empty() {
+            f.push(("bind_password".into(), password.into()));
+        }
+        f
+    };
+    async fn post(
+        browser: &mut Browser,
+        path: &str,
+        fields: Vec<(String, String)>,
+    ) -> common::browser::Page {
+        let refs: Vec<(&str, &str)> = fields
+            .iter()
+            .map(|(k, v)| (k.as_str(), v.as_str()))
+            .collect();
+        browser.post(path, &refs).await
+    }
+
+    // No stored settings yet: the target counts as changed, so a typed
+    // password equal to the environment's is needed.
+    let page = post(&mut browser, "/admin/ldap/test", fields(&ldap.url(), "")).await;
+    page.assert_status(400)
+        .assert_contains("Re-enter the service account password");
+    let page = post(
+        &mut browser,
+        "/admin/ldap",
+        fields(&ldap.url(), SERVICE_PASSWORD),
+    )
+    .await;
+    assert_eq!(page.status, 303, "{}", page.body);
+    let stored = server
+        .state
+        .db()
+        .run(|conn| halo_server::store::get_ldap_settings(conn))
+        .await
+        .unwrap()
+        .unwrap();
+    assert_eq!(
+        stored.bind_password, "",
+        "the environment password is never stored"
+    );
+
+    // Unchanged target: the environment password is used, nothing typed.
+    let page = post(&mut browser, "/admin/ldap/test", fields(&ldap.url(), "")).await;
+    page.assert_status(200)
+        .assert_contains("Connection test: passed");
+    assert!(browser
+        .get("/admin/ldap")
+        .await
+        .body
+        .contains("Set by HALO_LDAP_BIND_PASSWORD</p>"));
+
+    // Changed target with a wrong typed password: refused, no bind there.
+    let page = post(
+        &mut browser,
+        "/admin/ldap/test",
+        fields(&other.url(), "wrong"),
+    )
+    .await;
+    page.assert_status(400)
+        .assert_contains("Re-enter the service account password");
+    let page = post(&mut browser, "/admin/ldap", fields(&other.url(), "wrong")).await;
+    page.assert_status(422);
+    assert_eq!(other.directory().bind_count(), 0);
+
+    // Changed target with the right typed password works.
+    let page = post(
+        &mut browser,
+        "/admin/ldap/test",
+        fields(&other.url(), SERVICE_PASSWORD),
+    )
+    .await;
+    page.assert_status(200)
+        .assert_contains("Connection test: passed");
+}
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
feat(server): add the LDAP page to the web admin

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````

### Task 8: feat(server): show directory users and group rules in the web admin

**Draft commit:** `3567d03` (the tree this task must reproduce outside `docs/`).

**Files:**
- Modify `crates/server/src/admin.rs`
- Modify `crates/server/src/store/users.rs`
- Modify `crates/server/src/web/mod.rs`
- Create `crates/server/src/web/rules.rs`
- Modify `crates/server/src/web/snapshots.rs`
- Modify `crates/server/src/web/users.rs`
- Modify `crates/server/src/web/vaults.rs`
- Modify `crates/server/templates/admin.html`
- Create `crates/server/templates/rules.html`
- Modify `crates/server/templates/user.html`
- Modify `crates/server/templates/users.html`
- Modify `crates/server/templates/vault.html`
- Modify `crates/server/tests/snapshots/devices.html`
- Modify `crates/server/tests/snapshots/devices_empty.html`
- Modify `crates/server/tests/snapshots/ldap_empty.html`
- Modify `crates/server/tests/snapshots/ldap_env_password.html`
- Modify `crates/server/tests/snapshots/ldap_filled.html`
- Modify `crates/server/tests/snapshots/ldap_sync_failed.html`
- Modify `crates/server/tests/snapshots/ldap_sync_paused.html`
- Modify `crates/server/tests/snapshots/ldap_test_fail.html`
- Modify `crates/server/tests/snapshots/ldap_test_pass.html`
- Create `crates/server/tests/snapshots/rules.html`
- Create `crates/server/tests/snapshots/rules_empty.html`
- Modify `crates/server/tests/snapshots/settings.html`
- Modify `crates/server/tests/snapshots/settings_error.html`
- Modify `crates/server/tests/snapshots/user.html`
- Modify `crates/server/tests/snapshots/user_delete.html`
- Modify `crates/server/tests/snapshots/user_delete_no_vaults.html`
- Create `crates/server/tests/snapshots/user_directory.html`
- Create `crates/server/tests/snapshots/user_directory_admin_disabled.html`
- Create `crates/server/tests/snapshots/user_directory_self.html`
- Modify `crates/server/tests/snapshots/user_no_keys.html`
- Modify `crates/server/tests/snapshots/users.html`
- Create `crates/server/tests/snapshots/users_directory.html`
- Create `crates/server/tests/snapshots/users_directory_form.html`
- Create `crates/server/tests/snapshots/users_directory_search.html`
- Create `crates/server/tests/snapshots/users_directory_search_error.html`
- Modify `crates/server/tests/snapshots/users_error.html`
- Modify `crates/server/tests/snapshots/users_invite_link.html`
- Modify `crates/server/tests/snapshots/vault.html`
- Modify `crates/server/tests/snapshots/vault_rotation_pending.html`
- Create `crates/server/tests/snapshots/vault_rules.html`
- Modify `crates/server/tests/snapshots/vaults.html`
- Modify `crates/server/tests/snapshots/vaults_empty.html`
- Create `crates/server/tests/web_directory_users.rs`

**Interfaces:**
- Routes: `GET /admin/users?q=`, `POST /admin/users/directory`, `POST /admin/users/{id}/reset-totp`, `GET /admin/rules`, `POST /admin/rules/{vault}/{rule}/delete`. `admin::{reset_totp, add_directory_user, search_directory_users, list_rules}`.

**Tests:** Source column and badges; search and add with the provisioning gate and clashes; Reset TOTP effects and refusals; a group admin can't be demoted until made admin by hand; rules page and deletion; CSRF; the search prefix cap.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/server/src/admin.rs b/crates/server/src/admin.rs
index 588e3b1e16776468c427944b69162375146eed58..5f775993230a213497d68d7bb60c2c157b0727ac 100644
--- a/crates/server/src/admin.rs
+++ b/crates/server/src/admin.rs
@@ -10,11 +10,12 @@ use std::collections::HashSet;
 use std::fmt;
 
 use halo_core_vault::{fingerprint, UserPublicKeys};
-use halo_server_api::{Role, Scope, SignOutReason};
+use halo_server_api::{AccountSource, Role, Scope, SignOutReason};
 use halo_server_auth::{
     check_password_strength, hash_token, invite_is_usable, new_token, verify_totp, AuthError,
     TotpSecret, INVITE_TTL_SECS,
 };
+use halo_server_ldap::Provisioning;
 use halo_vault_log as vlog;
 use rusqlite::{Connection, Transaction, TransactionBehavior};
 use uuid::Uuid;
@@ -23,6 +24,12 @@ use crate::backup::{self, BackupInfo};
 use crate::store::{self, Device, ServerSettings, User, VaultStats};
 use crate::{AppState, StoreError};
 
+/// The most users "Add directory user" lists.
+pub const DIRECTORY_SEARCH_LIMIT: usize = 50;
+
+/// The longest username prefix a search uses (longer ones are cut).
+pub const DIRECTORY_SEARCH_PREFIX_MAX: usize = 64;
+
 /// `reset-admin` links last a day.
 pub const RESET_LINK_TTL_SECS: i64 = 24 * 3600;
 
@@ -58,6 +65,13 @@ pub enum AdminError {
     PasswordTooLong,
     #[error("a username is required")]
     UsernameRequired,
+    #[error("that user signs in with the directory; there is no authenticator to reset here")]
+    NotDirectoryUser,
+    /// Adding or looking up a directory user failed; the text says why.
+    #[error("{0}")]
+    Directory(String),
+    #[error("this user is an admin through the directory's admin group; remove them from that group to remove admin")]
+    DirectoryAdmin,
     #[error("password hashing failed")]
     Hash,
     #[error("backup failed: {0}")]
@@ -164,6 +178,35 @@ pub struct MemberDetail {
     /// administrator removed them, or their user was deleted); the rotation
     /// that completes it is pending.
     pub admin_removed: bool,
+    /// Names of the group rules that grant this member access (empty for a
+    /// manual member).
+    pub via_groups: Vec<String>,
+}
+
+/// A group rule as the vault page and the Group rules page show it.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct RuleDetail {
+    pub rule_id: Uuid,
+    pub group_name: String,
+    /// The group's DN, normalised.
+    pub group_dn: String,
+    pub role: Role,
+    /// "All", "None" or "3 credentials".
+    pub scope: String,
+    /// A server admin deleted it; waiting for a Manager's app to sign the removal.
+    pub admin_removed: bool,
+    /// Enabled directory users in the group.
+    pub matching_users: u32,
+    /// Usernames of the members the rule grants access to (not departed).
+    pub via_members: Vec<String>,
+}
+
+/// A rule with its vault, for the Group rules page.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct RuleListing {
+    pub vault_id: Uuid,
+    pub owner_username: Option<String>,
+    pub rule: RuleDetail,
 }
 
 /// The vault page.
@@ -179,6 +222,7 @@ pub struct VaultDetail {
     /// Live credential records, the denominator of a Selected scope.
     pub credentials: usize,
     pub members: Vec<MemberDetail>,
+    pub rules: Vec<RuleDetail>,
 }
 
 /// The user page.
@@ -319,12 +363,18 @@ pub async fn set_disabled(
     Ok(())
 }
 
-/// Makes or removes an admin; never removes the last one.
+/// Makes or removes an admin; never removes the last one, nor an admin who
+/// is one because of the directory's admin group ([`AdminError::DirectoryAdmin`]). Either way the
+/// flag is now set by hand: a directory user's `admin_from_directory` is
+/// cleared, so the directory's admin group no longer decides it.
 pub async fn set_admin(state: &AppState, user_id: Uuid, is_admin: bool) -> Result<(), AdminError> {
     db(state, move |conn| {
         let tx = write_tx(conn)?;
         let user = require_user(&tx, user_id)?;
         if !is_admin {
+            if user.is_admin && user.admin_from_directory {
+                return Err(AdminError::DirectoryAdmin);
+            }
             guard_last_admin(&tx, &user)?;
             store::delete_admin_sessions_for(&tx, user_id)?;
         }
@@ -350,6 +400,139 @@ pub async fn sign_out_all(state: &AppState, user_id: Uuid) -> Result<usize, Admi
     Ok(devices.len())
 }
 
+/// Forgets a directory user's authenticator and signs out their devices and
+/// admin sessions; they enrol a new one at their next sign-in. Refused for a
+/// local user (re-issue their invite instead).
+pub async fn reset_totp(state: &AppState, user_id: Uuid) -> Result<(), AdminError> {
+    let now = state.now();
+    db(state, move |conn| {
+        let tx = write_tx(conn)?;
+        let user = require_user(&tx, user_id)?;
+        if user.source != AccountSource::Ldap {
+            return Err(AdminError::NotDirectoryUser);
+        }
+        store::clear_totp(&tx, user_id)?;
+        store::revoke_user_devices(&tx, user_id, now)?;
+        store::delete_admin_sessions_for(&tx, user_id)?;
+        tx.commit()?;
+        tracing::info!(user = %user.username, "directory user's authenticator reset");
+        Ok(())
+    })
+    .await?;
+    state.user_signed_out(user_id, SignOutReason::Revoked);
+    Ok(())
+}
+
+/// A directory account found by a search, for "Add directory user".
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct DirectoryCandidate {
+    pub username: String,
+    pub dn: String,
+    /// Disabled in the directory.
+    pub disabled: bool,
+    /// Already linked to a Halo user.
+    pub linked: bool,
+    /// A Halo user (another one) already has this username.
+    pub name_taken: bool,
+}
+
+/// Whether "Add directory user" is on: the directory is enabled and only
+/// admin-added users may have accounts.
+pub fn can_add_directory_users(state: &AppState) -> bool {
+    state
+        .directory()
+        .is_some_and(|d| d.settings().provisioning == Provisioning::AdminAdded)
+}
+
+fn directory_for_adding(state: &AppState) -> Result<halo_server_ldap::Directory, AdminError> {
+    let directory = state
+        .directory()
+        .ok_or_else(|| AdminError::Directory("the directory is not turned on".into()))?;
+    if directory.settings().provisioning != Provisioning::AdminAdded {
+        return Err(AdminError::Directory(
+            "directory users get accounts when they sign in; adding them is for \"Only users an admin added\"".into(),
+        ));
+    }
+    Ok(directory)
+}
+
+/// Searches the directory for usernames starting with `prefix` (at most
+/// [`DIRECTORY_SEARCH_LIMIT`]).
+pub async fn search_directory_users(
+    state: &AppState,
+    prefix: &str,
+) -> Result<Vec<DirectoryCandidate>, AdminError> {
+    let directory = directory_for_adding(state)?;
+    let prefix: String = prefix.chars().take(DIRECTORY_SEARCH_PREFIX_MAX).collect();
+    let found = directory
+        .search_users(&prefix, DIRECTORY_SEARCH_LIMIT)
+        .await
+        .map_err(|err| AdminError::Directory(err.to_string()))?;
+    db(state, move |conn| {
+        let linked: HashSet<String> = store::directory_users(conn)?
+            .into_iter()
+            .map(|u| u.directory_id)
+            .collect();
+        let names: HashSet<String> = store::list_users(conn)?
+            .into_iter()
+            .map(|u| u.username.to_lowercase())
+            .collect();
+        Ok(found
+            .into_iter()
+            .map(|u| {
+                let is_linked = linked.contains(&u.directory_id);
+                DirectoryCandidate {
+                    name_taken: !is_linked && names.contains(&u.username.to_lowercase()),
+                    linked: is_linked,
+                    username: u.username,
+                    dn: u.dn,
+                    disabled: u.disabled,
+                }
+            })
+            .collect())
+    })
+    .await
+}
+
+/// Adds the directory user `username` as a Halo user linked by their
+/// directory id, with their groups cached. Needs provisioning "Only users an
+/// admin added"; refuses a username that is taken, a user outside the
+/// required group and one the directory has disabled.
+pub async fn add_directory_user(state: &AppState, username: &str) -> Result<User, AdminError> {
+    let directory = directory_for_adding(state)?;
+    let found = directory
+        .find_by_username(username)
+        .await
+        .map_err(|err| AdminError::Directory(err.to_string()))?
+        .ok_or_else(|| AdminError::Directory("no such user in the directory".into()))?;
+    if !crate::directory_check::in_required_group(&found, directory.settings()) {
+        return Err(AdminError::Directory(
+            "that user is not in the directory's required group".into(),
+        ));
+    }
+    if found.disabled {
+        return Err(AdminError::Directory(
+            "that account is disabled in the directory".into(),
+        ));
+    }
+    let now = state.now();
+    db(state, move |conn| {
+        let tx = write_tx(conn)?;
+        let user = store::create_directory_user(
+            &tx,
+            &found.username,
+            &found.directory_id,
+            &found.dn,
+            now,
+        )?;
+        store::put_user_groups(&tx, user.id, &found.groups)?;
+        tx.commit()?;
+        tracing::info!(user = %user.username, "directory user added");
+        Ok(user)
+    })
+    .await
+}
+
 /// Removes `user_id` from the vault as an administrator: they lose access at
 /// once (the grant is marked, with its sealed keys and overlays gone) and a
 /// key rotation becomes due. Refused for the last Manager while other members
@@ -548,6 +731,87 @@ fn log_members(
     Ok(vlog::replay(vault_id, &entries).map_err(corrupt)?.members)
 }
 
+fn scope_text(scope: &vlog::Scope) -> String {
+    match scope {
+        vlog::Scope::All => "All".to_string(),
+        vlog::Scope::None => "None".to_string(),
+        vlog::Scope::Selected(ids) if ids.len() == 1 => "1 credential".to_string(),
+        vlog::Scope::Selected(ids) => format!("{} credentials", ids.len()),
+    }
+}
+
+fn api_role(role: vlog::Role) -> Role {
+    match role {
+        vlog::Role::Viewer => Role::Viewer,
+        vlog::Role::Editor => Role::Editor,
+        vlog::Role::Manager => Role::Manager,
+    }
+}
+
+/// The vault's rules (admin-removed ones included) with their match counts
+/// and the members they grant.
+fn rule_details(
+    conn: &Connection,
+    vault_id: Uuid,
+    members: &[store::MemberRow],
+) -> Result<Vec<RuleDetail>, AdminError> {
+    store::vault_rules(conn, vault_id)?
+        .into_iter()
+        .map(|rule| {
+            Ok(RuleDetail {
+                via_members: members
+                    .iter()
+                    .filter(|m| !m.admin_removed && m.via_rules.contains(&rule.rule_id))
+                    .map(|m| m.username.clone())
+                    .collect(),
+                matching_users: if rule.admin_removed_at.is_some() {
+                    0
+                } else {
+                    store::count_active_users_in_group(conn, &rule.group_dn)?
+                },
+                rule_id: rule.rule_id,
+                role: api_role(rule.role),
+                scope: scope_text(&rule.scope),
+                admin_removed: rule.admin_removed_at.is_some(),
+                group_name: rule.group_name,
+                group_dn: rule.group_dn,
+            })
+        })
+        .collect()
+}
+
+/// Every group rule of the live vaults, by vault then age.
+pub async fn list_rules(state: &AppState) -> Result<Vec<RuleListing>, AdminError> {
+    db(state, |conn| {
+        let mut out = Vec::new();
+        let owners: std::collections::HashMap<Uuid, Option<String>> = store::vault_stats(conn)?
+            .into_iter()
+            .map(|stats| (stats.id, stats.owner_username))
+            .collect();
+        let mut vaults: Vec<Uuid> = store::all_rules(conn)?
+            .into_iter()
+            .map(|(vault, _)| vault)
+            .collect();
+        vaults.dedup();
+        for vault in vaults {
+            // Rules of deleted vaults are not listed.
+            let Some(owner) = owners.get(&vault) else {
+                continue;
+            };
+            let members = store::list_members(conn, vault)?;
+            for rule in rule_details(conn, vault, &members)? {
+                out.push(RuleListing {
+                    vault_id: vault,
+                    owner_username: owner.clone(),
+                    rule,
+                });
+            }
+        }
+        Ok(out)
+    })
+    .await
+}
+
 /// One vault's members, key-rotation state and log size, for its page.
 pub async fn vault_detail(state: &AppState, vault_id: Uuid) -> Result<VaultDetail, AdminError> {
     db(state, move |conn| {
@@ -559,9 +823,17 @@ pub async fn vault_detail(state: &AppState, vault_id: Uuid) -> Result<VaultDetai
             .filter_map(|id| Uuid::parse_str(id).ok())
             .collect();
         let covered = |ids: &[Uuid]| ids.iter().filter(|id| live.contains(id)).count();
-        let mut members: Vec<MemberDetail> = store::list_members(conn, vault_id)?
+        let rows = store::list_members(conn, vault_id)?;
+        let rules = rule_details(conn, vault_id, &rows)?;
+        let mut members: Vec<MemberDetail> = rows
             .into_iter()
             .map(|m| MemberDetail {
+                via_groups: m
+                    .via_rules
+                    .iter()
+                    .filter_map(|id| rules.iter().find(|r| r.rule_id == *id))
+                    .map(|r| r.group_name.clone())
+                    .collect(),
                 scope: match &m.scope {
                     Scope::All => ScopeView::All,
                     Scope::None => ScopeView::None,
@@ -598,6 +870,7 @@ pub async fn vault_detail(state: &AppState, vault_id: Uuid) -> Result<VaultDetai
                 },
                 added_at: 0,
                 admin_removed: true,
+                via_groups: Vec::new(),
             });
         }
         Ok(VaultDetail {
@@ -608,6 +881,7 @@ pub async fn vault_detail(state: &AppState, vault_id: Uuid) -> Result<VaultDetai
             log_entries: store::log_len(conn, vault_id)?,
             credentials: live.len(),
             members,
+            rules,
         })
     })
     .await
diff --git a/crates/server/src/store/users.rs b/crates/server/src/store/users.rs
index f0b0feaf447cebbe8b1c54474c46020402bbf5c2..8f1d0471e151d538e46f0893747dcb709db75dc4 100644
--- a/crates/server/src/store/users.rs
+++ b/crates/server/src/store/users.rs
@@ -587,9 +587,11 @@ pub fn set_user_disabled(
     )? == 1)
 }
 
+/// An administrator's setting of the admin flag. It is then set by hand, so
+/// `admin_from_directory` is cleared (the directory never changes it).
 pub fn set_admin(conn: &Connection, id: Uuid, is_admin: bool) -> Result<bool, StoreError> {
     Ok(conn.execute(
-        "UPDATE users SET is_admin = ?2 WHERE id = ?1",
+        "UPDATE users SET is_admin = ?2, admin_from_directory = 0 WHERE id = ?1",
         params![id, is_admin],
     )? == 1)
 }
diff --git a/crates/server/src/web/mod.rs b/crates/server/src/web/mod.rs
index d67fa1670b9a27adbde5c433e045fc626aab65d8..075a1ecc31ece2e1015e23244f45273c753cc288 100644
--- a/crates/server/src/web/mod.rs
+++ b/crates/server/src/web/mod.rs
@@ -17,6 +17,7 @@ mod format;
 mod invite;
 mod ldap;
 mod qr;
+mod rules;
 pub mod session;
 mod settings;
 mod setup;
@@ -97,7 +98,9 @@ pub fn router() -> Router<AppState> {
         .route("/admin/setup", get(setup::setup_page).post(setup::setup))
         .route("/admin/setup/done", get(setup::setup_done))
         .route("/admin/users", get(users::list).post(users::add))
+        .route("/admin/users/directory", post(users::add_directory))
         .route("/admin/users/{id}", get(users::detail))
+        .route("/admin/users/{id}/reset-totp", post(users::reset_totp))
         .route("/admin/users/{id}/invite", post(users::reissue))
         .route("/admin/users/{id}/disable", post(users::disable))
         .route("/admin/users/{id}/enable", post(users::enable))
@@ -118,6 +121,8 @@ pub fn router() -> Router<AppState> {
             "/admin/vaults/{id}/members/{user}/remove",
             post(vaults::remove_member),
         )
+        .route("/admin/rules", get(rules::list))
+        .route("/admin/rules/{vault}/{rule}/delete", post(rules::delete))
         .route("/admin/ldap", get(ldap::page).post(ldap::save))
         .route("/admin/ldap/test", post(ldap::test))
         .route("/admin/ldap/preset", post(ldap::preset))
@@ -296,6 +301,9 @@ pub(crate) fn error_status(err: &AdminError) -> StatusCode {
         | AdminError::AdminExists => StatusCode::CONFLICT,
         AdminError::Store(StoreError::UsernameTaken) => StatusCode::CONFLICT,
         AdminError::NotAdmin(_)
+        | AdminError::NotDirectoryUser
+        | AdminError::DirectoryAdmin
+        | AdminError::Directory(_)
         | AdminError::WrongCode
         | AdminError::WeakPassword(_)
         | AdminError::PasswordTooLong
diff --git a/crates/server/src/web/rules.rs b/crates/server/src/web/rules.rs
new file mode 100644
index 0000000000000000000000000000000000000000..3422c12ca29c34643d80e9c337b2ae0a3abdaa35
--- /dev/null
+++ b/crates/server/src/web/rules.rs
@@ -0,0 +1,118 @@
+//! The Group rules page (`/admin/rules`): every live group rule of every
+//! vault with its vault, owner, group, role, scope, matching users and the
+//! members it grants; Delete marks a rule removed by an admin (spec §5.8).
+
+use askama::Template;
+use axum::extract::{Path, State};
+use axum::http::StatusCode;
+use axum::response::Response;
+use axum::Extension;
+use uuid::Uuid;
+
+use super::flash::Flash;
+use super::format::short_id;
+use super::session::{AdminAuth, AdminPost, NoFields};
+use super::vaults::role_label;
+use super::{error_text, redirect_with, render, service_error_page, Flashes, Nav};
+use crate::admin::{self, AdminError, RuleDetail};
+use crate::{rules, AppState};
+
+const RULES: &str = "/admin/rules";
+
+/// A rule as the Group rules page and the vault page show it.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub(crate) struct RuleView {
+    pub rule_id: Uuid,
+    pub group_name: String,
+    pub group_dn: String,
+    pub role: &'static str,
+    pub scope: String,
+    pub matching_users: u32,
+    /// The usernames the rule grants access to, "a, b", or "None".
+    pub members: String,
+    pub admin_removed: bool,
+}
+
+impl RuleView {
+    pub(crate) fn new(rule: &RuleDetail) -> RuleView {
+        RuleView {
+            rule_id: rule.rule_id,
+            group_name: rule.group_name.clone(),
+            group_dn: rule.group_dn.clone(),
+            role: role_label(rule.role),
+            scope: rule.scope.clone(),
+            matching_users: rule.matching_users,
+            members: if rule.via_members.is_empty() {
+                "None".to_string()
+            } else {
+                rule.via_members.join(", ")
+            },
+            admin_removed: rule.admin_removed,
+        }
+    }
+}
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub(crate) struct RuleRowView {
+    pub vault_id: Uuid,
+    pub short_id: String,
+    pub owner: Option<String>,
+    pub rule: RuleView,
+}
+
+#[derive(Template)]
+#[template(path = "rules.html")]
+pub(crate) struct RulesPage {
+    pub nav: Nav,
+    pub rows: Vec<RuleRowView>,
+}
+
+/// `GET /admin/rules`, with the session's flash.
+pub async fn list(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    auth: AdminAuth,
+) -> Response {
+    let (nav, _) = Nav::with_flash(&state, &flashes, &auth, "rules");
+    match admin::list_rules(&state).await {
+        Ok(rules) => render(
+            StatusCode::OK,
+            &RulesPage {
+                nav,
+                rows: rules
+                    .iter()
+                    .map(|r| RuleRowView {
+                        vault_id: r.vault_id,
+                        short_id: short_id(r.vault_id),
+                        owner: r.owner_username.clone(),
+                        rule: RuleView::new(&r.rule),
+                    })
+                    .collect(),
+            },
+        ),
+        Err(err) => service_error_page(&err),
+    }
+}
+
+/// `POST /admin/rules/{vault}/{rule}/delete`: the rule stops granting
+/// access, its rule-managed members are cut off and the Managers are told;
+/// then back to the list.
+pub async fn delete(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    Path((vault, rule)): Path<(String, String)>,
+    AdminPost { auth, .. }: AdminPost<NoFields>,
+) -> Response {
+    let flash = match (Uuid::parse_str(&vault), Uuid::parse_str(&rule)) {
+        (Ok(vault), Ok(rule)) => match rules::admin_delete_rule(&state, vault, rule).await {
+            Ok(true) => Flash::notice(format!(
+                "Deleted the rule in vault {}. A Manager's app removes it for good.",
+                short_id(vault)
+            )),
+            Ok(false) => Flash::error("There is no such rule, or it was already deleted."),
+            Err(err) => Flash::error(error_text(&AdminError::Store(err))),
+        },
+        _ => Flash::error("There is no such rule, or it was already deleted."),
+    };
+    redirect_with(&state, &flashes, &auth, RULES, flash)
+}
diff --git a/crates/server/src/web/snapshots.rs b/crates/server/src/web/snapshots.rs
index 3d2053c71a597283b90725549775e3bff0a8e38c..9d3031b23a6c8cdbe1a81cf3f8906c7c80bff6df 100644
--- a/crates/server/src/web/snapshots.rs
+++ b/crates/server/src/web/snapshots.rs
@@ -16,9 +16,12 @@ use uuid::Uuid;
 use super::devices::{DeviceRow, DevicesPage};
 use super::invite::{InviteDonePage, InvitePage};
 use super::ldap::{CertView, FormView, LdapPage, ReportView, StepView, SyncView, TestUserView};
+use super::rules::{RuleRowView, RuleView, RulesPage};
 use super::settings::{BackupView, SettingsPage};
 use super::setup::{SetupPage, SignInEnrolPage, SignInPage, RESET_DONE, SETUP_DONE};
-use super::users::{DeletePage, LinkView, UserPage, UserRow, UserVaultRow, UsersPage};
+use super::users::{
+    CandidateView, DeletePage, DirectoryAdd, LinkView, UserPage, UserRow, UserVaultRow, UsersPage,
+};
 use super::vaults::{MemberView, VaultPage, VaultRow, VaultsPage};
 use super::{MessagePage, Nav};
 
@@ -198,6 +201,11 @@ fn user_rows() -> Vec<UserRow> {
             is_admin: false,
             disabled: false,
             status: "Invite pending",
+            source: "Local",
+            directory: false,
+            disabled_by_directory: false,
+            gone: false,
+            admin_from_directory: false,
             is_self: false,
             devices: 0,
             vaults: 0,
@@ -209,6 +217,11 @@ fn user_rows() -> Vec<UserRow> {
             is_admin: false,
             disabled: true,
             status: "Disabled",
+            source: "Local",
+            directory: false,
+            disabled_by_directory: false,
+            gone: false,
+            admin_from_directory: false,
             is_self: false,
             devices: 2,
             vaults: 1,
@@ -220,6 +233,11 @@ fn user_rows() -> Vec<UserRow> {
             is_admin: true,
             disabled: false,
             status: "Active",
+            source: "Local",
+            directory: false,
+            disabled_by_directory: false,
+            gone: false,
+            admin_from_directory: false,
             is_self: true,
             devices: 1,
             vaults: 3,
@@ -237,6 +255,8 @@ fn users() {
             rows: user_rows(),
             link: None,
             new_username: String::new(),
+            directory_add: None,
+            admin_group: String::new(),
         },
     );
     assert_snapshot(
@@ -251,6 +271,8 @@ fn users() {
                 expires: Some("2023-11-21 22:13 UTC".into()),
             }),
             new_username: String::new(),
+            directory_add: None,
+            admin_group: String::new(),
         },
     );
     let mut error_nav = nav("users");
@@ -262,10 +284,92 @@ fn users() {
             rows: user_rows(),
             link: None,
             new_username: "has space".into(),
+            directory_add: None,
+            admin_group: String::new(),
         },
     );
 }
 
+fn directory_rows() -> Vec<UserRow> {
+    let row = |n: u8, name: &str| UserRow {
+        id: id(n),
+        username: name.into(),
+        is_admin: false,
+        disabled: false,
+        status: "Active",
+        source: "LDAP",
+        directory: true,
+        disabled_by_directory: false,
+        gone: false,
+        admin_from_directory: false,
+        is_self: false,
+        devices: 1,
+        vaults: 2,
+        created: "2023-11-15 08:00 UTC".into(),
+    };
+    let mut rows = user_rows();
+    rows.push(row(4, "dana"));
+    rows.push(UserRow {
+        disabled: true,
+        status: "Disabled",
+        disabled_by_directory: true,
+        ..row(5, "eli")
+    });
+    rows.push(UserRow {
+        gone: true,
+        ..row(6, "fay<b>")
+    });
+    rows.push(UserRow {
+        is_admin: true,
+        admin_from_directory: true,
+        ..row(7, "gus")
+    });
+    rows
+}
+
+#[test]
+fn users_with_directory_users() {
+    let page = |directory_add| UsersPage {
+        nav: nav("users"),
+        rows: directory_rows(),
+        link: None,
+        new_username: String::new(),
+        directory_add,
+        admin_group: "cn=halo-admins,ou=groups,dc=halo,dc=test".into(),
+    };
+    assert_snapshot("users_directory", &page(None));
+    assert_snapshot(
+        "users_directory_search",
+        &page(Some(DirectoryAdd {
+            query: "d".into(),
+            searched: true,
+            results: vec![
+                CandidateView {
+                    username: "dana".into(),
+                    dn: "cn=dana,ou=people,dc=halo,dc=test".into(),
+                    note: Some("Already added"),
+                },
+                CandidateView {
+                    username: "dee<script>".into(),
+                    dn: "cn=dee,ou=people,dc=halo,dc=test".into(),
+                    note: None,
+                },
+            ],
+            error: None,
+        })),
+    );
+    assert_snapshot(
+        "users_directory_search_error",
+        &page(Some(DirectoryAdd {
+            query: "d".into(),
+            searched: true,
+            results: Vec::new(),
+            error: Some("Can't reach the directory: connection refused.".into()),
+        })),
+    );
+    assert_snapshot("users_directory_form", &page(Some(DirectoryAdd::default())));
+}
+
 #[test]
 fn user_delete() {
     assert_snapshot(
@@ -317,6 +421,8 @@ fn hostile_names_are_escaped_in_text_and_attributes() {
         rows: user_rows(),
         link: None,
         new_username: "x\" onfocus=\"alert(1)".into(),
+        directory_add: None,
+        admin_group: String::new(),
     }
     .render()
     .expect("renders");
@@ -404,6 +510,7 @@ fn member(n: u8, name: &str, role: &'static str, scope: &str, removed: bool) ->
         scope: scope.into(),
         added: "2023-11-14 22:13 UTC".into(),
         admin_removed: removed,
+        via: String::new(),
     }
 }
 
@@ -418,6 +525,7 @@ fn vault() {
         rotation_due: rotation_due.map(str::to_string),
         log_entries: 4,
         members,
+        rules: Vec::new(),
     };
     assert_snapshot(
         "vault",
@@ -443,13 +551,101 @@ fn vault() {
     );
 }
 
+fn rule_view(n: u8, group: &str, role: &'static str, scope: &str, removed: bool) -> RuleView {
+    RuleView {
+        rule_id: id(n),
+        group_name: group.into(),
+        group_dn: format!("cn={group},ou=groups,dc=halo,dc=test"),
+        role,
+        scope: scope.into(),
+        matching_users: 3,
+        members: if removed {
+            "None".into()
+        } else {
+            "dana, eli".into()
+        },
+        admin_removed: removed,
+    }
+}
+
+#[test]
+fn vault_with_rules() {
+    let mut dana = member(2, "dana", "Editor", "All", false);
+    dana.via = "halo-ops".into();
+    let mut eli = member(3, "eli", "Viewer", "None", false);
+    eli.via = "halo-ops, halo-<b>".into();
+    assert_snapshot(
+        "vault_rules",
+        &VaultPage {
+            nav: nav("vaults"),
+            id: id(6),
+            short_id: "00000006".into(),
+            owner: Some("ada".into()),
+            created: "2023-11-14 22:13 UTC".into(),
+            rotation_due: None,
+            log_entries: 6,
+            members: vec![member(1, "ada", "Manager", "All", false), dana, eli],
+            rules: vec![
+                rule_view(1, "halo-ops", "Editor", "All", false),
+                rule_view(2, "halo-<b>", "Viewer", "2 credentials", false),
+                rule_view(3, "old-group", "Viewer", "None", true),
+            ],
+        },
+    );
+}
+
+#[test]
+fn rules() {
+    let row = |vault: u8, owner: Option<&str>, rule| RuleRowView {
+        vault_id: id(vault),
+        short_id: format!("0000000{vault}"),
+        owner: owner.map(str::to_string),
+        rule,
+    };
+    assert_snapshot(
+        "rules",
+        &RulesPage {
+            nav: nav("rules"),
+            rows: vec![
+                row(
+                    6,
+                    Some("ada"),
+                    rule_view(1, "halo-ops", "Editor", "All", false),
+                ),
+                row(
+                    6,
+                    Some("ada"),
+                    rule_view(2, "halo-<b>", "Viewer", "1 credential", false),
+                ),
+                row(7, None, rule_view(3, "old-group", "Viewer", "None", true)),
+            ],
+        },
+    );
+    assert_snapshot(
+        "rules_empty",
+        &RulesPage {
+            nav: nav("rules"),
+            rows: Vec::new(),
+        },
+    );
+}
+
 #[test]
 fn user() {
     let page = |fingerprint: Option<&str>, vaults| UserPage {
         nav: nav("users"),
+        id: id(2),
         username: "bob".into(),
         status: "Active",
+        source: "Local",
+        directory: false,
+        disabled: false,
+        disabled_by_directory: false,
+        gone: false,
+        admin_from_directory: false,
+        is_self: false,
         is_admin: false,
+        admin_group: String::new(),
         created: "2023-11-14 22:13 UTC".into(),
         vaults,
         fingerprint: fingerprint.map(str::to_string),
@@ -473,6 +669,31 @@ fn user() {
         ),
     );
     assert_snapshot("user_no_keys", &page(None, Vec::new()));
+
+    let directory = |is_self, disabled, admin: bool| UserPage {
+        nav: nav("users"),
+        id: id(4),
+        username: "dana".into(),
+        status: if disabled { "Disabled" } else { "Active" },
+        source: "LDAP",
+        directory: true,
+        disabled,
+        disabled_by_directory: disabled,
+        gone: false,
+        admin_from_directory: admin,
+        is_self,
+        is_admin: admin,
+        admin_group: "cn=halo-admins,ou=groups,dc=halo,dc=test".into(),
+        created: "2023-11-14 22:13 UTC".into(),
+        vaults: Vec::new(),
+        fingerprint: None,
+    };
+    assert_snapshot("user_directory", &directory(false, false, false));
+    assert_snapshot(
+        "user_directory_admin_disabled",
+        &directory(false, true, true),
+    );
+    assert_snapshot("user_directory_self", &directory(true, false, true));
 }
 
 #[test]
diff --git a/crates/server/src/web/users.rs b/crates/server/src/web/users.rs
index faca78b57925726389f6da002e1d7e0241781ee6..5355a6059dfcd0f1080a389d95d7d4fb177ae3cc 100644
--- a/crates/server/src/web/users.rs
+++ b/crates/server/src/web/users.rs
@@ -5,7 +5,7 @@
 //! an error, or a new invite link, shown once by the next page.
 
 use askama::Template;
-use axum::extract::{Path, State};
+use axum::extract::{Path, Query, State};
 use axum::http::StatusCode;
 use axum::response::Response;
 use axum::Extension;
@@ -17,8 +17,10 @@ use super::format::{short_id, when};
 use super::session::{AdminAuth, AdminPost, NoFields};
 use super::vaults::role_label;
 use super::{error_text, redirect_with, render, service_error_page, Flashes, Nav};
-use crate::admin::{self, AdminError, Link, UserSummary, VaultDisposition};
+use crate::admin::{self, AdminError, DirectoryCandidate, Link, UserSummary, VaultDisposition};
+use crate::store::{DirectoryState, DisabledBy, User};
 use crate::AppState;
+use halo_server_api::AccountSource;
 
 const USERS: &str = "/admin/users";
 
@@ -52,6 +54,61 @@ impl LinkView {
     }
 }
 
+/// The directory's admin group DN, or "the directory's admin group".
+fn admin_group(state: &AppState) -> String {
+    state
+        .directory()
+        .and_then(|d| d.settings().admin_group.clone())
+        .unwrap_or_else(|| "the directory's admin group".to_string())
+}
+
+fn source_label(user: &User) -> &'static str {
+    match user.source {
+        AccountSource::Local => "Local",
+        AccountSource::Ldap => "LDAP",
+    }
+}
+
+/// A directory search result, as the Users page lists it.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub(crate) struct CandidateView {
+    pub username: String,
+    pub dn: String,
+    /// Why it can't be added, if it can't.
+    pub note: Option<&'static str>,
+}
+
+impl CandidateView {
+    fn new(candidate: DirectoryCandidate) -> CandidateView {
+        let note = if candidate.linked {
+            Some("Already added")
+        } else if candidate.name_taken {
+            Some("Username taken")
+        } else if candidate.disabled {
+            Some("Disabled in the directory")
+        } else {
+            None
+        };
+        CandidateView {
+            username: candidate.username,
+            dn: candidate.dn,
+            note,
+        }
+    }
+}
+
+/// The "Add directory user" section.
+#[derive(Debug, Clone, PartialEq, Eq, Default)]
+pub(crate) struct DirectoryAdd {
+    /// The search typed.
+    pub query: String,
+    /// Set once a search ran.
+    pub searched: bool,
+    pub results: Vec<CandidateView>,
+    /// The directory's error, if the search failed.
+    pub error: Option<String>,
+}
+
 #[derive(Debug, Clone, PartialEq, Eq)]
 pub(crate) struct UserRow {
     pub id: Uuid,
@@ -59,6 +116,13 @@ pub(crate) struct UserRow {
     pub is_admin: bool,
     pub disabled: bool,
     pub status: &'static str,
+    /// "Local" or "LDAP".
+    pub source: &'static str,
+    /// A directory user: no invite or password actions, Reset TOTP instead.
+    pub directory: bool,
+    pub disabled_by_directory: bool,
+    pub gone: bool,
+    pub admin_from_directory: bool,
     /// The signed-in admin's own row: no re-issue, disable, remove-admin or delete.
     pub is_self: bool,
     pub devices: u32,
@@ -69,8 +133,11 @@ pub(crate) struct UserRow {
 impl UserRow {
     fn new(summary: &UserSummary, me: Uuid) -> UserRow {
         let user = &summary.user;
+        let directory = user.source == AccountSource::Ldap;
         let status = if user.disabled {
             "Disabled"
+        } else if directory {
+            "Active"
         } else if summary.invite_pending {
             "Invite pending"
         } else if !user.has_password {
@@ -84,6 +151,11 @@ impl UserRow {
             is_admin: user.is_admin,
             disabled: user.disabled,
             status,
+            source: source_label(user),
+            directory,
+            disabled_by_directory: user.disabled && user.disabled_by == Some(DisabledBy::Directory),
+            gone: user.directory_state == Some(DirectoryState::Gone),
+            admin_from_directory: user.is_admin && user.admin_from_directory,
             is_self: user.id == me,
             devices: summary.live_devices,
             vaults: summary.owned_vaults,
@@ -100,20 +172,58 @@ pub(crate) struct UsersPage {
     pub link: Option<LinkView>,
     /// The add-user form's username, after a rejected add.
     pub new_username: String,
+    /// Present when provisioning is "Only users an admin added" and the
+    /// directory is on.
+    pub directory_add: Option<DirectoryAdd>,
+    /// The directory's admin group (DN), for the "Admin from" note.
+    pub admin_group: String,
+}
+
+#[derive(Deserialize)]
+pub struct UsersQuery {
+    /// A username prefix to search the directory for.
+    #[serde(default)]
+    q: String,
 }
 
-/// `GET /admin/users`, with the session's flash.
+/// `GET /admin/users`, with the session's flash. `?q=` searches the
+/// directory for users to add.
 pub async fn list(
     State(state): State<AppState>,
     Extension(flashes): Extension<Flashes>,
+    Query(search): Query<UsersQuery>,
     auth: AdminAuth,
 ) -> Response {
     let (nav, flash) = Nav::with_flash(&state, &flashes, &auth, "users");
+    let directory_add = if admin::can_add_directory_users(&state) {
+        let query: String = search
+            .q
+            .trim()
+            .chars()
+            .take(admin::DIRECTORY_SEARCH_PREFIX_MAX)
+            .collect();
+        let mut add = DirectoryAdd {
+            searched: !query.is_empty(),
+            query,
+            ..DirectoryAdd::default()
+        };
+        if add.searched {
+            match admin::search_directory_users(&state, &add.query).await {
+                Ok(found) => add.results = found.into_iter().map(CandidateView::new).collect(),
+                Err(err) => add.error = Some(error_text(&err)),
+            }
+        }
+        Some(add)
+    } else {
+        None
+    };
     match admin::list_users(&state).await {
         Ok(users) => render(
             StatusCode::OK,
             &UsersPage {
                 nav,
+                directory_add,
+                admin_group: admin_group(&state),
                 rows: users
                     .iter()
                     .map(|u| UserRow::new(u, auth.user.id))
@@ -171,6 +281,30 @@ pub async fn add(
     redirect_with(&state, &flashes, &auth, USERS, flash)
 }
 
+#[derive(Deserialize)]
+pub struct AddDirectoryUser {
+    #[serde(default)]
+    username: String,
+}
+
+/// `POST /admin/users/directory`: adds the directory user (provisioning
+/// "Only users an admin added"); they then sign in with their directory
+/// password.
+pub async fn add_directory(
+    State(state): State<AppState>,
+    Extension(flashes): Extension<Flashes>,
+    AdminPost { auth, form }: AdminPost<AddDirectoryUser>,
+) -> Response {
+    let flash = match admin::add_directory_user(&state, form.username.trim()).await {
+        Ok(user) => Flash::notice(format!(
+            "Added {}. They sign in with their directory password.",
+            user.username
+        )),
+        Err(err) => Flash::error(error_text(&err)),
+    };
+    redirect_with(&state, &flashes, &auth, USERS, flash)
+}
+
 /// Admins can't lock themselves out from the web admin: re-issuing their own
 /// invite, disabling, demoting or deleting themselves is refused (another
 /// admin, or `reset-admin`, can do it).
@@ -225,11 +359,17 @@ enum Action {
     MakeAdmin,
     RemoveAdmin,
     SignOut,
+    ResetTotp,
 }
 
 async fn act(state: &AppState, me: Uuid, id: &str, action: Action) -> Result<Flash, AdminError> {
     let id = user_id(id)?;
-    if id == me && matches!(action, Action::Disable | Action::RemoveAdmin) {
+    if id == me
+        && matches!(
+            action,
+            Action::Disable | Action::RemoveAdmin | Action::ResetTotp
+        )
+    {
         return Ok(Flash::error(NOT_YOURSELF));
     }
     let name = summary(state, id).await?.user.username;
@@ -250,6 +390,10 @@ async fn act(state: &AppState, me: Uuid, id: &str, action: Action) -> Result<Fla
             admin::set_admin(state, id, false).await?;
             format!("{name} is no longer an admin.")
         }
+        Action::ResetTotp => {
+            admin::reset_totp(state, id).await?;
+            format!("Reset {name}'s authenticator. They set up a new one at their next sign-in.")
+        }
         Action::SignOut => {
             let n = admin::sign_out_all(state, id).await?;
             let devices = if n == 1 { "device" } else { "devices" };
@@ -296,6 +440,12 @@ action_handler!(
     "`POST /admin/users/{id}/sign-out`: revokes all the user's devices."
 );
 
+action_handler!(
+    reset_totp,
+    Action::ResetTotp,
+    "`POST /admin/users/{id}/reset-totp`: forgets a directory user's authenticator and signs them out."
+);
+
 /// A vault on the user page.
 #[derive(Debug, Clone, PartialEq, Eq)]
 pub(crate) struct UserVaultRow {
@@ -308,9 +458,18 @@ pub(crate) struct UserVaultRow {
 #[template(path = "user.html")]
 pub(crate) struct UserPage {
     pub nav: Nav,
+    pub id: Uuid,
     pub username: String,
     pub status: &'static str,
+    pub source: &'static str,
+    pub directory: bool,
+    pub disabled: bool,
+    pub disabled_by_directory: bool,
+    pub gone: bool,
+    pub admin_from_directory: bool,
+    pub is_self: bool,
     pub is_admin: bool,
+    pub admin_group: String,
     pub created: String,
     pub vaults: Vec<UserVaultRow>,
     /// Six groups of five digits, or `None` without a key pair.
@@ -335,6 +494,16 @@ pub async fn detail(
             StatusCode::OK,
             &UserPage {
                 nav,
+                id: detail.user.id,
+                source: source_label(&detail.user),
+                directory: detail.user.source == AccountSource::Ldap,
+                disabled: detail.user.disabled,
+                disabled_by_directory: detail.user.disabled
+                    && detail.user.disabled_by == Some(DisabledBy::Directory),
+                gone: detail.user.directory_state == Some(DirectoryState::Gone),
+                admin_from_directory: detail.user.is_admin && detail.user.admin_from_directory,
+                is_self: detail.user.id == auth.user.id,
+                admin_group: admin_group(&state),
                 username: detail.user.username.clone(),
                 status: if detail.user.disabled {
                     "Disabled"
diff --git a/crates/server/src/web/vaults.rs b/crates/server/src/web/vaults.rs
index 813d2204d3d12f2e12112b4c5044b1e09de35a76..e2b7c53b85c7945dc71ec11832adc99b41e1f567 100644
--- a/crates/server/src/web/vaults.rs
+++ b/crates/server/src/web/vaults.rs
@@ -12,6 +12,7 @@ use uuid::Uuid;
 
 use super::flash::Flash;
 use super::format::{short_id, size, when, when_opt};
+use super::rules::RuleView;
 use super::session::{AdminAuth, AdminPost, NoFields};
 use super::{error_text, redirect_with, render, service_error_page, Flashes, Nav};
 use crate::admin::{self, AdminError, MemberDetail, ScopeView, VaultDetail};
@@ -119,6 +120,8 @@ pub(crate) struct MemberView {
     pub scope: String,
     pub added: String,
     pub admin_removed: bool,
+    /// The group names a rule-managed member comes in through, "A, B"; empty for a manual one.
+    pub via: String,
 }
 
 impl MemberView {
@@ -139,6 +142,7 @@ impl MemberView {
             },
             added: when(member.added_at),
             admin_removed: member.admin_removed,
+            via: member.via_groups.join(", "),
         }
     }
 }
@@ -155,6 +159,7 @@ pub(crate) struct VaultPage {
     pub rotation_due: Option<String>,
     pub log_entries: u64,
     pub members: Vec<MemberView>,
+    pub rules: Vec<RuleView>,
 }
 
 impl VaultPage {
@@ -172,6 +177,7 @@ impl VaultPage {
                 .iter()
                 .map(|m| MemberView::new(m, vault.credentials))
                 .collect(),
+            rules: vault.rules.iter().map(RuleView::new).collect(),
         }
     }
 }
diff --git a/crates/server/templates/admin.html b/crates/server/templates/admin.html
index aaaf9e8b4d243bd2b2d204eeccbad26934c85d16..bbbd43ffb538c1908e7e34f4b490ecfe0fdb93f2 100644
--- a/crates/server/templates/admin.html
+++ b/crates/server/templates/admin.html
@@ -15,6 +15,7 @@
 <a href="/admin/users"{% if nav.active == "users" %} class="active"{% endif %}>Users</a>
 <a href="/admin/devices"{% if nav.active == "devices" %} class="active"{% endif %}>Devices</a>
 <a href="/admin/vaults"{% if nav.active == "vaults" %} class="active"{% endif %}>Vaults</a>
+<a href="/admin/rules"{% if nav.active == "rules" %} class="active"{% endif %}>Group rules</a>
 <a href="/admin/ldap"{% if nav.active == "ldap" %} class="active"{% endif %}>Directory</a>
 <a href="/admin/settings"{% if nav.active == "settings" %} class="active"{% endif %}>Server settings</a>
 </nav>
diff --git a/crates/server/templates/rules.html b/crates/server/templates/rules.html
new file mode 100644
index 0000000000000000000000000000000000000000..7c2153b25283534c7e8c8f0a3a49f0332b3c5315
--- /dev/null
+++ b/crates/server/templates/rules.html
@@ -0,0 +1,38 @@
+{% extends "admin.html" %}
+{% block title %}Group rules{% endblock %}
+{% block content %}
+<h1>Group rules</h1>
+<section>
+{% if rows.is_empty() %}
+<p class="muted">No group rules. Managers add them in Halo.</p>
+{% else %}
+<table>
+<thead><tr><th>Vault</th><th>Owner</th><th>Group</th><th>Role</th><th>Scope</th><th>Matching users</th><th>Members via the rule</th><th>Actions</th></tr></thead>
+<tbody>
+{% for row in rows %}
+<tr id="rule-{{ row.rule.rule_id }}">
+<td><a href="/admin/vaults/{{ row.vault_id }}"><code>{{ row.short_id }}</code></a></td>
+<td>{% if let Some(owner) = row.owner %}{{ owner }}{% else %}<span class="muted">deleted user</span>{% endif %}</td>
+<td>{{ row.rule.group_name }}<br><code>{{ row.rule.group_dn }}</code></td>
+<td>{{ row.rule.role }}</td>
+<td>{{ row.rule.scope }}</td>
+<td>{{ row.rule.matching_users }}</td>
+<td>{{ row.rule.members }}</td>
+<td class="actions">
+{% if row.rule.admin_removed %}
+<span class="muted">Removed by an admin, waiting for a Manager</span>
+{% else %}
+<form method="post" action="/admin/rules/{{ row.vault_id }}/{{ row.rule.rule_id }}/delete" data-confirm="Delete this rule? Its group stops granting access to vault {{ row.short_id }}, and members it added are cut off.">
+<input type="hidden" name="csrf" value="{{ nav.csrf }}">
+<button class="small danger" type="submit">Delete</button>
+</form>
+{% endif %}
+</td>
+</tr>
+{% endfor %}
+</tbody>
+</table>
+<p class="muted">A deleted rule stays listed until a Manager's app removes it.</p>
+{% endif %}
+</section>
+{% endblock %}
diff --git a/crates/server/templates/user.html b/crates/server/templates/user.html
index 086a03c4c79ec87f1076175bfe2693ed462d1da2..c8778349b83a85f8d327f268f2c81a610776609d 100644
--- a/crates/server/templates/user.html
+++ b/crates/server/templates/user.html
@@ -5,8 +5,10 @@
 <p class="muted"><a href="/admin/users">All users</a></p>
 <section>
 <dl>
+<dt>Source</dt>
+<dd>{{ source }}{% if gone %} <span class="badge">Gone from directory</span>{% endif %}{% if admin_from_directory %} <span class="badge">Admin from directory</span>{% endif %}</dd>
 <dt>Status</dt>
-<dd>{{ status }}</dd>
+<dd>{{ status }}{% if disabled_by_directory %} <span class="badge">Disabled by directory</span>{% endif %}</dd>
 <dt>Created</dt>
 <dd>{{ created }}</dd>
 </dl>
@@ -29,6 +31,33 @@
 </table>
 {% endif %}
 </section>
+{% if directory %}
+<section id="actions">
+<h2>Actions</h2>
+{% if is_self %}
+<p class="muted">This is your own account; ask another admin to change it.</p>
+{% else %}
+<div class="actions">
+<form method="post" action="/admin/users/{{ id }}/reset-totp" data-confirm="Forget {{ username }}&#39;s authenticator and sign out their devices? They set up a new one at their next sign-in."><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Reset TOTP</button></form>
+<form method="post" action="/admin/users/{{ id }}/sign-out" data-confirm="Sign {{ username }} out on all their devices?"><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Sign out all devices</button></form>
+{% if disabled %}
+<form method="post" action="/admin/users/{{ id }}/enable"><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Enable</button></form>
+{% else %}
+<form method="post" action="/admin/users/{{ id }}/disable" data-confirm="Disable {{ username }}? Their devices stop syncing at once."><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Disable</button></form>
+{% endif %}
+{% if admin_from_directory %}
+<span class="muted">Admin from {{ admin_group }}; remove them from that group to remove admin.</span>
+<form method="post" action="/admin/users/{{ id }}/make-admin" data-confirm="Keep {{ username }} as an admin by hand, whatever the directory&#39;s admin group says?"><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Make admin by hand</button></form>
+{% elif is_admin %}
+<form method="post" action="/admin/users/{{ id }}/remove-admin" data-confirm="Remove {{ username }}&#39;s admin rights?"><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Remove admin</button></form>
+{% else %}
+<form method="post" action="/admin/users/{{ id }}/make-admin" data-confirm="Make {{ username }} an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Make admin</button></form>
+{% endif %}
+<a class="button small danger" href="/admin/users/{{ id }}/delete">Delete</a>
+</div>
+{% endif %}
+</section>
+{% endif %}
 <section>
 <h2>Key fingerprint</h2>
 {% if let Some(fingerprint) = fingerprint %}
diff --git a/crates/server/templates/users.html b/crates/server/templates/users.html
index 4c17e0a4a284c6c7879841e5557a0accb98a89d5..79243f0bfd303b9b70405b7043c58989151bbb7b 100644
--- a/crates/server/templates/users.html
+++ b/crates/server/templates/users.html
@@ -5,11 +5,12 @@
 {% include "link_box.html" %}
 <section>
 <table>
-<thead><tr><th>Username</th><th>Status</th><th>Devices</th><th>Vaults</th><th>Created</th><th>Actions</th></tr></thead>
+<thead><tr><th>Username</th><th>Source</th><th>Status</th><th>Devices</th><th>Vaults</th><th>Created</th><th>Actions</th></tr></thead>
 <tbody>
 {% for row in rows %}
 <tr id="user-{{ row.id }}">
-<td><a href="/admin/users/{{ row.id }}">{{ row.username }}</a>{% if row.is_admin %} <span class="badge">admin</span>{% endif %}</td>
+<td><a href="/admin/users/{{ row.id }}">{{ row.username }}</a>{% if row.is_admin %} <span class="badge">admin</span>{% endif %}{% if row.admin_from_directory %} <span class="badge">Admin from directory</span>{% endif %}{% if row.disabled_by_directory %} <span class="badge">Disabled by directory</span>{% endif %}{% if row.gone %} <span class="badge">Gone from directory</span>{% endif %}</td>
+<td>{{ row.source }}</td>
 <td>{{ row.status }}</td>
 <td>{{ row.devices }}</td>
 <td>{{ row.vaults }}</td>
@@ -19,13 +20,20 @@
 <form method="post" action="/admin/users/{{ row.id }}/sign-out" data-confirm="Sign yourself out on all your devices? This admin session stays."><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Sign out all devices</button></form>
 <span class="muted">(you)</span>
 {% else %}
+{% if row.directory %}
+<form method="post" action="/admin/users/{{ row.id }}/reset-totp" data-confirm="Forget {{ row.username }}&#39;s authenticator and sign out their devices? They set up a new one at their next sign-in."><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Reset TOTP</button></form>
+{% else %}
 <form method="post" action="/admin/users/{{ row.id }}/invite" data-confirm="Clear {{ row.username }}&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Re-issue invite</button></form>
+{% endif %}
 {% if row.disabled %}
 <form method="post" action="/admin/users/{{ row.id }}/enable"><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Enable</button></form>
 {% else %}
 <form method="post" action="/admin/users/{{ row.id }}/disable" data-confirm="Disable {{ row.username }}? Their devices stop syncing at once."><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Disable</button></form>
 {% endif %}
-{% if row.is_admin %}
+{% if row.admin_from_directory %}
+<span class="muted">Admin from {{ admin_group }}; remove them from that group to remove admin.</span>
+<form method="post" action="/admin/users/{{ row.id }}/make-admin" data-confirm="Keep {{ row.username }} as an admin by hand, whatever the directory&#39;s admin group says?"><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Make admin by hand</button></form>
+{% elif row.is_admin %}
 <form method="post" action="/admin/users/{{ row.id }}/remove-admin" data-confirm="Remove {{ row.username }}&#39;s admin rights?"><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Remove admin</button></form>
 {% else %}
 <form method="post" action="/admin/users/{{ row.id }}/make-admin" data-confirm="Make {{ row.username }} an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="{{ nav.csrf }}"><button class="small secondary" type="submit">Make admin</button></form>
@@ -50,4 +58,38 @@
 <button type="submit">Add user</button>
 </form>
 </section>
+{% if let Some(add) = directory_add %}
+<section id="add-directory-user">
+<h2>Add a directory user</h2>
+<form method="get" action="/admin/users">
+<label for="q">Username starts with</label>
+<input id="q" name="q" type="text" value="{{ add.query }}" autocapitalize="none" required>
+<button type="submit">Search the directory</button>
+</form>
+{% if let Some(error) = add.error %}<div class="error" role="alert">{{ error }}</div>{% endif %}
+{% if add.searched && add.error.is_none() %}
+{% if add.results.is_empty() %}
+<p class="muted">No directory users start with that.</p>
+{% else %}
+<table>
+<thead><tr><th>Username</th><th>DN</th><th></th></tr></thead>
+<tbody>
+{% for found in add.results %}
+<tr>
+<td>{{ found.username }}</td>
+<td><code>{{ found.dn }}</code></td>
+<td class="actions">
+{% if let Some(note) = found.note %}<span class="muted">{{ note }}</span>{% else %}
+<form method="post" action="/admin/users/directory"><input type="hidden" name="csrf" value="{{ nav.csrf }}"><input type="hidden" name="username" value="{{ found.username }}"><button class="small" type="submit">Add</button></form>
+{% endif %}
+</td>
+</tr>
+{% endfor %}
+</tbody>
+</table>
+{% endif %}
+{% endif %}
+<p class="muted">They sign in with their directory password; Halo sets up their authenticator then.</p>
+</section>
+{% endif %}
 {% endblock %}
diff --git a/crates/server/templates/vault.html b/crates/server/templates/vault.html
index eb17c6639d514d05f9328d91a2842bb9a20d3961..64fbe3938c97682343f0afe221223671363d6ec5 100644
--- a/crates/server/templates/vault.html
+++ b/crates/server/templates/vault.html
@@ -27,7 +27,7 @@
 <tbody>
 {% for member in members %}
 <tr id="member-{{ member.user_id }}">
-<td>{{ member.username }}</td>
+<td>{{ member.username }}{% if !member.via.is_empty() %}<br><span class="muted">via {{ member.via }}</span>{% endif %}</td>
 <td>{{ member.role }}</td>
 <td>{{ member.scope }}</td>
 <td>{{ member.added }}</td>
@@ -47,4 +47,26 @@
 </table>
 {% endif %}
 </section>
+<section>
+<h2>Group rules</h2>
+{% if rules.is_empty() %}
+<p class="muted">No group rules.</p>
+{% else %}
+<table>
+<thead><tr><th>Group</th><th>Role</th><th>Scope</th><th>Matching users</th><th>Members via the rule</th></tr></thead>
+<tbody>
+{% for rule in rules %}
+<tr id="rule-{{ rule.rule_id }}">
+<td>{{ rule.group_name }}<br><code>{{ rule.group_dn }}</code></td>
+<td>{{ rule.role }}</td>
+<td>{{ rule.scope }}</td>
+<td>{{ rule.matching_users }}</td>
+<td>{% if rule.admin_removed %}<span class="muted">Removed by an admin, waiting for a Manager</span>{% else %}{{ rule.members }}{% endif %}</td>
+</tr>
+{% endfor %}
+</tbody>
+</table>
+<p class="muted"><a href="/admin/rules">All group rules</a></p>
+{% endif %}
+</section>
 {% endblock %}
diff --git a/crates/server/tests/snapshots/devices.html b/crates/server/tests/snapshots/devices.html
index 8e4b31b09331bc4ae0d338907d6d1289205c7710..5c00f54edcf41a528dedd7b691f68f4dd4f5fbae 100644
--- a/crates/server/tests/snapshots/devices.html
+++ b/crates/server/tests/snapshots/devices.html
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices" class="active">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
diff --git a/crates/server/tests/snapshots/devices_empty.html b/crates/server/tests/snapshots/devices_empty.html
index 36436940b83cd44845f6694ce63b63e02e3023bb..4195df65ccb4425f1312b14c052f9b6275be0a8d 100644
--- a/crates/server/tests/snapshots/devices_empty.html
+++ b/crates/server/tests/snapshots/devices_empty.html
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices" class="active">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
diff --git a/crates/server/tests/snapshots/ldap_empty.html b/crates/server/tests/snapshots/ldap_empty.html
index 5b5dd8d44983f8894de4eba167a3429c21cd8888..fcc5cbe27aa70d56d3be1c21e05d8d32605260b7 100644
--- a/crates/server/tests/snapshots/ldap_empty.html
+++ b/crates/server/tests/snapshots/ldap_empty.html
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap" class="active">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
diff --git a/crates/server/tests/snapshots/ldap_env_password.html b/crates/server/tests/snapshots/ldap_env_password.html
index b2f269826d31647548a7911b9d480c4b0aa88f1c..d9a7cbb63945e567dcfb658b3ef7dbbc96851cc9 100644
--- a/crates/server/tests/snapshots/ldap_env_password.html
+++ b/crates/server/tests/snapshots/ldap_env_password.html
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap" class="active">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
diff --git a/crates/server/tests/snapshots/ldap_filled.html b/crates/server/tests/snapshots/ldap_filled.html
index 9d681f82705c7605762590f14d662aabb9da5a6e..e3d03f110d3ea6403d357be2f9473c2984ec710b 100644
--- a/crates/server/tests/snapshots/ldap_filled.html
+++ b/crates/server/tests/snapshots/ldap_filled.html
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap" class="active">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
diff --git a/crates/server/tests/snapshots/ldap_sync_failed.html b/crates/server/tests/snapshots/ldap_sync_failed.html
index 8aee725b0d11da3bbc67708e49c037b35ca6dffd..9ccbc0c23ea589c3ecd3a0f274e890231d1759f2 100644
--- a/crates/server/tests/snapshots/ldap_sync_failed.html
+++ b/crates/server/tests/snapshots/ldap_sync_failed.html
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap" class="active">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
diff --git a/crates/server/tests/snapshots/ldap_sync_paused.html b/crates/server/tests/snapshots/ldap_sync_paused.html
index a6a7bc2f4e1cefd59280571a77e6125e5f0d77ad..787fc221ea772bcc335896aa3637664784a7849c 100644
--- a/crates/server/tests/snapshots/ldap_sync_paused.html
+++ b/crates/server/tests/snapshots/ldap_sync_paused.html
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap" class="active">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
diff --git a/crates/server/tests/snapshots/ldap_test_fail.html b/crates/server/tests/snapshots/ldap_test_fail.html
index 773c32275ad83290e4a885606300596c3bded1c6..514a625b7b98537af42ea9f0665b589f547418f6 100644
--- a/crates/server/tests/snapshots/ldap_test_fail.html
+++ b/crates/server/tests/snapshots/ldap_test_fail.html
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap" class="active">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
diff --git a/crates/server/tests/snapshots/ldap_test_pass.html b/crates/server/tests/snapshots/ldap_test_pass.html
index 2a0a5086f1d488596da28c38ffae2999e4b605af..b2f3898052f8931f5916441d2802b0fe36ec5b30 100644
--- a/crates/server/tests/snapshots/ldap_test_pass.html
+++ b/crates/server/tests/snapshots/ldap_test_pass.html
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap" class="active">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
diff --git a/crates/server/tests/snapshots/rules.html b/crates/server/tests/snapshots/rules.html
new file mode 100644
index 0000000000000000000000000000000000000000..b25a829267d1e7918e45202647605d1cac64b6a7
--- /dev/null
+++ b/crates/server/tests/snapshots/rules.html
@@ -0,0 +1,98 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Group rules · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules" class="active">Group rules</a>
+<a href="/admin/ldap">Directory</a>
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
+<h1>Group rules</h1>
+<section>
+
+<table>
+<thead><tr><th>Vault</th><th>Owner</th><th>Group</th><th>Role</th><th>Scope</th><th>Matching users</th><th>Members via the rule</th><th>Actions</th></tr></thead>
+<tbody>
+
+<tr id="rule-00000001-0000-4000-8000-000000000001">
+<td><a href="/admin/vaults/00000006-0000-4000-8000-000000000006"><code>00000006</code></a></td>
+<td>ada</td>
+<td>halo-ops<br><code>cn=halo-ops,ou=groups,dc=halo,dc=test</code></td>
+<td>Editor</td>
+<td>All</td>
+<td>3</td>
+<td>dana, eli</td>
+<td class="actions">
+
+<form method="post" action="/admin/rules/00000006-0000-4000-8000-000000000006/00000001-0000-4000-8000-000000000001/delete" data-confirm="Delete this rule? Its group stops granting access to vault 00000006, and members it added are cut off.">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="small danger" type="submit">Delete</button>
+</form>
+
+</td>
+</tr>
+
+<tr id="rule-00000002-0000-4000-8000-000000000002">
+<td><a href="/admin/vaults/00000006-0000-4000-8000-000000000006"><code>00000006</code></a></td>
+<td>ada</td>
+<td>halo-&#60;b&#62;<br><code>cn=halo-&#60;b&#62;,ou=groups,dc=halo,dc=test</code></td>
+<td>Viewer</td>
+<td>1 credential</td>
+<td>3</td>
+<td>dana, eli</td>
+<td class="actions">
+
+<form method="post" action="/admin/rules/00000006-0000-4000-8000-000000000006/00000002-0000-4000-8000-000000000002/delete" data-confirm="Delete this rule? Its group stops granting access to vault 00000006, and members it added are cut off.">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="small danger" type="submit">Delete</button>
+</form>
+
+</td>
+</tr>
+
+<tr id="rule-00000003-0000-4000-8000-000000000003">
+<td><a href="/admin/vaults/00000007-0000-4000-8000-000000000007"><code>00000007</code></a></td>
+<td><span class="muted">deleted user</span></td>
+<td>old-group<br><code>cn=old-group,ou=groups,dc=halo,dc=test</code></td>
+<td>Viewer</td>
+<td>None</td>
+<td>3</td>
+<td>None</td>
+<td class="actions">
+
+<span class="muted">Removed by an admin, waiting for a Manager</span>
+
+</td>
+</tr>
+
+</tbody>
+</table>
+<p class="muted">A deleted rule stays listed until a Manager's app removes it.</p>
+
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/rules_empty.html b/crates/server/tests/snapshots/rules_empty.html
new file mode 100644
index 0000000000000000000000000000000000000000..3dd6901171fe836298f418735f1034145a938305
--- /dev/null
+++ b/crates/server/tests/snapshots/rules_empty.html
@@ -0,0 +1,41 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Group rules · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules" class="active">Group rules</a>
+<a href="/admin/ldap">Directory</a>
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
+<h1>Group rules</h1>
+<section>
+
+<p class="muted">No group rules. Managers add them in Halo.</p>
+
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/settings.html b/crates/server/tests/snapshots/settings.html
index 9360b8d2e8e4089efa9aad3cecc09833d0eb650e..135824c0633ec8e502f0bb7c0e5fd9bc2dec4e89 100644
--- a/crates/server/tests/snapshots/settings.html
+++ b/crates/server/tests/snapshots/settings.html
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap">Directory</a>
 <a href="/admin/settings" class="active">Server settings</a>
 </nav>
diff --git a/crates/server/tests/snapshots/settings_error.html b/crates/server/tests/snapshots/settings_error.html
index 0bb174145d2bf91171f28f569a5a78e1fb45e356..eaad40489d2029e6a7e20769e2b26a49c13d75a2 100644
--- a/crates/server/tests/snapshots/settings_error.html
+++ b/crates/server/tests/snapshots/settings_error.html
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap">Directory</a>
 <a href="/admin/settings" class="active">Server settings</a>
 </nav>
diff --git a/crates/server/tests/snapshots/user.html b/crates/server/tests/snapshots/user.html
index 89c4f31f0d22f17a60358331e9630ab3a919e57d..cc6cbb4bac7d14173bfc304d166083328532ba90 100644
--- a/crates/server/tests/snapshots/user.html
+++ b/crates/server/tests/snapshots/user.html
@@ -15,6 +15,7 @@
 <a href="/admin/users" class="active">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
@@ -32,6 +33,8 @@
 <p class="muted"><a href="/admin/users">All users</a></p>
 <section>
 <dl>
+<dt>Source</dt>
+<dd>Local</dd>
 <dt>Status</dt>
 <dd>Active</dd>
 <dt>Created</dt>
@@ -59,6 +62,7 @@
 </table>
 
 </section>
+
 <section>
 <h2>Key fingerprint</h2>
 
diff --git a/crates/server/tests/snapshots/user_delete.html b/crates/server/tests/snapshots/user_delete.html
index ea3e029c9dad270645c8d14f0f4887a817fc84de..0690da3e344bd01d8b33293f3309862f1ab9a752 100644
--- a/crates/server/tests/snapshots/user_delete.html
+++ b/crates/server/tests/snapshots/user_delete.html
@@ -15,6 +15,7 @@
 <a href="/admin/users" class="active">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
diff --git a/crates/server/tests/snapshots/user_delete_no_vaults.html b/crates/server/tests/snapshots/user_delete_no_vaults.html
index dcf9bd90674647685d972b48c5c97a63e2caab23..89c69bdcedd33c8a6840e670b743452f58c5f0e7 100644
--- a/crates/server/tests/snapshots/user_delete_no_vaults.html
+++ b/crates/server/tests/snapshots/user_delete_no_vaults.html
@@ -15,6 +15,7 @@
 <a href="/admin/users" class="active">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
diff --git a/crates/server/tests/snapshots/user_directory.html b/crates/server/tests/snapshots/user_directory.html
new file mode 100644
index 0000000000000000000000000000000000000000..11c54f7aa2c3bfd480539a49248e4c90e262a61c
--- /dev/null
+++ b/crates/server/tests/snapshots/user_directory.html
@@ -0,0 +1,77 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>dana · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users" class="active">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
+<a href="/admin/ldap">Directory</a>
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
+<h1>dana</h1>
+<p class="muted"><a href="/admin/users">All users</a></p>
+<section>
+<dl>
+<dt>Source</dt>
+<dd>LDAP</dd>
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
+
+<section id="actions">
+<h2>Actions</h2>
+
+<div class="actions">
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/reset-totp" data-confirm="Forget dana&#39;s authenticator and sign out their devices? They set up a new one at their next sign-in."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Reset TOTP</button></form>
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/sign-out" data-confirm="Sign dana out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/disable" data-confirm="Disable dana? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
+
+
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/make-admin" data-confirm="Make dana an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<a class="button small danger" href="/admin/users/00000004-0000-4000-8000-000000000004/delete">Delete</a>
+</div>
+
+</section>
+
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
diff --git a/crates/server/tests/snapshots/user_directory_admin_disabled.html b/crates/server/tests/snapshots/user_directory_admin_disabled.html
new file mode 100644
index 0000000000000000000000000000000000000000..61cf834613990a240fb44b53d0601bf09cd35e19
--- /dev/null
+++ b/crates/server/tests/snapshots/user_directory_admin_disabled.html
@@ -0,0 +1,78 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>dana · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users" class="active">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
+<a href="/admin/ldap">Directory</a>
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
+<h1>dana <span class="badge">admin</span></h1>
+<p class="muted"><a href="/admin/users">All users</a></p>
+<section>
+<dl>
+<dt>Source</dt>
+<dd>LDAP <span class="badge">Admin from directory</span></dd>
+<dt>Status</dt>
+<dd>Disabled <span class="badge">Disabled by directory</span></dd>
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
+
+<section id="actions">
+<h2>Actions</h2>
+
+<div class="actions">
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/reset-totp" data-confirm="Forget dana&#39;s authenticator and sign out their devices? They set up a new one at their next sign-in."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Reset TOTP</button></form>
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/sign-out" data-confirm="Sign dana out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/enable"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Enable</button></form>
+
+
+<span class="muted">Admin from cn=halo-admins,ou=groups,dc=halo,dc=test; remove them from that group to remove admin.</span>
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/make-admin" data-confirm="Keep dana as an admin by hand, whatever the directory&#39;s admin group says?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin by hand</button></form>
+
+<a class="button small danger" href="/admin/users/00000004-0000-4000-8000-000000000004/delete">Delete</a>
+</div>
+
+</section>
+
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
diff --git a/crates/server/tests/snapshots/user_directory_self.html b/crates/server/tests/snapshots/user_directory_self.html
new file mode 100644
index 0000000000000000000000000000000000000000..112cb68ec2b449440f0b7b8f91157c313d272bc8
--- /dev/null
+++ b/crates/server/tests/snapshots/user_directory_self.html
@@ -0,0 +1,67 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>dana · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users" class="active">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
+<a href="/admin/ldap">Directory</a>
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
+<h1>dana <span class="badge">admin</span></h1>
+<p class="muted"><a href="/admin/users">All users</a></p>
+<section>
+<dl>
+<dt>Source</dt>
+<dd>LDAP <span class="badge">Admin from directory</span></dd>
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
+
+<section id="actions">
+<h2>Actions</h2>
+
+<p class="muted">This is your own account; ask another admin to change it.</p>
+
+</section>
+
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
diff --git a/crates/server/tests/snapshots/user_no_keys.html b/crates/server/tests/snapshots/user_no_keys.html
index cae1920d23b33ca65ec360b594fb1b749e3d0ddd..d7d8deb7fab6d9a91a40c982dd3ee91872a08c2f 100644
--- a/crates/server/tests/snapshots/user_no_keys.html
+++ b/crates/server/tests/snapshots/user_no_keys.html
@@ -15,6 +15,7 @@
 <a href="/admin/users" class="active">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
@@ -32,6 +33,8 @@
 <p class="muted"><a href="/admin/users">All users</a></p>
 <section>
 <dl>
+<dt>Source</dt>
+<dd>Local</dd>
 <dt>Status</dt>
 <dd>Active</dd>
 <dt>Created</dt>
@@ -44,6 +47,7 @@
 <p class="muted">Not a member of any vault.</p>
 
 </section>
+
 <section>
 <h2>Key fingerprint</h2>
 
diff --git a/crates/server/tests/snapshots/users.html b/crates/server/tests/snapshots/users.html
index 9c8fad8f41eb9bd590dc0dcd40f0345f16e6434f..4d0d20c26057f8d83d318aaf630c166e63d6a85b 100644
--- a/crates/server/tests/snapshots/users.html
+++ b/crates/server/tests/snapshots/users.html
@@ -15,6 +15,7 @@
 <a href="/admin/users" class="active">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
@@ -32,19 +33,22 @@
 
 <section>
 <table>
-<thead><tr><th>Username</th><th>Status</th><th>Devices</th><th>Vaults</th><th>Created</th><th>Actions</th></tr></thead>
+<thead><tr><th>Username</th><th>Source</th><th>Status</th><th>Devices</th><th>Vaults</th><th>Created</th><th>Actions</th></tr></thead>
 <tbody>
 
 <tr id="user-00000001-0000-4000-8000-000000000001">
 <td><a href="/admin/users/00000001-0000-4000-8000-000000000001">ada</a></td>
+<td>Local</td>
 <td>Invite pending</td>
 <td>0</td>
 <td>0</td>
 <td>2023-11-14 22:13 UTC</td>
 <td class="actions">
 
+
 <form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/invite" data-confirm="Clear ada&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Re-issue invite</button></form>
 
+
 <form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/disable" data-confirm="Disable ada? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
 
 
@@ -58,14 +62,17 @@
 
 <tr id="user-00000002-0000-4000-8000-000000000002">
 <td><a href="/admin/users/00000002-0000-4000-8000-000000000002">bob&#34;&#60;script&#62;&#39;</a></td>
+<td>Local</td>
 <td>Disabled</td>
 <td>2</td>
 <td>1</td>
 <td>2023-11-15 08:00 UTC</td>
 <td class="actions">
 
+
 <form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/invite" data-confirm="Clear bob&#34;&#60;script&#62;&#39;&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Re-issue invite</button></form>
 
+
 <form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/enable"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Enable</button></form>
 
 
@@ -79,6 +86,7 @@
 
 <tr id="user-00000003-0000-4000-8000-000000000003">
 <td><a href="/admin/users/00000003-0000-4000-8000-000000000003">root</a> <span class="badge">admin</span></td>
+<td>Local</td>
 <td>Active</td>
 <td>1</td>
 <td>3</td>
@@ -106,6 +114,7 @@
 </form>
 </section>
 
+
 </main>
 </body>
 </html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/users_directory.html b/crates/server/tests/snapshots/users_directory.html
new file mode 100644
index 0000000000000000000000000000000000000000..2cea1b2311347e772cd045fbc92fb3a4c5809a46
--- /dev/null
+++ b/crates/server/tests/snapshots/users_directory.html
@@ -0,0 +1,217 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Users · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users" class="active">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
+<a href="/admin/ldap">Directory</a>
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
+<h1>Users</h1>
+
+<section>
+<table>
+<thead><tr><th>Username</th><th>Source</th><th>Status</th><th>Devices</th><th>Vaults</th><th>Created</th><th>Actions</th></tr></thead>
+<tbody>
+
+<tr id="user-00000001-0000-4000-8000-000000000001">
+<td><a href="/admin/users/00000001-0000-4000-8000-000000000001">ada</a></td>
+<td>Local</td>
+<td>Invite pending</td>
+<td>0</td>
+<td>0</td>
+<td>2023-11-14 22:13 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/invite" data-confirm="Clear ada&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Re-issue invite</button></form>
+
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/disable" data-confirm="Disable ada? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
+
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/make-admin" data-confirm="Make ada an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/sign-out" data-confirm="Sign ada out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000001-0000-4000-8000-000000000001/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000002-0000-4000-8000-000000000002">
+<td><a href="/admin/users/00000002-0000-4000-8000-000000000002">bob&#34;&#60;script&#62;&#39;</a></td>
+<td>Local</td>
+<td>Disabled</td>
+<td>2</td>
+<td>1</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/invite" data-confirm="Clear bob&#34;&#60;script&#62;&#39;&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Re-issue invite</button></form>
+
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/enable"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Enable</button></form>
+
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/make-admin" data-confirm="Make bob&#34;&#60;script&#62;&#39; an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/sign-out" data-confirm="Sign bob&#34;&#60;script&#62;&#39; out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000002-0000-4000-8000-000000000002/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000003-0000-4000-8000-000000000003">
+<td><a href="/admin/users/00000003-0000-4000-8000-000000000003">root</a> <span class="badge">admin</span></td>
+<td>Local</td>
+<td>Active</td>
+<td>1</td>
+<td>3</td>
+<td>2023-11-14 22:00 UTC</td>
+<td class="actions">
+
+<form method="post" action="/admin/users/00000003-0000-4000-8000-000000000003/sign-out" data-confirm="Sign yourself out on all your devices? This admin session stays."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<span class="muted">(you)</span>
+
+</td>
+</tr>
+
+<tr id="user-00000004-0000-4000-8000-000000000004">
+<td><a href="/admin/users/00000004-0000-4000-8000-000000000004">dana</a></td>
+<td>LDAP</td>
+<td>Active</td>
+<td>1</td>
+<td>2</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/reset-totp" data-confirm="Forget dana&#39;s authenticator and sign out their devices? They set up a new one at their next sign-in."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Reset TOTP</button></form>
+
+
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/disable" data-confirm="Disable dana? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
+
+
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/make-admin" data-confirm="Make dana an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/sign-out" data-confirm="Sign dana out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000004-0000-4000-8000-000000000004/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000005-0000-4000-8000-000000000005">
+<td><a href="/admin/users/00000005-0000-4000-8000-000000000005">eli</a> <span class="badge">Disabled by directory</span></td>
+<td>LDAP</td>
+<td>Disabled</td>
+<td>1</td>
+<td>2</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000005-0000-4000-8000-000000000005/reset-totp" data-confirm="Forget eli&#39;s authenticator and sign out their devices? They set up a new one at their next sign-in."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Reset TOTP</button></form>
+
+
+<form method="post" action="/admin/users/00000005-0000-4000-8000-000000000005/enable"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Enable</button></form>
+
+
+<form method="post" action="/admin/users/00000005-0000-4000-8000-000000000005/make-admin" data-confirm="Make eli an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000005-0000-4000-8000-000000000005/sign-out" data-confirm="Sign eli out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000005-0000-4000-8000-000000000005/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000006-0000-4000-8000-000000000006">
+<td><a href="/admin/users/00000006-0000-4000-8000-000000000006">fay&#60;b&#62;</a> <span class="badge">Gone from directory</span></td>
+<td>LDAP</td>
+<td>Active</td>
+<td>1</td>
+<td>2</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000006-0000-4000-8000-000000000006/reset-totp" data-confirm="Forget fay&#60;b&#62;&#39;s authenticator and sign out their devices? They set up a new one at their next sign-in."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Reset TOTP</button></form>
+
+
+<form method="post" action="/admin/users/00000006-0000-4000-8000-000000000006/disable" data-confirm="Disable fay&#60;b&#62;? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
+
+
+<form method="post" action="/admin/users/00000006-0000-4000-8000-000000000006/make-admin" data-confirm="Make fay&#60;b&#62; an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000006-0000-4000-8000-000000000006/sign-out" data-confirm="Sign fay&#60;b&#62; out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000006-0000-4000-8000-000000000006/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000007-0000-4000-8000-000000000007">
+<td><a href="/admin/users/00000007-0000-4000-8000-000000000007">gus</a> <span class="badge">admin</span> <span class="badge">Admin from directory</span></td>
+<td>LDAP</td>
+<td>Active</td>
+<td>1</td>
+<td>2</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000007-0000-4000-8000-000000000007/reset-totp" data-confirm="Forget gus&#39;s authenticator and sign out their devices? They set up a new one at their next sign-in."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Reset TOTP</button></form>
+
+
+<form method="post" action="/admin/users/00000007-0000-4000-8000-000000000007/disable" data-confirm="Disable gus? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
+
+
+<span class="muted">Admin from cn=halo-admins,ou=groups,dc=halo,dc=test; remove them from that group to remove admin.</span>
+<form method="post" action="/admin/users/00000007-0000-4000-8000-000000000007/make-admin" data-confirm="Keep gus as an admin by hand, whatever the directory&#39;s admin group says?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin by hand</button></form>
+
+<form method="post" action="/admin/users/00000007-0000-4000-8000-000000000007/sign-out" data-confirm="Sign gus out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000007-0000-4000-8000-000000000007/delete">Delete</a>
+
+</td>
+</tr>
+
+</tbody>
+</table>
+</section>
+<section>
+<h2>Add a user</h2>
+<form method="post" action="/admin/users">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<label for="username">Username</label>
+<input id="username" name="username" type="text" value="" autocapitalize="none" required>
+<label class="inline"><input type="checkbox" name="admin" value="1"> Admin</label>
+<p class="muted">They get an invite link to choose their password and set up an authenticator.</p>
+<button type="submit">Add user</button>
+</form>
+</section>
+
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/users_directory_form.html b/crates/server/tests/snapshots/users_directory_form.html
new file mode 100644
index 0000000000000000000000000000000000000000..a867e3fd6cf4fdc655b71f76b07cb7118e6f8dc2
--- /dev/null
+++ b/crates/server/tests/snapshots/users_directory_form.html
@@ -0,0 +1,229 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Users · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users" class="active">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
+<a href="/admin/ldap">Directory</a>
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
+<h1>Users</h1>
+
+<section>
+<table>
+<thead><tr><th>Username</th><th>Source</th><th>Status</th><th>Devices</th><th>Vaults</th><th>Created</th><th>Actions</th></tr></thead>
+<tbody>
+
+<tr id="user-00000001-0000-4000-8000-000000000001">
+<td><a href="/admin/users/00000001-0000-4000-8000-000000000001">ada</a></td>
+<td>Local</td>
+<td>Invite pending</td>
+<td>0</td>
+<td>0</td>
+<td>2023-11-14 22:13 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/invite" data-confirm="Clear ada&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Re-issue invite</button></form>
+
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/disable" data-confirm="Disable ada? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
+
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/make-admin" data-confirm="Make ada an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/sign-out" data-confirm="Sign ada out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000001-0000-4000-8000-000000000001/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000002-0000-4000-8000-000000000002">
+<td><a href="/admin/users/00000002-0000-4000-8000-000000000002">bob&#34;&#60;script&#62;&#39;</a></td>
+<td>Local</td>
+<td>Disabled</td>
+<td>2</td>
+<td>1</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/invite" data-confirm="Clear bob&#34;&#60;script&#62;&#39;&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Re-issue invite</button></form>
+
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/enable"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Enable</button></form>
+
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/make-admin" data-confirm="Make bob&#34;&#60;script&#62;&#39; an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/sign-out" data-confirm="Sign bob&#34;&#60;script&#62;&#39; out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000002-0000-4000-8000-000000000002/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000003-0000-4000-8000-000000000003">
+<td><a href="/admin/users/00000003-0000-4000-8000-000000000003">root</a> <span class="badge">admin</span></td>
+<td>Local</td>
+<td>Active</td>
+<td>1</td>
+<td>3</td>
+<td>2023-11-14 22:00 UTC</td>
+<td class="actions">
+
+<form method="post" action="/admin/users/00000003-0000-4000-8000-000000000003/sign-out" data-confirm="Sign yourself out on all your devices? This admin session stays."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<span class="muted">(you)</span>
+
+</td>
+</tr>
+
+<tr id="user-00000004-0000-4000-8000-000000000004">
+<td><a href="/admin/users/00000004-0000-4000-8000-000000000004">dana</a></td>
+<td>LDAP</td>
+<td>Active</td>
+<td>1</td>
+<td>2</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/reset-totp" data-confirm="Forget dana&#39;s authenticator and sign out their devices? They set up a new one at their next sign-in."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Reset TOTP</button></form>
+
+
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/disable" data-confirm="Disable dana? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
+
+
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/make-admin" data-confirm="Make dana an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/sign-out" data-confirm="Sign dana out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000004-0000-4000-8000-000000000004/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000005-0000-4000-8000-000000000005">
+<td><a href="/admin/users/00000005-0000-4000-8000-000000000005">eli</a> <span class="badge">Disabled by directory</span></td>
+<td>LDAP</td>
+<td>Disabled</td>
+<td>1</td>
+<td>2</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000005-0000-4000-8000-000000000005/reset-totp" data-confirm="Forget eli&#39;s authenticator and sign out their devices? They set up a new one at their next sign-in."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Reset TOTP</button></form>
+
+
+<form method="post" action="/admin/users/00000005-0000-4000-8000-000000000005/enable"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Enable</button></form>
+
+
+<form method="post" action="/admin/users/00000005-0000-4000-8000-000000000005/make-admin" data-confirm="Make eli an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000005-0000-4000-8000-000000000005/sign-out" data-confirm="Sign eli out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000005-0000-4000-8000-000000000005/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000006-0000-4000-8000-000000000006">
+<td><a href="/admin/users/00000006-0000-4000-8000-000000000006">fay&#60;b&#62;</a> <span class="badge">Gone from directory</span></td>
+<td>LDAP</td>
+<td>Active</td>
+<td>1</td>
+<td>2</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000006-0000-4000-8000-000000000006/reset-totp" data-confirm="Forget fay&#60;b&#62;&#39;s authenticator and sign out their devices? They set up a new one at their next sign-in."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Reset TOTP</button></form>
+
+
+<form method="post" action="/admin/users/00000006-0000-4000-8000-000000000006/disable" data-confirm="Disable fay&#60;b&#62;? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
+
+
+<form method="post" action="/admin/users/00000006-0000-4000-8000-000000000006/make-admin" data-confirm="Make fay&#60;b&#62; an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000006-0000-4000-8000-000000000006/sign-out" data-confirm="Sign fay&#60;b&#62; out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000006-0000-4000-8000-000000000006/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000007-0000-4000-8000-000000000007">
+<td><a href="/admin/users/00000007-0000-4000-8000-000000000007">gus</a> <span class="badge">admin</span> <span class="badge">Admin from directory</span></td>
+<td>LDAP</td>
+<td>Active</td>
+<td>1</td>
+<td>2</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000007-0000-4000-8000-000000000007/reset-totp" data-confirm="Forget gus&#39;s authenticator and sign out their devices? They set up a new one at their next sign-in."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Reset TOTP</button></form>
+
+
+<form method="post" action="/admin/users/00000007-0000-4000-8000-000000000007/disable" data-confirm="Disable gus? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
+
+
+<span class="muted">Admin from cn=halo-admins,ou=groups,dc=halo,dc=test; remove them from that group to remove admin.</span>
+<form method="post" action="/admin/users/00000007-0000-4000-8000-000000000007/make-admin" data-confirm="Keep gus as an admin by hand, whatever the directory&#39;s admin group says?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin by hand</button></form>
+
+<form method="post" action="/admin/users/00000007-0000-4000-8000-000000000007/sign-out" data-confirm="Sign gus out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000007-0000-4000-8000-000000000007/delete">Delete</a>
+
+</td>
+</tr>
+
+</tbody>
+</table>
+</section>
+<section>
+<h2>Add a user</h2>
+<form method="post" action="/admin/users">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<label for="username">Username</label>
+<input id="username" name="username" type="text" value="" autocapitalize="none" required>
+<label class="inline"><input type="checkbox" name="admin" value="1"> Admin</label>
+<p class="muted">They get an invite link to choose their password and set up an authenticator.</p>
+<button type="submit">Add user</button>
+</form>
+</section>
+
+<section id="add-directory-user">
+<h2>Add a directory user</h2>
+<form method="get" action="/admin/users">
+<label for="q">Username starts with</label>
+<input id="q" name="q" type="text" value="" autocapitalize="none" required>
+<button type="submit">Search the directory</button>
+</form>
+
+
+<p class="muted">They sign in with their directory password; Halo sets up their authenticator then.</p>
+</section>
+
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/users_directory_search.html b/crates/server/tests/snapshots/users_directory_search.html
new file mode 100644
index 0000000000000000000000000000000000000000..510b395346f5ebcdf1efb3c4337938926ddae5b9
--- /dev/null
+++ b/crates/server/tests/snapshots/users_directory_search.html
@@ -0,0 +1,256 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Users · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users" class="active">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
+<a href="/admin/ldap">Directory</a>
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
+<h1>Users</h1>
+
+<section>
+<table>
+<thead><tr><th>Username</th><th>Source</th><th>Status</th><th>Devices</th><th>Vaults</th><th>Created</th><th>Actions</th></tr></thead>
+<tbody>
+
+<tr id="user-00000001-0000-4000-8000-000000000001">
+<td><a href="/admin/users/00000001-0000-4000-8000-000000000001">ada</a></td>
+<td>Local</td>
+<td>Invite pending</td>
+<td>0</td>
+<td>0</td>
+<td>2023-11-14 22:13 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/invite" data-confirm="Clear ada&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Re-issue invite</button></form>
+
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/disable" data-confirm="Disable ada? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
+
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/make-admin" data-confirm="Make ada an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/sign-out" data-confirm="Sign ada out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000001-0000-4000-8000-000000000001/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000002-0000-4000-8000-000000000002">
+<td><a href="/admin/users/00000002-0000-4000-8000-000000000002">bob&#34;&#60;script&#62;&#39;</a></td>
+<td>Local</td>
+<td>Disabled</td>
+<td>2</td>
+<td>1</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/invite" data-confirm="Clear bob&#34;&#60;script&#62;&#39;&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Re-issue invite</button></form>
+
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/enable"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Enable</button></form>
+
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/make-admin" data-confirm="Make bob&#34;&#60;script&#62;&#39; an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/sign-out" data-confirm="Sign bob&#34;&#60;script&#62;&#39; out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000002-0000-4000-8000-000000000002/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000003-0000-4000-8000-000000000003">
+<td><a href="/admin/users/00000003-0000-4000-8000-000000000003">root</a> <span class="badge">admin</span></td>
+<td>Local</td>
+<td>Active</td>
+<td>1</td>
+<td>3</td>
+<td>2023-11-14 22:00 UTC</td>
+<td class="actions">
+
+<form method="post" action="/admin/users/00000003-0000-4000-8000-000000000003/sign-out" data-confirm="Sign yourself out on all your devices? This admin session stays."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<span class="muted">(you)</span>
+
+</td>
+</tr>
+
+<tr id="user-00000004-0000-4000-8000-000000000004">
+<td><a href="/admin/users/00000004-0000-4000-8000-000000000004">dana</a></td>
+<td>LDAP</td>
+<td>Active</td>
+<td>1</td>
+<td>2</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/reset-totp" data-confirm="Forget dana&#39;s authenticator and sign out their devices? They set up a new one at their next sign-in."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Reset TOTP</button></form>
+
+
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/disable" data-confirm="Disable dana? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
+
+
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/make-admin" data-confirm="Make dana an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/sign-out" data-confirm="Sign dana out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000004-0000-4000-8000-000000000004/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000005-0000-4000-8000-000000000005">
+<td><a href="/admin/users/00000005-0000-4000-8000-000000000005">eli</a> <span class="badge">Disabled by directory</span></td>
+<td>LDAP</td>
+<td>Disabled</td>
+<td>1</td>
+<td>2</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000005-0000-4000-8000-000000000005/reset-totp" data-confirm="Forget eli&#39;s authenticator and sign out their devices? They set up a new one at their next sign-in."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Reset TOTP</button></form>
+
+
+<form method="post" action="/admin/users/00000005-0000-4000-8000-000000000005/enable"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Enable</button></form>
+
+
+<form method="post" action="/admin/users/00000005-0000-4000-8000-000000000005/make-admin" data-confirm="Make eli an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000005-0000-4000-8000-000000000005/sign-out" data-confirm="Sign eli out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000005-0000-4000-8000-000000000005/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000006-0000-4000-8000-000000000006">
+<td><a href="/admin/users/00000006-0000-4000-8000-000000000006">fay&#60;b&#62;</a> <span class="badge">Gone from directory</span></td>
+<td>LDAP</td>
+<td>Active</td>
+<td>1</td>
+<td>2</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000006-0000-4000-8000-000000000006/reset-totp" data-confirm="Forget fay&#60;b&#62;&#39;s authenticator and sign out their devices? They set up a new one at their next sign-in."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Reset TOTP</button></form>
+
+
+<form method="post" action="/admin/users/00000006-0000-4000-8000-000000000006/disable" data-confirm="Disable fay&#60;b&#62;? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
+
+
+<form method="post" action="/admin/users/00000006-0000-4000-8000-000000000006/make-admin" data-confirm="Make fay&#60;b&#62; an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000006-0000-4000-8000-000000000006/sign-out" data-confirm="Sign fay&#60;b&#62; out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000006-0000-4000-8000-000000000006/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000007-0000-4000-8000-000000000007">
+<td><a href="/admin/users/00000007-0000-4000-8000-000000000007">gus</a> <span class="badge">admin</span> <span class="badge">Admin from directory</span></td>
+<td>LDAP</td>
+<td>Active</td>
+<td>1</td>
+<td>2</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000007-0000-4000-8000-000000000007/reset-totp" data-confirm="Forget gus&#39;s authenticator and sign out their devices? They set up a new one at their next sign-in."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Reset TOTP</button></form>
+
+
+<form method="post" action="/admin/users/00000007-0000-4000-8000-000000000007/disable" data-confirm="Disable gus? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
+
+
+<span class="muted">Admin from cn=halo-admins,ou=groups,dc=halo,dc=test; remove them from that group to remove admin.</span>
+<form method="post" action="/admin/users/00000007-0000-4000-8000-000000000007/make-admin" data-confirm="Keep gus as an admin by hand, whatever the directory&#39;s admin group says?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin by hand</button></form>
+
+<form method="post" action="/admin/users/00000007-0000-4000-8000-000000000007/sign-out" data-confirm="Sign gus out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000007-0000-4000-8000-000000000007/delete">Delete</a>
+
+</td>
+</tr>
+
+</tbody>
+</table>
+</section>
+<section>
+<h2>Add a user</h2>
+<form method="post" action="/admin/users">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<label for="username">Username</label>
+<input id="username" name="username" type="text" value="" autocapitalize="none" required>
+<label class="inline"><input type="checkbox" name="admin" value="1"> Admin</label>
+<p class="muted">They get an invite link to choose their password and set up an authenticator.</p>
+<button type="submit">Add user</button>
+</form>
+</section>
+
+<section id="add-directory-user">
+<h2>Add a directory user</h2>
+<form method="get" action="/admin/users">
+<label for="q">Username starts with</label>
+<input id="q" name="q" type="text" value="d" autocapitalize="none" required>
+<button type="submit">Search the directory</button>
+</form>
+
+
+
+<table>
+<thead><tr><th>Username</th><th>DN</th><th></th></tr></thead>
+<tbody>
+
+<tr>
+<td>dana</td>
+<td><code>cn=dana,ou=people,dc=halo,dc=test</code></td>
+<td class="actions">
+<span class="muted">Already added</span>
+</td>
+</tr>
+
+<tr>
+<td>dee&#60;script&#62;</td>
+<td><code>cn=dee,ou=people,dc=halo,dc=test</code></td>
+<td class="actions">
+
+<form method="post" action="/admin/users/directory"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><input type="hidden" name="username" value="dee&#60;script&#62;"><button class="small" type="submit">Add</button></form>
+
+</td>
+</tr>
+
+</tbody>
+</table>
+
+
+<p class="muted">They sign in with their directory password; Halo sets up their authenticator then.</p>
+</section>
+
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/users_directory_search_error.html b/crates/server/tests/snapshots/users_directory_search_error.html
new file mode 100644
index 0000000000000000000000000000000000000000..58ff521ed87681398fa1eb429ab005b6ef702938
--- /dev/null
+++ b/crates/server/tests/snapshots/users_directory_search_error.html
@@ -0,0 +1,229 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Users · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users" class="active">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
+<a href="/admin/ldap">Directory</a>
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
+<h1>Users</h1>
+
+<section>
+<table>
+<thead><tr><th>Username</th><th>Source</th><th>Status</th><th>Devices</th><th>Vaults</th><th>Created</th><th>Actions</th></tr></thead>
+<tbody>
+
+<tr id="user-00000001-0000-4000-8000-000000000001">
+<td><a href="/admin/users/00000001-0000-4000-8000-000000000001">ada</a></td>
+<td>Local</td>
+<td>Invite pending</td>
+<td>0</td>
+<td>0</td>
+<td>2023-11-14 22:13 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/invite" data-confirm="Clear ada&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Re-issue invite</button></form>
+
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/disable" data-confirm="Disable ada? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
+
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/make-admin" data-confirm="Make ada an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/sign-out" data-confirm="Sign ada out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000001-0000-4000-8000-000000000001/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000002-0000-4000-8000-000000000002">
+<td><a href="/admin/users/00000002-0000-4000-8000-000000000002">bob&#34;&#60;script&#62;&#39;</a></td>
+<td>Local</td>
+<td>Disabled</td>
+<td>2</td>
+<td>1</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/invite" data-confirm="Clear bob&#34;&#60;script&#62;&#39;&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Re-issue invite</button></form>
+
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/enable"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Enable</button></form>
+
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/make-admin" data-confirm="Make bob&#34;&#60;script&#62;&#39; an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/sign-out" data-confirm="Sign bob&#34;&#60;script&#62;&#39; out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000002-0000-4000-8000-000000000002/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000003-0000-4000-8000-000000000003">
+<td><a href="/admin/users/00000003-0000-4000-8000-000000000003">root</a> <span class="badge">admin</span></td>
+<td>Local</td>
+<td>Active</td>
+<td>1</td>
+<td>3</td>
+<td>2023-11-14 22:00 UTC</td>
+<td class="actions">
+
+<form method="post" action="/admin/users/00000003-0000-4000-8000-000000000003/sign-out" data-confirm="Sign yourself out on all your devices? This admin session stays."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<span class="muted">(you)</span>
+
+</td>
+</tr>
+
+<tr id="user-00000004-0000-4000-8000-000000000004">
+<td><a href="/admin/users/00000004-0000-4000-8000-000000000004">dana</a></td>
+<td>LDAP</td>
+<td>Active</td>
+<td>1</td>
+<td>2</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/reset-totp" data-confirm="Forget dana&#39;s authenticator and sign out their devices? They set up a new one at their next sign-in."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Reset TOTP</button></form>
+
+
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/disable" data-confirm="Disable dana? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
+
+
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/make-admin" data-confirm="Make dana an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000004-0000-4000-8000-000000000004/sign-out" data-confirm="Sign dana out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000004-0000-4000-8000-000000000004/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000005-0000-4000-8000-000000000005">
+<td><a href="/admin/users/00000005-0000-4000-8000-000000000005">eli</a> <span class="badge">Disabled by directory</span></td>
+<td>LDAP</td>
+<td>Disabled</td>
+<td>1</td>
+<td>2</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000005-0000-4000-8000-000000000005/reset-totp" data-confirm="Forget eli&#39;s authenticator and sign out their devices? They set up a new one at their next sign-in."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Reset TOTP</button></form>
+
+
+<form method="post" action="/admin/users/00000005-0000-4000-8000-000000000005/enable"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Enable</button></form>
+
+
+<form method="post" action="/admin/users/00000005-0000-4000-8000-000000000005/make-admin" data-confirm="Make eli an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000005-0000-4000-8000-000000000005/sign-out" data-confirm="Sign eli out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000005-0000-4000-8000-000000000005/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000006-0000-4000-8000-000000000006">
+<td><a href="/admin/users/00000006-0000-4000-8000-000000000006">fay&#60;b&#62;</a> <span class="badge">Gone from directory</span></td>
+<td>LDAP</td>
+<td>Active</td>
+<td>1</td>
+<td>2</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000006-0000-4000-8000-000000000006/reset-totp" data-confirm="Forget fay&#60;b&#62;&#39;s authenticator and sign out their devices? They set up a new one at their next sign-in."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Reset TOTP</button></form>
+
+
+<form method="post" action="/admin/users/00000006-0000-4000-8000-000000000006/disable" data-confirm="Disable fay&#60;b&#62;? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
+
+
+<form method="post" action="/admin/users/00000006-0000-4000-8000-000000000006/make-admin" data-confirm="Make fay&#60;b&#62; an admin? Admins manage every user, device and vault."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin</button></form>
+
+<form method="post" action="/admin/users/00000006-0000-4000-8000-000000000006/sign-out" data-confirm="Sign fay&#60;b&#62; out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000006-0000-4000-8000-000000000006/delete">Delete</a>
+
+</td>
+</tr>
+
+<tr id="user-00000007-0000-4000-8000-000000000007">
+<td><a href="/admin/users/00000007-0000-4000-8000-000000000007">gus</a> <span class="badge">admin</span> <span class="badge">Admin from directory</span></td>
+<td>LDAP</td>
+<td>Active</td>
+<td>1</td>
+<td>2</td>
+<td>2023-11-15 08:00 UTC</td>
+<td class="actions">
+
+
+<form method="post" action="/admin/users/00000007-0000-4000-8000-000000000007/reset-totp" data-confirm="Forget gus&#39;s authenticator and sign out their devices? They set up a new one at their next sign-in."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Reset TOTP</button></form>
+
+
+<form method="post" action="/admin/users/00000007-0000-4000-8000-000000000007/disable" data-confirm="Disable gus? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
+
+
+<span class="muted">Admin from cn=halo-admins,ou=groups,dc=halo,dc=test; remove them from that group to remove admin.</span>
+<form method="post" action="/admin/users/00000007-0000-4000-8000-000000000007/make-admin" data-confirm="Keep gus as an admin by hand, whatever the directory&#39;s admin group says?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Make admin by hand</button></form>
+
+<form method="post" action="/admin/users/00000007-0000-4000-8000-000000000007/sign-out" data-confirm="Sign gus out on all their devices?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Sign out all devices</button></form>
+<a class="button small danger" href="/admin/users/00000007-0000-4000-8000-000000000007/delete">Delete</a>
+
+</td>
+</tr>
+
+</tbody>
+</table>
+</section>
+<section>
+<h2>Add a user</h2>
+<form method="post" action="/admin/users">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<label for="username">Username</label>
+<input id="username" name="username" type="text" value="" autocapitalize="none" required>
+<label class="inline"><input type="checkbox" name="admin" value="1"> Admin</label>
+<p class="muted">They get an invite link to choose their password and set up an authenticator.</p>
+<button type="submit">Add user</button>
+</form>
+</section>
+
+<section id="add-directory-user">
+<h2>Add a directory user</h2>
+<form method="get" action="/admin/users">
+<label for="q">Username starts with</label>
+<input id="q" name="q" type="text" value="d" autocapitalize="none" required>
+<button type="submit">Search the directory</button>
+</form>
+<div class="error" role="alert">Can&#39;t reach the directory: connection refused.</div>
+
+<p class="muted">They sign in with their directory password; Halo sets up their authenticator then.</p>
+</section>
+
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/users_error.html b/crates/server/tests/snapshots/users_error.html
index 87012504b08a14634b9255fe7ff034cd3044eeaf..053b549f7c9cda8fd8b5665c8975c6fc5e8b1747 100644
--- a/crates/server/tests/snapshots/users_error.html
+++ b/crates/server/tests/snapshots/users_error.html
@@ -15,6 +15,7 @@
 <a href="/admin/users" class="active">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
@@ -32,19 +33,22 @@
 
 <section>
 <table>
-<thead><tr><th>Username</th><th>Status</th><th>Devices</th><th>Vaults</th><th>Created</th><th>Actions</th></tr></thead>
+<thead><tr><th>Username</th><th>Source</th><th>Status</th><th>Devices</th><th>Vaults</th><th>Created</th><th>Actions</th></tr></thead>
 <tbody>
 
 <tr id="user-00000001-0000-4000-8000-000000000001">
 <td><a href="/admin/users/00000001-0000-4000-8000-000000000001">ada</a></td>
+<td>Local</td>
 <td>Invite pending</td>
 <td>0</td>
 <td>0</td>
 <td>2023-11-14 22:13 UTC</td>
 <td class="actions">
 
+
 <form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/invite" data-confirm="Clear ada&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Re-issue invite</button></form>
 
+
 <form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/disable" data-confirm="Disable ada? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
 
 
@@ -58,14 +62,17 @@
 
 <tr id="user-00000002-0000-4000-8000-000000000002">
 <td><a href="/admin/users/00000002-0000-4000-8000-000000000002">bob&#34;&#60;script&#62;&#39;</a></td>
+<td>Local</td>
 <td>Disabled</td>
 <td>2</td>
 <td>1</td>
 <td>2023-11-15 08:00 UTC</td>
 <td class="actions">
 
+
 <form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/invite" data-confirm="Clear bob&#34;&#60;script&#62;&#39;&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Re-issue invite</button></form>
 
+
 <form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/enable"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Enable</button></form>
 
 
@@ -79,6 +86,7 @@
 
 <tr id="user-00000003-0000-4000-8000-000000000003">
 <td><a href="/admin/users/00000003-0000-4000-8000-000000000003">root</a> <span class="badge">admin</span></td>
+<td>Local</td>
 <td>Active</td>
 <td>1</td>
 <td>3</td>
@@ -106,6 +114,7 @@
 </form>
 </section>
 
+
 </main>
 </body>
 </html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/users_invite_link.html b/crates/server/tests/snapshots/users_invite_link.html
index d7f61c7e73a242dc0f2bd1352ea09da83ebbdc1b..11fa5d6d9fef3527ec38b3c641f2cfccb9e43fce 100644
--- a/crates/server/tests/snapshots/users_invite_link.html
+++ b/crates/server/tests/snapshots/users_invite_link.html
@@ -15,6 +15,7 @@
 <a href="/admin/users" class="active">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
@@ -40,19 +41,22 @@
 
 <section>
 <table>
-<thead><tr><th>Username</th><th>Status</th><th>Devices</th><th>Vaults</th><th>Created</th><th>Actions</th></tr></thead>
+<thead><tr><th>Username</th><th>Source</th><th>Status</th><th>Devices</th><th>Vaults</th><th>Created</th><th>Actions</th></tr></thead>
 <tbody>
 
 <tr id="user-00000001-0000-4000-8000-000000000001">
 <td><a href="/admin/users/00000001-0000-4000-8000-000000000001">ada</a></td>
+<td>Local</td>
 <td>Invite pending</td>
 <td>0</td>
 <td>0</td>
 <td>2023-11-14 22:13 UTC</td>
 <td class="actions">
 
+
 <form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/invite" data-confirm="Clear ada&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Re-issue invite</button></form>
 
+
 <form method="post" action="/admin/users/00000001-0000-4000-8000-000000000001/disable" data-confirm="Disable ada? Their devices stop syncing at once."><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Disable</button></form>
 
 
@@ -66,14 +70,17 @@
 
 <tr id="user-00000002-0000-4000-8000-000000000002">
 <td><a href="/admin/users/00000002-0000-4000-8000-000000000002">bob&#34;&#60;script&#62;&#39;</a></td>
+<td>Local</td>
 <td>Disabled</td>
 <td>2</td>
 <td>1</td>
 <td>2023-11-15 08:00 UTC</td>
 <td class="actions">
 
+
 <form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/invite" data-confirm="Clear bob&#34;&#60;script&#62;&#39;&#39;s password and authenticator, sign out their devices and make a new invite link?"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Re-issue invite</button></form>
 
+
 <form method="post" action="/admin/users/00000002-0000-4000-8000-000000000002/enable"><input type="hidden" name="csrf" value="csrf-token-for-snapshots"><button class="small secondary" type="submit">Enable</button></form>
 
 
@@ -87,6 +94,7 @@
 
 <tr id="user-00000003-0000-4000-8000-000000000003">
 <td><a href="/admin/users/00000003-0000-4000-8000-000000000003">root</a> <span class="badge">admin</span></td>
+<td>Local</td>
 <td>Active</td>
 <td>1</td>
 <td>3</td>
@@ -114,6 +122,7 @@
 </form>
 </section>
 
+
 </main>
 </body>
 </html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/vault.html b/crates/server/tests/snapshots/vault.html
index 0917f2237a99e637cf6589cf56b08101ebd3d70e..928fb1cc3cf442d147c2ca97bb08032b9129a2aa 100644
--- a/crates/server/tests/snapshots/vault.html
+++ b/crates/server/tests/snapshots/vault.html
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults" class="active">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
@@ -96,6 +97,12 @@
 </tbody>
 </table>
 
+</section>
+<section>
+<h2>Group rules</h2>
+
+<p class="muted">No group rules.</p>
+
 </section>
 
 </main>
diff --git a/crates/server/tests/snapshots/vault_rotation_pending.html b/crates/server/tests/snapshots/vault_rotation_pending.html
index 504f4704873082f4ea349b4112eb51932447388d..ece699e575ab1a6973e99e82f9a0ad0b5a3ac3db 100644
--- a/crates/server/tests/snapshots/vault_rotation_pending.html
+++ b/crates/server/tests/snapshots/vault_rotation_pending.html
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults" class="active">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
@@ -93,6 +94,12 @@
 </tbody>
 </table>
 
+</section>
+<section>
+<h2>Group rules</h2>
+
+<p class="muted">No group rules.</p>
+
 </section>
 
 </main>
diff --git a/crates/server/tests/snapshots/vault_rules.html b/crates/server/tests/snapshots/vault_rules.html
new file mode 100644
index 0000000000000000000000000000000000000000..e2a4fce3d436f55cf5463b9dfd221280d844db6d
--- /dev/null
+++ b/crates/server/tests/snapshots/vault_rules.html
@@ -0,0 +1,140 @@
+<!doctype html>
+<html lang="en">
+<head>
+<meta charset="utf-8">
+<meta name="viewport" content="width=device-width, initial-scale=1">
+<meta name="referrer" content="no-referrer">
+<title>Vault 00000006 · Halo admin</title>
+<link rel="stylesheet" href="/admin/static/admin.css?v=440cf4734a43f1d9">
+<script src="/admin/static/admin.js?v=6fce5d9571c56906" defer></script>
+</head>
+<body>
+<header>
+<span class="brand">Halo admin</span>
+<nav>
+<a href="/admin/users">Users</a>
+<a href="/admin/devices">Devices</a>
+<a href="/admin/vaults" class="active">Vaults</a>
+<a href="/admin/rules">Group rules</a>
+<a href="/admin/ldap">Directory</a>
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
+<dd>6 entries</dd>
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
+<td>dana<br><span class="muted">via halo-ops</span></td>
+<td>Editor</td>
+<td>All</td>
+<td>2023-11-14 22:13 UTC</td>
+<td class="actions">
+
+<form method="post" action="/admin/vaults/00000006-0000-4000-8000-000000000006/members/00000002-0000-4000-8000-000000000002/remove" data-confirm="Remove dana from vault 00000006? They lose access at once and the vault's keys must be rotated.">
+<input type="hidden" name="csrf" value="csrf-token-for-snapshots">
+<button class="small danger" type="submit">Remove</button>
+</form>
+
+</td>
+</tr>
+
+<tr id="member-00000003-0000-4000-8000-000000000003">
+<td>eli<br><span class="muted">via halo-ops, halo-&#60;b&#62;</span></td>
+<td>Viewer</td>
+<td>None</td>
+<td>2023-11-14 22:13 UTC</td>
+<td class="actions">
+
+<form method="post" action="/admin/vaults/00000006-0000-4000-8000-000000000006/members/00000003-0000-4000-8000-000000000003/remove" data-confirm="Remove eli from vault 00000006? They lose access at once and the vault's keys must be rotated.">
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
+<section>
+<h2>Group rules</h2>
+
+<table>
+<thead><tr><th>Group</th><th>Role</th><th>Scope</th><th>Matching users</th><th>Members via the rule</th></tr></thead>
+<tbody>
+
+<tr id="rule-00000001-0000-4000-8000-000000000001">
+<td>halo-ops<br><code>cn=halo-ops,ou=groups,dc=halo,dc=test</code></td>
+<td>Editor</td>
+<td>All</td>
+<td>3</td>
+<td>dana, eli</td>
+</tr>
+
+<tr id="rule-00000002-0000-4000-8000-000000000002">
+<td>halo-&#60;b&#62;<br><code>cn=halo-&#60;b&#62;,ou=groups,dc=halo,dc=test</code></td>
+<td>Viewer</td>
+<td>2 credentials</td>
+<td>3</td>
+<td>dana, eli</td>
+</tr>
+
+<tr id="rule-00000003-0000-4000-8000-000000000003">
+<td>old-group<br><code>cn=old-group,ou=groups,dc=halo,dc=test</code></td>
+<td>Viewer</td>
+<td>None</td>
+<td>3</td>
+<td><span class="muted">Removed by an admin, waiting for a Manager</span></td>
+</tr>
+
+</tbody>
+</table>
+<p class="muted"><a href="/admin/rules">All group rules</a></p>
+
+</section>
+
+</main>
+</body>
+</html>
\ No newline at end of file
diff --git a/crates/server/tests/snapshots/vaults.html b/crates/server/tests/snapshots/vaults.html
index 485d3769096e697bf7b393f3327af217297fff37..d52882b42ff925dccfbb7fc7fa6de836e226de02 100644
--- a/crates/server/tests/snapshots/vaults.html
+++ b/crates/server/tests/snapshots/vaults.html
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults" class="active">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
diff --git a/crates/server/tests/snapshots/vaults_empty.html b/crates/server/tests/snapshots/vaults_empty.html
index 37d92f0fce27f161468146dffd167b80ccd18997..7bf6ba089803b5a1d75c6edb5f41371b21fc2b5b 100644
--- a/crates/server/tests/snapshots/vaults_empty.html
+++ b/crates/server/tests/snapshots/vaults_empty.html
@@ -15,6 +15,7 @@
 <a href="/admin/users">Users</a>
 <a href="/admin/devices">Devices</a>
 <a href="/admin/vaults" class="active">Vaults</a>
+<a href="/admin/rules">Group rules</a>
 <a href="/admin/ldap">Directory</a>
 <a href="/admin/settings">Server settings</a>
 </nav>
diff --git a/crates/server/tests/web_directory_users.rs b/crates/server/tests/web_directory_users.rs
new file mode 100644
index 0000000000000000000000000000000000000000..e02725c6e9ba3dbff851d19e6cff19c3eed36038
--- /dev/null
+++ b/crates/server/tests/web_directory_users.rs
@@ -0,0 +1,598 @@
+//! Web admin: directory users (the Users page, Add directory user, Reset
+//! TOTP, admin flags), the Group rules page and the vault page's "via
+//! group" and rules, against the in-process server and the test directory.
+//!
+//! The directory's `dana` and `eli` are in `halo-ops` (eli through the
+//! nested `ops-inner`).
+
+mod common;
+
+use common::browser::Browser;
+use common::client;
+use common::shared::{grant_keys, Account};
+use halo_ldap_testserver::{
+    Directory as TestDir, LdapTestServer, Profile, SEED_PASSWORD, SERVICE_PASSWORD,
+};
+use halo_server::admin;
+use halo_server::store::{self, DisabledBy};
+use halo_server::testing::TestServer;
+use halo_server_api::{DeviceInfo, SignInRequest, SignInResponse};
+use halo_server_ldap::{Directory, LdapSettings, Preset, Provisioning};
+use halo_vault_log::{EntryBody, Role, Rule, Scope};
+use uuid::Uuid;
+
+struct World {
+    server: TestServer,
+    dir: TestDir,
+    _ldap: LdapTestServer,
+    browser: Browser,
+    csrf: String,
+}
+
+fn settings(ldap: &LdapTestServer, dir: &TestDir, provisioning: Provisioning) -> LdapSettings {
+    let mut s = LdapSettings::preset_defaults(Preset::ActiveDirectory);
+    s.enabled = true;
+    s.urls = vec![ldap.url()];
+    s.allow_unencrypted = true;
+    s.bind_dn = dir.service_dn();
+    s.bind_password = SERVICE_PASSWORD.to_string();
+    s.user_base = format!("ou=people,{}", dir.base_dn());
+    s.group_base = format!("ou=groups,{}", dir.base_dn());
+    s.require_totp = false;
+    s.provisioning = provisioning;
+    s
+}
+
+/// A server with the directory on and a signed-in local admin `root`.
+async fn world(provisioning: Provisioning) -> World {
+    let server = TestServer::start().await;
+    let dir = TestDir::seeded(Profile::ActiveDirectory);
+    let ldap = LdapTestServer::start(dir.clone()).await.unwrap();
+    let s = settings(&ldap, &dir, provisioning);
+    server
+        .state
+        .db()
+        .run(move |conn| store::put_ldap_settings(conn, &s))
+        .await
+        .unwrap();
+    server.state.reload_directory().await.unwrap();
+    let root = server.add_admin("root", "password-1").await;
+    let mut browser = Browser::new(&server);
+    browser.sign_in(&server, &root).await;
+    let csrf = browser.csrf("/admin/users").await;
+    World {
+        server,
+        dir,
+        _ldap: ldap,
+        browser,
+        csrf,
+    }
+}
+
+impl World {
+    /// POSTs a form with the CSRF token and follows the redirect.
+    async fn submit(&mut self, path: &str, fields: &[(&str, &str)]) -> common::browser::Page {
+        let mut all = vec![("csrf", self.csrf.as_str())];
+        all.extend_from_slice(fields);
+        self.browser.submit(path, &all).await
+    }
+
+    async fn user(&self, name: &str) -> store::User {
+        let name = name.to_string();
+        self.server
+            .state
+            .db()
+            .run(move |conn| {
+                Ok::<_, halo_server::StoreError>(
+                    store::list_users(conn)?
+                        .into_iter()
+                        .find(|u| u.username == name)
+                        .unwrap(),
+                )
+            })
+            .await
+            .unwrap()
+    }
+
+    fn group(&self, name: &str) -> String {
+        format!("cn={name},ou=groups,{}", self.dir.base_dn())
+    }
+
+    /// A directory user signs in (creating the account with automatic
+    /// provisioning).
+    async fn sign_in_directory(&self, name: &str, keys: bool) -> Account {
+        let resp = client()
+            .post(self.server.api("/auth/signin"))
+            .json(&SignInRequest {
+                username: name.into(),
+                password: SEED_PASSWORD.into(),
+                totp: String::new(),
+                device: DeviceInfo {
+                    name: "Test Mac".into(),
+                    platform: "macOS".into(),
+                },
+            })
+            .send()
+            .await
+            .unwrap();
+        assert_eq!(resp.status(), 200, "{name}: {:?}", resp.text().await);
+        let session: SignInResponse = resp.json().await.unwrap();
+        Account::adopt(&self.server, name, session, keys).await
+    }
+}
+
+#[tokio::test]
+async fn the_users_page_shows_the_source_and_directory_badges() {
+    let mut w = world(Provisioning::Automatic).await;
+    let dana = w.sign_in_directory("dana", false).await;
+    let eli = w.sign_in_directory("eli", false).await;
+    let fay = w.sign_in_directory("fay", false).await;
+    w.server.add_user("ada", "password-1").await;
+    w.server
+        .state
+        .db()
+        .run(move |conn| {
+            store::set_user_disabled(conn, eli.id(), true, DisabledBy::Directory)?;
+            conn.execute(
+                "UPDATE users SET directory_state = 'gone' WHERE id = ?1",
+                [fay.id()],
+            )?;
+            conn.execute(
+                "UPDATE users SET is_admin = 1, admin_from_directory = 1 WHERE id = ?1",
+                [dana.id()],
+            )?;
+            Ok::<_, halo_server::StoreError>(())
+        })
+        .await
+        .unwrap();
+    let page = w.browser.get("/admin/users").await;
+    page.assert_status(200)
+        .assert_contains("<th>Source</th>")
+        .assert_contains("<td>LDAP</td>")
+        .assert_contains("<td>Local</td>")
+        .assert_contains("Admin from directory")
+        .assert_contains("Disabled by directory")
+        .assert_contains("Gone from directory")
+        .assert_contains("/reset-totp");
+    // A directory row has no invite action; the local one does.
+    let dana_row = page
+        .body
+        .split("id=\"user-")
+        .find(|r| r.contains(">dana<"))
+        .unwrap();
+    assert!(!dana_row.contains("/invite"));
+    assert!(dana_row.contains("Make admin by hand"));
+    assert!(page.body.contains("Re-issue invite"), "ada is local");
+}
+
+#[tokio::test]
+async fn adding_a_directory_user_searches_and_creates_a_linked_user() {
+    let mut w = world(Provisioning::AdminAdded).await;
+    // The form is there; a search lists matches by prefix.
+    let page = w.browser.get("/admin/users").await;
+    page.assert_status(200)
+        .assert_contains("Add a directory user");
+    let page = w.browser.get("/admin/users?q=da").await;
+    page.assert_status(200)
+        .assert_contains("<td>dana</td>")
+        .assert_contains("action=\"/admin/users/directory\"");
+    assert!(!page.body.contains("<td>eli</td>"));
+    let none = w.browser.get("/admin/users?q=zzz").await;
+    none.assert_contains("No directory users start with that.");
+
+    let page = w
+        .submit("/admin/users/directory", &[("username", "dana")])
+        .await;
+    page.assert_contains("Added dana.");
+    let dana = w.user("dana").await;
+    assert_eq!(dana.source, halo_server_api::AccountSource::Ldap);
+    assert!(!dana.disabled);
+    let groups = w
+        .server
+        .state
+        .db()
+        .run(move |conn| store::user_groups(conn, dana.id))
+        .await
+        .unwrap();
+    assert!(groups.iter().any(|g| g.contains("halo-ops")), "{groups:?}");
+
+    // Now the search shows her as added, and adding again is refused.
+    w.browser
+        .get("/admin/users?q=da")
+        .await
+        .assert_contains("Already added");
+    let page = w
+        .submit("/admin/users/directory", &[("username", "dana")])
+        .await;
+    page.assert_contains("class=\"error\"");
+    assert_eq!(
+        admin::list_users(&w.server.state)
+            .await
+            .unwrap()
+            .iter()
+            .filter(|s| s.user.username == "dana")
+            .count(),
+        1
+    );
+
+    // Not in the directory.
+    w.submit("/admin/users/directory", &[("username", "nobody")])
+        .await
+        .assert_contains("No such user in the directory.");
+}
+
+#[tokio::test]
+async fn adding_refuses_a_username_clash() {
+    let mut w = world(Provisioning::AdminAdded).await;
+    w.server.add_user("eli", "password-1").await;
+    w.browser
+        .get("/admin/users?q=el")
+        .await
+        .assert_contains("Username taken");
+    let page = w
+        .submit("/admin/users/directory", &[("username", "eli")])
+        .await;
+    page.assert_contains("class=\"error\"");
+    let eli = w.user("eli").await;
+    assert_eq!(eli.source, halo_server_api::AccountSource::Local);
+}
+
+#[tokio::test]
+async fn adding_is_only_for_admin_added_provisioning_with_the_directory_on() {
+    let mut w = world(Provisioning::Automatic).await;
+    let page = w.browser.get("/admin/users?q=da").await;
+    assert!(!page.body.contains("Add a directory user"));
+    let page = w
+        .submit("/admin/users/directory", &[("username", "dana")])
+        .await;
+    page.assert_contains("class=\"error\"");
+    assert_eq!(
+        admin::list_users(&w.server.state).await.unwrap().len(),
+        1,
+        "only root"
+    );
+
+    // Directory off.
+    w.server.state.set_directory(None);
+    let page = w.browser.get("/admin/users").await;
+    assert!(!page.body.contains("Add a directory user"));
+}
+
+#[tokio::test]
+async fn a_directory_error_is_shown_as_a_message() {
+    let mut w = world(Provisioning::AdminAdded).await;
+    let mut broken = LdapSettings::preset_defaults(Preset::ActiveDirectory);
+    broken.enabled = true;
+    broken.urls = vec!["ldap://127.0.0.1:1".into()];
+    broken.allow_unencrypted = true;
+    broken.bind_dn = w.dir.service_dn();
+    broken.bind_password = SERVICE_PASSWORD.to_string();
+    broken.user_base = format!("ou=people,{}", w.dir.base_dn());
+    broken.provisioning = Provisioning::AdminAdded;
+    w.server
+        .state
+        .set_directory(Some(Directory::new(broken).unwrap()));
+    let page = w.browser.get("/admin/users?q=da").await;
+    page.assert_status(200)
+        .assert_contains("role=\"alert\"")
+        .assert_contains("Can&#39;t reach the directory");
+}
+
+#[tokio::test]
+async fn csrf_is_required_on_every_new_post() {
+    let mut w = world(Provisioning::Automatic).await;
+    let dana = w.sign_in_directory("dana", false).await;
+    let paths = [
+        "/admin/users/directory".to_string(),
+        format!("/admin/users/{}/reset-totp", dana.id()),
+        format!("/admin/rules/{}/{}/delete", Uuid::new_v4(), Uuid::new_v4()),
+    ];
+    for path in paths {
+        let page = w.browser.post(&path, &[("username", "dana")]).await;
+        assert_ne!(page.status, 303, "{path}");
+        assert!(page.status.is_client_error(), "{path}: {}", page.status);
+        let page = w
+            .browser
+            .post(&path, &[("csrf", "wrong"), ("username", "dana")])
+            .await;
+        assert!(page.status.is_client_error(), "{path}: {}", page.status);
+    }
+}
+
+#[tokio::test]
+async fn reset_totp_clears_the_secret_and_signs_the_user_out() {
+    let mut w = world(Provisioning::Automatic).await;
+    let dana = w.sign_in_directory("dana", false).await;
+    let id = dana.id();
+    w.server
+        .state
+        .db()
+        .run(move |conn| store::set_totp_secret(conn, id, &[7u8; 20], Some(5)))
+        .await
+        .unwrap();
+    assert!(w.user("dana").await.has_totp);
+    assert_eq!(dana.get("/vaults").await.status(), 200);
+
+    let page = w
+        .submit(&format!("/admin/users/{id}/reset-totp"), &[])
+        .await;
+    page.assert_contains("Reset dana&#39;s authenticator.");
+    assert!(!w.user("dana").await.has_totp);
+    assert_eq!(dana.get("/vaults").await.status(), 401, "signed out");
+
+    // The user page offers it for directory users.
+    w.browser
+        .get(&format!("/admin/users/{id}"))
+        .await
+        .assert_contains("Reset TOTP")
+        .assert_contains("LDAP");
+}
+
+#[tokio::test]
+async fn reset_totp_is_not_for_yourself_or_local_users() {
+    let mut w = world(Provisioning::Automatic).await;
+    let root = w.user("root").await;
+    let page = w
+        .submit(&format!("/admin/users/{}/reset-totp", root.id), &[])
+        .await;
+    page.assert_contains("You can&#39;t do that to your own account here");
+    let ada = w.server.add_user("ada", "password-1").await;
+    let ada = w.user(&ada.username).await;
+    let page = w
+        .submit(&format!("/admin/users/{}/reset-totp", ada.id), &[])
+        .await;
+    page.assert_contains("class=\"error\"");
+}
+
+#[tokio::test]
+async fn making_a_directory_admin_admin_by_hand_clears_admin_from_directory() {
+    let mut w = world(Provisioning::Automatic).await;
+    let dana = w.sign_in_directory("dana", false).await;
+    let id = dana.id();
+    w.server
+        .state
+        .db()
+        .run(move |conn| {
+            conn.execute(
+                "UPDATE users SET is_admin = 1, admin_from_directory = 1 WHERE id = ?1",
+                [id],
+            )?;
+            Ok::<_, halo_server::StoreError>(())
+        })
+        .await
+        .unwrap();
+    assert!(w.user("dana").await.admin_from_directory);
+    w.browser
+        .get(&format!("/admin/users/{id}"))
+        .await
+        .assert_contains("Admin from directory")
+        .assert_contains("Make admin by hand");
+
+    w.submit(&format!("/admin/users/{id}/make-admin"), &[])
+        .await;
+    let dana = w.user("dana").await;
+    assert!(dana.is_admin);
+    assert!(!dana.admin_from_directory);
+
+    // Remove admin works; the last-admin rule still holds.
+    w.submit(&format!("/admin/users/{id}/remove-admin"), &[])
+        .await;
+    assert!(!w.user("dana").await.is_admin);
+    let root = w.user("root").await;
+    let page = w
+        .submit(&format!("/admin/users/{}/remove-admin", root.id), &[])
+        .await;
+    page.assert_contains("class=\"error\"");
+    assert!(w.user("root").await.is_admin);
+}
+
+#[tokio::test]
+async fn an_admins_disable_of_a_directory_user_is_recorded_as_the_admins() {
+    let mut w = world(Provisioning::Automatic).await;
+    let dana = w.sign_in_directory("dana", false).await;
+    let id = dana.id();
+    w.submit(&format!("/admin/users/{id}/disable"), &[]).await;
+    let user = w.user("dana").await;
+    assert!(user.disabled);
+    assert_eq!(user.disabled_by, Some(DisabledBy::Admin));
+    w.submit(&format!("/admin/users/{id}/enable"), &[]).await;
+    assert!(!w.user("dana").await.disabled);
+}
+
+// ---- Group rules
+
+struct Vault {
+    ada: Account,
+    id: Uuid,
+}
+
+async fn vault_with_rule(w: &World, rule_n: u128, group: &str, role: Role, scope: Scope) -> Vault {
+    let ada = Account::new(&w.server, "ada").await;
+    let id = Uuid::new_v4();
+    ada.create_vault(&w.server, id).await;
+    let rule = Rule {
+        id: Uuid::from_u128(rule_n),
+        group_dn: w.group(group),
+        group_name: group.into(),
+        role,
+        scope,
+    };
+    ada.append_ok(id, EntryBody::RuleAdd { rule }, None).await;
+    Vault { ada, id }
+}
+
+async fn fulfil(v: &Vault, user: &Account, role: Role, rule_n: u128) {
+    let mut body = v.ada.add_body(v.id, user, role, Scope::All);
+    if let EntryBody::Add { via_rules, .. } = &mut body {
+        *via_rules = vec![Uuid::from_u128(rule_n)];
+    }
+    let resp = v
+        .ada
+        .append(v.id, body, Some(grant_keys(user.id(), true, &[])))
+        .await;
+    assert_eq!(resp.status(), 200);
+}
+
+#[tokio::test]
+async fn the_rules_page_lists_rules_and_the_vault_page_shows_via_groups() {
+    let mut w = world(Provisioning::Automatic).await;
+    let dana = w.sign_in_directory("dana", true).await;
+    let _eli = w.sign_in_directory("eli", true).await;
+    let v = vault_with_rule(&w, 1, "halo-ops", Role::Editor, Scope::All).await;
+    fulfil(&v, &dana, Role::Editor, 1).await;
+    let short = &v.id.to_string()[..8];
+
+    let page = w.browser.get("/admin/rules").await;
+    page.assert_status(200)
+        .assert_contains(">Group rules</a>")
+        .assert_contains(short)
+        .assert_contains("<td>ada</td>")
+        .assert_contains("<td>halo-ops<br>")
+        .assert_contains("ou=groups")
+        .assert_contains("<td>Editor</td>")
+        .assert_contains("<td>All</td>")
+        .assert_contains("<td>2</td>")
+        .assert_contains("<td>dana</td>")
+        .assert_contains("/delete");
+    assert!(page.headers.get("cache-control").is_some());
+
+    let page = w.browser.get(&format!("/admin/vaults/{}", v.id)).await;
+    page.assert_status(200)
+        .assert_contains("via halo-ops")
+        .assert_contains("<h2>Group rules</h2>");
+    // Ada is a manual member: no "via" under her name.
+    let ada_row = page
+        .body
+        .split("id=\"member-")
+        .find(|r| r.contains(">ada"))
+        .unwrap();
+    assert!(!ada_row.contains("via "));
+}
+
+#[tokio::test]
+async fn deleting_a_rule_cuts_off_its_members_and_marks_it_removed() {
+    let mut w = world(Provisioning::Automatic).await;
+    let dana = w.sign_in_directory("dana", true).await;
+    let v = vault_with_rule(&w, 1, "halo-ops", Role::Editor, Scope::All).await;
+    fulfil(&v, &dana, Role::Editor, 1).await;
+    assert_eq!(dana.vaults().await.vaults.len(), 1);
+
+    let path = format!("/admin/rules/{}/{}/delete", v.id, Uuid::from_u128(1));
+    let page = w.submit(&path, &[]).await;
+    page.assert_status(200)
+        .assert_contains("Deleted the rule in vault")
+        .assert_contains("Removed by an admin, waiting for a Manager");
+    assert!(!page.body.contains("/delete\""), "no more Delete button");
+    assert_eq!(dana.vaults().await.vaults.len(), 0, "cut off at once");
+    assert!(v.ada.members(v.id).await.rotation_due);
+
+    let page = w.browser.get(&format!("/admin/vaults/{}", v.id)).await;
+    page.assert_contains("Removed by an admin, waiting for a Manager");
+
+    // Again, and for nothing at all: a message, not a failure.
+    let page = w.submit(&path, &[]).await;
+    page.assert_contains("no such rule, or it was already deleted");
+    let page = w
+        .submit(&format!("/admin/rules/{}/not-an-id/delete", v.id), &[])
+        .await;
+    page.assert_contains("class=\"error\"");
+}
+
+#[tokio::test]
+async fn the_rules_page_is_empty_without_rules_and_needs_a_session() {
+    let mut w = world(Provisioning::Automatic).await;
+    w.browser
+        .get("/admin/rules")
+        .await
+        .assert_status(200)
+        .assert_contains("No group rules.");
+    let mut anon = Browser::new(&w.server);
+    assert_ne!(anon.get("/admin/rules").await.status, 200);
+}
+
+// ---- The directory's admin group is authoritative
+
+#[tokio::test]
+async fn a_directory_admin_cant_be_demoted_until_made_admin_by_hand() {
+    let mut w = world(Provisioning::Automatic).await;
+    let admin_group = w.group("halo-admins");
+    let mut s = store_settings(&w).await;
+    s.admin_group = Some(admin_group.clone());
+    w.server
+        .state
+        .db()
+        .run(move |conn| store::put_ldap_settings(conn, &s))
+        .await
+        .unwrap();
+    w.server.state.reload_directory().await.unwrap();
+    w.sign_in_directory("dana", false).await;
+    let dana_dn = w.dir.user("dana").unwrap().dn;
+    w.dir.add_member("halo-admins", &dana_dn);
+    sync(&w).await;
+    let dana = w.user("dana").await;
+    assert!(dana.is_admin && dana.admin_from_directory);
+
+    // The pages say so and offer no Remove admin for her.
+    let page = w.browser.get("/admin/users").await;
+    let row = page
+        .body
+        .split("id=\"user-")
+        .find(|r| r.contains(">dana<"))
+        .unwrap();
+    assert!(!row.contains("/remove-admin"));
+    assert!(row.contains("Admin from cn=halo-admins"));
+    assert!(row.contains("remove them from that group to remove admin"));
+    let page = w.browser.get(&format!("/admin/users/{}", dana.id)).await;
+    assert!(!page.body.contains("/remove-admin"));
+    page.assert_contains("remove them from that group to remove admin");
+
+    // Server side too.
+    let page = w
+        .submit(&format!("/admin/users/{}/remove-admin", dana.id), &[])
+        .await;
+    page.assert_contains("remove them from that group to remove admin");
+    assert!(w.user("dana").await.is_admin);
+    assert!(admin::set_admin(&w.server.state, dana.id, false)
+        .await
+        .is_err());
+
+    // By hand: the directory stops managing it.
+    w.submit(&format!("/admin/users/{}/make-admin", dana.id), &[])
+        .await;
+    assert!(!w.user("dana").await.admin_from_directory);
+    w.dir.remove_member("halo-admins", &dana_dn);
+    sync(&w).await;
+    assert!(
+        w.user("dana").await.is_admin,
+        "leaving the group keeps admin"
+    );
+    w.submit(&format!("/admin/users/{}/remove-admin", dana.id), &[])
+        .await;
+    assert!(!w.user("dana").await.is_admin);
+}
+
+async fn store_settings(w: &World) -> LdapSettings {
+    w.server
+        .state
+        .db()
+        .run(|conn| store::get_ldap_settings(conn))
+        .await
+        .unwrap()
+        .unwrap()
+}
+
+async fn sync(w: &World) {
+    halo_server::directory_sync::run_once(&w.server.state, false)
+        .await
+        .unwrap();
+}
+
+#[tokio::test]
+async fn the_search_prefix_is_capped_at_64_characters() {
+    let mut w = world(Provisioning::AdminAdded).await;
+    let long = "d".repeat(100);
+    let page = w.browser.get(&format!("/admin/users?q={long}")).await;
+    page.assert_status(200);
+    assert!(page.body.contains(&format!("value=\"{}\"", "d".repeat(64))));
+    assert!(!page.body.contains(&"d".repeat(65)));
+}
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
feat(server): show directory users and group rules in the web admin

Users page: Source column, directory badges, Reset TOTP, Make admin by
hand, and Add directory user (search + add, AdminAdded provisioning only).
New Group rules page with admin Delete; the vault page shows "via group"
and the vault's rules.

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````

### Task 9: feat(server-testserver): serve a directory beside the test server

**Draft commit:** `99291aa` (the tree this task must reproduce outside `docs/`).

**Files:**
- Modify `Cargo.lock`
- Modify `crates/server-testserver/Cargo.toml`
- Modify `crates/server-testserver/src/bin/test-halo-server.rs`
- Modify `crates/server-testserver/src/lib.rs`
- Modify `crates/server-testserver/tests/sign_in.rs`
- Modify `crates/server/src/store/directory.rs`
- Modify `crates/server/src/store/mod.rs`

**Interfaces:**
- `TestHaloServer` starts an AD-profile `LdapTestServer` with StartTLS and stores enabled settings (required group `halo-users`, admin group `halo-admins`, automatic provisioning, Require TOTP on). `DIRECTORY_USERNAMES` (`dana`, `eli`, `fay`), `DIRECTORY_PASSWORD` (`directory-pass`), `ldap_url()`; `store::pending_enrolment_secret`.
- Code port: a connection that sends a username line within 1 s gets that user's next code (`ERR unknown user`, `ERR no secret for <name>`); one that sends nothing gets the old answer.

**Tests:** `dana` enrols with a code from the port and signs in again; the existing code-port tests unchanged.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 59ffb8f53248f8e5f3cdd98e655dcd6567f3e228..866b5e6ade59c1bd929ce6f5e7329088aa42c5c2 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1891,11 +1891,14 @@ name = "halo-server-testserver"
 version = "0.1.0"
 dependencies = [
  "halo-core-vault",
+ "halo-ldap-testserver",
  "halo-server",
  "halo-server-api",
  "halo-server-auth",
+ "halo-server-ldap",
  "halo-sync-http",
  "reqwest",
+ "serde_json",
  "tempfile",
  "tokio",
 ]
diff --git a/crates/server-testserver/Cargo.toml b/crates/server-testserver/Cargo.toml
index 52c1935d7a6714060f3b6aba653fc2d20c21abf2..02b9cdbc7854031cc7306b552c6df23aaaefdc93 100644
--- a/crates/server-testserver/Cargo.toml
+++ b/crates/server-testserver/Cargo.toml
@@ -12,11 +12,14 @@ halo-core-vault.workspace = true
 halo-server-auth.workspace = true
 tokio = { workspace = true, features = ["signal"] }
 tempfile.workspace = true
+halo-ldap-testserver.workspace = true
+halo-server-ldap.workspace = true
 
 [dev-dependencies]
 halo-sync-http.workspace = true
 halo-server-api.workspace = true
 reqwest.workspace = true
+serde_json.workspace = true
 
 [[bin]]
 name = "test-halo-server"
diff --git a/crates/server-testserver/src/bin/test-halo-server.rs b/crates/server-testserver/src/bin/test-halo-server.rs
index 4db8b54c181e060e0f30b008e777acf5bb75e443..230f6efa6dee3ba41c9d4744b8fcc82eb5669004 100644
--- a/crates/server-testserver/src/bin/test-halo-server.rs
+++ b/crates/server-testserver/src/bin/test-halo-server.rs
@@ -7,6 +7,9 @@
 //! code unused for all three users (waiting up to 30 s for the next one).
 //! Read it for every sign-in.
 //! TOTP secret (base32): JBQWY3ZAORSXG5BAKRHVIUBANNSXSIJB.
+//! A directory (LDAP, StartTLS) runs beside it: users `dana`, `eli`, `fay`,
+//! password `directory-pass`, TOTP required (enrol on first sign-in). Send a
+//! username line (`dana`) to the code port for that user's code.
 
 use halo_server_testserver::{TestHaloServer, DEFAULT_PORT};
 
@@ -43,5 +46,12 @@ async fn main() {
         "test-halo-server listening on {}, codes on {}",
         server.api, server.codes
     );
+    println!(
+        "directory (StartTLS, Active Directory profile): {}",
+        server.ldap_url()
+    );
+    println!(
+        "directory users dana, eli, fay, password directory-pass (code port: send the username)"
+    );
     let _ = tokio::signal::ctrl_c().await;
 }
diff --git a/crates/server-testserver/src/lib.rs b/crates/server-testserver/src/lib.rs
index 1bfa11d6d030fd1b1798d9aa07ded0122ba129a0..66309b6af519734afb89a6710bdc7e351c7d8d89 100644
--- a/crates/server-testserver/src/lib.rs
+++ b/crates/server-testserver/src/lib.rs
@@ -25,6 +25,44 @@
 //! which user will use it. **Read the port again for every sign-in** (and every
 //! password change). Computing codes from the secret (RFC 6238, HMAC-SHA1,
 //! 30-second steps, 6 digits) works too, with the same once-per-step rule per user.
+//!
+//! # Directory
+//!
+//! Beside the Halo server runs an in-process LDAP test server
+//! (`halo-ldap-testserver`: Active Directory profile, seeded, StartTLS with a
+//! throwaway CA) for the life of [`TestHaloServer`], at [`TestHaloServer::ldap_url`]
+//! (`ldap://localhost:<port>`). The server's LDAP settings are stored and
+//! loaded before it serves: Active Directory preset, that URL, the CA
+//! certificate, the service account, user base `ou=people,dc=halo,dc=test`,
+//! group base `ou=groups,dc=halo,dc=test`, required group `halo-users`, admin
+//! group `halo-admins`, automatic provisioning, Require TOTP on, enabled. The
+//! directory users are [`DIRECTORY_USERNAMES`] (`dana`, `eli`, `fay`), all with
+//! password [`DIRECTORY_PASSWORD`] (`directory-pass`); `fay` is an admin there.
+//! `HALO_LDAP_BIND_PASSWORD` would override the service password the server
+//! binds with, so [`TestHaloServer::start`] fails when it is set (unset it); the
+//! library never changes the environment. No background directory sync runs (the scheduler belongs to the production
+//! `serve::run`, which the test server doesn't use).
+//!
+//! A directory user has no TOTP secret until the first sign-in, which answers
+//! `totp_enrolment_required` with a random secret. The UI test can't read the
+//! QR code, so the code port has an optional second protocol:
+//!
+//! * A client that sends nothing (the connection stays quiet for 1 s)
+//!   gets today's answer: a code unused for all of the three local users.
+//! * A client that sends one line, a username (`dana\n`), gets a six-digit
+//!   code and a newline for that user: from the user's stored secret if the
+//!   user has enrolled, otherwise from the secret of the user's pending
+//!   enrolment (the one the last `totp_enrolment_required` answer carried).
+//!   The code is for the first step later than the last one that user used,
+//!   waiting for it if needed (up to 30 s). A user with neither gets
+//!   `ERR no secret for <name>\n`; a name that isn't a known user gets
+//!   `ERR unknown user\n`. Names match without regard to case. A name
+//!   without a newline counts once the connection has been quiet for 1 s.
+//!
+//! So an enrolment is: sign in (answer `totp_enrolment_required`), connect to
+//! the code port and send `dana\n`, then `POST /auth/signin/enrol` with the
+//! code. Later sign-ins send `dana\n` again and use the new code (a code works
+//! once, and the enrolment's code counts as used).
 #![forbid(unsafe_code)]
 
 use std::net::SocketAddr;
@@ -32,10 +70,12 @@ use std::sync::Arc;
 use std::time::{Duration, SystemTime, UNIX_EPOCH};
 
 use halo_core_vault::{create_user_keys, KdfParams};
+use halo_ldap_testserver::{Directory, LdapTestServer, Profile, TestCa, SERVICE_PASSWORD};
 use halo_server::state::ServerParts;
 use halo_server::{api, serve, store, AppState, Config, DataDir, Db, SystemClock};
 use halo_server_auth::{totp_at, PasswordParams, TotpSecret, TOTP_STEP_SECS};
-use tokio::io::AsyncWriteExt;
+use halo_server_ldap::{LdapSettings, Preset, Provisioning};
+use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
 use tokio::net::TcpListener;
 use tokio::task::JoinHandle;
 
@@ -47,6 +87,10 @@ pub const BEA: &str = "bea";
 pub const CY: &str = "cy";
 /// All seeded users, `ada` first.
 pub const USERNAMES: [&str; 3] = [USERNAME, BEA, CY];
+/// The directory users (`dana`, `eli`, `fay`).
+pub const DIRECTORY_USERNAMES: [&str; 3] = ["dana", "eli", "fay"];
+/// The password of every directory user.
+pub const DIRECTORY_PASSWORD: &str = halo_ldap_testserver::SEED_PASSWORD;
 /// The passphrase that opens the wrapped key pair of [`BEA`] and [`CY`].
 pub const PASSPHRASE: &str = "halo-test-passphrase";
 /// The password of every seeded user.
@@ -81,10 +125,23 @@ fn now_secs() -> u64 {
 
 fn code_at(step: u64) -> String {
     let secret = TotpSecret::from_base32(TOTP_SECRET_BASE32).map(|s| s.as_bytes().to_vec());
-    format!(
-        "{:06}",
-        totp_at(&secret.unwrap_or_default(), step * TOTP_STEP_SECS)
-    )
+    code_with(&secret.unwrap_or_default(), step)
+}
+
+fn code_with(secret: &[u8], step: u64) -> String {
+    format!("{:06}", totp_at(secret, step * TOTP_STEP_SECS))
+}
+
+/// The step to use: the current one, or, when that isn't later than the last
+/// used one, the one after it, after waiting for it.
+async fn unused_step(last: Option<u64>) -> u64 {
+    let mut step = now_secs() / TOTP_STEP_SECS;
+    if let Some(used) = last.filter(|used| step <= *used) {
+        step = used + 1;
+        let wait = (step * TOTP_STEP_SECS).saturating_sub(now_secs());
+        tokio::time::sleep(Duration::from_secs(wait)).await;
+    }
+    step
 }
 
 /// A code that is unused for every seeded user: the current step's, or, when
@@ -104,13 +161,62 @@ pub async fn next_code(state: &AppState) -> String {
         .await
         .ok()
         .flatten();
-    let mut step = now_secs() / TOTP_STEP_SECS;
-    if let Some(used) = last.filter(|used| step <= *used) {
-        step = used + 1;
-        let wait = (step * TOTP_STEP_SECS).saturating_sub(now_secs());
-        tokio::time::sleep(Duration::from_secs(wait)).await;
+    code_at(unused_step(last).await)
+}
+
+/// A user's TOTP secret and the last step they used.
+type Secret = (Vec<u8>, Option<u64>);
+
+/// A code for one user's own secret (stored, else pending enrolment), unused
+/// by that user; `Err` is the text after `ERR `. Names match without regard
+/// to case, as at sign-in (the username column is `COLLATE NOCASE`).
+pub async fn next_code_for(state: &AppState, name: &str) -> Result<String, String> {
+    let name = name.trim().to_owned();
+    let name_for_error = name.clone();
+    let now = state.now();
+    let found = state
+        .db()
+        .run(
+            move |conn| -> Result<Result<Secret, bool>, halo_server::StoreError> {
+                let Some(user) = store::user_secrets_by_name(conn, &name)? else {
+                    return Ok(Err(false));
+                };
+                if let Some(secret) = user.totp_secret {
+                    return Ok(Ok((secret, user.totp_last_step)));
+                }
+                let pending = store::pending_enrolment_secret(conn, user.user.id, now)?;
+                Ok(pending.map(|secret| (secret, None)).ok_or(true))
+            },
+        )
+        .await
+        .map_err(|e| e.to_string())?;
+    match found {
+        Ok((secret, last)) => Ok(code_with(&secret, unused_step(last).await)),
+        Err(false) => Err("unknown user".to_owned()),
+        Err(true) => Err(format!("no secret for {}", name_for_error)),
     }
-    code_at(step)
+}
+
+/// Serves one code-port connection (see the crate doc).
+async fn answer(state: AppState, stream: tokio::net::TcpStream) {
+    // Read what the client sends for up to a second. Partial data at the end
+    // of the wait (no newline yet) is taken as the name; a client that sent
+    // nothing gets the answer for the local users.
+    let mut reader = BufReader::new(stream);
+    let mut line = Vec::new();
+    let _ = tokio::time::timeout(Duration::from_secs(1), reader.read_until(b'\n', &mut line)).await;
+    let text = String::from_utf8_lossy(&line);
+    let name = Some(text.trim().to_owned()).filter(|l| !l.is_empty());
+    let reply = match name {
+        None => next_code(&state).await,
+        Some(name) => match next_code_for(&state, &name).await {
+            Ok(code) => code,
+            Err(e) => format!("ERR {e}"),
+        },
+    };
+    let mut stream = reader.into_inner();
+    let _ = stream.write_all(format!("{reply}\n").as_bytes()).await;
+    let _ = stream.shutdown().await;
 }
 
 /// A running test server. Dropping it stops both ports and deletes its data.
@@ -118,6 +224,7 @@ pub struct TestHaloServer {
     pub api: SocketAddr,
     pub codes: SocketAddr,
     pub state: AppState,
+    ldap: LdapTestServer,
     tasks: Vec<JoinHandle<()>>,
     _dir: tempfile::TempDir,
 }
@@ -156,6 +263,14 @@ impl TestHaloServer {
         })
         .map_err(|e| fail("server state")(e.to_string()))?;
         seed(&state).await?;
+        if std::env::var("HALO_LDAP_BIND_PASSWORD").is_ok_and(|p| !p.is_empty()) {
+            return Err(StartError(
+                "HALO_LDAP_BIND_PASSWORD is set and would override the test directory's \
+                 service password: unset it"
+                    .into(),
+            ));
+        }
+        let ldap = start_directory(&state).await?;
 
         let app = api::app(state.clone());
         let server = tokio::spawn(async move {
@@ -163,24 +278,25 @@ impl TestHaloServer {
         });
         let code_state = state.clone();
         let code_task = tokio::spawn(async move {
-            while let Ok((mut stream, _)) = codes.accept().await {
-                let state = code_state.clone();
-                tokio::spawn(async move {
-                    let code = next_code(&state).await;
-                    let _ = stream.write_all(format!("{code}\n").as_bytes()).await;
-                    let _ = stream.shutdown().await;
-                });
+            while let Ok((stream, _)) = codes.accept().await {
+                tokio::spawn(answer(code_state.clone(), stream));
             }
         });
         Ok(TestHaloServer {
             api: api_addr,
             codes: codes_addr,
             state,
+            ldap,
             tasks: vec![server, code_task],
             _dir: dir,
         })
     }
 
+    /// The directory's URL (`ldap://localhost:<port>`, StartTLS).
+    pub fn ldap_url(&self) -> String {
+        self.ldap.url()
+    }
+
     /// `http://127.0.0.1:<port>`: the URL to sign in with.
     pub fn url(&self) -> String {
         format!("http://{}", self.api)
@@ -195,6 +311,38 @@ impl Drop for TestHaloServer {
     }
 }
 
+/// Starts the directory and stores and loads the server's LDAP settings.
+async fn start_directory(state: &AppState) -> Result<LdapTestServer, StartError> {
+    let dir = Directory::seeded(Profile::ActiveDirectory);
+    let ca = TestCa::new();
+    let ldap = LdapTestServer::start_with_starttls(dir.clone(), ca.server_config("localhost"))
+        .await
+        .map_err(|e| fail("start the directory")(e.to_string()))?;
+    let base = dir.base_dn();
+    let mut settings = LdapSettings::preset_defaults(Preset::ActiveDirectory);
+    settings.enabled = true;
+    settings.urls = vec![ldap.url()];
+    settings.custom_ca_pem = Some(ca.cert_pem());
+    settings.bind_dn = dir.service_dn();
+    settings.bind_password = SERVICE_PASSWORD.to_string();
+    settings.user_base = format!("ou=people,{base}");
+    settings.group_base = format!("ou=groups,{base}");
+    settings.required_group = Some(format!("cn=halo-users,ou=groups,{base}"));
+    settings.admin_group = Some(format!("cn=halo-admins,ou=groups,{base}"));
+    settings.provisioning = Provisioning::Automatic;
+    settings.require_totp = true;
+    state
+        .db()
+        .run(move |conn| store::put_ldap_settings(conn, &settings))
+        .await
+        .map_err(|e| fail("store the LDAP settings")(e.to_string()))?;
+    state
+        .reload_directory()
+        .await
+        .map_err(|e| fail("load the directory")(e.to_string()))?;
+    Ok(ldap)
+}
+
 async fn seed(state: &AppState) -> Result<(), StartError> {
     let hash = state
         .identity()
diff --git a/crates/server-testserver/tests/sign_in.rs b/crates/server-testserver/tests/sign_in.rs
index e50203be8fc5f0f430256f821e6a8aae0a07c58e..c2f34ba8f1ef5794cf3ebbaed16b155f3ef479cc 100644
--- a/crates/server-testserver/tests/sign_in.rs
+++ b/crates/server-testserver/tests/sign_in.rs
@@ -2,7 +2,9 @@
 
 use halo_core_vault::{UserKeyPair, UserPublicKeys};
 use halo_server_api::{DeviceInfo, SignInRequest, UsersResponse};
-use halo_server_testserver::{TestHaloServer, BEA, PASSPHRASE, PASSWORD, USERNAME, USERNAMES};
+use halo_server_testserver::{
+    TestHaloServer, BEA, DIRECTORY_PASSWORD, PASSPHRASE, PASSWORD, USERNAME, USERNAMES,
+};
 use halo_sync_http::{ApiClient, ServerUrl};
 use tokio::io::AsyncReadExt;
 
@@ -134,3 +136,83 @@ async fn all_three_users_sign_in_one_after_another_and_bea_is_findable() {
     .unwrap();
     assert_eq!(opened.public(), public);
 }
+
+async fn read_code_for(server: &TestHaloServer, name: &str) -> String {
+    use tokio::io::AsyncWriteExt;
+    let mut stream = tokio::net::TcpStream::connect(server.codes).await.unwrap();
+    stream
+        .write_all(format!("{name}\n").as_bytes())
+        .await
+        .unwrap();
+    let mut text = String::new();
+    stream.read_to_string(&mut text).await.unwrap();
+    text.trim().to_owned()
+}
+
+async fn post(
+    server: &TestHaloServer,
+    path: &str,
+    body: serde_json::Value,
+) -> (u16, serde_json::Value) {
+    let response = reqwest::Client::new()
+        .post(format!("{}/api/v1{path}", server.url()))
+        .json(&body)
+        .send()
+        .await
+        .unwrap();
+    let status = response.status().as_u16();
+    (status, response.json().await.unwrap())
+}
+
+#[tokio::test]
+async fn dana_enrols_with_a_code_from_the_code_port_and_signs_in_again() {
+    let server = TestHaloServer::start(0).await.unwrap();
+    assert!(server.ldap_url().starts_with("ldap://localhost:"));
+    let device = serde_json::json!({"name": "UI test", "platform": "test"});
+    let sign_in = |totp: &str| {
+        serde_json::json!({
+            "username": "dana", "password": DIRECTORY_PASSWORD, "totp": totp, "device": device,
+        })
+    };
+
+    // Nothing to enrol with yet.
+    assert_eq!(read_code_for(&server, "dana").await, "ERR unknown user");
+
+    let (status, body) = post(&server, "/auth/signin", sign_in("")).await;
+    assert_eq!(
+        (status, body["code"].as_str()),
+        (401, Some("totp_enrolment_required"))
+    );
+    let token = body["enrolment"]["token"].as_str().unwrap().to_owned();
+    assert!(!body["enrolment"]["secret_base32"]
+        .as_str()
+        .unwrap()
+        .is_empty());
+
+    // Names match without regard to case, as at sign-in.
+    let code = read_code_for(&server, "DANA").await;
+    assert_eq!(code.len(), 6);
+    let (status, body) = post(
+        &server,
+        "/auth/signin/enrol",
+        serde_json::json!({"enrolment_token": token, "totp": code, "device": device}),
+    )
+    .await;
+    assert_eq!(status, 200, "{body}");
+    assert_eq!(body["source"], "ldap");
+    assert!(!body["access"].as_str().unwrap().is_empty());
+
+    // Enrolled: without a code the server asks for one; a fresh code signs in.
+    let (status, body) = post(&server, "/auth/signin", sign_in("")).await;
+    assert_eq!(
+        (status, body["code"].as_str()),
+        (401, Some("totp_required"))
+    );
+    let next = read_code_for(&server, "dana").await;
+    assert_ne!(next, code);
+    let (status, body) = post(&server, "/auth/signin", sign_in(&next)).await;
+    assert_eq!(status, 200, "{body}");
+
+    // The no-name protocol still answers for the local users.
+    assert_eq!(read_code(&server).await.len(), 6);
+}
diff --git a/crates/server/src/store/directory.rs b/crates/server/src/store/directory.rs
index 1c543c9f1f7b12879c01c48553330193577bd868..d4c868539b3ce7467a421c11487e3a306d167f57 100644
--- a/crates/server/src/store/directory.rs
+++ b/crates/server/src/store/directory.rs
@@ -147,6 +147,22 @@ pub fn create_enrolment(
     Ok(token)
 }
 
+/// The secret of the user's pending enrolment, if there is one that hasn't
+/// expired at `now`. Doesn't consume it.
+pub fn pending_enrolment_secret(
+    conn: &Connection,
+    user_id: Uuid,
+    now: i64,
+) -> Result<Option<Vec<u8>>, StoreError> {
+    Ok(conn
+        .query_row(
+            "SELECT secret FROM totp_enrolments WHERE user_id = ?1 AND expires_at > ?2",
+            params![user_id, now],
+            |row| row.get(0),
+        )
+        .optional()?)
+}
+
 /// Consumes an enrolment (single use: a wrong code afterwards starts over):
 /// `(user id, secret)` if the token is known and not expired. An expired row
 /// is deleted and reported as `None`.
@@ -566,6 +582,26 @@ mod tests {
         assert_eq!(left, 0, "deleting the user drops the cache");
     }
 
+    #[test]
+    fn a_pending_enrolment_secret_is_readable_until_it_expires() {
+        let conn = test_conn();
+        let ada = user_with_keys(&conn, "ada");
+        assert_eq!(pending_enrolment_secret(&conn, ada, 0).unwrap(), None);
+        let t = create_enrolment(&conn, ada, &[7; 20], 100).unwrap();
+        let live = 100 + ENROLMENT_TTL_SECS - 1;
+        assert_eq!(
+            pending_enrolment_secret(&conn, ada, live).unwrap(),
+            Some(vec![7; 20])
+        );
+        assert!(take_enrolment(&conn, &t.hash, live).unwrap().is_some());
+        assert_eq!(pending_enrolment_secret(&conn, ada, live).unwrap(), None);
+        create_enrolment(&conn, ada, &[8; 20], 100).unwrap();
+        assert_eq!(
+            pending_enrolment_secret(&conn, ada, 100 + ENROLMENT_TTL_SECS).unwrap(),
+            None
+        );
+    }
+
     #[test]
     fn enrolments_are_single_use_expire_and_are_replaced() {
         let conn = test_conn();
diff --git a/crates/server/src/store/mod.rs b/crates/server/src/store/mod.rs
index adb111fcaa72dfe692dd55855557b38564fdf3d3..1ba0415b0399e26a0f86f6104277938a639ab2fc 100644
--- a/crates/server/src/store/mod.rs
+++ b/crates/server/src/store/mod.rs
@@ -33,9 +33,10 @@ pub use devices::{
 pub use directory::{
     add_exclusion, admin_remove_rule, all_rules, count_active_users_in_group, create_enrolment,
     delete_exclusion, delete_pending_grant, exclusions, get_sync_status, insert_rule,
-    pending_grants, put_sync_status, put_user_groups, remove_rule, replace_pending_grants,
-    take_enrolment, user_groups, users_in_group, vault_rules, vaults_with_rule_activity,
-    PendingGrantRow, RuleRow, SyncCounts, SyncOutcome, SyncStatus, ENROLMENT_TTL_SECS,
+    pending_enrolment_secret, pending_grants, put_sync_status, put_user_groups, remove_rule,
+    replace_pending_grants, take_enrolment, user_groups, users_in_group, vault_rules,
+    vaults_with_rule_activity, PendingGrantRow, RuleRow, SyncCounts, SyncOutcome, SyncStatus,
+    ENROLMENT_TTL_SECS,
 };
 pub use invites::{create_invite, delete_invites_for, find_invite, mark_invite_used, Invite};
 pub use keys::{get_key_pair, insert_key_pair, update_passphrase_wrap, StoredKeyPair};
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
feat(server-testserver): serve a directory beside the test server

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````
