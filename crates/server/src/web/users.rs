//! Users: list, add (with an invite link), re-issue invite, disable and
//! enable, make and remove admin, sign out all devices, delete.
//!
//! Every POST redirects (post/redirect/get) with a one-time flash: a notice,
//! an error, or a new invite link, shown once by the next page.

use askama::Template;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Extension;
use serde::Deserialize;
use uuid::Uuid;

use super::flash::Flash;
use super::format::{short_id, when};
use super::session::{AdminAuth, AdminPost, NoFields};
use super::vaults::role_label;
use super::{error_text, redirect_with, render, service_error_page, Flashes, Nav};
use crate::admin::{self, AdminError, Link, UserSummary, VaultDisposition};
use crate::AppState;

const USERS: &str = "/admin/users";

/// An invite link to show once, above the table. `Debug` leaves out the
/// URL, which embeds the invite token.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct LinkView {
    pub title: String,
    pub username: String,
    pub url: String,
    pub expires: Option<String>,
}

impl std::fmt::Debug for LinkView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkView")
            .field("title", &self.title)
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

impl LinkView {
    fn new(title: &str, username: &str, link: &Link) -> LinkView {
        LinkView {
            title: title.to_string(),
            username: username.to_string(),
            url: link.url.clone(),
            expires: link.expires_at.map(when),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UserRow {
    pub id: Uuid,
    pub username: String,
    pub is_admin: bool,
    pub disabled: bool,
    pub status: &'static str,
    /// The signed-in admin's own row: no re-issue, disable, remove-admin or delete.
    pub is_self: bool,
    pub devices: u32,
    pub vaults: u32,
    pub created: String,
}

impl UserRow {
    fn new(summary: &UserSummary, me: Uuid) -> UserRow {
        let user = &summary.user;
        let status = if user.disabled {
            "Disabled"
        } else if summary.invite_pending {
            "Invite pending"
        } else if !user.has_password {
            "No password"
        } else {
            "Active"
        };
        UserRow {
            id: user.id,
            username: user.username.clone(),
            is_admin: user.is_admin,
            disabled: user.disabled,
            status,
            is_self: user.id == me,
            devices: summary.live_devices,
            vaults: summary.owned_vaults,
            created: when(user.created_at),
        }
    }
}

#[derive(Template)]
#[template(path = "users.html")]
pub(crate) struct UsersPage {
    pub nav: Nav,
    pub rows: Vec<UserRow>,
    pub link: Option<LinkView>,
    /// The add-user form's username, after a rejected add.
    pub new_username: String,
}

/// `GET /admin/users`, with the session's flash.
pub async fn list(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    auth: AdminAuth,
) -> Response {
    let (nav, flash) = Nav::with_flash(&state, &flashes, &auth, "users");
    match admin::list_users(&state).await {
        Ok(users) => render(
            StatusCode::OK,
            &UsersPage {
                nav,
                rows: users
                    .iter()
                    .map(|u| UserRow::new(u, auth.user.id))
                    .collect(),
                new_username: flash.field("username").unwrap_or_default().to_string(),
                link: flash.link,
            },
        ),
        Err(err) => service_error_page(&err),
    }
}

/// Redirects to the Users page with what happened.
fn done(
    state: &AppState,
    flashes: &Flashes,
    auth: &AdminAuth,
    result: Result<Flash, AdminError>,
) -> Response {
    let flash = result.unwrap_or_else(|err| Flash::error(error_text(&err)));
    redirect_with(state, flashes, auth, USERS, flash)
}

#[derive(Deserialize)]
pub struct AddUser {
    #[serde(default)]
    username: String,
    #[serde(default)]
    admin: Option<String>,
}

/// `POST /admin/users`: adds the user; the Users page then shows their
/// invite link once.
pub async fn add(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    AdminPost { auth, form }: AdminPost<AddUser>,
) -> Response {
    let is_admin = form.admin.is_some_and(|v| !v.is_empty());
    let flash = match admin::create_user(&state, form.username.trim(), is_admin).await {
        Ok((user, link)) => Flash {
            link: Some(LinkView::new(
                &format!("Added {}.", user.username),
                &user.username,
                &link,
            )),
            ..Flash::default()
        },
        Err(err) => Flash {
            error: Some(error_text(&err)),
            form: vec![("username".into(), form.username)],
            ..Flash::default()
        },
    };
    redirect_with(&state, &flashes, &auth, USERS, flash)
}

/// Admins can't lock themselves out from the web admin: re-issuing their own
/// invite, disabling, demoting or deleting themselves is refused (another
/// admin, or `reset-admin`, can do it).
const NOT_YOURSELF: &str = "You can't do that to your own account here; ask another admin.";

/// The user in the path, or `NoSuchUser` for anything that isn't a UUID.
fn user_id(text: &str) -> Result<Uuid, AdminError> {
    Uuid::parse_str(text).map_err(|_| AdminError::NoSuchUser)
}

async fn summary(state: &AppState, id: Uuid) -> Result<UserSummary, AdminError> {
    admin::list_users(state)
        .await?
        .into_iter()
        .find(|s| s.user.id == id)
        .ok_or(AdminError::NoSuchUser)
}

/// `POST /admin/users/{id}/invite`: clears the password and TOTP, signs out
/// the user's devices; the Users page then shows the new invite link once.
pub async fn reissue(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    Path(id): Path<String>,
    AdminPost { auth, .. }: AdminPost<NoFields>,
) -> Response {
    let result = async {
        let id = user_id(&id)?;
        if id == auth.user.id {
            return Ok(Flash::error(NOT_YOURSELF));
        }
        let name = summary(&state, id).await?.user.username;
        let link = admin::reissue_invite(&state, id).await?;
        Ok(Flash {
            link: Some(LinkView::new(
                &format!("New invite for {name}."),
                &name,
                &link,
            )),
            ..Flash::default()
        })
    }
    .await;
    done(&state, &flashes, &auth, result)
}

/// What a per-user action does.
#[derive(Debug, Clone, Copy)]
enum Action {
    Disable,
    Enable,
    MakeAdmin,
    RemoveAdmin,
    SignOut,
}

async fn act(state: &AppState, me: Uuid, id: &str, action: Action) -> Result<Flash, AdminError> {
    let id = user_id(id)?;
    if id == me && matches!(action, Action::Disable | Action::RemoveAdmin) {
        return Ok(Flash::error(NOT_YOURSELF));
    }
    let name = summary(state, id).await?.user.username;
    let text = match action {
        Action::Disable => {
            admin::set_disabled(state, id, true).await?;
            format!("Disabled {name}.")
        }
        Action::Enable => {
            admin::set_disabled(state, id, false).await?;
            format!("Enabled {name}.")
        }
        Action::MakeAdmin => {
            admin::set_admin(state, id, true).await?;
            format!("{name} is now an admin.")
        }
        Action::RemoveAdmin => {
            admin::set_admin(state, id, false).await?;
            format!("{name} is no longer an admin.")
        }
        Action::SignOut => {
            let n = admin::sign_out_all(state, id).await?;
            let devices = if n == 1 { "device" } else { "devices" };
            format!("Signed {name} out of {n} {devices}.")
        }
    };
    Ok(Flash::notice(text))
}

macro_rules! action_handler {
    ($name:ident, $action:expr, $doc:literal) => {
        #[doc = $doc]
        pub async fn $name(
            State(state): State<AppState>,
            Extension(flashes): Extension<Flashes>,
            Path(id): Path<String>,
            AdminPost { auth, .. }: AdminPost<NoFields>,
        ) -> Response {
            let result = act(&state, auth.user.id, &id, $action).await;
            done(&state, &flashes, &auth, result)
        }
    };
}

action_handler!(
    disable,
    Action::Disable,
    "`POST /admin/users/{id}/disable` (never the last enabled admin)."
);
action_handler!(enable, Action::Enable, "`POST /admin/users/{id}/enable`.");
action_handler!(
    make_admin,
    Action::MakeAdmin,
    "`POST /admin/users/{id}/make-admin`."
);
action_handler!(
    remove_admin,
    Action::RemoveAdmin,
    "`POST /admin/users/{id}/remove-admin` (never the last admin)."
);
action_handler!(
    sign_out,
    Action::SignOut,
    "`POST /admin/users/{id}/sign-out`: revokes all the user's devices."
);

/// A vault on the user page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UserVaultRow {
    pub id: Uuid,
    pub short_id: String,
    pub role: &'static str,
}

#[derive(Template)]
#[template(path = "user.html")]
pub(crate) struct UserPage {
    pub nav: Nav,
    pub username: String,
    pub status: &'static str,
    pub is_admin: bool,
    pub created: String,
    pub vaults: Vec<UserVaultRow>,
    /// Six groups of five digits, or `None` without a key pair.
    pub fingerprint: Option<String>,
}

/// `GET /admin/users/{id}`: the user's vaults and roles and their key
/// fingerprint.
pub async fn detail(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    Path(id): Path<String>,
    auth: AdminAuth,
) -> Response {
    let (nav, _) = Nav::with_flash(&state, &flashes, &auth, "users");
    let found = match user_id(&id) {
        Ok(id) => admin::user_detail(&state, id).await,
        Err(err) => Err(err),
    };
    match found {
        Ok(detail) => render(
            StatusCode::OK,
            &UserPage {
                nav,
                username: detail.user.username.clone(),
                status: if detail.user.disabled {
                    "Disabled"
                } else {
                    "Active"
                },
                is_admin: detail.user.is_admin,
                created: when(detail.user.created_at),
                vaults: detail
                    .vaults
                    .iter()
                    .map(|(id, role)| UserVaultRow {
                        id: *id,
                        short_id: short_id(*id),
                        role: role_label(*role),
                    })
                    .collect(),
                fingerprint: detail.fingerprint,
            },
        ),
        Err(err) => service_error_page(&err),
    }
}

#[derive(Template)]
#[template(path = "user_delete.html")]
pub(crate) struct DeletePage {
    pub nav: Nav,
    pub id: Uuid,
    pub username: String,
    /// Vaults in which they are the only member.
    pub solo_vaults: u32,
}

/// `GET /admin/users/{id}/delete`: asks for confirmation, and what to do
/// with the vaults they hold alone.
pub async fn confirm_delete(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    Path(id): Path<String>,
    auth: AdminAuth,
) -> Response {
    let found = match user_id(&id) {
        Ok(id) => summary(&state, id).await,
        Err(err) => Err(err),
    };
    match found {
        Ok(summary) if summary.user.id == auth.user.id => {
            done(&state, &flashes, &auth, Ok(Flash::error(NOT_YOURSELF)))
        }
        Ok(summary) => {
            let (nav, _) = Nav::with_flash(&state, &flashes, &auth, "users");
            render(
                StatusCode::OK,
                &DeletePage {
                    nav,
                    id: summary.user.id,
                    username: summary.user.username,
                    solo_vaults: summary.solo_vaults,
                },
            )
        }
        Err(err) => done(&state, &flashes, &auth, Err(err)),
    }
}

#[derive(Deserialize)]
pub struct DeleteForm {
    #[serde(default)]
    vaults: Option<String>,
}

/// `POST /admin/users/{id}/delete`: `vaults` is `delete` or `keep`; it's
/// required when the user is the only member of vaults (otherwise back to
/// the confirmation). Refused while they are the last Manager of a vault
/// with other members.
pub async fn delete(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    Path(id): Path<String>,
    AdminPost { auth, form }: AdminPost<DeleteForm>,
) -> Response {
    let disposition = match form.vaults.as_deref() {
        Some("delete") => Some(VaultDisposition::Delete),
        Some("keep") => Some(VaultDisposition::Keep),
        _ => None,
    };
    let result = async {
        let uid = user_id(&id)?;
        if uid == auth.user.id {
            return Ok(Some(Flash::error(NOT_YOURSELF)));
        }
        let summary = summary(&state, uid).await?;
        let disposition = match (disposition, summary.solo_vaults) {
            (Some(d), _) => d,
            (None, 0) => VaultDisposition::Keep,
            (None, _) => return Ok(None),
        };
        admin::delete_user(&state, uid, disposition).await?;
        Ok::<_, AdminError>(Some(Flash::notice(format!(
            "Deleted {}.",
            summary.user.username
        ))))
    }
    .await;
    match result {
        Ok(Some(flash)) => done(&state, &flashes, &auth, Ok(flash)),
        Ok(None) => redirect_with(
            &state,
            &flashes,
            &auth,
            &format!("/admin/users/{id}/delete"),
            Flash::error("Choose what happens to their vaults."),
        ),
        Err(err) => done(&state, &flashes, &auth, Err(err)),
    }
}
