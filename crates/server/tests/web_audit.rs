//! The web admin's Audit page, its exports, Verify chain and the retention
//! setting (spec §6.4–6.6, §7.4), through the browser.

mod common;

use common::browser::{Browser, Page};
use halo_server::audit::{self, AuditActor, AuditEvent};
use halo_server::store::audit::{self as audit_store, AuditFilter, AuditRow, Verification};
use halo_server::testing::TestServer;
use halo_server::{admin, backup, StoreError};
use serde_json::Value;
use uuid::Uuid;

const T1: i64 = 1_700_000_000; // 2023-11-14 22:13:20 UTC
const DAY: i64 = 86_400;

struct Env {
    server: TestServer,
    browser: Browser,
    csrf: String,
}

async fn env() -> Env {
    let server = TestServer::start().await;
    let root = server.add_admin("root", "password-1").await;
    let mut browser = Browser::new(&server);
    browser.sign_in(&server, &root).await;
    let csrf = browser.csrf("/admin/users").await;
    Env {
        server,
        browser,
        csrf,
    }
}

impl Env {
    async fn append(&self, event: AuditEvent, time: i64) -> i64 {
        self.server
            .state
            .db()
            .run(move |conn| -> Result<i64, StoreError> {
                let tx =
                    conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let seq = audit_store::append(&tx, &event, time)?;
                tx.commit()?;
                Ok(seq)
            })
            .await
            .unwrap()
    }

    async fn rows(&self) -> Vec<AuditRow> {
        let mut rows = self
            .server
            .state
            .db()
            .run(|conn| audit_store::query(conn, &AuditFilter::default(), None, 100_000))
            .await
            .unwrap();
        rows.reverse();
        rows
    }

    async fn sql(&self, sql: &'static str) {
        self.server
            .state
            .db()
            .run(move |conn| -> Result<(), StoreError> {
                conn.execute(sql, [])?;
                Ok(())
            })
            .await
            .unwrap();
    }
}

fn details(row: &AuditRow) -> Value {
    serde_json::from_str(&row.details).unwrap()
}

/// Number of event rows on a page (one `<details>` each).
fn row_count(page: &Page) -> usize {
    page.body.matches("<details>").count()
}

struct Seeded {
    ada: Uuid,
    vault: Uuid,
}

/// Three fixed events at T1, T1+2d, T1+4d.
async fn seed(e: &Env) -> Seeded {
    let ada = Uuid::new_v4();
    let vault = Uuid::new_v4();
    e.append(
        AuditEvent::new(
            AuditActor::user(
                ada,
                Some("ada".into()),
                Some("10.0.0.7".parse().unwrap()),
                None,
            ),
            audit::auth::SIGNIN_OK,
        ),
        T1,
    )
    .await;
    e.append(
        AuditEvent::new(
            AuditActor::admin(Uuid::new_v4(), "root".into(), None),
            audit::admin::USER_CREATED,
        )
        .target_user(Uuid::new_v4(), "Zed, \"the\" Great")
        .detail("is_admin", false),
        T1 + 2 * DAY,
    )
    .await;
    e.append(
        AuditEvent::new(
            AuditActor::user(ada, Some("ada".into()), None, None),
            audit::vault::VAULT_CREATED,
        )
        .target_vault(vault),
        T1 + 4 * DAY,
    )
    .await;
    Seeded { ada, vault }
}

#[tokio::test]
async fn filters_narrow_the_rows() {
    let mut e = env().await;
    let s = seed(&e).await;

    let page = e.browser.get("/admin/audit").await;
    page.assert_status(200)
        .assert_contains(">signin.ok</summary>")
        .assert_contains(">user.created</summary>")
        .assert_contains(">vault.created</summary>")
        .assert_contains("10.0.0.7")
        .assert_contains("Zed, &#34;the&#34; Great");
    assert!(row_count(&page) >= 3);

    let page = e.browser.get("/admin/audit?event=user.").await;
    page.assert_status(200)
        .assert_contains(">user.created</summary>");
    assert!(!page.body.contains(">signin.ok</summary>"));
    assert_eq!(row_count(&page), 1);

    // `from` is the start of that UTC day, `to` includes its whole day.
    let page = e.browser.get("/admin/audit?from=2023-11-18").await;
    page.assert_status(200)
        .assert_contains(">vault.created</summary>");
    assert_eq!(row_count(&page), 1);
    let page = e
        .browser
        .get("/admin/audit?from=2023-11-15&to=2023-11-16")
        .await;
    page.assert_contains(">user.created</summary>");
    assert_eq!(row_count(&page), 1);

    let page = e.browser.get(&format!("/admin/audit?user={}", s.ada)).await;
    assert_eq!(row_count(&page), 2);
    assert!(!page.body.contains(">user.created</summary>"));
    let page = e
        .browser
        .get(&format!("/admin/audit?vault={}", s.vault))
        .await;
    page.assert_contains(">vault.created</summary>");
    assert_eq!(row_count(&page), 1);
    // The vault's short id and details show on its row.
    page.assert_contains(&s.vault.simple().to_string()[..8]);

    // Downloads carry the current filters.
    let page = e.browser.get("/admin/audit?event=user.").await;
    page.assert_contains("/admin/audit/export.csv?event=user.")
        .assert_contains("/admin/audit/export.jsonl?event=user.");

    // A bad filter is reported and ignored.
    let page = e.browser.get("/admin/audit?from=yesterday").await;
    page.assert_status(200).assert_contains("YYYY-MM-DD");
    let page = e.browser.get("/admin/audit?user=nobody").await;
    page.assert_status(200)
        .assert_contains("not a valid user id");
}

