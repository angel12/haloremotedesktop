//! Group rules and pending grants (spec §5) through the API, with real
//! signed log entries and `halo-ldap-testserver` for group membership.
//!
//! The cast: `ada` a local Manager of the vault, `bea` a local Editor, and
//! the directory's `dana`, `eli` and `fay`. In the seed directory `dana` is
//! in `halo-ops` directly, `eli` through the nested `ops-inner`, and all
//! three are in `halo-users`.

mod common;

use common::expect_error;
use common::shared::{grant_keys, next_event, open_stream, Account, Socket};
use common::{client, sign_entry};
use halo_ldap_testserver::{
    Directory as TestDir, LdapTestServer, Profile, SEED_PASSWORD, SERVICE_PASSWORD,
};
use halo_server::directory_sync::{self, RunResult};
use halo_server::store::{self, SyncStatus};
use halo_server::testing::TestServer;
use halo_server_api as api;
use halo_server_api::{
    Blob, CommitRotationRequest, DeviceInfo, ErrorCode, PendingGrantOut, PendingGrantsResponse,
    PushRequest, PushResponse, PushResult, RecordIn, RemovedReason, RulesResponse, SignInRequest,
    SignInResponse, StartRotationRequest, StartRotationResponse, StreamEvent,
};
use halo_server_ldap::{LdapSettings, Preset};
use halo_vault_log::{EntryBody, Role, Rule, Scope};
use uuid::Uuid;

struct World {
    server: TestServer,
    ldap: LdapTestServer,
    dir: TestDir,
    vault: Uuid,
    ada: Account,
}

fn ldap_settings(ldap: &LdapTestServer, dir: &TestDir) -> LdapSettings {
    let mut s = LdapSettings::preset_defaults(Preset::ActiveDirectory);
    s.enabled = true;
    s.urls = vec![ldap.url()];
    s.allow_unencrypted = true;
    s.bind_dn = dir.service_dn();
    s.bind_password = SERVICE_PASSWORD.to_string();
    s.user_base = format!("ou=people,{}", dir.base_dn());
    s.group_base = format!("ou=groups,{}", dir.base_dn());
    s.require_totp = false;
    s
}

/// A server with the directory on, and `ada` managing a fresh vault.
async fn world() -> World {
    let server = TestServer::start().await;
    let dir = TestDir::seeded(Profile::ActiveDirectory);
    let ldap = LdapTestServer::start(dir.clone()).await.unwrap();
    let settings = ldap_settings(&ldap, &dir);
    server
        .state
        .db()
        .run(move |conn| store::put_ldap_settings(conn, &settings))
        .await
        .unwrap();
    server.state.reload_directory().await.unwrap();
    let ada = Account::new(&server, "ada").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&server, vault).await;
    World {
        server,
        ldap,
        dir,
        vault,
        ada,
    }
}

impl World {
    fn group(&self, name: &str) -> String {
        format!("cn={name},ou=groups,{}", self.dir.base_dn())
    }

    /// A directory user signs in (creating their account) and, with
    /// `keys`, uploads their key pair.
    async fn directory_user(&self, name: &str, keys: bool) -> Account {
        let resp = client()
            .post(self.server.api("/auth/signin"))
            .json(&SignInRequest {
                username: name.into(),
                password: SEED_PASSWORD.into(),
                totp: String::new(),
                device: DeviceInfo {
                    name: "Test Mac".into(),
                    platform: "macOS".into(),
                },
            })
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200, "{name}: {:?}", resp.text().await);
        let session: SignInResponse = resp.json().await.unwrap();
        Account::adopt(&self.server, name, session, keys).await
    }

    fn rule(&self, n: u128, group: &str, role: Role, scope: Scope) -> Rule {
        Rule {
            id: Uuid::from_u128(n),
            group_dn: self.group(group),
            group_name: group.into(),
            role,
            scope,
        }
    }

    async fn add_rule(&self, rule: Rule) {
        self.ada
            .append_ok(self.vault, EntryBody::RuleAdd { rule }, None)
            .await;
    }

    async fn remove_rule(&self, id: u128) -> reqwest::Response {
        self.ada
            .append(
                self.vault,
                EntryBody::RuleRemove {
                    rule_id: Uuid::from_u128(id),
                },
                None,
            )
            .await
    }

    async fn pending(&self, who: &Account) -> Vec<PendingGrantOut> {
        let resp = who
            .get(&format!("/vaults/{}/pending-grants", self.vault))
            .await;
        assert_eq!(resp.status(), 200);
        resp.json::<PendingGrantsResponse>().await.unwrap().pending
    }

    async fn pending_users(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .pending(&self.ada)
            .await
            .into_iter()
            .map(|p| p.username)
            .collect();
        names.sort();
        names
    }

    async fn rules(&self, who: &Account) -> RulesResponse {
        let resp = who.get(&format!("/vaults/{}/rules", self.vault)).await;
        assert_eq!(resp.status(), 200);
        resp.json().await.unwrap()
    }

    /// The `add` fulfilling a pending grant, with the given rules.
    async fn fulfil(
        &self,
        user: &Account,
        role: Role,
        scope: Scope,
        via: &[u128],
    ) -> reqwest::Response {
        let mut body = self.ada.add_body(self.vault, user, role, scope.clone());
        if let EntryBody::Add { via_rules, .. } = &mut body {
            *via_rules = via.iter().map(|n| Uuid::from_u128(*n)).collect();
        }
        let grant = grant_keys(user.id(), matches!(scope, Scope::All), &[]);
        self.ada.append(self.vault, body, Some(grant)).await
    }

    async fn sync(&self) -> SyncStatus {
        match directory_sync::run_once(&self.server.state, false)
            .await
            .unwrap()
        {
            RunResult::Finished(status) => status,
            other => panic!("expected a finished run, got {other:?}"),
        }
    }

    fn remove_from(&self, group: &str, user: &str) {
        let dn = self.dir.user(user).unwrap().dn;
        self.dir.remove_member(group, &dn);
    }

    async fn member(&self, who: &Account, user: Uuid) -> api::MemberOut {
        who.members(self.vault)
            .await
            .members
            .into_iter()
            .find(|m| m.user_id == user)
            .expect("a member row")
    }
}

