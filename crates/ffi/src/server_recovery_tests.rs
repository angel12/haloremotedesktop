//! Recovery plumbing: the account's recovery flags, the error mappings and
//! the listener calls, against the in-process server.

use halo_core_vault::{seal_recovery_seed, RecoverySeed, UserKeyPair};
use halo_server::admin;
use halo_server::audit::AuditActor;
use halo_server_api::{
    ApiError, ApproveRequest, Blob, ErrorCode, PutRecoveryKey, RecoveryRequestBody,
};
use halo_sync_http::{ClientError, SyncObserver};
use halo_vault_log::{KeyResetStatement, PublicKeys};

use crate::server_account::from_client;
use crate::server_members_tests::kind;
use crate::server_testing::{eventually, Device, Harness};
use crate::{ErrorKind, RecoveryRequestState};

#[test]
fn a_flagged_user_signs_in_as_a_recovery_admin() {
    let h = Harness::new();
    let device = Device::new("Mac");
    let plain = h.sign_in(&device);
    // Only a user with a key pair can be flagged.
    plain
        .account
        .setup_key_pair("correct horse".into())
        .unwrap();
    assert!(!plain.account.info().recovery_admin);
    assert!(!plain.account.info().keys_reset);
    assert_eq!(plain.account.info().recovery_request, None);

    h.admin(admin::change_recovery_admin(
        &h.server.state,
        &AuditActor::cli(),
        h.user.id,
        true,
    ))
    .unwrap();
    let again = Device::new("Mac 2");
    let signed = h.sign_in(&again);
    assert!(signed.account.info().recovery_admin);
}

#[test]
fn after_a_key_reset_the_account_says_so_and_key_setup_is_refused() {
    let h = Harness::new();
    let d1 = Device::new("Mac");
    let first = h.sign_in(&d1);
    first
        .account
        .setup_key_pair("correct horse".into())
        .unwrap();

    h.admin(admin::reset_keys(
        &h.server.state,
        &AuditActor::cli(),
        h.user.id,
    ))
    .unwrap();
    let d2 = Device::new("Mac 2");
    let second = h.sign_in(&d2);
    assert!(second.account.info().keys_reset);
    assert_eq!(
        kind(second.account.setup_key_pair("another one".into())),
        ErrorKind::KeysReset
    );
}

fn api_error(code: ErrorCode) -> ClientError {
    ClientError::Api {
        status: 409,
        error: ApiError::new(code, "m"),
    }
}

fn retryable(code: ErrorCode) -> bool {
    match from_client(api_error(code), "h") {
        crate::HaloError::Failed { retryable, .. } => retryable,
    }
}

#[test]
fn recovery_codes_map_to_kinds() {
    let kind_of = |code| from_client(api_error(code), "h").kind();
    assert_eq!(
        kind_of(ErrorCode::RecoveryNotSetUp),
        ErrorKind::RecoveryNotSetUp
    );
    assert_eq!(
        kind_of(ErrorCode::NotRecoveryAdmin),
        ErrorKind::NotRecoveryAdmin
    );
    assert_eq!(
        kind_of(ErrorCode::RequestPending),
        ErrorKind::RecoveryRequestPending
    );
    assert_eq!(kind_of(ErrorCode::KeysReset), ErrorKind::KeysReset);
    for code in [
        ErrorCode::RecoveryExists,
        ErrorCode::StatementInvalid,
        ErrorCode::EscrowRequired,
        ErrorCode::EscrowInvalid,
        ErrorCode::NoRequest,
        ErrorCode::NoPendingRecover,
        ErrorCode::RequestExpired,
    ] {
        assert_eq!(kind_of(code), ErrorKind::Invalid, "{code:?}");
    }
    for code in [ErrorCode::EscrowRequired, ErrorCode::EscrowInvalid] {
        assert!(retryable(code), "{code:?}");
    }
    for code in [
        ErrorCode::RecoveryNotSetUp,
        ErrorCode::NotRecoveryAdmin,
        ErrorCode::RequestPending,
        ErrorCode::KeysReset,
        ErrorCode::RecoveryExists,
        ErrorCode::StatementInvalid,
        ErrorCode::NoRequest,
        ErrorCode::NoPendingRecover,
        ErrorCode::RequestExpired,
    ] {
        assert!(!retryable(code), "{code:?}");
    }
}

