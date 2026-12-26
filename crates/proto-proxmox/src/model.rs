//! What Proxmox's API says about guests, power tasks and console tickets, and
//! the parsers for its `{"data": …}` replies.
//!
//! Proxmox is loose about types: numbers can arrive as JSON numbers or strings
//! and flags as `0`/`1`, so the parsers accept both. Parse errors never quote the
//! reply, because a console reply holds a ticket and a password.

use std::fmt;

use serde::Deserialize;
use zeroize::Zeroizing;

use crate::ProxmoxError;

/// Longest console ticket Proxmox's `vncwebsocket` accepts.
const MAX_TICKET: usize = 512;

/// The kind of guest: a virtual machine or a container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Qemu,
    Lxc,
}

impl Kind {
    /// The path segment Proxmox uses for this kind.
    pub fn path_segment(self) -> &'static str {
        match self {
            Kind::Qemu => "qemu",
            Kind::Lxc => "lxc",
        }
    }

    fn from_type(s: &str) -> Option<Kind> {
        match s {
            "qemu" => Some(Kind::Qemu),
            "lxc" => Some(Kind::Lxc),
            _ => None,
        }
    }
}

/// Where a guest lives: its node, id and kind.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GuestRef {
    pub node: String,
    pub vmid: u32,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuestState {
    Running,
    Stopped,
    Paused,
    /// Any other state Proxmox reports (for example `suspended`).
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestStatus {
    pub state: GuestState,
    pub name: Option<String>,
    pub uptime_secs: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    Start,
    Reboot,
    Shutdown,
    Reset,
    Stop,
}

impl PowerAction {
    /// The last path segment of `…/status/{action}`.
    pub fn path(self) -> &'static str {
        match self {
            PowerAction::Start => "start",
            PowerAction::Reboot => "reboot",
            PowerAction::Shutdown => "shutdown",
            PowerAction::Reset => "reset",
            PowerAction::Stop => "stop",
        }
    }

    /// Containers have no `reset`.
    pub fn allowed_for(self, kind: Kind) -> bool {
        !(self == PowerAction::Reset && kind == Kind::Lxc)
    }
}

/// A Proxmox task, as `tasks/{upid}/status` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskState {
    Running,
    /// Finished; `ok` when it ended `OK` (or `WARNINGS…`), `exit_status` being
    /// Proxmox's text either way.
    Stopped {
        ok: bool,
        exit_status: String,
    },
}

/// A console ticket from `vncproxy`: the port the guest's VNC listens on, the
/// ticket for the WebSocket request, and the one-time VNC password.
pub struct VncProxy {
    pub port: u16,
    pub ticket: Zeroizing<String>,
    pub password: Zeroizing<String>,
}

impl fmt::Debug for VncProxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VncProxy")
            .field("port", &self.port)
            .field("ticket", &"<hidden>")
            .field("password", &"<hidden>")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestSummary {
    pub node: String,
    pub vmid: u32,
    pub kind: Kind,
    pub name: Option<String>,
    pub state: GuestState,
}

/// A JSON value Proxmox may send as a number, a string, or a flag.
#[derive(Deserialize)]
#[serde(untagged)]
enum Lenient {
    Int(i64),
    Float(f64),
    Text(String),
    Bool(bool),
}

impl Lenient {
    // Keep identifiers out of the lossy conversion used for uptime.
    fn integer(&self) -> Option<u32> {
        match self {
            Self::Int(n) => u32::try_from(*n).ok(),
            Self::Text(s) => s.trim().parse().ok(),
            _ => None,
        }
    }

