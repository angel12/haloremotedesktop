//! Vaults and grants.

use halo_server_api::{Role, Scope};
use halo_vault_log::{EntryBody, LogEntry};
use rusqlite::{params, Connection, OptionalExtension, Row};
use uuid::Uuid;

use super::log::{append_log, head_from_columns, StoredHead};
use crate::StoreError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vault {
    pub id: Uuid,
    pub owner_id: Uuid,
    pub created_at: i64,
    /// Set when the vault was deleted (its records are gone; only its owner
    /// can use the id again).
    pub deleted_at: Option<i64>,
    /// The vault key generation (1 until a rotation).
    pub key_id: u32,
    /// When a removal or narrowing began awaiting a rotation, if one does.
    pub rotation_due: Option<i64>,
    /// The membership log's head; `None` while the log is empty.
    pub log_head: Option<StoredHead>,
    /// Whether admins can recover it, mirrored from the log.
    pub recovery: VaultRecovery,
}

/// `vaults.recovery`: the log's recovery switch, mirrored where a
/// `recovery_on` or `recovery_off` is appended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VaultRecovery {
    /// The log never held `recovery_on` or `recovery_off`.
    Never,
    /// The latest switch was `recovery_on`: the vault is recoverable by admins.
    On,
    /// The latest switch was `recovery_off`.
    Off,
}

impl VaultRecovery {
    /// The text the column stores.
    pub fn as_str(self) -> &'static str {
        match self {
            VaultRecovery::Never => "never",
            VaultRecovery::On => "on",
            VaultRecovery::Off => "off",
        }
    }

    fn from_text(text: &str) -> Option<VaultRecovery> {
        match text {
            "never" => Some(VaultRecovery::Never),
            "on" => Some(VaultRecovery::On),
            "off" => Some(VaultRecovery::Off),
            _ => None,
        }
    }
}

fn recovery_column(row: &Row<'_>, index: usize) -> rusqlite::Result<VaultRecovery> {
    let text: String = row.get(index)?;
    VaultRecovery::from_text(&text).ok_or_else(|| corrupt(index, "vault recovery"))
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
    /// The vault key generation `wrapped_vk` belongs to.
    pub key_id: u32,
    /// The credentials-all key generation; 1 is derived from the vault key.
    pub cak_key_id: u32,
    pub wrapped_cak: Option<Vec<u8>>,
    /// `(credential id, sealed credential key)`, ascending by id.
    pub wrapped_cks: Vec<(Uuid, Vec<u8>)>,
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
    /// Members with access (administrator-removed ones excluded).
    pub member_count: u32,
    /// Whether admins can recover it.
    pub recovery: VaultRecovery,
}

pub(super) fn role_text(role: Role) -> &'static str {
    match role {
        Role::Viewer => "viewer",
        Role::Editor => "editor",
        Role::Manager => "manager",
    }
}

pub(super) fn role_from_text(text: &str) -> Option<Role> {
    match text {
        "viewer" => Some(Role::Viewer),
        "editor" => Some(Role::Editor),
        "manager" => Some(Role::Manager),
        _ => None,
    }
}

pub(super) fn corrupt(index: usize, what: &'static str) -> rusqlite::Error {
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
        key_id: row.get(at + 6)?,
        cak_key_id: row.get(at + 7)?,
        wrapped_cak: row.get(at + 8)?,
        wrapped_cks: Vec::new(),
    })
}

pub(super) fn scope_text(scope: &Scope) -> Result<String, StoreError> {
    serde_json::to_string(scope).map_err(|_| StoreError::Corrupt("scope"))
}

