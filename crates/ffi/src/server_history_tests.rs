//! Members ▸ History and Account Activity (spec 2026-11-11 §8.1, §8.2):
//! the verified log in plain English, and the account's own audit events,
//! with the key pair's passphrase and Recovery Key wraps renewed.

use std::collections::HashMap;

use halo_vault_log::{
    CkCommitment, EntryBody, LogEntry, PublicKeys, Role, Rule, Scope, UnsignedEntry,
    RECOVERY_SIGNER,
};
use uuid::Uuid;

use crate::server_history::history_of;
use crate::server_members::RotationReason;
use crate::server_members_tests::{add_credential, all, kind, selected, trio, Trio};
use crate::server_testing::{Device, Harness};
use crate::{ErrorKind, HistoryKind, MemberRole};

fn keys(n: u8) -> PublicKeys {
    PublicKeys {
        x25519: [n; 32],
        ed25519: [n + 1; 32],
    }
}

/// An entry for [`history_of`], which reads bodies, signers and times only
/// (the log it is given has been verified already).
fn entry(seq: u64, signer: Uuid, time: i64, body: EntryBody) -> LogEntry {
    UnsignedEntry {
        vault_id: Uuid::from_u128(99),
        seq,
        prev_hash: [0; 32],
        time,
        signer,
        body,
    }
    .into_signed([0; 64])
    .unwrap()
}

fn commits(ids: &[Uuid]) -> Vec<CkCommitment> {
    ids.iter()
        .map(|id| CkCommitment {
            credential_id: *id,
            commitment: [7; 32],
        })
        .collect()
}

