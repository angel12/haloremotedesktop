//! `.rdp` files, as RD Web Access hands them out for RemoteApp programs.
//!
//! Each line is `name:type:value`, where the type is `i` (integer), `s`
//! (string) or `b` (binary, hex). Names are case-insensitive. Files saved by
//! Windows are often UTF-16LE with a byte-order mark; RD Web's are UTF-8.

use std::collections::HashMap;

/// A parsed `.rdp` file: every setting, by lowercase name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RdpFile {
    entries: HashMap<String, String>,
}

impl RdpFile {
    /// Parses a file's bytes, UTF-8 or UTF-16LE. Lines that aren't
    /// `name:type:value` are skipped.
    pub fn parse(bytes: &[u8]) -> Self {
        let text = decode(bytes);
        let mut entries = HashMap::new();
        for line in text.lines() {
            let mut parts = line.trim_end_matches('\r').splitn(3, ':');
            let (Some(name), Some(kind), Some(value)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            if !matches!(kind, "i" | "s" | "b") || name.trim().is_empty() {
                continue;
            }
            entries.insert(name.trim().to_ascii_lowercase(), value.to_owned());
        }
        Self { entries }
    }

    /// A string setting; `None` when absent or empty.
    pub fn string(&self, name: &str) -> Option<&str> {
        self.entries
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
            .filter(|v| !v.trim().is_empty())
    }

    /// An integer setting; `None` when absent or not a number.
    pub fn int(&self, name: &str) -> Option<i64> {
        self.string(name)?.trim().parse().ok()
    }

    /// Reads the settings a RemoteApp connection needs.
    pub fn remote_app(&self) -> Result<RemoteAppFile, String> {
        let address = self
            .string("full address")
            .or_else(|| self.string("alternate full address"))
            .ok_or("the file has no `full address`")?;
        let (host, port_in_address) = split_host_port(address);
        let port = self
            .int("server port")
            .and_then(|p| u16::try_from(p).ok())
            .or(port_in_address)
            .unwrap_or(3389);
        if self.int("remoteapplicationmode") != Some(1) {
            return Err("the file isn't a RemoteApp (`remoteapplicationmode:i:1`)".into());
        }
        let program = self
            .string("remoteapplicationprogram")
            .ok_or("the file has no `remoteapplicationprogram`")?
            .to_owned();
        Ok(RemoteAppFile {
            clipboard: self.int("redirectclipboard") != Some(0),
            host,
            port,
            program,
            arguments: self
                .string("remoteapplicationcmdline")
                .unwrap_or_default()
                .to_owned(),
            name: self.string("remoteapplicationname").map(str::to_owned),
            load_balance_info: self.string("loadbalanceinfo").map(str::to_owned),
            gateway_host: self.string("gatewayhostname").map(str::to_owned),
            gateway_usage: GatewayUsage::from(self.int("gatewayusagemethod").unwrap_or(0)),
        })
    }
}

/// When a connection goes through RD Gateway (`gatewayusagemethod`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayUsage {
    /// 0 or 4: connect directly.
    Never,
    /// 1: always through the gateway.
    Always,
    /// 2: directly when the server is reachable, otherwise through the gateway.
    Detect,
    /// 3: whatever the client's default is.
    Default,
}

impl From<i64> for GatewayUsage {
    fn from(value: i64) -> Self {
        match value {
            1 => Self::Always,
            2 => Self::Detect,
            3 => Self::Default,
            _ => Self::Never,
        }
    }
}

/// The settings of a RemoteApp `.rdp` file that a connection needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteAppFile {
    pub clipboard: bool,
    pub host: String,
    pub port: u16,
    /// The program to launch, usually a published alias such as `||Notepad`.
    pub program: String,
    pub arguments: String,
    /// The name shown to the user.
    pub name: Option<String>,
    /// The Connection Broker's routing string, such as
    /// `tsv://MS Terminal Services Plugin.1.Collection`.
    pub load_balance_info: Option<String>,
    pub gateway_host: Option<String>,
    pub gateway_usage: GatewayUsage,
}

fn decode(bytes: &[u8]) -> String {
    let utf16 =
        bytes.starts_with(&[0xFF, 0xFE]) || (bytes.len() >= 2 && bytes[1] == 0 && bytes[0] != 0);
    if utf16 {
        let body = bytes.strip_prefix(&[0xFF, 0xFE]).unwrap_or(bytes);
        let units: Vec<u16> = body
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
        String::from_utf8_lossy(body).into_owned()
    }
}

