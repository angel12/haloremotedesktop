//! The kvmd HTTP calls Halo makes: one HTTP/1.1 request per fresh TLS
//! connection, each one checked against the certificate accepted earlier.

use std::fmt;
use std::time::Duration;

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper::header::{HeaderMap, HeaderValue, CONNECTION, CONTENT_TYPE, COOKIE, HOST, SET_COOKIE};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use tokio::time::Instant;
use zeroize::Zeroizing;

use crate::input::normalize_newlines;
use crate::tls::{self, TlsStream};
use crate::{from_set_cookie, AuthToken, PiKvmError};

/// The largest reply body read (kvmd's replies here are small; this only
/// stops a broken or hostile server filling memory).
pub const MAX_BODY: usize = 1024 * 1024;

/// How long each call (connect, send and read) may take by default.
const CALL_TIMEOUT: Duration = Duration::from_secs(15);

const LOGIN: &str = "/api/auth/login";
const LOGOUT: &str = "/api/auth/logout";
const PRINT: &str = "/api/hid/print";

/// A KVM's kvmd, reached by name and port. Cheap to clone; holds no
/// connection and no credentials.
#[derive(Clone)]
pub struct Kvm {
    host: String,
    port: u16,
    /// The certificate fingerprint the user accepted; every connection must present it.
    accepted_sha256: String,
    timeout: Duration,
}

impl fmt::Debug for Kvm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Kvm")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("accepted_sha256", &self.accepted_sha256)
            .finish()
    }
}

/// What a call needs of its reply.
struct Reply {
    status: u16,
    headers: HeaderMap,
    /// Read (bounded) for every call; only the capture feature looks at it.
    #[cfg_attr(not(feature = "capture"), allow(dead_code))]
    body: Bytes,
}

impl Kvm {
    pub fn new(host: impl Into<String>, port: u16, accepted_sha256: String) -> Self {
        Self {
            host: host.into(),
            port,
            accepted_sha256,
            timeout: CALL_TIMEOUT,
        }
    }

