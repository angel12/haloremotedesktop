//! The RemoteApp channel (`rail`, [MS-RDPERP] 2.2.2): the handshake, the
//! client's settings, and launching a program. What the server sends back is
//! reported as [`RailEvent`]s; the windows themselves arrive as windowing
//! orders on the graphics stream, not on this channel.
//!
//! [MS-RDPERP]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdperp/

use halo_bounded_queue::Sender;
use ironrdp_pdu::gcc::{ChannelName, ChannelOptions};
use ironrdp_pdu::PduResult;
use ironrdp_svc::{SvcClientProcessor, SvcMessage, SvcProcessor};

/// What to launch once the channel is up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteApp {
    /// A path or published alias such as `||Notepad`.
    pub program: String,
    pub arguments: String,
    pub working_dir: String,
}

/// Something the server said on the RemoteApp channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RailEvent {
    /// Server Handshake (or Handshake Ex, with its flags).
    Handshake {
        build: u32,
        flags: Option<u32>,
    },
    /// The result of launching a program.
    ExecResult {
        result: ExecResult,
        /// The Windows error code behind a failure.
        raw: u32,
        program: String,
    },
    /// A server system parameter (`SPI_*`) changed.
    SystemParam {
        param: u32,
    },
    /// The window's limits for maximizing and resizing.
    MinMaxInfo {
        window_id: u32,
        max_width: i16,
        max_height: i16,
        max_x: i16,
        max_y: i16,
        min_track_width: i16,
        min_track_height: i16,
        max_track_width: i16,
        max_track_height: i16,
    },
    /// The server started or finished moving or resizing a window.
    LocalMoveSize {
        window_id: u32,
        start: bool,
        kind: u16,
        x: i16,
        y: i16,
    },
    /// The server's Z order now matches; this window is on top.
    ZOrderSync {
        window_id: u32,
    },
    Cloak {
        window_id: u32,
        cloaked: bool,
    },
    /// Any other order, by type.
    Other {
        order_type: u16,
        length: usize,
    },
}

/// Something the client asks of a RemoteApp window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RailCommand {
    /// The local window gained (`true`) or lost focus (Client Activate PDU).
    Activate { window_id: u32, active: bool },
    /// A window-menu command (Client System Command PDU).
    System {
        window_id: u32,
        command: SystemCommand,
    },
}

/// The `SC_*` commands a client may send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemCommand {
    Close,
    Minimize,
    Maximize,
    Restore,
}

impl SystemCommand {
    fn wire(self) -> u16 {
        match self {
            Self::Minimize => 0xF020,
            Self::Maximize => 0xF030,
            Self::Close => 0xF060,
            Self::Restore => 0xF120,
        }
    }
}

/// `ExecResult` of the Server Execute Result PDU (2.2.2.8.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecResult {
    Success,
    HookNotLoaded,
    DecodeFailed,
    NotInAllowList,
    FileNotFound,
    Failed,
    SessionLocked,
    Other(u16),
}

impl From<u16> for ExecResult {
    fn from(value: u16) -> Self {
        match value {
            0 => Self::Success,
            1 => Self::HookNotLoaded,
            2 => Self::DecodeFailed,
            3 => Self::NotInAllowList,
            5 => Self::FileNotFound,
            6 => Self::Failed,
            7 => Self::SessionLocked,
            v => Self::Other(v),
        }
    }
}

mod order {
    pub const EXEC: u16 = 0x0001;
    pub const ACTIVATE: u16 = 0x0002;
    pub const SYSCOMMAND: u16 = 0x0004;
    pub const SYSPARAM: u16 = 0x0003;
    pub const HANDSHAKE: u16 = 0x0005;
    pub const LOCALMOVESIZE: u16 = 0x0009;
    pub const MINMAXINFO: u16 = 0x000A;
    pub const CLIENTSTATUS: u16 = 0x000B;
    pub const HANDSHAKE_EX: u16 = 0x0013;
    pub const ZORDER_SYNC: u16 = 0x0014;
    pub const CLOAK: u16 = 0x0015;
    pub const EXEC_RESULT: u16 = 0x0080;
}

