//! A scriptable Proxmox VE API server for tests. TEST-ONLY: fixed API tokens,
//! three in-memory guests, and a console that is a generated test pattern.
//!
//! It speaks HTTPS (a self-signed certificate, ring) and answers the calls
//! Halo makes under `/api2/json`, with JSON shaped like real PVE's. The
//! WebSocket console (`vncwebsocket`) is bridged to an in-process
//! `halo-vnc-testserver` that wants the password `vncproxy` handed out
//! (VNC authentication, security type 2). It does not depend on Halo's
//! Proxmox client: it is the other side of that wire.
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use halo_vnc_testserver::{TestVncConfig, TestVncServer};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{HeaderValue, AUTHORIZATION, CONNECTION, CONTENT_TYPE, UPGRADE};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use rand::seq::SliceRandom;
use rcgen::{CertificateParams, DnType, KeyPair, SanType};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::AbortHandle;
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

/// The token with every privilege the tests need.
pub const TOKEN_ID: &str = "halo@pve!test";
pub const TOKEN_SECRET: &str = "halo-test-secret";
/// A token that may look and open consoles but not change power state.
pub const VIEWER_ID: &str = "viewer@pve!test";
pub const VIEWER_SECRET: &str = "viewer-secret";

/// The node every guest starts on.
pub const NODE: &str = "pve1";
/// A second node in the cluster, empty until a guest is moved there
/// (see `TestPveServer::migrate`).
pub const NODE2: &str = "pve2";

fn is_node(node: &str) -> bool {
    node == NODE || node == NODE2
}
/// VM "web-01", running.
pub const VM_RUNNING: u32 = 100;
/// VM "db-01", stopped.
pub const VM_STOPPED: u32 = 101;
/// Container "dns", running.
pub const CT_RUNNING: u32 = 200;
/// A VM template ("debian-12-template"): listed, never openable.
pub const VM_TEMPLATE: u32 = 9000;

/// Largest request body the server reads.
const MAX_BODY: usize = 64 * 1024;

/// A request the server can be told to fail (see `Script::fail`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Status,
    Start,
    Reboot,
    Shutdown,
    Reset,
    Stop,
    /// `tasks/{upid}/status`.
    Task,
    VncProxy,
    /// The WebSocket upgrade.
    VncWebSocket,
    /// `cluster/resources`.
    Resources,
}

/// What the server does differently from a healthy Proxmox.
#[derive(Debug, Clone, Default)]
pub struct Script {
    /// Answer these steps with this HTTP status and a Proxmox error body,
    /// without doing anything.
    pub fail: Vec<(Step, u16)>,
    /// How long a start takes to show.
    pub start_delay: Duration,
    /// How long reboot, shutdown, reset and stop take to show.
    pub power_delay: Duration,
    /// A shutdown that never finishes (a guest that ignores ACPI).
    pub ignore_shutdown: bool,
    /// A reboot cuts the guest's console WebSockets (containers do).
    pub drop_ws_on_reboot: bool,
    /// A reboot's task ends at once, but the guest then reports stopped (and
    /// its console is cut) for this long before it runs again, as a real
    /// reboot is a shutdown plus a start. Zero: the reboot is instant.
    pub reboot_stopped_gap: Duration,
    /// `vncproxy` leaves out `password`, like a release before it was added.
    pub omit_password: bool,
    /// Power tasks end with this exit status instead of `OK` and change
    /// nothing.
    pub task_exit_status: Option<String>,
}

/// A guest's power state. A paused VM shows as `status: running` with
/// `qmpstatus: paused`, as PVE does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    Running,
    Stopped,
    Paused,
}

/// `qemu` or `lxc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Qemu,
    Lxc,
}

impl Kind {
    fn segment(self) -> &'static str {
        match self {
            Kind::Qemu => "qemu",
            Kind::Lxc => "lxc",
        }
    }
}

/// One request, for assertions. Never holds a token secret, a ticket or a
/// password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestRecord {
    pub method: String,
    /// The path under `/api2/json`, without the query.
    pub path: String,
    pub status: u16,
    /// The token id the request named, if it sent a well-formed header.
    pub token_id: Option<String>,
    /// The form body's fields (`websocket=1`, `width=…`); for the WebSocket
    /// upgrade, just `port`.
    pub params: Vec<(String, String)>,
}

impl RequestRecord {
    /// The value of a form field, if sent.
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// What clients did, for assertions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PveLog {
    /// TLS connections accepted.
    pub connections: u32,
    pub requests: Vec<RequestRecord>,
    /// WebSocket upgrades accepted.
    pub websockets: u32,
}

