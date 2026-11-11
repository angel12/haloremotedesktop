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
