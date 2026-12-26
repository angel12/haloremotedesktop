//! The web admin (`/admin`) and the public invite page (`/invite/{token}`):
//! askama templates compiled into the binary and a hand-written stylesheet.
//! Every page is a plain full page load; no JavaScript build step.
//!
//! Every page under `/admin` except sign-in and setup needs an admin session
//! ([`session::AdminAuth`]); every POST checks a CSRF token
//! ([`session::AdminPost`] for signed-in forms, [`session::PublicPost`] for
//! sign-in, setup and invite forms). The admin services in [`crate::admin`]
//! do no authorisation of their own.
//!
//! Signed-in actions follow post/redirect/get: the POST stores a one-time
//! flash for the session ([`Flashes`]) and redirects, so a refresh never repeats it.

mod audit;
mod devices;
mod flash;
mod format;
mod invite;
mod ldap;
mod qr;
mod recovery;
mod rules;
pub mod session;
mod settings;
mod setup;
#[cfg(test)]
mod snapshots;
mod users;
mod vaults;

use std::sync::LazyLock;

use askama::Template;
use axum::extract::Path;
use axum::http::{header, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::Router;

use crate::admin::AdminError;
use crate::{AppState, StoreError};

pub use flash::{Flashes, FLASH_TTL_SECS};
pub use qr::qr_svg;
pub use session::{
    AdminAuth, AdminPost, PublicPost, ADMIN_COOKIE, FORM_COOKIE, SESSION_IDLE_SECS,
    SESSION_MAX_SECS,
};

const ADMIN_CSS: &[u8] = include_bytes!("../../static/admin.css");
const ADMIN_JS: &[u8] = include_bytes!("../../static/admin.js");

/// FNV-1a, for versioning static file URLs by their contents at compile time.
const fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
        i += 1;
    }
    hash
}

const CSS_HASH: u64 = fnv1a(ADMIN_CSS);
static CSS_URL: LazyLock<String> =
    LazyLock::new(|| format!("/admin/static/admin.css?v={CSS_HASH:016x}"));

/// Where pages load the stylesheet from: the query is a hash of the file,
/// so a changed stylesheet gets a new URL and the old one can be cached for good.
pub fn css_url() -> &'static str {
    &CSS_URL
}

const JS_HASH: u64 = fnv1a(ADMIN_JS);
static JS_URL: LazyLock<String> =
    LazyLock::new(|| format!("/admin/static/admin.js?v={JS_HASH:016x}"));

/// Where signed-in pages load `admin.js` (copy and confirm buttons) from,
/// versioned by its contents like [`css_url`].
pub fn js_url() -> &'static str {
    &JS_URL
}

/// Static files: a year, immutable (URLs change when the contents do).
const STATIC_CACHE: &str = "public, max-age=31536000, immutable";

/// Scripts only from our own static files: no inline scripts, no `eval`.
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
    img-src 'self'; connect-src 'self'; form-action 'self'; frame-ancestors 'none'; \
    base-uri 'none'";

