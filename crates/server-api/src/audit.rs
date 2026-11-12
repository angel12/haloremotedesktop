//! Wire types of the user-visible activity log.

use serde::{Deserialize, Serialize};

/// One line of a user's own activity (`GET /me/activity`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityEvent {
    /// Position in the audit log.
    pub seq: u64,
    /// Unix seconds.
    pub time: i64,
    /// The event name, e.g. `signin.ok`.
    pub event: String,
    /// The device it came from, when known.
    pub device_name: Option<String>,
    /// The address it came from, when known.
    pub ip: Option<String>,
    /// A short English summary; never carries secrets.
    pub summary: String,
}

/// A page of [`ActivityEvent`]s, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityPage {
    pub events: Vec<ActivityEvent>,
    /// True when older events remain.
    pub more: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_page_shape() {
        let page = ActivityPage {
            events: vec![ActivityEvent {
                seq: 7,
                time: 100,
                event: "signin.ok".into(),
                device_name: Some("Laptop".into()),
                ip: None,
                summary: "Signed in".into(),
            }],
            more: true,
        };
        let value = serde_json::to_value(&page).unwrap();
        assert_eq!(
            value,
            serde_json::json!({ "events": [{
                "seq": 7, "time": 100, "event": "signin.ok",
                "device_name": "Laptop", "ip": null, "summary": "Signed in"
            }], "more": true })
        );
        assert_eq!(serde_json::from_value::<ActivityPage>(value).unwrap(), page);
    }
}
