use ed25519_dalek::{Signer, SigningKey};
use proptest::prelude::*;

use super::*;
use crate::GENESIS_PREV_HASH;

fn id(n: u8) -> Uuid {
    Uuid::from_bytes([n; 16])
}

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn keys(n: u8) -> PublicKeys {
    PublicKeys {
        x25519: [n; 32],
        ed25519: [n.wrapping_add(1); 32],
    }
}

fn commit(n: u8, c: u8) -> CkCommitment {
    CkCommitment {
        credential_id: id(n),
        commitment: [c; 32],
    }
}

fn unsigned(body: EntryBody) -> UnsignedEntry {
    UnsignedEntry {
        vault_id: id(0xA0),
        seq: 7,
        prev_hash: [9; 32],
        time: -1_700_000_000,
        signer: id(0xB0),
        body,
    }
}

fn sign(sk: &SigningKey, u: UnsignedEntry) -> LogEntry {
    let sig = sk.sign(&u.signing_message().unwrap()).to_bytes();
    u.into_signed(sig).unwrap()
}

fn all_bodies() -> Vec<EntryBody> {
    vec![
        EntryBody::Genesis {
            creator: id(1),
            keys: keys(2),
            key_id: 1,
            vk_commit: [3; 32],
            cak_key_id: 1,
            cak_commit: [4; 32],
        },
        EntryBody::Add {
            user: id(5),
            keys: keys(6),
            role: Role::Editor,
            scope: Scope::Selected(vec![id(1), id(2)]),
            ck_commits: vec![commit(1, 10), commit(2, 11)],
            via_rules: Vec::new(),
        },
        EntryBody::Add {
            user: id(5),
            keys: keys(6),
            role: Role::Manager,
            scope: Scope::All,
            ck_commits: vec![],
            via_rules: Vec::new(),
        },
        EntryBody::Change {
            user: id(5),
            role: Role::Viewer,
            scope: Scope::None,
            ck_commits: vec![],
            via_rules: Vec::new(),
        },
        EntryBody::Change {
            user: id(5),
            role: Role::Viewer,
            scope: Scope::Selected(vec![]),
            ck_commits: vec![],
            via_rules: Vec::new(),
        },
        EntryBody::Remove { user: id(7) },
        EntryBody::Rotate {
            key_id: 2,
            vk_commit: [8; 32],
            cak_key_id: 2,
            cak_commit: [9; 32],
            members: vec![
                MemberCks {
                    user: id(1),
                    ck_commits: vec![commit(3, 1), commit(4, 2)],
                },
                MemberCks {
                    user: id(2),
                    ck_commits: vec![],
                },
            ],
        },
        EntryBody::Rotate {
            key_id: 2,
            vk_commit: [8; 32],
            cak_key_id: 2,
            cak_commit: [9; 32],
            members: vec![],
        },
        EntryBody::RuleAdd {
            rule: rule(40, Role::Editor, Scope::Selected(vec![id(1), id(2)])),
        },
        EntryBody::RuleAdd {
            rule: rule(41, Role::Viewer, Scope::All),
        },
        EntryBody::RuleRemove { rule_id: id(40) },
        EntryBody::Add {
            user: id(5),
            keys: keys(6),
            role: Role::Editor,
            scope: Scope::Selected(vec![id(1)]),
            ck_commits: vec![commit(1, 10)],
            via_rules: vec![id(40), id(41)],
        },
        EntryBody::Change {
            user: id(5),
            role: Role::Viewer,
            scope: Scope::None,
            ck_commits: vec![],
            via_rules: vec![id(40)],
        },
    ]
}

fn rule(n: u8, role: Role, scope: Scope) -> Rule {
    Rule {
        id: id(n),
        group_dn: "cn=halo-users,ou=groups,dc=halo,dc=test".into(),
        group_name: "halo-users \u{e9}".into(),
        role,
        scope,
    }
}

#[test]
fn every_kind_round_trips() {
    let sk = key(1);
    for body in all_bodies() {
        let name = body.kind_name();
        let entry = sign(&sk, unsigned(body.clone()));
        let back = LogEntry::from_bytes(entry.to_bytes()).unwrap();
        assert_eq!(back, entry, "{name}");
        assert_eq!(back.body(), &body);
        assert_eq!(back.seq(), 7);
        assert_eq!(back.signer(), id(0xB0));
        assert_eq!(back.vault_id(), id(0xA0));
        assert_eq!(back.signature(), entry.signature());
        assert_eq!(back.unsigned(), entry.unsigned());
        assert_eq!(back.hash(), entry.hash());
    }
}

#[test]
fn kind_names() {
    let names: Vec<_> = all_bodies().iter().map(EntryBody::kind_name).collect();
    assert_eq!(
        names,
        [
            "genesis",
            "add",
            "add",
            "change",
            "change",
            "remove",
            "rotate",
            "rotate",
            "rule_add",
            "rule_add",
            "rule_remove",
            "add",
            "change"
        ]
    );
}

