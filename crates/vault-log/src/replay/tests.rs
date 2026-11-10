use ed25519_dalek::{Signer, SigningKey};
use proptest::prelude::*;

use super::*;
use crate::MemberCks;

fn id(n: u8) -> Uuid {
    Uuid::from_bytes([n; 16])
}

fn sk(user: u8) -> SigningKey {
    SigningKey::from_bytes(&[user; 32])
}

fn keys(user: u8) -> PublicKeys {
    PublicKeys {
        x25519: [user; 32],
        ed25519: sk(user).verifying_key().to_bytes(),
    }
}

fn cks(ids: &[u8]) -> Vec<CkCommitment> {
    ids.iter()
        .map(|&n| CkCommitment {
            credential_id: id(n),
            commitment: [n ^ 0x55; 32],
        })
        .collect()
}

fn selected(ids: &[u8]) -> (Scope, Vec<CkCommitment>) {
    (
        Scope::Selected(ids.iter().map(|&n| id(n)).collect()),
        cks(ids),
    )
}

const VAULT: u8 = 0xA0;

fn sign_as(user: u8, u: UnsignedEntry) -> LogEntry {
    let sig = sk(user).sign(&u.signing_message().unwrap()).to_bytes();
    u.into_signed(sig).unwrap()
}

fn genesis_unsigned(vault: u8, creator: u8) -> UnsignedEntry {
    genesis_entry(
        id(vault),
        100,
        id(creator),
        keys(creator),
        1,
        [1; 32],
        1,
        [2; 32],
    )
}

fn genesis_for(vault: u8, creator: u8) -> LogEntry {
    sign_as(creator, genesis_unsigned(vault, creator))
}

/// A vault created by user 1.
fn fresh() -> (LogState, Vec<LogEntry>) {
    let g = genesis_for(VAULT, 1);
    (LogState::from_genesis(&g).unwrap(), vec![g])
}

fn add(user: u8, role: Role, scope: (Scope, Vec<CkCommitment>)) -> EntryBody {
    EntryBody::Add {
        user: id(user),
        keys: keys(user),
        role,
        scope: scope.0,
        ck_commits: scope.1,
    }
}

fn change(user: u8, role: Role, scope: (Scope, Vec<CkCommitment>)) -> EntryBody {
    EntryBody::Change {
        user: id(user),
        role,
        scope: scope.0,
        ck_commits: scope.1,
    }
}

fn remove(user: u8) -> EntryBody {
    EntryBody::Remove { user: id(user) }
}

fn rotate(key_id: u32, members: &[(u8, &[u8])]) -> EntryBody {
    EntryBody::Rotate {
        key_id,
        vk_commit: [7; 32],
        cak_key_id: key_id,
        cak_commit: [8; 32],
        members: members
            .iter()
            .map(|(u, ids)| MemberCks {
                user: id(*u),
                ck_commits: cks(ids),
            })
            .collect(),
    }
}

/// Signs `body` as `signer` on top of `state` and applies it.
fn push(
    state: &mut LogState,
    log: &mut Vec<LogEntry>,
    signer: u8,
    body: EntryBody,
) -> Result<(), LogError> {
    let e = sign_as(signer, state.next_entry(id(signer), 200, body));
    state.apply(&e)?;
    log.push(e);
    Ok(())
}

/// Applies an entry expected to fail and checks the state is untouched.
fn assert_apply_fails(state: &LogState, entry: &LogEntry, want: LogError) {
    let mut s = state.clone();
    assert_eq!(s.apply(entry), Err(want));
    assert_eq!(&s, state, "state must be unchanged on error");
}

/// As `assert_apply_fails`, for a well-formed next entry signed by `signer`.
fn assert_fails(state: &LogState, signer: u8, body: EntryBody, want: LogError) {
    let e = sign_as(signer, state.next_entry(id(signer), 200, body));
    assert_apply_fails(state, &e, want);
}