fn fill_cks(conn: &Connection, grant: &mut GrantRow) -> Result<(), StoreError> {
    let mut stmt = conn.prepare(
        "SELECT credential_id, sealed_ck FROM grant_cks
         WHERE vault_id = ?1 AND user_id = ?2 ORDER BY credential_id",
    )?;
    let rows = stmt.query_map(params![grant.vault_id, grant.user_id], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?;
    grant.wrapped_cks = rows.collect::<Result<_, _>>()?;
    Ok(())
}

fn vault_from_row(row: &Row<'_>) -> rusqlite::Result<Vault> {
    Ok(Vault {
        id: row.get(0)?,
        owner_id: row.get(1)?,
        created_at: row.get(2)?,
        deleted_at: row.get(3)?,
        key_id: row.get(4)?,
        rotation_due: row.get(5)?,
        log_head: head_from_columns(row.get(6)?, row.get(7)?)?,
        recovery: recovery_column(row, 8)?,
    })
}

const VAULT_COLUMNS: &str = "v.id, v.owner_id, v.created_at, v.deleted_at, v.key_id,
     v.rotation_due, v.log_head_seq, v.log_head_hash, v.recovery";
const GRANT_COLUMNS: &str = "g.vault_id, g.user_id, g.role, g.scope, g.wrapped_vk, g.created_at,
     g.key_id, g.cak_key_id, g.wrapped_cak";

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
    let scope = scope_text(&Scope::All)?;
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
            &format!("SELECT {VAULT_COLUMNS} FROM vaults v WHERE v.id = ?1"),
            [id],
            vault_from_row,
        )
        .optional()?)
}

/// The user's grant on a live vault. A member an administrator removed (who
/// awaits the rotation) has none.
pub fn grant_for(
    conn: &Connection,
    vault_id: Uuid,
    user_id: Uuid,
) -> Result<Option<GrantRow>, StoreError> {
    let grant = conn
        .query_row(
            &format!(
                "SELECT {GRANT_COLUMNS} FROM grants g JOIN vaults v ON v.id = g.vault_id
                 WHERE g.vault_id = ?1 AND g.user_id = ?2 AND v.deleted_at IS NULL
                   AND g.admin_removed_at IS NULL"
            ),
            params![vault_id, user_id],
            |row| grant_from_row(row, 0),
        )
        .optional()?;
    grant
        .map(|mut grant| fill_cks(conn, &mut grant).map(|()| grant))
        .transpose()
}

/// Live vaults the user holds a grant on, oldest first.
pub fn vaults_for_user(
    conn: &Connection,
    user_id: Uuid,
) -> Result<Vec<(Vault, GrantRow)>, StoreError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {VAULT_COLUMNS}, {GRANT_COLUMNS}
         FROM grants g JOIN vaults v ON v.id = g.vault_id
         WHERE g.user_id = ?1 AND v.deleted_at IS NULL AND g.admin_removed_at IS NULL
         ORDER BY v.created_at, v.id"
    ))?;
    let rows = stmt.query_map([user_id], |row| {
        Ok((vault_from_row(row)?, grant_from_row(row, 9)?))
    })?;
    let mut out: Vec<(Vault, GrantRow)> = rows.collect::<Result<_, _>>()?;
    for (_, grant) in &mut out {
        fill_cks(conn, grant)?;
    }
    Ok(out)
}

/// Users with access to the vault (whom to poke): its grants, except those of
/// members an administrator removed.
pub fn vault_members(conn: &Connection, vault_id: Uuid) -> Result<Vec<Uuid>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT user_id FROM grants WHERE vault_id = ?1 AND admin_removed_at IS NULL
         ORDER BY user_id",
    )?;
    let rows = stmt.query_map([vault_id], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Whether the user is a live Manager of at least one live vault.
pub fn is_manager_anywhere(conn: &Connection, user_id: Uuid) -> Result<bool, StoreError> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM grants g JOIN vaults v ON v.id = g.vault_id
                        WHERE g.user_id = ?1 AND g.role = ?2 AND g.admin_removed_at IS NULL
                          AND v.deleted_at IS NULL)",
        params![user_id, role_text(Role::Manager)],
        |row| row.get(0),
    )?)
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
    // A re-created vault starts over: no log, no rotation, key generation 1.
    conn.execute("DELETE FROM vault_log WHERE vault_id = ?1", [id])?;
    conn.execute("DELETE FROM rotations WHERE vault_id = ?1", [id])?;
    // The rules came from the log; the pending grants from the rules.
    conn.execute("DELETE FROM vault_rules WHERE vault_id = ?1", [id])?;
    conn.execute("DELETE FROM pending_grants WHERE vault_id = ?1", [id])?;
    conn.execute("DELETE FROM rule_exclusions WHERE vault_id = ?1", [id])?;
    // Recovery came from the log too.
    conn.execute("DELETE FROM vault_escrow WHERE vault_id = ?1", [id])?;
    conn.execute("DELETE FROM pending_recovers WHERE vault_id = ?1", [id])?;
    conn.execute(
        "UPDATE vaults SET key_id = 1, rotation_due = NULL, recovery = 'never',
                log_head_seq = NULL, log_head_hash = NULL WHERE id = ?1",
        [id],
    )?;
    Ok(Some(members))
}

