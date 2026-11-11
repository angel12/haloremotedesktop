//! The membership log of a shared vault: entry format, signing message,
//! verification and hashing (spec 2026-11-09 §4).
//!
//! The log is an append-only chain of signed entries. Each entry names its
//! vault, its sequence number and the SHA-256 of the previous entry, and is
//! signed by the member who made the change. This crate knows nothing of
//! stores, HTTP or the vault crypto: it only defines the bytes.
//!
//! # Encoding
//!
//! All integers are big-endian. An entry is
//!
//! ```text
//! version u8 ‖ vault_id 16 ‖ seq u64 ‖ prev_hash 32 ‖ time i64 ‖ signer 16
//!   ‖ kind u8 ‖ body_len u32 ‖ body ‖ signature 64
//! ```
//!
//! Bodies by kind:
//!
//! ```text
//! 1 Genesis  creator 16 ‖ x25519 32 ‖ ed25519 32 ‖ key_id u32 ‖ vk_commit 32
//!              ‖ cak_key_id u32 ‖ cak_commit 32
//! 2 Add      user 16 ‖ x25519 32 ‖ ed25519 32 ‖ role u8 ‖ scope ‖ ck_commits
//! 3 Change   user 16 ‖ role u8 ‖ scope ‖ ck_commits
//! 4 Remove   user 16
//! 5 Rotate   key_id u32 ‖ vk_commit 32 ‖ cak_key_id u32 ‖ cak_commit 32
//!              ‖ member_count u32 ‖ (user 16 ‖ ck_commits)*
//! 6 RuleAdd  rule_id 16 ‖ dn_len u32 ‖ group_dn ‖ name_len u32 ‖ group_name
//!              ‖ role u8 ‖ scope
//! 7 RuleRemove  rule_id 16
//! 8 Add via rules     the kind 2 body ‖ count u32 ‖ rule_ids 16*
//! 9 Change via rules  the kind 3 body ‖ count u32 ‖ rule_ids 16*
//! 10 RecoveryOn   x25519 32 ‖ ed25519 32
//! 11 RecoveryOff  (empty)
//! 12 Recover      user 16 ‖ x25519 32 ‖ ed25519 32
//! ```
//!
//! Kinds 10 to 12 are the admin-recovery entries. Kind 10 turns recovery on
//! (or replaces the recovery key), kind 11 turns it off, and kind 12 gives an
//! existing member new keys. A recovery entry may be signed by
//! [`RECOVERY_SIGNER`] (the nil id), which stands for the vault's recovery key;
//! the codec does not judge signers, replay does.
//!
//! An `Add` or `Change` with no `via_rules` is kind 2 or 3, byte-identical to
//! the format before group rules; with `via_rules` it is kind 8 or 9. The
//! rule ids are non-empty and strictly ascending. A rule's `group_dn` and
//! `group_name` are UTF-8 (at most 1024 and 256 bytes), `group_dn` non-empty,
//! and a Selected scope in a rule carries ids only, strictly ascending.
//!
//! `role` is 1 Viewer, 2 Editor, 3 Manager. `scope` is a tag (0 All, 1 None,
//! 2 Selected) and, for Selected, `count u32 ‖ ids 16*`. `ck_commits` is
//! `count u32 ‖ (credential_id 16 ‖ commitment 32)*`.
//!
//! The encoding is canonical: ids and rotation members are strictly ascending
//! by their bytes, a Selected scope's ids equal the ids of the entry's
//! `ck_commits` exactly, and All and None scopes carry no `ck_commits`. Both
//! [`UnsignedEntry::encode`] and [`LogEntry::from_bytes`] enforce this, so
//! one entry has one byte string and one hash.
//!
//! # Signing
//!
//! The signature is Ed25519 over [`SIGNING_CONTEXT`] followed by the encoded
//! entry without the signature. The entry's hash, which the next entry
//! chains to, is SHA-256 of the full encoding including the signature.
//!
//! # Replay
//!
//! [`replay`] folds a log into a [`LogState`], the members with their roles,
//! scopes and credential-key commitments, plus the current key ids and
//! commitments and the head. [`LogState::apply`] checks the rules of spec §4.3
//! for the next entry (chain, signer, membership, managers, rotation) and
//! leaves the state unchanged when one fails. A [`Checkpoint`] is a remembered
//! head; [`check_checkpoint`] detects a log that was rolled back or forked.
//!
//! Admin recovery adds to the state the recovery key while recovery is on
//! ([`LogState::recovery`]) and whether the log ever turned it on or off
//! ([`LogState::recovery_ever_set`]). The rules:
//!
//! - `recovery_on` and `recovery_off` are signed by a Manager. `recovery_on`
//!   while on must name a different key (a replacement); `recovery_off` needs
//!   recovery on.
//! - [`RECOVERY_SIGNER`] may sign only `recover`, only while recovery is on,
//!   and its signature verifies against the current recovery key. The nil id
//!   is never a member: a genesis creator or an `add` naming it is refused.
//! - `recover` (signed by a Manager or the recovery signer) names a current
//!   member other than its signer, with keys different from theirs. It
//!   replaces only the member's keys; role, scope, key commitments and rules
//!   stay. Later entries the member signs verify against the new keys.
//!
//! # Statements
//!
//! Two standalone signed statements live beside the log, for recovery. All
//! integers are big-endian and a key pair is `x25519 32 ‖ ed25519 32`.
//!
//! ```text
//! successor  SUCCESSOR_CONTEXT ‖ old 64 ‖ new 64 ‖ time u64 ‖ signature 64
//! key reset  KEY_RESET_CONTEXT ‖ request_id 16 ‖ user_id 16 ‖ old 64 ‖ new 64
//!              ‖ time u64 ‖ signature 64
//! ```
//!
//! The signature covers everything before it. A [`SignedSuccessor`] is signed
//! by the old recovery key; a [`SignedKeyReset`] by the recovery key.
//! [`follow_successors`] walks a chain of successors from a pinned key.

#![forbid(unsafe_code)]

mod entry;
mod error;
mod replay;
mod statement;
mod types;

pub use entry::{EntryBody, LogEntry, UnsignedEntry, RECOVERY_SIGNER};
pub use error::LogError;
pub use replay::{check_checkpoint, genesis_entry, replay, Checkpoint, LogState, Member};
pub use statement::{
    follow_successors, KeyResetStatement, SignedKeyReset, SignedSuccessor, SuccessorStatement,
    KEY_RESET_CONTEXT, SUCCESSOR_CONTEXT,
};
pub use types::{
    rule_result, CkCommitment, Commitment, MemberCks, PublicKeys, Role, Rule, Scope,
    MAX_GROUP_DN_LEN, MAX_GROUP_NAME_LEN,
};

/// The entry format version.
pub const LOG_VERSION: u8 = 1;
/// Domain separation prefix of every signature.
pub const SIGNING_CONTEXT: &[u8] = b"halo vault log v1";
/// Largest allowed encoded entry, signature included (1 MiB).
pub const MAX_ENTRY_LEN: usize = 1 << 20;
/// A SHA-256 entry hash.
pub type Hash = [u8; 32];
/// The `prev_hash` of the genesis entry.
pub const GENESIS_PREV_HASH: Hash = [0; 32];
