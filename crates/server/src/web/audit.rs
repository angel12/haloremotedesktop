//! The Audit page: filters, paging, Verify chain and the CSV / JSON Lines
//! exports (spec §6.4, §6.6, §7.4).

use askama::Template;
use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Extension;
use chrono::{DateTime, NaiveDate};
use serde::Deserialize;
use serde_json::{Map, Value};
use uuid::Uuid;

use super::flash::Flash;
use super::format::{short_id, when};
use super::session::{AdminAuth, AdminPost, NoFields};
use super::{error_text, message_page, redirect_with, render, service_error_page, Flashes, Nav};
use crate::admin::{self, AdminError};
use crate::api::extract::ClientIp;
use crate::audit::{self, AuditEvent};
use crate::store::audit::{self as store, AuditFilter, AuditRow, Verification};
use crate::{AppState, StoreError};

/// Rows per page.
pub const PAGE_ROWS: u32 = 100;

/// Rows an export reads and sends at a time.
pub const EXPORT_BATCH: usize = 1_000;

/// Chunks the export queue holds before the reader waits for the client.
const EXPORT_QUEUE: usize = 4;

/// The event groups the filter offers, as name prefixes.
pub const EVENT_GROUPS: [&str; 15] = [
    "signin.",
    "admin.",
    "user.",
    "device.",
    "member.",
    "rule.",
    "rotation.",
    "vault.",
    "recovery.",
    "ldap.",
    "settings.",
    "server.",
    "audit.",
    "backup.",
    "pending_grant.",
];

/// The CSV columns, in order (the tailer's keys, `details` as stored).
const COLUMNS: [&str; 16] = [
    "seq",
    "time",
    "time_utc",
    "actor_kind",
    "actor_id",
    "actor_name",
    "ip",
    "device_id",
    "event",
    "target_kind",
    "target_id",
    "target_name",
    "vault_id",
    "details",
    "prev_hash",
    "hash",
];

/// The filters as typed in the URL; empty means unset.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AuditQuery {
    from: String,
    to: String,
    event: String,
    user: String,
    vault: String,
    before: String,
}

/// [`AuditQuery`] checked: the usable filters, as the store wants them and as
/// text for the form and the links, plus a sentence for what was ignored.
#[derive(Debug, Default)]
struct Parsed {
    filter: AuditFilter,
    from: String,
    to: String,
    event: String,
    user: String,
    vault: String,
    before: Option<i64>,
    problems: Vec<&'static str>,
}

fn date(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
}

fn midnight(day: NaiveDate) -> Option<i64> {
    day.and_hms_opt(0, 0, 0).map(|t| t.and_utc().timestamp())
}

impl AuditQuery {
    fn parse(&self) -> Parsed {
        let mut parsed = Parsed::default();
        let (from, to) = (self.from.trim(), self.to.trim());
        if !from.is_empty() {
            match date(from).and_then(midnight) {
                Some(start) => {
                    parsed.filter.from = Some(start);
                    parsed.from = from.to_string();
                }
                None => parsed
                    .problems
                    .push("The from date must look like YYYY-MM-DD."),
            }
        }
        if !to.is_empty() {
            // The whole of the day is included.
            match date(to).and_then(|d| d.succ_opt()).and_then(midnight) {
                Some(end) => {
                    parsed.filter.to = Some(end);
                    parsed.to = to.to_string();
                }
                None => parsed
                    .problems
                    .push("The to date must look like YYYY-MM-DD."),
            }
        }
        let event = self.event.trim();
        if !event.is_empty() {
            if EVENT_GROUPS.contains(&event) {
                parsed.filter.event_prefix = Some(event.to_string());
                parsed.event = event.to_string();
            } else {
                parsed
                    .problems
                    .push("That event group is not one of the list.");
            }
        }
        let user = self.user.trim();
        if !user.is_empty() {
            match Uuid::parse_str(user) {
                Ok(id) => {
                    parsed.filter.user = Some(id);
                    parsed.user = id.hyphenated().to_string();
                }
                Err(_) => parsed
                    .problems
                    .push("The user filter is not a valid user id."),
            }
        }
        let vault = self.vault.trim();
        if !vault.is_empty() {
            match Uuid::parse_str(vault) {
                Ok(id) => {
                    parsed.filter.vault = Some(id);
                    parsed.vault = id.hyphenated().to_string();
                }
                Err(_) => parsed
                    .problems
                    .push("The vault filter is not a valid vault id."),
            }
        }
        let before = self.before.trim();
        if !before.is_empty() {
            match before.parse() {
                Ok(seq) => parsed.before = Some(seq),
                Err(_) => parsed
                    .problems
                    .push("The paging position must be an event number."),
            }
        }
        parsed
    }
}

