//! TEST-ONLY fake kvmd for Halo's UI tests: `test-kvmd [--port N]` (default
//! 8443). Listens on 127.0.0.1 only, over HTTPS with a self-signed
//! certificate, and on the next two ports, which must be free too. Sign in
//! as `admin` with the password `halo-test-password` (test-only values). The
//! video is the 320x240 test clip from `halo-h264`'s fixtures, at 30 frames
//! a second.
//!
//! The next port up (8444 by default) is the log port: each connection to it
//! gets `TestKvmd::log_report`'s lines (sign-ins, typed text, input), then
//! the server closes it.
//!
//! The one after (8445) is the signal port: each connection turns the video
//! signal off if it was on and on if it was off, answers `offline` or
//! `online`, and closes.
//!
//! Once it is listening it prints one line:
//! `test-kvmd listening on 127.0.0.1:<port>, log on <port+1>, signal on <port+2>, certificate sha256 <AB:CD:…>`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use halo_pikvm_testserver::{Script, TestKvmd};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

const HELP: &str = "\
test-kvmd: a fake GL.iNet / PiKVM (kvmd 4.82) for Halo's UI tests.

Usage: test-kvmd [--port N]

  --port N   listen on 127.0.0.1:N (default 8443), with the log on N+1
             and the signal switch on N+2

Sign in as user `admin` with password `halo-test-password` (test-only values).";

#[tokio::main]
async fn main() {
    let mut port: u16 = 8443;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => {
                port = args
                    .next()
                    .and_then(|p| p.parse().ok())
                    .expect("--port needs a number");
            }
            "--help" | "-h" => {
                println!("{HELP}");
                return;
            }
            other => panic!("unknown argument {other}"),
        }
    }
    let server = Arc::new(
        TestKvmd::start_on(&format!("127.0.0.1:{port}"), Script::default())
            .await
            .expect("bind the test port"),
    );
    let log_port = server.port() + 1;
    let logs = TcpListener::bind(("127.0.0.1", log_port))
        .await
        .expect("bind the log port");
    let signal_port = log_port + 1;
    let signals = TcpListener::bind(("127.0.0.1", signal_port))
        .await
        .expect("bind the signal port");
    let switching = server.clone();
    tokio::spawn(async move {
        let online = AtomicBool::new(true);
        while let Ok((mut stream, _)) = signals.accept().await {
            // `fetch_xor` returns the old state; the new one is its opposite.
            let now = !online.fetch_xor(true, Ordering::SeqCst);
            switching.set_signal(now);
            let answer: &[u8] = if now { b"online\n" } else { b"offline\n" };
            let _ = stream.write_all(answer).await;
            let _ = stream.shutdown().await;
        }
    });
    println!(
        "test-kvmd listening on 127.0.0.1:{}, log on {log_port}, signal on {signal_port}, certificate sha256 {}",
        server.port(),
        server.certificate_fingerprint()
    );
    while let Ok((mut stream, _)) = logs.accept().await {
        let report = server.log_report();
        tokio::spawn(async move {
            let _ = stream.write_all(report.as_bytes()).await;
            let _ = stream.shutdown().await;
        });
    }
}
