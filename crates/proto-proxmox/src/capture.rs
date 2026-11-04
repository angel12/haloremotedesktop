//! Redaction for recorded Proxmox replies (feature `capture`): the fixtures keep
//! Proxmox's keys, types and structure but no ticket, password, task id,
//! certificate or token id.

use serde_json::Value;

/// What a secret is replaced with.
pub const REDACTED: &str = "<redacted>";

/// Keys whose string values are always secret.
const SECRET_KEYS: [&str; 4] = ["ticket", "password", "upid", "cert"];

/// Markers that make any string secret.
const SECRET_MARKERS: [&str; 3] = ["PVEVNC:", "PVE:", "UPID:"];

/// Redacts a JSON reply and pretty-prints it. `token_id` is replaced wherever
/// it appears inside a string. `None` if the body isn't JSON.
pub fn redact(body: &[u8], token_id: &str) -> Option<String> {
    let mut value: Value = serde_json::from_slice(body).ok()?;
    walk(&mut value, token_id);
    serde_json::to_string_pretty(&value).ok().map(|t| t + "\n")
}

fn walk(value: &mut Value, token_id: &str) {
    match value {
        Value::Object(map) => {
            for (key, v) in map.iter_mut() {
                if SECRET_KEYS.contains(&key.as_str()) && v.is_string() {
                    *v = Value::String(REDACTED.into());
                } else {
                    walk(v, token_id);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| walk(v, token_id)),
        Value::String(s) => {
            if SECRET_MARKERS.iter().any(|m| s.contains(m)) {
                *s = REDACTED.into();
            } else if !token_id.is_empty() && s.contains(token_id) {
                *s = s.replace(token_id, REDACTED);
            }
        }
        _ => {}
    }
}
