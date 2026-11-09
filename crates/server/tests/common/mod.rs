//! Helpers shared by the API tests.
#![allow(dead_code)]

pub mod browser;

use halo_server::testing::{TestServer, TestUser};
use halo_server_api::{ApiError, DeviceInfo, ErrorCode, SignInRequest, SignInResponse};
use reqwest::{Client, Response, StatusCode};

pub fn client() -> Client {
    Client::new()
}

pub fn sign_in_request(server: &TestServer, user: &TestUser) -> SignInRequest {
    SignInRequest {
        username: user.username.clone(),
        password: user.password.clone(),
        totp: server.totp(user),
        device: DeviceInfo {
            name: "Test Mac".into(),
            platform: "macOS".into(),
        },
    }
}

pub async fn sign_in(server: &TestServer, user: &TestUser) -> SignInResponse {
    let resp = client()
        .post(server.api("/auth/signin"))
        .json(&sign_in_request(server, user))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    resp.json().await.unwrap()
}

/// Asserts the status, the Halo-Api header and the error code.
pub async fn expect_error(resp: Response, status: u16, code: ErrorCode) -> ApiError {
    assert_eq!(resp.status().as_u16(), status);
    assert_eq!(resp.headers()["halo-api"], "1.0");
    let err: ApiError = resp.json().await.unwrap();
    assert_eq!(err.code, code, "{}", err.message);
    err
}
