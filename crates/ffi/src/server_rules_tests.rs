//! Group rules in the members screen, against the in-process server with
//! ada (Manager), bob and cy (see `server_members_tests::trio`).

use halo_core_store::VaultKeys;
use halo_core_vault::{derive_cak, VaultKey};
use halo_server::store;
use halo_vault_log::{replay, Role, Scope};
use uuid::Uuid;

use crate::server_members_tests::{add_credential, all, kind, selected, trio, Trio};
use crate::server_rotation_tests::log_kinds as kinds;
use crate::server_testing::eventually;
use crate::server_trust::test_vault;
use crate::server_trust_tests::{create_legacy_vault, sealed_vk_for};
use crate::server_vault::{META_SERVER_GRANT, META_SERVER_USER};
use crate::{CredentialScope, ErrorKind, MemberRole};

fn live_rules(t: &Trio) -> Vec<(Uuid, String, Role, Scope)> {
    // Reading the members verifies the log and refreshes the cached copy.
    t.m.list().unwrap();
    let vault = t.ada_core.header_vault_id().unwrap();
    let log = t.ada_core.stored_trust().unwrap().log;
    replay(vault, &log)
        .unwrap()
        .rules
        .values()
        .map(|r| (r.id, r.group_dn.clone(), r.role, r.scope.clone()))
        .collect()
}

fn cak_key_id(t: &Trio) -> u32 {
    t.m.list().unwrap();
    let vault = t.ada_core.header_vault_id().unwrap();
    let log = t.ada_core.stored_trust().unwrap().log;
    replay(vault, &log).unwrap().cak_key_id
}

fn add(t: &Trio, name: &str, role: MemberRole, scope: CredentialScope) -> String {
    t.m.add_rule(
        format!("cn={name},ou=groups,dc=x"),
        name.into(),
        role,
        scope,
    )
    .unwrap()
}

fn admin_delete(t: &Trio, rule: &str) {
    let vault = t.ada_core.header_vault_id().unwrap();
    let rule = Uuid::parse_str(rule).unwrap();
    let done = t.h.rt.block_on(
        t.h.server
            .state
            .db()
            .run(move |conn| store::admin_remove_rule(conn, vault, rule, 1_000)),
    );
    assert!(done.unwrap());
}

#[test]
fn rules_are_added_with_all_none_and_selected_scopes_and_listed() {
    let t = trio();
    assert!(t.m.rules().unwrap().is_empty());
    let eng = add(&t, "eng", MemberRole::Editor, all());
    let ops = add(&t, "Ops", MemberRole::Viewer, CredentialScope::None);
    let db = add(&t, "dba", MemberRole::Viewer, selected(&[&t.db, &t.root]));
    assert_eq!(live_rules(&t).len(), 3);

    let rules = t.m.rules().unwrap();
    let names: Vec<&str> = rules.iter().map(|r| r.group_name.as_str()).collect();
    assert_eq!(names, ["dba", "eng", "Ops"]);
    let by = |id: &String| rules.iter().find(|r| &r.rule_id == id).unwrap();
    assert_eq!(
        (by(&eng).role, &by(&eng).scope),
        (MemberRole::Editor, &CredentialScope::All)
    );
    assert_eq!(by(&ops).scope, CredentialScope::None);
    assert_eq!(by(&eng).group_dn, "cn=eng,ou=groups,dc=x");
    match &by(&db).scope {
        CredentialScope::Selected { credential_ids } => {
            let mut want = vec![t.db.clone(), t.root.clone()];
            want.sort();
            assert_eq!(credential_ids, &want);
        }
        other => panic!("{other:?}"),
    }
    assert!(rules
        .iter()
        .all(|r| r.matching_users == 0 && !r.removed_by_admin));
}

