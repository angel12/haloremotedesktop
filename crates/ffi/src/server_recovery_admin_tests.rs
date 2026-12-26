//! Recovery admin flows against the in-process server: setting up the
//! recovery key, waiting holders and sharing, break-glass sessions,
//! replacing the key, and the device's recovery-key pin.

use std::sync::Arc;

use halo_core_vault::{fingerprint, RecoverySeed, UserPublicKeys};
use halo_server::admin;
use halo_server::audit::AuditActor;
use halo_server::testing::TestUser;
use halo_vault_log::PublicKeys;

use crate::server_members_tests::kind;
use crate::server_recovery;
use crate::server_testing::{Device, Harness};
use crate::server_trust_tests::{sql_err, tamper};
use crate::{ErrorKind, KeyTrust, RecoveryRole, ServerAccount};

const PASSPHRASE: &str = "correct horse";

pub(crate) fn flag(h: &Harness, user: &TestUser) {
    h.admin(admin::change_recovery_admin(
        &h.server.state,
        &AuditActor::cli(),
        user.id,
        true,
    ))
    .unwrap();
}

/// `user` signs in on a new device and sets up a key pair.
fn signed_in(h: &Harness, user: &TestUser, device: &Device) -> Arc<ServerAccount> {
    let account = h.sign_in_as(user, device).account;
    account.setup_key_pair(PASSPHRASE.into()).unwrap();
    account
}

pub(crate) fn public_of(seed: &RecoverySeed) -> PublicKeys {
    let p = seed.key_pair().public();
    PublicKeys {
        x25519: p.x25519,
        ed25519: p.ed25519,
    }
}

pub(crate) fn digits(keys: &PublicKeys) -> String {
    fingerprint(&UserPublicKeys {
        x25519: keys.x25519,
        ed25519: keys.ed25519,
    })
    .display()
}

fn pin_of(account: &ServerAccount) -> Option<PublicKeys> {
    account.pins().unwrap().recovery_pin().unwrap()
}

/// A forgiving re-typing of `code`: lower case, dashes for spaces.
fn retyped(code: &str) -> String {
    code.to_lowercase().replace(' ', "-")
}

/// ada (flagged) sets up recovery; returns her account and the code.
fn ada_sets_up(h: &Harness, device: &Device) -> (Arc<ServerAccount>, String) {
    let ada = signed_in(h, &h.user, device);
    flag(h, &h.user);
    let code = ada.set_up_recovery().unwrap();
    ada.confirm_break_glass_code(code.clone()).unwrap();
    (ada, code)
}

#[test]
fn a_flagged_user_sets_up_recovery_after_typing_the_code_back() {
    let h = Harness::new();
    let mac = Device::new("Mac");
    let ada = signed_in(&h, &h.user, &mac);

    // Not flagged yet: the server refuses the upload.
    let none = ada.recovery_status().unwrap();
    assert!(!none.set_up);
    assert_eq!(none.role, RecoveryRole::None);
    assert_eq!(none.fingerprint, None);
    assert_eq!(
        kind(ada.confirm_break_glass_code("nothing pending".into())),
        ErrorKind::Invalid
    );

    flag(&h, &h.user);
    let code = ada.set_up_recovery().unwrap();
    // Nothing is uploaded before the code is typed back.
    assert!(!ada.recovery_status().unwrap().set_up);
    let other = RecoverySeed::generate().break_glass_code();
    assert_eq!(
        kind(ada.confirm_break_glass_code(other.to_string())),
        ErrorKind::Invalid
    );
    assert_eq!(
        kind(ada.confirm_break_glass_code("not a code".into())),
        ErrorKind::Invalid
    );
    assert!(!ada.recovery_status().unwrap().set_up);
    ada.confirm_break_glass_code(retyped(&code)).unwrap();

    let seed = RecoverySeed::parse_break_glass_code(&code).unwrap();
    let keys = public_of(&seed);
    let status = ada.recovery_status().unwrap();
    assert!(status.set_up);
    assert!(!status.key_changed);
    assert_eq!(status.role, RecoveryRole::Holder);
    assert_eq!(status.fingerprint.as_deref(), Some(digits(&keys).as_str()));
    assert!(status
        .qr
        .as_deref()
        .unwrap()
        .starts_with("halo-recovery-fp:"));
    assert_eq!(status.waiting_holders, 0);
    assert_eq!(status.open_requests, 0);
    assert_eq!(pin_of(&ada), Some(keys));
    // The pending code is used up.
    assert_eq!(kind(ada.confirm_break_glass_code(code)), ErrorKind::Invalid);
}

