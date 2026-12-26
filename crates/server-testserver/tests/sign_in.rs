//! The seeded account works with the app's client, using the code port.

use halo_core_vault::{UserKeyPair, UserPublicKeys};
use halo_server_api::{DeviceInfo, SignInRequest};
use halo_server_testserver::{
    TestHaloServer, BEA, DIRECTORY_PASSWORD, PASSPHRASE, PASSWORD, USERNAME, USERNAMES,
};
use halo_sync_http::{ApiClient, ServerUrl};
use tokio::io::AsyncReadExt;

#[tokio::test]
async fn the_seeded_user_signs_in_with_the_code_port() {
    let server = TestHaloServer::start(0).await.unwrap();
    let code = read_code(&server).await;
    assert_eq!(code.len(), 6);
    assert!(code.chars().all(|c| c.is_ascii_digit()));
    let api = ApiClient::new(ServerUrl::parse(&server.url()).unwrap());
    let request = |totp: String| SignInRequest {
        username: USERNAME.into(),
        password: PASSWORD.into(),
        totp,
        device: DeviceInfo {
            name: "UI test".into(),
            platform: "test".into(),
        },
    };
    let signed = api.sign_in(&request(code.clone())).await.unwrap();
    assert!(!signed.has_keypair);
    assert!(api.vaults(&signed.access).await.unwrap().vaults.is_empty());
    // The same code doesn't work twice; the port now waits for the next step.
    assert!(api.sign_in(&request(code.clone())).await.is_err());
    let started = std::time::Instant::now();
    let next = read_code(&server).await;
    assert_ne!(next, code);
    assert!(started.elapsed() <= std::time::Duration::from_secs(31));
    assert!(api.sign_in(&request(next)).await.is_ok());
}

async fn read_code(server: &TestHaloServer) -> String {
    let mut stream = tokio::net::TcpStream::connect(server.codes).await.unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).await.unwrap();
    text.trim().to_owned()
}

