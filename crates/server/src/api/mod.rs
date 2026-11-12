//! The HTTP app: `/api/v1`, `/healthz`, the `Halo-Api` header on every
//! response and the 16 MiB body limit.

mod activity;
mod auth;
mod directory;
mod error;
pub mod extract;
mod members;
pub(crate) mod recovery;
mod rotations;
pub mod stream;
mod vaults;

use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::Router;
use halo_server_api::{ErrorCode, API_VERSION, MAX_BODY_BYTES};

pub use error::Failure;

use crate::{AppState, StoreError};

/// The `/api/v1` routes, relative to that prefix.
fn api_routes() -> Router<AppState> {
    Router::new()
        .route("/auth/signin", post(auth::signin))
        .route("/auth/signin/enrol", post(auth::enrol))
        .route("/auth/refresh", post(auth::refresh))
        .route("/auth/signout", post(auth::signout))
        .route("/invite/{token}", get(auth::invite))
        .route("/me/password", post(auth::change_password))
        .route("/me/activity", get(activity::activity))
        .route("/me/device", patch(auth::rename_device))
        .route("/me/keypair", get(auth::get_keypair).put(auth::put_keypair))
        .route("/me/keypair/passphrase", post(auth::update_passphrase))
        .route("/me/keypair/recovery", post(auth::update_recovery_wrap))
        .route(
            "/me/recovery-request",
            get(recovery::my_request)
                .post(recovery::create_request)
                .delete(recovery::cancel_request),
        )
        .route(
            "/recovery/key",
            get(recovery::get_key).put(recovery::put_key),
        )
        .route("/recovery/successor", post(recovery::successor))
        .route("/recovery/holders", get(recovery::holders))
        .route("/recovery/holders/{user}", put(recovery::share))
        .route("/recovery/seed", get(recovery::seed))
        .route("/recovery/challenge", post(recovery::challenge))
        .route("/recovery/challenge/answer", post(recovery::answer))
        .route("/recovery/requests", get(recovery::requests))
        .route("/recovery/requests/{id}/approve", post(recovery::approve))
        .route("/recovery/requests/{id}/deny", post(recovery::deny))
        .route("/recovery/pending", get(recovery::pending))
        .route("/recovery/vaults/{vault}/material", get(recovery::material))
        .route("/recovery/vaults/{vault}/recover", post(recovery::recover))
        .route("/users/{id}/key-reset", get(recovery::key_reset))
        .route("/stream", get(stream::stream))
        .route("/users", get(members::users))
        .route("/vaults", get(vaults::list).post(vaults::create))
        .route("/vaults/{vault}", delete(vaults::delete))
        .route("/vaults/{vault}/changes", get(vaults::changes))
        .route("/vaults/{vault}/records", post(vaults::push))
        .route(
            "/vaults/{vault}/log",
            get(members::log).post(members::append),
        )
        .route("/vaults/{vault}/members", get(members::members))
        .route(
            "/vaults/{vault}/pending-recovers",
            get(recovery::manager_pending),
        )
        .route("/vaults/{vault}/escrow", put(recovery::put_escrow))
        .route("/vaults/{vault}/rules", get(directory::rules))
        .route(
            "/vaults/{vault}/pending-grants",
            get(directory::pending_grants),
        )
        .route("/directory/groups", get(directory::groups))
        .route("/vaults/{vault}/leave", post(members::leave))
        .route("/vaults/{vault}/rotations", post(rotations::start))
        .route(
            "/vaults/{vault}/rotations/{rotation}",
            delete(rotations::abandon),
        )
        .route(
            "/vaults/{vault}/rotations/{rotation}/records",
            put(rotations::stage),
        )
        .route(
            "/vaults/{vault}/rotations/{rotation}/commit",
            post(rotations::commit),
        )
}

/// The whole app. Equivalent to `app_with(state, Router::new())`.
pub fn app(state: AppState) -> Router {
    app_with(state, Router::new())
}

/// The app plus `extra` routes (the web admin in plan S2), all sharing the
/// `Halo-Api` header, the body limit and the JSON 404 fallback.
pub fn app_with(state: AppState, extra: Router<AppState>) -> Router {
    Router::new()
        .nest("/api/v1", api_routes())
        .route("/healthz", get(healthz))
        .merge(extra)
        .fallback(not_found)
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(axum::middleware::map_response(add_api_header))
        .with_state(state)
}

/// `halo_server_api::API_VERSION_HEADER` in the lower case `HeaderName` needs.
const HEADER: &str = "halo-api";

async fn add_api_header(mut response: Response) -> Response {
    if let Ok(value) = HeaderValue::from_str(&API_VERSION.to_string()) {
        response
            .headers_mut()
            .insert(HeaderName::from_static(HEADER), value);
    }
    response
}

async fn not_found() -> Failure {
    Failure::not_found()
}

/// `GET /healthz`: 200 when the database answers.
async fn healthz(State(state): State<AppState>) -> Response {
    let ok = state
        .db()
        .run(|conn| -> Result<i64, StoreError> {
            Ok(conn.query_row("SELECT 1", [], |row| row.get(0))?)
        })
        .await;
    match ok {
        Ok(1) => (StatusCode::OK, "ok").into_response(),
        _ => Failure::new(ErrorCode::Unavailable, "database unavailable").into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_constant_matches_the_api_crate() {
        assert_eq!(
            HEADER,
            halo_server_api::API_VERSION_HEADER.to_ascii_lowercase()
        );
    }
}
