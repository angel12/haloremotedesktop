//! Admin sessions, cookies and CSRF checks.
//!
//! - The admin session cookie ([`ADMIN_COOKIE`]) holds a
//!   random token; only its hash is stored. Sessions end after
//!   [`SESSION_IDLE_SECS`] without a request or [`SESSION_MAX_SECS`] after
//!   sign-in, whichever comes first.
//! - Signed-in forms carry the session's CSRF token ([`AdminPost`]).
//! - Forms used before signing in (sign-in, setup, invite) use a
//!   double-submit token: the [`FORM_COOKIE`] cookie and a hidden field must
//!   match ([`PublicPost`]).
//!
//! Cookies are `Path=/; HttpOnly; SameSite=Strict; Secure`, named with the
//! `__Host-` prefix (so no other host or path can set them). `Secure` and
//! the prefix are left off only when `public_url` is `http://localhost…`
//! and the server isn't serving TLS itself, for development (the server
//! warns at startup); [`cookie_name`] gives the name in use.

use axum::body::Bytes;
use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use halo_server_auth::{hash_token, new_token, TokenHash};
use rusqlite::TransactionBehavior;
use serde::de::DeserializeOwned;
use serde::Deserialize;

use super::message_page;
use crate::audit::AuditEvent;
use crate::store::{self, AdminSession, User};
use crate::{AppState, StoreError};

/// The admin session cookie (base name; see [`cookie_name`]).
pub const ADMIN_COOKIE: &str = "halo_admin";
/// The double-submit cookie for forms used before signing in (base name;
/// see [`cookie_name`]).
pub const FORM_COOKIE: &str = "halo_form";

/// The prefix browsers only accept on `Secure`, `Path=/` cookies without a
/// `Domain`.
pub const HOST_PREFIX: &str = "__Host-";

/// The cookie name in use for `base` ([`ADMIN_COOKIE`] or [`FORM_COOKIE`]):
/// `__Host-<base>` when cookies are `secure` ([`AppState::secure_cookies`]),
/// plain `<base>` otherwise.
pub fn cookie_name(secure: bool, base: &str) -> String {
    if secure {
        format!("{HOST_PREFIX}{base}")
    } else {
        base.to_string()
    }
}
/// Sessions end after 30 minutes without a request…
pub const SESSION_IDLE_SECS: i64 = 30 * 60;
/// …or 12 hours after sign-in.
pub const SESSION_MAX_SECS: i64 = 12 * 3600;

/// The value of cookie `name` in the request, if present.
pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.trim())
}

/// Whether `public_url` calls for `Secure` cookies: always, unless it is a
/// plain-HTTP localhost address. Built-in TLS overrides it
/// ([`AppState::secure_cookies`]).
pub fn secure_cookies(public_url: &str) -> bool {
    let Some(rest) = public_url.strip_prefix("http://localhost") else {
        return true;
    };
    !(rest.is_empty() || rest.starts_with(':') || rest.starts_with('/'))
}

/// A `Set-Cookie` value. `max_age` `Some(0)` deletes the cookie.
fn set_cookie(state: &AppState, base: &str, value: &str, max_age: Option<i64>) -> HeaderValue {
    let secure = state.secure_cookies();
    let name = cookie_name(secure, base);
    let mut text = format!("{name}={value}; Path=/; HttpOnly; SameSite=Strict");
    if secure {
        text.push_str("; Secure");
    }
    if let Some(secs) = max_age {
        text.push_str(&format!("; Max-Age={secs}"));
    }
    // Tokens are base64url, so the value is always a valid header.
    HeaderValue::from_str(&text).unwrap_or(HeaderValue::from_static(""))
}

