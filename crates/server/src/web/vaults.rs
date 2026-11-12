//! Vaults: owner, short id, members, record count, size, last change and
//! whether admins can recover it; deleting one takes typing its short id. A
//! vault's page lists its members and removes them, and flags a vault no
//! Manager can manage any more.

use askama::Template;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Extension;
use serde::Deserialize;
use uuid::Uuid;

use super::flash::Flash;
use super::format::{short_id, size, when, when_opt};
use super::rules::RuleView;
use super::session::{AdminAuth, AdminPost, NoFields};
use super::{error_text, redirect_with, render, service_error_page, Flashes, Nav};
use crate::admin::{self, AdminError, MemberDetail, ScopeView, VaultDetail};
use crate::api::extract::ClientIp;
use crate::store::{VaultRecovery, VaultStats};
use crate::AppState;
use halo_server_api::Role;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VaultRow {
    pub id: Uuid,
    pub owner: Option<String>,
    pub short_id: String,
    pub members: u32,
    pub records: u64,
    pub size: String,
    pub last_change: String,
    /// "On", "Off" or "Not set".
    pub recoverable: &'static str,
}

/// The "Recoverable" column (spec §7.4).
fn recoverable_label(recovery: VaultRecovery) -> &'static str {
    match recovery {
        VaultRecovery::On => "On",
        VaultRecovery::Off => "Off",
        VaultRecovery::Never => "Not set",
    }
}

impl VaultRow {
    fn new(stats: &VaultStats) -> VaultRow {
        VaultRow {
            id: stats.id,
            owner: stats.owner_username.clone(),
            short_id: short_id(stats.id),
            members: stats.member_count,
            records: stats.record_count,
            size: size(stats.size_bytes),
            last_change: when_opt(stats.last_change, "never"),
            recoverable: recoverable_label(stats.recovery),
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
    ClientIp(ip): ClientIp,
    AdminPost { auth, form }: AdminPost<DeleteVault>,
) -> Response {
    let flash = match Uuid::parse_str(&id) {
        Err(_) => Flash::error(error_text(&AdminError::NoSuchVault)),
        Ok(id) => {
            let short = short_id(id);
            if form.confirm.trim().to_ascii_lowercase() != short {
                Flash::error(format!("Type the vault's id, {short}, to delete it."))
            } else {
                match admin::delete_vault(&state, &auth.actor(ip), id).await {
                    Ok(()) => Flash::notice(format!("Deleted vault {short}.")),
                    Err(err) => Flash::error(error_text(&err)),
                }
            }
        }
    };
    redirect_with(&state, &flashes, &auth, "/admin/vaults", flash)
}

/// A role as the pages name it.
pub(super) fn role_label(role: Role) -> &'static str {
    match role {
        Role::Viewer => "Viewer",
        Role::Editor => "Editor",
        Role::Manager => "Manager",
    }
}

/// A member as the vault page shows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MemberView {
    pub user_id: Uuid,
    pub username: String,
    pub role: &'static str,
    pub scope: String,
    pub added: String,
    pub admin_removed: bool,
    /// The group names a rule-managed member comes in through, "A, B"; empty for a manual one.
    pub via: String,
}

impl MemberView {
    fn new(member: &MemberDetail, credentials: usize) -> MemberView {
        MemberView {
            user_id: member.user_id,
            username: member
                .username
                .clone()
                .unwrap_or_else(|| "(deleted user)".to_string()),
            role: role_label(member.role),
            scope: match member.scope {
                ScopeView::All => "All".to_string(),
                ScopeView::None => "None".to_string(),
                ScopeView::Selected { covered } => {
                    format!("{covered} of {credentials} credentials")
                }
            },
            added: when(member.added_at),
            admin_removed: member.admin_removed,
            via: member.via_groups.join(", "),
        }
    }
}

#[derive(Template)]
#[template(path = "vault.html")]
pub(crate) struct VaultPage {
    pub nav: Nav,
    pub id: Uuid,
    pub short_id: String,
    pub owner: Option<String>,
    pub created: String,
    /// "Key rotation pending since" this time.
    pub rotation_due: Option<String>,
    pub log_entries: u64,
    pub members: Vec<MemberView>,
    pub rules: Vec<RuleView>,
    /// "On", "Off" or "Not set".
    pub recoverable: &'static str,
    /// Shows "No Manager can manage this vault".
    pub no_manager: bool,
}

impl VaultPage {
    fn new(nav: Nav, vault: &VaultDetail) -> VaultPage {
        VaultPage {
            nav,
            id: vault.id,
            short_id: short_id(vault.id),
            owner: vault.owner_username.clone(),
            created: when(vault.created_at),
            rotation_due: vault.rotation_due.map(when),
            log_entries: vault.log_entries,
            members: vault
                .members
                .iter()
                .map(|m| MemberView::new(m, vault.credentials))
                .collect(),
            rules: vault.rules.iter().map(RuleView::new).collect(),
            recoverable: recoverable_label(vault.recovery),
            no_manager: vault.no_manager,
        }
    }
}

/// `GET /admin/vaults/{id}`: the vault's members and key-rotation state.
pub async fn detail(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    Path(id): Path<String>,
    auth: AdminAuth,
) -> Response {
    let (nav, _) = Nav::with_flash(&state, &flashes, &auth, "vaults");
    let Ok(id) = Uuid::parse_str(&id) else {
        return service_error_page(&AdminError::NoSuchVault);
    };
    match admin::vault_detail(&state, id).await {
        Ok(vault) => render(StatusCode::OK, &VaultPage::new(nav, &vault)),
        Err(err) => service_error_page(&err),
    }
}

/// `POST /admin/vaults/{id}/members/{user}/remove`: cuts the member off at
/// once and makes a key rotation due; then back to the vault's page.
pub async fn remove_member(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    Path((id, user)): Path<(String, String)>,
    ClientIp(ip): ClientIp,
    AdminPost { auth, .. }: AdminPost<NoFields>,
) -> Response {
    let (Ok(vault), Ok(user_id)) = (Uuid::parse_str(&id), Uuid::parse_str(&user)) else {
        let flash = Flash::error(error_text(&AdminError::NoSuchVault));
        return redirect_with(&state, &flashes, &auth, "/admin/vaults", flash);
    };
    let name = admin::vault_detail(&state, vault)
        .await
        .ok()
        .and_then(|v| v.members.into_iter().find(|m| m.user_id == user_id))
        .and_then(|m| m.username);
    let flash = match admin::remove_member(&state, &auth.actor(ip), vault, user_id).await {
        Ok(()) => Flash::notice(format!(
            "Removed {} from vault {}. A key rotation is now due.",
            name.unwrap_or_default(),
            short_id(vault)
        )),
        Err(err) => Flash::error(error_text(&err)),
    };
    let to = match admin::vault_detail(&state, vault).await {
        Ok(_) => format!("/admin/vaults/{vault}"),
        Err(_) => "/admin/vaults".to_string(),
    };
    redirect_with(&state, &flashes, &auth, &to, flash)
}
