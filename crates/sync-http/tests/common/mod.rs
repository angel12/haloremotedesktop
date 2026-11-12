//! A small in-memory engine with the sync engine's contract, and helpers
//! for tests against an in-process server.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use halo_core_vault::UserKeyPair;
use halo_server::testing::{TestServer, TestUser};
use halo_server_api::{
    AppendLogRequest, AppendLogResponse, Blob, CommitRotationRequest, CreateVaultRequest,
    DeviceInfo, GrantKeys, KeyPair, SignInRequest, SignInResponse, StageRequest, StagedRecord,
    StartRotationRequest,
};
use halo_sync_http::{
    ApiClient, Engine, EngineError, Incoming, Outgoing, ServerUrl, Session, TokenSink,
};
use halo_vault_log::{
    genesis_entry, replay, EntryBody, LogEntry, LogState, PublicKeys, Role, Scope, UnsignedEntry,
};
use uuid::Uuid;

#[derive(Default)]
pub struct Sink {
    pub saved: Mutex<Vec<String>>,
}

impl TokenSink for Sink {
    fn save_refresh_token(&self, token: &str) -> Result<(), String> {
        self.saved.lock().unwrap().push(token.to_owned());
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rec {
    pub envelope: Vec<u8>,
    pub deleted: bool,
    pub version: Option<Vec<u8>>,
}

#[derive(Default)]
pub struct Inner {
    pub state: Option<Vec<u8>>,
    pub records: BTreeMap<String, Rec>,
    /// id -> generation
    pub dirty: BTreeMap<String, u64>,
    pub generation: u64,
    pub conflicts: Vec<String>,
    pub fail: bool,
    /// The `key_id` sent with pushed records (`None`: 1).
    pub key_id: Option<u32>,
    /// The newest key generation held (`None`: every one, so no pause).
    pub held: Option<u32>,
    /// `stale_key` reports: (id, the server's key_id).
    pub stale: Vec<(String, u32)>,
    pub forbidden: Vec<String>,
    /// Every id given to `apply_remote`, in order.
    pub applied: Vec<String>,
    pub rtype: Option<String>,
    /// Every state given to `save_state`, in order.
    pub saved: Vec<Vec<u8>>,
}

/// Merges by keeping the local copy when it has unsent edits (and queuing
/// it again), like the real engine's "newer clock wins" for the tests' edits.
#[derive(Default)]
pub struct FakeEngine {
    pub inner: Mutex<Inner>,
}

impl FakeEngine {
    pub fn edit(&self, id: &str, envelope: &[u8]) {
        let mut i = self.inner.lock().unwrap();
        let version = i.records.get(id).and_then(|r| r.version.clone());
        i.records.insert(
            id.to_owned(),
            Rec {
                envelope: envelope.to_vec(),
                deleted: false,
                version,
            },
        );
        i.generation += 1;
        let g = i.generation;
        i.dirty.insert(id.to_owned(), g);
    }

    pub fn delete(&self, id: &str) {
        let mut i = self.inner.lock().unwrap();
        if let Some(r) = i.records.get_mut(id) {
            r.deleted = true;
        }
        i.generation += 1;
        let g = i.generation;
        i.dirty.insert(id.to_owned(), g);
    }

    pub fn envelope(&self, id: &str) -> Option<Vec<u8>> {
        let i = self.inner.lock().unwrap();
        i.records
            .get(id)
            .filter(|r| !r.deleted)
            .map(|r| r.envelope.clone())
    }

    /// Seals pushed records under key generation `key_id`.
    pub fn set_key_id(&self, key_id: u32) {
        self.inner.lock().unwrap().key_id = Some(key_id);
    }

    /// Holds keys up to generation `key_id` (what `holds_key` answers from).
    pub fn hold_key(&self, key_id: u32) {
        self.inner.lock().unwrap().held = Some(key_id);
    }

    /// Pushes records as this `rtype` (default `node`).
    pub fn set_rtype(&self, rtype: &str) {
        self.inner.lock().unwrap().rtype = Some(rtype.to_owned());
    }

    pub fn applied(&self) -> Vec<String> {
        self.inner.lock().unwrap().applied.clone()
    }

    pub fn pending_count(&self) -> usize {
        self.inner.lock().unwrap().dirty.len()
    }
}

fn check(i: &Inner) -> Result<(), EngineError> {
    if i.fail {
        Err(EngineError("the vault is locked".into()))
    } else {
        Ok(())
    }
}

impl Engine for FakeEngine {
    fn load_state(&self) -> Result<Option<Vec<u8>>, EngineError> {
        Ok(self.inner.lock().unwrap().state.clone())
    }
    fn save_state(&self, state: Vec<u8>) -> Result<(), EngineError> {
        let mut i = self.inner.lock().unwrap();
        i.saved.push(state.clone());
        i.state = Some(state);
        Ok(())
    }
    fn pending(&self, limit: u32, excluded: &[String]) -> Result<Vec<String>, EngineError> {
        let i = self.inner.lock().unwrap();
        check(&i)?;
        Ok(i.dirty
            .keys()
            .filter(|k| !excluded.contains(k))
            .take(limit as usize)
            .cloned()
            .collect())
    }
    fn outgoing(&self, id: &str) -> Result<Option<Outgoing>, EngineError> {
        let i = self.inner.lock().unwrap();
        let (Some(g), Some(r)) = (i.dirty.get(id), i.records.get(id)) else {
            return Ok(None);
        };
        Ok(Some(Outgoing {
            id: id.to_owned(),
            rtype: i.rtype.clone().unwrap_or_else(|| "node".into()),
            schema: 2,
            version: r.version.clone(),
            envelope: r.envelope.clone(),
            deleted: r.deleted,
            generation: *g,
            key_id: i.key_id.unwrap_or(1),
        }))
    }
    fn apply_remote(&self, records: Vec<Incoming>) -> Result<(), EngineError> {
        let mut i = self.inner.lock().unwrap();
        check(&i)?;
        for r in records {
            i.applied.push(r.id.clone());
            if i.dirty.contains_key(&r.id) {
                if let Some(local) = i.records.get_mut(&r.id) {
                    local.version = Some(r.version);
                    continue;
                }
            }
            i.records.insert(
                r.id,
                Rec {
                    envelope: r.envelope,
                    deleted: false,
                    version: Some(r.version),
                },
            );
        }
        Ok(())
    }
    fn remote_deleted(&self, ids: Vec<String>) -> Result<(), EngineError> {
        let mut i = self.inner.lock().unwrap();
        check(&i)?;
        for id in ids {
            i.records.remove(&id);
            i.dirty.remove(&id);
        }
        Ok(())
    }
    fn push_succeeded(
        &self,
        id: &str,
        version: Vec<u8>,
        generation: u64,
    ) -> Result<bool, EngineError> {
        let mut i = self.inner.lock().unwrap();
        if let Some(r) = i.records.get_mut(id) {
            r.version = Some(version);
        }
        if i.dirty.get(id) == Some(&generation) {
            i.dirty.remove(id);
            Ok(false)
        } else {
            Ok(true)
        }
    }
    fn delete_succeeded(&self, id: &str) -> Result<bool, EngineError> {
        let mut i = self.inner.lock().unwrap();
        i.records.remove(id);
        i.dirty.remove(id);
        Ok(false)
    }
    fn reset(&self) -> Result<(), EngineError> {
        let mut i = self.inner.lock().unwrap();
        i.state = None;
        let ids: Vec<String> = i.records.keys().cloned().collect();
        for id in ids {
            if let Some(r) = i.records.get_mut(&id) {
                r.version = None;
            }
            i.generation += 1;
            let g = i.generation;
            i.dirty.insert(id, g);
        }
        Ok(())
    }
    fn stale_key(&self, id: &str, server_key_id: u32) -> Result<(), EngineError> {
        self.inner
            .lock()
            .unwrap()
            .stale
            .push((id.to_owned(), server_key_id));
        Ok(())
    }
    fn forbidden(&self, id: &str) -> Result<(), EngineError> {
        self.inner.lock().unwrap().forbidden.push(id.to_owned());
        Ok(())
    }
    fn holds_key(&self, key_id: u32) -> bool {
        self.inner.lock().unwrap().held.is_none_or(|h| h >= key_id)
    }
    fn resolve_conflict(&self, id: &str, server: Incoming) -> Result<(), EngineError> {
        let mut i = self.inner.lock().unwrap();
        i.conflicts.push(id.to_owned());
        if let Some(r) = i.records.get_mut(id) {
            r.version = Some(server.version);
        }
        i.generation += 1;
        let g = i.generation;
        i.dirty.insert(id.to_owned(), g);
        Ok(())
    }
}

pub fn client(server: &TestServer) -> ApiClient {
    ApiClient::new(ServerUrl::parse(&server.url()).unwrap())
}

pub async fn sign_in(server: &TestServer, user: &TestUser, device: &str) -> SignInResponse {
    client(server)
        .sign_in(&SignInRequest {
            username: user.username.clone(),
            password: user.password.clone(),
            totp: server.totp(user),
            device: DeviceInfo {
                name: device.into(),
                platform: "macOS".into(),
            },
        })
        .await
        .unwrap()
}

pub async fn session(
    server: &TestServer,
    user: &TestUser,
    device: &str,
) -> (Arc<Session>, SignInResponse) {
    let resp = sign_in(server, user, device).await;
    let s = Session::signed_in(client(server), &resp, Arc::new(Sink::default()));
    (Arc::new(s), resp)
}

/// Creates a server vault for the signed-in user, with a real genesis signed
/// by a key pair derived from their id (uploaded first when they have none).
pub async fn create_vault(server: &TestServer, session: &SignInResponse) -> Uuid {
    let id = Uuid::new_v4();
    let api = client(server);
    let keys = UserKeyPair::from_private_bytes(&session.user_id.as_bytes().repeat(4)).unwrap();
    let public = keys.public();
    // A second vault for the same user finds the pair already there (409).
    let _ = api
        .put_key_pair(
            &session.access,
            &KeyPair {
                public_x25519: Blob(public.x25519.to_vec()),
                public_ed25519: Blob(public.ed25519.to_vec()),
                wrapped_by_passphrase: Blob(vec![3; 120]),
                wrapped_by_recovery: Blob(vec![4; 120]),
            },
        )
        .await;
    let unsigned = genesis_entry(
        id,
        0,
        session.user_id,
        PublicKeys {
            x25519: public.x25519,
            ed25519: public.ed25519,
        },
        1,
        [1; 32],
        2,
        [2; 32],
    );
    let signature = keys.sign(&unsigned.signing_message().unwrap());
    let genesis = unsigned.into_signed(signature).unwrap();
    api.create_vault(
        &session.access,
        &CreateVaultRequest {
            id,
            genesis: Blob(genesis.to_bytes().to_vec()),
            wrapped_vk: Blob(vec![7; 80]),
            wrapped_cak: Blob(vec![8; 80]),
        },
    )
    .await
    .unwrap();
    id
}

/// Records every state the driver reports.
#[derive(Default)]
pub struct Observer {
    pub server: Mutex<Vec<halo_sync_http::SyncState>>,
    pub vaults: Mutex<Vec<(Uuid, halo_sync_http::SyncState)>>,
    pub gone: Mutex<Vec<Uuid>>,
    pub events: Mutex<Vec<(Uuid, halo_sync_http::VaultEvent)>>,
    /// Vaults the server said have pending grants, in order.
    pub pending: Mutex<Vec<Uuid>>,
    /// Vaults the server said have pending recovers, in order.
    pub pending_recovers: Mutex<Vec<Uuid>>,
    /// Open-request counts sent to holders, in order.
    pub recovery_requests: Mutex<Vec<u32>>,
    /// Waiting-holder counts sent to holders, in order.
    pub recovery_holders: Mutex<Vec<u32>>,
    /// States of the user's own recovery request, in order.
    pub recovery_request: Mutex<Vec<halo_server_api::RequestState>>,
    /// How many times the stream became ready.
    pub ready: std::sync::atomic::AtomicUsize,
}

impl halo_sync_http::SyncObserver for Observer {
    fn server_state(&self, state: halo_sync_http::SyncState) {
        self.server.lock().unwrap().push(state);
    }
    fn vault_state(&self, vault: Uuid, state: halo_sync_http::SyncState) {
        self.vaults.lock().unwrap().push((vault, state));
    }
    fn vault_gone(&self, vault: Uuid) {
        self.gone.lock().unwrap().push(vault);
    }
    fn vault_event(&self, vault: Uuid, event: halo_sync_http::VaultEvent) {
        self.events.lock().unwrap().push((vault, event));
    }
    fn pending_grants(&self, vault: Uuid) {
        self.pending.lock().unwrap().push(vault);
    }
    fn pending_recovers(&self, vault: Uuid) {
        self.pending_recovers.lock().unwrap().push(vault);
    }
    fn recovery_requests(&self, count: u32) {
        self.recovery_requests.lock().unwrap().push(count);
    }
    fn recovery_holders(&self, count: u32) {
        self.recovery_holders.lock().unwrap().push(count);
    }
    fn recovery_request(&self, state: halo_server_api::RequestState) {
        self.recovery_request.lock().unwrap().push(state);
    }
    fn stream_ready(&self) {
        self.ready.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Observer {
    pub fn events(&self) -> Vec<halo_sync_http::VaultEvent> {
        self.events.lock().unwrap().iter().map(|e| e.1).collect()
    }

    pub fn last_server(&self) -> Option<halo_sync_http::SyncState> {
        self.server.lock().unwrap().last().cloned()
    }
}

/// Waits up to 10 s for `cond`.
pub async fn eventually(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while !cond() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// Fast timings for tests.
pub fn quick() -> halo_sync_http::Timing {
    use std::time::Duration;
    halo_sync_http::Timing {
        push_quiet: Duration::from_millis(100),
        poll_interval: Duration::from_millis(300),
        backoff_initial: Duration::from_millis(100),
        backoff_max: Duration::from_millis(400),
        ready_timeout: Duration::from_secs(5),
        // Longer than the test server's 30 s pings, or an idle stream
        // would be dropped and reopened over and over.
        stream_idle: Duration::from_secs(45),
    }
}

/// A TCP proxy in front of the server that can refuse WebSocket upgrades
/// and cut open connections (a dropped stream), while plain requests pass.
pub struct Proxy {
    pub url: String,
    block_ws: Arc<std::sync::atomic::AtomicBool>,
    /// Requests seen for `/auth/refresh`.
    pub refreshes: Arc<std::sync::atomic::AtomicUsize>,
    conns: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
    accept: tokio::task::JoinHandle<()>,
}

impl Proxy {
    pub async fn start(upstream: std::net::SocketAddr) -> Proxy {
        use std::sync::atomic::Ordering;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let block_ws = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let conns: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>> = Arc::default();
        let refreshes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (b, c, r) = (block_ws.clone(), conns.clone(), refreshes.clone());
        let accept = tokio::spawn(async move {
            while let Ok((mut down, _)) = listener.accept().await {
                let (b, r) = (b.clone(), r.clone());
                let task = tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let Ok(n) = down.read(&mut buf).await else {
                        return;
                    };
                    let head = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                    if head.contains("/auth/refresh") {
                        r.fetch_add(1, Ordering::SeqCst);
                    }
                    if b.load(Ordering::SeqCst) && head.contains("upgrade: websocket") {
                        return;
                    }
                    let Ok(mut up) = tokio::net::TcpStream::connect(upstream).await else {
                        return;
                    };
                    if up.write_all(&buf[..n]).await.is_err() {
                        return;
                    }
                    let _ = tokio::io::copy_bidirectional(&mut down, &mut up).await;
                });
                c.lock().unwrap().push(task);
            }
        });
        Proxy {
            url,
            block_ws,
            refreshes,
            conns,
            accept,
        }
    }

    /// Drops every open connection and refuses new streams.
    pub fn cut_streams(&self) {
        self.block_ws
            .store(true, std::sync::atomic::Ordering::SeqCst);
        for t in self.conns.lock().unwrap().drain(..) {
            t.abort();
        }
    }

    pub fn allow_streams(&self) {
        self.block_ws
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

// ---- shared vaults: members with real signing keys ----

/// The key pair the helpers derive for `user` (the same on every call).
pub fn keys_for(user: Uuid) -> UserKeyPair {
    UserKeyPair::from_private_bytes(&user.as_bytes().repeat(4)).unwrap()
}

pub fn log_keys(keys: &UserKeyPair) -> PublicKeys {
    let public = keys.public();
    PublicKeys {
        x25519: public.x25519,
        ed25519: public.ed25519,
    }
}

/// A signed-in user with their key pair uploaded, who builds signed log
/// entries and posts them through [`ApiClient`]. Sealed keys are dummy bytes:
/// the server stores them without opening them.
pub struct Member {
    pub api: ApiClient,
    pub resp: SignInResponse,
    pub keys: UserKeyPair,
}

impl Member {
    pub async fn new(server: &TestServer, name: &str) -> Member {
        let user = server.add_user(name, "password-1").await;
        let resp = sign_in(server, &user, "Mac").await;
        let keys = keys_for(resp.user_id);
        let public = keys.public();
        let api = client(server);
        api.put_key_pair(
            &resp.access,
            &KeyPair {
                public_x25519: Blob(public.x25519.to_vec()),
                public_ed25519: Blob(public.ed25519.to_vec()),
                wrapped_by_passphrase: Blob(vec![3; 120]),
                wrapped_by_recovery: Blob(vec![4; 120]),
            },
        )
        .await
        .unwrap();
        Member { api, resp, keys }
    }

    pub fn id(&self) -> Uuid {
        self.resp.user_id
    }

    pub fn access(&self) -> &str {
        &self.resp.access
    }

    /// A session for this member's sign-in (for the loops and the driver).
    pub fn session(&self, server: &TestServer) -> Arc<Session> {
        Arc::new(Session::signed_in(
            client(server),
            &self.resp,
            Arc::new(Sink::default()),
        ))
    }

    /// The vault's state, replayed from the server's log.
    pub async fn state(&self, vault: Uuid) -> LogState {
        let log = self.api.log(self.access(), vault, None).await.unwrap();
        let entries: Vec<LogEntry> = log
            .entries
            .iter()
            .map(|b| LogEntry::from_bytes(b.as_bytes()).unwrap())
            .collect();
        replay(vault, &entries).unwrap()
    }

    pub fn sign(&self, unsigned: UnsignedEntry) -> LogEntry {
        let signature = self.keys.sign(&unsigned.signing_message().unwrap());
        unsigned.into_signed(signature).unwrap()
    }

    /// The entry for `body` that follows the server's log, signed by this member.
    pub async fn entry(&self, vault: Uuid, body: EntryBody) -> LogEntry {
        let state = self.state(vault).await;
        self.sign(state.next_entry(self.id(), 1_700_000_100, body))
    }

    /// Creates a vault with a real genesis (`key_id` 1, `cak_key_id` 2).
    pub async fn create_vault(&self) -> Uuid {
        let id = Uuid::new_v4();
        let genesis = self.sign(genesis_entry(
            id,
            1_700_000_000,
            self.id(),
            log_keys(&self.keys),
            1,
            [1; 32],
            2,
            [2; 32],
        ));
        self.api
            .create_vault(
                self.access(),
                &CreateVaultRequest {
                    id,
                    genesis: blob(&genesis),
                    wrapped_vk: Blob(vec![1; 32]),
                    wrapped_cak: Blob(vec![2; 32]),
                },
            )
            .await
            .unwrap();
        id
    }

    /// Adds `other` as a Viewer with scope All (a CAK is sealed for them).
    pub async fn add_viewer(&self, vault: Uuid, other: &Member) -> AppendLogResponse {
        let body = EntryBody::Add {
            user: other.id(),
            keys: log_keys(&other.keys),
            role: Role::Viewer,
            scope: Scope::All,
            ck_commits: Vec::new(),
            via_rules: Vec::new(),
        };
        let entry = self.entry(vault, body).await;
        self.api
            .append_log(
                self.access(),
                vault,
                &AppendLogRequest {
                    escrow: None,
                    entry: blob(&entry),
                    grant: Some(GrantKeys {
                        user_id: other.id(),
                        wrapped_vk: Blob(vec![11; 48]),
                        wrapped_cak: Some(Blob(vec![12; 48])),
                        wrapped_cks: Vec::new(),
                    }),
                },
            )
            .await
            .unwrap()
    }

    /// Opens a rotation to the next key generation on the current head.
    pub async fn start_rotation(&self, vault: Uuid) -> Uuid {
        let state = self.state(vault).await;
        self.api
            .start_rotation(
                self.access(),
                vault,
                &StartRotationRequest {
                    new_key_id: state.key_id + 1,
                    base_seq: state.head_seq,
                },
            )
            .await
            .unwrap()
            .rotation_id
    }

    /// Stages every live record as the server sent it (dummy new envelopes).
    pub async fn stage_live(&self, vault: Uuid, rotation: Uuid) {
        let live = self
            .api
            .changes(self.access(), vault, 0, 1000)
            .await
            .unwrap()
            .records;
        let records = live
            .iter()
            .filter(|r| !r.deleted)
            .map(|r| StagedRecord {
                id: r.id.clone(),
                rtype: r.rtype.clone(),
                schema: r.schema,
                from_seq: r.seq,
                envelope: Blob(vec![7; 8]),
                deleted: false,
            })
            .collect();
        self.api
            .stage_records(self.access(), vault, rotation, &StageRequest { records })
            .await
            .unwrap();
    }

    /// The commit body: a signed `remove` for each of `remove`, then the
    /// rotate, with a grant (VK and CAK) for every member left.
    pub async fn commit_request(&self, vault: Uuid, remove: &[Uuid]) -> CommitRotationRequest {
        let mut state = self.state(vault).await;
        let mut bodies: Vec<EntryBody> = remove
            .iter()
            .map(|user| EntryBody::Remove { user: *user })
            .collect();
        bodies.push(EntryBody::Rotate {
            key_id: state.key_id + 1,
            vk_commit: [21; 32],
            cak_key_id: state.cak_key_id + 1,
            cak_commit: [22; 32],
            members: Vec::new(),
        });
        let mut entries = Vec::new();
        for body in bodies {
            let entry = self.sign(state.next_entry(self.id(), 1_700_000_200, body));
            state.apply(&entry).unwrap();
            entries.push(blob(&entry));
        }
        let grants = state
            .members
            .keys()
            .map(|user| GrantKeys {
                user_id: *user,
                wrapped_vk: Blob(vec![11; 48]),
                wrapped_cak: Some(Blob(vec![12; 48])),
                wrapped_cks: Vec::new(),
            })
            .collect();
        CommitRotationRequest {
            escrow: None,
            entries,
            grants,
        }
    }

    /// A whole rotation as the Manager (members must all have scope All):
    /// start, stage, commit, removing `remove`. Returns the new key generation.
    pub async fn rotate(&self, vault: Uuid, remove: &[Uuid]) -> u32 {
        let rotation = self.start_rotation(vault).await;
        self.stage_live(vault, rotation).await;
        let request = self.commit_request(vault, remove).await;
        self.api
            .commit_rotation(self.access(), vault, rotation, &request)
            .await
            .unwrap()
            .key_id
    }
}

pub fn blob(entry: &LogEntry) -> Blob {
    Blob(entry.to_bytes().to_vec())
}
