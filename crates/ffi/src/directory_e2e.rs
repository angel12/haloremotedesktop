//! Directory accounts through the FFI against an in-process server and
//! `halo-ldap-testserver` (spec 2026-11-10 §3.3, §3.4, §7.1): the two-step
//! sign-in, enrolment, the account's source, and the directory statuses.

use halo_ldap_testserver::{Directory, LdapTestServer, Profile, SEED_PASSWORD, SERVICE_PASSWORD};
use halo_server::store;
use halo_server_auth::{totp_at, TotpSecret};
use halo_server_ldap::{LdapSettings, Preset};

use crate::error::ErrorKind;
use crate::server_testing::{eventually, Device, Harness};
use crate::{
    AccountSource, ServerSignIn, ServerSignInOutcome, ServerStatus, ServerTotpEnrolment,
    TotpEnrolmentInfo,
};

/// Past the server's directory re-check interval (the access lifetime).
const STALE: i64 = 3601;

struct Env {
    h: Harness,
    ldap: LdapTestServer,
}

fn env(require_totp: bool) -> Env {
    let h = Harness::new();
    let dir = Directory::seeded(Profile::ActiveDirectory);
    let ldap = h.rt.block_on(LdapTestServer::start(dir.clone())).unwrap();
    let mut s = LdapSettings::preset_defaults(Preset::ActiveDirectory);
    s.enabled = true;
    s.urls = vec![ldap.url()];
    s.allow_unencrypted = true;
    s.bind_dn = dir.service_dn();
    s.bind_password = SERVICE_PASSWORD.to_string();
    s.user_base = format!("ou=people,{}", dir.base_dn());
    s.group_base = format!("ou=groups,{}", dir.base_dn());
    s.require_totp = require_totp;
    save(&h, &s);
    Env { h, ldap }
}

fn save(h: &Harness, s: &LdapSettings) {
    let s = s.clone();
    h.rt.block_on(async {
        h.server
            .state
            .db()
            .run(move |conn| store::put_ldap_settings(conn, &s))
            .await
            .unwrap();
        h.server.state.reload_directory().await.unwrap();
    });
}

fn code(h: &Harness, secret_base32: &str) -> String {
    let secret = TotpSecret::from_base32(secret_base32).unwrap();
    format!(
        "{:06}",
        totp_at(secret.as_bytes(), h.server.state.now() as u64)
    )
}

fn dana_form(h: &Harness, totp: &str) -> ServerSignIn {
    form_for(h, "dana", totp)
}

fn form_for(h: &Harness, username: &str, totp: &str) -> ServerSignIn {
    ServerSignIn {
        url: h.server.url(),
        username: username.into(),
        password: SEED_PASSWORD.into(),
        totp: totp.into(),
        device_name: "Mac".into(),
        platform: "test".into(),
    }
}

fn enrolment_info(outcome: ServerSignInOutcome) -> TotpEnrolmentInfo {
    match outcome {
        ServerSignInOutcome::TotpEnrolment { info } => info,
        other => panic!("expected an enrolment, got {other:?}"),
    }
}

#[test]
fn local_sign_in_is_unchanged_when_a_code_is_sent_and_asks_for_one_when_not() {
    let e = env(false);
    let mac = Device::new("Mac");
    let mut form = e.h.sign_in_form("Mac");
    let code = std::mem::take(&mut form.totp);
    let outcome = mac
        .registry
        .clone()
        .sign_in_to_server(form.clone())
        .unwrap();
    assert!(matches!(outcome, ServerSignInOutcome::TotpRequired));
    assert!(mac.registry.clone().server_accounts().unwrap().is_empty());

    form.totp = code;
    let signed = mac
        .registry
        .clone()
        .sign_in_to_server(form)
        .unwrap()
        .signed_in();
    assert!(!signed.has_key_pair);
    assert_eq!(signed.account.info().source, AccountSource::Local);
}

