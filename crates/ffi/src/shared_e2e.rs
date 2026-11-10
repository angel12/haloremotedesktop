//! The shared-vault story end to end, as the app lives it: three people
//! (ada the Manager, bob an Editor limited to one credential, cy a Viewer
//! with no credentials) and one extra device, all through the public FFI
//! objects against the in-process server, with rotations running by
//! themselves (shared-vault spec §2, §6, §9).

use crate::server_access_tests::{form, pushed, rdp_host, saved, sign_in_user, wait_for_node};
use crate::server_members_tests::{add_credential, credential_names, kind, selected};
use crate::server_rotation_tests::{
    folder, key_id_on_server, live_records, node_name, readable_with, rotating_trio,
    server_records, wait_rotated,
};
use crate::server_testing::{eventually, Device};
use crate::{
    CredentialScope, CredentialUpdate, ErrorKind, HaloCore, KeyTrust, MemberRole, VaultState,
};

fn username_of(core: &HaloCore, credential: &str) -> String {
    core.credentials()
        .unwrap()
        .into_iter()
        .find(|c| c.id == credential)
        .map(|c| c.username)
        .unwrap_or_default()
}

fn rename_credential(core: &HaloCore, id: &str, username: &str) {
    core.update_credential(
        id.to_owned(),
        CredentialUpdate {
            name: None,
            username: Some(username.into()),
            domain: None,
            clear_domain: false,
            secret: None,
            kind: None,
        },
    )
    .unwrap();
}

