//! Staged key rotation (spec §5.3): start, stage, commit and abandon. The
//! cast is a Manager (`ada`), an Editor holding one credential (`bea`) and a
//! Viewer with scope All (`cy`) in a vault with three records.

mod common;

use common::expect_error;
use common::shared::{ck_commits, grant_keys, next_event, open_stream, Account};
use common::{client, sign_entry};
use halo_server::admin;
use halo_server::store::ServerSettings;
use halo_server::testing::TestServer;
use halo_server_api::{
    ApiError, Blob, ChangesResponse, CommitRotationRequest, CommitRotationResponse, ErrorCode,
    GrantKeys, PushRequest, PushResponse, PushResult, RecordIn, RecordOut, StageRequest,
    StagedRecord, StartRotationRequest, StartRotationResponse, StreamEvent,
};
use halo_vault_log::{EntryBody, LogState, MemberCks, Role, Scope};
use reqwest::Response;
use uuid::Uuid;

struct World {
    server: TestServer,
    vault: Uuid,
    ada: Account,
    bea: Account,
    cy: Account,
}

async fn world() -> World {
    world_with(ServerSettings::default()).await
}

/// A world whose access tokens live a day, for tests that move the clock.
async fn world_long_lived() -> World {
    world_with(ServerSettings {
        access_ttl_secs: 86_400,
        ..ServerSettings::default()
    })
    .await
}

async fn world_with(settings: ServerSettings) -> World {
    world_on(TestServer::start().await, settings).await
}

async fn world_on(server: TestServer, settings: ServerSettings) -> World {
    admin::set_settings(
        &server.state,
        &halo_server::audit::AuditActor::system(),
        settings,
    )
    .await
    .unwrap();
    let ada = Account::new(&server, "ada").await;
    let bea = Account::new(&server, "bea").await;
    let cy = Account::new(&server, "cy").await;
    let vault = Uuid::new_v4();
    ada.create_vault(&server, vault).await;
    let c1 = Uuid::new_v4();
    ada.append_ok(
        vault,
        ada.add_body(vault, &bea, Role::Editor, Scope::Selected(vec![c1])),
        Some(grant_keys(bea.id(), false, &[c1])),
    )
    .await;
    ada.append_ok(
        vault,
        ada.add_body(vault, &cy, Role::Viewer, Scope::All),
        Some(grant_keys(cy.id(), true, &[])),
    )
    .await;
    let w = World {
        server,
        vault,
        ada,
        bea,
        cy,
    };
    let results = w
        .push(
            &w.ada,
            vec![
                rec("host-a", "host", 1),
                rec("host-b", "host", 1),
                rec(c1, "credential", 1),
            ],
        )
        .await;
    assert!(results.iter().all(ok), "{results:?}");
    w
}

fn rec(id: impl ToString, rtype: &str, key_id: u32) -> RecordIn {
    RecordIn {
        id: id.to_string(),
        rtype: rtype.into(),
        schema: 1,
        base_seq: 0,
        envelope: Blob(vec![9; 8]),
        deleted: false,
        key_id,
    }
}

fn ok(result: &PushResult) -> bool {
    matches!(result, PushResult::Ok { .. })
}

fn pairs(grants: &[GrantKeys]) -> Vec<Uuid> {
    grants.iter().map(|g| g.user_id).collect()
}

impl World {
    async fn push(&self, who: &Account, records: Vec<RecordIn>) -> Vec<PushResult> {
        let resp = who
            .post(
                &format!("/vaults/{}/records", self.vault),
                &PushRequest { records },
            )
            .await;
        assert_eq!(resp.status(), 200);
        resp.json::<PushResponse>().await.unwrap().results
    }

    /// Every record `who` is served, tombstones included.
    async fn changes(&self, who: &Account) -> Vec<RecordOut> {
        let resp = who
            .get(&format!("/vaults/{}/changes?cursor=0", self.vault))
            .await;
        assert_eq!(resp.status(), 200);
        resp.json::<ChangesResponse>().await.unwrap().records
    }

    /// The live records, as the Manager sees them.
    async fn live(&self) -> Vec<RecordOut> {
        let mut records = self.changes(&self.ada).await;
        records.retain(|r| !r.deleted);
        records
    }

    async fn key_id(&self) -> u32 {
        self.ada.members(self.vault).await.key_id
    }

    async fn start_with(&self, who: &Account, new_key_id: u32, base_seq: u64) -> Response {
        who.post(
            &format!("/vaults/{}/rotations", self.vault),
            &StartRotationRequest {
                new_key_id,
                base_seq,
            },
        )
        .await
    }

    /// Starts a rotation on the current head as `who`.
    async fn start_as(&self, who: &Account) -> Response {
        let state = self.ada.state(self.vault).await;
        self.start_with(who, state.key_id + 1, state.head_seq).await
    }

    async fn start(&self) -> Uuid {
        let resp = self.start_as(&self.ada).await;
        assert_eq!(resp.status(), 201, "{:?}", resp.text().await);
        resp.json::<StartRotationResponse>()
            .await
            .unwrap()
            .rotation_id
    }

    fn staged(record: &RecordOut) -> StagedRecord {
        StagedRecord {
            id: record.id.clone(),
            rtype: record.rtype.clone(),
            schema: record.schema,
            from_seq: record.seq,
            envelope: Blob(vec![7; 8]),
            deleted: false,
        }
    }

    async fn stage_records(
        &self,
        who: &Account,
        rotation: Uuid,
        records: Vec<StagedRecord>,
    ) -> Response {
        who.put(
            &format!("/vaults/{}/rotations/{rotation}/records", self.vault),
            &StageRequest { records },
        )
        .await
    }

    /// Stages every live record from its current version.
    async fn stage_all(&self, rotation: Uuid) {
        let records = self.live().await.iter().map(Self::staged).collect();
        let resp = self.stage_records(&self.ada, rotation, records).await;
        assert_eq!(resp.status(), 204);
    }