/// Users 1 (creator, Manager), 2 (Viewer, All), 3 (Editor, Selected [10, 11]).
fn team() -> (LogState, Vec<LogEntry>) {
    let (mut s, mut l) = fresh();
    push(
        &mut s,
        &mut l,
        1,
        add(2, Role::Viewer, (Scope::All, vec![])),
    )
    .unwrap();
    push(&mut s, &mut l, 1, add(3, Role::Editor, selected(&[10, 11]))).unwrap();
    (s, l)
}

// Genesis

#[test]
fn genesis_builds_the_state() {
    let g = genesis_for(VAULT, 1);
    let s = LogState::from_genesis(&g).unwrap();
    assert_eq!(s.vault_id, id(VAULT));
    assert_eq!(s.creator, id(1));
    assert_eq!((s.key_id, s.vk_commit), (1, [1; 32]));
    assert_eq!((s.cak_key_id, s.cak_commit), (1, [2; 32]));
    assert_eq!((s.head_seq, s.head_hash), (0, g.hash()));
    assert_eq!(
        s.members.get(&id(1)),
        Some(&Member {
            keys: keys(1),
            role: Role::Manager,
            scope: Scope::All,
            ck_commits: vec![],
        })
    );
    assert_eq!(s.members.len(), 1);
    assert!(s.is_manager(id(1)));
    assert!(!s.is_manager(id(2)));
    assert_eq!(s.member(id(1)).map(|m| m.role), Some(Role::Manager));
    assert_eq!(
        s.checkpoint(),
        Checkpoint {
            seq: 0,
            hash: g.hash()
        }
    );
}

#[test]
fn genesis_rules() {
    let (s, _) = fresh();
    let not_genesis = sign_as(1, s.next_entry(id(1), 0, remove(1)));
    assert_eq!(
        LogState::from_genesis(&not_genesis),
        Err(LogError::NotGenesis)
    );

    let mut u = genesis_unsigned(VAULT, 1);
    u.seq = 1;
    assert_eq!(
        LogState::from_genesis(&sign_as(1, u)),
        Err(LogError::BadSequence)
    );

    let mut u = genesis_unsigned(VAULT, 1);
    u.prev_hash = [1; 32];
    assert_eq!(
        LogState::from_genesis(&sign_as(1, u)),
        Err(LogError::BadPrevHash)
    );

    let mut u = genesis_unsigned(VAULT, 1);
    u.signer = id(2);
    assert_eq!(
        LogState::from_genesis(&sign_as(1, u)),
        Err(LogError::NotAuthorized)
    );

    // Signed by a key other than the creator's key in the body.
    assert_eq!(
        LogState::from_genesis(&sign_as(9, genesis_unsigned(VAULT, 1))),
        Err(LogError::BadSignature)
    );
}

// Chain rules

#[test]
fn later_entries_must_chain() {
    let (s, _) = fresh();
    let body = || add(2, Role::Viewer, (Scope::All, vec![]));

    let mut u = s.next_entry(id(1), 0, body());
    u.vault_id = id(0xA1);
    assert_apply_fails(&s, &sign_as(1, u), LogError::WrongVault);

    for seq in [0, 2, u64::MAX] {
        let mut u = s.next_entry(id(1), 0, body());
        u.seq = seq;
        assert_apply_fails(&s, &sign_as(1, u), LogError::BadSequence);
    }

    let mut u = s.next_entry(id(1), 0, body());
    u.prev_hash = [3; 32];
    assert_apply_fails(&s, &sign_as(1, u), LogError::BadPrevHash);

    // A second genesis, even one that chains correctly.
    let genesis_again = genesis_unsigned(VAULT, 1).body;
    assert_fails(&s, 1, genesis_again, LogError::NotGenesis);
}

