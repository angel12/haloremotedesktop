use std::io::ErrorKind;
use std::time::Duration;

use halo_rdweb::{load, CertInfo, FeedAddress, FeedCredential};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_rustls::rustls::{crypto::ring, pki_types::PrivateKeyDer, ServerConfig};
use tokio_rustls::TlsAcceptor;

fn identity() -> (TlsAcceptor, String) {
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec!["127.0.0.1".to_owned()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    let fingerprint = CertInfo::parse(cert.der(), "127.0.0.1").unwrap().sha256;
    let config = ServerConfig::builder_with_provider(ring::default_provider().into())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
        )
        .unwrap();
    (TlsAcceptor::from(std::sync::Arc::new(config)), fingerprint)
}

#[tokio::test]
async fn a_rejected_icon_connection_cannot_replace_the_feed_pin() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = FeedAddress::parse(&listener.local_addr().unwrap().to_string()).unwrap();
    let (feed, pin) = identity();
    let (icon, _) = identity();
    let server = async {
        let mut socket = BufReader::new(
            feed.accept(listener.accept().await.unwrap().0)
                .await
                .unwrap(),
        );
        let mut line = String::new();
        loop {
            line.clear();
            assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
        }
        let xml = r#"<ResourceCollection><Publisher><Resources>
            <Resource ID="app"><Icons><IconRaw FileURL="/icon.ico"/></Icons></Resource>
            </Resources></Publisher></ResourceCollection>"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{xml}",
            xml.len()
        );
        socket
            .get_mut()
            .write_all(response.as_bytes())
            .await
            .unwrap();
        socket.get_mut().shutdown().await.unwrap();
        let mut second = icon
            .accept(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        let mut byte = [0];
        match second.read(&mut byte).await {
            Ok(0) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset
                ) => {}
            result => panic!("expected disconnect before any icon request, got {result:?}"),
        }
    };
    let credentials = FeedCredential {
        username: String::new(),
        password: Default::default(),
    };
    let (_, result) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(server, load(&address, &credentials, Some(&pin)))
    })
    .await
    .unwrap();
    let workspace = result.unwrap();
    assert!(workspace.resources[0].icon.is_none());
    assert_eq!(workspace.certificate.unwrap().sha256, pin);
}

#[tokio::test]
async fn relative_downloads_follow_the_final_feed_directory() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address =
        FeedAddress::parse(&format!("{}/old/feed", listener.local_addr().unwrap())).unwrap();
    let (feed, pin) = identity();
    let server = async {
        let mut socket = BufReader::new(
            feed.accept(listener.accept().await.unwrap().0)
                .await
                .unwrap(),
        );
        let xml = r#"<ResourceCollection><Publisher><Resources>
            <Resource ID="app"><Icons><IconRaw FileURL="icon.ico"/></Icons>
            <HostingTerminalServers><HostingTerminalServer>
            <ResourceFile FileExtension=".rdp" URL="app.rdp"/>
            </HostingTerminalServer></HostingTerminalServers></Resource>
            </Resources></Publisher></ResourceCollection>"#;
        for (path, status, body) in [
            ("/old/feed", "302 Found\r\nLocation: /new/feed?id=1", ""),
            ("/new/feed?id=1", "200 OK", xml),
            ("/new/app.rdp", "200 OK", "rdp"),
            ("/new/icon.ico", "200 OK", "icon"),
        ] {
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            assert_eq!(line, format!("GET {path} HTTP/1.1\r\n"));
            loop {
                line.clear();
                assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
            }
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            socket
                .get_mut()
                .write_all(response.as_bytes())
                .await
                .unwrap();
        }
        socket.get_mut().shutdown().await.unwrap();
    };
    let credentials = FeedCredential {
        username: String::new(),
        password: Default::default(),
    };
    let (_, result) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(server, load(&address, &credentials, Some(&pin)))
    })
    .await
    .unwrap();
    let workspace = result.unwrap();
    let app = &workspace.resources[0];
    assert_eq!(app.rdp_file.as_deref(), Some(b"rdp".as_slice()));
    assert_eq!(app.icon.as_deref(), Some(b"icon".as_slice()));
}
