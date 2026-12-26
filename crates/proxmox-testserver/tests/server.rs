//! The test server, driven from the outside over HTTPS and WebSocket, the way
//! Halo's client will. The client side here is hand-written (hyper over rustls,
//! tungstenite) so the server is checked against the wire, not against Halo.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use halo_proto_vnc::auth::vnc_response;
use halo_proxmox_testserver::{
    Power, Script, Step, TestPveServer, CT_RUNNING, TOKEN_ID, TOKEN_SECRET, VIEWER_ID,
    VIEWER_SECRET, VM_RUNNING, VM_STOPPED, VM_TEMPLATE,
};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::Request;
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::net::TcpStream;
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use tokio_rustls::{client::TlsStream, TlsConnector};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

fn owner() -> String {
    format!("PVEAPIToken={TOKEN_ID}={TOKEN_SECRET}")
}

fn viewer() -> String {
    format!("PVEAPIToken={VIEWER_ID}={VIEWER_SECRET}")
}

/// Trusts exactly the certificate the server holds now.
fn connector(der: Vec<u8>) -> TlsConnector {
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from(der)).expect("a root");
    let config = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("TLS versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
}

async fn tls(server: &TestPveServer) -> TlsStream<TcpStream> {
    let tcp = TcpStream::connect(("127.0.0.1", server.port()))
        .await
        .unwrap();
    connector(server.certificate())
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
        .expect("TLS handshake")
}