/// Reads events until one satisfies `want`; fails after a few others.
async fn expect_event(socket: &mut Socket, want: impl Fn(&StreamEvent) -> bool) {
    for _ in 0..6 {
        match next_event(socket).await {
            Some(event) if want(&event) => return,
            Some(_) => continue,
            None => break,
        }
    }
    panic!("the expected stream event never came");
}

fn rec(id: &str, rtype: &str) -> RecordIn {
    RecordIn {
        id: id.into(),
        rtype: rtype.into(),
        schema: 1,
        base_seq: 0,
        envelope: Blob(vec![9; 8]),
        deleted: false,
        key_id: 1,
    }
}

async fn push(who: &Account, vault: Uuid, record: RecordIn) -> PushResult {
    let resp = who
        .post(
            &format!("/vaults/{vault}/records"),
            &PushRequest {
                records: vec![record],
            },
        )
        .await;
    assert_eq!(resp.status(), 200);
    resp.json::<PushResponse>().await.unwrap().results.remove(0)
}

// ---- Appending rules

#[tokio::test]
async fn rules_are_accepted_mirrored_and_listed() {
    let w = world().await;
    let dana = w.directory_user("dana", true).await;
    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::None))
        .await;
    let rules = w.rules(&w.ada).await.rules;
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].rule_id, Uuid::from_u128(1));
    assert_eq!(rules[0].group_name, "halo-ops");
    assert_eq!(rules[0].role, api::Role::Viewer);
    assert_eq!(rules[0].scope, api::Scope::None);
    assert_eq!(rules[0].matching_users, 1, "dana, signed in");
    assert!(!rules[0].admin_removed);
    // Stored with the normalised DN.
    let stored = w
        .server
        .state
        .db()
        .run({
            let vault = w.vault;
            move |conn| store::vault_rules(conn, vault)
        })
        .await
        .unwrap();
    assert_eq!(
        stored[0].group_dn,
        halo_server_ldap::normalize_dn(&w.group("halo-ops"))
    );

    // Only a member sees the rules.
    expect_error(
        dana.get(&format!("/vaults/{}/rules", w.vault)).await,
        404,
        ErrorCode::NotFound,
    )
    .await;

    // The rule is removable by a signed rule_remove, once.
    assert_eq!(w.remove_rule(1).await.status(), 200);
    assert!(w.rules(&w.ada).await.rules.is_empty());
    expect_error(w.remove_rule(1).await, 400, ErrorCode::LogInvalid).await;
}

#[tokio::test]
async fn rule_entries_the_log_refuses_are_refused() {
    let w = world().await;
    // A Manager rule.
    let resp = w
        .ada
        .append(
            w.vault,
            EntryBody::RuleAdd {
                rule: w.rule(1, "halo-ops", Role::Manager, Scope::All),
            },
            None,
        )
        .await;
    expect_error(resp, 400, ErrorCode::LogInvalid).await;
    // A signer who isn't a Manager: an Editor, then a stranger.
    let bea = Account::new(&w.server, "bea").await;
    let body = w.ada.add_body(w.vault, &bea, Role::Editor, Scope::All);
    w.ada
        .append_ok(w.vault, body, Some(grant_keys(bea.id(), true, &[])))
        .await;
    let rule = EntryBody::RuleAdd {
        rule: w.rule(2, "halo-ops", Role::Viewer, Scope::None),
    };
    let resp = bea.append(w.vault, rule.clone(), None).await;
    expect_error(resp, 403, ErrorCode::Forbidden).await;
    let cy = Account::new(&w.server, "cy").await;
    let entry = w.ada.entry_by(&cy, w.vault, rule).await;
    expect_error(
        cy.post_log(w.vault, &entry, None).await,
        404,
        ErrorCode::NotFound,
    )
    .await;
    // A reused rule id.
    w.add_rule(w.rule(3, "halo-ops", Role::Viewer, Scope::None))
        .await;
    assert_eq!(w.remove_rule(3).await.status(), 200);
    let resp = w
        .ada
        .append(
            w.vault,
            EntryBody::RuleAdd {
                rule: w.rule(3, "halo-ops", Role::Viewer, Scope::None),
            },
            None,
        )
        .await;
    expect_error(resp, 400, ErrorCode::LogInvalid).await;
    assert!(w.rules(&w.ada).await.rules.is_empty());
}

// ---- Pending grants

