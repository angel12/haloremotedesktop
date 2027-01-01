//! Devices, their rotating refresh tokens, and access tokens.

use halo_server_auth::TokenHash;
use rusqlite::{params, Connection, OptionalExtension, Row};
use uuid::Uuid;

use crate::StoreError;

/// How long after a rotation the device's previous refresh token still
/// works, once, for an app whose refresh response was lost in transit.
pub const REFRESH_GRACE_SECS: i64 = 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub platform: String,
    pub created_at: i64,
    pub last_seen_at: i64,
    pub last_ip: Option<String>,
    pub revoked_at: Option<i64>,
    /// When this device last proved the Halo passphrase (key pair upload or change).
    pub passphrase_at: Option<i64>,
}

/// Who an access token belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenOwner {
    pub device_id: Uuid,
    pub user_id: Uuid,
}

const DEVICE_COLUMNS: &str =
    "id, user_id, name, platform, created_at, last_seen_at, last_ip, revoked_at, passphrase_at";

fn device_from_row(row: &Row<'_>) -> rusqlite::Result<Device> {
    Ok(Device {
        id: row.get(0)?,
        user_id: row.get(1)?,
        name: row.get(2)?,
        platform: row.get(3)?,
        created_at: row.get(4)?,
        last_seen_at: row.get(5)?,
        last_ip: row.get(6)?,
        revoked_at: row.get(7)?,
        passphrase_at: row.get(8)?,
    })
}

pub fn create_device(
    conn: &Connection,
    user_id: Uuid,
    name: &str,
    platform: &str,
    refresh: &TokenHash,
    ip: Option<&str>,
    now: i64,
) -> Result<Device, StoreError> {
    let id = Uuid::new_v4();
    conn.execute(
        "INSERT INTO devices (id, user_id, name, platform, refresh_hash, created_at, last_seen_at, last_ip)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7)",
        params![id, user_id, name, platform, refresh.as_bytes(), now, ip],
    )?;
    Ok(Device {
        id,
        user_id,
        name: name.to_string(),
        platform: platform.to_string(),
        created_at: now,
        last_seen_at: now,
        last_ip: ip.map(str::to_string),
        revoked_at: None,
        passphrase_at: None,
    })
}

/// Renames a device; false if it is unknown.
pub fn rename_device(conn: &Connection, id: Uuid, name: &str) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE devices SET name = ?2 WHERE id = ?1",
        params![id, name],
    )? == 1)
}

pub fn get_device(conn: &Connection, id: Uuid) -> Result<Option<Device>, StoreError> {
    Ok(conn
        .query_row(
            &format!("SELECT {DEVICE_COLUMNS} FROM devices WHERE id = ?1"),
            [id],
            device_from_row,
        )
        .optional()?)
}

/// Every device (or one user's), newest first, revoked ones included.
pub fn list_devices(conn: &Connection, user_id: Option<Uuid>) -> Result<Vec<Device>, StoreError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {DEVICE_COLUMNS} FROM devices WHERE ?1 IS NULL OR user_id = ?1
         ORDER BY created_at DESC, id"
    ))?;
    let rows = stmt.query_map([user_id], device_from_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The device whose current refresh token has this hash. Revoked devices
/// keep their last token, so a refresh can say "this device was signed out".
pub fn device_by_refresh(
    conn: &Connection,
    hash: &TokenHash,
) -> Result<Option<Device>, StoreError> {
    Ok(conn
        .query_row(
            &format!("SELECT {DEVICE_COLUMNS} FROM devices WHERE refresh_hash = ?1"),
            [hash.as_bytes()],
            device_from_row,
        )
        .optional()?)
}

/// The device a rotated-away refresh token belonged to (reuse detection).
pub fn device_by_retired_refresh(
    conn: &Connection,
    hash: &TokenHash,
) -> Result<Option<Uuid>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT device_id FROM refresh_history WHERE hash = ?1",
            [hash.as_bytes()],
            |row| row.get(0),
        )
        .optional()?)
}