#[test]
fn head_advances_with_each_entry() {
    let (mut s, mut l) = fresh();
    push(
        &mut s,
        &mut l,
        1,
        add(2, Role::Viewer, (Scope::All, vec![])),
    )
    .unwrap();
    assert_eq!((s.head_seq, s.head_hash), (1, l[1].hash()));
    push(&mut s, &mut l, 1, remove(2)).unwrap();
    assert_eq!((s.head_seq, s.head_hash), (2, l[2].hash()));
    assert_eq!(
        s.checkpoint(),
        Checkpoint {
            seq: 2,
            hash: l[2].hash()
        }
    );
    let e = s.next_entry(id(1), 5, remove(1));
    assert_eq!(
        (e.vault_id, e.seq, e.prev_hash, e.time, e.signer),
        (id(VAULT), 3, l[2].hash(), 5, id(1))
    );
}

// Signer rules

#[test]
fn signer_must_be_a_manager_member() {
    let (s, _) = team();
    let body = || add(4, Role::Viewer, (Scope::All, vec![]));
    // A Viewer, an Editor and a stranger cannot manage.
    assert_fails(&s, 2, body(), LogError::NotAuthorized);
    assert_fails(&s, 3, body(), LogError::NotAuthorized);
    assert_fails(&s, 9, body(), LogError::NotAuthorized);
    assert_fails(&s, 2, remove(3), LogError::NotAuthorized);
    assert_fails(&s, 3, rotate(2, &[(3, &[10, 11])]), LogError::NotAuthorized);
}

#[test]
fn signature_must_match_the_signers_state_key() {
    let (s, _) = team();
    // Signed with user 9's key but naming user 1.
    let u = s.next_entry(id(1), 0, add(4, Role::Viewer, (Scope::All, vec![])));
    assert_apply_fails(&s, &sign_as(9, u), LogError::BadSignature);
}

#[test]
fn leaving_works_for_a_viewer_and_an_editor() {
    let (mut s, mut l) = team();
    push(&mut s, &mut l, 2, remove(2)).unwrap();
    assert!(s.member(id(2)).is_none());
    push(&mut s, &mut l, 3, remove(3)).unwrap();
    assert!(s.member(id(3)).is_none());
    assert_eq!(replay(id(VAULT), &l).unwrap(), s);
}

#[test]
fn a_non_manager_may_only_remove_themselves() {
    let (s, _) = team();
    assert_fails(&s, 2, remove(3), LogError::NotAuthorized);
    // The exception needs the right signature too.
    let u = s.next_entry(id(2), 0, remove(2));
    assert_apply_fails(&s, &sign_as(3, u), LogError::BadSignature);
}

#[test]
fn a_removed_manager_cannot_sign_later() {
    let (mut s, mut l) = fresh();
    push(
        &mut s,
        &mut l,
        1,
        add(2, Role::Manager, (Scope::All, vec![])),
    )
    .unwrap();
    push(&mut s, &mut l, 1, remove(2)).unwrap();
    assert_fails(
        &s,
        2,
        add(4, Role::Viewer, (Scope::All, vec![])),
        LogError::NotAuthorized,
    );
}

// Membership rules

#[test]
fn add_applies_and_rejects_existing_members() {
    let (mut s, mut l) = team();
    assert_fails(
        &s,
        1,
        add(2, Role::Editor, (Scope::All, vec![])),
        LogError::AlreadyMember,
    );
    assert_fails(
        &s,
        1,
        add(1, Role::Manager, (Scope::All, vec![])),
        LogError::AlreadyMember,
    );
    push(
        &mut s,
        &mut l,
        1,
        add(4, Role::Editor, (Scope::None, vec![])),
    )
    .unwrap();
    assert_eq!(
        s.member(id(4)),
        Some(&Member {
            keys: keys(4),
            role: Role::Editor,
            scope: Scope::None,
            ck_commits: vec![],
        })
    );
    assert_eq!(s.member(id(3)).unwrap().ck_commits, cks(&[10, 11]));
}

