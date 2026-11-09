//! Server settings → Sessions, stored as `server_settings` key/value rows.

use std::ops::RangeInclusive;

use halo_server_api::SessionSettings;
use rusqlite::{params, Connection, OptionalExtension};

use crate::StoreError;

pub const DEFAULT_ACCESS_TTL_SECS: i64 = 3600;
/// 5 minutes to 24 hours.
pub const ACCESS_TTL_RANGE_SECS: RangeInclusive<i64> = 300..=86_400;
pub const DEFAULT_IDLE_LIMIT_DAYS: u32 = 30;
const IDLE_RANGE_DAYS: RangeInclusive<u32> = 1..=3650;
const PASSPHRASE_RANGE_DAYS: RangeInclusive<u32> = 1..=365;

/// Session policy (spec §4, Server settings → Sessions).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerSettings {
    /// Access-token lifetime = re-check interval.
    pub access_ttl_secs: i64,
    /// `None` = never expire idle devices.
    pub idle_limit_days: Option<u32>,
    /// `None` = off.
    pub passphrase_every_days: Option<u32>,
}

impl Default for ServerSettings {
    fn default() -> Self {
        ServerSettings {
            access_ttl_secs: DEFAULT_ACCESS_TTL_SECS,
            idle_limit_days: Some(DEFAULT_IDLE_LIMIT_DAYS),
            passphrase_every_days: None,
        }
    }
}

impl ServerSettings {
    pub fn validate(&self) -> Result<(), StoreError> {
        if !ACCESS_TTL_RANGE_SECS.contains(&self.access_ttl_secs) {
            return Err(StoreError::InvalidSetting(
                "the re-check interval must be between 5 minutes and 24 hours",
            ));
        }
        if self
            .idle_limit_days
            .is_some_and(|d| !IDLE_RANGE_DAYS.contains(&d))
        {
            return Err(StoreError::InvalidSetting(
                "the idle limit must be 1-3650 days or never",
            ));
        }
        if self
            .passphrase_every_days
            .is_some_and(|d| !PASSPHRASE_RANGE_DAYS.contains(&d))
        {
            return Err(StoreError::InvalidSetting(
                "the passphrase interval must be 1-365 days or off",
            ));
        }
        Ok(())
    }

    /// The idle limit in seconds, if any.
    pub fn idle_limit_secs(&self) -> Option<i64> {
        self.idle_limit_days.map(|d| i64::from(d) * 86_400)
    }

    /// The copy sent with every token response.
    pub fn to_api(&self) -> SessionSettings {
        SessionSettings {
            access_ttl_secs: u64::try_from(self.access_ttl_secs).unwrap_or(0),
            idle_limit_days: self.idle_limit_days,
            passphrase_every_days: self.passphrase_every_days,
        }
    }
}

fn read(conn: &Connection, key: &str) -> Result<Option<String>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT value FROM server_settings WHERE key = ?1",
            [key],
            |row| row.get(0),
        )
        .optional()?)
}

fn write(conn: &Connection, key: &str, value: &str) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO server_settings (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

fn optional_days(text: Option<String>, default: Option<u32>) -> Option<u32> {
    match text.as_deref() {
        None => default,
        Some("never") | Some("off") => None,
        Some(n) => n.parse().ok().or(default),
    }
}

const STORE_EPOCH: &str = "store_epoch";

/// The random id of this copy of the data (made by migration v2), sent with
/// every `/changes` page.
pub fn store_epoch(conn: &Connection) -> Result<String, StoreError> {
    Ok(read(conn, STORE_EPOCH)?.unwrap_or_default())
}

/// Gives the data a new random epoch (after a restore) and returns it.
pub fn new_store_epoch(conn: &Connection) -> Result<String, StoreError> {
    conn.execute(
        "INSERT INTO server_settings (key, value) VALUES (?1, lower(hex(randomblob(16))))
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        [STORE_EPOCH],
    )?;
    store_epoch(conn)
}

/// Stored settings, with defaults for anything unset or unreadable.
pub fn get_settings(conn: &Connection) -> Result<ServerSettings, StoreError> {
    let defaults = ServerSettings::default();
    let settings = ServerSettings {
        access_ttl_secs: read(conn, "access_ttl_secs")?
            .and_then(|v| v.parse().ok())
            .filter(|v| ACCESS_TTL_RANGE_SECS.contains(v))
            .unwrap_or(defaults.access_ttl_secs),
        idle_limit_days: optional_days(read(conn, "idle_limit_days")?, defaults.idle_limit_days),
        passphrase_every_days: optional_days(
            read(conn, "passphrase_every_days")?,
            defaults.passphrase_every_days,
        ),
    };
    Ok(settings)
}

/// Validates and stores all three settings.
pub fn set_settings(conn: &Connection, settings: &ServerSettings) -> Result<(), StoreError> {
    settings.validate()?;
    write(
        conn,
        "access_ttl_secs",
        &settings.access_ttl_secs.to_string(),
    )?;
    write(
        conn,
        "idle_limit_days",
        &settings
            .idle_limit_days
            .map_or_else(|| "never".to_string(), |d| d.to_string()),
    )?;
    write(
        conn,
        "passphrase_every_days",
        &settings
            .passphrase_every_days
            .map_or_else(|| "off".to_string(), |d| d.to_string()),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::test_conn;

    #[test]
    fn defaults_until_set_then_round_trip() {
        let conn = test_conn();
        let defaults = get_settings(&conn).unwrap();
        assert_eq!(defaults, ServerSettings::default());
        assert_eq!(defaults.idle_limit_secs(), Some(30 * 86_400));
        let custom = ServerSettings {
            access_ttl_secs: 600,
            idle_limit_days: None,
            passphrase_every_days: Some(14),
        };
        set_settings(&conn, &custom).unwrap();
        assert_eq!(get_settings(&conn).unwrap(), custom);
        assert_eq!(custom.idle_limit_secs(), None);
        let api = custom.to_api();
        assert_eq!(
            (
                api.access_ttl_secs,
                api.idle_limit_days,
                api.passphrase_every_days
            ),
            (600, None, Some(14))
        );
    }

    #[test]
    fn out_of_range_values_are_refused() {
        let conn = test_conn();
        for bad in [
            ServerSettings {
                access_ttl_secs: 299,
                ..Default::default()
            },
            ServerSettings {
                access_ttl_secs: 86_401,
                ..Default::default()
            },
            ServerSettings {
                idle_limit_days: Some(0),
                ..Default::default()
            },
            ServerSettings {
                passphrase_every_days: Some(0),
                ..Default::default()
            },
        ] {
            assert!(matches!(
                set_settings(&conn, &bad),
                Err(StoreError::InvalidSetting(_))
            ));
        }
        assert_eq!(get_settings(&conn).unwrap(), ServerSettings::default());
    }
}
