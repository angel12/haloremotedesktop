use halo_core_model::Node;
use halo_core_store::{Repository, Store};
use halo_core_vault::VaultKey;
use rusqlite::Connection;

#[test]
fn reseal_replacement_failure_rolls_back_and_retry_counts_skipped() {
    for copy in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.sqlite");
        let key = VaultKey::generate();
        let target = VaultKey::generate();
        let mut repo = Repository::new_verified(Store::open(&path).unwrap(), key.clone(), 1);
        let good = Node::new_folder("good", None, "V");
        let bad = Node::new_folder("unreadable", None, "k");
        repo.save_node(&good, 1000).unwrap();
        repo.save_node(&bad, 1000).unwrap();
        let original_good = repo.store().get(good.id).unwrap().unwrap();
        let mut unreadable = repo.store().get(bad.id).unwrap().unwrap();
        if copy {
            unreadable.schema = u32::MAX;
        } else {
            unreadable.envelope = vec![0];
        }
        repo.store_mut().put_local(&unreadable, 1000).unwrap();
        repo.store_mut()
            .meta_set("vault_header", b"old-header")
            .unwrap();
        repo.store_mut()
            .meta_set(halo_core_store::sync_keys::RESTAMP_PENDING, b"1")
            .unwrap();
        // A newer-schema row survives the same pre-copy tree load used in production.
        if copy {
            assert_eq!(repo.load_tree(1000).unwrap().newer_schema, 1);
            assert!(repo.store().get(bad.id).unwrap().is_some());
        }
        let before_db = Connection::open(&path).unwrap();
        let before = snapshot(&before_db);
        let snapshot_path = repo.store().snapshot_to(dir.path(), "before").unwrap();
        let db = Connection::open(&path).unwrap();
        db.execute_batch("CREATE TRIGGER fail_replacement BEFORE INSERT ON records BEGIN SELECT RAISE(ABORT, 'injected replacement failure'); END;").unwrap();
        let meta: &[(&str, Option<&[u8]>)] = if copy {
            &[("vault_header", Some(b"new-header"))]
        } else {
            &[(halo_core_store::sync_keys::RESTAMP_PENDING, None)]
        };
        let err = repo
            .reseal_all(if copy { Some((&target, 2)) } else { None }, 2000, meta)
            .unwrap_err();
        assert!(err.to_string().contains("injected replacement failure"));
        assert_eq!(snapshot(&before_db), before);
        assert_eq!(repo.store().get(good.id).unwrap(), Some(original_good));
        assert_eq!(repo.store().get(bad.id).unwrap(), Some(unreadable.clone()));
        assert!(repo.store().outbox_entry(bad.id).unwrap().is_some());
        assert_eq!(repo.store().quarantine_count().unwrap(), 0);
        assert_eq!(
            repo.store().meta_get("vault_header").unwrap().unwrap(),
            b"old-header"
        );
        drop(repo);
        let mut repo = Repository::new_verified(Store::open(&path).unwrap(), key, 1);
        assert_eq!(repo.store().get(bad.id).unwrap(), Some(unreadable.clone()));
        assert_eq!(repo.store().quarantine_count().unwrap(), 0);
        assert_eq!(
            Store::open(&snapshot_path).unwrap().get(bad.id).unwrap(),
            Some(unreadable.clone())
        );
        db.execute_batch("DROP TRIGGER fail_replacement;").unwrap();
        assert_eq!(
            repo.reseal_all(if copy { Some((&target, 2)) } else { None }, 3000, meta)
                .unwrap(),
            1
        );
        assert!(repo.store().get(bad.id).unwrap().is_none());
        let q = repo.store().quarantined().unwrap();
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].envelope, unreadable.envelope);
        assert_eq!(q[0].schema, unreadable.schema);
        assert_eq!(q[0].version, unreadable.version);
        assert_eq!(q[0].at_ms, 3000);
        if copy {
            drop(repo);
            repo = Repository::new_verified(Store::open(&path).unwrap(), target, 2);
        }
        assert!(repo.load_tree(4000).unwrap().tree.get(good.id).is_some());
    }
}