#[tokio::test]
async fn pending_grants_need_a_key_pair_an_enabled_directory_user_and_a_match() {
    let w = world().await;
    let (_dana, eli, fay) = (
        w.directory_user("dana", true).await,
        w.directory_user("eli", false).await,
        w.directory_user("fay", true).await,
    );
    let mut stream = open_stream(&w.server, &w.ada.session).await;
    w.add_rule(w.rule(1, "halo-users", Role::Viewer, Scope::None))
        .await;
    // eli has no key pair; a local user is in no group at all.
    assert_eq!(w.pending_users().await, ["dana", "fay"]);
    expect_event(&mut stream, |e| {
        matches!(e, StreamEvent::PendingGrants { pending_grants } if *pending_grants == w.vault)
    })
    .await;

    // Uploading the key pair makes eli pending, and tells the Managers.
    eli.upload_keys().await;
    assert_eq!(w.pending_users().await, ["dana", "eli", "fay"]);
    expect_event(&mut stream, |e| {
        matches!(e, StreamEvent::PendingGrants { pending_grants } if *pending_grants == w.vault)
    })
    .await;

    // A user the directory disables loses their pending grant.
    w.dir.set_disabled("fay", true);
    let status = w.sync().await;
    assert_eq!(status.counts.disabled, 1);
    assert_eq!(status.counts.pending, 2);
    assert_eq!(w.pending_users().await, ["dana", "eli"]);
    let _ = fay;

    // The entry carries the public keys the server holds, and the result.
    let pending = w.pending(&w.ada).await;
    let dana_row = pending.iter().find(|p| p.username == "dana").unwrap();
    let public = common::keys_for(dana_row.user_id).public();
    assert_eq!(dana_row.public_x25519.as_bytes(), &public.x25519);
    assert_eq!(dana_row.public_ed25519.as_bytes(), &public.ed25519);
    assert_eq!(dana_row.role, api::Role::Viewer);
    assert_eq!(dana_row.scope, api::Scope::None);
    assert_eq!(dana_row.rule_ids, [Uuid::from_u128(1)]);
}

#[tokio::test]
async fn only_managers_see_pending_grants() {
    let w = world().await;
    let bea = Account::new(&w.server, "bea").await;
    let body = w.ada.add_body(w.vault, &bea, Role::Editor, Scope::All);
    w.ada
        .append_ok(w.vault, body, Some(grant_keys(bea.id(), true, &[])))
        .await;
    let cy = Account::new(&w.server, "cy").await;
    let path = format!("/vaults/{}/pending-grants", w.vault);
    expect_error(bea.get(&path).await, 403, ErrorCode::Forbidden).await;
    expect_error(cy.get(&path).await, 404, ErrorCode::NotFound).await;
    assert_eq!(w.ada.get(&path).await.status(), 200);
    // Members of any role see the rules.
    assert!(w.rules(&bea).await.rules.is_empty());
}

#[tokio::test]
async fn several_rules_give_the_strongest_result_and_fulfilment_clears_it() {
    let w = world().await;
    let dana = w.directory_user("dana", true).await;
    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::None))
        .await;
    w.add_rule(w.rule(2, "halo-users", Role::Editor, Scope::All))
        .await;
    let pending = w.pending(&w.ada).await;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].role, api::Role::Editor);
    assert_eq!(pending[0].scope, api::Scope::All);
    assert_eq!(
        pending[0].rule_ids,
        [Uuid::from_u128(1), Uuid::from_u128(2)]
    );

    // An add that isn't the rules' result is refused (the log wouldn't
    // replay it either).
    let resp = w.fulfil(&dana, Role::Viewer, Scope::None, &[1, 2]).await;
    expect_error(resp, 403, ErrorCode::Forbidden).await;
    assert_eq!(w.pending(&w.ada).await.len(), 1);

    let resp = w.fulfil(&dana, Role::Editor, Scope::All, &[1, 2]).await;
    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
    assert!(w.pending(&w.ada).await.is_empty());
    let row = w.member(&w.ada, dana.id()).await;
    assert_eq!(row.role, api::Role::Editor);
    assert_eq!(row.via_rules, [Uuid::from_u128(1), Uuid::from_u128(2)]);
    assert_eq!(row.removed_reason, None);
    // The member is in, and the rules' scope is the grant's.
    assert_eq!(dana.vaults().await.vaults.len(), 1);
}

#[tokio::test]
async fn a_manual_change_makes_a_rule_managed_member_manual() {
    let w = world().await;
    let dana = w.directory_user("dana", true).await;
    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::All))
        .await;
    w.fulfil(&dana, Role::Viewer, Scope::All, &[1]).await;
    assert_eq!(
        w.member(&w.ada, dana.id()).await.via_rules,
        [Uuid::from_u128(1)]
    );
    let body = Account::change_body(w.vault, dana.id(), Role::Editor, Scope::All);
    w.ada.append_ok(w.vault, body, None).await;
    assert!(w.member(&w.ada, dana.id()).await.via_rules.is_empty());
    // Leaving the group no longer touches her.
    w.remove_from("halo-ops", "dana");
    w.sync().await;
    assert_eq!(w.member(&w.ada, dana.id()).await.removed_reason, None);
}

// ---- Leaving a group (§5.5)