    async fn abandon(&self, who: &Account, rotation: Uuid) -> Response {
        client()
            .delete(
                self.server
                    .api(&format!("/vaults/{}/rotations/{rotation}", self.vault)),
            )
            .bearer_auth(&who.session.access)
            .send()
            .await
            .unwrap()
    }

    /// Entries for `pre` (each signed by `who`) followed by the rotate,
    /// chained on the server's log, with the state after them.
    async fn build(&self, who: &Account, pre: Vec<EntryBody>) -> (Vec<Blob>, LogState) {
        self.build_rotate(who, pre, |_| {}).await
    }

    /// As [`build`](Self::build), letting `tweak` change the rotate's body.
    async fn build_rotate(
        &self,
        who: &Account,
        pre: Vec<EntryBody>,
        tweak: impl FnOnce(&mut EntryBody),
    ) -> (Vec<Blob>, LogState) {
        let mut tweak = Some(tweak);
        let mut state = self.ada.state(self.vault).await;
        let mut entries = Vec::new();
        let mut bodies = pre;
        bodies.push(EntryBody::Rotate {
            key_id: 0,
            vk_commit: [0; 32],
            cak_key_id: 0,
            cak_commit: [0; 32],
            members: Vec::new(),
        });
        let last = bodies.len() - 1;
        for (i, mut body) in bodies.into_iter().enumerate() {
            if i == last {
                body = EntryBody::Rotate {
                    key_id: state.key_id + 1,
                    vk_commit: [21; 32],
                    cak_key_id: state.cak_key_id + 1,
                    cak_commit: [22; 32],
                    members: state
                        .members
                        .iter()
                        .filter_map(|(user, m)| match &m.scope {
                            Scope::Selected(_) => Some(MemberCks {
                                user: *user,
                                ck_commits: ck_commits(self.vault, &m.scope),
                            }),
                            _ => None,
                        })
                        .collect(),
                };
                if let Some(tweak) = tweak.take() {
                    tweak(&mut body);
                }
            }
            let entry = sign_entry(
                &who.keys,
                state.next_entry(who.id(), 1_700_000_200 + i as i64, body),
            );
            // A tweaked rotate may not replay; the server must say so. Nor
            // may a change carrying via_rules (no rule backs it here).
            let via = matches!(
                entry.body(),
                EntryBody::Change { via_rules, .. } if !via_rules.is_empty()
            );
            let applied = state.apply(&entry);
            assert!(i == last || via || applied.is_ok());
            entries.push(Blob(entry.to_bytes().to_vec()));
        }
        (entries, state)
    }

    /// One grant per member of `state`, with the keys their scope needs.
    fn grants(&self, state: &LogState) -> Vec<GrantKeys> {
        state
            .members
            .iter()
            .map(|(user, m)| match &m.scope {
                Scope::All => grant_keys(*user, true, &[]),
                Scope::None => grant_keys(*user, false, &[]),
                Scope::Selected(ids) => grant_keys(*user, false, ids),
            })
            .collect()
    }

    async fn commit_as(
        &self,
        who: &Account,
        rotation: Uuid,
        entries: Vec<Blob>,
        grants: Vec<GrantKeys>,
    ) -> Response {
        who.post(
            &format!("/vaults/{}/rotations/{rotation}/commit", self.vault),
            &CommitRotationRequest {
                escrow: None,
                entries,
                grants,
            },
        )
        .await
    }

    async fn commit(&self, rotation: Uuid, entries: Vec<Blob>, grants: Vec<GrantKeys>) -> Response {
        self.commit_as(&self.ada, rotation, entries, grants).await
    }

    /// Commits `entries` with the grants for `state`, asserting 200.
    async fn commit_ok(
        &self,
        rotation: Uuid,
        entries: Vec<Blob>,
        state: &LogState,
    ) -> CommitRotationResponse {
        let resp = self.commit(rotation, entries, self.grants(state)).await;
        assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
        resp.json().await.unwrap()
    }

    /// Asserts a refused commit changed nothing: the key, the log and every
    /// record are as `before` and the rotation is still open.
    async fn assert_unchanged(&self, rotation: Uuid, log_len: usize, records: &[RecordOut]) {
        assert_eq!(self.key_id().await, 1);
        assert_eq!(self.ada.log(self.vault).await.len(), log_len);
        assert_eq!(&self.live().await, records);
        assert!(self.ada.members(self.vault).await.members.len() >= 3);
        // Still open: it can be staged on.
        let resp = self.stage_records(&self.ada, rotation, Vec::new()).await;
        assert_eq!(resp.status(), 204);
    }
}

async fn error_of(resp: Response, status: u16, code: ErrorCode) -> ApiError {
    expect_error(resp, status, code).await
}

// ---- The happy path