/// One request on a fresh connection: status and parsed JSON body.
async fn call(
    server: &TestPveServer,
    method: &str,
    path: &str,
    token: Option<&str>,
    form: &str,
) -> (u16, Value) {
    let io = TokioIo::new(tls(server).await);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.unwrap();
    tokio::spawn(conn);
    let mut req = Request::builder()
        .method(method)
        .uri(format!("/api2/json{path}"))
        .header("host", "localhost")
        .header("content-type", "application/x-www-form-urlencoded");
    if let Some(token) = token {
        req = req.header("authorization", token);
    }
    let reply = sender
        .send_request(req.body(Full::new(Bytes::from(form.to_owned()))).unwrap())
        .await
        .unwrap();
    let status = reply.status().as_u16();
    let body = reply.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

async fn get(server: &TestPveServer, path: &str) -> (u16, Value) {
    call(server, "GET", path, Some(&owner()), "").await
}

async fn post(server: &TestPveServer, path: &str, form: &str) -> (u16, Value) {
    call(server, "POST", path, Some(&owner()), form).await
}

async fn started(script: Script) -> TestPveServer {
    TestPveServer::start(script).await
}

async fn task_state(server: &TestPveServer, upid: &str) -> Value {
    let (status, body) = get(server, &format!("/nodes/pve1/tasks/{upid}/status")).await;
    assert_eq!(status, 200);
    body["data"].clone()
}

async fn wait_power(server: &TestPveServer, vmid: u32, want: Power) {
    for _ in 0..100 {
        if server.power(vmid) == Some(want) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("guest {vmid} never became {want:?}");
}

#[tokio::test]
async fn the_three_guests_report_their_status() {
    let server = started(Script::default()).await;
    let (status, body) = get(&server, "/nodes/pve1/qemu/100/status/current").await;
    assert_eq!(status, 200);
    let d = &body["data"];
    assert_eq!(d["name"], "web-01");
    assert_eq!(d["status"], "running");
    assert_eq!(d["qmpstatus"], "running");
    assert!(d["uptime"].as_u64().unwrap() >= 86_412);
    let (_, body) = get(&server, "/nodes/pve1/qemu/101/status/current").await;
    assert_eq!(body["data"]["name"], "db-01");
    assert_eq!(body["data"]["status"], "stopped");
    assert_eq!(body["data"]["uptime"], 0);
    let (_, body) = get(&server, "/nodes/pve1/lxc/200/status/current").await;
    assert_eq!(body["data"]["name"], "dns");
    assert_eq!(body["data"]["status"], "running");
    assert_eq!(body["data"]["type"], "lxc");
}

#[tokio::test]
async fn a_paused_vm_is_running_with_a_paused_qmp_status() {
    let server = started(Script::default()).await;
    server.set_power(VM_RUNNING, Power::Paused);
    let (_, body) = get(&server, "/nodes/pve1/qemu/100/status/current").await;
    assert_eq!(body["data"]["status"], "running");
    assert_eq!(body["data"]["qmpstatus"], "paused");
}

#[tokio::test]
async fn an_unknown_guest_is_a_missing_configuration_file() {
    let server = started(Script::default()).await;
    let (status, body) = get(&server, "/nodes/pve1/qemu/999/status/current").await;
    assert_eq!(status, 500);
    assert_eq!(
        body["message"],
        "Configuration file 'nodes/pve1/qemu-server/999.conf' does not exist"
    );
    // A container id asked for as a VM.
    let (status, body) = get(&server, "/nodes/pve1/qemu/200/status/current").await;
    assert_eq!(status, 500);
    assert!(body["message"].as_str().unwrap().contains("does not exist"));
    let (status, _) = get(&server, "/nodes/elsewhere/qemu/100/status/current").await;
    assert_eq!(status, 500);
}

#[tokio::test]
async fn an_unknown_route_is_not_implemented() {
    let server = started(Script::default()).await;
    let (status, body) = get(&server, "/nodes/pve1/qemu/100/nothing").await;
    assert_eq!(status, 501);
    assert!(body["message"]
        .as_str()
        .unwrap()
        .contains("not implemented"));
}

#[tokio::test]
async fn the_token_is_checked_on_every_call() {
    let server = started(Script::default()).await;
    let path = "/nodes/pve1/qemu/100/status/current";
    for header in [
        None,
        Some("PVEAPIToken=halo@pve!test=wrong".to_owned()),
        Some("PVEAPIToken=nobody@pve!test=halo-test-secret".to_owned()),
        Some("Bearer halo-test-secret".to_owned()),
        Some("PVEAPIToken=halo@pve!test".to_owned()),
    ] {
        let (status, _) = call(&server, "GET", path, header.as_deref(), "").await;
        assert_eq!(status, 401, "{header:?}");
    }
    let (status, _) = call(&server, "GET", "/cluster/resources", None, "").await;
    assert_eq!(status, 401);
    let (status, _) = call(&server, "GET", path, Some(&viewer()), "").await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn a_viewer_cannot_change_power_state() {
    let server = started(Script::default()).await;
    let (status, body) = call(
        &server,
        "POST",
        "/nodes/pve1/qemu/101/status/start",
        Some(&viewer()),
        "",
    )
    .await;
    assert_eq!(status, 403);
    assert!(body["message"].as_str().unwrap().contains("VM.PowerMgmt"));
    assert_eq!(server.power(VM_STOPPED), Some(Power::Stopped));
    // ...but may open a console.
    let (status, _) = call(
        &server,
        "POST",
        "/nodes/pve1/qemu/100/vncproxy",
        Some(&viewer()),
        "websocket=1",
    )
    .await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn start_returns_a_task_that_finishes_after_the_delay() {
    let server = started(Script {
        start_delay: Duration::from_millis(300),
        ..Script::default()
    })
    .await;
    let (status, body) = post(&server, "/nodes/pve1/qemu/101/status/start", "").await;
    assert_eq!(status, 200);
    let upid = body["data"].as_str().unwrap().to_owned();
    assert!(upid.starts_with("UPID:pve1:"), "{upid}");
    assert!(upid.contains(":qmstart:101:halo@pve!test:"), "{upid}");
    let running = task_state(&server, &upid).await;
    assert_eq!(running["status"], "running");
    assert!(running.get("exitstatus").is_none());
    assert_eq!(server.power(VM_STOPPED), Some(Power::Stopped));
    wait_power(&server, VM_STOPPED, Power::Running).await;
    let done = task_state(&server, &upid).await;
    assert_eq!(done["status"], "stopped");
    assert_eq!(done["exitstatus"], "OK");
    // The UPID also works percent-encoded, as a client may send it.
    let encoded = upid
        .replace(':', "%3A")
        .replace('@', "%40")
        .replace('!', "%21");
    assert_eq!(task_state(&server, &encoded).await["status"], "stopped");
    let (_, body) = get(&server, "/nodes/pve1/qemu/101/status/current").await;
    assert_eq!(body["data"]["status"], "running");
}

#[tokio::test]
async fn a_container_starts_with_a_vz_task() {
    let server = started(Script::default()).await;
    server.set_power(CT_RUNNING, Power::Stopped);
    let (_, body) = post(&server, "/nodes/pve1/lxc/200/status/start", "").await;
    let upid = body["data"].as_str().unwrap();
    assert!(upid.contains(":vzstart:200:"), "{upid}");
    assert_eq!(server.power(CT_RUNNING), Some(Power::Running));
}

#[tokio::test]
async fn power_actions_change_state_and_refuse_the_impossible() {
    let server = started(Script::default()).await;
    // Already running / not running are Proxmox errors, not tasks.
    let (status, body) = post(&server, "/nodes/pve1/qemu/100/status/start", "").await;
    assert_eq!(
        (status, body["message"].as_str()),
        (500, Some("VM 100 already running"))
    );
    let (status, body) = post(&server, "/nodes/pve1/qemu/101/status/shutdown", "").await;
    assert_eq!(
        (status, body["message"].as_str()),
        (500, Some("VM 101 not running"))
    );
    let (status, _) = post(&server, "/nodes/pve1/qemu/101/status/reboot", "").await;
    assert_eq!(status, 500);

    let (status, body) = post(&server, "/nodes/pve1/qemu/100/status/shutdown", "").await;
    assert_eq!(status, 200);
    assert!(body["data"].as_str().unwrap().contains(":qmshutdown:100:"));
    assert_eq!(server.power(VM_RUNNING), Some(Power::Stopped));

    server.set_power(VM_RUNNING, Power::Running);
    let (status, _) = post(&server, "/nodes/pve1/qemu/100/status/stop", "").await;
    assert_eq!(status, 200);
    assert_eq!(server.power(VM_RUNNING), Some(Power::Stopped));

    server.set_power(VM_RUNNING, Power::Running);
    for action in ["reboot", "reset"] {
        let (status, _) = post(
            &server,
            &format!("/nodes/pve1/qemu/100/status/{action}"),
            "",
        )
        .await;
        assert_eq!(status, 200, "{action}");
        assert_eq!(server.power(VM_RUNNING), Some(Power::Running));
    }
}

#[tokio::test]
async fn a_container_has_no_reset() {
    let server = started(Script::default()).await;
    let (status, body) = post(&server, "/nodes/pve1/lxc/200/status/reset", "").await;
    assert_eq!(status, 501);
    assert!(body["message"]
        .as_str()
        .unwrap()
        .contains("not implemented"));
    assert_eq!(server.power(CT_RUNNING), Some(Power::Running));
}

#[tokio::test]
async fn a_template_cannot_be_started() {
    let server = started(Script::default()).await;
    let (status, _) = post(&server, "/nodes/pve1/qemu/9000/status/start", "").await;
    assert_eq!(status, 500);
    let (status, _) = post(&server, "/nodes/pve1/qemu/9000/vncproxy", "websocket=1").await;
    assert_eq!(status, 500);
    assert_eq!(server.power(VM_TEMPLATE), Some(Power::Stopped));
}

#[tokio::test]
async fn a_shutdown_the_guest_ignores_never_finishes() {
    let server = started(Script {
        ignore_shutdown: true,
        ..Script::default()
    })
    .await;
    let (status, body) = post(&server, "/nodes/pve1/qemu/100/status/shutdown", "").await;
    assert_eq!(status, 200);
    let upid = body["data"].as_str().unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(task_state(&server, upid).await["status"], "running");
    assert_eq!(server.power(VM_RUNNING), Some(Power::Running));
    // Stop still works.
    post(&server, "/nodes/pve1/qemu/100/status/stop", "").await;
    assert_eq!(server.power(VM_RUNNING), Some(Power::Stopped));
}

#[tokio::test]
async fn a_failing_task_leaves_the_guest_alone() {
    let server = started(Script {
        task_exit_status: Some("start failed: QEMU exited with code 1".into()),
        ..Script::default()
    })
    .await;
    let (_, body) = post(&server, "/nodes/pve1/qemu/101/status/start", "").await;
    let done = task_state(&server, body["data"].as_str().unwrap()).await;
    assert_eq!(done["status"], "stopped");
    assert_eq!(done["exitstatus"], "start failed: QEMU exited with code 1");
    assert_eq!(server.power(VM_STOPPED), Some(Power::Stopped));
}

#[tokio::test]
async fn a_scripted_failure_answers_with_its_status() {
    let server = started(Script {
        fail: vec![
            (Step::Status, 503),
            (Step::Start, 500),
            (Step::Task, 502),
            (Step::VncProxy, 500),
            (Step::Resources, 500),
            (Step::VncWebSocket, 500),
        ],
        ..Script::default()
    })
    .await;
    let (status, body) = get(&server, "/nodes/pve1/qemu/100/status/current").await;
    assert_eq!((status, body["data"].is_null()), (503, true));
    let (status, _) = post(&server, "/nodes/pve1/qemu/101/status/start", "").await;
    assert_eq!(status, 500);
    assert_eq!(server.power(VM_STOPPED), Some(Power::Stopped));
    let (status, _) = get(&server, "/nodes/pve1/tasks/UPID:pve1:1:1:1:x:1:u:/status").await;
    assert_eq!(status, 502);
    let (status, _) = post(&server, "/nodes/pve1/qemu/100/vncproxy", "websocket=1").await;
    assert_eq!(status, 500);
    let (status, _) = get(&server, "/cluster/resources?type=vm").await;
    assert_eq!(status, 500);
    // The unscripted steps still work, and the script can change later.
    let (status, _) = post(&server, "/nodes/pve1/qemu/100/status/stop", "").await;
    assert_eq!(status, 200);
    server.update_script(|s| s.fail.clear());
    let (status, _) = get(&server, "/nodes/pve1/qemu/100/status/current").await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn resources_list_every_guest_including_the_template() {
    let server = started(Script::default()).await;
    let (status, body) = get(&server, "/cluster/resources?type=vm").await;
    assert_eq!(status, 200);
    let list = body["data"].as_array().unwrap();
    assert_eq!(list.len(), 4);
    assert!(list
        .iter()
        .all(|r| r["type"] == "qemu" || r["type"] == "lxc"));
    let template = list.iter().find(|r| r["vmid"] == 9000).unwrap();
    assert_eq!(template["template"], 1);
    assert_eq!(template["name"], "debian-12-template");
    let ct = list.iter().find(|r| r["vmid"] == 200).unwrap();
    assert_eq!(
        (ct["type"].as_str(), ct["node"].as_str()),
        (Some("lxc"), Some("pve1"))
    );
    assert_eq!(ct["template"], 0);
    let stopped = list.iter().find(|r| r["vmid"] == 101).unwrap();
    assert_eq!(stopped["status"], "stopped");
    // Without the filter PVE also lists nodes and storage.
    let (_, body) = get(&server, "/cluster/resources").await;
    assert!(body["data"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["type"] == "node"));
}

#[tokio::test]
async fn vncproxy_hands_out_a_ticket_with_the_password() {
    let server = started(Script::default()).await;
    let (status, body) = post(&server, "/nodes/pve1/qemu/100/vncproxy", "websocket=1").await;
    assert_eq!(status, 200);
    let d = &body["data"];
    let password = d["password"].as_str().unwrap();
    assert_eq!(password.len(), 8);
    assert!(password.chars().all(|c| c.is_ascii_graphic() && c != ':'));
    let ticket = d["ticket"].as_str().unwrap();
    assert!(
        ticket.starts_with(&format!("{password}:PVEVNC:")),
        "{ticket}"
    );
    let port: u16 = d["port"].as_str().unwrap().parse().unwrap();
    assert!((5900..=5999).contains(&port));
    assert_eq!(d["user"], TOKEN_ID);
    assert!(d["cert"]
        .as_str()
        .unwrap()
        .starts_with("-----BEGIN CERTIFICATE-----"));
    assert!(d["upid"].as_str().unwrap().contains(":vncproxy:100:"));
    // Two requests, two passwords.
    let (_, other) = post(&server, "/nodes/pve1/qemu/100/vncproxy", "websocket=1").await;
    assert_ne!(other["data"]["password"], d["password"]);
}

#[tokio::test]
async fn vncproxy_is_as_strict_about_parameters_as_proxmox() {
    let server = started(Script::default()).await;
    // A container takes width and height...
    let (status, _) = post(
        &server,
        "/nodes/pve1/lxc/200/vncproxy",
        "websocket=1&width=800&height=600",
    )
    .await;
    assert_eq!(status, 200);
    // ...nothing else: not generate-password, not an invented field.
    for form in ["websocket=1&generate-password=1", "websocket=1&bogus=1"] {
        let (status, body) = post(&server, "/nodes/pve1/lxc/200/vncproxy", form).await;
        assert_eq!(status, 400, "{form}");
        assert_eq!(body["message"], "Parameter verification failed.");
        assert!(body["errors"].is_object());
    }
    // A VM takes no size.
    let (status, body) = post(
        &server,
        "/nodes/pve1/qemu/100/vncproxy",
        "websocket=1&width=800",
    )
    .await;
    assert_eq!(status, 400);
    assert!(body["errors"]["width"]
        .as_str()
        .unwrap()
        .contains("additional properties"));
    // Limits: 16-4096 by 16-2160.
    for form in [
        "websocket=1&width=15&height=600",
        "websocket=1&width=4097&height=600",
        "websocket=1&width=700&height=2161",
        "websocket=1&width=wide",
    ] {
        let (status, _) = post(&server, "/nodes/pve1/lxc/200/vncproxy", form).await;
        assert_eq!(status, 400, "{form}");
    }
    let (status, _) = post(
        &server,
        "/nodes/pve1/lxc/200/vncproxy",
        "websocket=1&width=4096&height=2160",
    )
    .await;
    assert_eq!(status, 200);
    // The request log keeps the form fields.
    let log = server.requests();
    let first = log.iter().find(|r| r.path.ends_with("vncproxy")).unwrap();
    assert_eq!(first.param("websocket"), Some("1"));
    assert_eq!(
        log.iter()
            .filter(|r| r.param("width") == Some("800"))
            .count(),
        2
    );
}

#[tokio::test]
async fn vncproxy_needs_a_running_guest() {
    let server = started(Script::default()).await;
    let (status, body) = post(&server, "/nodes/pve1/qemu/101/vncproxy", "websocket=1").await;
    assert_eq!(
        (status, body["message"].as_str()),
        (500, Some("VM 101 not running"))
    );
}

#[tokio::test]
async fn an_old_server_leaves_out_the_password() {
    let server = started(Script {
        omit_password: true,
        ..Script::default()
    })
    .await;
    let (status, body) = post(&server, "/nodes/pve1/qemu/100/vncproxy", "websocket=1").await;
    assert_eq!(status, 200);
    assert!(body["data"].get("password").is_none());
    assert!(body["data"]["ticket"]
        .as_str()
        .unwrap()
        .starts_with("PVEVNC:"));
}

// ----- the console -----

type Ws = WebSocketStream<TlsStream<TcpStream>>;

/// `vncproxy`, then the `vncwebsocket` upgrade with those values.
async fn open_console(
    server: &TestPveServer,
    kind: &str,
    vmid: u32,
    form: &str,
) -> (Result<Ws, u16>, String) {
    let (status, body) = post(server, &format!("/nodes/pve1/{kind}/{vmid}/vncproxy"), form).await;
    assert_eq!(status, 200, "{body}");
    let password = body["data"]["password"].as_str().unwrap().to_owned();
    let (port, ticket) = (
        body["data"]["port"].as_str().unwrap().to_owned(),
        body["data"]["ticket"].as_str().unwrap().to_owned(),
    );
    let ws = upgrade(
        server,
        kind,
        vmid,
        &port,
        &ticket,
        Some(&owner()),
        Some("binary"),
    )
    .await;
    (ws, password)
}

async fn upgrade(
    server: &TestPveServer,
    kind: &str,
    vmid: u32,
    port: &str,
    ticket: &str,
    token: Option<&str>,
    protocol: Option<&str>,
) -> Result<Ws, u16> {
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("port", port)
        .append_pair("vncticket", ticket)
        .finish();
    let url = format!(
        "wss://127.0.0.1:{}/api2/json/nodes/pve1/{kind}/{vmid}/vncwebsocket?{query}",
        server.port()
    );
    let mut req = url.into_client_request().unwrap();
    if let Some(token) = token {
        req.headers_mut()
            .insert("authorization", token.parse().unwrap());
    }
    if let Some(protocol) = protocol {
        req.headers_mut()
            .insert("sec-websocket-protocol", protocol.parse().unwrap());
    }
    match tokio_tungstenite::client_async(req, tls(server).await).await {
        Ok((ws, reply)) => {
            assert_eq!(reply.headers()["sec-websocket-protocol"], "binary");
            Ok(ws)
        }
        Err(tokio_tungstenite::tungstenite::Error::Http(reply)) => Err(reply.status().as_u16()),
        Err(other) => panic!("{other}"),
    }
}

/// A WebSocket read as the RFB byte stream it carries.
struct Wire {
    ws: Ws,
    buf: Vec<u8>,
}

impl Wire {
    async fn read(&mut self, n: usize) -> Vec<u8> {
        while self.buf.len() < n {
            match tokio::time::timeout(Duration::from_secs(5), self.ws.next())
                .await
                .expect("a frame in time")
            {
                Some(Ok(Message::Binary(b))) => self.buf.extend_from_slice(&b),
                other => panic!("expected a binary frame, got {other:?}"),
            }
        }
        self.buf.drain(..n).collect()
    }

    async fn send(&mut self, bytes: &[u8]) {
        self.ws
            .send(Message::Binary(bytes.to_vec().into()))
            .await
            .unwrap();
    }

    /// RFB 3.8 with security type 2 only; returns the `SecurityResult`
    /// (0 = accepted).
    async fn sign_in(&mut self, password: &str) -> u32 {
        assert_eq!(self.read(12).await, b"RFB 003.008\n");
        self.send(b"RFB 003.008\n").await;
        assert_eq!(self.read(2).await, [1, 2], "only VNC authentication");
        self.send(&[2]).await;
        let challenge: [u8; 16] = self.read(16).await.try_into().unwrap();
        self.send(&vnc_response(&challenge, password)).await;
        u32::from_be_bytes(self.read(4).await.try_into().unwrap())
    }

    /// ClientInit, then ServerInit's size and name.
    async fn desktop(&mut self) -> (u16, u16, String) {
        self.send(&[1]).await;
        let head = self.read(24).await;
        let name_len = u32::from_be_bytes(head[20..24].try_into().unwrap()) as usize;
        let name = self.read(name_len).await;
        (
            u16::from_be_bytes([head[0], head[1]]),
            u16::from_be_bytes([head[2], head[3]]),
            String::from_utf8(name).unwrap(),
        )
    }

    async fn ends(&mut self) -> bool {
        matches!(
            tokio::time::timeout(Duration::from_secs(5), self.ws.next())
                .await
                .expect("the console to end"),
            None | Some(Ok(Message::Close(_))) | Some(Err(_))
        )
    }
}

#[tokio::test]
async fn the_console_bridges_to_a_vnc_server_that_wants_the_password() {
    let server = started(Script::default()).await;
    let (ws, password) = open_console(&server, "qemu", 100, "websocket=1").await;
    let mut wire = Wire {
        ws: ws.unwrap(),
        buf: Vec::new(),
    };
    assert_eq!(wire.sign_in(&password).await, 0);
    let (w, h, name) = wire.desktop().await;
    assert_eq!((w, h, name.as_str()), (1024, 768, "web-01"));
    assert_eq!(server.log().websockets, 1);
}

#[tokio::test]
async fn the_wrong_vnc_password_is_refused_inside_the_console() {
    let server = started(Script::default()).await;
    let (ws, _) = open_console(&server, "qemu", 100, "websocket=1").await;
    let mut wire = Wire {
        ws: ws.unwrap(),
        buf: Vec::new(),
    };
    assert_eq!(wire.sign_in("not-it!!").await, 1);
}

#[tokio::test]
async fn a_container_console_opens_at_the_requested_size() {
    let server = started(Script::default()).await;
    let (ws, password) =
        open_console(&server, "lxc", 200, "websocket=1&width=640&height=480").await;
    let mut wire = Wire {
        ws: ws.unwrap(),
        buf: Vec::new(),
    };
    assert_eq!(wire.sign_in(&password).await, 0);
    let (w, h, name) = wire.desktop().await;
    assert_eq!((w, h, name.as_str()), (640, 480, "dns"));
}

#[tokio::test]
async fn the_upgrade_checks_ticket_port_token_and_subprotocol() {
    let server = started(Script::default()).await;
    let proxy = |vmid: u32| {
        let server = &server;
        async move {
            let (_, body) = post(
                server,
                &format!("/nodes/pve1/qemu/{vmid}/vncproxy"),
                "websocket=1",
            )
            .await;
            (
                body["data"]["port"].as_str().unwrap().to_owned(),
                body["data"]["ticket"].as_str().unwrap().to_owned(),
            )
        }
    };
    let (port, ticket) = proxy(100).await;
    let other_port = if port == "5999" { "5900" } else { "5999" };
    let token = owner();
    // Wrong token, no token, a wrong ticket, port or guest: 401, and none of
    // them uses the ticket up.
    assert_eq!(
        upgrade(&server, "qemu", 100, &port, &ticket, None, Some("binary"))
            .await
            .err(),
        Some(401)
    );
    assert_eq!(
        upgrade(
            &server,
            "qemu",
            100,
            &port,
            &ticket,
            Some("PVEAPIToken=halo@pve!test=nope"),
            Some("binary")
        )
        .await
        .err(),
        Some(401)
    );
    assert_eq!(
        upgrade(
            &server,
            "qemu",
            100,
            &port,
            "made:PVEVNC:up",
            Some(&token),
            Some("binary")
        )
        .await
        .err(),
        Some(401)
    );
    assert_eq!(
        upgrade(
            &server,
            "qemu",
            100,
            other_port,
            &ticket,
            Some(&token),
            Some("binary")
        )
        .await
        .err(),
        Some(401)
    );
    assert_eq!(
        upgrade(
            &server,
            "qemu",
            101,
            &port,
            &ticket,
            Some(&token),
            Some("binary")
        )
        .await
        .err(),
        Some(401)
    );
    // Out-of-range port or a ticket over 512 characters: 400.
    assert_eq!(
        upgrade(
            &server,
            "qemu",
            100,
            "80",
            &ticket,
            Some(&token),
            Some("binary")
        )
        .await
        .err(),
        Some(400)
    );
    assert_eq!(
        upgrade(
            &server,
            "qemu",
            100,
            &port,
            &"x".repeat(513),
            Some(&token),
            Some("binary")
        )
        .await
        .err(),
        Some(400)
    );
    // The subprotocol is required.
    assert_eq!(
        upgrade(&server, "qemu", 100, &port, &ticket, Some(&token), None)
            .await
            .err(),
        Some(400)
    );
    // The ticket still works, once.
    assert!(upgrade(
        &server,
        "qemu",
        100,
        &port,
        &ticket,
        Some(&token),
        Some("binary")
    )
    .await
    .is_ok());
    assert_eq!(
        upgrade(
            &server,
            "qemu",
            100,
            &port,
            &ticket,
            Some(&token),
            Some("binary")
        )
        .await
        .err(),
        Some(401)
    );
    assert_eq!(server.log().websockets, 1);
}

#[tokio::test]
async fn a_scripted_upgrade_failure_is_returned() {
    let server = started(Script {
        fail: vec![(Step::VncWebSocket, 500)],
        ..Script::default()
    })
    .await;
    let (ws, _) = open_console(&server, "qemu", 100, "websocket=1").await;
    assert_eq!(ws.err(), Some(500));
}

#[tokio::test]
async fn a_ping_gets_a_pong_and_a_close_ends_the_console() {
    let server = started(Script::default()).await;
    let (ws, _) = open_console(&server, "qemu", 100, "websocket=1").await;
    let mut wire = Wire {
        ws: ws.unwrap(),
        buf: Vec::new(),
    };
    assert_eq!(wire.read(12).await, b"RFB 003.008\n");
    wire.ws
        .send(Message::Ping(Bytes::from_static(b"hi")))
        .await
        .unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), wire.ws.next())
            .await
            .expect("a pong in time")
            .unwrap()
            .unwrap(),
        Message::Pong(Bytes::from_static(b"hi"))
    );
    wire.ws.close(None).await.unwrap();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), wire.ws.next())
            .await
            .expect("the peer to close in time"),
        None | Some(Ok(Message::Close(_)))
    ));
}