impl PveLog {
    /// What `test-pved` reports on its log port: one line per request,
    /// `<METHOD> <path> <status> <token id or ->`, then ` key=value` for each
    /// form field, then `websockets <n>`.
    pub fn report(&self) -> String {
        let mut out = String::new();
        for r in &self.requests {
            out.push_str(&format!(
                "{} {} {} {}",
                r.method,
                r.path,
                r.status,
                r.token_id.as_deref().unwrap_or("-")
            ));
            for (k, v) in &r.params {
                out.push_str(&format!(" {k}={v}"));
            }
            out.push('\n');
        }
        out.push_str(&format!("websockets {}\n", self.websockets));
        out
    }
}

struct Identity {
    der: Vec<u8>,
    pem: String,
    acceptor: TlsAcceptor,
}

fn new_identity() -> Identity {
    let key = KeyPair::generate().expect("generate a key");
    let mut params = CertificateParams::new(Vec::<String>::new()).expect("certificate params");
    params
        .distinguished_name
        .push(DnType::CommonName, "test-pved");
    params.subject_alt_names = vec![
        SanType::DnsName("localhost".try_into().expect("a DNS name")),
        SanType::IpAddress([127, 0, 0, 1].into()),
    ];
    let cert = params.self_signed(&key).expect("self-sign");
    let der = cert.der().to_vec();
    // Name ring: other crates in the workspace link aws-lc, so rustls can't pick a default.
    let mut tls = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("TLS versions")
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(der.clone())],
            PrivateKeyDer::try_from(key.serialize_der()).expect("a private key"),
        )
        .expect("a certificate and key");
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    Identity {
        der,
        pem: cert.pem(),
        acceptor: TlsAcceptor::from(Arc::new(tls)),
    }
}

struct Guest {
    /// The node it runs on.
    node: String,
    vmid: u32,
    kind: Kind,
    name: &'static str,
    template: bool,
    power: Power,
    /// Uptime when `since` was taken.
    uptime_base: u64,
    since: Instant,
}

impl Guest {
    fn new(vmid: u32, kind: Kind, name: &'static str, power: Power) -> Guest {
        Guest {
            node: NODE.to_owned(),
            vmid,
            kind,
            name,
            template: false,
            power,
            uptime_base: if power == Power::Stopped { 0 } else { 86_412 },
            since: Instant::now(),
        }
    }

    fn uptime(&self) -> u64 {
        match self.power {
            Power::Stopped => 0,
            _ => self.uptime_base + self.since.elapsed().as_secs(),
        }
    }

    fn restart(&mut self) {
        self.uptime_base = 0;
        self.since = Instant::now();
    }
}

fn guests() -> Vec<Guest> {
    let mut template = Guest::new(
        VM_TEMPLATE,
        Kind::Qemu,
        "debian-12-template",
        Power::Stopped,
    );
    template.template = true;
    vec![
        Guest::new(VM_RUNNING, Kind::Qemu, "web-01", Power::Running),
        Guest::new(VM_STOPPED, Kind::Qemu, "db-01", Power::Stopped),
        Guest::new(CT_RUNNING, Kind::Lxc, "dns", Power::Running),
        template,
    ]
}

struct Task {
    node: String,
    kind: &'static str,
    vmid: u32,
    user: String,
    pid: u32,
    start: u64,
    /// `None` while running.
    exit_status: Option<String>,
}

const TICKET_TTL: Duration = Duration::from_secs(60);

struct Ticket {
    kind: Kind,
    vmid: u32,
    port: u16,
    expires_at: Instant,
    config: TestVncConfig,
}

impl Ticket {
    fn matches(&self, kind: Kind, vmid: u32, port: u16) -> bool {
        self.expires_at > Instant::now()
            && self.kind == kind
            && self.vmid == vmid
            && self.port == port
    }
}

struct State {
    script: Mutex<Script>,
    identity: Mutex<Identity>,
    guests: Mutex<Vec<Guest>>,
    tasks: Mutex<HashMap<String, Task>>,
    tickets: Mutex<HashMap<String, Ticket>>,
    /// Console WebSockets, by guest.
    sockets: Mutex<Vec<(Kind, u32, AbortHandle)>>,
    connections: Mutex<Vec<AbortHandle>>,
    log: Mutex<PveLog>,
    counter: AtomicU32,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct TestPveServer {
    port: u16,
    state: Arc<State>,
    accept_loop: AbortHandle,
}

impl Drop for TestPveServer {
    fn drop(&mut self) {
        self.accept_loop.abort();
        self.drop_connections();
    }
}

impl TestPveServer {
    /// Starts on 127.0.0.1 with any free port.
    pub async fn start(script: Script) -> TestPveServer {
        Self::start_on("127.0.0.1:0", script)
            .await
            .expect("bind a test port")
    }

