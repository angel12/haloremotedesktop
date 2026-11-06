//! Guards the merge rules against the real model types: every tagged object
//! (one that picks a variant by a `type`, `kind` or `protocol` key) must be
//! merged whole, or be one whose variant never changes after creation.
use halo_core_model::{
    Credential, CredentialSecret, Endpoint, GuestKind, Node, Protocol, ProtocolSettings,
    ProxmoxGuest, SecretText,
};
use halo_core_sync::{Rules, CREDENTIAL_RULES, NODE_RULES};
use serde_json::Value;
use uuid::Uuid;

/// Tagged objects whose variant is fixed when the record or entry is created.
const NEVER_CHANGING: &[&str] = &["/kind", "/kind/endpoints/*/settings"];

fn matches(pattern: &str, path: &str) -> bool {
    let p: Vec<&str> = pattern.split('/').collect();
    let q: Vec<&str> = path.split('/').collect();
    p.len() == q.len() && p.iter().zip(&q).all(|(a, b)| *a == "*" || a == b)
}

fn tagged_paths(v: &Value, path: &str, out: &mut Vec<String>) {
    if let Value::Object(o) = v {
        if o.contains_key("mode") {
            return; // Inheritable / CredRef: always one unit.
        }
        if ["type", "kind", "protocol"]
            .iter()
            .any(|k| o.get(*k).is_some_and(Value::is_string))
        {
            out.push(path.to_owned());
        }
        for (k, child) in o {
            tagged_paths(child, &format!("{path}/{k}"), out);
        }
    }
}

fn check(rules: &Rules, v: &Value) {
    let mut paths = Vec::new();
    tagged_paths(v, "", &mut paths);
    for p in paths {
        let ok = rules.atomic.iter().any(|a| matches(a, &p))
            || NEVER_CHANGING.iter().any(|n| matches(n, &p));
        assert!(ok, "tagged object at {p} would merge field by field");
    }
}

#[test]
fn hosts_with_every_protocol_and_folders_follow_the_rules() {
    let mut host = Node::new_host("h", None, "V", "10.0.0.1");
    for p in [
        Protocol::Rdp,
        Protocol::Ssh,
        Protocol::Vnc,
        Protocol::ScreenSharing,
        Protocol::Proxmox,
        Protocol::PiKvm,
    ] {
        host.as_host_mut()
            .unwrap()
            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(p)));
    }
    // A chosen guest carries a `kind` key, so it must be merged whole.
    for ep in host.as_host_mut().unwrap().endpoints.values_mut() {
        if let ProtocolSettings::Proxmox(s) = &mut ep.settings {
            s.guest = Some(ProxmoxGuest {
                node: "pve1".into(),
                vmid: 100,
                kind: GuestKind::Qemu,
                name: Some("web-01 (100)".into()),
            });
        }
    }
    check(&NODE_RULES, &serde_json::to_value(&host).unwrap());
    let folder = Node::new_folder("f", None, "V");
    check(&NODE_RULES, &serde_json::to_value(&folder).unwrap());
}

#[test]
fn credentials_follow_the_rules() {
    for secret in [
        CredentialSecret::Password {
            password: SecretText::new("pw"),
        },
        CredentialSecret::SshKey {
            private_key: SecretText::new("k"),
            passphrase: Some(SecretText::new("p")),
        },
        CredentialSecret::ApiToken {
            secret: SecretText::new("s"),
        },
    ] {
        let c = Credential {
            id: Uuid::new_v4(),
            name: "c".into(),
            username: "u".into(),
            domain: None,
            secret,
        };
        check(&CREDENTIAL_RULES, &serde_json::to_value(&c).unwrap());
    }
}