#[tokio::test]
async fn older_pages_follow_before() {
    let mut e = env().await;
    for i in 0..105 {
        e.append(
            AuditEvent::new(AuditActor::system(), audit::server::BACKUP_MADE).detail("n", i),
            T1 + i,
        )
        .await;
    }
    let total = e.rows().await.len();
    let page = e.browser.get("/admin/audit").await;
    assert_eq!(row_count(&page), 100);
    let at = page.body.find("/admin/audit?before=").expect("Older link") + "/admin/audit?".len();
    let query: String = page.body[at..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '=')
        .collect();
    assert_eq!(query, format!("before={}", total - 99));
    let page = e.browser.get(&format!("/admin/audit?{query}")).await;
    assert_eq!(row_count(&page), total - 100);
    assert!(!page.body.contains("/admin/audit?before="), "last page");
}

#[tokio::test]
async fn verify_chain_reports_intact_and_records_it() {
    let mut e = env().await;
    seed(&e).await;
    let before = e.rows().await.len();
    let page = e
        .browser
        .submit("/admin/audit/verify", &[("csrf", &e.csrf)])
        .await;
    page.assert_status(200)
        .assert_contains(&format!("{before} events, chain intact"));
    let rows = e.rows().await;
    let verified = rows.last().unwrap();
    assert_eq!(verified.event, "audit.verified");
    assert_eq!(verified.actor_kind, "admin");
    assert_eq!(details(verified)["result"], "intact");
    assert_eq!(details(verified)["events"], before);
    // The flash was one-time.
    let page = e.browser.get("/admin/audit").await;
    assert!(!page.body.contains("chain intact"));
    // No token, no verification.
    e.browser
        .post("/admin/audit/verify", &[])
        .await
        .assert_status(403);
}

#[tokio::test]
async fn verify_chain_reports_where_it_broke() {
    let mut e = env().await;
    seed(&e).await;
    e.sql("UPDATE audit_log SET details = '{\"tampered\":true}' WHERE event = 'user.created'")
        .await;
    let broken = e
        .rows()
        .await
        .iter()
        .find(|r| r.event == "user.created")
        .unwrap()
        .seq;
    let page = e
        .browser
        .submit("/admin/audit/verify", &[("csrf", &e.csrf)])
        .await;
    page.assert_status(200)
        .assert_contains(&format!("Chain broken at event {broken}"))
        .assert_contains("class=\"error\"");
    let rows = e.rows().await;
    let verified = rows.iter().find(|r| r.event == "audit.verified").unwrap();
    assert_eq!(details(verified)["result"], "broken");
    assert_eq!(details(verified)["seq"], broken);
    assert!(matches!(
        e.server
            .state
            .db()
            .run(|conn| audit_store::verify(conn))
            .await
            .unwrap(),
        Verification::Broken { .. }
    ));
}

