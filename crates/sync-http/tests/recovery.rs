//! The recovery and activity endpoints of `ApiClient` and the recovery
//! stream events, against an in-process server.

mod common;

use std::sync::Arc;

use common::{blob, eventually, log_keys, quick, Member, Observer};
use halo_core_vault::{
    seal_escrow_cak, seal_escrow_vault_key, seal_recovery_seed, RecoverySeed, VaultKey,
};
use halo_server::admin;
use halo_server::audit::AuditActor;
use halo_server::testing::TestServer;
use halo_server_api::{
    AppendLogRequest, ApproveRequest, Blob, ChallengeAnswer, ErrorCode, Escrow, HolderState,
    PostSuccessor, PutEscrow, PutRecoveryKey, RecoverRequest, RecoveryKeyUpdate,
    RecoveryRequestBody, RequestState, SealedSeed, ShareSeed,
};
use halo_sync_http::{ClientError, ServerSync, SyncState};
use halo_vault_log::{EntryBody, KeyResetStatement, PublicKeys, SuccessorStatement};
use tokio::runtime::Handle;
use uuid::Uuid;

const PROOF_CONTEXT: &[u8] = b"halo recovery proof v1";

fn code<T: std::fmt::Debug>(result: Result<T, ClientError>) -> ErrorCode {
    result
        .expect_err("expected a refusal")
        .code()
        .expect("an API error")
}

async fn flag(server: &TestServer, user: Uuid) {
    admin::change_recovery_admin(&server.state, &AuditActor::cli(), user, true)
        .await
        .unwrap();
}

fn put_body(holder: &Member, seed: &RecoverySeed) -> PutRecoveryKey {
    let public = seed.key_pair().public();
    PutRecoveryKey {
        public_x25519: Blob(public.x25519.to_vec()),
        public_ed25519: Blob(public.ed25519.to_vec()),
        sealed_seed: Blob(seal_recovery_seed(&holder.keys.public(), holder.id(), seed).unwrap()),
    }
}

/// A flagged member who set up the server's key with `seed`.
async fn first_holder(server: &TestServer, name: &str, seed: &RecoverySeed) -> Member {
    let holder = Member::new(server, name).await;
    flag(server, holder.id()).await;
    holder
        .api
        .put_recovery_key(holder.access(), &put_body(&holder, seed))
        .await
        .unwrap();
    holder
}

/// A second holder, flagged and given the seed by `first`.
async fn second_holder(
    server: &TestServer,
    first: &Member,
    name: &str,
    seed: &RecoverySeed,
) -> Member {
    let holder = Member::new(server, name).await;
    flag(server, holder.id()).await;
    first
        .api
        .share_recovery_seed(
            first.access(),
            holder.id(),
            &ShareSeed {
                sealed_seed: Blob(
                    seal_recovery_seed(&holder.keys.public(), holder.id(), seed).unwrap(),
                ),
            },
        )
        .await
        .unwrap();
    holder
}

fn request_body(member: &Member) -> (RecoveryRequestBody, PublicKeys) {
    let keys = common::keys_for(Uuid::new_v4());
    let public = keys.public();
    (
        RecoveryRequestBody {
            public_x25519: Blob(public.x25519.to_vec()),
            public_ed25519: Blob(public.ed25519.to_vec()),
            wrapped_by_passphrase: Blob(vec![21; 100]),
            wrapped_by_recovery: Blob(vec![22; 100]),
        },
        {
            let _ = member;
            log_keys(&keys)
        },
    )
}

fn reset_statement(
    seed: &RecoverySeed,
    request: Uuid,
    member: &Member,
    new: PublicKeys,
) -> ApproveRequest {
    let st = KeyResetStatement {
        request_id: request,
        user_id: member.id(),
        old: log_keys(&member.keys),
        new,
        time: 1_700_000_200,
    };
    let signature = seed.key_pair().sign(&st.signing_message());
    ApproveRequest {
        statement: Blob(st.into_signed(signature).to_bytes()),
    }
}