#[test]
fn every_kind_of_entry_reads_in_plain_english() {
    let (ada, bob, cy) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
    let stranger = Uuid::parse_str("abcdef01-2345-6789-abcd-ef0123456789").unwrap();
    let creds = [
        Uuid::from_u128(11),
        Uuid::from_u128(12),
        Uuid::from_u128(13),
    ];
    let rule = Uuid::from_u128(21);
    let bodies = vec![
        (
            ada,
            EntryBody::Genesis {
                creator: ada,
                keys: keys(1),
                key_id: 1,
                vk_commit: [0; 32],
                cak_key_id: 2,
                cak_commit: [0; 32],
            },
        ),
        (
            ada,
            EntryBody::Add {
                user: bob,
                keys: keys(3),
                role: Role::Editor,
                scope: Scope::Selected(creds.to_vec()),
                ck_commits: commits(&creds),
                via_rules: Vec::new(),
            },
        ),
        (
            ada,
            EntryBody::Add {
                user: cy,
                keys: keys(5),
                role: Role::Manager,
                scope: Scope::All,
                ck_commits: Vec::new(),
                via_rules: Vec::new(),
            },
        ),
        (
            ada,
            EntryBody::Change {
                user: bob,
                role: Role::Viewer,
                scope: Scope::None,
                ck_commits: Vec::new(),
                via_rules: Vec::new(),
            },
        ),
        (
            ada,
            EntryBody::Change {
                user: bob,
                role: Role::Viewer,
                scope: Scope::Selected(vec![creds[0]]),
                ck_commits: commits(&creds[..1]),
                via_rules: Vec::new(),
            },
        ),
        (ada, EntryBody::Remove { user: cy }),
        (cy, EntryBody::Remove { user: cy }),
        (
            ada,
            EntryBody::Rotate {
                key_id: 2,
                vk_commit: [0; 32],
                cak_key_id: 3,
                cak_commit: [0; 32],
                members: Vec::new(),
            },
        ),
        (
            ada,
            EntryBody::RuleAdd {
                rule: Rule {
                    id: rule,
                    group_dn: "cn=halo-ops,dc=example".into(),
                    group_name: "halo-ops".into(),
                    role: Role::Viewer,
                    scope: Scope::All,
                },
            },
        ),
        (ada, EntryBody::RuleRemove { rule_id: rule }),
        (ada, EntryBody::RecoveryOn { keys: keys(9) }),
        (
            RECOVERY_SIGNER,
            EntryBody::Recover {
                user: bob,
                keys: keys(11),
            },
        ),
        (
            ada,
            EntryBody::Recover {
                user: bob,
                keys: keys(13),
            },
        ),
        (ada, EntryBody::RecoveryOff),
        (ada, EntryBody::Remove { user: stranger }),
    ];
    let log: Vec<LogEntry> = bodies
        .into_iter()
        .enumerate()
        .map(|(i, (signer, body))| entry(i as u64, signer, 1_000 + i as i64, body))
        .collect();
    let names = HashMap::from([(ada, "ada"), (bob, "bob"), (cy, "cy")]);
    let items = history_of(&log, &|u| names.get(&u).map(|n| (*n).to_owned()));

    let texts: Vec<&str> = items.iter().map(|i| i.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "ada removed abcdef01",
            "ada turned recovery off",
            "ada gave bob new keys",
            "Admin recovery gave bob new keys",
            "ada turned recovery on",
            "ada removed a group rule",
            "ada added the group rule halo-ops",
            "Keys rotated",
            "cy left",
            "ada removed cy",
            "ada changed bob to Viewer (1 credential)",
            "ada changed bob to Viewer (no credentials)",
            "ada added cy as Manager (All credentials)",
            "ada added bob as Editor (3 credentials)",
            "ada created the vault",
        ]
    );
    // Newest first, with each entry's seq and claimed time.
    assert_eq!(items[0].seq, 14);
    assert_eq!(items[0].time, 1_014);
    assert_eq!(items.last().unwrap().seq, 0);
    assert_eq!(items.last().unwrap().time, 1_000);
    let kinds: Vec<HistoryKind> = items.iter().rev().map(|i| i.kind).collect();
    assert_eq!(
        kinds,
        [
            HistoryKind::Created,
            HistoryKind::Added,
            HistoryKind::Added,
            HistoryKind::Changed,
            HistoryKind::Changed,
            HistoryKind::Removed,
            HistoryKind::Left,
            HistoryKind::KeysRotated,
            HistoryKind::RuleAdded,
            HistoryKind::RuleRemoved,
            HistoryKind::RecoveryOn,
            HistoryKind::KeysReset,
            HistoryKind::KeysReset,
            HistoryKind::RecoveryOff,
            HistoryKind::Removed,
        ]
    );
}

#[test]
fn history_shows_the_verified_log_with_usernames() {
    let t = trio();
    let third = add_credential(&t.ada_core, "web login");
    t.add(
        &t.bob,
        MemberRole::Editor,
        selected(&[&t.root, &t.db, &third]),
    )
    .unwrap();
    t.add(&t.cy, MemberRole::Viewer, all()).unwrap();
    // bob's device sees cy while cy is a member, so it knows cy's name.
    let (bob_entry, _) = t.attach(&t.bob, &t.d_bob, &["db login", "root login", "web login"]);
    t.m.change(
        Trio::id(&t.bob),
        MemberRole::Viewer,
        crate::CredentialScope::None,
    )
    .unwrap();
    t.m.remove(Trio::id(&t.cy)).unwrap();
    t.m.rotate_vault(RotationReason::Removed).unwrap();

    let items = t.m.history().unwrap();
    let texts: Vec<&str> = items.iter().map(|i| i.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "Keys rotated",
            "ada removed cy",
            "ada changed bob to Viewer (no credentials)",
            "ada added cy as Viewer (All credentials)",
            "ada added bob as Editor (3 credentials)",
            "ada created the vault",
        ]
    );
    // A member who isn't a Manager reads it too.
    let bob_m = t.bob.vault_members(bob_entry.id).unwrap();
    assert_eq!(bob_m.history().unwrap(), items);
}

