//! Log entries and their canonical codec (spec §4.2). The byte layout is in
//! the crate documentation.

use ed25519_dalek::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::types::{
    CkCommitment, Commitment, MemberCks, PublicKeys, Role, Rule, Scope, MAX_GROUP_DN_LEN,
    MAX_GROUP_NAME_LEN,
};
use crate::{Hash, LogError, LOG_VERSION, MAX_ENTRY_LEN, SIGNING_CONTEXT};

/// The signer id of entries signed by the vault's recovery key (spec 2026-11-11 §4.1).
pub const RECOVERY_SIGNER: Uuid = Uuid::nil();

const SIGNATURE_LEN: usize = 64;
/// version ‖ vault_id ‖ seq ‖ prev_hash ‖ time ‖ signer ‖ kind ‖ body_len.
const HEADER_LEN: usize = 1 + 16 + 8 + 32 + 8 + 16 + 1 + 4;
const CK_COMMIT_LEN: usize = 16 + 32;

const KIND_GENESIS: u8 = 1;
const KIND_ADD: u8 = 2;
const KIND_CHANGE: u8 = 3;
const KIND_REMOVE: u8 = 4;
const KIND_ROTATE: u8 = 5;
const KIND_RULE_ADD: u8 = 6;
const KIND_RULE_REMOVE: u8 = 7;
const KIND_ADD_VIA: u8 = 8;
const KIND_CHANGE_VIA: u8 = 9;
const KIND_RECOVERY_ON: u8 = 10;
const KIND_RECOVERY_OFF: u8 = 11;
const KIND_RECOVER: u8 = 12;

const SCOPE_ALL: u8 = 0;
const SCOPE_NONE: u8 = 1;
const SCOPE_SELECTED: u8 = 2;

/// What an entry does. The wire kind is in the comments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryBody {
    /// Kind 1: creates the vault and its first manager, and commits to the
    /// first vault key and credential-access key.
    Genesis {
        /// The creating user, who becomes the first manager.
        creator: Uuid,
        /// The creator's public keys.
        keys: PublicKeys,
        /// Id of the first vault key.
        key_id: u32,
        /// Commitment to the vault key.
        vk_commit: Commitment,
        /// Id of the first credential-access key.
        cak_key_id: u32,
        /// Commitment to the credential-access key.
        cak_commit: Commitment,
    },
    /// Kind 2 (kind 8 when `via_rules` is non-empty): adds a member.
    Add {
        /// The new member.
        user: Uuid,
        /// The new member's public keys.
        keys: PublicKeys,
        /// Their role.
        role: Role,
        /// Their credential scope.
        scope: Scope,
        /// Commitments to the credential keys shared with them; the ids equal
        /// a Selected scope's ids, and are empty for All and None.
        ck_commits: Vec<CkCommitment>,
        /// The live rules that grant this membership, strictly ascending; empty
        /// for a manual membership. The role and scope must equal
        /// [`rule_result`](crate::rule_result) of exactly these rules.
        via_rules: Vec<Uuid>,
    },
    /// Kind 3 (kind 9 when `via_rules` is non-empty): changes a member's role
    /// or scope.
    Change {
        /// The member.
        user: Uuid,
        /// Their new role.
        role: Role,
        /// Their new scope.
        scope: Scope,
        /// As for `Add`.
        ck_commits: Vec<CkCommitment>,
        /// As for `Add`; empty makes the member manual.
        via_rules: Vec<Uuid>,
    },
    /// Kind 4: removes a member (or a member leaves).
    Remove {
        /// The member removed.
        user: Uuid,
    },
    /// Kind 5: rotates the vault key and credential-access key, and re-commits
    /// the credential keys of every member with a Selected scope.
    Rotate {
        /// Id of the new vault key.
        key_id: u32,
        /// Commitment to the new vault key.
        vk_commit: Commitment,
        /// Id of the new credential-access key.
        cak_key_id: u32,
        /// Commitment to the new credential-access key.
        cak_commit: Commitment,
        /// Per-member credential-key commitments, strictly ascending by user.
        members: Vec<MemberCks>,
    },
    /// Kind 6: adds a group rule.
    RuleAdd {
        /// The rule.
        rule: Rule,
    },
    /// Kind 7: removes a group rule.
    RuleRemove {
        /// The rule's id.
        rule_id: Uuid,
    },
    /// Kind 10: turns admin recovery on, or replaces the recovery key while on.
    RecoveryOn {
        /// The recovery key's public keys.
        keys: PublicKeys,
    },
    /// Kind 11: turns admin recovery off.
    RecoveryOff,
    /// Kind 12: gives an existing member new keys (same role and scope). Signed by a
    /// Manager, or by the recovery signer while recovery is on.
    Recover {
        /// The member who gets new keys.
        user: Uuid,
        /// Their new public keys.
        keys: PublicKeys,
    },
}

