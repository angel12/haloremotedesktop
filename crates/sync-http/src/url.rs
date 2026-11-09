//! Server addresses as the user types them (spec 2026-11-08 §5.1).

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Why an address was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UrlError {
    #[error("Enter the server's address, like https://halo.example.com.")]
    Invalid,
    #[error("Use https:// for this server. Plain http:// is only allowed on this computer or a private network.")]
    InsecurePublic,
}

/// A parsed server URL: `http(s)://host[:port][/base]`, no query or fragment.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ServerUrl {
    tls: bool,
    /// Without brackets for IPv6.
    host: String,
    port: u16,
    /// Without a trailing slash; empty or starting with `/`.
    base: String,
}

impl ServerUrl {
    /// Parses and normalizes an address. A missing scheme means `https://`.
    /// `http://` is refused unless the host is local or private (where the
    /// app warns instead, see [`Self::is_plain_http`]).
    pub fn parse(input: &str) -> Result<ServerUrl, UrlError> {
        let input = input.trim();
        let (tls, rest) = if let Some(rest) = strip_prefix_ci(input, "https://") {
            (true, rest)
        } else if let Some(rest) = strip_prefix_ci(input, "http://") {
            (false, rest)
        } else if input.contains("://") {
            return Err(UrlError::Invalid);
        } else {
            (true, input)
        };
        if rest.contains(['?', '#', '@', ' ', '\\']) {
            return Err(UrlError::Invalid);
        }
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        };
        let (host, port) = split_host_port(authority)?;
        let port = port.unwrap_or(if tls { 443 } else { 80 });
        let host = host.to_ascii_lowercase();
        if host.is_empty()
            || !host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '_'))
        {
            return Err(UrlError::Invalid);
        }
        let base = path.trim_end_matches('/').to_owned();
        if base.contains("//") {
            return Err(UrlError::Invalid);
        }
        let url = ServerUrl {
            tls,
            host,
            port,
            base,
        };
        if !tls && !url.is_local_or_private() {
            return Err(UrlError::InsecurePublic);
        }
        Ok(url)
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn is_tls(&self) -> bool {
        self.tls
    }

    /// `http://` (allowed only for local and private hosts): show a warning.
    pub fn is_plain_http(&self) -> bool {
        !self.tls
    }

    /// `localhost`, `*.local`, loopback, private, link-local or unique-local addresses.
    pub fn is_local_or_private(&self) -> bool {
        if self.host == "localhost"
            || self.host.ends_with(".localhost")
            || self.host.ends_with(".local")
        {
            return true;
        }
        match self.host.parse::<IpAddr>() {
            Ok(IpAddr::V4(ip)) => is_private_v4(ip),
            Ok(IpAddr::V6(ip)) => is_private_v6(ip),
            Err(_) => false,
        }
    }

    /// `host[:port]` for the `Host` header (port only when not the default).
    pub fn host_header(&self) -> String {
        let host = self.bracketed_host();
        let default = if self.tls { 443 } else { 80 };
        if self.port == default {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }

    fn bracketed_host(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        }
    }

    /// The request path for an API route: `<base>/api/v1<route>`.
    pub fn api_path(&self, route: &str) -> String {
        format!("{}/api/v1{route}", self.base)
    }

    /// `ws(s)://host[:port]<base>/api/v1/stream`.
    pub fn stream_url(&self) -> String {
        let scheme = if self.tls { "wss" } else { "ws" };
        format!(
            "{scheme}://{}{}",
            self.host_header(),
            self.api_path("/stream")
        )
    }
}

/// The normalized form, e.g. `https://halo.example.com` or `http://10.0.0.2:8080/halo`.
impl fmt::Display for ServerUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scheme = if self.tls { "https" } else { "http" };
        write!(f, "{scheme}://{}{}", self.host_header(), self.base)
    }
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    (s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix))
        .then(|| &s[prefix.len()..])
}

fn split_host_port(authority: &str) -> Result<(&str, Option<u16>), UrlError> {
    let parse_port = |p: &str| {
        p.parse::<u16>()
            .ok()
            .filter(|p| *p != 0)
            .ok_or(UrlError::Invalid)
    };
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest.split_once(']').ok_or(UrlError::Invalid)?;
        if host.parse::<Ipv6Addr>().is_err() {
            return Err(UrlError::Invalid);
        }
        return match after {
            "" => Ok((host, None)),
            p => Ok((
                host,
                Some(parse_port(p.strip_prefix(':').ok_or(UrlError::Invalid)?)?),
            )),
        };
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => Ok((host, Some(parse_port(port)?))),
        Some(_) => Err(UrlError::Invalid),
        None => Ok((authority, None)),
    }
}

fn is_private_v4(ip: Ipv4Addr) -> bool {
    ip.is_loopback() || ip.is_private() || ip.is_link_local() || {
        // 100.64.0.0/10 (carrier-grade NAT, also Tailscale).
        let [a, b, ..] = ip.octets();
        a == 100 && (64..128).contains(&b)
    }
}

fn is_private_v6(ip: Ipv6Addr) -> bool {
    let first = ip.segments()[0];
    ip.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_addresses_normalize() {
        let url = ServerUrl::parse(" HTTPS://Halo.Example.com/ ").unwrap();
        assert_eq!(url.to_string(), "https://halo.example.com");
        assert_eq!(url.port(), 443);
        assert_eq!(url.api_path("/auth/signin"), "/api/v1/auth/signin");
        assert_eq!(url.stream_url(), "wss://halo.example.com/api/v1/stream");
        assert_eq!(
            ServerUrl::parse("halo.example.com:8443/sub/")
                .unwrap()
                .to_string(),
            "https://halo.example.com:8443/sub"
        );
        assert_eq!(
            ServerUrl::parse("https://halo.example.com:8443/sub")
                .unwrap()
                .api_path("/vaults"),
            "/sub/api/v1/vaults"
        );
    }

    #[test]
    fn plain_http_is_only_for_local_and_private_hosts() {
        for ok in [
            "http://localhost:8080",
            "http://127.0.0.1:9000",
            "http://10.1.2.3",
            "http://192.168.1.20:8080",
            "http://172.20.0.5",
            "http://100.100.1.1",
            "http://nas.local",
            "http://[::1]:8080",
            "http://[fd00::5]",
        ] {
            let url = ServerUrl::parse(ok).unwrap_or_else(|e| panic!("{ok}: {e}"));
            assert!(url.is_plain_http(), "{ok}");
        }
        for bad in [
            "http://halo.example.com",
            "http://8.8.8.8",
            "http://[2001:db8::1]",
        ] {
            assert_eq!(
                ServerUrl::parse(bad).unwrap_err(),
                UrlError::InsecurePublic,
                "{bad}"
            );
        }
        assert_eq!(
            ServerUrl::parse("http://[::1]:8080").unwrap().stream_url(),
            "ws://[::1]:8080/api/v1/stream"
        );
    }

    #[test]
    fn junk_is_refused() {
        for bad in [
            "",
            "ftp://x",
            "https://",
            "https://a b",
            "https://user@host",
            "https://host?x=1",
            "https://host:0",
            "https://host:99999",
            "https://[nothex]",
            "https://a::b",
            "https://host//x",
        ] {
            assert_eq!(
                ServerUrl::parse(bad).unwrap_err(),
                UrlError::Invalid,
                "{bad:?}"
            );
        }
    }
}