/// Compares secrets without an early exit.
pub(super) fn same_secret(a: &str, b: &str) -> bool {
    if a.is_empty() || a.len() != b.len() {
        return false;
    }
    a.bytes()
        .zip(b.bytes())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

/// Whether `text` looks like one of our tokens (32 bytes, base64url).
fn is_token(text: &str) -> bool {
    text.len() == 43
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Returns no cookie if credentials or admin access changed after verification.
/// `audit` (the `admin.signin.ok` event) is appended in the session's own
/// transaction.
pub async fn start_session(
    state: &AppState,
    verified: store::UserSecrets,
    audit: AuditEvent,
) -> Result<Option<HeaderValue>, StoreError> {
    let token = new_token();
    let now = state.now();
    let session = AdminSession {
        user_id: verified.user.id,
        csrf: new_token().token,
        expires_at: now + SESSION_MAX_SECS,
        idle_at: now + SESSION_IDLE_SECS,
    };
    let hash = token.hash;
    let issued = state
        .db()
        .run(move |conn| -> Result<bool, StoreError> {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if !crate::signin::current_user(&tx, &verified)?.is_some_and(|u| u.is_admin) {
                return Ok(false);
            }
            store::create_admin_session(&tx, &hash, &session)?;
            store::audit::append(&tx, &audit, now)?;
            tx.commit()?;
            Ok(true)
        })
        .await?;
    if !issued {
        return Ok(None);
    }
    state.audit_written();
    Ok(Some(set_cookie(
        state,
        ADMIN_COOKIE,
        &token.token,
        Some(SESSION_MAX_SECS),
    )))
}

/// Deletes the admin session the request's cookie names, if any (at sign-in,
/// so signing in again never leaves the old session alive).
pub async fn end_presented_session(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(), StoreError> {
    let name = cookie_name(state.secure_cookies(), ADMIN_COOKIE);
    if let Some(token) = cookie(headers, &name) {
        let hash = hash_token(token);
        state
            .db()
            .run(move |conn| store::delete_admin_session(conn, &hash))
            .await?;
    }
    Ok(())
}

/// Deletes expired admin sessions (run nightly). Returns how many.
pub async fn sweep_expired_sessions(state: &AppState) -> Result<usize, StoreError> {
    let now = state.now();
    state
        .db()
        .run(move |conn| store::purge_expired_admin_sessions(conn, now))
        .await
}

/// The `Set-Cookie` value that removes the admin session cookie.
pub fn clear_session_cookie(state: &AppState) -> HeaderValue {
    set_cookie(state, ADMIN_COOKIE, "", Some(0))
}

/// The double-submit token for a public form: the request's [`FORM_COOKIE`]
/// if it has one, else a new one with the `Set-Cookie` value to send.
pub fn form_token(state: &AppState, headers: &HeaderMap) -> (String, Option<HeaderValue>) {
    let name = cookie_name(state.secure_cookies(), FORM_COOKIE);
    match cookie(headers, &name).filter(|v| is_token(v)) {
        Some(token) => (token.to_string(), None),
        None => {
            let token = new_token().token;
            let header = set_cookie(state, FORM_COOKIE, &token, None);
            (token, Some(header))
        }
    }
}

/// Adds a `Set-Cookie` header, if any, to a response.
pub fn with_cookie(mut response: Response, cookie: Option<HeaderValue>) -> Response {
    if let Some(value) = cookie {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

/// A signed-in admin: a live session for an enabled admin. Extracting it
/// pushes the idle expiry forward. Without one, the request is redirected to
/// the sign-in page.
#[derive(Clone)]
pub struct AdminAuth {
    pub user: User,
    /// The session's CSRF token, for the forms on the page.
    pub csrf: String,
    hash: TokenHash,
}

impl AdminAuth {
    /// This admin as the actor of an audit event.
    pub fn actor(&self, ip: std::net::IpAddr) -> crate::audit::AuditActor {
        crate::audit::AuditActor::admin(self.user.id, self.user.username.clone(), Some(ip))
    }
}

impl std::fmt::Debug for AdminAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdminAuth")
            .field("user", &self.user.username)
            .finish_non_exhaustive()
    }
}

impl AdminAuth {
    /// The session's identity for server-side per-session data (flashes):
    /// the hash of its cookie token.
    pub(crate) fn session_key(&self) -> TokenHash {
        self.hash
    }

    /// Ends this session; returns the `Set-Cookie` value that clears the cookie.
    pub async fn end(&self, state: &AppState) -> Result<HeaderValue, StoreError> {
        let hash = self.hash;
        state
            .db()
            .run(move |conn| store::delete_admin_session(conn, &hash))
            .await?;
        Ok(clear_session_cookie(state))
    }
}

/// Where requests without a session go.
pub const SIGN_IN_PATH: &str = "/admin/signin";

fn to_sign_in(state: &AppState, had_cookie: bool) -> Response {
    let mut response = (
        StatusCode::SEE_OTHER,
        [(header::LOCATION, HeaderValue::from_static(SIGN_IN_PATH))],
    )
        .into_response();
    if had_cookie {
        response
            .headers_mut()
            .append(header::SET_COOKIE, clear_session_cookie(state));
    }
    response
}

/// Looks up and refreshes a session; `None` if it's missing, expired, or not
/// an enabled admin's (expired and orphaned sessions are deleted).
async fn live_session(
    state: &AppState,
    hash: TokenHash,
) -> Result<Option<(User, String)>, StoreError> {
    let clock = state.clone();
    state
        .db()
        .run(move |conn| {
            // Serialize validation and refresh with sign-out and account changes.
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let now = clock.now();
            let Some(session) = store::get_admin_session(&tx, &hash)? else {
                return Ok(None);
            };
            let user = store::get_user(&tx, session.user_id)?
                .filter(|user| user.is_admin && !user.disabled);
            let result = match user {
                Some(user)
                    if store::touch_admin_session(&tx, &hash, now, now + SESSION_IDLE_SECS)? =>
                {
                    Some((user, session.csrf))
                }
                _ => {
                    store::delete_admin_session(&tx, &hash)?;
                    None
                }
            };
            tx.commit()?;
            Ok(result)
        })
        .await
}

impl FromRequestParts<AppState> for AdminAuth {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let name = cookie_name(state.secure_cookies(), ADMIN_COOKIE);
        let Some(token) = cookie(&parts.headers, &name) else {
            return Err(to_sign_in(state, false));
        };
        let hash = hash_token(token);
        match live_session(state, hash).await {
            Ok(Some((user, csrf))) => Ok(AdminAuth { user, csrf, hash }),
            Ok(None) => Err(to_sign_in(state, true)),
            Err(err) => {
                tracing::error!("admin session lookup failed: {err}");
                Err(server_error())
            }
        }
    }
}

#[derive(Deserialize, Default)]
struct CsrfField {
    #[serde(default)]
    csrf: String,
}

fn server_error() -> Response {
    message_page(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Server error",
        "Something went wrong on the server; see its log.",
        None,
    )
}

/// The page for a POST whose CSRF token is missing or wrong.
pub fn csrf_rejected() -> Response {
    message_page(
        StatusCode::FORBIDDEN,
        "Form expired",
        "This form is out of date or didn't come from this server. Go back, reload the page and try again.",
        None,
    )
}

fn bad_form(err: &serde_urlencoded::de::Error) -> Response {
    message_page(
        StatusCode::BAD_REQUEST,
        "Bad request",
        &format!("The form was incomplete: {err}."),
        None,
    )
}

/// Reads the body and parses it as a form twice: its `csrf` field and `T`.
/// The error is the page to send, as extractor rejections are.
#[allow(clippy::result_large_err)]
async fn read_form<T: DeserializeOwned>(
    req: Request,
    state: &AppState,
) -> Result<(String, T), Response> {
    let bytes = Bytes::from_request(req, state)
        .await
        .map_err(IntoResponse::into_response)?;
    let CsrfField { csrf } = serde_urlencoded::from_bytes(&bytes).unwrap_or_default();
    let form = serde_urlencoded::from_bytes(&bytes).map_err(|e| bad_form(&e))?;
    Ok((csrf, form))
}

/// A signed-in admin's form POST: the session is checked first, then the
/// form's `csrf` field against the session's token (403 if it differs).
pub struct AdminPost<T> {
    pub auth: AdminAuth,
    pub form: T,
}

impl<T: DeserializeOwned> FromRequest<AppState> for AdminPost<T> {
    type Rejection = Response;

    async fn from_request(req: Request, state: &AppState) -> Result<Self, Response> {
        let (mut parts, body) = req.into_parts();
        let auth = AdminAuth::from_request_parts(&mut parts, state).await?;
        let (csrf, form) = read_form(Request::from_parts(parts, body), state).await?;
        if !same_secret(&csrf, &auth.csrf) {
            return Err(csrf_rejected());
        }
        Ok(AdminPost { auth, form })
    }
}

/// A form POST made before signing in: the `csrf` field must match the
/// [`FORM_COOKIE`] cookie (403 otherwise).
pub struct PublicPost<T> {
    pub form: T,
    /// The token, for re-rendering the form after an error.
    pub csrf: String,
}

impl<T: DeserializeOwned> FromRequest<AppState> for PublicPost<T> {
    type Rejection = Response;

    async fn from_request(req: Request, state: &AppState) -> Result<Self, Response> {
        let name = cookie_name(state.secure_cookies(), FORM_COOKIE);
        let expected = cookie(req.headers(), &name).unwrap_or_default().to_string();
        let (csrf, form) = read_form(req, state).await?;
        if !is_token(&expected) || !same_secret(&csrf, &expected) {
            return Err(csrf_rejected());
        }
        Ok(PublicPost { form, csrf })
    }
}

/// An empty form (just the CSRF field).
#[derive(Debug, Deserialize)]
pub struct NoFields {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies_are_found_among_others() {
        let mut headers = HeaderMap::new();
        headers.append(
            header::COOKIE,
            HeaderValue::from_static("a=1; halo_admin=xyz"),
        );
        headers.append(header::COOKIE, HeaderValue::from_static("halo_form=f"));
        assert_eq!(cookie(&headers, ADMIN_COOKIE), Some("xyz"));
        assert_eq!(cookie(&headers, FORM_COOKIE), Some("f"));
        assert_eq!(cookie(&headers, "b"), None);
    }

    #[test]
    fn host_prefix_only_with_secure() {
        assert_eq!(cookie_name(true, ADMIN_COOKIE), "__Host-halo_admin");
        assert_eq!(cookie_name(true, FORM_COOKIE), "__Host-halo_form");
        assert_eq!(cookie_name(false, ADMIN_COOKIE), "halo_admin");
    }

    #[test]
    fn secure_unless_plain_http_localhost() {
        assert!(!secure_cookies("http://localhost"));
        assert!(!secure_cookies("http://localhost:8080"));
        assert!(secure_cookies("http://localhost.example.com"));
        assert!(secure_cookies("http://halo.home.arpa"));
        assert!(secure_cookies("https://localhost"));
        assert!(secure_cookies("https://halo.example.com"));
    }

    #[test]
    fn secrets_compare_exactly() {
        assert!(same_secret("abc", "abc"));
        assert!(!same_secret("abc", "abd"));
        assert!(!same_secret("abc", "abcd"));
        assert!(!same_secret("", ""));
        assert!(is_token(&new_token().token));
        assert!(!is_token("short"));
    }
}
