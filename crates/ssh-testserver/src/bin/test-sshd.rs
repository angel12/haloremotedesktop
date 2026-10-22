//! TEST-ONLY SSH server for Halo's UI tests: `test-sshd [--port N]` (default 2222).
//! Listens on 127.0.0.1 only. User `halo`, password `halo-test`; also `halo-otp`
//! with password `halo-test` and code `123456`. Echoes input; `exit` ends the shell.

use halo_ssh_testserver::{TestServer, TestUser};

#[tokio::main]
async fn main() {
    let mut port: u16 = 2222;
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
    let server = TestServer::start_on(
        &format!("127.0.0.1:{port}"),
        vec![
            TestUser::password("halo", "halo-test"),
            TestUser::otp("halo-otp", "halo-test", "123456"),
        ],
    )
    .await
    .expect("bind the test port");
    println!(
        "test-sshd listening on 127.0.0.1:{} host key {}",
        server.port(),
        server.host_key().fingerprint(russh::keys::HashAlg::Sha256)
    );
    std::future::pending::<()>().await;
}
