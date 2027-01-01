//! One vault's pull and push (spec 2026-11-08 §5.2): `/changes` from the
//! saved cursor into `apply_remote` / `remote_deleted`, and the engine's
//! pending changes out through `POST /records`.

use std::collections::HashMap;

use halo_server_api::{
    ErrorCode, PushRequest, PushResult, RecordIn, RecordOut, MAX_BATCH_RECORDS, MAX_CHANGES_LIMIT,
};
use uuid::Uuid;

use crate::engine::{seq_to_version, version_to_seq, Engine, EngineError, Incoming, ServerState};
use crate::{ClientError, Session};

/// Pushes stop at this many bytes of envelopes (the server takes 16 MiB).
const MAX_BATCH_BYTES: usize = 8 * 1024 * 1024;
/// Push rounds per call; conflicts re-queue records, the engine flags
/// records after repeated conflicts, and the next poke continues.
const MAX_PUSH_ROUNDS: usize = 20;

/// Why a pull or push stopped.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SyncError {
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error("sync engine: {0}")]
    Engine(#[from] EngineError),
    /// The vault was deleted on the server or this user lost access.
    #[error("the vault is no longer on the server")]
    VaultGone,
    /// The page holds records sealed under key generation `key_id`, which
    /// the engine doesn't hold ([`Engine::holds_key`]): the vault was rotated
    /// while this device was away. Nothing of the page was applied.
    #[error("the vault was re-keyed (key generation {key_id})")]
    NewKey { key_id: u32 },
}

impl SyncError {
    fn from_vault_call(e: ClientError) -> SyncError {
        match e.code() {
            Some(ErrorCode::NotFound | ErrorCode::Forbidden) => SyncError::VaultGone,
            _ => SyncError::Client(e),
        }
    }
}

/// What a pull did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PullReport {
    pub saved: usize,
    pub deleted: usize,
    pub cursor: u64,
    /// The server was behind the saved cursor (restored from a backup): the
    /// engine was reset and everything pulled again. Push next, so what the
    /// server lost is sent again.
    pub restarted: bool,
}

/// What a push did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PushReport {
    pub sent: usize,
    pub conflicts: usize,
    /// Records the server refused as sealed under an old key (they stay pending).
    pub stale_key: usize,
    /// The highest key generation the server named in a `stale_key` result.
    pub stale_key_id: Option<u32>,
    /// Write refusals reported to the engine because this member lacks permission.
    pub forbidden: usize,
}

fn incoming(r: &RecordOut) -> Incoming {
    Incoming {
        id: r.id.clone(),
        rtype: r.rtype.clone(),
        schema: r.schema,
        version: seq_to_version(r.seq),
        envelope: r.envelope.as_bytes().to_vec(),
    }
}

