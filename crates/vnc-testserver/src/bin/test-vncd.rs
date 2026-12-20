//! TEST-ONLY VNC / Screen Sharing server for Halo's UI tests:
//! `test-vncd [--port N] [--apple]` (default 5959, clear of macOS Screen Sharing on 5900). Listens on 127.0.0.1 only.
//! Screen Sharing sign-in: user `halo`, password `halo-test`; VNC password `halotest`.
//! Shows a generated test pattern; logs nothing from any real screen.
//! `--picture FILE WxH` shows that raw BGRX picture instead, at a fixed size.
//!
//! The next port up (5960 by default) is the log port: each connection to it
//! gets the keys, pointer events and clipboard text clients have sent so far (see
//! `VncLog::report`), then the server closes it.

use halo_vnc_testserver::{TestVncConfig, TestVncServer};
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

#[tokio::main]
async fn main() {
    let mut port: u16 = 5959;
    let mut config = TestVncConfig {
        width: 1024,
        height: 768,
        ..TestVncConfig::default()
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
            "--apple" => config.apple_version = true,
            "--picture" => {
                let path = args.next().expect("--picture needs a file");
                let size = args.next().expect("--picture needs WxH");
                let (w, h) = size.split_once('x').expect("WxH");
                config.width = w.parse().expect("width");
                config.height = h.parse().expect("height");
                config.extended_desktop_size = false;
                config.picture = Some(std::fs::read(&path).expect("read the picture"));
            }
            other => panic!("unknown argument {other}"),
        }
    }
    let server = Arc::new(
        TestVncServer::start_on(&format!("127.0.0.1:{port}"), config)
            .await
            .expect("bind the test port"),
    );
    let log_port = server.port() + 1;
    let logs = TcpListener::bind(("127.0.0.1", log_port))
        .await
        .expect("bind the log port");
    println!(
        "test-vncd listening on 127.0.0.1:{}, log on {log_port}",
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
