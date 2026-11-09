//! Vaults and grants.

use halo_server_api::{Role, Scope};
use rusqlite::{params, Connection, OptionalExtension, Row};
use uuid::Uuid;

use crate::StoreError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vault {
    pub id: Uuid,
    pub owner_id: Uuid,
    pub created_at: i64,
    /// Set when the vault was deleted (its records are gone; only its owner
    /// can use the id again).
    pub deleted_at: Option<i64>,
}

/// What [`create_vault`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateVault {
    /// A new vault.
    Created,
    /// The caller's own deleted vault, live again with a fresh self-grant;
    /// its `seq` carries on from where it stopped.
    Recreated,
    /// The caller already has this live vault; nothing changed.
    ExistsLive,
    /// Someone else's vault (live or deleted); nothing changed.
    Unavailable,
}

#[derive(Clone, PartialEq, Eq)]
pub struct GrantRow {
    pub vault_id: Uuid,
    pub user_id: Uuid,
    pub role: Role,
    pub scope: Scope,
    pub wrapped_vk: Vec<u8>,
    pub created_at: i64,
}

impl std::fmt::Debug for GrantRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GrantRow")
            .field("vault_id", &self.vault_id)
            .field("user_id", &self.user_id)
            .field("role", &self.role)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

/// Admin listing: one live vault with its size. The vault name is encrypted
/// and never known to the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultStats {
    pub id: Uuid,
    pub owner_id: Uuid,
    /// `None` when the owner was deleted with "keep their vaults".
    pub owner_username: Option<String>,
    pub created_at: i64,
    /// Live records, tombstones excluded.
    pub record_count: u64,
    /// Total envelope bytes, tombstones included.
    pub size_bytes: u64,
    /// Latest record write, if any.
    pub last_change: Option<i64>,
}

fn role_text(role: Role) -> &'static str {
    match role {
        Role::Viewer => "viewer",
        Role::Editor => "editor",
        Role::Manager => "manager",
    }
}

fn role_from_text(text: &str) -> Option<Role> {
    match text {
        "viewer" => Some(Role::Viewer),
        "editor" => Some(Role::Editor),
        "manager" => Some(Role::Manager),
        _ => None,
    }
}

fn corrupt(index: usize, what: &'static str) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        index,
        rusqlite::types::Type::Text,
        Box::new(StoreError::Corrupt(what)),
    )
}

fn grant_from_row(row: &Row<'_>, at: usize) -> rusqlite::Result<GrantRow> {
    let role: String = row.get(at + 2)?;
    let scope: String = row.get(at + 3)?;
    Ok(GrantRow {
        vault_id: row.get(at)?,
        user_id: row.get(at + 1)?,
        role: role_from_text(&role).ok_or_else(|| corrupt(at + 2, "grant role"))?,
        scope: serde_json::from_str(&scope).map_err(|_| corrupt(at + 3, "grant scope"))?,
        wrapped_vk: row.get(at + 4)?,
        created_at: row.get(at + 5)?,
    })
}

fn vault_from_row(row: &Row<'_>) -> rusqlite::Result<Vault> {
    Ok(Vault {
        id: row.get(0)?,
        owner_id: row.get(1)?,
        created_at: row.get(2)?,
        deleted_at: row.get(3)?,
    })
}

const GRANT_COLUMNS: &str = "g.vault_id, g.user_id, g.role, g.scope, g.wrapped_vk, g.created_at";

/// Creates the vault, its sequence counter and the owner's self-grant
/// (Manager, All), or re-creates the owner's own deleted vault (keeping its
/// counter, so `seq` never goes back). Run inside a write transaction.
pub fn create_vault(
    conn: &Connection,
    id: Uuid,
    owner_id: Uuid,
    wrapped_vk: &[u8],
    now: i64,
) -> Result<CreateVault, StoreError> {
    let outcome = match get_vault(conn, id)? {
        None => {
            conn.execute(
                "INSERT INTO vaults (id, owner_id, created_at) VALUES (?1, ?2, ?3)",
                params![id, owner_id, now],
            )?;
            conn.execute(
                "INSERT INTO vault_seq (vault_id, next_seq) VALUES (?1, 1)",
                [id],
            )?;
            CreateVault::Created
        }
        Some(vault) if vault.owner_id != owner_id => return Ok(CreateVault::Unavailable),
        Some(vault) if vault.deleted_at.is_none() => return Ok(CreateVault::ExistsLive),
        Some(_) => {
            conn.execute(
                "UPDATE vaults SET deleted_at = NULL, created_at = ?2 WHERE id = ?1",
                params![id, now],
            )?;
            conn.execute(
                "INSERT OR IGNORE INTO vault_seq (vault_id, next_seq) VALUES (?1, 1)",
                [id],
            )?;
            CreateVault::Recreated
        }
    };
    let scope = serde_json::to_string(&Scope::All).map_err(|_| StoreError::Corrupt("scope"))?;
    conn.execute(
        "INSERT INTO grants (vault_id, user_id, role, scope, wrapped_vk, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            id,
            owner_id,
            role_text(Role::Manager),
            scope,
            wrapped_vk,
            now
        ],
    )?;
    Ok(outcome)
}

