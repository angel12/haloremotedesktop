use rusqlite::{Connection, TransactionBehavior};
use uuid::Uuid;

use super::*;
use crate::audit::{self, AuditActor, AuditEvent};
use crate::store::test_conn;

/// Appends `event` at `now` in its own Immediate transaction.
fn write(conn: &mut Connection, event: &AuditEvent, now: i64) -> i64 {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    let seq = append(&tx, event, now).unwrap();
    tx.commit().unwrap();
    seq
}

fn simple(n: i64) -> AuditEvent {
    AuditEvent::new(AuditActor::system(), audit::server::SERVER_STARTED).detail("n", n)
}

fn all_rows(conn: &Connection) -> Vec<AuditRow> {
    rows_after(conn, 0, 10_000).unwrap()
}

#[test]
fn appended_events_chain_and_verify() {
    let mut conn = test_conn();
    assert!(matches!(verify(&conn).unwrap(), Verification::Empty));
    assert_eq!(max_seq(&conn).unwrap(), 0);
    for n in 1..=3 {
        assert_eq!(write(&mut conn, &simple(n), 100 + n), n);
    }
    assert_eq!(max_seq(&conn).unwrap(), 3);
    assert!(matches!(
        verify(&conn).unwrap(),
        Verification::Intact { events: 3 }
    ));
    let rows = all_rows(&conn);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].prev_hash, [0; 32]);
    assert_eq!(rows[1].prev_hash, rows[0].hash);
    assert_eq!(rows[2].prev_hash, rows[1].hash);
    for row in &rows {
        assert_eq!(row_hash(&row.prev_hash, row), row.hash);
    }
    assert_eq!(rows[0].time, 101);
    assert_eq!(rows[0].actor_kind, "system");
    assert_eq!(rows[0].event, "server.started");
}

#[test]
fn verification_sees_one_snapshot_across_a_concurrent_prune() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audit.db");
    let mut writer = Connection::open(&path).unwrap();
    writer.pragma_update(None, "journal_mode", "WAL").unwrap();
    crate::db::migrate(&mut writer).unwrap();
    for n in 1..=4 {
        write(&mut writer, &simple(n), n);
    }
    let reader = Connection::open(&path).unwrap();
    let verdict = verify_after_checkpoint(&reader, || {
        assert_eq!(prune(&writer, 3, 5).unwrap(), 2);
    })
    .unwrap();
    assert!(matches!(verdict, Verification::Intact { events: 4 }));
    assert!(reader.is_autocommit());

    let tx = reader.unchecked_transaction().unwrap();
    assert!(matches!(
        verify(&tx).unwrap(),
        Verification::Intact { events: 3 }
    ));
    tx.commit().unwrap();
}

#[test]
fn a_changed_row_breaks_the_chain_at_that_row() {
    let mut conn = test_conn();
    for n in 1..=4 {
        write(&mut conn, &simple(n), n);
    }
    conn.execute(
        "UPDATE audit_log SET details = '{\"n\":99}' WHERE seq = 2",
        [],
    )
    .unwrap();
    assert!(matches!(
        verify(&conn).unwrap(),
        Verification::Broken { seq: 2 }
    ));
}

#[test]
fn a_deleted_middle_row_breaks_the_chain_at_the_next() {
    let mut conn = test_conn();
    for n in 1..=4 {
        write(&mut conn, &simple(n), n);
    }
    conn.execute("DELETE FROM audit_log WHERE seq = 2", [])
        .unwrap();
    assert!(matches!(
        verify(&conn).unwrap(),
        Verification::Broken { seq: 3 }
    ));
}