#[cfg(test)]
pub(super) fn snapshot_export_query(from: &str, to: &str, event: &str, user: Uuid) -> String {
    AuditQuery {
        from: from.into(),
        to: to.into(),
        event: event.into(),
        user: user.to_string(),
        ..AuditQuery::default()
    }
    .parse()
    .query_string(None)
}

impl Parsed {
    /// The set filters as URL query pairs.
    fn pairs(&self) -> Vec<(&'static str, &str)> {
        [
            ("from", self.from.as_str()),
            ("to", self.to.as_str()),
            ("event", self.event.as_str()),
            ("user", self.user.as_str()),
            ("vault", self.vault.as_str()),
        ]
        .into_iter()
        .filter(|(_, value)| !value.is_empty())
        .collect()
    }

    /// `?from=…&…` for a link that keeps the filters (empty when none).
    fn query_string(&self, before: Option<i64>) -> String {
        let mut pairs = self.pairs();
        let before = before.map(|b| b.to_string());
        if let Some(before) = &before {
            pairs.push(("before", before));
        }
        match serde_urlencoded::to_string(&pairs) {
            Ok(text) if !text.is_empty() => format!("?{text}"),
            _ => String::new(),
        }
    }

    /// The filters as the `filters` detail of `audit.exported`.
    fn details(&self) -> Map<String, Value> {
        self.pairs()
            .into_iter()
            .map(|(key, value)| (key.to_string(), Value::String(value.to_string())))
            .collect()
    }

    /// What was ignored, as one sentence for the page.
    fn problem_text(&self) -> Option<String> {
        (!self.problems.is_empty()).then(|| self.problems.join(" "))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GroupOption {
    pub value: &'static str,
    pub selected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EventRow {
    pub seq: i64,
    pub time: String,
    pub event: String,
    pub actor: String,
    pub target: String,
    /// The vault's short id, or empty.
    pub vault: String,
    pub ip: String,
    /// The details object, pretty-printed.
    pub details: String,
    pub hash: String,
}

fn kind_and_name(kind: Option<&str>, name: Option<&str>) -> String {
    match (kind, name) {
        (Some(kind), Some(name)) => format!("{kind} {name}"),
        (Some(kind), None) => kind.to_string(),
        (None, Some(name)) => name.to_string(),
        (None, None) => "–".to_string(),
    }
}

impl EventRow {
    fn new(row: &AuditRow) -> EventRow {
        let details = serde_json::from_str::<Value>(&row.details)
            .and_then(|value| serde_json::to_string_pretty(&value))
            .unwrap_or_else(|_| row.details.clone());
        EventRow {
            seq: row.seq,
            time: when(row.time),
            event: row.event.clone(),
            actor: kind_and_name(Some(&row.actor_kind), row.actor_name.as_deref()),
            target: kind_and_name(row.target_kind.as_deref(), row.target_name.as_deref()),
            vault: row.vault_id.map(short_id).unwrap_or_default(),
            ip: row.ip.clone().unwrap_or_default(),
            details,
            hash: store::hex(&row.hash),
        }
    }
}

#[derive(Template)]
#[template(path = "audit.html")]
pub(crate) struct AuditPage {
    pub nav: Nav,
    pub from: String,
    pub to: String,
    pub groups: Vec<GroupOption>,
    pub user: String,
    pub vault: String,
    pub rows: Vec<EventRow>,
    /// The query string of the "Older" link, when older events remain.
    pub older: Option<String>,
    /// `?…` carrying the filters (or empty), for the download links.
    pub export_query: String,
}

/// `GET /admin/audit`.
pub async fn page(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    auth: AdminAuth,
    Query(query): Query<AuditQuery>,
) -> Response {
    let (mut nav, _) = Nav::with_flash(&state, &flashes, &auth, "audit");
    let parsed = query.parse();
    if let Some(text) = parsed.problem_text() {
        nav.error.get_or_insert(text);
    }
    let (filter, before) = (parsed.filter.clone(), parsed.before);
    let found = state
        .db()
        .run(move |conn| store::query(conn, &filter, before, PAGE_ROWS + 1))
        .await;
    let mut rows = match found {
        Ok(rows) => rows,
        Err(err) => return service_error_page(&AdminError::Store(err)),
    };
    let more = rows.len() > PAGE_ROWS as usize;
    rows.truncate(PAGE_ROWS as usize);
    let older = match (more, rows.last()) {
        (true, Some(last)) => Some(parsed.query_string(Some(last.seq))),
        _ => None,
    };
    render(
        StatusCode::OK,
        &AuditPage {
            nav,
            from: parsed.from.clone(),
            to: parsed.to.clone(),
            groups: EVENT_GROUPS
                .iter()
                .map(|group| GroupOption {
                    value: group,
                    selected: *group == parsed.event,
                })
                .collect(),
            user: parsed.user.clone(),
            vault: parsed.vault.clone(),
            rows: rows.iter().map(EventRow::new).collect(),
            older,
            export_query: parsed.query_string(None),
        },
    )
}

/// `POST /admin/audit/verify`: recomputes the chain and flashes the result
/// (and writes `audit.verified`).
pub async fn verify(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    ClientIp(ip): ClientIp,
    AdminPost { auth, .. }: AdminPost<NoFields>,
) -> Response {
    let flash = match admin::verify_audit(&state, &auth.actor(ip)).await {
        Ok(Verification::Intact { events }) => {
            Flash::notice(format!("{events} events, chain intact"))
        }
        Ok(Verification::Empty) => Flash::notice("The audit log has no events yet."),
        Ok(Verification::Broken { seq }) => Flash::error(format!("Chain broken at event {seq}")),
        Err(err) => Flash::error(error_text(&err)),
    };
    redirect_with(&state, &flashes, &auth, "/admin/audit", flash)
}

/// The export formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Csv,
    JsonLines,
}

impl Format {
    fn name(self) -> &'static str {
        match self {
            Format::Csv => "csv",
            Format::JsonLines => "jsonl",
        }
    }

    fn content_type(self) -> &'static str {
        match self {
            Format::Csv => "text/csv; charset=utf-8",
            Format::JsonLines => "application/x-ndjson",
        }
    }
}