/// The build number this client reports, as FreeRDP does (Windows 7's).
const CLIENT_BUILD: u32 = 0x1DB0;
// Not STATUS_ALLOW_LOCAL_MOVE_SIZE (0x1): the server moves and resizes
// windows itself, and the client follows the windowing orders.
const STATUS_ZORDER_SYNC: u32 = 0x0004;
const EXEC_FLAG_EXPAND_ARGUMENTS: u16 = 0x0008;
/// `ExeOrFile`, `WorkingDir` and `Arguments` are at most this many bytes.
const MAX_EXEC_FIELD: usize = 520;
const MAX_ARGUMENTS: usize = 16_000;

const SPI_SETMOUSEBUTTONSWAP: u32 = 0x0021;
const SPI_SETDRAGFULLWINDOWS: u32 = 0x0025;
const SPI_SETWORKAREA: u32 = 0x002F;
const SPI_SETKEYBOARDPREF: u32 = 0x0045;
const SPI_SETKEYBOARDCUES: u32 = 0x100B;
const RAIL_SPI_DISPLAYCHANGE: u32 = 0xF001;

/// The `rail` static channel's client side.
#[derive(Debug)]
pub struct RailClient {
    /// The encoded Client Execute PDU.
    exec: Vec<u8>,
    /// The desktop the server lays windows out on.
    width: u16,
    height: u16,
    events: Sender<RailEvent>,
    launched: bool,
}

ironrdp_core::impl_as_any!(RailClient);

impl RailClient {
    pub const CHANNEL_NAME: ChannelName = ChannelName::from_static(b"rail\0\0\0\0");

    /// Fails when the program, working directory or arguments are empty or
    /// too long to launch.
    pub fn new(
        app: &RemoteApp,
        width: u16,
        height: u16,
        events: Sender<RailEvent>,
    ) -> Result<Self, String> {
        Ok(Self {
            exec: exec(app)?,
            width,
            height,
            events,
            launched: false,
        })
    }

    /// The client's answer to the server's handshake: its own handshake,
    /// status, settings and, once, the program to launch.
    fn startup(&mut self) -> Vec<SvcMessage> {
        let mut pdus = vec![
            pdu(order::HANDSHAKE, &CLIENT_BUILD.to_le_bytes()),
            pdu(order::CLIENTSTATUS, &STATUS_ZORDER_SYNC.to_le_bytes()),
        ];
        let desktop = rect16(0, 0, self.width, self.height);
        pdus.push(sysparam(SPI_SETMOUSEBUTTONSWAP, &[0]));
        pdus.push(sysparam(SPI_SETKEYBOARDPREF, &[0]));
        pdus.push(sysparam(SPI_SETDRAGFULLWINDOWS, &[1]));
        pdus.push(sysparam(SPI_SETKEYBOARDCUES, &[0]));
        pdus.push(sysparam(SPI_SETWORKAREA, &desktop));
        pdus.push(sysparam(RAIL_SPI_DISPLAYCHANGE, &desktop));
        if !self.launched {
            pdus.push(self.exec.clone());
            self.launched = true;
        }
        pdus.into_iter().map(SvcMessage::from).collect()
    }
}

impl RailClient {
    /// The PDU for `command`, once the channel is up; nothing before the
    /// server's handshake.
    pub fn command(&self, command: RailCommand) -> Vec<SvcMessage> {
        if !self.launched {
            return Vec::new();
        }
        vec![SvcMessage::from(encode_command(command))]
    }
}

