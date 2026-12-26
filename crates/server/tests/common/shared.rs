//! Shared-vault helpers: an account with real signing keys that builds and
//! posts signed log entries. The sealed keys it sends are dummy bytes: the
//! server stores them without opening them.
#![allow(dead_code)]

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use halo_core_vault::{commit_credential_key, UserKeyPair, VaultKey};
use halo_server::testing::TestServer;
use halo_server_api::{
    AppendLogRequest, AppendLogResponse, Blob, GrantKeys, LeaveRequest, LogResponse,
    MembersResponse, SealedCk, SignInResponse, StreamEvent, UserOut, UsersResponse, VaultList,
    VaultSummary,
};
use halo_vault_log::{CkCommitment, EntryBody, LogEntry, LogState, Role, Scope};
use reqwest::Response;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use uuid::Uuid;

use super::{client, create_vault_response, ensure_keys, keys_for, sign_entry, sign_in};

/// A signed-in user holding their [`keys_for`] key pair.
pub struct Account {
    api: String,
    pub name: String,
    pub session: SignInResponse,
    pub keys: UserKeyPair,
}

impl Account {
    /// Adds the user (password `password-1`), signs in and uploads the keys.
    pub async fn new(server: &TestServer, name: &str) -> Account {
        let user = server.add_user(name, "password-1").await;
        let session = sign_in(server, &user).await;
        Self::adopt(server, name, session, true).await
    }

    /// An account for a session that already exists (a directory user's),
    /// uploading its [`keys_for`] key pair only when `upload_keys`.
    pub async fn adopt(
        server: &TestServer,
        name: &str,
        session: SignInResponse,
        upload_keys: bool,
    ) -> Account {
        if upload_keys {
            ensure_keys(server, &session).await;
        }
        Account {
            api: server.api(""),
            name: name.into(),
            keys: keys_for(session.user_id),
            session,
        }
    }

    /// Uploads this account's key pair (if it has none).
    pub async fn upload_keys(&self) {
        super::ensure_keys_at(&self.api, &self.session).await;
    }

    pub fn id(&self) -> Uuid {
        self.session.user_id
    }

    pub async fn get(&self, path: &str) -> Response {
        client()
            .get(format!("{}{path}", self.api))
            .bearer_auth(&self.session.access)
            .send()
            .await
            .unwrap()
    }

    pub async fn post<T: serde::Serialize>(&self, path: &str, body: &T) -> Response {
        client()
            .post(format!("{}{path}", self.api))
            .bearer_auth(&self.session.access)
            .json(body)
            .send()
            .await
            .unwrap()
    }

    pub async fn put<T: serde::Serialize>(&self, path: &str, body: &T) -> Response {
        client()
            .put(format!("{}{path}", self.api))
            .bearer_auth(&self.session.access)
            .json(body)
            .send()
            .await
            .unwrap()
    }

    pub async fn delete(&self, path: &str) -> Response {
        client()
            .delete(format!("{}{path}", self.api))
            .bearer_auth(&self.session.access)
            .send()
            .await
            .unwrap()
    }

    /// Creates a server vault with a genesis (`cak_key_id` 2) and asserts it.
    pub async fn create_vault(&self, server: &TestServer, id: Uuid) -> VaultSummary {
        let resp = create_vault_response(server, &self.session, id).await;
        assert_eq!(resp.status(), 201);
        resp.json().await.unwrap()
    }

    /// A slice 2 vault: no log, `cak_key_id` 1, the account as owner.
    pub async fn create_legacy_vault(&self, server: &TestServer, id: Uuid) {
        let owner = self.id();
        server
            .state
            .db()
            .run(move |conn| halo_server::store::create_vault(conn, id, owner, &[1; 32], 1))
            .await
            .unwrap();
    }

    pub async fn vaults(&self) -> VaultList {
        self.get("/vaults").await.json().await.unwrap()
    }

    pub async fn log(&self, vault: Uuid) -> Vec<LogEntry> {
        let resp = self.get(&format!("/vaults/{vault}/log")).await;
        assert_eq!(resp.status(), 200);
        let log: LogResponse = resp.json().await.unwrap();
        log.entries
            .iter()
            .map(|b| LogEntry::from_bytes(b.as_bytes()).unwrap())
            .collect()
    }

    /// The vault's state after replaying the server's log.
    pub async fn state(&self, vault: Uuid) -> LogState {
        halo_vault_log::replay(vault, &self.log(vault).await).unwrap()
    }

    /// The entry carrying `body` that follows the server's log, signed by
    /// this account.
    pub async fn entry(&self, vault: Uuid, body: EntryBody) -> LogEntry {
        self.entry_by(self, vault, body).await
    }

    /// As [`entry`](Self::entry) but signed by `signer`, who needn't be able
    /// to read the log themselves (a non-member, say). The head is read with
    /// this account.
    pub async fn entry_by(&self, signer: &Account, vault: Uuid, body: EntryBody) -> LogEntry {
        let state = self.state(vault).await;
        sign_entry(
            &signer.keys,
            state.next_entry(signer.id(), 1_700_000_100, body),
        )
    }

    pub async fn post_log(
        &self,
        vault: Uuid,
        entry: &LogEntry,
        grant: Option<GrantKeys>,
    ) -> Response {
        self.post(
            &format!("/vaults/{vault}/log"),
            &AppendLogRequest {
                escrow: None,
                entry: Blob(entry.to_bytes().to_vec()),
                grant,
            },
        )
        .await
    }

