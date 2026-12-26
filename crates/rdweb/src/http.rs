//! A small HTTP/1.1 client for RD Web Access: one keep-alive connection
//! (NTLM signs in a connection, not a request), cookies, and Halo's own TLS
//! with the certificate checked before anything is sent.

use std::collections::BTreeMap;
use std::time::Duration;

use bytes::Bytes;
use halo_tls::{system_trust_for_host, within, CertInfo, SYSTEM_TRUST_LIMIT};
use http_body_util::{BodyExt, Full, Limited};
use hyper::client::conn::http1::SendRequest;
use hyper::header::{
    HeaderValue, ACCEPT, AUTHORIZATION, CONNECTION, CONTENT_TYPE, COOKIE, HOST, LOCATION,
    SET_COOKIE, USER_AGENT, WWW_AUTHENTICATE,
};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::FeedError;

/// Replies over this size are refused (a feed with icons inline is well under).
pub(crate) const MAX_BODY: usize = 16 * 1024 * 1024;
const STEP_TIMEOUT: Duration = Duration::from_secs(30);

/// One reply, read in full.
#[derive(Debug)]
pub(crate) struct Reply {
    pub status: u16,
    pub content_type: String,
    pub location: Option<String>,
    /// Each `WWW-Authenticate` header.
    pub challenges: Vec<String>,
    pub body: Bytes,
}

/// Aborts the connection task when the client goes.
struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(crate) struct Http {
    host: String,
    port: u16,
    /// A certificate the user already accepted, by SHA-256.
    pinned: Option<String>,
    sender: Option<(SendRequest<Full<Bytes>>, AbortOnDrop)>,
    cookies: BTreeMap<String, String>,
    /// The server's certificate, once connected.
    pub certificate: Option<CertInfo>,
}

impl Http {
    pub(crate) fn new(host: String, port: u16, pinned: Option<String>) -> Self {
        Self {
            host,
            port,
            pinned,
            sender: None,
            cookies: BTreeMap::new(),
            certificate: None,
        }
    }

    async fn open(&mut self) -> Result<(), FeedError> {
        let tcp = timeout(
            STEP_TIMEOUT,
            TcpStream::connect((self.host.as_str(), self.port)),
        )
        .await
        .map_err(|_| FeedError::Network("timed out".into()))?
        .map_err(|e| FeedError::Network(e.to_string()))?;
        let _ = tcp.set_nodelay(true);
        let (tls, presented) = timeout(
            STEP_TIMEOUT,
            halo_tls::connect(tcp, &self.host, &[b"http/1.1"]),
        )
        .await
        .map_err(|_| FeedError::Network("timed out".into()))?
        .map_err(|e| FeedError::Network(e.to_string()))?;
        let cert = CertInfo::parse(presented.leaf.as_ref(), &self.host)
            .map_err(|e| FeedError::Protocol(e.to_string()))?;
        let pinned = self.pinned.as_deref() == Some(cert.sha256.as_str());
        let trusted = pinned || {
            let host = self.host.clone();
            within(SYSTEM_TRUST_LIMIT, move || {
                system_trust_for_host(&presented.leaf, &presented.chain, &host, Vec::new())
            })
            .await
        };
        if !trusted {
            return Err(FeedError::Untrusted(Box::new(cert)));
        }
        let (sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
            .await
            .map_err(|e| FeedError::Protocol(e.to_string()))?;
        let task = tokio::spawn(async move {
            let _ = conn.await;
        });
        self.certificate = Some(cert);
        self.sender = Some((sender, AbortOnDrop(task)));
        Ok(())
    }

    /// `GET path` with the cookies so far, on the open connection or a new
    /// one. With `same_connection`, fails instead of reconnecting (the second
    /// and third NTLM messages must share the first's connection).
    pub(crate) async fn get(
        &mut self,
        path: &str,
        authorization: Option<String>,
        same_connection: bool,
    ) -> Result<Reply, FeedError> {
        let usable = match &mut self.sender {
            Some((s, _)) => !s.is_closed() && s.ready().await.is_ok(),
            None => false,
        };
        if !usable {
            if same_connection {
                return Err(FeedError::Protocol(
                    "the server closed the connection during sign-in".into(),
                ));
            }
            self.open().await?;
        }
        let mut request = Request::builder()
            .method(Method::GET)
            .uri(path)
            .header(HOST, self.host_header())
            .header(ACCEPT, "*/*")
            .header(USER_AGENT, "Halo RD Web client")
            .header(CONNECTION, "keep-alive");
        if !self.cookies.is_empty() {
            let cookies: Vec<String> = self
                .cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            let mut value = HeaderValue::from_str(&cookies.join("; "))
                .map_err(|_| FeedError::Protocol("a cookie isn't valid in a header".into()))?;
            value.set_sensitive(true);
            request = request.header(COOKIE, value);
        }
        if let Some(auth) = authorization {
            let mut value = HeaderValue::from_str(&auth)
                .map_err(|_| FeedError::Protocol("bad Authorization header".into()))?;
            value.set_sensitive(true);
            request = request.header(AUTHORIZATION, value);
        }
        let request = request
            .body(Full::new(Bytes::new()))
            .map_err(|_| FeedError::Protocol(format!("bad request path {path:?}")))?;
        let Some((sender, _)) = &mut self.sender else {
            return Err(FeedError::Protocol("not connected".into()));
        };
        let reply = timeout(STEP_TIMEOUT, sender.send_request(request))
            .await
            .map_err(|_| FeedError::Network("timed out".into()))?
            .map_err(|e| FeedError::Network(e.to_string()))?;
        let (parts, body) = reply.into_parts();
        let headers = parts.headers;
        let status = parts.status.as_u16();
        let body = timeout(STEP_TIMEOUT, Limited::new(body, MAX_BODY).collect())
            .await
            .map_err(|_| FeedError::Network("timed out".into()))?
            .map_err(|_| FeedError::Protocol("the reply was too large or cut short".into()))?
            .to_bytes();
        for cookie in headers.get_all(SET_COOKIE) {
            if let Some((name, value)) = cookie
                .to_str()
                .ok()
                .and_then(|c| c.split(';').next())
                .and_then(|c| c.split_once('='))
            {
                let (name, value) = (name.trim(), value.trim());
                if value.is_empty() {
                    self.cookies.remove(name);
                } else {
                    self.cookies.insert(name.to_owned(), value.to_owned());
                }
            }
        }
        let closes = headers
            .get(CONNECTION)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("close"));
        if closes {
            self.sender = None;
        }
        let text = |v: &HeaderValue| v.to_str().ok().map(str::to_owned);
        Ok(Reply {
            status,
            content_type: headers.get(CONTENT_TYPE).and_then(text).unwrap_or_default(),
            location: headers.get(LOCATION).and_then(text),
            challenges: headers
                .get_all(WWW_AUTHENTICATE)
                .iter()
                .filter_map(text)
                .collect(),
            body,
        })
    }