#[test]
fn a_second_set_up_loses_the_race() {
    let h = Harness::new();
    let (mac, mac2) = (Device::new("Mac"), Device::new("Mac 2"));
    let ada = signed_in(&h, &h.user, &mac);
    flag(&h, &h.user);
    let ada2 = h.sign_in_as(&h.user, &mac2).account;
    ada2.unlock_key_pair(PASSPHRASE.into()).unwrap();
    let first = ada.set_up_recovery().unwrap();
    let second = ada2.set_up_recovery().unwrap();
    ada.confirm_break_glass_code(first.clone()).unwrap();
    let lost = ada2.confirm_break_glass_code(second).unwrap_err();
    assert_eq!(lost.kind(), ErrorKind::Invalid);
    assert!(lost.to_string().contains("finished first"), "{lost}");
    // The existing key was fetched and pinned.
    let keys = public_of(&RecoverySeed::parse_break_glass_code(&first).unwrap());
    assert_eq!(pin_of(&ada2), Some(keys));
}

#[test]
fn a_waiting_admin_shows_up_and_receives_the_key() {
    let h = Harness::new();
    let (mac, bob_mac) = (Device::new("Mac"), Device::new("Bob's Mac"));
    let (ada, _) = ada_sets_up(&h, &mac);
    let bob_user = h.add_user("bob");
    let bob = signed_in(&h, &bob_user, &bob_mac);
    assert_eq!(bob.recovery_status().unwrap().role, RecoveryRole::None);
    // Not a holder: no holder list.
    assert_eq!(kind(bob.waiting_holders()), ErrorKind::NotRecoveryAdmin);

    flag(&h, &bob_user);
    assert_eq!(bob.recovery_status().unwrap().role, RecoveryRole::Waiting);
    assert_eq!(ada.recovery_status().unwrap().waiting_holders, 1);
    let waiting = ada.waiting_holders().unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].username, "bob");
    assert_eq!(waiting[0].user_id, bob_user.id.to_string());
    assert_eq!(waiting[0].trust, KeyTrust::New);
    let bob_keys = bob.keys_copy().unwrap().public();
    assert_eq!(waiting[0].fingerprint, fingerprint(&bob_keys).display());

    ada.share_recovery_key(bob_user.id.to_string()).unwrap();
    assert_eq!(bob.recovery_status().unwrap().role, RecoveryRole::Holder);
    assert!(ada.waiting_holders().unwrap().is_empty());
    assert_eq!(pin_of(&bob), pin_of(&ada));
}

#[test]
fn sharing_refuses_a_holder_whose_pinned_key_changed() {
    let h = Harness::new();
    let mac = Device::new("Mac");
    let (ada, _) = ada_sets_up(&h, &mac);
    let bob_user = h.add_user("bob");
    let bob_device = Device::new("Bob's Mac");
    let bob = signed_in(&h, &bob_user, &bob_device);
    flag(&h, &bob_user);
    // ada pins bob's keys, then the server swaps them.
    assert_eq!(ada.waiting_holders().unwrap()[0].trust, KeyTrust::New);
    drop(bob);
    let id = bob_user.id;
    tamper(&h, move |conn| {
        conn.execute(
            "UPDATE user_keys SET public_x25519 = ?1 WHERE user_id = ?2",
            rusqlite::params![&[7u8; 32][..], id],
        )
        .map_err(sql_err)?;
        Ok(())
    });
    assert_eq!(
        ada.waiting_holders().unwrap()[0].trust,
        KeyTrust::KeyChanged
    );
    assert_eq!(
        kind(ada.share_recovery_key(id.to_string())),
        ErrorKind::KeyChanged
    );
}