#[test]
fn change_applies_and_needs_a_member() {
    let (mut s, mut l) = team();
    assert_fails(
        &s,
        1,
        change(9, Role::Viewer, (Scope::All, vec![])),
        LogError::UnknownMember,
    );
    push(
        &mut s,
        &mut l,
        1,
        change(3, Role::Viewer, selected(&[10, 11, 12])),
    )
    .unwrap();
    let m = s.member(id(3)).unwrap();
    assert_eq!(m.role, Role::Viewer);
    assert_eq!(m.scope, selected(&[10, 11, 12]).0);
    assert_eq!(m.ck_commits, cks(&[10, 11, 12]));
    assert_eq!(m.keys, keys(3));
}

#[test]
fn remove_applies_and_needs_a_member() {
    let (mut s, mut l) = team();
    assert_fails(&s, 1, remove(9), LogError::UnknownMember);
    push(&mut s, &mut l, 1, remove(3)).unwrap();
    assert!(s.member(id(3)).is_none());
    assert_eq!(s.members.len(), 2);
}

#[test]
fn managers_need_scope_all() {
    let (s, _) = team();
    assert_fails(
        &s,
        1,
        add(4, Role::Manager, (Scope::None, vec![])),
        LogError::ManagerScope,
    );
    assert_fails(
        &s,
        1,
        add(4, Role::Manager, selected(&[10])),
        LogError::ManagerScope,
    );
    assert_fails(
        &s,
        1,
        change(3, Role::Manager, selected(&[10, 11])),
        LogError::ManagerScope,
    );
    let (mut s, mut l) = team();
    push(
        &mut s,
        &mut l,
        1,
        change(3, Role::Manager, (Scope::All, vec![])),
    )
    .unwrap();
    assert!(s.is_manager(id(3)));
}

#[test]
fn the_last_manager_cannot_leave_or_be_demoted() {
    let (s, _) = team();
    assert_fails(&s, 1, remove(1), LogError::NoManager);
    assert_fails(
        &s,
        1,
        change(1, Role::Editor, (Scope::All, vec![])),
        LogError::NoManager,
    );
    // Staying a Manager is fine, and with a second Manager the first may
    // leave, after which the second is the last.
    let (mut s, mut l) = team();
    push(
        &mut s,
        &mut l,
        1,
        change(1, Role::Manager, (Scope::All, vec![])),
    )
    .unwrap();
    push(
        &mut s,
        &mut l,
        1,
        change(2, Role::Manager, (Scope::All, vec![])),
    )
    .unwrap();
    push(&mut s, &mut l, 1, remove(1)).unwrap();
    assert_fails(&s, 2, remove(2), LogError::NoManager);
    assert_fails(
        &s,
        2,
        change(2, Role::Viewer, (Scope::All, vec![])),
        LogError::NoManager,
    );
}

// Rotation

#[test]
fn rotate_replaces_keys_and_commitments() {
    let (mut s, mut l) = team();
    let mut body = rotate(2, &[(3, &[10, 11])]);
    if let EntryBody::Rotate { members, .. } = &mut body {
        members[0].ck_commits[0].commitment = [0xEE; 32];
    }
    push(&mut s, &mut l, 1, body).unwrap();
    assert_eq!((s.key_id, s.vk_commit), (2, [7; 32]));
    assert_eq!((s.cak_key_id, s.cak_commit), (2, [8; 32]));
    assert_eq!(
        s.member(id(3)).unwrap().ck_commits[0].commitment,
        [0xEE; 32]
    );
    assert_eq!(s.member(id(3)).unwrap().ck_commits[1], cks(&[10, 11])[1]);
    assert_eq!(s.head_seq, 3);
    assert!(s.member(id(2)).unwrap().ck_commits.is_empty());
    push(&mut s, &mut l, 1, rotate(3, &[(3, &[10, 11])])).unwrap();
    assert_eq!(replay(id(VAULT), &l).unwrap(), s);
}