#[test]
fn the_listener_hears_that_a_request_was_approved() {
    let h = Harness::new();
    let (d_ada, d_dee) = (Device::new("Mac"), Device::new("Dee's Mac"));
    let ada = h.sign_in(&d_ada);
    let dee_user = h.add_user("dee");
    let dee = h.sign_in_as(&dee_user, &d_dee);
    let ada_keys = UserKeyPair::from_private_bytes(
        &ada.account
            .setup_key_pair("pass one".into())
            .unwrap()
            .private_key
            .bytes,
    )
    .unwrap();
    let dee_keys = UserKeyPair::from_private_bytes(
        &dee.account
            .setup_key_pair("pass two".into())
            .unwrap()
            .private_key
            .bytes,
    )
    .unwrap();

    h.admin(admin::change_recovery_admin(
        &h.server.state,
        &AuditActor::cli(),
        h.user.id,
        true,
    ))
    .unwrap();
    let seed = RecoverySeed::generate();
    let public = seed.key_pair().public();
    let put = PutRecoveryKey {
        public_x25519: Blob(public.x25519.to_vec()),
        public_ed25519: Blob(public.ed25519.to_vec()),
        sealed_seed: Blob(seal_recovery_seed(&ada_keys.public(), h.user.id, &seed).unwrap()),
    };
    ada.account
        .call(|api, access| {
            let put = put.clone();
            async move { api.put_recovery_key(&access, &put).await }
        })
        .unwrap();

    let new_keys = UserKeyPair::generate();
    let log_keys = |k: &UserKeyPair| {
        let p = k.public();
        PublicKeys {
            x25519: p.x25519,
            ed25519: p.ed25519,
        }
    };
    let np = new_keys.public();
    let body = RecoveryRequestBody {
        public_x25519: Blob(np.x25519.to_vec()),
        public_ed25519: Blob(np.ed25519.to_vec()),
        wrapped_by_passphrase: Blob(vec![21; 100]),
        wrapped_by_recovery: Blob(vec![22; 100]),
    };
    let made = dee
        .account
        .call(|api, access| {
            let body = body.clone();
            async move { api.create_recovery_request(&access, &body).await }
        })
        .unwrap();
    let statement = KeyResetStatement {
        request_id: made.id,
        user_id: dee_user.id,
        old: log_keys(&dee_keys),
        new: log_keys(&new_keys),
        time: 1_700_000_200,
    };
    let signature = seed.key_pair().sign(&statement.signing_message());
    let approve = ApproveRequest {
        statement: Blob(statement.into_signed(signature).to_bytes()),
    };
    ada.account
        .call(|api, access| {
            let approve = approve.clone();
            async move {
                api.approve_recovery_request(&access, made.id, &approve)
                    .await
            }
        })
        .unwrap();

    eventually("dee told of the approval", || {
        d_dee.listener.recovery_request.lock().unwrap().last()
            == Some(&RecoveryRequestState::Approved)
    });
    assert_eq!(
        dee.account.info().recovery_request,
        Some(RecoveryRequestState::Approved)
    );
}

#[test]
fn a_streamed_approval_updates_the_account_state() {
    // The same flow as above, checking `info()` once the listener heard.
    let h = Harness::new();
    let d = Device::new("Mac");
    let signed = h.sign_in(&d);
    let observer = signed.account.observer_for_tests();
    observer.recovery_request(halo_server_api::RequestState::Approved);
    assert_eq!(
        signed.account.info().recovery_request,
        Some(RecoveryRequestState::Approved)
    );
    assert_eq!(
        d.listener.recovery_request.lock().unwrap().as_slice(),
        [RecoveryRequestState::Approved]
    );
}

