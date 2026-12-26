use std::sync::{Arc, Weak};

use halo_core_model::{
    ArdAuthMode, CredRef, Credential, CredentialSecret, EffectiveSettings, InsecureKind, Origin,
    Protocol, Tree,
};
use halo_framebuffer::Framebuffer;
use halo_proto_rdp::rdpfile::{RdpFile, RemoteAppFile};
use halo_proto_ssh::Typed;
use halo_session as hs;
use halo_session::{EnvError, SaveOffer, VncCredential, VncEnvironment, VncTarget};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::error::HaloError;
use crate::halo_core::{ChangeSet, Creds, HaloCore};
use crate::pikvm::{resolve_pikvm, PiKvmEnv};
use crate::proxmox::{resolve_proxmox, PowerActionRecord, ProxmoxEnv};
use crate::rdp::{resolve_rdp, RdpEnv, RemoteAppEnv};
use crate::session::{
    env_error, host_of, is_password, openable, own_credential, save_typed, CredentialAnswer,
    SessionEvent,
};
use crate::tree::parse_id;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

/// Keyboard and pointer input for a graphical session.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum InputEvent {
    /// A USB HID usage (keyboard page).
    Key {
        usage: u32,
        down: bool,
    },
    /// Typed text, sent as key presses.
    Text {
        text: String,
    },
    /// In framebuffer pixels.
    PointerMove {
        x: u32,
        y: u32,
    },
    Button {
        button: MouseButton,
        down: bool,
    },
    /// In points; positive `dy` scrolls down.
    Scroll {
        dx: f32,
        dy: f32,
    },
}

impl From<InputEvent> for hs::InputEvent {
    fn from(e: InputEvent) -> Self {
        match e {
            InputEvent::Key { usage, down } => Self::Key { usage, down },
            InputEvent::Text { text } => Self::Text { text },
            InputEvent::PointerMove { x, y } => Self::PointerMove { x, y },
            InputEvent::Button { button, down } => Self::Button {
                button: match button {
                    MouseButton::Left => hs::MouseButton::Left,
                    MouseButton::Middle => hs::MouseButton::Middle,
                    MouseButton::Right => hs::MouseButton::Right,
                    MouseButton::Back => hs::MouseButton::Back,
                    MouseButton::Forward => hs::MouseButton::Forward,
                },
                down,
            },
            InputEvent::Scroll { dx, dy } => Self::Scroll { dx, dy },
        }
    }
}

/// What the app can ask of a RemoteApp window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RemoteAppCommand {
    /// The window's Mac counterpart gained or lost focus.
    Activate {
        window_id: u32,
        active: bool,
    },
    Close {
        window_id: u32,
    },
    Minimize {
        window_id: u32,
    },
    Maximize {
        window_id: u32,
    },
    Restore {
        window_id: u32,
    },
}

impl From<RemoteAppCommand> for hs::RemoteAppCommand {
    fn from(c: RemoteAppCommand) -> Self {
        match c {
            RemoteAppCommand::Activate { window_id, active } => {
                Self::Activate { window_id, active }
            }
            RemoteAppCommand::Close { window_id } => Self::Close { window_id },
            RemoteAppCommand::Minimize { window_id } => Self::Minimize { window_id },
            RemoteAppCommand::Maximize { window_id } => Self::Maximize { window_id },
            RemoteAppCommand::Restore { window_id } => Self::Restore { window_id },
        }
    }
}

/// What an RD Web `.rdp` file opens, for the app to show before connecting.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RemoteAppInfo {
    pub clipboard: bool,
    /// The program's name for people, or the program itself.
    pub name: String,
    pub host: String,
    pub port: u16,
    pub program: String,
}

fn remote_app_file(rdp_file: &[u8]) -> Result<RemoteAppFile, HaloError> {
    RdpFile::parse(rdp_file)
        .remote_app()
        .map_err(|why| HaloError::invalid(&format!("This isn't a RemoteApp file: {why}.")))
}

/// Reads an RD Web `.rdp` file without connecting.
#[uniffi::export]
pub fn remote_app_info(rdp_file: Vec<u8>) -> Result<RemoteAppInfo, HaloError> {
    let file = remote_app_file(&rdp_file)?;
    Ok(RemoteAppInfo {
        clipboard: file.clipboard,
        name: file.name.clone().unwrap_or_else(|| file.program.clone()),
        host: file.host,
        port: file.port,
        program: file.program,
    })
}

/// How the app opens a graphical session: the view's size in pixels and the
/// remote scale it wants (RDP), and the hardware keyboard's layout as a
/// BCP-47 tag, and whether this is an iPhone (RDP's `phone_resolution`
/// applies). VNC and Screen Sharing ignore all of it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct GraphicalOpen {
    pub width: u32,
    pub height: u32,
    pub scale_percent: u32,
    pub keyboard_layout: String,
    pub phone: bool,
}

/// One block of 16-bit interleaved PCM from the remote computer (RDP).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AudioChunk {
    pub sample_rate: u32,
    pub channels: u16,
    pub pcm: Vec<u8>,
}

