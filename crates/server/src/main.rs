use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_target(false)
        .init();
    let invocation =
        match halo_server::cli::parse(std::env::args().skip(1), std::env::var("HALO_DATA").ok()) {
            Ok(invocation) => invocation,
            Err(message) => {
                eprintln!("halo-server: {message}\n\n{}", halo_server::cli::USAGE);
                return ExitCode::from(2);
            }
        };
    match halo_server::cli::run(invocation).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("halo-server: {e}");
            ExitCode::FAILURE
        }
    }
}
