//! Server settings ▸ Recovery (spec §7.4): the server's recovery key, its
//! holders, and what needs attention. Read-only: Recovery admins are made
//! on the user page, and the key itself is managed in the Halo app.

use askama::Template;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::Extension;
use uuid::Uuid;

use super::format::when;
use super::session::AdminAuth;
use super::{render, service_error_page, Flashes, Nav};
use crate::admin::{self, RecoveryStatus};
use crate::store::recovery::HolderState;
use crate::AppState;

/// The current key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeyView {
    pub fingerprint: String,
    pub creator: String,
    pub created: String,
}

/// A Recovery admin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HolderView {
    pub id: Uuid,
    pub username: String,
    /// "Confirmed" or "Waiting for a holder to share the key".
    pub state: &'static str,
}

#[derive(Template)]
#[template(path = "recovery.html")]
pub(crate) struct RecoveryPage {
    pub nav: Nav,
    pub key: Option<KeyView>,
    pub holders: Vec<HolderView>,
    pub consider_replacing: bool,
    /// A key exists and no confirmed holder is left.
    pub only_break_glass: bool,
    /// "2 vaults still use", or empty when none do.
    pub previous_key_vaults: String,
}

impl RecoveryPage {
    pub(crate) fn new(nav: Nav, status: RecoveryStatus) -> RecoveryPage {
        let confirmed = status
            .holders
            .iter()
            .any(|h| h.state == HolderState::Confirmed);
        RecoveryPage {
            nav,
            only_break_glass: status.key.is_some() && !confirmed,
            key: status.key.map(|key| KeyView {
                fingerprint: key.fingerprint,
                creator: key
                    .created_by
                    .unwrap_or_else(|| "a deleted user".to_string()),
                created: when(key.created_at),
            }),
            holders: status
                .holders
                .into_iter()
                .map(|h| HolderView {
                    id: h.user_id,
                    username: h.username,
                    state: match h.state {
                        HolderState::Confirmed => "Confirmed",
                        HolderState::Waiting => "Waiting for a holder to share the key",
                    },
                })
                .collect(),
            consider_replacing: status.consider_replacing,
            previous_key_vaults: match status.previous_key_vaults {
                0 => String::new(),
                1 => "1 vault still uses".to_string(),
                n => format!("{n} vaults still use"),
            },
        }
    }
}

/// `GET /admin/settings/recovery`.
pub async fn page(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    auth: AdminAuth,
) -> Response {
    let (nav, _) = Nav::with_flash(&state, &flashes, &auth, "settings");
    match admin::recovery_status(&state).await {
        Ok(status) => render(StatusCode::OK, &RecoveryPage::new(nav, status)),
        Err(err) => service_error_page(&err),
    }
}
