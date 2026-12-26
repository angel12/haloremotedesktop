//! Recovery fixtures shared by API and web tests.
use super::browser::Browser;
use super::shared::{next_event, Account, Socket};
use super::{client, keys_for};
use halo_core_vault::{seal_recovery_seed, RecoverySeed, UserKeyPair};
use halo_server::store::audit::{self as audit_store, AuditFilter, AuditRow, Verification};
use halo_server::testing::{TestServer, TestUser};
use halo_server::{admin, audit::AuditActor};
use halo_server_api::{
    ApproveRequest, Blob, MyRecoveryRequest, PutRecoveryKey, RecoveryRequestBody, RefreshRequest,
    SignInResponse, StreamEvent,
};
use halo_vault_log::{KeyResetStatement, PublicKeys};
use uuid::Uuid;

pub fn sealed_for(account: &Account, seed: &RecoverySeed) -> Blob {
    Blob(seal_recovery_seed(&account.keys.public(), account.id(), seed).unwrap())
}

pub fn put_body(account: &Account, seed: &RecoverySeed) -> PutRecoveryKey {
    let public = seed.key_pair().public();
    PutRecoveryKey {
        public_x25519: Blob(public.x25519.to_vec()),
        public_ed25519: Blob(public.ed25519.to_vec()),
        sealed_seed: sealed_for(account, seed),
    }
}

pub async fn set_flag(server: &TestServer, user: Uuid, on: bool) {
    admin::change_recovery_admin(&server.state, &AuditActor::cli(), user, on)
        .await
        .unwrap();
}

pub async fn set_up_key(server: &TestServer, account: &Account, seed: &RecoverySeed) {
    set_flag(server, account.id(), true).await;
    assert_eq!(
        account
            .put("/recovery/key", &put_body(account, seed))
            .await
            .status(),
        201
    );
}

pub async fn first_holder(server: &TestServer, name: &str, seed: &RecoverySeed) -> Account {
    let account = Account::new(server, name).await;
    set_up_key(server, &account, seed).await;
    account
}

/// Fresh keys for a request, unrelated to the account's own.
pub fn new_keys() -> UserKeyPair {
    keys_for(Uuid::new_v4())
}

pub fn body(keys: &UserKeyPair) -> RecoveryRequestBody {
    let public = keys.public();
    RecoveryRequestBody {
        public_x25519: Blob(public.x25519.to_vec()),
        public_ed25519: Blob(public.ed25519.to_vec()),
        wrapped_by_passphrase: Blob(vec![21; 100]),
        wrapped_by_recovery: Blob(vec![22; 100]),
    }
}

pub async fn create(account: &Account, keys: &UserKeyPair) -> MyRecoveryRequest {
    let resp = account.post("/me/recovery-request", &body(keys)).await;
    assert_eq!(resp.status(), 201, "{:?}", resp.text().await);
    resp.json().await.unwrap()
}

pub async fn mine(account: &Account) -> MyRecoveryRequest {
    let resp = account.get("/me/recovery-request").await;
    assert_eq!(resp.status(), 200);
    resp.json().await.unwrap()
}

/// A `key_reset` statement signed by `signer`.
pub fn statement(
    signer: &RecoverySeed,
    request_id: Uuid,
    user_id: Uuid,
    old: PublicKeys,
    new: PublicKeys,
) -> Blob {
    let st = KeyResetStatement {
        request_id,
        user_id,
        old,
        new,
        time: 1_700_000_200,
    };
    let signature = signer.key_pair().sign(&st.signing_message());
    Blob(st.into_signed(signature).to_bytes())
}

pub async fn approve(holder: &Account, request: Uuid, statement: Blob) -> reqwest::Response {
    holder
        .post(
            &format!("/recovery/requests/{request}/approve"),
            &ApproveRequest { statement },
        )
        .await
}

pub async fn refresh(server: &TestServer, session: &SignInResponse) -> reqwest::Response {
    client()
        .post(server.api("/auth/refresh"))
        .json(&RefreshRequest {
            refresh: session.refresh.clone(),
        })
        .send()
        .await
        .unwrap()
}

pub async fn rows_newest_first(server: &TestServer, event: &str) -> Vec<AuditRow> {
    let filter = AuditFilter {
        event_prefix: Some(event.to_string()),
        ..AuditFilter::default()
    };
    let mut rows = server
        .state
        .db()
        .run(move |conn| audit_store::query(conn, &filter, None, 1000))
        .await
        .unwrap();
    rows.retain(|r| r.event == event);
    rows
}

/// Matching audit rows, oldest first.
pub async fn rows(server: &TestServer, event: &str) -> Vec<AuditRow> {
    let mut rows = rows_newest_first(server, event).await;
    rows.reverse();
    rows
}

pub async fn assert_chain(server: &TestServer) {
    let verified = server
        .state
        .db()
        .run(|conn| audit_store::verify(conn))
        .await
        .unwrap();
    assert!(
        matches!(verified, Verification::Intact { .. }),
        "{verified:?}"
    );
}

/// Every event that arrives until the stream goes quiet.
pub async fn drain(socket: &mut Socket) -> Vec<StreamEvent> {
    let mut events = Vec::new();
    while let Ok(Some(event)) =
        tokio::time::timeout(std::time::Duration::from_millis(500), next_event(socket)).await
    {
        events.push(event);
    }
    events
}

/// A signed-in admin for the web recovery flows.
pub struct WebAdmin {
    pub server: TestServer,
    pub root: TestUser,
    pub browser: Browser,
    pub csrf: String,
}

impl WebAdmin {
    pub async fn new() -> Self {
        let server = TestServer::start().await;
        let root = server.add_admin("root", "password-1").await;
        let mut browser = Browser::new(&server);
        browser.sign_in(&server, &root).await;
        let csrf = browser.csrf("/admin/users").await;
        Self {
            server,
            root,
            browser,
            csrf,
        }
    }

    /// The one event by root through the web admin about this target.
    pub async fn one(&self, event: &str, target: Uuid) -> AuditRow {
        let rows = rows_newest_first(&self.server, event).await;
        assert_eq!(rows.len(), 1, "{event}: {rows:?}");
        let row = rows.into_iter().next().unwrap();
        assert_eq!(row.actor_kind, "admin");
        assert_eq!(row.actor_id, Some(self.root.id));
        assert_eq!(row.target_id, Some(target));
        row
    }
}