/// Pulls every change past the saved cursor, page by page, saving the
/// cursor after each applied page. A cursor ahead of the server's head
/// (`cursor_ahead`), or a page whose `store_epoch` differs from the one
/// saved with the cursor (`halo-server restore` ran, whatever the cursor),
/// means the server was restored from a backup: the engine is reset
/// ([`Engine::reset`]) and pulls from 0; merging is idempotent, and the next
/// push sends whatever the server lost. The first epoch seen is just saved.
pub async fn pull(
    session: &Session,
    vault: Uuid,
    engine: &dyn Engine,
) -> Result<PullReport, SyncError> {
    let mut state = ServerState::decode(engine.load_state()?.as_deref());
    let mut report = PullReport::default();
    let mut restarted = false;
    // Epoch changes seen in this pull; a server whose epoch keeps changing
    // stops the pull instead of looping.
    let mut epoch_changes = 0;
    loop {
        let cursor = state.cursor;
        let page = session
            .call(|access| {
                let api = session.api().clone();
                async move { api.changes(&access, vault, cursor, MAX_CHANGES_LIMIT).await }
            })
            .await;
        let page = match page {
            Ok(page) => page,
            Err(e) if e.code() == Some(ErrorCode::CursorAhead) && !restarted => {
                // The server was restored from an older backup: start over as
                // when sync was switched on, so every record goes up again.
                restarted = true;
                report.restarted = true;
                engine.reset()?;
                // The next page's epoch is taken as it comes.
                state = ServerState::default();
                engine.save_state(state.encode())?;
                continue;
            }
            Err(e) => return Err(SyncError::from_vault_call(e)),
        };
        if let Some(epoch) = page.store_epoch.as_deref().filter(|e| !e.is_empty()) {
            match state.epoch.as_deref() {
                Some(saved) if saved == epoch => {}
                None => {
                    state.epoch = Some(epoch.to_owned());
                    engine.save_state(state.encode())?;
                }
                Some(_) => {
                    // Restored with `halo-server restore`: this page belongs
                    // to the old cursor. Start over as for `cursor_ahead`.
                    epoch_changes += 1;
                    if epoch_changes > 2 {
                        return Err(SyncError::Client(ClientError::Protocol(
                            "the server's store epoch keeps changing".into(),
                        )));
                    }
                    if !restarted {
                        restarted = true;
                        report.restarted = true;
                        engine.reset()?;
                    }
                    state = ServerState {
                        cursor: 0,
                        epoch: Some(epoch.to_owned()),
                    };
                    engine.save_state(state.encode())?;
                    continue;
                }
            }
        }
        // A rotation re-wrote every record under a new key while this device
        // was away (or a stream event was missed): applying them would only
        // quarantine what the engine can't open. Overlays carry key 0.
        let needed = page
            .records
            .iter()
            .filter(|r| !r.deleted && r.key_id != 0)
            .map(|r| r.key_id)
            .max();
        if let Some(key_id) = needed.filter(|k| !engine.holds_key(*k)) {
            return Err(SyncError::NewKey { key_id });
        }
        let (gone, live): (Vec<&RecordOut>, Vec<&RecordOut>) =
            page.records.iter().partition(|r| r.deleted);
        if !live.is_empty() {
            report.saved += live.len();
            engine.apply_remote(live.into_iter().map(incoming).collect())?;
        }
        if !gone.is_empty() {
            report.deleted += gone.len();
            engine.remote_deleted(gone.into_iter().map(|r| r.id.clone()).collect())?;
        }
        if page.next_cursor != state.cursor {
            state.cursor = page.next_cursor;
            engine.save_state(state.encode())?;
        }
        if !page.more {
            report.cursor = state.cursor;
            return Ok(report);
        }
    }
}

