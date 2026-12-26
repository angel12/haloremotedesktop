//! Server settings → Sessions, stored as `server_settings` key/value rows.

use std::ops::RangeInclusive;

use halo_server_api::SessionSettings;
use halo_server_ldap::LdapSettings;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

use crate::StoreError;

pub const DEFAULT_ACCESS_TTL_SECS: i64 = 3600;
/// 5 minutes to 24 hours.
pub const ACCESS_TTL_RANGE_SECS: RangeInclusive<i64> = 300..=86_400;
pub const DEFAULT_IDLE_LIMIT_DAYS: u32 = 30;
pub const DEFAULT_DIRECTORY_SYNC_SECS: i64 = 3600;
/// 5 minutes to 24 hours.
pub const DIRECTORY_SYNC_RANGE_SECS: RangeInclusive<i64> = 300..=86_400;
/// Events are kept 365 days unless told otherwise.
pub const DEFAULT_AUDIT_RETENTION_DAYS: u32 = 365;
/// 30 days to 100 years (empty = Forever).
pub const AUDIT_RETENTION_RANGE_DAYS: RangeInclusive<u32> = 30..=36_500;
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
    /// How often the directory sync runs (not part of the session policy
    /// sent to clients).
    pub directory_sync_secs: i64,
    /// How long audit events are kept (spec §6.5); `None` = Forever, stored
    /// as `0`.
    pub audit_retention_days: Option<u32>,
}

