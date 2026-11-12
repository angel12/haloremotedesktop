//! `halo-server [--data <dir>] [serve | backup <path> | restore <backup> | reset-admin <username> | audit verify | healthcheck | version]`.

use std::path::PathBuf;

use crate::admin;
use crate::serve::{self, ServeError};
use crate::store::audit::Verification;
use crate::{backup, Config, DataDir, Db, StoreError};

/// Where data lives when neither `--data` nor `HALO_DATA` says otherwise.
pub const DEFAULT_DATA_DIR: &str = "/data";

/// How long `restore` waits to see whether a server still answers here.
const RESTORE_CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// How long `healthcheck` waits for the server.
pub const HEALTHCHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

pub const USAGE: &str =
    "usage: halo-server [--data <dir>] [serve | backup <path> | restore <backup> | reset-admin <username> | audit verify | healthcheck | version]

  serve                  run the server (default)
  backup <path>          write a consistent copy of the database to <path>
  restore <backup>       with the server stopped, replace the database with a backup;
                         every device then sends again what the backup lacks
  reset-admin <username> print a link that resets that admin's password and TOTP
  audit verify           check the audit log's hash chain: exit 0 if intact (or empty), 1 if broken
  healthcheck            exit 0 if the running server answers GET /healthz (for Docker)
  version                print the version

The data directory (config.toml, halo.db, backups/) is --data, else $HALO_DATA, else /data.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Serve,
    Backup(PathBuf),
    Restore(PathBuf),
    ResetAdmin(String),
    /// `audit verify`: recompute the audit log's hash chain.
    AuditVerify,
    Healthcheck,
    Version,
    Help,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub command: Command,
    pub data_dir: DataDir,
}

/// Parses the arguments after the program name. `env_data` is `$HALO_DATA`.
pub fn parse(
    args: impl IntoIterator<Item = String>,
    env_data: Option<String>,
) -> Result<Invocation, String> {
    let mut data = env_data.filter(|d| !d.is_empty()).map(PathBuf::from);
    let mut words = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if let Some(dir) = arg.strip_prefix("--data=") {
            data = Some(PathBuf::from(dir));
            continue;
        }
        match arg.as_str() {
            "--data" => {
                data = Some(PathBuf::from(
                    args.next().ok_or("--data needs a directory")?,
                ));
            }
            "-h" | "--help" => words.push("help".to_string()),
            "-V" | "--version" => words.push("version".to_string()),
            _ if arg.starts_with('-') => return Err(format!("unknown option {arg}")),
            _ => words.push(arg),
        }
    }
    let command = match words
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] | ["serve"] => Command::Serve,
        ["backup", path] => Command::Backup(PathBuf::from(path)),
        ["backup"] => return Err("backup needs a destination path".into()),
        ["restore", path] => Command::Restore(PathBuf::from(path)),
        ["restore"] => return Err("restore needs the backup to restore".into()),
        ["reset-admin", name] => Command::ResetAdmin((*name).to_string()),
        ["reset-admin"] => return Err("reset-admin needs a username".into()),
        ["audit", "verify"] => Command::AuditVerify,
        ["audit"] => return Err("audit needs a subcommand: verify".into()),
        ["healthcheck"] => Command::Healthcheck,
        ["version"] => Command::Version,
        ["help"] => Command::Help,
        other => return Err(format!("unknown command {:?}", other.join(" "))),
    };
    Ok(Invocation {
        command,
        data_dir: DataDir(data.unwrap_or_else(|| PathBuf::from(DEFAULT_DATA_DIR))),
    })
}

