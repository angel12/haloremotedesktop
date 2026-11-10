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
    /// A busy or locked database is `unavailable` (503): try again. A full
    /// membership log is `log_invalid`. Everything else is a server fault.
    fn from(err: StoreError) -> Self {
        if err.is_busy() {
            tracing::warn!("database busy: {err}");
            return Failure::new(ErrorCode::Unavailable, "the database is busy; try again");
        }
        if matches!(err, StoreError::LogFull) {
            return Failure::new(ErrorCode::LogInvalid, err.to_string());
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sqlite(code: i32) -> StoreError {
        StoreError::Sql(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(code),
            None,
        ))
    }

    #[test]
    fn busy_and_locked_databases_are_unavailable_not_internal() {
        for code in [rusqlite::ffi::SQLITE_BUSY, rusqlite::ffi::SQLITE_LOCKED] {
            let failure = Failure::from(sqlite(code));
            assert_eq!(failure.code(), ErrorCode::Unavailable);
            assert_eq!(failure.0.code.http_status(), 503);
        }
        // Another failure stays a server fault.
        let failure = Failure::from(sqlite(rusqlite::ffi::SQLITE_CORRUPT));
        assert_eq!(failure.code(), ErrorCode::Internal);
    }

    #[test]
    fn a_full_log_is_log_invalid_with_its_message() {
        let failure = Failure::from(StoreError::LogFull);
        assert_eq!(failure.code(), ErrorCode::LogInvalid);
        assert_eq!(failure.0.message, "the member log is full");
    }
}
