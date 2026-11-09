//! The public invite page, `/invite/{token}`: the invited user chooses a
//! password and enrols TOTP, then sees how to sign in from the app.

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use halo_server_auth::TotpSecret;
use serde::Deserialize;

use super::qr::TotpView;
use super::session::{self, PublicPost};
use super::setup::{check_link_throttle, invalid_link};
use super::{error_status, error_text, render, service_error_page};
use crate::admin::{self, AdminError};
use crate::api::extract::ClientIp;
use crate::AppState;

#[derive(Template)]
#[template(path = "invite.html")]
pub(crate) struct InvitePage {
    pub username: String,
    pub server: String,
    pub token: String,
    pub csrf: String,
    pub totp: TotpView,
    pub error: Option<String>,
}

#[derive(Template)]
#[template(path = "invite_done.html")]
pub(crate) struct InviteDonePage {
    pub username: String,
    pub server: String,
}

/// `GET /invite/{token}`.
pub async fn page(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Path(token): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Some(page) = check_link_throttle(&state, ip).await {
        return page;
    }
    let user = match admin::invite_target(&state, &token).await {
        Ok(user) => user,
        Err(AdminError::InvalidLink) => return invalid_link(&state, ip).await,
        Err(err) => return service_error_page(&err),
    };
    let (csrf, cookie) = session::form_token(&state, &headers);
    let page = InvitePage {
        totp: TotpView::new(&user.username, &TotpSecret::generate()),
        username: user.username,
        server: state.public_url().to_string(),
        token,
        csrf,
        error: None,
    };
    session::with_cookie(render(StatusCode::OK, &page), cookie)
}

#[derive(Deserialize)]
pub struct InviteForm {
    #[serde(default)]
    password: String,
    #[serde(default)]
    confirm: String,
    #[serde(default)]
    secret: String,
    #[serde(default)]
    code: String,
}

#[derive(Deserialize)]
pub struct DoneQuery {
    #[serde(default)]
    user: String,
}

/// `GET /invite/done?user=…`: how to sign in from the app. It shows only the
/// public URL and the name in the query, so it needs no token.
pub async fn done(
    State(state): State<AppState>,
    Query(DoneQuery { user }): Query<DoneQuery>,
) -> Response {
    render(
        StatusCode::OK,
        &InviteDonePage {
            username: user,
            server: state.public_url().to_string(),
        },
    )
}

/// `POST /invite/{token}`: sets the password and TOTP, uses up the link and
/// redirects to the done page.
pub async fn complete(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Path(token): Path<String>,
    PublicPost { form, csrf }: PublicPost<InviteForm>,
) -> Response {
    if let Some(page) = check_link_throttle(&state, ip).await {
        return page;
    }
    let user = match admin::invite_target(&state, &token).await {
        Ok(user) => user,
        Err(AdminError::InvalidLink) => return invalid_link(&state, ip).await,
        Err(err) => return service_error_page(&err),
    };
    let Ok(secret) = TotpSecret::from_base32(&form.secret) else {
        return super::message_page(
            StatusCode::BAD_REQUEST,
            "Bad request",
            "The form was incomplete. Open the link again.",
            None,
        );
    };
    let server = state.public_url().to_string();
    let again = |status: StatusCode, error: String| {
        let page = InvitePage {
            username: user.username.clone(),
            server: server.clone(),
            token: token.clone(),
            csrf: csrf.clone(),
            totp: TotpView::new(&user.username, &secret),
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
    match admin::complete_invite(&state, &token, &form.password, &secret, form.code.trim()).await {
        Ok(user) => {
            let query =
                serde_urlencoded::to_string([("user", user.username.as_str())]).unwrap_or_default();
            super::setup::see_other(&format!("/invite/done?{query}"), None)
        }
        Err(AdminError::InvalidLink) => invalid_link(&state, ip).await,
        Err(err) if error_status(&err) == StatusCode::INTERNAL_SERVER_ERROR => {
            service_error_page(&err)
        }
        Err(err) => again(error_status(&err), error_text(&err)),
    }
}