#[test]
fn a_directory_user_enrols_totp_in_the_app_and_cannot_change_the_password() {
    let e = env(true);
    let mac = Device::new("Mac");
    let info = enrolment_info(
        mac.registry
            .clone()
            .sign_in_to_server(dana_form(&e.h, ""))
            .unwrap(),
    );
    assert!(info.otpauth_uri.contains(&info.secret_base32));
    // Nothing is stored until the enrolment completes.
    assert!(mac.registry.clone().server_accounts().unwrap().is_empty());

    let wrong = ServerTotpEnrolment {
        url: e.h.server.url(),
        token: info.token.clone(),
        totp: "000000".into(),
        device_name: "Mac".into(),
        platform: "test".into(),
    };
    assert_eq!(
        mac.registry
            .clone()
            .enrol_totp_on_server(wrong)
            .unwrap_err()
            .kind(),
        ErrorKind::SignInFailed
    );
    // A wrong code spends the token: start over.
    let info = enrolment_info(
        mac.registry
            .clone()
            .sign_in_to_server(dana_form(&e.h, ""))
            .unwrap(),
    );
    let signed = mac
        .registry
        .clone()
        .enrol_totp_on_server(ServerTotpEnrolment {
            url: e.h.server.url(),
            token: info.token.clone(),
            totp: code(&e.h, &info.secret_base32),
            device_name: "Mac".into(),
            platform: "test".into(),
        })
        .unwrap();
    let a = signed.account.clone();
    a.set_listener(Some(mac.listener.clone()));
    assert!(!signed.has_key_pair);
    assert_eq!(a.info().source, AccountSource::Directory);
    assert_eq!(a.info().username, "dana");
    // The key pair is set up as for any account.
    a.setup_key_pair("pw".into()).unwrap();
    a.create_vault("Home".into()).unwrap();
    eventually("synced", || a.status() == ServerStatus::Synced);

    // Change password: refused, with the directory's message.
    let err = a
        .change_password("x".into(), "y".into(), "000000".into())
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotAllowed);
    assert_eq!(
        err.to_string(),
        "Your password is managed by your organisation's directory."
    );

    // The account survives a relaunch with its source.
    let mut mac = mac;
    mac.relaunch();
    let again = mac.registry.clone().server_accounts().unwrap();
    assert_eq!(again[0].info().source, AccountSource::Directory);

    // The token is single use; the next sign-in is asked for a code.
    assert!(mac
        .registry
        .clone()
        .enrol_totp_on_server(ServerTotpEnrolment {
            url: e.h.server.url(),
            token: info.token,
            totp: "123456".into(),
            device_name: "Mac".into(),
            platform: "test".into(),
        })
        .is_err());
    assert!(matches!(
        mac.registry
            .clone()
            .sign_in_to_server(dana_form(&e.h, ""))
            .unwrap(),
        ServerSignInOutcome::TotpRequired
    ));
}

#[test]
fn a_server_409_for_the_password_maps_to_the_same_refusal() {
    use halo_server_api::{ApiError, ErrorCode};
    let err = crate::server_account::from_client(
        halo_sync_http::ClientError::Api {
            status: 409,
            error: ApiError::new(ErrorCode::PasswordManagedByDirectory, "managed"),
        },
        "halo.test",
    );
    assert_eq!(err.kind(), ErrorKind::NotAllowed);
    assert_eq!(
        err.to_string(),
        "Your password is managed by your organisation's directory."
    );
}