fn encode_command(command: RailCommand) -> Vec<u8> {
    match command {
        RailCommand::Activate { window_id, active } => {
            let mut b = window_id.to_le_bytes().to_vec();
            b.push(u8::from(active));
            pdu(order::ACTIVATE, &b)
        }
        RailCommand::System { window_id, command } => {
            let mut b = window_id.to_le_bytes().to_vec();
            b.extend_from_slice(&command.wire().to_le_bytes());
            pdu(order::SYSCOMMAND, &b)
        }
    }
}

impl SvcProcessor for RailClient {
    fn channel_name(&self) -> ChannelName {
        Self::CHANNEL_NAME
    }

    fn channel_options(&self) -> ChannelOptions {
        ChannelOptions::INITIALIZED
            | ChannelOptions::ENCRYPT_RDP
            | ChannelOptions::COMPRESS_RDP
            | ChannelOptions::SHOW_PROTOCOL
    }

    fn process(&mut self, payload: &[u8]) -> PduResult<Vec<SvcMessage>> {
        let Some(event) = decode(payload) else {
            return Ok(Vec::new());
        };
        let reply = matches!(event, RailEvent::Handshake { .. });
        let _ = self.events.send(event);
        Ok(if reply { self.startup() } else { Vec::new() })
    }
}

impl SvcClientProcessor for RailClient {}

/// A RAIL PDU: `orderType`, `orderLength` (header included), then the body.
fn pdu(order_type: u16, body: &[u8]) -> Vec<u8> {
    let length = u16::try_from(4 + body.len()).unwrap_or(u16::MAX);
    let mut out = Vec::with_capacity(usize::from(length));
    out.extend_from_slice(&order_type.to_le_bytes());
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn sysparam(param: u32, body: &[u8]) -> Vec<u8> {
    let mut b = param.to_le_bytes().to_vec();
    b.extend_from_slice(body);
    pdu(order::SYSPARAM, &b)
}

/// `TS_RECTANGLE_16`: left, top, right, bottom (exclusive).
fn rect16(left: u16, top: u16, right: u16, bottom: u16) -> [u8; 8] {
    let mut r = [0; 8];
    r[0..2].copy_from_slice(&left.to_le_bytes());
    r[2..4].copy_from_slice(&top.to_le_bytes());
    r[4..6].copy_from_slice(&right.to_le_bytes());
    r[6..8].copy_from_slice(&bottom.to_le_bytes());
    r
}

fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// Client Execute PDU (2.2.2.3.1).
fn exec(app: &RemoteApp) -> Result<Vec<u8>, String> {
    let program = utf16(&app.program);
    let dir = utf16(&app.working_dir);
    let args = utf16(&app.arguments);
    if program.is_empty() || program.len() > MAX_EXEC_FIELD {
        return Err("the program name is empty or too long".into());
    }
    if dir.len() > MAX_EXEC_FIELD || args.len() > MAX_ARGUMENTS {
        return Err("the working directory or arguments are too long".into());
    }
    let len = |v: &Vec<u8>| u16::try_from(v.len()).unwrap_or(u16::MAX);
    let mut body = Vec::new();
    body.extend_from_slice(&EXEC_FLAG_EXPAND_ARGUMENTS.to_le_bytes());
    body.extend_from_slice(&len(&program).to_le_bytes());
    body.extend_from_slice(&len(&dir).to_le_bytes());
    body.extend_from_slice(&len(&args).to_le_bytes());
    body.extend_from_slice(&program);
    body.extend_from_slice(&dir);
    body.extend_from_slice(&args);
    Ok(pdu(order::EXEC, &body))
}

/// Little-endian reads over a PDU body; `None` once it runs out.
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|b| b[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.take().map(u16::from_le_bytes)
    }
    fn i16(&mut self) -> Option<i16> {
        self.take().map(i16::from_le_bytes)
    }
    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }
    fn utf16(&mut self, bytes: usize) -> Option<String> {
        if bytes > self.0.len() || !bytes.is_multiple_of(2) {
            return None;
        }
        let (s, rest) = self.0.split_at(bytes);
        self.0 = rest;
        let units: Vec<u16> = s
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        Some(String::from_utf16_lossy(&units))
    }
}

