# Halo Server LDAP / AD — Plan L1: directory crates and log

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** the foundations that both the server (Plan L2) and the client (Plan L3) build on:
- group rule entries in the membership log;
- an in-process LDAP directory for tests;
- the server's LDAP / Active Directory client, with Test connection.

**Architecture:**
- **`halo-vault-log`** gains `rule_add` (kind 6) and `rule_remove` (kind 7) entries, and an optional list of rules (`via_rules`) on `add` and `change` (kinds 8 and 9 when non-empty, so every existing entry keeps its bytes). Replay keeps the live rules and checks that a rule-granted membership is exactly what its rules give.
- **`halo-ldap-testserver`** (new, `crates/ldap-testserver`) is a test-only LDAP server on `ldap3_proto`:
  - an Active Directory profile and a generic profile;
  - a directory a test can change while the server runs;
  - LDAPS and StartTLS with a test CA from rcgen.
  It answers anything it doesn't support with an LDAP error rather than a wrong result.
- **`halo-server-ldap`** (new, `crates/server-ldap`) is the server's directory client over `ldap3` with our rustls (ring):
  - settings and presets;
  - filter escaping;
  - search-then-bind sign-in;
  - lookups by directory id in batches of 50;
  - group membership;
  - user and group search;
  - a bounded pool of service connections;
  - Test connection with per-step results and the server's certificate.
  It has no database and no clock.

**Tech Stack:** ldap3 0.12 (`tls-rustls-ring`), ldap3_proto 0.9 (tests only), tokio-rustls 0.26 (ring), rustls-native-certs 0.8, x509-parser 0.18, rcgen 0.13. Every crate added to the lock was already there through ldap3 except `ldap3_proto`, which is only linked by the test server; `ThirdPartyNotices.txt` doesn't change.

**Spec:** `docs/superpowers/specs/2026-11-10-halo-server-ldap-design.md`, §2, §5.1–5.3, §6.1–6.3 and §9.1.

**Builds on:** `main` at 902fb6c (slices 1–3), plus the spec commit 729612a.

**Provenance:** every diff in this plan was written and run before the plan, on the throwaway branch `draft/ldap-l1`, one task per commit, with the gate passing after each.
- `cargo test --workspace` passed after each task (1678 tests after Task 1, 1697 after Task 2, 1753 after Task 4).
- An independent reviewer read each task. Its findings were fixed inside the task before the next one began. The main ones:
  - the generic profile refused the AD-only matching rules;
  - the test server refused controls it doesn't implement;
  - every operation before StartTLS got `confidentialityRequired`, with TLS handshakes bounded;
  - search references no longer crash the client;
  - a server-side size limit is an error, never a partial answer;
  - concurrent service connections are capped at 4;
  - Test connection can't report a stale certificate after failing over.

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
- **Secrets:** the bind password never appears in `Debug` output, logs or Test connection details. An empty password is never sent as a bind (it would be an anonymous bind).
- **Agents** never use MCP or connector tools, and never push.

## Deviations from the spec

These are recorded in the spec's change log when the slice is finished.

- **`via_rules` is a list, not one id** (§5.1, §5.2). Replay checks that the entry's role and scope equal the strongest result (§5.3) of exactly the rules it names. That lets the log check "several rules" itself without knowing anyone's groups.
- **Rules hold credential ids only, no CK commitments** (§5.1). The `add` or `change` that fulfils a Selected rule carries the commitments, as today. Commitments in a rule would go stale at every rotation.
- **Kinds 8 and 9** carry `add` and `change` with rules, so an entry without rules keeps its slice 3 bytes and kind.
- **A removed rule leaves its members as they are** in the log. The server cuts them off and a Manager's rotation removes them, or a `change` re-grants them (Plan L2).
- **`Selected` with no ids beats `None`** in `rule_result`, following "Selected over None".
- **No paged-results control** (§4.4, §9.1). Users are looked up by id in OR filters of at most 50 ids. A directory's own size limit is reported as an error.
- **An account Active Directory has disabled can't bind at all,** so its sign-in fails as wrong credentials. A bind refused for any reason other than "busy" or "unavailable" is wrong credentials too.
- **Test connection reports the server certificate** for LDAPS and StartTLS alike, through a verifier that delegates every check to rustls's WebPKI verifier and records the certificate only after it is accepted.
- **Group search in Test connection** depends only on the connection and the service bind, not on the user base step.

## File Structure

| File | Responsibility |
|---|---|
| `crates/vault-log/src/{types,entry,replay,error}.rs` | `Rule`, `rule_result`; kinds 6–9; replay of rules and rule-granted memberships |
| `crates/server/src/api/members.rs` | Refuses rule entries until Plan L2 handles them |
| `crates/ldap-testserver/src/directory.rs` | The directory model, profiles, seed data, mutation API |
| `crates/ldap-testserver/src/filter.rs` | Filter validation and evaluation, including the AD in-chain and bit-and rules |
| `crates/ldap-testserver/src/codec.rs` | Wraps `ldap3_proto`'s codec so binary filter values decode |
| `crates/ldap-testserver/src/server.rs` | Listener, per-connection loop, bind and search, controls, StartTLS |
| `crates/ldap-testserver/src/tls.rs` | `TestCa` and server TLS configs |
| `crates/server-ldap/src/settings.rs` | `LdapSettings`, presets, validation |
| `crates/server-ldap/src/text.rs` | Filter escaping, DN normalising, directory ids |
| `crates/server-ldap/src/directory.rs` | Connections, TLS, the pool, sign-in, lookups and searches |
| `crates/server-ldap/src/test_connection.rs` | Test connection |

## Tasks

### Task 1: feat(vault-log): add group rule entries and rule-granted membership

**Draft commit:** `6e623c6` (the tree this task must reproduce outside `docs/`).

**Files:**
- Modify `crates/ffi/src/server_members.rs`
- Modify `crates/ffi/src/server_rotation.rs`
- Modify `crates/ffi/src/server_trust_tests.rs`
- Modify `crates/server/src/api/members.rs`
- Modify `crates/server/src/store/mod.rs`
- Modify `crates/server/tests/api_members.rs`
- Modify `crates/server/tests/common/shared.rs`
- Modify `crates/sync-http/tests/common/mod.rs`
- Modify `crates/sync-http/tests/shared.rs`
- Modify `crates/vault-log/src/entry.rs`
- Modify `crates/vault-log/src/entry/tests.rs`
- Modify `crates/vault-log/src/error.rs`
- Modify `crates/vault-log/src/lib.rs`
- Modify `crates/vault-log/src/replay.rs`
- Modify `crates/vault-log/src/replay/tests.rs`
- Modify `crates/vault-log/src/types.rs`

**Interfaces:**
- Produces (`halo_vault_log`):
  - `Rule { id, group_dn, group_name, role, scope }`, `MAX_GROUP_DN_LEN` (1024), `MAX_GROUP_NAME_LEN` (256);
  - `rule_result(rules) -> Option<(Role, Scope)>`: highest role; scope All, else the sorted union of Selected ids, else None;
  - `EntryBody::RuleAdd { rule }` (kind 6), `EntryBody::RuleRemove { rule_id }` (kind 7); `Add` and `Change` gain `via_rules: Vec<Uuid>` (kinds 8 and 9 when non-empty);
  - `LogState.rules: BTreeMap<Uuid, Rule>`; `Member.via_rules` and `Member::rule_managed()`;
  - `LogError::{UnknownRule, RuleIdReused, RuleRoleNotAllowed, RuleMismatch}`.
- Every existing construction of `Add` / `Change` passes `via_rules: Vec::new()`; behaviour is unchanged. `POST /vaults/{v}/log` refuses rule entries and rule-granted memberships with `log_invalid` until Plan L2.

**Tests:** Kinds 6–9 round trip; an entry without rules keeps its exact slice 3 bytes; non-canonical lists (empty, unsorted, duplicate) are malformed; replay refuses a non-Manager signer, a Manager rule, a reused rule id, an unknown or removed rule, and a role or scope that isn't the rules' result; rules survive rotation; a manual `change` makes a member manual; `rule_result` precedence and order independence; property tests include rules.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/crates/ffi/src/server_members.rs b/crates/ffi/src/server_members.rs
index d6ac91d60e327adad50b472a351985d962a9f96d..68498dd3e5858e0a97205168ae5681a615649314 100644
--- a/crates/ffi/src/server_members.rs
+++ b/crates/ffi/src/server_members.rs
@@ -657,6 +657,7 @@ impl VaultMembers {
                 role,
                 scope,
                 ck_commits,
+                via_rules: Vec::new(),
             }
         } else {
             EntryBody::Change {
@@ -664,6 +665,7 @@ impl VaultMembers {
                 role,
                 scope,
                 ck_commits,
+                via_rules: Vec::new(),
             }
         };
         let entry = sign(
diff --git a/crates/ffi/src/server_rotation.rs b/crates/ffi/src/server_rotation.rs
index a9088fa1718d5b48638777df81c14cd9ab4de6b5..79a04fc081f1ec7f2dffac45057c810f4edbef6b 100644
--- a/crates/ffi/src/server_rotation.rs
+++ b/crates/ffi/src/server_rotation.rs
@@ -1451,12 +1451,14 @@ mod tests {
                 role: Role::Editor,
                 scope: Scope::Selected(vec![a]),
                 ck_commits: vec![commit(a)],
+                via_rules: Vec::new(),
             },
             EntryBody::Change {
                 user: bob,
                 role: Role::Editor,
                 scope: Scope::Selected(vec![a, b]),
                 ck_commits: vec![commit(a), commit(b)],
+                via_rules: Vec::new(),
             },
         ] {
             let entry = signed(&ada_keys, state.next_entry(ada, 0, body));
@@ -1517,6 +1519,7 @@ mod tests {
                     role: Role::Viewer,
                     scope: Scope::All,
                     ck_commits: vec![],
+                    via_rules: Vec::new(),
                 },
             ),
         );
@@ -1541,6 +1544,7 @@ mod tests {
                     role: Role::Viewer,
                     scope: Scope::None,
                     ck_commits: vec![],
+                    via_rules: Vec::new(),
                 },
             ),
         );
diff --git a/crates/ffi/src/server_trust_tests.rs b/crates/ffi/src/server_trust_tests.rs
index e5a8908f000d9cd463b0eb70c3cc2057e4cc80ba..17a6d9605bd1faf59ea9d45adf1b39ef6d455491 100644
--- a/crates/ffi/src/server_trust_tests.rs
+++ b/crates/ffi/src/server_trust_tests.rs
@@ -741,6 +741,7 @@ pub(crate) fn signed_add(
             role: Role::Viewer,
             scope: Scope::None,
             ck_commits: Vec::new(),
+            via_rules: Vec::new(),
         },
     );
     let message = unsigned.signing_message().unwrap();
diff --git a/crates/server/src/api/members.rs b/crates/server/src/api/members.rs
index 0ebf98bc8ea846b52cb2db29ae462e1ef68fa654..50d42611a8be72572eedf7b34a1d2e70b47036e0 100644
--- a/crates/server/src/api/members.rs
+++ b/crates/server/src/api/members.rs
@@ -387,6 +387,15 @@ fn append_entry(
     let Some(mut state) = replay_stored(tx, vault_id)? else {
         return append_genesis(tx, vault_id, vault.owner_id, caller, entry, now);
     };
+    // Group rules arrive with the directory slice; until then the server
+    // accepts only manual entries, as before.
+    if matches!(
+        entry.body(),
+        EntryBody::Add { via_rules, .. } | EntryBody::Change { via_rules, .. }
+            if !via_rules.is_empty()
+    ) {
+        return Err(rules_unsupported());
+    }
     let before = match entry.body() {
         EntryBody::Change { user, .. } => state.member(*user).cloned(),
         _ => None,
@@ -446,10 +455,18 @@ fn append_entry(
                 "rotations are committed through /rotations",
             ))
         }
+        EntryBody::RuleAdd { .. } | EntryBody::RuleRemove { .. } => return Err(rules_unsupported()),
     }
     finish(tx, vault_id, entry, gone, now)
 }
 
+fn rules_unsupported() -> Failure {
+    Failure::new(
+        ErrorCode::LogInvalid,
+        "group rules are not supported by this server",
+    )
+}
+
 async fn run_append(
     state: &AppState,
     auth: Authed,
diff --git a/crates/server/src/store/mod.rs b/crates/server/src/store/mod.rs
index 898341a1bc54bb845b7b5b00cc7fe3c24abdf1fd..a06600c35436dfdefb2c5354746db7f957be67d6 100644
--- a/crates/server/src/store/mod.rs
+++ b/crates/server/src/store/mod.rs
@@ -120,6 +120,7 @@ pub(crate) mod fixtures {
                 role: Role::Editor,
                 scope: Scope::All,
                 ck_commits: Vec::new(),
+                via_rules: Vec::new(),
             },
         )
     }
diff --git a/crates/server/tests/api_members.rs b/crates/server/tests/api_members.rs
index 9e78c2042d99d4eb5458ad59e45c826e840d75f8..9656ea95ee02045634016caa16e8b753c2d0c80a 100644
--- a/crates/server/tests/api_members.rs
+++ b/crates/server/tests/api_members.rs
@@ -538,6 +538,7 @@ async fn an_added_member_whose_keys_differ_from_the_servers_is_refused() {
         role: Role::Viewer,
         scope: Scope::All,
         ck_commits: Vec::new(),
+        via_rules: Vec::new(),
     };
     let resp = ada
         .append(vault, swapped, Some(grant_keys(bob.id(), true, &[])))
@@ -550,6 +551,7 @@ async fn an_added_member_whose_keys_differ_from_the_servers_is_refused() {
         role: Role::Viewer,
         scope: Scope::All,
         ck_commits: Vec::new(),
+        via_rules: Vec::new(),
     };
     let ghost = grant_keys(Uuid::nil(), true, &[]);
     let resp = ada.append(vault, nobody, Some(ghost)).await;
diff --git a/crates/server/tests/common/shared.rs b/crates/server/tests/common/shared.rs
index 0da4c8fcb1262a2d489e6057534d032d0c944fc7..30d9d6e9f6abae1490252da3e68ee20154e0eb79 100644
--- a/crates/server/tests/common/shared.rs
+++ b/crates/server/tests/common/shared.rs
@@ -200,6 +200,7 @@ impl Account {
             role,
             ck_commits: ck_commits(vault, &scope),
             scope,
+            via_rules: Vec::new(),
         }
     }
 
@@ -209,6 +210,7 @@ impl Account {
             role,
             ck_commits: ck_commits(vault, &scope),
             scope,
+            via_rules: Vec::new(),
         }
     }
 }
diff --git a/crates/sync-http/tests/common/mod.rs b/crates/sync-http/tests/common/mod.rs
index 4db73a32b5873353a243c23fe3928d77bfc228b1..e4a78072c5068aa8598702a213d3a8a624bce6b4 100644
--- a/crates/sync-http/tests/common/mod.rs
+++ b/crates/sync-http/tests/common/mod.rs
@@ -601,6 +601,7 @@ impl Member {
             role: Role::Viewer,
             scope: Scope::All,
             ck_commits: Vec::new(),
+            via_rules: Vec::new(),
         };
         let entry = self.entry(vault, body).await;
         self.api
diff --git a/crates/sync-http/tests/shared.rs b/crates/sync-http/tests/shared.rs
index 35579c1e7ea5f5154823b56ca2a67f7343d55fd7..7de2a85b5cd58da1fe769000d13fcd82c9fb77aa 100644
--- a/crates/sync-http/tests/shared.rs
+++ b/crates/sync-http/tests/shared.rs
@@ -122,6 +122,7 @@ async fn a_stale_log_entry_is_a_conflict_with_the_servers_head() {
         role: halo_vault_log::Role::Viewer,
         scope: halo_vault_log::Scope::All,
         ck_commits: Vec::new(),
+        via_rules: Vec::new(),
     };
     let first = ada.entry(vault, body(&bea)).await;
     let second = ada.entry(vault, body(&cy)).await;
diff --git a/crates/vault-log/src/entry.rs b/crates/vault-log/src/entry.rs
index 030c584a0d3da1c662f6976373ccfa9552ff133d..ab1e91ba2d56d3b06a8e585ff3a8c1554c0959cf 100644
--- a/crates/vault-log/src/entry.rs
+++ b/crates/vault-log/src/entry.rs
@@ -5,7 +5,10 @@ use ed25519_dalek::{Signature, VerifyingKey};
 use sha2::{Digest, Sha256};
 use uuid::Uuid;
 
-use crate::types::{CkCommitment, Commitment, MemberCks, PublicKeys, Role, Scope};
+use crate::types::{
+    CkCommitment, Commitment, MemberCks, PublicKeys, Role, Rule, Scope, MAX_GROUP_DN_LEN,
+    MAX_GROUP_NAME_LEN,
+};
 use crate::{Hash, LogError, LOG_VERSION, MAX_ENTRY_LEN, SIGNING_CONTEXT};
 
 const SIGNATURE_LEN: usize = 64;
@@ -18,6 +21,10 @@ const KIND_ADD: u8 = 2;
 const KIND_CHANGE: u8 = 3;
 const KIND_REMOVE: u8 = 4;
 const KIND_ROTATE: u8 = 5;
+const KIND_RULE_ADD: u8 = 6;
+const KIND_RULE_REMOVE: u8 = 7;
+const KIND_ADD_VIA: u8 = 8;
+const KIND_CHANGE_VIA: u8 = 9;
 
 const SCOPE_ALL: u8 = 0;
 const SCOPE_NONE: u8 = 1;
@@ -42,7 +49,7 @@ pub enum EntryBody {
         /// Commitment to the credential-access key.
         cak_commit: Commitment,
     },
