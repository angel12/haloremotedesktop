use ed25519_dalek::{Signer, SigningKey};
use proptest::prelude::*;

use super::*;
use crate::{MemberCks, Rule, RECOVERY_SIGNER};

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
        via_rules: Vec::new(),
    }
}

fn change(user: u8, role: Role, scope: (Scope, Vec<CkCommitment>)) -> EntryBody {
    EntryBody::Change {
        user: id(user),
        role,
        scope: scope.0,
        ck_commits: scope.1,
        via_rules: Vec::new(),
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
            via_rules: Vec::new(),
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
            via_rules: Vec::new(),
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

// Group rules

fn rule(n: u8, role: Role, scope: Scope) -> Rule {
    Rule {
        id: id(n),
        group_dn: format!("cn=group{n},ou=groups,dc=halo,dc=test"),
        group_name: format!("group{n}"),
        role,
        scope,
    }
}

fn rule_add(n: u8, role: Role, scope: Scope) -> EntryBody {
    EntryBody::RuleAdd {
        rule: rule(n, role, scope),
    }
}

fn rule_remove(n: u8) -> EntryBody {
    EntryBody::RuleRemove { rule_id: id(n) }
}

fn add_via(user: u8, role: Role, scope: (Scope, Vec<CkCommitment>), via: &[u8]) -> EntryBody {
    match add(user, role, scope) {
        EntryBody::Add {
            user,
            keys,
            role,
            scope,
            ck_commits,
            ..
        } => EntryBody::Add {
            user,
            keys,
            role,
            scope,
            ck_commits,
            via_rules: via.iter().map(|&n| id(n)).collect(),
        },
        _ => unreachable!(),
    }
}

fn change_via(user: u8, role: Role, scope: (Scope, Vec<CkCommitment>), via: &[u8]) -> EntryBody {
    match change(user, role, scope) {
        EntryBody::Change {
            user,
            role,
            scope,
            ck_commits,
            ..
        } => EntryBody::Change {
            user,
            role,
            scope,
            ck_commits,
            via_rules: via.iter().map(|&n| id(n)).collect(),
        },
        _ => unreachable!(),
    }
}

/// `team()` plus live rules 20 (Viewer, All), 21 (Editor, Selected [10]) and
/// 22 (Viewer, Selected [11]).
fn with_rules() -> (LogState, Vec<LogEntry>) {
    let (mut s, mut l) = team();
    push(&mut s, &mut l, 1, rule_add(20, Role::Viewer, Scope::All)).unwrap();
    push(
        &mut s,
        &mut l,
        1,
        rule_add(21, Role::Editor, selected(&[10]).0),
    )
    .unwrap();
    push(
        &mut s,
        &mut l,
        1,
        rule_add(22, Role::Viewer, selected(&[11]).0),
    )
    .unwrap();
    (s, l)
}

#[test]
fn rule_add_and_remove_update_the_live_rules() {
    let (s, l) = fresh();
    assert!(s.rules.is_empty());
    let (mut s, mut l2) = (s, l);
    push(&mut s, &mut l2, 1, rule_add(20, Role::Viewer, Scope::All)).unwrap();
    assert_eq!(
        s.rules.get(&id(20)),
        Some(&rule(20, Role::Viewer, Scope::All))
    );
    assert_eq!(s.head_seq, 1);
    push(&mut s, &mut l2, 1, rule_remove(20)).unwrap();
    assert!(s.rules.is_empty());
    // A full replay agrees.
    assert_eq!(replay(id(VAULT), &l2).unwrap(), s);
}

#[test]
fn rule_entries_need_a_manager_signer() {
    let (s, _) = with_rules();
    for body in [rule_add(30, Role::Viewer, Scope::None), rule_remove(20)] {
        assert_fails(&s, 2, body.clone(), LogError::NotAuthorized);
        assert_fails(&s, 3, body.clone(), LogError::NotAuthorized);
        // Not a member at all.
        assert_fails(&s, 9, body, LogError::NotAuthorized);
    }
}

#[test]
fn rule_add_refuses_a_reused_id_even_after_removal() {
    let (mut s, mut l) = with_rules();
    assert_fails(
        &s,
        1,
        rule_add(20, Role::Editor, Scope::None),
        LogError::RuleIdReused,
    );
    push(&mut s, &mut l, 1, rule_remove(20)).unwrap();
    assert_fails(
        &s,
        1,
        rule_add(20, Role::Viewer, Scope::All),
        LogError::RuleIdReused,
    );
    // The used-id memory is rebuilt by replay.
    let fresh_state = replay(id(VAULT), &l).unwrap();
    assert_fails(
        &fresh_state,
        1,
        rule_add(20, Role::Viewer, Scope::All),
        LogError::RuleIdReused,
    );
}

#[test]
fn rule_add_refuses_a_manager_rule() {
    let (s, _) = fresh();
    assert_fails(
        &s,
        1,
        rule_add(20, Role::Manager, Scope::All),
        LogError::RuleRoleNotAllowed,
    );
}

#[test]
fn rule_remove_needs_a_live_rule() {
    let (mut s, mut l) = with_rules();
    assert_fails(&s, 1, rule_remove(99), LogError::UnknownRule);
    push(&mut s, &mut l, 1, rule_remove(20)).unwrap();
    assert_fails(&s, 1, rule_remove(20), LogError::UnknownRule);
}

#[test]
fn add_via_rules_checks_the_rules_and_the_result() {
    let (mut s, mut l) = with_rules();
    // Unknown rule.
    assert_fails(
        &s,
        1,
        add_via(4, Role::Viewer, (Scope::All, vec![]), &[99]),
        LogError::UnknownRule,
    );
    // Wrong role, wrong scope.
    assert_fails(
        &s,
        1,
        add_via(4, Role::Editor, (Scope::All, vec![]), &[20]),
        LogError::RuleMismatch,
    );
    assert_fails(
        &s,
        1,
        add_via(4, Role::Viewer, (Scope::None, vec![]), &[20]),
        LogError::RuleMismatch,
    );
    // A Selected result needs the right ids.
    assert_fails(
        &s,
        1,
        add_via(4, Role::Editor, selected(&[10, 11]), &[21]),
        LogError::RuleMismatch,
    );
    // Cited rules are the whole story: a stronger result of rules not cited is not ok.
    assert_fails(
        &s,
        1,
        add_via(4, Role::Editor, (Scope::All, vec![]), &[21, 22]),
        LogError::RuleMismatch,
    );
    // Right: Editor over Viewer, All over Selected.
    push(
        &mut s,
        &mut l,
        1,
        add_via(4, Role::Editor, (Scope::All, vec![]), &[20, 21]),
    )
    .unwrap();
    let m = s.member(id(4)).unwrap();
    assert_eq!(m.via_rules, vec![id(20), id(21)]);
    assert!(m.rule_managed());
    // Selected union, sorted, with commitments as for any add.
    push(
        &mut s,
        &mut l,
        1,
        add_via(5, Role::Editor, selected(&[10, 11]), &[21, 22]),
    )
    .unwrap();
    assert_eq!(s.member(id(5)).unwrap().ck_commits, cks(&[10, 11]));
    assert_eq!(replay(id(VAULT), &l).unwrap(), s);
}

#[test]
fn add_via_rules_keeps_the_usual_add_rules() {
    let (s, _) = with_rules();
    assert_fails(
        &s,
        1,
        add_via(2, Role::Viewer, (Scope::All, vec![]), &[20]),
        LogError::AlreadyMember,
    );
    assert_fails(
        &s,
        2,
        add_via(4, Role::Viewer, (Scope::All, vec![]), &[20]),
        LogError::NotAuthorized,
    );
}

#[test]
fn change_via_rules_checks_the_rules_and_the_result() {
    let (mut s, mut l) = with_rules();
    assert_fails(
        &s,
        1,
        change_via(2, Role::Viewer, (Scope::All, vec![]), &[99]),
        LogError::UnknownRule,
    );
    assert_fails(
        &s,
        1,
        change_via(2, Role::Editor, (Scope::All, vec![]), &[20]),
        LogError::RuleMismatch,
    );
    assert_fails(
        &s,
        1,
        change_via(9, Role::Viewer, (Scope::All, vec![]), &[20]),
        LogError::UnknownMember,
    );
    push(
        &mut s,
        &mut l,
        1,
        change_via(2, Role::Viewer, (Scope::All, vec![]), &[20]),
    )
    .unwrap();
    assert_eq!(s.member(id(2)).unwrap().via_rules, vec![id(20)]);
    // Narrowing through a rule change updates via_rules too.
    push(
        &mut s,
        &mut l,
        1,
        change_via(2, Role::Viewer, selected(&[11]), &[22]),
    )
    .unwrap();
    assert_eq!(s.member(id(2)).unwrap().via_rules, vec![id(22)]);
    assert_eq!(replay(id(VAULT), &l).unwrap(), s);
}

#[test]
fn a_removed_rule_cannot_be_cited_but_members_keep_their_state() {
    let (mut s, mut l) = with_rules();
    push(
        &mut s,
        &mut l,
        1,
        add_via(4, Role::Viewer, (Scope::All, vec![]), &[20]),
    )
    .unwrap();
    push(&mut s, &mut l, 1, rule_remove(20)).unwrap();
    // The member stays (the server decides on departure); the log does not auto-remove.
    assert_eq!(s.member(id(4)).unwrap().via_rules, vec![id(20)]);
    assert_fails(
        &s,
        1,
        add_via(5, Role::Viewer, (Scope::All, vec![]), &[20]),
        LogError::UnknownRule,
    );
}

#[test]
fn a_manual_change_makes_a_rule_managed_member_manual() {
    let (mut s, mut l) = with_rules();
    push(
        &mut s,
        &mut l,
        1,
        add_via(4, Role::Viewer, (Scope::All, vec![]), &[20]),
    )
    .unwrap();
    assert!(s.member(id(4)).unwrap().rule_managed());
    push(
        &mut s,
        &mut l,
        1,
        change(4, Role::Viewer, (Scope::All, vec![])),
    )
    .unwrap();
    let m = s.member(id(4)).unwrap();
    assert!(!m.rule_managed());
    assert!(m.via_rules.is_empty());
    assert_eq!(replay(id(VAULT), &l).unwrap(), s);
    // Manual members are manual from the start.
    assert!(!s.member(id(2)).unwrap().rule_managed());
}

#[test]
fn remove_drops_a_rule_managed_member() {
    let (mut s, mut l) = with_rules();
    push(
        &mut s,
        &mut l,
        1,
        add_via(4, Role::Viewer, (Scope::All, vec![]), &[20]),
    )
    .unwrap();
    push(&mut s, &mut l, 1, remove(4)).unwrap();
    assert!(s.member(id(4)).is_none());
}

#[test]
fn rules_survive_rotation() {
    let (mut s, mut l) = with_rules();
    push(
        &mut s,
        &mut l,
        1,
        add_via(4, Role::Viewer, (Scope::All, vec![]), &[20]),
    )
    .unwrap();
    let before_rules = s.rules.clone();
    push(&mut s, &mut l, 1, rotate(2, &[(3, &[10, 11])])).unwrap();
    assert_eq!(s.rules, before_rules);
    assert_eq!(s.member(id(4)).unwrap().via_rules, vec![id(20)]);
    // A rotated log can still cite its rules and refuse reuse.
    push(
        &mut s,
        &mut l,
        1,
        add_via(5, Role::Viewer, (Scope::All, vec![]), &[20]),
    )
    .unwrap();
    assert_fails(
        &s,
        1,
        rule_add(20, Role::Viewer, Scope::All),
        LogError::RuleIdReused,
    );
}

#[test]
fn rule_entries_cannot_precede_genesis_rules() {
    // A rule entry has the usual chain checks.
    let (s, _) = fresh();
    let mut u = s.next_entry(id(1), 0, rule_add(20, Role::Viewer, Scope::All));
    u.seq = 5;
    assert_apply_fails(&s, &sign_as(1, u), LogError::BadSequence);
}

// Admin recovery

/// The recovery key's seed in these tests.
const RK: u8 = 0xE0;

fn recovery_on(seed: u8) -> EntryBody {
    EntryBody::RecoveryOn { keys: keys(seed) }
}

fn recover(user: u8, seed: u8) -> EntryBody {
    EntryBody::Recover {
        user: id(user),
        keys: keys(seed),
    }
}

/// Signs `body` with key `seed` as signer `signer` on top of `state`.
fn signed_by(state: &LogState, seed: u8, signer: Uuid, body: EntryBody) -> LogEntry {
    sign_as(seed, state.next_entry(signer, 200, body))
}

/// As `push`, signed with key `seed` as signer `signer`.
fn push_as(
    state: &mut LogState,
    log: &mut Vec<LogEntry>,
    seed: u8,
    signer: Uuid,
    body: EntryBody,
) -> Result<(), LogError> {
    let e = signed_by(state, seed, signer, body);
    state.apply(&e)?;
    log.push(e);
    Ok(())
}

/// `team()` with recovery on under key `RK`.
fn team_with_recovery() -> (LogState, Vec<LogEntry>) {
    let (mut s, mut l) = team();
    push(&mut s, &mut l, 1, recovery_on(RK)).unwrap();
    (s, l)
}

#[test]
fn recovery_starts_off() {
    let (s, _) = fresh();
    assert_eq!(s.recovery, None);
    assert!(!s.recovery_ever_set);
}

#[test]
fn recovery_on_is_for_managers_and_needs_a_new_key() {
    let (mut s, mut l) = team();
    assert_fails(&s, 3, recovery_on(RK), LogError::NotAuthorized);
    assert_fails(&s, 2, recovery_on(RK), LogError::NotAuthorized);
    push(&mut s, &mut l, 1, recovery_on(RK)).unwrap();
    assert_eq!(s.recovery, Some(keys(RK)));
    assert!(s.recovery_ever_set);
    assert_fails(&s, 1, recovery_on(RK), LogError::RecoveryKeyUnchanged);
    // A different key while on replaces it.
    push(&mut s, &mut l, 1, recovery_on(RK + 1)).unwrap();
    assert_eq!(s.recovery, Some(keys(RK + 1)));
    assert_eq!(replay(id(VAULT), &l).unwrap(), s);
}

#[test]
fn recovery_off_needs_recovery_on() {
    let (mut s, mut l) = team();
    // Never set.
    assert_fails(&s, 1, EntryBody::RecoveryOff, LogError::RecoveryNotOn);
    push(&mut s, &mut l, 1, recovery_on(RK)).unwrap();
    assert_fails(&s, 3, EntryBody::RecoveryOff, LogError::NotAuthorized);
    push(&mut s, &mut l, 1, EntryBody::RecoveryOff).unwrap();
    assert_eq!(s.recovery, None);
    assert!(s.recovery_ever_set);
    // Already off.
    assert_fails(&s, 1, EntryBody::RecoveryOff, LogError::RecoveryNotOn);
    // And on again.
    push(&mut s, &mut l, 1, recovery_on(RK)).unwrap();
    assert_eq!(s.recovery, Some(keys(RK)));
    assert_eq!(replay(id(VAULT), &l).unwrap(), s);
}

#[test]
fn a_manager_recover_replaces_only_the_keys() {
    let (mut s, mut l) = with_rules();
    push(
        &mut s,
        &mut l,
        1,
        add_via(4, Role::Editor, selected(&[10]), &[21]),
    )
    .unwrap();
    let before3 = s.member(id(3)).unwrap().clone();
    let before4 = s.member(id(4)).unwrap().clone();
    push(&mut s, &mut l, 1, recover(3, 0x33)).unwrap();
    push(&mut s, &mut l, 1, recover(4, 0x44)).unwrap();
    assert_eq!(
        s.member(id(3)),
        Some(&Member {
            keys: keys(0x33),
            ..before3
        })
    );
    assert_eq!(
        s.member(id(4)),
        Some(&Member {
            keys: keys(0x44),
            ..before4
        })
    );
    assert!(s.member(id(4)).unwrap().rule_managed());
    assert_eq!(replay(id(VAULT), &l).unwrap(), s);

    // The Editor's old key no longer verifies; the new one does.
    let old = signed_by(&s, 3, id(3), remove(3));
    assert_apply_fails(&s, &old, LogError::BadSignature);
    push_as(&mut s, &mut l, 0x33, id(3), remove(3)).unwrap();
    assert!(s.member(id(3)).is_none());
    assert_eq!(replay(id(VAULT), &l).unwrap(), s);
}

#[test]
fn a_recovered_manager_signs_with_the_new_key() {
    let (mut s, mut l) = team();
    push(
        &mut s,
        &mut l,
        1,
        add(5, Role::Manager, (Scope::All, vec![])),
    )
    .unwrap();
    push(&mut s, &mut l, 1, recover(5, 0x55)).unwrap();
    let body = || add(6, Role::Viewer, (Scope::All, vec![]));
    assert_apply_fails(&s, &signed_by(&s, 5, id(5), body()), LogError::BadSignature);
    push_as(&mut s, &mut l, 0x55, id(5), body()).unwrap();
    assert!(s.member(id(6)).is_some());
    assert_eq!(replay(id(VAULT), &l).unwrap(), s);
}

#[test]
fn the_recovery_signer_recovers_the_only_manager() {
    let (mut s, mut l) = team_with_recovery();
    push_as(&mut s, &mut l, RK, RECOVERY_SIGNER, recover(1, 0x11)).unwrap();
    assert_eq!(s.member(id(1)).unwrap().keys, keys(0x11));
    assert_eq!(s.member(id(1)).unwrap().role, Role::Manager);
    assert!(s.member(RECOVERY_SIGNER).is_none());
    // The Manager rotates with the new key; the old one is refused.
    let body = || rotate(2, &[(3, &[10, 11])]);
    assert_apply_fails(&s, &signed_by(&s, 1, id(1), body()), LogError::BadSignature);
    push_as(&mut s, &mut l, 0x11, id(1), body()).unwrap();
    assert_eq!(s.key_id, 2);
    assert_eq!(replay(id(VAULT), &l).unwrap(), s);
}

#[test]
fn the_recovery_signer_may_only_sign_recover() {
    let (mut s, mut l) = team_with_recovery();
    push(&mut s, &mut l, 1, rule_add(20, Role::Viewer, Scope::All)).unwrap();
    let bodies = [
        add(4, Role::Viewer, (Scope::All, vec![])),
        remove(3),
        change(3, Role::Viewer, (Scope::All, vec![])),
        rotate(2, &[(3, &[10, 11])]),
        rule_add(21, Role::Viewer, Scope::All),
        rule_remove(20),
        recovery_on(RK + 1),
        recovery_on(RK),
        EntryBody::RecoveryOff,
    ];
    for body in bodies {
        let e = signed_by(&s, RK, RECOVERY_SIGNER, body);
        assert_apply_fails(&s, &e, LogError::NotAuthorized);
    }
}

#[test]
fn the_recovery_signer_needs_recovery_on() {
    // Never on.
    let (s, _) = team();
    let e = signed_by(&s, RK, RECOVERY_SIGNER, recover(3, 0x33));
    assert_apply_fails(&s, &e, LogError::RecoveryNotOn);
    // Turned off.
    let (mut s, mut l) = team_with_recovery();
    push(&mut s, &mut l, 1, EntryBody::RecoveryOff).unwrap();
    let e = signed_by(&s, RK, RECOVERY_SIGNER, recover(3, 0x33));
    assert_apply_fails(&s, &e, LogError::RecoveryNotOn);
}

#[test]
fn the_recovery_signer_needs_the_logged_key() {
    let (mut s, mut l) = team_with_recovery();
    // A member's key, or another key, under the nil id.
    for seed in [1, 3, RK + 1] {
        let e = signed_by(&s, seed, RECOVERY_SIGNER, recover(3, 0x33));
        assert_apply_fails(&s, &e, LogError::BadSignature);
    }
    // After a replacement only the new key works.
    push(&mut s, &mut l, 1, recovery_on(RK + 1)).unwrap();
    let e = signed_by(&s, RK, RECOVERY_SIGNER, recover(3, 0x33));
    assert_apply_fails(&s, &e, LogError::BadSignature);
    push_as(&mut s, &mut l, RK + 1, RECOVERY_SIGNER, recover(3, 0x33)).unwrap();
    assert_eq!(s.member(id(3)).unwrap().keys, keys(0x33));
    assert_eq!(replay(id(VAULT), &l).unwrap(), s);
}

#[test]
fn recover_needs_another_current_member_and_new_keys() {
    let (mut s, mut l) = team_with_recovery();
    assert_fails(&s, 1, recover(9, 0x99), LogError::UnknownMember);
    assert_fails(&s, 1, recover(1, 0x11), LogError::NotAuthorized);
    assert_fails(&s, 1, recover(3, 3), LogError::KeysUnchanged);
    // A non-Manager cannot recover anyone, themself included.
    assert_fails(&s, 3, recover(2, 0x22), LogError::NotAuthorized);
    assert_fails(&s, 3, recover(3, 0x33), LogError::NotAuthorized);
    // The same rules bind the recovery signer.
    for (body, want) in [
        (recover(9, 0x99), LogError::UnknownMember),
        (recover(3, 3), LogError::KeysUnchanged),
    ] {
        let e = signed_by(&s, RK, RECOVERY_SIGNER, body);
        assert_apply_fails(&s, &e, want);
    }
    // A removed member cannot be recovered.
    push(&mut s, &mut l, 1, remove(3)).unwrap();
    assert_fails(&s, 1, recover(3, 0x33), LogError::UnknownMember);
}

#[test]
fn the_nil_user_cannot_be_added() {
    let (s, _) = team();
    let body = EntryBody::Add {
        user: Uuid::nil(),
        keys: keys(RK),
        role: Role::Viewer,
        scope: Scope::All,
        ck_commits: vec![],
        via_rules: vec![],
    };
    assert_fails(&s, 1, body, LogError::ReservedId);
}

#[test]
fn the_nil_user_cannot_create_a_vault() {
    let u = genesis_entry(id(VAULT), 100, Uuid::nil(), keys(1), 1, [1; 32], 1, [2; 32]);
    let g = sign_as(1, u);
    assert_eq!(LogState::from_genesis(&g), Err(LogError::ReservedId));
    assert_eq!(replay(id(VAULT), &[g]), Err(LogError::ReservedId));
}

#[test]
fn recovery_entries_keep_the_chain_rules() {
    let (s, _) = team_with_recovery();
    let mut u = s.next_entry(RECOVERY_SIGNER, 0, recover(3, 0x33));
    u.seq += 1;
    assert_apply_fails(&s, &sign_as(RK, u), LogError::BadSequence);
    let mut u = s.next_entry(RECOVERY_SIGNER, 0, recover(3, 0x33));
    u.prev_hash = [9; 32];
    assert_apply_fails(&s, &sign_as(RK, u), LogError::BadPrevHash);
}

// Property test: random histories with recovery

/// Builds a valid history of adds, removes and recovery entries from random
/// choices, tracking each member's current key seed. Invalid steps are
/// skipped.
fn build_recovery(steps: &[(u8, u8, u8)]) -> (LogState, Vec<LogEntry>) {
    let (mut s, mut l) = fresh();
    let mut seeds: BTreeMap<u8, u8> = BTreeMap::from([(1, 1)]);
    let mut rk: Option<u8> = None;
    for &(op, a, b) in steps {
        let users: Vec<u8> = s.members.keys().map(|u| u.as_bytes()[0]).collect();
        let managers: Vec<u8> = users
            .iter()
            .copied()
            .filter(|&u| s.is_manager(id(u)))
            .collect();
        let manager = managers[a as usize % managers.len()];
        let target = 1 + b % 6;
        let new_seed = 0x80 + (a % 16);
        let new_rk = 0xE0 + (b % 4);
        let (seed, signer, body) = match op % 6 {
            0 if !users.contains(&target) => {
                let role = if a % 2 == 0 {
                    Role::Manager
                } else {
                    Role::Viewer
                };
                (
                    seeds[&manager],
                    id(manager),
                    add(target, role, (Scope::All, vec![])),
                )
            }
            1 if users.contains(&target) && managers != [target] => {
                (seeds[&manager], id(manager), remove(target))
            }
            2 if rk != Some(new_rk) => (seeds[&manager], id(manager), recovery_on(new_rk)),
            3 if rk.is_some() => (seeds[&manager], id(manager), EntryBody::RecoveryOff),
            4 if users.contains(&target) && target != manager && seeds[&target] != new_seed => {
                (seeds[&manager], id(manager), recover(target, new_seed))
            }
            5 if users.contains(&target) && seeds[&target] != new_seed => match rk {
                Some(k) => (k, RECOVERY_SIGNER, recover(target, new_seed)),
                None => continue,
            },
            _ => continue,
        };
        push_as(&mut s, &mut l, seed, signer, body.clone()).expect("generated entry is valid");
        match body {
            EntryBody::Add { user, .. } => {
                seeds.insert(user.as_bytes()[0], user.as_bytes()[0]);
            }
            EntryBody::Remove { user } => {
                seeds.remove(&user.as_bytes()[0]);
            }
            EntryBody::RecoveryOn { keys } => rk = Some(keys.x25519[0]),
            EntryBody::RecoveryOff => rk = None,
            EntryBody::Recover { user, keys } => {
                seeds.insert(user.as_bytes()[0], keys.x25519[0]);
            }
            _ => {}
        }
    }
    (s, l)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn random_recovery_histories_replay_from_any_prefix(
        steps in prop::collection::vec(any::<(u8, u8, u8)>(), 0..24),
        k in any::<prop::sample::Index>(),
    ) {
        let (stepwise, log) = build_recovery(&steps);
        let full = replay(id(VAULT), &log).unwrap();
        prop_assert_eq!(&full, &stepwise);
        let cut = 1 + k.index(log.len());
        let mut s = replay(id(VAULT), &log[..cut]).unwrap();
        for e in &log[cut..] {
            s.apply(e).unwrap();
        }
        prop_assert_eq!(s, full);
    }
}
