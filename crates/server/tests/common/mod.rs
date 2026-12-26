//! Helpers shared by the API tests.
#![allow(dead_code)]

pub mod browser;
pub mod directory;
pub mod ldap;
pub mod recovery;
pub mod shared;

use halo_core_vault::UserKeyPair;
use halo_server::testing::{TestServer, TestUser};
use halo_server_api::{
    ApiError, Blob, CreateVaultRequest, DeviceInfo, ErrorCode, KeyPair, SignInRequest,
    SignInResponse,
};
use halo_vault_log::{genesis_entry, LogEntry, PublicKeys, UnsignedEntry};
use reqwest::{Client, Response, StatusCode};
use uuid::Uuid;

pub fn client() -> Client {
    Client::new()
}

pub fn sign_in_request(server: &TestServer, user: &TestUser) -> SignInRequest {
    SignInRequest {
        username: user.username.clone(),
        password: user.password.clone(),
        totp: server.totp(user),
        device: DeviceInfo {
            name: "Test Mac".into(),
            platform: "macOS".into(),
        },
    }
}

pub async fn sign_in(server: &TestServer, user: &TestUser) -> SignInResponse {
    let resp = client()
        .post(server.api("/auth/signin"))
        .json(&sign_in_request(server, user))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    resp.json().await.unwrap()
}

/// Asserts the status, the Halo-Api header and the error code.
pub async fn expect_error(resp: Response, status: u16, code: ErrorCode) -> ApiError {
    assert_eq!(resp.status().as_u16(), status);
    assert_eq!(resp.headers()["halo-api"], "4.0");
    let err: ApiError = resp.json().await.unwrap();
    assert_eq!(err.code, code, "{}", err.message);
    err
}

/// A user's key pair, the same on every call: the private bytes are the
/// user's id four times over. Tests need real signatures, not secrecy.
pub fn keys_for(user: Uuid) -> UserKeyPair {
    let seed: Vec<u8> = user.as_bytes().repeat(4);
    UserKeyPair::from_private_bytes(&seed).expect("64 private bytes")
}

/// The log's form of a key pair's public keys.
pub fn log_keys(keys: &UserKeyPair) -> PublicKeys {
    let public = keys.public();
    PublicKeys {
        x25519: public.x25519,
        ed25519: public.ed25519,
    }
}

/// `unsigned` signed with `keys`.
pub fn sign_entry(keys: &UserKeyPair, unsigned: UnsignedEntry) -> LogEntry {
    let signature = keys.sign(&unsigned.signing_message().expect("canonical entry"));
    unsigned.into_signed(signature).expect("canonical entry")
}

/// A genesis for `vault` created and signed by `user` with their
/// [`keys_for`] keys, committing to dummy vault and CAK keys.
pub fn genesis_for(user: Uuid, vault: Uuid, cak_key_id: u32) -> LogEntry {
    let keys = keys_for(user);
    sign_entry(
        &keys,
        genesis_entry(
            vault,
            1_700_000_000,
            user,
            log_keys(&keys),
            1,
            [1; 32],
            cak_key_id,
            [2; 32],
        ),
    )
}

/// Uploads the user's [`keys_for`] key pair (wrapped by dummy blobs), unless
/// they have one.
pub async fn ensure_keys(server: &TestServer, session: &SignInResponse) {
    ensure_keys_at(&server.api(""), session).await;
}

/// [`ensure_keys`] against the API base URL `api` (`TestServer::api("")`).
pub async fn ensure_keys_at(api: &str, session: &SignInResponse) {
    let keys = keys_for(session.user_id);
    let public = keys.public();
    let resp = client()
        .put(format!("{api}/me/keypair"))
        .bearer_auth(&session.access)
        .json(&KeyPair {
            public_x25519: Blob(public.x25519.to_vec()),
            public_ed25519: Blob(public.ed25519.to_vec()),
            wrapped_by_passphrase: Blob(vec![3; 120]),
            wrapped_by_recovery: Blob(vec![4; 120]),
        })
        .send()
        .await
        .unwrap();
    assert!(
        matches!(resp.status().as_u16(), 201 | 409),
        "key pair upload: {}",
        resp.status()
    );
}

/// `POST /vaults` with a real genesis from the session's user (uploading
/// their keys first): `wrapped_vk` is 32 bytes of 1, `wrapped_cak` 32 of 2.
pub async fn create_vault_response(
    server: &TestServer,
    session: &SignInResponse,
    id: Uuid,
) -> Response {
    create_vault_response_at(&server.api(""), session, id).await
}

/// [`create_vault_response`] against the API base URL `api`.
pub async fn create_vault_response_at(api: &str, session: &SignInResponse, id: Uuid) -> Response {
    ensure_keys_at(api, session).await;
    client()
        .post(format!("{api}/vaults"))
        .bearer_auth(&session.access)
        .json(&CreateVaultRequest {
            id,
            genesis: Blob(genesis_for(session.user_id, id, 2).to_bytes().to_vec()),
            wrapped_vk: Blob(vec![1; 32]),
            wrapped_cak: Blob(vec![2; 32]),
        })
        .send()
        .await
        .unwrap()
}

/// Create a real pause so the admin form carries a current approval token.
pub async fn pause_directory_sync(server: &TestServer) {
    use halo_server::directory_sync::{run_once, RunResult};
    use halo_server::store::{create_directory_user, SyncOutcome};
    let now = server.state.now();
    server
        .state
        .db()
        .run(move |conn| {
            for name in ["missing1", "missing2", "missing3"] {
                let id = Uuid::new_v4().simple().to_string();
                create_directory_user(conn, name, &id, "cn=missing", now)?;
            }
            Ok::<_, halo_server::StoreError>(())
        })
        .await
        .unwrap();
    let RunResult::Finished(status) = run_once(&server.state, false).await.unwrap() else {
        panic!("expected a completed sync");
    };
    assert_eq!(status.outcome, SyncOutcome::Paused);
}