#[tokio::test]
async fn leaving_the_group_cuts_off_a_rule_managed_member_but_not_a_manual_one() {
    let w = world().await;
    let dana = w.directory_user("dana", true).await;
    let eli = w.directory_user("eli", true).await;
    w.add_rule(w.rule(1, "halo-ops", Role::Editor, Scope::All))
        .await;
    assert_eq!(
        w.pending_users().await,
        ["dana", "eli"],
        "eli via ops-inner"
    );
    assert_eq!(
        w.fulfil(&dana, Role::Editor, Scope::All, &[1])
            .await
            .status(),
        200
    );
    // Eli is added by hand.
    let body = w.ada.add_body(w.vault, &eli, Role::Editor, Scope::All);
    w.ada
        .append_ok(w.vault, body, Some(grant_keys(eli.id(), true, &[])))
        .await;
    assert!(w.pending_users().await.is_empty());

    let mut dana_stream = open_stream(&w.server, &dana.session).await;
    let mut ada_stream = open_stream(&w.server, &w.ada.session).await;
    w.remove_from("halo-ops", "dana");
    w.remove_from("ops-inner", "eli");
    let status = w.sync().await;
    assert_eq!(status.counts.removed, 1);

    let members = w.ada.members(w.vault).await;
    assert!(members.rotation_due);
    let row = w.member(&w.ada, dana.id()).await;
    assert!(row.admin_removed);
    assert_eq!(row.removed_reason, Some(RemovedReason::Directory));
    let row = w.member(&w.ada, eli.id()).await;
    assert!(!row.admin_removed, "a manual member is never touched");
    assert!(row.via_rules.is_empty());
    assert!(w.pending_users().await.is_empty());
    // Dana has lost access at once.
    assert_eq!(dana.vaults().await.vaults.len(), 0);
    for path in ["rules", "pending-grants"] {
        expect_error(
            dana.get(&format!("/vaults/{}/{path}", w.vault)).await,
            404,
            ErrorCode::NotFound,
        )
        .await;
    }
    expect_error(
        dana.get(&format!("/vaults/{}/members", w.vault)).await,
        404,
        ErrorCode::NotFound,
    )
    .await;
    expect_event(
        &mut dana_stream,
        |e| matches!(e, StreamEvent::VaultGone { vault_gone } if *vault_gone == w.vault),
    )
    .await;
    expect_event(&mut ada_stream, |e| {
        matches!(e, StreamEvent::MembersChanged { members_changed } if *members_changed == w.vault)
    })
    .await;

    // The Manager's rotation removes her, like an administrator-removed
    // member.
    let rotation = w
        .ada
        .post(
            &format!("/vaults/{}/rotations", w.vault),
            &StartRotationRequest {
                new_key_id: 2,
                base_seq: w.ada.state(w.vault).await.head_seq,
            },
        )
        .await
        .json::<StartRotationResponse>()
        .await
        .unwrap()
        .rotation_id;
    let mut state = w.ada.state(w.vault).await;
    // Without removing her, the commit is refused.
    let rotate = |state: &halo_vault_log::LogState| EntryBody::Rotate {
        key_id: state.key_id + 1,
        vk_commit: [21; 32],
        cak_key_id: state.cak_key_id + 1,
        cak_commit: [22; 32],
        members: Vec::new(),
    };
    let entry = sign_entry(
        &w.ada.keys,
        state.next_entry(w.ada.id(), 1_700_000_200, rotate(&state)),
    );
    let grants = [
        grant_keys(w.ada.id(), true, &[]),
        grant_keys(eli.id(), true, &[]),
        grant_keys(dana.id(), true, &[]),
    ];
    let resp = w
        .ada
        .post(
            &format!("/vaults/{}/rotations/{rotation}/commit", w.vault),
            &CommitRotationRequest {
                escrow: None,
                entries: vec![Blob(entry.to_bytes().to_vec())],
                grants: grants[..2].to_vec(),
            },
        )
        .await;
    expect_error(resp, 400, ErrorCode::LogInvalid).await;
    let remove = sign_entry(
        &w.ada.keys,
        state.next_entry(
            w.ada.id(),
            1_700_000_201,
            EntryBody::Remove { user: dana.id() },
        ),
    );
    state.apply(&remove).unwrap();
    let mut entries = vec![Blob(remove.to_bytes().to_vec())];
    let entry = sign_entry(
        &w.ada.keys,
        state.next_entry(w.ada.id(), 1_700_000_202, rotate(&state)),
    );
    entries.push(Blob(entry.to_bytes().to_vec()));
    let resp = w
        .ada
        .post(
            &format!("/vaults/{}/rotations/{rotation}/commit", w.vault),
            &CommitRotationRequest {
                escrow: None,
                entries,
                grants: grants[..2].to_vec(),
            },
        )
        .await;
    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
    let members = w.ada.members(w.vault).await;
    assert!(!members.rotation_due);
    assert!(members.members.iter().all(|m| m.user_id != dana.id()));
}

/// `Some(true)` for an accepted push, `Some(false)` for a forbidden one.
trait PushResultExt {
    fn is_ok_or_forbidden(&self) -> Option<bool>;
}
impl PushResultExt for PushResult {
    fn is_ok_or_forbidden(&self) -> Option<bool> {
        match self {
            PushResult::Ok { .. } => Some(true),
            PushResult::Forbidden { .. } => Some(false),
            _ => None,
        }
    }
}

#[tokio::test]
async fn a_directory_users_sign_in_applies_their_new_groups_at_once() {
    let w = world().await;
    let dana = w.directory_user("dana", true).await;
    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::All))
        .await;
    w.fulfil(&dana, Role::Viewer, Scope::All, &[1]).await;
    w.remove_from("halo-ops", "dana");
    // No sync: the sign-in itself re-reads her groups.
    let _again = w.directory_user("dana", false).await;
    let row = w.member(&w.ada, dana.id()).await;
    assert_eq!(row.removed_reason, Some(RemovedReason::Directory));
    assert!(w.ada.members(w.vault).await.rotation_due);
}

// ---- Narrowing (R5)