impl EntryBody {
    /// A short lowercase name: "genesis", "add", "change", "remove", "rotate",
    /// "rule_add", "rule_remove", "recovery_on", "recovery_off" or "recover".
    pub fn kind_name(&self) -> &'static str {
        match self {
            EntryBody::Genesis { .. } => "genesis",
            EntryBody::Add { .. } => "add",
            EntryBody::Change { .. } => "change",
            EntryBody::Remove { .. } => "remove",
            EntryBody::Rotate { .. } => "rotate",
            EntryBody::RuleAdd { .. } => "rule_add",
            EntryBody::RuleRemove { .. } => "rule_remove",
            EntryBody::RecoveryOn { .. } => "recovery_on",
            EntryBody::RecoveryOff => "recovery_off",
            EntryBody::Recover { .. } => "recover",
        }
    }

    fn kind(&self) -> u8 {
        match self {
            EntryBody::Genesis { .. } => KIND_GENESIS,
            EntryBody::Add { via_rules, .. } if via_rules.is_empty() => KIND_ADD,
            EntryBody::Add { .. } => KIND_ADD_VIA,
            EntryBody::Change { via_rules, .. } if via_rules.is_empty() => KIND_CHANGE,
            EntryBody::Change { .. } => KIND_CHANGE_VIA,
            EntryBody::Remove { .. } => KIND_REMOVE,
            EntryBody::Rotate { .. } => KIND_ROTATE,
            EntryBody::RuleAdd { .. } => KIND_RULE_ADD,
            EntryBody::RuleRemove { .. } => KIND_RULE_REMOVE,
            EntryBody::RecoveryOn { .. } => KIND_RECOVERY_ON,
            EntryBody::RecoveryOff => KIND_RECOVERY_OFF,
            EntryBody::Recover { .. } => KIND_RECOVER,
        }
    }

    /// Checks the canonical-form rules the encoding relies on.
    fn check_canonical(&self) -> Result<(), LogError> {
        match self {
            EntryBody::Add {
                scope,
                ck_commits,
                via_rules,
                ..
            }
            | EntryBody::Change {
                scope,
                ck_commits,
                via_rules,
                ..
            } => {
                check_ascending(via_rules)?;
                check_scope_and_commits(scope, ck_commits)
            }
            EntryBody::RuleAdd { rule } => check_rule(rule),
            EntryBody::Rotate { members, .. } => {
                if !members.windows(2).all(|w| w[0].user < w[1].user) {
                    return Err(LogError::Malformed);
                }
                members
                    .iter()
                    .try_for_each(|m| check_sorted_commits(&m.ck_commits))
            }
            EntryBody::Genesis { .. }
            | EntryBody::Remove { .. }
            | EntryBody::RuleRemove { .. }
            | EntryBody::RecoveryOn { .. }
            | EntryBody::RecoveryOff
            | EntryBody::Recover { .. } => Ok(()),
        }
    }

    fn encode(&self) -> Vec<u8> {
        let mut w = Vec::new();
        match self {
            EntryBody::Genesis {
                creator,
                keys,
                key_id,
                vk_commit,
                cak_key_id,
                cak_commit,
            } => {
                w.extend_from_slice(creator.as_bytes());
                put_keys(&mut w, keys);
                w.extend_from_slice(&key_id.to_be_bytes());
                w.extend_from_slice(vk_commit);
                w.extend_from_slice(&cak_key_id.to_be_bytes());
                w.extend_from_slice(cak_commit);
            }
            EntryBody::Add {
                user,
                keys,
                role,
                scope,
                ck_commits,
                via_rules,
            } => {
                w.extend_from_slice(user.as_bytes());
                put_keys(&mut w, keys);
                w.push(role.to_wire());
                put_scope(&mut w, scope);
                put_commits(&mut w, ck_commits);
                put_via_rules(&mut w, via_rules);
            }
            EntryBody::Change {
                user,
                role,
                scope,
                ck_commits,
                via_rules,
            } => {
                w.extend_from_slice(user.as_bytes());
                w.push(role.to_wire());
                put_scope(&mut w, scope);
                put_commits(&mut w, ck_commits);
                put_via_rules(&mut w, via_rules);
            }
            EntryBody::RuleAdd { rule } => {
                w.extend_from_slice(rule.id.as_bytes());
                put_str(&mut w, &rule.group_dn);
                put_str(&mut w, &rule.group_name);
                w.push(rule.role.to_wire());
                put_scope(&mut w, &rule.scope);
            }
            EntryBody::RuleRemove { rule_id } => w.extend_from_slice(rule_id.as_bytes()),
            EntryBody::Remove { user } => w.extend_from_slice(user.as_bytes()),
            EntryBody::RecoveryOn { keys } => put_keys(&mut w, keys),
            EntryBody::RecoveryOff => {}
            EntryBody::Recover { user, keys } => {
                w.extend_from_slice(user.as_bytes());
                put_keys(&mut w, keys);
            }
            EntryBody::Rotate {
                key_id,
                vk_commit,
                cak_key_id,
                cak_commit,
                members,
            } => {
                w.extend_from_slice(&key_id.to_be_bytes());
                w.extend_from_slice(vk_commit);
                w.extend_from_slice(&cak_key_id.to_be_bytes());
                w.extend_from_slice(cak_commit);
                put_len(&mut w, members.len());
                for m in members {
                    w.extend_from_slice(m.user.as_bytes());
                    put_commits(&mut w, &m.ck_commits);
                }
            }
        }
        w
    }

    fn decode(kind: u8, body: &[u8]) -> Result<EntryBody, LogError> {
        let mut r = Reader(body);
        let out = match kind {
            KIND_GENESIS => EntryBody::Genesis {
                creator: r.uuid()?,
                keys: r.keys()?,
                key_id: r.u32()?,
                vk_commit: r.array()?,
                cak_key_id: r.u32()?,
                cak_commit: r.array()?,
            },
            KIND_ADD | KIND_ADD_VIA => {
                let user = r.uuid()?;
                let keys = r.keys()?;
                let role = r.role()?;
                let scope = r.scope()?;
                let ck_commits = r.commits()?;
                let via_rules = r.via_rules(kind == KIND_ADD_VIA)?;
                EntryBody::Add {
                    user,
                    keys,
                    role,
                    scope,
                    ck_commits,
                    via_rules,
                }
            }
            KIND_CHANGE | KIND_CHANGE_VIA => {
                let user = r.uuid()?;
                let role = r.role()?;
                let scope = r.scope()?;
                let ck_commits = r.commits()?;
                let via_rules = r.via_rules(kind == KIND_CHANGE_VIA)?;
                EntryBody::Change {
                    user,
                    role,
                    scope,
                    ck_commits,
                    via_rules,
                }
            }
            KIND_REMOVE => EntryBody::Remove { user: r.uuid()? },
            KIND_RULE_ADD => EntryBody::RuleAdd {
                rule: Rule {
                    id: r.uuid()?,
                    group_dn: r.string()?,
                    group_name: r.string()?,
                    role: r.role()?,
                    scope: r.scope()?,
                },
            },
            KIND_RULE_REMOVE => EntryBody::RuleRemove { rule_id: r.uuid()? },
            KIND_RECOVERY_ON => EntryBody::RecoveryOn { keys: r.keys()? },
            KIND_RECOVERY_OFF => EntryBody::RecoveryOff,
            KIND_RECOVER => EntryBody::Recover {
                user: r.uuid()?,
                keys: r.keys()?,
            },
            KIND_ROTATE => {
                let key_id = r.u32()?;
                let vk_commit = r.array()?;
                let cak_key_id = r.u32()?;
                let cak_commit = r.array()?;
                let count = r.count(16 + 4)?;
                let mut members = Vec::with_capacity(count);
                for _ in 0..count {
                    members.push(MemberCks {
                        user: r.uuid()?,
                        ck_commits: r.commits()?,
                    });
                }
                EntryBody::Rotate {
                    key_id,
                    vk_commit,
                    cak_key_id,
                    cak_commit,
                    members,
                }
            }
            _ => return Err(LogError::Malformed),
        };
        if !r.0.is_empty() {
            return Err(LogError::Malformed);
        }
        out.check_canonical()?;
        Ok(out)
    }
}