/// What a graphical session's remote end can do, for the app to read once
/// when the session opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct GraphicalCapabilities {
    /// The remote end sends its pointer, so the app draws it over the picture.
    pub cursor_overlay: bool,
    /// `request_size` changes the remote desktop's size.
    pub remote_resize: bool,
    /// `send_clipboard` and `SessionEvent::Clipboard` share the clipboard.
    pub clipboard_sync: bool,
    /// Pasting types the text as key presses, which can skip characters
    /// (`pikvm_untypable_characters`), so the app confirms it first.
    pub type_text: bool,
}

impl GraphicalCapabilities {
    /// RDP, VNC, Screen Sharing and Proxmox Console.
    const DESKTOP: Self = Self {
        cursor_overlay: true,
        remote_resize: true,
        clipboard_sync: true,
        type_text: false,
    };

    /// GL.iNet / PiKVM: the KVM draws its own pointer into the picture, keeps
    /// the target's size, and can only type text.
    const KVM: Self = Self {
        cursor_overlay: false,
        remote_resize: false,
        clipboard_sync: false,
        type_text: true,
    };
}

/// One open RDP, VNC, Screen Sharing, Proxmox Console or GL.iNet / PiKVM
/// session. Dropping it closes the connection.
#[derive(uniffi::Object)]
pub struct GraphicalSession {
    handle: hs::SessionHandle,
    fb: Arc<Framebuffer>,
    capabilities: GraphicalCapabilities,
    /// RDP only: sound waiting for the app.
    audio: Option<Arc<hs::AudioQueue>>,
}

impl Drop for GraphicalSession {
    fn drop(&mut self) {
        if let Some(audio) = &self.audio {
            audio.close();
        }
    }
}

#[uniffi::export]
impl GraphicalSession {
    /// What the remote end supports; fixed for the session's life.
    pub fn capabilities(&self) -> GraphicalCapabilities {
        self.capabilities
    }

    /// The next event. After `Closed`, returns `Closed` again forever.
    pub async fn next_event(&self) -> SessionEvent {
        let event = self.handle.next_event().await;
        if matches!(event, hs::SessionEvent::Closed(_)) {
            if let Some(audio) = &self.audio {
                audio.close();
            }
        }
        event.into()
    }

    /// The next block of sound (RDP with audio playing here). `None` once
    /// the session has closed, and always for VNC and Screen Sharing.
    pub async fn next_audio(&self) -> Option<AudioChunk> {
        let audio = self.audio.as_ref()?;
        audio.next().await.map(|c| AudioChunk {
            sample_rate: c.sample_rate,
            channels: c.channels,
            pcm: c.pcm,
        })
    }

    /// Answers a trust or insecure-connection prompt.
    pub fn answer_trust(&self, prompt_id: u64, trust: bool) {
        self.handle.answer_trust(prompt_id, trust);
    }

    /// `None` cancels the prompt.
    pub fn answer_credential(&self, prompt_id: u64, answer: Option<CredentialAnswer>) {
        self.handle.answer_credential(
            prompt_id,
            answer.map(|a| hs::CredentialAnswer {
                username: a.username,
                secret: Zeroizing::new(a.secret),
                save: a.save,
            }),
        );
    }

    /// Skips the wait before the next reconnect attempt.
    pub fn reconnect(&self) {
        self.handle.reconnect();
    }

    pub fn close(&self) {
        self.handle.close();
        if let Some(audio) = &self.audio {
            audio.close();
        }
    }

    /// Starts, reboots, shuts down, resets or stops the guest (Proxmox).
    /// Other connections ignore it.
    pub fn power(&self, action: PowerActionRecord) {
        self.handle.power(action.into());
    }

    pub fn input(&self, event: InputEvent) {
        self.handle.input(event.into());
    }

    /// Asks something of a RemoteApp window; other sessions ignore it.
    pub fn remote_app(&self, command: RemoteAppCommand) {
        self.handle.input(hs::InputEvent::RemoteApp(command.into()));
    }

    pub fn send_rich_clipboard(
        &self,
        parts: Vec<halo_proto_rdp::clipboard::ClipboardPart>,
    ) -> bool {
        self.handle.send_rich_clipboard(parts)
    }

    pub fn send_clipboard(&self, text: String) -> bool {
        self.handle.send_clipboard(text)
    }

    /// Asks the remote desktop for this size in pixels (if it supports it),
    /// with Windows' scale in percent (RDP; VNC ignores it).
    pub fn request_size(&self, width: u32, height: u32, scale_percent: u32) {
        self.handle.request_size(hs::RemoteSize {
            width,
            height,
            scale_percent,
        });
    }

    /// An owned `HaloFbHandle *` for `halo_fb_lock` and friends. Each call
    /// returns a new handle; pass each to `halo_fb_release` exactly once.
    pub fn framebuffer_handle(&self) -> u64 {
        crate::fb::new_handle(self.fb.clone())
    }
}

/// For Rust front ends that link this crate directly rather than through UniFFI.
impl GraphicalSession {
    /// The session's framebuffer, for [`Framebuffer::read`]: the safe
    /// counterpart of [`framebuffer_handle`](Self::framebuffer_handle).
    pub fn framebuffer(&self) -> Arc<Framebuffer> {
        self.fb.clone()
    }
}

