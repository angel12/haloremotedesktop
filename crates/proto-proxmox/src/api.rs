//! The Proxmox VE API calls Halo makes: one HTTP/1.1 request per fresh TLS
//! connection, each one checked against the certificate accepted earlier.

use std::fmt;
use std::time::Duration;

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper::header::{HeaderValue, ACCEPT, AUTHORIZATION, CONNECTION, CONTENT_TYPE, HOST};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use tokio::time::Instant;

use crate::model::{
    parse_resources, parse_status, parse_task, parse_upid, parse_vncproxy, GuestRef, GuestStatus,
    GuestSummary, Kind, PowerAction, TaskState, VncProxy,
};
use crate::tls::{self, TlsStream};
use crate::{ApiToken, ProxmoxError};

/// The largest reply body read (Proxmox's replies are small; this only stops
/// a broken or hostile server filling memory).
pub const MAX_BODY: usize = 4 * 1024 * 1024;

/// Bounds for a container console's size (Proxmox's schema allows these).
const WIDTH: (u32, u32) = (16, 4096);
const HEIGHT: (u32, u32) = (16, 2160);

/// How long each API call (connect, send and read) may take by default.
const CALL_TIMEOUT: Duration = Duration::from_secs(15);

/// How often a task is asked whether it has finished.
const POLL: Duration = Duration::from_secs(1);

/// A Proxmox node's API, reached with one API token. Cheap to clone; holds no
/// connection.
#[derive(Clone)]
pub struct Api {
    host: String,
    port: u16,
    token: ApiToken,
    /// The certificate fingerprint the user accepted; every connection must present it.
    accepted_sha256: String,
    timeout: Duration,
    poll: Duration,
}

impl fmt::Debug for Api {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Api")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("token", &self.token)
            .field("accepted_sha256", &self.accepted_sha256)
            .finish()
    }
}

impl Api {
    pub fn new(
        host: impl Into<String>,
        port: u16,
        token: ApiToken,
        accepted_sha256: String,
    ) -> Self {
        Self {
            host: host.into(),
            port,
            token,
            accepted_sha256,
            timeout: CALL_TIMEOUT,
            poll: POLL,
        }
    }

    /// Limits each call (and the console's upgrade) to `timeout`.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// How often [`wait_task`](Self::wait_task) asks; one second unless a test says otherwise.
    pub fn with_poll_interval(mut self, poll: Duration) -> Self {
        self.poll = poll;
        self
    }

    pub(crate) fn host(&self) -> &str {
        &self.host
    }

    pub(crate) fn port(&self) -> u16 {
        self.port
    }

    pub(crate) fn token(&self) -> &ApiToken {
        &self.token
    }

    pub(crate) fn timeout(&self) -> Duration {
        self.timeout
    }

    /// A fresh TLS connection that must present the accepted certificate.
    pub(crate) async fn connect(&self) -> Result<TlsStream, ProxmoxError> {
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
        if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// Sends one request on a new connection and returns the body of a 2xx
    /// reply; any other status becomes the matching [`ProxmoxError`].
    async fn call(
        &self,
        method: Method,
        path: &str,
        form: Option<String>,
    ) -> Result<Vec<u8>, ProxmoxError> {
        let deadline = Instant::now() + self.timeout;
        tokio::time::timeout_at(deadline, self.call_once(method, path, form))
            .await
            .map_err(|_| ProxmoxError::Timeout)?
    }

    async fn call_once(
        &self,
        method: Method,
        path: &str,
        form: Option<String>,
    ) -> Result<Vec<u8>, ProxmoxError> {
        let tls = self.connect().await?;
        self.exchange(tls, method, path, form).await
    }

    async fn exchange<S>(
        &self,
        stream: S,
        method: Method,
        path: &str,
        form: Option<String>,
    ) -> Result<Vec<u8>, ProxmoxError>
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

        let mut auth = HeaderValue::from_str(self.token.header_value().as_str())
            .map_err(|_| ProxmoxError::Protocol("the API token isn't valid in a header".into()))?;
        auth.set_sensitive(true);
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api2/json{path}"))
            .header(HOST, self.host_header())
            .header(AUTHORIZATION, auth)
            .header(ACCEPT, "application/json")
            .header(CONNECTION, "close");
        if form.is_some() {
            request = request.header(CONTENT_TYPE, "application/x-www-form-urlencoded");
        }
        let body = Full::new(Bytes::from(form.unwrap_or_default()));
        let request = request
            .body(body)
            .map_err(|_| ProxmoxError::Protocol("bad request".into()))?;

        let reply = sender.send_request(request).await.map_err(protocol)?;
        let status = reply.status();
        let body = Limited::new(reply.into_body(), MAX_BODY)
            .collect()
            .await
            .map_err(|_| ProxmoxError::Protocol("the reply was too large or cut short".into()))?
            .to_bytes();
        if status.is_success() {
            Ok(body.to_vec())
        } else {
            Err(ProxmoxError::from_http(status.as_u16(), &body))
        }
    }