fn check_ascending(ids: &[Uuid]) -> Result<(), LogError> {
    if ids.windows(2).all(|w| w[0] < w[1]) {
        Ok(())
    } else {
        Err(LogError::Malformed)
    }
}

/// A rule's canonical form: a non-empty DN and bounded names, and a Selected
/// scope with strictly ascending ids.
fn check_rule(rule: &Rule) -> Result<(), LogError> {
    if rule.group_dn.is_empty()
        || rule.group_dn.len() > MAX_GROUP_DN_LEN
        || rule.group_name.len() > MAX_GROUP_NAME_LEN
    {
        return Err(LogError::Malformed);
    }
    if let Scope::Selected(ids) = &rule.scope {
        check_ascending(ids)?;
    }
    Ok(())
}

fn check_sorted_commits(commits: &[CkCommitment]) -> Result<(), LogError> {
    if commits
        .windows(2)
        .all(|w| w[0].credential_id < w[1].credential_id)
    {
        Ok(())
    } else {
        Err(LogError::Malformed)
    }
}

fn check_scope_and_commits(scope: &Scope, commits: &[CkCommitment]) -> Result<(), LogError> {
    check_sorted_commits(commits)?;
    match scope {
        Scope::All | Scope::None => {
            if commits.is_empty() {
                Ok(())
            } else {
                Err(LogError::Malformed)
            }
        }
        Scope::Selected(ids) => {
            let same = ids.len() == commits.len()
                && ids
                    .iter()
                    .zip(commits)
                    .all(|(id, c)| *id == c.credential_id);
            // Equal to strictly ascending commit ids, so `ids` is sorted and unique too.
            if same {
                Ok(())
            } else {
                Err(LogError::Malformed)
            }
        }
    }
}