#[test]
fn the_observer_forwards_counts_and_pending_recovers() {
    let h = Harness::new();
    let d = Device::new("Mac");
    let signed = h.sign_in(&d);
    signed
        .account
        .setup_key_pair("correct horse".into())
        .unwrap();
    let entry = signed.account.create_vault("Team".into()).unwrap();
    let core = d.registry.core(entry.id.clone()).unwrap();
    let vault = core.header_vault_id().unwrap();
    let observer = signed.account.observer_for_tests();
    observer.recovery_requests(3);
    observer.recovery_holders(2);
    observer.pending_recovers(vault);
    assert_eq!(d.listener.recovery_requests.lock().unwrap().as_slice(), [3]);
    assert_eq!(d.listener.recovery_holders.lock().unwrap().as_slice(), [2]);
    assert_eq!(
        d.listener.pending_recovers.lock().unwrap().as_slice(),
        [entry.id]
    );
}

// --- Managers re-add members whose keys were reset (spec §4.3, §5.5) ----------------

mod readd {
    use std::sync::Arc;

    use halo_core_vault::{fingerprint, RecoverySeed, UserKeyPair};
    use halo_server::admin;
    use halo_server::audit::AuditActor;
    use halo_vault_log::{EntryBody, PublicKeys, SignedKeyReset};

    use crate::server_members_tests::{all, kind, selected, trio, Trio};
    use crate::server_testing::{eventually, Device};
    use crate::server_trust_tests::{sql_err, tamper};
    use crate::{ErrorKind, KeyTrust, MemberRole, ServerAccount};

    fn log_keys(keys: &UserKeyPair) -> PublicKeys {
        let p = keys.public();
        PublicKeys {
            x25519: p.x25519,
            ed25519: p.ed25519,
        }
    }

    /// bob (Editor) and cy (Viewer) are members; cy's device has opened
    /// the vault, so it pinned bob's keys.
    fn members() -> (Trio, crate::VaultEntry) {
        let t = trio();
        t.add(&t.bob, MemberRole::Editor, all()).unwrap();
        t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
        let (cy_entry, _) = t.attach(&t.cy, &t.d_cy, &["db login", "root login"]);
        (t, cy_entry)
    }

    /// bob asks for recovery on a new device; returns that account.
    fn bob_asks(t: &Trio, device: &Device) -> Arc<ServerAccount> {
        let bob = t.h.sign_in_as(&t.bob_user, device).account;
        bob.follow().pause_rotations(true);
        bob.request_recovery("new passphrase".into()).unwrap();
        bob
    }

    /// A web admin approves bob's request (the server has no recovery key).
    fn admin_approves(t: &Trio, bob_new: &ServerAccount) {
        let request = bob_new
            .call(|api, access| async move { api.my_recovery_request(&access).await })
            .unwrap();
        t.h.admin(admin::approve_request_without_key(
            &t.h.server.state,
            &AuditActor::cli(),
            t.bob_user.id,
            request.id,
        ))
        .unwrap();
        eventually("bob's new keys adopted", || {
            bob_new.info().key_pair_unlocked
        });
    }

    fn trust_of(m: &crate::VaultMembers, who: &ServerAccount) -> KeyTrust {
        let id = Trio::id(who);
        m.list()
            .unwrap()
            .members
            .into_iter()
            .find(|m| m.user_id == id)
            .expect("a member")
            .trust
    }

