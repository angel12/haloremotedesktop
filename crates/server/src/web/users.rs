//! Users: list, add (with an invite link), re-issue invite, disable and
//! enable, make and remove admin, sign out all devices, delete; on the user
//! page, Recovery admin, **Reset keys…** and an open recovery request's
//! **Deny** (and **Approve** while the server has no recovery key).
//!
//! Every POST redirects (post/redirect/get) with a one-time flash: a notice,
//! an error, or a new invite link, shown once by the next page.

use askama::Template;
use axum::extract::{Path, Query, State};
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
use crate::admin::{self, AdminError, DirectoryCandidate, Link, UserSummary, VaultDisposition};
use crate::api::extract::ClientIp;
use crate::audit::AuditActor;
use crate::store::recovery::HolderState;
use crate::store::{DirectoryState, DisabledBy, User};
use crate::AppState;
use halo_server_api::AccountSource;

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

/// The directory's admin group DN, or "the directory's admin group".
fn admin_group(state: &AppState) -> String {
    state
        .directory()
        .and_then(|d| d.settings().admin_group.clone())
        .unwrap_or_else(|| "the directory's admin group".to_string())
}

fn source_label(user: &User) -> &'static str {
    match user.source {
        AccountSource::Local => "Local",
        AccountSource::Ldap => "LDAP",
    }
}

/// A directory search result, as the Users page lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CandidateView {
    pub username: String,
    pub dn: String,
    /// Why it can't be added, if it can't.
    pub note: Option<&'static str>,
}

impl CandidateView {
    fn new(candidate: DirectoryCandidate) -> CandidateView {
        let note = if candidate.linked {
            Some("Already added")
        } else if candidate.name_taken {
            Some("Username taken")
        } else if candidate.disabled {
            Some("Disabled in the directory")
        } else {
            None
        };
        CandidateView {
            username: candidate.username,
            dn: candidate.dn,
            note,
        }
    }
}

/// The "Add directory user" section.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct DirectoryAdd {
    /// The search typed.
    pub query: String,
    /// Set once a search ran.
    pub searched: bool,
    pub results: Vec<CandidateView>,
    /// The directory's error, if the search failed.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UserRow {
    pub id: Uuid,
    pub username: String,
    pub is_admin: bool,
    pub disabled: bool,
    pub status: &'static str,
    /// "Local" or "LDAP".
    pub source: &'static str,
    /// A directory user: no invite or password actions, Reset TOTP instead.
    pub directory: bool,
    pub disabled_by_directory: bool,
    pub gone: bool,
    pub admin_from_directory: bool,
    /// The signed-in admin's own row: no re-issue, disable, remove-admin or delete.
    pub is_self: bool,
    pub devices: u32,
    pub vaults: u32,
    pub created: String,
    /// "Recovery admin" or "Recovery admin (waiting)"; `None` when not one.
    pub recovery_badge: Option<&'static str>,
    /// An open recovery request: the "Recovery requested" badge.
    pub recovery_requested: bool,
    /// An admin reset the user's keys: the "Keys reset" badge.
    pub keys_reset: bool,
}

/// The badge for a Recovery admin in this holder state.
pub(crate) fn recovery_badge(state: Option<HolderState>) -> Option<&'static str> {
    state.map(|state| match state {
        HolderState::Confirmed => "Recovery admin",
        HolderState::Waiting => "Recovery admin (waiting)",
    })
}