#[tokio::test]
async fn a_scope_that_narrows_departs_the_member_and_leaves_a_pending_grant() {
    let w = world().await;
    let dana = w.directory_user("dana", true).await;
    w.add_rule(w.rule(1, "halo-ops", Role::Editor, Scope::All))
        .await;
    w.add_rule(w.rule(2, "halo-users", Role::Viewer, Scope::None))
        .await;
    assert_eq!(
        w.fulfil(&dana, Role::Editor, Scope::All, &[1, 2])
            .await
            .status(),
        200
    );
    assert!(w.pending_users().await.is_empty());

    // Rule 1 goes: the result narrows from Editor/All to Viewer/None.
    let resp = w.remove_rule(1).await;
    assert_eq!(resp.status(), 200);
    let done: api::AppendLogResponse = resp.json().await.unwrap();
    assert!(done.rotation_due);
    let row = w.member(&w.ada, dana.id()).await;
    assert_eq!(row.removed_reason, Some(RemovedReason::Directory));
    let pending = w.pending(&w.ada).await;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].role, api::Role::Viewer);
    assert_eq!(pending[0].scope, api::Scope::None);
    assert_eq!(pending[0].rule_ids, [Uuid::from_u128(2)]);
    assert_eq!(dana.vaults().await.vaults.len(), 0);
}

#[tokio::test]
async fn a_role_that_narrows_alone_updates_the_grant_and_waits_for_a_change() {
    let w = world().await;
    let dana = w.directory_user("dana", true).await;
    w.add_rule(w.rule(1, "halo-ops", Role::Editor, Scope::All))
        .await;
    w.add_rule(w.rule(2, "halo-users", Role::Viewer, Scope::All))
        .await;
    assert_eq!(
        w.fulfil(&dana, Role::Editor, Scope::All, &[1, 2])
            .await
            .status(),
        200
    );
    assert_eq!(
        push(&dana, w.vault, rec("n1", "node"))
            .await
            .is_ok_or_forbidden(),
        Some(true)
    );

    let mut dana_stream = open_stream(&w.server, &dana.session).await;
    w.remove_from("halo-ops", "dana");
    let status = w.sync().await;
    assert_eq!(status.counts.removed, 0);
    assert_eq!(status.counts.pending, 1);

    // Not departed, no rotation: the role is simply the narrower one.
    let row = w.member(&w.ada, dana.id()).await;
    assert_eq!(row.role, api::Role::Viewer);
    assert_eq!(row.removed_reason, None);
    assert!(!w.ada.members(w.vault).await.rotation_due);
    assert_eq!(
        push(&dana, w.vault, rec("n2", "node"))
            .await
            .is_ok_or_forbidden(),
        Some(false),
        "a Viewer can't write nodes"
    );
    expect_event(&mut dana_stream, |e| {
        matches!(e, StreamEvent::MembersChanged { members_changed } if *members_changed == w.vault)
    })
    .await;
    // A pending change to Viewer/All via rule 2 awaits a Manager.
    let pending = w.pending(&w.ada).await;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].role, api::Role::Viewer);
    assert_eq!(pending[0].rule_ids, [Uuid::from_u128(2)]);
    // A second recompute neither repeats nor loses it.
    w.sync().await;
    assert_eq!(w.pending(&w.ada).await.len(), 1);
    assert_eq!(w.member(&w.ada, dana.id()).await.role, api::Role::Viewer);

    // The Manager's change makes the log agree and clears it.
    let mut body = Account::change_body(w.vault, dana.id(), Role::Viewer, Scope::All);
    if let EntryBody::Change { via_rules, .. } = &mut body {
        *via_rules = vec![Uuid::from_u128(2)];
    }
    w.ada.append_ok(w.vault, body, None).await;
    assert!(w.pending(&w.ada).await.is_empty());
    let row = w.member(&w.ada, dana.id()).await;
    assert_eq!(row.role, api::Role::Viewer);
    assert_eq!(row.via_rules, [Uuid::from_u128(2)]);
}

#[tokio::test]
async fn a_role_returning_to_the_logs_is_restored() {
    let w = world().await;
    let dana = w.directory_user("dana", true).await;
    w.add_rule(w.rule(1, "halo-ops", Role::Editor, Scope::All))
        .await;
    w.add_rule(w.rule(2, "halo-users", Role::Viewer, Scope::All))
        .await;
    w.fulfil(&dana, Role::Editor, Scope::All, &[1, 2]).await;
    let dn = w.dir.user("dana").unwrap().dn;
    w.dir.remove_member("halo-ops", &dn);
    w.sync().await;
    assert_eq!(w.member(&w.ada, dana.id()).await.role, api::Role::Viewer);
    w.dir.add_member("halo-ops", &dn);
    w.sync().await;
    assert_eq!(w.member(&w.ada, dana.id()).await.role, api::Role::Editor);
    assert!(w.pending(&w.ada).await.is_empty());
}

// ---- An administrator deletes a rule (R7)