/// A slice 2 vault of ada's whose credentials key is derived (as in the
/// rotation tests); returns its members screen and core.
fn legacy_vault(
    t: &Trio,
) -> (
    std::sync::Arc<crate::VaultMembers>,
    std::sync::Arc<crate::HaloCore>,
    Uuid,
) {
    let ada = t.ada.user_id();
    let me = t.ada.keys_copy().unwrap();
    let (vault, vk) = (Uuid::new_v4(), VaultKey::generate());
    create_legacy_vault(&t.h, vault, ada, sealed_vk_for(&t.ada, vault, &vk));
    let registry = t.ada.registry().unwrap();
    let entry = registry
        .add_server_entry(vault, &t.h.server.url(), &t.ada.account_id(), "Legacy")
        .unwrap();
    let core = registry.core(entry.id.clone()).unwrap();
    let (_, cache) = test_vault(&me, ada, vault);
    let derived = VaultKeys::new(vk.clone(), 1).with_derived_cak(derive_cak(&vk, vault));
    core.create_server_vault(vault, derived, &cache, ada)
        .unwrap();
    add_credential(&core, "old login");
    core.set_meta(META_SERVER_GRANT, Some(&sealed_vk_for(&t.ada, vault, &vk)))
        .unwrap();
    core.set_meta(META_SERVER_USER, Some(ada.as_bytes()))
        .unwrap();
    core.set_meta(crate::server_trust::META_SERVER_LOG, None)
        .unwrap();
    core.set_meta(crate::server_trust::META_SERVER_CHECKPOINT, None)
        .unwrap();
    core.clone()
        .sync()
        .enable_server(&t.ada.sync_label())
        .unwrap();
    t.ada.attach(&entry.id, &core).unwrap();
    eventually("the credential reached the server", || {
        core.clone().sync().status().unwrap().pending == 0
    });
    core.lock();
    t.ada.unlock_vault(entry.id.clone()).unwrap();
    (t.ada.vault_members(entry.id).unwrap(), core, vault)
}

#[test]
fn a_none_or_selected_rule_rotates_a_derived_cak_first_and_an_all_rule_does_not() {
    let t = trio();
    let (m, core, vault) = legacy_vault(&t);
    m.add_rule("cn=eng".into(), "eng".into(), MemberRole::Editor, all())
        .unwrap();
    m.list().unwrap();
    assert_eq!(kinds(&core), ["genesis", "rule_add"]);

    let cred = m.credentials().unwrap()[0].id.clone();
    m.add_rule(
        "cn=ops".into(),
        "ops".into(),
        MemberRole::Viewer,
        selected(&[&cred]),
    )
    .unwrap();
    m.list().unwrap();
    assert_eq!(kinds(&core), ["genesis", "rule_add", "rotate", "rule_add"]);
    let state = replay(vault, &core.stored_trust().unwrap().log).unwrap();
    assert_eq!((state.key_id, state.cak_key_id), (2, 2));
    assert_eq!(state.rules.len(), 2);
    assert_eq!(m.rules().unwrap().len(), 2);
}

#[test]
fn a_manager_rule_or_bad_input_is_refused_before_anything_is_signed() {
    let t = trio();
    let go = |dn: &str, name: &str, role, scope| t.m.add_rule(dn.into(), name.into(), role, scope);
    let manager = go("cn=a,dc=x", "a", MemberRole::Manager, all()).unwrap_err();
    assert_eq!(manager.kind(), ErrorKind::Invalid);
    assert!(manager.to_string().contains("not Manager"));
    assert_eq!(
        kind(go("", "a", MemberRole::Viewer, all())),
        ErrorKind::Invalid
    );
    assert_eq!(
        kind(go(&"d".repeat(1025), "a", MemberRole::Viewer, all())),
        ErrorKind::Invalid
    );
    assert_eq!(
        kind(go("cn=a", &"n".repeat(257), MemberRole::Viewer, all())),
        ErrorKind::Invalid
    );
    // Credentials this vault doesn't have, or none at all.
    let ghost = Uuid::new_v4().to_string();
    assert_eq!(
        kind(go("cn=a", "a", MemberRole::Viewer, selected(&[&ghost]))),
        ErrorKind::Invalid
    );
    assert_eq!(
        kind(go("cn=a", "a", MemberRole::Viewer, selected(&[]))),
        ErrorKind::Invalid
    );
    assert!(live_rules(&t).is_empty());
    assert_eq!(cak_key_id(&t), 2);
    // The limits themselves are fine.
    go(
        &"d".repeat(1024),
        &"n".repeat(256),
        MemberRole::Viewer,
        all(),
    )
    .unwrap();
}

