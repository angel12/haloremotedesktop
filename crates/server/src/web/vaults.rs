//! Vaults: owner, short id, record count, size and last change; deleting one
//! takes typing its short id.

use askama::Template;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Extension;
use serde::Deserialize;
use uuid::Uuid;

use super::flash::Flash;
use super::format::{short_id, size, when_opt};
use super::session::{AdminAuth, AdminPost};
use super::{error_text, redirect_with, render, service_error_page, Flashes, Nav};
use crate::admin::{self, AdminError};
use crate::store::VaultStats;
use crate::AppState;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VaultRow {
    pub id: Uuid,
    pub owner: Option<String>,
    pub short_id: String,
    pub records: u64,
    pub size: String,
    pub last_change: String,
}

impl VaultRow {
    fn new(stats: &VaultStats) -> VaultRow {
        VaultRow {
            id: stats.id,
            owner: stats.owner_username.clone(),
            short_id: short_id(stats.id),
            records: stats.record_count,
            size: size(stats.size_bytes),
            last_change: when_opt(stats.last_change, "never"),
        }
    }
}

#[derive(Template)]
#[template(path = "vaults.html")]
pub(crate) struct VaultsPage {
    pub nav: Nav,
    pub rows: Vec<VaultRow>,
}

/// `GET /admin/vaults`, with the session's flash.
pub async fn list(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    auth: AdminAuth,
) -> Response {
    let (nav, _) = Nav::with_flash(&state, &flashes, &auth, "vaults");
    match admin::list_vaults(&state).await {
        Ok(vaults) => render(
            StatusCode::OK,
            &VaultsPage {
                nav,
                rows: vaults.iter().map(VaultRow::new).collect(),
            },
        ),
        Err(err) => service_error_page(&err),
    }
}

#[derive(Deserialize)]
pub struct DeleteVault {
    #[serde(default)]
    confirm: String,
}

/// `POST /admin/vaults/{id}/delete`: `confirm` must be the short id; then
/// back to the Vaults page.
pub async fn delete(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    Path(id): Path<String>,
    AdminPost { auth, form }: AdminPost<DeleteVault>,
) -> Response {
    let flash = match Uuid::parse_str(&id) {
        Err(_) => Flash::error(error_text(&AdminError::NoSuchVault)),
        Ok(id) => {
            let short = short_id(id);
            if form.confirm.trim().to_ascii_lowercase() != short {
                Flash::error(format!("Type the vault's id, {short}, to delete it."))
            } else {
                match admin::delete_vault(&state, id).await {
                    Ok(()) => Flash::notice(format!("Deleted vault {short}.")),
                    Err(err) => Flash::error(error_text(&err)),
                }
            }
        }
    };
    redirect_with(&state, &flashes, &auth, "/admin/vaults", flash)
}