    pub async fn start_on(addr: &str, script: Script) -> std::io::Result<TestPveServer> {
        let listener = TcpListener::bind(addr).await?;
        let port = listener.local_addr()?.port();
        let state = Arc::new(State {
            script: Mutex::new(script),
            identity: Mutex::new(new_identity()),
            guests: Mutex::new(guests()),
            tasks: Mutex::new(HashMap::new()),
            tickets: Mutex::new(HashMap::new()),
            sockets: Mutex::new(Vec::new()),
            connections: Mutex::new(Vec::new()),
            log: Mutex::new(PveLog::default()),
            counter: AtomicU32::new(0x1000),
        });
        let accept_state = state.clone();
        let accept_loop = tokio::spawn(async move {
            let mut cleanup = tokio::time::interval(TICKET_TTL);
            loop {
                let tcp = tokio::select! {
                    result = listener.accept() => match result {
                        Ok((tcp, _)) => tcp,
                        Err(_) => break,
                    },
                    _ = cleanup.tick() => {
                        accept_state.prune_tickets();
                        continue;
                    }
                };
                let _ = tcp.set_nodelay(true);
                lock(&accept_state.log).connections += 1;
                let conn_state = accept_state.clone();
                let conn = tokio::spawn(serve_connection(conn_state, tcp));
                let mut conns = lock(&accept_state.connections);
                conns.retain(|c| !c.is_finished());
                conns.push(conn.abort_handle());
            }
        })
        .abort_handle();
        Ok(TestPveServer {
            port,
            state,
            accept_loop,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn log(&self) -> PveLog {
        lock(&self.state.log).clone()
    }

    pub fn requests(&self) -> Vec<RequestRecord> {
        lock(&self.state.log).requests.clone()
    }

    /// The certificate the next connection gets, as DER.
    pub fn certificate(&self) -> Vec<u8> {
        lock(&self.state.identity).der.clone()
    }

    /// Its SHA-256 as `AB:CD:…`, the form Halo pins.
    pub fn certificate_fingerprint(&self) -> String {
        Sha256::digest(self.certificate())
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":")
    }

    /// Gives later connections a new certificate and key.
    pub fn rotate_cert(&self) {
        *lock(&self.state.identity) = new_identity();
    }

    /// Replaces the script; it applies to later requests.
    pub fn set_script(&self, script: Script) {
        *lock(&self.state.script) = script;
    }

    /// Edits the script in place.
    pub fn update_script(&self, edit: impl FnOnce(&mut Script)) {
        edit(&mut lock(&self.state.script));
    }

    /// A guest's power state now.
    pub fn power(&self, vmid: u32) -> Option<Power> {
        lock(&self.state.guests)
            .iter()
            .find(|g| g.vmid == vmid)
            .map(|g| g.power)
    }

    /// Changes a guest's power state behind the API's back, as someone else
    /// in the Proxmox UI would. Anything but `Running`/`Paused` cuts its
    /// console.
    pub fn set_power(&self, vmid: u32, power: Power) {
        let kind = {
            let mut guests = lock(&self.state.guests);
            let Some(g) = guests.iter_mut().find(|g| g.vmid == vmid) else {
                return;
            };
            if g.power == Power::Stopped && power != Power::Stopped {
                g.restart();
            }
            g.power = power;
            g.kind
        };
        if power == Power::Stopped {
            self.state.drop_sockets(kind, vmid);
        }
    }

    /// Moves a guest to `node` (`NODE` or `NODE2`), as a migration or an HA
    /// failover would: its console is cut, and the old node no longer knows it.
    pub fn migrate(&self, vmid: u32, node: &str) {
        assert!(is_node(node), "no node {node}");
        let kind = {
            let mut guests = lock(&self.state.guests);
            let Some(g) = guests.iter_mut().find(|g| g.vmid == vmid) else {
                return;
            };
            g.node = node.to_owned();
            g.kind
        };
        self.state.drop_sockets(kind, vmid);
    }

    /// The node a guest is on now.
    pub fn node_of(&self, vmid: u32) -> Option<String> {
        lock(&self.state.guests)
            .iter()
            .find(|g| g.vmid == vmid)
            .map(|g| g.node.clone())
    }

    /// Cuts every live connection and console, like a network drop.
    pub fn drop_connections(&self) {
        for conn in lock(&self.state.connections).drain(..) {
            conn.abort();
        }
        for (_, _, socket) in lock(&self.state.sockets).drain(..) {
            socket.abort();
        }
    }
}

impl State {
    fn prune_tickets(&self) {
        let now = Instant::now();
        lock(&self.tickets).retain(|_, t| t.expires_at > now);
    }

    fn drop_sockets(&self, kind: Kind, vmid: u32) {
        lock(&self.sockets).retain(|(k, id, socket)| {
            let hit = *k == kind && *id == vmid;
            if hit {
                socket.abort();
            }
            !hit
        });
    }

    fn next_id(&self) -> u32 {
        self.counter.fetch_add(1, Ordering::SeqCst)
    }
}

async fn serve_connection(state: Arc<State>, tcp: TcpStream) {
    let acceptor = lock(&state.identity).acceptor.clone();
    let Ok(tls) = acceptor.accept(tcp).await else {
        return;
    };
    let service = service_fn(move |req| {
        let state = state.clone();
        async move { Ok::<_, Infallible>(handle(state, req).await) }
    });
    let _ = hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(tls), service)
        .with_upgrades()
        .await;
}

type Reply = Response<Full<Bytes>>;

fn json_reply(status: u16, body: &Value) -> Reply {
    let mut reply = Response::new(Full::new(Bytes::from(body.to_string())));
    *reply.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    reply.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/json;charset=UTF-8"),
    );
    reply
}

fn data(value: Value) -> Reply {
    json_reply(200, &json!({ "data": value }))
}

/// A Proxmox error: `{"data":null,"message":…}`.
fn failure(status: u16, message: &str) -> Reply {
    json_reply(status, &json!({ "data": null, "message": message }))
}

/// A parameter error: the `errors` map PVE adds.
fn bad_params(errors: Value) -> Reply {
    json_reply(
        400,
        &json!({ "data": null, "errors": errors, "message": "Parameter verification failed." }),
    )
}

struct Caller {
    id: String,
    can_power: bool,
}

/// `Authorization: PVEAPIToken=<id>=<secret>`.
fn authenticate(req: &Request<Incoming>) -> (Option<String>, Option<Caller>) {
    let Some(value) = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return (None, None);
    };
    let Some((id, secret)) = value
        .strip_prefix("PVEAPIToken=")
        .and_then(|rest| rest.split_once('='))
    else {
        return (None, None);
    };
    let caller = match (id, secret) {
        (TOKEN_ID, TOKEN_SECRET) => Some(Caller {
            id: id.to_owned(),
            can_power: true,
        }),
        (VIEWER_ID, VIEWER_SECRET) => Some(Caller {
            id: id.to_owned(),
            can_power: false,
        }),
        _ => None,
    };
    (Some(id.to_owned()), caller)
}