    #[test]
    fn a_manager_re_adds_a_member_whose_keys_were_reset() {
        let (t, cy_entry) = members();
        let cy_m = t.cy.vault_members(cy_entry.id.clone()).unwrap();
        assert_eq!(trust_of(&cy_m, &t.bob), KeyTrust::New);
        let old_keys = t.bob.keys_copy().unwrap();
        let d_new = Device::new("Bob's new Mac");
        let bob_new = bob_asks(&t, &d_new);
        let before = t.log_len();
        admin_approves(&t, &bob_new);

        // ada hears of it; nothing is re-added by itself.
        eventually("ada told", || {
            t.d_ada
                .listener
                .pending_recovers
                .lock()
                .unwrap()
                .contains(&t.entry.id)
        });
        let new_keys = bob_new.keys_copy().unwrap();
        let pending = t.m.pending_recovers().unwrap();
        assert_eq!(pending.len(), 1, "{pending:?}");
        assert_eq!(pending[0].user_id, Trio::id(&t.bob));
        assert_eq!(pending[0].username, "bob");
        assert_eq!(
            pending[0].fingerprint,
            fingerprint(&new_keys.public()).display()
        );
        assert!(pending[0].approved_at > 0);
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(t.log_len(), before);
        // Only a Manager sees the list.
        assert_eq!(kind(cy_m.pending_recovers()), ErrorKind::NotAllowed);
        // With no signed reset, a search shows bob's keys as changed.
        let found = t.m.search_users("bob".into()).unwrap();
        assert_eq!(found[0].trust, KeyTrust::KeyChanged);

        t.m.readd(Trio::id(&t.bob)).unwrap();
        assert!(t.m.pending_recovers().unwrap().is_empty());
        let log = t.ada_core.stored_trust().unwrap().log;
        assert_eq!(log.len(), before + 1);
        let last = log.last().unwrap();
        assert_eq!(last.signer(), t.ada.user_id());
        assert_eq!(
            last.body(),
            &EntryBody::Recover {
                user: t.bob.user_id(),
                keys: log_keys(&new_keys),
            }
        );
        // Same role and scope; ada's own pin moved with the entry.
        let bob_row = t.member(&t.bob).unwrap();
        assert_eq!(bob_row.role, MemberRole::Editor);
        assert!(
            matches!(bob_row.trust, KeyTrust::KeysReset { at } if at == last.unsigned().time),
            "{:?}",
            bob_row.trust
        );
        assert!(t.info().rotation_due);
        // Not again.
        assert_eq!(kind(t.m.readd(Trio::id(&t.bob))), ErrorKind::NotFound);

        // bob opens the vault on the new device.
        let (bob_entry, _) = t.attach(&bob_new, &d_new, &["db login", "root login"]);

        // cy's device moves its pin for bob: keys reset, not changed.
        assert!(matches!(
            trust_of(&cy_m, &t.bob),
            KeyTrust::KeysReset { .. }
        ));
        let pin = t.cy.pins().unwrap().get(t.bob.user_id()).unwrap().unwrap();
        assert_eq!(pin.x25519.as_bytes(), new_keys.public().x25519);
        assert!(!pin.verified && pin.changed.is_none());
        // Comparing in person makes it Verified.
        let bobs = cy_m
            .list()
            .unwrap()
            .members
            .into_iter()
            .find(|m| m.user_id == Trio::id(&t.bob))
            .unwrap();
        cy_m.mark_verified(bobs.user_id, bobs.fingerprint).unwrap();
        assert_eq!(trust_of(&cy_m, &t.bob), KeyTrust::Verified);

        // An entry bob signs with his new keys doesn't close the vault for
        // a device that last saw his old ones.
        let d_cy2 = Device::new("Cy's iPad");
        let cy2 = t.h.sign_in_as(&t.cy_user, &d_cy2).account;
        cy2.unlock_key_pair("pw".into()).unwrap();
        let pins = cy2.pins().unwrap();
        pins.observe_all(
            &std::collections::BTreeMap::from([(t.bob.user_id(), log_keys(&old_keys))]),
            &std::collections::HashMap::new(),
        )
        .unwrap();
        let bob_m = bob_new.vault_members(bob_entry.id).unwrap();
        bob_m.leave().unwrap();
        let cy2_entry = cy2.attach_vault(t.entry.id.clone()).unwrap();
        let cy2_m = cy2.vault_members(cy2_entry.id).unwrap();
        assert!(cy2_m.list().is_ok());
        let moved = pins.get(t.bob.user_id()).unwrap().unwrap();
        assert_eq!(moved.x25519.as_bytes(), new_keys.public().x25519);
        assert!(moved.keys_reset_at.is_some());
    }

    #[test]
    fn remove_instead_removes_the_member() {
        let (t, _) = members();
        let d_new = Device::new("Bob's new Mac");
        let bob_new = bob_asks(&t, &d_new);
        admin_approves(&t, &bob_new);
        eventually("bob pending", || t.m.pending_recovers().unwrap().len() == 1);
        t.m.remove_instead(Trio::id(&t.bob)).unwrap();
        assert!(t.member(&t.bob).is_none());
        assert!(t.m.pending_recovers().unwrap().is_empty());
        assert_eq!(kind(t.m.readd(Trio::id(&t.bob))), ErrorKind::NotFound);
    }