#[test]
fn a_down_directory_at_refresh_shows_its_own_status_and_recovers() {
    let e = env(false);
    let mac = Device::new("Mac");
    let signed = mac
        .registry
        .clone()
        .sign_in_to_server(dana_form(&e.h, ""))
        .unwrap()
        .signed_in();
    let a = signed.account;
    a.set_listener(Some(mac.listener.clone()));
    // A vault gives the driver something to pull.
    a.setup_key_pair("pw".into()).unwrap();
    let entry = a.create_vault("Home".into()).unwrap();
    eventually("synced", || a.status() == ServerStatus::Synced);

    e.ldap.set_unreachable(true);
    e.h.server.clock.advance(STALE);
    a.sync_now();
    let host = a.info().host;
    // The vault's pull hit the refresh; the sign-in stays (no sign-out).
    eventually("directory unavailable", || {
        a.vault_status(entry.id.clone())
            == Some(ServerStatus::DirectoryUnavailable { host: host.clone() })
    });
    assert_ne!(a.status(), ServerStatus::SignedOut);

    e.ldap.set_unreachable(false);
    eventually("synced again", || {
        a.sync_now();
        a.status() == ServerStatus::Synced
            && a.vault_status(entry.id.clone()) == Some(ServerStatus::Synced)
    });
}

#[test]
fn directory_disabled_signs_the_account_out() {
    let e = env(false);
    let mac = Device::new("Mac");
    let a = mac
        .registry
        .clone()
        .sign_in_to_server(dana_form(&e.h, ""))
        .unwrap()
        .signed_in()
        .account;
    a.set_listener(Some(mac.listener.clone()));
    a.setup_key_pair("pw".into()).unwrap();
    a.create_vault("Home".into()).unwrap();
    eventually("synced", || a.status() == ServerStatus::Synced);

    let mut off = LdapSettings::preset_defaults(Preset::ActiveDirectory);
    off.enabled = false;
    save(&e.h, &off);
    e.h.server.clock.advance(STALE);
    a.sync_now();
    eventually("signed out", || a.status() == ServerStatus::SignedOut);
}

#[test]
fn records_written_before_directory_accounts_load_as_local() {
    let e = env(false);
    let mac = Device::new("Mac");
    let signed = mac
        .registry
        .clone()
        .sign_in_to_server(e.h.sign_in_form("Mac"))
        .unwrap()
        .signed_in();
    signed.account.sign_out();
    let path = mac.dir.path().join("servers.json");
    let mut file: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(file["accounts"][0]["source"], "local");
    file["accounts"][0]
        .as_object_mut()
        .unwrap()
        .remove("source");
    std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
    let mut mac = mac;
    mac.relaunch();
    let accounts = mac.registry.clone().server_accounts().unwrap();
    assert_eq!(accounts[0].info().source, AccountSource::Local);
}

#[test]
fn the_enrolment_secrets_are_redacted_in_debug_output() {
    let info = TotpEnrolmentInfo {
        token: "tok-secret".into(),
        secret_base32: "SECRETBASE32".into(),
        otpauth_uri: "otpauth://totp/x?secret=SECRETBASE32".into(),
    };
    let request = ServerTotpEnrolment {
        url: "https://halo.test".into(),
        token: "tok-secret".into(),
        totp: "123456".into(),
        device_name: "Mac".into(),
        platform: "test".into(),
    };
    let outcome = ServerSignInOutcome::TotpEnrolment { info: info.clone() };
    for text in [
        format!("{info:?}"),
        format!("{request:?}"),
        format!("{outcome:?}"),
    ] {
        assert!(!text.contains("tok-secret"), "{text}");
        assert!(!text.contains("SECRETBASE32"), "{text}");
        assert!(!text.contains("123456"), "{text}");
    }
}

fn enrolment(h: &Harness, info: &TotpEnrolmentInfo) -> ServerTotpEnrolment {
    ServerTotpEnrolment {
        url: h.server.url(),
        token: info.token.clone(),
        totp: code(h, &info.secret_base32),
        device_name: "Mac".into(),
        platform: "test".into(),
    }
}

/// Live (not revoked) devices of `username` on the server.
fn live_devices(h: &Harness, username: &str) -> usize {
    h.rt.block_on(halo_server::admin::list_devices(&h.server.state))
        .unwrap()
        .iter()
        .filter(|d| d.username == username && d.device.revoked_at.is_none())
        .count()
}