    /// Builds the entry for `body` on the server's head and posts it.
    pub async fn append(&self, vault: Uuid, body: EntryBody, grant: Option<GrantKeys>) -> Response {
        let entry = self.entry(vault, body).await;
        self.post_log(vault, &entry, grant).await
    }

    /// As [`append`](Self::append), asserting 200.
    pub async fn append_ok(
        &self,
        vault: Uuid,
        body: EntryBody,
        grant: Option<GrantKeys>,
    ) -> AppendLogResponse {
        let resp = self.append(vault, body, grant).await;
        assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
        resp.json().await.unwrap()
    }

    pub async fn leave(&self, vault: Uuid) -> Response {
        let entry = self
            .entry(vault, EntryBody::Remove { user: self.id() })
            .await;
        self.post(
            &format!("/vaults/{vault}/leave"),
            &LeaveRequest {
                entry: Blob(entry.to_bytes().to_vec()),
            },
        )
        .await
    }

    pub async fn members(&self, vault: Uuid) -> MembersResponse {
        let resp = self.get(&format!("/vaults/{vault}/members")).await;
        assert_eq!(resp.status(), 200);
        resp.json().await.unwrap()
    }

    pub async fn search(&self, query: &str) -> Vec<UserOut> {
        let resp = self.get(&format!("/users?q={query}")).await;
        assert_eq!(resp.status(), 200);
        resp.json::<UsersResponse>().await.unwrap().users
    }

    /// The body of an `add` of `other` with their real keys. The commitments
    /// are real commitments to dummy credential keys.
    pub fn add_body(&self, vault: Uuid, other: &Account, role: Role, scope: Scope) -> EntryBody {
        EntryBody::Add {
            user: other.id(),
            keys: super::log_keys(&other.keys),
            role,
            ck_commits: ck_commits(vault, &scope),
            scope,
            via_rules: Vec::new(),
        }
    }

    pub fn change_body(vault: Uuid, user: Uuid, role: Role, scope: Scope) -> EntryBody {
        EntryBody::Change {
            user,
            role,
            ck_commits: ck_commits(vault, &scope),
            scope,
            via_rules: Vec::new(),
        }
    }
}

/// Commitments to dummy credential keys for the ids of a Selected scope.
pub fn ck_commits(vault: Uuid, scope: &Scope) -> Vec<CkCommitment> {
    match scope {
        Scope::Selected(ids) => ids
            .iter()
            .map(|id| CkCommitment {
                credential_id: *id,
                commitment: commit_credential_key(&VaultKey::from_bytes([5; 32]), vault, *id),
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Sealed keys for `user`: a vault key, a CAK when `cak`, and a credential
/// key per id in `cks`.
pub fn grant_keys(user: Uuid, cak: bool, cks: &[Uuid]) -> GrantKeys {
    GrantKeys {
        user_id: user,
        wrapped_vk: Blob(vec![11; 48]),
        wrapped_cak: cak.then(|| Blob(vec![12; 48])),
        wrapped_cks: cks
            .iter()
            .map(|id| SealedCk {
                credential_id: *id,
                sealed: Blob(vec![13; 48]),
            })
            .collect(),
    }
}

/// A stream connection.
pub type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// How long [`next_event`] waits.
const WAIT: Duration = Duration::from_secs(5);

/// Connects to `/stream`, authenticates as `session` and waits for `ready`.
pub async fn open_stream(server: &TestServer, session: &SignInResponse) -> Socket {
    let (mut socket, _) = tokio_tungstenite::connect_async(server.stream_url())
        .await
        .unwrap();
    let auth = serde_json::json!({ "access": session.access }).to_string();
    socket.send(Message::Text(auth.into())).await.unwrap();
    assert_eq!(
        next_event(&mut socket).await,
        Some(StreamEvent::Ready { ready: true })
    );
    socket
}

/// Wait for one event or closure under a single deadline, including pings.
pub async fn next_event(socket: &mut Socket) -> Option<StreamEvent> {
    tokio::time::timeout(WAIT, async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Text(text))) => return Some(serde_json::from_str(&text).unwrap()),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                Some(Ok(Message::Close(_))) | None => return None,
                other => panic!("expected a stream event or close, received {other:?}"),
            }
        }
    })
    .await
    .expect("timed out waiting for a stream event or close")
}

/// Asserts nothing arrives within a short while.
pub async fn assert_quiet(socket: &mut Socket) {
    let waited = tokio::time::timeout(Duration::from_millis(300), socket.next()).await;
    assert!(waited.is_err(), "unexpected stream message: {waited:?}");
}

/// Ada adds `user` with the keys the scope needs (a CAK for All, a
/// credential key per selected id).
pub async fn add(ada: &Account, vault: Uuid, user: &Account, role: Role, scope: Scope) {
    let grant = match &scope {
        Scope::All => grant_keys(user.id(), true, &[]),
        Scope::None => grant_keys(user.id(), false, &[]),
        Scope::Selected(ids) => grant_keys(user.id(), false, ids),
    };
    let body = ada.add_body(vault, user, role, scope);
    ada.append_ok(vault, body, Some(grant)).await;
}
