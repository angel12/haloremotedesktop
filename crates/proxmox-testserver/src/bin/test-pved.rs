//! TEST-ONLY Proxmox VE API server for Halo's UI tests: `test-pved [--port N]`
//! (default 8007, clear of a real Proxmox on 8006). Listens on 127.0.0.1 only,
//! on that port and the next two (8008 and 8009), which must be free too.
//! API token `halo@pve!test` with secret `halo-test-secret` (and a token that
//! can't change power state: `viewer@pve!test`, `viewer-secret`). Guests on
//! node `pve1`: VM 100 `web-01` (running), VM 101 `db-01` (stopped), container
//! 200 `dns` (running). Consoles show a generated test pattern; the VNC
//! password is whatever `vncproxy` hands out, as on a real Proxmox.
//!
//! The next port up (8008 by default) is the log port: each connection to it
//! gets one line per request clients have made so far (see `PveLog::report`),
//! then the server closes it.
//!
//! The one after (8009) rotates the certificate: each connection to it gives
//! the server a new one for later connections, so UI tests can see Halo's
//! "Certificate Changed" prompt. It answers `rotated` and closes.

use halo_proxmox_testserver::{Script, TestPveServer};
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

#[tokio::main]
async fn main() {
    let mut port: u16 = 8007;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => {
                port = args
                    .next()
                    .and_then(|p| p.parse().ok())
                    .expect("--port needs a number");
            }
            other => panic!("unknown argument {other}"),
        }
    }
    let server = Arc::new(
        TestPveServer::start_on(&format!("127.0.0.1:{port}"), Script::default())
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
            rotating.rotate_cert();
            let _ = stream.write_all(b"rotated\n").await;
            let _ = stream.shutdown().await;
        }
    });
    println!(
        "test-pved listening on 127.0.0.1:{}, log on {log_port}, certificate rotation on {rotate_port}",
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