/// The web admin's routes, for [`crate::app_with`].
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/admin", get(home))
        .route("/admin/signin", get(setup::signin_page).post(setup::signin))
        .route("/admin/signin/enrol", post(setup::signin_enrol))
        .route("/admin/signout", post(setup::signout))
        .route("/admin/setup", get(setup::setup_page).post(setup::setup))
        .route("/admin/setup/done", get(setup::setup_done))
        .route("/admin/users", get(users::list).post(users::add))
        .route("/admin/users/directory", post(users::add_directory))
        .route("/admin/users/{id}", get(users::detail))
        .route("/admin/users/{id}/reset-totp", post(users::reset_totp))
        .route("/admin/users/{id}/invite", post(users::reissue))
        .route("/admin/users/{id}/disable", post(users::disable))
        .route("/admin/users/{id}/enable", post(users::enable))
        .route("/admin/users/{id}/make-admin", post(users::make_admin))
        .route("/admin/users/{id}/remove-admin", post(users::remove_admin))
        .route("/admin/users/{id}/sign-out", post(users::sign_out))
        .route(
            "/admin/users/{id}/make-recovery-admin",
            post(users::make_recovery_admin),
        )
        .route(
            "/admin/users/{id}/remove-recovery-admin",
            post(users::remove_recovery_admin),
        )
        .route("/admin/users/{id}/reset-keys", post(users::reset_keys))
        .route(
            "/admin/users/{id}/requests/{request}/approve",
            post(users::approve_request),
        )
        .route(
            "/admin/users/{id}/requests/{request}/deny",
            post(users::deny_request),
        )
        .route(
            "/admin/users/{id}/delete",
            get(users::confirm_delete).post(users::delete),
        )
        .route("/invite/done", get(invite::done))
        .route("/admin/devices", get(devices::list))
        .route("/admin/devices/{id}/revoke", post(devices::revoke))
        .route("/admin/vaults", get(vaults::list))
        .route("/admin/vaults/{id}", get(vaults::detail))
        .route("/admin/vaults/{id}/delete", post(vaults::delete))
        .route(
            "/admin/vaults/{id}/members/{user}/remove",
            post(vaults::remove_member),
        )
        .route("/admin/rules", get(rules::list))
        .route("/admin/rules/{vault}/{rule}/delete", post(rules::delete))
        .route("/admin/ldap", get(ldap::page).post(ldap::save))
        .route("/admin/ldap/test", post(ldap::test))
        .route("/admin/ldap/preset", post(ldap::preset))
        .route("/admin/ldap/sync", post(ldap::sync_now))
        .route("/admin/ldap/sync/apply", post(ldap::sync_apply))
        .route("/admin/ldap/sync/keep", post(ldap::sync_keep))
        .route("/admin/settings", get(settings::page))
        .route("/admin/settings/sessions", post(settings::save_sessions))
        .route("/admin/settings/audit", post(settings::save_audit))
        .route("/admin/settings/backup", post(settings::backup_now))
        .route("/admin/settings/recovery", get(recovery::page))
        .route("/admin/audit", get(audit::page))
        .route("/admin/audit/export.csv", get(audit::export_csv))
        .route("/admin/audit/export.jsonl", get(audit::export_jsonl))
        .route("/admin/audit/verify", post(audit::verify))
        .route("/invite/{token}", get(invite::page).post(invite::complete))
        .route("/admin/static/{file}", get(static_file))
        .route("/admin/{*rest}", get(not_found).post(not_found))
        .layer(axum::Extension(Flashes::default()))
        .layer(axum::middleware::map_response(security_headers))
}

/// Post/redirect/get: stores `flash` for the admin's session and redirects
/// to `to` (a page under `/admin`).
pub(crate) fn redirect_with(
    state: &AppState,
    flashes: &Flashes,
    auth: &AdminAuth,
    to: &str,
    flash: flash::Flash,
) -> Response {
    flashes.put(auth.session_key(), flash, state.now());
    setup::see_other(to, None)
}

/// `GET /admin`: the Users page.
async fn home(_auth: AdminAuth) -> Redirect {
    Redirect::to("/admin/users")
}

async fn static_file(Path(file): Path<String>) -> Response {
    let (body, content_type) = match file.as_str() {
        "admin.css" => (ADMIN_CSS, "text/css; charset=utf-8"),
        "admin.js" => (ADMIN_JS, "text/javascript; charset=utf-8"),
        _ => return not_found().await,
    };
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, STATIC_CACHE),
        ],
        body,
    )
        .into_response()
}

async fn not_found() -> Response {
    message_page(
        StatusCode::NOT_FOUND,
        "Not found",
        "There is no page here.",
        Some(("/admin", "Go to the admin")),
    )
}

/// Pages are never cached (they carry CSRF tokens and one-time links), never
/// framed, and never leak their URL (setup and invite tokens) as a referrer.
async fn security_headers(mut response: Response) -> Response {
    let headers = response.headers_mut();
    let set = |headers: &mut axum::http::HeaderMap, name: HeaderName, value: &'static str| {
        headers
            .entry(name)
            .or_insert(HeaderValue::from_static(value));
    };
    set(headers, header::CACHE_CONTROL, "no-store");
    set(headers, header::CONTENT_SECURITY_POLICY, CSP);
    set(headers, header::X_FRAME_OPTIONS, "DENY");
    set(headers, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(headers, header::REFERRER_POLICY, "no-referrer");
    response
}

/// Renders a template as an HTML response.
pub(crate) fn render(status: StatusCode, template: &impl Template) -> Response {
    match template.render() {
        Ok(html) => (
            status,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            html,
        )
            .into_response(),
        Err(err) => {
            tracing::error!("template error: {err}");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal server error").into_response()
        }
    }
}

#[derive(Template)]
#[template(path = "message.html")]
pub(crate) struct MessagePage<'a> {
    pub title: &'a str,
    pub message: &'a str,
    pub link: Option<(&'a str, &'a str)>,
}