#[test]
fn every_column_is_covered_by_the_hash() {
    let mut conn = test_conn();
    let user = Uuid::new_v4();
    let event = AuditEvent::new(
        AuditActor::user(
            user,
            Some("ada".into()),
            Some("10.0.0.1".parse().unwrap()),
            Some(Uuid::new_v4()),
        ),
        audit::auth::SIGNIN_OK,
    )
    .target_user(user, "ada")
    .vault(Uuid::new_v4())
    .detail("k", "v");
    write(&mut conn, &event, 7);
    for change in [
        "time = 8",
        "actor_kind = 'admin'",
        "actor_id = NULL",
        "actor_name = 'bob'",
        "ip = '10.0.0.2'",
        "device_id = NULL",
        "event = 'signin.failed'",
        "target_kind = 'device'",
        "target_id = NULL",
        "target_name = NULL",
        "vault_id = NULL",
        "details = '{}'",
    ] {
        conn.execute_batch("SAVEPOINT s").unwrap();
        conn.execute(&format!("UPDATE audit_log SET {change}"), [])
            .unwrap();
        assert!(
            matches!(verify(&conn).unwrap(), Verification::Broken { seq: 1 }),
            "{change}"
        );
        conn.execute_batch("ROLLBACK TO s; RELEASE s").unwrap();
    }
    assert!(matches!(
        verify(&conn).unwrap(),
        Verification::Intact { events: 1 }
    ));
}

#[test]
fn pruning_deletes_old_rows_and_records_where_it_stopped() {
    let mut conn = test_conn();
    for n in 1..=10 {
        write(&mut conn, &simple(n), n);
    }
    let fifth = all_rows(&conn)[4].clone();
    assert_eq!(prune(&conn, 6, 1_000).unwrap(), 5);
    let rows = all_rows(&conn);
    assert_eq!(rows.first().unwrap().seq, 6);
    assert_eq!(rows.first().unwrap().prev_hash, fifth.hash);
    let pruned = rows.last().unwrap();
    assert_eq!(pruned.seq, 11);
    assert_eq!(pruned.event, "audit.pruned");
    assert_eq!(pruned.actor_kind, "system");
    assert_eq!(pruned.time, 1_000);
    let details: serde_json::Value = serde_json::from_str(&pruned.details).unwrap();
    assert_eq!(
        details,
        serde_json::json!({
            "count": 5,
            "through_hash": hex(&fifth.hash),
            "through_seq": 5,
        })
    );
    assert!(matches!(
        verify(&conn).unwrap(),
        Verification::Intact { events: 6 }
    ));
    // Nothing older left: no deletion, no event.
    assert_eq!(prune(&conn, 6, 2_000).unwrap(), 0);
    assert_eq!(max_seq(&conn).unwrap(), 11);
}

#[test]
fn pruning_never_deletes_the_newest_row() {
    let mut conn = test_conn();
    for n in 1..=3 {
        write(&mut conn, &simple(n), n);
    }
    assert_eq!(prune(&conn, 100, 200).unwrap(), 2);
    let rows = all_rows(&conn);
    assert_eq!(rows.iter().map(|r| r.seq).collect::<Vec<_>>(), [3, 4]);
    assert!(matches!(
        verify(&conn).unwrap(),
        Verification::Intact { events: 2 }
    ));
}

#[test]
fn pruning_keeps_a_contiguous_tail_when_times_go_backwards() {
    let mut conn = test_conn();
    for time in [1, 2, 50, 3, 4] {
        write(&mut conn, &simple(time), time);
    }
    // Rows 4 and 5 are old but follow row 3, which is kept.
    assert_eq!(prune(&conn, 10, 100).unwrap(), 2);
    assert!(matches!(
        verify(&conn).unwrap(),
        Verification::Intact { events: 4 }
    ));
}

#[test]
fn pruning_works_in_batches() {
    let mut conn = test_conn();
    many_old_rows(&mut conn);
    assert_eq!(prune(&conn, 10, 100).unwrap(), 12_001);
    assert!(matches!(
        verify(&conn).unwrap(),
        Verification::Intact { events: 2 }
    ));
}

#[test]
fn details_keys_are_sorted_and_nested_values_round_trip() {
    let mut conn = test_conn();
    let nested = serde_json::json!({ "b": [1, 2, { "z": null, "a": true }], "a": "x" });
    let event = AuditEvent::new(AuditActor::system(), audit::server::SERVER_STARTED)
        .detail("zeta", 1)
        .detail("alpha", "two")
        .detail("mid", nested.clone());
    write(&mut conn, &event, 1);
    let row = &all_rows(&conn)[0];
    assert_eq!(
        row.details,
        r#"{"alpha":"two","mid":{"a":"x","b":[1,2,{"a":true,"z":null}]},"zeta":1}"#
    );
    let back: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(&row.details).unwrap();
    assert_eq!(back, event.details);
    assert_eq!(back["mid"], nested);
}