impl UserRow {
    fn new(summary: &UserSummary, me: Uuid) -> UserRow {
        let user = &summary.user;
        let directory = user.source == AccountSource::Ldap;
        let status = if user.disabled {
            "Disabled"
        } else if directory {
            "Active"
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
            source: source_label(user),
            directory,
            disabled_by_directory: user.disabled && user.disabled_by == Some(DisabledBy::Directory),
            gone: user.directory_state == Some(DirectoryState::Gone),
            admin_from_directory: user.is_admin && user.admin_from_directory,
            is_self: user.id == me,
            devices: summary.live_devices,
            vaults: summary.owned_vaults,
            created: when(user.created_at),
            recovery_badge: recovery_badge(summary.recovery),
            recovery_requested: summary.recovery_requested,
            keys_reset: summary.keys_reset,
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
    /// Present when provisioning is "Only users an admin added" and the
    /// directory is on.
    pub directory_add: Option<DirectoryAdd>,
    /// The directory's admin group (DN), for the "Admin from" note.
    pub admin_group: String,
}

#[derive(Deserialize)]
pub struct UsersQuery {
    /// A username prefix to search the directory for.
    #[serde(default)]
    q: String,
}

/// `GET /admin/users`, with the session's flash. `?q=` searches the
/// directory for users to add.
pub async fn list(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    Query(search): Query<UsersQuery>,
    auth: AdminAuth,
) -> Response {
    let (nav, flash) = Nav::with_flash(&state, &flashes, &auth, "users");
    let directory_add = if admin::can_add_directory_users(&state) {
        let query: String = search
            .q
            .trim()
            .chars()
            .take(admin::DIRECTORY_SEARCH_PREFIX_MAX)
            .collect();
        let mut add = DirectoryAdd {
            searched: !query.is_empty(),
            query,
            ..DirectoryAdd::default()
        };
        if add.searched {
            match admin::search_directory_users(&state, &add.query).await {
                Ok(found) => add.results = found.into_iter().map(CandidateView::new).collect(),
                Err(err) => add.error = Some(error_text(&err)),
            }
        }
        Some(add)
    } else {
        None
    };
    match admin::list_users(&state).await {
        Ok(users) => render(
            StatusCode::OK,
            &UsersPage {
                nav,
                directory_add,
                admin_group: admin_group(&state),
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
    ClientIp(ip): ClientIp,
    AdminPost { auth, form }: AdminPost<AddUser>,
) -> Response {
    let is_admin = form.admin.is_some_and(|v| !v.is_empty());
    let flash =
        match admin::create_user(&state, &auth.actor(ip), form.username.trim(), is_admin).await {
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

#[derive(Deserialize)]
pub struct AddDirectoryUser {
    #[serde(default)]
    username: String,
}

/// `POST /admin/users/directory`: adds the directory user (provisioning
/// "Only users an admin added"); they then sign in with their directory
/// password.
pub async fn add_directory(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    ClientIp(ip): ClientIp,
    AdminPost { auth, form }: AdminPost<AddDirectoryUser>,
) -> Response {
    let flash = match admin::add_directory_user(&state, &auth.actor(ip), form.username.trim()).await
    {
        Ok(user) => Flash::notice(format!(
            "Added {}. They sign in with their directory password.",
            user.username
        )),
        Err(err) => Flash::error(error_text(&err)),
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
    ClientIp(ip): ClientIp,
    AdminPost { auth, .. }: AdminPost<NoFields>,
) -> Response {
    let result = async {
        let id = user_id(&id)?;
        if id == auth.user.id {
            return Ok(Flash::error(NOT_YOURSELF));
        }
        let name = summary(&state, id).await?.user.username;
        let link = admin::reissue_invite(&state, &auth.actor(ip), id).await?;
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
    ResetTotp,
}

async fn act(
    state: &AppState,
    actor: &AuditActor,
    id: &str,
    action: Action,
) -> Result<Flash, AdminError> {
    let id = user_id(id)?;
    if Some(id) == actor.id
        && matches!(
            action,
            Action::Disable | Action::RemoveAdmin | Action::ResetTotp
        )
    {
        return Ok(Flash::error(NOT_YOURSELF));
    }
    let name = summary(state, id).await?.user.username;
    let text = match action {
        Action::Disable => {
            admin::set_disabled(state, actor, id, true).await?;
            format!("Disabled {name}.")
        }
        Action::Enable => {
            admin::set_disabled(state, actor, id, false).await?;
            format!("Enabled {name}.")
        }
        Action::MakeAdmin => {
            admin::set_admin(state, actor, id, true).await?;
            format!("{name} is now an admin.")
        }
        Action::RemoveAdmin => {
            admin::set_admin(state, actor, id, false).await?;
            format!("{name} is no longer an admin.")
        }
        Action::ResetTotp => {
            admin::reset_totp(state, actor, id).await?;
            format!("Reset {name}'s authenticator. They set up a new one at their next sign-in.")
        }
        Action::SignOut => {
            let n = admin::sign_out_all(state, actor, id).await?;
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
            ClientIp(ip): ClientIp,
            AdminPost { auth, .. }: AdminPost<NoFields>,
        ) -> Response {
            let result = act(&state, &auth.actor(ip), &id, $action).await;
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

action_handler!(
    reset_totp,
    Action::ResetTotp,
    "`POST /admin/users/{id}/reset-totp`: forgets a directory user's authenticator and signs them out."
);

/// `POST /admin/users/{id}/make-recovery-admin` (`on`) and
/// `.../remove-recovery-admin`: making one needs a key pair. An admin may
/// do either to themselves. Back to the user page.
async fn recovery_admin(
    state: &AppState,
    flashes: &Flashes,
    auth: &AdminAuth,
    ip: std::net::IpAddr,
    id: &str,
    on: bool,
) -> Response {
    let result = async {
        let id = user_id(id)?;
        let name = summary(state, id).await?.user.username;
        admin::change_recovery_admin(state, &auth.actor(ip), id, on).await?;
        Ok(Flash::notice(if on {
            format!("{name} is now a Recovery admin.")
        } else {
            format!("{name} is no longer a Recovery admin.")
        }))
    }
    .await;
    let flash = result.unwrap_or_else(|err| Flash::error(error_text(&err)));
    redirect_with(state, flashes, auth, &user_page_path(id), flash)
}

/// `POST /admin/users/{id}/make-recovery-admin`.
pub async fn make_recovery_admin(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    Path(id): Path<String>,
    ClientIp(ip): ClientIp,
    AdminPost { auth, .. }: AdminPost<NoFields>,
) -> Response {
    recovery_admin(&state, &flashes, &auth, ip, &id, true).await
}

/// `POST /admin/users/{id}/remove-recovery-admin`: deletes their holder row
/// and sealed seed.
pub async fn remove_recovery_admin(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    Path(id): Path<String>,
    ClientIp(ip): ClientIp,
    AdminPost { auth, .. }: AdminPost<NoFields>,
) -> Response {
    recovery_admin(&state, &flashes, &auth, ip, &id, false).await
}

/// The user page of `id` (as typed in the path), or the Users page.
fn user_page_path(id: &str) -> String {
    match Uuid::parse_str(id) {
        Ok(id) => format!("{USERS}/{id}"),
        Err(_) => USERS.to_string(),
    }
}

#[derive(Deserialize)]
pub struct ResetKeysForm {
    /// The username, typed to confirm.
    #[serde(default)]
    username: String,
}

/// `POST /admin/users/{id}/reset-keys`: **Reset keys…** once the typed
/// username matches (never one's own). Back to the user page.
pub async fn reset_keys(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    Path(id): Path<String>,
    ClientIp(ip): ClientIp,
    AdminPost { auth, form }: AdminPost<ResetKeysForm>,
) -> Response {
    let result = async {
        let uid = user_id(&id)?;
        if uid == auth.user.id {
            return Ok(Flash::error(NOT_YOURSELF));
        }
        let name = summary(&state, uid).await?.user.username;
        if form.username.trim() != name {
            return Err(AdminError::ConfirmUsername);
        }
        admin::reset_keys(&state, &auth.actor(ip), uid).await?;
        Ok(Flash::notice(format!(
            "Reset {name}'s keys and signed them out. They ask for a recovery when they next sign in to Halo."
        )))
    }
    .await;
    let flash = result.unwrap_or_else(|err| Flash::error(error_text(&err)));
    redirect_with(&state, &flashes, &auth, &user_page_path(&id), flash)
}

/// `POST /admin/users/{id}/requests/{request}/approve` (`approve`) and
/// `.../deny`. Back to the user page.
async fn decide(
    state: &AppState,
    flashes: &Flashes,
    auth: &AdminAuth,
    ip: std::net::IpAddr,
    (id, request): (String, String),
    approve: bool,
) -> Response {
    let result = async {
        let user = user_id(&id)?;
        let request = Uuid::parse_str(&request).map_err(|_| AdminError::NoSuchRequest)?;
        let actor = auth.actor(ip);
        Ok::<_, AdminError>(Flash::notice(if approve {
            let name = admin::approve_request_without_key(state, &actor, user, request).await?;
            format!(
                "Approved {name}'s recovery request. A Manager of each shared vault re-adds them."
            )
        } else {
            let name = admin::deny_request(state, &actor, user, request).await?;
            format!("Denied {name}'s recovery request.")
        }))
    }
    .await;
    let flash = result.unwrap_or_else(|err| Flash::error(error_text(&err)));
    redirect_with(state, flashes, auth, &user_page_path(&id), flash)
}

/// `POST /admin/users/{id}/requests/{request}/approve`: only while the
/// server has no recovery key.
pub async fn approve_request(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    Path(path): Path<(String, String)>,
    ClientIp(ip): ClientIp,
    AdminPost { auth, .. }: AdminPost<NoFields>,
) -> Response {
    decide(&state, &flashes, &auth, ip, path, true).await
}

/// `POST /admin/users/{id}/requests/{request}/deny`.
pub async fn deny_request(
    State(state): State<AppState>,
    Extension(flashes): Extension<Flashes>,
    Path(path): Path<(String, String)>,
    ClientIp(ip): ClientIp,
    AdminPost { auth, .. }: AdminPost<NoFields>,
) -> Response {
    decide(&state, &flashes, &auth, ip, path, false).await
}

/// An open recovery request on the user page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RequestView {
    pub id: Uuid,
    pub created: String,
    pub expires: String,
    /// The asking device's name, or "a device since removed".
    pub device: String,
    pub ip: Option<String>,
    /// The new keys' fingerprint, to compare with the user's screen.
    pub fingerprint: String,
}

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
    pub id: Uuid,
    pub username: String,
    pub status: &'static str,
    pub source: &'static str,
    pub directory: bool,
    pub disabled: bool,
    pub disabled_by_directory: bool,
    pub gone: bool,
    pub admin_from_directory: bool,
    pub is_self: bool,
    pub is_admin: bool,
    pub admin_group: String,
    pub created: String,
    pub vaults: Vec<UserVaultRow>,
    /// Six groups of five digits, or `None` without a key pair.
    pub fingerprint: Option<String>,
    /// "Recovery admin" or "Recovery admin (waiting)"; `None` when not one.
    pub recovery_badge: Option<&'static str>,
    /// The only confirmed Recovery admin: removing them leaves only the
    /// break-glass code.
    pub last_holder: bool,
    /// An admin reset the user's keys.
    pub keys_reset: bool,
    /// The user's open recovery request.
    pub request: Option<RequestView>,
    /// **Approve** is offered: the server has no recovery key.
    pub can_approve: bool,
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
                id: detail.user.id,
                source: source_label(&detail.user),
                directory: detail.user.source == AccountSource::Ldap,
                disabled: detail.user.disabled,
                disabled_by_directory: detail.user.disabled
                    && detail.user.disabled_by == Some(DisabledBy::Directory),
                gone: detail.user.directory_state == Some(DirectoryState::Gone),
                admin_from_directory: detail.user.is_admin && detail.user.admin_from_directory,
                is_self: detail.user.id == auth.user.id,
                admin_group: admin_group(&state),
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
                recovery_badge: recovery_badge(detail.recovery),
                last_holder: detail.last_holder,
                keys_reset: detail.keys_reset,
                can_approve: !detail.recovery_key,
                request: detail.request.map(|r| RequestView {
                    id: r.id,
                    created: when(r.created_at),
                    expires: when(r.expires_at),
                    device: r
                        .device_name
                        .unwrap_or_else(|| "a device since removed".to_string()),
                    ip: r.ip,
                    fingerprint: r.fingerprint,
                }),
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
    /// The only confirmed Recovery admin: deleting them leaves only the
    /// break-glass code.
    pub last_holder: bool,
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
            let last_holder = match admin::user_detail(&state, summary.user.id).await {
                Ok(detail) => detail.last_holder,
                Err(err) => return done(&state, &flashes, &auth, Err(err)),
            };
            let (nav, _) = Nav::with_flash(&state, &flashes, &auth, "users");
            render(
                StatusCode::OK,
                &DeletePage {
                    nav,
                    id: summary.user.id,
                    username: summary.user.username,
                    solo_vaults: summary.solo_vaults,
                    last_holder,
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
    ClientIp(ip): ClientIp,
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
        admin::delete_user(&state, &auth.actor(ip), uid, disposition).await?;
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