#[tokio::test]
async fn an_admin_deleting_a_rule_stops_its_grants_and_cuts_off_its_members() {
    let w = world().await;
    let dana = w.directory_user("dana", true).await;
    let _eli = w.directory_user("eli", true).await;
    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::None))
        .await;
    assert_eq!(
        w.fulfil(&dana, Role::Viewer, Scope::None, &[1])
            .await
            .status(),
        200
    );
    assert_eq!(w.pending_users().await, ["eli"]);

    let mut stream = open_stream(&w.server, &w.ada.session).await;
    assert!(halo_server::rules::admin_delete_rule(
        &w.server.state,
        &halo_server::audit::AuditActor::system(),
        w.vault,
        Uuid::from_u128(1)
    )
    .await
    .unwrap());
    assert!(
        !halo_server::rules::admin_delete_rule(
            &w.server.state,
            &halo_server::audit::AuditActor::system(),
            w.vault,
            Uuid::from_u128(1)
        )
        .await
        .unwrap(),
        "already deleted"
    );
    let rules = w.rules(&w.ada).await.rules;
    assert!(rules[0].admin_removed);
    assert!(w.pending_users().await.is_empty());
    let row = w.member(&w.ada, dana.id()).await;
    assert_eq!(row.removed_reason, Some(RemovedReason::Directory));
    assert!(w.ada.members(w.vault).await.rotation_due);
    expect_event(&mut stream, |e| {
        matches!(e, StreamEvent::MembersChanged { members_changed } if *members_changed == w.vault)
    })
    .await;

    // The Manager's app signs the rule_remove; the row goes.
    assert_eq!(w.remove_rule(1).await.status(), 200);
    assert!(w.rules(&w.ada).await.rules.is_empty());
}

// ---- The group search

#[tokio::test]
async fn the_group_search_is_for_managers_and_needs_a_directory() {
    let w = world().await;
    let nobody = Account::new(&w.server, "nobody").await;
    expect_error(
        nobody.get("/directory/groups?q=halo").await,
        403,
        ErrorCode::Forbidden,
    )
    .await;

    let resp = w.ada.get("/directory/groups?q=halo").await;
    assert_eq!(resp.status(), 200);
    let found: api::GroupsResponse = resp.json().await.unwrap();
    let mut names: Vec<_> = found.groups.iter().map(|g| g.name.clone()).collect();
    names.sort();
    assert_eq!(names, ["halo-admins", "halo-ops", "halo-users"]);
    assert!(found.groups.iter().all(|g| g.dn.starts_with("cn=halo-")));

    // An empty prefix lists them all, at most 50.
    for n in 0..60 {
        w.dir.add_group(&format!("team-{n:02}"));
    }
    let all: api::GroupsResponse = w
        .ada
        .get("/directory/groups?q=")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(all.groups.len(), 50);
    let all: api::GroupsResponse = w.ada.get("/directory/groups").await.json().await.unwrap();
    assert_eq!(all.groups.len(), 50);

    // The directory down is a 503.
    w.ldap.set_unreachable(true);
    expect_error(
        w.ada.get("/directory/groups?q=halo").await,
        503,
        ErrorCode::DirectoryUnavailable,
    )
    .await;
}

#[tokio::test]
async fn the_group_search_without_a_directory_is_not_found() {
    let server = TestServer::start().await;
    let ada = Account::new(&server, "ada").await;
    let nobody = Account::new(&server, "nobody").await;
    ada.create_vault(&server, Uuid::new_v4()).await;
    expect_error(
        ada.get("/directory/groups?q=x").await,
        404,
        ErrorCode::NoDirectory,
    )
    .await;
    // Authorisation first: a non-Manager learns nothing about the directory.
    expect_error(
        nobody.get("/directory/groups?q=x").await,
        403,
        ErrorCode::Forbidden,
    )
    .await;
}

// ---- Manual removals stick

#[tokio::test]
async fn a_manual_removal_sticks_until_the_user_leaves_and_rejoins_the_group() {
    let w = world().await;
    let dana = w.directory_user("dana", true).await;
    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::None))
        .await;
    assert_eq!(
        w.fulfil(&dana, Role::Viewer, Scope::None, &[1])
            .await
            .status(),
        200
    );
    // The Manager removes her by hand while she is still in the group.
    w.ada
        .append_ok(w.vault, EntryBody::Remove { user: dana.id() }, None)
        .await;
    assert!(w.pending_users().await.is_empty());
    w.sync().await;
    assert!(w.pending_users().await.is_empty(), "still in the group");
    // Leaving the group lifts the exclusion; re-joining offers her again.
    w.remove_from("halo-ops", "dana");
    w.sync().await;
    assert!(w.pending_users().await.is_empty());
    let dn = w.dir.user("dana").unwrap().dn;
    w.dir.add_member("halo-ops", &dn);
    w.sync().await;
    assert_eq!(w.pending_users().await, ["dana"]);
}

#[tokio::test]
async fn leaving_by_yourself_sticks_the_same_way() {
    let w = world().await;
    let dana = w.directory_user("dana", true).await;
    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::None))
        .await;
    assert_eq!(
        w.fulfil(&dana, Role::Viewer, Scope::None, &[1])
            .await
            .status(),
        200
    );
    assert_eq!(dana.leave(w.vault).await.status(), 204);
    w.sync().await;
    assert!(w.pending_users().await.is_empty());
    w.remove_from("halo-ops", "dana");
    w.sync().await;
    let dn = w.dir.user("dana").unwrap().dn;
    w.dir.add_member("halo-ops", &dn);
    w.sync().await;
    assert_eq!(w.pending_users().await, ["dana"]);
}

#[tokio::test]
async fn adding_an_excluded_user_by_hand_lifts_the_exclusion() {
    let w = world().await;
    let dana = w.directory_user("dana", true).await;
    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::None))
        .await;
    w.fulfil(&dana, Role::Viewer, Scope::None, &[1]).await;
    w.ada
        .append_ok(w.vault, EntryBody::Remove { user: dana.id() }, None)
        .await;
    assert_eq!(excluded(&w).await, [dana.id()]);
    let body = w.ada.add_body(w.vault, &dana, Role::Editor, Scope::All);
    w.ada
        .append_ok(w.vault, body, Some(grant_keys(dana.id(), true, &[])))
        .await;
    assert!(excluded(&w).await.is_empty());
}