async fn handle(state: Arc<State>, req: Request<Incoming>) -> Reply {
    let method = req.method().clone();
    let full_path = req.uri().path().to_owned();
    let path = full_path
        .strip_prefix("/api2/json")
        .unwrap_or("/not-api")
        .to_owned();
    let (token_id, caller) = authenticate(&req);
    let mut params: Vec<(String, String)> = Vec::new();
    let reply = route(&state, req, &method, &path, caller, &mut params).await;
    lock(&state.log).requests.push(RequestRecord {
        method: method.to_string(),
        path,
        status: reply.status().as_u16(),
        token_id,
        params,
    });
    reply
}

fn scripted_failure(state: &State, step: Step) -> Option<Reply> {
    lock(&state.script)
        .fail
        .iter()
        .find(|(s, _)| *s == step)
        .map(|(_, status)| failure(*status, "scripted failure"))
}

async fn read_form(body: Incoming) -> Option<Vec<(String, String)>> {
    let bytes = Limited::new(body, MAX_BODY)
        .collect()
        .await
        .ok()?
        .to_bytes();
    Some(
        form_urlencoded::parse(&bytes)
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect(),
    )
}

async fn route(
    state: &Arc<State>,
    mut req: Request<Incoming>,
    method: &Method,
    path: &str,
    caller: Option<Caller>,
    params: &mut Vec<(String, String)>,
) -> Reply {
    let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let not_implemented = || {
        failure(
            501,
            &format!("Method '{method} /api2/json{path}' not implemented"),
        )
    };
    let Some(caller) = caller else {
        // PVE answers 401 before it looks at the route.
        return json_reply(401, &json!({ "data": null }));
    };
    match (method.as_str(), segments.as_slice()) {
        ("GET", ["cluster", "resources"]) => {
            if let Some(reply) = scripted_failure(state, Step::Resources) {
                return reply;
            }
            let only_guests = req.uri().query().is_some_and(|q| {
                form_urlencoded::parse(q.as_bytes()).any(|(k, v)| k == "type" && v == "vm")
            });
            data(resources(state, only_guests))
        }
        ("GET", ["nodes", node, "tasks", upid, "status"]) => {
            if let Some(reply) = scripted_failure(state, Step::Task) {
                return reply;
            }
            task_status(state, node, &percent_decode_segment(upid))
        }
        (m, ["nodes", node, kind @ ("qemu" | "lxc"), vmid, rest @ ..]) => {
            let kind = if *kind == "qemu" {
                Kind::Qemu
            } else {
                Kind::Lxc
            };
            let Ok(vmid) = vmid.parse::<u32>() else {
                return bad_params(json!({ "vmid": "value does not look like a valid integer" }));
            };
            match (m, rest) {
                ("GET", ["status", "current"]) => {
                    if let Some(reply) = scripted_failure(state, Step::Status) {
                        return reply;
                    }
                    guest_status(state, node, kind, vmid)
                }
                (
                    "POST",
                    ["status", action @ ("start" | "reboot" | "shutdown" | "reset" | "stop")],
                ) => {
                    if kind == Kind::Lxc && *action == "reset" {
                        return not_implemented();
                    }
                    let step = match *action {
                        "start" => Step::Start,
                        "reboot" => Step::Reboot,
                        "shutdown" => Step::Shutdown,
                        "reset" => Step::Reset,
                        _ => Step::Stop,
                    };
                    if let Some(reply) = scripted_failure(state, step) {
                        return reply;
                    }
                    if !caller.can_power {
                        return failure(
                            403,
                            &format!("Permission check failed (/vms/{vmid}, VM.PowerMgmt)"),
                        );
                    }
                    power_action(state, node, kind, vmid, action, &caller.id)
                }
                ("POST", ["vncproxy"]) => {
                    *params = read_form(req.into_body()).await.unwrap_or_default();
                    if let Some(reply) = scripted_failure(state, Step::VncProxy) {
                        return reply;
                    }
                    vncproxy(state, node, kind, vmid, params, &caller.id)
                }
                ("GET", ["vncwebsocket"]) => {
                    if let Some(reply) = scripted_failure(state, Step::VncWebSocket) {
                        return reply;
                    }
                    websocket(state, &mut req, node, kind, vmid, params)
                }
                _ => not_implemented(),
            }
        }
        _ => not_implemented(),
    }
}

