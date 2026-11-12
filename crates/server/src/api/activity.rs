//! `GET /me/activity`: the caller's own audit events (spec §6.2, §7.3).

use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::Json;
use halo_server_api::{ActivityEvent, ActivityPage};
use serde::Deserialize;
use serde_json::Value;

use super::extract::Authed;
use super::Failure;
use crate::store::{self, audit::AuditRow};
use crate::{AppState, StoreError};

/// Events shown per page.
const PAGE: u32 = 50;

/// How far back the activity reaches.
const WINDOW_SECS: i64 = 90 * 86_400;

/// `?before=<seq>`: the page below the last `seq` seen.
#[derive(Debug, Deserialize)]
pub struct ActivityQuery {
    before: Option<i64>,
}

/// A short English sentence for an event, from its name and details. Never
/// built from free-form fields other than the sign-in `reason`, which the
/// server writes from a fixed set. Unknown names are shown as they are.
fn summary(event: &str, details: &Value) -> String {
    let text = match event {
        "signin.ok" => "Signed in",
        "signin.failed" => {
            return match details.get("reason").and_then(Value::as_str) {
                Some(reason) => format!("Sign-in failed: {}", reason.replace('_', " ")),
                None => "Sign-in failed".to_string(),
            };
        }
        "signin.throttled" => "Sign-in blocked after too many attempts",
        "totp.enrolled" => "Authenticator set up",
        "signout" => "Signed out",
        "device.revoked" => {
            return if details.get("by").and_then(Value::as_str) == Some("admin") {
                "Device revoked by an administrator".to_string()
            } else {
                "Device revoked".to_string()
            };
        }
        "device.idle_expired" => "Device signed out after being idle",
        "refresh.reuse" => "A sign-in was reused; the device was signed out",
        "password.changed" => "Password changed",
        "passphrase.changed" => "Halo passphrase changed",
        "recovery_key.changed" => "New Recovery Key",
        "keypair.created" => "Halo keys created",
        "user.keys_reset" => "Halo keys reset by an administrator",
        "user.totp_reset" => "Authenticator reset by an administrator",
        "user.devices_signed_out" => "All devices signed out by an administrator",
        "user.disabled" => "Account disabled",
        "user.enabled" => "Account enabled",
        "recovery.request_created" => "Recovery requested",
        "recovery.request_cancelled" => "Recovery request cancelled",
        "recovery.request_approved" => "Recovery approved",
        "recovery.request_denied" => "Recovery denied",
        "member.added" => "Added to a vault",
        "member.removed" | "member.removed_by_admin" => "Removed from a vault",
        "member.left" => "Left a vault",
        "member.recovered" => "Vault access recovered",
        other => other,
    };
    text.to_string()
}

/// The device a row is about, for the caller `user`: their own device when
/// they acted (never another user's device id), else the device an
/// administrator or a password change revoked, named in the details or the
/// target.
fn device_name(
    conn: &rusqlite::Connection,
    row: &AuditRow,
    details: &Value,
    user: uuid::Uuid,
) -> Result<Option<String>, StoreError> {
    if row.actor_id == Some(user) {
        if let Some(id) = row.device_id {
            if let Some(device) = store::get_device(conn, id)? {
                return Ok(Some(device.name));
            }
        }
    }
    if let Some(name) = details.get("device_name").and_then(Value::as_str) {
        return Ok(Some(name.to_string()));
    }
    if let Some(id) = details
        .get("device_id")
        .and_then(Value::as_str)
        .and_then(|id| id.parse().ok())
    {
        if let Some(device) = store::get_device(conn, id)? {
            if device.user_id == user {
                return Ok(Some(device.name));
            }
        }
    }
    Ok(
        match (row.target_kind.as_deref(), row.actor_id == Some(user)) {
            (Some("device"), true) => row.target_name.clone(),
            _ => None,
        },
    )
}

/// `GET /me/activity?before=<seq>`: the caller's events (as actor or
/// target) from the last 90 days, 50 per page, newest first. The address is
/// shown only for the caller's own actions, so a user never sees an
/// administrator's.
pub async fn activity(
    State(state): State<AppState>,
    auth: Authed,
    query: Result<Query<ActivityQuery>, QueryRejection>,
) -> Result<Json<ActivityPage>, Failure> {
    let Query(query) = query.map_err(|e| Failure::bad_request(e.body_text()))?;
    let since = state.now() - WINDOW_SECS;
    let user = auth.user_id;
    let page = state
        .db()
        .run(move |conn| -> Result<ActivityPage, StoreError> {
            let mut rows = store::audit::activity(conn, user, since, query.before, PAGE + 1)?;
            let more = rows.len() > PAGE as usize;
            rows.truncate(PAGE as usize);
            let mut events = Vec::with_capacity(rows.len());
            for row in &rows {
                let details = serde_json::from_str(&row.details).unwrap_or(Value::Null);
                events.push(ActivityEvent {
                    seq: u64::try_from(row.seq).unwrap_or(0),
                    time: row.time,
                    event: row.event.clone(),
                    device_name: device_name(conn, row, &details, user)?,
                    ip: if row.actor_id == Some(user) {
                        row.ip.clone()
                    } else {
                        None
                    },
                    summary: summary(&row.event, &details),
                });
            }
            Ok(ActivityPage { events, more })
        })
        .await?;
    Ok(Json(page))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries() {
        let none = Value::Null;
        assert_eq!(summary("signin.ok", &none), "Signed in");
        assert_eq!(
            summary(
                "signin.failed",
                &serde_json::json!({"reason": "wrong_password"})
            ),
            "Sign-in failed: wrong password"
        );
        assert_eq!(summary("signin.failed", &none), "Sign-in failed");
        assert_eq!(
            summary("device.revoked", &serde_json::json!({"by": "admin"})),
            "Device revoked by an administrator"
        );
        assert_eq!(summary("device.revoked", &none), "Device revoked");
        assert_eq!(
            summary("passphrase.changed", &none),
            "Halo passphrase changed"
        );
        assert_eq!(summary("recovery_key.changed", &none), "New Recovery Key");
        assert_eq!(
            summary("recovery.request_created", &none),
            "Recovery requested"
        );
        assert_eq!(
            summary("recovery.request_approved", &none),
            "Recovery approved"
        );
        assert_eq!(summary("member.added", &none), "Added to a vault");
        assert_eq!(summary("brand.new", &none), "brand.new");
    }
}