    #[test]
    fn a_readd_is_bound_to_the_keys_shown() {
        let (t, _) = members();
        let d_new = Device::new("Bob's new Mac");
        let bob_new = bob_asks(&t, &d_new);
        admin_approves(&t, &bob_new);
        let before = t.log_len();
        // Not listed on this screen yet: nothing to re-add.
        assert_eq!(kind(t.m.readd(Trio::id(&t.bob))), ErrorKind::NotFound);
        assert_eq!(t.m.pending_recovers().unwrap().len(), 1);
        // The server then swaps bob's keys for others.
        let other = UserKeyPair::generate().public();
        let bob_id = t.bob_user.id;
        tamper(&t.h, move |conn| {
            conn.execute(
                "UPDATE user_keys SET public_x25519 = ?1, public_ed25519 = ?2 WHERE user_id = ?3",
                rusqlite::params![other.x25519.to_vec(), other.ed25519.to_vec(), bob_id],
            )
            .map_err(sql_err)?;
            Ok(())
        });
        assert_eq!(kind(t.m.readd(Trio::id(&t.bob))), ErrorKind::KeyChanged);
        assert_eq!(t.log_len(), before);
    }

    /// ada holds the server's recovery key; the vault had recovery on (so
    /// cy's device pinned that key) and then off.
    fn with_recovery_key() -> (Trio, crate::VaultEntry, RecoverySeed) {
        let t = trio();
        t.h.admin(admin::change_recovery_admin(
            &t.h.server.state,
            &AuditActor::cli(),
            t.h.user.id,
            true,
        ))
        .unwrap();
        let code = t.ada.set_up_recovery().unwrap();
        t.ada.confirm_break_glass_code(code.clone()).unwrap();
        let seed = RecoverySeed::parse_break_glass_code(&code).unwrap();
        t.m.set_recovery(true).unwrap();
        t.add(&t.bob, MemberRole::Editor, all()).unwrap();
        t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
        let (cy_entry, _) = t.attach(&t.cy, &t.d_cy, &["db login", "root login"]);
        t.m.set_recovery(false).unwrap();
        assert!(t.cy.pins().unwrap().recovery_pin().unwrap().is_some());
        (t, cy_entry, seed)
    }

    fn holder_approves(t: &Trio, bob_new: &ServerAccount) {
        let view = t
            .ada
            .recovery_requests()
            .unwrap()
            .into_iter()
            .find(|r| r.username == "bob")
            .unwrap();
        t.ada.approve_recovery_request(view.id).unwrap();
        eventually("bob's new keys adopted", || {
            bob_new.info().key_pair_unlocked
        });
    }

    #[test]
    fn a_signed_reset_moves_pins_outside_vaults() {
        let (t, cy_entry, _) = with_recovery_key();
        let d_new = Device::new("Bob's new Mac");
        let bob_new = bob_asks(&t, &d_new);
        holder_approves(&t, &bob_new);
        // cy looks bob up: the reset, signed by the pinned recovery key,
        // moves cy's pin before any vault shows it.
        let cy_m = t.cy.vault_members(cy_entry.id).unwrap();
        let found = cy_m.search_users("bob".into()).unwrap();
        assert_eq!(found.len(), 1);
        assert!(
            matches!(found[0].trust, KeyTrust::KeysReset { .. }),
            "{:?}",
            found[0].trust
        );
        let pin = t.cy.pins().unwrap().get(t.bob.user_id()).unwrap().unwrap();
        assert_eq!(
            pin.x25519.as_bytes(),
            bob_new.keys_copy().unwrap().public().x25519
        );
    }