/// The wire kind byte of an encoded entry.
fn kind_byte(body: EntryBody) -> u8 {
    unsigned(body).encode().unwrap()[HEADER_LEN - 5]
}

#[test]
fn kinds_6_to_9_use_the_documented_wire_kinds() {
    let b = all_bodies();
    assert_eq!(kind_byte(b[8].clone()), 6);
    assert_eq!(kind_byte(b[10].clone()), 7);
    assert_eq!(kind_byte(b[11].clone()), 8);
    assert_eq!(kind_byte(b[12].clone()), 9);
    // Empty via_rules keeps the old kinds.
    assert_eq!(kind_byte(b[1].clone()), 2);
    assert_eq!(kind_byte(b[3].clone()), 3);
}

#[test]
fn empty_via_rules_encodes_byte_identically_to_before() {
    // A slice 3 `change` body: user ‖ role ‖ scope ‖ ck_commits, nothing after.
    let body = change_body(2, &scope_selected(&[1, 2]), &commits(&[1, 2]));
    let u = unsigned(EntryBody::Change {
        user: id(5),
        role: Role::Editor,
        scope: Scope::Selected(vec![id(1), id(2)]),
        ck_commits: vec![
            CkCommitment {
                credential_id: id(1),
                commitment: [0xCC; 32],
            },
            CkCommitment {
                credential_id: id(2),
                commitment: [0xCC; 32],
            },
        ],
        via_rules: vec![],
    });
    let bytes = u.encode().unwrap();
    assert_eq!(bytes[HEADER_LEN - 5], 3);
    assert_eq!(&bytes[HEADER_LEN..], &body[..]);
    // And the add form: the kind-2 body is the same bytes followed by nothing.
    let add = unsigned(EntryBody::Add {
        user: id(5),
        keys: keys(6),
        role: Role::Manager,
        scope: Scope::All,
        ck_commits: vec![],
        via_rules: vec![],
    })
    .encode()
    .unwrap();
    let mut want = vec![5u8; 16];
    want.extend_from_slice(&[6; 32]);
    want.extend_from_slice(&[7; 32]);
    want.extend_from_slice(&[3, 0]);
    want.extend_from_slice(&0u32.to_be_bytes());
    assert_eq!(&add[HEADER_LEN..], &want[..]);
}

#[test]
fn via_rules_follow_the_old_body() {
    let mut want = change_body(1, &[1], &commits(&[]));
    want.extend_from_slice(&2u32.to_be_bytes());
    want.extend_from_slice(&[40; 16]);
    want.extend_from_slice(&[41; 16]);
    let bytes = unsigned(EntryBody::Change {
        user: id(5),
        role: Role::Viewer,
        scope: Scope::None,
        ck_commits: vec![],
        via_rules: vec![id(40), id(41)],
    })
    .encode()
    .unwrap();
    assert_eq!(bytes[HEADER_LEN - 5], 9);
    assert_eq!(&bytes[HEADER_LEN..], &want[..]);
    assert!(LogEntry::from_bytes(&raw(1, 9, &want)).is_ok());
}

#[test]
fn rule_add_layout() {
    let mut want = vec![40u8; 16];
    want.extend_from_slice(&3u32.to_be_bytes());
    want.extend_from_slice(b"cn=");
    want.extend_from_slice(&2u32.to_be_bytes());
    want.extend_from_slice(b"hi");
    want.push(2);
    want.extend_from_slice(&scope_selected(&[1, 2]));
    let bytes = unsigned(EntryBody::RuleAdd {
        rule: Rule {
            id: id(40),
            group_dn: "cn=".into(),
            group_name: "hi".into(),
            role: Role::Editor,
            scope: Scope::Selected(vec![id(1), id(2)]),
        },
    })
    .encode()
    .unwrap();
    assert_eq!(bytes[HEADER_LEN - 5], 6);
    assert_eq!(&bytes[HEADER_LEN..], &want[..]);
    assert!(LogEntry::from_bytes(&raw(1, 6, &want)).is_ok());
}

#[test]
fn non_canonical_via_rules_are_malformed() {
    let base = change_body(1, &[1], &commits(&[]));
    let with = |ids: &[u8]| {
        let mut b = base.clone();
        b.extend_from_slice(&(ids.len() as u32).to_be_bytes());
        for n in ids {
            b.extend_from_slice(&[*n; 16]);
        }
        b
    };
    for (ids, ok) in [
        (&[][..], false),
        (&[2, 1][..], false),
        (&[1, 1][..], false),
        (&[1, 2][..], true),
    ] {
        assert_eq!(
            LogEntry::from_bytes(&raw(1, 9, &with(ids))).is_ok(),
            ok,
            "{ids:?}"
        );
    }
    // Kind 9 with the field missing, or truncated, or trailing bytes.
    assert_eq!(
        LogEntry::from_bytes(&raw(1, 9, &base)).unwrap_err(),
        LogError::Malformed
    );
    let mut trailing = with(&[1]);
    trailing.push(0);
    assert_eq!(
        LogEntry::from_bytes(&raw(1, 9, &trailing)).unwrap_err(),
        LogError::Malformed
    );
    // Kind 3 with trailing rule ids is also not canonical.
    assert_eq!(
        LogEntry::from_bytes(&raw(1, 3, &with(&[1]))).unwrap_err(),
        LogError::Malformed
    );
    // Encoding refuses unsorted or duplicate ids too.
    for bad in [vec![id(2), id(1)], vec![id(1), id(1)]] {
        let u = unsigned(EntryBody::Change {
            user: id(5),
            role: Role::Viewer,
            scope: Scope::None,
            ck_commits: vec![],
            via_rules: bad,
        });
        assert_eq!(u.encode(), Err(LogError::Malformed));
    }
}

