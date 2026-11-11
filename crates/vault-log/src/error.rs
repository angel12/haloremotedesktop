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
    /// A rule id is not a live rule.
    #[error("unknown rule")]
    UnknownRule,
    /// A rule id was used before in this log (a removed rule's id stays used).
    #[error("rule id already used")]
    RuleIdReused,
    /// A rule may not grant the Manager role.
    #[error("a rule cannot grant the manager role")]
    RuleRoleNotAllowed,
    /// An entry's role and scope are not the result of the rules it cites.
    #[error("role and scope do not match the cited rules")]
    RuleMismatch,
    /// The log ends before a remembered checkpoint.
    #[error("log is behind a remembered checkpoint")]
    Rollback,
    /// The log has a different entry than a remembered checkpoint.
    #[error("log forks from a remembered checkpoint")]
    Fork,
    /// Admin recovery is not on: a `recovery_off`, or an entry signed by the
    /// recovery signer, while it is off.
    #[error("admin recovery is not on")]
    RecoveryNotOn,
    /// A `recovery_on` while on names the current recovery key.
    #[error("the recovery key is already that key")]
    RecoveryKeyUnchanged,
    /// A `recover` names the member's current keys.
    #[error("the member already has these keys")]
    KeysUnchanged,
    /// An `add`, or a genesis creator, names the nil user id.
    #[error("the nil id is reserved for the recovery signer")]
    ReservedId,
    /// The recovery key's successor chain is broken.
    #[error("the recovery key's successor chain is broken")]
    BadSuccession,
}
