//! `halo-server serve` end to end, built-in TLS, the CLI commands and
//! "Back up now".

use std::path::Path;
use std::time::Duration;

use halo_server::cli::{self, Command, Invocation};
use halo_server::testing::TestServer;
use halo_server::{admin, serve, store, DataDir, StoreError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn write_config(dir: &Path, extra: &str) -> u16 {
    let port = free_port();
    std::fs::write(
        dir.join("config.toml"),
        format!("public_url = \"https://halo.test\"\nlisten = \"127.0.0.1:{port}\"\n{extra}"),
    )
    .unwrap();
    port
}

async fn wait_for_port(port: u16) {
    for _ in 0..100 {
        if tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("server didn't start on {port}");
}

#[tokio::test]
async fn serve_starts_answers_and_creates_a_setup_token() {
    let dir = tempfile::tempdir().unwrap();
    let port = write_config(dir.path(), "");
    let data = DataDir(dir.path().to_path_buf());
    let state = serve::open_state(&data).unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let server = tokio::spawn(serve::run(state.clone(), axum::Router::new(), async {
        let _ = stopped.await;
    }));
    wait_for_port(port).await;
    let resp = reqwest::get(format!("http://127.0.0.1:{port}/healthz"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["halo-api"], "4.0");
    let pending: i64 = state
        .db()
        .run_blocking(|conn| -> Result<i64, StoreError> {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM setup_tokens WHERE user_id IS NULL AND used_at IS NULL",
                [],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(pending, 1, "first-run setup link issued");
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn built_in_tls_serves_https() {
    let dir = tempfile::tempdir().unwrap();
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec!["halo.test".to_string()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    std::fs::write(dir.path().join("cert.pem"), cert.pem()).unwrap();
    std::fs::write(dir.path().join("key.pem"), key.serialize_pem()).unwrap();
    let extra = format!(
        "tls_cert = {:?}\ntls_key = {:?}\n",
        dir.path().join("cert.pem"),
        dir.path().join("key.pem")
    );
    let port = write_config(dir.path(), &extra);
    let state = serve::open_state(&DataDir(dir.path().to_path_buf())).unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let server = tokio::spawn(serve::run(state, axum::Router::new(), async {
        let _ = stopped.await;
    }));
    wait_for_port(port).await;
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let (mut tls, _) = halo_tls::connect(tcp, "halo.test", &[b"http/1.1"])
        .await
        .unwrap();
    tls.write_all(b"GET /healthz HTTP/1.1\r\nHost: halo.test\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut response = String::new();
    tls.read_to_string(&mut response).await.unwrap();
    assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
    assert!(response.contains("halo-api: 4.0"), "{response}");
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("server shutdown timed out")
        .expect("server task failed")
        .expect("server returned an error");
}

#[tokio::test]
async fn cli_backup_and_reset_admin_work_on_a_data_dir() {
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path(), "");
    let data = DataDir(dir.path().to_path_buf());
    let state = serve::open_state(&data).unwrap();
    state
        .db()
        .run_blocking(|conn| store::create_user(conn, "root", true, 0))
        .unwrap();
    let dest = dir.path().join("copy.db");
    cli::run(Invocation {
        command: Command::Backup(dest.clone()),
        data_dir: data.clone(),
    })
    .await
    .unwrap();
    assert!(std::fs::metadata(&dest).unwrap().len() > 0);
    cli::run(Invocation {
        command: Command::ResetAdmin("root".into()),
        data_dir: data.clone(),
    })
    .await
    .unwrap();
    let resets: i64 = state
        .db()
        .run_blocking(|conn| -> Result<i64, StoreError> {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM setup_tokens WHERE user_id IS NOT NULL",
                [],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(resets, 1);
    let err = cli::run(Invocation {
        command: Command::ResetAdmin("nobody".into()),
        data_dir: data.clone(),
    })
    .await
    .unwrap_err();
    assert!(err.to_string().contains("no such user"), "{err}");
    cli::run(Invocation {
        command: Command::Version,
        data_dir: data,
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn back_up_now_and_report_the_last_backup() {
    let server = TestServer::start_with_config("backup_keep = 2").await;
    assert_eq!(admin::last_backup(&server.state).await.unwrap(), None);
    let mut made = Vec::new();
    for _ in 0..3 {
        made.push(
            admin::backup_now(&server.state, &halo_server::audit::AuditActor::system())
                .await
                .unwrap(),
        );
        server.clock.advance(60);
    }
    let last = admin::last_backup(&server.state).await.unwrap().unwrap();
    assert_eq!(last.path, made[2].path);
    assert_eq!(last.size, made[2].size);
    assert!(!made[0].path.exists(), "pruned to backup_keep");
    assert!(made[1].path.exists());
}

#[tokio::test]
async fn cli_serve_mounts_the_web_admin_and_healthcheck_sees_it() {
    let dir = tempfile::tempdir().unwrap();
    let port = write_config(dir.path(), "");
    let data = DataDir(dir.path().to_path_buf());
    let invocation = |command| Invocation {
        command,
        data_dir: data.clone(),
    };
    let server = tokio::spawn(cli::run(invocation(Command::Serve)));
    wait_for_port(port).await;

    let resp = reqwest::get(format!("http://127.0.0.1:{port}/admin/signin"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["content-type"], "text/html; charset=utf-8");
    assert!(resp.text().await.unwrap().contains("<h1>Sign in</h1>"));
    let resp = reqwest::get(format!("http://127.0.0.1:{port}/invite/nope"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);

    cli::run(invocation(Command::Healthcheck)).await.unwrap();
    server.abort();
    let _ = server.await;
    let err = cli::run(invocation(Command::Healthcheck))
        .await
        .unwrap_err();
    assert!(matches!(err, serve::ServeError::Unhealthy(_)), "{err}");
}

#[tokio::test]
async fn healthcheck_without_config_uses_defaults_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let config = halo_server::Config::load_existing(dir.path()).unwrap();
    assert_eq!(config.listen.port(), 8080);
    assert!(!dir.path().join("config.toml").exists());
    // Nothing answers on a fresh port.
    let config =
        halo_server::Config::parse(&format!("listen = \"127.0.0.1:{}\"", free_port())).unwrap();
    let err = serve::healthcheck(&config, Duration::from_secs(2))
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .starts_with("unhealthy: connecting to 127.0.0.1:"),
        "{err}"
    );
}

/// Final review I2: `restore` puts a backup in place with a new store epoch
/// (devices then start over), refuses while the server answers, and refuses
/// a file that isn't a server database without touching the live one.
#[tokio::test]
async fn cli_restore_replaces_the_database_with_a_new_epoch() {
    let dir = tempfile::tempdir().unwrap();
    let port = write_config(dir.path(), "");
    let data = DataDir(dir.path().to_path_buf());
    let invocation = |command| Invocation {
        command,
        data_dir: data.clone(),
    };
    let epoch_and_users = |data: &DataDir| {
        let db = halo_server::Db::open(&data.db_path()).unwrap();
        db.run_blocking(|conn| -> Result<(String, Vec<String>), StoreError> {
            let users = store::list_users(conn)?
                .into_iter()
                .map(|u| u.username)
                .collect();
            Ok((store::store_epoch(conn)?, users))
        })
        .unwrap()
    };
    {
        let state = serve::open_state(&data).unwrap();
        state
            .db()
            .run_blocking(|conn| store::create_user(conn, "root", true, 0))
            .unwrap();
    }
    let backup = dir.path().join("backups").join("before.db");
    std::fs::create_dir_all(backup.parent().unwrap()).unwrap();
    cli::run(invocation(Command::Backup(backup.clone())))
        .await
        .unwrap();
    {
        let state = serve::open_state(&data).unwrap();
        state
            .db()
            .run_blocking(|conn| store::create_user(conn, "later", false, 0))
            .unwrap();
    }
    let (old_epoch, users) = epoch_and_users(&data);
    assert_eq!(old_epoch.len(), 32);
    assert_eq!(users.len(), 2);

    // Not while a server answers here.
    let (stop, stopped) = oneshot::channel::<()>();
    let server = tokio::spawn(serve::run(
        serve::open_state(&data).unwrap(),
        halo_server::web::router(),
        async {
            let _ = stopped.await;
        },
    ));
    wait_for_port(port).await;
    let err = cli::run(invocation(Command::Restore(backup.clone())))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("stop it"), "{err}");
    // Leftovers review: nor while it has the database open where the
    // healthcheck can't see it (another container): the database is held
    // open by its idle connections.
    let refused = {
        let (backup, data) = (backup.clone(), data.clone());
        tokio::task::spawn_blocking(move || halo_server::backup::restore(&backup, &data))
            .await
            .unwrap()
    };
    assert!(
        matches!(refused, Err(StoreError::DatabaseInUse)),
        "{refused:?}"
    );
    assert_eq!(epoch_and_users(&data), (old_epoch.clone(), users.clone()));
    stop.send(()).unwrap();
    server.await.unwrap().unwrap();
    // Its nightly backup task (aborted as the server stops) lets go of the
    // database once the runtime drops it: allow up to 10 s on a slow runner.
    let mut released = false;
    for _ in 0..500 {
        let live = data.db_path();
        if tokio::task::spawn_blocking(move || halo_server::backup::hold_live(&live).is_ok())
            .await
            .unwrap()
        {
            released = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(released, "the stopped server still holds the database");

    // A file that isn't a server database changes nothing.
    let junk = dir.path().join("junk.db");
    std::fs::write(&junk, b"not a database").unwrap();
    let err = cli::run(invocation(Command::Restore(junk)))
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("isn't a Halo server database"),
        "{err}"
    );
    assert_eq!(epoch_and_users(&data), (old_epoch.clone(), users));

    cli::run(invocation(Command::Restore(backup.clone())))
        .await
        .unwrap();
    let (new_epoch, users) = epoch_and_users(&data);
    assert_ne!(new_epoch, old_epoch);
    assert_eq!(users, ["root"]);
    assert!(!dir.path().join("halo.db.restoring").exists());
    // The backup itself is unchanged: restoring it again gives yet another epoch.
    cli::run(invocation(Command::Restore(backup)))
        .await
        .unwrap();
    assert_ne!(epoch_and_users(&data).0, new_epoch);
}

#[tokio::test]
async fn cli_audit_verify_reports_empty_intact_and_broken() {
    use halo_server::audit::{self, AuditActor, AuditEvent};

    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path(), "");
    let data = DataDir(dir.path().to_path_buf());
    let verify = || {
        cli::run(Invocation {
            command: Command::AuditVerify,
            data_dir: data.clone(),
        })
    };
    // A new database has no events yet.
    let state = serve::open_state(&data).unwrap();
    verify().await.unwrap();
    let seqs = state
        .db()
        .run_blocking(|conn| -> Result<Vec<i64>, StoreError> {
            (0..3)
                .map(|_| {
                    store::audit::append(
                        conn,
                        &AuditEvent::new(AuditActor::cli(), audit::server::BACKUP_MADE),
                        1_700_000_000,
                    )
                })
                .collect()
        })
        .unwrap();
    verify().await.unwrap();
    state
        .db()
        .run_blocking(|conn| -> Result<(), StoreError> {
            conn.execute(
                "UPDATE audit_log SET details = '{\"x\":1}' WHERE seq = 2",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let err = verify().await.unwrap_err();
    assert!(
        err.to_string()
            .contains(&format!("broken at event {}", seqs[1])),
        "{err}"
    );
}

#[tokio::test]
async fn cli_audit_verify_writes_nothing_and_refuses_an_old_database() {
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path(), "");
    let data = DataDir(dir.path().to_path_buf());
    let verify = || {
        cli::run(Invocation {
            command: Command::AuditVerify,
            data_dir: data.clone(),
        })
    };
    // A current database with a restore marker the server hasn't recorded.
    drop(serve::open_state(&data).unwrap());
    let db_path = data.db_path();
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute(
        "INSERT INTO server_settings (key, value) VALUES ('restored_from', 'b.db')",
        [],
    )
    .unwrap();
    let version = |conn: &rusqlite::Connection| -> u32 {
        conn.pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap()
    };
    let before = version(&conn);
    let audit_rows = |conn: &rusqlite::Connection| -> i64 {
        conn.query_row("SELECT COUNT(*) FROM audit_log", [], |row| row.get(0))
            .unwrap()
    };
    let rows_before = audit_rows(&conn);
    drop(conn);
    verify().await.unwrap();
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    assert_eq!(version(&conn), before);
    assert_eq!(audit_rows(&conn), rows_before);
    let marker: Option<String> = conn
        .query_row(
            "SELECT value FROM server_settings WHERE key = 'restored_from'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(marker.as_deref(), Some("b.db"));

    // A database from before the audit log is refused, not upgraded.
    conn.pragma_update(None, "user_version", 6).unwrap();
    drop(conn);
    let err = verify().await.unwrap_err();
    assert!(
        err.to_string()
            .contains("run the server once to upgrade the database first"),
        "{err}"
    );
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    assert_eq!(version(&conn), 6);
}

#[tokio::test]
async fn failed_startup_releases_the_database_in_a_live_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let data = DataDir(dir.path().to_owned());
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = occupied.local_addr().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        format!("listen = \"{addr}\""),
    )
    .unwrap();
    let run = || {
        serve::run(
            serve::open_state(&data).unwrap(),
            axum::Router::new(),
            std::future::pending(),
        )
    };
    assert!(matches!(run().await, Err(serve::ServeError::Listen { .. })));
    assert!(halo_server::backup::hold_live(&data.db_path()).is_ok());

    write_config(
        dir.path(),
        "tls_cert = \"missing.pem\"\ntls_key = \"missing.key\"",
    );
    assert!(matches!(run().await, Err(serve::ServeError::Tls(_))));
    assert!(halo_server::backup::hold_live(&data.db_path()).is_ok());
}

#[tokio::test]
async fn cancelling_run_stops_background_workers() {
    let dir = tempfile::tempdir().unwrap();
    let port = write_config(dir.path(), "");
    let data = DataDir(dir.path().to_owned());
    let server = tokio::spawn(serve::run(
        serve::open_state(&data).unwrap(),
        axum::Router::new(),
        std::future::pending(),
    ));
    wait_for_port(port).await;
    let response = reqwest::get(format!("http://127.0.0.1:{port}/healthz"))
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    drop(response);
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
    tokio::time::timeout(Duration::from_secs(5), async {
        while halo_server::backup::hold_live(&data.db_path()).is_err() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("cancelled server still holds the database");
}