#[test]
fn rule_entries_reject_non_canonical_forms() {
    let ok = rule(40, Role::Viewer, Scope::None);
    let cases = [
        Rule {
            group_dn: String::new(),
            ..ok.clone()
        },
        Rule {
            group_dn: "x".repeat(MAX_GROUP_DN_LEN + 1),
            ..ok.clone()
        },
        Rule {
            group_name: "x".repeat(MAX_GROUP_NAME_LEN + 1),
            ..ok.clone()
        },
        Rule {
            scope: Scope::Selected(vec![id(2), id(1)]),
            ..ok.clone()
        },
        Rule {
            scope: Scope::Selected(vec![id(1), id(1)]),
            ..ok.clone()
        },
    ];
    for rule in cases {
        let u = unsigned(EntryBody::RuleAdd { rule });
        assert_eq!(u.encode(), Err(LogError::Malformed));
    }
    // The limits themselves are allowed.
    let edge = Rule {
        group_dn: "x".repeat(MAX_GROUP_DN_LEN),
        group_name: "y".repeat(MAX_GROUP_NAME_LEN),
        ..ok
    };
    assert!(unsigned(EntryBody::RuleAdd { rule: edge }).encode().is_ok());

    // Decoding: bad UTF-8, an empty DN, over-long, truncated, trailing.
    let body = |dn: &[u8], name: &[u8]| {
        let mut b = vec![40u8; 16];
        b.extend_from_slice(&(dn.len() as u32).to_be_bytes());
        b.extend_from_slice(dn);
        b.extend_from_slice(&(name.len() as u32).to_be_bytes());
        b.extend_from_slice(name);
        b.push(1);
        b.push(1);
        b
    };
    assert!(LogEntry::from_bytes(&raw(1, 6, &body(b"cn=a", b""))).is_ok());
    for bad in [
        body(&[0xFF, 0xFE], b""),
        body(b"cn=a", &[0xC3]),
        body(b"", b"n"),
        body("x".repeat(MAX_GROUP_DN_LEN + 1).as_bytes(), b""),
        body(b"cn=a", "y".repeat(MAX_GROUP_NAME_LEN + 1).as_bytes()),
    ] {
        assert_eq!(
            LogEntry::from_bytes(&raw(1, 6, &bad)).unwrap_err(),
            LogError::Malformed
        );
    }
    let mut short = body(b"cn=a", b"");
    short.pop();
    short.pop();
    let mut trailing = body(b"cn=a", b"");
    trailing.push(0);
    for bad in [short, trailing] {
        assert_eq!(
            LogEntry::from_bytes(&raw(1, 6, &bad)).unwrap_err(),
            LogError::Malformed
        );
    }
    // rule_remove: exactly 16 bytes.
    assert!(LogEntry::from_bytes(&raw(1, 7, &[1; 16])).is_ok());
    for len in [0, 15, 17] {
        assert_eq!(
            LogEntry::from_bytes(&raw(1, 7, &vec![1; len])).unwrap_err(),
            LogError::Malformed
        );
    }
}

#[test]
fn encoding_layout_is_as_documented() {
    let u = UnsignedEntry {
        vault_id: id(1),
        seq: 0x0102_0304_0506_0708,
        prev_hash: GENESIS_PREV_HASH,
        time: 0x1112_1314_1516_1718,
        signer: id(2),
        body: EntryBody::Remove { user: id(3) },
    };
    let bytes = u.encode().unwrap();
    let mut want = vec![1u8];
    want.extend_from_slice(&[1; 16]);
    want.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
    want.extend_from_slice(&[0; 32]);
    want.extend_from_slice(&[0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18]);
    want.extend_from_slice(&[2; 16]);
    want.push(4);
    want.extend_from_slice(&16u32.to_be_bytes());
    want.extend_from_slice(&[3; 16]);
    assert_eq!(bytes, want);
    let mut msg = SIGNING_CONTEXT.to_vec();
    msg.extend_from_slice(&want);
    assert_eq!(u.signing_message().unwrap(), msg);
    let signed = u.into_signed([0xEE; 64]).unwrap();
    let mut full = want;
    full.extend_from_slice(&[0xEE; 64]);
    assert_eq!(signed.to_bytes(), full);
}