#[test]
fn a_break_glass_code_makes_any_user_act_as_a_holder_until_lock() {
    let h = Harness::new();
    let mac = Device::new("Mac");
    let (_ada, code) = ada_sets_up(&h, &mac);
    let cy_user = h.add_user("cy");
    let cy_device = Device::new("Cy's Mac");
    let cy = signed_in(&h, &cy_user, &cy_device);

    let wrong = RecoverySeed::generate().break_glass_code();
    assert_eq!(
        kind(cy.use_break_glass_code(wrong.to_string())),
        ErrorKind::BreakGlassMismatch
    );
    assert_eq!(cy.recovery_status().unwrap().role, RecoveryRole::None);

    cy.use_break_glass_code(retyped(&code)).unwrap();
    assert_eq!(cy.recovery_status().unwrap().role, RecoveryRole::BreakGlass);
    assert!(cy.waiting_holders().unwrap().is_empty());
    // Not flagged: it can't make itself a holder.
    assert_eq!(kind(cy.make_me_a_holder()), ErrorKind::NotRecoveryAdmin);

    cy.lock_key_pair();
    assert_eq!(cy.recovery_status().unwrap().role, RecoveryRole::None);
    assert_eq!(kind(cy.make_me_a_holder()), ErrorKind::NotRecoveryAdmin);

    // Flagged, it waits; the code makes it a holder.
    flag(&h, &cy_user);
    cy.unlock_key_pair(PASSPHRASE.into()).unwrap();
    assert_eq!(cy.recovery_status().unwrap().role, RecoveryRole::Waiting);
    cy.use_break_glass_code(code).unwrap();
    cy.make_me_a_holder().unwrap();
    cy.lock_key_pair();
    cy.unlock_key_pair(PASSPHRASE.into()).unwrap();
    assert_eq!(cy.recovery_status().unwrap().role, RecoveryRole::Holder);
}

/// Halo locks while the server is still answering: the lock already forgot
/// every recovery seed, and the late answer must not bring one back.
#[test]
fn a_lock_during_a_recovery_call_keeps_the_seed_forgotten() {
    let h = Harness::new();
    let mac = Device::new("Mac");
    let (_ada, code) = ada_sets_up(&h, &mac);
    let cy_user = h.add_user("cy");
    let cy_device = Device::new("Cy's Mac");
    let cy = signed_in(&h, &cy_user, &cy_device);

    // Typing the break-glass code.
    let late = server_recovery::use_break_glass_with(&cy, &code, || cy.lock_key_pair());
    assert_eq!(kind(late), ErrorKind::Locked);
    assert!(!cy.has_break_glass_for_tests());

    // Making a replacement key.
    cy.use_break_glass_code(code).unwrap();
    let late = server_recovery::replace_with(&cy, || cy.lock_key_pair());
    assert_eq!(kind(late), ErrorKind::Locked);
    assert!(!cy.has_pending_seed_for_tests());
}

/// The server already took the replacement, so it stands and the pin moves;
/// only the seed stays out of the locked account.
#[test]
fn a_lock_while_replacing_the_key_ends_the_break_glass_session() {
    let h = Harness::new();
    let mac = Device::new("Mac");
    let (_ada, code) = ada_sets_up(&h, &mac);
    let cy_user = h.add_user("cy");
    let cy_device = Device::new("Cy's Mac");
    let cy = signed_in(&h, &cy_user, &cy_device);
    cy.use_break_glass_code(code).unwrap();
    let new_code = cy.replace_recovery_key().unwrap();
    server_recovery::confirm_with(&cy, &new_code, || cy.lock_key_pair()).unwrap();
    assert!(!cy.has_break_glass_for_tests());
    let new = public_of(&RecoverySeed::parse_break_glass_code(&new_code).unwrap());
    assert_eq!(pin_of(&cy), Some(new));
    // The new code opens a session again.
    cy.use_break_glass_code(new_code).unwrap();
    assert_eq!(cy.recovery_status().unwrap().role, RecoveryRole::BreakGlass);
}