// ---- Fulfilments the server's rules don't support (403)

#[tokio::test]
async fn a_fulfilment_other_than_the_computed_result_is_refused_before_anything_is_written() {
    let w = world().await;
    let dana = w.directory_user("dana", true).await;
    let eli = w.directory_user("eli", false).await; // no key pair
    let fay = w.directory_user("fay", true).await; // not in halo-ops
    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::None))
        .await;
    w.add_rule(w.rule(2, "halo-users", Role::Editor, Scope::All))
        .await;
    let head = w.ada.state(w.vault).await.head_seq;
    // Dana's result is Editor/All; rule 1 alone is a valid entry but not hers.
    let resp = w.fulfil(&dana, Role::Viewer, Scope::None, &[1]).await;
    expect_error(resp, 403, ErrorCode::Forbidden).await;
    // A user without a key pair, and one outside the rule's group.
    let resp = w.fulfil(&eli, Role::Viewer, Scope::None, &[1]).await;
    expect_error(resp, 403, ErrorCode::Forbidden).await;
    let resp = w.fulfil(&fay, Role::Viewer, Scope::None, &[1]).await;
    expect_error(resp, 403, ErrorCode::Forbidden).await;
    // Nothing was written.
    assert_eq!(w.ada.state(w.vault).await.head_seq, head);
    assert_eq!(w.ada.members(w.vault).await.members.len(), 1);
    // The computed result goes through.
    let resp = w.fulfil(&dana, Role::Editor, Scope::All, &[1, 2]).await;
    assert_eq!(resp.status(), 200);
    // A change to anything else is refused too.
    let mut body = Account::change_body(w.vault, dana.id(), Role::Viewer, Scope::None);
    if let EntryBody::Change { via_rules, .. } = &mut body {
        *via_rules = vec![Uuid::from_u128(1)];
    }
    let resp = w.ada.append(w.vault, body, None).await;
    expect_error(resp, 403, ErrorCode::Forbidden).await;
}

// ---- Recomputes after a refresh re-check and a rotation

#[tokio::test]
async fn the_refresh_recheck_applies_new_groups() {
    let w = world().await;
    let dana = w.directory_user("dana", true).await;
    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::All))
        .await;
    w.fulfil(&dana, Role::Viewer, Scope::All, &[1]).await;
    let mut stream = open_stream(&w.server, &dana.session).await;
    w.remove_from("halo-ops", "dana");
    halo_server::directory_check::check_user(&w.server.state, dana.id())
        .await
        .unwrap();
    let row = w.member(&w.ada, dana.id()).await;
    assert_eq!(row.removed_reason, Some(RemovedReason::Directory));
    expect_event(
        &mut stream,
        |e| matches!(e, StreamEvent::VaultGone { vault_gone } if *vault_gone == w.vault),
    )
    .await;
}

#[tokio::test]
async fn a_rotation_removing_a_narrowed_member_keeps_her_pending_grant() {
    let w = world().await;
    let dana = w.directory_user("dana", true).await;
    w.add_rule(w.rule(1, "halo-ops", Role::Editor, Scope::All))
        .await;
    w.add_rule(w.rule(2, "halo-users", Role::Viewer, Scope::None))
        .await;
    w.fulfil(&dana, Role::Editor, Scope::All, &[1, 2]).await;
    w.remove_rule(1).await; // narrows: departed + pending Viewer/None
    assert_eq!(w.pending_users().await, ["dana"]);

    let rotation = w
        .ada
        .post(
            &format!("/vaults/{}/rotations", w.vault),
            &StartRotationRequest {
                new_key_id: 2,
                base_seq: w.ada.state(w.vault).await.head_seq,
            },
        )
        .await
        .json::<StartRotationResponse>()
        .await
        .unwrap()
        .rotation_id;
    let mut state = w.ada.state(w.vault).await;
    let remove = sign_entry(
        &w.ada.keys,
        state.next_entry(
            w.ada.id(),
            1_700_000_201,
            EntryBody::Remove { user: dana.id() },
        ),
    );
    state.apply(&remove).unwrap();
    let rotate = sign_entry(
        &w.ada.keys,
        state.next_entry(
            w.ada.id(),
            1_700_000_202,
            EntryBody::Rotate {
                key_id: state.key_id + 1,
                vk_commit: [21; 32],
                cak_key_id: state.cak_key_id + 1,
                cak_commit: [22; 32],
                members: Vec::new(),
            },
        ),
    );
    let resp = w
        .ada
        .post(
            &format!("/vaults/{}/rotations/{rotation}/commit", w.vault),
            &CommitRotationRequest {
                escrow: None,
                entries: vec![
                    Blob(remove.to_bytes().to_vec()),
                    Blob(rotate.to_bytes().to_vec()),
                ],
                grants: vec![grant_keys(w.ada.id(), true, &[])],
            },
        )
        .await;
    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
    // Cut off by the directory, not removed by hand: she is offered again.
    assert_eq!(w.pending_users().await, ["dana"]);
    let resp = w.fulfil(&dana, Role::Viewer, Scope::None, &[2]).await;
    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
    assert!(w.pending_users().await.is_empty());
}

async fn excluded(w: &World) -> Vec<Uuid> {
    let vault = w.vault;
    w.server
        .state
        .db()
        .run(move |conn| store::exclusions(conn, vault))
        .await
        .unwrap()
}