#[test]
fn rotate_key_ids_must_advance_by_one() {
    let (s, _) = team();
    let members: &[(u8, &[u8])] = &[(3, &[10, 11])];
    for bad in [0, 1, 3] {
        assert_fails(&s, 1, rotate(bad, members), LogError::BadKeyId);
    }
    for bad_cak in [1, 5] {
        let mut body = rotate(2, members);
        if let EntryBody::Rotate { cak_key_id, .. } = &mut body {
            *cak_key_id = bad_cak;
        }
        assert_fails(&s, 1, body, LogError::BadKeyId);
    }
}

#[test]
fn rotate_rejects_a_missing_or_extra_selected_member() {
    let (mut s, mut l) = team();
    // Missing: user 3 is Selected but not listed.
    assert_fails(&s, 1, rotate(2, &[]), LogError::BadCommitments);
    // Extra: user 2 has scope All, user 9 is no member.
    assert_fails(
        &s,
        1,
        rotate(2, &[(2, &[]), (3, &[10, 11])]),
        LogError::BadCommitments,
    );
    assert_fails(
        &s,
        1,
        rotate(2, &[(3, &[10, 11]), (9, &[])]),
        LogError::BadCommitments,
    );
    // Wrong member for the Selected slot.
    assert_fails(
        &s,
        1,
        rotate(2, &[(2, &[10, 11])]),
        LogError::BadCommitments,
    );
    // A second Selected member must be listed too.
    push(&mut s, &mut l, 1, add(4, Role::Viewer, selected(&[12]))).unwrap();
    assert_fails(
        &s,
        1,
        rotate(2, &[(3, &[10, 11])]),
        LogError::BadCommitments,
    );
    push(&mut s, &mut l, 1, rotate(2, &[(3, &[10, 11]), (4, &[12])])).unwrap();
}

#[test]
fn rotate_rejects_commitments_for_the_wrong_credentials() {
    let (s, _) = team();
    assert_fails(&s, 1, rotate(2, &[(3, &[10])]), LogError::BadCommitments);
    assert_fails(
        &s,
        1,
        rotate(2, &[(3, &[10, 11, 12])]),
        LogError::BadCommitments,
    );
    assert_fails(
        &s,
        1,
        rotate(2, &[(3, &[10, 12])]),
        LogError::BadCommitments,
    );
}

#[test]
fn an_empty_selected_scope_is_listed_by_rotation() {
    let (mut s, mut l) = fresh();
    push(
        &mut s,
        &mut l,
        1,
        add(2, Role::Viewer, (Scope::Selected(vec![]), vec![])),
    )
    .unwrap();
    assert_fails(&s, 1, rotate(2, &[]), LogError::BadCommitments);
    push(&mut s, &mut l, 1, rotate(2, &[(2, &[])])).unwrap();
}

// replay and checkpoints

#[test]
fn replay_rules() {
    assert_eq!(replay(id(VAULT), &[]), Err(LogError::Empty));
    let g = genesis_for(0xA1, 1);
    assert_eq!(replay(id(VAULT), &[g]), Err(LogError::WrongVault));
    let (s, l) = team();
    assert_eq!(replay(id(VAULT), &l).unwrap(), s);
    // A log that does not start with a genesis.
    assert_eq!(replay(id(VAULT), &l[1..]), Err(LogError::NotGenesis));
}

#[test]
fn checkpoint_is_ok_rollback_or_fork() {
    let (s, l) = team();
    assert_eq!(check_checkpoint(&l, s.checkpoint()), Ok(()));
    let first = Checkpoint {
        seq: 0,
        hash: l[0].hash(),
    };
    assert_eq!(check_checkpoint(&l, first), Ok(()));
    assert_eq!(
        check_checkpoint(&l[..2], s.checkpoint()),
        Err(LogError::Rollback)
    );
    assert_eq!(
        check_checkpoint(&[], s.checkpoint()),
        Err(LogError::Rollback)
    );
    let far = Checkpoint {
        seq: u64::MAX,
        hash: [0; 32],
    };
    assert_eq!(check_checkpoint(&l, far), Err(LogError::Rollback));
    // Another history of the same length.
    let (mut s2, mut l2) = fresh();
    push(
        &mut s2,
        &mut l2,
        1,
        add(2, Role::Viewer, (Scope::All, vec![])),
    )
    .unwrap();
    push(
        &mut s2,
        &mut l2,
        1,
        add(4, Role::Viewer, (Scope::All, vec![])),
    )
    .unwrap();
    assert_eq!(check_checkpoint(&l2, s.checkpoint()), Err(LogError::Fork));
}