// --- the account -------------------------------------------------------------------

#[test]
fn a_new_passphrase_opens_the_key_pair_on_another_device() {
    let h = Harness::new();
    let mac = Device::new("Mac");
    let signed = h.sign_in(&mac);
    let account = signed.account;
    account.setup_key_pair("old passphrase".into()).unwrap();
    account.set_new_passphrase("new passphrase".into()).unwrap();

    let phone = Device::new("Phone");
    let other = h.sign_in(&phone).account;
    assert_eq!(
        kind(other.unlock_key_pair("old passphrase".into())),
        ErrorKind::WrongPassphrase
    );
    other.unlock_key_pair("new passphrase".into()).unwrap();
    assert_eq!(
        other.keys_copy().unwrap().public(),
        account.keys_copy().unwrap().public()
    );

    // Only while unlocked.
    account.lock_key_pair();
    assert_eq!(
        kind(account.set_new_passphrase("third".into())),
        ErrorKind::Locked
    );
    assert_eq!(kind(account.new_recovery_key()), ErrorKind::Locked);
}

#[test]
fn a_new_recovery_key_replaces_the_old_one() {
    let h = Harness::new();
    let mac = Device::new("Mac");
    let account = h.sign_in(&mac).account;
    let first = account.setup_key_pair("passphrase".into()).unwrap();
    let code = account.new_recovery_key().unwrap();
    assert_ne!(code, first.recovery_code);

    let phone = Device::new("Phone");
    let other = h.sign_in(&phone).account;
    assert!(other
        .unlock_key_pair_with_recovery(first.recovery_code)
        .is_err());
    other.unlock_key_pair_with_recovery(code).unwrap();
    // The passphrase still works too.
    let tablet = Device::new("Tablet");
    h.sign_in(&tablet)
        .account
        .unlock_key_pair("passphrase".into())
        .unwrap();
}

#[test]
fn account_activity_lists_the_accounts_own_events_page_by_page() {
    let h = Harness::new();
    let mac = Device::new("Mac");
    let account = h.sign_in(&mac).account;
    account.setup_key_pair("passphrase".into()).unwrap();
    account.set_new_passphrase("another one".into()).unwrap();
    account.new_recovery_key().unwrap();

    let page = account.account_activity(None).unwrap();
    let texts: Vec<&str> = page.items.iter().map(|i| i.text.as_str()).collect();
    assert_eq!(
        texts.first().copied(),
        Some("New Recovery Key"),
        "{texts:?}"
    );
    for wanted in ["Halo passphrase changed", "Halo keys created", "Signed in"] {
        assert!(texts.contains(&wanted), "{wanted} in {texts:?}");
    }
    let signed_in = page.items.iter().find(|i| i.text == "Signed in").unwrap();
    assert_eq!(signed_in.device_name.as_deref(), Some("Mac"));
    assert!(signed_in.time > 0);
    assert!(page.items.windows(2).all(|w| w[0].time >= w[1].time));
    // Short history: one page.
    assert_eq!(page.next, None);
}

#[test]
fn account_activity_pages_with_the_last_seq() {
    let h = Harness::new();
    let mac = Device::new("Mac");
    let account = h.sign_in(&mac).account;
    account.setup_key_pair("passphrase".into()).unwrap();
    // Enough events for more than one page.
    for i in 0..60 {
        account
            .set_new_passphrase(format!("passphrase {i}"))
            .unwrap();
    }
    let first = account.account_activity(None).unwrap();
    let next = first.next.expect("more than one page");
    let second = account.account_activity(Some(next)).unwrap();
    assert_eq!(second.next, None);
    assert_eq!(
        second.items.last().map(|i| i.text.as_str()),
        Some("Signed in")
    );
    let changes = first
        .items
        .iter()
        .chain(&second.items)
        .filter(|i| i.text == "Halo passphrase changed")
        .count();
    assert_eq!(changes, 60);
}
