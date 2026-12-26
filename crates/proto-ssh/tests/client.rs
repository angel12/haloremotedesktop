use std::sync::{Arc, Mutex};
use std::time::Duration;

use halo_proto_ssh::{
    connect, fingerprint, BoxFuture, ConnectParams, HostKeyCheck, HostKeyInfo, ShellEvent, SshError,
};
use halo_ssh_testserver::{TestServer, TestUser};

struct Recorder {
    accept: bool,
    delay: Duration,
    seen: Mutex<Vec<HostKeyInfo>>,
}

impl Recorder {
    fn new(accept: bool) -> Arc<Self> {
        Self::slow(accept, Duration::ZERO)
    }

    fn slow(accept: bool, delay: Duration) -> Arc<Self> {
        Arc::new(Self {
            accept,
            delay,
            seen: Mutex::new(Vec::new()),
        })
    }
}

impl HostKeyCheck for Recorder {
    fn check(&self, key: HostKeyInfo) -> BoxFuture<'_, bool> {
        Box::pin(async move {
            tokio::time::sleep(self.delay).await;
            self.seen.lock().unwrap().push(key);
            self.accept
        })
    }
}

fn params(port: u16) -> ConnectParams {
    ConnectParams::new("127.0.0.1", port)
}

async fn alice() -> TestServer {
    TestServer::start(vec![TestUser::password("alice", "pw")]).await
}

#[tokio::test]
async fn the_check_sees_the_servers_key_and_can_reject_it() {
    let server = alice().await;
    let check = Recorder::new(false);
    let err = connect(&params(server.port()), check.clone()).await.err();
    assert_eq!(err, Some(SshError::HostKeyRejected));
    let seen = check.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].fingerprint, fingerprint(&server.host_key()));
    assert_eq!(seen[0].key_type, "ssh-ed25519");
}

#[tokio::test]
async fn password_shell_resize_and_exit_status() {
    let server = alice().await;
    let mut conn = connect(&params(server.port()), Recorder::new(true))
        .await
        .unwrap();
    assert!(!conn.auth_password("alice", "wrong").await.unwrap());
    assert!(conn.auth_password("alice", "pw").await.unwrap());
    let (mut reader, writer) = conn.open_shell("xterm-256color", 80, 24).await.unwrap();
    assert_eq!(
        reader.next().await,
        ShellEvent::Data(b"welcome\r\n".to_vec())
    );

    writer.resize(120, 40).await.unwrap();
    writer.write(b"hi\r").await.unwrap();
    assert_eq!(reader.next().await, ShellEvent::Data(b"hi\r".to_vec()));
    writer.write(b"exit 3\r").await.unwrap();
    let mut end = reader.next().await;
    while matches!(end, ShellEvent::Data(_)) {
        end = reader.next().await;
    }
    assert_eq!(
        end,
        ShellEvent::Closed {
            exit_status: Some(3)
        }
    );
    assert_eq!(server.log().sizes, vec![(80, 24), (120, 40)]);
    assert_eq!(server.log().terms, vec!["xterm-256color".to_owned()]);
}

#[tokio::test]
async fn a_cut_connection_is_lost() {
    let server = alice().await;
    let mut conn = connect(&params(server.port()), Recorder::new(true))
        .await
        .unwrap();
    assert!(conn.auth_password("alice", "pw").await.unwrap());
    let (mut reader, _writer) = conn.open_shell("xterm", 80, 24).await.unwrap();
    assert!(matches!(reader.next().await, ShellEvent::Data(_)));
    server.drop_connections();
    assert_eq!(reader.next().await, ShellEvent::Lost);
}

#[tokio::test]
async fn closing_disconnects() {
    let server = alice().await;
    // Observe both ends of the connection while the writer still owns it.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (mut pipe, peer) = tokio::io::duplex(64 * 1024);
    server.serve(peer);
    let disconnected = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        tokio::io::copy_bidirectional(&mut socket, &mut pipe).await
    });
    let mut conn = connect(&params(port), Recorder::new(true)).await.unwrap();
    assert!(conn.auth_password("alice", "pw").await.unwrap());
    let (mut reader, writer) = conn.open_shell("xterm", 80, 24).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        writer.close().await;
        while matches!(reader.next().await, ShellEvent::Data(_)) {}
        disconnected.await.unwrap().expect("SSH relay failed");
    })
    .await
    .expect("closing the shell did not disconnect the server");
}

#[tokio::test]
async fn a_closed_port_is_refused() {
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let err = connect(&params(port), Recorder::new(true)).await.err();
    assert_eq!(err, Some(SshError::Refused));
}

#[tokio::test]
async fn an_unknown_name_is_a_dns_error() {
    let err = connect(
        &ConnectParams::new("halo-test.invalid", 22),
        Recorder::new(true),
    )
    .await
    .err();
    assert_eq!(err, Some(SshError::Dns));
}

#[tokio::test]
async fn a_silent_server_times_out() {
    // The kernel completes the TCP handshake from the backlog; nothing ever speaks SSH.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut p = params(listener.local_addr().unwrap().port());
    p.timeout = Duration::from_millis(200);
    let err = connect(&p, Recorder::new(true)).await.err();
    assert_eq!(err, Some(SshError::Timeout));
}

#[tokio::test]
async fn a_slow_host_key_decision_does_not_time_out() {
    let server = alice().await;
    let mut p = params(server.port());
    p.timeout = Duration::from_millis(200);
    let conn = connect(&p, Recorder::slow(true, Duration::from_millis(600))).await;
    assert!(conn.is_ok());
}
