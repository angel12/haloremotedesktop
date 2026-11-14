//! Halo's session layer: one task per open connection, a pulled event stream
//! for the UI, prompts, reconnects. Protocol-agnostic behind [`Driver`]; SSH
//! VNC / Screen Sharing, RDP, Proxmox and GL.iNet / PiKVM drivers.
#![forbid(unsafe_code)]

mod driver;
mod events;
mod machine;
mod manager;
mod pikvm;
mod prompts;
mod proxmox;
mod queue;
mod rdp;
mod ssh;
mod trust;
mod vnc;

pub use driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
pub use events::{
    CertificateKind, CloseReason, CredentialAnswer, CredentialPromptKind, GuestPower, InputEvent,
    InsecureKind, KbdQuestion, MouseButton, NetworkKind, PowerAction, PromptReason,
    RemoteAppCommand, RemoteSize, RemoteWindow, SessionEvent, SessionState, TermSize, TrustKind,
};
pub use machine::{BACKOFF_SECS, FIRST_CONNECT_RETRY_MS, GIVE_UP_AFTER};
pub use manager::{SessionHandle, SessionManager};
pub use pikvm::{
    DecoderFactory, PiKvmCredential, PiKvmDriver, PiKvmEnvironment, PiKvmLimits, PiKvmReader,
    PiKvmTarget, PiKvmWriter,
};
pub use prompts::{CertificateRequest, CredentialRequest, Prompts, TrustRequest};
pub use proxmox::{
    ApiToken, GuestKind, GuestRef, ProxmoxDriver, ProxmoxEnvironment, ProxmoxGuestTarget,
    ProxmoxLimits, ProxmoxReader, ProxmoxTarget, ProxmoxWriter,
};
pub use queue::{EventQueue, MAX_BACKLOG, OUTPUT_CHUNK};
pub use rdp::{
    Audio, PinnedCertInfo, RdpDriver, RdpEnvironment, RdpOpen, RdpSessionReader, RdpSessionWriter,
    RdpTarget, RemoteAppTarget,
};
pub use ssh::{EnvError, SaveOffer, SshDriver, SshEnvironment, SshReader, SshTarget, SshWriter};
pub use vnc::{
    VncCredential, VncDriver, VncEnvironment, VncKind, VncSessionReader, VncSessionWriter,
    VncSignIn, VncTarget, VNC_PASSWORD_LEN,
};
// Credential types the environment builds and receives.
pub use halo_proto_rdp::{AudioChunk, AudioQueue, CertInfo, RdpCredential};
pub use halo_proto_ssh::{HostKeyInfo, SavedCredential, SavedSecret, Typed};
