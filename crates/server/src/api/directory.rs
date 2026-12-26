//! `GET /directory/groups`, `GET /vaults/{v}/rules` and
//! `GET /vaults/{v}/pending-grants` (spec §5, §5.7): the data a Manager's app
//! needs to edit group rules and fulfil pending grants.

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::Json;
use halo_server_api as api;
use halo_server_api::ErrorCode;
use uuid::Uuid;

use super::auth::DIRECTORY_RETRY_SECS;
use super::extract::Authed;
use super::members::{forbidden, scope_from_log};
use super::vaults::{no_vault, vault_id};
use super::Failure;
use crate::store;
use crate::{AppState, StoreError};

/// Most groups `GET /directory/groups` returns.
pub const MAX_GROUPS: usize = 50;

/// `GET /directory/groups?q=`: directory groups whose name starts with `q`
/// (empty lists the first ones), at most [`MAX_GROUPS`]. Only a Manager of at
/// least one vault may search (403 `forbidden`); 404 `no_directory` without a
/// directory, 503 `directory_unavailable` when it can't answer.
pub async fn groups(
    State(state): State<AppState>,
    auth: Authed,
    query: Result<Query<api::GroupsQuery>, QueryRejection>,
) -> Result<Json<api::GroupsResponse>, Failure> {
    let Query(query) = query.map_err(|e| Failure::bad_request(e.body_text()))?;
    let user = auth.user_id;
    let manager = state
        .db()
        .run(move |conn| store::is_manager_anywhere(conn, user))
        .await?;
    if !manager {
        return Err(forbidden(
            "only a vault manager can search directory groups",
        ));
    }
    let unavailable = || {
        Failure::retry_after(
            ErrorCode::DirectoryUnavailable,
            "can't reach the directory; try again later",
            DIRECTORY_RETRY_SECS,
        )
    };
    let Some(directory) = state.directory() else {
        let settings = state
            .db()
            .run(|conn| store::get_ldap_settings(conn))
            .await?;
        if settings.is_some_and(|settings| settings.enabled) {
            return Err(unavailable());
        }
        return Err(Failure::new(
            ErrorCode::NoDirectory,
            "no directory is configured",
        ));
    };
    let found = directory
        .search_groups(query.q.trim(), MAX_GROUPS)
        .await
        .map_err(|err| {
            tracing::warn!("directory group search failed: {err}");
            unavailable()
        })?;
    Ok(Json(api::GroupsResponse {
        groups: found
            .into_iter()
            .map(|g| api::GroupOut {
                dn: g.dn,
                name: g.name,
            })
            .collect(),
    }))
}

/// `GET /vaults/{v}/rules`: the vault's rules for any member, with the number
/// of enabled directory users in each group. A rule an administrator deleted
/// shows `admin_removed: true` until a Manager's app signs its `rule_remove`.
pub async fn rules(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
) -> Result<Json<api::RulesResponse>, Failure> {
    let id = vault_id(&raw)?;
    let response = state
        .db()
        .run(move |conn| -> Result<api::RulesResponse, Failure> {
            let tx = conn.transaction().map_err(StoreError::from)?;
            if store::grant_for(&tx, id, auth.user_id)?.is_none() {
                return Err(no_vault());
            }
            let mut rules = Vec::new();
            for rule in store::vault_rules(&tx, id)? {
                rules.push(api::RuleOut {
                    rule_id: rule.rule_id,
                    matching_users: store::count_active_users_in_group(&tx, &rule.group_dn)?,
                    group_dn: rule.group_dn,
                    group_name: rule.group_name,
                    role: store::role_from_log(rule.role),
                    scope: scope_from_log(&rule.scope),
                    admin_removed: rule.admin_removed_at.is_some(),
                });
            }
            Ok(api::RulesResponse { rules })
        })
        .await?;
    Ok(Json(response))
}

/// `GET /vaults/{v}/pending-grants`: Managers only (403 for another member,
/// 404 for a non-member). Each entry carries the user's public keys, which
/// the Manager's app pins before it seals anything.
pub async fn pending_grants(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
) -> Result<Json<api::PendingGrantsResponse>, Failure> {
    let id = vault_id(&raw)?;
    let response = state
        .db()
        .run(move |conn| -> Result<api::PendingGrantsResponse, Failure> {
            let tx = conn.transaction().map_err(StoreError::from)?;
            let grant = store::grant_for(&tx, id, auth.user_id)?.ok_or_else(no_vault)?;
            if grant.role != api::Role::Manager {
                return Err(forbidden("only a manager can see the pending grants"));
            }
            let mut pending = Vec::new();
            for row in store::pending_grants(&tx, id)? {
                let user: Uuid = row.user_id;
                let (Some(account), Some(keys)) =
                    (store::get_user(&tx, user)?, store::get_key_pair(&tx, user)?)
                else {
                    continue;
                };
                if account.source != api::AccountSource::Ldap || account.disabled {
                    continue;
                }
                pending.push(api::PendingGrantOut {
                    user_id: user,
                    username: account.username,
                    public_x25519: keys.public_x25519.into(),
                    public_ed25519: keys.public_ed25519.into(),
                    role: store::role_from_log(row.role),
                    scope: scope_from_log(&row.scope),
                    rule_ids: row.rule_ids,
                });
            }
            Ok(api::PendingGrantsResponse { pending })
        })
        .await?;
    Ok(Json(response))
}