#[test]
fn only_a_manager_manages_rules_but_any_member_reads_them() {
    let t = trio();
    let id = add(&t, "eng", MemberRole::Editor, all());
    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
    let (entry, _core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    let bob_m = t.bob.vault_members(entry.id).unwrap();
    assert_eq!(bob_m.rules().unwrap().len(), 1);
    assert_eq!(
        kind(bob_m.add_rule("cn=x".into(), "x".into(), MemberRole::Viewer, all())),
        ErrorKind::NotAllowed
    );
    assert_eq!(kind(bob_m.remove_rule(id)), ErrorKind::NotAllowed);
    assert_eq!(live_rules(&t).len(), 1);
}

#[test]
fn a_rule_is_removed_and_removing_it_again_is_harmless() {
    let t = trio();
    let a = add(&t, "eng", MemberRole::Editor, all());
    let b = add(&t, "ops", MemberRole::Viewer, all());
    t.m.remove_rule(a.clone()).unwrap();
    let left = t.m.rules().unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].rule_id, b);
    let len = t.log_len();
    t.m.remove_rule(a).unwrap();
    assert_eq!(t.log_len(), len);
    assert_eq!(kind(t.m.remove_rule("nope".into())), ErrorKind::NotFound);
}

#[test]
fn the_server_reports_a_deleted_rule_and_the_search_needs_a_directory() {
    let t = trio();
    let id = add(&t, "eng", MemberRole::Editor, all());
    admin_delete(&t, &id);
    let rules = t.m.rules().unwrap();
    assert!(rules[0].removed_by_admin);
    // No directory is configured on this server.
    assert!(t.m.search_groups("e".into()).is_err());
}

#[test]
fn opening_the_vault_signs_the_removal_of_rules_an_admin_deleted() {
    let t = trio();
    let gone = add(&t, "eng", MemberRole::Editor, all());
    let kept = add(&t, "ops", MemberRole::Viewer, all());
    admin_delete(&t, &gone);
    assert_eq!(live_rules(&t).len(), 2);

    t.ada_core.lock();
    t.ada.unlock_vault(t.entry.id.clone()).unwrap();
    eventually("the rule_remove was signed", || live_rules(&t).len() == 1);
    assert_eq!(live_rules(&t)[0].0.to_string(), kept);
    let rules = t.m.rules().unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].rule_id, kept);

    // Nothing left to do: another open posts nothing.
    let len = t.log_len();
    assert!(t.m.sign_admin_removed_rules().is_empty());
    assert_eq!(t.log_len(), len);
}