/// `GET /admin/audit/export.csv`.
pub async fn export_csv(
    state: State<AppState>,
    ip: ClientIp,
    auth: AdminAuth,
    query: Query<AuditQuery>,
) -> Response {
    export(state, ip, auth, query, Format::Csv).await
}

/// `GET /admin/audit/export.jsonl`.
pub async fn export_jsonl(
    state: State<AppState>,
    ip: ClientIp,
    auth: AdminAuth,
    query: Query<AuditQuery>,
) -> Response {
    export(state, ip, auth, query, Format::JsonLines).await
}

/// Writes `audit.exported`, then streams every matching row oldest first.
async fn export(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    auth: AdminAuth,
    Query(query): Query<AuditQuery>,
    format: Format,
) -> Response {
    let parsed = query.parse();
    if let Some(text) = parsed.problem_text() {
        return message_page(
            StatusCode::BAD_REQUEST,
            "Export",
            &text,
            Some(("/admin/audit", "Back to the audit log")),
        );
    }
    let event = AuditEvent::new(auth.actor(ip), audit::admin::AUDIT_EXPORTED)
        .detail("format", format.name())
        .detail("filters", parsed.details());
    if let Err(err) = audit::record(&state, event).await {
        return service_error_page(&AdminError::Store(err));
    }
    let day = DateTime::from_timestamp(state.now(), 0)
        .map(|t| t.format("%Y-%m-%d").to_string())
        .unwrap_or_default();
    let disposition = format!(
        "attachment; filename=\"halo-audit-{day}.{}\"",
        format.name()
    );
    let (sender, receiver) = tokio::sync::mpsc::channel(EXPORT_QUEUE);
    let (db, filter) = (state.db().clone(), parsed.filter);
    tokio::task::spawn_blocking(move || {
        let sent = db.run_blocking(|conn| stream_rows(conn, &filter, format, &sender));
        if let Err(err) = sent {
            tracing::warn!("audit export stopped: {err}");
            // Tell the client the body is incomplete rather than ending it cleanly.
            let _ = sender.blocking_send(Err(std::io::Error::other("audit export failed")));
        }
    });
    let body = Body::from_stream(futures_util::stream::unfold(
        receiver,
        |mut receiver| async { receiver.recv().await.map(|chunk| (chunk, receiver)) },
    ));
    (
        [
            (header::CONTENT_TYPE, format.content_type().to_string()),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        body,
    )
        .into_response()
}

/// A chunk of the export body, or the error that cut it short.
type Chunk = Result<Vec<u8>, std::io::Error>;

/// Reads the rows (oldest first) and sends them [`EXPORT_BATCH`] at a time.
/// A closed channel (the client went away) stops the read.
fn stream_rows(
    conn: &rusqlite::Connection,
    filter: &AuditFilter,
    format: Format,
    sender: &tokio::sync::mpsc::Sender<Chunk>,
) -> Result<(), StoreError> {
    let gone = || StoreError::Worker("the client closed the download".into());
    let mut batch: Vec<u8> = Vec::new();
    if format == Format::Csv {
        batch.extend_from_slice(COLUMNS.join(",").as_bytes());
        batch.extend_from_slice(b"\r\n");
    }
    let mut in_batch = 0;
    store::for_each(conn, filter, |row| {
        match format {
            Format::Csv => csv_line(row, &mut batch),
            Format::JsonLines => {
                batch.extend_from_slice(audit::row_json(row).to_string().as_bytes());
                batch.push(b'\n');
            }
        }
        in_batch += 1;
        if in_batch == EXPORT_BATCH {
            in_batch = 0;
            sender
                .blocking_send(Ok(std::mem::take(&mut batch)))
                .map_err(|_| gone())?;
        }
        Ok(())
    })?;
    if !batch.is_empty() {
        sender.blocking_send(Ok(batch)).map_err(|_| gone())?;
    }
    Ok(())
}

/// One CSV record (CRLF-terminated) for `row`.
fn csv_line(row: &AuditRow, out: &mut Vec<u8>) {
    let json = audit::row_json(row);
    for (i, column) in COLUMNS.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        let field = match (*column, json.get(*column)) {
            // The details exactly as stored.
            ("details", _) => row.details.clone(),
            (_, Some(Value::String(text))) => text.clone(),
            (_, Some(Value::Null)) | (_, None) => String::new(),
            (_, Some(other)) => other.to_string(),
        };
        csv_field(&field, out);
    }
    out.extend_from_slice(b"\r\n");
}