/// What a vault with a genesis log entry needs to start.
///
/// Like [`create_vault`], but the vault is created (or re-created) together
/// with its log: the genesis (signed by the creator, who becomes the owner)
/// is appended, and the creator's self-grant (Manager, All) takes the
/// genesis's `key_id` and `cak_key_id` and the sealed `wrapped_cak`. Nothing
/// is written unless the vault is created. Run inside a write transaction.
pub fn create_vault_with_genesis(
    conn: &Connection,
    genesis: &LogEntry,
    wrapped_vk: &[u8],
    wrapped_cak: &[u8],
    now: i64,
) -> Result<CreateVault, StoreError> {
    let EntryBody::Genesis {
        key_id, cak_key_id, ..
    } = genesis.body()
    else {
        return Err(StoreError::LogOutOfOrder);
    };
    let (vault_id, creator) = (genesis.vault_id(), genesis.signer());
    let outcome = create_vault(conn, vault_id, creator, wrapped_vk, now)?;
    if matches!(outcome, CreateVault::Created | CreateVault::Recreated) {
        // A genesis writes no member event (`vault.created` covers it), so
        // the actor is never recorded.
        let actor = crate::audit::AuditActor::system();
        append_log(conn, vault_id, std::slice::from_ref(genesis), &actor, now)?;
        conn.execute(
            "UPDATE vaults SET key_id = ?2 WHERE id = ?1",
            params![vault_id, key_id],
        )?;
        conn.execute(
            "UPDATE grants SET key_id = ?3, cak_key_id = ?4, wrapped_cak = ?5
             WHERE vault_id = ?1 AND user_id = ?2",
            params![vault_id, creator, key_id, cak_key_id, wrapped_cak],
        )?;
    }
    Ok(outcome)
}

/// Sets the vault key generation (a committed rotation).
pub fn set_vault_key_id(conn: &Connection, vault_id: Uuid, key_id: u32) -> Result<(), StoreError> {
    conn.execute(
        "UPDATE vaults SET key_id = ?2 WHERE id = ?1",
        params![vault_id, key_id],
    )?;
    Ok(())
}

/// Marks the vault as awaiting a rotation, keeping the earlier time if it
/// already does.
pub fn set_rotation_due(conn: &Connection, vault_id: Uuid, now: i64) -> Result<(), StoreError> {
    conn.execute(
        "UPDATE vaults SET rotation_due = COALESCE(rotation_due, ?2) WHERE id = ?1",
        params![vault_id, now],
    )?;
    Ok(())
}

/// Mirrors the log's recovery switch into `vaults.recovery`.
pub fn set_vault_recovery(
    conn: &Connection,
    vault_id: Uuid,
    recovery: VaultRecovery,
) -> Result<(), StoreError> {
    conn.execute(
        "UPDATE vaults SET recovery = ?2 WHERE id = ?1",
        params![vault_id, recovery.as_str()],
    )?;
    Ok(())
}

/// Clears the pending-rotation mark.
pub fn clear_rotation_due(conn: &Connection, vault_id: Uuid) -> Result<(), StoreError> {
    conn.execute(
        "UPDATE vaults SET rotation_due = NULL WHERE id = ?1",
        [vault_id],
    )?;
    Ok(())
}