/// Header ‖ kind ‖ body_len ‖ body ‖ signature, bypassing every canonical check.
fn raw(version: u8, kind: u8, body: &[u8]) -> Vec<u8> {
    let mut w = vec![version];
    w.extend_from_slice(&[1; 16]);
    w.extend_from_slice(&0u64.to_be_bytes());
    w.extend_from_slice(&[0; 32]);
    w.extend_from_slice(&0i64.to_be_bytes());
    w.extend_from_slice(&[2; 16]);
    w.push(kind);
    w.extend_from_slice(&(body.len() as u32).to_be_bytes());
    w.extend_from_slice(body);
    w.extend_from_slice(&[0; 64]);
    w
}

fn change_body(role: u8, scope: &[u8], commits: &[u8]) -> Vec<u8> {
    let mut b = vec![5u8; 16];
    b.push(role);
    b.extend_from_slice(scope);
    b.extend_from_slice(commits);
    b
}

fn scope_selected(ids: &[u8]) -> Vec<u8> {
    let mut s = vec![2];
    s.extend_from_slice(&(ids.len() as u32).to_be_bytes());
    for n in ids {
        s.extend_from_slice(&[*n; 16]);
    }
    s
}

fn commits(entries: &[u8]) -> Vec<u8> {
    let mut s = (entries.len() as u32).to_be_bytes().to_vec();
    for n in entries {
        s.extend_from_slice(&[*n; 16]);
        s.extend_from_slice(&[0xCC; 32]);
    }
    s
}

#[test]
fn raw_helper_builds_decodable_entries() {
    let body = change_body(2, &scope_selected(&[1, 2]), &commits(&[1, 2]));
    let e = LogEntry::from_bytes(&raw(1, 3, &body)).unwrap();
    assert!(matches!(
        e.body(),
        EntryBody::Change {
            role: Role::Editor,
            ..
        }
    ));
}

#[test]
fn decode_rejects_non_canonical_bodies() {
    let none = [1u8];
    let all = [0u8];
    let cases: Vec<(&str, u8, Vec<u8>)> = vec![
        (
            "unsorted selected ids",
            3,
            change_body(2, &scope_selected(&[2, 1]), &commits(&[2, 1])),
        ),
        (
            "duplicate selected ids",
            3,
            change_body(2, &scope_selected(&[1, 1]), &commits(&[1, 1])),
        ),
        (
            "unsorted commits only",
            3,
            change_body(2, &scope_selected(&[1, 2]), &commits(&[2, 1])),
        ),
        (
            "selected ids differ from commit ids",
            3,
            change_body(2, &scope_selected(&[1, 2]), &commits(&[1, 3])),
        ),
        (
            "selected with fewer commits",
            3,
            change_body(2, &scope_selected(&[1, 2]), &commits(&[1])),
        ),
        (
            "selected with no commits",
            3,
            change_body(2, &scope_selected(&[1]), &commits(&[])),
        ),
        ("all with commits", 3, change_body(3, &all, &commits(&[1]))),
        (
            "none with commits",
            3,
            change_body(1, &none, &commits(&[1])),
        ),
        ("unknown scope tag", 3, change_body(2, &[3], &commits(&[]))),
        ("role zero", 3, change_body(0, &all, &commits(&[]))),
        ("role four", 3, change_body(4, &all, &commits(&[]))),
        ("kind zero", 0, vec![5; 16]),
        ("unknown kind", 6, vec![5; 16]),
        ("remove with extra body", 4, vec![5; 17]),
        ("remove short body", 4, vec![5; 15]),
        ("huge scope count", 3, {
            let mut s = vec![2];
            s.extend_from_slice(&u32::MAX.to_be_bytes());
            change_body(2, &s, &commits(&[]))
        }),
        ("huge commit count", 3, {
            change_body(2, &all, &u32::MAX.to_be_bytes())
        }),
        ("trailing byte inside body", 3, {
            let mut b = change_body(2, &all, &commits(&[]));
            b.push(0);
            b
        }),
    ];
    for (name, kind, body) in cases {
        assert_eq!(
            LogEntry::from_bytes(&raw(1, kind, &body)),
            Err(LogError::Malformed),
            "{name}"
        );
    }
}

#[test]
fn decode_rejects_non_canonical_rotate() {
    let rotate = |members: &[(u8, &[u8])]| {
        let mut b = 2u32.to_be_bytes().to_vec();
        b.extend_from_slice(&[8; 32]);
        b.extend_from_slice(&2u32.to_be_bytes());
        b.extend_from_slice(&[9; 32]);
        b.extend_from_slice(&(members.len() as u32).to_be_bytes());
        for (user, cks) in members {
            b.extend_from_slice(&[*user; 16]);
            b.extend_from_slice(&commits(cks));
        }
        raw(1, 5, &b)
    };
    assert!(LogEntry::from_bytes(&rotate(&[(1, &[1]), (2, &[])])).is_ok());
    for (name, members) in [
        ("unsorted members", vec![(2, &[][..]), (1, &[][..])]),
        ("duplicate members", vec![(1, &[][..]), (1, &[][..])]),
        ("unsorted commits", vec![(1, &[2, 1][..])]),
        ("duplicate commits", vec![(1, &[1, 1][..])]),
    ] {
        assert_eq!(
            LogEntry::from_bytes(&rotate(&members)),
            Err(LogError::Malformed),
            "{name}"
        );
    }
}