    fn uptime_secs(&self) -> Option<u64> {
        match self {
            Lenient::Int(n) => u64::try_from(*n).ok(),
            Lenient::Float(f) if *f >= 0.0 && *f <= u64::MAX as f64 => Some(*f as u64),
            Lenient::Text(s) => s.trim().parse::<u64>().ok().or_else(|| {
                s.trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|f| *f >= 0.0)
                    .map(|f| f as u64)
            }),
            _ => None,
        }
    }

    /// `1`, `"1"`, `true` and `"true"` are set; everything else is not.
    fn as_flag(&self) -> bool {
        match self {
            Lenient::Bool(b) => *b,
            Lenient::Int(n) => *n != 0,
            Lenient::Float(f) => *f != 0.0,
            Lenient::Text(s) => matches!(s.trim(), "1" | "true"),
        }
    }
}

#[derive(Deserialize)]
struct Envelope<T> {
    data: T,
}

fn bad_reply(what: &str) -> ProxmoxError {
    ProxmoxError::Protocol(format!("unexpected reply to {what}"))
}

fn envelope<T: serde::de::DeserializeOwned>(body: &[u8], what: &str) -> Result<T, ProxmoxError> {
    serde_json::from_slice::<Envelope<T>>(body)
        .map(|e| e.data)
        .map_err(|_| bad_reply(what))
}

fn state_of(status: &str) -> GuestState {
    match status {
        "running" => GuestState::Running,
        "stopped" => GuestState::Stopped,
        "paused" => GuestState::Paused,
        other => GuestState::Other(other.to_string()),
    }
}

#[derive(Deserialize)]
struct RawStatus {
    status: String,
    qmpstatus: Option<String>,
    name: Option<String>,
    uptime: Option<Lenient>,
}

/// `GET …/status/current`. A paused VM reports `status: running` with
/// `qmpstatus: paused`; that is `Paused` here.
pub fn parse_status(body: &[u8]) -> Result<GuestStatus, ProxmoxError> {
    let raw: RawStatus = envelope(body, "the guest status request")?;
    let state = match (raw.status.as_str(), raw.qmpstatus.as_deref()) {
        ("running", Some("paused")) => GuestState::Paused,
        (status, _) => state_of(status),
    };
    Ok(GuestStatus {
        state,
        name: raw.name.filter(|n| !n.is_empty()),
        uptime_secs: raw.uptime.and_then(|u| u.uptime_secs()).unwrap_or(0),
    })
}

/// A power action's reply: the UPID of the task Proxmox started.
pub fn parse_upid(body: &[u8]) -> Result<String, ProxmoxError> {
    let upid: String = envelope(body, "the power request")?;
    if upid.starts_with("UPID:") {
        Ok(upid)
    } else {
        Err(bad_reply("the power request"))
    }
}

#[derive(Deserialize)]
struct RawTask {
    status: String,
    exitstatus: Option<String>,
}

/// `GET …/tasks/{upid}/status`.
pub fn parse_task(body: &[u8]) -> Result<TaskState, ProxmoxError> {
    let raw: RawTask = envelope(body, "the task status request")?;
    match raw.status.as_str() {
        "running" => Ok(TaskState::Running),
        "stopped" => {
            let exit_status = raw.exitstatus.unwrap_or_default();
            let ok = exit_status == "OK" || exit_status.starts_with("WARNINGS");
            Ok(TaskState::Stopped { ok, exit_status })
        }
        _ => Err(bad_reply("the task status request")),
    }
}

#[derive(Deserialize)]
struct RawVncProxy {
    port: Option<Lenient>,
    ticket: Option<Zeroizing<String>>,
    password: Option<Zeroizing<String>>,
}

/// `POST …/vncproxy`. No `password` means a Proxmox too old to hand out the
/// VNC password (`TooOld`); a port outside 5900-5999 or a ticket over 512
/// characters is something `vncwebsocket` would refuse (`Protocol`).
pub fn parse_vncproxy(body: &[u8]) -> Result<VncProxy, ProxmoxError> {
    const WHAT: &str = "the console request";
    let raw: RawVncProxy = envelope(body, WHAT)?;
    let password = raw
        .password
        .filter(|p| !p.is_empty())
        .ok_or(ProxmoxError::TooOld)?;
    let ticket = raw
        .ticket
        .filter(|t| !t.is_empty())
        .ok_or_else(|| bad_reply(WHAT))?;
    let port = raw
        .port
        .and_then(|p| p.integer())
        .filter(|p| (5900..=5999).contains(p))
        .ok_or_else(|| ProxmoxError::Protocol("the console port is out of range".into()))?;
    if ticket.len() > MAX_TICKET {
        return Err(ProxmoxError::Protocol(
            "the console ticket is too long".into(),
        ));
    }
    Ok(VncProxy {
        port: port as u16,
        ticket,
        password,
    })
}