#[test]
fn a_non_manager_never_signs_an_admin_removal() {
    let t = trio();
    let id = add(&t, "eng", MemberRole::Editor, all());
    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
    let (entry, _core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    admin_delete(&t, &id);
    let bob_m = t.bob.vault_members(entry.id).unwrap();
    assert!(bob_m.sign_admin_removed_rules().is_empty());
    assert_eq!(live_rules(&t).len(), 1);
    assert_eq!(t.m.sign_admin_removed_rules(), ["eng"]);
}

#[test]
fn members_list_the_groups_that_keep_them() {
    let t = trio();
    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
    assert!(t.member(&t.bob).unwrap().via_groups.is_empty());
    assert!(t.member(&t.ada).unwrap().via_groups.is_empty());
    // Rules show in a membership only once a fulfilling add or change cites
    // them, which is Task 4's job; the name lookup still covers removed rules.
    let id = add(&t, "eng", MemberRole::Editor, all());
    t.m.remove_rule(id.clone()).unwrap();
    t.m.list().unwrap();
    let log = t.ada_core.stored_trust().unwrap().log;
    let names = crate::server_rules::group_names(&log);
    let id = Uuid::parse_str(&id).unwrap();
    assert_eq!(names[&id], "eng");
    let other = Uuid::new_v4();
    assert_eq!(
        crate::server_rules::via_groups(&names, &[other, id, id]),
        ["eng"]
    );
}

#[test]
fn via_groups_deduplicates_exact_names_across_case_variants() {
    let ids = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    let names = ids
        .into_iter()
        .zip(["A", "a", "A"].map(String::from))
        .collect();
    assert_eq!(crate::server_rules::via_groups(&names, &ids), ["A", "a"]);
}

#[test]
fn managers_search_the_directory_for_groups() {
    use halo_ldap_testserver::{Directory, LdapTestServer, Profile, SERVICE_PASSWORD};
    use halo_server_ldap::{LdapSettings, Preset};

    let t = trio();
    let dir = Directory::seeded(Profile::ActiveDirectory);
    let ldap = t.h.rt.block_on(LdapTestServer::start(dir.clone())).unwrap();
    let mut s = LdapSettings::preset_defaults(Preset::ActiveDirectory);
    s.enabled = true;
    s.urls = vec![ldap.url()];
    s.allow_unencrypted = true;
    s.bind_dn = dir.service_dn();
    s.bind_password = SERVICE_PASSWORD.to_string();
    s.user_base = format!("ou=people,{}", dir.base_dn());
    s.group_base = format!("ou=groups,{}", dir.base_dn());
    t.h.rt.block_on(async {
        t.h.server
            .state
            .db()
            .run(move |conn| store::put_ldap_settings(conn, &s))
            .await
            .unwrap();
        t.h.server.state.reload_directory().await.unwrap();
    });

    let all_groups = t.m.search_groups("".into()).unwrap();
    assert!(!all_groups.is_empty());
    assert!(all_groups.iter().all(|g| g.dn.contains("ou=groups")));
    let first = &all_groups[0];
    let prefix: String = first.name.chars().take(2).collect();
    let found = t.m.search_groups(format!("  {prefix} ")).unwrap();
    assert!(found.iter().any(|g| g == first));
    assert!(t
        .m
        .search_groups("zzz-no-such-group".into())
        .unwrap()
        .is_empty());
    // A rule can be made from a result.
    t.m.add_rule(
        first.dn.clone(),
        first.name.clone(),
        MemberRole::Viewer,
        all(),
    )
    .unwrap();
    assert_eq!(t.m.rules().unwrap()[0].group_dn, first.dn);

    // Someone who manages no vault may not search.
    t.add(&t.bob, MemberRole::Editor, all()).unwrap();
    let (entry, _core) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    let bob_m = t.bob.vault_members(entry.id).unwrap();
    assert!(bob_m.search_groups("".into()).is_err());
}

#[test]
fn an_exact_duplicate_rule_is_refused_but_another_role_or_scope_is_not() {
    let t = trio();
    let dn = "CN=Eng, OU=Groups,DC=x";
    t.m.add_rule(dn.into(), "eng".into(), MemberRole::Editor, all())
        .unwrap();
    let dup =
        t.m.add_rule(
            "cn=eng,ou=groups,dc=x".into(),
            "Eng".into(),
            MemberRole::Editor,
            all(),
        )
        .unwrap_err();
    assert_eq!(dup.kind(), ErrorKind::Invalid);
    assert!(dup.to_string().contains("already has that rule"));
    t.m.add_rule(dn.into(), "eng".into(), MemberRole::Viewer, all())
        .unwrap();
    t.m.add_rule(
        dn.into(),
        "eng".into(),
        MemberRole::Editor,
        CredentialScope::None,
    )
    .unwrap();
    assert_eq!(t.m.rules().unwrap().len(), 3);
}

#[test]
fn an_empty_group_name_falls_back_to_the_first_rdn_value() {
    let t = trio();
    t.m.add_rule(
        "cn=Platform Eng,ou=groups,dc=x".into(),
        " ".into(),
        MemberRole::Viewer,
        all(),
    )
    .unwrap();
    t.m.add_rule(
        "ou=Ops\\,East,dc=x".into(),
        "".into(),
        MemberRole::Viewer,
        all(),
    )
    .unwrap();
    let names: Vec<String> =
        t.m.rules()
            .unwrap()
            .into_iter()
            .map(|r| r.group_name)
            .collect();
    assert_eq!(names, ["Ops\\,East", "Platform Eng"]);
}

#[test]
fn concurrent_unlocks_start_one_pass_and_the_manager_is_told() {
    let t = trio();
    let gone = add(&t, "eng", MemberRole::Editor, all());
    admin_delete(&t, &gone);
    let vault = t.ada_core.header_vault_id().unwrap();
    let held = crate::server_rules::claim_for_tests(vault);
    t.ada_core.lock();
    t.ada.unlock_vault(t.entry.id.clone()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(live_rules(&t).len(), 1, "a pass was already running");
    drop(held);
    t.ada_core.lock();
    t.ada.unlock_vault(t.entry.id.clone()).unwrap();
    eventually("the pass ran", || live_rules(&t).is_empty());
    eventually("the manager was told", || {
        !t.d_ada.listener.rules_removed.lock().unwrap().is_empty()
    });
    assert_eq!(
        t.d_ada.listener.rules_removed.lock().unwrap()[0],
        (t.entry.id.clone(), vec!["eng".to_string()])
    );
}
