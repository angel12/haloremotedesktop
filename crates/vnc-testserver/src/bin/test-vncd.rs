//! TEST-ONLY VNC / Screen Sharing server for Halo's UI tests:
//! `test-vncd [--port N] [--apple]` (default 5959, clear of macOS Screen Sharing on 5900). Listens on 127.0.0.1 only.
//! Screen Sharing sign-in: user `halo`, password `halo-test`; VNC password `halotest`.
//! Shows a generated test pattern; logs nothing from any real screen.

use halo_vnc_testserver::{TestVncConfig, TestVncServer};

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
            other => panic!("unknown argument {other}"),
        }
    }
    let server = TestVncServer::start_on(&format!("127.0.0.1:{port}"), config)
        .await
        .expect("bind the test port");
    println!("test-vncd listening on 127.0.0.1:{}", server.port());
    std::future::pending::<()>().await;
}
