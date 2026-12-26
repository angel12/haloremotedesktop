//! Running the server: `halo-server serve`.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::serve::ListenerExt;
use axum::Router;
use halo_server_auth::{AuthError, PasswordParams};
use tokio::net::TcpListener;

use crate::admin::{self, AdminError};
use crate::api::stream::PING_INTERVAL;
use crate::state::ServerParts;
use crate::{
    api, audit, backup, directory_sync, tls, AppState, Config, ConfigError, DataDir, Db,
    StoreError, SystemClock,
};

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Admin(#[from] AdminError),
    #[error(transparent)]
    Auth(#[from] AuthError),
    #[error("listening on {addr}: {source}")]
    Listen {
        addr: SocketAddr,
        source: std::io::Error,
    },
    #[error("TLS: {0}")]
    Tls(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("unhealthy: {0}")]
    Unhealthy(String),
    /// `audit verify` found the chain broken at this event (already printed).
    #[error("the audit log's hash chain is broken at event {0}")]
    AuditBroken(i64),
}

/// `halo-server healthcheck`: connects to the server on this machine (the
/// `listen` address, with an unspecified address replaced by loopback) and
/// requires `200` from `GET /healthz`. With built-in TLS on, a TCP connect
/// is enough. Needs no curl in the image.
pub async fn healthcheck(config: &Config, timeout: std::time::Duration) -> Result<(), ServeError> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut addr = config.listen;
    if addr.ip().is_unspecified() {
        addr.set_ip(match addr.ip() {
            std::net::IpAddr::V4(_) => std::net::Ipv4Addr::LOCALHOST.into(),
            std::net::IpAddr::V6(_) => std::net::Ipv6Addr::LOCALHOST.into(),
        });
    }
    let check = async {
        let mut stream = tokio::net::TcpStream::connect(addr)
            .await
            .map_err(|e| format!("connecting to {addr}: {e}"))?;
        if config.tls_cert.is_some() && config.tls_key.is_some() {
            return Ok(());
        }
        stream
            .write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .map_err(|e| format!("sending: {e}"))?;
        let mut head = Vec::new();
        stream
            .take(4096)
            .read_to_end(&mut head)
            .await
            .map_err(|e| format!("reading: {e}"))?;
        let status_line = String::from_utf8_lossy(&head)
            .lines()
            .next()
            .unwrap_or_default()
            .to_string();
        if status_line.starts_with("HTTP/1.1 200") {
            Ok(())
        } else {
            Err(format!("GET /healthz answered {status_line:?}"))
        }
    };
    match tokio::time::timeout(timeout, check).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(message)) => Err(ServeError::Unhealthy(message)),
        Err(_) => Err(ServeError::Unhealthy(format!(
            "no answer from {addr} in {timeout:?}"
        ))),
    }
}

/// Serves `app` on `listener` until `shutdown` resolves. Handlers see the
/// peer address through `ConnectInfo<SocketAddr>` (for client IPs).
pub async fn serve_on(
    listener: TcpListener,
    app: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await
}

/// Like [`serve_on`], over TLS.
pub async fn serve_tls_on(
    listener: TcpListener,
    config: Arc<tokio_rustls::rustls::ServerConfig>,
    app: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    // `tap_io` makes axum's `ConnectInfo<SocketAddr>` work for a custom listener.
    let listener = tls::TlsListener::new(listener, config)?.tap_io(|_| {});
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await
}

/// Opens the data directory and builds the production state: config
/// (written with defaults if missing), database (migrated), system clock.
pub fn open_state(data_dir: &DataDir) -> Result<AppState, ServeError> {
    let config = Config::load_or_create(&data_dir.0)?;
    let db = Db::open(&data_dir.db_path())?;
    Ok(AppState::new(ServerParts {
        db,
        config,
        data_dir: data_dir.clone(),
        clock: Arc::new(SystemClock),
        password_params: PasswordParams::DEFAULT,
        ping_interval: PING_INTERVAL,
        min_staged_bytes: crate::store::MIN_STAGED_BYTES,
    })?)
}

/// `halo-server serve`: logs the setup link while no admin exists, starts
/// nightly backups and serves until `shutdown`. `extra` routes (the web
/// admin, plan S2) share the app's layers.
pub async fn run(
    state: AppState,
    extra: Router<AppState>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), ServeError> {
    state.reload_directory().await?;
    if !state.secure_cookies() {
        tracing::warn!(
            "Admin cookies are sent without Secure or the __Host- prefix because \
             public_url ({}) is plain-HTTP localhost; set public_url to the \
             address browsers use",
            state.public_url()
        );
    }
    if let Some(link) = admin::ensure_setup_link(&state).await? {
        tracing::warn!("No admin yet. Create one at {}", link.url);
    }
    let config = state.config().clone();
    let listener = TcpListener::bind(config.listen)
        .await
        .map_err(|source| ServeError::Listen {
            addr: config.listen,
            source,
        })?;
    let tls = match (&config.tls_cert, &config.tls_key) {
        (Some(cert), Some(key)) => Some(tls::load_config(cert, key).map_err(ServeError::Tls)?),
        _ => None,
    };
    let _tailer = audit::Tailer::spawn(&state, Box::new(std::io::stdout())).await?;
    record_start(&state).await?;
    // Dropping the set also aborts both workers if run itself is cancelled.
    let mut workers = tokio::task::JoinSet::new();
    workers.spawn(backup::nightly(state.clone()));
    workers.spawn(directory_sync::scheduler(
        state.clone(),
        directory_sync::Timing::production(),
    ));
    let app = api::app_with(state, extra);
    let result = match tls {
        Some(tls) => {
            tracing::info!(
                "halo-server {} listening on https://{}",
                crate::VERSION,
                config.listen
            );
            serve_tls_on(listener, tls, app, shutdown).await
        }
        None => {
            tracing::info!(
                "halo-server {} listening on http://{}",
                crate::VERSION,
                config.listen
            );
            serve_on(listener, app, shutdown).await
        }
    };
    workers.shutdown().await;
    Ok(result?)
}

/// Appends `server.started` (`{ "version" }`, actor `system`).
pub async fn record_start(state: &AppState) -> Result<i64, StoreError> {
    let event = audit::AuditEvent::new(audit::AuditActor::system(), audit::server::SERVER_STARTED)
        .detail("version", crate::VERSION);
    audit::record(state, event).await
}

/// Resolves on Ctrl-C or SIGTERM (`docker stop`).
pub async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = term => {}
    }
}
