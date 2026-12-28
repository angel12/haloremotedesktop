//! Optional built-in TLS (`tls_cert` / `tls_key` in `config.toml`). Normally
//! the reverse proxy terminates TLS and the server speaks plain HTTP.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream};
use tokio::task::{AbortHandle, JoinSet};
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::server::TlsStream;
use tokio_rustls::TlsAcceptor;

/// Unfinished handshakes held at once. Past it, a new connection takes the
/// place of a waiting one ([`crowded`]).
const MAX_HANDSHAKES: usize = 64;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Loads a PEM certificate chain and private key into a rustls (ring) config
/// offering HTTP/1.1.
pub fn load_config(cert: &Path, key: &Path) -> Result<Arc<ServerConfig>, String> {
    let read =
        |path: &Path| std::fs::read(path).map_err(|e| format!("reading {}: {e}", path.display()));
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&read(cert)?)
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{}: {e}", cert.display()))?;
    if certs.is_empty() {
        return Err(format!("{}: no certificates", cert.display()));
    }
    let key = PrivateKeyDer::from_pem_slice(&read(key)?)
        .map_err(|e| format!("{}: {e}", key.display()))?;
    let mut config = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| e.to_string())?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

type Accepted = (TlsStream<TcpStream>, SocketAddr);

/// An unfinished handshake.
struct Waiting {
    network: IpAddr,
    task: AbortHandle,
}

/// The listener owns the socket and all outstanding handshakes. Dropping it
/// stops acceptance and aborts unfinished handshakes, even while idle.
pub struct TlsListener {
    tcp: TcpListener,
    acceptor: TlsAcceptor,
    handshakes: JoinSet<Option<Accepted>>,
    /// The tasks in `handshakes`, oldest first.
    waiting: Vec<Waiting>,
}

impl TlsListener {
    pub fn new(tcp: TcpListener, config: Arc<ServerConfig>) -> std::io::Result<TlsListener> {
        tcp.local_addr()?;
        Ok(TlsListener {
            tcp,
            acceptor: TlsAcceptor::from(config),
            handshakes: JoinSet::new(),
            waiting: Vec::new(),
        })
    }

    fn start(&mut self, stream: TcpStream, peer: SocketAddr) {
        if self.waiting.len() >= MAX_HANDSHAKES {
            if let Some(oldest) = crowded(self.waiting.iter().map(|w| w.network)) {
                self.waiting.remove(oldest).task.abort();
            }
        }
        let acceptor = self.acceptor.clone();
        let task = self.handshakes.spawn(async move {
            match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
                Ok(Ok(tls)) => return Some((tls, peer)),
                Ok(Err(e)) => tracing::debug!(%peer, "TLS handshake failed: {e}"),
                Err(_) => tracing::debug!(%peer, "TLS handshake timed out"),
            }
            None
        });
        let network = network_of(peer.ip());
        self.waiting.push(Waiting { network, task });
    }
}

/// What one client can easily have many of counts as one: an IPv6 /64.
fn network_of(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => Ipv6Addr::from_bits(v6.to_bits() & !u128::from(u64::MAX)).into(),
        v4 => v4,
    }
}

/// Which handshake gives way when every place is taken: the oldest one of the
/// network that holds the most. A client that stalls its connections pushes out
/// its own, and a real one sharing its address is newer, so it still gets
/// through. `waiting` is oldest first.
fn crowded(waiting: impl Iterator<Item = IpAddr>) -> Option<usize> {
    let mut held: HashMap<IpAddr, (usize, usize)> = HashMap::new();
    for (index, network) in waiting.enumerate() {
        held.entry(network).or_insert((0, index)).0 += 1;
    }
    held.into_values()
        .max_by_key(|&(count, oldest)| (count, std::cmp::Reverse(oldest)))
        .map(|(_, oldest)| oldest)
}