    /// Limits each call (and each WebSocket upgrade) to `timeout`.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub(crate) fn port(&self) -> u16 {
        self.port
    }

    pub(crate) fn timeout(&self) -> Duration {
        self.timeout
    }

    /// A fresh TLS connection that must present the accepted certificate.
    pub(crate) async fn connect(&self) -> Result<TlsStream, PiKvmError> {
        let (tls, _) = tls::open(
            &self.host,
            self.port,
            self.timeout,
            Some(&self.accepted_sha256),
        )
        .await?;
        Ok(tls)
    }

    /// The `Host` header value: the name, with brackets round an IPv6 address.
    fn host_header(&self) -> String {
        format!("{}:{}", self.bracketed_host(), self.port)
    }

    /// The host as it appears in a URL authority.
    pub(crate) fn bracketed_host(&self) -> String {
        if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        }
    }

    /// Signs in with `POST /api/auth/login` and returns the `auth_token`
    /// cookie. A refused user name or password is `BadCredentials`.
    pub async fn login(&self, user: &str, password: &str) -> Result<AuthToken, PiKvmError> {
        // Built before any await: the serializer isn't `Send`. It holds the password.
        let form = Zeroizing::new({
            let mut form = form_urlencoded::Serializer::new(String::new());
            form.append_pair("user", user);
            form.append_pair("passwd", password);
            form.append_pair("expire", "0");
            form.finish()
        });
        let reply = self
            .call(
                Method::POST,
                LOGIN,
                None,
                Some((
                    "application/x-www-form-urlencoded",
                    Bytes::from(form.as_bytes().to_vec()),
                )),
            )
            .await?;
        match reply.status {
            200 => reply
                .headers
                .get_all(SET_COOKIE)
                .iter()
                .filter_map(|value| value.to_str().ok())
                .find_map(from_set_cookie)
                .ok_or_else(|| PiKvmError::Protocol(format!("{LOGIN}: no auth_token cookie"))),
            401 | 403 => Err(PiKvmError::BadCredentials),
            status => Err(PiKvmError::Http {
                endpoint: LOGIN,
                status,
            }),
        }
    }

    /// Ends the session with `POST /api/auth/logout`, so the token stops
    /// working on the KVM.
    pub async fn logout(&self, token: &AuthToken) -> Result<(), PiKvmError> {
        let reply = self.call(Method::POST, LOGOUT, Some(token), None).await?;
        expect_ok(&reply, LOGOUT)
    }

    /// Types `text` on the target with `POST /api/hid/print?limit=0`, line
    /// ends as `\n`. `BadCredentials` means the token has expired.
    pub async fn print(&self, token: &AuthToken, text: &str) -> Result<(), PiKvmError> {
        let body = Bytes::from(normalize_newlines(text).into_bytes());
        let reply = self
            .call(
                Method::POST,
                &format!("{PRINT}?limit=0"),
                Some(token),
                Some(("text/plain; charset=utf-8", body)),
            )
            .await?;
        expect_ok(&reply, PRINT)
    }

    /// The status and body of `GET {path}`, whatever the status, for
    /// recording fixtures.
    #[cfg(feature = "capture")]
    pub async fn get_raw(
        &self,
        token: &AuthToken,
        path: &str,
    ) -> Result<(u16, Vec<u8>), PiKvmError> {
        let reply = self.call(Method::GET, path, Some(token), None).await?;
        Ok((reply.status, reply.body.to_vec()))
    }

    /// Sends one request on a new connection and returns the reply's status
    /// and headers (and body, which only the capture feature reads); the body
    /// is read, bounded.
    async fn call(
        &self,
        method: Method,
        path_and_query: &str,
        token: Option<&AuthToken>,
        body: Option<(&'static str, Bytes)>,
    ) -> Result<Reply, PiKvmError> {
        let deadline = Instant::now() + self.timeout;
        let tls = self.connect().await?;
        tokio::time::timeout_at(
            deadline,
            self.exchange(tls, method, path_and_query, token, body),
        )
        .await
        .map_err(|_| PiKvmError::Timeout)?
    }

    async fn exchange<S>(
        &self,
        stream: S,
        method: Method,
        path_and_query: &str,
        token: Option<&AuthToken>,
        body: Option<(&'static str, Bytes)>,
    ) -> Result<Reply, PiKvmError>
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(protocol)?;
        // Dropping a request (timeout or cancellation) must also close its socket.
        let _connection = AbortOnDrop(tokio::spawn(async move {
            let _ = conn.await;
        }));

        let mut request = Request::builder()
            .method(method)
            .uri(path_and_query)
            .header(HOST, self.host_header())
            .header(CONNECTION, "close");
        if let Some(token) = token {
            request = request.header(COOKIE, cookie_header(token)?);
        }
        let body = match body {
            Some((content_type, bytes)) => {
                request = request.header(CONTENT_TYPE, content_type);
                bytes
            }
            None => Bytes::new(),
        };
        let request = request
            .body(Full::new(body))
            .map_err(|_| PiKvmError::Protocol("bad request".into()))?;

        let reply = sender.send_request(request).await.map_err(protocol)?;
        let (parts, body) = reply.into_parts();
        let body = Limited::new(body, MAX_BODY)
            .collect()
            .await
            .map_err(|_| PiKvmError::Protocol("the reply was too large or cut short".into()))?
            .to_bytes();
        Ok(Reply {
            status: parts.status.as_u16(),
            headers: parts.headers,
            body,
        })
    }
}

/// The `Cookie` header for a signed-in call, marked so it isn't logged.
pub(crate) fn cookie_header(token: &AuthToken) -> Result<HeaderValue, PiKvmError> {
    let mut value = HeaderValue::from_str(&format!("auth_token={}", token.as_str()))
        .map_err(|_| PiKvmError::Protocol("the token isn't valid in a header".into()))?;
    value.set_sensitive(true);
    Ok(value)
}

/// 2xx is success; 401 and 403 mean the token no longer works.
fn expect_ok(reply: &Reply, endpoint: &'static str) -> Result<(), PiKvmError> {
    match reply.status {
        200..=299 => Ok(()),
        401 | 403 => Err(PiKvmError::BadCredentials),
        status => Err(PiKvmError::Http { endpoint, status }),
    }
}

/// A failed HTTP exchange; the cause is the connection, not kvmd's answer.
fn protocol(e: hyper::Error) -> PiKvmError {
    if e.is_incomplete_message() || e.is_closed() || e.is_canceled() {
        PiKvmError::Closed
    } else {
        PiKvmError::Protocol("unexpected HTTP reply".into())
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}