/// What the signed-in layout (`admin.html`) needs: the active tab, the
/// admin's name, the CSRF token for the sign-out form, and an optional
/// notice or error for the top of the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Nav {
    pub active: &'static str,
    pub username: String,
    pub csrf: String,
    pub notice: Option<String>,
    pub error: Option<String>,
}

impl Nav {
    pub fn new(auth: &AdminAuth, active: &'static str) -> Nav {
        Nav {
            active,
            username: auth.user.username.clone(),
            csrf: auth.csrf.clone(),
            notice: None,
            error: None,
        }
    }

    /// The layout for a page, with the session's flash (if any) moved into
    /// its notice and error; the rest of the flash is returned for the page.
    pub fn with_flash(
        state: &AppState,
        flashes: &Flashes,
        auth: &AdminAuth,
        active: &'static str,
    ) -> (Nav, flash::Flash) {
        let mut flash = flashes
            .take(&auth.session_key(), state.now())
            .unwrap_or_default();
        let nav = Nav {
            notice: flash.notice.take(),
            error: flash.error.take(),
            ..Nav::new(auth, active)
        };
        (nav, flash)
    }
}

/// A page for a service error that has no better place to show.
pub(crate) fn service_error_page(err: &AdminError) -> Response {
    message_page(error_status(err), "Error", &error_text(err), None)
}

/// A page with a title, a sentence and an optional link.
pub(crate) fn message_page(
    status: StatusCode,
    title: &str,
    message: &str,
    link: Option<(&str, &str)>,
) -> Response {
    render(
        status,
        &MessagePage {
            title,
            message,
            link,
        },
    )
}

/// The status for a service error shown on a page.
pub(crate) fn error_status(err: &AdminError) -> StatusCode {
    match err {
        AdminError::NoSuchUser
        | AdminError::NoSuchRequest
        | AdminError::NoSuchDevice
        | AdminError::NoSuchVault
        | AdminError::InvalidLink => StatusCode::NOT_FOUND,
        AdminError::NotAMember => StatusCode::NOT_FOUND,
        AdminError::LastAdmin
        | AdminError::LastManager
        | AdminError::OnlyMember
        | AdminError::AdminExists => StatusCode::CONFLICT,
        AdminError::Store(StoreError::UsernameTaken) => StatusCode::CONFLICT,
        AdminError::NotAdmin(_)
        | AdminError::RecoveryKeyExists
        | AdminError::RequesterSignedOut
        | AdminError::ConfirmUsername
        | AdminError::NotLocalUser
        | AdminError::NotDirectoryUser
        | AdminError::NoKeyPair
        | AdminError::DirectoryAdmin
        | AdminError::Directory(_)
        | AdminError::WrongCode
        | AdminError::WeakPassword(_)
        | AdminError::PasswordTooLong
        | AdminError::UsernameRequired
        | AdminError::Store(StoreError::InvalidUsername)
        | AdminError::Store(StoreError::InvalidSetting(_)) => StatusCode::BAD_REQUEST,
        AdminError::Store(_) | AdminError::Hash | AdminError::Backup(_) => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }
}

/// The sentence to show for a service error. Internal failures are logged
/// and shown generically.
pub(crate) fn error_text(err: &AdminError) -> String {
    if error_status(err) == StatusCode::INTERNAL_SERVER_ERROR {
        tracing::error!("admin action failed: {err}");
        return "Something went wrong on the server; see its log.".to_string();
    }
    match err {
        AdminError::Store(StoreError::InvalidSetting(text)) => sentence(text),
        AdminError::Store(inner) => sentence(&inner.to_string()),
        other => sentence(&other.to_string()),
    }
}

/// Capitalises the first letter and ends with a full stop.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let mut out: String = chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default();
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_read_as_sentences() {
        assert_eq!(
            error_text(&AdminError::LastAdmin),
            "The server must keep at least one admin."
        );
        assert_eq!(
            error_text(&AdminError::OnlyMember),
            "This is the vault's only member. Delete the vault instead."
        );
        assert_eq!(
            error_text(&AdminError::Store(StoreError::UsernameTaken)),
            "That username is taken."
        );
        assert_eq!(
            error_status(&AdminError::Store(StoreError::UsernameTaken)),
            StatusCode::CONFLICT
        );
        assert_eq!(
            error_text(&AdminError::Backup("disk full".into())),
            "Something went wrong on the server; see its log."
        );
    }
}
