//! Sign-in, sign-out, and the setup page (first admin and `reset-admin` links).

use askama::Template;
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use halo_server_auth::{TotpSecret, SIGN_IN_BACKOFF};
use serde::Deserialize;

use super::qr::TotpView;
use super::session::{self, AdminPost, NoFields, PublicPost};
use super::{error_status, error_text, message_page, render, service_error_page};
use crate::admin::{self, AdminError, SetupTarget};
use crate::api::extract::ClientIp;
use crate::audit::{self, AuditActor, AuditEvent};
use crate::signin::{self, SignInCheck};
use crate::store;
use crate::{AppState, StoreError};

/// A 303 to `to`, with an optional `Set-Cookie`.
pub(crate) fn see_other(to: &str, cookie: Option<HeaderValue>) -> Response {
    let response = (StatusCode::SEE_OTHER, [(header::LOCATION, to.to_string())]).into_response();
    session::with_cookie(response, cookie)
}

fn server_error(err: &StoreError) -> Response {
    tracing::error!("web admin: {err}");
    message_page(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Server error",
        "Something went wrong on the server; see its log.",
        None,
    )
}

fn too_many(retry_after: u64) -> Response {
    message_page(
        StatusCode::TOO_MANY_REQUESTS,
        "Too many attempts",
        &format!("Wait {retry_after} seconds, then try again."),
        None,
    )
}

/// Signs the admin in (`admin.signin.ok` in the session's transaction) and
/// goes to the admin home.
async fn signed_in(
    state: &AppState,
    verified: store::UserSecrets,
    ip: std::net::IpAddr,
) -> Response {
    let user = &verified.user;
    let actor = AuditActor::admin(user.id, user.username.clone(), Some(ip));
    let event = AuditEvent::new(actor, audit::admin::ADMIN_SIGNIN_OK)
        .target_user(user.id, user.username.clone());
    match session::start_session(state, verified, event).await {
        Ok(None) => see_other("/admin/signin", None),
        Ok(Some(cookie)) => see_other("/admin", Some(cookie)),
        Err(err) => server_error(&err),
    }
}

/// Records a right password and code from an account that is not an admin
/// (`admin.signin.failed`, reason `not_admin`; actor the user), in its own
/// transaction.
async fn not_admin(
    state: &AppState,
    user: &store::User,
    ip: std::net::IpAddr,
) -> Result<(), StoreError> {
    let actor = AuditActor::user(user.id, Some(user.username.clone()), Some(ip), None);
    let event = AuditEvent::new(actor, audit::admin::ADMIN_SIGNIN_FAILED)
        .target_user(user.id, user.username.clone())
        .detail("reason", "not_admin");
    audit::record(state, event).await?;
    Ok(())
}

// ---- Sign-in ----

#[derive(Template)]
#[template(path = "signin.html")]
pub(crate) struct SignInPage {
    pub csrf: String,
    pub username: String,
    pub error: Option<String>,
}

/// `GET /admin/signin`.
pub async fn signin_page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let (csrf, cookie) = session::form_token(&state, &headers);
    let page = SignInPage {
        csrf,
        username: String::new(),
        error: None,
    };
    session::with_cookie(render(StatusCode::OK, &page), cookie)
}

#[derive(Deserialize)]
pub struct SignInForm {
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    code: String,
}

#[derive(Template)]
#[template(path = "signin_enrol.html")]
pub(crate) struct SignInEnrolPage {
    pub csrf: String,
    pub username: String,
    pub token: String,
    pub totp: TotpView,
    pub error: Option<String>,
}

/// What the sign-in pages say when the directory can't answer.
const DIRECTORY_DOWN: &str = "Can't reach the directory. Try again later.";

