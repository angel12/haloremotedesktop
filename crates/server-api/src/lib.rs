//! Wire types of the Halo server's `/api/v1`, shared by `halo-server` and the
//! client (`sync-http`). serde only, no logic.
//!
//! Binary fields (public keys, wrapped keys, envelopes) travel as unpadded
//! base64url strings through [`Blob`]. Times are Unix seconds.
#![forbid(unsafe_code)]

mod audit;
mod auth;
mod blob;
mod directory;
mod error;
mod members;
mod recovery;
mod stream;
mod vaults;
mod version;

pub use audit::{ActivityEvent, ActivityPage};
pub use auth::{
    AccountSource, ChangePasswordRequest, DeviceInfo, DeviceRename, EnrolTotpRequest,
    EnrolmentInfo, InviteInfo, KeyPair, PassphraseUpdate, RefreshRequest, RefreshResponse,
    SessionSettings, SignInRequest, SignInResponse,
};
pub use blob::Blob;
pub use directory::{
    GroupOut, GroupsQuery, GroupsResponse, PendingGrantOut, PendingGrantsResponse, RuleOut,
    RulesResponse,
};
pub use error::{ApiError, ErrorCode};
pub use members::{
    AppendLogRequest, AppendLogResponse, CommitRotationRequest, CommitRotationResponse, GrantKeys,
    LeaveRequest, LogQuery, LogResponse, MemberOut, MembersResponse, RemovedReason, StageRequest,
    StagedRecord, StartRotationRequest, StartRotationResponse, UserOut, UsersQuery, UsersResponse,
    MAX_LOG_BYTES, MAX_LOG_ENTRIES,
};
pub use recovery::{
    ApproveRequest, Challenge, ChallengeAnswer, Escrow, Holder, HolderState, ManagerPendingRecover,
    MyRecoveryRequest, MySeed, OpenRequest, PendingRecover, PostSuccessor, PutEscrow,
    PutRecoveryKey, RecoverRequest, RecoveryKeyInfo, RecoveryKeyUpdate, RecoveryMaterial,
    RecoveryRequestBody, RequestState, RequestVault, RequestVaultState, ScopeSummary, SealedSeed,
    ShareSeed,
};
pub use stream::{SignOutReason, StreamAuth, StreamEvent};
pub use vaults::{
    ChangesQuery, ChangesResponse, CreateVaultRequest, Grant, LogHead, PushRequest, PushResponse,
    PushResult, RecordIn, RecordOut, Role, Scope, SealedCk, VaultList, VaultSummary,
    MAX_BATCH_RECORDS, MAX_BODY_BYTES, MAX_CHANGES_BYTES, MAX_CHANGES_LIMIT, RTYPE_CREDENTIAL,
    RTYPE_OVERLAY,
};
pub use version::{ApiVersion, API_VERSION, API_VERSION_HEADER};