#[test]
fn encode_rejects_non_canonical_entries() {
    let add = |scope, ck_commits| {
        unsigned(EntryBody::Add {
            user: id(5),
            keys: keys(6),
            role: Role::Viewer,
            scope,
            ck_commits,
            via_rules: Vec::new(),
        })
    };
    let bad = [
        add(
            Scope::Selected(vec![id(2), id(1)]),
            vec![commit(2, 1), commit(1, 1)],
        ),
        add(
            Scope::Selected(vec![id(1), id(1)]),
            vec![commit(1, 1), commit(1, 1)],
        ),
        add(Scope::Selected(vec![id(1)]), vec![commit(2, 1)]),
        add(Scope::Selected(vec![id(1)]), vec![]),
        add(Scope::All, vec![commit(1, 1)]),
        add(Scope::None, vec![commit(1, 1)]),
        unsigned(EntryBody::Rotate {
            key_id: 1,
            vk_commit: [0; 32],
            cak_key_id: 1,
            cak_commit: [0; 32],
            members: vec![
                MemberCks {
                    user: id(2),
                    ck_commits: vec![],
                },
                MemberCks {
                    user: id(1),
                    ck_commits: vec![],
                },
            ],
        }),
        unsigned(EntryBody::Rotate {
            key_id: 1,
            vk_commit: [0; 32],
            cak_key_id: 1,
            cak_commit: [0; 32],
            members: vec![MemberCks {
                user: id(1),
                ck_commits: vec![commit(2, 0), commit(1, 0)],
            }],
        }),
    ];
    for u in bad {
        assert_eq!(u.encode(), Err(LogError::Malformed));
        assert_eq!(u.signing_message(), Err(LogError::Malformed));
        assert_eq!(u.into_signed([0; 64]), Err(LogError::Malformed));
    }
}

#[test]
fn decode_rejects_bad_framing() {
    let entry = sign(&key(1), unsigned(all_bodies()[1].clone()));
    let good = entry.to_bytes().to_vec();

    let mut v = good.clone();
    v[0] = 2;
    assert_eq!(LogEntry::from_bytes(&v), Err(LogError::UnsupportedVersion));
    v[0] = 0;
    assert_eq!(LogEntry::from_bytes(&v), Err(LogError::UnsupportedVersion));

    let mut v = good.clone();
    v.push(0);
    assert_eq!(LogEntry::from_bytes(&v), Err(LogError::Malformed));

    // body_len off by one in either direction.
    for delta in [1i64, -1] {
        let mut v = good.clone();
        let len = i64::from(u32::from_be_bytes(v[82..86].try_into().unwrap())) + delta;
        v[82..86].copy_from_slice(&(len as u32).to_be_bytes());
        assert_eq!(LogEntry::from_bytes(&v), Err(LogError::Malformed));
    }

    // Every strict prefix, including the empty one.
    for n in 0..good.len() {
        assert!(LogEntry::from_bytes(&good[..n]).is_err(), "prefix {n}");
    }
    assert_eq!(LogEntry::from_bytes(&[]), Err(LogError::Malformed));
}

#[test]
fn size_limits() {
    // Just under the limit: one Selected id costs 16 bytes in the scope and 48 in
    // the commits, so build a Rotate with many members.
    let member = |n: u32| MemberCks {
        user: Uuid::from_u128(u128::from(n)),
        ck_commits: vec![],
    };
    let rotate = |count: u32| {
        unsigned(EntryBody::Rotate {
            key_id: 1,
            vk_commit: [0; 32],
            cak_key_id: 1,
            cak_commit: [0; 32],
            members: (0..count).map(member).collect(),
        })
    };
    // Fixed part: header 86 + 4+32+4+32+4 body + 64 signature; each member 20 bytes.
    let fixed = HEADER_LEN + 76 + SIGNATURE_LEN;
    let fit = u32::try_from((MAX_ENTRY_LEN - fixed) / 20).unwrap();
    let ok = rotate(fit).into_signed([0; 64]).unwrap();
    assert!(ok.to_bytes().len() <= MAX_ENTRY_LEN);
    assert_eq!(LogEntry::from_bytes(ok.to_bytes()).unwrap(), ok);
    assert_eq!(rotate(fit + 1).encode(), Err(LogError::TooLarge));
    assert_eq!(
        LogEntry::from_bytes(&vec![0; MAX_ENTRY_LEN + 1]),
        Err(LogError::TooLarge)
    );
}

#[test]
fn signature_verifies_and_wrong_key_fails() {
    let sk = key(3);
    let entry = sign(&sk, unsigned(all_bodies()[5].clone()));
    let pk = sk.verifying_key().to_bytes();
    assert_eq!(entry.verify_signature(&pk), Ok(()));
    let other = key(4).verifying_key().to_bytes();
    assert_eq!(entry.verify_signature(&other), Err(LogError::BadSignature));
    // A key that is not a valid point also fails rather than panicking.
    assert_eq!(
        entry.verify_signature(&[0xFF; 32]),
        Err(LogError::BadSignature)
    );
}

