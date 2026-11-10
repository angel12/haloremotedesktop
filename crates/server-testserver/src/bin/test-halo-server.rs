//! TEST-ONLY Halo server for the app's UI tests:
//! `test-halo-server [--port N]` (default 8787, or `HALO_TEST_SERVER_PORT`).
//! Listens on 127.0.0.1 only, in a temporary folder deleted on exit.
//! Users `ada`, `bea` and `cy` all have password `halo-test-password`. `bea`
//! and `cy` have key pairs (passphrase `halo-test-passphrase`); `ada` has none.
//! Sign in with a code from the code port (N + 1): each connection gets a TOTP
//! code unused for all three users (waiting up to 30 s for the next one).
//! Read it for every sign-in.
//! TOTP secret (base32): JBQWY3ZAORSXG5BAKRHVIUBANNSXSIJB.

use halo_server_testserver::{TestHaloServer, DEFAULT_PORT};

#[tokio::main]
async fn main() {
    let mut port = std::env::var("HALO_TEST_SERVER_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(DEFAULT_PORT);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => match args.next().and_then(|p| p.parse().ok()) {
                Some(p) => port = p,
                None => {
                    eprintln!("--port needs a number");
                    std::process::exit(2);
                }
            },
            other => {
                eprintln!("unknown argument {other}");
                std::process::exit(2);
            }
        }
    }
    let server = match TestHaloServer::start(port).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("test-halo-server: {e}");
            std::process::exit(1);
        }
    };
    println!(
        "test-halo-server listening on {}, codes on {}",
        server.api, server.codes
    );
    let _ = tokio::signal::ctrl_c().await;
}