#[test]
fn the_break_glass_session_survives_a_new_access_token() {
    let h = Harness::new();
    let mac = Device::new("Mac");
    let (_ada, code) = ada_sets_up(&h, &mac);
    let cy_user = h.add_user("cy");
    let cy_device = Device::new("Cy's Mac");
    let cy = signed_in(&h, &cy_user, &cy_device);
    cy.use_break_glass_code(code).unwrap();
    // The proof is bound to the access token: drop every access token.
    tamper(&h, |conn| {
        conn.execute("DELETE FROM access_tokens", [])
            .map_err(sql_err)?;
        Ok(())
    });
    assert!(cy.waiting_holders().unwrap().is_empty());
}

#[test]
fn replacing_the_key_keeps_the_holders_and_moves_every_pin() {
    let h = Harness::new();
    let mac = Device::new("Mac");
    let (ada, old_code) = ada_sets_up(&h, &mac);
    let bob_user = h.add_user("bob");
    let bob_device = Device::new("Bob's Mac");
    let bob = signed_in(&h, &bob_user, &bob_device);
    flag(&h, &bob_user);
    ada.share_recovery_key(bob_user.id.to_string()).unwrap();
    let old = public_of(&RecoverySeed::parse_break_glass_code(&old_code).unwrap());
    assert_eq!(bob.recovery_status().unwrap().role, RecoveryRole::Holder);
    assert_eq!(pin_of(&bob), Some(old));

    let new_code = ada.replace_recovery_key().unwrap();
    // Nothing changes before the new code is typed back.
    assert_eq!(pin_of(&ada), Some(old));
    assert_eq!(
        kind(ada.confirm_break_glass_code(old_code)),
        ErrorKind::Invalid
    );
    ada.confirm_break_glass_code(new_code.clone()).unwrap();
    let new = public_of(&RecoverySeed::parse_break_glass_code(&new_code).unwrap());
    assert_eq!(pin_of(&ada), Some(new));
    let status = ada.recovery_status().unwrap();
    assert_eq!(status.role, RecoveryRole::Holder);
    assert_eq!(status.fingerprint.as_deref(), Some(digits(&new).as_str()));

    // bob still holds it, and his pin follows the successor.
    let bob_status = bob.recovery_status().unwrap();
    assert_eq!(bob_status.role, RecoveryRole::Holder);
    assert!(!bob_status.key_changed);
    assert_eq!(pin_of(&bob), Some(new));

    // bob replaces it in turn with the seed he was sealed. He never pinned
    // ada, so she isn't sealed the new seed: she waits for an explicit share.
    let third = bob.replace_recovery_key().unwrap();
    bob.confirm_break_glass_code(third.clone()).unwrap();
    let newest = public_of(&RecoverySeed::parse_break_glass_code(&third).unwrap());
    assert_eq!(ada.recovery_status().unwrap().role, RecoveryRole::Waiting);
    // Her pin still follows the two links.
    assert_eq!(pin_of(&ada), Some(newest));
    let waiting = bob.waiting_holders().unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].username, "ada");
    bob.share_recovery_key(h.user.id.to_string()).unwrap();
    assert_eq!(ada.recovery_status().unwrap().role, RecoveryRole::Holder);
}

#[test]
fn a_break_glass_session_can_replace_the_key() {
    let h = Harness::new();
    let mac = Device::new("Mac");
    let (ada, code) = ada_sets_up(&h, &mac);
    let cy_user = h.add_user("cy");
    let cy_device = Device::new("Cy's Mac");
    let cy = signed_in(&h, &cy_user, &cy_device);
    cy.use_break_glass_code(code).unwrap();
    let new_code = cy.replace_recovery_key().unwrap();
    cy.confirm_break_glass_code(new_code.clone()).unwrap();
    let new = public_of(&RecoverySeed::parse_break_glass_code(&new_code).unwrap());
    assert_eq!(pin_of(&cy), Some(new));
    // Still in the break-glass session, now with the new seed.
    assert_eq!(cy.recovery_status().unwrap().role, RecoveryRole::BreakGlass);
    // cy never pinned ada: she waits for cy (or another holder) to share.
    assert_eq!(ada.recovery_status().unwrap().role, RecoveryRole::Waiting);
    assert_eq!(pin_of(&ada), Some(new));
    let waiting = cy.waiting_holders().unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].username, "ada");
    cy.share_recovery_key(h.user.id.to_string()).unwrap();
    assert_eq!(ada.recovery_status().unwrap().role, RecoveryRole::Holder);
}