pub(crate) fn vnc_credential(c: &Credential) -> Option<VncCredential> {
    match &c.secret {
        CredentialSecret::Password { password } => Some(VncCredential {
            username: c.username.clone(),
            password: Zeroizing::new(password.expose().to_owned()),
        }),
        CredentialSecret::SshKey { .. } | CredentialSecret::ApiToken { .. } => None,
    }
}

/// Resolves one VNC or Screen Sharing connection. Runs under the core lock.
fn resolve_target(
    tree: &Tree,
    credentials: &Creds<'_>,
    host: Uuid,
    endpoint: Uuid,
) -> Result<(VncTarget, Protocol), HaloError> {
    let (eff, address) = openable(tree, host, endpoint)?;
    let (kind, sign_in, view_only, protocol) = match &eff.settings {
        EffectiveSettings::Vnc(v) => (
            hs::VncKind::Vnc,
            hs::VncSignIn::VncPassword,
            v.view_only.value,
            Protocol::Vnc,
        ),
        EffectiveSettings::ScreenSharing(s) => (
            hs::VncKind::ScreenSharing,
            match s.auth_mode.value {
                ArdAuthMode::ArdUser => hs::VncSignIn::MacUser,
                ArdAuthMode::VncPassword => hs::VncSignIn::VncPassword,
            },
            false,
            Protocol::ScreenSharing,
        ),
        _ => {
            return Err(HaloError::invalid(
                "This isn't a VNC or Screen Sharing connection.",
            ))
        }
    };
    // Security type 2 exposes the password to offline guessing, so it only
    // ever uses the connection's own credential, never an inherited one
    // (such as the Mac's login password). ARD (Mac user) inherits as usual.
    let inherited_ok = sign_in == hs::VncSignIn::MacUser;
    let cred = match eff.credential.value {
        CredRef::Saved(id) if inherited_ok || eff.credential.origin == Origin::Own => {
            credentials.get(&id)
        }
        _ => None,
    };
    // Only the connection's own password is ever overwritten by a save.
    let own = own_credential(eff.credential.origin, eff.credential.value)
        .filter(|_| eff.credential.origin == Origin::Own)
        .and_then(|id| credentials.get(&id));
    Ok((
        VncTarget {
            host: address,
            port: eff.port.value,
            kind,
            sign_in,
            view_only,
            credential: cred
                .and_then(vnc_credential)
                .or_else(|| credentials.overlay(host).as_ref().and_then(vnc_credential)),
            save: SaveOffer {
                can_save: true,
                replaces: is_password(own),
            },
        },
        protocol,
    ))
}

impl HaloCore {
    pub(crate) fn save_endpoint_password(
        &self,
        host: Uuid,
        endpoint: Uuid,
        username: String,
        password: Zeroizing<String>,
    ) -> Result<(), EnvError> {
        let typed = Typed::Password { username, password };
        self.write(move |repo, tree, credentials, now| {
            save_typed(repo, tree, credentials, host, endpoint, true, typed, now)?;
            Ok((
                (),
                ChangeSet {
                    nodes: vec![host.to_string()],
                    credentials: true,
                    ..ChangeSet::default()
                },
            ))
        })
        .map_err(env_error)
    }
}

/// The vault as one graphical session sees it.
struct GraphicalEnv {
    core: Weak<HaloCore>,
    host: Uuid,
    endpoint: Uuid,
    protocol: Protocol,
}

impl GraphicalEnv {
    fn core(&self) -> Result<Arc<HaloCore>, EnvError> {
        self.core
            .upgrade()
            .ok_or_else(|| EnvError::Other("Halo has closed.".into()))
    }
}

fn store_kind(kind: hs::InsecureKind) -> InsecureKind {
    match kind {
        hs::InsecureKind::Unencrypted => InsecureKind::Unencrypted,
        hs::InsecureKind::NoPassword => InsecureKind::NoPassword,
    }
}

impl VncEnvironment for GraphicalEnv {
    fn resolve(&self) -> Result<VncTarget, EnvError> {
        self.core()?
            .read(|tree, creds| resolve_target(tree, creds, self.host, self.endpoint))
            .map(|(target, _)| target)
            .map_err(env_error)
    }

    fn insecure_acked(
        &self,
        host: &str,
        port: u16,
        kind: hs::InsecureKind,
    ) -> Result<bool, EnvError> {
        self.core()?
            .with_repo(|repo, now| {
                repo.find_insecure_ack(host, port, store_kind(kind), now)
                    .map_err(HaloError::from_repo)
            })
            .map(|a| a.is_some())
            .map_err(env_error)
    }

    fn ack_insecure(&self, host: &str, port: u16, kind: hs::InsecureKind) -> Result<(), EnvError> {
        let protocol = self.protocol;
        self.core()?
            .with_repo(|repo, now| {
                repo.ack_insecure(host, port, protocol, store_kind(kind), now)
                    .map(|_| ())
                    .map_err(HaloError::from_repo)
            })
            .map_err(env_error)
    }

    fn save_typed(&self, typed: &VncCredential) -> Result<(), EnvError> {
        self.core()?.save_endpoint_password(
            self.host,
            self.endpoint,
            typed.username.clone(),
            typed.password.clone(),
        )
    }
}

