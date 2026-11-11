//! The Group rules page (`/admin/rules`): every live group rule of every
//! vault with its vault, owner, group, role, scope, matching users and the
//! members it grants; Delete marks a rule removed by an admin (spec §5.8).

use askama::Template;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Extension;
use uuid::Uuid;

use super::flash::Flash;
use super::format::short_id;
use super::session::{AdminAuth, AdminPost, NoFields};
use super::vaults::role_label;
use super::{error_text, redirect_with, render, service_error_page, Flashes, Nav};
use crate::admin::{self, AdminError, RuleDetail};
use crate::api::extract::ClientIp;
use crate::{rules, AppState};

const RULES: &str = "/admin/rules";

/// A rule as the Group rules page and the vault page show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RuleView {
    pub rule_id: Uuid,
    pub group_name: String,
    pub group_dn: String,
    pub role: &'static str,
    pub scope: String,
    pub matching_users: u32,
    /// The usernames the rule grants access to, "a, b", or "None".
    pub members: String,
    pub admin_removed: bool,
}

impl RuleView {
    pub(crate) fn new(rule: &RuleDetail) -> RuleView {
        RuleView {
            rule_id: rule.rule_id,
            group_name: rule.group_name.clone(),
            group_dn: rule.group_dn.clone(),
            role: role_label(rule.role),
            scope: rule.scope.clone(),
            matching_users: rule.matching_users,
            members: if rule.via_members.is_empty() {
                "None".to_string()
            } else {
                rule.via_members.join(", ")
            },
            admin_removed: rule.admin_removed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RuleRowView {
    pub vault_id: Uuid,
    pub short_id: String,
    pub owner: Option<String>,
    pub rule: RuleView,
}

#[derive(Template)]
#[template(path = "rules.html")]
pub(crate) struct RulesPage {
    pub nav: Nav,
    pub rows: Vec<RuleRowView>,
}

/// `GET /admin/rules`, with the session's flash.
pub async fn list(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    auth: AdminAuth,
) -> Response {
    let (nav, _) = Nav::with_flash(&state, &flashes, &auth, "rules");
    match admin::list_rules(&state).await {
        Ok(rules) => render(
            StatusCode::OK,
            &RulesPage {
                nav,
                rows: rules
                    .iter()
                    .map(|r| RuleRowView {
                        vault_id: r.vault_id,
                        short_id: short_id(r.vault_id),
                        owner: r.owner_username.clone(),
                        rule: RuleView::new(&r.rule),
                    })
                    .collect(),
            },
        ),
        Err(err) => service_error_page(&err),
    }
}

/// `POST /admin/rules/{vault}/{rule}/delete`: the rule stops granting
/// access, its rule-managed members are cut off and the Managers are told;
/// then back to the list.
pub async fn delete(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    Path((vault, rule)): Path<(String, String)>,
    ClientIp(ip): ClientIp,
    AdminPost { auth, .. }: AdminPost<NoFields>,
) -> Response {
    let flash = match (Uuid::parse_str(&vault), Uuid::parse_str(&rule)) {
        (Ok(vault), Ok(rule)) => {
            match rules::admin_delete_rule(&state, &auth.actor(ip), vault, rule).await {
                Ok(true) => Flash::notice(format!(
                    "Deleted the rule in vault {}. A Manager's app removes it for good.",
                    short_id(vault)
                )),
                Ok(false) => Flash::error("There is no such rule, or it was already deleted."),
                Err(err) => Flash::error(error_text(&AdminError::Store(err))),
            }
        }
        _ => Flash::error("There is no such rule, or it was already deleted."),
    };
    redirect_with(&state, &flashes, &auth, RULES, flash)
}