#[test]
fn signature_covers_the_context() {
    let sk = key(3);
    let u = unsigned(all_bodies()[5].clone());
    // Signing the bare encoding, without the context, must not verify.
    let sig = sk.sign(&u.encode().unwrap()).to_bytes();
    let entry = u.into_signed(sig).unwrap();
    assert_eq!(
        entry.verify_signature(&sk.verifying_key().to_bytes()),
        Err(LogError::BadSignature)
    );
}

#[test]
fn every_flipped_byte_fails_decode_or_signature() {
    let sk = key(5);
    let pk = sk.verifying_key().to_bytes();
    for body in all_bodies() {
        let entry = sign(&sk, unsigned(body));
        for i in 0..entry.to_bytes().len() {
            let mut bytes = entry.to_bytes().to_vec();
            bytes[i] ^= 0x01;
            if let Ok(e) = LogEntry::from_bytes(&bytes) {
                assert_eq!(
                    e.verify_signature(&pk),
                    Err(LogError::BadSignature),
                    "byte {i}"
                );
            }
        }
    }
}

#[test]
fn hash_is_sha256_and_changes_with_any_byte() {
    let entry = sign(&key(5), unsigned(all_bodies()[6].clone()));
    let want: Hash = Sha256::digest(entry.to_bytes()).into();
    assert_eq!(entry.hash(), want);
    for i in 0..entry.to_bytes().len() {
        let mut bytes = entry.to_bytes().to_vec();
        bytes[i] ^= 0x80;
        let digest: Hash = Sha256::digest(&bytes).into();
        assert_ne!(digest, entry.hash(), "byte {i}");
        if let Ok(e) = LogEntry::from_bytes(&bytes) {
            assert_ne!(e.hash(), entry.hash(), "byte {i}");
        }
    }
}

#[test]
fn scope_covers() {
    assert!(Scope::All.covers(id(1)));
    assert!(!Scope::None.covers(id(1)));
    let s = Scope::Selected(vec![id(1), id(3)]);
    assert!(s.covers(id(1)) && s.covers(id(3)) && !s.covers(id(2)));
    assert!(!Scope::Selected(vec![]).covers(id(1)));
}

#[test]
fn narrowed_by_truth_table() {
    let sel = |ids: &[u8]| Scope::Selected(ids.iter().map(|n| id(*n)).collect());
    let cases: Vec<(Scope, Scope, bool)> = vec![
        (Scope::All, Scope::All, false),
        (Scope::All, Scope::None, true),
        (Scope::All, sel(&[1]), true),
        (Scope::All, sel(&[]), true),
        (Scope::None, Scope::All, false),
        (Scope::None, Scope::None, false),
        (Scope::None, sel(&[1]), false),
        (sel(&[1, 2]), Scope::All, false),
        (sel(&[1, 2]), Scope::None, true),
        (sel(&[1, 2]), sel(&[1, 2]), false),
        (sel(&[1, 2]), sel(&[1, 2, 3]), false),
        (sel(&[1, 2]), sel(&[1]), true),
        (sel(&[1, 2]), sel(&[1, 3]), true),
        (sel(&[1, 2]), sel(&[]), true),
        (sel(&[]), Scope::None, false),
        (sel(&[]), sel(&[1]), false),
        (sel(&[]), Scope::All, false),
    ];
    for (old, new, want) in cases {
        assert_eq!(old.narrowed_by(&new), want, "{old:?} -> {new:?}");
    }
}

#[test]
fn role_order_and_write() {
    assert!(Role::Viewer < Role::Editor && Role::Editor < Role::Manager);
    assert!(!Role::Viewer.can_write());
    assert!(Role::Editor.can_write() && Role::Manager.can_write());
}

fn arb_uuid() -> impl Strategy<Value = Uuid> {
    any::<[u8; 16]>().prop_map(Uuid::from_bytes)
}

fn arb_keys() -> impl Strategy<Value = PublicKeys> {
    (any::<[u8; 32]>(), any::<[u8; 32]>())
        .prop_map(|(x25519, ed25519)| PublicKeys { x25519, ed25519 })
}

fn arb_role() -> impl Strategy<Value = Role> {
    prop_oneof![Just(Role::Viewer), Just(Role::Editor), Just(Role::Manager)]
}

fn arb_commits() -> impl Strategy<Value = Vec<CkCommitment>> {
    prop::collection::btree_map(any::<[u8; 16]>(), any::<[u8; 32]>(), 0..5).prop_map(|m| {
        m.into_iter()
            .map(|(id, commitment)| CkCommitment {
                credential_id: Uuid::from_bytes(id),
                commitment,
            })
            .collect()
    })
}

/// A canonical (scope, ck_commits) pair.
fn arb_scope() -> impl Strategy<Value = (Scope, Vec<CkCommitment>)> {
    prop_oneof![
        Just((Scope::All, vec![])),
        Just((Scope::None, vec![])),
        arb_commits().prop_map(|c| (
            Scope::Selected(c.iter().map(|x| x.credential_id).collect()),
            c
        )),
    ]
}

