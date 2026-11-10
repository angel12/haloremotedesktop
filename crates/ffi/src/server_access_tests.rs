//! Access and "Save for me" (shared-vault spec §2, §6.1, §7): what each role
//! and scope can do, saved sign-ins across devices and members, how connecting
//! picks a sign-in, and what happens to a change the server refuses.

use std::collections::BTreeMap;
use std::sync::Arc;

use halo_core_model::Credential;
use halo_core_store::{RepoError, VaultKeys, RTYPE_OVERLAY};
use halo_core_vault::{UserKeyPair, VaultKey};
use uuid::Uuid;

use crate::halo_core::Creds;
use crate::server_members_tests::{add_credential, all, kind, selected, trio, Trio};
use crate::server_testing::{eventually, Device};
use crate::server_trust::{test_vault, PinStore};
use crate::sync::RemoteRecord;
use crate::{
    CredChoice, CredentialInput, CredentialScope, ErrorKind, HaloCore, HaloError, MemberRole,
    Position, ProtocolTag, SecretInput, Target, VaultAccess,
};

pub(crate) fn form(user: &str) -> CredentialInput {
    CredentialInput {
        name: format!("{user}'s sign-in"),
        username: user.into(),
        domain: None,
        secret: SecretInput::Password {
            password: "pw".into(),
        },
    }
}

/// A Remote Desktop computer `name` (in `parent`), as `(host, endpoint)`.
pub(crate) fn rdp_host(core: &HaloCore, parent: Option<String>, name: &str) -> (String, Uuid) {
    let host = core
        .create_host(
            parent,
            name.into(),
            "10.0.0.1".into(),
            vec![ProtocolTag::Rdp],
            Position::End,
        )
        .unwrap();
    (host.clone(), endpoint_of(core, &host))
}

fn endpoint_of(core: &HaloCore, host: &str) -> Uuid {
    let host = Uuid::parse_str(host).unwrap();
    core.read(|tree, _| {
        Ok(*tree
            .get(host)
            .unwrap()
            .as_host()
            .unwrap()
            .endpoints
            .keys()
            .next()
            .unwrap())
    })
    .unwrap()
}

/// The user name connecting to the computer would sign in with, as the core
/// resolves it; `None` when it would prompt.
pub(crate) fn sign_in_user(core: &HaloCore, host: &str, endpoint: Uuid) -> Option<String> {
    let host = Uuid::parse_str(host).unwrap();
    core.read(|tree, creds| crate::rdp::resolve_rdp(tree, creds, host, endpoint, false))
        .unwrap()
        .credential
        .map(|c| c.username)
}

fn use_credential(core: &HaloCore, target: Target, credential: &str) {
    core.set_credential(
        target,
        CredChoice::Saved {
            id: credential.into(),
        },
    )
    .unwrap();
}

fn node_target(id: &str) -> Target {
    Target::Node { id: id.into() }
}

pub(crate) fn wait_for_node(core: &HaloCore, id: &str) {
    eventually("the computer arrived", || core.node(id.into()).is_ok());
}

pub(crate) fn saved(core: &HaloCore) -> Vec<(String, String)> {
    core.saved_sign_ins()
        .unwrap()
        .into_iter()
        .map(|s| (s.host_name, s.username))
        .collect()
}

pub(crate) fn pushed(core: &Arc<HaloCore>) {
    let sync = core.clone().sync();
    eventually("the changes were sent", || {
        sync.pending_changes(10).unwrap().is_empty()
    });
}

fn overlay_rows(core: &HaloCore) -> usize {
    core.with_vault_store(|store| Ok(store.list_by_type(RTYPE_OVERLAY).unwrap().len()))
        .unwrap()
        .unwrap()
}

fn access(role: MemberRole, scope: CredentialScope, edit: bool, create: bool) -> VaultAccess {
    VaultAccess {
        can_manage: role == MemberRole::Manager,
        role,
        scope,
        can_edit: edit,
        can_create_credentials: create,
    }
}

