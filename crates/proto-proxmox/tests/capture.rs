//! Recorded fixtures must carry no secret: run the redaction on the test
//! server's real bodies.
#![cfg(feature = "capture")]

use halo_proto_proxmox::capture::{redact, REDACTED};
use halo_proto_proxmox::{Api, ApiToken};
use halo_proxmox_testserver::{Script, TestPveServer, TOKEN_ID, TOKEN_SECRET};

#[tokio::test]
async fn redaction_leaves_no_secret_in_the_servers_replies() {
    let server = TestPveServer::start(Script::default()).await;
    let api = Api::new(
        "127.0.0.1",
        server.port(),
        ApiToken::new(TOKEN_ID, TOKEN_SECRET),
        server.certificate_fingerprint(),
    );
    let raw_proxy = api
        .post_raw("/nodes/pve1/qemu/100/vncproxy", "websocket=1")
        .await
        .unwrap();
    let upid = api
        .post_raw("/nodes/pve1/qemu/101/status/start", "")
        .await
        .unwrap();
    let bodies = [
        raw_proxy.clone(),
        upid,
        api.get_raw("/nodes/pve1/qemu/100/status/current")
            .await
            .unwrap(),
        api.get_raw("/cluster/resources?type=vm").await.unwrap(),
    ];

    let parsed: serde_json::Value = serde_json::from_slice(&raw_proxy).unwrap();
    let secrets: Vec<String> = ["ticket", "password", "cert"]
        .iter()
        .map(|k| parsed["data"][k].as_str().unwrap().to_owned())
        .collect();
    for body in &bodies {
        let text = redact(body, TOKEN_ID).unwrap();
        for secret in &secrets {
            assert!(!text.contains(secret.as_str()), "{text}");
        }
        for marker in ["PVEVNC:", "UPID:", TOKEN_ID, TOKEN_SECRET] {
            assert!(!text.contains(marker), "{marker} in {text}");
        }
        // Structure survives: same keys, same shape.
        let before: serde_json::Value = serde_json::from_slice(body).unwrap();
        let after: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(shape(&before), shape(&after));
    }
    let text = redact(&raw_proxy, TOKEN_ID).unwrap();
    assert!(text.contains(REDACTED));
    assert!(text.contains("\"port\""));
}

#[test]
fn a_token_id_inside_text_is_replaced_and_other_text_kept() {
    let body = br#"{"data":{"user":"halo@pve!test","note":"owner halo@pve!test here","n":5}}"#;
    let text = redact(body, "halo@pve!test").unwrap();
    assert!(!text.contains("halo@pve!test"), "{text}");
    assert!(text.contains("owner <redacted> here"));
    assert!(text.contains("\"n\": 5"));
}

#[test]
fn a_body_that_is_not_json_is_not_saved() {
    assert_eq!(redact(b"<html>", "x"), None);
}

/// The JSON with every string and number blanked, so keys and types remain.
fn shape(v: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match v {
        Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), shape(v))).collect()),
        Value::Array(a) => Value::Array(a.iter().map(shape).collect()),
        Value::String(_) => Value::String(String::new()),
        Value::Number(_) => Value::Number(0.into()),
        other => other.clone(),
    }
}