#[test]
fn rows_keep_actor_and_target_columns() {
    let mut conn = test_conn();
    let (admin, user, vault, device) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let event = AuditEvent::new(
        AuditActor::admin(admin, "root".into(), Some("::1".parse().unwrap())),
        audit::admin::USER_DISABLED,
    )
    .target_user(user, "ada");
    write(&mut conn, &event, 5);
    let event = AuditEvent::new(
        AuditActor::recovery(admin, None, None, Some(device)),
        audit::vault::MEMBER_RECOVERED,
    )
    .target_vault(vault);
    write(&mut conn, &event, 6);
    let rows = all_rows(&conn);
    let r = &rows[0];
    assert_eq!(
        (
            r.actor_kind.as_str(),
            r.actor_id,
            r.actor_name.as_deref(),
            r.ip.as_deref(),
            r.device_id
        ),
        ("admin", Some(admin), Some("root"), Some("::1"), None)
    );
    assert_eq!(
        (
            r.target_kind.as_deref(),
            r.target_id,
            r.target_name.as_deref(),
            r.vault_id
        ),
        (Some("user"), Some(user), Some("ada"), None)
    );
    let r = &rows[1];
    assert_eq!(
        (r.actor_kind.as_str(), r.actor_id, r.device_id),
        ("recovery", Some(admin), Some(device))
    );
    assert_eq!(
        (r.target_kind.as_deref(), r.target_id, r.vault_id),
        (Some("vault"), Some(vault), Some(vault))
    );
}

/// Rows for the query tests: (time, event, actor, target, vault).
fn seed_for_queries(conn: &mut Connection) -> (Uuid, Uuid, Uuid) {
    let (ada, bob, vault) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let rows: Vec<AuditEvent> = vec![
        AuditEvent::new(
            AuditActor::user(ada, Some("ada".into()), None, None),
            audit::auth::SIGNIN_OK,
        ),
        AuditEvent::new(
            AuditActor::user(bob, Some("bob".into()), None, None),
            audit::auth::SIGNIN_FAILED,
        ),
        AuditEvent::new(
            AuditActor::admin(bob, "bob".into(), None),
            audit::admin::USER_DISABLED,
        )
        .target_user(ada, "ada"),
        AuditEvent::new(
            AuditActor::user(ada, None, None, None),
            audit::vault::VAULT_CREATED,
        )
        .target_vault(vault),
        AuditEvent::new(
            AuditActor::user(bob, None, None, None),
            audit::auth::SIGNOUT,
        ),
        AuditEvent::new(
            AuditActor::user(ada, None, None, None),
            audit::auth::SIGNIN_OK,
        ),
    ];
    for (i, event) in rows.iter().enumerate() {
        write(conn, event, 10 * (i as i64 + 1));
    }
    (ada, bob, vault)
}

fn seqs(rows: &[AuditRow]) -> Vec<i64> {
    rows.iter().map(|r| r.seq).collect()
}