    /// The raw body of `GET /api2/json{path}`, for recording fixtures.
    #[cfg(feature = "capture")]
    pub async fn get_raw(&self, path: &str) -> Result<Vec<u8>, ProxmoxError> {
        self.call(Method::GET, path, None).await
    }

    /// The raw body of `POST /api2/json{path}` with a form body, for recording fixtures.
    #[cfg(feature = "capture")]
    pub async fn post_raw(&self, path: &str, form: &str) -> Result<Vec<u8>, ProxmoxError> {
        self.call(Method::POST, path, Some(form.to_owned())).await
    }

    /// `GET /nodes/{node}/{type}/{vmid}/status/current`.
    pub async fn guest_status(&self, guest: &GuestRef) -> Result<GuestStatus, ProxmoxError> {
        let path = format!("{}/status/current", guest_path(guest));
        parse_status(&self.call(Method::GET, &path, None).await?)
    }

    /// `POST …/status/{action}`; returns the task's UPID. Refuses an action the
    /// guest's kind doesn't have (reset on a container) without calling.
    pub async fn power(
        &self,
        guest: &GuestRef,
        action: PowerAction,
    ) -> Result<String, ProxmoxError> {
        if !action.allowed_for(guest.kind) {
            return Err(ProxmoxError::Protocol(
                "that power action isn't available for this guest".into(),
            ));
        }
        let path = format!("{}/status/{}", guest_path(guest), action.path());
        parse_upid(&self.call(Method::POST, &path, Some(String::new())).await?)
    }

    /// `GET /nodes/{node}/tasks/{upid}/status`.
    pub async fn task_status(&self, node: &str, upid: &str) -> Result<TaskState, ProxmoxError> {
        let path = format!("/nodes/{}/tasks/{}/status", encode(node), encode(upid));
        parse_task(&self.call(Method::GET, &path, None).await?)
    }

    /// Asks about the task every second (see [`with_poll_interval`](Self::with_poll_interval))
    /// until it has stopped; `Timeout` once `limit` has passed. A task that
    /// failed is an `Ok(Stopped { ok: false, .. })`, not an error.
    pub async fn wait_task(
        &self,
        node: &str,
        upid: &str,
        limit: Duration,
    ) -> Result<TaskState, ProxmoxError> {
        let deadline = Instant::now() + limit;
        loop {
            let state = tokio::time::timeout_at(deadline, self.task_status(node, upid))
                .await
                .map_err(|_| ProxmoxError::Timeout)??;
            if matches!(state, TaskState::Stopped { .. }) {
                return Ok(state);
            }
            if Instant::now() + self.poll >= deadline {
                return Err(ProxmoxError::Timeout);
            }
            tokio::time::sleep(self.poll).await;
        }
    }

