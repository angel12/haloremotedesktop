//! RD Web Access workspaces for Halo: sign in to a RemoteApp and Desktop
//! Connections feed (`/RDWeb/Feed/webfeed.aspx`), list its programs and
//! desktops, and download each one's `.rdp` file and icon.
//!
//! The feed redirects to `WebFeedLogin.aspx`, which signs in with Windows
//! authentication (NTLM here) and sets the cookie the feed and its files
//! need. Everything happens on one server; redirects elsewhere are refused.

use std::fmt;

use zeroize::Zeroizing;

mod feed;
mod http;
mod ntlm;

pub use feed::{parse, Feed, FeedResource, ResourceKind};
pub use halo_tls::CertInfo;

use http::{Http, Reply};
use ntlm::NtlmClient;

/// Where the feed lives unless the address says otherwise.
pub const DEFAULT_FEED_PATH: &str = "/RDWeb/Feed/webfeed.aspx";
/// Redirects and sign-in steps followed before giving up.
const MAX_STEPS: usize = 8;
/// What `WebFeedLogin.aspx` answers a signed-in request with: the
/// forms-authentication ticket, as hex, for the client to send as a cookie.
const LOGIN_TICKET_TYPE: &str = "application/x-msts-webfeed-login";
/// The cookies RD Web reads the ticket from (2008 R2 and 2012+ name it differently).
const TICKET_COOKIES: [&str; 2] = [".ASPXAUTH", "TSWAAuthHttpOnlyCookie"];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FeedError {
    #[error("the address isn't valid: {0}")]
    BadAddress(String),
    #[error("network: {0}")]
    Network(String),
    /// The server's certificate isn't trusted by this device or pinned.
    #[error("the server's certificate isn't trusted")]
    Untrusted(Box<CertInfo>),
    /// The server refused the user name or password (with its reason, when known).
    #[error("sign-in failed")]
    AuthFailed(Option<String>),
    #[error("the server answered HTTP {0}")]
    Http(u16),
    #[error("this isn't a RemoteApp feed: {0}")]
    NotAFeed(String),
    #[error("{0}")]
    Protocol(String),
}

/// A Windows sign-in for the feed: `DOMAIN\name` or `name@domain`.
#[derive(Clone)]
pub struct FeedCredential {
    pub username: String,
    pub password: Zeroizing<String>,
}

impl fmt::Debug for FeedCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FeedCredential")
            .field("username", &self.username)
            .field("password", &"***")
            .finish()
    }
}

/// A feed's address: `https://host[:port]/path`, or just a host name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedAddress {
    pub host: String,
    pub port: u16,
    pub path: String,
}

impl FeedAddress {
    /// `ra.example.test` means `https://ra.example.test/RDWeb/Feed/webfeed.aspx`;
    /// a URL without a path gets that path too. Plain `http` is refused.
    pub fn parse(address: &str) -> Result<Self, FeedError> {
        let address = address.trim();
        let lower = address.to_ascii_lowercase();
        let rest = if lower.starts_with("https://") {
            &address[8..]
        } else if lower.starts_with("http://") {
            return Err(FeedError::BadAddress(
                "use https: Halo doesn't sign in over unencrypted connections".into(),
            ));
        } else if lower.contains("://") {
            return Err(FeedError::BadAddress("use an https:// address".into()));
        } else {
            address
        };
        let (authority, path) = match rest.find('/') {
            Some(i) => rest.split_at(i),
            None => (rest, ""),
        };
        let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
            let (h, tail) = v6
                .split_once(']')
                .ok_or_else(|| FeedError::BadAddress("unclosed [".into()))?;
            let port = if tail.is_empty() {
                None
            } else {
                Some(
                    tail.strip_prefix(':')
                        .ok_or_else(|| FeedError::BadAddress("unexpected text after ]".into()))?,
                )
            };
            (h, port)
        } else {
            match authority.split_once(':') {
                Some((h, p)) => (h, Some(p)),
                None => (authority, None),
            }
        };
        if host.is_empty() || host.contains(char::is_whitespace) {
            return Err(FeedError::BadAddress("there's no server name".into()));
        }
        let port = match port {
            Some(p) => p
                .parse::<u16>()
                .ok()
                .filter(|port| *port != 0 && p.bytes().all(|b| b.is_ascii_digit()))
                .ok_or_else(|| FeedError::BadAddress(format!("{p:?} isn't a port")))?,
            None => 443,
        };
        let path = if path.is_empty() || path == "/" {
            DEFAULT_FEED_PATH.to_owned()
        } else {
            path.to_owned()
        };
        Ok(Self {
            host: host.to_owned(),
            port,
            path,
        })
    }
}

