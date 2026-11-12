//! The audit log's stdout copy (the tailer), the throttle summary and
//! `server.started`.

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use halo_server::audit::{self, AuditActor, AuditEvent, Tailer};
use halo_server::store::audit as audit_store;
use halo_server::testing::TestServer;
use halo_server::StoreError;
use rusqlite::TransactionBehavior;

/// A writer the test can read back.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Captured {
    fn lines(&self) -> Vec<serde_json::Value> {
        String::from_utf8(self.0.lock().unwrap().clone())
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

async fn all_rows(server: &TestServer) -> Vec<audit_store::AuditRow> {
    server
        .state
        .db()
        .run(|conn| audit_store::rows_after(conn, 0, 10_000))
        .await
        .unwrap()
}

#[tokio::test]
async fn server_started_is_recorded_at_start() {
    let server = TestServer::start().await;
    let rows = all_rows(&server).await;
    let started: Vec<_> = rows
        .iter()
        .filter(|r| r.event == audit::server::SERVER_STARTED)
        .collect();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].actor_kind, "system");
    let details: serde_json::Value = serde_json::from_str(&started[0].details).unwrap();
    assert_eq!(
        details,
        serde_json::json!({ "version": halo_server::VERSION })
    );
    // A fresh database records no migration.
    assert!(rows
        .iter()
        .all(|r| r.event != audit::server::SERVER_MIGRATED));
}

