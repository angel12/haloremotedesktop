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
            let (leaf, chain, host) = (
                presented.leaf.clone(),
                presented.chain.clone(),
                self.host.clone(),
            );
            within(SYSTEM_TRUST_LIMIT, move || {
                system_trust_for_host(&leaf, &chain, &host, Vec::new())
            })
            .await
        };
        self.certificate = Some(cert.clone());
        if !trusted {
            return Err(FeedError::Untrusted(Box::new(cert)));
        }
        let (sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
            .await
            .map_err(|e| FeedError::Protocol(e.to_string()))?;
        let task = tokio::spawn(async move {
            let _ = conn.await;
        });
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
        let headers = reply.headers().clone();
        let status = reply.status().as_u16();
        let body = timeout(
            STEP_TIMEOUT,
            Limited::new(reply.into_body(), MAX_BODY).collect(),
        )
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
        resolve(&self.host, self.port, base_path, location)
    }
}

/// A redirect or link as a path on `host:port`; other servers are refused.
pub(crate) fn resolve(
    host: &str,
    port: u16,
    base_path: &str,
    location: &str,
) -> Result<String, FeedError> {
    let location = location.trim();
    if let Some(rest) = location
        .strip_prefix("https://")
        .or_else(|| location.strip_prefix("HTTPS://"))
    {
        let (authority, path) = match rest.find('/') {
            Some(i) => rest.split_at(i),
            None => (rest, "/"),
        };
        let (h, p) = match authority.rsplit_once(':') {
            Some((h, p)) if !h.contains(':') || h.ends_with(']') => {
                (h.trim_matches(['[', ']']), p.parse().unwrap_or(0))
            }
            _ => (authority.trim_matches(['[', ']']), 443),
        };
        if !h.eq_ignore_ascii_case(host) || p != port {
            return Err(FeedError::Protocol(format!(
                "the server sent Halo to another address ({authority})"
            )));
        }
        return Ok(path.to_owned());
    }
    if location.starts_with("http://") || location.starts_with("HTTP://") {
        return Err(FeedError::Protocol(
            "the server sent Halo to an unencrypted address".into(),
        ));
    }
    if location.starts_with('/') {
        return Ok(location.to_owned());
    }
    // Relative to the directory of the base path.
    let base = base_path.split('?').next().unwrap_or("/");
    let dir = &base[..base.rfind('/').map_or(0, |i| i + 1)];
    Ok(format!("{dir}{location}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirects_resolve_on_this_server_only() {
        let r = |l| resolve("ra.example.test", 443, "/RDWeb/Feed/webfeed.aspx", l);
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