/// Strictly ascending rule ids, possibly none.
fn arb_via() -> impl Strategy<Value = Vec<Uuid>> {
    prop::collection::btree_set(any::<[u8; 16]>(), 0..4)
        .prop_map(|s| s.into_iter().map(Uuid::from_bytes).collect())
}

fn arb_body() -> impl Strategy<Value = EntryBody> {
    prop_oneof![
        (
            arb_uuid(),
            arb_keys(),
            any::<u32>(),
            any::<[u8; 32]>(),
            any::<u32>(),
            any::<[u8; 32]>()
        )
            .prop_map(
                |(creator, keys, key_id, vk_commit, cak_key_id, cak_commit)| {
                    EntryBody::Genesis {
                        creator,
                        keys,
                        key_id,
                        vk_commit,
                        cak_key_id,
                        cak_commit,
                    }
                }
            ),
        (arb_uuid(), arb_keys(), arb_role(), arb_scope(), arb_via()).prop_map(
            |(user, keys, role, (scope, ck_commits), via_rules)| {
                EntryBody::Add {
                    user,
                    keys,
                    role,
                    scope,
                    ck_commits,
                    via_rules,
                }
            }
        ),
        (arb_uuid(), arb_role(), arb_scope(), arb_via()).prop_map(
            |(user, role, (scope, ck_commits), via_rules)| {
                EntryBody::Change {
                    user,
                    role,
                    scope,
                    ck_commits,
                    via_rules,
                }
            }
        ),
        arb_uuid().prop_map(|user| EntryBody::Remove { user }),
        arb_uuid().prop_map(|rule_id| EntryBody::RuleRemove { rule_id }),
        (
            arb_uuid(),
            "[a-z=,]{1,40}",
            "\\PC{0,20}",
            arb_role(),
            arb_scope()
        )
            .prop_map(
                |(id, group_dn, group_name, role, (scope, _))| EntryBody::RuleAdd {
                    rule: Rule {
                        id,
                        group_dn,
                        group_name,
                        role,
                        scope,
                    },
                }
            ),
        (
            any::<u32>(),
            any::<[u8; 32]>(),
            any::<u32>(),
            any::<[u8; 32]>(),
            prop::collection::btree_map(any::<[u8; 16]>(), arb_commits(), 0..4),
        )
            .prop_map(|(key_id, vk_commit, cak_key_id, cak_commit, members)| {
                EntryBody::Rotate {
                    key_id,
                    vk_commit,
                    cak_key_id,
                    cak_commit,
                    members: members
                        .into_iter()
                        .map(|(user, ck_commits)| MemberCks {
                            user: Uuid::from_bytes(user),
                            ck_commits,
                        })
                        .collect(),
                }
            }),
    ]
}

fn arb_unsigned() -> impl Strategy<Value = UnsignedEntry> {
    (
        arb_uuid(),
        any::<u64>(),
        any::<[u8; 32]>(),
        any::<i64>(),
        arb_uuid(),
        arb_body(),
    )
        .prop_map(
            |(vault_id, seq, prev_hash, time, signer, body)| UnsignedEntry {
                vault_id,
                seq,
                prev_hash,
                time,
                signer,
                body,
            },
        )
}

proptest! {
    #[test]
    fn valid_entries_round_trip(u in arb_unsigned(), seed in any::<[u8; 32]>()) {
        let sk = SigningKey::from_bytes(&seed);
        let entry = sign(&sk, u.clone());
        let back = LogEntry::from_bytes(entry.to_bytes()).unwrap();
        prop_assert_eq!(back.unsigned(), &u);
        prop_assert_eq!(back.to_bytes(), entry.to_bytes());
        prop_assert!(back.verify_signature(&sk.verifying_key().to_bytes()).is_ok());
    }

    #[test]
    fn any_flipped_bit_is_rejected(
        u in arb_unsigned(),
        seed in any::<[u8; 32]>(),
        pos in any::<prop::sample::Index>(),
        bit in 0u8..8,
    ) {
        let sk = SigningKey::from_bytes(&seed);
        let entry = sign(&sk, u);
        let mut bytes = entry.to_bytes().to_vec();
        let i = pos.index(bytes.len());
        bytes[i] ^= 1 << bit;
        if let Ok(e) = LogEntry::from_bytes(&bytes) {
            prop_assert_eq!(
                e.verify_signature(&sk.verifying_key().to_bytes()),
                Err(LogError::BadSignature)
            );
        }
    }

    #[test]
    fn decode_never_panics_on_arbitrary_bytes(bytes in prop::collection::vec(any::<u8>(), 0..400)) {
        let _ = LogEntry::from_bytes(&bytes);
    }
}

fn pin_kind2() -> LogEntry {
    sign(
        &key(1),
        unsigned(EntryBody::Add {
            user: id(5),
            keys: keys(6),
            role: Role::Editor,
            scope: Scope::Selected(vec![id(1), id(2)]),
            ck_commits: vec![commit(1, 10), commit(2, 11)],
            via_rules: Vec::new(),
        }),
    )
}