#[uniffi::export]
impl HaloCore {
    /// Opens an RDP, VNC, Screen Sharing, Proxmox or GL.iNet / PiKVM
    /// connection by its endpoint id. The first event is
    /// `State { Connecting }`; `DesktopResized` follows sign-in. `view` sets
    /// RDP's first desktop size, scale and keyboard.
    pub fn open_graphical(
        self: Arc<Self>,
        endpoint_id: String,
        view: GraphicalOpen,
    ) -> Result<Arc<GraphicalSession>, HaloError> {
        self.open_graphical_with(endpoint_id, view, halo_h264::platform_decoder)
    }

    /// Opens the RemoteApp program in an RD Web `.rdp` file. The remote
    /// desktop takes `view`'s size and scale: the screen the app's windows
    /// go on. Events are as for RDP, plus `RemoteWindows`. Signs in with
    /// `username` and `password` when given (a workspace's), otherwise or
    /// when they're refused at a credential prompt; nothing is saved.
    pub fn open_remote_app(
        self: Arc<Self>,
        rdp_file: Vec<u8>,
        view: GraphicalOpen,
        username: Option<String>,
        password: Option<String>,
    ) -> Result<Arc<GraphicalSession>, HaloError> {
        let file = remote_app_file(&rdp_file)?;
        let mut target = RemoteAppEnv::target(&file, view.keyboard_layout.clone());
        if let (Some(username), Some(password)) = (username, password) {
            target.credential = Some(hs::RdpCredential::new(
                &username,
                "",
                Zeroizing::new(password),
            ));
        }
        let env = Arc::new(RemoteAppEnv {
            core: Arc::downgrade(&self),
            target,
        });
        let fb = Arc::new(Framebuffer::new(1, 1));
        let audio = Arc::new(hs::AudioQueue::default());
        let open = hs::RdpOpen {
            size: hs::RemoteSize {
                width: view.width,
                height: view.height,
                scale_percent: view.scale_percent,
            },
            keyboard: view.keyboard_layout,
        };
        let driver = hs::RdpDriver::new(env, fb.clone(), audio.clone(), open);
        let handle = self.session_manager()?.open(driver, hs::TermSize::DEFAULT);
        Ok(Arc::new(GraphicalSession {
            handle,
            fb,
            capabilities: GraphicalCapabilities::DESKTOP,
            audio: Some(audio),
        }))
    }
}