#[test]
fn query_filters_newest_first_with_paging() {
    let mut conn = test_conn();
    let (ada, bob, vault) = seed_for_queries(&mut conn);
    let all = AuditFilter::default();
    assert_eq!(
        seqs(&query(&conn, &all, None, 100).unwrap()),
        [6, 5, 4, 3, 2, 1]
    );
    assert_eq!(seqs(&query(&conn, &all, None, 2).unwrap()), [6, 5]);
    assert_eq!(seqs(&query(&conn, &all, Some(5), 2).unwrap()), [4, 3]);
    let range = AuditFilter {
        from: Some(20),
        to: Some(40),
        ..Default::default()
    };
    assert_eq!(seqs(&query(&conn, &range, None, 100).unwrap()), [3, 2]);
    let signin = AuditFilter {
        event_prefix: Some("signin.".into()),
        ..Default::default()
    };
    assert_eq!(seqs(&query(&conn, &signin, None, 100).unwrap()), [6, 2, 1]);
    // A LIKE wildcard in the prefix is taken literally.
    let wild = AuditFilter {
        event_prefix: Some("sign%".into()),
        ..Default::default()
    };
    assert!(query(&conn, &wild, None, 100).unwrap().is_empty());
    let as_ada = AuditFilter {
        user: Some(ada),
        ..Default::default()
    };
    assert_eq!(
        seqs(&query(&conn, &as_ada, None, 100).unwrap()),
        [6, 4, 3, 1]
    );
    let as_bob = AuditFilter {
        user: Some(bob),
        ..Default::default()
    };
    assert_eq!(seqs(&query(&conn, &as_bob, None, 100).unwrap()), [5, 3, 2]);
    let in_vault = AuditFilter {
        vault: Some(vault),
        ..Default::default()
    };
    assert_eq!(seqs(&query(&conn, &in_vault, None, 100).unwrap()), [4]);
    let combined = AuditFilter {
        user: Some(ada),
        event_prefix: Some("signin.".into()),
        from: Some(20),
        ..Default::default()
    };
    assert_eq!(seqs(&query(&conn, &combined, None, 100).unwrap()), [6]);
}

#[test]
fn for_each_walks_matching_rows_oldest_first() {
    let mut conn = test_conn();
    let (ada, _, _) = seed_for_queries(&mut conn);
    let mut seen = Vec::new();
    let filter = AuditFilter {
        user: Some(ada),
        ..Default::default()
    };
    for_each(&conn, &filter, |row| {
        seen.push(row.seq);
        Ok(())
    })
    .unwrap();
    assert_eq!(seen, [1, 3, 4, 6]);
    let stop = for_each(&conn, &filter, |_| Err(StoreError::Corrupt("stop")));
    assert!(matches!(stop, Err(StoreError::Corrupt("stop"))));
}

#[test]
fn activity_is_one_users_rows_since_a_time() {
    let mut conn = test_conn();
    let (ada, bob, _) = seed_for_queries(&mut conn);
    assert_eq!(
        seqs(&activity(&conn, ada, 0, None, 100).unwrap()),
        [6, 4, 3, 1]
    );
    assert_eq!(
        seqs(&activity(&conn, ada, 30, None, 100).unwrap()),
        [6, 4, 3]
    );
    assert_eq!(seqs(&activity(&conn, ada, 0, Some(4), 1).unwrap()), [3]);
    assert_eq!(
        seqs(&activity(&conn, bob, 0, None, 100).unwrap()),
        [5, 3, 2]
    );
}

#[test]
fn hex_is_lower_case() {
    assert_eq!(hex(&[0x00, 0xab, 0x0f, 0xff]), "00ab0fff");
}

#[test]
fn deleting_the_oldest_rows_breaks_the_chain() {
    let mut conn = test_conn();
    for n in 1..=5 {
        write(&mut conn, &simple(n), n);
    }
    conn.execute_batch("SAVEPOINT s").unwrap();
    conn.execute("DELETE FROM audit_log WHERE seq = 1", [])
        .unwrap();
    assert_eq!(verify(&conn).unwrap(), Verification::Broken { seq: 2 });
    conn.execute_batch("ROLLBACK TO s; RELEASE s").unwrap();
    conn.execute("DELETE FROM audit_log WHERE seq <= 3", [])
        .unwrap();
    assert_eq!(verify(&conn).unwrap(), Verification::Broken { seq: 4 });
}

#[test]
fn rows_deleted_past_a_real_prune_break_the_chain() {
    let mut conn = test_conn();
    for n in 1..=6 {
        write(&mut conn, &simple(n), n);
    }
    assert_eq!(prune(&conn, 3, 100).unwrap(), 2);
    assert_eq!(verify(&conn).unwrap(), Verification::Intact { events: 5 });
    // Removing the row after the cut leaves the checkpoint pointing nowhere.
    conn.execute("DELETE FROM audit_log WHERE seq = 3", [])
        .unwrap();
    assert_eq!(verify(&conn).unwrap(), Verification::Broken { seq: 4 });
}