#[test]
fn a_new_key_without_a_successor_chain_never_moves_the_pin() {
    let h = Harness::new();
    let mac = Device::new("Mac");
    let (ada, code) = ada_sets_up(&h, &mac);
    let a = public_of(&RecoverySeed::parse_break_glass_code(&code).unwrap());
    let c_seed = RecoverySeed::generate();
    let c = public_of(&c_seed);
    // The server now claims key C with no statement from A.
    tamper(&h, move |conn| {
        conn.execute(
            "UPDATE recovery_keys SET public_x25519 = ?1, public_ed25519 = ?2
             WHERE replaced_at IS NULL",
            rusqlite::params![&c.x25519[..], &c.ed25519[..]],
        )
        .map_err(sql_err)?;
        Ok(())
    });
    let status = ada.recovery_status().unwrap();
    assert!(status.key_changed);
    assert_eq!(status.fingerprint.as_deref(), Some(digits(&c).as_str()));
    assert_eq!(pin_of(&ada), Some(a));
    // Nothing that uses the seed goes ahead.
    assert_eq!(
        kind(ada.replace_recovery_key()),
        ErrorKind::RecoveryKeyChanged
    );
    let bob_user = h.add_user("bob");
    let bob_device = Device::new("Bob's Mac");
    let _bob = signed_in(&h, &bob_user, &bob_device);
    flag(&h, &bob_user);
    assert_eq!(
        kind(ada.share_recovery_key(bob_user.id.to_string())),
        ErrorKind::RecoveryKeyChanged
    );
    // The old code is the pinned key's: the server moved away, not a typo.
    assert_eq!(
        kind(ada.use_break_glass_code(code.clone())),
        ErrorKind::RecoveryKeyChanged
    );
    // Even the new key's own code is refused on this device.
    assert_eq!(
        kind(ada.use_break_glass_code(c_seed.break_glass_code().to_string())),
        ErrorKind::RecoveryKeyChanged
    );
    assert_eq!(pin_of(&ada), Some(a));

    // A device that never saw A pins C on first sight.
    let mac2 = Device::new("Mac 2");
    let fresh = h.sign_in_as(&h.user, &mac2).account;
    assert!(!fresh.recovery_status().unwrap().key_changed);
    assert_eq!(pin_of(&fresh), Some(c));
}

#[test]
fn a_holder_seed_for_another_key_is_refused() {
    let h = Harness::new();
    let mac = Device::new("Mac");
    let (ada, _) = ada_sets_up(&h, &mac);
    // The server serves ada a seed she can open, for a key it isn't using.
    let other = RecoverySeed::generate();
    let me = ada.keys_copy().unwrap().public();
    let sealed = halo_core_vault::seal_recovery_seed(&me, h.user.id, &other).unwrap();
    let id = h.user.id;
    tamper(&h, move |conn| {
        conn.execute(
            "UPDATE recovery_holders SET sealed_seed = ?1 WHERE user_id = ?2",
            rusqlite::params![sealed, id],
        )
        .map_err(sql_err)?;
        Ok(())
    });
    assert_eq!(
        kind(ada.replace_recovery_key()),
        ErrorKind::RecoveryKeyChanged
    );
}

#[test]
fn signing_out_ends_the_break_glass_session_and_a_pending_code() {
    let h = Harness::new();
    let mac = Device::new("Mac");
    let (ada, code) = ada_sets_up(&h, &mac);
    let pending = ada.replace_recovery_key().unwrap();
    let cy_user = h.add_user("cy");
    let cy_device = Device::new("Cy's Mac");
    let cy = signed_in(&h, &cy_user, &cy_device);
    cy.use_break_glass_code(code).unwrap();
    cy.sign_out();
    ada.sign_out();
    let cy = h.sign_in_as(&cy_user, &cy_device).account;
    assert_eq!(cy.recovery_status().unwrap().role, RecoveryRole::None);
    let ada = h.sign_in_as(&h.user, &mac).account;
    ada.unlock_key_pair(PASSPHRASE.into()).unwrap();
    assert_eq!(
        kind(ada.confirm_break_glass_code(pending)),
        ErrorKind::Invalid
    );
}