fn pin_kind6() -> LogEntry {
    sign(
        &key(1),
        unsigned(EntryBody::RuleAdd {
            rule: Rule {
                id: id(7),
                group_dn: "cn=staff,dc=example".to_string(),
                group_name: "Staff".to_string(),
                role: Role::Viewer,
                scope: Scope::All,
            },
        }),
    )
}

fn hex(h: Hash) -> String {
    h.iter().map(|b| format!("{b:02x}")).collect()
}

/// Hashes computed before kinds 10-12 existed; adding them must not move these.
#[test]
fn kinds_2_and_6_hashes_are_unchanged() {
    assert_eq!(
        hex(pin_kind2().hash()),
        "4977673a32ffca55afe8f2827ae47e730bde6db804e6f2db2483154cd93294bc"
    );
    assert_eq!(
        hex(pin_kind6().hash()),
        "2d21409bcdcc1c1ae0628dcbeeb403ea7e51722698b31a4fd16bf60a29f19388"
    );
}

fn recovery_bodies() -> Vec<EntryBody> {
    vec![
        EntryBody::RecoveryOn { keys: keys(3) },
        EntryBody::RecoveryOff,
        EntryBody::Recover {
            user: id(5),
            keys: keys(4),
        },
    ]
}

#[test]
fn recovery_kinds_round_trip() {
    for body in recovery_bodies() {
        let entry = sign(&key(1), unsigned(body.clone()));
        let back = LogEntry::from_bytes(entry.to_bytes()).unwrap();
        assert_eq!(back, entry);
        assert_eq!(back.body(), &body);
        assert_eq!(back.hash(), entry.hash());
    }
}

#[test]
fn recovery_kind_names_and_wire_kinds() {
    let names: Vec<_> = recovery_bodies().iter().map(|b| b.kind_name()).collect();
    assert_eq!(names, ["recovery_on", "recovery_off", "recover"]);
    let kinds: Vec<_> = recovery_bodies().iter().map(|b| b.kind()).collect();
    assert_eq!(kinds, [10, 11, 12]);
}

#[test]
fn recovery_body_layouts() {
    let on = unsigned(EntryBody::RecoveryOn { keys: keys(3) })
        .encode()
        .unwrap();
    assert_eq!(on.len(), HEADER_LEN + 64);
    assert_eq!(&on[HEADER_LEN..HEADER_LEN + 32], &[3u8; 32]);
    assert_eq!(&on[HEADER_LEN + 32..], &[4u8; 32]);
    let off = unsigned(EntryBody::RecoveryOff).encode().unwrap();
    assert_eq!(off.len(), HEADER_LEN);
    let rec = unsigned(EntryBody::Recover {
        user: id(5),
        keys: keys(4),
    })
    .encode()
    .unwrap();
    assert_eq!(rec.len(), HEADER_LEN + 80);
    assert_eq!(&rec[HEADER_LEN..HEADER_LEN + 16], &[5u8; 16]);
}

/// Re-encodes an entry with its body replaced by `body` and a matching body_len.
fn with_raw_body(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut bytes = unsigned(EntryBody::RecoveryOff).encode().unwrap();
    bytes.truncate(HEADER_LEN);
    bytes[HEADER_LEN - 5] = kind;
    let len = u32::try_from(body.len()).unwrap();
    bytes[HEADER_LEN - 4..].copy_from_slice(&len.to_be_bytes());
    bytes.extend_from_slice(body);
    bytes.extend_from_slice(&[0u8; 64]);
    bytes
}

#[test]
fn recovery_bodies_of_the_wrong_length_are_malformed() {
    assert!(LogEntry::from_bytes(&with_raw_body(11, &[])).is_ok());
    assert_eq!(
        LogEntry::from_bytes(&with_raw_body(11, &[0])).unwrap_err(),
        LogError::Malformed
    );
    for (kind, len) in [(10u8, 64usize), (12, 80)] {
        assert!(LogEntry::from_bytes(&with_raw_body(kind, &vec![1; len])).is_ok());
        for bad in [0, len - 1, len + 1] {
            assert_eq!(
                LogEntry::from_bytes(&with_raw_body(kind, &vec![1; bad])).unwrap_err(),
                LogError::Malformed,
                "kind {kind} len {bad}"
            );
        }
    }
}

#[test]
fn unknown_kind_13_is_malformed() {
    assert_eq!(
        LogEntry::from_bytes(&with_raw_body(13, &[])).unwrap_err(),
        LogError::Malformed
    );
}

#[test]
fn the_recovery_signer_encodes_and_decodes() {
    let mut u = unsigned(EntryBody::RecoveryOff);
    u.signer = crate::RECOVERY_SIGNER;
    let entry = sign(&key(1), u);
    let back = LogEntry::from_bytes(entry.to_bytes()).unwrap();
    assert_eq!(back.signer(), Uuid::nil());
    assert_eq!(back, entry);
}