#[test]
fn access_follows_each_role_and_scope_and_a_plain_vault_has_none() {
    let plain = tempfile::tempdir().unwrap();
    let core =
        HaloCore::open_with_kdf(plain.path(), halo_core_vault::KdfParams::INSECURE_FOR_TESTS)
            .unwrap();
    core.create_vault("pw".into()).unwrap();
    assert_eq!(core.access(), None);
    assert_eq!(
        kind(core.save_for_me(Uuid::new_v4().to_string(), form("x"))),
        ErrorKind::Invalid
    );

    let t = trio();
    assert_eq!(
        t.ada_core.access(),
        Some(access(
            MemberRole::Manager,
            CredentialScope::All,
            true,
            true
        ))
    );
    t.add(&t.bob, MemberRole::Viewer, CredentialScope::None)
        .unwrap();
    t.add(&t.cy, MemberRole::Editor, selected(&[&t.root]))
        .unwrap();
    let (_, bob) = t.attach(&t.bob, &t.d_bob, &[]);
    let (_, cy) = t.attach(&t.cy, &t.d_cy, &["root login"]);
    assert_eq!(
        bob.access(),
        Some(access(
            MemberRole::Viewer,
            CredentialScope::None,
            false,
            false
        ))
    );
    assert_eq!(
        cy.access(),
        Some(access(
            MemberRole::Editor,
            selected(&[&t.root]),
            true,
            false
        ))
    );
    // A Viewer with every credential can't create one; an Editor with every
    // credential can. The devices follow the changes by themselves.
    t.m.change(Trio::id(&t.bob), MemberRole::Viewer, all())
        .unwrap();
    t.m.change(Trio::id(&t.cy), MemberRole::Editor, all())
        .unwrap();
    eventually("cy follows to scope All", || {
        cy.access() == Some(access(MemberRole::Editor, all(), true, true))
    });
    eventually("bob follows to scope All", || {
        bob.access() == Some(access(MemberRole::Viewer, all(), false, false))
    });
    // Offline, even locked: the cached log answers.
    bob.lock();
    assert_eq!(bob.access().unwrap().role, MemberRole::Viewer);
}

#[test]
fn a_member_without_the_credential_key_cannot_create_credentials() {
    let t = trio();
    t.add(&t.bob, MemberRole::Editor, CredentialScope::None)
        .unwrap();
    t.add(&t.cy, MemberRole::Editor, selected(&[&t.root]))
        .unwrap();
    let (_, bob) = t.attach(&t.bob, &t.d_bob, &[]);
    let (_, cy) = t.attach(&t.cy, &t.d_cy, &["root login"]);
    for core in [&bob, &cy] {
        let refused = core
            .create_credential(form("new"))
            .expect_err("no credential key");
        assert_eq!(refused.kind(), ErrorKind::NotAllowed);
    }
    assert_eq!(
        HaloError::from_repo(RepoError::NeedsAllCredentials).kind(),
        ErrorKind::NotAllowed
    );
    assert_eq!(
        HaloError::from_repo(RepoError::NoPersonalKey).kind(),
        ErrorKind::NotAllowed
    );
    // Editing a computer is still fine.
    assert!(bob
        .create_folder(None, "Mine".into(), Position::End)
        .is_ok());
}

#[test]
fn connecting_picks_the_own_credential_then_an_inherited_one_then_the_saved_sign_in() {
    let t = trio();
    let ada = &t.ada_core;
    let folder = ada
        .create_folder(None, "Prod".into(), Position::End)
        .unwrap();
    let (own, own_ep) = rdp_host(ada, None, "own");
    let (inherits, inherits_ep) = rdp_host(ada, Some(folder.clone()), "inherits");
    let (none, none_ep) = rdp_host(ada, None, "none");
    use_credential(ada, node_target(&own), &t.root);
    use_credential(ada, node_target(&folder), &t.db);
    // Nothing yet: the prompt (no credential).
    assert_eq!(sign_in_user(ada, &none, none_ep), None);
    assert_eq!(sign_in_user(ada, &own, own_ep).as_deref(), Some("root"));
    assert_eq!(
        sign_in_user(ada, &inherits, inherits_ep).as_deref(),
        Some("root")
    );

    // A saved sign-in fills in only where nothing else resolves.
    for host in [&own, &inherits, &none] {
        ada.save_for_me(host.clone(), form("ada-saved")).unwrap();
    }
    assert_eq!(sign_in_user(ada, &own, own_ep).as_deref(), Some("root"));
    assert_eq!(
        sign_in_user(ada, &inherits, inherits_ep).as_deref(),
        Some("root"),
        "an inherited credential also beats the saved sign-in"
    );
    assert_eq!(
        sign_in_user(ada, &none, none_ep).as_deref(),
        Some("ada-saved")
    );
    pushed(ada);

    // Bob can't read the shared credentials: for him the saved sign-in is the
    // only one, and without one he is asked, not given an error.
    t.add(&t.bob, MemberRole::Viewer, CredentialScope::None)
        .unwrap();
    let (_, bob) = t.attach(&t.bob, &t.d_bob, &[]);
    wait_for_node(&bob, &inherits);
    wait_for_node(&bob, &own);
    assert_eq!(sign_in_user(&bob, &own, own_ep), None);
    assert_eq!(sign_in_user(&bob, &inherits, inherits_ep), None);
    bob.save_for_me(own.clone(), form("bob-saved")).unwrap();
    assert_eq!(
        sign_in_user(&bob, &own, own_ep).as_deref(),
        Some("bob-saved")
    );
    assert_eq!(sign_in_user(&bob, &inherits, inherits_ep), None);
    // The other member's saved sign-ins don't show.
    assert_eq!(saved(&bob), [("own".to_owned(), "bob-saved".to_owned())]);
}

