//! TEST-ONLY fake kvmd for Halo's UI tests: `test-kvmd [--port N]` (default
//! 8443). Listens on 127.0.0.1 only, over HTTPS with a self-signed
//! certificate. Sign in as `admin` with the password `halo-test-password`
//! (test-only values). The video is the 320x240 test clip from `halo-h264`'s
//! fixtures, at 30 frames a second; typed text, key and pointer events are
//! accepted and dropped.
//!
//! Once it is listening it prints one line:
//! `test-kvmd listening on 127.0.0.1:<port>, certificate sha256 <AB:CD:…>`.

use halo_pikvm_testserver::{Script, TestKvmd};

const HELP: &str = "\
test-kvmd: a fake GL.iNet / PiKVM (kvmd 4.82) for Halo's UI tests.

Usage: test-kvmd [--port N]

  --port N   listen on 127.0.0.1:N (default 8443)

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
    let server = TestKvmd::start_on(&format!("127.0.0.1:{port}"), Script::default())
        .await
        .expect("bind the test port");
    println!(
        "test-kvmd listening on 127.0.0.1:{}, certificate sha256 {}",
        server.port(),
        server.certificate_fingerprint()
    );
    std::future::pending::<()>().await;
}