#[tokio::test]
async fn a_rotation_removing_a_member_swaps_records_grants_and_keys() {
    let w = world().await;
    let old = w.live().await;
    assert!(old.iter().all(|r| r.key_id == 1));
    let log_len = w.ada.log(w.vault).await.len();
    let bea_id = w.bea.id();
    // Bea is removed in the commit, so her access to the vault ends with it.
    let mut ada_socket = open_stream(&w.server, &w.ada.session).await;
    let mut bea_socket = open_stream(&w.server, &w.bea.session).await;
    let mut cy_socket = open_stream(&w.server, &w.cy.session).await;

    let rotation = w.start().await;
    w.stage_all(rotation).await;
    let (entries, state) = w
        .build(&w.ada, vec![EntryBody::Remove { user: bea_id }])
        .await;
    assert_eq!(state.key_id, 2);
    assert_eq!(state.cak_key_id, 3);
    let done = w.commit_ok(rotation, entries, &state).await;
    assert_eq!(done.key_id, 2);
    assert_eq!(done.head.seq, log_len as u64 + 1);
    assert_eq!(done.head.hash.as_bytes(), &state.head_hash);

    // The log has the remove and the rotate; the rotation is gone.
    let log = w.ada.log(w.vault).await;
    assert_eq!(log.len(), log_len + 2);
    let members = w.ada.members(w.vault).await;
    assert_eq!(members.key_id, 2);
    assert!(!members.rotation_due);
    assert!(members.members.iter().all(|m| m.user_id != bea_id));
    error_of(
        w.commit(rotation, Vec::new(), Vec::new()).await,
        404,
        ErrorCode::NotFound,
    )
    .await;

    // Every record is the staged copy at a new seq under the new key.
    let new = w.live().await;
    assert_eq!(new.len(), old.len());
    let mut new = new;
    new.sort_by(|a, b| a.id.cmp(&b.id));
    let mut old = old;
    old.sort_by(|a, b| a.id.cmp(&b.id));
    for (before, after) in old.iter().zip(&new) {
        assert_eq!(after.id, before.id);
        assert_eq!(after.key_id, 2);
        assert_eq!(after.envelope.as_bytes(), &[7; 8]);
        assert!(after.seq > old.iter().map(|r| r.seq).max().unwrap());
    }
    let mut seqs: Vec<u64> = new.iter().map(|r| r.seq).collect();
    seqs.dedup();
    assert_eq!(seqs.len(), new.len());

    // The grants are the new ones, at the new key ids.
    for who in [&w.ada, &w.cy] {
        let grant = w.vaults_grant(who).await;
        assert_eq!((grant.key_id, grant.cak_key_id), (2, 3));
        assert!(grant.wrapped_cak.is_some());
    }
    // The removed member is out: no records, no vault.
    let gone = w
        .bea
        .get(&format!("/vaults/{}/changes?cursor=0", w.vault))
        .await;
    error_of(gone, 404, ErrorCode::NotFound).await;
    assert!(w.bea.vaults().await.vaults.is_empty());

    // The streams: the removed member is told the vault is gone, the others
    // that the members changed and then that the vault was rekeyed.
    assert_eq!(
        next_event(&mut bea_socket).await,
        Some(StreamEvent::VaultGone {
            vault_gone: w.vault
        })
    );
    for socket in [&mut ada_socket, &mut cy_socket] {
        assert_eq!(
            next_event(socket).await,
            Some(StreamEvent::MembersChanged {
                members_changed: w.vault
            })
        );
        assert_eq!(
            next_event(socket).await,
            Some(StreamEvent::Rekeyed {
                rekeyed: w.vault,
                key_id: 2
            })
        );
    }

    // An old-key push is stale; a new-key one is fine.
    let stale = w.push(&w.ada, vec![rec("host-a", "host", 1)]).await;
    assert!(matches!(stale[0], PushResult::StaleKey { .. }), "{stale:?}");
    let fresh = w.push(&w.ada, vec![rec("host-c", "host", 2)]).await;
    assert!(ok(&fresh[0]), "{fresh:?}");
}

impl World {
    async fn vaults_grant(&self, who: &Account) -> halo_server_api::Grant {
        who.vaults()
            .await
            .vaults
            .into_iter()
            .find(|v| v.id == self.vault)
            .expect("the vault is listed")
            .grant
    }
}

#[tokio::test]
async fn a_rotation_with_no_records_and_no_removals_commits() {
    let w = world().await;
    // A vault that never had a record rotates too.
    let empty = Uuid::new_v4();
    w.ada.create_vault(&w.server, empty).await;
    let mut socket = open_stream(&w.server, &w.ada.session).await;
    let rotation = {
        let resp = w
            .ada
            .post(
                &format!("/vaults/{empty}/rotations"),
                &StartRotationRequest {
                    new_key_id: 2,
                    base_seq: 0,
                },
            )
            .await;
        assert_eq!(resp.status(), 201);
        resp.json::<StartRotationResponse>()
            .await
            .unwrap()
            .rotation_id
    };
    let state = w.ada.state(empty).await;
    let entry = sign_entry(
        &w.ada.keys,
        state.next_entry(
            w.ada.id(),
            1_700_000_200,
            EntryBody::Rotate {
                key_id: 2,
                vk_commit: [21; 32],
                cak_key_id: 3,
                cak_commit: [22; 32],
                members: Vec::new(),
            },
        ),
    );
    let resp = w
        .ada
        .post(
            &format!("/vaults/{empty}/rotations/{rotation}/commit"),
            &CommitRotationRequest {
                escrow: None,
                entries: vec![Blob(entry.to_bytes().to_vec())],
                grants: vec![grant_keys(w.ada.id(), true, &[])],
            },
        )
        .await;
    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
    assert_eq!(w.ada.members(empty).await.key_id, 2);
    // Even a bare rotate tells the members: the member list, then the key.
    assert_eq!(
        next_event(&mut socket).await,
        Some(StreamEvent::MembersChanged {
            members_changed: empty
        })
    );
    assert_eq!(
        next_event(&mut socket).await,
        Some(StreamEvent::Rekeyed {
            rekeyed: empty,
            key_id: 2
        })
    );
}

// ---- Concurrent changes