/// Starts a rotation and commits it removing `user` (a departed member),
/// leaving `keep` (all scope All) and `ada`.
async fn rotate_removing(w: &World, user: Uuid, keep: &[Uuid]) {
    let rotation = w
        .ada
        .post(
            &format!("/vaults/{}/rotations", w.vault),
            &StartRotationRequest {
                new_key_id: w.ada.members(w.vault).await.key_id + 1,
                base_seq: w.ada.state(w.vault).await.head_seq,
            },
        )
        .await
        .json::<StartRotationResponse>()
        .await
        .unwrap()
        .rotation_id;
    let mut state = w.ada.state(w.vault).await;
    let remove = sign_entry(
        &w.ada.keys,
        state.next_entry(w.ada.id(), 1_700_000_301, EntryBody::Remove { user }),
    );
    state.apply(&remove).unwrap();
    let rotate = sign_entry(
        &w.ada.keys,
        state.next_entry(
            w.ada.id(),
            1_700_000_302,
            EntryBody::Rotate {
                key_id: state.key_id + 1,
                vk_commit: [21; 32],
                cak_key_id: state.cak_key_id + 1,
                cak_commit: [22; 32],
                members: Vec::new(),
            },
        ),
    );
    let mut grants = vec![grant_keys(w.ada.id(), true, &[])];
    grants.extend(keep.iter().map(|u| grant_keys(*u, true, &[])));
    let resp = w
        .ada
        .post(
            &format!("/vaults/{}/rotations/{rotation}/commit", w.vault),
            &CommitRotationRequest {
                escrow: None,
                entries: vec![
                    Blob(remove.to_bytes().to_vec()),
                    Blob(rotate.to_bytes().to_vec()),
                ],
                grants,
            },
        )
        .await;
    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
}

#[tokio::test]
async fn an_admin_removal_sticks_like_a_managers() {
    let w = world().await;
    let dana = w.directory_user("dana", true).await;
    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::All))
        .await;
    assert_eq!(
        w.fulfil(&dana, Role::Viewer, Scope::All, &[1])
            .await
            .status(),
        200
    );
    halo_server::admin::remove_member(
        &w.server.state,
        &halo_server::audit::AuditActor::system(),
        w.vault,
        dana.id(),
    )
    .await
    .unwrap();
    assert!(w.pending_users().await.is_empty());
    rotate_removing(&w, dana.id(), &[]).await;
    w.sync().await;
    assert!(w.pending_users().await.is_empty(), "still in the group");
    w.remove_from("halo-ops", "dana");
    w.sync().await;
    let dn = w.dir.user("dana").unwrap().dn;
    w.dir.add_member("halo-ops", &dn);
    w.sync().await;
    assert_eq!(w.pending_users().await, ["dana"]);
}

#[tokio::test]
async fn deleting_a_vault_clears_its_exclusions() {
    let w = world().await;
    let dana = w.directory_user("dana", true).await;
    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::All))
        .await;
    w.fulfil(&dana, Role::Viewer, Scope::All, &[1]).await;
    w.ada
        .append_ok(w.vault, EntryBody::Remove { user: dana.id() }, None)
        .await;
    assert_eq!(excluded(&w).await, [dana.id()]);
    let (vault, now) = (w.vault, w.server.state.now());
    w.server
        .state
        .db()
        .run(move |conn| store::delete_vault(conn, vault, now))
        .await
        .unwrap();
    assert!(excluded(&w).await.is_empty());
}

#[tokio::test]
async fn an_admin_disabling_a_user_withdraws_their_pending_grant() {
    let w = world().await;
    let dana = w.directory_user("dana", true).await;
    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::All))
        .await;
    assert_eq!(w.pending_users().await, ["dana"]);
    let mut stream = open_stream(&w.server, &w.ada.session).await;
    halo_server::admin::set_disabled(
        &w.server.state,
        &halo_server::audit::AuditActor::system(),
        dana.id(),
        true,
    )
    .await
    .unwrap();
    assert!(w.pending_users().await.is_empty());
    halo_server::admin::set_disabled(
        &w.server.state,
        &halo_server::audit::AuditActor::system(),
        dana.id(),
        false,
    )
    .await
    .unwrap();
    assert_eq!(w.pending_users().await, ["dana"]);
    expect_event(&mut stream, |e| {
        matches!(e, StreamEvent::PendingGrants { pending_grants } if *pending_grants == w.vault)
    })
    .await;
    // Deleting the user clears it too.
    halo_server::admin::delete_user(
        &w.server.state,
        &halo_server::audit::AuditActor::system(),
        dana.id(),
        halo_server::admin::VaultDisposition::Keep,
    )
    .await
    .unwrap();
    assert!(w.pending_users().await.is_empty());
}

#[tokio::test]
async fn a_fulfilment_names_exactly_the_rules_the_user_matches() {
    let w = world().await;
    let dana = w.directory_user("dana", true).await;
    w.add_rule(w.rule(1, "halo-ops", Role::Viewer, Scope::None))
        .await;
    w.add_rule(w.rule(2, "halo-users", Role::Viewer, Scope::None))
        .await;
    // Rule 3's group isn't hers.
    w.add_rule(w.rule(3, "halo-admins", Role::Viewer, Scope::None))
        .await;
    for via in [&[1][..], &[1, 2, 3][..]] {
        let resp = w.fulfil(&dana, Role::Viewer, Scope::None, via).await;
        expect_error(resp, 403, ErrorCode::Forbidden).await;
    }
    let resp = w.fulfil(&dana, Role::Viewer, Scope::None, &[1, 2]).await;
    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
}