#[tokio::test]
async fn the_recovery_key_its_holders_and_the_seed() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let ada = Member::new(&server, "ada").await;
    assert_eq!(
        code(ada.api.recovery_key(ada.access()).await),
        ErrorCode::RecoveryNotSetUp
    );
    // Not flagged: not allowed to set it up.
    assert_eq!(
        code(
            ada.api
                .put_recovery_key(ada.access(), &put_body(&ada, &seed))
                .await
        ),
        ErrorCode::NotRecoveryAdmin
    );
    flag(&server, ada.id()).await;
    let info = ada
        .api
        .put_recovery_key(ada.access(), &put_body(&ada, &seed))
        .await
        .unwrap();
    assert_eq!(
        info.public_ed25519.as_bytes(),
        seed.key_pair().public().ed25519
    );
    assert_eq!(
        ada.api.recovery_key(ada.access()).await.unwrap(),
        info,
        "any member reads it"
    );
    assert_eq!(
        code(
            ada.api
                .put_recovery_key(ada.access(), &put_body(&ada, &seed))
                .await
        ),
        ErrorCode::RecoveryExists
    );

    // A flagged user waits until the seed is shared.
    let bob = Member::new(&server, "bob").await;
    flag(&server, bob.id()).await;
    let holders = ada.api.recovery_holders(ada.access()).await.unwrap();
    let state_of = |id: Uuid| holders.iter().find(|h| h.user_id == id).unwrap().state;
    assert_eq!(state_of(ada.id()), HolderState::Confirmed);
    assert_eq!(state_of(bob.id()), HolderState::Waiting);
    assert_eq!(
        code(bob.api.recovery_holders(bob.access()).await),
        ErrorCode::NotRecoveryAdmin
    );
    assert_eq!(
        code(bob.api.my_recovery_seed(bob.access()).await),
        ErrorCode::NotFound
    );
    let sealed = Blob(seal_recovery_seed(&bob.keys.public(), bob.id(), &seed).unwrap());
    ada.api
        .share_recovery_seed(
            ada.access(),
            bob.id(),
            &ShareSeed {
                sealed_seed: sealed.clone(),
            },
        )
        .await
        .unwrap();
    let mine = bob.api.my_recovery_seed(bob.access()).await.unwrap();
    assert_eq!(mine.sealed_seed, sealed);
    assert_eq!(
        code(
            ada.api
                .share_recovery_seed(
                    ada.access(),
                    bob.id(),
                    &ShareSeed {
                        sealed_seed: sealed
                    }
                )
                .await
        ),
        ErrorCode::Conflict
    );

    // The key moves on to a successor.
    let second = RecoverySeed::generate();
    let st = SuccessorStatement {
        old: log_keys(&seed.key_pair()),
        new: log_keys(&second.key_pair()),
        time: 1_700_000_100,
    };
    let signature = seed.key_pair().sign(&st.signing_message());
    let public = second.key_pair().public();
    let successor = PostSuccessor {
        public_x25519: Blob(public.x25519.to_vec()),
        public_ed25519: Blob(public.ed25519.to_vec()),
        statement: Blob(st.into_signed(signature).to_bytes()),
        sealed_seeds: vec![SealedSeed {
            user_id: ada.id(),
            sealed: Blob(seal_recovery_seed(&ada.keys.public(), ada.id(), &second).unwrap()),
        }],
    };
    let cy = Member::new(&server, "cy").await;
    assert_eq!(
        code(cy.api.post_successor(cy.access(), &successor).await),
        ErrorCode::NotRecoveryAdmin
    );
    let replaced = ada
        .api
        .post_successor(ada.access(), &successor)
        .await
        .unwrap();
    assert_eq!(replaced.successors.len(), 1);
    assert_eq!(replaced.public_ed25519.as_bytes(), public.ed25519);
}