/// Replaces the device's refresh token, remembering the old hash (usable
/// once more within [`REFRESH_GRACE_SECS`], see [`take_refresh_grace`]), and
/// records the device as seen. Returns false if `old` is no longer current
/// (a concurrent rotation won) or the device is revoked.
pub fn rotate_refresh(
    conn: &Connection,
    device_id: Uuid,
    old: &TokenHash,
    new: &TokenHash,
    ip: Option<&str>,
    now: i64,
) -> Result<bool, StoreError> {
    let changed = conn.execute(
        "UPDATE devices SET refresh_hash = ?3, last_seen_at = ?4, last_ip = COALESCE(?5, last_ip)
         WHERE id = ?1 AND refresh_hash = ?2 AND revoked_at IS NULL",
        params![device_id, old.as_bytes(), new.as_bytes(), now, ip],
    )?;
    if changed != 1 {
        return Ok(false);
    }
    // Only the immediately previous token gets the grace.
    conn.execute(
        "UPDATE refresh_history SET grace_until = NULL WHERE device_id = ?1",
        [device_id],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO refresh_history (hash, device_id, retired_at, grace_until)
         VALUES (?1, ?2, ?3, ?4)",
        params![old.as_bytes(), device_id, now, now + REFRESH_GRACE_SECS],
    )?;
    Ok(true)
}

/// Uses up the grace of a retired refresh token: succeeds once, within
/// [`REFRESH_GRACE_SECS`] of its rotation, and only for the device's
/// immediately previous token. Returns its device.
pub fn take_refresh_grace(
    conn: &Connection,
    hash: &TokenHash,
    now: i64,
) -> Result<Option<Uuid>, StoreError> {
    Ok(conn
        .query_row(
            "UPDATE refresh_history SET grace_until = NULL
             WHERE hash = ?1 AND grace_until >= ?2
             RETURNING device_id",
            params![hash.as_bytes(), now],
            |row| row.get(0),
        )
        .optional()?)
}

/// After [`take_refresh_grace`]: retires the device's current refresh token
/// (the one whose response was lost; presenting it later counts as reuse)
/// and installs `new`. Returns false if the device is revoked or unknown.
pub fn replace_current_refresh(
    conn: &Connection,
    device_id: Uuid,
    new: &TokenHash,
    ip: Option<&str>,
    now: i64,
) -> Result<bool, StoreError> {
    let current: Option<Vec<u8>> = conn
        .query_row(
            "SELECT refresh_hash FROM devices WHERE id = ?1 AND revoked_at IS NULL",
            [device_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let Some(current) = current else {
        return Ok(false);
    };
    conn.execute(
        "INSERT OR IGNORE INTO refresh_history (hash, device_id, retired_at, grace_until)
         VALUES (?1, ?2, ?3, NULL)",
        params![current, device_id, now],
    )?;
    conn.execute(
        "UPDATE devices SET refresh_hash = ?2, last_seen_at = ?3, last_ip = COALESCE(?4, last_ip)
         WHERE id = ?1",
        params![device_id, new.as_bytes(), now, ip],
    )?;
    Ok(true)
}

/// Revokes the device: its refresh token stops working (it is kept, so a
/// later refresh is told `device_revoked`) and its access tokens are
/// deleted. Returns false if it was unknown or already revoked.
pub fn revoke_device(conn: &Connection, id: Uuid, now: i64) -> Result<bool, StoreError> {
    let changed = conn.execute(
        "UPDATE devices SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL",
        params![id, now],
    )?;
    conn.execute("DELETE FROM access_tokens WHERE device_id = ?1", [id])?;
    conn.execute(
        "UPDATE refresh_history SET grace_until = NULL WHERE device_id = ?1",
        [id],
    )?;
    Ok(changed == 1)
}

/// Revokes all of a user's live devices; returns the ones that were live.
pub fn revoke_user_devices(
    conn: &Connection,
    user_id: Uuid,
    now: i64,
) -> Result<Vec<Uuid>, StoreError> {
    revoke_devices_except(conn, user_id, None, now)
}

/// Revokes all of a user's live devices but `keep` (a password change keeps
/// the device that made it); returns the ones revoked.
pub fn revoke_other_devices(
    conn: &Connection,
    user_id: Uuid,
    keep: Uuid,
    now: i64,
) -> Result<Vec<Uuid>, StoreError> {
    revoke_devices_except(conn, user_id, Some(keep), now)
}

/// Revokes all of a user's live devices but `keep`, if given; returns the
/// ones revoked.
pub fn revoke_devices_except(
    conn: &Connection,
    user_id: Uuid,
    keep: Option<Uuid>,
    now: i64,
) -> Result<Vec<Uuid>, StoreError> {
    let live: Vec<Uuid> = {
        let mut stmt =
            conn.prepare("SELECT id FROM devices WHERE user_id = ?1 AND revoked_at IS NULL")?;
        let rows = stmt.query_map([user_id], |row| row.get(0))?;
        rows.collect::<Result<Vec<Uuid>, _>>()?
            .into_iter()
            .filter(|id| Some(*id) != keep)
            .collect()
    };
    for id in &live {
        revoke_device(conn, *id, now)?;
    }
    Ok(live)
}

pub fn set_passphrase_at(conn: &Connection, device_id: Uuid, now: i64) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE devices SET passphrase_at = ?2 WHERE id = ?1",
        params![device_id, now],
    )? == 1)
}

