//! Extractors: JSON bodies with API-shaped errors, the client IP behind
//! trusted proxies, and the bearer access token.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, FromRequest, FromRequestParts, Request};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, StatusCode};
use halo_server_api::ErrorCode;
use halo_server_auth::hash_token;
use serde::de::DeserializeOwned;
use uuid::Uuid;

use super::Failure;
use crate::{store, AppState, Config};

/// `Json<T>` whose rejections are `{ code, message }`: 413
/// `payload_too_large` over the body limit, 400 `bad_request` otherwise.
pub struct ApiJson<T>(pub T);

impl<S, T> FromRequest<S> for ApiJson<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = Failure;

    async fn from_request(req: Request, state: &S) -> Result<Self, Failure> {
        match axum::Json::<T>::from_request(req, state).await {
            Ok(axum::Json(value)) => Ok(ApiJson(value)),
            Err(rejection) => Err(json_failure(&rejection)),
        }
    }
}

fn json_failure(rejection: &JsonRejection) -> Failure {
    if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
        Failure::new(ErrorCode::PayloadTooLarge, "request body is over 16 MiB")
    } else {
        Failure::bad_request(rejection.body_text())
    }
}

/// The caller's address: the TCP peer, or, when the peer is a trusted
/// proxy, the address it forwarded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientIp(pub IpAddr);

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Failure> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |info| info.0.ip());
        Ok(ClientIp(client_ip(peer, &parts.headers, state.config())))
    }
}

/// `X-Forwarded-For` is read right to left, skipping trusted proxies; the
/// first untrusted address is the client. If every entry is trusted, the
/// rightmost one (the address the nearest proxy saw itself, which a client
/// can't forge) is used. `X-Real-IP` is the fallback. Entries may carry a
/// port (`1.2.3.4:5678`, `[2001:db8::1]:443`) or brackets. Headers from
/// untrusted peers are ignored.
pub fn client_ip(peer: IpAddr, headers: &HeaderMap, config: &Config) -> IpAddr {
    if !config.is_trusted_proxy(peer) {
        return peer;
    }
    let forwarded: Vec<IpAddr> = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(parse_forwarded)
        .collect();
    if let Some(ip) = forwarded
        .iter()
        .rev()
        .find(|ip| !config.is_trusted_proxy(**ip))
    {
        return *ip;
    }
    if let Some(nearest) = forwarded.last() {
        return *nearest;
    }
    headers
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .and_then(parse_forwarded)
        .unwrap_or(peer)
}

/// One forwarded address: bare, `ip:port`, `[v6]` or `[v6]:port`.
fn parse_forwarded(text: &str) -> Option<IpAddr> {
    let text = text.trim();
    if let Ok(ip) = text.parse::<IpAddr>() {
        return Some(ip);
    }
    if let Ok(addr) = text.parse::<SocketAddr>() {
        return Some(addr.ip());
    }
    text.strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .and_then(|inner| inner.parse().ok())
}

/// The device behind a valid `Authorization: Bearer <access token>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Authed {
    pub user_id: Uuid,
    pub device_id: Uuid,
    /// The access token's SHA-256 hash: a break-glass proof is bound to it.
    pub token_hash: [u8; 32],
}

impl FromRequestParts<AppState> for Authed {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Failure> {
        let token = parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::trim)
            .ok_or_else(Failure::unauthorized)?
            .to_string();
        authenticate_access(state, &token)
            .await?
            .ok_or_else(Failure::unauthorized)
    }
}

/// Resolves an access token to its device, if it's live.
pub async fn authenticate_access(state: &AppState, token: &str) -> Result<Option<Authed>, Failure> {
    let hash = hash_token(token);
    let now = state.now();
    let owner = state
        .db()
        .run(move |conn| store::access_token_owner(conn, &hash, now))
        .await?;
    Ok(owner.map(|o| Authed {
        user_id: o.user_id,
        device_id: o.device_id,
        token_hash: hash.0,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn config() -> Config {
        Config::parse("trusted_proxies = [\"172.16.0.0/12\", \"10.0.0.1\"]").unwrap()
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(*name, HeaderValue::from_str(value).unwrap());
        }
        map
    }

    #[test]
    fn untrusted_peers_cannot_spoof() {
        let peer: IpAddr = "203.0.113.9".parse().unwrap();
        let h = headers(&[("x-forwarded-for", "1.2.3.4"), ("x-real-ip", "1.2.3.4")]);
        assert_eq!(client_ip(peer, &h, &config()), peer);
    }

    #[test]
    fn trusted_proxies_forward_the_rightmost_untrusted_address() {
        let proxy: IpAddr = "172.18.0.2".parse().unwrap();
        let h = headers(&[("x-forwarded-for", "6.6.6.6, 198.51.100.7, 10.0.0.1")]);
        assert_eq!(
            client_ip(proxy, &h, &config()),
            "198.51.100.7".parse::<IpAddr>().unwrap()
        );
        let h = headers(&[("x-real-ip", "198.51.100.8")]);
        assert_eq!(
            client_ip(proxy, &h, &config()),
            "198.51.100.8".parse::<IpAddr>().unwrap()
        );
        let h = headers(&[("x-forwarded-for", "172.17.0.1")]);
        assert_eq!(
            client_ip(proxy, &h, &config()),
            "172.17.0.1".parse::<IpAddr>().unwrap()
        );
        assert_eq!(client_ip(proxy, &HeaderMap::new(), &config()), proxy);
    }

    #[test]
    fn all_trusted_chains_use_the_nearest_entry_not_the_client_supplied_one() {
        let proxy: IpAddr = "172.18.0.2".parse().unwrap();
        // The client on the trusted network prepended a made-up entry.
        let h = headers(&[("x-forwarded-for", "172.20.9.9, 172.17.0.5")]);
        assert_eq!(
            client_ip(proxy, &h, &config()),
            "172.17.0.5".parse::<IpAddr>().unwrap()
        );
    }

    #[test]
    fn ports_and_brackets_are_stripped() {
        let proxy: IpAddr = "172.18.0.2".parse().unwrap();
        let h = headers(&[("x-forwarded-for", "198.51.100.7:51234")]);
        assert_eq!(
            client_ip(proxy, &h, &config()),
            "198.51.100.7".parse::<IpAddr>().unwrap()
        );
        let h = headers(&[("x-forwarded-for", "[2001:db8::7]:443, 10.0.0.1")]);
        assert_eq!(
            client_ip(proxy, &h, &config()),
            "2001:db8::7".parse::<IpAddr>().unwrap()
        );
        let h = headers(&[("x-real-ip", "[2001:db8::8]")]);
        assert_eq!(
            client_ip(proxy, &h, &config()),
            "2001:db8::8".parse::<IpAddr>().unwrap()
        );
    }
}