-    /// Kind 2: adds a member.
+    /// Kind 2 (kind 8 when `via_rules` is non-empty): adds a member.
     Add {
         /// The new member.
         user: Uuid,
@@ -55,8 +62,13 @@ pub enum EntryBody {
         /// Commitments to the credential keys shared with them; the ids equal
         /// a Selected scope's ids, and are empty for All and None.
         ck_commits: Vec<CkCommitment>,
+        /// The live rules that grant this membership, strictly ascending; empty
+        /// for a manual membership. The role and scope must equal
+        /// [`rule_result`](crate::rule_result) of exactly these rules.
+        via_rules: Vec<Uuid>,
     },
-    /// Kind 3: changes a member's role or scope.
+    /// Kind 3 (kind 9 when `via_rules` is non-empty): changes a member's role
+    /// or scope.
     Change {
         /// The member.
         user: Uuid,
@@ -66,6 +78,8 @@ pub enum EntryBody {
         scope: Scope,
         /// As for `Add`.
         ck_commits: Vec<CkCommitment>,
+        /// As for `Add`; empty makes the member manual.
+        via_rules: Vec<Uuid>,
     },
     /// Kind 4: removes a member (or a member leaves).
     Remove {
@@ -86,10 +100,21 @@ pub enum EntryBody {
         /// Per-member credential-key commitments, strictly ascending by user.
         members: Vec<MemberCks>,
     },
+    /// Kind 6: adds a group rule.
+    RuleAdd {
+        /// The rule.
+        rule: Rule,
+    },
+    /// Kind 7: removes a group rule.
+    RuleRemove {
+        /// The rule's id.
+        rule_id: Uuid,
+    },
 }
 
 impl EntryBody {
-    /// A short lowercase name: "genesis", "add", "change", "remove" or "rotate".
+    /// A short lowercase name: "genesis", "add", "change", "remove", "rotate",
+    /// "rule_add" or "rule_remove".
     pub fn kind_name(&self) -> &'static str {
         match self {
             EntryBody::Genesis { .. } => "genesis",
@@ -97,16 +122,22 @@ impl EntryBody {
             EntryBody::Change { .. } => "change",
             EntryBody::Remove { .. } => "remove",
             EntryBody::Rotate { .. } => "rotate",
+            EntryBody::RuleAdd { .. } => "rule_add",
+            EntryBody::RuleRemove { .. } => "rule_remove",
         }
     }
 
     fn kind(&self) -> u8 {
         match self {
             EntryBody::Genesis { .. } => KIND_GENESIS,
-            EntryBody::Add { .. } => KIND_ADD,
-            EntryBody::Change { .. } => KIND_CHANGE,
+            EntryBody::Add { via_rules, .. } if via_rules.is_empty() => KIND_ADD,
+            EntryBody::Add { .. } => KIND_ADD_VIA,
+            EntryBody::Change { via_rules, .. } if via_rules.is_empty() => KIND_CHANGE,
+            EntryBody::Change { .. } => KIND_CHANGE_VIA,
             EntryBody::Remove { .. } => KIND_REMOVE,
             EntryBody::Rotate { .. } => KIND_ROTATE,
+            EntryBody::RuleAdd { .. } => KIND_RULE_ADD,
+            EntryBody::RuleRemove { .. } => KIND_RULE_REMOVE,
         }
     }
 
@@ -114,11 +145,21 @@ impl EntryBody {
     fn check_canonical(&self) -> Result<(), LogError> {
         match self {
             EntryBody::Add {
-                scope, ck_commits, ..
+                scope,
+                ck_commits,
+                via_rules,
+                ..
             }
             | EntryBody::Change {
-                scope, ck_commits, ..
-            } => check_scope_and_commits(scope, ck_commits),
+                scope,
+                ck_commits,
+                via_rules,
+                ..
+            } => {
+                check_ascending(via_rules)?;
+                check_scope_and_commits(scope, ck_commits)
+            }
+            EntryBody::RuleAdd { rule } => check_rule(rule),
             EntryBody::Rotate { members, .. } => {
                 if !members.windows(2).all(|w| w[0].user < w[1].user) {
                     return Err(LogError::Malformed);
@@ -127,7 +168,9 @@ impl EntryBody {
                     .iter()
                     .try_for_each(|m| check_sorted_commits(&m.ck_commits))
             }
-            EntryBody::Genesis { .. } | EntryBody::Remove { .. } => Ok(()),
+            EntryBody::Genesis { .. } | EntryBody::Remove { .. } | EntryBody::RuleRemove { .. } => {
+                Ok(())
+            }
         }
     }
 
@@ -155,24 +198,36 @@ impl EntryBody {
                 role,
                 scope,
                 ck_commits,
+                via_rules,
             } => {
                 w.extend_from_slice(user.as_bytes());
                 put_keys(&mut w, keys);
                 w.push(role.to_wire());
                 put_scope(&mut w, scope);
                 put_commits(&mut w, ck_commits);
+                put_via_rules(&mut w, via_rules);
             }
             EntryBody::Change {
                 user,
                 role,
                 scope,
                 ck_commits,
+                via_rules,
             } => {
                 w.extend_from_slice(user.as_bytes());
                 w.push(role.to_wire());
                 put_scope(&mut w, scope);
                 put_commits(&mut w, ck_commits);
+                put_via_rules(&mut w, via_rules);
             }
+            EntryBody::RuleAdd { rule } => {
+                w.extend_from_slice(rule.id.as_bytes());
+                put_str(&mut w, &rule.group_dn);
+                put_str(&mut w, &rule.group_name);
+                w.push(rule.role.to_wire());
+                put_scope(&mut w, &rule.scope);
+            }
+            EntryBody::RuleRemove { rule_id } => w.extend_from_slice(rule_id.as_bytes()),
             EntryBody::Remove { user } => w.extend_from_slice(user.as_bytes()),
             EntryBody::Rotate {
                 key_id,
@@ -206,33 +261,47 @@ impl EntryBody {
                 cak_key_id: r.u32()?,
                 cak_commit: r.array()?,
             },
-            KIND_ADD => {
+            KIND_ADD | KIND_ADD_VIA => {
                 let user = r.uuid()?;
                 let keys = r.keys()?;
                 let role = r.role()?;
                 let scope = r.scope()?;
                 let ck_commits = r.commits()?;
+                let via_rules = r.via_rules(kind == KIND_ADD_VIA)?;
                 EntryBody::Add {
                     user,
                     keys,
                     role,
                     scope,
                     ck_commits,
+                    via_rules,
                 }
             }
-            KIND_CHANGE => {
+            KIND_CHANGE | KIND_CHANGE_VIA => {
                 let user = r.uuid()?;
                 let role = r.role()?;
                 let scope = r.scope()?;
                 let ck_commits = r.commits()?;
+                let via_rules = r.via_rules(kind == KIND_CHANGE_VIA)?;
                 EntryBody::Change {
                     user,
                     role,
                     scope,
                     ck_commits,
+                    via_rules,
                 }
             }
             KIND_REMOVE => EntryBody::Remove { user: r.uuid()? },
+            KIND_RULE_ADD => EntryBody::RuleAdd {
+                rule: Rule {
+                    id: r.uuid()?,
+                    group_dn: r.string()?,
+                    group_name: r.string()?,
+                    role: r.role()?,
+                    scope: r.scope()?,
+                },
+            },
+            KIND_RULE_REMOVE => EntryBody::RuleRemove { rule_id: r.uuid()? },
             KIND_ROTATE => {
                 let key_id = r.u32()?;
                 let vk_commit = r.array()?;
@@ -264,6 +333,29 @@ impl EntryBody {
     }
 }
 
+fn check_ascending(ids: &[Uuid]) -> Result<(), LogError> {
+    if ids.windows(2).all(|w| w[0] < w[1]) {
+        Ok(())
+    } else {
+        Err(LogError::Malformed)
+    }
+}
+
+/// A rule's canonical form: a non-empty DN and bounded names, and a Selected
+/// scope with strictly ascending ids.
+fn check_rule(rule: &Rule) -> Result<(), LogError> {
+    if rule.group_dn.is_empty()
+        || rule.group_dn.len() > MAX_GROUP_DN_LEN
+        || rule.group_name.len() > MAX_GROUP_NAME_LEN
+    {
+        return Err(LogError::Malformed);
+    }
+    if let Scope::Selected(ids) = &rule.scope {
+        check_ascending(ids)?;
+    }
+    Ok(())
+}
+
 fn check_sorted_commits(commits: &[CkCommitment]) -> Result<(), LogError> {
     if commits
         .windows(2)
@@ -307,6 +399,23 @@ fn put_len(w: &mut Vec<u8>, len: usize) {
     w.extend_from_slice(&u32::try_from(len).unwrap_or(u32::MAX).to_be_bytes());
 }
 
+fn put_str(w: &mut Vec<u8>, s: &str) {
+    put_len(w, s.len());
+    w.extend_from_slice(s.as_bytes());
+}
+
+/// Writes the trailing rule ids of a kind 8 or 9 body; nothing when empty
+/// (kinds 2 and 3 have no such field).
+fn put_via_rules(w: &mut Vec<u8>, via_rules: &[Uuid]) {
+    if via_rules.is_empty() {
+        return;
+    }
+    put_len(w, via_rules.len());
+    for id in via_rules {
+        w.extend_from_slice(id.as_bytes());
+    }
+}
+
 fn put_keys(w: &mut Vec<u8>, keys: &PublicKeys) {
     w.extend_from_slice(&keys.x25519);
     w.extend_from_slice(&keys.ed25519);
@@ -385,6 +494,29 @@ impl<'a> Reader<'a> {
         Ok(n)
     }
 
+    /// Reads a length-prefixed UTF-8 string.
+    fn string(&mut self) -> Result<String, LogError> {
+        let n = self.count(1)?;
+        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| LogError::Malformed)
+    }
+
+    /// Reads the trailing rule ids of a kind 8 or 9 body (`present`); an
+    /// empty list there is not canonical.
+    fn via_rules(&mut self, present: bool) -> Result<Vec<Uuid>, LogError> {
+        if !present {
+            return Ok(Vec::new());
+        }
+        let n = self.count(16)?;
+        if n == 0 {
+            return Err(LogError::Malformed);
+        }
+        let mut ids = Vec::with_capacity(n);
+        for _ in 0..n {
+            ids.push(self.uuid()?);
+        }
+        Ok(ids)
+    }
+
     fn scope(&mut self) -> Result<Scope, LogError> {
         match self.u8()? {
             SCOPE_ALL => Ok(Scope::All),
diff --git a/crates/vault-log/src/entry/tests.rs b/crates/vault-log/src/entry/tests.rs
index 0079b74cabc843f38951b098a92161b95418fbf6..aef0a01b4bd58e97e9c1e976980ae896d4f83d25 100644
--- a/crates/vault-log/src/entry/tests.rs
+++ b/crates/vault-log/src/entry/tests.rs
@@ -58,6 +58,7 @@ fn all_bodies() -> Vec<EntryBody> {
             role: Role::Editor,
             scope: Scope::Selected(vec![id(1), id(2)]),
             ck_commits: vec![commit(1, 10), commit(2, 11)],
+            via_rules: Vec::new(),
         },
         EntryBody::Add {
             user: id(5),
@@ -65,18 +66,21 @@ fn all_bodies() -> Vec<EntryBody> {
             role: Role::Manager,
             scope: Scope::All,
             ck_commits: vec![],
+            via_rules: Vec::new(),
         },
         EntryBody::Change {
             user: id(5),
             role: Role::Viewer,
             scope: Scope::None,
             ck_commits: vec![],
+            via_rules: Vec::new(),
         },
         EntryBody::Change {
             user: id(5),
             role: Role::Viewer,
             scope: Scope::Selected(vec![]),
             ck_commits: vec![],
+            via_rules: Vec::new(),
         },
         EntryBody::Remove { user: id(7) },
         EntryBody::Rotate {
@@ -102,9 +106,41 @@ fn all_bodies() -> Vec<EntryBody> {
             cak_commit: [9; 32],
             members: vec![],
         },
+        EntryBody::RuleAdd {
+            rule: rule(40, Role::Editor, Scope::Selected(vec![id(1), id(2)])),
+        },
+        EntryBody::RuleAdd {
+            rule: rule(41, Role::Viewer, Scope::All),
+        },
+        EntryBody::RuleRemove { rule_id: id(40) },
+        EntryBody::Add {
+            user: id(5),
+            keys: keys(6),
+            role: Role::Editor,
+            scope: Scope::Selected(vec![id(1)]),
+            ck_commits: vec![commit(1, 10)],
+            via_rules: vec![id(40), id(41)],
+        },
+        EntryBody::Change {
+            user: id(5),
+            role: Role::Viewer,
+            scope: Scope::None,
+            ck_commits: vec![],
+            via_rules: vec![id(40)],
+        },
     ]
 }
 
+fn rule(n: u8, role: Role, scope: Scope) -> Rule {
+    Rule {
+        id: id(n),
+        group_dn: "cn=halo-users,ou=groups,dc=halo,dc=test".into(),
+        group_name: "halo-users \u{e9}".into(),
+        role,
+        scope,
+    }
+}
+
 #[test]
 fn every_kind_round_trips() {
     let sk = key(1);
@@ -128,10 +164,262 @@ fn kind_names() {
     let names: Vec<_> = all_bodies().iter().map(EntryBody::kind_name).collect();
     assert_eq!(
         names,
-        ["genesis", "add", "add", "change", "change", "remove", "rotate", "rotate"]
+        [
+            "genesis",
+            "add",
+            "add",
+            "change",
+            "change",
+            "remove",
+            "rotate",
+            "rotate",
+            "rule_add",
+            "rule_add",
+            "rule_remove",
+            "add",
+            "change"
+        ]
     );
 }
 
+/// The wire kind byte of an encoded entry.
+fn kind_byte(body: EntryBody) -> u8 {
+    unsigned(body).encode().unwrap()[HEADER_LEN - 5]
+}
+
+#[test]
+fn kinds_6_to_9_use_the_documented_wire_kinds() {
+    let b = all_bodies();
+    assert_eq!(kind_byte(b[8].clone()), 6);
+    assert_eq!(kind_byte(b[10].clone()), 7);
+    assert_eq!(kind_byte(b[11].clone()), 8);
+    assert_eq!(kind_byte(b[12].clone()), 9);
+    // Empty via_rules keeps the old kinds.
+    assert_eq!(kind_byte(b[1].clone()), 2);
+    assert_eq!(kind_byte(b[3].clone()), 3);
+}
+
+#[test]
+fn empty_via_rules_encodes_byte_identically_to_before() {
+    // A slice 3 `change` body: user ‖ role ‖ scope ‖ ck_commits, nothing after.
+    let body = change_body(2, &scope_selected(&[1, 2]), &commits(&[1, 2]));
+    let u = unsigned(EntryBody::Change {
+        user: id(5),
+        role: Role::Editor,
+        scope: Scope::Selected(vec![id(1), id(2)]),
+        ck_commits: vec![
+            CkCommitment {
+                credential_id: id(1),
+                commitment: [0xCC; 32],
+            },
+            CkCommitment {
+                credential_id: id(2),
+                commitment: [0xCC; 32],
+            },
+        ],
+        via_rules: vec![],
+    });
+    let bytes = u.encode().unwrap();
+    assert_eq!(bytes[HEADER_LEN - 5], 3);
+    assert_eq!(&bytes[HEADER_LEN..], &body[..]);
+    // And the add form: the kind-2 body is the same bytes followed by nothing.
+    let add = unsigned(EntryBody::Add {
+        user: id(5),
+        keys: keys(6),
+        role: Role::Manager,
+        scope: Scope::All,
+        ck_commits: vec![],
+        via_rules: vec![],
+    })
+    .encode()
+    .unwrap();
+    let mut want = vec![5u8; 16];
+    want.extend_from_slice(&[6; 32]);
+    want.extend_from_slice(&[7; 32]);
+    want.extend_from_slice(&[3, 0]);
+    want.extend_from_slice(&0u32.to_be_bytes());
+    assert_eq!(&add[HEADER_LEN..], &want[..]);
+}
+
+#[test]
+fn via_rules_follow_the_old_body() {
+    let mut want = change_body(1, &[1], &commits(&[]));
+    want.extend_from_slice(&2u32.to_be_bytes());
+    want.extend_from_slice(&[40; 16]);
+    want.extend_from_slice(&[41; 16]);
+    let bytes = unsigned(EntryBody::Change {
+        user: id(5),
+        role: Role::Viewer,
+        scope: Scope::None,
+        ck_commits: vec![],
+        via_rules: vec![id(40), id(41)],
+    })
+    .encode()
+    .unwrap();
+    assert_eq!(bytes[HEADER_LEN - 5], 9);
+    assert_eq!(&bytes[HEADER_LEN..], &want[..]);
+    assert!(LogEntry::from_bytes(&raw(1, 9, &want)).is_ok());
+}
+
+#[test]
+fn rule_add_layout() {
+    let mut want = vec![40u8; 16];
+    want.extend_from_slice(&3u32.to_be_bytes());
+    want.extend_from_slice(b"cn=");
+    want.extend_from_slice(&2u32.to_be_bytes());
+    want.extend_from_slice(b"hi");
+    want.push(2);
+    want.extend_from_slice(&scope_selected(&[1, 2]));
+    let bytes = unsigned(EntryBody::RuleAdd {
+        rule: Rule {
+            id: id(40),
+            group_dn: "cn=".into(),
+            group_name: "hi".into(),
+            role: Role::Editor,
+            scope: Scope::Selected(vec![id(1), id(2)]),
+        },
+    })
+    .encode()
+    .unwrap();
+    assert_eq!(bytes[HEADER_LEN - 5], 6);
+    assert_eq!(&bytes[HEADER_LEN..], &want[..]);
+    assert!(LogEntry::from_bytes(&raw(1, 6, &want)).is_ok());
+}
+
+#[test]
+fn non_canonical_via_rules_are_malformed() {
+    let base = change_body(1, &[1], &commits(&[]));
+    let with = |ids: &[u8]| {
+        let mut b = base.clone();
+        b.extend_from_slice(&(ids.len() as u32).to_be_bytes());
+        for n in ids {
+            b.extend_from_slice(&[*n; 16]);
+        }
+        b
+    };
+    for (ids, ok) in [
+        (&[][..], false),
+        (&[2, 1][..], false),
+        (&[1, 1][..], false),
+        (&[1, 2][..], true),
+    ] {
+        assert_eq!(
+            LogEntry::from_bytes(&raw(1, 9, &with(ids))).is_ok(),
+            ok,
+            "{ids:?}"
+        );
+    }
+    // Kind 9 with the field missing, or truncated, or trailing bytes.
+    assert_eq!(
+        LogEntry::from_bytes(&raw(1, 9, &base)).unwrap_err(),
+        LogError::Malformed
+    );
+    let mut trailing = with(&[1]);
+    trailing.push(0);
+    assert_eq!(
+        LogEntry::from_bytes(&raw(1, 9, &trailing)).unwrap_err(),
+        LogError::Malformed
+    );
+    // Kind 3 with trailing rule ids is also not canonical.
+    assert_eq!(
+        LogEntry::from_bytes(&raw(1, 3, &with(&[1]))).unwrap_err(),
+        LogError::Malformed
+    );
+    // Encoding refuses unsorted or duplicate ids too.
+    for bad in [vec![id(2), id(1)], vec![id(1), id(1)]] {
+        let u = unsigned(EntryBody::Change {
+            user: id(5),
+            role: Role::Viewer,
+            scope: Scope::None,
+            ck_commits: vec![],
+            via_rules: bad,
+        });
+        assert_eq!(u.encode(), Err(LogError::Malformed));
+    }
+}
+
+#[test]
+fn rule_entries_reject_non_canonical_forms() {
+    let ok = rule(40, Role::Viewer, Scope::None);
+    let cases = [
+        Rule {
+            group_dn: String::new(),
+            ..ok.clone()
+        },
+        Rule {
+            group_dn: "x".repeat(MAX_GROUP_DN_LEN + 1),
+            ..ok.clone()
+        },
+        Rule {
+            group_name: "x".repeat(MAX_GROUP_NAME_LEN + 1),
+            ..ok.clone()
+        },
+        Rule {
+            scope: Scope::Selected(vec![id(2), id(1)]),
+            ..ok.clone()
+        },
+        Rule {
+            scope: Scope::Selected(vec![id(1), id(1)]),
+            ..ok.clone()
+        },
+    ];
+    for rule in cases {
+        let u = unsigned(EntryBody::RuleAdd { rule });
+        assert_eq!(u.encode(), Err(LogError::Malformed));
+    }
+    // The limits themselves are allowed.
+    let edge = Rule {
+        group_dn: "x".repeat(MAX_GROUP_DN_LEN),
+        group_name: "y".repeat(MAX_GROUP_NAME_LEN),
+        ..ok
+    };
+    assert!(unsigned(EntryBody::RuleAdd { rule: edge }).encode().is_ok());
+
+    // Decoding: bad UTF-8, an empty DN, over-long, truncated, trailing.
+    let body = |dn: &[u8], name: &[u8]| {
+        let mut b = vec![40u8; 16];
+        b.extend_from_slice(&(dn.len() as u32).to_be_bytes());
+        b.extend_from_slice(dn);
+        b.extend_from_slice(&(name.len() as u32).to_be_bytes());
+        b.extend_from_slice(name);
+        b.push(1);
+        b.push(1);
+        b
+    };
+    assert!(LogEntry::from_bytes(&raw(1, 6, &body(b"cn=a", b""))).is_ok());
+    for bad in [
+        body(&[0xFF, 0xFE], b""),
+        body(b"cn=a", &[0xC3]),
+        body(b"", b"n"),
+        body("x".repeat(MAX_GROUP_DN_LEN + 1).as_bytes(), b""),
+        body(b"cn=a", "y".repeat(MAX_GROUP_NAME_LEN + 1).as_bytes()),
+    ] {
+        assert_eq!(
+            LogEntry::from_bytes(&raw(1, 6, &bad)).unwrap_err(),
+            LogError::Malformed
+        );
+    }
+    let mut short = body(b"cn=a", b"");
+    short.pop();
+    short.pop();
+    let mut trailing = body(b"cn=a", b"");
+    trailing.push(0);
+    for bad in [short, trailing] {
+        assert_eq!(
+            LogEntry::from_bytes(&raw(1, 6, &bad)).unwrap_err(),
+            LogError::Malformed
+        );
+    }
+    // rule_remove: exactly 16 bytes.
+    assert!(LogEntry::from_bytes(&raw(1, 7, &[1; 16])).is_ok());
+    for len in [0, 15, 17] {
+        assert_eq!(
+            LogEntry::from_bytes(&raw(1, 7, &vec![1; len])).unwrap_err(),
+            LogError::Malformed
+        );
+    }
+}
+
 #[test]
 fn encoding_layout_is_as_documented() {
     let u = UnsignedEntry {
@@ -325,6 +613,7 @@ fn encode_rejects_non_canonical_entries() {
             role: Role::Viewer,
             scope,
             ck_commits,
+            via_rules: Vec::new(),
         })
     };
     let bad = [
@@ -577,6 +866,12 @@ fn arb_scope() -> impl Strategy<Value = (Scope, Vec<CkCommitment>)> {
     ]
 }
 
+/// Strictly ascending rule ids, possibly none.
+fn arb_via() -> impl Strategy<Value = Vec<Uuid>> {
+    prop::collection::btree_set(any::<[u8; 16]>(), 0..4)
+        .prop_map(|s| s.into_iter().map(Uuid::from_bytes).collect())
+}
+
 fn arb_body() -> impl Strategy<Value = EntryBody> {
     prop_oneof![
         (
@@ -599,26 +894,49 @@ fn arb_body() -> impl Strategy<Value = EntryBody> {
                     }
                 }
             ),
-        (arb_uuid(), arb_keys(), arb_role(), arb_scope()).prop_map(
-            |(user, keys, role, (scope, ck_commits))| {
+        (arb_uuid(), arb_keys(), arb_role(), arb_scope(), arb_via()).prop_map(
+            |(user, keys, role, (scope, ck_commits), via_rules)| {
                 EntryBody::Add {
                     user,
                     keys,
                     role,
                     scope,
                     ck_commits,
+                    via_rules,
                 }
             }
         ),
-        (arb_uuid(), arb_role(), arb_scope()).prop_map(|(user, role, (scope, ck_commits))| {
-            EntryBody::Change {
-                user,
-                role,
-                scope,
-                ck_commits,
+        (arb_uuid(), arb_role(), arb_scope(), arb_via()).prop_map(
+            |(user, role, (scope, ck_commits), via_rules)| {
+                EntryBody::Change {
+                    user,
+                    role,
+                    scope,
+                    ck_commits,
+                    via_rules,
+                }
             }
-        }),
+        ),
         arb_uuid().prop_map(|user| EntryBody::Remove { user }),
+        arb_uuid().prop_map(|rule_id| EntryBody::RuleRemove { rule_id }),
+        (
+            arb_uuid(),
+            "[a-z=,]{1,40}",
+            "\\PC{0,20}",
+            arb_role(),
+            arb_scope()
+        )
+            .prop_map(
+                |(id, group_dn, group_name, role, (scope, _))| EntryBody::RuleAdd {
+                    rule: Rule {
+                        id,
+                        group_dn,
+                        group_name,
+                        role,
+                        scope,
+                    },
+                }
+            ),
         (
             any::<u32>(),
             any::<[u8; 32]>(),
diff --git a/crates/vault-log/src/error.rs b/crates/vault-log/src/error.rs
index bef7b13d7838794841f8ceb283378ed221fbe3f1..269ec6f071d4e2b70ff541a525d8b0133474253a 100644
--- a/crates/vault-log/src/error.rs
+++ b/crates/vault-log/src/error.rs
@@ -55,6 +55,18 @@ pub enum LogError {
     /// A key id is not the previous one plus one.
     #[error("bad key id")]
     BadKeyId,
+    /// A rule id is not a live rule.
+    #[error("unknown rule")]
+    UnknownRule,
+    /// A rule id was used before in this log (a removed rule's id stays used).
+    #[error("rule id already used")]
+    RuleIdReused,
+    /// A rule may not grant the Manager role.
+    #[error("a rule cannot grant the manager role")]
+    RuleRoleNotAllowed,
+    /// An entry's role and scope are not the result of the rules it cites.
+    #[error("role and scope do not match the cited rules")]
+    RuleMismatch,
     /// The log ends before a remembered checkpoint.
     #[error("log is behind a remembered checkpoint")]
     Rollback,
diff --git a/crates/vault-log/src/lib.rs b/crates/vault-log/src/lib.rs
index f4754e275d621295b41f8d2a69654d4f0a1af4a0..69c893f3a3dae9dc0b8adc0ab8978a5711d933b8 100644
--- a/crates/vault-log/src/lib.rs
+++ b/crates/vault-log/src/lib.rs
@@ -25,8 +25,19 @@
 //! 4 Remove   user 16
 //! 5 Rotate   key_id u32 ‖ vk_commit 32 ‖ cak_key_id u32 ‖ cak_commit 32
 //!              ‖ member_count u32 ‖ (user 16 ‖ ck_commits)*
+//! 6 RuleAdd  rule_id 16 ‖ dn_len u32 ‖ group_dn ‖ name_len u32 ‖ group_name
+//!              ‖ role u8 ‖ scope
+//! 7 RuleRemove  rule_id 16
+//! 8 Add via rules     the kind 2 body ‖ count u32 ‖ rule_ids 16*
+//! 9 Change via rules  the kind 3 body ‖ count u32 ‖ rule_ids 16*
 //! ```
 //!
+//! An `Add` or `Change` with no `via_rules` is kind 2 or 3, byte-identical to
+//! the format before group rules; with `via_rules` it is kind 8 or 9. The
+//! rule ids are non-empty and strictly ascending. A rule's `group_dn` and
+//! `group_name` are UTF-8 (at most 1024 and 256 bytes), `group_dn` non-empty,
+//! and a Selected scope in a rule carries ids only, strictly ascending.
+//!
 //! `role` is 1 Viewer, 2 Editor, 3 Manager. `scope` is a tag (0 All, 1 None,
 //! 2 Selected) and, for Selected, `count u32 ‖ ids 16*`. `ck_commits` is
 //! `count u32 ‖ (credential_id 16 ‖ commitment 32)*`.
@@ -62,7 +73,10 @@ mod types;
 pub use entry::{EntryBody, LogEntry, UnsignedEntry};
 pub use error::LogError;
 pub use replay::{check_checkpoint, genesis_entry, replay, Checkpoint, LogState, Member};
-pub use types::{CkCommitment, Commitment, MemberCks, PublicKeys, Role, Scope};
+pub use types::{
+    rule_result, CkCommitment, Commitment, MemberCks, PublicKeys, Role, Rule, Scope,
+    MAX_GROUP_DN_LEN, MAX_GROUP_NAME_LEN,
+};
 
 /// The entry format version.
 pub const LOG_VERSION: u8 = 1;
diff --git a/crates/vault-log/src/replay.rs b/crates/vault-log/src/replay.rs
index 71968707772780c0c54a81d4b228c2492fc54bf5..aeb98f47b595b7f68247ecc549fcac2a0f2c4387 100644
--- a/crates/vault-log/src/replay.rs
+++ b/crates/vault-log/src/replay.rs
@@ -2,11 +2,13 @@
 //! entry may follow the log so far, the state they build, and checkpoint
 //! checks against a remembered head.
 
-use std::collections::BTreeMap;
+use std::collections::{BTreeMap, BTreeSet};
 
 use uuid::Uuid;
 
-use crate::types::{CkCommitment, Commitment, MemberCks, PublicKeys, Role, Scope};
+use crate::types::{
+    rule_result, CkCommitment, Commitment, MemberCks, PublicKeys, Role, Rule, Scope,
+};
 use crate::{EntryBody, Hash, LogEntry, LogError, UnsignedEntry, GENESIS_PREV_HASH};
 
 /// One member as the log has left them.
@@ -20,6 +22,19 @@ pub struct Member {
     pub scope: Scope,
     /// Commitments to the credential keys they hold, strictly ascending by id.
     pub ck_commits: Vec<CkCommitment>,
+    /// The rules that grant the membership, from the member's latest `add` or
+    /// `change`; empty for a manual membership. A later `rule_remove` leaves
+    /// these ids (and the membership) as they are: the member keeps citing a
+    /// dead rule until a `change` or `remove` replaces the membership, which
+    /// the server arranges when the user no longer matches a live rule.
+    pub via_rules: Vec<Uuid>,
+}
+
+impl Member {
+    /// Whether the membership is kept by group rules (`via_rules` is not empty).
+    pub fn rule_managed(&self) -> bool {
+        !self.via_rules.is_empty()
+    }
 }
 
 /// The vault's membership and key commitments after some prefix of the log.
@@ -31,6 +46,10 @@ pub struct LogState {
     pub creator: Uuid,
     /// Current members by user id.
     pub members: BTreeMap<Uuid, Member>,
+    /// The live group rules by id.
+    pub rules: BTreeMap<Uuid, Rule>,
+    /// Every rule id the log has ever used, removed ones included.
+    used_rule_ids: BTreeSet<Uuid>,
     /// Id of the current vault key.
     pub key_id: u32,
     /// Commitment to the current vault key.
@@ -57,7 +76,9 @@ pub struct Checkpoint {
 /// What a validated entry does to the state; applying it cannot fail.
 enum Effect<'a> {
     Add(Uuid, Member),
-    Change(Uuid, Role, &'a Scope, &'a [CkCommitment]),
+    Change(Uuid, Role, &'a Scope, &'a [CkCommitment], &'a [Uuid]),
+    RuleAdd(&'a Rule),
+    RuleRemove(Uuid),
     Remove(Uuid),
     Rotate {
         key_id: u32,
@@ -100,11 +121,14 @@ impl LogState {
             role: Role::Manager,
             scope: Scope::All,
             ck_commits: Vec::new(),
+            via_rules: Vec::new(),
         };
         Ok(LogState {
             vault_id: u.vault_id,
             creator: *creator,
             members: BTreeMap::from([(*creator, creator_member)]),
+            rules: BTreeMap::new(),
+            used_rule_ids: BTreeSet::new(),
             key_id: *key_id,
             vk_commit: *vk_commit,
             cak_key_id: *cak_key_id,
@@ -122,11 +146,19 @@ impl LogState {
             Effect::Add(user, member) => {
                 self.members.insert(user, member);
             }
-            Effect::Change(user, role, scope, ck_commits) => {
+            Effect::RuleAdd(rule) => {
+                self.used_rule_ids.insert(rule.id);
+                self.rules.insert(rule.id, rule.clone());
+            }
+            Effect::RuleRemove(id) => {
+                self.rules.remove(&id);
+            }
+            Effect::Change(user, role, scope, ck_commits, via_rules) => {
                 if let Some(m) = self.members.get_mut(&user) {
                     m.role = role;
                     m.scope = scope.clone();
                     m.ck_commits = ck_commits.to_vec();
+                    m.via_rules = via_rules.to_vec();
                 }
             }
             Effect::Remove(user) => {
@@ -186,11 +218,13 @@ impl LogState {
                 role,
                 scope,
                 ck_commits,
+                via_rules,
             } => {
                 if self.members.contains_key(user) {
                     return Err(LogError::AlreadyMember);
                 }
                 check_manager_scope(*role, scope)?;
+                self.check_via_rules(via_rules, *role, scope)?;
                 Ok(Effect::Add(
                     *user,
                     Member {
@@ -198,6 +232,7 @@ impl LogState {
                         role: *role,
                         scope: scope.clone(),
                         ck_commits: ck_commits.clone(),
+                        via_rules: via_rules.clone(),
                     },
                 ))
             }
@@ -206,15 +241,32 @@ impl LogState {
                 role,
                 scope,
                 ck_commits,
+                via_rules,
             } => {
                 if !self.members.contains_key(user) {
                     return Err(LogError::UnknownMember);
                 }
                 check_manager_scope(*role, scope)?;
+                self.check_via_rules(via_rules, *role, scope)?;
                 if *role != Role::Manager && self.is_last_manager(*user) {
                     return Err(LogError::NoManager);
                 }
-                Ok(Effect::Change(*user, *role, scope, ck_commits))
+                Ok(Effect::Change(*user, *role, scope, ck_commits, via_rules))
+            }
+            EntryBody::RuleAdd { rule } => {
+                if self.used_rule_ids.contains(&rule.id) {
+                    return Err(LogError::RuleIdReused);
+                }
+                if rule.role == Role::Manager {
+                    return Err(LogError::RuleRoleNotAllowed);
+                }
+                Ok(Effect::RuleAdd(rule))
+            }
+            EntryBody::RuleRemove { rule_id } => {
+                if !self.rules.contains_key(rule_id) {
+                    return Err(LogError::UnknownRule);
+                }
+                Ok(Effect::RuleRemove(*rule_id))
             }
             EntryBody::Remove { user } => {
                 if !self.members.contains_key(user) {
@@ -249,6 +301,27 @@ impl LogState {
         }
     }
 
+    /// Every cited rule is live, and the role and scope are the strongest
+    /// result of exactly those rules. Nothing to check for a manual entry.
+    fn check_via_rules(
+        &self,
+        via_rules: &[Uuid],
+        role: Role,
+        scope: &Scope,
+    ) -> Result<(), LogError> {
+        if via_rules.is_empty() {
+            return Ok(());
+        }
+        let rules = via_rules
+            .iter()
+            .map(|id| self.rules.get(id).ok_or(LogError::UnknownRule))
+            .collect::<Result<Vec<_>, _>>()?;
+        match rule_result(rules) {
+            Some((r, s)) if r == role && s == *scope => Ok(()),
+            _ => Err(LogError::RuleMismatch),
+        }
+    }
+
     /// The listed members must be exactly the members with a Selected scope,
     /// each with commitments for exactly their scope's credentials. Only the
     /// ids can be checked here: the log never sees keys, so a member's app
diff --git a/crates/vault-log/src/replay/tests.rs b/crates/vault-log/src/replay/tests.rs
index fc6439b5e507ed2860f5433de6069f047c7ce249..86ac0b6841d638c4da77e62f8fddc4aea09d5fde 100644
--- a/crates/vault-log/src/replay/tests.rs
+++ b/crates/vault-log/src/replay/tests.rs
@@ -2,7 +2,7 @@ use ed25519_dalek::{Signer, SigningKey};
 use proptest::prelude::*;
 
 use super::*;
-use crate::MemberCks;
+use crate::{MemberCks, Rule};
 
 fn id(n: u8) -> Uuid {
     Uuid::from_bytes([n; 16])
@@ -72,6 +72,7 @@ fn add(user: u8, role: Role, scope: (Scope, Vec<CkCommitment>)) -> EntryBody {
         role,
         scope: scope.0,
         ck_commits: scope.1,
+        via_rules: Vec::new(),
     }
 }
 
@@ -81,6 +82,7 @@ fn change(user: u8, role: Role, scope: (Scope, Vec<CkCommitment>)) -> EntryBody
         role,
         scope: scope.0,
         ck_commits: scope.1,
+        via_rules: Vec::new(),
     }
 }
 
@@ -162,6 +164,7 @@ fn genesis_builds_the_state() {
             role: Role::Manager,
             scope: Scope::All,
             ck_commits: vec![],
+            via_rules: Vec::new(),
         })
     );
     assert_eq!(s.members.len(), 1);
@@ -358,6 +361,7 @@ fn add_applies_and_rejects_existing_members() {
             role: Role::Editor,
             scope: Scope::None,
             ck_commits: vec![],
+            via_rules: Vec::new(),
         })
     );
     assert_eq!(s.member(id(3)).unwrap().ck_commits, cks(&[10, 11]));
@@ -715,3 +719,378 @@ proptest! {
         }
     }
 }
+
+// Group rules
+
+fn rule(n: u8, role: Role, scope: Scope) -> Rule {
+    Rule {
+        id: id(n),
+        group_dn: format!("cn=group{n},ou=groups,dc=halo,dc=test"),
+        group_name: format!("group{n}"),
+        role,
+        scope,
+    }
+}
+
+fn rule_add(n: u8, role: Role, scope: Scope) -> EntryBody {
+    EntryBody::RuleAdd {
+        rule: rule(n, role, scope),
+    }
+}
+
+fn rule_remove(n: u8) -> EntryBody {
+    EntryBody::RuleRemove { rule_id: id(n) }
+}
+
+fn add_via(user: u8, role: Role, scope: (Scope, Vec<CkCommitment>), via: &[u8]) -> EntryBody {
+    match add(user, role, scope) {
+        EntryBody::Add {
+            user,
+            keys,
+            role,
+            scope,
+            ck_commits,
+            ..
+        } => EntryBody::Add {
+            user,
+            keys,
+            role,
+            scope,
+            ck_commits,
+            via_rules: via.iter().map(|&n| id(n)).collect(),
+        },
+        _ => unreachable!(),
+    }
+}
+
+fn change_via(user: u8, role: Role, scope: (Scope, Vec<CkCommitment>), via: &[u8]) -> EntryBody {
+    match change(user, role, scope) {
+        EntryBody::Change {
+            user,
+            role,
+            scope,
+            ck_commits,
+            ..
+        } => EntryBody::Change {
+            user,
+            role,
+            scope,
+            ck_commits,
+            via_rules: via.iter().map(|&n| id(n)).collect(),
+        },
+        _ => unreachable!(),
+    }
+}
+
+/// `team()` plus live rules 20 (Viewer, All), 21 (Editor, Selected [10]) and
+/// 22 (Viewer, Selected [11]).
+fn with_rules() -> (LogState, Vec<LogEntry>) {
+    let (mut s, mut l) = team();
+    push(&mut s, &mut l, 1, rule_add(20, Role::Viewer, Scope::All)).unwrap();
+    push(
+        &mut s,
+        &mut l,
+        1,
+        rule_add(21, Role::Editor, selected(&[10]).0),
+    )
+    .unwrap();
+    push(
+        &mut s,
+        &mut l,
+        1,
+        rule_add(22, Role::Viewer, selected(&[11]).0),
+    )
+    .unwrap();
+    (s, l)
+}
+
+#[test]
+fn rule_add_and_remove_update_the_live_rules() {
+    let (s, l) = fresh();
+    assert!(s.rules.is_empty());
+    let (mut s, mut l2) = (s, l);
+    push(&mut s, &mut l2, 1, rule_add(20, Role::Viewer, Scope::All)).unwrap();
+    assert_eq!(
+        s.rules.get(&id(20)),
+        Some(&rule(20, Role::Viewer, Scope::All))
+    );
+    assert_eq!(s.head_seq, 1);
+    push(&mut s, &mut l2, 1, rule_remove(20)).unwrap();
+    assert!(s.rules.is_empty());
+    // A full replay agrees.
+    assert_eq!(replay(id(VAULT), &l2).unwrap(), s);
+}
+
+#[test]
+fn rule_entries_need_a_manager_signer() {
+    let (s, _) = with_rules();
+    for body in [rule_add(30, Role::Viewer, Scope::None), rule_remove(20)] {
+        assert_fails(&s, 2, body.clone(), LogError::NotAuthorized);
+        assert_fails(&s, 3, body.clone(), LogError::NotAuthorized);
+        // Not a member at all.
+        assert_fails(&s, 9, body, LogError::NotAuthorized);
+    }
+}
+
+#[test]
+fn rule_add_refuses_a_reused_id_even_after_removal() {
+    let (mut s, mut l) = with_rules();
+    assert_fails(
+        &s,
+        1,
+        rule_add(20, Role::Editor, Scope::None),
+        LogError::RuleIdReused,
+    );
+    push(&mut s, &mut l, 1, rule_remove(20)).unwrap();
+    assert_fails(
+        &s,
+        1,
+        rule_add(20, Role::Viewer, Scope::All),
+        LogError::RuleIdReused,
+    );
+    // The used-id memory is rebuilt by replay.
+    let fresh_state = replay(id(VAULT), &l).unwrap();
+    assert_fails(
+        &fresh_state,
+        1,
+        rule_add(20, Role::Viewer, Scope::All),
+        LogError::RuleIdReused,
+    );
+}
+
+#[test]
+fn rule_add_refuses_a_manager_rule() {
+    let (s, _) = fresh();
+    assert_fails(
+        &s,
+        1,
+        rule_add(20, Role::Manager, Scope::All),
+        LogError::RuleRoleNotAllowed,
+    );
+}
+
+#[test]
+fn rule_remove_needs_a_live_rule() {
+    let (mut s, mut l) = with_rules();
+    assert_fails(&s, 1, rule_remove(99), LogError::UnknownRule);
+    push(&mut s, &mut l, 1, rule_remove(20)).unwrap();
+    assert_fails(&s, 1, rule_remove(20), LogError::UnknownRule);
+}
+
+#[test]
+fn add_via_rules_checks_the_rules_and_the_result() {
+    let (mut s, mut l) = with_rules();
+    // Unknown rule.
+    assert_fails(
+        &s,
+        1,
+        add_via(4, Role::Viewer, (Scope::All, vec![]), &[99]),
+        LogError::UnknownRule,
+    );
+    // Wrong role, wrong scope.
+    assert_fails(
+        &s,
+        1,
+        add_via(4, Role::Editor, (Scope::All, vec![]), &[20]),
+        LogError::RuleMismatch,
+    );
+    assert_fails(
+        &s,
+        1,
+        add_via(4, Role::Viewer, (Scope::None, vec![]), &[20]),
+        LogError::RuleMismatch,
+    );
+    // A Selected result needs the right ids.
+    assert_fails(
+        &s,
+        1,
+        add_via(4, Role::Editor, selected(&[10, 11]), &[21]),
+        LogError::RuleMismatch,
+    );
+    // Cited rules are the whole story: a stronger result of rules not cited is not ok.
+    assert_fails(
+        &s,
+        1,
+        add_via(4, Role::Editor, (Scope::All, vec![]), &[21, 22]),
+        LogError::RuleMismatch,
+    );
+    // Right: Editor over Viewer, All over Selected.
+    push(
+        &mut s,
+        &mut l,
+        1,
+        add_via(4, Role::Editor, (Scope::All, vec![]), &[20, 21]),
+    )
+    .unwrap();
+    let m = s.member(id(4)).unwrap();
+    assert_eq!(m.via_rules, vec![id(20), id(21)]);
+    assert!(m.rule_managed());
+    // Selected union, sorted, with commitments as for any add.
+    push(
+        &mut s,
+        &mut l,
+        1,
+        add_via(5, Role::Editor, selected(&[10, 11]), &[21, 22]),
+    )
+    .unwrap();
+    assert_eq!(s.member(id(5)).unwrap().ck_commits, cks(&[10, 11]));
+    assert_eq!(replay(id(VAULT), &l).unwrap(), s);
+}
+
+#[test]
+fn add_via_rules_keeps_the_usual_add_rules() {
+    let (s, _) = with_rules();
+    assert_fails(
+        &s,
+        1,
+        add_via(2, Role::Viewer, (Scope::All, vec![]), &[20]),
+        LogError::AlreadyMember,
+    );
+    assert_fails(
+        &s,
+        2,
+        add_via(4, Role::Viewer, (Scope::All, vec![]), &[20]),
+        LogError::NotAuthorized,
+    );
+}
+
+#[test]
+fn change_via_rules_checks_the_rules_and_the_result() {
+    let (mut s, mut l) = with_rules();
+    assert_fails(
+        &s,
+        1,
+        change_via(2, Role::Viewer, (Scope::All, vec![]), &[99]),
+        LogError::UnknownRule,
+    );
+    assert_fails(
+        &s,
+        1,
+        change_via(2, Role::Editor, (Scope::All, vec![]), &[20]),
+        LogError::RuleMismatch,
+    );
+    assert_fails(
+        &s,
+        1,
+        change_via(9, Role::Viewer, (Scope::All, vec![]), &[20]),
+        LogError::UnknownMember,
+    );
+    push(
+        &mut s,
+        &mut l,
+        1,
+        change_via(2, Role::Viewer, (Scope::All, vec![]), &[20]),
+    )
+    .unwrap();
+    assert_eq!(s.member(id(2)).unwrap().via_rules, vec![id(20)]);
+    // Narrowing through a rule change updates via_rules too.
+    push(
+        &mut s,
+        &mut l,
+        1,
+        change_via(2, Role::Viewer, selected(&[11]), &[22]),
+    )
+    .unwrap();
+    assert_eq!(s.member(id(2)).unwrap().via_rules, vec![id(22)]);
+    assert_eq!(replay(id(VAULT), &l).unwrap(), s);
+}
+
+#[test]
+fn a_removed_rule_cannot_be_cited_but_members_keep_their_state() {
+    let (mut s, mut l) = with_rules();
+    push(
+        &mut s,
+        &mut l,
+        1,
+        add_via(4, Role::Viewer, (Scope::All, vec![]), &[20]),
+    )
+    .unwrap();
+    push(&mut s, &mut l, 1, rule_remove(20)).unwrap();
+    // The member stays (the server decides on departure); the log does not auto-remove.
+    assert_eq!(s.member(id(4)).unwrap().via_rules, vec![id(20)]);
+    assert_fails(
+        &s,
+        1,
+        add_via(5, Role::Viewer, (Scope::All, vec![]), &[20]),
+        LogError::UnknownRule,
+    );
+}
+
+#[test]
+fn a_manual_change_makes_a_rule_managed_member_manual() {
+    let (mut s, mut l) = with_rules();
+    push(
+        &mut s,
+        &mut l,
+        1,
+        add_via(4, Role::Viewer, (Scope::All, vec![]), &[20]),
+    )
+    .unwrap();
+    assert!(s.member(id(4)).unwrap().rule_managed());
+    push(
+        &mut s,
+        &mut l,
+        1,
+        change(4, Role::Viewer, (Scope::All, vec![])),
+    )
+    .unwrap();
+    let m = s.member(id(4)).unwrap();
+    assert!(!m.rule_managed());
+    assert!(m.via_rules.is_empty());
+    assert_eq!(replay(id(VAULT), &l).unwrap(), s);
+    // Manual members are manual from the start.
+    assert!(!s.member(id(2)).unwrap().rule_managed());
+}
+
+#[test]
+fn remove_drops_a_rule_managed_member() {
+    let (mut s, mut l) = with_rules();
+    push(
+        &mut s,
+        &mut l,
+        1,
+        add_via(4, Role::Viewer, (Scope::All, vec![]), &[20]),
+    )
+    .unwrap();
+    push(&mut s, &mut l, 1, remove(4)).unwrap();
+    assert!(s.member(id(4)).is_none());
+}
+
+#[test]
+fn rules_survive_rotation() {
+    let (mut s, mut l) = with_rules();
+    push(
+        &mut s,
+        &mut l,
+        1,
+        add_via(4, Role::Viewer, (Scope::All, vec![]), &[20]),
+    )
+    .unwrap();
+    let before_rules = s.rules.clone();
+    push(&mut s, &mut l, 1, rotate(2, &[(3, &[10, 11])])).unwrap();
+    assert_eq!(s.rules, before_rules);
+    assert_eq!(s.member(id(4)).unwrap().via_rules, vec![id(20)]);
+    // A rotated log can still cite its rules and refuse reuse.
+    push(
+        &mut s,
+        &mut l,
+        1,
+        add_via(5, Role::Viewer, (Scope::All, vec![]), &[20]),
+    )
+    .unwrap();
+    assert_fails(
+        &s,
+        1,
+        rule_add(20, Role::Viewer, Scope::All),
+        LogError::RuleIdReused,
+    );
+}
+
+#[test]
+fn rule_entries_cannot_precede_genesis_rules() {
+    // A rule entry has the usual chain checks.
+    let (s, _) = fresh();
+    let mut u = s.next_entry(id(1), 0, rule_add(20, Role::Viewer, Scope::All));
+    u.seq = 5;
+    assert_apply_fails(&s, &sign_as(1, u), LogError::BadSequence);
+}
diff --git a/crates/vault-log/src/types.rs b/crates/vault-log/src/types.rs
index d227c3a884b12891fa22f6204411f605aa40eac2..8c3429d71d148073f1fed60cdcb3c50c0476f91c 100644
--- a/crates/vault-log/src/types.rs
+++ b/crates/vault-log/src/types.rs
@@ -107,3 +107,137 @@ pub struct MemberCks {
     /// Their new credential-key commitments, strictly ascending by id.
     pub ck_commits: Vec<CkCommitment>,
 }
+
+/// Longest allowed [`Rule::group_dn`], in bytes of UTF-8.
+pub const MAX_GROUP_DN_LEN: usize = 1024;
+/// Longest allowed [`Rule::group_name`], in bytes of UTF-8.
+pub const MAX_GROUP_NAME_LEN: usize = 256;
+
+/// A group rule's grant: members of the directory group get `role` and
+/// `scope` in the vault. The role is Viewer or Editor (replay refuses a
+/// Manager rule). A `Selected` scope names credential ids only; the `add` or
+/// `change` that fulfils the rule carries the key commitments.
+#[derive(Debug, Clone, PartialEq, Eq, Hash)]
+pub struct Rule {
+    /// The rule's id; never reused in one log, even after removal.
+    pub id: Uuid,
+    /// The directory group's DN: non-empty, at most [`MAX_GROUP_DN_LEN`] bytes.
+    pub group_dn: String,
+    /// The group's display name, at most [`MAX_GROUP_NAME_LEN`] bytes.
+    /// Display only.
+    pub group_name: String,
+    /// The role granted.
+    pub role: Role,
+    /// The scope granted; a `Selected` scope's ids are strictly ascending.
+    pub scope: Scope,
+}
+
+/// The strongest result of several rules (spec §5.3): the highest role, and
+/// the widest scope: All over Selected (the sorted union of the rules'
+/// ids) over None. `None` when there are no rules.
+pub fn rule_result<'a>(rules: impl IntoIterator<Item = &'a Rule>) -> Option<(Role, Scope)> {
+    let mut role: Option<Role> = None;
+    let mut all = false;
+    let mut union: Option<std::collections::BTreeSet<Uuid>> = None;
+    for rule in rules {
+        role = Some(role.map_or(rule.role, |r| r.max(rule.role)));
+        match &rule.scope {
+            Scope::All => all = true,
+            Scope::None => {}
+            Scope::Selected(ids) => union.get_or_insert_with(Default::default).extend(ids),
+        }
+    }
+    let role = role?;
+    let scope = if all {
+        Scope::All
+    } else if let Some(ids) = union {
+        Scope::Selected(ids.into_iter().collect())
+    } else {
+        Scope::None
+    };
+    Some((role, scope))
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    fn id(n: u8) -> Uuid {
+        Uuid::from_bytes([n; 16])
+    }
+
+    fn rule(n: u8, role: Role, scope: Scope) -> Rule {
+        Rule {
+            id: id(n),
+            group_dn: format!("cn=g{n}"),
+            group_name: String::new(),
+            role,
+            scope,
+        }
+    }
+
+    fn sel(ids: &[u8]) -> Scope {
+        Scope::Selected(ids.iter().map(|&n| id(n)).collect())
+    }
+
+    #[test]
+    fn no_rules_no_result() {
+        assert_eq!(rule_result(&[]), None);
+    }
+
+    #[test]
+    fn one_rule_is_its_own_result() {
+        let r = rule(1, Role::Viewer, sel(&[3]));
+        assert_eq!(rule_result([&r]), Some((Role::Viewer, sel(&[3]))));
+    }
+
+    #[test]
+    fn editor_beats_viewer() {
+        let rules = [
+            rule(1, Role::Viewer, Scope::None),
+            rule(2, Role::Editor, Scope::None),
+        ];
+        assert_eq!(&rule_result(&rules), &Some((Role::Editor, Scope::None)));
+    }
+
+    #[test]
+    fn all_beats_selected_beats_none() {
+        let a = rule(1, Role::Viewer, Scope::All);
+        let s = rule(2, Role::Viewer, sel(&[1]));
+        let n = rule(3, Role::Viewer, Scope::None);
+        assert_eq!(rule_result([&n, &s, &a]).unwrap().1, Scope::All);
+        assert_eq!(rule_result([&n, &s]).unwrap().1, sel(&[1]));
+        assert_eq!(rule_result([&n]).unwrap().1, Scope::None);
+        assert_eq!(rule_result([&n, &n]).unwrap().1, Scope::None);
+    }
+
+    #[test]
+    fn selected_unions_sorted_and_deduplicated() {
+        let rules = [
+            rule(1, Role::Viewer, sel(&[5, 9])),
+            rule(2, Role::Viewer, sel(&[2, 5])),
+        ];
+        assert_eq!(rule_result(&rules).unwrap().1, sel(&[2, 5, 9]));
+    }
+
+    #[test]
+    fn empty_selected_beats_none() {
+        let rules = [
+            rule(1, Role::Viewer, Scope::None),
+            rule(2, Role::Viewer, sel(&[])),
+        ];
+        assert_eq!(rule_result(&rules).unwrap().1, sel(&[]));
+    }
+
+    #[test]
+    fn order_does_not_matter() {
+        let rules = [
+            rule(1, Role::Editor, sel(&[7])),
+            rule(2, Role::Viewer, sel(&[1])),
+            rule(3, Role::Viewer, Scope::None),
+        ];
+        let mut rev = rules.clone();
+        rev.reverse();
+        assert_eq!(rule_result(&rules), rule_result(&rev));
+    }
+}
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
feat(vault-log): add group rule entries and rule-granted membership

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````

### Task 2: feat(ldap-testserver): add an in-process LDAP directory for tests

**Draft commit:** `201fb6d` (the tree this task must reproduce outside `docs/`).

**Files:**
- Modify `Cargo.lock`
- Modify `Cargo.toml`
- Create `crates/ldap-testserver/Cargo.toml`
- Create `crates/ldap-testserver/src/codec.rs`
- Create `crates/ldap-testserver/src/directory.rs`
- Create `crates/ldap-testserver/src/filter.rs`
- Create `crates/ldap-testserver/src/lib.rs`
- Create `crates/ldap-testserver/src/server.rs`
- Create `crates/ldap-testserver/tests/directory.rs`

**Interfaces:**
- Produces (`halo_ldap_testserver`): `Profile::{ActiveDirectory, Generic}`; `Directory` (`new`, `seeded`, `profile`, `base_dn`, `service_dn`, `add_user`, `set_password`, `set_disabled`, `rename`, `delete_user`, `add_group`, `add_member`, `remove_member`, `user`, `bind_count`); `DirUser { dn, username, id }`; `SERVICE_PASSWORD`, `SEED_PASSWORD`; `LdapTestServer::{start, url, directory, set_unreachable}`.
- Seed: `dana`, `eli`, `fay` (password `directory-pass`); groups `halo-users` (all three), `halo-ops` (dana and group `ops-inner`), `ops-inner` (eli), `halo-admins` (fay); service account `cn=halo-svc,ou=service,dc=halo,dc=test`.
- Workspace dependencies added: `ldap3` (0.12, `tls-rustls-ring`, no default features), `ldap3_proto`, `ldap3_lber`, `bytes`, `tokio-util`.

**Tests:** Against the real `ldap3` client: good, wrong, disabled and anonymous binds; searches by `sAMAccountName`, escaped binary `objectGUID` (also inside and, or and not) and `entryUUID`; nested groups through the in-chain rule; the bit-and disabled filter; size limits; the AD-only rules refused by the generic profile; controls refused; non-UTF-8 substring values refused without dropping the connection; garbage PDUs close the connection; mutations; unreachable; a poisoned lock.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 09d7a83dd2712000f51885fbe30e327b39b61f7a..7fb585ddf1c281c095dcf2da29542a69efdc2b45 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -200,6 +200,7 @@ dependencies = [
  "num-traits",
  "rusticata-macros",
  "thiserror 2.0.21",
+ "time",
 ]
 
 [[package]]
@@ -1032,6 +1033,7 @@ dependencies = [
  "asn1-rs",
  "displaydoc",
  "nom",
+ "num-bigint 0.4.8",
  "num-traits",
  "rusticata-macros",
 ]
@@ -1634,6 +1636,22 @@ dependencies = [
  "thiserror 2.0.21",
 ]
 
+[[package]]
+name = "halo-ldap-testserver"
+version = "0.1.0"
+dependencies = [
+ "bytes",
+ "futures-util",
+ "ldap3",
+ "ldap3_lber",
+ "ldap3_proto",
+ "rand 0.8.8",
+ "tokio",
+ "tokio-util",
+ "tracing",
+ "uuid",
+]
+
 [[package]]
 name = "halo-pikvm-testserver"
 version = "0.1.0"
@@ -3012,6 +3030,68 @@ version = "1.5.1"
 source = "registry+https://github.com/rust-lang/crates.io-index"
 checksum = "20870f649af7073d53e38067b2a84312175d56ea15217e1b15bc83506ec50afb"
 
+[[package]]
+name = "lber"
+version = "0.5.1"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "cbcf559624bfd9fe8d488329a8959766335a43a9b8b2cdd6a2c379fca02909a5"
+dependencies = [
+ "bytes",
+ "nom",
+]
+
+[[package]]
+name = "ldap3"
+version = "0.12.1"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "01fe89f5e7cfb7e4701e3a38ff9f00358e026a9aee940355d88ee9d81e5c7503"
+dependencies = [
+ "async-trait",
+ "bytes",
+ "futures",
+ "futures-util",
+ "lber",
+ "log",
+ "nom",
+ "percent-encoding",
+ "rustls",
+ "rustls-native-certs",
+ "thiserror 2.0.21",
+ "tokio",
+ "tokio-rustls",
+ "tokio-stream",
+ "tokio-util",
+ "url",
+ "x509-parser",
+]
+
+[[package]]
+name = "ldap3_lber"
+version = "0.9.0"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "604412430e6b31b59308bf535abda1cab41cbff8047f8c6054527ea8aa8a515c"
+dependencies = [
+ "bytes",
+ "nom",
+]
+
+[[package]]
+name = "ldap3_proto"
+version = "0.9.0"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "0c6ad762d9cf62b815ed8022a088c78733f7b25059ee76fe8cd0de8df609ebd6"
+dependencies = [
+ "base64 0.22.1",
+ "bytes",
+ "ldap3_lber",
+ "nom",
+ "peg",
+ "thiserror 2.0.21",
+ "tokio-util",
+ "tracing",
+ "uuid",
+]
+
 [[package]]
 name = "libc"
 version = "0.2.191"
@@ -3310,6 +3390,15 @@ dependencies = [
  "serde",
 ]
 
+[[package]]
+name = "oid-registry"
+version = "0.8.1"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "12f40cff3dde1b6087cc5d5f5d4d65712f34016a03ed60e9c08dcc392736b5b7"
+dependencies = [
+ "asn1-rs",
+]
+
 [[package]]
 name = "once_cell"
 version = "1.21.4"
@@ -3419,6 +3508,33 @@ dependencies = [
  "hmac 0.13.0",
 ]
 
+[[package]]
+name = "peg"
+version = "0.8.6"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "0aad070be5b63aa72103f2fcdd70a83adbd5e90112ce5b574171ff1c65501773"
+dependencies = [
+ "peg-macros",
+ "peg-runtime",
+]
+
+[[package]]
+name = "peg-macros"
+version = "0.8.6"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "ddd8ef6825cae95355031ae26a99b616a2a21f22ba2de0197c43dfb05acbe7ee"
+dependencies = [
+ "peg-runtime",
+ "proc-macro2",
+ "quote",
+]
+
+[[package]]
+name = "peg-runtime"
+version = "0.8.6"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "7011d97b484a5ebdc4b1fdb3b12d5e4bbbea56e9d22b688f2e79e04b65a7d8a6"
+
 [[package]]
 name = "pem"
 version = "3.0.6"
@@ -5048,6 +5164,17 @@ dependencies = [
  "tokio",
 ]
 
+[[package]]
+name = "tokio-stream"
+version = "0.1.19"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "a3d06f0b082ba57c26b79407372e57cf2a1e28124f78e9479fe80322cf53420b"
+dependencies = [
+ "futures-core",
+ "pin-project-lite",
+ "tokio",
+]
+
 [[package]]
 name = "tokio-tungstenite"
 version = "0.29.0"
@@ -6010,6 +6137,23 @@ dependencies = [
  "tls_codec",
 ]
 
+[[package]]
+name = "x509-parser"
+version = "0.18.1"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "d43b0f71ce057da06bc0851b23ee24f3f86190b07203dd8f567d0b706a185202"
+dependencies = [
+ "asn1-rs",
+ "data-encoding",
+ "der-parser",
+ "lazy_static",
+ "nom",
+ "oid-registry",
+ "rusticata-macros",
+ "thiserror 2.0.21",
+ "time",
+]
+
 [[package]]
 name = "yasna"
 version = "0.5.2"
diff --git a/Cargo.toml b/Cargo.toml
index d3686b26e5f38319b868c53957b18987c19433ef..311d508339ac494b243015e3fb2b2e474523a984 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -27,6 +27,7 @@ members = [
     "crates/sync-http",
     "crates/vault-log",
     "crates/server-testserver",
+    "crates/ldap-testserver",
 ]
 
 [workspace.package]
@@ -61,6 +62,7 @@ halo-server = { path = "crates/server" }
 halo-sync-http = { path = "crates/sync-http" }
 halo-vault-log = { path = "crates/vault-log" }
 halo-server-testserver = { path = "crates/server-testserver" }
+halo-ldap-testserver = { path = "crates/ldap-testserver" }
 uniffi = { version = "0.32", features = ["cli"] }
 serde = { version = "1", features = ["derive"] }
 serde_json = "1"
@@ -112,6 +114,12 @@ hyper = { version = "1", features = ["client", "http1"] }
 hyper-util = { version = "0.1", features = ["tokio"] }
 http-body-util = "0.1"
 rustls-platform-verifier = "0.6"
+# LDAP: the test directory serves with ldap3_proto; clients (server-ldap, tests) use ldap3 over our rustls (ring).
+ldap3_proto = "0.9"
+ldap3_lber = "0.9"
+bytes = "1"
+ldap3 = { version = "0.12", default-features = false, features = ["tls-rustls-ring"] }
+tokio-util = { version = "0.7", features = ["codec"] }
 
 # Start with focused safety checks; expand documentation lints as APIs are documented.
 # Keep warnings-as-errors in CI, so compiler updates do not break downstream users.
diff --git a/crates/ldap-testserver/Cargo.toml b/crates/ldap-testserver/Cargo.toml
new file mode 100644
index 0000000000000000000000000000000000000000..9f8da7a690a584ffa4828f66c08592f834a22307
--- /dev/null
+++ b/crates/ldap-testserver/Cargo.toml
@@ -0,0 +1,24 @@
+[package]
+name = "halo-ldap-testserver"
+version.workspace = true
+edition.workspace = true
+rust-version.workspace = true
+publish.workspace = true
+description = "In-process LDAP / Active Directory server for Halo's tests. Never shipped."
+
+[dependencies]
+ldap3_proto.workspace = true
+ldap3_lber.workspace = true
+bytes.workspace = true
+tokio.workspace = true
+tokio-util.workspace = true
+futures-util.workspace = true
+uuid.workspace = true
+tracing.workspace = true
+rand.workspace = true
+
+[dev-dependencies]
+ldap3.workspace = true
+
+[lints]
+workspace = true
diff --git a/crates/ldap-testserver/src/codec.rs b/crates/ldap-testserver/src/codec.rs
new file mode 100644
index 0000000000000000000000000000000000000000..b1881c6cf5716ad93cf6bee20df01eff37fed9ce
--- /dev/null
+++ b/crates/ldap-testserver/src/codec.rs
@@ -0,0 +1,163 @@
+//! `ldap3_proto`'s codec, made able to carry binary filter values.
+//!
+//! The stock decoder turns every equality value of a filter into a `String`
+//! and rejects requests whose value is not UTF-8, which is what an
+//! `(objectGUID=\xx\xx...)` filter holds. This wrapper parses the BER itself,
+//! rewrites each non-UTF-8 equality value into a marked string
+//! ([`MARK`] followed by one char per byte), and hands the result to
+//! `ldap3_proto`. [`filter_value_bytes`] undoes it.
+
+use std::io;
+
+use bytes::{Buf, BytesMut};
+use ldap3_lber::common::TagClass;
+use ldap3_lber::parse::{Parser, DEFAULT_MAX_BER_DEPTH};
+use ldap3_lber::structure::{StructureTag, PL};
+use ldap3_proto::proto::LdapMsg;
+use ldap3_proto::{LdapCodec, DEFAULT_MAX_BER_SIZE};
+use tokio_util::codec::{Decoder, Encoder};
+
+/// Private-use char that starts a rewritten binary value.
+pub(crate) const MARK: char = '\u{F8FF}';
+
+/// The bytes a filter value stands for: the original bytes of a rewritten
+/// binary value, otherwise the string's UTF-8 bytes.
+pub(crate) fn filter_value_bytes(value: &str) -> Vec<u8> {
+    match value.strip_prefix(MARK) {
+        Some(rest) => rest.chars().map(|c| c as u32 as u8).collect(),
+        None => value.as_bytes().to_vec(),
+    }
+}
+
+/// Whether a decoded value was a non-UTF-8 one rewritten by this codec.
+pub(crate) fn is_marked(value: &str) -> bool {
+    value.starts_with(MARK)
+}
+
+fn mark_if_binary(bytes: &mut Vec<u8>) {
+    if std::str::from_utf8(bytes).is_err() {
+        let marked: String = std::iter::once(MARK)
+            .chain(bytes.iter().map(|b| *b as char))
+            .collect();
+        *bytes = marked.into_bytes();
+    }
+}
+
+#[derive(Default)]
+pub(crate) struct Codec {
+    inner: LdapCodec,
+}
+
+impl Decoder for Codec {
+    type Item = LdapMsg;
+    type Error = io::Error;
+
+    fn decode(&mut self, buf: &mut BytesMut) -> io::Result<Option<LdapMsg>> {
+        if buf.len() > DEFAULT_MAX_BER_SIZE * 2 {
+            return Err(io::Error::new(
+                io::ErrorKind::OutOfMemory,
+                "request too large",
+            ));
+        }
+        let mut parser = Parser::new(DEFAULT_MAX_BER_DEPTH);
+        let (size, mut tag) = match parser.parse(buf) {
+            Ok((rem, tag)) => (buf.len() - rem.len(), tag),
+            Err(ldap3_lber::Err::Incomplete(_)) => return Ok(None),
+            Err(_) => return Err(io::Error::other("lber parser")),
+        };
+        if size > DEFAULT_MAX_BER_SIZE {
+            return Err(io::Error::new(
+                io::ErrorKind::OutOfMemory,
+                "request too large",
+            ));
+        }
+        buf.advance(size);
+        rewrite_message(&mut tag);
+        LdapMsg::try_from(tag).map(Some).map_err(io::Error::other)
+    }
+}
+
+impl Encoder<LdapMsg> for Codec {
+    type Error = io::Error;
+
+    fn encode(&mut self, msg: LdapMsg, buf: &mut BytesMut) -> io::Result<()> {
+        self.inner.encode(msg, buf)
+    }
+}
+
+/// `LDAPMessage ::= SEQUENCE { id, protocolOp, ... }`; a search request is
+/// `[APPLICATION 3]` with the filter as its seventh element.
+fn rewrite_message(msg: &mut StructureTag) {
+    let PL::C(parts) = &mut msg.payload else {
+        return;
+    };
+    let Some(op) = parts.get_mut(1) else { return };
+    if op.class != TagClass::Application || op.id != 3 {
+        return;
+    }
+    if let PL::C(fields) = &mut op.payload {
+        if let Some(filter) = fields.get_mut(6) {
+            rewrite_filter(filter);
+        }
+    }
+}
+
+fn rewrite_filter(f: &mut StructureTag) {
+    if f.class != TagClass::Context {
+        return;
+    }
+    match (f.id, &mut f.payload) {
+        // and, or
+        (0 | 1, PL::C(items)) => items.iter_mut().for_each(rewrite_filter),
+        // not
+        (2, PL::C(items)) => items.iter_mut().for_each(rewrite_filter),
+        // equalityMatch: attribute, value
+        (3, PL::C(items)) => {
+            if let Some(StructureTag {
+                payload: PL::P(bytes),
+                ..
+            }) = items.get_mut(1)
+            {
+                mark_if_binary(bytes);
+            }
+        }
+        // substrings: attribute, SEQUENCE of initial / any / final
+        (4, PL::C(items)) => {
+            if let Some(StructureTag {
+                payload: PL::C(parts),
+                ..
+            }) = items.get_mut(1)
+            {
+                for p in parts {
+                    if let PL::P(bytes) = &mut p.payload {
+                        mark_if_binary(bytes);
+                    }
+                }
+            }
+        }
+        // extensibleMatch: rule, type, value, dnAttributes (all primitive)
+        (9, PL::C(items)) => {
+            for p in items {
+                if let PL::P(bytes) = &mut p.payload {
+                    mark_if_binary(bytes);
+                }
+            }
+        }
+        _ => {}
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn marked_values_round_trip() {
+        let raw = [0x80u8, 0xff, 0x00, 0x41];
+        let marked: String = std::iter::once(MARK)
+            .chain(raw.iter().map(|b| *b as char))
+            .collect();
+        assert_eq!(filter_value_bytes(&marked), raw);
+        assert_eq!(filter_value_bytes("dana"), b"dana");
+    }
+}
diff --git a/crates/ldap-testserver/src/directory.rs b/crates/ldap-testserver/src/directory.rs
new file mode 100644
index 0000000000000000000000000000000000000000..754b6ccc95f8bda5cd97a199a6954d06c8f7adba
--- /dev/null
+++ b/crates/ldap-testserver/src/directory.rs
@@ -0,0 +1,480 @@
+//! The directory model: users, groups, and the entries they appear as.
+
+use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
+
+use rand::Rng;
+
+/// The service account's password ([`Directory::service_dn`]).
+pub const SERVICE_PASSWORD: &str = "service-pass";
+/// The password of the seeded users `dana`, `eli` and `fay`.
+pub const SEED_PASSWORD: &str = "directory-pass";
+
+/// Which kind of directory the server imitates.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum Profile {
+    /// `sAMAccountName`, `objectGUID`, `userAccountControl`, `memberOf`.
+    ActiveDirectory,
+    /// `uid`, `entryUUID`, `groupOfNames`, `pwdAccountLockedTime`.
+    Generic,
+}
+
+/// A user as a test sees it.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct DirUser {
+    /// The user's current DN.
+    pub dn: String,
+    /// The login name (`sAMAccountName` or `uid`).
+    pub username: String,
+    /// AD: the 16-byte `objectGUID`; generic: the `entryUUID` string's bytes.
+    pub id: Vec<u8>,
+}
+
+#[derive(Clone)]
+pub(crate) struct UserRec {
+    pub id: Vec<u8>,
+    pub username: String,
+    pub password: String,
+    pub disabled: bool,
+}
+
+#[derive(Clone)]
+pub(crate) struct GroupRec {
+    pub name: String,
+    pub members: Vec<String>,
+}
+
+pub(crate) struct State {
+    pub profile: Profile,
+    pub base: String,
+    pub users: Vec<UserRec>,
+    pub groups: Vec<GroupRec>,
+    pub bind_count: u64,
+}
+
+/// One directory entry as a search sees it.
+#[derive(Clone)]
+pub(crate) struct Entry {
+    pub dn: String,
+    pub attrs: Vec<(String, Vec<Vec<u8>>)>,
+}
+
+impl Entry {
+    pub fn get(&self, name: &str) -> Option<&Vec<Vec<u8>>> {
+        self.attrs
+            .iter()
+            .find(|(n, _)| n.eq_ignore_ascii_case(name))
+            .map(|(_, v)| v)
+    }
+}
+
+/// Lower-case, no spaces around `,` and `=`: for comparing DNs only.
+pub(crate) fn norm_dn(dn: &str) -> String {
+    dn.split(',')
+        .map(|rdn| {
+            rdn.split_once('=')
+                .map(|(k, v)| format!("{}={}", k.trim(), v.trim()))
+                .unwrap_or_else(|| rdn.trim().to_string())
+        })
+        .collect::<Vec<_>>()
+        .join(",")
+        .to_lowercase()
+}
+
+/// The live directory a test controls. Cheap to clone; clones share state.
+#[derive(Clone)]
+pub struct Directory {
+    pub(crate) state: Arc<Mutex<State>>,
+}
+
+impl Directory {
+    /// An empty directory with the given base DN, e.g. `dc=halo,dc=test`.
+    pub fn new(profile: Profile, base_dn: &str) -> Directory {
+        Directory {
+            state: Arc::new(Mutex::new(State {
+                profile,
+                base: base_dn.to_string(),
+                users: Vec::new(),
+                groups: Vec::new(),
+                bind_count: 0,
+            })),
+        }
+    }
+
+    /// The spec §9.1 seed data under `dc=halo,dc=test`: users `dana`, `eli`,
+    /// `fay` ([`SEED_PASSWORD`]); groups `halo-users` (all three), `halo-ops`
+    /// (`dana` and the group `ops-inner`), `ops-inner` (`eli`), `halo-admins`
+    /// (`fay`).
+    pub fn seeded(profile: Profile) -> Directory {
+        let d = Directory::new(profile, "dc=halo,dc=test");
+        let dana = d.add_user("dana", SEED_PASSWORD);
+        let eli = d.add_user("eli", SEED_PASSWORD);
+        let fay = d.add_user("fay", SEED_PASSWORD);
+        let users = d.add_group("halo-users");
+        let ops = d.add_group("halo-ops");
+        let inner = d.add_group("ops-inner");
+        let admins = d.add_group("halo-admins");
+        let _ = users;
+        for u in [&dana, &eli, &fay] {
+            d.add_member("halo-users", &u.dn);
+        }
+        d.add_member("halo-ops", &dana.dn);
+        d.add_member("halo-ops", &inner);
+        d.add_member("ops-inner", &eli.dn);
+        d.add_member("halo-admins", &fay.dn);
+        let _ = (ops, admins);
+        d
+    }
+
+    pub(crate) fn lock(&self) -> MutexGuard<'_, State> {
+        self.state.lock().unwrap_or_else(PoisonError::into_inner)
+    }
+
+    /// The profile.
+    pub fn profile(&self) -> Profile {
+        self.lock().profile
+    }
+
+    /// The base DN.
+    pub fn base_dn(&self) -> String {
+        self.lock().base.clone()
+    }
+
+    /// `cn=halo-svc,ou=service,<base>`; its password is [`SERVICE_PASSWORD`].
+    pub fn service_dn(&self) -> String {
+        format!("cn=halo-svc,ou=service,{}", self.base_dn())
+    }
+
+    /// Adds an enabled user under `ou=people,<base>`. Panics if the name is
+    /// taken (a test bug).
+    pub fn add_user(&self, username: &str, password: &str) -> DirUser {
+        let mut s = self.lock();
+        assert!(
+            !s.users
+                .iter()
+                .any(|u| u.username.eq_ignore_ascii_case(username)),
+            "user {username} exists"
+        );
+        let id = match s.profile {
+            Profile::ActiveDirectory => {
+                // Random bytes; the first is forced to be an invalid UTF-8 start
+                // byte, so the GUID is always genuinely binary (a client that
+                // reads it as text fails the way it would against real AD).
+                let mut id: Vec<u8> = rand::thread_rng().gen::<[u8; 16]>().to_vec();
+                id[0] |= 0x80;
+                id[0] &= 0xbf;
+                id
+            }
+            Profile::Generic => uuid::Uuid::new_v4().to_string().into_bytes(),
+        };
+        s.users.push(UserRec {
+            id,
+            username: username.to_string(),
+            password: password.to_string(),
+            disabled: false,
+        });
+        let rec = s.users.last().expect("just pushed").clone();
+        dir_user(&s, &rec)
+    }
+
+    /// Changes a user's password.
+    pub fn set_password(&self, username: &str, password: &str) {
+        self.with_user(username, |u| u.password = password.to_string());
+    }
+
+    /// Disables or enables a user. AD: `userAccountControl` 0x202 / 0x200;
+    /// generic: `pwdAccountLockedTime` present / absent.
+    pub fn set_disabled(&self, username: &str, disabled: bool) {
+        self.with_user(username, |u| u.disabled = disabled);
+    }
+
+    /// Renames a user: the DN (`cn`) and the username attribute change, the id
+    /// stays, and group memberships follow the new DN.
+    pub fn rename(&self, username: &str, new_username: &str) {
+        let mut s = self.lock();
+        let old_dn = user_dn(&s.base, username);
+        let new_dn = user_dn(&s.base, new_username);
+        let rec = s
+            .users
+            .iter_mut()
+            .find(|u| u.username.eq_ignore_ascii_case(username))
+            .unwrap_or_else(|| panic!("no user {username}"));
+        rec.username = new_username.to_string();
+        let old = norm_dn(&old_dn);
+        for g in &mut s.groups {
+            for m in &mut g.members {
+                if norm_dn(m) == old {
+                    *m = new_dn.clone();
+                }
+            }
+        }
+    }
+
+    /// Deletes a user and removes them from every group.
+    pub fn delete_user(&self, username: &str) {
+        let mut s = self.lock();
+        let dn = norm_dn(&user_dn(&s.base, username));
+        s.users
+            .retain(|u| !u.username.eq_ignore_ascii_case(username));
+        for g in &mut s.groups {
+            g.members.retain(|m| norm_dn(m) != dn);
+        }
+    }
+
+    /// Adds an empty group; returns its DN `cn=<name>,ou=groups,<base>`.
+    pub fn add_group(&self, name: &str) -> String {
+        let mut s = self.lock();
+        assert!(
+            !s.groups.iter().any(|g| g.name.eq_ignore_ascii_case(name)),
+            "group {name} exists"
+        );
+        s.groups.push(GroupRec {
+            name: name.to_string(),
+            members: Vec::new(),
+        });
+        group_dn(&s.base, name)
+    }
+
+    /// Adds a member (a user DN or a group DN, for nesting) to the group named
+    /// `group`.
+    pub fn add_member(&self, group: &str, member_dn: &str) {
+        let mut s = self.lock();
+        let g = s
+            .groups
+            .iter_mut()
+            .find(|g| g.name.eq_ignore_ascii_case(group))
+            .unwrap_or_else(|| panic!("no group {group}"));
+        if !g.members.iter().any(|m| norm_dn(m) == norm_dn(member_dn)) {
+            g.members.push(member_dn.to_string());
+        }
+    }
+
+    /// Removes a member from the group named `group`.
+    pub fn remove_member(&self, group: &str, member_dn: &str) {
+        let mut s = self.lock();
+        let g = s
+            .groups
+            .iter_mut()
+            .find(|g| g.name.eq_ignore_ascii_case(group))
+            .unwrap_or_else(|| panic!("no group {group}"));
+        g.members.retain(|m| norm_dn(m) != norm_dn(member_dn));
+    }
+
+    /// The user with this username, if any.
+    pub fn user(&self, username: &str) -> Option<DirUser> {
+        let s = self.lock();
+        s.users
+            .iter()
+            .find(|u| u.username.eq_ignore_ascii_case(username))
+            .map(|u| dir_user(&s, u))
+    }
+
+    /// Bind requests seen so far (successful, failed and anonymous).
+    pub fn bind_count(&self) -> u64 {
+        self.lock().bind_count
+    }
+
+    fn with_user(&self, username: &str, f: impl FnOnce(&mut UserRec)) {
+        let mut s = self.lock();
+        let u = s
+            .users
+            .iter_mut()
+            .find(|u| u.username.eq_ignore_ascii_case(username))
+            .unwrap_or_else(|| panic!("no user {username}"));
+        f(u);
+    }
+}
+
+fn user_dn(base: &str, username: &str) -> String {
+    format!("cn={username},ou=people,{base}")
+}
+
+fn group_dn(base: &str, name: &str) -> String {
+    format!("cn={name},ou=groups,{base}")
+}
+
+fn dir_user(s: &State, u: &UserRec) -> DirUser {
+    DirUser {
+        dn: user_dn(&s.base, &u.username),
+        username: u.username.clone(),
+        id: u.id.clone(),
+    }
+}
+
+fn attr(name: &str, vals: &[&str]) -> (String, Vec<Vec<u8>>) {
+    (
+        name.to_string(),
+        vals.iter().map(|v| v.as_bytes().to_vec()).collect(),
+    )
+}
+
+impl State {
+    /// The DN of the user a bind names, if any, with their record.
+    pub fn user_by_dn(&self, dn: &str) -> Option<&UserRec> {
+        let want = norm_dn(dn);
+        self.users
+            .iter()
+            .find(|u| norm_dn(&user_dn(&self.base, &u.username)) == want)
+    }
+
+    /// Every entry, in a stable order.
+    pub fn entries(&self) -> Vec<Entry> {
+        let ad = self.profile == Profile::ActiveDirectory;
+        let base = &self.base;
+        let first_rdn_value = base
+            .split(',')
+            .next()
+            .and_then(|r| r.split_once('='))
+            .map(|(_, v)| v.trim().to_string())
+            .unwrap_or_default();
+        let mut out = vec![Entry {
+            dn: base.clone(),
+            attrs: vec![
+                attr(
+                    "objectClass",
+                    if ad {
+                        &["top", "domain", "domainDNS"]
+                    } else {
+                        &["top", "dcObject", "organization"]
+                    },
+                ),
+                attr("dc", &[&first_rdn_value]),
+            ],
+        }];
+        for ou in ["people", "groups", "service"] {
+            out.push(Entry {
+                dn: format!("ou={ou},{base}"),
+                attrs: vec![
+                    attr("objectClass", &["top", "organizationalUnit"]),
+                    attr("ou", &[ou]),
+                ],
+            });
+        }
+        // The service account: a plain user entry that is not under `ou=people`.
+        let svc = UserRec {
+            id: match self.profile {
+                // Fixed; the AD one starts with a non-UTF-8 byte like every GUID here.
+                Profile::ActiveDirectory => {
+                    let mut g = *b"\x00halo-svc-guid!!";
+                    g[0] = 0x80;
+                    g.to_vec()
+                }
+                Profile::Generic => b"00000000-0000-4000-8000-00000000f5c0".to_vec(),
+            },
+            username: "halo-svc".into(),
+            password: SERVICE_PASSWORD.into(),
+            disabled: false,
+        };
+        out.push(self.user_entry(format!("cn=halo-svc,ou=service,{base}"), &svc));
+        for u in &self.users {
+            out.push(self.user_entry(user_dn(base, &u.username), u));
+        }
+        for g in &self.groups {
+            let dn = group_dn(base, &g.name);
+            let mut attrs = vec![
+                attr(
+                    "objectClass",
+                    if ad {
+                        &["top", "group"]
+                    } else {
+                        &["top", "groupOfNames"]
+                    },
+                ),
+                attr("cn", &[&g.name]),
+                (
+                    "member".into(),
+                    g.members.iter().map(|m| m.as_bytes().to_vec()).collect(),
+                ),
+            ];
+            if ad {
+                let parents = self.direct_groups_of(&dn);
+                if !parents.is_empty() {
+                    attrs.push(("memberOf".into(), parents));
+                }
+            }
+            out.push(Entry { dn, attrs });
+        }
+        out
+    }
+
+    fn direct_groups_of(&self, dn: &str) -> Vec<Vec<u8>> {
+        let want = norm_dn(dn);
+        self.groups
+            .iter()
+            .filter(|g| g.members.iter().any(|m| norm_dn(m) == want))
+            .map(|g| group_dn(&self.base, &g.name).into_bytes())
+            .collect()
+    }
+
+    fn user_entry(&self, dn: String, u: &UserRec) -> Entry {
+        let attrs = match self.profile {
+            Profile::ActiveDirectory => {
+                let upn = format!("{}@halo.test", u.username);
+                let mut a = vec![
+                    attr(
+                        "objectClass",
+                        &["top", "person", "organizationalPerson", "user"],
+                    ),
+                    attr("objectCategory", &["person"]),
+                    attr("cn", &[&u.username]),
+                    attr("sAMAccountName", &[&u.username]),
+                    attr("userPrincipalName", &[&upn]),
+                    ("objectGUID".into(), vec![u.id.clone()]),
+                    attr(
+                        "userAccountControl",
+                        &[if u.disabled { "514" } else { "512" }],
+                    ),
+                ];
+                let groups = self.direct_groups_of(&dn);
+                if !groups.is_empty() {
+                    a.push(("memberOf".into(), groups));
+                }
+                a
+            }
+            Profile::Generic => {
+                let mut a = vec![
+                    attr("objectClass", &["top", "person", "inetOrgPerson"]),
+                    attr("cn", &[&u.username]),
+                    attr("uid", &[&u.username]),
+                    ("entryUUID".into(), vec![u.id.clone()]),
+                ];
+                if u.disabled {
+                    a.push(attr("pwdAccountLockedTime", &["20250101000000Z"]));
+                }
+                a
+            }
+        };
+        Entry { dn, attrs }
+    }
+
+    /// Normalised DNs of every transitive member of the group `dn`.
+    pub fn member_closure(&self, dn: &str) -> std::collections::HashSet<String> {
+        let mut seen_groups = std::collections::HashSet::new();
+        let mut members = std::collections::HashSet::new();
+        let mut todo = vec![norm_dn(dn)];
+        while let Some(g) = todo.pop() {
+            if !seen_groups.insert(g.clone()) {
+                continue;
+            }
+            let Some(rec) = self
+                .groups
+                .iter()
+                .find(|r| norm_dn(&group_dn(&self.base, &r.name)) == g)
+            else {
+                continue;
+            };
+            for m in &rec.members {
+                let n = norm_dn(m);
+                members.insert(n.clone());
+                todo.push(n);
+            }
+        }
+        members
+    }
+
+    pub fn is_group(&self, dn: &str) -> bool {
+        let n = norm_dn(dn);
+        self.groups
+            .iter()
+            .any(|r| norm_dn(&group_dn(&self.base, &r.name)) == n)
+    }
+}
diff --git a/crates/ldap-testserver/src/filter.rs b/crates/ldap-testserver/src/filter.rs
new file mode 100644
index 0000000000000000000000000000000000000000..b102b983c2eca6f15798f68af1f7f9c15acae077
--- /dev/null
+++ b/crates/ldap-testserver/src/filter.rs
@@ -0,0 +1,200 @@
+//! Filter evaluation. Anything unsupported is refused up front, so a
+//! short-circuited `and` / `or` can never hide an unsupported term.
+
+use ldap3_proto::proto::{LdapFilter, LdapMatchingRuleAssertion};
+
+use crate::codec::is_marked;
+use crate::directory::{norm_dn, Entry, Profile, State};
+
+pub(crate) const IN_CHAIN: &str = "1.2.840.113556.1.4.1941";
+pub(crate) const BIT_AND: &str = "1.2.840.113556.1.4.803";
+
+/// What a filter term needs that we do not offer.
+#[derive(Debug)]
+pub(crate) struct Unsupported(pub String);
+
+fn is_dn_attr(name: &str) -> bool {
+    name.eq_ignore_ascii_case("member") || name.eq_ignore_ascii_case("memberOf")
+}
+
+fn is_binary_attr(name: &str) -> bool {
+    name.eq_ignore_ascii_case("objectGUID")
+}
+
+/// Rewrites an extensible match with no rule into the equality it means.
+fn plain_equality(m: &LdapMatchingRuleAssertion) -> Option<(&str, &str)> {
+    match (&m.matching_rule, &m.type_, m.dn_attributes) {
+        (None, Some(t), false) => Some((t.as_str(), m.match_value.as_str())),
+        _ => None,
+    }
+}
+
+/// Refuses filters this server does not implement.
+pub(crate) fn validate(f: &LdapFilter, profile: Profile) -> Result<(), Unsupported> {
+    match f {
+        LdapFilter::And(v) | LdapFilter::Or(v) => v.iter().try_for_each(|i| validate(i, profile)),
+        LdapFilter::Not(i) => validate(i, profile),
+        LdapFilter::Equality(..) | LdapFilter::Present(_) => Ok(()),
+        LdapFilter::Substring(a, _) if is_binary_attr(a) => {
+            Err(Unsupported(format!("substring match on {a}")))
+        }
+        LdapFilter::Substring(a, s)
+            if s.initial
+                .iter()
+                .chain(&s.any)
+                .chain(&s.final_)
+                .any(|v| is_marked(v)) =>
+        {
+            Err(Unsupported(format!("non-UTF-8 substring value on {a}")))
+        }
+        LdapFilter::Substring(..) => Ok(()),
+        LdapFilter::GreaterOrEqual(a, _) => Err(Unsupported(format!(">= on {a}"))),
+        LdapFilter::LessOrEqual(a, _) => Err(Unsupported(format!("<= on {a}"))),
+        LdapFilter::Approx(a, _) => Err(Unsupported(format!("~= on {a}"))),
+        LdapFilter::Extensible(m)
+            if m.matching_rule
+                .iter()
+                .chain(&m.type_)
+                .chain([&m.match_value])
+                .any(|v| is_marked(v)) =>
+        {
+            Err(Unsupported("non-UTF-8 value in an extensible match".into()))
+        }
+        LdapFilter::Extensible(m) => {
+            if plain_equality(m).is_some() {
+                return Ok(());
+            }
+            let ty = m.type_.as_deref().unwrap_or("");
+            let ad = profile == Profile::ActiveDirectory;
+            match (m.matching_rule.as_deref(), m.dn_attributes) {
+                (Some(IN_CHAIN), false) if ad && is_dn_attr(ty) => Ok(()),
+                (Some(BIT_AND), false)
+                    if ad
+                        && ty.eq_ignore_ascii_case("userAccountControl")
+                        && m.match_value.parse::<i64>().is_ok() =>
+                {
+                    Ok(())
+                }
+                _ => Err(Unsupported(format!(
+                    "extensible match {:?} on {:?}",
+                    m.matching_rule, m.type_
+                ))),
+            }
+        }
+    }
+}
+
+/// Evaluates a validated filter against one entry.
+pub(crate) fn matches(state: &State, entry: &Entry, f: &LdapFilter) -> bool {
+    match f {
+        LdapFilter::And(v) => v.iter().all(|i| matches(state, entry, i)),
+        LdapFilter::Or(v) => v.iter().any(|i| matches(state, entry, i)),
+        LdapFilter::Not(i) => !matches(state, entry, i),
+        LdapFilter::Present(a) => entry.get(a).is_some_and(|v| !v.is_empty()),
+        LdapFilter::Equality(a, v) => equality(entry, a, v),
+        LdapFilter::Substring(a, s) => entry.get(a).is_some_and(|vals| {
+            vals.iter().any(|raw| {
+                substring(
+                    &String::from_utf8_lossy(raw).to_lowercase(),
+                    s.initial.as_deref().map(str::to_lowercase),
+                    &s.any.iter().map(|x| x.to_lowercase()).collect::<Vec<_>>(),
+                    s.final_.as_deref().map(str::to_lowercase),
+                )
+            })
+        }),
+        LdapFilter::Extensible(m) => {
+            if let Some((a, v)) = plain_equality(m) {
+                return equality(entry, a, v);
+            }
+            let ty = m.type_.as_deref().unwrap_or("");
+            match m.matching_rule.as_deref() {
+                Some(IN_CHAIN) if ty.eq_ignore_ascii_case("member") => {
+                    // The entry is a group whose transitive members include the value.
+                    state.is_group(&entry.dn)
+                        && state
+                            .member_closure(&entry.dn)
+                            .contains(&norm_dn(&m.match_value))
+                }
+                Some(IN_CHAIN) => {
+                    // memberOf: the value is a group whose transitive members include the entry.
+                    state.is_group(&m.match_value)
+                        && state
+                            .member_closure(&m.match_value)
+                            .contains(&norm_dn(&entry.dn))
+                }
+                Some(BIT_AND) => {
+                    let mask: i64 = m.match_value.parse().unwrap_or(0);
+                    entry.get("userAccountControl").is_some_and(|v| {
+                        v.iter().any(|raw| {
+                            String::from_utf8_lossy(raw)
+                                .parse::<i64>()
+                                .is_ok_and(|n| mask != 0 && n & mask == mask)
+                        })
+                    })
+                }
+                _ => false,
+            }
+        }
+        // Rejected by `validate` before evaluation.
+        LdapFilter::GreaterOrEqual(..) | LdapFilter::LessOrEqual(..) | LdapFilter::Approx(..) => {
+            false
+        }
+    }
+}
+
+fn equality(entry: &Entry, attr: &str, value: &str) -> bool {
+    let Some(vals) = entry.get(attr) else {
+        return false;
+    };
+    vals.iter().any(|raw| {
+        if is_binary_attr(attr) {
+            raw.as_slice() == crate::codec::filter_value_bytes(value).as_slice()
+        } else if is_dn_attr(attr) {
+            norm_dn(&String::from_utf8_lossy(raw)) == norm_dn(value)
+        } else {
+            String::from_utf8_lossy(raw).to_lowercase() == value.to_lowercase()
+        }
+    })
+}
+
+fn substring(value: &str, initial: Option<String>, any: &[String], final_: Option<String>) -> bool {
+    let mut rest = value;
+    if let Some(i) = &initial {
+        let Some(r) = rest.strip_prefix(i.as_str()) else {
+            return false;
+        };
+        rest = r;
+    }
+    for a in any {
+        let Some(pos) = rest.find(a.as_str()) else {
+            return false;
+        };
+        rest = &rest[pos + a.len()..];
+    }
+    match final_ {
+        Some(f) => rest.ends_with(f.as_str()),
+        None => true,
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::substring;
+
+    #[test]
+    fn substrings() {
+        let s = |v: &str, i: Option<&str>, a: &[&str], f: Option<&str>| {
+            substring(
+                v,
+                i.map(String::from),
+                &a.iter().map(|x| x.to_string()).collect::<Vec<_>>(),
+                f.map(String::from),
+            )
+        };
+        assert!(s("abcdef", Some("ab"), &["cd"], Some("ef")));
+        assert!(!s("abcdef", Some("ab"), &["cd"], Some("de")));
+        assert!(!s("abc", Some("abc"), &[], Some("bc"))); // no overlap
+        assert!(s("abcabc", None, &["b", "b"], None));
+        assert!(!s("abc", None, &["b", "b"], None));
+    }
+}
diff --git a/crates/ldap-testserver/src/lib.rs b/crates/ldap-testserver/src/lib.rs
new file mode 100644
index 0000000000000000000000000000000000000000..7425ab90a7cb6682be6d7b68929c4efc0886052b
--- /dev/null
+++ b/crates/ldap-testserver/src/lib.rs
@@ -0,0 +1,27 @@
+//! TEST-ONLY in-process LDAP / Active Directory server for Halo's tests
+//! (slice 4 spec §9.1). Never shipped.
+//!
+//! A [`Directory`] is the live, mutable directory a test controls (users,
+//! groups, passwords, disabled flags); an [`LdapTestServer`] serves it over
+//! plain LDAP on `127.0.0.1`. Two [`Profile`]s: Active Directory
+//! (`sAMAccountName`, 16-byte `objectGUID`, `userAccountControl`, `memberOf`)
+//! and a generic one (`uid`, `entryUUID`, `groupOfNames`).
+//!
+//! The server answers what it understands and refuses the rest with
+//! `unwillingToPerform` (53): it never gives a silent wrong answer to a filter
+//! it does not support.
+//!
+//! `ldap3_proto` 0.9 decodes filter values as UTF-8 strings, which cannot
+//! carry a binary `objectGUID`. The server's codec re-reads each request's
+//! equality values and keeps non-UTF-8 ones byte-exact, so clients may send
+//! GUIDs in the usual `\xx` escaped form.
+
+#![forbid(unsafe_code)]
+
+mod codec;
+mod directory;
+mod filter;
+mod server;
+
+pub use directory::{DirUser, Directory, Profile, SEED_PASSWORD, SERVICE_PASSWORD};
+pub use server::LdapTestServer;
diff --git a/crates/ldap-testserver/src/server.rs b/crates/ldap-testserver/src/server.rs
new file mode 100644
index 0000000000000000000000000000000000000000..b7230a3bc3f547f9f2462007a66c0f77ed018deb
--- /dev/null
+++ b/crates/ldap-testserver/src/server.rs
@@ -0,0 +1,389 @@
+//! The listener and the per-connection protocol loop.
+
+use std::net::SocketAddr;
+use std::sync::Arc;
+
+use futures_util::{SinkExt, StreamExt};
+use ldap3_proto::control::LdapControl;
+use ldap3_proto::proto::{
+    LdapBindCred, LdapBindRequest, LdapBindResponse, LdapExtendedResponse, LdapMsg, LdapOp,
+    LdapPartialAttribute, LdapResult, LdapResultCode, LdapSearchRequest, LdapSearchResultEntry,
+    LdapSearchScope,
+};
+use tokio::io::{AsyncRead, AsyncWrite};
+use tokio::net::TcpListener;
+use tokio::sync::watch;
+use tokio::task::JoinHandle;
+use tokio_util::codec::Framed;
+use tracing::{debug, trace};
+
+use crate::directory::{norm_dn, Directory, Entry, Profile, SERVICE_PASSWORD};
+use crate::filter;
+
+/// Any byte stream a connection can run over. Boxed so a plain TCP stream can
+/// be swapped for a TLS stream mid-connection (StartTLS) without rewriting the
+/// loop.
+pub(crate) trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
+impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
+pub(crate) type BoxIo = Box<dyn Io>;
+
+/// A running in-process LDAP server on `127.0.0.1`. Dropping it stops the
+/// listener and ends every open connection.
+pub struct LdapTestServer {
+    directory: Directory,
+    addr: SocketAddr,
+    down: Arc<watch::Sender<bool>>,
+    accept: JoinHandle<()>,
+}
+
+impl LdapTestServer {
+    /// Serves `directory` over plain LDAP on `127.0.0.1:0`.
+    pub async fn start(directory: Directory) -> std::io::Result<LdapTestServer> {
+        let listener = TcpListener::bind("127.0.0.1:0").await?;
+        let addr = listener.local_addr()?;
+        let (tx, _rx) = watch::channel(false);
+        let down = Arc::new(tx);
+        let accept = tokio::spawn(accept_loop(listener, directory.clone(), down.clone()));
+        Ok(LdapTestServer {
+            directory,
+            addr,
+            down,
+            accept,
+        })
+    }
+
+    /// `ldap://127.0.0.1:<port>`.
+    pub fn url(&self) -> String {
+        format!("ldap://127.0.0.1:{}", self.addr.port())
+    }
+
+    /// The directory being served.
+    pub fn directory(&self) -> &Directory {
+        &self.directory
+    }
+
+    /// While `down`, new connections are closed at once and open ones are
+    /// dropped. `false` brings the server back.
+    pub fn set_unreachable(&self, down: bool) {
+        self.down.send_replace(down);
+    }
+}
+
+impl Drop for LdapTestServer {
+    fn drop(&mut self) {
+        self.accept.abort();
+    }
+}
+
+async fn accept_loop(listener: TcpListener, directory: Directory, down: Arc<watch::Sender<bool>>) {
+    loop {
+        let Ok((stream, peer)) = listener.accept().await else {
+            return;
+        };
+        if *down.borrow() {
+            trace!(%peer, "unreachable: closing");
+            drop(stream);
+            continue;
+        }
+        let rx = down.subscribe();
+        let dir = directory.clone();
+        tokio::spawn(serve_connection(Box::new(stream), dir, rx));
+    }
+}
+
+/// Who the connection is bound as.
+#[derive(PartialEq)]
+enum Identity {
+    Anonymous,
+    Bound,
+}
+
+fn result(code: LdapResultCode, message: &str) -> LdapResult {
+    LdapResult {
+        code,
+        matcheddn: String::new(),
+        message: message.to_string(),
+        referral: Vec::new(),
+    }
+}
+
+fn reply(msgid: i32, op: LdapOp) -> LdapMsg {
+    LdapMsg {
+        msgid,
+        op,
+        ctrl: Vec::new(),
+    }
+}
+
+async fn serve_connection(io: BoxIo, dir: Directory, mut down: watch::Receiver<bool>) {
+    let mut framed = Framed::new(io, crate::codec::Codec::default());
+    let mut identity = Identity::Anonymous;
+    loop {
+        let msg = tokio::select! {
+            // True when the server went down, or was dropped (sender gone).
+            _ = down.wait_for(|d| *d) => return,
+            m = framed.next() => match m {
+                Some(Ok(m)) => m,
+                _ => return,
+            },
+        };
+        let LdapMsg { msgid, op, ctrl } = msg;
+        let replies: Vec<LdapMsg> = if let Some((code, why)) = control_refusal(&ctrl) {
+            vec![refuse_op(msgid, &op, code, why)]
+        } else {
+            match op {
+                LdapOp::UnbindRequest => return,
+                LdapOp::AbandonRequest(_) => Vec::new(),
+                LdapOp::BindRequest(req) => {
+                    let (res, now) = bind(&dir, &req);
+                    identity = now;
+                    vec![reply(msgid, LdapOp::BindResponse(res))]
+                }
+                LdapOp::SearchRequest(req) => search(&dir, &identity, msgid, &req),
+                other => vec![refuse_op(
+                    msgid,
+                    &other,
+                    LdapResultCode::UnwillingToPerform,
+                    "operation not supported",
+                )],
+            }
+        };
+        for r in replies {
+            if framed.send(r).await.is_err() {
+                return;
+            }
+        }
+    }
+}
+
+/// Refuses any request control the server does not deliberately ignore.
+/// Only non-critical ManageDsaIT and PasswordPolicy controls are ignored;
+/// paged results (not offered) and anything else get `unwillingToPerform`,
+/// and a critical or unknown control gets `unavailableCriticalExtension`.
+fn control_refusal(ctrl: &[LdapControl]) -> Option<(LdapResultCode, &'static str)> {
+    use LdapControl as C;
+    let mut refusal = None;
+    for c in ctrl {
+        let r = match c {
+            C::ManageDsaIT { criticality: false }
+            | C::PasswordPolicyRequest { criticality: false } => continue,
+            C::SimplePagedResults { .. } => (
+                LdapResultCode::UnwillingToPerform,
+                "paged results not supported",
+            ),
+            C::Unknown { .. } => (
+                LdapResultCode::UnavailableCriticalExtension,
+                "control not supported",
+            ),
+            C::SyncRequest {
+                criticality: true, ..
+            }
+            | C::ManageDsaIT { criticality: true }
+            | C::PasswordPolicyRequest { criticality: true }
+            | C::SearchOptions {
+                criticality: true, ..
+            }
+            | C::ShowDeleted { criticality: true }
+            | C::SdFlags {
+                criticality: true, ..
+            }
+            | C::ExtendedDn {
+                criticality: true, ..
+            } => (
+                LdapResultCode::UnavailableCriticalExtension,
+                "critical control not supported",
+            ),
+            _ => (LdapResultCode::UnwillingToPerform, "control not supported"),
+        };
+        // A critical refusal wins over an unwilling one.
+        if refusal.is_none() || r.0 == LdapResultCode::UnavailableCriticalExtension {
+            refusal = Some(r);
+        }
+    }
+    refusal
+}
+
+/// The response to an operation we refuse, in the response type that matches.
+fn refuse_op(msgid: i32, op: &LdapOp, code: LdapResultCode, why: &str) -> LdapMsg {
+    let r = result(code, why);
+    let op = match op {
+        LdapOp::ModifyRequest(_) => LdapOp::ModifyResponse(r),
+        LdapOp::AddRequest(_) => LdapOp::AddResponse(r),
+        LdapOp::DelRequest(_) => LdapOp::DelResponse(r),
+        LdapOp::ModifyDNRequest(_) => LdapOp::ModifyDNResponse(r),
+        LdapOp::CompareRequest(_) => LdapOp::CompareResult(r),
+        LdapOp::SearchRequest(_) => LdapOp::SearchResultDone(r),
+        LdapOp::BindRequest(_) => LdapOp::BindResponse(LdapBindResponse {
+            res: r,
+            saslcreds: None,
+        }),
+        // Extended requests (whoami, password modify, and StartTLS until Task 3)
+        // and anything else.
+        _ => LdapOp::ExtendedResponse(LdapExtendedResponse {
+            res: r,
+            name: None,
+            value: None,
+        }),
+    };
+    reply(msgid, op)
+}
+
+fn bind(dir: &Directory, req: &LdapBindRequest) -> (LdapBindResponse, Identity) {
+    let mut s = dir.lock();
+    s.bind_count += 1;
+    let fail = |code: LdapResultCode, dn: &str, msg: &str| {
+        (
+            LdapBindResponse {
+                res: LdapResult {
+                    code,
+                    matcheddn: dn.to_string(),
+                    message: msg.to_string(),
+                    referral: Vec::new(),
+                },
+                saslcreds: None,
+            },
+            Identity::Anonymous,
+        )
+    };
+    if req.version != 3 {
+        return fail(LdapResultCode::ProtocolError, "", "only LDAP version 3");
+    }
+    let password = match &req.cred {
+        LdapBindCred::Simple(p) => p,
+        _ => {
+            return fail(
+                LdapResultCode::AuthMethodNotSupported,
+                "",
+                "simple bind only",
+            )
+        }
+    };
+    // An empty password is an unauthenticated (anonymous) bind: answered with
+    // success, and the connection stays anonymous. Clients must never rely on it.
+    if password.is_empty() {
+        return (LdapBindResponse::new_success(""), Identity::Anonymous);
+    }
+    let ad = s.profile == Profile::ActiveDirectory;
+    let bad = |dn: &str| {
+        let msg = if ad {
+            "80090308: LdapErr: DSID-0C090569, comment: AcceptSecurityContext error, data 52e, v4563"
+        } else {
+            "Invalid credentials"
+        };
+        fail(LdapResultCode::InvalidCredentials, dn, msg)
+    };
+    if norm_dn(&req.dn) == norm_dn(&format!("cn=halo-svc,ou=service,{}", s.base)) {
+        return if password == SERVICE_PASSWORD {
+            (LdapBindResponse::new_success(""), Identity::Bound)
+        } else {
+            bad(&req.dn)
+        };
+    }
+    let Some(user) = s.user_by_dn(&req.dn) else {
+        return bad(&req.dn);
+    };
+    if &user.password != password {
+        return bad(&req.dn);
+    }
+    if user.disabled {
+        let msg = if ad {
+            "80090308: LdapErr: DSID-0C090569, comment: AcceptSecurityContext error, data 533, v4563"
+        } else {
+            "Account locked"
+        };
+        return fail(LdapResultCode::InvalidCredentials, &req.dn, msg);
+    }
+    (LdapBindResponse::new_success(""), Identity::Bound)
+}
+
+fn in_scope(entry_dn: &str, base: &str, scope: &LdapSearchScope) -> bool {
+    let e = norm_dn(entry_dn);
+    let b = norm_dn(base);
+    let under = e.ends_with(&format!(",{b}"));
+    match scope {
+        LdapSearchScope::Base => e == b,
+        LdapSearchScope::OneLevel => under && e[..e.len() - b.len() - 1].split(',').count() == 1,
+        LdapSearchScope::Subtree => e == b || under,
+        LdapSearchScope::Children => under,
+    }
+}
+
+fn search(
+    dir: &Directory,
+    identity: &Identity,
+    msgid: i32,
+    req: &LdapSearchRequest,
+) -> Vec<LdapMsg> {
+    let done = |code: LdapResultCode, msg: &str| {
+        vec![reply(msgid, LdapOp::SearchResultDone(result(code, msg)))]
+    };
+    let profile = dir.profile();
+    if *identity == Identity::Anonymous {
+        return match profile {
+            Profile::ActiveDirectory => done(
+                LdapResultCode::OperationsError,
+                "000004DC: LdapErr: DSID-0C090A5C, comment: In order to perform this operation a successful bind must be completed on the connection., data 0, v4563",
+            ),
+            Profile::Generic => done(
+                LdapResultCode::InsufficentAccessRights,
+                "authentication required",
+            ),
+        };
+    }
+    if let Err(filter::Unsupported(what)) = filter::validate(&req.filter, profile) {
+        debug!(%what, "refusing unsupported filter");
+        return done(
+            LdapResultCode::UnwillingToPerform,
+            &format!("unsupported filter: {what}"),
+        );
+    }
+    let s = dir.lock();
+    let entries = s.entries();
+    if !entries.iter().any(|e| norm_dn(&e.dn) == norm_dn(&req.base)) {
+        return done(LdapResultCode::NoSuchObject, "no such base");
+    }
+    let limit = usize::try_from(req.sizelimit).unwrap_or(0);
+    let mut out = Vec::new();
+    let mut exceeded = false;
+    for e in entries
+        .iter()
+        .filter(|e| in_scope(&e.dn, &req.base, &req.scope))
+        .filter(|e| filter::matches(&s, e, &req.filter))
+    {
+        if limit > 0 && out.len() >= limit {
+            exceeded = true;
+            break;
+        }
+        out.push(reply(
+            msgid,
+            LdapOp::SearchResultEntry(project(e, &req.attrs, req.typesonly)),
+        ));
+    }
+    drop(s);
+    let (code, msg) = if exceeded {
+        (LdapResultCode::SizeLimitExceeded, "size limit exceeded")
+    } else {
+        (LdapResultCode::Success, "")
+    };
+    out.push(reply(msgid, LdapOp::SearchResultDone(result(code, msg))));
+    out
+}
+
+/// The requested attributes: `*` or none = all, `1.1` = none, else by name.
+fn project(e: &Entry, wanted: &[String], types_only: bool) -> LdapSearchResultEntry {
+    let all = wanted.is_empty() || wanted.iter().any(|a| a == "*");
+    let none = !all && wanted.iter().all(|a| a == "1.1");
+    let attributes = e
+        .attrs
+        .iter()
+        .filter(|(n, _)| !none && (all || wanted.iter().any(|w| w.eq_ignore_ascii_case(n))))
+        .map(|(n, v)| LdapPartialAttribute {
+            atype: n.clone(),
+            vals: if types_only { Vec::new() } else { v.clone() },
+        })
+        .collect();
+    LdapSearchResultEntry {
+        dn: e.dn.clone(),
+        attributes,
+    }
+}
diff --git a/crates/ldap-testserver/tests/directory.rs b/crates/ldap-testserver/tests/directory.rs
new file mode 100644
index 0000000000000000000000000000000000000000..831f4510d21da39b3bcede2cdca91057b7662fcd
--- /dev/null
+++ b/crates/ldap-testserver/tests/directory.rs
@@ -0,0 +1,792 @@
+//! The test directory, driven by a real client (`ldap3`) over plain LDAP.
+
+use halo_ldap_testserver::{Directory, LdapTestServer, Profile, SEED_PASSWORD, SERVICE_PASSWORD};
+use ldap3::{Ldap, LdapConnAsync, Scope, SearchEntry};
+
+async fn connect(server: &LdapTestServer) -> Ldap {
+    let (conn, ldap) = LdapConnAsync::new(&server.url()).await.expect("connect");
+    ldap3::drive!(conn);
+    ldap
+}
+
+async fn service(server: &LdapTestServer) -> Ldap {
+    let mut ldap = connect(server).await;
+    let rc = ldap
+        .simple_bind(&server.directory().service_dn(), SERVICE_PASSWORD)
+        .await
+        .unwrap()
+        .rc;
+    assert_eq!(rc, 0);
+    ldap
+}
+
+fn escape_bytes(b: &[u8]) -> String {
+    b.iter().map(|x| format!("\\{x:02x}")).collect()
+}
+
+/// Runs a subtree search below the base; returns the result code and the entries.
+async fn find(
+    ldap: &mut Ldap,
+    base: &str,
+    filter: &str,
+    attrs: Vec<&str>,
+) -> (u32, Vec<SearchEntry>) {
+    let (rs, res) = ldap
+        .search(base, Scope::Subtree, filter, attrs)
+        .await
+        .unwrap()
+        .success_or_partial();
+    (res.rc, rs.into_iter().map(SearchEntry::construct).collect())
+}
+
+fn dns(entries: &[SearchEntry]) -> Vec<String> {
+    let mut v: Vec<String> = entries.iter().map(|e| e.dn.to_lowercase()).collect();
+    v.sort();
+    v
+}
+
+// ldap3's `.success()` turns size-limit and refusals into errors; these tests
+// want the raw code, so a helper that never errors on the result code.
+trait Raw {
+    fn success_or_partial(self) -> (Vec<ldap3::ResultEntry>, ldap3::LdapResult);
+}
+impl Raw for ldap3::SearchResult {
+    fn success_or_partial(self) -> (Vec<ldap3::ResultEntry>, ldap3::LdapResult) {
+        (self.0, self.1)
+    }
+}
+
+#[tokio::test]
+async fn bind_good_wrong_disabled_anonymous() {
+    for profile in [Profile::ActiveDirectory, Profile::Generic] {
+        let server = LdapTestServer::start(Directory::seeded(profile))
+            .await
+            .unwrap();
+        let dir = server.directory().clone();
+        let dana = dir.user("dana").unwrap();
+        let mut ldap = connect(&server).await;
+
+        assert_eq!(
+            ldap.simple_bind(&dana.dn, SEED_PASSWORD).await.unwrap().rc,
+            0
+        );
+        let wrong = ldap.simple_bind(&dana.dn, "nope").await.unwrap();
+        assert_eq!(wrong.rc, 49);
+        assert_eq!(
+            ldap.simple_bind("cn=ghost,ou=people,dc=halo,dc=test", "x")
+                .await
+                .unwrap()
+                .rc,
+            49
+        );
+
+        dir.set_disabled("dana", true);
+        let off = ldap.simple_bind(&dana.dn, SEED_PASSWORD).await.unwrap();
+        assert_eq!(off.rc, 49);
+        if profile == Profile::ActiveDirectory {
+            assert!(off.text.contains("data 533"), "{}", off.text);
+        }
+        dir.set_disabled("dana", false);
+        assert_eq!(
+            ldap.simple_bind(&dana.dn, SEED_PASSWORD).await.unwrap().rc,
+            0
+        );
+
+        // The service account, and DN comparison that ignores case and spaces.
+        let spaced = dir.service_dn().replace(',', ", ").to_uppercase();
+        assert_eq!(
+            ldap.simple_bind(&spaced, SERVICE_PASSWORD)
+                .await
+                .unwrap()
+                .rc,
+            0
+        );
+        assert_eq!(
+            ldap.simple_bind(&dir.service_dn(), "bad").await.unwrap().rc,
+            49
+        );
+        assert_eq!(dir.bind_count(), 7);
+    }
+}
+
+#[tokio::test]
+async fn empty_password_is_anonymous_and_cannot_search() {
+    // AD answers operationsError (a bind must be completed); generic, insufficientAccessRights.
+    for (profile, refused) in [(Profile::Generic, 50), (Profile::ActiveDirectory, 1)] {
+        let server = LdapTestServer::start(Directory::seeded(profile))
+            .await
+            .unwrap();
+        let dana = server.directory().user("dana").unwrap();
+        let mut ldap = connect(&server).await;
+        // The trap: a "successful" bind that authenticates nobody.
+        assert_eq!(ldap.simple_bind(&dana.dn, "").await.unwrap().rc, 0);
+        let (code, entries) =
+            find(&mut ldap, "dc=halo,dc=test", "(objectClass=*)", vec!["*"]).await;
+        assert_eq!(code, refused);
+        assert!(entries.is_empty());
+        // A failed bind drops an earlier identity too.
+        assert_eq!(
+            ldap.simple_bind(&dana.dn, SEED_PASSWORD).await.unwrap().rc,
+            0
+        );
+        assert_eq!(ldap.simple_bind(&dana.dn, "wrong").await.unwrap().rc, 49);
+        assert_eq!(
+            find(&mut ldap, "dc=halo,dc=test", "(objectClass=*)", vec!["1.1"])
+                .await
+                .0,
+            refused
+        );
+    }
+}
+
+#[tokio::test]
+async fn ad_search_by_account_name_guid_and_attributes() {
+    let server = LdapTestServer::start(Directory::seeded(Profile::ActiveDirectory))
+        .await
+        .unwrap();
+    let dana = server.directory().user("dana").unwrap();
+    let mut ldap = service(&server).await;
+    let base = "ou=people,dc=halo,dc=test";
+
+    let (code, found) = find(
+        &mut ldap,
+        base,
+        "(&(objectCategory=person)(objectClass=user)(sAMAccountName=DANA))",
+        vec!["*"],
+    )
+    .await;
+    assert_eq!(code, 0);
+    assert_eq!(dns(&found), vec![dana.dn.to_lowercase()]);
+    let e = &found[0];
+    assert_eq!(e.attrs["userPrincipalName"], vec!["dana@halo.test"]);
+    assert_eq!(e.attrs["userAccountControl"], vec!["512"]);
+    assert_eq!(e.bin_attrs["objectGUID"], vec![dana.id.clone()]);
+    assert!(!e.attrs.contains_key("objectGUID"), "binary, never text");
+    assert_eq!(dana.id.len(), 16);
+    let mut member_of = e.attrs["memberOf"].clone();
+    member_of.sort();
+    assert_eq!(
+        member_of,
+        vec![
+            "cn=halo-ops,ou=groups,dc=halo,dc=test",
+            "cn=halo-users,ou=groups,dc=halo,dc=test"
+        ]
+    );
+
+    // Byte-exact objectGUID, in the escaped form a client sends.
+    let filter = format!("(objectGUID={})", escape_bytes(&dana.id));
+    let (_, found) = find(
+        &mut ldap,
+        "dc=halo,dc=test",
+        &filter,
+        vec!["sAMAccountName"],
+    )
+    .await;
+    assert_eq!(dns(&found), vec![dana.dn.to_lowercase()]);
+    assert_eq!(found[0].attrs["sAMAccountName"], vec!["dana"]);
+    assert!(
+        !found[0].attrs.contains_key("userAccountControl"),
+        "only what was asked for"
+    );
+    let mut other = dana.id.clone();
+    other[15] ^= 1;
+    let filter = format!("(objectGUID={})", escape_bytes(&other));
+    assert!(find(&mut ldap, "dc=halo,dc=test", &filter, vec!["1.1"])
+        .await
+        .1
+        .is_empty());
+}
+
+#[tokio::test]
+async fn generic_search_by_entry_uuid() {
+    let server = LdapTestServer::start(Directory::seeded(Profile::Generic))
+        .await
+        .unwrap();
+    let eli = server.directory().user("eli").unwrap();
+    let mut ldap = service(&server).await;
+    let uuid = String::from_utf8(eli.id.clone()).unwrap();
+    let (code, found) = find(
+        &mut ldap,
+        "dc=halo,dc=test",
+        &format!("(&(objectClass=inetOrgPerson)(entryUUID={uuid}))"),
+        vec!["uid", "entryUUID", "pwdAccountLockedTime"],
+    )
+    .await;
+    assert_eq!(code, 0);
+    assert_eq!(dns(&found), vec![eli.dn.to_lowercase()]);
+    assert_eq!(found[0].attrs["entryUUID"], vec![uuid.clone()]);
+    assert!(!found[0].attrs.contains_key("pwdAccountLockedTime"));
+    server.directory().set_disabled("eli", true);
+    let (_, found) = find(
+        &mut ldap,
+        "dc=halo,dc=test",
+        "(&(uid=eli)(pwdAccountLockedTime=*))",
+        vec!["1.1"],
+    )
+    .await;
+    assert_eq!(found.len(), 1);
+    assert!(found[0].attrs.is_empty());
+}
+
+#[tokio::test]
+async fn nested_groups_by_in_chain_on_both_sides() {
+    let server = LdapTestServer::start(Directory::seeded(Profile::ActiveDirectory))
+        .await
+        .unwrap();
+    let dir = server.directory().clone();
+    let mut ldap = service(&server).await;
+    let base = "ou=groups,dc=halo,dc=test";
+    let in_chain =
+        |dn: &str| format!("(&(objectClass=group)(member:1.2.840.113556.1.4.1941:={dn}))");
+
+    // eli is only in ops-inner, which is inside halo-ops.
+    let (_, groups) = find(
+        &mut ldap,
+        base,
+        &in_chain(&dir.user("eli").unwrap().dn),
+        vec!["cn"],
+    )
+    .await;
+    assert_eq!(
+        dns(&groups),
+        vec![
+            "cn=halo-ops,ou=groups,dc=halo,dc=test",
+            "cn=halo-users,ou=groups,dc=halo,dc=test",
+            "cn=ops-inner,ou=groups,dc=halo,dc=test",
+        ]
+    );
+    let (_, groups) = find(
+        &mut ldap,
+        base,
+        &in_chain(
+            &dir.user("fay")
+                .unwrap()
+                .dn
+                .to_uppercase()
+                .replace(',', ", "),
+        ),
+        vec!["cn"],
+    )
+    .await;
+    assert_eq!(
+        dns(&groups),
+        vec![
+            "cn=halo-admins,ou=groups,dc=halo,dc=test",
+            "cn=halo-users,ou=groups,dc=halo,dc=test"
+        ]
+    );
+
+    // The other direction: users who are transitively in halo-ops.
+    let (_, users) = find(
+        &mut ldap,
+        "ou=people,dc=halo,dc=test",
+        "(memberOf:1.2.840.113556.1.4.1941:=cn=halo-ops,ou=groups,dc=halo,dc=test)",
+        vec!["sAMAccountName"],
+    )
+    .await;
+    assert_eq!(users.len(), 2);
+
+    // Membership changes show at once; a cycle does not hang the server.
+    dir.remove_member("ops-inner", &dir.user("eli").unwrap().dn);
+    dir.add_member("ops-inner", "cn=halo-ops,ou=groups,dc=halo,dc=test");
+    let (_, users) = find(
+        &mut ldap,
+        "ou=people,dc=halo,dc=test",
+        "(memberOf:1.2.840.113556.1.4.1941:=cn=halo-ops,ou=groups,dc=halo,dc=test)",
+        vec!["1.1"],
+    )
+    .await;
+    assert_eq!(dns(&users), vec!["cn=dana,ou=people,dc=halo,dc=test"]);
+}
+
+#[tokio::test]
+async fn disabled_filter_by_bit_and() {
+    let server = LdapTestServer::start(Directory::seeded(Profile::ActiveDirectory))
+        .await
+        .unwrap();
+    let dir = server.directory().clone();
+    dir.set_disabled("fay", true);
+    let mut ldap = service(&server).await;
+    let (_, found) = find(
+        &mut ldap,
+        "ou=people,dc=halo,dc=test",
+        "(userAccountControl:1.2.840.113556.1.4.803:=2)",
+        vec!["sAMAccountName", "userAccountControl"],
+    )
+    .await;
+    assert_eq!(found.len(), 1);
+    assert_eq!(found[0].attrs["sAMAccountName"], vec!["fay"]);
+    assert_eq!(found[0].attrs["userAccountControl"], vec!["514"]);
+    let (_, found) = find(
+        &mut ldap,
+        "ou=people,dc=halo,dc=test",
+        "(&(objectClass=user)(!(userAccountControl:1.2.840.113556.1.4.803:=2)))",
+        vec!["1.1"],
+    )
+    .await;
+    assert_eq!(found.len(), 2);
+}
+
+#[tokio::test]
+async fn scopes_presence_substrings_and_boolean_filters() {
+    let server = LdapTestServer::start(Directory::seeded(Profile::Generic))
+        .await
+        .unwrap();
+    let mut ldap = service(&server).await;
+    let base = "dc=halo,dc=test";
+    for (scope, expect) in [(Scope::Base, 1), (Scope::OneLevel, 3)] {
+        let (rs, _) = ldap
+            .search(base, scope, "(objectClass=*)", vec!["1.1"])
+            .await
+            .unwrap()
+            .success()
+            .unwrap();
+        assert_eq!(rs.len(), expect);
+    }
+    let (rs, _) = ldap
+        .search(
+            "ou=people,dc=halo,dc=test",
+            Scope::OneLevel,
+            "(uid=*)",
+            vec!["1.1"],
+        )
+        .await
+        .unwrap()
+        .success()
+        .unwrap();
+    assert_eq!(rs.len(), 3);
+    let (_, found) = find(
+        &mut ldap,
+        base,
+        "(&(objectClass=person)(|(uid=d*)(uid=*y))(!(uid=fay)))",
+        vec!["uid"],
+    )
+    .await;
+    assert_eq!(found.len(), 1);
+    assert_eq!(found[0].attrs["uid"], vec!["dana"]);
+    let (_, found) = find(&mut ldap, base, "(cn=h*-*s)", vec!["cn"]).await;
+    assert_eq!(found.len(), 3); // halo-users, halo-ops, halo-admins
+    let (_, found) = find(&mut ldap, base, "(cn=halo-*m*s)", vec!["cn"]).await;
+    assert_eq!(found.len(), 1); // halo-admins
+    let (code, none) = find(&mut ldap, "ou=nope,dc=halo,dc=test", "(uid=*)", vec!["1.1"]).await;
+    assert_eq!(code, 32);
+    assert!(none.is_empty());
+}
+
+#[tokio::test]
+async fn size_limit_and_unsupported_filters() {
+    let server = LdapTestServer::start(Directory::seeded(Profile::Generic))
+        .await
+        .unwrap();
+    let mut ldap = service(&server).await;
+    let (rs, res) = ldap
+        .with_search_options(ldap3::SearchOptions::new().sizelimit(2))
+        .search(
+            "ou=people,dc=halo,dc=test",
+            Scope::Subtree,
+            "(uid=*)",
+            vec!["uid"],
+        )
+        .await
+        .unwrap()
+        .success_or_partial();
+    assert_eq!((rs.len(), res.rc), (2, 4));
+    // Exactly the limit and nothing more is a success.
+    let (rs, res) = ldap
+        .with_search_options(ldap3::SearchOptions::new().sizelimit(3))
+        .search(
+            "ou=people,dc=halo,dc=test",
+            Scope::Subtree,
+            "(uid=*)",
+            vec!["uid"],
+        )
+        .await
+        .unwrap()
+        .success_or_partial();
+    assert_eq!((rs.len(), res.rc), (3, 0));
+
+    // Never a wrong answer: unsupported terms are refused, even inside a short circuit.
+    for filter in [
+        "(uid>=a)",
+        "(uid<=z)",
+        "(uid~=dana)",
+        "(&(uid=nobody)(uid>=a))",
+        "(|(uid=dana)(uid~=x))",
+        "(member:1.2.3.4:=x)",
+        "(userAccountControl:1.2.840.113556.1.4.803:=abc)",
+        "(cn:dn:=dana)",
+    ] {
+        let (rs, res) = ldap
+            .search("dc=halo,dc=test", Scope::Subtree, filter, vec!["1.1"])
+            .await
+            .unwrap()
+            .success_or_partial();
+        assert_eq!((rs.len(), res.rc), (0, 53), "{filter}");
+    }
+    // Plain equality written as an extensible match is understood.
+    let (rs, res) = ldap
+        .search(
+            "dc=halo,dc=test",
+            Scope::Subtree,
+            "(uid:=dana)",
+            vec!["1.1"],
+        )
+        .await
+        .unwrap()
+        .success_or_partial();
+    assert_eq!((rs.len(), res.rc), (1, 0));
+    // Other operations are refused, not ignored: whoami, add, delete.
+    let who = ldap.extended(ldap3::exop::WhoAmI).await.unwrap();
+    assert_eq!(who.1.rc, 53);
+    assert_eq!(
+        ldap.delete("cn=dana,ou=people,dc=halo,dc=test")
+            .await
+            .unwrap()
+            .rc,
+        53
+    );
+}
+
+#[tokio::test]
+async fn mutations_show_in_the_next_search() {
+    for profile in [Profile::ActiveDirectory, Profile::Generic] {
+        let server = LdapTestServer::start(Directory::seeded(profile))
+            .await
+            .unwrap();
+        let dir = server.directory().clone();
+        let attr = if profile == Profile::ActiveDirectory {
+            "sAMAccountName"
+        } else {
+            "uid"
+        };
+        let mut ldap = service(&server).await;
+        let people = "ou=people,dc=halo,dc=test";
+
+        let gus = dir.add_user("gus", "pw1");
+        assert_eq!(gus.dn, "cn=gus,ou=people,dc=halo,dc=test");
+        let (_, found) = find(&mut ldap, people, &format!("({attr}=gus)"), vec!["1.1"]).await;
+        assert_eq!(found.len(), 1);
+        assert_eq!(ldap.simple_bind(&gus.dn, "pw1").await.unwrap().rc, 0);
+        dir.set_password("gus", "pw2");
+        assert_eq!(ldap.simple_bind(&gus.dn, "pw1").await.unwrap().rc, 49);
+        assert_eq!(ldap.simple_bind(&gus.dn, "pw2").await.unwrap().rc, 0);
+
+        // Group membership, then a rename: DN and name change, the id does not.
+        let team = dir.add_group("team");
+        assert_eq!(team, "cn=team,ou=groups,dc=halo,dc=test");
+        dir.add_member("team", &gus.dn);
+        dir.rename("gus", "gus2");
+        let renamed = dir.user("gus2").unwrap();
+        assert_eq!(
+            (renamed.dn.as_str(), &renamed.id),
+            ("cn=gus2,ou=people,dc=halo,dc=test", &gus.id)
+        );
+        assert!(dir.user("gus").is_none());
+        let mut ldap = service(&server).await;
+        let (_, found) = find(&mut ldap, people, &format!("({attr}=gus)"), vec!["1.1"]).await;
+        assert!(found.is_empty());
+        let (_, found) = find(
+            &mut ldap,
+            "dc=halo,dc=test",
+            &format!("(&(cn=team)(member={}))", renamed.dn),
+            vec!["1.1"],
+        )
+        .await;
+        assert_eq!(found.len(), 1);
+
+        dir.remove_member("team", &renamed.dn);
+        let (_, found) = find(
+            &mut ldap,
+            "dc=halo,dc=test",
+            "(&(cn=team)(member=*))",
+            vec!["1.1"],
+        )
+        .await;
+        assert!(found.is_empty());
+        dir.delete_user("gus2");
+        assert!(dir.user("gus2").is_none());
+        let (_, found) = find(&mut ldap, people, "(cn=gus2)", vec!["1.1"]).await;
+        assert!(found.is_empty());
+    }
+}
+
+#[tokio::test]
+async fn unreachable_drops_open_connections_and_refuses_new_ones() {
+    let server = LdapTestServer::start(Directory::seeded(Profile::Generic))
+        .await
+        .unwrap();
+    let mut open = service(&server).await;
+    assert!(server.url().starts_with("ldap://127.0.0.1:"));
+    server.set_unreachable(true);
+    assert!(open
+        .search(
+            "dc=halo,dc=test",
+            Scope::Base,
+            "(objectClass=*)",
+            vec!["1.1"]
+        )
+        .await
+        .is_err());
+    // New connections are closed at once: connecting works at the TCP level, the first request fails.
+    if let Ok((conn, mut ldap)) = LdapConnAsync::new(&server.url()).await {
+        ldap3::drive!(conn);
+        assert!(ldap
+            .simple_bind(&server.directory().service_dn(), SERVICE_PASSWORD)
+            .await
+            .is_err());
+    }
+    server.set_unreachable(false);
+    let mut again = service(&server).await;
+    assert_eq!(
+        find(&mut again, "dc=halo,dc=test", "(uid=dana)", vec!["1.1"])
+            .await
+            .1
+            .len(),
+        1
+    );
+}
+
+const IN_CHAIN: &str = "member:1.2.840.113556.1.4.1941:=cn=a,dc=halo,dc=test";
+const BIT_AND: &str = "userAccountControl:1.2.840.113556.1.4.803:=2";
+
+#[tokio::test]
+async fn ad_only_extensible_matches_are_refused_by_the_generic_profile() {
+    let server = LdapTestServer::start(Directory::seeded(Profile::Generic))
+        .await
+        .unwrap();
+    let mut ldap = service(&server).await;
+    for filter in [
+        format!("({IN_CHAIN})"),
+        format!("({BIT_AND})"),
+        format!("(!({BIT_AND}))"),
+    ] {
+        let (code, entries) = find(&mut ldap, "dc=halo,dc=test", &filter, vec!["1.1"]).await;
+        assert_eq!((code, entries.len()), (53, 0), "{filter}");
+    }
+}
+
+#[tokio::test]
+async fn binary_guid_works_inside_and_or_not() {
+    let server = LdapTestServer::start(Directory::seeded(Profile::ActiveDirectory))
+        .await
+        .unwrap();
+    let dana = server.directory().user("dana").unwrap();
+    let guid = escape_bytes(&dana.id);
+    let mut ldap = service(&server).await;
+    let people = "ou=people,dc=halo,dc=test";
+    let (_, f) = find(
+        &mut ldap,
+        people,
+        &format!("(&(objectClass=user)(objectGUID={guid}))"),
+        vec!["1.1"],
+    )
+    .await;
+    assert_eq!(dns(&f), vec![dana.dn.to_lowercase()]);
+    let (_, f) = find(
+        &mut ldap,
+        people,
+        &format!("(|(sAMAccountName=zzz)(objectGUID={guid}))"),
+        vec!["1.1"],
+    )
+    .await;
+    assert_eq!(dns(&f), vec![dana.dn.to_lowercase()]);
+    let (_, f) = find(
+        &mut ldap,
+        people,
+        &format!("(&(objectClass=user)(!(objectGUID={guid})))"),
+        vec!["1.1"],
+    )
+    .await;
+    assert_eq!(f.len(), 2);
+    let (_, f) = find(
+        &mut ldap,
+        people,
+        &format!("(&(objectClass=user)(!(|(objectGUID={guid})(cn=eli))))"),
+        vec!["1.1"],
+    )
+    .await;
+    assert_eq!(dns(&f), vec!["cn=fay,ou=people,dc=halo,dc=test"]);
+}
+
+#[tokio::test]
+async fn non_utf8_substring_and_extensible_values_are_refused_not_dropped() {
+    let server = LdapTestServer::start(Directory::seeded(Profile::ActiveDirectory))
+        .await
+        .unwrap();
+    let mut ldap = service(&server).await;
+    for filter in [
+        "(sAMAccountName=\\80*)",
+        "(sAMAccountName=d*\\ff*)",
+        "(sAMAccountName=*\\c3)",
+        "(sAMAccountName:=\\80)",
+        "(objectGUID=\\80*)",
+    ] {
+        let (code, entries) = find(&mut ldap, "dc=halo,dc=test", filter, vec!["1.1"]).await;
+        assert_eq!((code, entries.len()), (53, 0), "{filter}");
+    }
+    // The connection is still usable.
+    assert_eq!(
+        find(
+            &mut ldap,
+            "dc=halo,dc=test",
+            "(sAMAccountName=dana)",
+            vec!["1.1"]
+        )
+        .await
+        .1
+        .len(),
+        1
+    );
+}
+
+#[tokio::test]
+async fn controls_are_refused_not_silently_ignored() {
+    use ldap3::controls::{MakeCritical, PagedResults, RawControl};
+    let server = LdapTestServer::start(Directory::seeded(Profile::Generic))
+        .await
+        .unwrap();
+    let mut ldap = service(&server).await;
+    let search = |ldap: &mut Ldap, ctrl: RawControl| {
+        let mut l = ldap.clone();
+        async move {
+            let r = l
+                .with_controls(ctrl)
+                .search("dc=halo,dc=test", Scope::Subtree, "(uid=dana)", vec!["1.1"])
+                .await
+                .unwrap();
+            (r.0.len(), r.1.rc)
+        }
+    };
+    let paged: RawControl = PagedResults {
+        size: 10,
+        cookie: vec![],
+    }
+    .into();
+    assert_eq!(search(&mut ldap, paged).await, (0, 53));
+    let critical_paged: RawControl = PagedResults {
+        size: 10,
+        cookie: vec![],
+    }
+    .critical()
+    .into();
+    assert_eq!(search(&mut ldap, critical_paged).await.1, 53);
+    let unknown = |crit| RawControl {
+        ctype: "1.2.3.4.5".into(),
+        crit,
+        val: None,
+    };
+    assert_eq!(search(&mut ldap, unknown(true)).await, (0, 12));
+    assert_eq!(search(&mut ldap, unknown(false)).await, (0, 12));
+    // A non-critical ManageDsaIT is deliberately ignored.
+    let dsa = RawControl {
+        ctype: "2.16.840.1.113730.3.4.2".into(),
+        crit: false,
+        val: None,
+    };
+    assert_eq!(search(&mut ldap, dsa).await, (1, 0));
+}
+
+#[tokio::test]
+async fn bind_version_and_sasl_are_refused() {
+    let server = LdapTestServer::start(Directory::seeded(Profile::Generic))
+        .await
+        .unwrap();
+    let mut ldap = connect(&server).await;
+    assert_eq!(ldap.sasl_external_bind().await.unwrap().rc, 7);
+    // Version 2, by hand: ldap3 only speaks 3.
+    let reply = raw_exchange(
+        &server,
+        &[
+            0x30, 0x0c, 0x02, 0x01, 0x01, 0x60, 0x07, 0x02, 0x01, 0x02, 0x04, 0x00, 0x80, 0x00,
+        ],
+    )
+    .await;
+    let pos = reply
+        .windows(2)
+        .position(|w| w == [0x0a, 0x01])
+        .expect("result code");
+    assert_eq!(reply[pos + 2], 2); // protocolError
+}
+
+/// Sends raw bytes, returns whatever the server answers before closing or pausing.
+async fn raw_exchange(server: &LdapTestServer, bytes: &[u8]) -> Vec<u8> {
+    use tokio::io::{AsyncReadExt, AsyncWriteExt};
+    let mut s = tokio::net::TcpStream::connect(server.url().trim_start_matches("ldap://"))
+        .await
+        .unwrap();
+    s.write_all(bytes).await.unwrap();
+    let mut buf = vec![0u8; 512];
+    let n = tokio::time::timeout(std::time::Duration::from_secs(5), s.read(&mut buf))
+        .await
+        .unwrap()
+        .unwrap();
+    buf.truncate(n);
+    buf
+}
+
+#[tokio::test]
+async fn garbage_and_truncated_pdus_close_the_connection() {
+    use tokio::io::{AsyncReadExt, AsyncWriteExt};
+    let server = LdapTestServer::start(Directory::seeded(Profile::Generic))
+        .await
+        .unwrap();
+    let garbage: [&[u8]; 4] = [
+        &[0xff; 8],
+        &[0x30, 0x03, 0x02, 0x01, 0x01], // well-formed BER, not an LDAPMessage
+        &[0x30, 0x05, 0x02, 0x01, 0x01, 0x63, 0x00], // search request with no body
+        &[0x04, 0x00],
+    ];
+    for bytes in garbage {
+        let mut s = tokio::net::TcpStream::connect(server.url().trim_start_matches("ldap://"))
+            .await
+            .unwrap();
+        s.write_all(bytes).await.unwrap();
+        // Half-close too: an incomplete PDU (the 0xff bytes) is then a truncated one.
+        s.shutdown().await.unwrap();
+        let mut buf = Vec::new();
+        let r =
+            tokio::time::timeout(std::time::Duration::from_secs(5), s.read_to_end(&mut buf)).await;
+        assert!(r.is_ok(), "server did not close {bytes:?}");
+        assert!(buf.is_empty(), "{bytes:?}");
+    }
+    // Truncated: half a valid bind, then the client closes its side.
+    let mut s = tokio::net::TcpStream::connect(server.url().trim_start_matches("ldap://"))
+        .await
+        .unwrap();
+    s.write_all(&[0x30, 0x0c, 0x02, 0x01, 0x01, 0x60, 0x07])
+        .await
+        .unwrap();
+    s.shutdown().await.unwrap();
+    let mut buf = Vec::new();
+    tokio::time::timeout(std::time::Duration::from_secs(5), s.read_to_end(&mut buf))
+        .await
+        .expect("closed")
+        .ok();
+    assert!(buf.is_empty());
+    // The server is unharmed.
+    let mut ldap = service(&server).await;
+    assert_eq!(
+        find(&mut ldap, "dc=halo,dc=test", "(uid=dana)", vec!["1.1"])
+            .await
+            .1
+            .len(),
+        1
+    );
+}
+
+#[tokio::test]
+async fn a_poisoned_directory_lock_does_not_break_the_server() {
+    let server = LdapTestServer::start(Directory::seeded(Profile::Generic))
+        .await
+        .unwrap();
+    let dir = server.directory().clone();
+    let _ = std::thread::spawn(move || dir.set_password("nobody", "x")).join(); // panics: no such user
+    let mut ldap = service(&server).await;
+    assert_eq!(
+        find(&mut ldap, "dc=halo,dc=test", "(uid=dana)", vec!["1.1"])
+            .await
+            .1
+            .len(),
+        1
+    );
+}
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
feat(ldap-testserver): add an in-process LDAP directory for tests

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````

### Task 3: feat(ldap-testserver): serve LDAPS and StartTLS with a test CA

**Draft commit:** `e46e346` (the tree this task must reproduce outside `docs/`).

**Files:**
- Modify `Cargo.lock`
- Modify `crates/ldap-testserver/Cargo.toml`
- Modify `crates/ldap-testserver/src/lib.rs`
- Modify `crates/ldap-testserver/src/server.rs`
- Create `crates/ldap-testserver/src/tls.rs`
- Create `crates/ldap-testserver/tests/tls.rs`

**Interfaces:**
- Produces: `TestCa::{new, cert_pem, cert_der, server_config, server_config_with_sans}`; `LdapTestServer::{start_ldaps, start_with_starttls, starttls_used}`; `pub use tokio_rustls::rustls`.
- URLs of TLS servers use `localhost`; leaves name `localhost` and `127.0.0.1`. Before StartTLS every operation except unbind, abandon and StartTLS gets `confidentialityRequired` (13); plaintext buffered behind a StartTLS request closes the connection; handshakes time out after 10 s.

**Tests:** LDAPS with the CA trusted, without it, with another CA, and with a name mismatch; StartTLS then bind and search; operations before StartTLS refused with 13 (including whoami); a second StartTLS refused; buffered plaintext refused; anonymous after the upgrade; unreachable and back for TLS servers.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 7fb585ddf1c281c095dcf2da29542a69efdc2b45..44feb0b7591bcb68cac4b3fe6f36143275183715 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1646,7 +1646,9 @@ dependencies = [
  "ldap3_lber",
  "ldap3_proto",
  "rand 0.8.8",
+ "rcgen",
  "tokio",
+ "tokio-rustls",
  "tokio-util",
  "tracing",
  "uuid",
diff --git a/crates/ldap-testserver/Cargo.toml b/crates/ldap-testserver/Cargo.toml
index 9f8da7a690a584ffa4828f66c08592f834a22307..6cd8db7aa3a9994aae9cb2b973b82d02baa07ebf 100644
--- a/crates/ldap-testserver/Cargo.toml
+++ b/crates/ldap-testserver/Cargo.toml
@@ -16,6 +16,8 @@ futures-util.workspace = true
 uuid.workspace = true
 tracing.workspace = true
 rand.workspace = true
+tokio-rustls.workspace = true
+rcgen.workspace = true
 
 [dev-dependencies]
 ldap3.workspace = true
diff --git a/crates/ldap-testserver/src/lib.rs b/crates/ldap-testserver/src/lib.rs
index 7425ab90a7cb6682be6d7b68929c4efc0886052b..138976382cab078285d4fd5e5206ef26c676b9c3 100644
--- a/crates/ldap-testserver/src/lib.rs
+++ b/crates/ldap-testserver/src/lib.rs
@@ -3,7 +3,8 @@
 //!
 //! A [`Directory`] is the live, mutable directory a test controls (users,
 //! groups, passwords, disabled flags); an [`LdapTestServer`] serves it over
-//! plain LDAP on `127.0.0.1`. Two [`Profile`]s: Active Directory
+//! plain LDAP, LDAPS or LDAP with required StartTLS on `127.0.0.1`; [`TestCa`]
+//! issues the certificates. Two [`Profile`]s: Active Directory
 //! (`sAMAccountName`, 16-byte `objectGUID`, `userAccountControl`, `memberOf`)
 //! and a generic one (`uid`, `entryUUID`, `groupOfNames`).
 //!
@@ -22,6 +23,11 @@ mod codec;
 mod directory;
 mod filter;
 mod server;
+mod tls;
 
 pub use directory::{DirUser, Directory, Profile, SEED_PASSWORD, SERVICE_PASSWORD};
 pub use server::LdapTestServer;
+pub use tls::TestCa;
+
+/// The rustls this crate's TLS types come from.
+pub use tokio_rustls::rustls;
diff --git a/crates/ldap-testserver/src/server.rs b/crates/ldap-testserver/src/server.rs
index b7230a3bc3f547f9f2462007a66c0f77ed018deb..78b797f1f93a629658e31785d3064f5275bfc6c5 100644
--- a/crates/ldap-testserver/src/server.rs
+++ b/crates/ldap-testserver/src/server.rs
@@ -1,6 +1,7 @@
 //! The listener and the per-connection protocol loop.
 
 use std::net::SocketAddr;
+use std::sync::atomic::{AtomicBool, Ordering};
 use std::sync::Arc;
 
 use futures_util::{SinkExt, StreamExt};
@@ -14,6 +15,8 @@ use tokio::io::{AsyncRead, AsyncWrite};
 use tokio::net::TcpListener;
 use tokio::sync::watch;
 use tokio::task::JoinHandle;
+use tokio_rustls::rustls::ServerConfig;
+use tokio_rustls::TlsAcceptor;
 use tokio_util::codec::Framed;
 use tracing::{debug, trace};
 
@@ -27,6 +30,23 @@ pub(crate) trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
 impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
 pub(crate) type BoxIo = Box<dyn Io>;
 
+/// The StartTLS extended operation's OID (RFC 4511 section 4.14).
+const OID_STARTTLS: &str = "1.3.6.1.4.1.1466.20037";
+
+/// How long a TLS handshake may take before the connection is dropped.
+const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
+
+/// How a listener treats TLS.
+#[derive(Clone)]
+enum TlsMode {
+    /// Plain LDAP.
+    Plain,
+    /// TLS from the first byte (LDAPS).
+    Implicit(TlsAcceptor),
+    /// Plain LDAP that must upgrade by StartTLS before binding or searching.
+    StartTls(TlsAcceptor),
+}
+
 /// A running in-process LDAP server on `127.0.0.1`. Dropping it stops the
 /// listener and ends every open connection.
 pub struct LdapTestServer {
@@ -34,27 +54,81 @@ pub struct LdapTestServer {
     addr: SocketAddr,
     down: Arc<watch::Sender<bool>>,
     accept: JoinHandle<()>,
+    scheme: &'static str,
+    host: &'static str,
+    starttls_used: Arc<AtomicBool>,
 }
 
 impl LdapTestServer {
     /// Serves `directory` over plain LDAP on `127.0.0.1:0`.
     pub async fn start(directory: Directory) -> std::io::Result<LdapTestServer> {
+        Self::launch(directory, TlsMode::Plain, "ldap", "127.0.0.1").await
+    }
+
+    /// Serves `directory` over LDAPS (TLS from the first byte) on
+    /// `127.0.0.1:0`. The URL names `localhost`, so clients verify the
+    /// certificate's name.
+    pub async fn start_ldaps(
+        directory: Directory,
+        tls: Arc<ServerConfig>,
+    ) -> std::io::Result<LdapTestServer> {
+        let mode = TlsMode::Implicit(TlsAcceptor::from(tls));
+        Self::launch(directory, mode, "ldaps", "localhost").await
+    }
+
+    /// Serves `directory` over plain LDAP with StartTLS offered, on
+    /// `127.0.0.1:0`. StartTLS is required: binds and searches before the
+    /// upgrade get `confidentialityRequired` (13), and a second StartTLS on an
+    /// upgraded connection gets `operationsError` (1).
+    pub async fn start_with_starttls(
+        directory: Directory,
+        tls: Arc<ServerConfig>,
+    ) -> std::io::Result<LdapTestServer> {
+        let mode = TlsMode::StartTls(TlsAcceptor::from(tls));
+        Self::launch(directory, mode, "ldap", "localhost").await
+    }
+
+    async fn launch(
+        directory: Directory,
+        mode: TlsMode,
+        scheme: &'static str,
+        host: &'static str,
+    ) -> std::io::Result<LdapTestServer> {
         let listener = TcpListener::bind("127.0.0.1:0").await?;
         let addr = listener.local_addr()?;
         let (tx, _rx) = watch::channel(false);
         let down = Arc::new(tx);
-        let accept = tokio::spawn(accept_loop(listener, directory.clone(), down.clone()));
+        let starttls_used = Arc::new(AtomicBool::new(false));
+        let accept = tokio::spawn(accept_loop(
+            listener,
+            directory.clone(),
+            down.clone(),
+            mode,
+            starttls_used.clone(),
+        ));
         Ok(LdapTestServer {
             directory,
             addr,
             down,
             accept,
+            scheme,
+            host,
+            starttls_used,
         })
     }
 
-    /// `ldap://127.0.0.1:<port>`.
+    /// The server's URL: `ldap://127.0.0.1:<port>` for plain LDAP,
+    /// `ldaps://localhost:<port>` for LDAPS, `ldap://localhost:<port>` for
+    /// StartTLS.
     pub fn url(&self) -> String {
-        format!("ldap://127.0.0.1:{}", self.addr.port())
+        format!("{}://{}:{}", self.scheme, self.host, self.addr.port())
+    }
+
+    /// Whether any connection has upgraded with StartTLS. It becomes true when
+    /// the server's handshake completes, which can be just after the client's
+    /// does: assert it after a round trip on the upgraded connection.
+    pub fn starttls_used(&self) -> bool {
+        self.starttls_used.load(Ordering::SeqCst)
     }
 
     /// The directory being served.
@@ -75,7 +149,13 @@ impl Drop for LdapTestServer {
     }
 }
 
-async fn accept_loop(listener: TcpListener, directory: Directory, down: Arc<watch::Sender<bool>>) {
+async fn accept_loop(
+    listener: TcpListener,
+    directory: Directory,
+    down: Arc<watch::Sender<bool>>,
+    mode: TlsMode,
+    used: Arc<AtomicBool>,
+) {
     loop {
         let Ok((stream, peer)) = listener.accept().await else {
             return;
@@ -87,7 +167,34 @@ async fn accept_loop(listener: TcpListener, directory: Directory, down: Arc<watc
         }
         let rx = down.subscribe();
         let dir = directory.clone();
-        tokio::spawn(serve_connection(Box::new(stream), dir, rx));
+        let mode = mode.clone();
+        let used = used.clone();
+        tokio::spawn(async move {
+            let mut rx = rx;
+            let (io, tls) = match mode {
+                TlsMode::Plain => (Box::new(stream) as BoxIo, None),
+                TlsMode::StartTls(acceptor) => (Box::new(stream) as BoxIo, Some(acceptor)),
+                TlsMode::Implicit(acceptor) => {
+                    // A handshake that never finishes must not outlive the server.
+                    let hs = tokio::select! {
+                        _ = rx.wait_for(|d| *d) => return,
+                        h = tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)) => h,
+                    };
+                    match hs {
+                        Ok(Ok(t)) => (Box::new(t) as BoxIo, None),
+                        Ok(Err(e)) => {
+                            debug!(%e, "tls handshake failed");
+                            return;
+                        }
+                        Err(_) => {
+                            debug!("tls handshake timed out");
+                            return;
+                        }
+                    }
+                }
+            };
+            serve_connection(io, dir, rx, tls, used).await;
+        });
     }
 }
 
@@ -115,9 +222,18 @@ fn reply(msgid: i32, op: LdapOp) -> LdapMsg {
     }
 }
 
-async fn serve_connection(io: BoxIo, dir: Directory, mut down: watch::Receiver<bool>) {
+/// Runs one connection. `starttls` is `Some` when this listener requires
+/// StartTLS: it is cleared to a "done" state once the stream is upgraded.
+async fn serve_connection(
+    io: BoxIo,
+    dir: Directory,
+    mut down: watch::Receiver<bool>,
+    starttls: Option<TlsAcceptor>,
+    used: Arc<AtomicBool>,
+) {
     let mut framed = Framed::new(io, crate::codec::Codec::default());
     let mut identity = Identity::Anonymous;
+    let mut upgraded = false;
     loop {
         let msg = tokio::select! {
             // True when the server went down, or was dropped (sender gone).
@@ -128,7 +244,18 @@ async fn serve_connection(io: BoxIo, dir: Directory, mut down: watch::Receiver<b
             },
         };
         let LdapMsg { msgid, op, ctrl } = msg;
-        let replies: Vec<LdapMsg> = if let Some((code, why)) = control_refusal(&ctrl) {
+        let mut upgrade_now = false;
+        let pre_tls = starttls.is_some() && !upgraded;
+        let allowed_pre_tls = matches!(&op, LdapOp::UnbindRequest | LdapOp::AbandonRequest(_))
+            || matches!(&op, LdapOp::ExtendedRequest(r) if r.name == OID_STARTTLS);
+        let replies: Vec<LdapMsg> = if pre_tls && !allowed_pre_tls {
+            vec![refuse_op(
+                msgid,
+                &op,
+                LdapResultCode::ConfidentialityRequired,
+                "StartTLS required",
+            )]
+        } else if let Some((code, why)) = control_refusal(&ctrl) {
             vec![refuse_op(msgid, &op, code, why)]
         } else {
             match op {
@@ -140,6 +267,22 @@ async fn serve_connection(io: BoxIo, dir: Directory, mut down: watch::Receiver<b
                     vec![reply(msgid, LdapOp::BindResponse(res))]
                 }
                 LdapOp::SearchRequest(req) => search(&dir, &identity, msgid, &req),
+                LdapOp::ExtendedRequest(req) if req.name == OID_STARTTLS && starttls.is_some() => {
+                    let (code, why) = if upgraded {
+                        (LdapResultCode::OperationsError, "TLS already established")
+                    } else {
+                        upgrade_now = true;
+                        (LdapResultCode::Success, "")
+                    };
+                    vec![reply(
+                        msgid,
+                        LdapOp::ExtendedResponse(LdapExtendedResponse {
+                            res: result(code, why),
+                            name: upgrade_now.then(|| OID_STARTTLS.to_string()),
+                            value: None,
+                        }),
+                    )]
+                }
                 other => vec![refuse_op(
                     msgid,
                     &other,
@@ -153,6 +296,28 @@ async fn serve_connection(io: BoxIo, dir: Directory, mut down: watch::Receiver<b
                 return;
             }
         }
+        if upgrade_now {
+            let Some(acceptor) = &starttls else { return };
+            let parts = framed.into_parts();
+            // Bytes already buffered behind the StartTLS request would be
+            // plaintext the client never encrypted: refuse and close.
+            if !parts.read_buf.is_empty() {
+                debug!("data after StartTLS request: closing");
+                return;
+            }
+            let hs = tokio::select! {
+                _ = down.wait_for(|d| *d) => return,
+                h = tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(parts.io)) => h,
+            };
+            let Ok(Ok(tls)) = hs else {
+                debug!("starttls handshake failed");
+                return;
+            };
+            used.store(true, Ordering::SeqCst);
+            upgraded = true;
+            identity = Identity::Anonymous;
+            framed = Framed::new(Box::new(tls) as BoxIo, crate::codec::Codec::default());
+        }
     }
 }
 
diff --git a/crates/ldap-testserver/src/tls.rs b/crates/ldap-testserver/src/tls.rs
new file mode 100644
index 0000000000000000000000000000000000000000..4196b5375a3045b7858c2903b4993b882d4ca1dc
--- /dev/null
+++ b/crates/ldap-testserver/src/tls.rs
@@ -0,0 +1,86 @@
+//! A throwaway certificate authority for TLS tests.
+
+use std::net::IpAddr;
+use std::sync::Arc;
+
+use rcgen::{
+    BasicConstraints, CertificateParams, DistinguishedName, DnType, Ia5String, IsCa, KeyPair,
+    SanType,
+};
+use tokio_rustls::rustls::crypto::ring::default_provider;
+use tokio_rustls::rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
+use tokio_rustls::rustls::ServerConfig;
+
+/// A self-signed test CA ("Halo Test LDAP CA") that signs server leaves.
+pub struct TestCa {
+    cert: rcgen::Certificate,
+    key: KeyPair,
+}
+
+impl Default for TestCa {
+    fn default() -> Self {
+        Self::new()
+    }
+}
+
+impl TestCa {
+    /// A fresh CA with a new key.
+    pub fn new() -> TestCa {
+        let key = KeyPair::generate().expect("generate CA key");
+        let mut params = CertificateParams::default();
+        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
+        let mut dn = DistinguishedName::new();
+        dn.push(DnType::CommonName, "Halo Test LDAP CA");
+        params.distinguished_name = dn;
+        let cert = params.self_signed(&key).expect("self-sign CA");
+        TestCa { cert, key }
+    }
+
+    /// The CA certificate, PEM encoded.
+    pub fn cert_pem(&self) -> String {
+        self.cert.pem()
+    }
+
+    /// The CA certificate, DER encoded (for building a client root store).
+    pub fn cert_der(&self) -> Vec<u8> {
+        self.cert.der().to_vec()
+    }
+
+    /// A server config whose leaf certificate is signed by this CA and names
+    /// `localhost`, `127.0.0.1` and `host` (a DNS name or an IP address).
+    pub fn server_config(&self, host: &str) -> Arc<ServerConfig> {
+        let mut sans = vec!["localhost", "127.0.0.1"];
+        if !sans.contains(&host) {
+            sans.push(host);
+        }
+        self.server_config_with_sans(&sans)
+    }
+
+    /// Like [`TestCa::server_config`] but the leaf names exactly `sans`
+    /// (each a DNS name or an IP address): for hostname-mismatch tests.
+    pub fn server_config_with_sans(&self, sans: &[&str]) -> Arc<ServerConfig> {
+        let key = KeyPair::generate().expect("generate leaf key");
+        let mut params = CertificateParams::default();
+        params.subject_alt_names = sans
+            .iter()
+            .map(|s| match s.parse::<IpAddr>() {
+                Ok(ip) => SanType::IpAddress(ip),
+                Err(_) => SanType::DnsName(Ia5String::try_from(s.to_string()).expect("ascii SAN")),
+            })
+            .collect();
+        let mut dn = DistinguishedName::new();
+        dn.push(DnType::CommonName, "Halo Test LDAP server");
+        params.distinguished_name = dn;
+        let leaf = params
+            .signed_by(&key, &self.cert, &self.key)
+            .expect("sign leaf");
+        let der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
+        let config = ServerConfig::builder_with_provider(Arc::new(default_provider()))
+            .with_safe_default_protocol_versions()
+            .expect("protocol versions")
+            .with_no_client_auth()
+            .with_single_cert(vec![leaf.der().clone()], der)
+            .expect("server certificate");
+        Arc::new(config)
+    }
+}
diff --git a/crates/ldap-testserver/tests/tls.rs b/crates/ldap-testserver/tests/tls.rs
new file mode 100644
index 0000000000000000000000000000000000000000..7eac782ac174ec83a846b063f3a85bde1007bf4c
--- /dev/null
+++ b/crates/ldap-testserver/tests/tls.rs
@@ -0,0 +1,301 @@
+//! LDAPS and StartTLS, driven by a real client (`ldap3`) over a test CA.
+
+use std::sync::Arc;
+use std::time::Duration;
+
+use halo_ldap_testserver::rustls::crypto::ring::default_provider;
+use halo_ldap_testserver::rustls::pki_types::CertificateDer;
+use halo_ldap_testserver::rustls::{ClientConfig, RootCertStore};
+use halo_ldap_testserver::{Directory, LdapTestServer, Profile, TestCa, SERVICE_PASSWORD};
+use ldap3::{Ldap, LdapConnAsync, LdapConnSettings, Scope};
+
+fn client_config(ca: Option<&TestCa>) -> Arc<ClientConfig> {
+    let mut roots = RootCertStore::empty();
+    if let Some(ca) = ca {
+        roots.add(CertificateDer::from(ca.cert_der())).unwrap();
+    }
+    let cfg = ClientConfig::builder_with_provider(Arc::new(default_provider()))
+        .with_safe_default_protocol_versions()
+        .unwrap()
+        .with_root_certificates(roots)
+        .with_no_client_auth();
+    Arc::new(cfg)
+}
+
+fn settings(ca: Option<&TestCa>, starttls: bool) -> LdapConnSettings {
+    LdapConnSettings::new()
+        .set_config(client_config(ca))
+        .set_starttls(starttls)
+        .set_conn_timeout(Duration::from_secs(10))
+}
+
+async fn open(url: &str, s: LdapConnSettings) -> Result<Ldap, ldap3::LdapError> {
+    let (conn, ldap) = LdapConnAsync::with_settings(s, url).await?;
+    ldap3::drive!(conn);
+    Ok(ldap)
+}
+
+fn directory() -> Directory {
+    Directory::seeded(Profile::ActiveDirectory)
+}
+
+async fn bind_and_search(ldap: &mut Ldap, dir: &Directory) {
+    let rc = ldap
+        .simple_bind(&dir.service_dn(), SERVICE_PASSWORD)
+        .await
+        .unwrap()
+        .rc;
+    assert_eq!(rc, 0);
+    let ldap3::SearchResult(rs, res) = ldap
+        .search(
+            &dir.base_dn(),
+            Scope::Subtree,
+            "(objectClass=*)",
+            vec!["1.1"],
+        )
+        .await
+        .unwrap();
+    assert_eq!(res.rc, 0);
+    assert!(!rs.is_empty());
+}
+
+#[tokio::test]
+async fn ldaps_with_trusted_ca_works() {
+    let ca = TestCa::new();
+    let dir = directory();
+    let server = LdapTestServer::start_ldaps(dir.clone(), ca.server_config("localhost"))
+        .await
+        .unwrap();
+    assert!(server.url().starts_with("ldaps://localhost:"));
+    let mut ldap = open(&server.url(), settings(Some(&ca), false))
+        .await
+        .unwrap();
+    bind_and_search(&mut ldap, &dir).await;
+}
+
+#[tokio::test]
+async fn ldaps_without_the_ca_fails_the_handshake() {
+    let ca = TestCa::new();
+    let server = LdapTestServer::start_ldaps(directory(), ca.server_config("localhost"))
+        .await
+        .unwrap();
+    assert!(open(&server.url(), settings(None, false)).await.is_err());
+}
+
+#[tokio::test]
+async fn ldaps_with_another_ca_fails_the_handshake() {
+    let ca = TestCa::new();
+    let other = TestCa::new();
+    let server = LdapTestServer::start_ldaps(directory(), ca.server_config("localhost"))
+        .await
+        .unwrap();
+    assert!(open(&server.url(), settings(Some(&other), false))
+        .await
+        .is_err());
+}
+
+#[tokio::test]
+async fn ldaps_hostname_mismatch_is_refused() {
+    let ca = TestCa::new();
+    // The CA is trusted, but the leaf does not name `localhost`. (127.0.0.2
+    // would not do on macOS: only 127.0.0.1 is bound on the loopback.)
+    let cfg = ca.server_config_with_sans(&["ldap.other.example"]);
+    let server = LdapTestServer::start_ldaps(directory(), cfg).await.unwrap();
+    assert!(open(&server.url(), settings(Some(&ca), false))
+        .await
+        .is_err());
+}
+
+#[tokio::test]
+async fn starttls_then_bind_and_search() {
+    let ca = TestCa::new();
+    let dir = directory();
+    let server = LdapTestServer::start_with_starttls(dir.clone(), ca.server_config("localhost"))
+        .await
+        .unwrap();
+    assert!(server.url().starts_with("ldap://localhost:"));
+    assert!(!server.starttls_used());
+    let mut ldap = open(&server.url(), settings(Some(&ca), true))
+        .await
+        .unwrap();
+    // The server records the upgrade just after its handshake returns, which
+    // can be a moment after the client's does; the bind below is only
+    // answered once it has.
+    bind_and_search(&mut ldap, &dir).await;
+    assert!(server.starttls_used());
+}
+
+#[tokio::test]
+async fn starttls_without_the_ca_fails() {
+    let ca = TestCa::new();
+    let server = LdapTestServer::start_with_starttls(directory(), ca.server_config("localhost"))
+        .await
+        .unwrap();
+    assert!(open(&server.url(), settings(None, true)).await.is_err());
+    assert!(!server.starttls_used());
+}
+
+#[tokio::test]
+async fn bind_and_search_before_starttls_get_confidentiality_required() {
+    let ca = TestCa::new();
+    let dir = directory();
+    let server = LdapTestServer::start_with_starttls(dir.clone(), ca.server_config("localhost"))
+        .await
+        .unwrap();
+    let mut ldap = open(&server.url(), settings(Some(&ca), false))
+        .await
+        .unwrap();
+    let rc = ldap
+        .simple_bind(&dir.service_dn(), SERVICE_PASSWORD)
+        .await
+        .unwrap()
+        .rc;
+    assert_eq!(rc, 13);
+    let res = ldap
+        .search(
+            &dir.base_dn(),
+            Scope::Subtree,
+            "(objectClass=*)",
+            vec!["1.1"],
+        )
+        .await
+        .unwrap();
+    assert_eq!(res.1.rc, 13);
+    assert!(!server.starttls_used());
+}
+
+#[tokio::test]
+async fn second_starttls_gets_operations_error() {
+    let ca = TestCa::new();
+    let server = LdapTestServer::start_with_starttls(directory(), ca.server_config("localhost"))
+        .await
+        .unwrap();
+    let mut ldap = open(&server.url(), settings(Some(&ca), true))
+        .await
+        .unwrap();
+    let res = ldap
+        .extended(ldap3::exop::Exop {
+            name: Some("1.3.6.1.4.1.1466.20037".to_string()),
+            val: None,
+        })
+        .await
+        .map(|r| r.1.rc)
+        .unwrap();
+    assert_eq!(res, 1);
+}
+
+#[tokio::test]
+async fn unreachable_applies_to_tls_servers() {
+    let ca = TestCa::new();
+    let server = LdapTestServer::start_ldaps(directory(), ca.server_config("localhost"))
+        .await
+        .unwrap();
+    server.set_unreachable(true);
+    assert!(open(&server.url(), settings(Some(&ca), false))
+        .await
+        .is_err());
+    server.set_unreachable(false);
+    assert!(open(&server.url(), settings(Some(&ca), false))
+        .await
+        .is_ok());
+}
+
+#[tokio::test]
+async fn ca_pem_is_a_certificate() {
+    assert!(TestCa::new()
+        .cert_pem()
+        .starts_with("-----BEGIN CERTIFICATE-----"));
+}
+
+#[tokio::test]
+async fn whoami_before_starttls_gets_confidentiality_required() {
+    let ca = TestCa::new();
+    let server = LdapTestServer::start_with_starttls(directory(), ca.server_config("localhost"))
+        .await
+        .unwrap();
+    let mut ldap = open(&server.url(), settings(Some(&ca), false))
+        .await
+        .unwrap();
+    let rc = ldap
+        .extended(ldap3::exop::WhoAmI)
+        .await
+        .map(|r| r.1.rc)
+        .unwrap();
+    assert_eq!(rc, 13);
+}
+
+fn ber_len(n: usize) -> Vec<u8> {
+    if n < 128 {
+        vec![n as u8]
+    } else {
+        vec![0x81, n as u8]
+    }
+}
+
+fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
+    let mut v = vec![tag];
+    v.extend(ber_len(body.len()));
+    v.extend_from_slice(body);
+    v
+}
+
+fn msg(id: u8, op: Vec<u8>) -> Vec<u8> {
+    let mut body = tlv(0x02, &[id]);
+    body.extend(op);
+    tlv(0x30, &body)
+}
+
+fn starttls_request() -> Vec<u8> {
+    msg(1, tlv(0x77, &tlv(0x80, b"1.3.6.1.4.1.1466.20037")))
+}
+
+fn anonymous_bind() -> Vec<u8> {
+    let mut b = tlv(0x02, &[3]);
+    b.extend(tlv(0x04, b""));
+    b.extend(tlv(0x80, b""));
+    msg(2, tlv(0x60, &b))
+}
+
+#[tokio::test]
+async fn data_buffered_behind_starttls_closes_the_connection() {
+    use tokio::io::{AsyncReadExt, AsyncWriteExt};
+    let ca = TestCa::new();
+    let server = LdapTestServer::start_with_starttls(directory(), ca.server_config("localhost"))
+        .await
+        .unwrap();
+    let port = server.url().rsplit(':').next().unwrap().to_string();
+    let mut sock = tokio::net::TcpStream::connect(format!("127.0.0.1:{port}"))
+        .await
+        .unwrap();
+    let mut both = starttls_request();
+    both.extend(anonymous_bind());
+    sock.write_all(&both).await.unwrap();
+    // The StartTLS response may arrive, but the stream then ends: no handshake.
+    let mut all = Vec::new();
+    let read = tokio::time::timeout(Duration::from_secs(5), sock.read_to_end(&mut all)).await;
+    assert!(read.is_ok(), "server did not close the connection");
+    assert!(!server.starttls_used());
+}
+
+#[tokio::test]
+async fn identity_is_anonymous_after_starttls() {
+    let ca = TestCa::new();
+    let dir = directory();
+    let server = LdapTestServer::start_with_starttls(dir.clone(), ca.server_config("localhost"))
+        .await
+        .unwrap();
+    let mut ldap = open(&server.url(), settings(Some(&ca), true))
+        .await
+        .unwrap();
+    let res = ldap
+        .search(
+            &dir.base_dn(),
+            Scope::Subtree,
+            "(objectClass=*)",
+            vec!["1.1"],
+        )
+        .await
+        .unwrap();
+    assert_ne!(res.1.rc, 0);
+    assert_ne!(res.1.rc, 13);
+}
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
feat(ldap-testserver): serve LDAPS and StartTLS with a test CA

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````

### Task 4: feat(server-ldap): add the directory client for LDAP and Active Directory

**Draft commit:** `6919a0b` (the tree this task must reproduce outside `docs/`).

**Files:**
- Modify `Cargo.lock`
- Modify `Cargo.toml`
- Modify `crates/ldap-testserver/src/directory.rs`
- Modify `crates/ldap-testserver/src/server.rs`
- Modify `crates/ldap-testserver/tests/directory.rs`
- Create `crates/server-ldap/Cargo.toml`
- Create `crates/server-ldap/src/directory.rs`
- Create `crates/server-ldap/src/lib.rs`
- Create `crates/server-ldap/src/settings.rs`
- Create `crates/server-ldap/src/text.rs`
- Create `crates/server-ldap/tests/directory.rs`
- Create `crates/server-ldap/tests/settings.rs`

**Interfaces:**
- Produces (`halo_server_ldap`):
  - `LdapSettings` (fields as spec §6.1), `LdapSettings::{preset_defaults, validate, effective_group_base}`, `Preset`, `Provisioning`, `SettingsError`; `Debug` redacts the bind password;
  - `escape_filter_value`, `escape_filter_bytes`, `normalize_dn`, `dn_eq`, `directory_id_from`, `directory_id_filter`;
  - `DirectoryUser { dn, username, directory_id, disabled, groups }` with `in_group`; `DirectoryGroup { dn, name }`; `BindOutcome::{Ok(DirectoryUser), WrongCredentials}`; `DirectoryError::{Unreachable, Tls, ServiceBind, Protocol, Unencrypted}`;
  - `Directory::{new, settings, authenticate, find_by_username, find_by_ids, search_users, search_groups}`.
- Behaviour: an empty password or username never reaches the network; the user's bind uses its own connection; `find_by_ids` asks at most 50 ids per query and keys the map by directory id (lower-case hex for AD); at most 4 service connections; failover to the next URL only on `Unreachable` or `Tls`.

**Tests:** Escaping and DN helpers; presets and validation; sign-in (right, wrong, unknown, empty, whitespace and disabled) in both profiles; lookups by more than 50 ids; nested and direct groups; prefix searches with `*` escaped; LDAPS, StartTLS, plain refused without the switch, untrusted CA and name mismatch refused, custom-CA-only; failover; unreachable; search references skipped; a server size limit is an error; 12 concurrent lookups use at most 4 binds.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 44feb0b7591bcb68cac4b3fe6f36143275183715..e0e5c9fb958db74a2aa1d68391c678133f496fc7 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1868,6 +1868,21 @@ dependencies = [
  "zeroize",
 ]
 
+[[package]]
+name = "halo-server-ldap"
+version = "0.1.0"
+dependencies = [
+ "halo-ldap-testserver",
+ "ldap3",
+ "rustls-native-certs",
+ "serde",
+ "serde_json",
+ "thiserror 2.0.21",
+ "tokio",
+ "tokio-rustls",
+ "tracing",
+]
+
 [[package]]
 name = "halo-server-testserver"
 version = "0.1.0"
diff --git a/Cargo.toml b/Cargo.toml
index 311d508339ac494b243015e3fb2b2e474523a984..1a3d06f6f92dbae0ed3ae6854039c3ebeb5999ab 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -23,6 +23,7 @@ members = [
     "crates/ffi",
     "crates/server-api",
     "crates/server-auth",
+    "crates/server-ldap",
     "crates/server",
     "crates/sync-http",
     "crates/vault-log",
@@ -63,6 +64,7 @@ halo-sync-http = { path = "crates/sync-http" }
 halo-vault-log = { path = "crates/vault-log" }
 halo-server-testserver = { path = "crates/server-testserver" }
 halo-ldap-testserver = { path = "crates/ldap-testserver" }
+halo-server-ldap = { path = "crates/server-ldap" }
 uniffi = { version = "0.32", features = ["cli"] }
 serde = { version = "1", features = ["derive"] }
 serde_json = "1"
@@ -119,6 +121,7 @@ ldap3_proto = "0.9"
 ldap3_lber = "0.9"
 bytes = "1"
 ldap3 = { version = "0.12", default-features = false, features = ["tls-rustls-ring"] }
+rustls-native-certs = "0.8"
 tokio-util = { version = "0.7", features = ["codec"] }
 
 # Start with focused safety checks; expand documentation lints as APIs are documented.
diff --git a/crates/ldap-testserver/src/directory.rs b/crates/ldap-testserver/src/directory.rs
index 754b6ccc95f8bda5cd97a199a6954d06c8f7adba..c663eb76b6c5d7eb7480fcacbf5573091679cbdf 100644
--- a/crates/ldap-testserver/src/directory.rs
+++ b/crates/ldap-testserver/src/directory.rs
@@ -49,6 +49,8 @@ pub(crate) struct State {
     pub users: Vec<UserRec>,
     pub groups: Vec<GroupRec>,
     pub bind_count: u64,
+    pub referrals: Vec<(String, String)>,
+    pub server_size_limit: usize,
 }
 
 /// One directory entry as a search sees it.
@@ -96,6 +98,8 @@ impl Directory {
                 users: Vec::new(),
                 groups: Vec::new(),
                 bind_count: 0,
+                referrals: Vec::new(),
+                server_size_limit: 0,
             })),
         }
     }
@@ -268,6 +272,20 @@ impl Directory {
             .map(|u| dir_user(&s, u))
     }
 
+    /// Makes every subtree search whose scope covers `base_dn` also return a
+    /// search result reference to `url` (as AD does at a domain root).
+    pub fn add_referral(&self, base_dn: &str, url: &str) {
+        self.lock()
+            .referrals
+            .push((base_dn.to_string(), url.to_string()));
+    }
+
+    /// A server-side size limit applied to every search (0 = none), like AD's
+    /// MaxPageSize: the effective limit is the smaller of this and the client's.
+    pub fn set_server_size_limit(&self, n: usize) {
+        self.lock().server_size_limit = n;
+    }
+
     /// Bind requests seen so far (successful, failed and anonymous).
     pub fn bind_count(&self) -> u64 {
         self.lock().bind_count
diff --git a/crates/ldap-testserver/src/server.rs b/crates/ldap-testserver/src/server.rs
index 78b797f1f93a629658e31785d3064f5275bfc6c5..0c8b07658dc6d6b5ac09788aaec9fc2449b97748 100644
--- a/crates/ldap-testserver/src/server.rs
+++ b/crates/ldap-testserver/src/server.rs
@@ -9,7 +9,7 @@ use ldap3_proto::control::LdapControl;
 use ldap3_proto::proto::{
     LdapBindCred, LdapBindRequest, LdapBindResponse, LdapExtendedResponse, LdapMsg, LdapOp,
     LdapPartialAttribute, LdapResult, LdapResultCode, LdapSearchRequest, LdapSearchResultEntry,
-    LdapSearchScope,
+    LdapSearchResultReference, LdapSearchScope,
 };
 use tokio::io::{AsyncRead, AsyncWrite};
 use tokio::net::TcpListener;
@@ -507,7 +507,11 @@ fn search(
     if !entries.iter().any(|e| norm_dn(&e.dn) == norm_dn(&req.base)) {
         return done(LdapResultCode::NoSuchObject, "no such base");
     }
-    let limit = usize::try_from(req.sizelimit).unwrap_or(0);
+    let client_limit = usize::try_from(req.sizelimit).unwrap_or(0);
+    let limit = match (client_limit, s.server_size_limit) {
+        (0, n) | (n, 0) => n,
+        (a, b) => a.min(b),
+    };
     let mut out = Vec::new();
     let mut exceeded = false;
     for e in entries
@@ -524,6 +528,18 @@ fn search(
             LdapOp::SearchResultEntry(project(e, &req.attrs, req.typesonly)),
         ));
     }
+    if matches!(req.scope, LdapSearchScope::Subtree) {
+        for (base, url) in &s.referrals {
+            if in_scope(base, &req.base, &req.scope) {
+                out.push(reply(
+                    msgid,
+                    LdapOp::SearchResultReference(LdapSearchResultReference {
+                        uris: vec![url.clone()],
+                    }),
+                ));
+            }
+        }
+    }
     drop(s);
     let (code, msg) = if exceeded {
         (LdapResultCode::SizeLimitExceeded, "size limit exceeded")
diff --git a/crates/ldap-testserver/tests/directory.rs b/crates/ldap-testserver/tests/directory.rs
index 831f4510d21da39b3bcede2cdca91057b7662fcd..4845b590619c7ad06217b627e886fec0025a117b 100644
--- a/crates/ldap-testserver/tests/directory.rs
+++ b/crates/ldap-testserver/tests/directory.rs
@@ -790,3 +790,35 @@ async fn a_poisoned_directory_lock_does_not_break_the_server() {
         1
     );
 }
+
+#[tokio::test]
+async fn referrals_and_a_server_size_limit() {
+    let dir = Directory::seeded(Profile::ActiveDirectory);
+    dir.add_referral("ou=people,dc=halo,dc=test", "ldap://other.example/dc=x");
+    let server = LdapTestServer::start(dir.clone()).await.unwrap();
+    let mut ldap = service(&server).await;
+    let mut stream = ldap
+        .streaming_search(
+            "dc=halo,dc=test",
+            Scope::Subtree,
+            "(sAMAccountName=dana)",
+            vec!["1.1"],
+        )
+        .await
+        .unwrap();
+    let (mut entries, mut refs) = (0, 0);
+    while let Some(re) = stream.next().await.unwrap() {
+        if re.is_ref() {
+            refs += 1;
+        } else {
+            entries += 1;
+        }
+    }
+    assert_eq!((entries, refs), (1, 1));
+    assert_eq!(stream.finish().await.rc, 0);
+    // A server-side limit applies even when the client asks for none.
+    dir.set_server_size_limit(2);
+    let (rc, rs) = find(&mut ldap, "dc=halo,dc=test", "(objectClass=*)", vec!["1.1"]).await;
+    assert_eq!(rc, 4);
+    assert_eq!(rs.len(), 2);
+}
diff --git a/crates/server-ldap/Cargo.toml b/crates/server-ldap/Cargo.toml
new file mode 100644
index 0000000000000000000000000000000000000000..f759601d94dd9bfee82a637e0b146c4ba8ffa411
--- /dev/null
+++ b/crates/server-ldap/Cargo.toml
@@ -0,0 +1,24 @@
+[package]
+name = "halo-server-ldap"
+version.workspace = true
+edition.workspace = true
+rust-version.workspace = true
+publish.workspace = true
+description = "Directory client for the Halo server: LDAP and Active Directory lookups, binds and settings."
+
+[dependencies]
+ldap3.workspace = true
+tokio-rustls.workspace = true
+rustls-native-certs.workspace = true
+serde.workspace = true
+thiserror.workspace = true
+tracing.workspace = true
+tokio.workspace = true
+
+[dev-dependencies]
+halo-ldap-testserver.workspace = true
+tokio.workspace = true
+serde_json.workspace = true
+
+[lints]
+workspace = true
diff --git a/crates/server-ldap/src/directory.rs b/crates/server-ldap/src/directory.rs
new file mode 100644
index 0000000000000000000000000000000000000000..ee2c07a1a6e11a794c5e560beeabecc504d0a943
--- /dev/null
+++ b/crates/server-ldap/src/directory.rs
@@ -0,0 +1,612 @@
+//! Connections, the service-connection pool, and user / group lookups.
+
+use std::collections::{HashMap, HashSet};
+use std::sync::{Arc, Mutex};
+use std::time::Duration;
+
+use tokio::sync::Semaphore;
+
+use ldap3::{Ldap, LdapConnAsync, LdapConnSettings, LdapError, Scope, SearchEntry, SearchOptions};
+use tokio_rustls::rustls::crypto::ring::default_provider;
+use tokio_rustls::rustls::{ClientConfig, RootCertStore};
+
+use crate::settings::{parse_ca, LdapSettings, Preset, SettingsError};
+use crate::text::{
+    directory_id_filter, directory_id_from, dn_eq, escape_filter_value, normalize_dn,
+};
+
+const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
+const OP_TIMEOUT: Duration = Duration::from_secs(10);
+const MAX_IDLE: usize = 4;
+/// Ids per lookup query (R4).
+const ID_BATCH: usize = 50;
+
+/// A directory account as Halo sees it.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct DirectoryUser {
+    pub dn: String,
+    pub username: String,
+    pub directory_id: String,
+    /// Matches `disabled_filter`.
+    pub disabled: bool,
+    /// Group DNs (`membership_filter` under the group base), as returned.
+    pub groups: Vec<String>,
+}
+
+impl DirectoryUser {
+    /// Whether the user is in the group with this DN (case and spacing insensitive).
+    pub fn in_group(&self, dn: &str) -> bool {
+        self.groups.iter().any(|g| dn_eq(g, dn))
+    }
+}
+
+/// A group found by a name search.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct DirectoryGroup {
+    pub dn: String,
+    pub name: String,
+}
+
+/// Why a directory call failed.
+#[derive(Debug, thiserror::Error)]
+pub enum DirectoryError {
+    /// Connect, TLS or timeout on every URL.
+    #[error("can't reach the directory: {0}")]
+    Unreachable(String),
+    #[error("directory TLS error: {0}")]
+    Tls(String),
+    #[error("the service account's bind was refused")]
+    ServiceBind,
+    /// Search errors and unexpected results.
+    #[error("directory error: {0}")]
+    Protocol(String),
+    #[error("plain LDAP needs allow_unencrypted")]
+    Unencrypted,
+}
+
+/// What a user's own bind found.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub enum BindOutcome {
+    Ok(DirectoryUser),
+    /// Unknown user, no or several matches, empty or wrong password, or a
+    /// disabled account's refused bind.
+    WrongCredentials,
+}
+
+struct Inner {
+    settings: LdapSettings,
+    tls: Arc<ClientConfig>,
+    idle: Mutex<Vec<Ldap>>,
+    /// Bounds concurrent service connections (idle and in use) to `MAX_IDLE`.
+    permits: Arc<Semaphore>,
+}
+
+/// A directory client: settings, a TLS config, and up to four pooled service
+/// connections. Cheap to clone.
+#[derive(Clone)]
+pub struct Directory {
+    inner: Arc<Inner>,
+}
+
+impl std::fmt::Debug for Directory {
+    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
+        f.debug_struct("Directory")
+            .field("settings", &self.inner.settings)
+            .finish_non_exhaustive()
+    }
+}
+
+fn build_tls(s: &LdapSettings) -> Result<Arc<ClientConfig>, SettingsError> {
+    let mut roots = RootCertStore::empty();
+    let ca = match &s.custom_ca_pem {
+        Some(p) if !p.trim().is_empty() => Some(parse_ca(p)?),
+        _ => None,
+    };
+    if !(s.custom_ca_only && ca.is_some()) {
+        let native = rustls_native_certs::load_native_certs();
+        for e in &native.errors {
+            tracing::warn!("loading a system root certificate failed: {e}");
+        }
+        let (added, ignored) = roots.add_parsable_certificates(native.certs);
+        tracing::debug!(added, ignored, "system roots loaded");
+    }
+    for c in ca.into_iter().flatten() {
+        roots
+            .add(c)
+            .map_err(|e| SettingsError::BadCa(e.to_string()))?;
+    }
+    let cfg = ClientConfig::builder_with_provider(Arc::new(default_provider()))
+        .with_safe_default_protocol_versions()
+        .map_err(|e| SettingsError::BadCa(e.to_string()))?
+        .with_root_certificates(roots)
+        .with_no_client_auth();
+    Ok(Arc::new(cfg))
+}
+
+fn first_rdn_value(dn: &str) -> String {
+    let first = dn.split(',').next().unwrap_or(dn);
+    first
+        .split_once('=')
+        .map_or(first, |(_, v)| v)
+        .trim()
+        .to_string()
+}
+
+/// The first value of an attribute (name compared case-insensitively), as bytes;
+/// binary attributes first.
+fn raw_attr(e: &SearchEntry, name: &str) -> Option<Vec<u8>> {
+    if let Some(v) = e
+        .bin_attrs
+        .iter()
+        .find(|(k, _)| k.eq_ignore_ascii_case(name))
+        .and_then(|(_, v)| v.first())
+    {
+        return Some(v.clone());
+    }
+    e.attrs
+        .iter()
+        .find(|(k, _)| k.eq_ignore_ascii_case(name))
+        .and_then(|(_, v)| v.first())
+        .map(|s| s.as_bytes().to_vec())
+}
+
+/// Transport-level failures: retryable, reported as unreachable.
+fn is_transport(e: &LdapError) -> bool {
+    matches!(
+        e,
+        LdapError::Io { .. }
+            | LdapError::OpSend { .. }
+            | LdapError::ResultRecv { .. }
+            | LdapError::Timeout { .. }
+            | LdapError::EndOfStream
+    )
+}
+
+fn io_is_tls(e: &LdapError) -> bool {
+    if let LdapError::Io { source } = e {
+        let mut cur: Option<&(dyn std::error::Error + 'static)> = source.get_ref().map(|x| x as _);
+        while let Some(err) = cur {
+            if err.is::<tokio_rustls::rustls::Error>() {
+                return true;
+            }
+            cur = err.source();
+        }
+    }
+    false
+}
+
+fn op_error(e: LdapError) -> DirectoryError {
+    if is_transport(&e) {
+        DirectoryError::Unreachable(e.to_string())
+    } else {
+        DirectoryError::Protocol(e.to_string())
+    }
+}
+
+impl Directory {
+    /// Builds the TLS config (system roots plus the custom CA, or the CA alone)
+    /// after checking the settings are complete.
+    pub fn new(settings: LdapSettings) -> Result<Directory, SettingsError> {
+        settings.check(true)?;
+        let tls = build_tls(&settings)?;
+        Ok(Directory {
+            inner: Arc::new(Inner {
+                settings,
+                tls,
+                idle: Mutex::new(Vec::new()),
+                permits: Arc::new(Semaphore::new(MAX_IDLE)),
+            }),
+        })
+    }
+
+    pub fn settings(&self) -> &LdapSettings {
+        &self.inner.settings
+    }
+
+    // ---- connections -------------------------------------------------------
+
+    async fn connect_url(&self, url: &str) -> Result<Ldap, DirectoryError> {
+        let s = &self.inner.settings;
+        let ldaps = url.starts_with("ldaps://");
+        let starttls = !ldaps && !s.allow_unencrypted;
+        let conn_settings = LdapConnSettings::new()
+            .set_config(self.inner.tls.clone())
+            .set_starttls(starttls)
+            .set_conn_timeout(CONNECT_TIMEOUT);
+        // The timeout bounds TCP connect; this one also bounds the TLS / StartTLS exchange.
+        let opened = tokio::time::timeout(
+            CONNECT_TIMEOUT + OP_TIMEOUT,
+            LdapConnAsync::with_settings(conn_settings, url),
+        )
+        .await
+        .map_err(|_| DirectoryError::Unreachable(format!("{url}: timed out")))?;
+        match opened {
+            Ok((conn, ldap)) => {
+                ldap3::drive!(conn);
+                Ok(ldap)
+            }
+            Err(e) if io_is_tls(&e) => Err(DirectoryError::Tls(format!("{url}: {e}"))),
+            Err(LdapError::Rustls { source }) => {
+                Err(DirectoryError::Tls(format!("{url}: {source}")))
+            }
+            Err(e @ LdapError::DNSName { .. }) => Err(DirectoryError::Tls(format!("{url}: {e}"))),
+            // The server answered the StartTLS request with a refusal.
+            // Not failed over (see `connect`): this is a configuration error, not an outage,
+            // and silently using the next URL could hide a server that cannot do TLS.
+            Err(LdapError::LdapResult { .. }) if starttls => Err(DirectoryError::Unencrypted),
+            Err(e) => Err(DirectoryError::Unreachable(format!("{url}: {e}"))),
+        }
+    }
+
+    /// Opens a connection, trying each URL in turn while connect / TLS errors last.
+    async fn connect(&self) -> Result<Ldap, DirectoryError> {
+        let mut last = DirectoryError::Unreachable("no directory URL".to_string());
+        for url in &self.inner.settings.urls {
+            match self.connect_url(url).await {
+                Ok(l) => return Ok(l),
+                Err(e @ (DirectoryError::Unreachable(_) | DirectoryError::Tls(_))) => {
+                    tracing::warn!("directory URL {url} failed: {e}");
+                    last = e;
+                }
+                Err(e) => return Err(e),
+            }
+        }
+        Err(last)
+    }
+
+    /// A bound service connection and whether it came from the pool.
+    async fn checkout(&self) -> Result<(Ldap, bool), DirectoryError> {
+        loop {
+            let pooled = self.inner.idle.lock().expect("pool lock").pop();
+            match pooled {
+                Some(mut l) => {
+                    if l.is_closed() {
+                        continue;
+                    }
+                    return Ok((l, true));
+                }
+                None => break,
+            }
+        }
+        let mut ldap = self.connect().await?;
+        let s = &self.inner.settings;
+        // An empty password would be an anonymous bind, which "succeeds".
+        if s.bind_password.is_empty() {
+            return Err(DirectoryError::ServiceBind);
+        }
+        let res = ldap
+            .with_timeout(OP_TIMEOUT)
+            .simple_bind(&s.bind_dn, &s.bind_password)
+            .await
+            .map_err(op_error)?;
+        match res.rc {
+            0 => Ok((ldap, false)),
+            49 => Err(DirectoryError::ServiceBind),
+            rc => Err(DirectoryError::Protocol(format!(
+                "service bind failed with result {rc}"
+            ))),
+        }
+    }
+
+    fn checkin(&self, ldap: Ldap) {
+        let mut idle = self.inner.idle.lock().expect("pool lock");
+        if idle.len() < MAX_IDLE {
+            idle.push(ldap);
+        }
+    }
+
+    /// One search on a pooled service connection. The connection goes back to
+    /// the pool on success and is dropped on any error; a stale pooled
+    /// connection is retried once on a fresh one.
+    async fn search_raw(
+        &self,
+        base: &str,
+        scope: Scope,
+        filter: &str,
+        attrs: &[&str],
+        limit: usize,
+    ) -> Result<Vec<SearchEntry>, DirectoryError> {
+        // At most four service connections at once; the permit lives until the search is done.
+        let _permit = self
+            .inner
+            .permits
+            .clone()
+            .acquire_owned()
+            .await
+            .map_err(|_| DirectoryError::Protocol("connection pool closed".to_string()))?;
+        for attempt in 0..2 {
+            let (mut ldap, pooled) = self.checkout().await?;
+            let r = ldap
+                .with_search_options(
+                    SearchOptions::new().sizelimit(limit.try_into().unwrap_or(i32::MAX)),
+                )
+                .with_timeout(OP_TIMEOUT)
+                .search(base, scope, filter, attrs.to_vec())
+                .await;
+            match r {
+                Ok(ldap3::SearchResult(entries, res)) => {
+                    match res.rc {
+                        0 => {}
+                        // 4 = size limit exceeded: with a limit we asked for, the entries
+                        // returned are the answer. Without one, the server cut the answer
+                        // short and a partial result must never pass for a full one.
+                        4 if limit > 0 => {}
+                        4 => {
+                            return Err(DirectoryError::Protocol(
+                                "the directory's size limit was reached; the answer would be \
+                                 incomplete (raise the server's search limit or narrow the bases)"
+                                    .to_string(),
+                            ))
+                        }
+                        10 => {
+                            return Err(DirectoryError::Protocol(format!(
+                                "the directory answered with a referral ({}); point the bases \
+                                 and URLs at the server that holds the data",
+                                res.text
+                            )))
+                        }
+                        rc => {
+                            return Err(DirectoryError::Protocol(format!(
+                                "search failed with result {rc}: {}",
+                                res.text
+                            )))
+                        }
+                    }
+                    self.checkin(ldap);
+                    // Search references and intermediate responses are not entries
+                    // (`SearchEntry::construct` panics on them); skip them.
+                    return Ok(entries
+                        .into_iter()
+                        .filter(|e| !e.is_ref() && !e.is_intermediate())
+                        .map(SearchEntry::construct)
+                        .collect());
+                }
+                Err(e) if pooled && attempt == 0 && is_transport(&e) => continue,
+                Err(e) => return Err(op_error(e)),
+            }
+        }
+        Err(DirectoryError::Unreachable("connection lost".to_string()))
+    }
+
+    // ---- lookups -----------------------------------------------------------
+
+    fn user_attrs(&self) -> Vec<&str> {
+        let s = &self.inner.settings;
+        vec![s.username_attr.as_str(), s.id_attr.as_str()]
+    }
+
+    async fn search_user_entries(
+        &self,
+        base: &str,
+        scope: Scope,
+        extra: &str,
+        limit: usize,
+    ) -> Result<Vec<SearchEntry>, DirectoryError> {
+        let s = &self.inner.settings;
+        let filter = if extra.is_empty() {
+            s.user_filter.clone()
+        } else {
+            format!("(&{}{extra})", s.user_filter)
+        };
+        self.search_raw(base, scope, &filter, &self.user_attrs(), limit)
+            .await
+    }
+
+    /// Turns entries into users: ids, the disabled flag (one extra query per
+    /// batch) and, optionally, groups (one query per user).
+    async fn hydrate(
+        &self,
+        entries: Vec<SearchEntry>,
+        with_groups: bool,
+    ) -> Result<Vec<DirectoryUser>, DirectoryError> {
+        let s = &self.inner.settings;
+        let mut users: Vec<DirectoryUser> = Vec::with_capacity(entries.len());
+        for e in entries {
+            let (Some(id), Some(name)) = (raw_attr(&e, &s.id_attr), raw_attr(&e, &s.username_attr))
+            else {
+                tracing::warn!(
+                    "directory entry {} lacks the id or username attribute",
+                    e.dn
+                );
+                continue;
+            };
+            users.push(DirectoryUser {
+                dn: e.dn,
+                username: String::from_utf8_lossy(&name).into_owned(),
+                directory_id: directory_id_from(&s.id_attr, &id),
+                disabled: false,
+                groups: Vec::new(),
+            });
+        }
+        if !s.disabled_filter.is_empty() {
+            for chunk in users.chunks_mut(ID_BATCH) {
+                let ids: String = chunk
+                    .iter()
+                    .map(|u| directory_id_filter(&s.id_attr, &u.directory_id))
+                    .collect();
+                let filter = format!("(&(|{ids}){})", s.disabled_filter);
+                let hit = self
+                    .search_raw(&s.user_base, Scope::Subtree, &filter, &["1.1"], 0)
+                    .await?;
+                let dns: HashSet<String> = hit.iter().map(|e| normalize_dn(&e.dn)).collect();
+                for u in chunk {
+                    u.disabled = dns.contains(&normalize_dn(&u.dn));
+                }
+            }
+        }
+        if with_groups {
+            for u in &mut users {
+                u.groups = self.groups_of(&u.dn).await?;
+            }
+        }
+        Ok(users)
+    }
+
+    async fn groups_of(&self, user_dn: &str) -> Result<Vec<String>, DirectoryError> {
+        let s = &self.inner.settings;
+        let filter = s
+            .membership_filter
+            .replace("{user_dn}", &escape_filter_value(user_dn));
+        let found = self
+            .search_raw(
+                s.effective_group_base(),
+                Scope::Subtree,
+                &filter,
+                &["1.1"],
+                0,
+            )
+            .await?;
+        Ok(found.into_iter().map(|e| e.dn).collect())
+    }
+
+    /// Search-then-bind (spec §3.2 step 2). An empty password is
+    /// `WrongCredentials` with no network call. Otherwise: search by username
+    /// (size limit 2), bind as the found DN on a fresh connection, then re-read
+    /// the user's attributes and groups with the service connection.
+    pub async fn authenticate(
+        &self,
+        username: &str,
+        password: &str,
+    ) -> Result<BindOutcome, DirectoryError> {
+        if password.is_empty() || username.is_empty() {
+            return Ok(BindOutcome::WrongCredentials);
+        }
+        let s = &self.inner.settings;
+        let extra = format!("({}={})", s.username_attr, escape_filter_value(username));
+        let found = self
+            .search_user_entries(&s.user_base, Scope::Subtree, &extra, 2)
+            .await?;
+        // Zero or several matches are not a sign-in.
+        let Some(dn) = (found.len() == 1).then(|| found[0].dn.clone()) else {
+            return Ok(BindOutcome::WrongCredentials);
+        };
+
+        // The user's own bind, on a fresh connection that is dropped afterwards.
+        let mut ldap = self.connect().await?;
+        let res = ldap
+            .with_timeout(OP_TIMEOUT)
+            .simple_bind(&dn, password)
+            .await
+            .map_err(op_error)?;
+        let _ = ldap.unbind().await;
+        match res.rc {
+            0 => {}
+            // Busy / unavailable: the directory is the problem, not the credentials.
+            51 | 52 => {
+                return Err(DirectoryError::Unreachable(format!(
+                    "directory busy or unavailable (result {})",
+                    res.rc
+                )))
+            }
+            // 49, 50, 53, 19, ...: the directory refused this user's bind.
+            _ => return Ok(BindOutcome::WrongCredentials),
+        }
+
+        let entries = self.search_user_entries(&dn, Scope::Base, "", 0).await?;
+        let mut users = self.hydrate(entries, true).await?;
+        match users.pop() {
+            Some(u) if users.is_empty() => Ok(BindOutcome::Ok(u)),
+            _ => Ok(BindOutcome::WrongCredentials),
+        }
+    }
+
+    /// The user with this username, with groups, or `None` (also for several matches).
+    pub async fn find_by_username(
+        &self,
+        username: &str,
+    ) -> Result<Option<DirectoryUser>, DirectoryError> {
+        let s = &self.inner.settings;
+        let extra = format!("({}={})", s.username_attr, escape_filter_value(username));
+        let entries = self
+            .search_user_entries(&s.user_base, Scope::Subtree, &extra, 2)
+            .await?;
+        if entries.len() != 1 {
+            return Ok(None);
+        }
+        Ok(self.hydrate(entries, true).await?.pop())
+    }
+
+    /// Looks users up by directory id, at most 50 ids per query (R4). The map,
+    /// keyed by directory id, holds the ones found.
+    pub async fn find_by_ids(
+        &self,
+        ids: &[String],
+    ) -> Result<HashMap<String, DirectoryUser>, DirectoryError> {
+        let s = &self.inner.settings;
+        let mut out = HashMap::new();
+        for chunk in ids.chunks(ID_BATCH) {
+            let or: String = chunk
+                .iter()
+                .map(|id| directory_id_filter(&s.id_attr, id))
+                .collect();
+            let extra = format!("(|{or})");
+            let entries = self
+                .search_user_entries(&s.user_base, Scope::Subtree, &extra, 0)
+                .await?;
+            for u in self.hydrate(entries, true).await? {
+                out.insert(u.directory_id.clone(), u);
+            }
+        }
+        Ok(out)
+    }
+
+    /// Users whose username starts with `prefix` (for "Add directory user").
+    /// `groups` is left empty.
+    pub async fn search_users(
+        &self,
+        prefix: &str,
+        limit: usize,
+    ) -> Result<Vec<DirectoryUser>, DirectoryError> {
+        if limit == 0 {
+            return Ok(Vec::new());
+        }
+        let s = &self.inner.settings;
+        let extra = format!("({}={}*)", s.username_attr, escape_filter_value(prefix));
+        let entries = self
+            .search_user_entries(&s.user_base, Scope::Subtree, &extra, limit)
+            .await?;
+        let mut users = self.hydrate(entries, false).await?;
+        users.truncate(limit);
+        Ok(users)
+    }
+
+    /// Groups whose name attribute starts with `prefix`, under the group base.
+    pub async fn search_groups(
+        &self,
+        prefix: &str,
+        limit: usize,
+    ) -> Result<Vec<DirectoryGroup>, DirectoryError> {
+        if limit == 0 {
+            return Ok(Vec::new());
+        }
+        let s = &self.inner.settings;
+        let class = match s.preset {
+            Preset::ActiveDirectory => "(objectClass=group)",
+            Preset::Generic => "(|(objectClass=groupOfNames)(objectClass=groupOfUniqueNames))",
+        };
+        let filter = format!(
+            "(&{class}({}={}*))",
+            s.group_name_attr,
+            escape_filter_value(prefix)
+        );
+        let entries = self
+            .search_raw(
+                s.effective_group_base(),
+                Scope::Subtree,
+                &filter,
+                &[s.group_name_attr.as_str()],
+                limit,
+            )
+            .await?;
+        Ok(entries
+            .into_iter()
+            .take(limit)
+            .map(|e| {
+                let name = raw_attr(&e, &s.group_name_attr)
+                    .map(|b| String::from_utf8_lossy(&b).into_owned())
+                    .unwrap_or_else(|| first_rdn_value(&e.dn));
+                DirectoryGroup { dn: e.dn, name }
+            })
+            .collect())
+    }
+}
diff --git a/crates/server-ldap/src/lib.rs b/crates/server-ldap/src/lib.rs
new file mode 100644
index 0000000000000000000000000000000000000000..babf3605f92a26df457e96623bf7212cf846aedf
--- /dev/null
+++ b/crates/server-ldap/src/lib.rs
@@ -0,0 +1,23 @@
+//! Directory client for the Halo server (slice 4): LDAP and Active Directory
+//! settings, filter and DN helpers, TLS-checked connections, and the user and
+//! group lookups sign-in and sync need.
+//!
+//! TLS uses rustls with the ring provider through a rustls `ClientConfig` built
+//! here (system roots plus an optional custom CA, or the custom CA alone); the
+//! host name is always verified. An empty password is never sent: it would be
+//! an anonymous bind, which "succeeds".
+//!
+//! Disabled accounts are found with the configured `disabled_filter` (one
+//! extra search per batch of users), which works for every preset.
+#![forbid(unsafe_code)]
+
+mod directory;
+mod settings;
+mod text;
+
+pub use directory::{BindOutcome, Directory, DirectoryError, DirectoryGroup, DirectoryUser};
+pub use settings::{LdapSettings, Preset, Provisioning, SettingsError};
+pub use text::{
+    directory_id_filter, directory_id_from, dn_eq, escape_filter_bytes, escape_filter_value,
+    normalize_dn,
+};
diff --git a/crates/server-ldap/src/settings.rs b/crates/server-ldap/src/settings.rs
new file mode 100644
index 0000000000000000000000000000000000000000..a342c0028d9f27571abc5cf168fa65a7c784437b
--- /dev/null
+++ b/crates/server-ldap/src/settings.rs
@@ -0,0 +1,282 @@
+//! LDAP settings (spec §6.1) and their validation.
+
+use std::fmt;
+
+use serde::{Deserialize, Serialize};
+use tokio_rustls::rustls::pki_types::{pem::PemObject, CertificateDer};
+
+/// Which defaults the settings were filled from.
+#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
+#[serde(rename_all = "snake_case")]
+pub enum Preset {
+    ActiveDirectory,
+    Generic,
+}
+
+/// Who creates Halo users for directory accounts.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+#[serde(rename_all = "snake_case")]
+pub enum Provisioning {
+    /// A directory user who passes the required group gets an account at first sign-in.
+    Automatic,
+    /// Only users an admin added.
+    AdminAdded,
+}
+
+/// Why settings are not usable.
+#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
+pub enum SettingsError {
+    #[error("add at least one directory URL")]
+    NoUrls,
+    #[error("`{0}` is not a valid ldap:// or ldaps:// URL")]
+    BadUrl(String),
+    #[error("{0} must not be empty")]
+    Empty(&'static str),
+    #[error("{0} must be a parenthesised filter such as (objectClass=person)")]
+    FilterNotParenthesised(&'static str),
+    #[error("the membership filter must contain {{user_dn}}")]
+    MissingUserDnPlaceholder,
+    #[error("the custom CA is not valid PEM certificates: {0}")]
+    BadCa(String),
+    #[error("\"trust only this CA\" needs a custom CA")]
+    CaOnlyWithoutCa,
+}
+
+/// The directory connection and mapping settings. The server stores them as JSON.
+#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct LdapSettings {
+    pub enabled: bool,
+    /// `ldap://` or `ldaps://`, tried in order.
+    pub urls: Vec<String>,
+    /// `ldap://` without StartTLS.
+    pub allow_unencrypted: bool,
+    pub custom_ca_pem: Option<String>,
+    pub custom_ca_only: bool,
+    pub bind_dn: String,
+    pub bind_password: String,
+    pub preset: Preset,
+    pub user_base: String,
+    pub user_filter: String,
+    pub username_attr: String,
+    pub id_attr: String,
+    /// Empty = never disabled.
+    pub disabled_filter: String,
+    /// Empty = the user base.
+    pub group_base: String,
+    /// Template with `{user_dn}`.
+    pub membership_filter: String,
+    pub group_name_attr: String,
+    /// DN.
+    pub required_group: Option<String>,
+    /// DN.
+    pub admin_group: Option<String>,
+    pub provisioning: Provisioning,
+    pub require_totp: bool,
+}
+
+impl fmt::Debug for LdapSettings {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.debug_struct("LdapSettings")
+            .field("enabled", &self.enabled)
+            .field("urls", &self.urls)
+            .field("allow_unencrypted", &self.allow_unencrypted)
+            .field("custom_ca_pem", &self.custom_ca_pem)
+            .field("custom_ca_only", &self.custom_ca_only)
+            .field("bind_dn", &self.bind_dn)
+            .field("bind_password", &"<redacted>")
+            .field("preset", &self.preset)
+            .field("user_base", &self.user_base)
+            .field("user_filter", &self.user_filter)
+            .field("username_attr", &self.username_attr)
+            .field("id_attr", &self.id_attr)
+            .field("disabled_filter", &self.disabled_filter)
+            .field("group_base", &self.group_base)
+            .field("membership_filter", &self.membership_filter)
+            .field("group_name_attr", &self.group_name_attr)
+            .field("required_group", &self.required_group)
+            .field("admin_group", &self.admin_group)
+            .field("provisioning", &self.provisioning)
+            .field("require_totp", &self.require_totp)
+            .finish()
+    }
+}
+
+impl LdapSettings {
+    /// The spec §6.1 defaults for a preset. Disabled, TOTP required, automatic provisioning.
+    pub fn preset_defaults(preset: Preset) -> LdapSettings {
+        let (user_filter, username_attr, id_attr, disabled_filter, membership_filter) = match preset
+        {
+            Preset::ActiveDirectory => (
+                "(&(objectCategory=person)(objectClass=user))",
+                "sAMAccountName",
+                "objectGUID",
+                "(userAccountControl:1.2.840.113556.1.4.803:=2)",
+                "(&(objectClass=group)(member:1.2.840.113556.1.4.1941:={user_dn}))",
+            ),
+            Preset::Generic => (
+                "(objectClass=inetOrgPerson)",
+                "uid",
+                "entryUUID",
+                "",
+                "(&(|(objectClass=groupOfNames)(objectClass=groupOfUniqueNames))\
+                 (|(member={user_dn})(uniqueMember={user_dn})))",
+            ),
+        };
+        LdapSettings {
+            enabled: false,
+            urls: Vec::new(),
+            allow_unencrypted: false,
+            custom_ca_pem: None,
+            custom_ca_only: false,
+            bind_dn: String::new(),
+            bind_password: String::new(),
+            preset,
+            user_base: String::new(),
+            user_filter: user_filter.to_string(),
+            username_attr: username_attr.to_string(),
+            id_attr: id_attr.to_string(),
+            disabled_filter: disabled_filter.to_string(),
+            group_base: String::new(),
+            membership_filter: membership_filter.to_string(),
+            group_name_attr: "cn".to_string(),
+            required_group: None,
+            admin_group: None,
+            provisioning: Provisioning::Automatic,
+            require_totp: true,
+        }
+    }
+
+    /// Checks the settings. The URLs, bases and bind DN are only required
+    /// while `enabled`; everything that is present must be well formed.
+    pub fn validate(&self) -> Result<(), SettingsError> {
+        self.check(self.enabled)
+    }
+
+    /// The group base, or the user base when none is set.
+    pub fn effective_group_base(&self) -> &str {
+        if self.group_base.trim().is_empty() {
+            &self.user_base
+        } else {
+            &self.group_base
+        }
+    }
+
+    /// Validation with an explicit "complete" flag; a connection needs the
+    /// complete form even if the source is not enabled yet.
+    pub(crate) fn check(&self, complete: bool) -> Result<(), SettingsError> {
+        if complete && self.urls.is_empty() {
+            return Err(SettingsError::NoUrls);
+        }
+        for u in &self.urls {
+            if !url_ok(u) {
+                return Err(SettingsError::BadUrl(u.clone()));
+            }
+        }
+        if complete {
+            if self.bind_dn.trim().is_empty() {
+                return Err(SettingsError::Empty("the bind DN"));
+            }
+            if self.user_base.trim().is_empty() {
+                return Err(SettingsError::Empty("the user base"));
+            }
+        }
+        for (name, v) in [
+            ("the username attribute", &self.username_attr),
+            ("the id attribute", &self.id_attr),
+            ("the group name attribute", &self.group_name_attr),
+            ("the user filter", &self.user_filter),
+            ("the membership filter", &self.membership_filter),
+        ] {
+            if v.trim().is_empty() {
+                return Err(SettingsError::Empty(name));
+            }
+        }
+        for (name, v) in [
+            ("the user filter", &self.user_filter),
+            ("the membership filter", &self.membership_filter),
+        ] {
+            if !parenthesised(v) {
+                return Err(SettingsError::FilterNotParenthesised(name));
+            }
+        }
+        if !self.disabled_filter.is_empty() && !parenthesised(&self.disabled_filter) {
+            return Err(SettingsError::FilterNotParenthesised("the disabled filter"));
+        }
+        if !self.membership_filter.contains("{user_dn}") {
+            return Err(SettingsError::MissingUserDnPlaceholder);
+        }
+        match &self.custom_ca_pem {
+            Some(pem) if !pem.trim().is_empty() => {
+                parse_ca(pem)?;
+            }
+            _ => {
+                if self.custom_ca_only {
+                    return Err(SettingsError::CaOnlyWithoutCa);
+                }
+            }
+        }
+        Ok(())
+    }
+}
+
+/// The certificates in a PEM bundle; at least one.
+pub(crate) fn parse_ca(pem: &str) -> Result<Vec<CertificateDer<'static>>, SettingsError> {
+    let mut certs = Vec::new();
+    for c in CertificateDer::pem_slice_iter(pem.as_bytes()) {
+        certs.push(c.map_err(|e| SettingsError::BadCa(e.to_string()))?);
+    }
+    if certs.is_empty() {
+        return Err(SettingsError::BadCa("no certificate found".to_string()));
+    }
+    Ok(certs)
+}
+
+fn url_ok(u: &str) -> bool {
+    let Some(rest) = u
+        .strip_prefix("ldap://")
+        .or_else(|| u.strip_prefix("ldaps://"))
+    else {
+        return false;
+    };
+    let authority = rest.split('/').next().unwrap_or("");
+    if authority.is_empty() || authority.chars().any(char::is_whitespace) {
+        return false;
+    }
+    // host[:port]; a bracketed IPv6 host keeps its colons inside the brackets.
+    let (host, port) = if let Some(r) = authority.strip_prefix('[') {
+        match r.split_once(']') {
+            Some((h, p)) => (h, p.strip_prefix(':')),
+            None => return false,
+        }
+    } else {
+        match authority.rsplit_once(':') {
+            Some((h, p)) => (h, Some(p)),
+            None => (authority, None),
+        }
+    };
+    if host.is_empty() {
+        return false;
+    }
+    port.is_none_or(|p| p.parse::<u16>().is_ok())
+}
+
+fn parenthesised(f: &str) -> bool {
+    let f = f.trim();
+    if !(f.starts_with('(') && f.ends_with(')')) {
+        return false;
+    }
+    let mut depth = 0i32;
+    for c in f.chars() {
+        match c {
+            '(' => depth += 1,
+            ')' => {
+                depth -= 1;
+                if depth < 0 {
+                    return false;
+                }
+            }
+            _ => {}
+        }
+    }
+    depth == 0
+}
diff --git a/crates/server-ldap/src/text.rs b/crates/server-ldap/src/text.rs
new file mode 100644
index 0000000000000000000000000000000000000000..c8d6f0b450c483b6b310a10af1b96b2b42572c47
--- /dev/null
+++ b/crates/server-ldap/src/text.rs
@@ -0,0 +1,160 @@
+//! Filter escaping, DN comparison, and directory ids.
+
+use std::fmt::Write as _;
+
+/// RFC 4515 escaping of a filter value: `*`, `(`, `)`, `\` and NUL.
+pub fn escape_filter_value(value: &str) -> String {
+    let mut out = String::with_capacity(value.len());
+    for c in value.chars() {
+        match c {
+            '*' => out.push_str("\\2a"),
+            '(' => out.push_str("\\28"),
+            ')' => out.push_str("\\29"),
+            '\\' => out.push_str("\\5c"),
+            '\0' => out.push_str("\\00"),
+            c => out.push(c),
+        }
+    }
+    out
+}
+
+/// Every byte as `\xx` (for a binary value such as `objectGUID`).
+pub fn escape_filter_bytes(bytes: &[u8]) -> String {
+    let mut out = String::with_capacity(bytes.len() * 3);
+    for b in bytes {
+        let _ = write!(out, "\\{b:02x}");
+    }
+    out
+}
+
+/// Lower-cases a DN and removes spaces around unescaped `,` and `=`. For
+/// comparison only; never send the result to a directory.
+pub fn normalize_dn(dn: &str) -> String {
+    let mut out = String::with_capacity(dn.len());
+    let mut escaped = false;
+    let mut skip_space = true;
+    for c in dn.chars() {
+        if escaped {
+            out.extend(c.to_lowercase());
+            escaped = false;
+            skip_space = false;
+            continue;
+        }
+        match c {
+            '\\' => {
+                out.push(c);
+                escaped = true;
+                skip_space = false;
+            }
+            ',' | '=' | ';' => {
+                while out.ends_with(' ') {
+                    out.pop();
+                }
+                out.push(if c == ';' { ',' } else { c });
+                skip_space = true;
+            }
+            ' ' if skip_space => {}
+            c => {
+                out.extend(c.to_lowercase());
+                skip_space = false;
+            }
+        }
+    }
+    while out.ends_with(' ') {
+        out.pop();
+    }
+    out
+}
+
+/// Whether two DNs are the same after [`normalize_dn`].
+pub fn dn_eq(a: &str, b: &str) -> bool {
+    normalize_dn(a) == normalize_dn(b)
+}
+
+fn is_guid_attr(attr: &str) -> bool {
+    attr.eq_ignore_ascii_case("objectGUID")
+}
+
+/// The directory id as Halo stores it: an AD `objectGUID` becomes 32
+/// lower-case hex digits of the raw bytes; any other id is the attribute's
+/// string value.
+pub fn directory_id_from(attr: &str, raw: &[u8]) -> String {
+    if is_guid_attr(attr) {
+        let mut out = String::with_capacity(raw.len() * 2);
+        for b in raw {
+            let _ = write!(out, "{b:02x}");
+        }
+        out
+    } else {
+        String::from_utf8_lossy(raw).into_owned()
+    }
+}
+
+fn hex_decode(s: &str) -> Option<Vec<u8>> {
+    if !s.len().is_multiple_of(2) || !s.is_ascii() {
+        return None;
+    }
+    (0..s.len())
+        .step_by(2)
+        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
+        .collect()
+}
+
+/// The equality filter for a stored directory id: `(objectGUID=\xx..)` from
+/// the hex form, or `(<attr>=<escaped id>)`. An id that is not valid hex for a
+/// GUID attribute yields a filter that matches nothing.
+pub fn directory_id_filter(attr: &str, id: &str) -> String {
+    if is_guid_attr(attr) {
+        if let Some(bytes) = hex_decode(id) {
+            return format!("({attr}={})", escape_filter_bytes(&bytes));
+        }
+    }
+    format!("({attr}={})", escape_filter_value(id))
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn escapes() {
+        assert_eq!(escape_filter_value("a*(b)\\c\0"), "a\\2a\\28b\\29\\5cc\\00");
+        assert_eq!(escape_filter_value("plain ü"), "plain ü");
+        assert_eq!(escape_filter_bytes(&[0xff, 0x00, 0x1a]), "\\ff\\00\\1a");
+    }
+
+    #[test]
+    fn dn_normalising() {
+        assert_eq!(
+            normalize_dn(" CN=Dana , OU=People ,DC=Halo, dc=test "),
+            "cn=dana,ou=people,dc=halo,dc=test"
+        );
+        assert!(dn_eq("cn=a,dc=x", "CN=A, DC=X"));
+        assert!(!dn_eq("cn=a,dc=x", "cn=b,dc=x"));
+        assert_eq!(normalize_dn("cn=a\\, b,dc=x"), "cn=a\\, b,dc=x");
+    }
+
+    #[test]
+    fn a_guid_that_is_valid_utf8_round_trips() {
+        let raw = b"0123456789abcdef"; // all ASCII
+        let id = directory_id_from("objectGUID", raw);
+        assert_eq!(id, "30313233343536373839616263646566");
+        let f = directory_id_filter("objectGUID", &id);
+        assert_eq!(f, format!("(objectGUID={})", escape_filter_bytes(raw)));
+    }
+
+    #[test]
+    fn ids() {
+        assert_eq!(directory_id_from("objectGUID", &[0xab, 0x01]), "ab01");
+        assert_eq!(directory_id_from("entryUUID", b"AbC-1"), "AbC-1");
+        assert_eq!(
+            directory_id_filter("objectGUID", "ab01"),
+            "(objectGUID=\\ab\\01)"
+        );
+        assert_eq!(
+            directory_id_filter("entryUUID", "a*b"),
+            "(entryUUID=a\\2ab)"
+        );
+        assert_eq!(directory_id_filter("objectGUID", "zz"), "(objectGUID=zz)");
+    }
+}
diff --git a/crates/server-ldap/tests/directory.rs b/crates/server-ldap/tests/directory.rs
new file mode 100644
index 0000000000000000000000000000000000000000..e7b754fd54029a9e974b514ec76fd33e2d999f43
--- /dev/null
+++ b/crates/server-ldap/tests/directory.rs
@@ -0,0 +1,588 @@
+//! The client against `halo-ldap-testserver`, both profiles and every transport.
+
+use halo_ldap_testserver::{
+    Directory as TestDir, LdapTestServer, Profile, TestCa, SEED_PASSWORD, SERVICE_PASSWORD,
+};
+use halo_server_ldap::{BindOutcome, Directory, DirectoryError, LdapSettings, Preset};
+
+fn settings_for(profile: Profile, td: &TestDir, url: &str) -> LdapSettings {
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
+    s
+}
+
+async fn plain(profile: Profile) -> (TestDir, LdapTestServer, Directory) {
+    let td = TestDir::seeded(profile);
+    let server = LdapTestServer::start(td.clone()).await.unwrap();
+    let dir = Directory::new(settings_for(profile, &td, &server.url())).unwrap();
+    (td, server, dir)
+}
+
+const PROFILES: [Profile; 2] = [Profile::ActiveDirectory, Profile::Generic];
+
+fn gdn(td: &TestDir, name: &str) -> String {
+    format!("cn={name},ou=groups,{}", td.base_dn())
+}
+
+#[tokio::test]
+async fn authenticate_ok_reads_id_username_and_groups() {
+    for p in PROFILES {
+        let (td, _s, dir) = plain(p).await;
+        let BindOutcome::Ok(u) = dir.authenticate("dana", SEED_PASSWORD).await.unwrap() else {
+            panic!("{p:?}: bind failed");
+        };
+        let seeded = td.user("dana").unwrap();
+        assert_eq!(u.dn, seeded.dn);
+        assert_eq!(u.username, "dana");
+        match p {
+            Profile::ActiveDirectory => {
+                assert_eq!(u.directory_id.len(), 32);
+                let hex: String = seeded.id.iter().map(|b| format!("{b:02x}")).collect();
+                assert_eq!(u.directory_id, hex);
+            }
+            Profile::Generic => {
+                assert_eq!(u.directory_id.as_bytes(), seeded.id.as_slice());
+            }
+        }
+        assert!(!u.disabled);
+        assert!(u.in_group(&gdn(&td, "halo-users")));
+        assert!(u.in_group(&gdn(&td, "HALO-OPS").replace(", ", ",")));
+        assert!(!u.in_group(&gdn(&td, "halo-admins")));
+    }
+}
+
+#[tokio::test]
+async fn authenticate_wrong_unknown_and_ambiguous_are_wrong_credentials() {
+    for p in PROFILES {
+        let (_td, _s, dir) = plain(p).await;
+        assert_eq!(
+            dir.authenticate("dana", "nope").await.unwrap(),
+            BindOutcome::WrongCredentials
+        );
+        assert_eq!(
+            dir.authenticate("nobody", SEED_PASSWORD).await.unwrap(),
+            BindOutcome::WrongCredentials
+        );
+        // A wildcard is data, not a filter.
+        assert_eq!(
+            dir.authenticate("*", SEED_PASSWORD).await.unwrap(),
+            BindOutcome::WrongCredentials
+        );
+        assert_eq!(
+            dir.authenticate("d*", SEED_PASSWORD).await.unwrap(),
+            BindOutcome::WrongCredentials
+        );
+    }
+}
+
+#[tokio::test]
+async fn an_empty_password_makes_no_network_call() {
+    for p in PROFILES {
+        let (td, _s, dir) = plain(p).await;
+        let before = td.bind_count();
+        assert_eq!(
+            dir.authenticate("dana", "").await.unwrap(),
+            BindOutcome::WrongCredentials
+        );
+        assert_eq!(td.bind_count(), before);
+    }
+}
+
+#[tokio::test]
+async fn a_wrong_password_binds_as_the_user_on_a_fresh_connection() {
+    let (td, _s, dir) = plain(Profile::Generic).await;
+    // Warm the pool: one service bind.
+    dir.find_by_username("dana").await.unwrap();
+    let b = td.bind_count();
+    dir.authenticate("eli", "wrong").await.unwrap();
+    assert_eq!(
+        td.bind_count(),
+        b + 1,
+        "one user bind, service connection reused"
+    );
+}
+
+#[tokio::test]
+async fn disabled_users_are_flagged_and_their_bind_is_refused() {
+    for p in PROFILES {
+        let (td, _s, dir) = plain(p).await;
+        td.set_disabled("eli", true);
+        let u = dir.find_by_username("eli").await.unwrap().unwrap();
+        match p {
+            // The generic preset has no disabled filter: never disabled.
+            Profile::Generic => assert!(!u.disabled),
+            Profile::ActiveDirectory => assert!(u.disabled),
+        }
+        assert_eq!(
+            dir.authenticate("eli", SEED_PASSWORD).await.unwrap(),
+            BindOutcome::WrongCredentials
+        );
+        assert!(
+            !dir.find_by_username("dana")
+                .await
+                .unwrap()
+                .unwrap()
+                .disabled
+        );
+    }
+}
+
+#[tokio::test]
+async fn generic_disabled_filter_can_be_configured() {
+    let td = TestDir::seeded(Profile::Generic);
+    let server = LdapTestServer::start(td.clone()).await.unwrap();
+    let mut s = settings_for(Profile::Generic, &td, &server.url());
+    s.disabled_filter = "(pwdAccountLockedTime=*)".into();
+    let dir = Directory::new(s).unwrap();
+    td.set_disabled("fay", true);
+    assert!(dir.find_by_username("fay").await.unwrap().unwrap().disabled);
+    assert!(
+        !dir.find_by_username("dana")
+            .await
+            .unwrap()
+            .unwrap()
+            .disabled
+    );
+}
+
+#[tokio::test]
+async fn find_by_username_none_and_case_insensitive() {
+    for p in PROFILES {
+        let (_td, _s, dir) = plain(p).await;
+        assert!(dir.find_by_username("nobody").await.unwrap().is_none());
+        assert!(dir.find_by_username("DANA").await.unwrap().is_some());
+        assert!(dir.find_by_username("*").await.unwrap().is_none());
+    }
+}
+
+#[tokio::test]
+async fn find_by_ids_returns_the_ones_found() {
+    for p in PROFILES {
+        let (td, _s, dir) = plain(p).await;
+        let dana = dir.find_by_username("dana").await.unwrap().unwrap();
+        let fay = dir.find_by_username("fay").await.unwrap().unwrap();
+        td.set_disabled("fay", true);
+        let ids = vec![
+            dana.directory_id.clone(),
+            fay.directory_id.to_uppercase(),
+            "00".repeat(16),
+            "not-hex".to_string(),
+        ];
+        let found = dir.find_by_ids(&ids).await.unwrap();
+        assert_eq!(found.len(), 2, "{p:?}: {found:?}");
+        assert_eq!(found[&dana.directory_id].username, "dana");
+        assert!(found[&dana.directory_id].in_group(&gdn(&td, "halo-users")));
+        assert_eq!(found[&fay.directory_id].username, "fay");
+        assert_eq!(
+            found[&fay.directory_id].disabled,
+            p == Profile::ActiveDirectory
+        );
+        assert!(dir.find_by_ids(&[]).await.unwrap().is_empty());
+    }
+}
+
+#[tokio::test]
+async fn find_by_ids_batches_over_fifty() {
+    let (td, _s, dir) = plain(Profile::ActiveDirectory).await;
+    let mut ids = Vec::new();
+    for i in 0..120 {
+        let u = td.add_user(&format!("bulk{i}"), "pw");
+        ids.push(u.id.iter().map(|b| format!("{b:02x}")).collect::<String>());
+    }
+    let found = dir.find_by_ids(&ids).await.unwrap();
+    assert_eq!(found.len(), 120);
+    for id in &ids {
+        assert!(found.contains_key(id));
+    }
+}
+
+#[tokio::test]
+async fn ad_groups_include_nested_membership_generic_only_direct() {
+    let (td, _s, ad) = plain(Profile::ActiveDirectory).await;
+    let eli = ad.find_by_username("eli").await.unwrap().unwrap();
+    assert!(eli.in_group(&gdn(&td, "ops-inner")));
+    assert!(
+        eli.in_group(&gdn(&td, "halo-ops")),
+        "nested through ops-inner"
+    );
+    assert!(eli.in_group(&gdn(&td, "halo-users")));
+
+    let (td, _s, generic) = plain(Profile::Generic).await;
+    let eli = generic.find_by_username("eli").await.unwrap().unwrap();
+    assert!(eli.in_group(&gdn(&td, "ops-inner")));
+    assert!(
+        !eli.in_group(&gdn(&td, "halo-ops")),
+        "generic is direct only"
+    );
+}
+
+#[tokio::test]
+async fn renamed_users_are_found_by_id() {
+    let (td, _s, dir) = plain(Profile::Generic).await;
+    let before = dir.find_by_username("dana").await.unwrap().unwrap();
+    td.rename("dana", "dana2");
+    let found = dir
+        .find_by_ids(std::slice::from_ref(&before.directory_id))
+        .await
+        .unwrap();
+    assert_eq!(found[&before.directory_id].username, "dana2");
+    assert!(found[&before.directory_id].in_group(&gdn(&td, "halo-users")));
+}
+
+#[tokio::test]
+async fn search_users_by_prefix_escapes_wildcards() {
+    for p in PROFILES {
+        let (td, _s, dir) = plain(p).await;
+        td.add_user("danny", "pw");
+        let mut names: Vec<_> = dir
+            .search_users("dan", 10)
+            .await
+            .unwrap()
+            .into_iter()
+            .map(|u| u.username)
+            .collect();
+        names.sort();
+        assert_eq!(names, ["dana", "danny"]);
+        assert_eq!(dir.search_users("dan", 1).await.unwrap().len(), 1);
+        assert!(dir.search_users("dan", 0).await.unwrap().is_empty());
+        assert!(dir.search_users("*", 10).await.unwrap().is_empty());
+        assert!(dir.search_users("d*", 10).await.unwrap().is_empty());
+        assert_eq!(dir.search_users("", 10).await.unwrap().len(), 4);
+        assert!(dir
+            .search_users("dan", 10)
+            .await
+            .unwrap()
+            .iter()
+            .all(|u| u.groups.is_empty()));
+    }
+}
+
+#[tokio::test]
+async fn search_groups_by_prefix() {
+    for p in PROFILES {
+        let (td, _s, dir) = plain(p).await;
+        let mut got: Vec<_> = dir
+            .search_groups("halo-", 10)
+            .await
+            .unwrap()
+            .into_iter()
+            .map(|g| (g.name, g.dn))
+            .collect();
+        got.sort();
+        assert_eq!(
+            got,
+            vec![
+                ("halo-admins".to_string(), gdn(&td, "halo-admins")),
+                ("halo-ops".to_string(), gdn(&td, "halo-ops")),
+                ("halo-users".to_string(), gdn(&td, "halo-users")),
+            ]
+        );
+        assert_eq!(dir.search_groups("halo-", 2).await.unwrap().len(), 2);
+        assert!(dir.search_groups("*", 10).await.unwrap().is_empty());
+    }
+}
+
+#[tokio::test]
+async fn service_connections_are_pooled() {
+    let (td, _s, dir) = plain(Profile::ActiveDirectory).await;
+    for _ in 0..5 {
+        dir.find_by_username("dana").await.unwrap();
+    }
+    assert_eq!(td.bind_count(), 1);
+}
+
+#[tokio::test]
+async fn a_dropped_connection_is_replaced() {
+    let (td, server, dir) = plain(Profile::Generic).await;
+    dir.find_by_username("dana").await.unwrap();
+    server.set_unreachable(true);
+    assert!(matches!(
+        dir.find_by_username("dana").await,
+        Err(DirectoryError::Unreachable(_))
+    ));
+    server.set_unreachable(false);
+    assert!(dir.find_by_username("dana").await.unwrap().is_some());
+    assert!(td.bind_count() >= 2);
+}
+
+#[tokio::test]
+async fn a_bad_service_password_is_service_bind() {
+    let td = TestDir::seeded(Profile::Generic);
+    let server = LdapTestServer::start(td.clone()).await.unwrap();
+    let mut s = settings_for(Profile::Generic, &td, &server.url());
+    s.bind_password = "wrong".into();
+    let dir = Directory::new(s).unwrap();
+    assert!(matches!(
+        dir.find_by_username("dana").await,
+        Err(DirectoryError::ServiceBind)
+    ));
+    // An empty service password is never sent.
+    let before = td.bind_count();
+    let mut s = settings_for(Profile::Generic, &td, &server.url());
+    s.bind_password = String::new();
+    let dir = Directory::new(s).unwrap();
+    assert!(matches!(
+        dir.find_by_username("dana").await,
+        Err(DirectoryError::ServiceBind)
+    ));
+    assert_eq!(td.bind_count(), before);
+}
+
+#[tokio::test]
+async fn an_unbalanced_filter_is_refused_by_new() {
+    let td = TestDir::seeded(Profile::Generic);
+    let server = LdapTestServer::start(td.clone()).await.unwrap();
+    let mut s = settings_for(Profile::Generic, &td, &server.url());
+    s.user_filter = "(&(objectClass=inetOrgPerson)".into(); // unbalanced
+    assert!(Directory::new(s).is_err());
+}
+
+#[tokio::test]
+async fn unreachable_directory() {
+    let td = TestDir::seeded(Profile::Generic);
+    let server = LdapTestServer::start(td.clone()).await.unwrap();
+    server.set_unreachable(true);
+    let dir = Directory::new(settings_for(Profile::Generic, &td, &server.url())).unwrap();
+    assert!(matches!(
+        dir.authenticate("dana", SEED_PASSWORD).await,
+        Err(DirectoryError::Unreachable(_))
+    ));
+}
+
+#[tokio::test]
+async fn failover_skips_a_dead_url_but_not_a_bind_error() {
+    let td = TestDir::seeded(Profile::Generic);
+    let server = LdapTestServer::start(td.clone()).await.unwrap();
+    let mut s = settings_for(Profile::Generic, &td, &server.url());
+    s.urls = vec!["ldap://127.0.0.1:1".into(), server.url()];
+    let dir = Directory::new(s.clone()).unwrap();
+    assert!(dir.find_by_username("dana").await.unwrap().is_some());
+    assert!(matches!(
+        dir.authenticate("dana", SEED_PASSWORD).await.unwrap(),
+        BindOutcome::Ok(_)
+    ));
+
+    // A refused service bind on the first URL does not fail over.
+    let other = TestDir::seeded(Profile::Generic);
+    let live = LdapTestServer::start(other).await.unwrap();
+    s.urls = vec![live.url(), server.url()];
+    s.bind_password = "wrong".into();
+    let dir = Directory::new(s).unwrap();
+    assert!(matches!(
+        dir.find_by_username("dana").await,
+        Err(DirectoryError::ServiceBind)
+    ));
+}
+
+// ---- transports ----------------------------------------------------------
+
+fn tls_settings(profile: Profile, td: &TestDir, url: &str, ca: &TestCa) -> LdapSettings {
+    let mut s = settings_for(profile, td, url);
+    s.allow_unencrypted = false;
+    s.custom_ca_pem = Some(ca.cert_pem());
+    s
+}
+
+#[tokio::test]
+async fn ldaps_with_the_ca_trusted() {
+    for p in PROFILES {
+        let ca = TestCa::new();
+        let td = TestDir::seeded(p);
+        let server = LdapTestServer::start_ldaps(td.clone(), ca.server_config("localhost"))
+            .await
+            .unwrap();
+        assert!(server.url().starts_with("ldaps://localhost:"));
+        let dir = Directory::new(tls_settings(p, &td, &server.url(), &ca)).unwrap();
+        assert!(matches!(
+            dir.authenticate("dana", SEED_PASSWORD).await.unwrap(),
+            BindOutcome::Ok(_)
+        ));
+        // CA-only works too.
+        let mut s = tls_settings(p, &td, &server.url(), &ca);
+        s.custom_ca_only = true;
+        let dir = Directory::new(s).unwrap();
+        assert!(dir.find_by_username("eli").await.unwrap().is_some());
+    }
+}
+
+#[tokio::test]
+async fn ldaps_is_refused_without_the_ca() {
+    let ca = TestCa::new();
+    let td = TestDir::seeded(Profile::Generic);
+    let server = LdapTestServer::start_ldaps(td.clone(), ca.server_config("localhost"))
+        .await
+        .unwrap();
+    let mut s = tls_settings(Profile::Generic, &td, &server.url(), &ca);
+    s.custom_ca_pem = None;
+    let dir = Directory::new(s).unwrap();
+    let err = dir.find_by_username("dana").await.unwrap_err();
+    assert!(matches!(err, DirectoryError::Tls(_)), "{err:?}");
+    assert_eq!(
+        td.bind_count(),
+        0,
+        "no credentials sent over an untrusted channel"
+    );
+}
+
+#[tokio::test]
+async fn custom_ca_only_refuses_a_certificate_from_another_ca() {
+    let ca = TestCa::new();
+    let other = TestCa::new();
+    let td = TestDir::seeded(Profile::ActiveDirectory);
+    let server = LdapTestServer::start_ldaps(td.clone(), ca.server_config("localhost"))
+        .await
+        .unwrap();
+    let mut s = tls_settings(Profile::ActiveDirectory, &td, &server.url(), &other);
+    s.custom_ca_only = true;
+    let dir = Directory::new(s).unwrap();
+    let err = dir.find_by_username("dana").await.unwrap_err();
+    assert!(matches!(err, DirectoryError::Tls(_)), "{err:?}");
+}
+
+#[tokio::test]
+async fn the_host_name_is_verified() {
+    let ca = TestCa::new();
+    let td = TestDir::seeded(Profile::Generic);
+    let server = LdapTestServer::start_ldaps(
+        td.clone(),
+        ca.server_config_with_sans(&["not-localhost.example"]),
+    )
+    .await
+    .unwrap();
+    let dir = Directory::new(tls_settings(Profile::Generic, &td, &server.url(), &ca)).unwrap();
+    assert!(matches!(
+        dir.find_by_username("dana").await,
+        Err(DirectoryError::Tls(_))
+    ));
+}
+
+#[tokio::test]
+async fn starttls_is_used_for_ldap_urls() {
+    for p in PROFILES {
+        let ca = TestCa::new();
+        let td = TestDir::seeded(p);
+        let server = LdapTestServer::start_with_starttls(td.clone(), ca.server_config("localhost"))
+            .await
+            .unwrap();
+        assert!(server.url().starts_with("ldap://localhost:"));
+        let dir = Directory::new(tls_settings(p, &td, &server.url(), &ca)).unwrap();
+        assert!(matches!(
+            dir.authenticate("fay", SEED_PASSWORD).await.unwrap(),
+            BindOutcome::Ok(_)
+        ));
+        assert!(server.starttls_used());
+    }
+}
+
+#[tokio::test]
+async fn starttls_with_an_untrusted_certificate_is_a_tls_error() {
+    let ca = TestCa::new();
+    let td = TestDir::seeded(Profile::Generic);
+    let server = LdapTestServer::start_with_starttls(td.clone(), ca.server_config("localhost"))
+        .await
+        .unwrap();
+    let mut s = tls_settings(Profile::Generic, &td, &server.url(), &ca);
+    s.custom_ca_pem = None;
+    let dir = Directory::new(s).unwrap();
+    let err = dir.find_by_username("dana").await.unwrap_err();
+    assert!(matches!(err, DirectoryError::Tls(_)), "{err:?}");
+    assert_eq!(td.bind_count(), 0);
+}
+
+#[tokio::test]
+async fn plain_ldap_needs_allow_unencrypted() {
+    let (td, server, _dir) = plain(Profile::Generic).await;
+    let mut s = settings_for(Profile::Generic, &td, &server.url());
+    s.allow_unencrypted = false;
+    let dir = Directory::new(s).unwrap();
+    let err = dir.authenticate("dana", SEED_PASSWORD).await.unwrap_err();
+    assert!(matches!(err, DirectoryError::Unencrypted), "{err:?}");
+    assert_eq!(td.bind_count(), 0);
+}
+
+#[test]
+fn directory_is_send_sync_clone() {
+    fn ok<T: Send + Sync + Clone>() {}
+    ok::<Directory>();
+}
+
+#[tokio::test]
+async fn referrals_in_the_answer_are_skipped() {
+    for p in PROFILES {
+        let (td, _s, dir) = plain(p).await;
+        td.add_referral(&td.base_dn(), "ldap://elsewhere.example/dc=x");
+        td.add_referral(
+            &format!("ou=people,{}", td.base_dn()),
+            "ldap://other.example/",
+        );
+        assert!(matches!(
+            dir.authenticate("dana", SEED_PASSWORD).await.unwrap(),
+            BindOutcome::Ok(_)
+        ));
+        assert_eq!(dir.search_users("", 10).await.unwrap().len(), 3);
+        assert_eq!(dir.search_groups("halo-", 10).await.unwrap().len(), 3);
+    }
+}
+
+#[tokio::test]
+async fn a_server_side_size_limit_is_an_error_never_a_partial_answer() {
+    for p in PROFILES {
+        let (td, _s, dir) = plain(p).await;
+        let dana = dir.find_by_username("dana").await.unwrap().unwrap();
+        let eli = dir.find_by_username("eli").await.unwrap().unwrap();
+        td.set_server_size_limit(1);
+        let err = dir
+            .find_by_ids(&[dana.directory_id, eli.directory_id])
+            .await
+            .unwrap_err();
+        assert!(
+            matches!(&err, DirectoryError::Protocol(m) if m.contains("size limit")),
+            "{err:?}"
+        );
+        // Groups: dana is in several; the membership search has no limit of its own.
+        let err = dir.find_by_username("dana").await.unwrap_err();
+        assert!(matches!(err, DirectoryError::Protocol(_)), "{err:?}");
+        // A caller-supplied limit stays fine.
+        assert_eq!(dir.search_groups("halo-", 1).await.unwrap().len(), 1);
+    }
+}
+
+#[tokio::test]
+async fn a_whitespace_password_is_a_real_password() {
+    for p in PROFILES {
+        let (td, _s, dir) = plain(p).await;
+        dir.find_by_username("dana").await.unwrap(); // warm the pool
+        let before = td.bind_count();
+        assert_eq!(
+            dir.authenticate("dana", "   ").await.unwrap(),
+            BindOutcome::WrongCredentials
+        );
+        assert_eq!(td.bind_count(), before + 1);
+    }
+}
+
+#[tokio::test]
+async fn concurrent_lookups_share_at_most_four_connections() {
+    let (td, _s, dir) = plain(Profile::Generic).await;
+    let mut tasks = Vec::new();
+    for _ in 0..12 {
+        let d = dir.clone();
+        tasks.push(tokio::spawn(async move {
+            d.find_by_username("dana").await.unwrap().unwrap()
+        }));
+    }
+    for t in tasks {
+        t.await.unwrap();
+    }
+    assert!(td.bind_count() <= 4, "binds: {}", td.bind_count());
+}
diff --git a/crates/server-ldap/tests/settings.rs b/crates/server-ldap/tests/settings.rs
new file mode 100644
index 0000000000000000000000000000000000000000..c3e1ef2cc2541dd27d436ded75fa3f3a54858591
--- /dev/null
+++ b/crates/server-ldap/tests/settings.rs
@@ -0,0 +1,139 @@
+use halo_server_ldap::{
+    directory_id_filter, escape_filter_value, LdapSettings, Preset, Provisioning, SettingsError,
+};
+
+fn valid(preset: Preset) -> LdapSettings {
+    let mut s = LdapSettings::preset_defaults(preset);
+    s.enabled = true;
+    s.urls = vec![
+        "ldaps://dc1.example.com".into(),
+        "ldap://10.0.0.5:389".into(),
+    ];
+    s.bind_dn = "cn=svc,dc=example,dc=com".into();
+    s.bind_password = "secret".into();
+    s.user_base = "ou=people,dc=example,dc=com".into();
+    s
+}
+
+#[test]
+fn preset_defaults_follow_the_spec() {
+    let ad = LdapSettings::preset_defaults(Preset::ActiveDirectory);
+    assert!(!ad.enabled && ad.require_totp);
+    assert_eq!(ad.provisioning, Provisioning::Automatic);
+    assert_eq!(ad.username_attr, "sAMAccountName");
+    assert_eq!(ad.id_attr, "objectGUID");
+    assert_eq!(
+        ad.user_filter,
+        "(&(objectCategory=person)(objectClass=user))"
+    );
+    assert_eq!(
+        ad.disabled_filter,
+        "(userAccountControl:1.2.840.113556.1.4.803:=2)"
+    );
+    assert!(ad.membership_filter.contains("1.2.840.113556.1.4.1941"));
+    assert_eq!(ad.group_name_attr, "cn");
+    let g = LdapSettings::preset_defaults(Preset::Generic);
+    assert_eq!(g.username_attr, "uid");
+    assert_eq!(g.id_attr, "entryUUID");
+    assert_eq!(g.user_filter, "(objectClass=inetOrgPerson)");
+    assert!(g.disabled_filter.is_empty());
+    assert!(g.membership_filter.contains("uniqueMember"));
+}
+
+#[test]
+fn group_base_defaults_to_user_base() {
+    let mut s = valid(Preset::Generic);
+    assert_eq!(s.effective_group_base(), s.user_base);
+    s.group_base = "ou=g,dc=x".into();
+    assert_eq!(s.effective_group_base(), "ou=g,dc=x");
+}
+
+#[test]
+fn valid_settings_pass_and_disabled_defaults_pass() {
+    valid(Preset::ActiveDirectory).validate().unwrap();
+    valid(Preset::Generic).validate().unwrap();
+    LdapSettings::preset_defaults(Preset::Generic)
+        .validate()
+        .unwrap();
+}
+
+#[test]
+fn validation_errors() {
+    let mut s = valid(Preset::Generic);
+    s.urls.clear();
+    assert_eq!(s.validate(), Err(SettingsError::NoUrls));
+
+    for bad in [
+        "http://x",
+        "ldap://",
+        "ldap://h:notaport",
+        "dc1.example.com",
+        "ldaps:// h",
+    ] {
+        let mut s = valid(Preset::Generic);
+        s.urls = vec![bad.into()];
+        assert_eq!(
+            s.validate(),
+            Err(SettingsError::BadUrl(bad.into())),
+            "{bad}"
+        );
+    }
+
+    let mut s = valid(Preset::Generic);
+    s.user_base.clear();
+    assert!(matches!(s.validate(), Err(SettingsError::Empty(_))));
+
+    let mut s = valid(Preset::Generic);
+    s.membership_filter = "(member=x)".into();
+    assert_eq!(s.validate(), Err(SettingsError::MissingUserDnPlaceholder));
+
+    let mut s = valid(Preset::Generic);
+    s.user_filter = "objectClass=person".into();
+    assert!(matches!(
+        s.validate(),
+        Err(SettingsError::FilterNotParenthesised(_))
+    ));
+    let mut s = valid(Preset::ActiveDirectory);
+    s.disabled_filter = "uac=2".into();
+    assert!(matches!(
+        s.validate(),
+        Err(SettingsError::FilterNotParenthesised(_))
+    ));
+
+    let mut s = valid(Preset::Generic);
+    s.username_attr = " ".into();
+    assert!(matches!(s.validate(), Err(SettingsError::Empty(_))));
+
+    let mut s = valid(Preset::Generic);
+    s.custom_ca_pem = Some("not a certificate".into());
+    assert!(matches!(s.validate(), Err(SettingsError::BadCa(_))));
+
+    let mut s = valid(Preset::Generic);
+    s.custom_ca_only = true;
+    assert_eq!(s.validate(), Err(SettingsError::CaOnlyWithoutCa));
+}
+
+#[test]
+fn debug_redacts_the_bind_password() {
+    let s = valid(Preset::Generic);
+    let d = format!("{s:?}");
+    assert!(d.contains("<redacted>"));
+    assert!(!d.contains("secret"));
+}
+
+#[test]
+fn settings_round_trip_as_json() {
+    let s = valid(Preset::ActiveDirectory);
+    let j = serde_json::to_string(&s).unwrap();
+    assert!(j.contains("\"active_directory\""));
+    assert_eq!(serde_json::from_str::<LdapSettings>(&j).unwrap(), s);
+}
+
+#[test]
+fn escaping_and_id_filters_from_the_public_api() {
+    assert_eq!(escape_filter_value("a*b"), "a\\2ab");
+    assert_eq!(
+        directory_id_filter("objectGUID", "00ff"),
+        "(objectGUID=\\00\\ff)"
+    );
+}
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
feat(server-ldap): add the directory client for LDAP and Active Directory

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````

### Task 5: feat(server-ldap): add Test connection with per-step results

**Draft commit:** `a2ac59e` (the tree this task must reproduce outside `docs/`).

**Files:**
- Modify `Cargo.lock`
- Modify `Cargo.toml`
- Modify `crates/server-ldap/Cargo.toml`
- Modify `crates/server-ldap/src/directory.rs`
- Modify `crates/server-ldap/src/lib.rs`
- Create `crates/server-ldap/src/test_connection.rs`
- Create `crates/server-ldap/tests/test_connection.rs`

**Interfaces:**
- Produces: `test_connection(&LdapSettings, Option<&str>) -> TestReport`; `TestReport { steps, certificate, test_user }` with `passed()`; `TestStep { name, status, millis, detail }`; `StepStatus::{Ok, Failed, Skipped}`; `CertSummary { subject, issuer, not_after }`; `TestUserResult { user, allowed, admin }`.
- Steps: "Connect and TLS", "Service bind", "User base readable", "Test user", "Group search". Unusable settings fail step 1 with the validation message; server text in details is cut to 200 characters.

**Tests:** All steps pass on plain LDAP, LDAPS and StartTLS in both profiles (certificate shown for TLS); untrusted CA and name mismatch fail step 1; a wrong service password fails step 2 and never appears in the report; a bad base fails step 3; unknown, disabled, required-group and admin test users; no test user; unreachable; incomplete settings; no stale certificate after failing over to a plain URL.

- [ ] **Step 1: Apply the diff**

Save the diff below to a file, run `git apply <file>`, then delete the file.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index e0e5c9fb958db74a2aa1d68391c678133f496fc7..05d357552c30277c6ee436203426f738d00acfcb 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1881,6 +1881,7 @@ dependencies = [
  "tokio",
  "tokio-rustls",
  "tracing",
+ "x509-parser",
 ]
 
 [[package]]
diff --git a/Cargo.toml b/Cargo.toml
index 1a3d06f6f92dbae0ed3ae6854039c3ebeb5999ab..b9817115dcfc7f4af0c183525a4d371947db7ad1 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -122,6 +122,8 @@ ldap3_lber = "0.9"
 bytes = "1"
 ldap3 = { version = "0.12", default-features = false, features = ["tls-rustls-ring"] }
 rustls-native-certs = "0.8"
+# Certificate summary in Test connection (already linked through ldap3).
+x509-parser = "0.18"
 tokio-util = { version = "0.7", features = ["codec"] }
 
 # Start with focused safety checks; expand documentation lints as APIs are documented.
diff --git a/crates/server-ldap/Cargo.toml b/crates/server-ldap/Cargo.toml
index f759601d94dd9bfee82a637e0b146c4ba8ffa411..268e91d63cb1b9950c05222af3e7fc46deae8b32 100644
--- a/crates/server-ldap/Cargo.toml
+++ b/crates/server-ldap/Cargo.toml
@@ -10,6 +10,7 @@ description = "Directory client for the Halo server: LDAP and Active Directory l
 ldap3.workspace = true
 tokio-rustls.workspace = true
 rustls-native-certs.workspace = true
+x509-parser.workspace = true
 serde.workspace = true
 thiserror.workspace = true
 tracing.workspace = true
diff --git a/crates/server-ldap/src/directory.rs b/crates/server-ldap/src/directory.rs
index ee2c07a1a6e11a794c5e560beeabecc504d0a943..4518e4e235501498ee84aa41d147c81176069cdd 100644
--- a/crates/server-ldap/src/directory.rs
+++ b/crates/server-ldap/src/directory.rs
@@ -1,14 +1,21 @@
 //! Connections, the service-connection pool, and user / group lookups.
 
 use std::collections::{HashMap, HashSet};
-use std::sync::{Arc, Mutex};
+use std::sync::{Arc, Mutex, PoisonError};
 use std::time::Duration;
 
 use tokio::sync::Semaphore;
 
 use ldap3::{Ldap, LdapConnAsync, LdapConnSettings, LdapError, Scope, SearchEntry, SearchOptions};
+use tokio_rustls::rustls::client::danger::{
+    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
+};
+use tokio_rustls::rustls::client::WebPkiServerVerifier;
 use tokio_rustls::rustls::crypto::ring::default_provider;
-use tokio_rustls::rustls::{ClientConfig, RootCertStore};
+use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
+use tokio_rustls::rustls::{
+    ClientConfig, DigitallySignedStruct, Error as TlsError, RootCertStore, SignatureScheme,
+};
 
 use crate::settings::{parse_ca, LdapSettings, Preset, SettingsError};
 use crate::text::{
@@ -76,6 +83,8 @@ pub enum BindOutcome {
 struct Inner {
     settings: LdapSettings,
     tls: Arc<ClientConfig>,
+    /// Where the recording verifier leaves the peer certificate, if recording.
+    record: Option<PeerCert>,
     idle: Mutex<Vec<Ldap>>,
     /// Bounds concurrent service connections (idle and in use) to `MAX_IDLE`.
     permits: Arc<Semaphore>,
@@ -96,7 +105,65 @@ impl std::fmt::Debug for Directory {
     }
 }
 
-fn build_tls(s: &LdapSettings) -> Result<Arc<ClientConfig>, SettingsError> {
+/// Where a recording verifier leaves the server's end-entity certificate (DER).
+pub(crate) type PeerCert = Arc<Mutex<Option<Vec<u8>>>>;
+
+/// Delegates every decision to the real WebPki verifier and, once it accepts a
+/// chain, keeps the end-entity certificate. Verification is exactly as strict.
+#[derive(Debug)]
+struct RecordingVerifier {
+    inner: Arc<WebPkiServerVerifier>,
+    seen: PeerCert,
+}
+
+impl ServerCertVerifier for RecordingVerifier {
+    fn verify_server_cert(
+        &self,
+        end_entity: &CertificateDer<'_>,
+        intermediates: &[CertificateDer<'_>],
+        server_name: &ServerName<'_>,
+        ocsp_response: &[u8],
+        now: UnixTime,
+    ) -> Result<ServerCertVerified, TlsError> {
+        let ok = self.inner.verify_server_cert(
+            end_entity,
+            intermediates,
+            server_name,
+            ocsp_response,
+            now,
+        )?;
+        *self.seen.lock().unwrap_or_else(PoisonError::into_inner) =
+            Some(end_entity.as_ref().to_vec());
+        Ok(ok)
+    }
+
+    fn verify_tls12_signature(
+        &self,
+        message: &[u8],
+        cert: &CertificateDer<'_>,
+        dss: &DigitallySignedStruct,
+    ) -> Result<HandshakeSignatureValid, TlsError> {
+        self.inner.verify_tls12_signature(message, cert, dss)
+    }
+
+    fn verify_tls13_signature(
+        &self,
+        message: &[u8],
+        cert: &CertificateDer<'_>,
+        dss: &DigitallySignedStruct,
+    ) -> Result<HandshakeSignatureValid, TlsError> {
+        self.inner.verify_tls13_signature(message, cert, dss)
+    }
+
+    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
+        self.inner.supported_verify_schemes()
+    }
+}
+
+fn build_tls(
+    s: &LdapSettings,
+    record: Option<PeerCert>,
+) -> Result<Arc<ClientConfig>, SettingsError> {
     let mut roots = RootCertStore::empty();
     let ca = match &s.custom_ca_pem {
         Some(p) if !p.trim().is_empty() => Some(parse_ca(p)?),
@@ -115,11 +182,22 @@ fn build_tls(s: &LdapSettings) -> Result<Arc<ClientConfig>, SettingsError> {
             .add(c)
             .map_err(|e| SettingsError::BadCa(e.to_string()))?;
     }
-    let cfg = ClientConfig::builder_with_provider(Arc::new(default_provider()))
+    let provider = Arc::new(default_provider());
+    let builder = ClientConfig::builder_with_provider(provider.clone())
         .with_safe_default_protocol_versions()
-        .map_err(|e| SettingsError::BadCa(e.to_string()))?
-        .with_root_certificates(roots)
-        .with_no_client_auth();
+        .map_err(|e| SettingsError::BadCa(e.to_string()))?;
+    let cfg = match record {
+        None => builder.with_root_certificates(roots).with_no_client_auth(),
+        Some(seen) => {
+            let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
+                .build()
+                .map_err(|e| SettingsError::BadCa(e.to_string()))?;
+            builder
+                .dangerous()
+                .with_custom_certificate_verifier(Arc::new(RecordingVerifier { inner, seen }))
+                .with_no_client_auth()
+        }
+    };
     Ok(Arc::new(cfg))
 }
 
@@ -187,12 +265,21 @@ impl Directory {
     /// Builds the TLS config (system roots plus the custom CA, or the CA alone)
     /// after checking the settings are complete.
     pub fn new(settings: LdapSettings) -> Result<Directory, SettingsError> {
+        Self::build(settings, None)
+    }
+
+    /// Like `new`, and the TLS handshake leaves the server certificate in `record`.
+    pub(crate) fn build(
+        settings: LdapSettings,
+        record: Option<PeerCert>,
+    ) -> Result<Directory, SettingsError> {
         settings.check(true)?;
-        let tls = build_tls(&settings)?;
+        let tls = build_tls(&settings, record.clone())?;
         Ok(Directory {
             inner: Arc::new(Inner {
                 settings,
                 tls,
+                record,
                 idle: Mutex::new(Vec::new()),
                 permits: Arc::new(Semaphore::new(MAX_IDLE)),
             }),
@@ -206,6 +293,10 @@ impl Directory {
     // ---- connections -------------------------------------------------------
 
     async fn connect_url(&self, url: &str) -> Result<Ldap, DirectoryError> {
+        // A certificate from an earlier, failed attempt must not outlive it.
+        if let Some(seen) = &self.inner.record {
+            seen.lock().unwrap_or_else(PoisonError::into_inner).take();
+        }
         let s = &self.inner.settings;
         let ldaps = url.starts_with("ldaps://");
         let starttls = !ldaps && !s.allow_unencrypted;
@@ -239,7 +330,7 @@ impl Directory {
     }
 
     /// Opens a connection, trying each URL in turn while connect / TLS errors last.
-    async fn connect(&self) -> Result<Ldap, DirectoryError> {
+    pub(crate) async fn connect(&self) -> Result<Ldap, DirectoryError> {
         let mut last = DirectoryError::Unreachable("no directory URL".to_string());
         for url in &self.inner.settings.urls {
             match self.connect_url(url).await {
@@ -269,6 +360,12 @@ impl Directory {
             }
         }
         let mut ldap = self.connect().await?;
+        self.bind_service(&mut ldap).await?;
+        Ok((ldap, false))
+    }
+
+    /// Binds a fresh connection as the service account.
+    pub(crate) async fn bind_service(&self, ldap: &mut Ldap) -> Result<(), DirectoryError> {
         let s = &self.inner.settings;
         // An empty password would be an anonymous bind, which "succeeds".
         if s.bind_password.is_empty() {
@@ -280,7 +377,7 @@ impl Directory {
             .await
             .map_err(op_error)?;
         match res.rc {
-            0 => Ok((ldap, false)),
+            0 => Ok(()),
             49 => Err(DirectoryError::ServiceBind),
             rc => Err(DirectoryError::Protocol(format!(
                 "service bind failed with result {rc}"
@@ -288,6 +385,13 @@ impl Directory {
         }
     }
 
+    /// A one-entry read of `base` (base scope), for "is it readable".
+    pub(crate) async fn read_base(&self, base: &str) -> Result<(), DirectoryError> {
+        self.search_raw(base, Scope::Base, "(objectClass=*)", &["1.1"], 1)
+            .await
+            .map(|_| ())
+    }
+
     fn checkin(&self, ldap: Ldap) {
         let mut idle = self.inner.idle.lock().expect("pool lock");
         if idle.len() < MAX_IDLE {
diff --git a/crates/server-ldap/src/lib.rs b/crates/server-ldap/src/lib.rs
index babf3605f92a26df457e96623bf7212cf846aedf..aef3a70e22cb03920b9aac55e959267f061e456e 100644
--- a/crates/server-ldap/src/lib.rs
+++ b/crates/server-ldap/src/lib.rs
@@ -13,10 +13,14 @@
 
 mod directory;
 mod settings;
+mod test_connection;
 mod text;
 
 pub use directory::{BindOutcome, Directory, DirectoryError, DirectoryGroup, DirectoryUser};
 pub use settings::{LdapSettings, Preset, Provisioning, SettingsError};
+pub use test_connection::{
+    test_connection, CertSummary, StepStatus, TestReport, TestStep, TestUserResult,
+};
 pub use text::{
     directory_id_filter, directory_id_from, dn_eq, escape_filter_bytes, escape_filter_value,
     normalize_dn,
diff --git a/crates/server-ldap/src/test_connection.rs b/crates/server-ldap/src/test_connection.rs
new file mode 100644
index 0000000000000000000000000000000000000000..9a83f0a8b9f84d6fda63b898a3ff09a0b0c91839
--- /dev/null
+++ b/crates/server-ldap/src/test_connection.rs
@@ -0,0 +1,310 @@
+//! "Test connection" for the admin page (spec §6.3): runs the sign-in path's
+//! steps against settings that are not saved, and reports each one.
+//!
+//! The server certificate comes from the one TLS handshake the test makes: the
+//! client config wraps the normal WebPki verifier in one that records the
+//! end-entity certificate once the real verifier has accepted the chain, so
+//! verification is exactly as strict as in `Directory`. It works for LDAPS and
+//! StartTLS alike; plain LDAP has no certificate.
+
+use std::sync::{Arc, Mutex, PoisonError};
+use std::time::Instant;
+
+use crate::directory::{Directory, DirectoryError, DirectoryUser, PeerCert};
+use crate::settings::LdapSettings;
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub enum StepStatus {
+    Ok,
+    Failed,
+    Skipped,
+}
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct TestStep {
+    pub name: &'static str,
+    pub status: StepStatus,
+    pub millis: u64,
+    pub detail: String,
+}
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct TestReport {
+    /// "Connect and TLS", "Service bind", "User base readable", "Test user", "Group search".
+    pub steps: Vec<TestStep>,
+    /// From the TLS handshake (LDAPS or after StartTLS).
+    pub certificate: Option<CertSummary>,
+    pub test_user: Option<TestUserResult>,
+}
+
+impl TestReport {
+    /// No step failed (skipped steps don't count against it).
+    pub fn passed(&self) -> bool {
+        !self.steps.iter().any(|s| s.status == StepStatus::Failed)
+    }
+}
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct CertSummary {
+    pub subject: String,
+    pub issuer: String,
+    /// RFC 3339, UTC.
+    pub not_after: String,
+}
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct TestUserResult {
+    pub user: DirectoryUser,
+    /// Not disabled and in the required group (if one is set).
+    pub allowed: bool,
+    /// In the admin group (if one is set).
+    pub admin: bool,
+}
+
+fn cert_summary(der: &[u8]) -> Option<CertSummary> {
+    let (_, cert) = x509_parser::parse_x509_certificate(der).ok()?;
+    let t = cert.validity().not_after.to_datetime();
+    Some(CertSummary {
+        subject: cert.subject().to_string(),
+        issuer: cert.issuer().to_string(),
+        not_after: format!(
+            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
+            t.year(),
+            u8::from(t.month()),
+            t.day(),
+            t.hour(),
+            t.minute(),
+            t.second()
+        ),
+    })
+}
+
+/// Server-supplied text is shown to an admin: keep it short.
+fn clip(s: &str) -> String {
+    const MAX: usize = 200;
+    if s.chars().count() <= MAX {
+        s.to_string()
+    } else {
+        let head: String = s.chars().take(MAX).collect();
+        format!("{head}...")
+    }
+}
+
+fn describe(e: &DirectoryError) -> String {
+    match e {
+        DirectoryError::ServiceBind => {
+            "The directory refused the service account's bind (check the bind DN and password)"
+                .to_string()
+        }
+        other => clip(&other.to_string()),
+    }
+}
+
+struct Run {
+    steps: Vec<TestStep>,
+    failed: bool,
+}
+
+impl Run {
+    fn push(&mut self, name: &'static str, start: Instant, ok: bool, detail: String) {
+        if !ok {
+            self.failed = true;
+        }
+        self.steps.push(TestStep {
+            name,
+            status: if ok {
+                StepStatus::Ok
+            } else {
+                StepStatus::Failed
+            },
+            millis: u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
+            detail,
+        });
+    }
+
+    fn skip(&mut self, name: &'static str, detail: &str) {
+        self.steps.push(TestStep {
+            name,
+            status: StepStatus::Skipped,
+            millis: 0,
+            detail: detail.to_string(),
+        });
+    }
+
+    /// Skips the rest after a failure; true when a step may run.
+    fn ready(&mut self, name: &'static str) -> bool {
+        if self.failed {
+            self.skip(name, "Skipped because an earlier step failed");
+            false
+        } else {
+            true
+        }
+    }
+}
+
+/// Runs the five steps against `settings` (nothing is saved or changed). A
+/// failed step makes the later ones that depend on it `Skipped`.
+pub async fn test_connection(settings: &LdapSettings, test_username: Option<&str>) -> TestReport {
+    let mut run = Run {
+        steps: Vec::new(),
+        failed: false,
+    };
+    let mut certificate = None;
+    let mut test_user = None;
+    let seen: PeerCert = Arc::new(Mutex::new(None));
+
+    // 1. Connect and TLS.
+    let t = Instant::now();
+    let dir = match Directory::build(settings.clone(), Some(seen.clone())) {
+        Ok(d) => Some(d),
+        Err(e) => {
+            run.push(
+                "Connect and TLS",
+                t,
+                false,
+                format!("Settings are not usable: {e}"),
+            );
+            None
+        }
+    };
+    let mut conn = None;
+    if let Some(d) = &dir {
+        match d.connect().await {
+            Ok(l) => {
+                let der = seen.lock().unwrap_or_else(PoisonError::into_inner).take();
+                certificate = der.as_deref().and_then(cert_summary);
+                let detail = match (&certificate, der.is_some()) {
+                    (Some(c), _) => format!("Connected over TLS; certificate for {}", c.subject),
+                    (None, true) => {
+                        "Connected over TLS; the certificate could not be read".to_string()
+                    }
+                    (None, false) => {
+                        "Connected without TLS (plain LDAP is allowed in these settings)"
+                            .to_string()
+                    }
+                };
+                run.push("Connect and TLS", t, true, detail);
+                conn = Some(l);
+            }
+            Err(e) => run.push("Connect and TLS", t, false, describe(&e)),
+        }
+    }
+
+    // 2. Service bind.
+    if run.ready("Service bind") {
+        let t = Instant::now();
+        let (Some(d), Some(l)) = (&dir, conn.as_mut()) else {
+            unreachable!("step 1 passed")
+        };
+        match d.bind_service(l).await {
+            Ok(()) => run.push(
+                "Service bind",
+                t,
+                true,
+                "Bound as the service account".to_string(),
+            ),
+            Err(e) => run.push("Service bind", t, false, describe(&e)),
+        }
+    }
+    if let Some(mut l) = conn.take() {
+        let _ = l.unbind().await;
+    }
+
+    // 3. User base readable.
+    if run.ready("User base readable") {
+        let t = Instant::now();
+        let d = dir.as_ref().expect("step 1 passed");
+        match d.read_base(&settings.user_base).await {
+            Ok(()) => run.push(
+                "User base readable",
+                t,
+                true,
+                "The user base can be read".to_string(),
+            ),
+            Err(e) => run.push("User base readable", t, false, describe(&e)),
+        }
+    }
+
+    // 4. Test user.
+    match test_username.map(str::trim).filter(|u| !u.is_empty()) {
+        None => run.skip("Test user", "No test user given"),
+        Some(name) => {
+            if run.ready("Test user") {
+                let t = Instant::now();
+                let d = dir.as_ref().expect("step 1 passed");
+                match d.find_by_username(name).await {
+                    Ok(Some(user)) => {
+                        let in_group =
+                            |g: &Option<String>| g.as_deref().is_some_and(|g| user.in_group(g));
+                        let allowed = !user.disabled
+                            && settings
+                                .required_group
+                                .as_ref()
+                                .is_none_or(|g| user.in_group(g));
+                        let admin = in_group(&settings.admin_group);
+                        let detail = format!(
+                            "Found {}; id {}; {}; {} group(s); {}; {}",
+                            user.dn,
+                            user.directory_id,
+                            if user.disabled { "disabled" } else { "enabled" },
+                            user.groups.len(),
+                            if allowed {
+                                "would be allowed"
+                            } else {
+                                "would not be allowed"
+                            },
+                            if admin { "would be admin" } else { "not admin" },
+                        );
+                        test_user = Some(TestUserResult {
+                            user,
+                            allowed,
+                            admin,
+                        });
+                        run.push("Test user", t, true, detail);
+                    }
+                    Ok(None) => run.push(
+                        "Test user",
+                        t,
+                        false,
+                        format!("User \"{name}\" not found (or the name matches several accounts)"),
+                    ),
+                    Err(e) => run.push("Test user", t, false, describe(&e)),
+                }
+            }
+        }
+    }
+
+    // 5. Group search. Depends on the connection and bind only.
+    if !run
+        .steps
+        .iter()
+        .take(2)
+        .any(|s| s.status == StepStatus::Failed)
+    {
+        let t = Instant::now();
+        let d = dir.as_ref().expect("step 1 passed");
+        match d.search_groups("", 5).await {
+            Ok(g) if g.is_empty() => run.push(
+                "Group search",
+                t,
+                false,
+                "No groups found under the group base".to_string(),
+            ),
+            Ok(g) => run.push(
+                "Group search",
+                t,
+                true,
+                format!("Found {} group(s)", g.len()),
+            ),
+            Err(e) => run.push("Group search", t, false, describe(&e)),
+        }
+    } else {
+        run.skip("Group search", "Skipped because an earlier step failed");
+    }
+
+    TestReport {
+        steps: run.steps,
+        certificate,
+        test_user,
+    }
+}
diff --git a/crates/server-ldap/tests/test_connection.rs b/crates/server-ldap/tests/test_connection.rs
new file mode 100644
index 0000000000000000000000000000000000000000..cbe15e23daa86d0d1e196aae7a19fa9981520ecb
--- /dev/null
+++ b/crates/server-ldap/tests/test_connection.rs
@@ -0,0 +1,318 @@
+//! Test connection against `halo-ldap-testserver`.
+
+use halo_ldap_testserver::{
+    Directory as TestDir, LdapTestServer, Profile, TestCa, SEED_PASSWORD, SERVICE_PASSWORD,
+};
+use halo_server_ldap::{test_connection, LdapSettings, Preset, StepStatus, TestReport};
+
+const PROFILES: [Profile; 2] = [Profile::ActiveDirectory, Profile::Generic];
+
+fn settings_for(profile: Profile, td: &TestDir, url: &str) -> LdapSettings {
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
+    s
+}
+
+fn gdn(td: &TestDir, name: &str) -> String {
+    format!("cn={name},ou=groups,{}", td.base_dn())
+}
+
+fn statuses(r: &TestReport) -> Vec<StepStatus> {
+    r.steps.iter().map(|s| s.status.clone()).collect()
+}
+
+use StepStatus::{Failed, Ok as Pass, Skipped};
+
+#[tokio::test]
+async fn all_steps_pass_on_plain_ldap_without_a_certificate() {
+    for p in PROFILES {
+        let td = TestDir::seeded(p);
+        let server = LdapTestServer::start(td.clone()).await.unwrap();
+        let r = test_connection(&settings_for(p, &td, &server.url()), Some("dana")).await;
+        assert_eq!(statuses(&r), vec![Pass; 5], "{p:?}: {:?}", r.steps);
+        assert!(r.passed());
+        let names: Vec<_> = r.steps.iter().map(|s| s.name).collect();
+        assert_eq!(
+            names,
+            [
+                "Connect and TLS",
+                "Service bind",
+                "User base readable",
+                "Test user",
+                "Group search"
+            ]
+        );
+        assert!(r.certificate.is_none());
+        let u = r.test_user.unwrap();
+        assert_eq!(u.user.username, "dana");
+        assert!(u.allowed);
+        assert!(!u.admin);
+    }
+}
+
+/// Seconds since the epoch for a `YYYY-MM-DDTHH:MM:SSZ` timestamp.
+fn unix_of(ts: &str) -> i64 {
+    assert_eq!(ts.len(), 20, "{ts}");
+    assert!(ts.ends_with('Z') && &ts[10..11] == "T", "{ts}");
+    let n = |r: std::ops::Range<usize>| ts[r].parse::<i64>().expect(ts);
+    let (y, m, d) = (n(0..4), n(5..7), n(8..10));
+    // Days from civil (Howard Hinnant).
+    let y = if m <= 2 { y - 1 } else { y };
+    let era = y.div_euclid(400);
+    let yoe = y - era * 400;
+    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
+    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
+    let days = era * 146_097 + doe - 719_468;
+    days * 86_400 + n(11..13) * 3600 + n(14..16) * 60 + n(17..19)
+}
+
+fn assert_cert(r: &TestReport) {
+    let c = r.certificate.as_ref().expect("certificate");
+    // The leaf's CN is fixed; "localhost" is only a subject alternative name.
+    assert!(c.subject.contains("Halo Test LDAP server"), "{c:?}");
+    assert!(c.issuer.contains("Halo Test LDAP CA"), "{c:?}");
+    assert_ne!(c.subject, c.issuer);
+    let now = std::time::SystemTime::now()
+        .duration_since(std::time::UNIX_EPOCH)
+        .unwrap()
+        .as_secs() as i64;
+    assert!(unix_of(&c.not_after) > now, "{c:?}");
+}
+
+#[tokio::test]
+async fn ldaps_and_starttls_pass_and_show_the_certificate() {
+    for p in PROFILES {
+        let ca = TestCa::new();
+        let td = TestDir::seeded(p);
+        let ldaps = LdapTestServer::start_ldaps(td.clone(), ca.server_config("localhost"))
+            .await
+            .unwrap();
+        let starttls =
+            LdapTestServer::start_with_starttls(td.clone(), ca.server_config("localhost"))
+                .await
+                .unwrap();
+        for url in [ldaps.url(), starttls.url()] {
+            let mut s = settings_for(p, &td, &url);
+            s.allow_unencrypted = false;
+            s.custom_ca_pem = Some(ca.cert_pem());
+            let r = test_connection(&s, Some("eli")).await;
+            assert_eq!(statuses(&r), vec![Pass; 5], "{p:?} {url}: {:?}", r.steps);
+            assert_cert(&r);
+        }
+        assert!(starttls.starttls_used());
+    }
+}
+
+#[tokio::test]
+async fn untrusted_certificate_fails_step_one() {
+    let ca = TestCa::new();
+    let td = TestDir::seeded(Profile::Generic);
+    let server = LdapTestServer::start_ldaps(td.clone(), ca.server_config("localhost"))
+        .await
+        .unwrap();
+    let mut s = settings_for(Profile::Generic, &td, &server.url());
+    s.allow_unencrypted = false;
+    let r = test_connection(&s, None).await;
+    assert_eq!(
+        statuses(&r),
+        vec![Failed, Skipped, Skipped, Skipped, Skipped]
+    );
+    assert!(r.certificate.is_none());
+    assert!(!r.passed());
+}
+
+#[tokio::test]
+async fn wrong_service_password_fails_the_bind_and_skips_the_rest() {
+    for p in PROFILES {
+        let td = TestDir::seeded(p);
+        let server = LdapTestServer::start(td.clone()).await.unwrap();
+        let mut s = settings_for(p, &td, &server.url());
+        s.bind_password = "wrong".to_string();
+        let r = test_connection(&s, Some("dana")).await;
+        assert_eq!(statuses(&r), vec![Pass, Failed, Skipped, Skipped, Skipped]);
+        assert!(!r.passed());
+        assert!(r.test_user.is_none());
+        assert_eq!(
+            r.steps[1].detail,
+            "The directory refused the service account's bind (check the bind DN and password)"
+        );
+        assert!(!format!("{r:?}").contains(SERVICE_PASSWORD));
+        assert!(!format!("{r:?}").contains("wrong"));
+    }
+}
+
+#[tokio::test]
+async fn bad_user_base_fails_step_three() {
+    for p in PROFILES {
+        let td = TestDir::seeded(p);
+        let server = LdapTestServer::start(td.clone()).await.unwrap();
+        let mut s = settings_for(p, &td, &server.url());
+        s.user_base = format!("ou=nowhere,{}", td.base_dn());
+        let r = test_connection(&s, Some("dana")).await;
+        assert_eq!(
+            statuses(&r),
+            vec![Pass, Pass, Failed, Skipped, Pass],
+            "{p:?}"
+        );
+    }
+}
+
+#[tokio::test]
+async fn unknown_test_user_fails_step_four_with_not_found() {
+    for p in PROFILES {
+        let td = TestDir::seeded(p);
+        let server = LdapTestServer::start(td.clone()).await.unwrap();
+        let r = test_connection(&settings_for(p, &td, &server.url()), Some("nobody")).await;
+        assert_eq!(statuses(&r), vec![Pass, Pass, Pass, Failed, Pass]);
+        assert!(r.steps[3].detail.contains("not found"));
+        assert!(r.test_user.is_none());
+    }
+}
+
+#[tokio::test]
+async fn no_test_user_skips_step_four() {
+    let td = TestDir::seeded(Profile::Generic);
+    let server = LdapTestServer::start(td.clone()).await.unwrap();
+    let r = test_connection(&settings_for(Profile::Generic, &td, &server.url()), None).await;
+    assert_eq!(statuses(&r), vec![Pass, Pass, Pass, Skipped, Pass]);
+    assert_eq!(r.steps[3].detail, "No test user given");
+    assert!(r.passed());
+}
+
+#[tokio::test]
+async fn disabled_user_is_not_allowed_and_required_group_counts() {
+    for p in PROFILES {
+        let td = TestDir::seeded(p);
+        td.set_disabled("fay", true);
+        let server = LdapTestServer::start(td.clone()).await.unwrap();
+        let mut s = settings_for(p, &td, &server.url());
+        if p == Profile::Generic {
+            s.disabled_filter = "(pwdAccountLockedTime=*)".into();
+        }
+        let r = test_connection(&s, Some("fay")).await;
+        let u = r.test_user.unwrap();
+        assert!(u.user.disabled);
+        assert!(!u.allowed);
+
+        s.required_group = Some(gdn(&td, "halo-ops"));
+        let dana = test_connection(&s, Some("dana")).await.test_user.unwrap();
+        assert!(dana.allowed, "dana is in halo-ops");
+        s.required_group = Some(gdn(&td, "halo-admins"));
+        let dana = test_connection(&s, Some("dana")).await.test_user.unwrap();
+        assert!(!dana.allowed);
+    }
+}
+
+#[tokio::test]
+async fn admin_group_member_is_admin() {
+    for p in PROFILES {
+        let td = TestDir::seeded(p);
+        let dana = td.user("dana").unwrap();
+        td.add_member("halo-admins", &dana.dn);
+        let server = LdapTestServer::start(td.clone()).await.unwrap();
+        let mut s = settings_for(p, &td, &server.url());
+        s.admin_group = Some(gdn(&td, "halo-admins"));
+        let r = test_connection(&s, Some("dana")).await;
+        assert!(r.test_user.unwrap().admin, "{p:?}");
+        let r = test_connection(&s, Some("eli")).await;
+        assert!(!r.test_user.unwrap().admin);
+    }
+}
+
+#[tokio::test]
+async fn unreachable_server_fails_step_one() {
+    let ca = TestCa::new();
+    let td = TestDir::seeded(Profile::ActiveDirectory);
+    let server = LdapTestServer::start_ldaps(td.clone(), ca.server_config("localhost"))
+        .await
+        .unwrap();
+    let mut s = settings_for(Profile::ActiveDirectory, &td, &server.url());
+    s.allow_unencrypted = false;
+    s.custom_ca_pem = Some(ca.cert_pem());
+    server.set_unreachable(true);
+    let r = test_connection(&s, Some("dana")).await;
+    assert_eq!(
+        statuses(&r),
+        vec![Failed, Skipped, Skipped, Skipped, Skipped]
+    );
+
+    // A port nobody listens on.
+    let url = server.url();
+    drop(server);
+    s.urls = vec![url];
+    let r = test_connection(&s, None).await;
+    assert_eq!(
+        statuses(&r),
+        vec![Failed, Skipped, Skipped, Skipped, Skipped]
+    );
+}
+
+#[tokio::test]
+async fn hostname_mismatch_fails_step_one() {
+    let ca = TestCa::new();
+    let td = TestDir::seeded(Profile::Generic);
+    let server = LdapTestServer::start_ldaps(
+        td.clone(),
+        ca.server_config_with_sans(&["ldap.other.example"]),
+    )
+    .await
+    .unwrap();
+    let mut s = settings_for(Profile::Generic, &td, &server.url());
+    s.allow_unencrypted = false;
+    s.custom_ca_pem = Some(ca.cert_pem());
+    let r = test_connection(&s, Some("dana")).await;
+    assert_eq!(
+        statuses(&r),
+        vec![Failed, Skipped, Skipped, Skipped, Skipped]
+    );
+    assert!(r.certificate.is_none());
+}
+
+#[tokio::test]
+async fn a_failed_tls_url_leaves_no_stale_certificate_for_a_plain_one() {
+    let ca = TestCa::new();
+    let td = TestDir::seeded(Profile::Generic);
+    // Trusted CA but wrong name: the handshake fails after the server sent its certificate.
+    let bad = LdapTestServer::start_ldaps(
+        td.clone(),
+        ca.server_config_with_sans(&["ldap.other.example"]),
+    )
+    .await
+    .unwrap();
+    // A second TLS server whose CA is untrusted would also do; plain is the case at risk.
+    let plain = LdapTestServer::start(td.clone()).await.unwrap();
+    let mut s = settings_for(Profile::Generic, &td, &bad.url());
+    s.urls.push(plain.url());
+    s.custom_ca_pem = Some(ca.cert_pem());
+    let r = test_connection(&s, Some("dana")).await;
+    assert_eq!(statuses(&r), vec![Pass; 5], "{:?}", r.steps);
+    assert!(r.certificate.is_none());
+    assert!(
+        r.steps[0].detail.contains("without TLS"),
+        "{}",
+        r.steps[0].detail
+    );
+}
+
+#[tokio::test]
+async fn incomplete_settings_fail_step_one_with_the_message() {
+    let mut s = LdapSettings::preset_defaults(Preset::Generic);
+    s.urls.clear();
+    let r = test_connection(&s, Some("dana")).await;
+    assert_eq!(
+        statuses(&r),
+        vec![Failed, Skipped, Skipped, Skipped, Skipped]
+    );
+    assert!(!r.steps[0].detail.is_empty());
+    let _ = SEED_PASSWORD;
+}
````

- [ ] **Step 2: Run the per-task gate** (Global Constraints). Every command must pass.

- [ ] **Step 3: Commit**

Under zsh, with exactly this message:

````text
feat(server-ldap): add Test connection with per-step results

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
````