/// Sign-ins are tried in order even when a shared credential is served but
/// this device holds no key for it (a row it can't decrypt is just absent).
#[test]
fn an_unreadable_shared_credential_falls_through_to_the_saved_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let core = HaloCore::open_with_kdf(dir.path(), halo_core_vault::KdfParams::INSECURE_FOR_TESTS)
        .unwrap();
    let (me, user, vault) = (UserKeyPair::generate(), Uuid::new_v4(), Uuid::new_v4());
    let (keys, cache) = test_vault(&me, user, vault);
    let pk = VaultKey::generate();
    core.create_server_vault(vault, keys.clone().with_pk(pk.clone()), &cache, user)
        .unwrap();
    let credential = add_credential(&core, "shared");
    let (host, endpoint) = rdp_host(&core, None, "pc");
    use_credential(&core, node_target(&host), &credential);
    core.save_for_me(host.clone(), form("mine")).unwrap();
    assert_eq!(
        sign_in_user(&core, &host, endpoint).as_deref(),
        Some("root")
    );

    // The same vault on a device that holds the vault key but not the
    // credential access key.
    core.lock();
    let header = core.locked_header().unwrap();
    let narrowed = VaultKeys::new(keys.vk.clone(), keys.key_id).with_pk(pk);
    core.install_with(&header, move |_| narrowed, true).unwrap();
    assert_eq!(core.status().unwrap().unreadable, 1);
    assert!(core.credentials().unwrap().is_empty());
    assert_eq!(
        sign_in_user(&core, &host, endpoint).as_deref(),
        Some("mine")
    );

    // Without the Personal Key either, it is the prompt.
    core.lock();
    let header = core.locked_header().unwrap();
    let bare = VaultKeys::new(keys.vk, keys.key_id);
    core.install_with(&header, move |_| bare, true).unwrap();
    assert_eq!(sign_in_user(&core, &host, endpoint), None);
    assert!(core.saved_sign_ins().unwrap().is_empty());
}

#[test]
fn saved_sign_ins_are_listed_replaced_and_deleted() {
    let t = trio();
    let core = &t.ada_core;
    let (zed, _) = rdp_host(core, None, "Zed");
    let (alpha, _) = rdp_host(core, None, "alpha");
    let folder = core
        .create_folder(None, "Dir".into(), Position::End)
        .unwrap();
    assert!(core.saved_sign_ins().unwrap().is_empty());

    core.save_for_me(zed.clone(), form("one")).unwrap();
    core.save_for_me(alpha.clone(), form("two")).unwrap();
    core.save_for_me(zed.clone(), form("three")).unwrap();
    assert_eq!(
        saved(core),
        [
            ("alpha".to_owned(), "two".to_owned()),
            ("Zed".to_owned(), "three".to_owned())
        ],
        "sorted by name; saving again replaces"
    );
    assert_eq!(overlay_rows(core), 2);
    assert_eq!(
        kind(core.save_for_me(folder, form("x"))),
        ErrorKind::NotFound
    );
    assert_eq!(
        kind(core.save_for_me(Uuid::new_v4().to_string(), form("x"))),
        ErrorKind::NotFound
    );
    assert_eq!(
        kind(core.save_for_me("nope".into(), form("x"))),
        ErrorKind::Invalid
    );

    core.delete_saved_sign_in(zed.clone()).unwrap();
    core.delete_saved_sign_in(zed).unwrap();
    assert_eq!(saved(core), [("alpha".to_owned(), "two".to_owned())]);
    // A computer in the Trash keeps its entry, which can still be deleted;
    // a removed one reads as such.
    core.trash_nodes(vec![alpha.clone()]).unwrap();
    assert_eq!(core.saved_sign_ins().unwrap().len(), 1);
    core.delete_saved_sign_in(alpha).unwrap();
    assert!(core.saved_sign_ins().unwrap().is_empty());
}