#[tokio::test]
async fn a_push_after_staging_means_changed_since_stage_until_restaged() {
    let w = world().await;
    let rotation = w.start().await;
    w.stage_all(rotation).await;
    // Someone edits host-a and adds host-new after it was staged.
    let live = w.live().await;
    let a = live.iter().find(|r| r.id == "host-a").unwrap();
    let results = w
        .push(
            &w.ada,
            vec![
                RecordIn {
                    base_seq: a.seq,
                    envelope: Blob(vec![8; 8]),
                    ..rec("host-a", "host", 1)
                },
                rec("host-new", "host", 1),
            ],
        )
        .await;
    assert!(results.iter().all(ok), "{results:?}");
    let log_len = w.ada.log(w.vault).await.len();
    let records = w.live().await;

    let (entries, state) = w.build(&w.ada, Vec::new()).await;
    let resp = w.commit(rotation, entries.clone(), w.grants(&state)).await;
    let err = error_of(resp, 409, ErrorCode::ChangedSinceStage).await;
    assert_eq!(
        err.ids,
        Some(vec!["host-a".to_string(), "host-new".to_string()])
    );
    w.assert_unchanged(rotation, log_len, &records).await;

    // Stage the two again, from their current versions, and commit.
    let again = records
        .iter()
        .filter(|r| r.id == "host-a" || r.id == "host-new")
        .map(World::staged)
        .collect();
    assert_eq!(w.stage_records(&w.ada, rotation, again).await.status(), 204);
    let done = w.commit_ok(rotation, entries, &state).await;
    assert_eq!(done.key_id, 2);
    let after = w.live().await;
    assert_eq!(after.len(), 4);
    assert!(after.iter().all(|r| r.key_id == 2));
}

#[tokio::test]
async fn a_staged_record_deleted_since_is_reported_and_unstaging_clears_it() {
    let w = world().await;
    let rotation = w.start().await;
    w.stage_all(rotation).await;
    let live = w.live().await;
    let b = live.iter().find(|r| r.id == "host-b").unwrap();
    let results = w
        .push(
            &w.ada,
            vec![RecordIn {
                base_seq: b.seq,
                deleted: true,
                envelope: Blob::default(),
                ..rec("host-b", "host", 1)
            }],
        )
        .await;
    assert!(results.iter().all(ok), "{results:?}");
    let (entries, state) = w.build(&w.ada, Vec::new()).await;
    let resp = w.commit(rotation, entries.clone(), w.grants(&state)).await;
    let err = error_of(resp, 409, ErrorCode::ChangedSinceStage).await;
    assert_eq!(err.ids, Some(vec!["host-b".to_string()]));
    // A staged record with `deleted` drops its id from staging.
    let drop_b = StagedRecord {
        deleted: true,
        ..World::staged(b)
    };
    assert_eq!(
        w.stage_records(&w.ada, rotation, vec![drop_b])
            .await
            .status(),
        204
    );
    w.commit_ok(rotation, entries, &state).await;
    assert_eq!(w.live().await.len(), 2);
}

#[tokio::test]
async fn a_commit_after_the_log_moved_is_a_log_conflict() {
    let w = world().await;
    let rotation = w.start().await;
    w.stage_all(rotation).await;
    let dee = Account::new(&w.server, "dee").await;
    w.ada
        .append_ok(
            w.vault,
            w.ada.add_body(w.vault, &dee, Role::Viewer, Scope::All),
            Some(grant_keys(dee.id(), true, &[])),
        )
        .await;
    let head = w.ada.state(w.vault).await.head_seq;
    let (entries, state) = w.build(&w.ada, Vec::new()).await;
    let resp = w.commit(rotation, entries, w.grants(&state)).await;
    let err = error_of(resp, 409, ErrorCode::LogConflict).await;
    assert_eq!(err.log_head.unwrap().seq, head);
    assert_eq!(w.key_id().await, 1);
}

// ---- Starting, abandoning

#[tokio::test]
async fn only_one_rotation_is_open_and_delete_abandons_it() {
    let w = world().await;
    let first = w.start().await;
    error_of(w.start_as(&w.ada).await, 409, ErrorCode::RotationOpen).await;
    w.stage_all(first).await;

    assert_eq!(w.abandon(&w.ada, first).await.status(), 204);
    // Gone: nothing to stage on, commit or abandon.
    error_of(
        w.stage_records(&w.ada, first, Vec::new()).await,
        404,
        ErrorCode::NotFound,
    )
    .await;
    error_of(w.abandon(&w.ada, first).await, 404, ErrorCode::NotFound).await;
    let (entries, state) = w.build(&w.ada, Vec::new()).await;
    error_of(
        w.commit(first, entries.clone(), w.grants(&state)).await,
        404,
        ErrorCode::NotFound,
    )
    .await;

    // A new one starts clean: the abandoned staging is not carried over, so
    // committing without staging fails until the records are staged again.
    let second = w.start().await;
    let resp = w.commit(second, entries.clone(), w.grants(&state)).await;
    let err = error_of(resp, 409, ErrorCode::ChangedSinceStage).await;
    assert_eq!(err.ids.map(|ids| ids.len()), Some(3));
    w.stage_all(second).await;
    w.commit_ok(second, entries, &state).await;
}

#[tokio::test]
async fn an_unknown_or_malformed_rotation_id_is_not_found() {
    let w = world().await;
    w.start().await;
    error_of(
        w.stage_records(&w.ada, Uuid::new_v4(), Vec::new()).await,
        404,
        ErrorCode::NotFound,
    )
    .await;
    error_of(
        w.abandon(&w.ada, Uuid::new_v4()).await,
        404,
        ErrorCode::NotFound,
    )
    .await;
    let resp = w
        .ada
        .put(
            &format!("/vaults/{}/rotations/not-a-uuid/records", w.vault),
            &StageRequest {
                records: Vec::new(),
            },
        )
        .await;
    error_of(resp, 404, ErrorCode::NotFound).await;
}