/// Pins `user`'s current server keys on `account`'s device, as an earlier
/// shared vault would have.
fn pin_user(h: &Harness, account: &ServerAccount, user: &TestUser) {
    let id = user.id;
    let row = h.admin(
        h.server
            .state
            .db()
            .run(move |conn| -> Result<_, halo_server::StoreError> {
                halo_server::store::get_key_pair(conn, id)
            }),
    );
    let pair = row.unwrap().unwrap();
    let keys = PublicKeys {
        x25519: pair.public_x25519.as_slice().try_into().unwrap(),
        ed25519: pair.public_ed25519.as_slice().try_into().unwrap(),
    };
    account
        .pins()
        .unwrap()
        .observe_all(
            &std::collections::BTreeMap::from([(id, keys)]),
            &std::collections::HashMap::new(),
        )
        .unwrap();
}

/// Makes `user` a confirmed holder behind every device's back.
fn confirm_on_the_server(h: &Harness, user: &TestUser) {
    let id = user.id;
    tamper(h, move |conn| {
        conn.execute(
            "UPDATE recovery_holders SET sealed_seed = X'01',
                 key_id = (SELECT id FROM recovery_keys WHERE replaced_at IS NULL)
             WHERE user_id = ?1",
            rusqlite::params![id],
        )
        .map_err(sql_err)?;
        Ok(())
    });
}

#[test]
fn replacing_seals_only_to_holders_this_device_already_pinned() {
    let h = Harness::new();
    let mac = Device::new("Mac");
    let (ada, _) = ada_sets_up(&h, &mac);
    let dee_user = h.add_user("dee");
    let dee_device = Device::new("Dee's Mac");
    let dee = signed_in(&h, &dee_user, &dee_device);
    flag(&h, &dee_user);
    confirm_on_the_server(&h, &dee_user);
    assert_eq!(dee.recovery_status().unwrap().role, RecoveryRole::Holder);

    let code = ada.replace_recovery_key().unwrap();
    ada.confirm_break_glass_code(code).unwrap();
    // Never seen by ada: not sealed, so waiting for an explicit share.
    assert_eq!(dee.recovery_status().unwrap().role, RecoveryRole::Waiting);
    let waiting = ada.waiting_holders().unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].username, "dee");
    assert_eq!(waiting[0].trust, KeyTrust::New);
    ada.share_recovery_key(dee_user.id.to_string()).unwrap();
    assert_eq!(dee.recovery_status().unwrap().role, RecoveryRole::Holder);
}

#[test]
fn replacing_skips_a_holder_whose_pinned_key_changed() {
    let h = Harness::new();
    let mac = Device::new("Mac");
    let (ada, _) = ada_sets_up(&h, &mac);
    let bob_user = h.add_user("bob");
    let bob_device = Device::new("Bob's Mac");
    let bob = signed_in(&h, &bob_user, &bob_device);
    flag(&h, &bob_user);
    ada.share_recovery_key(bob_user.id.to_string()).unwrap();
    assert_eq!(bob.recovery_status().unwrap().role, RecoveryRole::Holder);
    let id = bob_user.id;
    tamper(&h, move |conn| {
        conn.execute(
            "UPDATE user_keys SET public_x25519 = ?1 WHERE user_id = ?2",
            rusqlite::params![&[7u8; 32][..], id],
        )
        .map_err(sql_err)?;
        Ok(())
    });
    let code = ada.replace_recovery_key().unwrap();
    ada.confirm_break_glass_code(code).unwrap();
    let waiting = ada.waiting_holders().unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].username, "bob");
    assert_eq!(waiting[0].trust, KeyTrust::KeyChanged);
    assert_eq!(
        kind(ada.share_recovery_key(id.to_string())),
        ErrorKind::KeyChanged
    );
}