#[test]
fn two_members_saving_for_the_same_computer_do_not_collide_or_see_each_other() {
    let t = trio();
    let (host, endpoint) = rdp_host(&t.ada_core, None, "shared host");
    t.add(&t.bob, MemberRole::Viewer, CredentialScope::None)
        .unwrap();
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    let (_, bob) = t.attach(&t.bob, &t.d_bob, &[]);
    let (_, cy) = t.attach(&t.cy, &t.d_cy, &["db login", "root login"]);
    wait_for_node(&bob, &host);
    wait_for_node(&cy, &host);

    t.ada_core
        .save_for_me(host.clone(), form("ada-saved"))
        .unwrap();
    bob.save_for_me(host.clone(), form("bob-saved")).unwrap();
    pushed(&t.ada_core);
    pushed(&bob);
    // Everyone still reads their own, and only theirs.
    assert_eq!(
        sign_in_user(&t.ada_core, &host, endpoint).as_deref(),
        Some("ada-saved")
    );
    assert_eq!(
        sign_in_user(&bob, &host, endpoint).as_deref(),
        Some("bob-saved")
    );
    // The overlay ids are random per member, never the computer's id.
    let ids = |core: &HaloCore| -> Vec<Uuid> {
        core.with_vault_store(|store| {
            Ok(store
                .list_by_type(RTYPE_OVERLAY)
                .unwrap()
                .into_iter()
                .map(|r| r.id)
                .collect())
        })
        .unwrap()
        .unwrap()
    };
    let (ada_ids, bob_ids) = (ids(&t.ada_core), ids(&bob));
    assert_eq!((ada_ids.len(), bob_ids.len()), (1, 1));
    assert_ne!(ada_ids, bob_ids);
    assert_ne!(ada_ids[0].to_string(), host);
    assert_ne!(bob_ids[0].to_string(), host);

    // Cy gets everything the server will give him, and no overlay.
    // Two poll intervals: cy has pulled what the server will give him.
    std::thread::sleep(std::time::Duration::from_millis(700));
    assert_eq!(overlay_rows(&cy), 0);
    assert!(cy.saved_sign_ins().unwrap().is_empty());
    assert_eq!(sign_in_user(&cy, &host, endpoint), None);

    // Were a server to serve ada's overlay to bob anyway, it opens to nothing:
    // it is sealed under a key bob doesn't hold.
    let row = t
        .ada_core
        .with_vault_store(|store| Ok(store.get(ada_ids[0]).unwrap().unwrap()))
        .unwrap()
        .unwrap();
    bob.clone()
        .sync()
        .apply_remote(vec![RemoteRecord {
            id: row.id.to_string(),
            record_type: RTYPE_OVERLAY.into(),
            schema: row.schema,
            version: vec![0; 8],
            envelope: row.envelope,
        }])
        .unwrap();
    assert_eq!(
        saved(&bob),
        [("shared host".to_owned(), "bob-saved".to_owned())]
    );
    assert_eq!(
        sign_in_user(&bob, &host, endpoint).as_deref(),
        Some("bob-saved")
    );
}