// Property test: random valid histories

/// Builds a valid history from random choices. Each step picks an operation
/// and its parameters from `(op, a, b, c)`; steps that would be invalid are
/// skipped, so every entry pushed is valid.
fn build(steps: &[(u8, u8, u8, u8)]) -> (LogState, Vec<LogEntry>) {
    let (mut s, mut l) = fresh();
    for &(op, a, b, c) in steps {
        let users: Vec<u8> = s.members.keys().map(|u| u.as_bytes()[0]).collect();
        let managers: Vec<u8> = users
            .iter()
            .copied()
            .filter(|&u| s.is_manager(id(u)))
            .collect();
        let manager = managers[a as usize % managers.len()];
        let target = 1 + b % 6;
        let role = [Role::Viewer, Role::Editor, Role::Manager][(c % 3) as usize];
        let scope = if role == Role::Manager {
            (Scope::All, vec![])
        } else {
            match (c / 3) % 3 {
                0 => (Scope::All, vec![]),
                1 => (Scope::None, vec![]),
                _ => {
                    let ids: Vec<u8> = (10..14).filter(|i| (a >> (i - 10)) & 1 == 1).collect();
                    selected(&ids)
                }
            }
        };
        let (signer, body) = match op % 4 {
            0 if !users.contains(&target) => (manager, add(target, role, scope)),
            1 if users.contains(&target) && (role == Role::Manager || managers != [target]) => {
                (manager, change(target, role, scope))
            }
            2 if users.contains(&target) && managers != [target] => {
                let signer = if c % 2 == 0 { target } else { manager };
                (signer, remove(target))
            }
            3 => {
                let listed: Vec<(u8, Vec<u8>)> = s
                    .members
                    .iter()
                    .filter_map(|(u, m)| match &m.scope {
                        Scope::Selected(ids) => Some((
                            u.as_bytes()[0],
                            ids.iter().map(|i| i.as_bytes()[0]).collect(),
                        )),
                        _ => None,
                    })
                    .collect();
                let members: Vec<(u8, &[u8])> =
                    listed.iter().map(|(u, ids)| (*u, ids.as_slice())).collect();
                (manager, rotate(s.key_id + 1, &members))
            }
            _ => continue,
        };
        push(&mut s, &mut l, signer, body).expect("generated entry is valid");
    }
    (s, l)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn random_histories_replay_and_reject_tampering(
        steps in prop::collection::vec(any::<(u8, u8, u8, u8)>(), 0..16),
        i in any::<prop::sample::Index>(),
        j in any::<prop::sample::Index>(),
    ) {
        let (stepwise, log) = build(&steps);
        prop_assert_eq!(replay(id(VAULT), &log).unwrap(), stepwise);

        if log.len() > 1 {
            // Dropping any entry but the last breaks the chain (dropping the
            // last just gives a shorter, valid log).
            let mut shorter = log.clone();
            shorter.remove(i.index(log.len() - 1));
            prop_assert!(replay(id(VAULT), &shorter).is_err());

            // Swapping two different entries breaks it too.
            let a = i.index(log.len());
            let b = (a + 1 + j.index(log.len() - 1)) % log.len();
            prop_assert_ne!(a, b);
            let mut swapped = log.clone();
            swapped.swap(a, b);
            prop_assert!(replay(id(VAULT), &swapped).is_err());
        }
    }
}