#[tokio::test]
async fn break_glass_opens_the_holder_calls_for_one_token() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let _ada = first_holder(&server, "ada", &seed).await;
    let cy = Member::new(&server, "cy").await;
    assert_eq!(
        code(cy.api.recovery_requests(cy.access()).await),
        ErrorCode::NotRecoveryAdmin
    );
    let challenge = cy.api.recovery_challenge(cy.access()).await.unwrap();
    // A wrong proof is refused and spends the nonce.
    let wrong = RecoverySeed::generate();
    let mut message = PROOF_CONTEXT.to_vec();
    message.extend_from_slice(challenge.nonce.as_bytes());
    message.extend_from_slice(cy.resp.device_id.as_bytes());
    let answer = |seed: &RecoverySeed, nonce: &Blob| ChallengeAnswer {
        nonce: nonce.clone(),
        signature: Blob(seed.key_pair().sign(&message).to_vec()),
    };
    assert_eq!(
        code(
            cy.api
                .answer_recovery_challenge(cy.access(), &answer(&wrong, &challenge.nonce))
                .await
        ),
        ErrorCode::StatementInvalid
    );
    let challenge = cy.api.recovery_challenge(cy.access()).await.unwrap();
    let mut message = PROOF_CONTEXT.to_vec();
    message.extend_from_slice(challenge.nonce.as_bytes());
    message.extend_from_slice(cy.resp.device_id.as_bytes());
    let right = ChallengeAnswer {
        nonce: challenge.nonce.clone(),
        signature: Blob(seed.key_pair().sign(&message).to_vec()),
    };
    cy.api
        .answer_recovery_challenge(cy.access(), &right)
        .await
        .unwrap();
    assert!(cy
        .api
        .recovery_requests(cy.access())
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn requests_are_made_listed_decided_and_their_statement_read() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let ada = first_holder(&server, "ada", &seed).await;
    let dee = Member::new(&server, "dee").await;
    assert_eq!(
        code(dee.api.my_recovery_request(dee.access()).await),
        ErrorCode::NoRequest
    );
    let (body, _) = request_body(&dee);
    let made = dee
        .api
        .create_recovery_request(dee.access(), &body)
        .await
        .unwrap();
    assert_eq!(made.state, RequestState::Open);
    assert_eq!(
        code(dee.api.create_recovery_request(dee.access(), &body).await),
        ErrorCode::RequestPending
    );
    assert_eq!(
        dee.api.my_recovery_request(dee.access()).await.unwrap().id,
        made.id
    );
    dee.api.cancel_recovery_request(dee.access()).await.unwrap();
    assert_eq!(
        code(dee.api.cancel_recovery_request(dee.access()).await),
        ErrorCode::NoRequest
    );

    // Denied.
    let denied = dee
        .api
        .create_recovery_request(dee.access(), &body)
        .await
        .unwrap();
    let open = ada.api.recovery_requests(ada.access()).await.unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].id, denied.id);
    assert_eq!(open[0].user_id, dee.id());
    ada.api
        .deny_recovery_request(ada.access(), denied.id)
        .await
        .unwrap();
    assert_eq!(
        dee.api
            .my_recovery_request(dee.access())
            .await
            .unwrap()
            .state,
        RequestState::Denied
    );
    assert_eq!(
        code(ada.api.deny_recovery_request(ada.access(), denied.id).await),
        ErrorCode::NoRequest
    );

    // Approved with a signed statement.
    let (body, new) = request_body(&dee);
    let made = dee
        .api
        .create_recovery_request(dee.access(), &body)
        .await
        .unwrap();
    let statement = reset_statement(&seed, made.id, &dee, new);
    assert_eq!(
        code(
            dee.api
                .approve_recovery_request(dee.access(), made.id, &statement)
                .await
        ),
        ErrorCode::NotRecoveryAdmin
    );
    ada.api
        .approve_recovery_request(ada.access(), made.id, &statement)
        .await
        .unwrap();
    assert_eq!(
        dee.api
            .my_recovery_request(dee.access())
            .await
            .unwrap()
            .state,
        RequestState::Approved
    );
    assert_eq!(
        ada.api.key_reset_of(ada.access(), dee.id()).await.unwrap(),
        statement
    );
    assert_eq!(
        code(ada.api.key_reset_of(ada.access(), ada.id()).await),
        ErrorCode::NotFound
    );
    dee.api
        .update_recovery_wrap(
            dee.access(),
            &RecoveryKeyUpdate {
                wrapped_by_recovery: Blob(vec![23; 100]),
            },
        )
        .await
        .unwrap();
    // No recoverable vaults, so nothing waits for a holder.
    assert!(ada
        .api
        .recovery_pending(ada.access())
        .await
        .unwrap()
        .is_empty());

    // The caller's own activity, newest first, with paging.
    let page = dee.api.activity(dee.access(), None).await.unwrap();
    assert!(page
        .events
        .iter()
        .any(|e| e.event == "recovery.request_created"));
    assert!(page
        .events
        .iter()
        .any(|e| e.event == "recovery_key.changed"));
    let last = page.events.last().unwrap().seq;
    let older = dee.api.activity(dee.access(), Some(last)).await.unwrap();
    assert!(older.events.iter().all(|e| e.seq < last));
}

fn escrow(seed: &RecoverySeed, vault: Uuid) -> Escrow {
    let public = seed.key_pair().public();
    Escrow {
        key_id: 1,
        cak_key_id: 2,
        sealed_vk: Blob(
            seal_escrow_vault_key(&public, vault, &VaultKey::from_bytes([41; 32])).unwrap(),
        ),
        sealed_cak: Blob(seal_escrow_cak(&public, vault, &VaultKey::from_bytes([42; 32])).unwrap()),
    }
}