/// `POST /admin/signin`: password and TOTP through the app's throttled
/// sign-in check (`signin::check_sign_in`); the account must be an enabled
/// admin. A session the browser already had is ended first. Admins always
/// need a code: an empty one is asked for, and a directory admin who has
/// none yet is taken to the enrolment page.
pub async fn signin(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    PublicPost { form, csrf }: PublicPost<SignInForm>,
) -> Response {
    let SignInForm {
        username,
        password,
        code,
    } = form;
    let check = signin::check_sign_in(&state, ip, &username, &password, code.trim(), true).await;
    let error = |status: StatusCode, text: &str| {
        let page = SignInPage {
            csrf: csrf.clone(),
            username: username.clone(),
            error: Some(text.to_string()),
        };
        render(status, &page)
    };
    match check {
        Ok(SignInCheck::Ok(secrets)) if secrets.user.is_admin => {
            tracing::info!(user = %secrets.user.username, "admin signed in");
            if let Err(err) = session::end_presented_session(&state, &headers).await {
                return server_error(&err);
            }
            signed_in(&state, *secrets, ip).await
        }
        Ok(SignInCheck::Ok(secrets)) => {
            if let Err(err) = not_admin(&state, &secrets.user, ip).await {
                return server_error(&err);
            }
            error(StatusCode::FORBIDDEN, "This account is not an admin.")
        }
        Ok(SignInCheck::Disabled) => error(StatusCode::FORBIDDEN, "This account is disabled."),
        Ok(SignInCheck::WrongCredentials) => error(
            StatusCode::UNAUTHORIZED,
            "Wrong username, password or code.",
        ),
        Ok(SignInCheck::TotpRequired) => error(
            StatusCode::UNAUTHORIZED,
            "Enter the code from your authenticator.",
        ),
        Ok(SignInCheck::TotpEnrolment {
            token,
            secret,
            username,
        }) => match TotpSecret::from_bytes(secret) {
            Ok(secret) => render(
                StatusCode::OK,
                &SignInEnrolPage {
                    csrf,
                    totp: TotpView::new(&username, &secret),
                    username,
                    token,
                    error: None,
                },
            ),
            Err(_) => server_error(&StoreError::Corrupt("enrolment secret")),
        },
        Ok(SignInCheck::DirectoryUnavailable) => {
            error(StatusCode::SERVICE_UNAVAILABLE, DIRECTORY_DOWN)
        }
        Ok(SignInCheck::Throttled { retry_after } | SignInCheck::TotpLocked { retry_after }) => {
            error(
                StatusCode::TOO_MANY_REQUESTS,
                &format!("Too many attempts. Wait {retry_after} seconds, then try again."),
            )
        }
        Err(err) => server_error(&err),
    }
}

#[derive(Deserialize)]
pub struct EnrolForm {
    #[serde(default)]
    token: String,
    #[serde(default)]
    code: String,
}

/// `POST /admin/signin/enrol`: the code that proves the new authenticator;
/// completes the sign-in. A wrong code re-renders this page while the token
/// lives (five wrong codes spend it, then the admin signs in again).
pub async fn signin_enrol(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    PublicPost { form, csrf }: PublicPost<EnrolForm>,
) -> Response {
    let again = |status: StatusCode, text: &str| {
        let page = SignInPage {
            csrf: csrf.clone(),
            username: String::new(),
            error: Some(text.to_string()),
        };
        render(status, &page)
    };
    let (key, now) = (signin::ip_key(ip), state.now());
    match state
        .db()
        .run(move |conn| signin::check_key(conn, &key, SIGN_IN_BACKOFF, now))
        .await
    {
        Ok(Ok(())) => {}
        Ok(Err(retry_after)) => return too_many(retry_after),
        Err(err) => return server_error(&err),
    }
    match signin::complete_enrolment(&state, ip, &form.token, form.code.trim(), true).await {
        Ok(Some(SignInCheck::Ok(secrets))) if secrets.user.is_admin => {
            tracing::info!(user = %secrets.user.username, "admin enrolled an authenticator and signed in");
            if let Err(err) = session::end_presented_session(&state, &headers).await {
                return server_error(&err);
            }
            signed_in(&state, *secrets, ip).await
        }
        Ok(Some(SignInCheck::Ok(secrets))) => {
            if let Err(err) = not_admin(&state, &secrets.user, ip).await {
                return server_error(&err);
            }
            again(StatusCode::FORBIDDEN, "This account is not an admin.")
        }
        Ok(Some(SignInCheck::Disabled)) => {
            again(StatusCode::FORBIDDEN, "This account is disabled.")
        }
        Ok(Some(_)) => {
            // A wrong code leaves the token alive (up to five times): show
            // the same page and key again. The token is only in the POST body.
            let hash = halo_server_auth::hash_token(&form.token);
            let now = state.now();
            let live = state
                .db()
                .run(move |conn| -> Result<_, StoreError> {
                    let Some((user_id, secret)) = store::find_enrolment(conn, &hash, now)? else {
                        return Ok(None);
                    };
                    Ok(store::user_secrets(conn, user_id)?
                        .map(|u| (u.user.username.to_string(), secret)))
                })
                .await;
            match live {
                Ok(Some((username, secret))) => match TotpSecret::from_bytes(secret) {
                    Ok(secret) => render(
                        StatusCode::UNAUTHORIZED,
                        &SignInEnrolPage {
                            csrf,
                            totp: TotpView::new(&username, &secret),
                            username,
                            token: form.token,
                            error: Some("That code didn't work. Try again.".into()),
                        },
                    ),
                    Err(_) => server_error(&StoreError::Corrupt("enrolment secret")),
                },
                Ok(None) => again(
                    StatusCode::UNAUTHORIZED,
                    "That code didn't work too many times. Sign in again to get a new key.",
                ),
                Err(err) => server_error(&err),
            }
        }
        Ok(None) => again(
            StatusCode::UNAUTHORIZED,
            "That setup link expired or was used. Sign in again.",
        ),
        Err(err) => server_error(&err),
    }
}

