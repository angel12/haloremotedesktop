use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use halo_server_api::{ApiError, ErrorCode};

use crate::StoreError;

/// An API error response: the status follows the code
/// ([`ErrorCode::http_status`]), the body is `{ code, message }`.
#[derive(Debug)]
pub struct Failure(pub ApiError);

impl Failure {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Failure(ApiError::new(code, message))
    }

    pub fn retry_after(code: ErrorCode, message: impl Into<String>, secs: u64) -> Self {
        Failure(ApiError {
            retry_after: Some(secs),
            ..ApiError::new(code, message)
        })
    }

    pub fn code(&self) -> ErrorCode {
        self.0.code
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Failure::new(ErrorCode::BadRequest, message)
    }

    pub fn not_found() -> Self {
        Failure::new(ErrorCode::NotFound, "not found")
    }

    pub fn unauthorized() -> Self {
        Failure::new(ErrorCode::Unauthorized, "missing or expired access token")
    }

    pub fn internal() -> Self {
        Failure::new(ErrorCode::Internal, "internal server error")
    }
}

impl From<StoreError> for Failure {
    fn from(err: StoreError) -> Self {
        tracing::error!("store error: {err}");
        Failure::internal()
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.0.code.http_status())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let retry = self.0.retry_after;
        let mut response = (status, Json(self.0)).into_response();
        if let Some(secs) = retry {
            if let Ok(value) = HeaderValue::from_str(&secs.to_string()) {
                response.headers_mut().insert("retry-after", value);
            }
        }
        response
    }
}