/// Appends `field`, quoted (with `"` doubled) when it holds `"`, `,`, CR or
/// LF (RFC 4180).
fn csv_field(field: &str, out: &mut Vec<u8>) {
    // A spreadsheet runs a cell that starts like a formula: defuse it.
    let guarded;
    let field = if field.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        guarded = format!("'{field}");
        guarded.as_str()
    } else {
        field
    };
    if field.contains(['"', ',', '\r', '\n']) {
        out.push(b'"');
        out.extend_from_slice(field.replace('"', "\"\"").as_bytes());
        out.push(b'"');
    } else {
        out.extend_from_slice(field.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(text: &str) -> String {
        let mut out = Vec::new();
        csv_field(text, &mut out);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn csv_fields_are_quoted_when_needed() {
        assert_eq!(field("plain"), "plain");
        assert_eq!(field(""), "");
        assert_eq!(field("a,b"), "\"a,b\"");
        assert_eq!(field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(field("two\nlines"), "\"two\nlines\"");
        assert_eq!(field("cr\rhere"), "\"cr\rhere\"");
        assert_eq!(field("=1+1"), "'=1+1");
        assert_eq!(field("@SUM(A1)"), "'@SUM(A1)");
        assert_eq!(field("+1,2"), "\"'+1,2\"");
        assert_eq!(field("-5"), "'-5");
        assert_eq!(field("\tx"), "'\tx");
        assert_eq!(field("\rx"), "\"'\rx\"");
    }

    #[test]
    fn filters_parse_and_ignore_what_is_wrong() {
        let query = AuditQuery {
            from: "2023-11-14".into(),
            to: "2023-11-14".into(),
            event: "user.".into(),
            user: "nope".into(),
            before: "12".into(),
            ..AuditQuery::default()
        };
        let parsed = query.parse();
        assert_eq!(parsed.filter.from, Some(1_699_920_000));
        assert_eq!(parsed.filter.to, Some(1_700_006_400));
        assert_eq!(parsed.filter.event_prefix.as_deref(), Some("user."));
        assert_eq!(parsed.filter.user, None);
        assert_eq!(parsed.before, Some(12));
        assert_eq!(
            parsed.query_string(Some(5)),
            "?from=2023-11-14&to=2023-11-14&event=user.&before=5"
        );
        assert_eq!(
            parsed.problem_text().as_deref(),
            Some("The user filter is not a valid user id.")
        );
        assert_eq!(AuditQuery::default().parse().query_string(None), "");
    }
}