/// Splits `host:port`, `[v6]:port` or a bare host.
fn split_host_port(address: &str) -> (String, Option<u16>) {
    let address = address.trim();
    if let Some(rest) = address.strip_prefix('[') {
        if let Some((host, tail)) = rest.split_once(']') {
            let port = tail.strip_prefix(':').and_then(|p| p.parse().ok());
            return (host.to_owned(), port);
        }
    }
    match address.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => match port.parse() {
            Ok(port) => (host.to_owned(), Some(port)),
            Err(_) => (address.to_owned(), None),
        },
        _ => (address.to_owned(), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RD_WEB: &str = "redirectclipboard:i:1\r\n\
        remoteapplicationmode:i:1\r\n\
        server port:i:3389\r\n\
        gatewayusagemethod:i:2\r\n\
        full address:s:SESSIONHOST.EXAMPLE.TEST\r\n\
        alternate shell:s:||Notepad\r\n\
        remoteapplicationprogram:s:||Notepad\r\n\
        gatewayhostname:s:gw.example.test\r\n\
        remoteapplicationname:s:Notepad\r\n\
        remoteapplicationcmdline:s:\r\n\
        loadbalanceinfo:s:tsv://MS Terminal Services Plugin.1.Apps\r\n\
        signature:s:AAAA BBBB  \r\n";

    #[test]
    fn reads_an_rd_web_remoteapp_file() {
        let disabled = RD_WEB.replace("redirectclipboard:i:1", "redirectclipboard:i:0");
        assert!(
            !RdpFile::parse(disabled.as_bytes())
                .remote_app()
                .unwrap()
                .clipboard
        );
        let app = RdpFile::parse(RD_WEB.as_bytes()).remote_app().unwrap();
        assert_eq!(
            app,
            RemoteAppFile {
                clipboard: true,
                host: "SESSIONHOST.EXAMPLE.TEST".into(),
                port: 3389,
                program: "||Notepad".into(),
                arguments: String::new(),
                name: Some("Notepad".into()),
                load_balance_info: Some("tsv://MS Terminal Services Plugin.1.Apps".into()),
                gateway_host: Some("gw.example.test".into()),
                gateway_usage: GatewayUsage::Detect,
            }
        );
    }

    #[test]
    fn reads_utf16_with_a_byte_order_mark() {
        let mut bytes = vec![0xFF, 0xFE];
        for unit in RD_WEB.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        let file = RdpFile::parse(&bytes);
        assert_eq!(file.string("remoteapplicationprogram"), Some("||Notepad"));
        assert_eq!(file.int("Server Port"), Some(3389));
    }

    #[test]
    fn values_keep_their_colons() {
        let file = RdpFile::parse(b"full address:s:host.test:3390\n");
        assert_eq!(file.string("full address"), Some("host.test:3390"));
    }

    #[test]
    fn a_port_in_the_address_is_used_without_server_port() {
        let file = RdpFile::parse(
            b"full address:s:host.test:3390\nremoteapplicationmode:i:1\nremoteapplicationprogram:s:||App\n",
        );
        let app = file.remote_app().unwrap();
        assert_eq!((app.host.as_str(), app.port), ("host.test", 3390));
    }

    #[test]
    fn splits_addresses() {
        assert_eq!(split_host_port("h"), ("h".into(), None));
        assert_eq!(split_host_port("h:1"), ("h".into(), Some(1)));
        assert_eq!(split_host_port("[::1]:2"), ("::1".into(), Some(2)));
        assert_eq!(split_host_port("::1"), ("::1".into(), None));
    }

    #[test]
    fn a_desktop_file_is_not_a_remoteapp() {
        let file = RdpFile::parse(b"full address:s:h\n");
        assert!(file.remote_app().is_err());
    }

    #[test]
    fn gateway_usage_values() {
        assert_eq!(GatewayUsage::from(0), GatewayUsage::Never);
        assert_eq!(GatewayUsage::from(1), GatewayUsage::Always);
        assert_eq!(GatewayUsage::from(2), GatewayUsage::Detect);
        assert_eq!(GatewayUsage::from(3), GatewayUsage::Default);
        assert_eq!(GatewayUsage::from(4), GatewayUsage::Never);
    }
}