#[tokio::test]
async fn csv_export_quotes_and_records_the_export() {
    let mut e = env().await;
    seed(&e).await;
    let page = e.browser.get("/admin/audit/export.csv?event=user.").await;
    page.assert_status(200);
    assert_eq!(page.headers["content-type"], "text/csv; charset=utf-8");
    assert_eq!(
        page.headers["content-disposition"],
        "attachment; filename=\"halo-audit-2023-11-14.csv\""
    );
    let mut lines = page.body.split("\r\n");
    assert_eq!(
        lines.next().unwrap(),
        "seq,time,time_utc,actor_kind,actor_id,actor_name,ip,device_id,event,target_kind,\
         target_id,target_name,vault_id,details,prev_hash,hash"
    );
    // Only user.created matches; the export itself isn't a `user.` event.
    let row = lines.next().unwrap();
    assert!(row.contains(",\"Zed, \"\"the\"\" Great\","), "{row}");
    assert!(row.contains("\"{\"\"is_admin\"\":false}\""), "{row}");
    assert!(row.contains("2023-11-16T22:13:20Z"));
    assert_eq!(lines.next(), Some(""), "ends with CRLF");
    assert_eq!(lines.next(), None);

    let rows = e.rows().await;
    let exported = rows.iter().find(|r| r.event == "audit.exported").unwrap();
    assert_eq!(exported.actor_kind, "admin");
    assert_eq!(details(exported)["format"], "csv");
    assert_eq!(details(exported)["filters"]["event"], "user.");
}

#[tokio::test]
async fn jsonl_export_has_one_object_per_row() {
    let mut e = env().await;
    seed(&e).await;
    let page = e.browser.get("/admin/audit/export.jsonl").await;
    page.assert_status(200);
    assert_eq!(page.headers["content-type"], "application/x-ndjson");
    assert_eq!(
        page.headers["content-disposition"],
        "attachment; filename=\"halo-audit-2023-11-14.jsonl\""
    );
    let objects: Vec<Value> = page
        .body
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let rows = e.rows().await;
    assert_eq!(objects.len(), rows.len());
    for (object, row) in objects.iter().zip(&rows) {
        assert_eq!(object, &audit::row_json(row));
    }
    let created = objects
        .iter()
        .find(|o| o["event"] == "user.created")
        .unwrap();
    assert_eq!(created["target_name"], "Zed, \"the\" Great");
    assert_eq!(created["details"]["is_admin"], false);
    assert!(created.get("halo_audit").is_none());
}

#[tokio::test]
async fn pages_need_an_admin_session() {
    let e = env().await;
    let mut anon = Browser::new(&e.server);
    for path in [
        "/admin/audit",
        "/admin/audit/export.csv",
        "/admin/audit/export.jsonl",
    ] {
        let page = anon.get(path).await;
        assert_eq!(page.status, 303, "{path}");
        assert!(page.location().starts_with("/admin/signin"), "{path}");
    }
    let page = anon.post("/admin/audit/verify", &[]).await;
    page.assert_status(303);
    assert_eq!(page.location(), "/admin/signin");
    assert!(e
        .rows()
        .await
        .iter()
        .all(|r| !matches!(r.event.as_str(), "audit.exported" | "audit.verified")));
}