fn put_len(w: &mut Vec<u8>, len: usize) {
    // Entries are capped at MAX_ENTRY_LEN, far below u32::MAX; saturating keeps
    // an absurd in-memory list encodable so the size check rejects it.
    w.extend_from_slice(&u32::try_from(len).unwrap_or(u32::MAX).to_be_bytes());
}

fn put_str(w: &mut Vec<u8>, s: &str) {
    put_len(w, s.len());
    w.extend_from_slice(s.as_bytes());
}

/// Writes the trailing rule ids of a kind 8 or 9 body; nothing when empty
/// (kinds 2 and 3 have no such field).
fn put_via_rules(w: &mut Vec<u8>, via_rules: &[Uuid]) {
    if via_rules.is_empty() {
        return;
    }
    put_len(w, via_rules.len());
    for id in via_rules {
        w.extend_from_slice(id.as_bytes());
    }
}

fn put_keys(w: &mut Vec<u8>, keys: &PublicKeys) {
    w.extend_from_slice(&keys.x25519);
    w.extend_from_slice(&keys.ed25519);
}

fn put_scope(w: &mut Vec<u8>, scope: &Scope) {
    match scope {
        Scope::All => w.push(SCOPE_ALL),
        Scope::None => w.push(SCOPE_NONE),
        Scope::Selected(ids) => {
            w.push(SCOPE_SELECTED);
            put_len(w, ids.len());
            for id in ids {
                w.extend_from_slice(id.as_bytes());
            }
        }
    }
}

fn put_commits(w: &mut Vec<u8>, commits: &[CkCommitment]) {
    put_len(w, commits.len());
    for c in commits {
        w.extend_from_slice(c.credential_id.as_bytes());
        w.extend_from_slice(&c.commitment);
    }
}