/// The vault row, deleted or not.
pub fn get_vault(conn: &Connection, id: Uuid) -> Result<Option<Vault>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT id, owner_id, created_at, deleted_at FROM vaults WHERE id = ?1",
            [id],
            vault_from_row,
        )
        .optional()?)
}

/// The user's grant on a live vault.
pub fn grant_for(
    conn: &Connection,
    vault_id: Uuid,
    user_id: Uuid,
) -> Result<Option<GrantRow>, StoreError> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {GRANT_COLUMNS} FROM grants g JOIN vaults v ON v.id = g.vault_id
                 WHERE g.vault_id = ?1 AND g.user_id = ?2 AND v.deleted_at IS NULL"
            ),
            params![vault_id, user_id],
            |row| grant_from_row(row, 0),
        )
        .optional()?)
}

/// Live vaults the user holds a grant on, oldest first.
pub fn vaults_for_user(
    conn: &Connection,
    user_id: Uuid,
) -> Result<Vec<(Vault, GrantRow)>, StoreError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT v.id, v.owner_id, v.created_at, v.deleted_at, {GRANT_COLUMNS}
         FROM grants g JOIN vaults v ON v.id = g.vault_id
         WHERE g.user_id = ?1 AND v.deleted_at IS NULL
         ORDER BY v.created_at, v.id"
    ))?;
    let rows = stmt.query_map([user_id], |row| {
        Ok((vault_from_row(row)?, grant_from_row(row, 4)?))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Users holding a grant on the vault (whom to poke).
pub fn vault_members(conn: &Connection, vault_id: Uuid) -> Result<Vec<Uuid>, StoreError> {
    let mut stmt = conn.prepare("SELECT user_id FROM grants WHERE vault_id = ?1")?;
    let rows = stmt.query_map([vault_id], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Live vaults the user owns.
pub fn vaults_owned_by(conn: &Connection, owner_id: Uuid) -> Result<Vec<Uuid>, StoreError> {
    let mut stmt =
        conn.prepare("SELECT id FROM vaults WHERE owner_id = ?1 AND deleted_at IS NULL")?;
    let rows = stmt.query_map([owner_id], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Tombstones a live vault and erases its records and grants. Its `seq`
/// counter stays, so a re-created vault carries on above every `seq` a
/// client saw. Returns the former members, or `None` if it was unknown or
/// already deleted. Run inside a transaction.
pub fn delete_vault(
    conn: &Connection,
    id: Uuid,
    now: i64,
) -> Result<Option<Vec<Uuid>>, StoreError> {
    let changed = conn.execute(
        "UPDATE vaults SET deleted_at = ?2 WHERE id = ?1 AND deleted_at IS NULL",
        params![id, now],
    )?;
    if changed == 0 {
        return Ok(None);
    }
    let members = vault_members(conn, id)?;
    conn.execute("DELETE FROM records WHERE vault_id = ?1", [id])?;
    conn.execute("DELETE FROM grants WHERE vault_id = ?1", [id])?;
    Ok(Some(members))
}

/// Every live vault with its owner, record count, size and last change.
pub fn vault_stats(conn: &Connection) -> Result<Vec<VaultStats>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT v.id, v.owner_id, u.username, v.created_at,
                COALESCE(SUM(CASE WHEN r.deleted = 0 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(LENGTH(r.envelope)), 0),
                MAX(r.updated_at)
         FROM vaults v
         LEFT JOIN users u ON u.id = v.owner_id
         LEFT JOIN records r ON r.vault_id = v.id
         WHERE v.deleted_at IS NULL
         GROUP BY v.id
         ORDER BY v.created_at, v.id",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(VaultStats {
            id: row.get(0)?,
            owner_id: row.get(1)?,
            owner_username: row.get(2)?,
            created_at: row.get(3)?,
            record_count: u64::try_from(row.get::<_, i64>(4)?).unwrap_or(0),
            size_bytes: u64::try_from(row.get::<_, i64>(5)?).unwrap_or(0),
            last_change: row.get(6)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{create_user, delete_user, test_conn};

    #[test]
    fn create_makes_an_owner_grant_and_refuses_reuse() {
        let conn = test_conn();
        let ada = create_user(&conn, "ada", false, 0).unwrap();
        let bob = create_user(&conn, "bob", false, 0).unwrap();
        let id = Uuid::new_v4();
        assert_eq!(
            create_vault(&conn, id, ada.id, &[5; 40], 10).unwrap(),
            CreateVault::Created
        );
        assert_eq!(
            create_vault(&conn, id, bob.id, &[6; 40], 11).unwrap(),
            CreateVault::Unavailable
        );
        assert_eq!(
            create_vault(&conn, id, ada.id, &[6; 40], 11).unwrap(),
            CreateVault::ExistsLive
        );
        let grant = grant_for(&conn, id, ada.id).unwrap().unwrap();
        assert_eq!(
            (grant.role, grant.scope.clone()),
            (Role::Manager, Scope::All)
        );
        assert_eq!(grant.wrapped_vk, vec![5; 40]);
        assert!(grant_for(&conn, id, bob.id).unwrap().is_none());
        let mine = vaults_for_user(&conn, ada.id).unwrap();
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].0.owner_id, ada.id);
        assert!(vaults_for_user(&conn, bob.id).unwrap().is_empty());
        assert_eq!(vault_members(&conn, id).unwrap(), vec![ada.id]);
        assert_eq!(vaults_owned_by(&conn, ada.id).unwrap(), vec![id]);
    }

    #[test]
    fn delete_tombstones_and_only_the_owner_recreates() {
        let conn = test_conn();
        let ada = create_user(&conn, "ada", false, 0).unwrap();
        let bob = create_user(&conn, "bob", false, 0).unwrap();
        let id = Uuid::new_v4();
        create_vault(&conn, id, ada.id, &[1], 1).unwrap();
        assert_eq!(delete_vault(&conn, id, 2).unwrap(), Some(vec![ada.id]));
        assert_eq!(delete_vault(&conn, id, 3).unwrap(), None);
        assert_eq!(get_vault(&conn, id).unwrap().unwrap().deleted_at, Some(2));
        assert!(grant_for(&conn, id, ada.id).unwrap().is_none());
        assert!(vaults_for_user(&conn, ada.id).unwrap().is_empty());
        assert!(vault_stats(&conn).unwrap().is_empty());
        assert_eq!(
            create_vault(&conn, id, bob.id, &[2], 4).unwrap(),
            CreateVault::Unavailable
        );
        assert_eq!(
            create_vault(&conn, id, ada.id, &[3], 5).unwrap(),
            CreateVault::Recreated
        );
        let vault = get_vault(&conn, id).unwrap().unwrap();
        assert_eq!((vault.deleted_at, vault.created_at), (None, 5));
        assert_eq!(
            grant_for(&conn, id, ada.id).unwrap().unwrap().wrapped_vk,
            vec![3]
        );
        assert_eq!(vault_stats(&conn).unwrap().len(), 1);
    }

    #[test]
    fn stats_survive_a_deleted_owner() {
        let conn = test_conn();
        let ada = create_user(&conn, "ada", false, 0).unwrap();
        let id = Uuid::new_v4();
        create_vault(&conn, id, ada.id, &[1], 1).unwrap();
        let stats = vault_stats(&conn).unwrap();
        assert_eq!(stats[0].owner_username.as_deref(), Some("ada"));
        assert_eq!((stats[0].record_count, stats[0].size_bytes), (0, 0));
        assert_eq!(stats[0].last_change, None);
        delete_user(&conn, ada.id).unwrap();
        let stats = vault_stats(&conn).unwrap();
        assert_eq!(stats[0].owner_username, None);
        assert_eq!(stats[0].owner_id, ada.id);
        assert!(vault_members(&conn, id).unwrap().is_empty());
    }
}