    /// `POST …/vncproxy` with `websocket=1`: a console ticket and password.
    /// `size` is the console's pixel size for a container (clamped to what
    /// Proxmox accepts); it is not sent for a VM, whose schema rejects it.
    pub async fn vncproxy(
        &self,
        guest: &GuestRef,
        size: Option<(u32, u32)>,
    ) -> Result<VncProxy, ProxmoxError> {
        // Finished before the await: the serializer isn't `Send`, and the
        // session driver's future must be.
        let body = {
            let mut form = form_urlencoded::Serializer::new(String::new());
            form.append_pair("websocket", "1");
            if let (Kind::Lxc, Some((width, height))) = (guest.kind, size) {
                form.append_pair("width", &width.clamp(WIDTH.0, WIDTH.1).to_string());
                form.append_pair("height", &height.clamp(HEIGHT.0, HEIGHT.1).to_string());
            }
            form.finish()
        };
        let path = format!("{}/vncproxy", guest_path(guest));
        parse_vncproxy(&self.call(Method::POST, &path, Some(body)).await?)
    }

    /// `GET /cluster/resources?type=vm`: the VMs and containers, templates left out.
    pub async fn list_guests(&self) -> Result<Vec<GuestSummary>, ProxmoxError> {
        parse_resources(
            &self
                .call(Method::GET, "/cluster/resources?type=vm", None)
                .await?,
        )
    }
}

/// `/nodes/{node}/{type}/{vmid}`.
fn guest_path(guest: &GuestRef) -> String {
    format!(
        "/nodes/{}/{}/{}",
        encode(&guest.node),
        guest.kind.path_segment(),
        guest.vmid
    )
}

/// One path segment, percent-encoded.
fn encode(segment: &str) -> String {
    form_urlencoded::byte_serialize(segment.as_bytes()).collect()
}

/// A failed HTTP exchange; the cause is the connection, not Proxmox's answer.
fn protocol(e: hyper::Error) -> ProxmoxError {
    if e.is_incomplete_message() || e.is_closed() || e.is_canceled() {
        ProxmoxError::Lost
    } else {
        ProxmoxError::Protocol("unexpected HTTP reply".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_segment_is_percent_encoded() {
        assert_eq!(encode("pve1"), "pve1");
        assert_eq!(
            encode("UPID:pve1:00:5F:6A:qmstart:100:halo@pve!test:"),
            "UPID%3Apve1%3A00%3A5F%3A6A%3Aqmstart%3A100%3Ahalo%40pve%21test%3A"
        );
    }

    #[test]
    fn the_host_header_brackets_an_ipv6_address() {
        let api = |host: &str| Api::new(host, 8006, ApiToken::new("a", "b"), String::new());
        assert_eq!(api("pve.home.arpa").host_header(), "pve.home.arpa:8006");
        assert_eq!(api("fe80::1").host_header(), "[fe80::1]:8006");
        assert_eq!(api("[fe80::1]").host_header(), "[fe80::1]:8006");
    }

    #[test]
    fn debug_shows_no_secret() {
        let api = Api::new(
            "pve",
            8006,
            ApiToken::new("halo@pve!t", "s3cret"),
            "AB".into(),
        );
        let text = format!("{api:?}");
        assert!(!text.contains("s3cret"), "{text}");
        assert!(text.contains("halo@pve!t"));
    }
}

/// Owns the HTTP driver for exactly the lifetime of one request.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    #[tokio::test]
    async fn stalled_http_driver_closes_on_timeout_and_cancellation() {
        for cancel in [false, true] {
            let api = Api::new(
                "localhost",
                443,
                ApiToken::new("test", "secret"),
                String::new(),
            );
            let (client, mut server) = tokio::io::duplex(4096);
            let task = tokio::spawn(async move {
                tokio::time::timeout(
                    Duration::from_millis(100),
                    api.exchange(client, Method::GET, "/", None),
                )
                .await
            });
            let mut buf = [0; 4096];
            assert!(server.read(&mut buf).await.unwrap() > 0);
            // The peer accepts the request but never sends HTTP headers.
            if cancel {
                task.abort();
                assert!(task.await.unwrap_err().is_cancelled());
            } else {
                assert!(task.await.unwrap().is_err());
            }
            let n = tokio::time::timeout(Duration::from_secs(1), server.read(&mut buf))
                .await
                .expect("HTTP driver retained the socket")
                .unwrap();
            assert_eq!(n, 0);
        }
    }
}