#[test]
fn a_token_this_registry_never_issued_is_refused_without_the_server() {
    let e = env(true);
    let mac = Device::new("Mac");
    let other = Device::new("iPhone");
    // The token is real, but another registry (device) issued it.
    let info = enrolment_info(
        other
            .registry
            .clone()
            .sign_in_to_server(dana_form(&e.h, ""))
            .unwrap(),
    );
    let err = mac
        .registry
        .clone()
        .enrol_totp_on_server(enrolment(&e.h, &info))
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::SignInFailed);
    assert_eq!(
        err.to_string(),
        "The authenticator setup expired. Sign in again to start over."
    );
    // Nothing was spent: the issuing registry can still finish it, and the
    // account is named as signed in with (trimmed).
    let signed = other
        .registry
        .clone()
        .enrol_totp_on_server(enrolment(&e.h, &info))
        .unwrap();
    assert_eq!(signed.account.info().username, "dana");
    // A made-up token is refused too.
    let fake = TotpEnrolmentInfo {
        token: "made-up".into(),
        ..info
    };
    assert_eq!(
        mac.registry
            .clone()
            .enrol_totp_on_server(enrolment(&e.h, &fake))
            .unwrap_err()
            .kind(),
        ErrorKind::SignInFailed
    );
}

#[test]
fn enrolling_for_another_account_on_the_same_server_is_refused() {
    let e = env(true);
    let mac = Device::new("Mac");
    let ada = mac
        .registry
        .clone()
        .sign_in_to_server(e.h.sign_in_form("Mac"))
        .unwrap()
        .signed_in();
    let info = enrolment_info(
        mac.registry
            .clone()
            .sign_in_to_server(form_for(&e.h, "eli", ""))
            .unwrap(),
    );
    let err = mac
        .registry
        .clone()
        .enrol_totp_on_server(enrolment(&e.h, &info))
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Invalid);
    assert!(err.to_string().contains("already has an account"), "{err}");
    // The device the enrolment registered was removed again.
    assert_eq!(live_devices(&e.h, "eli"), 0);
    let accounts = mac.registry.clone().server_accounts().unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].info().account_id, ada.account.info().account_id);
}

#[test]
fn enrolling_an_already_signed_in_account_revokes_its_old_session() {
    let e = env(false);
    let mac = Device::new("Mac");
    let first = mac
        .registry
        .clone()
        .sign_in_to_server(dana_form(&e.h, ""))
        .unwrap()
        .signed_in();
    let old_device = first.account.info().device_id;
    assert_eq!(live_devices(&e.h, "dana"), 1);

    // The server now wants a second factor dana hasn't enrolled.
    let mut on = LdapSettings::preset_defaults(Preset::ActiveDirectory);
    on.enabled = true;
    on.urls = vec![e.ldap.url()];
    on.allow_unencrypted = true;
    let dir = Directory::seeded(Profile::ActiveDirectory);
    on.bind_dn = dir.service_dn();
    on.bind_password = SERVICE_PASSWORD.to_string();
    on.user_base = format!("ou=people,{}", dir.base_dn());
    on.group_base = format!("ou=groups,{}", dir.base_dn());
    on.require_totp = true;
    save(&e.h, &on);
    let info = enrolment_info(
        mac.registry
            .clone()
            .sign_in_to_server(dana_form(&e.h, ""))
            .unwrap(),
    );
    let again = mac
        .registry
        .clone()
        .enrol_totp_on_server(enrolment(&e.h, &info))
        .unwrap();
    assert!(std::sync::Arc::ptr_eq(&again.account, &first.account));
    assert_ne!(again.account.info().device_id, old_device);
    eventually("the old device is revoked", || {
        live_devices(&e.h, "dana") == 1
    });
}

#[test]
fn a_directory_down_at_sign_in_has_its_own_error_kind() {
    let e = env(false);
    e.ldap.set_unreachable(true);
    let mac = Device::new("Mac");
    let err = mac
        .registry
        .clone()
        .sign_in_to_server(dana_form(&e.h, ""))
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::DirectoryUnavailable);
}