/// UPIDs hold `:`, `@` and `!`, which clients may percent-encode.
fn percent_decode_segment(segment: &str) -> String {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Some(b) = segment
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn no_such_node(node: &str) -> Reply {
    failure(
        500,
        &format!("hostname lookup '{node}' failed - failed to get address info for: {node}: Name or service not known"),
    )
}

fn no_such_guest(node: &str, kind: Kind, vmid: u32) -> Reply {
    let dir = match kind {
        Kind::Qemu => "qemu-server",
        Kind::Lxc => "lxc",
    };
    failure(
        500,
        &format!("Configuration file 'nodes/{node}/{dir}/{vmid}.conf' does not exist"),
    )
}

fn label(kind: Kind) -> &'static str {
    match kind {
        Kind::Qemu => "VM",
        Kind::Lxc => "CT",
    }
}

fn status_text(power: Power) -> &'static str {
    match power {
        Power::Stopped => "stopped",
        Power::Running | Power::Paused => "running",
    }
}

fn guest_status(state: &State, node: &str, kind: Kind, vmid: u32) -> Reply {
    if !is_node(node) {
        return no_such_node(node);
    }
    let guests = lock(&state.guests);
    let Some(g) = guests
        .iter()
        .find(|g| g.node == node && g.vmid == vmid && g.kind == kind)
    else {
        return no_such_guest(node, kind, vmid);
    };
    let mut body = json!({
        "vmid": g.vmid,
        "name": g.name,
        "status": status_text(g.power),
        "uptime": g.uptime(),
        "cpus": 2,
        "cpu": 0.0113,
        "mem": if g.power == Power::Stopped { 0 } else { 1_073_741_824u64 },
        "maxmem": 2_147_483_648u64,
        "disk": 0,
        "maxdisk": 34_359_738_368u64,
        "netin": 1_234_567,
        "netout": 7_654_321,
        "diskread": 0,
        "diskwrite": 0,
        "ha": { "managed": 0 },
    });
    let extra = match kind {
        Kind::Qemu => json!({
            "qmpstatus": match g.power {
                Power::Running => "running",
                Power::Paused => "paused",
                Power::Stopped => "stopped",
            },
            "agent": 1,
        }),
        Kind::Lxc => json!({ "type": "lxc", "swap": 0, "maxswap": 536_870_912u64 }),
    };
    if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
        body.extend(extra.clone());
    }
    data(body)
}

fn resources(state: &State, only_guests: bool) -> Value {
    let mut list = Vec::new();
    for g in lock(&state.guests).iter() {
        let status = match g.power {
            Power::Running => "running",
            Power::Paused => "paused",
            Power::Stopped => "stopped",
        };
        list.push(json!({
            "id": format!("{}/{}", g.kind.segment(), g.vmid),
            "type": g.kind.segment(),
            "node": g.node,
            "vmid": g.vmid,
            "name": g.name,
            "status": status,
            "template": u8::from(g.template),
            "uptime": g.uptime(),
            "cpu": 0.01,
            "maxcpu": 2,
            "mem": 1_073_741_824u64,
            "maxmem": 2_147_483_648u64,
            "disk": 0,
            "maxdisk": 34_359_738_368u64,
        }));
    }
    if !only_guests {
        for node in [NODE, NODE2] {
            list.push(json!({
                "id": format!("node/{node}"), "type": "node", "node": node,
                "status": "online", "cpu": 0.02, "maxcpu": 8, "uptime": 999_999,
            }));
        }
        list.push(json!({
            "id": format!("storage/{NODE}/local"), "type": "storage", "node": NODE,
            "storage": "local", "status": "available", "shared": 0,
        }));
    }
    Value::Array(list)
}

