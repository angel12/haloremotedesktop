//! Rows of the `throttle` table, keyed by e.g. `"signin-ip:10.0.0.1"`.
//! The policy itself lives in `halo_server_auth::ThrottlePolicy`.

use halo_server_auth::ThrottleState;
use rusqlite::{params, Connection, OptionalExtension};

use crate::StoreError;

/// The stored state, or the default (no failures) if none.
pub fn get_throttle(conn: &Connection, key: &str) -> Result<ThrottleState, StoreError> {
    Ok(conn
        .query_row(
            "SELECT failures, locked_until FROM throttle WHERE key = ?1",
            [key],
            |row| {
                Ok(ThrottleState {
                    failures: row.get(0)?,
                    locked_until: row.get(1)?,
                })
            },
        )
        .optional()?
        .unwrap_or_default())
}

pub fn put_throttle(conn: &Connection, key: &str, state: ThrottleState) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO throttle (key, failures, locked_until) VALUES (?1, ?2, ?3)
         ON CONFLICT (key) DO UPDATE SET failures = excluded.failures,
                                         locked_until = excluded.locked_until",
        params![key, state.failures, state.locked_until],
    )?;
    Ok(())
}

pub fn clear_throttle(conn: &Connection, key: &str) -> Result<(), StoreError> {
    conn.execute("DELETE FROM throttle WHERE key = ?1", [key])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::test_conn;
    use halo_server_auth::SIGN_IN_BACKOFF;

    #[test]
    fn rows_round_trip_and_clear() {
        let conn = test_conn();
        assert_eq!(get_throttle(&conn, "k").unwrap(), ThrottleState::default());
        let mut state = ThrottleState::default();
        for _ in 0..4 {
            state = SIGN_IN_BACKOFF.record_failure(get_throttle(&conn, "k").unwrap(), 100);
            put_throttle(&conn, "k", state).unwrap();
        }
        assert_eq!(get_throttle(&conn, "k").unwrap(), state);
        assert_eq!(SIGN_IN_BACKOFF.check(state, 100), Err(2));
        clear_throttle(&conn, "k").unwrap();
        assert_eq!(get_throttle(&conn, "k").unwrap(), ThrottleState::default());
    }
}