/// Every device of one person derives the same Personal Key when it opens the
/// vault, with no server round trip for it, so the saved sign-ins travel.
#[test]
fn saved_sign_ins_cross_devices_and_the_personal_key_is_derived() {
    let t = trio();
    let (host, endpoint) = rdp_host(&t.ada_core, None, "pc");
    let vault = t.ada_core.header_vault_id().unwrap();
    let derived = |account: &crate::ServerAccount| {
        account
            .keys_copy()
            .unwrap()
            .personal_key(vault, account.user_id())
    };
    let other = Device::new("Ada's iPhone");
    let ada2 = t.h.sign_in_as(&t.h.user, &other).account;
    ada2.unlock_key_pair("pw".into()).unwrap();
    let entry = ada2.attach_vault(t.entry.id.clone()).unwrap();
    let second = other.registry.core(entry.id).unwrap();
    wait_for_node(&second, &host);
    // Both hold it before anything was saved, and it is the derived one.
    let first_pk = t.ada_core.server_keys().unwrap().pk.unwrap();
    assert_eq!(first_pk.as_bytes(), derived(&t.ada).as_bytes());
    assert_eq!(
        second.server_keys().unwrap().pk.unwrap().as_bytes(),
        first_pk.as_bytes()
    );

    t.ada_core
        .save_for_me(host.clone(), form("ada-saved"))
        .unwrap();
    pushed(&t.ada_core);
    eventually("the second device reads the saved sign-in", || {
        sign_in_user(&second, &host, endpoint).as_deref() == Some("ada-saved")
    });

    // A third device gets the same key and reads it too.
    let third = Device::new("Ada's iPad");
    let ada3 = t.h.sign_in_as(&t.h.user, &third).account;
    ada3.unlock_key_pair("pw".into()).unwrap();
    let entry = ada3.attach_vault(t.entry.id.clone()).unwrap();
    let core3 = third.registry.core(entry.id).unwrap();
    wait_for_node(&core3, &host);
    assert_eq!(
        core3.server_keys().unwrap().pk.unwrap().as_bytes(),
        first_pk.as_bytes()
    );
    eventually("the third device reads it", || {
        sign_in_user(&core3, &host, endpoint).as_deref() == Some("ada-saved")
    });
    // A locked device reopens from its cache with the key (derived again).
    core3.lock();
    let me = ada3.keys_copy().unwrap();
    let pins: PinStore = ada3.pins().unwrap();
    core3.unlock_with_grant(&me, &pins).unwrap();
    assert_eq!(
        core3.server_keys().unwrap().pk.unwrap().as_bytes(),
        first_pk.as_bytes()
    );
    assert_eq!(saved(&core3), [("pc".to_owned(), "ada-saved".to_owned())]);
    core3.save_for_me(host.clone(), form("ada-ipad")).unwrap();
    assert_eq!(saved(&core3), [("pc".to_owned(), "ada-ipad".to_owned())]);
    pushed(&core3);
    eventually("the others get the replacement", || {
        saved(&t.ada_core) == [("pc".to_owned(), "ada-ipad".to_owned())]
    });
}

/// The Personal Key is derived from the key pair, so Save for me needs no
/// server: with the server gone, a vault opened from its cache still saves.
/// Another member's key differs.
#[test]
fn save_for_me_works_offline_and_each_member_has_their_own_key() {
    let t = trio();
    let (host, endpoint) = rdp_host(&t.ada_core, None, "pc");
    let vault = t.ada_core.header_vault_id().unwrap();
    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
    let (_, bob) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    assert_ne!(
        bob.server_keys().unwrap().pk.unwrap().as_bytes(),
        t.ada_core.server_keys().unwrap().pk.unwrap().as_bytes()
    );

    // Offline from the cache, even after a lock.
    t.ada_core.lock();
    let crate::server_testing::Harness { server, rt, .. } = t.h;
    rt.block_on(server.stop());
    let me = t.ada.keys_copy().unwrap();
    t.ada_core
        .unlock_with_grant(&me, &t.ada.pins().unwrap())
        .unwrap();
    assert_eq!(
        t.ada_core.server_keys().unwrap().pk.unwrap().as_bytes(),
        me.personal_key(vault, t.ada.user_id()).as_bytes()
    );
    t.ada_core
        .save_for_me(host.clone(), form("offline"))
        .unwrap();
    assert_eq!(
        saved(&t.ada_core),
        [("pc".to_owned(), "offline".to_owned())]
    );
    assert_eq!(
        sign_in_user(&t.ada_core, &host, endpoint).as_deref(),
        Some("offline")
    );
}

#[test]
fn a_change_the_server_refuses_is_reverted_and_reported() {
    let t = trio();
    let folder = t
        .ada_core
        .create_folder(None, "Prod".into(), Position::End)
        .unwrap();
    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
    let (entry, bob) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    wait_for_node(&bob, &folder);
    let seen = |what: &str| {
        t.d_bob
            .listener
            .forbidden
            .lock()
            .unwrap()
            .iter()
            .any(|(e, id)| *e == entry.id && id == what)
    };

    // A Viewer's edit of a record the server holds goes back to the server's copy...
    bob.rename(folder.clone(), "Hacked".into()).unwrap();
    eventually("the rename was refused and reported", || seen(&folder));
    eventually("the server's name came back", || {
        bob.node(folder.clone()).is_ok_and(|n| n.name == "Prod")
    });
    // ...and a record the server never had is dropped.
    let mine = bob
        .create_folder(None, "Mine".into(), Position::End)
        .unwrap();
    eventually("the new folder was refused and reported", || seen(&mine));
    assert_eq!(kind(bob.node(mine)), ErrorKind::NotFound);
    // Nothing is left to send, and what ada has is untouched.
    pushed(&bob);
    assert_eq!(t.ada_core.node(folder).unwrap().name, "Prod");
}