fn upid(state: &State, node: &str, kind: &'static str, vmid: u32, user: &str) -> String {
    let pid = state.next_id();
    let start = 0x6543_210F + u64::from(pid);
    let upid = format!(
        "UPID:{node}:{pid:08X}:{:08X}:{start:08X}:{kind}:{vmid}:{user}:",
        pid + 1
    );
    lock(&state.tasks).insert(
        upid.clone(),
        Task {
            node: node.to_owned(),
            kind,
            vmid,
            user: user.to_owned(),
            pid,
            start,
            exit_status: None,
        },
    );
    upid
}

fn task_status(state: &State, node: &str, upid: &str) -> Reply {
    let tasks = lock(&state.tasks);
    let Some(t) = tasks.get(upid).filter(|t| t.node == node) else {
        return failure(500, &format!("no such task '{upid}'"));
    };
    let mut body = json!({
        "status": if t.exit_status.is_some() { "stopped" } else { "running" },
        "node": t.node,
        "pid": t.pid,
        "pstart": t.pid + 1,
        "starttime": t.start,
        "type": t.kind,
        "upid": upid,
        "user": t.user,
        "id": t.vmid.to_string(),
    });
    if let (Some(exit), Some(body)) = (&t.exit_status, body.as_object_mut()) {
        body.insert("exitstatus".into(), json!(exit));
    }
    data(body)
}

fn power_action(
    state: &Arc<State>,
    node: &str,
    kind: Kind,
    vmid: u32,
    action: &str,
    user: &str,
) -> Reply {
    if !is_node(node) {
        return no_such_node(node);
    }
    let power = {
        let guests = lock(&state.guests);
        let Some(g) = guests
            .iter()
            .find(|g| g.node == node && g.vmid == vmid && g.kind == kind && !g.template)
        else {
            return no_such_guest(node, kind, vmid);
        };
        g.power
    };
    if action == "start" && power != Power::Stopped {
        return failure(500, &format!("{} {vmid} already running", label(kind)));
    }
    if action != "start" && power == Power::Stopped {
        return failure(500, &format!("{} {vmid} not running", label(kind)));
    }
    let task_kind = match (kind, action) {
        (Kind::Qemu, "start") => "qmstart",
        (Kind::Qemu, "reboot") => "qmreboot",
        (Kind::Qemu, "shutdown") => "qmshutdown",
        (Kind::Qemu, "reset") => "qmreset",
        (Kind::Qemu, _) => "qmstop",
        (Kind::Lxc, "start") => "vzstart",
        (Kind::Lxc, "reboot") => "vzreboot",
        (Kind::Lxc, "shutdown") => "vzshutdown",
        (Kind::Lxc, _) => "vzstop",
    };
    let id = upid(state, node, task_kind, vmid, user);
    let script = lock(&state.script).clone();
    if action == "shutdown" && script.ignore_shutdown {
        // The task runs until PVE's own timeout, long after any test.
        return data(json!(id));
    }
    let delay = if action == "start" {
        script.start_delay
    } else {
        script.power_delay
    };
    let job = Job {
        state: state.clone(),
        upid: id.clone(),
        kind,
        vmid,
        action: action.to_owned(),
        script,
    };
    if delay.is_zero() {
        job.finish();
    } else {
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            job.finish();
        });
    }
    data(json!(id))
}

/// A power task about to take effect.
struct Job {
    state: Arc<State>,
    upid: String,
    kind: Kind,
    vmid: u32,
    action: String,
    script: Script,
}

impl Job {
    fn finish(self) {
        let state = &self.state;
        let exit = self.script.task_exit_status;
        if exit.is_none() {
            let mut stopped = false;
            let mut gap = false;
            {
                let mut guests = lock(&state.guests);
                if let Some(g) = guests
                    .iter_mut()
                    .find(|g| g.vmid == self.vmid && g.kind == self.kind)
                {
                    match self.action.as_str() {
                        "reboot" if !self.script.reboot_stopped_gap.is_zero() => {
                            g.power = Power::Stopped;
                            stopped = true;
                            gap = true;
                        }
                        "start" | "reboot" | "reset" => {
                            g.power = Power::Running;
                            g.restart();
                        }
                        _ => {
                            g.power = Power::Stopped;
                            stopped = true;
                        }
                    }
                }
            }
            if stopped || (self.action == "reboot" && self.script.drop_ws_on_reboot) {
                state.drop_sockets(self.kind, self.vmid);
            }
            if gap {
                let state = state.clone();
                let (kind, vmid, wait) = (self.kind, self.vmid, self.script.reboot_stopped_gap);
                tokio::spawn(async move {
                    tokio::time::sleep(wait).await;
                    if let Some(g) = lock(&state.guests)
                        .iter_mut()
                        .find(|g| g.vmid == vmid && g.kind == kind)
                    {
                        if g.power == Power::Stopped {
                            g.power = Power::Running;
                            g.restart();
                        }
                    }
                });
            }
        }
        if let Some(t) = lock(&state.tasks).get_mut(&self.upid) {
            t.exit_status = Some(exit.unwrap_or_else(|| "OK".into()));
        }
    }
}