impl HaloCore {
    /// [`open_graphical`](Self::open_graphical), where a GL.iNet / PiKVM
    /// session decodes its video with `decoder`. Tests pass a stand-in.
    fn open_graphical_with(
        self: Arc<Self>,
        endpoint_id: String,
        view: GraphicalOpen,
        decoder: hs::DecoderFactory,
    ) -> Result<Arc<GraphicalSession>, HaloError> {
        let endpoint = parse_id(&endpoint_id)?;
        let (host, protocol) = self.read(|tree, creds| {
            let host = host_of(tree, endpoint).ok_or_else(HaloError::not_found)?;
            match openable(tree, host, endpoint)?.0.settings {
                EffectiveSettings::Rdp(_) => {
                    resolve_rdp(tree, creds, host, endpoint, view.phone)?;
                    return Ok((host, Protocol::Rdp));
                }
                EffectiveSettings::Proxmox(_) => {
                    resolve_proxmox(tree, creds, host, endpoint)?;
                    return Ok((host, Protocol::Proxmox));
                }
                EffectiveSettings::PiKvm(_) => {
                    resolve_pikvm(tree, creds, host, endpoint)?;
                    return Ok((host, Protocol::PiKvm));
                }
                _ => {}
            }
            let (_, protocol) = resolve_target(tree, creds, host, endpoint)?;
            Ok((host, protocol))
        })?;
        let fb = Arc::new(Framebuffer::new(1, 1));
        let manager = self.session_manager()?;
        if protocol == Protocol::Rdp {
            let env = Arc::new(RdpEnv {
                core: Arc::downgrade(&self),
                host,
                endpoint,
                phone: view.phone,
            });
            let audio = Arc::new(hs::AudioQueue::default());
            let open = hs::RdpOpen {
                size: hs::RemoteSize {
                    width: view.width,
                    height: view.height,
                    scale_percent: view.scale_percent,
                },
                keyboard: view.keyboard_layout,
            };
            let driver = hs::RdpDriver::new(env, fb.clone(), audio.clone(), open);
            // The terminal size is unused by graphical drivers.
            let handle = manager.open(driver, hs::TermSize::DEFAULT);
            return Ok(Arc::new(GraphicalSession {
                handle,
                fb,
                capabilities: GraphicalCapabilities::DESKTOP,
                audio: Some(audio),
            }));
        }
        if protocol == Protocol::Proxmox {
            let env = Arc::new(ProxmoxEnv {
                core: Arc::downgrade(&self),
                host,
                endpoint,
            });
            // Only a container's console uses the size; a VM keeps its own.
            let open = hs::RemoteSize {
                width: view.width,
                height: view.height,
                scale_percent: 100,
            };
            let driver = hs::ProxmoxDriver::new(env, fb.clone(), open);
            let handle = manager.open(driver, hs::TermSize::DEFAULT);
            return Ok(Arc::new(GraphicalSession {
                handle,
                fb,
                capabilities: GraphicalCapabilities::DESKTOP,
                audio: None,
            }));
        }
        if protocol == Protocol::PiKvm {
            let env = Arc::new(PiKvmEnv {
                core: Arc::downgrade(&self),
                host,
                endpoint,
            });
            let driver = hs::PiKvmDriver::new(env, fb.clone()).with_decoder(decoder);
            let handle = manager.open(driver, hs::TermSize::DEFAULT);
            return Ok(Arc::new(GraphicalSession {
                handle,
                fb,
                capabilities: GraphicalCapabilities::KVM,
                audio: None,
            }));
        }
        let env = Arc::new(GraphicalEnv {
            core: Arc::downgrade(&self),
            host,
            endpoint,
            protocol,
        });
        let handle = manager.open(hs::VncDriver::new(env, fb.clone()), hs::TermSize::DEFAULT);
        Ok(Arc::new(GraphicalSession {
            handle,
            fb,
            capabilities: GraphicalCapabilities::DESKTOP,
            audio: None,
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use halo_core_model::{Endpoint, Inheritable, Node, ProtocolSettings, SecretText};
    use halo_vnc_testserver::{TestVncConfig, TestVncServer};

    use super::*;
    use crate::error::ErrorKind;
    use crate::fb::{halo_fb_lock, halo_fb_release, halo_fb_unlock, HaloFb, HaloRect};
    use crate::halo_core::unlocked_test_core;
    use crate::session::SessionState;

    /// A host at 127.0.0.1:`port` with one connection of `protocol`, using
    /// `credential` if given.
    fn add_host(
        core: &HaloCore,
        port: u16,
        protocol: Protocol,
        credential: Option<Credential>,
    ) -> (Uuid, Uuid) {
        core.write(move |repo, tree, creds, now| {
            let mut node = Node::new_host("mac", None, "a", "127.0.0.1");
            let host = node.as_host_mut().unwrap();
            if let Some(c) = credential {
                repo.save_credential(&c, now).unwrap();
                host.credential = CredRef::Saved(c.id);
                creds.insert(c.id, c);
            }
            let mut ep = Endpoint::new(ProtocolSettings::new_default(protocol));
            ep.port = Inheritable::Value(port);
            let endpoint = host.add_endpoint(ep);
            repo.save_node(&node, now).unwrap();
            let ids = (node.id, endpoint);
            tree.upsert(node);
            Ok((ids, ChangeSet::default()))
        })
        .unwrap()
    }

    fn view() -> GraphicalOpen {
        GraphicalOpen {
            width: 640,
            height: 480,
            scale_percent: 100,
            keyboard_layout: "en-US".into(),
            phone: false,
        }
    }

    async fn next(s: &GraphicalSession) -> SessionEvent {
        loop {
            match tokio::time::timeout(Duration::from_secs(10), s.next_event())
                .await
                .expect("an event in time")
            {
                SessionEvent::Cursor { .. }
                | SessionEvent::State {
                    state: SessionState::Connecting | SessionState::Authenticating,
                } => continue,
                e => return e,
            }
        }
    }

    fn stub_decoder() -> Box<dyn halo_h264::H264Decoder> {
        Box::new(halo_h264::StubDecoder::new())
    }

    #[test]
    fn the_capability_sets_say_what_desktop_and_kvm_tabs_support() {
        assert_eq!(
            GraphicalCapabilities::DESKTOP,
            GraphicalCapabilities {
                cursor_overlay: true,
                remote_resize: true,
                clipboard_sync: true,
                type_text: false,
            }
        );
        assert_eq!(
            GraphicalCapabilities::KVM,
            GraphicalCapabilities {
                cursor_overlay: false,
                remote_resize: false,
                clipboard_sync: false,
                type_text: true,
            }
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pikvm_end_to_end_pins_the_certificate_and_shows_the_picture() {
        use halo_pikvm_testserver::{HidEvent, Script, TestKvmd, PASSWORD, USER};
        let server = TestKvmd::start(Script::default()).await;
        let (_d, core) = unlocked_test_core();
        let saved = Credential {
            id: Uuid::new_v4(),
            name: "kvm".into(),
            username: USER.into(),
            domain: None,
            secret: CredentialSecret::Password {
                password: SecretText::new(PASSWORD),
            },
        };
        let (_, endpoint) = add_host(&core, server.port(), Protocol::PiKvm, Some(saved));
        let s = core
            .clone()
            .open_graphical_with(endpoint.to_string(), view(), stub_decoder)
            .unwrap();
        assert_eq!(s.capabilities(), GraphicalCapabilities::KVM);

        let SessionEvent::CertificatePrompt {
            prompt_id, kind, ..
        } = next(&s).await
        else {
            panic!("expected the certificate prompt");
        };
        assert_eq!(kind, crate::session::CertificateKind::New);
        s.answer_trust(prompt_id, true);
        assert_eq!(
            next(&s).await,
            SessionEvent::State {
                state: SessionState::Connected
            }
        );
        loop {
            if let SessionEvent::DesktopResized { width, height } = next(&s).await {
                assert_eq!((width, height), (320, 240));
                break;
            }
        }
        let pin = core
            .with_repo(|repo, now| {
                repo.find_pinned_cert("127.0.0.1", server.port(), Protocol::PiKvm, now)
                    .map_err(HaloError::from_repo)
            })
            .unwrap()
            .expect("the certificate is pinned");
        assert_eq!(pin.protocol, Protocol::PiKvm);
        assert_eq!(pin.sha256, server.certificate_fingerprint());

        // Paste types the text through the KVM's print endpoint.
        s.input(InputEvent::Text {
            text: "hello\r\n".into(),
        });
        for _ in 0..200 {
            if !server.printed().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(server.printed(), ["hello\n"]);
        s.input(InputEvent::Key {
            usage: 0x04,
            down: true,
        });
        for _ in 0..200 {
            if !server.hid_events().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            server.hid_events(),
            [HidEvent::Key {
                name: "KeyA".into(),
                down: true
            }]
        );
        s.close();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_typed_pikvm_login_is_saved_as_a_credential() {
        use halo_pikvm_testserver::{Script, TestKvmd, PASSWORD, USER};
        let server = TestKvmd::start(Script::default()).await;
        let (_d, core) = unlocked_test_core();
        let (host, endpoint) = add_host(&core, server.port(), Protocol::PiKvm, None);
        let s = core
            .clone()
            .open_graphical_with(endpoint.to_string(), view(), stub_decoder)
            .unwrap();
        let SessionEvent::CertificatePrompt { prompt_id, .. } = next(&s).await else {
            panic!("expected the certificate prompt");
        };
        s.answer_trust(prompt_id, true);
        let SessionEvent::CredentialPrompt { prompt_id, .. } = next(&s).await else {
            panic!("expected a login prompt");
        };
        s.answer_credential(
            prompt_id,
            Some(CredentialAnswer {
                username: USER.into(),
                secret: PASSWORD.into(),
                save: true,
            }),
        );
        assert_eq!(
            next(&s).await,
            SessionEvent::State {
                state: SessionState::Connected
            }
        );
        let (name, user, pw) = core
            .read(|tree, creds| {
                let h = tree.get(host).unwrap().as_host().unwrap();
                assert_eq!(h.credential, CredRef::Inherit);
                let CredRef::Saved(id) = h.endpoints[&endpoint].credential else {
                    panic!("no credential set on the connection");
                };
                let c = &creds[&id];
                let CredentialSecret::Password { password } = &c.secret else {
                    panic!("not a password");
                };
                Ok((
                    c.name.clone(),
                    c.username.clone(),
                    password.expose().to_owned(),
                ))
            })
            .unwrap();
        assert_eq!(name, format!("{USER}@127.0.0.1"));
        assert_eq!((user.as_str(), pw.as_str()), (USER, PASSWORD));
        s.close();
    }

    #[test]
    fn open_graphical_refuses_other_protocols() {
        let (_d, core) = unlocked_test_core();
        let (_, ssh) = add_host(&core, 22, Protocol::Ssh, None);
        let err = core
            .clone()
            .open_graphical(ssh.to_string(), view())
            .err()
            .unwrap();
        assert_eq!(err.kind(), ErrorKind::Invalid);
        let (_, vnc) = add_host(&core, 5900, Protocol::Vnc, None);
        let err = core
            .clone()
            .open_ssh(vnc.to_string(), 80, 24)
            .err()
            .unwrap();
        assert_eq!(err.kind(), ErrorKind::Invalid);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn screen_sharing_end_to_end_with_a_saved_password_and_the_framebuffer() {
        let server = TestVncServer::start(TestVncConfig::default()).await;
        let (_d, core) = unlocked_test_core();
        let saved = Credential {
            id: Uuid::new_v4(),
            name: "mac".into(),
            username: "halo".into(),
            domain: None,
            secret: CredentialSecret::Password {
                password: SecretText::new("halo-test"),
            },
        };
        let (_, endpoint) = add_host(&core, server.port(), Protocol::ScreenSharing, Some(saved));
        let s = core
            .clone()
            .open_graphical(endpoint.to_string(), view())
            .unwrap();
        // The real open path gives a desktop tab the desktop's features.
        assert_eq!(s.capabilities(), GraphicalCapabilities::DESKTOP);

        let SessionEvent::InsecurePrompt {
            prompt_id, kind, ..
        } = next(&s).await
        else {
            panic!("expected the unencrypted prompt");
        };
        assert_eq!(kind, crate::session::InsecureKind::Unencrypted);
        s.answer_trust(prompt_id, true);
        assert_eq!(
            next(&s).await,
            SessionEvent::State {
                state: SessionState::Connected
            }
        );
        assert_eq!(
            next(&s).await,
            SessionEvent::DesktopResized {
                width: 320,
                height: 200
            }
        );
        let acked = core
            .with_repo(|repo, now| {
                repo.find_insecure_ack("127.0.0.1", server.port(), InsecureKind::Unencrypted, now)
                    .map_err(HaloError::from_repo)
            })
            .unwrap();
        assert_eq!(acked.unwrap().protocol, Protocol::ScreenSharing);

        // The first frame arrives through the C interface.
        let h = s.framebuffer_handle() as usize as *mut crate::fb::HaloFbHandle;
        let (_, _, want) = server.frame();
        let mut matched = false;
        for _ in 0..200 {
            let mut fb = HaloFb::default();
            let mut rects = [HaloRect::default(); 8];
            let mut n = 0;
            unsafe {
                assert!(halo_fb_lock(h, &mut fb, rects.as_mut_ptr(), 8, &mut n));
                let px = std::slice::from_raw_parts(fb.ptr, fb.len);
                let row = 7usize;
                let at = |x: usize| &px[row * fb.stride as usize + x * 4..][..3];
                matched =
                    fb.width == 320 && (0..320).all(|x| at(x) == &want[(row * 320 + x) * 4..][..3]);
                halo_fb_unlock(h);
            }
            if matched {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        unsafe { halo_fb_release(h) };
        assert!(matched, "row 7 of the test pattern");

        s.input(InputEvent::Key {
            usage: 0x04,
            down: true,
        });
        for _ in 0..200 {
            if !server.log().keys.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(server.log().keys, vec![(true, 0x61)]);
        s.close();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_typed_vnc_password_is_saved_as_a_credential() {
        let server = TestVncServer::start(TestVncConfig::default()).await;
        let (_d, core) = unlocked_test_core();
        let (host, endpoint) = add_host(&core, server.port(), Protocol::Vnc, None);
        core.with_repo(|repo, now| {
            repo.ack_insecure(
                "127.0.0.1",
                server.port(),
                Protocol::Vnc,
                InsecureKind::Unencrypted,
                now,
            )
            .map_err(HaloError::from_repo)
        })
        .unwrap();
        let s = core
            .clone()
            .open_graphical(endpoint.to_string(), view())
            .unwrap();
        let SessionEvent::CredentialPrompt {
            prompt_id, kind, ..
        } = next(&s).await
        else {
            panic!("expected a password prompt");
        };
        assert_eq!(
            kind,
            crate::session::CredentialPromptKind::PasswordOnly { max_len: Some(8) }
        );
        s.answer_credential(
            prompt_id,
            Some(CredentialAnswer {
                username: String::new(),
                secret: "halotest".into(),
                save: true,
            }),
        );
        assert_eq!(
            next(&s).await,
            SessionEvent::State {
                state: SessionState::Connected
            }
        );
        let (name, pw) = core
            .read(|tree, creds| {
                let h = tree.get(host).unwrap().as_host().unwrap();
                assert_eq!(h.credential, CredRef::Inherit);
                let CredRef::Saved(id) = h.endpoints[&endpoint].credential else {
                    panic!("no credential set on the connection");
                };
                let c = &creds[&id];
                let CredentialSecret::Password { password } = &c.secret else {
                    panic!("not a password");
                };
                Ok((c.name.clone(), password.expose().to_owned()))
            })
            .unwrap();
        assert_eq!(name, "Password for 127.0.0.1");
        assert_eq!(pw, "halotest");
        s.close();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn rdp_end_to_end_pins_the_certificate_and_plays_sound() {
        use halo_rdp_testserver::{TestRdpConfig, TestRdpServer, PASSWORD, USER};
        let server = TestRdpServer::start(TestRdpConfig::default()).await;
        let (_d, core) = unlocked_test_core();
        let saved = Credential {
            id: Uuid::new_v4(),
            name: "pc".into(),
            username: USER.into(),
            domain: None,
            secret: CredentialSecret::Password {
                password: SecretText::new(PASSWORD),
            },
        };
        let (_, endpoint) = add_host(&core, server.port(), Protocol::Rdp, Some(saved));
        let s = core
            .clone()
            .open_graphical(endpoint.to_string(), view())
            .unwrap();

        let SessionEvent::CertificatePrompt {
            prompt_id,
            kind,
            subject,
            ..
        } = next(&s).await
        else {
            panic!("expected the certificate prompt");
        };
        assert_eq!(kind, crate::session::CertificateKind::New);
        assert_eq!(subject, "CN=test-rdpd");
        s.answer_trust(prompt_id, true);
        assert_eq!(
            next(&s).await,
            SessionEvent::State {
                state: SessionState::Connected
            }
        );
        assert_eq!(
            next(&s).await,
            SessionEvent::DesktopResized {
                width: 640,
                height: 480
            }
        );
        let pin = core
            .with_repo(|repo, now| {
                repo.find_pinned_cert("127.0.0.1", server.port(), Protocol::Rdp, now)
                    .map_err(HaloError::from_repo)
            })
            .unwrap()
            .expect("the certificate is pinned");
        assert_eq!(pin.protocol, Protocol::Rdp);
        assert_eq!(pin.subject, "CN=test-rdpd");

        let chunk = tokio::time::timeout(Duration::from_secs(10), s.next_audio())
            .await
            .unwrap()
            .expect("sound plays here by default");
        assert_eq!((chunk.channels, chunk.sample_rate), (2, 44_100));

        s.request_size(800, 600, 150);
        loop {
            if let SessionEvent::DesktopResized { width, height } = next(&s).await {
                assert_eq!((width, height), (800, 600));
                break;
            }
        }
        assert_eq!(server.log().layouts, vec![(800, 600, Some(150))]);

        s.close();
        while tokio::time::timeout(Duration::from_secs(10), s.next_audio())
            .await
            .unwrap()
            .is_some()
        {}
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn vnc_has_no_sound() {
        let (_d, core) = unlocked_test_core();
        let (_, endpoint) = add_host(&core, 1, Protocol::Vnc, None);
        let s = core
            .clone()
            .open_graphical(endpoint.to_string(), view())
            .unwrap();
        assert_eq!(s.next_audio().await, None);
        s.close();
    }

    fn password(name: &str) -> Credential {
        Credential {
            id: Uuid::new_v4(),
            name: name.into(),
            username: "halo".into(),
            domain: None,
            secret: CredentialSecret::Password {
                password: SecretText::new(name),
            },
        }
    }

    /// The saved password `resolve_target` hands the session, if any.
    fn resolved_password(core: &HaloCore, host: Uuid, endpoint: Uuid) -> Option<String> {
        core.read(|tree, creds| {
            let (target, _) = resolve_target(tree, creds, host, endpoint)?;
            Ok(target.credential.map(|c| c.password.to_string()))
        })
        .unwrap()
    }

    /// Changes one endpoint of `host` and saves it.
    fn edit_endpoint(
        core: &HaloCore,
        host: Uuid,
        endpoint: Uuid,
        own: Option<Credential>,
        edit: impl FnOnce(&mut Endpoint) + Send + 'static,
    ) {
        core.write(move |repo, tree, creds, now| {
            let mut node = tree.get(host).unwrap().clone();
            let ep = node
                .as_host_mut()
                .unwrap()
                .endpoints
                .get_mut(&endpoint)
                .unwrap();
            if let Some(c) = own {
                repo.save_credential(&c, now).unwrap();
                ep.credential = CredRef::Saved(c.id);
                creds.insert(c.id, c);
            }
            edit(ep);
            repo.save_node(&node, now).unwrap();
            tree.upsert(node);
            Ok(((), ChangeSet::default()))
        })
        .unwrap()
    }

    #[test]
    fn type_2_passwords_come_only_from_the_connections_own_credential() {
        let (_d, core) = unlocked_test_core();
        // VNC: the host's (login) password is not used; the endpoint's is.
        let (host, vnc) = add_host(&core, 5900, Protocol::Vnc, Some(password("login")));
        assert_eq!(resolved_password(&core, host, vnc), None);
        edit_endpoint(&core, host, vnc, Some(password("own")), |_| {});
        assert_eq!(resolved_password(&core, host, vnc).as_deref(), Some("own"));

        // Screen Sharing as a Mac user still inherits the host's password...
        let (host, ss) = add_host(
            &core,
            5900,
            Protocol::ScreenSharing,
            Some(password("login")),
        );
        edit_endpoint(&core, host, ss, None, |ep| {
            let ProtocolSettings::ScreenSharing(s) = &mut ep.settings else {
                panic!("not screen sharing");
            };
            s.auth_mode = Inheritable::Value(ArdAuthMode::ArdUser);
        });
        assert_eq!(resolved_password(&core, host, ss).as_deref(), Some("login"));
        // ...but not in VNC-password mode.
        edit_endpoint(&core, host, ss, None, |ep| {
            let ProtocolSettings::ScreenSharing(s) = &mut ep.settings else {
                panic!("not screen sharing");
            };
            s.auth_mode = Inheritable::Value(ArdAuthMode::VncPassword);
        });
        assert_eq!(resolved_password(&core, host, ss), None);
        edit_endpoint(&core, host, ss, Some(password("own")), |_| {});
        assert_eq!(resolved_password(&core, host, ss).as_deref(), Some("own"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_typed_vnc_password_leaves_the_hosts_ssh_key_alone() {
        let server = TestVncServer::start(TestVncConfig::default()).await;
        let (_d, core) = unlocked_test_core();
        let key = Credential {
            id: Uuid::new_v4(),
            name: "key".into(),
            username: "me".into(),
            domain: None,
            secret: CredentialSecret::SshKey {
                private_key: SecretText::new("k"),
                passphrase: None,
            },
        };
        let key_id = key.id;
        let (host, endpoint) = add_host(&core, server.port(), Protocol::Vnc, Some(key));
        let env = GraphicalEnv {
            core: Arc::downgrade(&core),
            host,
            endpoint,
            protocol: Protocol::Vnc,
        };
        env.save_typed(&VncCredential {
            username: String::new(),
            password: Zeroizing::new("halotest".into()),
        })
        .unwrap();
        core.read(|tree, creds| {
            let h = tree.get(host).unwrap().as_host().unwrap();
            assert_eq!(h.credential, CredRef::Saved(key_id));
            let CredRef::Saved(id) = h.endpoints[&endpoint].credential else {
                panic!("endpoint has no credential");
            };
            assert_eq!(creds[&id].name, "Password for 127.0.0.1");
            assert!(is_password(creds.get(&id)));
            assert!(creds.contains_key(&key_id));
            Ok(())
        })
        .unwrap();
    }
}