#[test]
fn unknown_types_are_carried_only_with_the_original_key() {
    for copy in [false, true] {
        let mut repo =
            Repository::new_verified(Store::open_in_memory().unwrap(), VaultKey::generate(), 1);
        let node = Node::new_folder("future", None, "V");
        repo.save_node(&node, 1000).unwrap();
        let mut row = repo.store().get(node.id).unwrap().unwrap();
        row.rtype = "future_type".into();
        row.version = Some(vec![9]);
        repo.store_mut().put_remote(&row).unwrap();
        let target = VaultKey::generate();
        assert_eq!(
            repo.reseal_all(copy.then_some((&target, 2)), 2000, &[])
                .unwrap(),
            1
        );
        if copy {
            assert!(repo.store().get(node.id).unwrap().is_none());
            let q = repo.store().quarantined().unwrap();
            assert_eq!(q.len(), 1);
            assert_eq!(q[0].envelope, row.envelope);
            assert_eq!(q[0].rtype, row.rtype);
            assert_eq!(q[0].schema, row.schema);
            assert_eq!(q[0].version, row.version);
        } else {
            row.version = None;
            assert_eq!(repo.store().get(node.id).unwrap(), Some(row));
            assert!(repo.store().outbox_entry(node.id).unwrap().is_some());
        }
    }
}

fn snapshot(db: &Connection) -> Vec<Vec<Vec<rusqlite::types::Value>>> {
    ["records", "outbox", "quarantine", "meta", "inbox"]
        .into_iter()
        .map(|table| {
            let mut stmt = db
                .prepare(&format!("SELECT * FROM {table} ORDER BY 1"))
                .unwrap();
            let count = stmt.column_count();
            stmt.query_map([], |r| (0..count).map(|i| r.get(i)).collect())
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        })
        .collect()
}

#[test]
fn reset_and_header_edit_rollback_all_tables() {
    use halo_core_store::sync_keys as keys;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vault.db");
    let mut repo = Repository::new_verified(Store::open(&path).unwrap(), VaultKey::generate(), 1);
    repo.save_node(&Node::new_folder("good", None, "V"), 1000)
        .unwrap();
    let mut row = repo.store().all_records().unwrap().remove(0);
    row.version = Some(vec![9]);
    repo.store_mut().put_remote(&row).unwrap();
    repo.store_mut()
        .inbox_put(&halo_core_store::InboxRow {
            id: row.id,
            rtype: row.rtype,
            schema: row.schema,
            envelope: row.envelope,
            version: vec![8],
        })
        .unwrap();
    let store = repo.store_mut();
    for key in [
        keys::PHASE,
        keys::ENGINE_STATE,
        keys::REMOTE_HEADER,
        keys::HEADER_VERSION,
        "vault_header",
    ] {
        store.meta_set(key, b"original").unwrap();
    }
    let db = Connection::open(&path).unwrap();
    let before = snapshot(&db);
    db.execute_batch(
        "CREATE TRIGGER fail BEFORE INSERT ON outbox BEGIN SELECT RAISE(ABORT, 'injected'); END;",
    )
    .unwrap();
    assert!(store.reset_after_restore(2000).is_err());
    assert_eq!(snapshot(&db), before);
    db.execute_batch("DROP TRIGGER fail; CREATE TRIGGER fail BEFORE INSERT ON meta WHEN NEW.key = 'sync_header_dirty' BEGIN SELECT RAISE(ABORT, 'injected'); END;").unwrap();
    assert!(store
        .replace_vault_header(b"new", halo_core_store::HeaderUpload::Queue)
        .is_err());
    assert_eq!(snapshot(&db), before);
    drop(repo);
    let mut store = Store::open(&path).unwrap();
    assert_eq!(snapshot(&db), before);
    db.execute_batch("DROP TRIGGER fail").unwrap();
    store.reset_after_restore(3000).unwrap();
    assert_eq!(
        store.meta_get(keys::PHASE).unwrap().unwrap(),
        keys::PHASE_AWAITING
    );
    assert_eq!(
        store.meta_get(keys::RESTAMP_PENDING).unwrap().unwrap(),
        b"1"
    );
    store
        .replace_vault_header(b"new", halo_core_store::HeaderUpload::Queue)
        .unwrap();
    assert_eq!(store.meta_get("vault_header").unwrap().unwrap(), b"new");
    assert_eq!(
        store.meta_get(keys::HEADER_DIRTY).unwrap().unwrap().len(),
        8
    );
}