#[tokio::test]
async fn the_tailer_prints_rows_committed_after_it_started() {
    let server = TestServer::start().await;
    let before = server
        .state
        .db()
        .run(|conn| audit_store::max_seq(conn))
        .await
        .unwrap();
    assert!(before >= 1, "server.started exists before the tailer");
    let out = Captured::default();
    let tailer = Tailer::spawn(&server.state, Box::new(out.clone()))
        .await
        .unwrap();
    let now = server.state.now();
    let seqs = server
        .state
        .db()
        .run(move |conn| -> Result<Vec<i64>, StoreError> {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let a = audit_store::append(
                &tx,
                &AuditEvent::new(AuditActor::cli(), audit::server::SERVER_RESET_ADMIN)
                    .detail("x", 1),
                now,
            )?;
            let b = audit_store::append(
                &tx,
                &AuditEvent::new(AuditActor::system(), audit::server::BACKUP_MADE),
                now,
            )?;
            tx.commit()?;
            Ok(vec![a, b])
        })
        .await
        .unwrap();
    server.state.audit_written();
    let mut lines = Vec::new();
    for _ in 0..100 {
        lines = out.lines();
        if lines.len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(lines.len(), 2, "{lines:?}");
    let rows = all_rows(&server).await;
    for (line, seq) in lines.iter().zip(&seqs) {
        let row = rows.iter().find(|r| r.seq == *seq).unwrap();
        let audit = &line["halo_audit"];
        assert_eq!(audit["seq"], *seq);
        assert_eq!(audit["hash"], audit_store::hex(&row.hash));
        assert_eq!(audit["prev_hash"], audit_store::hex(&row.prev_hash));
        assert_eq!(audit["event"], row.event);
        assert_eq!(audit["time"], now);
        assert!(audit["time_utc"]
            .as_str()
            .unwrap()
            .starts_with("2023-11-14T"));
        assert!(audit["details"].is_object());
        assert!(audit["actor_id"].is_null());
    }
    assert_eq!(
        lines[0]["halo_audit"]["details"],
        serde_json::json!({ "x": 1 })
    );
    tailer.abort();
}

#[tokio::test]
async fn the_tailer_prints_ids_hyphenated_and_polls_without_a_wake() {
    let server = TestServer::start().await;
    let out = Captured::default();
    let tailer = Tailer::spawn(&server.state, Box::new(out.clone()))
        .await
        .unwrap();
    let (user, device, vault) = (
        uuid::Uuid::new_v4(),
        uuid::Uuid::new_v4(),
        uuid::Uuid::new_v4(),
    );
    let event = AuditEvent::new(
        AuditActor::user(
            user,
            Some("ada".into()),
            Some("10.1.2.3".parse().unwrap()),
            Some(device),
        ),
        audit::vault::VAULT_CREATED,
    )
    .target_vault(vault);
    // No `audit_written()`: the once-a-second poll finds it.
    let now = server.state.now();
    server
        .state
        .db()
        .run(move |conn| -> Result<i64, StoreError> {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let seq = audit_store::append(&tx, &event, now)?;
            tx.commit()?;
            Ok(seq)
        })
        .await
        .unwrap();
    let mut lines = Vec::new();
    for _ in 0..150 {
        // Up to 3 s: one poll interval and then some.
        lines = out.lines();
        if !lines.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let audit = &lines[0]["halo_audit"];
    assert_eq!(audit["actor_id"], user.hyphenated().to_string());
    assert_eq!(audit["device_id"], device.hyphenated().to_string());
    assert_eq!(audit["target_id"], vault.hyphenated().to_string());
    assert_eq!(audit["vault_id"], vault.hyphenated().to_string());
    assert_eq!(audit["actor_kind"], "user");
    assert_eq!(audit["ip"], "10.1.2.3");
    assert_eq!(audit["target_kind"], "vault");
    tailer.abort();
}

#[tokio::test]
async fn throttle_summaries_become_signin_throttled_events() {
    let server = TestServer::start().await;
    let t = server.state.now();
    let summary = server.state.throttle_summary();
    summary.note("signin-ip:10.0.0.1", t);
    summary.note("signin-ip:10.0.0.1", t + 10);
    summary.note("signin-ip:10.0.0.1", t + 20);
    assert_eq!(
        audit::flush_throttle_summary(&server.state).await.unwrap(),
        0
    );
    server.clock.advance(3_600);
    assert_eq!(
        audit::flush_throttle_summary(&server.state).await.unwrap(),
        1
    );
    let rows = all_rows(&server).await;
    let throttled: Vec<_> = rows
        .iter()
        .filter(|r| r.event == audit::auth::SIGNIN_THROTTLED)
        .collect();
    assert_eq!(throttled.len(), 1);
    assert_eq!(throttled[0].actor_kind, "system");
    let details: serde_json::Value = serde_json::from_str(&throttled[0].details).unwrap();
    assert_eq!(
        details,
        serde_json::json!({ "count": 3, "key": "signin-ip:10.0.0.1" })
    );
    assert_eq!(
        audit::flush_throttle_summary(&server.state).await.unwrap(),
        0
    );
}

/// Waits up to 3 s for `out` to hold at least `n` lines.
async fn wait_lines(out: &Captured, n: usize) -> Vec<serde_json::Value> {
    let mut lines = Vec::new();
    for _ in 0..150 {
        lines = out.lines();
        if lines.len() >= n {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    lines
}

#[tokio::test]
async fn the_tailer_prints_this_boots_server_migrated() {
    use halo_server::db::{open_connection, MIGRATIONS};
    use halo_server::state::ServerParts;
    use halo_server::{AppState, Config, DataDir, Db, ManualClock};

    let dir = tempfile::tempdir().unwrap();
    let data_dir = DataDir(dir.path().to_path_buf());
    {
        let conn = open_connection(&data_dir.db_path()).unwrap();
        for sql in &MIGRATIONS[..6] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 6).unwrap();
    }
    let db = Db::open(&data_dir.db_path()).unwrap();
    assert_eq!(db.migrated_audit_seq(), Some(1));
    let state = AppState::new(ServerParts {
        db,
        config: Config::parse("").unwrap(),
        data_dir,
        clock: Arc::new(ManualClock::new(1_700_000_000)),
        password_params: halo_server_auth::PasswordParams::INSECURE_FOR_TESTS,
        ping_interval: halo_server::api::stream::PING_INTERVAL,
        min_staged_bytes: halo_server::store::MIN_STAGED_BYTES,
    })
    .unwrap();
    let out = Captured::default();
    let tailer = Tailer::spawn(&state, Box::new(out.clone())).await.unwrap();
    halo_server::serve::record_start(&state).await.unwrap();
    let lines = wait_lines(&out, 2).await;
    let events: Vec<_> = lines
        .iter()
        .map(|l| l["halo_audit"]["event"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(events, ["server.migrated", "server.started"]);
    tailer.abort();
}

/// A writer that fails its first `failures` writes.
struct Flaky {
    failures: usize,
    inner: Captured,
}

impl Write for Flaky {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.failures > 0 {
            self.failures -= 1;
            return Err(std::io::Error::other("stdout closed"));
        }
        self.inner.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn the_tailer_keeps_going_after_write_errors() {
    let server = TestServer::start().await;
    let out = Captured::default();
    let flaky = Flaky {
        failures: 2,
        inner: out.clone(),
    };
    let tailer = Tailer::spawn(&server.state, Box::new(flaky)).await.unwrap();
    for _ in 0..3 {
        audit::record(
            &server.state,
            AuditEvent::new(AuditActor::system(), audit::server::BACKUP_MADE),
        )
        .await
        .unwrap();
    }
    let lines = wait_lines(&out, 1).await;
    assert_eq!(lines.len(), 1, "two lost to errors, the third written");
    tailer.abort();
}
