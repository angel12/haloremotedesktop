//! UniFFI bindings for the Halo core.
//!
//! No `#![forbid(unsafe_code)]` here: `setup_scaffolding!` generates the
//! `extern "C"` glue the Swift bindings call.

uniffi::setup_scaffolding!();

mod backup;
mod credentials;
#[cfg(test)]
mod directory_e2e;
mod error;
mod fb;
mod graphical;
mod halo_core;
mod inspector;
mod keys;
mod pikvm;
mod proxmox;
mod rdp;
mod registry;
mod server_access;
#[cfg(test)]
mod server_access_tests;
mod server_account;
#[cfg(test)]
mod server_e2e;
mod server_grants;
#[cfg(test)]
mod server_grants_lying_tests;
#[cfg(test)]
mod server_grants_tests;
mod server_history;
#[cfg(test)]
mod server_history_tests;
#[cfg(test)]
mod server_lying_tests;
mod server_members;
#[cfg(test)]
mod server_members_tests;
mod server_move;
mod server_recovery;
#[cfg(test)]
mod server_recovery_admin_tests;
#[cfg(test)]
mod server_recovery_e2e_tests;
#[cfg(test)]
mod server_recovery_lying_tests;
mod server_recovery_pass;
mod server_recovery_requests;
#[cfg(test)]
mod server_recovery_requests_tests;
#[cfg(test)]
mod server_recovery_tests;
mod server_recovery_vault;
#[cfg(test)]
mod server_recovery_vault_tests;
mod server_rotation;
#[cfg(test)]
mod server_rotation_tests;
mod server_rules;
#[cfg(test)]
mod server_rules_tests;
#[cfg(test)]
mod server_testing;
mod server_trust;
#[cfg(test)]
mod server_trust_tests;
mod server_vault;
mod session;
#[cfg(test)]
mod shared_e2e;
mod sync;
#[cfg(test)]
mod sync_e2e;
mod transfer;
mod tree;
mod workspace;

pub use backup::{recover_backup, SnapshotInfo};
pub use credentials::{CredKindTag, CredentialInput, CredentialRow, CredentialUpdate, SecretInput};
pub use error::{ErrorKind, HaloError};
pub use fb::{halo_fb_ack_epoch, halo_fb_lock, halo_fb_release, halo_fb_unlock, HaloFb, HaloRect};
pub use graphical::{
    AudioChunk, GraphicalCapabilities, GraphicalOpen, GraphicalSession, InputEvent, MouseButton,
};
pub use halo_core::{
    ChangeSet, CoreListener, CoreStatus, HaloCore, KeyHandoff, NewVaultInfo, VaultState,
};
pub use halo_proto_rdp::clipboard::ClipboardPart;
pub use inspector::{
    ChoiceOption, CredChoice, FieldInput, FieldKind, FieldModel, FieldValue, GuestKindRecord,
    InspectorLink, InspectorModel, InspectorSection, OriginModel, ProxmoxGuestRecord, Target,
};
pub use keys::SshPublicKeyInfo;
pub use pikvm::pikvm_untypable_characters;
pub use proxmox::{GuestSummaryRecord, PowerActionRecord, ProxmoxListError, ServerCertificate};
pub use registry::{BackupAdd, VaultEntry, VaultKind, VaultRegistry};
pub use server_access::{SavedSignIn, VaultAccess};
pub use server_account::{
    server_invite_info, AccountSource, KeyPairSetup, RecoveryRequestState, ServerAccount,
    ServerAccountInfo, ServerAccountListener, ServerInvite, ServerSignIn, ServerSignInOutcome,
    ServerSignedIn, ServerStatus, ServerTotpEnrolment, ServerVaultInfo, TotpEnrolmentInfo,
};
pub use server_history::{ActivityItem, ActivityPage, HistoryItem, HistoryKind};
pub use server_members::{
    CredentialChoice, CredentialScope, FingerprintInfo, KeyTrust, MemberInfo, MemberRole,
    MembersInfo, PendingRecoverInfo, UserCandidate, VaultMembers,
};
pub use server_move::{MovedVaultConversion, ServerMoveProgress};
pub use server_recovery::{HolderInfo, RecoveryRole, RecoveryStatus};
pub use server_recovery_requests::{
    RecoveryRequestInfo, RecoveryRequestView, RequestVaultInfo, RequestVaultState,
};
pub use server_recovery_vault::{VaultRecovery, VaultRecoveryState};
pub use server_rotation::TrustProblem;
pub use server_rules::{DirectoryGroupInfo, GroupRuleInfo};
pub use session::{
    CertificateKind, CloseReason, CredentialAnswer, CredentialPromptKind, GuestPower, InsecureKind,
    KbdQuestion, NetworkKind, PromptReason, SessionEvent, SessionState, SshSession, TrustKind,
};
pub use sync::{
    AccountCheck, ApplyReport, FetchOutcome, OutgoingRecord, PauseReason, PendingChange,
    RemoteRecord, SyncEngine, SyncListener, SyncPhase, SyncStatus, HEADER_RECORD_ID,
    RTYPE_VAULT_HEADER,
};
pub use tree::{EndpointRow, NodeKindTag, NodeRow, Position, ProtocolTag, SearchHit};