/// 8 printable ASCII characters, none of them `:` (the ticket joins on it).
fn generate_password() -> String {
    const CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnpqrstuvwxyz23456789$%&*+-=?@";
    let mut rng = rand::thread_rng();
    (0..8)
        .map(|_| char::from(*CHARS.choose(&mut rng).expect("a character")))
        .collect()
}

fn vncproxy(
    state: &Arc<State>,
    node: &str,
    kind: Kind,
    vmid: u32,
    params: &[(String, String)],
    user: &str,
) -> Reply {
    if !is_node(node) {
        return no_such_node(node);
    }
    let (power, name) = {
        let guests = lock(&state.guests);
        let Some(g) = guests
            .iter()
            .find(|g| g.node == node && g.vmid == vmid && g.kind == kind && !g.template)
        else {
            return no_such_guest(node, kind, vmid);
        };
        (g.power, g.name)
    };
    // Both schemas set `additionalProperties => 0`: anything else is a 400.
    let allowed: &[&str] = match kind {
        Kind::Qemu => &["websocket", "generate-password"],
        Kind::Lxc => &["websocket", "width", "height"],
    };
    let mut errors = serde_json::Map::new();
    let mut size = [1024u16, 768];
    for (k, v) in params {
        if !allowed.contains(&k.as_str()) {
            errors.insert(
                k.clone(),
                json!("property is not defined in schema and the schema does not allow additional properties"),
            );
            continue;
        }
        let range = match k.as_str() {
            "width" => Some((0, 16, 4096)),
            "height" => Some((1, 16, 2160)),
            _ => None,
        };
        if let Some((slot, min, max)) = range {
            match v.parse::<u16>() {
                Ok(n) if n >= min && n <= max => size[slot] = n,
                Ok(n) if n < min => {
                    errors.insert(
                        k.clone(),
                        json!(format!("value must have a minimum value of {min}")),
                    );
                }
                Ok(_) => {
                    errors.insert(
                        k.clone(),
                        json!(format!("value must have a maximum value of {max}")),
                    );
                }
                Err(_) => {
                    errors.insert(k.clone(), json!("value does not look like a valid integer"));
                }
            }
        }
    }
    if !errors.is_empty() {
        return bad_params(Value::Object(errors));
    }
    if !params.iter().any(|(k, v)| k == "websocket" && v == "1") {
        return failure(500, "this server only supports websocket=1");
    }
    if power == Power::Stopped {
        return failure(500, &format!("{} {vmid} not running", label(kind)));
    }
    let omit_password = lock(&state.script).omit_password;
    let password = generate_password();
    let config = TestVncConfig {
        security: vec![2],
        vnc_password: password.clone(),
        width: size[0],
        height: size[1],
        name: name.to_owned(),
        ..TestVncConfig::default()
    };
    let id = state.next_id();
    let port = 5900 + (id % 100) as u16;
    let ticket = if omit_password {
        format!("PVEVNC:{id:08X}::dGlja2V0c2lnbmF0dXJl")
    } else {
        format!("{password}:PVEVNC:{id:08X}::dGlja2V0c2lnbmF0dXJl")
    };
    lock(&state.tickets).insert(
        ticket.clone(),
        Ticket {
            kind,
            vmid,
            port,
            expires_at: Instant::now() + TICKET_TTL,
            config,
        },
    );
    let mut body = json!({
        "user": user,
        "ticket": ticket,
        "cert": lock(&state.identity).pem.clone(),
        "port": port.to_string(),
        "upid": upid(state, node, "vncproxy", vmid, user),
    });
    if !omit_password {
        if let Some(body) = body.as_object_mut() {
            body.insert("password".into(), json!(password));
        }
    }
    data(body)
}

fn header_has(
    req: &Request<Incoming>,
    name: impl hyper::header::AsHeaderName,
    token: &str,
) -> bool {
    req.headers()
        .get_all(name)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|t| t.trim().eq_ignore_ascii_case(token))
}