impl Default for ServerSettings {
    fn default() -> Self {
        ServerSettings {
            access_ttl_secs: DEFAULT_ACCESS_TTL_SECS,
            idle_limit_days: Some(DEFAULT_IDLE_LIMIT_DAYS),
            passphrase_every_days: None,
            directory_sync_secs: DEFAULT_DIRECTORY_SYNC_SECS,
            audit_retention_days: Some(DEFAULT_AUDIT_RETENTION_DAYS),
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
        if !DIRECTORY_SYNC_RANGE_SECS.contains(&self.directory_sync_secs) {
            return Err(StoreError::InvalidSetting(
                "the directory sync interval must be between 5 minutes and 24 hours",
            ));
        }
        if self
            .audit_retention_days
            .is_some_and(|d| !AUDIT_RETENTION_RANGE_DAYS.contains(&d))
        {
            return Err(StoreError::InvalidSetting(
                "audit events are kept 30-36500 days, or Forever",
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

fn optional_days(
    text: Option<String>,
    default: Option<u32>,
    range: RangeInclusive<u32>,
) -> Option<u32> {
    match text.as_deref() {
        None => default,
        Some("never") | Some("off") => None,
        Some(n) => n.parse().ok().filter(|d| range.contains(d)).or(default),
    }
}

/// The audit retention as stored: `"0"` (or `"never"`) is Forever; a number
/// outside the range falls back to `default`.
fn retention_days(text: Option<String>, default: Option<u32>) -> Option<u32> {
    match text.as_deref() {
        None => default,
        Some("0") | Some("never") => None,
        Some(n) => n
            .parse()
            .ok()
            .filter(|d| AUDIT_RETENTION_RANGE_DAYS.contains(d))
            .map(Some)
            .unwrap_or(default),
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
        idle_limit_days: optional_days(
            read(conn, "idle_limit_days")?,
            defaults.idle_limit_days,
            IDLE_RANGE_DAYS,
        ),
        passphrase_every_days: optional_days(
            read(conn, "passphrase_every_days")?,
            defaults.passphrase_every_days,
            PASSPHRASE_RANGE_DAYS,
        ),
        directory_sync_secs: read(conn, "directory_sync_secs")?
            .and_then(|v| v.parse().ok())
            .filter(|v| DIRECTORY_SYNC_RANGE_SECS.contains(v))
            .unwrap_or(defaults.directory_sync_secs),
        audit_retention_days: retention_days(
            read(conn, "audit_retention_days")?,
            defaults.audit_retention_days,
        ),
    };
    Ok(settings)
}

/// Validates and stores all the settings.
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
    write(
        conn,
        "directory_sync_secs",
        &settings.directory_sync_secs.to_string(),
    )?;
    write(
        conn,
        "audit_retention_days",
        &settings.audit_retention_days.unwrap_or(0).to_string(),
    )?;
    Ok(())
}

/// What a save of the session settings changed, for the audit log: an
/// object `{ key: { "old": …, "new": … } }` with one entry per key whose
/// value differs (empty when nothing changed).
pub fn settings_changes(old: &ServerSettings, new: &ServerSettings) -> Map<String, Value> {
    let mut changes = Map::new();
    let mut note = |key: &str, old: Value, new: Value| {
        if old != new {
            changes.insert(key.to_string(), json!({ "old": old, "new": new }));
        }
    };
    note(
        "access_ttl_secs",
        json!(old.access_ttl_secs),
        json!(new.access_ttl_secs),
    );
    note(
        "idle_limit_days",
        json!(old.idle_limit_days),
        json!(new.idle_limit_days),
    );
    note(
        "passphrase_every_days",
        json!(old.passphrase_every_days),
        json!(new.passphrase_every_days),
    );
    note(
        "directory_sync_secs",
        json!(old.directory_sync_secs),
        json!(new.directory_sync_secs),
    );
    note(
        "audit_retention_days",
        json!(old.audit_retention_days),
        json!(new.audit_retention_days),
    );
    changes
}

/// What a save of the LDAP settings changed, in the shape of
/// [`settings_changes`]. Every field but the bind password is compared by
/// value (with no stored settings, `old` is `null`); a different bind
/// password is the bare string `"changed"`, never either value.
pub fn ldap_settings_changes(old: Option<&LdapSettings>, new: &LdapSettings) -> Map<String, Value> {
    let fields = |settings: &LdapSettings| -> Map<String, Value> {
        match serde_json::to_value(settings) {
            Ok(Value::Object(mut map)) => {
                map.remove("bind_password");
                map
            }
            _ => Map::new(),
        }
    };
    let new_fields = fields(new);
    let old_fields = old.map(fields);
    let mut changes = Map::new();
    for (key, value) in &new_fields {
        let before = old_fields
            .as_ref()
            .and_then(|map| map.get(key))
            .cloned()
            .unwrap_or(Value::Null);
        if before != *value {
            changes.insert(key.clone(), json!({ "old": before, "new": value }));
        }
    }
    let old_password = old.map_or("", |o| o.bind_password.as_str());
    if old_password != new.bind_password {
        changes.insert("bind_password".to_string(), json!("changed"));
    }
    changes
}

const LDAP_KEY: &str = "ldap";

/// The stored LDAP settings (JSON under `server_settings.ldap`, bind
/// password included), or `None` if never saved. Unreadable JSON is
/// [`StoreError::Corrupt`].
pub fn get_ldap_settings(conn: &Connection) -> Result<Option<LdapSettings>, StoreError> {
    read(conn, LDAP_KEY)?
        .map(|text| serde_json::from_str(&text).map_err(|_| StoreError::Corrupt("ldap settings")))
        .transpose()
}

/// Stores the LDAP settings as given (the caller validates them).
pub fn put_ldap_settings(conn: &Connection, settings: &LdapSettings) -> Result<(), StoreError> {
    let text = serde_json::to_string(settings).map_err(|_| StoreError::Corrupt("ldap settings"))?;
    write(conn, LDAP_KEY, &text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::test_conn;

    #[test]
    fn invalid_stored_day_limits_fall_back_to_valid_defaults() {
        let conn = test_conn();
        for (idle, passphrase) in [("0", "0"), ("3651", "366"), ("bad", "bad")] {
            write(&conn, "idle_limit_days", idle).unwrap();
            write(&conn, "passphrase_every_days", passphrase).unwrap();
            assert_eq!(get_settings(&conn).unwrap(), ServerSettings::default());
        }
        write(&conn, "idle_limit_days", "3650").unwrap();
        write(&conn, "passphrase_every_days", "365").unwrap();
        let settings = get_settings(&conn).unwrap();
        assert_eq!(settings.idle_limit_days, Some(3650));
        assert_eq!(settings.passphrase_every_days, Some(365));
    }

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
            directory_sync_secs: 7200,
            audit_retention_days: None,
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
            ServerSettings {
                directory_sync_secs: 299,
                ..Default::default()
            },
            ServerSettings {
                directory_sync_secs: 86_401,
                ..Default::default()
            },
            ServerSettings {
                audit_retention_days: Some(29),
                ..Default::default()
            },
            ServerSettings {
                audit_retention_days: Some(36_501),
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

    #[test]
    fn ldap_settings_round_trip_as_json_under_one_key() {
        let conn = test_conn();
        assert!(get_ldap_settings(&conn).unwrap().is_none());
        let mut ldap = LdapSettings::preset_defaults(halo_server_ldap::Preset::ActiveDirectory);
        ldap.enabled = true;
        ldap.bind_password = "s3cret".into();
        put_ldap_settings(&conn, &ldap).unwrap();
        assert!(get_ldap_settings(&conn).unwrap().unwrap() == ldap);
        ldap.enabled = false;
        put_ldap_settings(&conn, &ldap).unwrap();
        assert!(!get_ldap_settings(&conn).unwrap().unwrap().enabled);
        let rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM server_settings WHERE key = 'ldap'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 1);
        write(&conn, "ldap", "not json").unwrap();
        assert!(matches!(
            get_ldap_settings(&conn),
            Err(StoreError::Corrupt(_))
        ));
    }
}