/// Every live vault with its owner, record count, size and last change.
pub fn vault_stats(conn: &Connection) -> Result<Vec<VaultStats>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT v.id, v.owner_id, u.username, v.created_at,
                COALESCE(SUM(CASE WHEN r.deleted = 0 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(LENGTH(r.envelope)), 0),
                MAX(r.updated_at),
                (SELECT COUNT(*) FROM grants g
                 WHERE g.vault_id = v.id AND g.admin_removed_at IS NULL),
                v.recovery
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
            member_count: row.get(7)?,
            recovery: recovery_column(row, 8)?,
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

    #[test]
    fn a_vault_created_with_a_genesis_has_its_log_and_keys() {
        use crate::store::fixtures::genesis;
        use crate::store::log_head;
        let conn = test_conn();
        let ada = create_user(&conn, "ada", false, 0).unwrap();
        let id = Uuid::new_v4();
        let g = genesis(id, ada.id);
        assert_eq!(
            create_vault_with_genesis(&conn, &g, &[5; 40], &[6; 40], 10).unwrap(),
            CreateVault::Created
        );
        let grant = grant_for(&conn, id, ada.id).unwrap().unwrap();
        assert_eq!(
            (grant.role, grant.scope.clone()),
            (Role::Manager, Scope::All)
        );
        assert_eq!((grant.key_id, grant.cak_key_id), (1, 2));
        assert_eq!(grant.wrapped_cak, Some(vec![6; 40]));
        assert_eq!(grant.wrapped_cks, vec![]);
        let vault = get_vault(&conn, id).unwrap().unwrap();
        assert_eq!(vault.key_id, 1);
        assert_eq!(vault.log_head, log_head(&conn, id).unwrap());
        assert_eq!(vault.log_head.unwrap().hash, g.hash());
        // A repeat changes nothing, and neither does someone else's id.
        assert_eq!(
            create_vault_with_genesis(&conn, &g, &[7], &[7], 11).unwrap(),
            CreateVault::ExistsLive
        );
        let bob = create_user(&conn, "bob", false, 0).unwrap();
        assert_eq!(
            create_vault_with_genesis(&conn, &genesis(id, bob.id), &[7], &[7], 11).unwrap(),
            CreateVault::Unavailable
        );
        assert_eq!(crate::store::load_log(&conn, id).unwrap().len(), 1);
        // Not a genesis at all.
        let add = crate::store::fixtures::add(&g, ada.id, bob.id);
        assert!(matches!(
            create_vault_with_genesis(&conn, &add, &[7], &[7], 11),
            Err(StoreError::LogOutOfOrder)
        ));
    }

    #[test]
    fn grants_of_a_vault_reach_the_summary_with_their_keys() {
        use crate::store::{insert_grant, GrantKeys, NewGrant};
        let conn = test_conn();
        let ada = create_user(&conn, "ada", false, 0).unwrap();
        let bob = create_user(&conn, "bob", false, 0).unwrap();
        let id = Uuid::new_v4();
        create_vault(&conn, id, ada.id, &[1], 1).unwrap();
        let (c1, c2) = (Uuid::from_u128(1), Uuid::from_u128(2));
        insert_grant(
            &conn,
            id,
            &NewGrant {
                user_id: bob.id,
                role: Role::Viewer,
                scope: Scope::Selected(vec![c1, c2]),
                key_id: 3,
                cak_key_id: 2,
                wrapped_vk: vec![9],
                keys: GrantKeys {
                    wrapped_cak: None,
                    wrapped_cks: vec![(c2, vec![2]), (c1, vec![1])],
                },
            },
            2,
        )
        .unwrap();
        let mine = vaults_for_user(&conn, bob.id).unwrap();
        let grant = &mine[0].1;
        assert_eq!((grant.key_id, grant.cak_key_id), (3, 2));
        assert_eq!(grant.wrapped_cks, vec![(c1, vec![1]), (c2, vec![2])]);
        assert_eq!(
            grant_for(&conn, id, bob.id).unwrap().unwrap().wrapped_cks,
            grant.wrapped_cks
        );
        // The owner's grant is untouched by the other's keys.
        assert!(vaults_for_user(&conn, ada.id).unwrap()[0]
            .1
            .wrapped_cks
            .is_empty());
    }

    #[test]
    fn rotation_due_keeps_its_first_time_until_cleared() {
        let conn = test_conn();
        let ada = create_user(&conn, "ada", false, 0).unwrap();
        let id = Uuid::new_v4();
        create_vault(&conn, id, ada.id, &[1], 1).unwrap();
        assert_eq!(get_vault(&conn, id).unwrap().unwrap().rotation_due, None);
        set_rotation_due(&conn, id, 10).unwrap();
        set_rotation_due(&conn, id, 20).unwrap();
        assert_eq!(
            get_vault(&conn, id).unwrap().unwrap().rotation_due,
            Some(10)
        );
        clear_rotation_due(&conn, id).unwrap();
        assert_eq!(get_vault(&conn, id).unwrap().unwrap().rotation_due, None);
        set_vault_key_id(&conn, id, 4).unwrap();
        assert_eq!(get_vault(&conn, id).unwrap().unwrap().key_id, 4);
    }

    #[test]
    fn deleting_a_vault_resets_its_log_rotation_and_keys() {
        use crate::store::fixtures::genesis;
        use crate::store::{create_rotation, load_log, open_rotation};
        let conn = test_conn();
        let ada = create_user(&conn, "ada", false, 0).unwrap();
        let id = Uuid::new_v4();
        let g = genesis(id, ada.id);
        create_vault_with_genesis(&conn, &g, &[1], &[2], 1).unwrap();
        set_rotation_due(&conn, id, 2).unwrap();
        set_vault_key_id(&conn, id, 2).unwrap();
        assert!(create_rotation(&conn, id, Uuid::new_v4(), ada.id, 3, 0, 3).unwrap());
        crate::store::add_exclusion(&conn, id, ada.id, 3).unwrap();
        delete_vault(&conn, id, 4).unwrap();
        assert!(crate::store::exclusions(&conn, id).unwrap().is_empty());
        assert!(load_log(&conn, id).unwrap().is_empty());
        assert!(open_rotation(&conn, id).unwrap().is_none());
        // The owner can start the id over, with a new genesis.
        assert_eq!(
            create_vault_with_genesis(&conn, &g, &[1], &[2], 5).unwrap(),
            CreateVault::Recreated
        );
        let vault = get_vault(&conn, id).unwrap().unwrap();
        assert_eq!((vault.key_id, vault.rotation_due), (1, None));
        assert_eq!(vault.log_head.unwrap().seq, 0);
    }

    #[test]
    fn a_manager_anywhere_is_a_live_manager_of_a_live_vault() {
        let conn = test_conn();
        let ada = create_user(&conn, "ada", false, 0).unwrap();
        let bob = create_user(&conn, "bob", false, 0).unwrap();
        assert!(!is_manager_anywhere(&conn, ada.id).unwrap());
        let id = Uuid::new_v4();
        create_vault(&conn, id, ada.id, &[5; 40], 10).unwrap();
        assert!(is_manager_anywhere(&conn, ada.id).unwrap());
        assert!(!is_manager_anywhere(&conn, bob.id).unwrap(), "no grant");
        // An Editor isn't one.
        conn.execute(
            "INSERT INTO grants (vault_id, user_id, role, scope, wrapped_vk, created_at, key_id,
                                 cak_key_id)
             VALUES (?1, ?2, 'editor', '\"all\"', x'01', 1, 1, 1)",
            params![id, bob.id],
        )
        .unwrap();
        assert!(!is_manager_anywhere(&conn, bob.id).unwrap());
        // Nor is the Manager of a deleted vault, or a removed Manager.
        conn.execute("UPDATE vaults SET deleted_at = 5 WHERE id = ?1", [id])
            .unwrap();
        assert!(!is_manager_anywhere(&conn, ada.id).unwrap());
        conn.execute("UPDATE vaults SET deleted_at = NULL WHERE id = ?1", [id])
            .unwrap();
        conn.execute(
            "UPDATE grants SET admin_removed_at = 5 WHERE user_id = ?1",
            [ada.id],
        )
        .unwrap();
        assert!(!is_manager_anywhere(&conn, ada.id).unwrap());
    }
}
