//! A small in-memory engine with the sync engine's contract, and helpers
//! for tests against an in-process server.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use halo_server::testing::{TestServer, TestUser};
use halo_server_api::{Blob, CreateVaultRequest, DeviceInfo, SignInRequest, SignInResponse};
use halo_sync_http::{
    ApiClient, Engine, EngineError, Incoming, Outgoing, ServerUrl, Session, TokenSink,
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

pub async fn create_vault(server: &TestServer, access: &str) -> Uuid {
    let id = Uuid::new_v4();
    client(server)
        .create_vault(
            access,
            &CreateVaultRequest {
                id,
                wrapped_vk: Blob(vec![7; 80]),
            },
        )
        .await
        .unwrap();
    id
}