/// `POST /admin/signout`.
pub async fn signout(
    State(state): State<AppState>,
    axum::Extension(flashes): axum::Extension<super::Flashes>,
    AdminPost { auth, .. }: AdminPost<NoFields>,
) -> Response {
    flashes.forget(&auth.session_key());
    match auth.end(&state).await {
        Ok(cookie) => see_other(session::SIGN_IN_PATH, Some(cookie)),
        Err(err) => server_error(&err),
    }
}

// ---- Setup (first admin, reset-admin) ----

#[derive(Template)]
#[template(path = "setup.html")]
pub(crate) struct SetupPage {
    pub first_admin: bool,
    /// The admin being reset, or what was typed for the first admin.
    pub username: String,
    pub token: String,
    pub csrf: String,
    pub totp: TotpView,
    pub error: Option<String>,
}

#[derive(Deserialize)]
pub struct SetupQuery {
    #[serde(default)]
    token: String,
}

/// Throttles link lookups per client IP, like the API's invite lookups.
/// `Some` is the page to return instead.
pub(crate) async fn check_link_throttle(
    state: &AppState,
    ip: std::net::IpAddr,
) -> Option<Response> {
    let (key, now) = (signin::invite_ip_key(ip), state.now());
    match state
        .db()
        .run(move |conn| signin::check_key(conn, &key, SIGN_IN_BACKOFF, now))
        .await
    {
        Ok(Ok(())) => None,
        Ok(Err(retry_after)) => Some(too_many(retry_after)),
        Err(err) => Some(server_error(&err)),
    }
}

/// Counts a bad link against the client IP and returns the "invalid link" page.
pub(crate) async fn invalid_link(state: &AppState, ip: std::net::IpAddr) -> Response {
    let (key, now) = (signin::invite_ip_key(ip), state.now());
    if let Err(err) = state
        .db()
        .run(move |conn| signin::fail_key(conn, &key, SIGN_IN_BACKOFF, now))
        .await
    {
        return server_error(&err);
    }
    message_page(
        StatusCode::NOT_FOUND,
        "Link not valid",
        "This link is invalid, used or expired. Ask an admin for a new one.",
        None,
    )
}