#[derive(Deserialize)]
struct RawResource {
    #[serde(rename = "type")]
    kind: Option<String>,
    node: Option<String>,
    vmid: Option<Lenient>,
    name: Option<String>,
    status: Option<String>,
    template: Option<Lenient>,
}

/// `GET /cluster/resources?type=vm`: the VMs and containers, templates left
/// out. Entries of other types, or without a node or id, are skipped.
pub fn parse_resources(body: &[u8]) -> Result<Vec<GuestSummary>, ProxmoxError> {
    let raw: Vec<RawResource> = envelope(body, "the guest list request")?;
    Ok(raw
        .into_iter()
        .filter_map(|r| {
            let kind = Kind::from_type(r.kind.as_deref()?)?;
            if r.template.is_some_and(|t| t.as_flag()) {
                return None;
            }
            Some(GuestSummary {
                node: r.node.filter(|n| !n.is_empty())?,
                vmid: r.vmid?.integer()?,
                kind,
                name: r.name.filter(|n| !n.is_empty()),
                state: state_of(r.status.as_deref().unwrap_or("unknown")),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_have_path_segments() {
        assert_eq!(Kind::Qemu.path_segment(), "qemu");
        assert_eq!(Kind::Lxc.path_segment(), "lxc");
    }

    #[test]
    fn power_actions_have_paths_and_reset_is_not_for_containers() {
        let paths: Vec<_> = [
            PowerAction::Start,
            PowerAction::Reboot,
            PowerAction::Shutdown,
            PowerAction::Reset,
            PowerAction::Stop,
        ]
        .map(PowerAction::path)
        .to_vec();
        assert_eq!(paths, ["start", "reboot", "shutdown", "reset", "stop"]);
        for action in [
            PowerAction::Start,
            PowerAction::Reboot,
            PowerAction::Shutdown,
            PowerAction::Stop,
        ] {
            assert!(action.allowed_for(Kind::Lxc));
            assert!(action.allowed_for(Kind::Qemu));
        }
        assert!(PowerAction::Reset.allowed_for(Kind::Qemu));
        assert!(!PowerAction::Reset.allowed_for(Kind::Lxc));
    }

    const VM_RUNNING: &str = r#"{"data":{"vmid":100,"name":"web-01","status":"running","qmpstatus":"running","uptime":86412,"cpus":2,"cpu":0.0113,"mem":1073741824,"maxmem":2147483648,"disk":0,"maxdisk":34359738368,"netin":1234567,"netout":7654321,"diskread":0,"diskwrite":0,"pid":4242,"running-machine":"pc-i440fx-9.0+pve0","running-qemu":"9.0.2","ha":{"managed":0},"agent":1,"tags":"prod"}}"#;

    #[test]
    fn a_running_vm() {
        assert_eq!(
            parse_status(VM_RUNNING.as_bytes()).unwrap(),
            GuestStatus {
                state: GuestState::Running,
                name: Some("web-01".into()),
                uptime_secs: 86412,
            }
        );
    }

    #[test]
    fn a_stopped_vm() {
        let body = r#"{"data":{"vmid":101,"name":"db-01","status":"stopped","qmpstatus":"stopped","uptime":0,"cpus":4,"mem":0,"maxmem":4294967296,"disk":0,"maxdisk":53687091200,"netin":0,"netout":0,"ha":{"managed":0},"lock":"backup"}}"#;
        let status = parse_status(body.as_bytes()).unwrap();
        assert_eq!(status.state, GuestState::Stopped);
        assert_eq!(status.uptime_secs, 0);
    }

    #[test]
    fn a_paused_vm_reports_running_with_a_paused_qmp_status() {
        let body = r#"{"data":{"vmid":100,"name":"web-01","status":"running","qmpstatus":"paused","uptime":90}}"#;
        assert_eq!(
            parse_status(body.as_bytes()).unwrap().state,
            GuestState::Paused
        );
    }

    #[test]
    fn a_running_container() {
        let body = r#"{"data":{"vmid":"200","name":"dns","status":"running","uptime":3600.5,"cpus":1,"maxmem":536870912,"maxswap":536870912,"swap":0,"type":"lxc","ha":{"managed":0}}}"#;
        assert_eq!(
            parse_status(body.as_bytes()).unwrap(),
            GuestStatus {
                state: GuestState::Running,
                name: Some("dns".into()),
                uptime_secs: 3600,
            }
        );
    }

    #[test]
    fn uptime_can_be_a_string_or_missing_and_other_states_are_kept() {
        let body = r#"{"data":{"status":"suspended","uptime":"77"}}"#;
        let status = parse_status(body.as_bytes()).unwrap();
        assert_eq!(status.state, GuestState::Other("suspended".into()));
        assert_eq!(status.uptime_secs, 77);
        assert_eq!(status.name, None);
        let body = r#"{"data":{"status":"stopped","name":""}}"#;
        let status = parse_status(body.as_bytes()).unwrap();
        assert_eq!((status.uptime_secs, status.name), (0, None));
    }

    #[test]
    fn a_status_without_a_state_is_a_protocol_error() {
        for body in [r#"{"data":{"name":"x"}}"#, r#"{"data":null}"#, "not json"] {
            assert!(
                matches!(
                    parse_status(body.as_bytes()),
                    Err(ProxmoxError::Protocol(_))
                ),
                "{body}"
            );
        }
    }

    #[test]
    fn a_upid() {
        let body = r#"{"data":"UPID:pve1:000A1B2C:0123ABCD:6543210F:qmstart:100:halo@pve!test:"}"#;
        assert_eq!(
            parse_upid(body.as_bytes()).unwrap(),
            "UPID:pve1:000A1B2C:0123ABCD:6543210F:qmstart:100:halo@pve!test:"
        );
        for body in [r#"{"data":"OK"}"#, r#"{"data":null}"#, r#"{"data":{}}"#] {
            assert!(
                matches!(parse_upid(body.as_bytes()), Err(ProxmoxError::Protocol(_))),
                "{body}"
            );
        }
    }

    #[test]
    fn a_running_task() {
        let body = r#"{"data":{"status":"running","node":"pve1","pid":4711,"pstart":123456,"starttime":1762180000,"type":"qmstart","upid":"UPID:pve1:000A1B2C:0123ABCD:6543210F:qmstart:100:halo@pve!test:","user":"halo@pve!test","id":"100"}}"#;
        assert_eq!(parse_task(body.as_bytes()).unwrap(), TaskState::Running);
    }

    #[test]
    fn finished_tasks_are_ok_or_not() {
        let task = |exit: &str| {
            format!(
                r#"{{"data":{{"status":"stopped","exitstatus":"{exit}","type":"qmstart","node":"pve1"}}}}"#
            )
        };
        assert_eq!(
            parse_task(task("OK").as_bytes()).unwrap(),
            TaskState::Stopped {
                ok: true,
                exit_status: "OK".into()
            }
        );
        assert_eq!(
            parse_task(task("WARNINGS: 1").as_bytes()).unwrap(),
            TaskState::Stopped {
                ok: true,
                exit_status: "WARNINGS: 1".into()
            }
        );
        assert_eq!(
            parse_task(task("start failed: QEMU exited with code 1").as_bytes()).unwrap(),
            TaskState::Stopped {
                ok: false,
                exit_status: "start failed: QEMU exited with code 1".into()
            }
        );
        // A stopped task with no exit status isn't known to have worked.
        assert_eq!(
            parse_task(br#"{"data":{"status":"stopped"}}"#).unwrap(),
            TaskState::Stopped {
                ok: false,
                exit_status: String::new()
            }
        );
        assert!(parse_task(br#"{"data":{"status":"weird"}}"#).is_err());
    }

    #[test]
    fn fractional_vmids_are_skipped_without_losing_integer_strings() {
        let body = br#"{"data":[
            {"type":"qemu","node":"pve","vmid":100.9},
            {"type":"qemu","node":"pve","vmid":"101.5"},
            {"type":"qemu","node":"pve","vmid":"102"}
        ]}"#;
        let guests = parse_resources(body).unwrap();
        assert_eq!(guests.len(), 1);
        assert_eq!(guests[0].vmid, 102);
    }

    const PROXY: &str = r#"{"data":{"user":"halo@pve!test","ticket":"PVEVNC:6543210F::dGlja2V0c2lnbmF0dXJl","password":"aB3$kLm9","cert":"-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n","port":5900,"upid":"UPID:pve1:000A1B2C:0123ABCD:6543210F:vncproxy:100:halo@pve!test:"}}"#;

    #[test]
    fn a_console_ticket() {
        let proxy = parse_vncproxy(PROXY.as_bytes()).unwrap();
        assert_eq!(proxy.port, 5900);
        assert_eq!(
            proxy.ticket.as_str(),
            "PVEVNC:6543210F::dGlja2V0c2lnbmF0dXJl"
        );
        assert_eq!(proxy.password.as_str(), "aB3$kLm9");
    }

    #[test]
    fn a_console_port_can_be_a_string() {
        let body = PROXY.replace(r#""port":5900"#, r#""port":"5917""#);
        assert_eq!(parse_vncproxy(body.as_bytes()).unwrap().port, 5917);
    }

    #[test]
    fn a_console_without_a_password_is_too_old() {
        // What a container or VM on a release before the generated password returns.
        let body = r#"{"data":{"user":"halo@pve!test","ticket":"PVEVNC:6543210F::c2ln","cert":"-----BEGIN CERTIFICATE-----\n-----END CERTIFICATE-----\n","port":5901,"upid":"UPID:pve1:0000:0000:6543210F:vncproxy:200:halo@pve!test:"}}"#;
        assert_eq!(
            parse_vncproxy(body.as_bytes()).unwrap_err(),
            ProxmoxError::TooOld
        );
        let body = PROXY.replace(r#""password":"aB3$kLm9","#, r#""password":"","#);
        assert_eq!(
            parse_vncproxy(body.as_bytes()).unwrap_err(),
            ProxmoxError::TooOld
        );
    }

    #[test]
    fn a_console_port_outside_the_vnc_range_is_refused() {
        for port in [
            "5900.5",
            "\"5900.5\"",
            "5899",
            "6000",
            "0",
            "-1",
            "\"x\"",
            "null",
        ] {
            let body = PROXY.replace(r#""port":5900"#, &format!(r#""port":{port}"#));
            assert!(
                matches!(
                    parse_vncproxy(body.as_bytes()),
                    Err(ProxmoxError::Protocol(_))
                ),
                "{port}"
            );
        }
        for port in ["5900", "5999"] {
            let body = PROXY.replace(r#""port":5900"#, &format!(r#""port":{port}"#));
            assert!(parse_vncproxy(body.as_bytes()).is_ok(), "{port}");
        }
    }

    #[test]
    fn a_ticket_over_512_characters_is_refused() {
        let with_ticket =
            |len: usize| PROXY.replace("PVEVNC:6543210F::dGlja2V0c2lnbmF0dXJl", &"t".repeat(len));
        assert!(parse_vncproxy(with_ticket(512).as_bytes()).is_ok());
        assert!(matches!(
            parse_vncproxy(with_ticket(513).as_bytes()),
            Err(ProxmoxError::Protocol(_))
        ));
    }

    #[test]
    fn a_console_reply_without_a_ticket_is_a_protocol_error() {
        let body = r#"{"data":{"port":5900,"password":"aB3$kLm9"}}"#;
        assert!(matches!(
            parse_vncproxy(body.as_bytes()),
            Err(ProxmoxError::Protocol(_))
        ));
    }

    #[test]
    fn console_secrets_stay_out_of_debug_and_errors() {
        let proxy = parse_vncproxy(PROXY.as_bytes()).unwrap();
        let shown = format!("{proxy:?}");
        assert!(shown.contains("5900"));
        assert!(!shown.contains("aB3$kLm9") && !shown.contains("PVEVNC"));
        // A reply that fails to parse isn't quoted back.
        let body = PROXY.replace(r#""port":5900"#, r#""port":["aB3$kLm9"]"#);
        let err = parse_vncproxy(body.as_bytes()).unwrap_err().to_string();
        assert!(
            !err.contains("aB3$kLm9") && !err.contains("PVEVNC"),
            "{err}"
        );
        let body = r#"{"data":{"password":["aB3$kLm9"]}}"#;
        let err = parse_vncproxy(body.as_bytes()).unwrap_err().to_string();
        assert!(!err.contains("aB3$kLm9"), "{err}");
    }

    #[test]
    fn resources_keep_vms_and_containers_and_leave_out_templates() {
        let body = r#"{"data":[
            {"id":"qemu/100","type":"qemu","node":"pve1","vmid":100,"name":"web-01","status":"running","template":0,"uptime":86412,"cpu":0.01,"maxcpu":2,"mem":1073741824,"maxmem":2147483648,"disk":0,"maxdisk":34359738368,"netin":1,"netout":2,"diskread":0,"diskwrite":0},
            {"id":"qemu/101","type":"qemu","node":"pve1","vmid":101,"name":"db-01","status":"stopped","template":0,"cpu":0,"maxcpu":4,"mem":0,"maxmem":4294967296,"disk":0,"maxdisk":53687091200},
            {"id":"qemu/9000","type":"qemu","node":"pve1","vmid":9000,"name":"debian-12-template","status":"stopped","template":1,"maxmem":2147483648},
            {"id":"lxc/200","type":"lxc","node":"pve2","vmid":"200","name":"dns","status":"running","template":"0","uptime":3600},
            {"id":"lxc/201","type":"lxc","node":"pve2","vmid":201,"status":"stopped"},
            {"id":"qemu/102","type":"qemu","node":"pve2","vmid":102,"name":"scratch","status":"paused","template":false},
            {"id":"node/pve1","type":"node","node":"pve1","status":"online","cpu":0.02,"maxcpu":8,"uptime":999999},
            {"id":"storage/pve1/local","type":"storage","node":"pve1","storage":"local","status":"available","shared":0},
            {"id":"sdn/pve1/localnetwork","type":"sdn","node":"pve1","sdn":"localnetwork","status":"ok"}
        ]}"#;
        let guests = parse_resources(body.as_bytes()).unwrap();
        let summary = |node: &str, vmid, kind, name: Option<&str>, state| GuestSummary {
            node: node.into(),
            vmid,
            kind,
            name: name.map(String::from),
            state,
        };
        assert_eq!(
            guests,
            vec![
                summary("pve1", 100, Kind::Qemu, Some("web-01"), GuestState::Running),
                summary("pve1", 101, Kind::Qemu, Some("db-01"), GuestState::Stopped),
                summary("pve2", 200, Kind::Lxc, Some("dns"), GuestState::Running),
                summary("pve2", 201, Kind::Lxc, None, GuestState::Stopped),
                summary("pve2", 102, Kind::Qemu, Some("scratch"), GuestState::Paused),
            ]
        );
    }

    #[test]
    fn an_empty_resource_list_is_fine_and_a_bad_one_is_not() {
        assert!(parse_resources(br#"{"data":[]}"#).unwrap().is_empty());
        assert!(parse_resources(br#"{"data":{}}"#).is_err());
    }
}