#[test]
fn three_people_share_a_vault_and_a_removal_rotates_it() {
    let t = rotating_trio();

    // Ada's vault: a folder, two computers, and a sign-in for the first.
    let prod = folder(&t.ada_core, "Prod");
    let (web, web_ep) = rdp_host(&t.ada_core, Some(prod.clone()), "web01");
    let (db, _) = rdp_host(&t.ada_core, Some(prod.clone()), "db01");
    t.ada_core
        .set_credential(
            crate::Target::Node { id: web.clone() },
            crate::CredChoice::Saved { id: t.root.clone() },
        )
        .unwrap();
    pushed(&t.ada_core);

    // She looks bob and cy up (that pins their keys, with a warning until
    // she compares fingerprints), then adds them.
    let found = t.m.search_users("b".into()).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].username, "bob");
    assert_eq!(found[0].trust, KeyTrust::New);
    t.add(&t.bob, MemberRole::Editor, selected(&[&t.root]))
        .unwrap();
    t.add(&t.cy, MemberRole::Viewer, CredentialScope::None)
        .unwrap();
    assert_eq!(t.info().members.len(), 3);

    // Each signs in, attaches, and sees what their scope allows: bob the one
    // credential, cy none; both the whole tree.
    let (bob_entry, bob) = t.attach(&t.bob, &t.d_bob, &["root login"]);
    let (cy_entry, cy) = t.attach(&t.cy, &t.d_cy, &[]);
    for core in [&bob, &cy] {
        wait_for_node(core, &web);
        wait_for_node(core, &db);
        assert_eq!(core.state(), VaultState::Unlocked);
    }
    let bob_access = bob.access().unwrap();
    assert_eq!(bob_access.role, MemberRole::Editor);
    assert!(bob_access.can_edit && !bob_access.can_create_credentials);
    let cy_access = cy.access().unwrap();
    assert_eq!(cy_access.role, MemberRole::Viewer);
    assert!(!cy_access.can_edit && !cy_access.can_create_credentials);
    assert_eq!(sign_in_user(&bob, &web, web_ep).as_deref(), Some("root"));
    assert_eq!(sign_in_user(&cy, &web, web_ep), None);

    // Ada's second device joins now and goes offline before the removal.
    let phone = Device::new("Ada's iPhone");
    let signed = t.h.sign_in_as(&t.h.user, &phone);
    let (token, ada2) = (signed.refresh_token, signed.account);
    ada2.unlock_key_pair("pw".into()).unwrap();
    let phone_entry = ada2.attach_vault(t.entry.id.clone()).unwrap();
    let phone_core = phone.registry.core(phone_entry.id).unwrap();
    eventually("the phone has everything", || {
        credential_names(&phone_core) == ["db login", "root login"]
    });
    let private = ada2.keys_copy().unwrap().private_bytes().to_vec();
    ada2.sign_out_locally_for_tests();

    // Cy can't use the shared sign-in but saves one of their own, which only
    // cy ever sees.
    cy.save_for_me(web.clone(), form("cy-saved")).unwrap();
    assert_eq!(sign_in_user(&cy, &web, web_ep).as_deref(), Some("cy-saved"));
    pushed(&cy);
    assert_eq!(saved(&cy), [("web01".to_owned(), "cy-saved".to_owned())]);
    assert!(saved(&bob).is_empty());
    assert!(saved(&t.ada_core).is_empty());
    assert_eq!(sign_in_user(&bob, &web, web_ep).as_deref(), Some("root"));

    // Bob edits the credential he was given; ada sees it. The other one is
    // not his to touch.
    rename_credential(&bob, &t.root, "administrator");
    pushed(&bob);
    eventually("ada sees bob's edit", || {
        username_of(&t.ada_core, &t.root) == "administrator"
    });
    assert_eq!(
        kind(bob.update_credential(
            t.db.clone(),
            CredentialUpdate {
                name: Some("mine".into()),
                username: None,
                domain: None,
                clear_domain: false,
                secret: None,
                kind: None,
            },
        )),
        ErrorKind::NotFound
    );

    // Ada removes cy. The vault is rotated by itself, from the one device
    // that is online; cy's device is told and everything is under key 2.
    let before = live_records(&server_records(&t));
    let cy_keys_before = cy.server_keys().unwrap();
    let bob_pk = bob.server_keys().unwrap().pk.unwrap();
    t.m.remove(t.cy.user_id().to_string()).unwrap();
    wait_rotated(&t, 2);
    assert_eq!(key_id_on_server(&t), 2);
    eventually("cy's vault is gone", || {
        t.d_cy.listener.gone.lock().unwrap().contains(&cy_entry.id)
    });
    assert_eq!(t.cy.vault_status(cy_entry.id), None);
    assert_eq!(t.info().members.len(), 2);
    let after = server_records(&t);
    assert_eq!(live_records(&after), before);
    assert_eq!(readable_with(&cy_keys_before, &after), 0);
    let progress = t.d_ada.listener.progress.lock().unwrap().clone();
    assert_eq!(progress.last().unwrap().1, progress.last().unwrap().2);
    assert!(t.d_ada.listener.trust.lock().unwrap().is_empty());

    // Bob follows the rekey without doing anything, and keeps working under
    // the new key: his edit and a computer ada adds both cross.
    eventually("bob holds key 2", || bob.server_key_id() == Some(2));
    eventually("bob was told", || {
        t.d_bob
            .listener
            .members_changed
            .lock()
            .unwrap()
            .contains(&bob_entry.id)
    });
    assert_eq!(credential_names(&bob), ["root login"]);
    rename_credential(&bob, &t.root, "admin2");
    let (cache, _) = rdp_host(&bob, Some(prod.clone()), "cache01");
    pushed(&bob);
    eventually("ada gets bob's new work under key 2", || {
        username_of(&t.ada_core, &t.root) == "admin2" && node_name(&t.ada_core, &cache).is_some()
    });
    let (queue, _) = rdp_host(&t.ada_core, Some(prod), "queue01");
    eventually("bob gets ada's computer", || {
        node_name(&bob, &queue).is_some()
    });
    assert_eq!(bob.status().unwrap().unreadable, 0);
    assert!(t.d_bob.listener.trust.lock().unwrap().is_empty());
    // The Personal Key is derived, so a rotation leaves it as it was and a
    // saved sign-in made after it is sealed under the same key.
    assert_eq!(
        bob.server_keys().unwrap().pk.unwrap().as_bytes(),
        bob_pk.as_bytes()
    );
    bob.save_for_me(web.clone(), form("bob-saved")).unwrap();
    assert_eq!(saved(&bob), [("web01".to_owned(), "bob-saved".to_owned())]);
    add_credential(&t.ada_core, "after");
    // Bob still has just his one credential: the new one is ada's alone.
    assert_eq!(credential_names(&bob), ["root login"]);

    // The offline phone comes back, follows the rotation and catches up.
    ada2.resume(token, Some(private)).unwrap();
    eventually("the phone holds key 2", || {
        phone_core.server_key_id() == Some(2)
    });
    eventually("the phone caught up", || {
        node_name(&phone_core, &queue).is_some()
            && username_of(&phone_core, &t.root) == "admin2"
            && credential_names(&phone_core) == ["after", "db login", "root login"]
    });
    assert_eq!(phone_core.status().unwrap().unreadable, 0);
    assert!(phone.listener.trust.lock().unwrap().is_empty());
    // Two devices of one person hold the same derived Personal Key.
    assert_eq!(
        phone_core.server_keys().unwrap().pk.unwrap().as_bytes(),
        t.ada_core.server_keys().unwrap().pk.unwrap().as_bytes()
    );
    assert_eq!(key_id_on_server(&t), 2);
}
