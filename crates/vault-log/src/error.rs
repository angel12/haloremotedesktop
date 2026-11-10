//! The membership log's error type.

/// Why a log entry, or a log, was refused.
///
/// The codec raises `Malformed`, `UnsupportedVersion`, `TooLarge` and
/// `BadSignature`. The remaining variants are the replay rules of spec §4.3 and
/// the checkpoint checks; they live here so every layer shares one type.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LogError {
    /// The bytes are not the canonical encoding of an entry.
    #[error("malformed log entry")]
    Malformed,
    /// The entry's version byte is not [`LOG_VERSION`](crate::LOG_VERSION).
    #[error("unsupported log version")]
    UnsupportedVersion,
    /// The encoded entry exceeds [`MAX_ENTRY_LEN`](crate::MAX_ENTRY_LEN).
    #[error("log entry too large")]
    TooLarge,
    /// The signature does not verify.
    #[error("bad signature")]
    BadSignature,
    /// A log with no entries.
    #[error("empty log")]
    Empty,
    /// The entry belongs to another vault.
    #[error("entry belongs to another vault")]
    WrongVault,
    /// The first entry is not a valid genesis, or a genesis appears later.
    #[error("not a valid genesis entry")]
    NotGenesis,
    /// The sequence number is not the next one.
    #[error("bad sequence number")]
    BadSequence,
    /// The previous-hash field does not match the head.
    #[error("bad previous hash")]
    BadPrevHash,
    /// The signer may not make this change.
    #[error("signer is not authorized")]
    NotAuthorized,
    /// The user is not a member.
    #[error("unknown member")]
    UnknownMember,
    /// The user is already a member.
    #[error("already a member")]
    AlreadyMember,
    /// The change would leave the vault without a manager.
    #[error("the vault would have no manager")]
    NoManager,
    /// A manager's scope must be all credentials.
    #[error("managers must have scope all")]
    ManagerScope,
    /// Key commitments do not match the members' scopes.
    #[error("bad key commitments")]
    BadCommitments,
    /// A key id is not the previous one plus one.
    #[error("bad key id")]
    BadKeyId,
    /// The log ends before a remembered checkpoint.
    #[error("log is behind a remembered checkpoint")]
    Rollback,
    /// The log has a different entry than a remembered checkpoint.
    #[error("log forks from a remembered checkpoint")]
    Fork,
}