pub fn create_access_token(
    conn: &Connection,
    device_id: Uuid,
    hash: &TokenHash,
    expires_at: i64,
) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO access_tokens (hash, device_id, expires_at) VALUES (?1, ?2, ?3)",
        params![hash.as_bytes(), device_id, expires_at],
    )?;
    Ok(())
}

/// The owner of a live access token: unexpired, device not revoked, user
/// not disabled. `None` otherwise.
pub fn access_token_owner(
    conn: &Connection,
    hash: &TokenHash,
    now: i64,
) -> Result<Option<TokenOwner>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT d.id, d.user_id FROM access_tokens t
             JOIN devices d ON d.id = t.device_id
             JOIN users u ON u.id = d.user_id
             WHERE t.hash = ?1 AND t.expires_at > ?2 AND d.revoked_at IS NULL AND u.disabled = 0",
            params![hash.as_bytes(), now],
            |row| {
                Ok(TokenOwner {
                    device_id: row.get(0)?,
                    user_id: row.get(1)?,
                })
            },
        )
        .optional()?)
}

pub fn purge_expired_access_tokens(conn: &Connection, now: i64) -> Result<usize, StoreError> {
    Ok(conn.execute("DELETE FROM access_tokens WHERE expires_at <= ?1", [now])?)
}

/// Both sign-in policies forget failures within an hour of locked_until.
pub fn purge_throttle(conn: &Connection, now: i64) -> Result<usize, StoreError> {
    Ok(conn.execute(
        "DELETE FROM throttle WHERE locked_until <= ?1",
        [now.saturating_sub(3600)],
    )?)
}