/// Decodes one server PDU; `None` when it's malformed.
pub(crate) fn decode(payload: &[u8]) -> Option<RailEvent> {
    let mut r = Reader(payload);
    let order_type = r.u16()?;
    let length = usize::from(r.u16()?);
    if length < 4 || length > payload.len() {
        return None;
    }
    let mut r = Reader(&payload[4..length]);
    Some(match order_type {
        order::HANDSHAKE => RailEvent::Handshake {
            build: r.u32()?,
            flags: None,
        },
        order::HANDSHAKE_EX => RailEvent::Handshake {
            build: r.u32()?,
            flags: Some(r.u32()?),
        },
        order::EXEC_RESULT => {
            let _flags = r.u16()?;
            let result = ExecResult::from(r.u16()?);
            let raw = r.u32()?;
            let _padding = r.u16()?;
            let program_len = usize::from(r.u16()?);
            RailEvent::ExecResult {
                result,
                raw,
                program: r.utf16(program_len)?,
            }
        }
        order::SYSPARAM => RailEvent::SystemParam { param: r.u32()? },
        order::MINMAXINFO => RailEvent::MinMaxInfo {
            window_id: r.u32()?,
            max_width: r.i16()?,
            max_height: r.i16()?,
            max_x: r.i16()?,
            max_y: r.i16()?,
            min_track_width: r.i16()?,
            min_track_height: r.i16()?,
            max_track_width: r.i16()?,
            max_track_height: r.i16()?,
        },
        order::LOCALMOVESIZE => RailEvent::LocalMoveSize {
            window_id: r.u32()?,
            start: r.u16()? != 0,
            kind: r.u16()?,
            x: r.i16()?,
            y: r.i16()?,
        },
        order::ZORDER_SYNC => RailEvent::ZOrderSync {
            window_id: r.u32()?,
        },
        order::CLOAK => RailEvent::Cloak {
            window_id: r.u32()?,
            cloaked: r.u8()? != 0,
        },
        order_type => RailEvent::Other { order_type, length },
    })
}