/// Runs a parsed command. Text for the user goes to stdout.
pub async fn run(invocation: Invocation) -> Result<(), ServeError> {
    let data = invocation.data_dir;
    match invocation.command {
        Command::Help => println!("{USAGE}"),
        Command::Version => println!(
            "halo-server {} (API {})",
            crate::VERSION,
            halo_server_api::API_VERSION
        ),
        Command::Backup(dest) => {
            let db = Db::open(&data.db_path())?;
            let size = tokio::task::spawn_blocking(move || {
                backup::backup_to(&db, &dest).map(|s| (s, dest))
            })
            .await
            .map_err(|e| ServeError::Io(std::io::Error::other(e.to_string())))??;
            println!("Backed up {} bytes to {}", size.0, size.1.display());
        }
        Command::Restore(source) => {
            // A server answering on this machine would keep the old database
            // open: refuse. `backup::restore` also refuses while anything
            // (a server in another container) has the database open. Stop
            // it first in any case; see docs/server.
            let config = Config::load_existing(&data.0)?;
            if serve::healthcheck(&config, RESTORE_CHECK_TIMEOUT)
                .await
                .is_ok()
            {
                return Err(ServeError::Unhealthy(
                    "the server is running: stop it before restoring".into(),
                ));
            }
            let shown = source.display().to_string();
            tokio::task::spawn_blocking(move || backup::restore(&source, &data))
                .await
                .map_err(|e| ServeError::Io(std::io::Error::other(e.to_string())))??;
            println!(
                "Restored {shown}. Start the server; devices send again what the backup lacks when they next sync."
            );
        }
        Command::ResetAdmin(username) => {
            let config = Config::load_or_create(&data.0)?;
            let db = Db::open(&data.db_path())?;
            let now = crate::Clock::now(&crate::SystemClock);
            let link = db
                .run(move |conn| {
                    admin::reset_admin_link_blocking(
                        conn,
                        &crate::audit::AuditActor::cli(),
                        &config.public_url,
                        &username,
                        now,
                    )
                })
                .await?;
            println!(
                "Open this link within 24 hours to reset the password and TOTP:\n{}",
                link.url
            );
        }
        Command::AuditVerify => {
            // Read-only: verifying neither migrates nor records a restore.
            let path = data.db_path();
            let verified = tokio::task::spawn_blocking(move || {
                let conn = crate::db::open_read_only(&path)?;
                crate::store::audit::verify(&conn)
            })
            .await
            .map_err(|e| StoreError::Worker(e.to_string()))??;
            match verified {
                Verification::Intact { events } => println!("audit log intact: {events} events"),
                Verification::Empty => println!("audit log empty"),
                Verification::Broken { seq } => {
                    println!("audit log broken at event {seq}");
                    return Err(ServeError::AuditBroken(seq));
                }
            }
        }
        Command::Healthcheck => {
            let config = Config::load_existing(&data.0)?;
            serve::healthcheck(&config, HEALTHCHECK_TIMEOUT).await?;
        }
        Command::Serve => {
            let state = serve::open_state(&data)?;
            serve::run(state, crate::web::router(), serve::shutdown_signal()).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn commands_and_data_dir() {
        let inv = parse(args(&[]), None).unwrap();
        assert_eq!(inv.command, Command::Serve);
        assert_eq!(inv.data_dir, DataDir(PathBuf::from("/data")));
        let inv = parse(args(&["backup", "/tmp/x.db"]), Some("/srv/halo".into())).unwrap();
        assert_eq!(inv.command, Command::Backup(PathBuf::from("/tmp/x.db")));
        assert_eq!(
            parse(args(&["restore", "/data/backups/a.db"]), None)
                .unwrap()
                .command,
            Command::Restore(PathBuf::from("/data/backups/a.db"))
        );
        assert_eq!(inv.data_dir, DataDir(PathBuf::from("/srv/halo")));
        let inv = parse(
            args(&["--data", "/a", "reset-admin", "root"]),
            Some("/b".into()),
        )
        .unwrap();
        assert_eq!(inv.command, Command::ResetAdmin("root".into()));
        assert_eq!(inv.data_dir, DataDir(PathBuf::from("/a")));
        let inv = parse(args(&["serve", "--data=/c"]), None).unwrap();
        assert_eq!(
            (inv.command, inv.data_dir),
            (Command::Serve, DataDir(PathBuf::from("/c")))
        );
        assert_eq!(
            parse(args(&["version"]), None).unwrap().command,
            Command::Version
        );
        assert_eq!(
            parse(args(&["healthcheck"]), None).unwrap().command,
            Command::Healthcheck
        );
        assert_eq!(
            parse(args(&["--help"]), None).unwrap().command,
            Command::Help
        );
        assert_eq!(
            parse(args(&["audit", "verify"]), None).unwrap().command,
            Command::AuditVerify
        );
        assert_eq!(
            parse(args(&["--data", "/a", "audit", "verify"]), None)
                .unwrap()
                .data_dir,
            DataDir(PathBuf::from("/a"))
        );
    }

    #[test]
    fn mistakes_are_reported() {
        for bad in [
            &["backup"][..],
            &["restore"],
            &["reset-admin"],
            &["audit"],
            &["audit", "verify", "extra"],
            &["audit", "export"],
            &["--data"],
            &["frobnicate"],
            &["serve", "extra"],
            &["--verbose"],
        ] {
            assert!(parse(args(bad), None).is_err(), "{bad:?}");
        }
    }
}