#[tokio::test]
async fn a_rotation_idle_for_an_hour_is_abandoned_lazily() {
    let w = world_long_lived().await;
    let first = w.start().await;
    // Just under an hour: still open.
    w.server.clock.advance(3599);
    error_of(w.start_as(&w.ada).await, 409, ErrorCode::RotationOpen).await;
    // A request on the rotation keeps it open another hour.
    w.stage_all(first).await;
    // A request that is refused is no activity: it doesn't keep it open.
    let (entries, state) = w.build(&w.ada, Vec::new()).await;
    w.server.clock.advance(1800);
    let bad = w.commit(first, entries.clone(), Vec::new()).await;
    error_of(bad, 400, ErrorCode::BadRequest).await;
    let unknown = StagedRecord {
        id: "never-existed".into(),
        ..World::staged(&w.live().await[0])
    };
    let refused = w.stage_records(&w.ada, first, vec![unknown]).await;
    error_of(refused, 409, ErrorCode::ChangedSinceStage).await;
    w.server.clock.advance(1700);
    error_of(w.start_as(&w.ada).await, 409, ErrorCode::RotationOpen).await;
    // An hour since the last good request, and the refused ones didn't move
    // that: the next start abandons it.
    w.server.clock.advance(100);

    let second = w.start().await;
    assert_ne!(first, second);
    error_of(
        w.stage_records(&w.ada, first, Vec::new()).await,
        404,
        ErrorCode::NotFound,
    )
    .await;
    w.stage_all(second).await;

    // A commit on a stale rotation finds it abandoned.
    w.server.clock.advance(3600);
    error_of(
        w.commit(second, entries, w.grants(&state)).await,
        404,
        ErrorCode::NotFound,
    )
    .await;
    // And a stale one doesn't block a new start.
    w.start().await;
}

#[tokio::test]
async fn start_checks_new_key_id_and_base_seq() {
    let w = world().await;
    let state = w.ada.state(w.vault).await;
    for wrong in [0, 1, 3] {
        error_of(
            w.start_with(&w.ada, wrong, state.head_seq).await,
            400,
            ErrorCode::BadRequest,
        )
        .await;
    }
    for wrong in [0, state.head_seq - 1, state.head_seq + 1] {
        let resp = w.start_with(&w.ada, 2, wrong).await;
        let err = error_of(resp, 409, ErrorCode::LogConflict).await;
        assert_eq!(err.log_head.unwrap().seq, state.head_seq);
    }
    // None of those left a rotation open.
    w.start().await;
}

#[tokio::test]
async fn a_vault_without_a_log_cannot_start_a_rotation() {
    let server = TestServer::start().await;
    let ada = Account::new(&server, "ada").await;
    let vault = Uuid::new_v4();
    ada.create_legacy_vault(&server, vault).await;
    let resp = ada
        .post(
            &format!("/vaults/{vault}/rotations"),
            &StartRotationRequest {
                new_key_id: 2,
                base_seq: 0,
            },
        )
        .await;
    error_of(resp, 409, ErrorCode::LogMissing).await;
}

// ---- Roles

#[tokio::test]
async fn only_a_manager_rotates_and_a_stranger_gets_not_found() {
    let w = world().await;
    let rotation = w.start().await;
    let (entries, state) = w.build(&w.ada, Vec::new()).await;
    for who in [&w.bea, &w.cy] {
        error_of(w.start_as(who).await, 403, ErrorCode::Forbidden).await;
        error_of(
            w.stage_records(who, rotation, Vec::new()).await,
            403,
            ErrorCode::Forbidden,
        )
        .await;
        error_of(w.abandon(who, rotation).await, 403, ErrorCode::Forbidden).await;
        error_of(
            w.commit_as(who, rotation, entries.clone(), w.grants(&state))
                .await,
            403,
            ErrorCode::Forbidden,
        )
        .await;
    }
    // A stranger learns nothing about the vault: `not_found`, never
    // `not_a_member`.
    let eve = Account::new(&w.server, "eve").await;
    error_of(w.start_as(&eve).await, 404, ErrorCode::NotFound).await;
    error_of(
        w.stage_records(&eve, rotation, Vec::new()).await,
        404,
        ErrorCode::NotFound,
    )
    .await;
    error_of(w.abandon(&eve, rotation).await, 404, ErrorCode::NotFound).await;
    error_of(
        w.commit_as(&eve, rotation, entries, w.grants(&state)).await,
        404,
        ErrorCode::NotFound,
    )
    .await;
    // Still open and untouched.
    assert_eq!(w.key_id().await, 1);
    w.stage_all(rotation).await;
}