/// A cursor over the remaining bytes; every read is bounds-checked.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], LogError> {
        if self.0.len() < n {
            return Err(LogError::Malformed);
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], LogError> {
        self.take(N)?.try_into().map_err(|_| LogError::Malformed)
    }

    fn u8(&mut self) -> Result<u8, LogError> {
        Ok(self.array::<1>()?[0])
    }

    fn u32(&mut self) -> Result<u32, LogError> {
        Ok(u32::from_be_bytes(self.array()?))
    }

    fn uuid(&mut self) -> Result<Uuid, LogError> {
        Ok(Uuid::from_bytes(self.array()?))
    }

    fn keys(&mut self) -> Result<PublicKeys, LogError> {
        Ok(PublicKeys {
            x25519: self.array()?,
            ed25519: self.array()?,
        })
    }

    fn role(&mut self) -> Result<Role, LogError> {
        Role::from_wire(self.u8()?).ok_or(LogError::Malformed)
    }

    /// Reads an element count, rejecting one that cannot fit in the remaining
    /// bytes (each element takes at least `min_elem` bytes), so a hostile count
    /// never drives a large allocation.
    fn count(&mut self, min_elem: usize) -> Result<usize, LogError> {
        let n = usize::try_from(self.u32()?).map_err(|_| LogError::Malformed)?;
        if n.checked_mul(min_elem).is_none_or(|b| b > self.0.len()) {
            return Err(LogError::Malformed);
        }
        Ok(n)
    }

    /// Reads a length-prefixed UTF-8 string.
    fn string(&mut self) -> Result<String, LogError> {
        let n = self.count(1)?;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| LogError::Malformed)
    }

    /// Reads the trailing rule ids of a kind 8 or 9 body (`present`); an
    /// empty list there is not canonical.
    fn via_rules(&mut self, present: bool) -> Result<Vec<Uuid>, LogError> {
        if !present {
            return Ok(Vec::new());
        }
        let n = self.count(16)?;
        if n == 0 {
            return Err(LogError::Malformed);
        }
        let mut ids = Vec::with_capacity(n);
        for _ in 0..n {
            ids.push(self.uuid()?);
        }
        Ok(ids)
    }

    fn scope(&mut self) -> Result<Scope, LogError> {
        match self.u8()? {
            SCOPE_ALL => Ok(Scope::All),
            SCOPE_NONE => Ok(Scope::None),
            SCOPE_SELECTED => {
                let n = self.count(16)?;
                let mut ids = Vec::with_capacity(n);
                for _ in 0..n {
                    ids.push(self.uuid()?);
                }
                Ok(Scope::Selected(ids))
            }
            _ => Err(LogError::Malformed),
        }
    }

    fn commits(&mut self) -> Result<Vec<CkCommitment>, LogError> {
        let n = self.count(CK_COMMIT_LEN)?;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(CkCommitment {
                credential_id: self.uuid()?,
                commitment: self.array()?,
            });
        }
        Ok(out)
    }
}

/// An entry before it is signed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsignedEntry {
    /// The vault the entry belongs to.
    pub vault_id: Uuid,
    /// Position in the log; genesis is 0.
    pub seq: u64,
    /// Hash of the previous entry ([`GENESIS_PREV_HASH`](crate::GENESIS_PREV_HASH) for genesis).
    pub prev_hash: Hash,
    /// Unix time in seconds, as claimed by the signer. Informational only.
    pub time: i64,
    /// The member who signs the entry.
    pub signer: Uuid,
    /// What the entry does.
    pub body: EntryBody,
}

impl UnsignedEntry {
    /// The encoded entry without its signature.
    ///
    /// Returns [`LogError::Malformed`] if the entry is not in canonical form
    /// (unsorted or duplicate ids, a Selected scope that does not match the
    /// commitments, commitments on an All or None scope) and
    /// [`LogError::TooLarge`] if the signed entry would exceed
    /// [`MAX_ENTRY_LEN`].
    pub fn encode(&self) -> Result<Vec<u8>, LogError> {
        self.body.check_canonical()?;
        let body = self.body.encode();
        let total = HEADER_LEN + body.len() + SIGNATURE_LEN;
        if total > MAX_ENTRY_LEN {
            return Err(LogError::TooLarge);
        }
        let body_len = u32::try_from(body.len()).map_err(|_| LogError::TooLarge)?;
        let mut w = Vec::with_capacity(total);
        w.push(LOG_VERSION);
        w.extend_from_slice(self.vault_id.as_bytes());
        w.extend_from_slice(&self.seq.to_be_bytes());
        w.extend_from_slice(&self.prev_hash);
        w.extend_from_slice(&self.time.to_be_bytes());
        w.extend_from_slice(self.signer.as_bytes());
        w.push(self.body.kind());
        w.extend_from_slice(&body_len.to_be_bytes());
        w.extend_from_slice(&body);
        Ok(w)
    }

    /// The bytes to sign: [`SIGNING_CONTEXT`] followed by [`encode`](Self::encode).
    pub fn signing_message(&self) -> Result<Vec<u8>, LogError> {
        let encoded = self.encode()?;
        let mut m = Vec::with_capacity(SIGNING_CONTEXT.len() + encoded.len());
        m.extend_from_slice(SIGNING_CONTEXT);
        m.extend_from_slice(&encoded);
        Ok(m)
    }