impl axum::serve::Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> Accepted {
        loop {
            tokio::select! {
                // Finished and aborted handshakes go first, so they never pile up.
                biased;
                Some(ended) = self.handshakes.join_next_with_id() => {
                    let (id, accepted) = match ended {
                        Ok((id, accepted)) => (id, accepted),
                        Err(e) => (e.id(), None),
                    };
                    self.waiting.retain(|w| w.task.id() != id);
                    if let Some(pair) = accepted {
                        return pair;
                    }
                }
                (stream, peer) = axum::serve::Listener::accept(&mut self.tcp) => {
                    self.start(stream, peer);
                }
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.tcp.local_addr()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::serve::Listener;
    use futures_util::FutureExt;

    fn config() -> Arc<ServerConfig> {
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(vec!["halo.test".to_string()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let cert_path = dir.path().join("cert.pem");
        let key_path = dir.path().join("key.pem");
        std::fs::write(&cert_path, cert.pem()).unwrap();
        std::fs::write(&key_path, key.serialize_pem()).unwrap();
        load_config(&cert_path, &key_path).unwrap()
    }

    /// Fills every place with clients that never send a ClientHello.
    async fn stall(listener: &mut TlsListener) -> Vec<TcpStream> {
        let addr = listener.local_addr().unwrap();
        let mut clients = Vec::new();
        for _ in 0..MAX_HANDSHAKES {
            clients.push(TcpStream::connect(addr).await.unwrap());
        }
        while listener.handshakes.len() < MAX_HANDSHAKES {
            let wait = tokio::time::timeout(Duration::from_millis(20), listener.accept());
            assert!(wait.await.is_err(), "no stalled client is served");
        }
        clients
    }

    #[tokio::test]
    async fn listener_drop_releases_the_port() {
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = tcp.local_addr().unwrap();
        let mut idle = TlsListener::new(tcp, config()).unwrap();
        assert!(idle.accept().now_or_never().is_none());
        drop(idle);
        TcpListener::bind(addr).await.unwrap();
    }

    #[tokio::test]
    async fn stalled_handshakes_do_not_keep_a_new_client_waiting() {
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = tcp.local_addr().unwrap();
        let mut listener = TlsListener::new(tcp, config()).unwrap();
        let _stalled = stall(&mut listener).await;

        let client = tokio::spawn(async move {
            let tcp = TcpStream::connect(addr).await.unwrap();
            let local = tcp.local_addr().unwrap();
            let (tls, _) = halo_tls::connect(tcp, "halo.test", &[b"http/1.1"])
                .await
                .unwrap();
            (tls, local)
        });
        let served = tokio::time::timeout(HANDSHAKE_TIMEOUT / 4, listener.accept()).await;
        let (_stream, peer) = served.expect("served well before a stalled handshake times out");
        assert_eq!(peer, client.await.unwrap().1);
    }

    #[tokio::test]
    async fn a_flood_of_stalled_handshakes_stays_bounded() {
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = tcp.local_addr().unwrap();
        let mut listener = TlsListener::new(tcp, config()).unwrap();
        let _stalled = stall(&mut listener).await;
        let mut more = Vec::new();
        for _ in 0..MAX_HANDSHAKES {
            more.push(TcpStream::connect(addr).await.unwrap());
        }
        let wait = tokio::time::timeout(Duration::from_millis(200), listener.accept());
        assert!(wait.await.is_err());
        assert_eq!(listener.waiting.len(), MAX_HANDSHAKES);
        // An aborted one leaves as soon as its task has run once more.
        while listener.handshakes.len() > MAX_HANDSHAKES {
            let wait = tokio::time::timeout(Duration::from_millis(20), listener.accept());
            assert!(wait.await.is_err());
        }
    }

    #[test]
    fn the_oldest_of_the_busiest_network_gives_way() {
        let pick = |ips: &[&str]| crowded(ips.iter().map(|ip| network_of(ip.parse().unwrap())));
        assert_eq!(pick(&[]), None);
        assert_eq!(pick(&["10.0.0.1", "10.0.0.2", "10.0.0.2"]), Some(1));
        assert_eq!(
            pick(&["10.0.0.1", "10.0.0.2"]),
            Some(0),
            "a tie: the oldest"
        );
        // One /64 is one client, and so is an IPv4 address however it is written.
        assert_eq!(
            pick(&["10.0.0.1", "2001:db8::1", "2001:db8::2", "2001:db8:0:1::1"]),
            Some(1)
        );
        assert_eq!(pick(&["10.0.0.1", "10.0.0.2", "::ffff:10.0.0.2"]), Some(1));
    }
}