/// Sends pending changes in batches of up to 200 until none are left (or after
/// 20 rounds), each with its own `key_id`. Conflicts are merged through the
/// engine and sent again in a later round. `stale_key` and `forbidden` results
/// are reported to the engine ([`Engine::stale_key`], [`Engine::forbidden`])
/// and counted in the report. Later rounds of this push skip those records.
pub async fn push(
    session: &Session,
    vault: Uuid,
    engine: &dyn Engine,
) -> Result<PushReport, SyncError> {
    let mut report = PushReport::default();
    // Ids with nothing to send this time (flagged, or gone meanwhile).
    let mut skip: Vec<String> = Vec::new();
    for _ in 0..MAX_PUSH_ROUNDS {
        let ids = engine.pending(MAX_BATCH_RECORDS as u32, &skip)?;
        if ids.is_empty() {
            break;
        }
        let mut records = Vec::new();
        let mut meta: HashMap<String, (u64, bool)> = HashMap::new();
        let mut bytes = 0;
        for id in ids {
            let Some(out) = engine.outgoing(&id)? else {
                skip.push(id);
                continue;
            };
            if !records.is_empty() && bytes + out.envelope.len() > MAX_BATCH_BYTES {
                break;
            }
            bytes += out.envelope.len();
            meta.insert(out.id.clone(), (out.generation, out.deleted));
            records.push(RecordIn {
                id: out.id,
                rtype: out.rtype,
                schema: out.schema,
                base_seq: version_to_seq(out.version.as_deref()),
                envelope: out.envelope.into(),
                deleted: out.deleted,
                key_id: out.key_id,
            });
        }
        if records.is_empty() {
            continue;
        }
        let request = PushRequest { records };
        let reply = session
            .call(|access| {
                let api = session.api().clone();
                let request = &request;
                async move { api.push(&access, vault, request).await }
            })
            .await
            .map_err(SyncError::from_vault_call)?;
        // The wire contract requires one result per record in request order.
        // Validate the entire reply before acknowledging or discarding any edit.
        validate_results(
            request.records.iter().map(|r| r.id.as_str()),
            &reply.results,
        )?;
        for result in reply.results {
            match result {
                PushResult::Ok { id, seq } => {
                    report.sent += 1;
                    let Some(&(generation, deleted)) = meta.get(&id) else {
                        continue;
                    };
                    if deleted {
                        engine.delete_succeeded(&id)?;
                    } else {
                        engine.push_succeeded(&id, seq_to_version(seq), generation)?;
                    }
                }
                PushResult::StaleKey { id, key_id } => {
                    report.stale_key += 1;
                    report.stale_key_id = report.stale_key_id.max(Some(key_id));
                    engine.stale_key(&id, key_id)?;
                    skip.push(id);
                }
                PushResult::Forbidden { id } => {
                    report.forbidden += 1;
                    engine.forbidden(&id)?;
                    skip.push(id);
                }
                PushResult::Conflict { id, server } => {
                    report.conflicts += 1;
                    let deleting = meta.get(&id).is_some_and(|m| m.1);
                    if server.deleted && deleting {
                        engine.delete_succeeded(&id)?;
                    } else if server.deleted {
                        // Deleted elsewhere: the engine keeps an unpushed edit
                        // aside (quarantine) and removes the record.
                        engine.remote_deleted(vec![id])?;
                    } else {
                        engine.resolve_conflict(&id, incoming(&server))?;
                    }
                }
            }
        }
    }
    Ok(report)
}

/// Validate the entire response before acknowledging a batch. The caller
/// must still handle per-record refusals and conflicts.
pub fn validate_results<'a>(
    ids: impl ExactSizeIterator<Item = &'a str>,
    results: &[PushResult],
) -> Result<(), ClientError> {
    if ids.len() != results.len()
        || !ids.zip(results).all(|(expected, result)| match result {
            PushResult::Ok { id, seq } => id == expected && *seq != 0,
            PushResult::Forbidden { id } | PushResult::StaleKey { id, .. } => id == expected,
            PushResult::Conflict { id, server } => {
                id == expected && server.id == expected && server.seq != 0
            }
        })
    {
        return Err(ClientError::Protocol(
            "push results do not match submitted records".into(),
        ));
    }
    Ok(())
}

#[test]
fn validate_entire_push_response() {
    let ok = PushResult::Ok {
        id: "a".into(),
        seq: 1,
    };
    let check = |results: &[PushResult]| validate_results(["a", "b"].into_iter(), results);
    assert!(check(std::slice::from_ref(&ok)).is_err());
    assert!(check(&[ok.clone(), PushResult::Forbidden { id: "b".into() }]).is_ok());
    for bad in [
        ok.clone(),
        PushResult::Ok {
            id: "b".into(),
            seq: 0,
        },
        PushResult::Forbidden { id: "x".into() },
        PushResult::StaleKey {
            id: "x".into(),
            key_id: 3,
        },
        PushResult::Conflict {
            id: "b".into(),
            server: RecordOut {
                id: "x".into(),
                rtype: String::new(),
                schema: 1,
                seq: 1,
                envelope: vec![].into(),
                deleted: true,
                key_id: 1,
            },
        },
    ] {
        assert!(check(&[ok.clone(), bad]).is_err());
    }
}

/// Sets the saved cursor back to 0 (keeping the store epoch), so the next
/// [`pull`] reads every record again: after a key rotation the server
/// re-wrote them all under new keys.
pub(crate) fn reset_cursor(engine: &dyn Engine) -> Result<(), EngineError> {
    let mut state = ServerState::decode(engine.load_state()?.as_deref());
    state.cursor = 0;
    engine.save_state(state.encode())
}
