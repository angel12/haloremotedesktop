//! TEST-ONLY RDP server for Halo's UI tests: `test-rdpd [--port N] [--tls]`
//! (default 3390, clear of a Windows machine's own 3389). Listens on
//! 127.0.0.1 only, on that port and the next two (3391 and 3392), which must
//! be free too. Sign-in: user `halo`, password `halo-test`, with NLA
//! unless `--tls`. Shows a generated test pattern; logs nothing from any real
//! screen.
//!
//! The next port up (3391 by default) is the log port: each connection to it
//! gets the keys, pointer events, clipboard text and size requests clients
//! have sent so far (see `RdpLog::report`), then the server closes it.
//!
//! The one after (3392) rotates the certificate: each connection to it gives
//! the server a new one for later connections, so UI tests can see Halo's
//! "Certificate Changed" prompt. It answers `rotated` and closes.
//!
//! It prints a line to stderr as each connection opens and ends (with the
//! error, if any), so a dropped session in a UI test shows who hung up.

use halo_rdp_testserver::{Security, TestRdpConfig, TestRdpServer};
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

#[tokio::main]
async fn main() {
    let mut port: u16 = 3390;
    let mut config = TestRdpConfig {
        trace: true,
        ..TestRdpConfig::default()
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => {
                port = args
                    .next()
                    .and_then(|p| p.parse().ok())
                    .expect("--port needs a number");
            }
            "--tls" => config.security = Security::Tls,
            other => panic!("unknown argument {other}"),
        }
    }
    let server = Arc::new(
        TestRdpServer::start_on(&format!("127.0.0.1:{port}"), config)
            .await
            .expect("bind the test port"),
    );
    let log_port = server.port() + 1;
    let logs = TcpListener::bind(("127.0.0.1", log_port))
        .await
        .expect("bind the log port");
    let rotate_port = log_port + 1;
    let rotations = TcpListener::bind(("127.0.0.1", rotate_port))
        .await
        .expect("bind the rotate port");
    let rotating = server.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = rotations.accept().await {
            rotating.rotate_certificate();
            let _ = stream.write_all(b"rotated\n").await;
            let _ = stream.shutdown().await;
        }
    });
    println!(
        "test-rdpd listening on 127.0.0.1:{}, log on {log_port}, certificate rotation on {rotate_port}",
        server.port()
    );
    while let Ok((mut stream, _)) = logs.accept().await {
        let report = server.log().report();
        tokio::spawn(async move {
            let _ = stream.write_all(report.as_bytes()).await;
            let _ = stream.shutdown().await;
        });
    }
}