#[tokio::test]
async fn staging_obeys_the_push_limits() {
    let w = world().await;
    let rotation = w.start().await;
    let staged = |id: String, rtype: &str| StagedRecord {
        id,
        rtype: rtype.into(),
        schema: 1,
        from_seq: 1,
        envelope: Blob(vec![1]),
        deleted: false,
    };
    let many = (0..201).map(|i| staged(format!("r{i}"), "host")).collect();
    error_of(
        w.stage_records(&w.ada, rotation, many).await,
        400,
        ErrorCode::TooManyRecords,
    )
    .await;
    for bad in [
        staged(String::new(), "host"),
        staged("x".repeat(201), "host"),
        staged("a".into(), ""),
        staged("a".into(), "overlay"),
    ] {
        error_of(
            w.stage_records(&w.ada, rotation, vec![bad]).await,
            400,
            ErrorCode::BadRequest,
        )
        .await;
    }
    // Exactly the limit is fine, for live records.
    let pushed = w
        .push(
            &w.ada,
            (0..200).map(|i| rec(format!("r{i}"), "host", 1)).collect(),
        )
        .await;
    assert!(pushed.iter().all(ok), "{pushed:?}");
    let exactly = pushed
        .iter()
        .map(|result| match result {
            PushResult::Ok { id, seq } => StagedRecord {
                from_seq: *seq,
                ..staged(id.clone(), "host")
            },
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        w.stage_records(&w.ada, rotation, exactly).await.status(),
        204
    );
}

#[tokio::test]
async fn only_live_non_overlay_records_can_be_staged() {
    let w = world().await;
    let rotation = w.start().await;
    // An overlay (of ada's) and a deleted record.
    let results = w.push(&w.ada, vec![rec("mine", "overlay", 0)]).await;
    assert!(results.iter().all(ok), "{results:?}");
    let live = w.live().await;
    let b = live.iter().find(|r| r.id == "host-b").unwrap();
    let results = w
        .push(
            &w.ada,
            vec![RecordIn {
                base_seq: b.seq,
                deleted: true,
                envelope: Blob::default(),
                ..rec("host-b", "host", 1)
            }],
        )
        .await;
    assert!(results.iter().all(ok), "{results:?}");
    let a = live.iter().find(|r| r.id == "host-a").unwrap();
    let named = |id: &str| StagedRecord {
        id: id.into(),
        ..World::staged(a)
    };
    // The whole request is refused, naming each offender once, and the good
    // record in it isn't staged either.
    let resp = w
        .stage_records(
            &w.ada,
            rotation,
            vec![
                named("host-a"),
                named("host-b"),
                named("mine"),
                named("never"),
                named("never"),
            ],
        )
        .await;
    let err = error_of(resp, 409, ErrorCode::ChangedSinceStage).await;
    assert_eq!(
        err.ids,
        Some(vec![
            "host-b".to_string(),
            "mine".to_string(),
            "never".to_string()
        ])
    );
    let count = w
        .server
        .state
        .db()
        .run(move |conn| halo_server::store::staged_count(conn, rotation))
        .await
        .unwrap();
    assert_eq!(count, 0);
    // Unstaging an id that was never staged is harmless.
    let drop_never = StagedRecord {
        deleted: true,
        ..named("never")
    };
    let resp = w.stage_records(&w.ada, rotation, vec![drop_never]).await;
    assert_eq!(resp.status(), 204);
}

#[tokio::test]
async fn a_rotation_may_not_stage_more_than_its_cap() {
    // A 64 KiB floor stands in for production's 256 MiB, which would put
    // half a gigabyte (database and WAL) on a CI runner's disk.
    let cap: u64 = 64 * 1024;
    let w = world_on(
        TestServer::start_with_staging_floor(cap).await,
        ServerSettings::default(),
    )
    .await;
    let rotation = w.start().await;
    let live = w.live().await;
    let (a, b) = (
        live.iter().find(|r| r.id == "host-a").unwrap(),
        live.iter().find(|r| r.id == "host-b").unwrap(),
    );
    // Fill the staging to the cap with one big copy of host-a.
    w.server
        .state
        .db()
        .run(move |conn| -> Result<(), halo_server::StoreError> {
            conn.execute(
                "INSERT INTO staged_records
                 (rotation_id, id, rtype, schema, envelope, staged_from_seq)
                 VALUES (?1, 'host-a', 'host', 1, zeroblob(?2), 0)",
                rusqlite::params![rotation, cap as i64],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    // One more byte is too much.
    let resp = w
        .stage_records(&w.ada, rotation, vec![World::staged(b)])
        .await;
    error_of(resp, 413, ErrorCode::PayloadTooLarge).await;
    let count = w
        .server
        .state
        .db()
        .run(move |conn| halo_server::store::staged_count(conn, rotation))
        .await
        .unwrap();
    assert_eq!(count, 1);
    // Replacing the big copy with a small one makes room.
    let resp = w
        .stage_records(&w.ada, rotation, vec![World::staged(a), World::staged(b)])
        .await;
    assert_eq!(resp.status(), 204);
}

// ---- Commit validation

#[tokio::test]
async fn every_admin_removed_member_must_be_removed_by_the_entries() {
    let w = world().await;
    let (vault, bea) = (w.vault, w.bea.id());
    let now = w.server.state.now();
    w.server
        .state
        .db()
        .run(move |conn| -> Result<(), halo_server::StoreError> {
            halo_server::store::mark_admin_removed(conn, vault, bea, now)?;
            halo_server::store::set_rotation_due(conn, vault, now)?;
            Ok(())
        })
        .await
        .unwrap();
    let members = w.ada.members(vault).await;
    assert!(members.rotation_due);
    assert!(members.members.iter().any(|m| m.admin_removed));

    let rotation = w.start().await;
    w.stage_all(rotation).await;
    let log_len = w.ada.log(vault).await.len();
    let records = w.live().await;
    // Bea is still a member after these entries: refused.
    let (entries, state) = w.build(&w.ada, Vec::new()).await;
    let resp = w.commit(rotation, entries, w.grants(&state)).await;
    error_of(resp, 400, ErrorCode::LogInvalid).await;
    w.assert_unchanged(rotation, log_len, &records).await;

    let (entries, state) = w.build(&w.ada, vec![EntryBody::Remove { user: bea }]).await;
    w.commit_ok(rotation, entries, &state).await;
    let members = w.ada.members(vault).await;
    assert!(!members.rotation_due);
    assert!(members.members.iter().all(|m| m.user_id != bea));
}

/// Deletes bea through the admin service: no grant row remains, but the log
/// still lists her.
async fn delete_bea(w: &World) {
    admin::delete_user(
        &w.server.state,
        &halo_server::audit::AuditActor::system(),
        w.bea.id(),
        admin::VaultDisposition::Keep,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn a_deleted_user_is_departed_and_the_commit_must_remove_them() {
    let w = world().await;
    let (vault, bea) = (w.vault, w.bea.id());
    delete_bea(&w).await;
    let members = w.ada.members(vault).await;
    assert!(members.rotation_due);
    let departed = members.members.iter().find(|m| m.user_id == bea).unwrap();
    assert!(departed.admin_removed);
    assert_eq!(departed.username, "");
    assert_eq!(departed.added_at, 0);
    assert_eq!(departed.role, halo_server_api::Role::Editor);

    let rotation = w.start().await;
    w.stage_all(rotation).await;
    let log_len = w.ada.log(vault).await.len();
    let records = w.live().await;
    let (entries, state) = w.build(&w.ada, Vec::new()).await;
    let resp = w.commit(rotation, entries, w.grants(&state)).await;
    error_of(resp, 400, ErrorCode::LogInvalid).await;
    w.assert_unchanged(rotation, log_len, &records).await;

    let (entries, state) = w.build(&w.ada, vec![EntryBody::Remove { user: bea }]).await;
    w.commit_ok(rotation, entries, &state).await;
    let members = w.ada.members(vault).await;
    assert!(!members.rotation_due);
    assert!(members.members.iter().all(|m| m.user_id != bea));
}

#[tokio::test]
async fn a_manager_can_post_the_remove_of_a_deleted_user() {
    let w = world().await;
    let (vault, bea) = (w.vault, w.bea.id());
    delete_bea(&w).await;
    w.ada
        .append_ok(vault, EntryBody::Remove { user: bea }, None)
        .await;
    let members = w.ada.members(vault).await;
    assert!(members.members.iter().all(|m| m.user_id != bea));
    // The rotation is still owed.
    assert!(members.rotation_due);
}

#[tokio::test]
async fn grants_must_be_one_per_remaining_member_with_matching_keys() {
    let w = world().await;
    let (ada, bea, cy) = (w.ada.id(), w.bea.id(), w.cy.id());
    let rotation = w.start().await;
    w.stage_all(rotation).await;
    let log_len = w.ada.log(w.vault).await.len();
    let records = w.live().await;
    let (entries, state) = w.build(&w.ada, Vec::new()).await;
    let good = w.grants(&state);
    assert_eq!(pairs(&good), {
        let mut ids = vec![ada, bea, cy];
        ids.sort();
        ids
    });
    let other = Uuid::new_v4();
    let mut cases: Vec<(&str, Vec<GrantKeys>)> = Vec::new();
    let without = |user: Uuid| -> Vec<GrantKeys> {
        good.iter().filter(|g| g.user_id != user).cloned().collect()
    };
    let with = |user: Uuid, f: &dyn Fn(&mut GrantKeys)| -> Vec<GrantKeys> {
        let mut grants = good.clone();
        grants.iter_mut().filter(|g| g.user_id == user).for_each(f);
        grants
    };
    cases.push(("no grants", Vec::new()));
    cases.push(("a member without a grant", without(cy)));
    cases.push((
        "a grant for a stranger",
        [good.clone(), vec![grant_keys(other, true, &[])]].concat(),
    ));
    cases.push((
        "a duplicate grant",
        [good.clone(), vec![grant_keys(cy, true, &[])]].concat(),
    ));
    cases.push((
        "an All grant without a CAK",
        with(cy, &|g| g.wrapped_cak = None),
    ));
    cases.push((
        "a Manager grant without a CAK",
        with(ada, &|g| g.wrapped_cak = None),
    ));
    cases.push((
        "a Selected grant with a CAK",
        with(bea, &|g| g.wrapped_cak = Some(Blob(vec![12; 48]))),
    ));
    cases.push((
        "a Selected grant without its credential key",
        with(bea, &|g| g.wrapped_cks.clear()),
    ));
    cases.push((
        "a Selected grant with an extra credential key",
        with(bea, &|g| {
            let mut extra = g.wrapped_cks[0].clone();
            extra.credential_id = Uuid::new_v4();
            g.wrapped_cks.push(extra);
        }),
    ));
    cases.push((
        "an empty wrapped_vk",
        with(cy, &|g| g.wrapped_vk = Blob::default()),
    ));
    for (name, grants) in cases {
        let resp = w.commit(rotation, entries.clone(), grants).await;
        let err = error_of(resp, 400, ErrorCode::BadRequest).await;
        assert!(!err.message.is_empty(), "{name}");
        w.assert_unchanged(rotation, log_len, &records).await;
    }
    w.commit_ok(rotation, entries, &state).await;
}

#[tokio::test]
async fn a_removed_member_needs_no_grant_and_may_not_have_one() {
    let w = world().await;
    let rotation = w.start().await;
    w.stage_all(rotation).await;
    let (entries, state) = w
        .build(&w.ada, vec![EntryBody::Remove { user: w.cy.id() }])
        .await;
    let mut grants = w.grants(&state);
    grants.push(grant_keys(w.cy.id(), true, &[]));
    error_of(
        w.commit(rotation, entries.clone(), grants).await,
        400,
        ErrorCode::BadRequest,
    )
    .await;
    w.commit_ok(rotation, entries, &state).await;
}

#[tokio::test]
async fn the_entries_must_be_removes_and_changes_then_one_matching_rotate() {
    let w = world().await;
    let rotation = w.start().await;
    w.stage_all(rotation).await;
    let log_len = w.ada.log(w.vault).await.len();
    let records = w.live().await;
    let dee = Account::new(&w.server, "dee").await;
    let (_, state) = w.build(&w.ada, Vec::new()).await;
    let grants = w.grants(&state);

    // No entries, the rotate to a wrong key, a rotate that skips a key, and
    // entries not ending in the rotate.
    let (good, _) = w.build(&w.ada, Vec::new()).await;
    let (wrong_key, _) = w
        .build_rotate(&w.ada, Vec::new(), |body| {
            if let EntryBody::Rotate { key_id, .. } = body {
                *key_id += 1;
            }
        })
        .await;
    let (wrong_cak, _) = w
        .build_rotate(&w.ada, Vec::new(), |body| {
            if let EntryBody::Rotate { cak_key_id, .. } = body {
                *cak_key_id += 1;
            }
        })
        .await;
    let (with_add, _) = w
        .build(
            &w.ada,
            vec![w.ada.add_body(w.vault, &dee, Role::Viewer, Scope::None)],
        )
        .await;
    let mut via = Account::change_body(w.vault, w.cy.id(), Role::Viewer, Scope::All);
    if let EntryBody::Change { via_rules, .. } = &mut via {
        via_rules.push(Uuid::new_v4());
    }
    let (with_via_rules, _) = w.build(&w.ada, vec![via]).await;
    let (twice, _) = {
        let (mut first, _) = w.build(&w.ada, Vec::new()).await;
        first.extend(good.clone());
        (first, ())
    };
    let remove_last = {
        let mut entries = w
            .build(&w.ada, vec![EntryBody::Remove { user: w.cy.id() }])
            .await
            .0;
        entries.reverse();
        entries
    };
    let cases = [
        ("no entries", Vec::new()),
        ("a wrong key id", wrong_key),
        ("a wrong cak id", wrong_cak),
        ("an add before the rotate", with_add),
        ("a change carrying via_rules", with_via_rules),
        ("two rotates", twice),
        ("the rotate first", remove_last),
    ];
    for (name, entries) in cases {
        let resp = w.commit(rotation, entries, grants.clone()).await;
        assert_eq!(resp.status(), 400, "{name}: {:?}", resp.status());
        if name.contains("via_rules") {
            let err: ApiError = resp.json().await.unwrap();
            assert!(err.message.contains("via_rules"), "{}", err.message);
        }
        w.assert_unchanged(rotation, log_len, &records).await;
    }
    w.commit(rotation, good, grants).await;
}

#[tokio::test]
async fn entries_must_be_signed_by_the_committing_manager() {
    let w = world().await;
    // A second Manager signs the entries, ada commits them.
    let dee = Account::new(&w.server, "dee").await;
    w.ada
        .append_ok(
            w.vault,
            w.ada.add_body(w.vault, &dee, Role::Manager, Scope::All),
            Some(grant_keys(dee.id(), true, &[])),
        )
        .await;
    let rotation = w.start().await;
    w.stage_all(rotation).await;
    let (entries, state) = w.build(&dee, Vec::new()).await;
    error_of(
        w.commit(rotation, entries, w.grants(&state)).await,
        403,
        ErrorCode::Forbidden,
    )
    .await;
    // The other Manager can take the rotation over and commit it.
    let (entries, state) = w.build(&dee, Vec::new()).await;
    let resp = w.commit_as(&dee, rotation, entries, w.grants(&state)).await;
    assert_eq!(resp.status(), 200, "{:?}", resp.text().await);
}

// ---- From other starting points

#[tokio::test]
async fn a_legacy_vault_rotates_from_cak_one_to_two() {
    let server = TestServer::start().await;
    let ada = Account::new(&server, "ada").await;
    let bea = Account::new(&server, "bea").await;
    let vault = Uuid::new_v4();
    ada.create_legacy_vault(&server, vault).await;
    let genesis = common::genesis_for(ada.id(), vault, 1);
    assert_eq!(ada.post_log(vault, &genesis, None).await.status(), 200);
    // While the CAK is derived, an All member needs no CAK of their own.
    let c1 = Uuid::new_v4();
    ada.append_ok(
        vault,
        ada.add_body(vault, &bea, Role::Editor, Scope::All),
        Some(grant_keys(bea.id(), false, &[])),
    )
    .await;
    let cy = Account::new(&server, "cy").await;
    let w = World {
        server,
        vault,
        ada,
        bea,
        cy,
    };
    let results = w.push(&w.ada, vec![rec("host-a", "host", 1)]).await;
    assert!(results.iter().all(ok), "{results:?}");
    assert_eq!(w.vaults_grant(&w.bea).await.cak_key_id, 1);

    // The rotation is also how Bea becomes a Selected member: the change
    // rides in the commit, ahead of the rotate.
    let rotation = w.start().await;
    w.stage_all(rotation).await;
    let narrow = Account::change_body(vault, w.bea.id(), Role::Editor, Scope::Selected(vec![c1]));
    let (entries, state) = w.build(&w.ada, vec![narrow]).await;
    assert_eq!((state.key_id, state.cak_key_id), (2, 2));
    let done = w.commit_ok(rotation, entries, &state).await;
    assert_eq!(done.key_id, 2);

    let ada_grant = w.vaults_grant(&w.ada).await;
    assert_eq!((ada_grant.key_id, ada_grant.cak_key_id), (2, 2));
    assert!(ada_grant.wrapped_cak.is_some());
    let bea_grant = w.vaults_grant(&w.bea).await;
    assert_eq!(bea_grant.scope, halo_server_api::Scope::Selected(vec![c1]));
    assert_eq!(bea_grant.cak_key_id, 2);
    assert!(bea_grant.wrapped_cak.is_none());
    assert_eq!(bea_grant.wrapped_cks.len(), 1);
    assert!(w.live().await.iter().all(|r| r.key_id == 2));
    // The vault can now share Selected and None.
    assert!(!w.ada.members(vault).await.rotation_due);
}

#[tokio::test]
async fn a_rotation_after_the_last_selected_member_was_narrowed_lists_no_selected_members() {
    let w = world().await;
    // Bea, the only Selected member, goes to None: the CAK-only keys she held
    // must be replaced.
    w.ada
        .append_ok(
            w.vault,
            Account::change_body(w.vault, w.bea.id(), Role::Editor, Scope::None),
            Some(grant_keys(w.bea.id(), false, &[])),
        )
        .await;
    assert!(w.ada.members(w.vault).await.rotation_due);
    let rotation = w.start().await;
    w.stage_all(rotation).await;
    let (entries, state) = w.build(&w.ada, Vec::new()).await;
    let rotate = halo_vault_log::LogEntry::from_bytes(entries[0].as_bytes()).unwrap();
    assert!(matches!(rotate.body(), EntryBody::Rotate { members, .. } if members.is_empty()));
    w.commit_ok(rotation, entries, &state).await;
    assert!(!w.ada.members(w.vault).await.rotation_due);
    let grant = w.vaults_grant(&w.bea).await;
    assert_eq!(grant.scope, halo_server_api::Scope::None);
    assert_eq!(grant.key_id, 2);
    assert!(grant.wrapped_cak.is_none() && grant.wrapped_cks.is_empty());
    let cy = w.vaults_grant(&w.cy).await;
    assert!(cy.wrapped_cak.is_some());
}