#[test]
fn a_successor_with_a_bad_signature_never_moves_the_pin() {
    let h = Harness::new();
    let mac = Device::new("Mac");
    let (ada, code) = ada_sets_up(&h, &mac);
    let a = public_of(&RecoverySeed::parse_break_glass_code(&code).unwrap());
    let c = public_of(&RecoverySeed::generate());
    let statement = halo_vault_log::SuccessorStatement {
        old: a,
        new: c,
        time: 1,
    };
    // Signed by some other key than A.
    let forger = RecoverySeed::generate().key_pair();
    let bytes = statement
        .into_signed(forger.sign(&statement.signing_message()))
        .to_bytes();
    let by = h.user.id;
    tamper(&h, move |conn| {
        conn.execute(
            "UPDATE recovery_keys SET replaced_at = 1 WHERE replaced_at IS NULL",
            [],
        )
        .map_err(sql_err)?;
        conn.execute(
            "INSERT INTO recovery_keys (public_x25519, public_ed25519, successor_statement,
                                        created_by, created_at)
             VALUES (?1, ?2, ?3, ?4, 2)",
            rusqlite::params![&c.x25519[..], &c.ed25519[..], bytes, by],
        )
        .map_err(sql_err)?;
        Ok(())
    });
    let status = ada.recovery_status().unwrap();
    assert!(status.key_changed);
    assert_eq!(pin_of(&ada), Some(a));
}

#[test]
fn set_up_is_refused_when_this_device_saw_a_key_the_server_lost() {
    let h = Harness::new();
    let (mac, mac2) = (Device::new("Mac"), Device::new("Mac 2"));
    let ada = signed_in(&h, &h.user, &mac);
    flag(&h, &h.user);
    let ada2 = h.sign_in_as(&h.user, &mac2).account;
    ada2.unlock_key_pair(PASSPHRASE.into()).unwrap();
    // ada2 starts a set-up, then sees ada's key before confirming.
    let pending = ada2.set_up_recovery().unwrap();
    let code = ada.set_up_recovery().unwrap();
    ada.confirm_break_glass_code(code).unwrap();
    assert!(ada2.recovery_status().unwrap().set_up);
    // The server forgets its key.
    tamper(&h, |conn| {
        conn.execute("DELETE FROM recovery_keys", [])
            .map_err(sql_err)?;
        Ok(())
    });
    assert_eq!(
        kind(ada2.confirm_break_glass_code(pending)),
        ErrorKind::RecoveryKeyChanged
    );
    assert_eq!(kind(ada.set_up_recovery()), ErrorKind::RecoveryKeyChanged);
}

#[test]
fn a_stale_break_glass_seed_gives_way_to_the_holders_own() {
    let h = Harness::new();
    let mac = Device::new("Mac");
    let (ada, code) = ada_sets_up(&h, &mac);
    let bob_user = h.add_user("bob");
    let bob_device = Device::new("Bob's Mac");
    let bob = signed_in(&h, &bob_user, &bob_device);
    flag(&h, &bob_user);
    ada.share_recovery_key(bob_user.id.to_string()).unwrap();
    ada.use_break_glass_code(code).unwrap();
    pin_user(&h, &bob, &h.user);
    let next = bob.replace_recovery_key().unwrap();
    bob.confirm_break_glass_code(next).unwrap();
    // ada's break-glass seed is for the old key; her own seed is current.
    let again = ada.replace_recovery_key().unwrap();
    ada.confirm_break_glass_code(again).unwrap();
    assert!(!ada.has_break_glass_for_tests());
    assert_eq!(bob.recovery_status().unwrap().role, RecoveryRole::Holder);
}

#[test]
fn a_stale_break_glass_seed_is_not_proved_again() {
    let h = Harness::new();
    let mac = Device::new("Mac");
    let (ada, code) = ada_sets_up(&h, &mac);
    let cy_user = h.add_user("cy");
    let cy_device = Device::new("Cy's Mac");
    let cy = signed_in(&h, &cy_user, &cy_device);
    cy.use_break_glass_code(code).unwrap();
    let next = ada.replace_recovery_key().unwrap();
    ada.confirm_break_glass_code(next).unwrap();
    tamper(&h, |conn| {
        conn.execute("DELETE FROM access_tokens", [])
            .map_err(sql_err)?;
        Ok(())
    });
    assert_eq!(kind(cy.waiting_holders()), ErrorKind::NotRecoveryAdmin);
    assert!(!cy.has_break_glass_for_tests());
}