#[tokio::test]
async fn retention_setting_is_validated_and_saved() {
    let mut e = env().await;
    let page = e.browser.get("/admin/settings").await;
    page.assert_status(200).assert_contains("Keep events for");
    assert_eq!(page.field("audit_retention_days"), "365");
    for bad in ["10", "50000", "soon"] {
        let page = e
            .browser
            .post(
                "/admin/settings/audit",
                &[("csrf", &e.csrf), ("audit_retention_days", bad)],
            )
            .await;
        assert_eq!(page.status, 303);
        let page = e.browser.get(page.location()).await;
        page.assert_contains("class=\"error\"");
        let kept = admin::get_settings(&e.server.state).await.unwrap();
        assert_eq!(kept.audit_retention_days, Some(365), "{bad}");
    }
    let page = e
        .browser
        .post(
            "/admin/settings/audit",
            &[("csrf", &e.csrf), ("audit_retention_days", "90")],
        )
        .await;
    let page = e.browser.get(page.location()).await;
    page.assert_contains("Saved.");
    assert_eq!(page.field("audit_retention_days"), "90");
    assert_eq!(
        admin::get_settings(&e.server.state)
            .await
            .unwrap()
            .audit_retention_days,
        Some(90)
    );
    // Empty is Forever, stored as 0.
    let page = e
        .browser
        .post(
            "/admin/settings/audit",
            &[("csrf", &e.csrf), ("audit_retention_days", "")],
        )
        .await;
    let page = e.browser.get(page.location()).await;
    page.assert_contains("Saved.");
    assert_eq!(page.field("audit_retention_days"), "");
    assert_eq!(
        admin::get_settings(&e.server.state)
            .await
            .unwrap()
            .audit_retention_days,
        None
    );
    let stored: String = e
        .server
        .state
        .db()
        .run(|conn| -> Result<String, StoreError> {
            Ok(conn.query_row(
                "SELECT value FROM server_settings WHERE key = 'audit_retention_days'",
                [],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(stored, "0");
    // The change is audited.
    let rows = e.rows().await;
    assert!(rows.iter().any(|r| r.event == "settings.changed"
        && details(r)["changes"]["audit_retention_days"].is_object()));
}

#[tokio::test]
async fn the_nightly_run_prunes_what_the_setting_allows() {
    let e = env().await;
    seed(&e).await;
    let old = e.rows().await.len();
    assert!(old >= 3);

    // Forever: nothing is pruned.
    admin::set_settings(
        &e.server.state,
        &AuditActor::system(),
        halo_server::store::ServerSettings {
            audit_retention_days: None,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    e.server.clock.advance(40 * DAY);
    backup::nightly_run(&e.server.state).await;
    assert!(e.rows().await.iter().all(|r| r.event != "audit.pruned"));

    // 30 days: everything older than the cutoff goes, with a checkpoint.
    admin::set_settings(
        &e.server.state,
        &AuditActor::system(),
        halo_server::store::ServerSettings {
            audit_retention_days: Some(30),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    e.server.clock.advance(DAY);
    let now = e.server.state.now();
    backup::nightly_run(&e.server.state).await;
    let rows = e.rows().await;
    let cutoff = now - 30 * DAY;
    assert!(
        rows.iter()
            .all(|r| r.time >= cutoff || r.event == "audit.pruned"),
        "{rows:#?}"
    );
    let pruned = rows.iter().find(|r| r.event == "audit.pruned").unwrap();
    assert!(details(pruned)["count"].as_i64().unwrap() >= old as i64);
    assert!(rows.iter().any(|r| r.event == "backup.made"));
    assert!(matches!(
        e.server
            .state
            .db()
            .run(|conn| audit_store::verify(conn))
            .await
            .unwrap(),
        Verification::Intact { .. }
    ));
}

#[tokio::test]
async fn exports_stream_past_one_batch() {
    let mut e = env().await;
    e.server
        .state
        .db()
        .run(|conn| -> Result<(), StoreError> {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            for n in 0..2_500 {
                let event = AuditEvent::new(AuditActor::system(), audit::server::BACKUP_MADE)
                    .detail("n", n);
                audit_store::append(&tx, &event, T1)?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
        .unwrap();
    let total = e.rows().await.len();
    let page = e.browser.get("/admin/audit/export.csv").await;
    assert_eq!(
        page.body.matches("\r\n").count(),
        total + 2,
        "rows, its own audit.exported, header"
    );
    let page = e.browser.get("/admin/audit/export.jsonl").await;
    assert_eq!(
        page.body.lines().count(),
        total + 2,
        "rows plus both exports' audit.exported"
    );
}

#[tokio::test]
async fn csv_cells_that_look_like_formulas_are_defused() {
    let mut e = env().await;
    e.append(
        AuditEvent::new(
            AuditActor::admin(Uuid::new_v4(), "=HYPERLINK(\"x\")".into(), None),
            audit::admin::USER_CREATED,
        )
        .target_user(Uuid::new_v4(), "@evil"),
        T1,
    )
    .await;
    let page = e.browser.get("/admin/audit/export.csv?event=user.").await;
    let row = page.body.split("\r\n").nth(1).unwrap();
    assert!(row.contains(",\"'=HYPERLINK(\"\"x\"\")\","), "{row}");
    assert!(row.contains(",'@evil,"), "{row}");
}

#[tokio::test]
async fn a_bad_paging_position_is_reported() {
    let mut e = env().await;
    let page = e.browser.get("/admin/audit?before=abc").await;
    page.assert_status(200).assert_contains("event number");
    e.browser
        .get("/admin/audit/export.csv?before=abc")
        .await
        .assert_status(400);
}

#[tokio::test]
async fn audit_downloads_preserve_combined_filters() {
    let mut e = env().await;
    let user = Uuid::new_v4();
    for target in [user, Uuid::new_v4()] {
        e.append(
            AuditEvent::new(
                AuditActor::admin(Uuid::new_v4(), "root".into(), None),
                audit::admin::USER_CREATED,
            )
            .target_user(target, "Ada"),
            T1,
        )
        .await;
    }

    let query = format!("from=2023-11-14&to=2023-11-16&event=user.&user={user}");
    let page = e.browser.get(&format!("/admin/audit?{query}")).await;
    page.assert_status(200);
    assert_eq!(row_count(&page), 1);
    for extension in ["csv", "jsonl"] {
        let path = format!("/admin/audit/export.{extension}?{query}");
        page.assert_contains(&format!("href=\"{}\"", path.replace('&', "&#38;")));
        let download = e.browser.get(&path).await;
        download
            .assert_status(200)
            .assert_contains(&user.to_string());
        assert_eq!(download.body.matches("user.created").count(), 1);
    }
}
