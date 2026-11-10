//! A small in-memory engine with the sync engine's contract, and helpers
//! for tests against an in-process server.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use halo_core_vault::UserKeyPair;
use halo_server::testing::{TestServer, TestUser};
use halo_server_api::{
    Blob, CreateVaultRequest, DeviceInfo, KeyPair, SignInRequest, SignInResponse,
};
use halo_sync_http::{
    ApiClient, Engine, EngineError, Incoming, Outgoing, ServerUrl, Session, TokenSink,
};
use halo_vault_log::{genesis_entry, PublicKeys};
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
        self.inner.lock().unwrap().state = Some(state);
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
            rtype: "node".into(),
            schema: 2,
            version: r.version.clone(),
            envelope: r.envelope.clone(),
            deleted: r.deleted,
            generation: *g,
        }))
    }
    fn apply_remote(&self, records: Vec<Incoming>) -> Result<(), EngineError> {
        let mut i = self.inner.lock().unwrap();
        check(&i)?;
        for r in records {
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
}

impl Observer {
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
        stream_idle: Duration::from_secs(5),
    }
}

/// A TCP proxy in front of the server that can refuse WebSocket upgrades
/// and cut open connections (a dropped stream), while plain requests pass.
pub struct Proxy {
    pub url: String,
    block_ws: Arc<std::sync::atomic::AtomicBool>,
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
        let (b, c) = (block_ws.clone(), conns.clone());
        let accept = tokio::spawn(async move {
            while let Ok((mut down, _)) = listener.accept().await {
                let b = b.clone();
                let task = tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let Ok(n) = down.read(&mut buf).await else {
                        return;
                    };
                    let head = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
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
