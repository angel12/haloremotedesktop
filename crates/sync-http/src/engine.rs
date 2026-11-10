//! The sync engine as `sync-http` sees it: the passive engine in
//! `halo-ffi` (`SyncEngine`) behind a small trait, so the loops can be
//! tested without UniFFI or a vault.
//!
//! Versions are the server's `seq`, carried as the engine's opaque
//! `version`: 8 bytes, big-endian ([`seq_to_version`]).

/// A record from the server, for `apply_remote` / `resolve_conflict`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incoming {
    pub id: String,
    pub rtype: String,
    pub schema: u32,
    /// [`seq_to_version`] of the server's `seq`.
    pub version: Vec<u8>,
    pub envelope: Vec<u8>,
}

/// A record to send, from `outgoing`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub id: String,
    pub rtype: String,
    pub schema: u32,
    /// The version last seen from the server; `None` for a new record.
    pub version: Option<Vec<u8>>,
    pub envelope: Vec<u8>,
    pub deleted: bool,
    pub generation: u64,
    /// The key generation the envelope is sealed under (the vault's
    /// `key_id`); 0 for a personal overlay record. The server answers
    /// `stale_key` for a lower one and `forbidden` for a higher one.
    pub key_id: u32,
}

/// An engine call failed (storage, a locked vault, ...). The loop stops and
/// tries again later; nothing is lost.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct EngineError(pub String);

/// The calls the pull and push loops make. Implemented by `halo-ffi` over
/// `SyncEngine`; every method is quick, synchronous local work.
pub trait Engine: Send + Sync {
    /// The bytes last given to [`Engine::save_state`].
    fn load_state(&self) -> Result<Option<Vec<u8>>, EngineError>;
    fn save_state(&self, state: Vec<u8>) -> Result<(), EngineError>;
    /// Up to `limit` ids waiting to upload, leaving out `excluded`.
    fn pending(&self, limit: u32, excluded: &[String]) -> Result<Vec<String>, EngineError>;
    /// The record to send for `id`, or `None` when nothing needs sending.
    fn outgoing(&self, id: &str) -> Result<Option<Outgoing>, EngineError>;
    fn apply_remote(&self, records: Vec<Incoming>) -> Result<(), EngineError>;
    fn remote_deleted(&self, ids: Vec<String>) -> Result<(), EngineError>;
    /// True when `id` was edited again meanwhile (it stays pending).
    fn push_succeeded(
        &self,
        id: &str,
        version: Vec<u8>,
        generation: u64,
    ) -> Result<bool, EngineError>;
    fn delete_succeeded(&self, id: &str) -> Result<bool, EngineError>;
    /// The server holds a newer copy: merge it (the engine queues `id` again
    /// if the merge differs from the server's copy).
    fn resolve_conflict(&self, id: &str, server: Incoming) -> Result<(), EngineError>;
    /// Starts over: forgets every server version and the saved state and
    /// queues every record (the server lost changes it had acknowledged).
    fn reset(&self) -> Result<(), EngineError>;

    /// The server refused the push of `id` because it was sealed under an
    /// older key generation: the vault is now at `server_key_id`. The record
    /// stays pending and is not retried until the engine holds that key (the
    /// driver pauses the vault, see [`Engine::holds_key`]). The default does
    /// nothing.
    fn stale_key(&self, id: &str, server_key_id: u32) -> Result<(), EngineError> {
        let _ = (id, server_key_id);
        Ok(())
    }

    /// The server refused the push of `id` because this member may not write
    /// it any more (a role or scope change). The record stays pending; the
    /// engine decides whether to revert it to the server's copy. The push
    /// doesn't offer it again in the same call. The default does nothing.
    fn forbidden(&self, id: &str) -> Result<(), EngineError> {
        let _ = id;
        Ok(())
    }

    /// True when the engine can seal and open records under vault key
    /// generation `key_id` (or a newer one). After a `rekeyed` event or a
    /// `stale_key` push result, the driver holds back the vault's pull and
    /// push until this is true, re-checking whenever `ServerSync::keys_changed`
    /// is called. The default is always true: an engine that doesn't track
    /// key generations never pauses.
    fn holds_key(&self, key_id: u32) -> bool {
        let _ = key_id;
        true
    }
}

/// The engine `version` for a server `seq`.
pub fn seq_to_version(seq: u64) -> Vec<u8> {
    seq.to_be_bytes().to_vec()
}

/// The `base_seq` for a version: 0 when absent or not 8 bytes (e.g. a stale
/// CloudKit tag), which the server treats as "new".
pub fn version_to_seq(version: Option<&[u8]>) -> u64 {
    version
        .and_then(|v| <[u8; 8]>::try_from(v).ok())
        .map(u64::from_be_bytes)
        .unwrap_or(0)
}

/// What `save_state` stores for a server vault.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerState {
    /// The `next_cursor` of the last `/changes` page applied.
    pub cursor: u64,
    /// The server's `store_epoch` the cursor belongs to (`None` until the
    /// first page that carried one).
    pub epoch: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Wire {
    server_cursor: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    server_epoch: Option<String>,
}

impl ServerState {
    /// Unknown or foreign bytes (an iCloud engine's state) read as cursor 0.
    pub fn decode(bytes: Option<&[u8]>) -> ServerState {
        bytes
            .and_then(|b| serde_json::from_slice::<Wire>(b).ok())
            .map(|w| ServerState {
                cursor: w.server_cursor,
                epoch: w.server_epoch,
            })
            .unwrap_or_default()
    }

    pub fn encode(&self) -> Vec<u8> {
        serde_json::to_vec(&Wire {
            server_cursor: self.cursor,
            server_epoch: self.epoch.clone(),
        })
        .expect("the state always serializes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_carry_seq_big_endian() {
        assert_eq!(seq_to_version(258), vec![0, 0, 0, 0, 0, 0, 1, 2]);
        assert_eq!(version_to_seq(Some(&seq_to_version(u64::MAX))), u64::MAX);
        assert_eq!(version_to_seq(None), 0);
        assert_eq!(version_to_seq(Some(b"ck-system-fields")), 0);
    }

    #[test]
    fn state_round_trips_and_tolerates_foreign_bytes() {
        let s = ServerState {
            cursor: 42,
            epoch: None,
        };
        assert_eq!(s.encode(), br#"{"server_cursor":42}"#);
        assert_eq!(ServerState::decode(Some(&s.encode())), s);
        let s = ServerState {
            cursor: 7,
            epoch: Some("ab12".into()),
        };
        assert_eq!(ServerState::decode(Some(&s.encode())), s);
        assert_eq!(ServerState::decode(None), ServerState::default());
        assert_eq!(
            ServerState::decode(Some(b"\x01\x02bplist")),
            ServerState::default()
        );
    }
}