    /// Attaches a signature made over [`signing_message`](Self::signing_message).
    /// The signature is not verified here; see [`LogEntry::verify_signature`].
    pub fn into_signed(self, signature: [u8; 64]) -> Result<LogEntry, LogError> {
        let mut bytes = self.encode()?;
        bytes.extend_from_slice(&signature);
        Ok(LogEntry {
            unsigned: self,
            signature,
            bytes,
        })
    }
}

/// A signed entry together with its canonical encoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    unsigned: UnsignedEntry,
    signature: [u8; 64],
    bytes: Vec<u8>,
}

impl LogEntry {
    /// The entry without its signature.
    pub fn unsigned(&self) -> &UnsignedEntry {
        &self.unsigned
    }

    /// What the entry does.
    pub fn body(&self) -> &EntryBody {
        &self.unsigned.body
    }

    /// Position in the log.
    pub fn seq(&self) -> u64 {
        self.unsigned.seq
    }

    /// The member who signed the entry.
    pub fn signer(&self) -> Uuid {
        self.unsigned.signer
    }

    /// The vault the entry belongs to.
    pub fn vault_id(&self) -> Uuid {
        self.unsigned.vault_id
    }

    /// The Ed25519 signature.
    pub fn signature(&self) -> &[u8; 64] {
        &self.signature
    }

    /// The full canonical encoding, signature included.
    pub fn to_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Decodes an entry strictly: the bytes must be exactly the canonical
    /// encoding of one entry.
    ///
    /// Rejects an unknown version ([`LogError::UnsupportedVersion`]), more than
    /// [`MAX_ENTRY_LEN`] bytes ([`LogError::TooLarge`]), and everything else
    /// that is not canonical ([`LogError::Malformed`]): unknown kind, role or
    /// scope tags, truncation, trailing bytes, a wrong `body_len`, unsorted or
    /// duplicate ids, and a Selected scope that does not match the commitments.
    /// The signature is not checked; see [`verify_signature`](Self::verify_signature).
    pub fn from_bytes(bytes: &[u8]) -> Result<LogEntry, LogError> {
        if bytes.len() > MAX_ENTRY_LEN {
            return Err(LogError::TooLarge);
        }
        let mut r = Reader(bytes);
        if r.u8()? != LOG_VERSION {
            return Err(LogError::UnsupportedVersion);
        }
        let vault_id = r.uuid()?;
        let seq = u64::from_be_bytes(r.array()?);
        let prev_hash = r.array()?;
        let time = i64::from_be_bytes(r.array()?);
        let signer = r.uuid()?;
        let kind = r.u8()?;
        let body_len = usize::try_from(r.u32()?).map_err(|_| LogError::Malformed)?;
        if r.0.len()
            != body_len
                .checked_add(SIGNATURE_LEN)
                .ok_or(LogError::Malformed)?
        {
            return Err(LogError::Malformed);
        }
        let body = EntryBody::decode(kind, r.take(body_len)?)?;
        let signature = r.array()?;
        Ok(LogEntry {
            unsigned: UnsignedEntry {
                vault_id,
                seq,
                prev_hash,
                time,
                signer,
                body,
            },
            signature,
            bytes: bytes.to_vec(),
        })
    }

    /// SHA-256 of [`to_bytes`](Self::to_bytes); the next entry's `prev_hash`.
    pub fn hash(&self) -> Hash {
        Sha256::digest(&self.bytes).into()
    }

    /// Verifies the signature against an Ed25519 public key (strict
    /// verification, which also rejects malleable signatures and weak keys).
    pub fn verify_signature(&self, key: &[u8; 32]) -> Result<(), LogError> {
        let key = VerifyingKey::from_bytes(key).map_err(|_| LogError::BadSignature)?;
        let signature = Signature::from_bytes(&self.signature);
        let unsigned = &self.bytes[..self.bytes.len() - SIGNATURE_LEN];
        let mut message = Vec::with_capacity(SIGNING_CONTEXT.len() + unsigned.len());
        message.extend_from_slice(SIGNING_CONTEXT);
        message.extend_from_slice(unsigned);
        key.verify_strict(&message, &signature)
            .map_err(|_| LogError::BadSignature)
    }
}

#[cfg(test)]
mod tests;