#[tokio::test]
async fn shutting_the_guest_down_cuts_its_console() {
    let server = started(Script::default()).await;
    let (ws, password) = open_console(&server, "qemu", 100, "websocket=1").await;
    let mut wire = Wire {
        ws: ws.unwrap(),
        buf: Vec::new(),
    };
    assert_eq!(wire.sign_in(&password).await, 0);
    let (ws, password) =
        open_console(&server, "lxc", 200, "websocket=1&width=320&height=200").await;
    let mut other = Wire {
        ws: ws.unwrap(),
        buf: Vec::new(),
    };
    assert_eq!(other.sign_in(&password).await, 0);

    post(&server, "/nodes/pve1/qemu/100/status/shutdown", "").await;
    assert!(wire.ends().await);
    // The existing console on the other guest still answers ClientInit.
    assert_eq!(other.desktop().await.2, "dns");
}

#[tokio::test]
async fn a_reboot_cuts_the_console_only_when_scripted() {
    let server = started(Script::default()).await;
    let (ws, password) =
        open_console(&server, "lxc", 200, "websocket=1&width=320&height=200").await;
    let mut wire = Wire {
        ws: ws.unwrap(),
        buf: Vec::new(),
    };
    assert_eq!(wire.sign_in(&password).await, 0);
    post(&server, "/nodes/pve1/lxc/200/status/reboot", "").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    // Still there: the VNC side answers.
    assert_eq!(wire.desktop().await.2, "dns");

    server.update_script(|s| s.drop_ws_on_reboot = true);
    let (ws, password) =
        open_console(&server, "lxc", 200, "websocket=1&width=320&height=200").await;
    let mut wire = Wire {
        ws: ws.unwrap(),
        buf: Vec::new(),
    };
    assert_eq!(wire.sign_in(&password).await, 0);
    post(&server, "/nodes/pve1/lxc/200/status/reboot", "").await;
    assert!(wire.ends().await);
    assert_eq!(server.power(CT_RUNNING), Some(Power::Running));
    // A new console works straight away.
    let (ws, _) = open_console(&server, "lxc", 200, "websocket=1&width=320&height=200").await;
    assert!(ws.is_ok());
}