    /// Sets a cookie for the requests that follow.
    pub(crate) fn set_cookie(&mut self, name: &str, value: &str) {
        self.cookies.insert(name.to_owned(), value.to_owned());
    }

    fn host_header(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == 443 {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }

    /// `location` (absolute or relative) as a path on this server.
    pub(crate) fn resolve(&self, base_path: &str, location: &str) -> Result<String, FeedError> {
        let invalid = |_| FeedError::Protocol("invalid RD Web URL".into());
        let base = url::Url::parse(&format!("https://{}{base_path}", self.host_header()))
            .map_err(invalid)?;
        let target = base.join(location.trim()).map_err(invalid)?;
        if target.scheme() != "https"
            || target.origin() != base.origin()
            || !target.username().is_empty()
            || target.password().is_some()
        {
            return Err(FeedError::Protocol(
                "the server sent Halo to another address".into(),
            ));
        }
        Ok(target[url::Position::BeforePath..url::Position::AfterQuery].to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirects_resolve_on_this_server_only() {
        let http = Http::new("ra.example.test".into(), 443, None);
        let r = |l| http.resolve("/RDWeb/Feed/webfeed.aspx?old", l);
        assert_eq!(r("?new#ignore").unwrap(), "/RDWeb/Feed/webfeed.aspx?new");
        assert_eq!(r("#ignore").unwrap(), "/RDWeb/Feed/webfeed.aspx?old");
        assert_eq!(r("../icon.png").unwrap(), "/RDWeb/icon.png");
        assert_eq!(r("hTtPs://RA.example.test?new").unwrap(), "/?new");
        assert_eq!(r("//ra.example.test:443/x").unwrap(), "/x");
        assert!(r("//evil.test/x").is_err());
        assert!(r("hTTps://evil.test/x").is_err());
        assert!(r("hTTp://ra.example.test/x").is_err());
        assert!(r("ftp://ra.example.test/x").is_err());
        let ipv6 = Http::new("::1".into(), 444, None);
        assert_eq!(ipv6.resolve("/a", "//[::1]:444/b").unwrap(), "/b");
        assert!(ipv6.resolve("/a", "//[::1]/b").is_err());
        assert_eq!(
            r("/RDWeb/FeedLogin/WebFeedLogin.aspx?ReturnUrl=%2f").unwrap(),
            "/RDWeb/FeedLogin/WebFeedLogin.aspx?ReturnUrl=%2f"
        );
        assert_eq!(
            r("https://RA.example.test/RDWeb/Feed/webfeed.aspx").unwrap(),
            "/RDWeb/Feed/webfeed.aspx"
        );
        assert_eq!(r("icon.png").unwrap(), "/RDWeb/Feed/icon.png");
        assert!(r("https://evil.test/x").is_err());
        assert!(r("https://ra.example.test:444/x").is_err());
        assert!(r("http://ra.example.test/x").is_err());
    }
}
