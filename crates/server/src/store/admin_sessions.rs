//! Web admin sessions (used by the admin UI in plan S2). The cookie holds a
//! token; only its hash is stored.

use halo_server_auth::TokenHash;
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use crate::StoreError;

#[derive(Clone, PartialEq, Eq)]
pub struct AdminSession {
    pub user_id: Uuid,
    pub csrf: String,
    /// Absolute expiry (Unix seconds).
    pub expires_at: i64,
    /// Idle expiry, pushed forward on each request.
    pub idle_at: i64,
}

impl std::fmt::Debug for AdminSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdminSession")
            .field("user_id", &self.user_id)
            .field("expires_at", &self.expires_at)
            .field("idle_at", &self.idle_at)
            .finish_non_exhaustive()
    }
}

pub fn create_admin_session(
    conn: &Connection,
    hash: &TokenHash,
    session: &AdminSession,
) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO admin_sessions (hash, user_id, csrf, expires_at, idle_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            hash.as_bytes(),
            session.user_id,
            session.csrf,
            session.expires_at,
            session.idle_at
        ],
    )?;
    Ok(())
}

/// The stored session, expired or not; callers compare against `now`.
pub fn get_admin_session(
    conn: &Connection,
    hash: &TokenHash,
) -> Result<Option<AdminSession>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT user_id, csrf, expires_at, idle_at FROM admin_sessions WHERE hash = ?1",
            [hash.as_bytes()],
            |row| {
                Ok(AdminSession {
                    user_id: row.get(0)?,
                    csrf: row.get(1)?,
                    expires_at: row.get(2)?,
                    idle_at: row.get(3)?,
                })
            },
        )
        .optional()?)
}

/// Refresh a live session without shortening its deadline on out-of-order requests.
pub fn touch_admin_session(
    conn: &Connection,
    hash: &TokenHash,
    now: i64,
    idle_at: i64,
) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE admin_sessions SET idle_at = MAX(idle_at, MIN(?3, expires_at))
         WHERE hash = ?1 AND expires_at > ?2 AND idle_at > ?2",
        params![hash.as_bytes(), now, idle_at],
    )? == 1)
}

pub fn delete_admin_session(conn: &Connection, hash: &TokenHash) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "DELETE FROM admin_sessions WHERE hash = ?1",
        [hash.as_bytes()],
    )? == 1)
}

/// Deletes sessions past their absolute or idle expiry; returns how many.
pub fn purge_expired_admin_sessions(conn: &Connection, now: i64) -> Result<usize, StoreError> {
    Ok(conn.execute(
        "DELETE FROM admin_sessions WHERE expires_at <= ?1 OR idle_at <= ?1",
        [now],
    )?)
}

pub fn delete_admin_sessions_for(conn: &Connection, user_id: Uuid) -> Result<usize, StoreError> {
    Ok(conn.execute("DELETE FROM admin_sessions WHERE user_id = ?1", [user_id])?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{create_user, test_conn};
    use halo_server_auth::hash_token;

    #[test]
    fn sessions_round_trip_touch_and_delete() {
        let conn = test_conn();
        let admin = create_user(&conn, "root", true, 0).unwrap();
        let hash = hash_token("cookie");
        let session = AdminSession {
            user_id: admin.id,
            csrf: "csrf-token".into(),
            expires_at: 100,
            idle_at: 30,
        };
        create_admin_session(&conn, &hash, &session).unwrap();
        assert_eq!(
            get_admin_session(&conn, &hash).unwrap(),
            Some(session.clone())
        );
        assert!(!format!("{session:?}").contains("csrf-token"));
        assert!(touch_admin_session(&conn, &hash, 20, 60).unwrap());
        assert!(touch_admin_session(&conn, &hash, 10, 50).unwrap());
        assert_eq!(
            get_admin_session(&conn, &hash).unwrap().unwrap().idle_at,
            60
        );
        assert!(!touch_admin_session(&conn, &hash, 60, 90).unwrap());
        assert!(delete_admin_session(&conn, &hash).unwrap());
        assert!(!touch_admin_session(&conn, &hash, 20, 60).unwrap());
        create_admin_session(&conn, &hash, &session).unwrap();
        assert_eq!(delete_admin_sessions_for(&conn, admin.id).unwrap(), 1);
        assert!(get_admin_session(&conn, &hash).unwrap().is_none());
    }

    #[test]
    fn expired_sessions_are_purged() {
        let conn = test_conn();
        let admin = create_user(&conn, "root", true, 0).unwrap();
        let session = |expires_at, idle_at| AdminSession {
            user_id: admin.id,
            csrf: "c".into(),
            expires_at,
            idle_at,
        };
        create_admin_session(&conn, &hash_token("live"), &session(200, 150)).unwrap();
        create_admin_session(&conn, &hash_token("idle"), &session(200, 100)).unwrap();
        create_admin_session(&conn, &hash_token("old"), &session(100, 150)).unwrap();
        assert_eq!(purge_expired_admin_sessions(&conn, 100).unwrap(), 2);
        assert!(get_admin_session(&conn, &hash_token("live"))
            .unwrap()
            .is_some());
    }
}