/// Housekeeping, run with refreshes: expired access tokens, rotated refresh
/// tokens retired before `history_before` (reuse of anything older is then
/// just an unknown token), expired invites, and used or expired setup
/// tokens. Returns the rows removed.
pub fn purge_stale(conn: &Connection, now: i64, history_before: i64) -> Result<usize, StoreError> {
    let mut removed = purge_expired_access_tokens(conn, now)?;
    removed += conn.execute(
        "DELETE FROM refresh_history WHERE retired_at < ?1",
        [history_before],
    )?;
    removed += conn.execute("DELETE FROM invites WHERE expires_at <= ?1", [now])?;
    removed += conn.execute(
        "DELETE FROM setup_tokens WHERE used_at IS NOT NULL OR expires_at <= ?1",
        [now],
    )?;
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{create_user, delete_user, set_disabled, test_conn};
    use halo_server_auth::hash_token;

    #[test]
    fn refresh_rotation_keeps_history() {
        let conn = test_conn();
        let user = create_user(&conn, "ada", false, 0).unwrap();
        let r1 = hash_token("r1");
        let device =
            create_device(&conn, user.id, "Mac", "macOS", &r1, Some("10.0.0.1"), 5).unwrap();
        assert_eq!(get_device(&conn, device.id).unwrap().unwrap(), device);
        assert_eq!(
            device_by_refresh(&conn, &r1).unwrap().unwrap().id,
            device.id
        );
        let r2 = hash_token("r2");
        assert!(rotate_refresh(&conn, device.id, &r1, &r2, None, 9).unwrap());
        assert!(!rotate_refresh(&conn, device.id, &r1, &hash_token("r3"), None, 9).unwrap());
        assert!(device_by_refresh(&conn, &r1).unwrap().is_none());
        assert_eq!(
            device_by_retired_refresh(&conn, &r1).unwrap(),
            Some(device.id)
        );
        let seen = device_by_refresh(&conn, &r2).unwrap().unwrap();
        assert_eq!(seen.last_seen_at, 9);
        assert_eq!(seen.last_ip.as_deref(), Some("10.0.0.1"));
    }

    #[test]
    fn only_the_previous_token_has_a_one_time_grace() {
        let conn = test_conn();
        let user = create_user(&conn, "ada", false, 0).unwrap();
        let (r1, r2, r3) = (hash_token("r1"), hash_token("r2"), hash_token("r3"));
        let device = create_device(&conn, user.id, "Mac", "macOS", &r1, None, 0).unwrap();
        assert!(rotate_refresh(&conn, device.id, &r1, &r2, None, 100).unwrap());
        assert!(rotate_refresh(&conn, device.id, &r2, &r3, None, 110).unwrap());
        // r1 is no longer the previous token; r2 is, until 110 + 60.
        assert_eq!(take_refresh_grace(&conn, &r1, 111).unwrap(), None);
        assert_eq!(
            take_refresh_grace(&conn, &r2, 171).unwrap(),
            None,
            "too late"
        );
        assert_eq!(
            take_refresh_grace(&conn, &r2, 170).unwrap(),
            Some(device.id)
        );
        assert_eq!(take_refresh_grace(&conn, &r2, 170).unwrap(), None, "once");
        // The lost current token is retired without a grace.
        let r4 = hash_token("r4");
        assert!(replace_current_refresh(&conn, device.id, &r4, Some("10.0.0.2"), 170).unwrap());
        assert_eq!(
            device_by_retired_refresh(&conn, &r3).unwrap(),
            Some(device.id)
        );
        assert_eq!(take_refresh_grace(&conn, &r3, 170).unwrap(), None);
        let now = device_by_refresh(&conn, &r4).unwrap().unwrap();
        assert_eq!(
            (now.last_seen_at, now.last_ip.as_deref()),
            (170, Some("10.0.0.2"))
        );
        // Revoking ends any grace and the current token, but keeps it known.
        let r5 = hash_token("r5");
        assert!(rotate_refresh(&conn, device.id, &r4, &r5, None, 200).unwrap());
        revoke_device(&conn, device.id, 201).unwrap();
        assert_eq!(take_refresh_grace(&conn, &r4, 201).unwrap(), None);
        assert!(!replace_current_refresh(&conn, device.id, &hash_token("r6"), None, 201).unwrap());
        let revoked = device_by_refresh(&conn, &r5).unwrap().unwrap();
        assert_eq!(revoked.revoked_at, Some(201));
    }

    #[test]
    fn throttle_cleanup_keeps_recent_failures_and_active_locks() {
        let conn = test_conn();
        for (key, until) in [("old", 1), ("recent", 4000), ("locked", 5000)] {
            crate::store::put_throttle(
                &conn,
                key,
                halo_server_auth::ThrottleState {
                    failures: 1,
                    locked_until: until,
                },
            )
            .unwrap();
        }
        assert_eq!(purge_throttle(&conn, 4100).unwrap(), 1);
        assert_eq!(
            crate::store::get_throttle(&conn, "old").unwrap().failures,
            0
        );
        for key in ["recent", "locked"] {
            assert_eq!(crate::store::get_throttle(&conn, key).unwrap().failures, 1);
        }
    }

    #[test]
    fn stale_rows_are_purged() {
        let conn = test_conn();
        let user = create_user(&conn, "ada", false, 0).unwrap();
        let (r1, r2, r3) = (hash_token("r1"), hash_token("r2"), hash_token("r3"));
        let device = create_device(&conn, user.id, "Mac", "macOS", &r1, None, 0).unwrap();
        rotate_refresh(&conn, device.id, &r1, &r2, None, 10).unwrap();
        rotate_refresh(&conn, device.id, &r2, &r3, None, 500).unwrap();
        create_access_token(&conn, device.id, &hash_token("a1"), 100).unwrap();
        create_access_token(&conn, device.id, &hash_token("a2"), 900).unwrap();
        crate::store::create_invite(&conn, user.id, &hash_token("i1"), 100).unwrap();
        crate::store::create_invite(&conn, user.id, &hash_token("i2"), 900).unwrap();
        let (s1, s2, s3) = (hash_token("s1"), hash_token("s2"), hash_token("s3"));
        crate::store::create_setup_token(&conn, &s1, None, None).unwrap();
        crate::store::create_setup_token(&conn, &s2, Some(user.id), Some(100)).unwrap();
        crate::store::create_setup_token(&conn, &s3, None, None).unwrap();
        crate::store::mark_setup_token_used(&conn, &s3, 50).unwrap();
        // At 200, keeping history from 100 on: a1, r1, i1, s2 and s3 go.
        assert_eq!(purge_stale(&conn, 200, 100).unwrap(), 5);
        assert_eq!(device_by_retired_refresh(&conn, &r1).unwrap(), None);
        assert_eq!(
            device_by_retired_refresh(&conn, &r2).unwrap(),
            Some(device.id)
        );
        assert!(crate::store::find_invite(&conn, &hash_token("i2"))
            .unwrap()
            .is_some());
        assert!(crate::store::find_setup_token(&conn, &s1)
            .unwrap()
            .is_some());
        assert!(crate::store::find_setup_token(&conn, &s3)
            .unwrap()
            .is_none());
    }

    #[test]
    fn access_tokens_stop_on_expiry_revoke_and_disable() {
        let conn = test_conn();
        let user = create_user(&conn, "ada", false, 0).unwrap();
        let device =
            create_device(&conn, user.id, "Mac", "macOS", &hash_token("r"), None, 0).unwrap();
        let access = hash_token("a");
        create_access_token(&conn, device.id, &access, 100).unwrap();
        let owner = TokenOwner {
            device_id: device.id,
            user_id: user.id,
        };
        assert_eq!(access_token_owner(&conn, &access, 99).unwrap(), Some(owner));
        assert_eq!(access_token_owner(&conn, &access, 100).unwrap(), None);
        set_disabled(&conn, user.id, true).unwrap();
        assert_eq!(access_token_owner(&conn, &access, 50).unwrap(), None);
        set_disabled(&conn, user.id, false).unwrap();
        assert_eq!(purge_expired_access_tokens(&conn, 50).unwrap(), 0);
        assert!(revoke_device(&conn, device.id, 60).unwrap());
        assert!(!revoke_device(&conn, device.id, 61).unwrap());
        assert_eq!(access_token_owner(&conn, &access, 50).unwrap(), None);
        let revoked = get_device(&conn, device.id).unwrap().unwrap();
        assert_eq!(revoked.revoked_at, Some(60));
        // Still found, so a refresh can report the revocation.
        assert_eq!(
            device_by_refresh(&conn, &hash_token("r"))
                .unwrap()
                .unwrap()
                .revoked_at,
            Some(60)
        );
        assert!(!rotate_refresh(
            &conn,
            device.id,
            &hash_token("r"),
            &hash_token("x"),
            None,
            61
        )
        .unwrap());
    }

    #[test]
    fn user_wide_revoke_listing_and_cascade() {
        let conn = test_conn();
        let ada = create_user(&conn, "ada", false, 0).unwrap();
        let bob = create_user(&conn, "bob", false, 0).unwrap();
        let d1 = create_device(&conn, ada.id, "Mac", "macOS", &hash_token("1"), None, 1).unwrap();
        let d2 = create_device(&conn, ada.id, "iPhone", "iOS", &hash_token("2"), None, 2).unwrap();
        let d3 = create_device(&conn, bob.id, "Mac", "macOS", &hash_token("3"), None, 3).unwrap();
        revoke_device(&conn, d1.id, 4).unwrap();
        assert_eq!(revoke_user_devices(&conn, ada.id, 5).unwrap(), vec![d2.id]);
        let all: Vec<Uuid> = list_devices(&conn, None)
            .unwrap()
            .iter()
            .map(|d| d.id)
            .collect();
        assert_eq!(all, [d3.id, d2.id, d1.id]);
        assert_eq!(list_devices(&conn, Some(bob.id)).unwrap().len(), 1);
        assert!(set_passphrase_at(&conn, d3.id, 7).unwrap());
        assert_eq!(
            get_device(&conn, d3.id).unwrap().unwrap().passphrase_at,
            Some(7)
        );
        delete_user(&conn, bob.id).unwrap();
        assert!(get_device(&conn, d3.id).unwrap().is_none());
    }
}
