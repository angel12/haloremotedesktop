//! Value types shared by the log's entries.

use uuid::Uuid;

/// A 32-byte commitment to a key (spec §3.2). It reveals nothing about the key
/// but lets a holder prove it has the right one.
pub type Commitment = [u8; 32];

/// A member's public keys, as pinned by the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PublicKeys {
    /// X25519 public key, used to seal keys to the member.
    pub x25519: [u8; 32],
    /// Ed25519 public key, which verifies the member's signatures.
    pub ed25519: [u8; 32],
}

/// A member's role. Wire values: Viewer 1, Editor 2, Manager 3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Role {
    /// Reads only.
    Viewer,
    /// Reads and writes.
    Editor,
    /// Reads, writes and manages membership.
    Manager,
}

impl Role {
    /// Whether the role may write to the vault (Editor and Manager).
    pub fn can_write(self) -> bool {
        matches!(self, Role::Editor | Role::Manager)
    }

    pub(crate) fn to_wire(self) -> u8 {
        match self {
            Role::Viewer => 1,
            Role::Editor => 2,
            Role::Manager => 3,
        }
    }

    pub(crate) fn from_wire(tag: u8) -> Option<Role> {
        match tag {
            1 => Some(Role::Viewer),
            2 => Some(Role::Editor),
            3 => Some(Role::Manager),
            _ => None,
        }
    }
}

/// Which credentials a member can read. Wire tag: All 0, None 1, Selected 2.
///
/// `Selected` carries credential ids; on the wire they are strictly ascending.
/// `Selected(vec![])` is allowed and is distinct from `None`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Scope {
    /// Every credential, including future ones.
    All,
    /// No credentials.
    None,
    /// Exactly these credentials.
    Selected(Vec<Uuid>),
}

impl Scope {
    /// Whether the scope covers `credential_id`.
    pub fn covers(&self, credential_id: Uuid) -> bool {
        match self {
            Scope::All => true,
            Scope::None => false,
            Scope::Selected(ids) => ids.contains(&credential_id),
        }
    }

    /// True when `new` covers fewer credentials than `self`: All to None,
    /// All to Selected, Selected to None (when anything was selected), and
    /// Selected to Selected missing any old id. Narrowing a member's scope
    /// needs a key rotation, since the member already holds the keys.
    pub fn narrowed_by(&self, new: &Scope) -> bool {
        match (self, new) {
            (Scope::None, _) | (_, Scope::All) => false,
            (Scope::All, _) => true,
            (Scope::Selected(old), Scope::None) => !old.is_empty(),
            (Scope::Selected(old), Scope::Selected(kept)) => {
                old.iter().any(|id| !kept.contains(id))
            }
        }
    }
}

/// The commitment to one credential key (spec §3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CkCommitment {
    /// The credential the key belongs to.
    pub credential_id: Uuid,
    /// The commitment to the credential key.
    pub commitment: Commitment,
}

/// One member's credential-key commitments, as listed by a rotation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberCks {
    /// The member.
    pub user: Uuid,
    /// Their new credential-key commitments, strictly ascending by id.
    pub ck_commits: Vec<CkCommitment>,
}