/// One program or desktop with what it needs to open.
#[derive(Debug, Clone)]
pub struct WorkspaceResource {
    pub resource: FeedResource,
    /// The `.rdp` file, when it downloaded.
    pub rdp_file: Option<Vec<u8>>,
    /// The icon (PNG or ICO), when it downloaded.
    pub icon: Option<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct Workspace {
    pub publisher: String,
    /// The certificate of the connection that delivered the feed, for pinning.
    pub certificate: Option<CertInfo>,
    pub resources: Vec<WorkspaceResource>,
}

/// Signs in to the feed at `address` and loads it, with each resource's
/// `.rdp` file and icon. `pinned` is the SHA-256 of a certificate the user
/// already accepted; otherwise the system must trust it, or this fails with
/// [`FeedError::Untrusted`] so the caller can ask.
pub async fn load(
    address: &FeedAddress,
    credential: &FeedCredential,
    pinned: Option<&str>,
) -> Result<Workspace, FeedError> {
    let mut http = Http::new(
        address.host.clone(),
        address.port,
        pinned.map(str::to_owned),
    );
    let (feed, feed_path) = fetch_feed(&mut http, address, credential).await?;
    // Optional downloads may reconnect with a different certificate.
    let certificate = http.certificate.take();
    let mut resources = Vec::with_capacity(feed.resources.len());
    let mut remaining = 64 * 1024 * 1024;
    for resource in feed.resources {
        let rdp_file = match &resource.rdp_url {
            Some(url) => download(&mut http, &feed_path, url, &mut remaining).await?,
            None => None,
        };
        let icon = match &resource.icon_url {
            Some(url) => download(&mut http, &feed_path, url, &mut remaining).await?,
            None => None,
        };
        resources.push(WorkspaceResource {
            resource,
            rdp_file,
            icon,
        });
    }
    Ok(Workspace {
        publisher: feed.publisher,
        certificate,
        resources,
    })
}

/// A file from the server, or `None` if it didn't come.
async fn download(
    http: &mut Http,
    base: &str,
    url: &str,
    remaining: &mut usize,
) -> Result<Option<Vec<u8>>, FeedError> {
    let Ok(path) = http.resolve(base, url) else {
        return Ok(None);
    };
    let Ok(reply) = http.get(&path, None, false).await else {
        return Ok(None);
    };
    if reply.status != 200 {
        return Ok(None);
    }
    charge_download(remaining, reply.body.len())?;
    Ok(Some(reply.body.to_vec()))
}

fn charge_download(remaining: &mut usize, size: usize) -> Result<(), FeedError> {
    *remaining = remaining
        .checked_sub(size)
        .ok_or_else(|| FeedError::Protocol("workspace downloads exceed 64 MiB".into()))?;
    Ok(())
}

async fn fetch_feed(
    http: &mut Http,
    address: &FeedAddress,
    credential: &FeedCredential,
) -> Result<(Feed, String), FeedError> {
    let mut path = address.path.clone();
    let mut reply = http.get(&path, None, false).await?;
    let mut signed_in = false;
    for _ in 0..MAX_STEPS {
        match reply.status {
            200 if is_login_ticket(&reply) => {
                let ticket = std::str::from_utf8(&reply.body)
                    .ok()
                    .map(str::trim)
                    .filter(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_hexdigit()))
                    .ok_or_else(|| FeedError::Protocol("the sign-in ticket isn't valid".into()))?
                    .to_owned();
                for name in TICKET_COOKIES {
                    http.set_cookie(name, &ticket);
                }
                path = address.path.clone();
                reply = http.get(&path, None, false).await?;
            }
            200 => return Ok((feed_from(&reply, &path)?, path)),
            301 | 302 | 303 | 307 | 308 => {
                let location = reply
                    .location
                    .as_deref()
                    .ok_or_else(|| FeedError::Protocol("a redirect without a Location".into()))?;
                path = http.resolve(&path, location)?;
                reply = http.get(&path, None, false).await?;
            }
            401 if !signed_in => {
                reply = sign_in(http, &path, credential, &reply.challenges, &address.host).await?;
                signed_in = true;
            }
            401 => return Err(FeedError::AuthFailed(None)),
            403 => {
                return Err(FeedError::AuthFailed(Some(
                    "The server doesn't let this account use RemoteApp.".into(),
                )))
            }
            status => return Err(FeedError::Http(status)),
        }
    }
    Err(FeedError::Protocol("too many redirects".into()))
}