    #[test]
    fn a_readd_checks_the_signed_reset_against_the_pinned_recovery_key() {
        let (t, _, _) = with_recovery_key();
        let d_new = Device::new("Bob's new Mac");
        let bob_new = bob_asks(&t, &d_new);
        holder_approves(&t, &bob_new);
        let before = t.log_len();
        let pending = t.m.pending_recovers().unwrap();
        assert_eq!(pending.len(), 1, "{pending:?}");
        assert_eq!(pending[0].approved_by.as_deref(), Some("ada"));

        // The server serves a reset signed by another key.
        let bob_id = t.bob_user.id;
        let original: Vec<u8> =
            t.h.admin(
                t.h.server
                    .state
                    .db()
                    .run(move |conn| halo_server::store::key_reset_statement(conn, bob_id)),
            )
            .unwrap()
            .unwrap();
        let mut forged = SignedKeyReset::from_bytes(&original).unwrap().statement;
        forged.time += 1;
        let other = RecoverySeed::generate().key_pair();
        let signature = other.sign(&forged.signing_message());
        let bytes = forged.into_signed(signature).to_bytes();
        tamper(&t.h, move |conn| {
            conn.execute(
                "UPDATE user_keys SET key_reset_statement = ?1 WHERE user_id = ?2",
                rusqlite::params![bytes, bob_id],
            )
            .map_err(sql_err)?;
            Ok(())
        });
        let refused = t.m.readd(Trio::id(&t.bob)).unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::KeysMismatch, "{refused}");
        assert_eq!(t.log_len(), before);