/// What a [`RailEvent`] costs in the event queue.
pub(crate) fn cost(event: &RailEvent) -> usize {
    match event {
        RailEvent::ExecResult { program, .. } => program.capacity(),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client() -> (RailClient, halo_bounded_queue::Receiver<RailEvent>) {
        let (tx, rx) = halo_bounded_queue::channel(cost);
        let app = RemoteApp {
            program: "||Notepad".into(),
            arguments: String::new(),
            working_dir: String::new(),
        };
        (RailClient::new(&app, 1920, 1080, tx).unwrap(), rx)
    }

    fn encoded(messages: Vec<SvcMessage>) -> Vec<Vec<u8>> {
        messages
            .iter()
            .map(|m| m.encode_unframed_pdu().unwrap())
            .collect()
    }

    #[test]
    fn answers_the_handshake_and_launches_once() {
        let (mut rail, mut rx) = client();
        let handshake = pdu(order::HANDSHAKE, &0x4A61u32.to_le_bytes());
        let out = encoded(rail.process(&handshake).unwrap());
        assert_eq!(
            rx.try_recv().unwrap(),
            RailEvent::Handshake {
                build: 0x4A61,
                flags: None
            }
        );
        let types: Vec<u16> = out
            .iter()
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        assert_eq!(
            types,
            [
                order::HANDSHAKE,
                order::CLIENTSTATUS,
                order::SYSPARAM,
                order::SYSPARAM,
                order::SYSPARAM,
                order::SYSPARAM,
                order::SYSPARAM,
                order::SYSPARAM,
                order::EXEC
            ]
        );
        for p in &out {
            assert_eq!(usize::from(u16::from_le_bytes([p[2], p[3]])), p.len());
        }
        // A second handshake (after a reconnect) doesn't launch again.
        let again = encoded(rail.process(&handshake).unwrap());
        assert!(again
            .iter()
            .all(|p| u16::from_le_bytes([p[0], p[1]]) != order::EXEC));
    }

    #[test]
    fn commands_wait_for_the_handshake() {
        let (mut rail, _rx) = client();
        let close = RailCommand::System {
            window_id: 0x200b2,
            command: SystemCommand::Close,
        };
        assert!(rail.command(close).is_empty());
        rail.process(&pdu(order::HANDSHAKE, &1u32.to_le_bytes()))
            .unwrap();
        assert_eq!(
            encoded(rail.command(close)),
            [vec![
                0x04, 0x00, 10, 0x00, 0xb2, 0x00, 0x02, 0x00, 0x60, 0xF0
            ]]
        );
        assert_eq!(
            encoded(rail.command(RailCommand::Activate {
                window_id: 7,
                active: true
            })),
            [vec![0x02, 0x00, 9, 0x00, 7, 0, 0, 0, 1]]
        );
    }

    #[test]
    fn handshake_ex_is_answered_too() {
        let (mut rail, _rx) = client();
        let mut body = 0x4A61u32.to_le_bytes().to_vec();
        body.extend_from_slice(&1u32.to_le_bytes());
        assert!(!rail
            .process(&pdu(order::HANDSHAKE_EX, &body))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn exec_lays_out_lengths_then_utf16() {
        let p = exec(&RemoteApp {
            program: "||Ab".into(),
            arguments: "x".into(),
            working_dir: String::new(),
        })
        .unwrap();
        assert_eq!(
            p,
            [
                0x01, 0x00, 22, 0x00, // order, length
                0x08, 0x00, // flags
                8, 0, 0, 0, 2, 0, // lengths
                b'|', 0, b'|', 0, b'A', 0, b'b', 0, b'x', 0,
            ]
        );
    }

    #[test]
    fn exec_refuses_empty_or_long_programs() {
        let mut app = RemoteApp {
            program: String::new(),
            arguments: String::new(),
            working_dir: String::new(),
        };
        assert!(exec(&app).is_err());
        app.program = "x".repeat(261);
        assert!(exec(&app).is_err());
    }

    #[test]
    fn decodes_exec_result() {
        let mut body = Vec::new();
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(&3u16.to_le_bytes());
        body.extend_from_slice(&5u32.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(&4u16.to_le_bytes());
        body.extend_from_slice(&utf16("||"));
        assert_eq!(
            decode(&pdu(order::EXEC_RESULT, &body)),
            Some(RailEvent::ExecResult {
                result: ExecResult::NotInAllowList,
                raw: 5,
                program: "||".into()
            })
        );
    }

    #[test]
    fn decodes_window_orders_and_unknowns() {
        let mut body = 7u32.to_le_bytes().to_vec();
        body.extend_from_slice(&1u16.to_le_bytes());
        body.extend_from_slice(&9u16.to_le_bytes());
        body.extend_from_slice(&(-5i16).to_le_bytes());
        body.extend_from_slice(&6i16.to_le_bytes());
        assert_eq!(
            decode(&pdu(order::LOCALMOVESIZE, &body)),
            Some(RailEvent::LocalMoveSize {
                window_id: 7,
                start: true,
                kind: 9,
                x: -5,
                y: 6
            })
        );
        assert_eq!(
            decode(&pdu(0x0019, &[0; 4])),
            Some(RailEvent::Other {
                order_type: 0x0019,
                length: 8
            })
        );
    }

    #[test]
    fn malformed_pdus_are_ignored() {
        assert_eq!(decode(&[]), None);
        assert_eq!(decode(&[5, 0, 200, 0, 0, 0, 0, 0]), None);
        assert_eq!(decode(&pdu(order::HANDSHAKE, &[1, 2])), None);
        assert_eq!(decode(&pdu(order::EXEC_RESULT, &[0; 11])), None);
    }
}