fn is_login_ticket(reply: &Reply) -> bool {
    reply
        .content_type
        .to_ascii_lowercase()
        .starts_with(LOGIN_TICKET_TYPE)
}

fn feed_from(reply: &Reply, path: &str) -> Result<Feed, FeedError> {
    // What came instead, for the error: where, what type, and (for a web page
    // or XML only, which carry no tickets) how it starts.
    let what = || {
        let kind = reply.content_type.to_ascii_lowercase();
        let start = if kind.contains("html") || kind.contains("xml") {
            let start: String = String::from_utf8_lossy(&reply.body[..reply.body.len().min(160)])
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            format!(" starting {start:?}")
        } else {
            String::new()
        };
        format!(
            "{path} sent {} bytes of {:?}{start}",
            reply.body.len(),
            reply.content_type
        )
    };
    let text = std::str::from_utf8(&reply.body)
        .map_err(|_| FeedError::NotAFeed(format!("not UTF-8 text: {}", what())))?;
    if reply.content_type.to_ascii_lowercase().contains("html") {
        return Err(FeedError::NotAFeed(format!("a web page: {}", what())));
    }
    parse(text.trim_start_matches('\u{feff}').trim_start())
        .map_err(|e| FeedError::NotAFeed(format!("{e}; {}", what())))
}

/// NTLM on one connection: Negotiate, the server's Challenge, Authenticate.
/// Returns the reply to the last (a redirect back to the feed, usually).
async fn sign_in(
    http: &mut Http,
    path: &str,
    credential: &FeedCredential,
    challenges: &[String],
    host: &str,
) -> Result<Reply, FeedError> {
    let scheme = ntlm::scheme(challenges).ok_or_else(|| {
        FeedError::Protocol("the server doesn't offer Windows (NTLM) sign-in".into())
    })?;
    let mut client = NtlmClient::new(credential, host)?;
    let b64 = |t: &[u8]| data_encoding::BASE64.encode(t);
    let negotiate = client.step(None)?;
    let reply = http
        .get(path, Some(format!("{scheme} {}", b64(&negotiate))), false)
        .await?;
    if reply.status != 401 {
        return Ok(reply);
    }
    let challenge =
        ntlm::challenge_token(&reply.challenges, scheme).ok_or(FeedError::AuthFailed(None))?;
    let authenticate = client.step(Some(challenge))?;
    let reply = http
        .get(path, Some(format!("{scheme} {}", b64(&authenticate))), true)
        .await?;
    if reply.status == 401 {
        return Err(FeedError::AuthFailed(None));
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_and_files_share_a_download_budget() {
        let mut left = 12;
        charge_download(&mut left, 8).unwrap();
        assert!(charge_download(&mut left, 5).is_err());
        charge_download(&mut left, 4).unwrap();
        assert!(charge_download(&mut left, 1).is_err());
    }

    #[test]
    fn addresses() {
        let a = FeedAddress::parse("ra.example.test").unwrap();
        assert_eq!(
            (a.host.as_str(), a.port, a.path.as_str()),
            ("ra.example.test", 443, DEFAULT_FEED_PATH)
        );
        let a = FeedAddress::parse("https://ra.example.test/RDWeb/feed/webfeed.aspx").unwrap();
        assert_eq!(a.path, "/RDWeb/feed/webfeed.aspx");
        let a = FeedAddress::parse("HTTPS://ra.example.test:8443/").unwrap();
        assert_eq!((a.port, a.path.as_str()), (8443, DEFAULT_FEED_PATH));
        let a = FeedAddress::parse("https://[::1]:444/x").unwrap();
        assert_eq!((a.host.as_str(), a.port), ("::1", 444));
        assert_eq!(FeedAddress::parse("[::1]").unwrap().port, 443);
        for tail in ["extra", "extra:444", ":", ":0", ":+443", ":65536"] {
            assert!(
                FeedAddress::parse(&format!("https://[::1]{tail}/x")).is_err(),
                "{tail}"
            );
        }
        assert!(FeedAddress::parse("http://ra.example.test").is_err());
        assert!(FeedAddress::parse("ftp://x").is_err());
        assert!(FeedAddress::parse("https://").is_err());
        assert!(FeedAddress::parse("ra:notaport").is_err());
    }

    #[test]
    fn credentials_hide_the_password() {
        let c = FeedCredential {
            username: "CORP\\alice".into(),
            password: Zeroizing::new("hunter2".into()),
        };
        assert!(!format!("{c:?}").contains("hunter2"));
    }
}