async fn sign_in_as(
    api: &ApiClient,
    server: &TestHaloServer,
    name: &str,
) -> halo_server_api::SignInResponse {
    api.sign_in(&SignInRequest {
        username: name.into(),
        password: PASSWORD.into(),
        totp: read_code(server).await,
        device: DeviceInfo {
            name: "UI test".into(),
            platform: "test".into(),
        },
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn all_three_users_sign_in_one_after_another_and_bea_is_findable() {
    let server = TestHaloServer::start(0).await.unwrap();
    let api = ApiClient::new(ServerUrl::parse(&server.url()).unwrap());
    let mut sessions = Vec::new();
    for name in USERNAMES {
        sessions.push(sign_in_as(&api, &server, name).await);
    }
    let has_keypair: Vec<bool> = sessions.iter().map(|s| s.has_keypair).collect();
    assert_eq!(has_keypair, [false, true, true]);

    let ada = &sessions[0];
    let found = api.users(&ada.access, "b").await.unwrap();
    assert_eq!(found.users.len(), 1);
    assert_eq!(found.users[0].username, BEA);

    // Without a key pair ada isn't listed, even for her own prefix.
    let everyone = api.users(&ada.access, "").await.unwrap();
    let mut names: Vec<_> = everyone.users.iter().map(|u| u.username.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["bea", "cy"]);

    // Bea's wrapped key pair opens with the public passphrase, and matches
    // the public keys the directory lists.
    let pair = api.key_pair(&sessions[1].access).await.unwrap().unwrap();
    assert_eq!(pair.public_x25519, found.users[0].public_x25519);
    assert_eq!(pair.public_ed25519, found.users[0].public_ed25519);
    let public = UserPublicKeys::from_slices(
        found.users[0].public_x25519.as_bytes(),
        found.users[0].public_ed25519.as_bytes(),
    )
    .unwrap();
    let opened = UserKeyPair::unwrap_with_passphrase(
        pair.wrapped_by_passphrase.as_bytes(),
        PASSPHRASE,
        &public,
    )
    .unwrap();
    assert_eq!(opened.public(), public);
}

async fn read_code_for(server: &TestHaloServer, name: &str) -> String {
    use tokio::io::AsyncWriteExt;
    let mut stream = tokio::net::TcpStream::connect(server.codes).await.unwrap();
    stream
        .write_all(format!("{name}\n").as_bytes())
        .await
        .unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).await.unwrap();
    text.trim().to_owned()
}

async fn post(
    server: &TestHaloServer,
    path: &str,
    body: serde_json::Value,
) -> (u16, serde_json::Value) {
    let response = reqwest::Client::new()
        .post(format!("{}/api/v1{path}", server.url()))
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    (status, response.json().await.unwrap())
}

#[tokio::test]
async fn dana_enrols_with_a_code_from_the_code_port_and_signs_in_again() {
    let server = TestHaloServer::start(0).await.unwrap();
    assert!(server.ldap_url().starts_with("ldap://localhost:"));
    let device = serde_json::json!({"name": "UI test", "platform": "test"});
    let sign_in = |totp: &str| {
        serde_json::json!({
            "username": "dana", "password": DIRECTORY_PASSWORD, "totp": totp, "device": device,
        })
    };

    // Nothing to enrol with yet.
    assert_eq!(read_code_for(&server, "dana").await, "ERR unknown user");

    let (status, body) = post(&server, "/auth/signin", sign_in("")).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (401, Some("totp_enrolment_required"))
    );
    let token = body["enrolment"]["token"].as_str().unwrap().to_owned();
    assert!(!body["enrolment"]["secret_base32"]
        .as_str()
        .unwrap()
        .is_empty());

    // Names match without regard to case, as at sign-in.
    let code = read_code_for(&server, "DANA").await;
    assert_eq!(code.len(), 6);
    let (status, body) = post(
        &server,
        "/auth/signin/enrol",
        serde_json::json!({"enrolment_token": token, "totp": code, "device": device}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["source"], "ldap");
    assert!(!body["access"].as_str().unwrap().is_empty());

    // Enrolled: without a code the server asks for one; a fresh code signs in.
    let (status, body) = post(&server, "/auth/signin", sign_in("")).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (401, Some("totp_required"))
    );
    let next = read_code_for(&server, "dana").await;
    assert_ne!(next, code);
    let (status, body) = post(&server, "/auth/signin", sign_in(&next)).await;
    assert_eq!(status, 200, "{body}");

    // The no-name protocol still answers for the local users.
    assert_eq!(read_code(&server).await.len(), 6);
}

#[tokio::test]
async fn cy_holds_the_recovery_seed() {
    use halo_core_vault::{open_recovery_seed, RecoverySeed};
    use halo_server_testserver::{break_glass_code, CY, RECOVERY_SEED};
    let server = TestHaloServer::start(0).await.unwrap();
    let seed = RecoverySeed::from_bytes(&RECOVERY_SEED).unwrap();
    assert_eq!(break_glass_code(), seed.break_glass_code().to_string());
    // Sign in as cy through the app's client.
    let api = ApiClient::new(ServerUrl::parse(&server.url()).unwrap());
    let totp = halo_server_testserver::next_code_for(&server.state, CY)
        .await
        .unwrap();
    let signed = api
        .sign_in(&SignInRequest {
            username: CY.into(),
            password: PASSWORD.into(),
            totp,
            device: DeviceInfo {
                name: "UI test".into(),
                platform: "test".into(),
            },
        })
        .await
        .unwrap();
    let key = api.recovery_key(&signed.access).await.unwrap();
    let public = seed.key_pair().public();
    assert_eq!(key.public_x25519.as_bytes(), &public.x25519[..]);
    assert_eq!(key.public_ed25519.as_bytes(), &public.ed25519[..]);
    let mine = api.my_recovery_seed(&signed.access).await.unwrap();
    // Open it with cy's key pair.
    let pair = api.key_pair(&signed.access).await.unwrap().unwrap();
    let cy_public = UserPublicKeys::from_slices(
        pair.public_x25519.as_bytes(),
        pair.public_ed25519.as_bytes(),
    )
    .unwrap();
    let cy_keys = UserKeyPair::unwrap_with_passphrase(
        pair.wrapped_by_passphrase.as_bytes(),
        PASSPHRASE,
        &cy_public,
    )
    .unwrap();
    let cy_id = signed.user_id;
    let opened = open_recovery_seed(&cy_keys, cy_id, mine.sealed_seed.as_bytes()).unwrap();
    assert_eq!(opened.as_bytes(), seed.as_bytes());
}