#[tokio::test]
async fn drop_connections_cuts_consoles() {
    let server = started(Script::default()).await;
    let (ws, password) = open_console(&server, "qemu", 100, "websocket=1").await;
    let mut wire = Wire {
        ws: ws.unwrap(),
        buf: Vec::new(),
    };
    assert_eq!(wire.sign_in(&password).await, 0);
    server.drop_connections();
    assert!(wire.ends().await);
}

// ----- certificate, log -----

#[tokio::test]
async fn rotating_the_certificate_changes_it_for_new_connections() {
    let server = started(Script::default()).await;
    let before = (server.certificate(), server.certificate_fingerprint());
    assert_eq!(before.1.len(), 32 * 3 - 1);
    let old = connector(before.0.clone());
    server.rotate_cert();
    assert_ne!(server.certificate(), before.0);
    assert_ne!(server.certificate_fingerprint(), before.1);
    // The server now presents the new one: the old one no longer verifies.
    let tcp = TcpStream::connect(("127.0.0.1", server.port()))
        .await
        .unwrap();
    assert!(old
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
        .is_err());
    assert_eq!(
        get(&server, "/nodes/pve1/qemu/100/status/current").await.0,
        200
    );
}

#[tokio::test]
async fn the_log_records_requests_and_keeps_secrets_out() {
    let server = started(Script::default()).await;
    get(&server, "/nodes/pve1/qemu/100/status/current").await;
    call(
        &server,
        "GET",
        "/nodes/pve1/qemu/100/status/current",
        Some("PVEAPIToken=halo@pve!test=wrong-secret"),
        "",
    )
    .await;
    call(
        &server,
        "GET",
        "/nodes/pve1/qemu/100/status/current",
        None,
        "",
    )
    .await;
    let (_, body) = post(&server, "/nodes/pve1/qemu/100/vncproxy", "websocket=1").await;
    let (port, ticket) = (
        body["data"]["port"].as_str().unwrap().to_owned(),
        body["data"]["ticket"].as_str().unwrap().to_owned(),
    );
    let password = body["data"]["password"].as_str().unwrap().to_owned();
    assert!(upgrade(
        &server,
        "qemu",
        100,
        &port,
        &ticket,
        Some(&owner()),
        Some("binary")
    )
    .await
    .is_ok());

    let log = server.log();
    assert!(log.connections >= 5);
    let r = &log.requests;
    assert_eq!(
        (
            r[0].method.as_str(),
            r[0].path.as_str(),
            r[0].status,
            r[0].token_id.as_deref()
        ),
        (
            "GET",
            "/nodes/pve1/qemu/100/status/current",
            200,
            Some(TOKEN_ID)
        )
    );
    assert_eq!(
        (r[1].status, r[1].token_id.as_deref()),
        (401, Some(TOKEN_ID))
    );
    assert_eq!((r[2].status, r[2].token_id.clone()), (401, None));
    assert_eq!(r[4].path, "/nodes/pve1/qemu/100/vncwebsocket");
    assert_eq!(
        (r[4].status, r[4].param("port")),
        (101, Some(port.as_str()))
    );
    let report = log.report();
    assert!(
        report.contains("GET /nodes/pve1/qemu/100/status/current 200 halo@pve!test\n"),
        "{report}"
    );
    assert!(
        report.contains("POST /nodes/pve1/qemu/100/vncproxy 200 halo@pve!test websocket=1\n"),
        "{report}"
    );
    assert!(
        report.contains("GET /nodes/pve1/qemu/100/status/current 401 -\n"),
        "{report}"
    );
    assert!(report.ends_with("websockets 1\n"), "{report}");
    for secret in [TOKEN_SECRET, "wrong-secret", &ticket, &password] {
        assert!(!report.contains(secret) && !format!("{log:?}").contains(secret));
    }
}