fn websocket(
    state: &Arc<State>,
    req: &mut Request<Incoming>,
    node: &str,
    kind: Kind,
    vmid: u32,
    params: &mut Vec<(String, String)>,
) -> Reply {
    let query: HashMap<String, String> = req
        .uri()
        .query()
        .map(|q| {
            form_urlencoded::parse(q.as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        })
        .unwrap_or_default();
    if let Some(port) = query.get("port") {
        params.push(("port".into(), port.clone()));
    }
    let key = req
        .headers()
        .get("sec-websocket-key")
        .map(|k| k.as_bytes().to_vec());
    let upgrade = header_has(req, UPGRADE, "websocket") && header_has(req, CONNECTION, "upgrade");
    let (true, Some(key)) = (upgrade, key) else {
        return failure(400, "Bad Request: not a WebSocket upgrade");
    };
    if req
        .headers()
        .get("sec-websocket-version")
        .is_none_or(|v| v != "13")
    {
        return failure(400, "Bad Request: unsupported WebSocket version");
    }
    if !header_has(req, "sec-websocket-protocol", "binary") {
        return failure(400, "Bad Request: the binary subprotocol is required");
    }
    if !is_node(node) {
        return no_such_node(node);
    }
    let port = query.get("port").and_then(|p| p.parse::<u16>().ok());
    let (Some(port), Some(ticket)) = (port, query.get("vncticket")) else {
        return bad_params(
            json!({ "port": "missing or invalid", "vncticket": "missing or invalid" }),
        );
    };
    if !(5900..=5999).contains(&port) || ticket.len() > 512 {
        return bad_params(json!({ "port": "value out of range", "vncticket": "value too long" }));
    }
    let running = lock(&state.guests)
        .iter()
        .any(|g| g.node == node && g.vmid == vmid && g.kind == kind && g.power != Power::Stopped);
    // A ticket works once, for the guest and port it was issued for.
    let config = {
        let mut tickets = lock(&state.tickets);
        match tickets.get(ticket) {
            Some(t) if t.matches(kind, vmid, port) => {
                if !running {
                    return failure(500, &format!("{} {vmid} not running", label(kind)));
                }
                tickets.remove(ticket).map(|t| t.config)
            }
            _ => None,
        }
    };
    let Some(config) = config else {
        return json_reply(401, &json!({ "data": null, "message": "invalid ticket" }));
    };
    lock(&state.log).websockets += 1;
    let upgraded = hyper::upgrade::on(req);
    let task = tokio::spawn(async move {
        let Ok(upgraded) = upgraded.await else {
            return;
        };
        let Ok(vnc) = TestVncServer::start_on("127.0.0.1:0", config).await else {
            return;
        };
        let ws = WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, None).await;
        if let Ok(tcp) = TcpStream::connect(("127.0.0.1", vnc.port())).await {
            bridge(ws, tcp).await;
        }
        // The VNC server lives as long as its one console.
        drop(vnc);
    });
    {
        let mut sockets = lock(&state.sockets);
        sockets.retain(|(_, _, s)| !s.is_finished());
        sockets.push((kind, vmid, task.abort_handle()));
    }
    let mut reply = Response::new(Full::new(Bytes::new()));
    *reply.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let headers = reply.headers_mut();
    headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
    headers.insert(
        "sec-websocket-accept",
        HeaderValue::from_str(&derive_accept_key(&key)).expect("a header value"),
    );
    headers.insert("sec-websocket-protocol", HeaderValue::from_static("binary"));
    reply
}

/// Binary frames to the VNC server and back, until either side ends.
async fn bridge<S>(mut ws: WebSocketStream<S>, mut tcp: TcpStream)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        tokio::select! {
            msg = ws.next() => {
                match msg {
                    Some(Ok(Message::Binary(bytes))) => {
                        if tcp.write_all(&bytes).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) => {
                        // Reading Close queues the reply. Flush it before dropping the socket.
                        let _ = ws.flush().await;
                        return;
                    }
                    Some(Err(_)) | None => break,
                    Some(Ok(_)) => {}
                }
                // Pongs for pings are queued by the read; send them.
                if ws.flush().await.is_err() {
                    break;
                }
            }
            n = tcp.read(&mut buf) => {
                match n {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if ws.send(Message::Binary(buf[..n].to_vec().into())).await.is_err() {
                            break;
                        }
                    }
                }
            }
        }
    }
    let _ = ws.close(None).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn abandoned_tickets_hold_only_config_and_expire_before_cleanup() {
        let server = TestPveServer::start(Script::default()).await;
        let state = &server.state;
        for _ in 0..2 {
            let reply = vncproxy(
                state,
                "pve1",
                Kind::Lxc,
                CT_RUNNING,
                &[
                    ("websocket".into(), "1".into()),
                    ("width".into(), "4096".into()),
                    ("height".into(), "2160".into()),
                ],
                "halo@pve",
            );
            assert_eq!(reply.status(), StatusCode::OK);
        }
        {
            let mut tickets = lock(&state.tickets);
            assert_eq!(tickets.len(), 2);
            let ticket = tickets.values_mut().next().unwrap();
            assert_eq!((ticket.config.width, ticket.config.height), (4096, 2160));
            assert!(ticket.config.picture.is_none());
            assert!(ticket.matches(Kind::Lxc, CT_RUNNING, ticket.port));
            ticket.expires_at = Instant::now();
            assert!(!ticket.matches(Kind::Lxc, CT_RUNNING, ticket.port));
        }
        state.prune_tickets();
        let tickets = lock(&state.tickets);
        assert_eq!(tickets.len(), 1);
        let live = tickets.values().next().unwrap();
        assert!(live.matches(Kind::Lxc, CT_RUNNING, live.port));
    }
}