#[tokio::test]
async fn escrow_and_the_vault_recovery_lists() {
    let server = TestServer::start().await;
    let first = RecoverySeed::generate();
    let ada = first_holder(&server, "ada", &first).await;
    let vault = ada.create_vault().await;

    // Recovery on, through the log (escrow with the entry).
    let on = ada
        .entry(
            vault,
            EntryBody::RecoveryOn {
                keys: log_keys(&first.key_pair()),
            },
        )
        .await;
    ada.api
        .append_log(
            ada.access(),
            vault,
            &AppendLogRequest {
                entry: blob(&on),
                grant: None,
                escrow: Some(escrow(&first, vault)),
            },
        )
        .await
        .unwrap();

    // The key moves on; the Manager re-seals the escrow to it.
    let second = RecoverySeed::generate();
    let st = SuccessorStatement {
        old: log_keys(&first.key_pair()),
        new: log_keys(&second.key_pair()),
        time: 1_700_000_100,
    };
    let signature = first.key_pair().sign(&st.signing_message());
    let public = second.key_pair().public();
    ada.api
        .post_successor(
            ada.access(),
            &PostSuccessor {
                public_x25519: Blob(public.x25519.to_vec()),
                public_ed25519: Blob(public.ed25519.to_vec()),
                statement: Blob(st.into_signed(signature).to_bytes()),
                sealed_seeds: vec![SealedSeed {
                    user_id: ada.id(),
                    sealed: Blob(
                        seal_recovery_seed(&ada.keys.public(), ada.id(), &second).unwrap(),
                    ),
                }],
            },
        )
        .await
        .unwrap();
    let off = ada.entry(vault, EntryBody::RecoveryOff).await;
    assert_eq!(
        code(
            ada.api
                .put_escrow(
                    ada.access(),
                    vault,
                    &PutEscrow {
                        entry: blob(&off),
                        escrow: escrow(&second, vault),
                    },
                )
                .await
        ),
        ErrorCode::BadRequest
    );
    let moved = ada
        .entry(
            vault,
            EntryBody::RecoveryOn {
                keys: log_keys(&second.key_pair()),
            },
        )
        .await;
    let done = ada
        .api
        .put_escrow(
            ada.access(),
            vault,
            &PutEscrow {
                entry: blob(&moved),
                escrow: escrow(&second, vault),
            },
        )
        .await
        .unwrap();
    assert_eq!(done.head.seq, moved.seq());

    // Nobody waits to be recovered into the vault.
    assert!(ada
        .api
        .manager_pending_recovers(ada.access(), vault)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        code(
            ada.api
                .recovery_material(ada.access(), vault, ada.id())
                .await
        ),
        ErrorCode::NoPendingRecover
    );
    let entry = ada
        .entry(
            vault,
            EntryBody::Remove {
                user: Uuid::new_v4(),
            },
        )
        .await;
    let refused = ada
        .api
        .post_recovery_recover(
            ada.access(),
            vault,
            &RecoverRequest {
                entry: blob(&entry),
                grant: halo_server_api::GrantKeys {
                    user_id: ada.id(),
                    wrapped_vk: Blob(vec![1; 48]),
                    wrapped_cak: None,
                    wrapped_cks: Vec::new(),
                },
            },
        )
        .await;
    assert!(refused.is_err());
}

#[tokio::test]
async fn the_stream_delivers_recovery_events() {
    let server = TestServer::start().await;
    let seed = RecoverySeed::generate();
    let ada = first_holder(&server, "ada", &seed).await;
    let bob = second_holder(&server, &ada, "bob", &seed).await;
    let dee = Member::new(&server, "dee").await;
    let (bob_obs, dee_obs) = (Arc::new(Observer::default()), Arc::new(Observer::default()));
    let bob_sync = ServerSync::start(
        &Handle::current(),
        bob.session(&server),
        bob_obs.clone(),
        quick(),
    );
    let dee_sync = ServerSync::start(
        &Handle::current(),
        dee.session(&server),
        dee_obs.clone(),
        quick(),
    );
    eventually("streams ready", || {
        bob_sync.state() == SyncState::Synced && dee_sync.state() == SyncState::Synced
    })
    .await;

    let (body, new) = request_body(&dee);
    let made = dee
        .api
        .create_recovery_request(dee.access(), &body)
        .await
        .unwrap();
    eventually("holder told of the request", || {
        bob_obs.recovery_requests.lock().unwrap().last() == Some(&1)
    })
    .await;

    let statement = reset_statement(&seed, made.id, &dee, new);
    ada.api
        .approve_recovery_request(ada.access(), made.id, &statement)
        .await
        .unwrap();
    eventually("requester told of the approval", || {
        dee_obs.recovery_request.lock().unwrap().last() == Some(&RequestState::Approved)
    })
    .await;
    eventually("holder told the request is gone", || {
        bob_obs.recovery_requests.lock().unwrap().last() == Some(&0)
    })
    .await;
}