        // The genuine one goes through.
        tamper(&t.h, move |conn| {
            conn.execute(
                "UPDATE user_keys SET key_reset_statement = ?1 WHERE user_id = ?2",
                rusqlite::params![original, bob_id],
            )
            .map_err(sql_err)?;
            Ok(())
        });
        t.m.readd(Trio::id(&t.bob)).unwrap();
        assert_eq!(t.m.history().unwrap()[0].text, "ada gave bob new keys");
        assert_eq!(t.log_len(), before + 1);
        t.attach(&bob_new, &d_new, &["db login", "root login"]);
    }
    /// Two approvals (A to B, then B to C) with no re-add in between: the
    /// vault's log still holds A, the latest statement resets B, so the
    /// server leaves it out and ada's Mac (which pinned A) re-adds bob by
    /// the fingerprint comparison.
    #[test]
    fn a_readd_after_two_recoveries_works_from_a_device_pinning_the_oldest_keys() {
        let (t, _, _) = with_recovery_key();
        let oldest = log_keys(&t.bob.keys_copy().unwrap());
        let d_first = Device::new("Bob's new Mac");
        let bob_first = bob_asks(&t, &d_first);
        holder_approves(&t, &bob_first);
        // ada's Mac pins A, so it refuses to sign a reset of B: she
        // approves the second request on another device, which first sees
        // bob with B.
        let d_second = Device::new("Bob's newer Mac");
        let bob_second = bob_asks(&t, &d_second);
        let d_ada2 = Device::new("Ada's iPhone");
        let ada2 = t.h.sign_in_as(&t.h.user, &d_ada2).account;
        ada2.unlock_key_pair("pw".into()).unwrap();
        let view = ada2
            .recovery_requests()
            .unwrap()
            .into_iter()
            .find(|r| r.username == "bob")
            .unwrap();
        ada2.approve_recovery_request(view.id).unwrap();
        eventually("bob's newest keys adopted", || {
            bob_second.info().key_pair_unlocked
        });
        let newest = bob_second.keys_copy().unwrap();
        let before = t.log_len();

        let pending = t.m.pending_recovers().unwrap();
        assert_eq!(pending.len(), 1, "{pending:?}");
        assert_eq!(
            pending[0].fingerprint,
            fingerprint(&newest.public()).display()
        );
        let pin = t.ada.pins().unwrap().get(t.bob.user_id()).unwrap().unwrap();
        assert_eq!(pin.x25519.as_bytes(), &oldest.x25519);

        t.m.readd(Trio::id(&t.bob)).unwrap();
        assert!(t.m.pending_recovers().unwrap().is_empty());
        assert_eq!(t.log_len(), before + 1);
        let log = t.ada_core.stored_trust().unwrap().log;
        assert_eq!(
            log.last().unwrap().body(),
            &EntryBody::Recover {
                user: t.bob.user_id(),
                keys: log_keys(&newest),
            }
        );
    }

    #[test]
    fn a_readd_that_cannot_check_the_servers_keys_is_refused() {
        let (t, _) = members();
        let d_new = Device::new("Bob's new Mac");
        let bob_new = bob_asks(&t, &d_new);
        admin_approves(&t, &bob_new);
        assert_eq!(t.m.pending_recovers().unwrap().len(), 1);
        let before = t.log_len();
        // The user search no longer finds bob.
        let bob_id = t.bob_user.id;
        tamper(&t.h, move |conn| {
            conn.execute(
                "UPDATE users SET disabled = 1 WHERE id = ?1",
                rusqlite::params![bob_id],
            )
            .map_err(sql_err)?;
            Ok(())
        });
        assert_eq!(kind(t.m.readd(Trio::id(&t.bob))), ErrorKind::KeysMismatch);
        assert_eq!(t.log_len(), before);
    }

    /// bob holds root and db (Selected); db is deleted before his reset.
    fn selected_with_a_deleted_credential(t: &Trio) {
        t.add(&t.bob, MemberRole::Editor, selected(&[&t.root, &t.db]))
            .unwrap();
        t.ada_core.delete_credential(t.db.clone()).unwrap();
        eventually("the deletion reached the server", || {
            t.ada_core.clone().sync().status().unwrap().pending == 0
        });
    }

    #[test]
    fn a_selected_member_with_a_deleted_credential_is_re_added_and_opens_the_vault() {
        let t = trio();
        selected_with_a_deleted_credential(&t);
        let d_new = Device::new("Bob's new Mac");
        let bob_new = bob_asks(&t, &d_new);
        admin_approves(&t, &bob_new);
        t.m.pending_recovers().unwrap();
        t.m.readd(Trio::id(&t.bob)).unwrap();
        t.attach(&bob_new, &d_new, &["root login"]);
    }

    #[test]
    fn a_selected_member_with_a_deleted_credential_is_re_granted_by_a_holder() {
        let t = trio();
        t.h.admin(admin::change_recovery_admin(
            &t.h.server.state,
            &AuditActor::cli(),
            t.h.user.id,
            true,
        ))
        .unwrap();
        let code = t.ada.set_up_recovery().unwrap();
        t.ada.confirm_break_glass_code(code).unwrap();
        t.m.set_recovery(true).unwrap();
        selected_with_a_deleted_credential(&t);
        let d_new = Device::new("Bob's new Mac");
        let bob_new = bob_asks(&t, &d_new);
        holder_approves(&t, &bob_new);
        // The holder's pass re-granted him: nothing waits for a Manager.
        assert!(t.m.pending_recovers().unwrap().is_empty());
        let log = t.ada_core.stored_trust().unwrap().log;
        assert_eq!(
            log.last().unwrap().signer(),
            halo_vault_log::RECOVERY_SIGNER
        );
        t.attach(&bob_new, &d_new, &["root login"]);
    }

    #[test]
    fn nothing_is_sealed_to_replaced_keys_before_the_re_add() {
        let (t, _, _) = with_recovery_key();
        let d_new = Device::new("Bob's new Mac");
        let bob_new = bob_asks(&t, &d_new);
        holder_approves(&t, &bob_new);
        // A search moves ada's pin through the signed reset...
        let found = t.m.search_users("bob".into()).unwrap();
        assert!(matches!(found[0].trust, KeyTrust::KeysReset { .. }));
        // ...but this vault still names bob's old keys: shown as changed,
        // and nothing is sealed to them.
        assert_eq!(t.member(&t.bob).unwrap().trust, KeyTrust::KeyChanged);
        let before = t.log_len();
        let refused =
            t.m.rotate_vault(crate::server_members::RotationReason::Removed)
                .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Invalid, "{refused}");
        assert!(
            refused.to_string().contains("Re-add or remove bob"),
            "{refused}"
        );
        let changed =
            t.m.change(Trio::id(&t.bob), MemberRole::Viewer, all())
                .unwrap_err();
        assert!(
            changed.to_string().contains("Re-add or remove bob"),
            "{changed}"
        );
        assert_eq!(t.log_len(), before);
        assert!(t.info().rotation_due);

        // The re-add goes through, and then the rotation does.
        t.m.pending_recovers().unwrap();
        t.m.readd(Trio::id(&t.bob)).unwrap();
        assert!(matches!(
            t.member(&t.bob).unwrap().trust,
            KeyTrust::KeysReset { .. }
        ));
        t.m.rotate_vault(crate::server_members::RotationReason::Recovered)
            .unwrap();
        assert!(!t.info().rotation_due);
    }
}