#[test]
fn a_forged_checkpoint_does_not_anchor() {
    let mut conn = test_conn();
    for n in 1..=4 {
        write(&mut conn, &simple(n), n);
    }
    conn.execute("DELETE FROM audit_log WHERE seq = 1", [])
        .unwrap();
    // A checkpoint with the wrong hash, appended properly to the chain.
    let event = AuditEvent::new(AuditActor::system(), audit::server::AUDIT_PRUNED)
        .detail("through_seq", 1)
        .detail("through_hash", hex(&[7; 32]))
        .detail("count", 1);
    write(&mut conn, &event, 10);
    assert_eq!(verify(&conn).unwrap(), Verification::Broken { seq: 2 });
}

#[test]
fn an_unreadable_row_is_broken_not_an_error() {
    let mut conn = test_conn();
    for n in 1..=3 {
        write(&mut conn, &simple(n), n);
    }
    conn.execute("UPDATE audit_log SET hash = x'00' WHERE seq = 2", [])
        .unwrap();
    assert_eq!(verify(&conn).unwrap(), Verification::Broken { seq: 2 });
}

/// 12,001 rows at time 1, then one at 50.
fn many_old_rows(conn: &mut Connection) {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    for n in 1..=12_001 {
        append(&tx, &simple(n), 1).unwrap();
    }
    tx.commit().unwrap();
    write(conn, &simple(0), 50);
}

#[test]
fn an_interrupted_prune_is_recorded_verifies_and_is_finished_later() {
    let mut conn = test_conn();
    many_old_rows(&mut conn);
    // The checkpoint lands with the first batch, before any later one.
    assert_eq!(prune_batches(&conn, 10, 100, 1).unwrap(), 5_000);
    let pruned = query(
        &conn,
        &AuditFilter {
            event_prefix: Some("audit.pruned".into()),
            ..Default::default()
        },
        None,
        10,
    )
    .unwrap();
    assert_eq!(pruned.len(), 1);
    let details: serde_json::Value = serde_json::from_str(&pruned[0].details).unwrap();
    assert_eq!(details["through_seq"], 12_001);
    assert_eq!(details["count"], 12_001);
    assert_eq!(
        verify(&conn).unwrap(),
        Verification::Intact { events: 7_003 }
    );
    // The next prune, with nothing newer to cut, finishes the old cut and
    // writes no second checkpoint.
    assert_eq!(prune(&conn, 10, 200).unwrap(), 7_001);
    assert_eq!(max_seq(&conn).unwrap(), 12_003);
    assert_eq!(verify(&conn).unwrap(), Verification::Intact { events: 2 });
}

#[test]
fn a_tampered_row_inside_an_unfinished_prune_is_caught() {
    let mut conn = test_conn();
    many_old_rows(&mut conn);
    prune_batches(&conn, 10, 100, 1).unwrap();
    conn.execute("UPDATE audit_log SET details = '{}' WHERE seq = 6000", [])
        .unwrap();
    assert_eq!(verify(&conn).unwrap(), Verification::Broken { seq: 6_000 });
}

#[test]
fn a_second_prune_during_an_unfinished_one_keeps_the_chain_anchored() {
    let mut conn = test_conn();
    many_old_rows(&mut conn);
    prune_batches(&conn, 10, 100, 1).unwrap();
    // A second prune with a later cut-off (the row at 50 and the first
    // checkpoint at 100 now count as old) cuts further and records it.
    write(&mut conn, &simple(0), 500);
    let deleted = prune(&conn, 300, 600).unwrap();
    assert_eq!(deleted, 7_003);
    assert_eq!(verify(&conn).unwrap(), Verification::Intact { events: 2 });
    // A second prune with an earlier cut-off than the unfinished one still
    // finishes the earlier cut.
    let mut conn = test_conn();
    many_old_rows(&mut conn);
    prune_batches(&conn, 10, 100, 1).unwrap();
    assert_eq!(prune(&conn, 0, 200).unwrap(), 7_001);
    assert_eq!(verify(&conn).unwrap(), Verification::Intact { events: 2 });
}