#[test]
fn a_viewer_leaves_old_trash_alone_on_unlock() {
    let t = trio();
    let folder = t
        .ada_core
        .create_folder(None, "Old".into(), Position::End)
        .unwrap();
    // Ada trashed it more than 30 days ago.
    let id = Uuid::parse_str(&folder).unwrap();
    t.ada_core
        .write(move |repo, tree, _, now| {
            crate::tree::update_node(repo, tree, id, now, |n| {
                n.deleted_at = Some(now - 31 * 24 * 60 * 60 * 1000);
                Ok(())
            })?;
            Ok((
                (),
                crate::halo_core::ChangeSet {
                    nodes: vec![id.to_string()],
                    structure: true,
                    ..Default::default()
                },
            ))
        })
        .unwrap();
    pushed(&t.ada_core);
    t.add(&t.bob, MemberRole::Viewer, all()).unwrap();
    let (entry, bob) = t.attach(&t.bob, &t.d_bob, &["db login", "root login"]);
    let in_trash = |core: &HaloCore| core.trash().unwrap().iter().any(|n| n.id == folder);
    eventually("bob has it in the Trash", || in_trash(&bob));

    // Bob unlocks again: his device doesn't purge what the server won't let
    // him delete, so nothing is sent or refused.
    bob.lock();
    t.bob.unlock_vault(entry.id).unwrap();
    assert!(in_trash(&bob));
    assert!(bob.clone().sync().pending_changes(10).unwrap().is_empty());
    assert!(t.d_bob.listener.forbidden.lock().unwrap().is_empty());
    assert_eq!(bob.access().map(|a| a.can_manage), Some(false));
    assert_eq!(t.ada_core.access().map(|a| a.can_manage), Some(true));
}

#[test]
fn a_plain_credential_map_has_no_saved_sign_ins() {
    let map: BTreeMap<Uuid, Credential> = BTreeMap::new();
    assert!(Creds::of(&map).overlay(Uuid::new_v4()).is_none());
}

#[test]
fn a_viewer_store_leaves_old_format_credentials_for_a_member_who_can_write() {
    use halo_core_model::{CredentialSecret, SecretText};
    use halo_core_store::{Repository, Store};

    let me = UserKeyPair::generate();
    let (ada, vault) = (Uuid::new_v4(), Uuid::new_v4());
    let (keys, cache) = test_vault(&me, ada, vault);
    let mut log = cache.log.clone();
    log.push(crate::server_trust_tests::signed_add(
        &me, ada, &log, vault, 21,
    ));
    let viewer = Uuid::from_u128(21);
    // The store of `user`'s device, with one credential in the old format.
    let store_of = |user: Uuid| {
        let mut old = Repository::new_verified(
            Store::open_in_memory().unwrap(),
            keys.vk.clone(),
            keys.key_id,
        );
        old.save_credential(
            &Credential {
                id: Uuid::new_v4(),
                name: "old".into(),
                username: "root".into(),
                domain: None,
                secret: CredentialSecret::Password {
                    password: SecretText::new("pw"),
                },
            },
            1,
        )
        .unwrap();
        let mut store = old.into_store();
        store
            .meta_set(crate::server_vault::META_SERVER_USER, user.as_bytes())
            .unwrap();
        store
            .meta_set(
                crate::server_trust::META_SERVER_LOG,
                &crate::server_trust::encode_log(&log),
            )
            .unwrap();
        Repository::with_keys(store, keys.clone(), true)
    };
    let mut repo = store_of(viewer);
    assert!(crate::server_access::read_only(repo.store()));
    assert_eq!(
        crate::halo_core::migrate_credentials_best_effort(&mut repo, 2),
        0
    );
    let mut repo = store_of(ada);
    assert!(!crate::server_access::read_only(repo.store()));
    assert_eq!(
        crate::halo_core::migrate_credentials_best_effort(&mut repo, 2),
        1
    );
}