/// `GET /admin/setup?token=…`: the first-run page, or a `reset-admin` link.
pub async fn setup_page(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Query(SetupQuery { token }): Query<SetupQuery>,
) -> Response {
    if let Some(page) = check_link_throttle(&state, ip).await {
        return page;
    }
    let target = match admin::check_setup_token(&state, &token).await {
        Ok(target) => target,
        Err(AdminError::InvalidLink) => return invalid_link(&state, ip).await,
        Err(err) => return service_error_page(&err),
    };
    let (csrf, cookie) = session::form_token(&state, &headers);
    let (first_admin, username) = match target {
        SetupTarget::FirstAdmin => (true, String::new()),
        SetupTarget::ResetAdmin { username, .. } => (false, username),
    };
    let totp = TotpView::new(
        if first_admin { "admin" } else { &username },
        &TotpSecret::generate(),
    );
    let page = SetupPage {
        first_admin,
        username,
        token,
        csrf,
        totp,
        error: None,
    };
    session::with_cookie(render(StatusCode::OK, &page), cookie)
}

#[derive(Deserialize)]
pub struct SetupForm {
    #[serde(default)]
    token: String,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    password: String,
    #[serde(default)]
    confirm: String,
    #[serde(default)]
    secret: String,
    #[serde(default)]
    code: String,
}

/// `POST /admin/setup`: creates the first admin or resets one, then
/// redirects to the done page (sign-in needs the authenticator's next code).
pub async fn setup(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    PublicPost { form, csrf }: PublicPost<SetupForm>,
) -> Response {
    if let Some(page) = check_link_throttle(&state, ip).await {
        return page;
    }
    let target = match admin::check_setup_token(&state, &form.token).await {
        Ok(target) => target,
        Err(AdminError::InvalidLink) => return invalid_link(&state, ip).await,
        Err(err) => return service_error_page(&err),
    };
    let Ok(secret) = TotpSecret::from_base32(&form.secret) else {
        return message_page(
            StatusCode::BAD_REQUEST,
            "Bad request",
            "The form was incomplete. Open the link again.",
            None,
        );
    };
    let (first_admin, username) = match &target {
        SetupTarget::FirstAdmin => (true, form.username.clone().unwrap_or_default()),
        SetupTarget::ResetAdmin { username, .. } => (false, username.clone()),
    };
    let again = |status: StatusCode, error: String| {
        let page = SetupPage {
            first_admin,
            username: username.clone(),
            token: form.token.clone(),
            csrf: csrf.clone(),
            totp: TotpView::new(if first_admin { "admin" } else { &username }, &secret),
            error: Some(error),
        };
        render(status, &page)
    };
    if form.password != form.confirm {
        return again(
            StatusCode::BAD_REQUEST,
            "The passwords don't match.".to_string(),
        );
    }
    let name = first_admin.then_some(username.trim());
    match admin::complete_setup(
        &state,
        &form.token,
        name,
        &form.password,
        &secret,
        form.code.trim(),
    )
    .await
    {
        Ok(_) if first_admin => see_other("/admin/setup/done", None),
        Ok(_) => see_other("/admin/setup/done?reset=1", None),
        Err(AdminError::InvalidLink) => invalid_link(&state, ip).await,
        Err(err) if error_status(&err) == StatusCode::INTERNAL_SERVER_ERROR => {
            service_error_page(&err)
        }
        Err(err) => again(error_status(&err), error_text(&err)),
    }
}

#[derive(Deserialize)]
pub struct DoneQuery {
    #[serde(default)]
    reset: Option<String>,
}

/// What the setup done page says. The code entered during setup is used up,
/// so signing in needs the authenticator's next one.
pub(crate) const SETUP_DONE: &str = "The admin account is ready. Sign in with your password and \
    the next code your authenticator shows: the code you just entered can't be used again.";
pub(crate) const RESET_DONE: &str = "The password and authenticator are reset, the account is \
    enabled and its devices are signed out. Sign in with the new password and the next code your \
    authenticator shows: the code you just entered can't be used again.";

/// `GET /admin/setup/done`: after setup or a reset.
pub async fn setup_done(Query(DoneQuery { reset }): Query<DoneQuery>) -> Response {
    let (title, message) = if reset.is_some() {
        ("Admin reset", RESET_DONE)
    } else {
        ("Admin created", SETUP_DONE)
    };
    message_page(
        StatusCode::OK,
        title,
        message,
        Some((session::SIGN_IN_PATH, "Sign in")),
    )
}
