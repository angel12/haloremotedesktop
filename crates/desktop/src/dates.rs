//! Times for people to read, in this computer's time zone.

use chrono::{Local, TimeZone};

/// "12 Nov 2026".
pub fn day(secs: i64) -> String {
    Local
        .timestamp_opt(secs, 0)
        .single()
        .map_or_else(String::new, |t| t.format("%-d %b %Y").to_string())
}

/// "12 Nov 2026, 14:03".
pub fn stamp(secs: i64) -> String {
    Local
        .timestamp_opt(secs, 0)
        .single()
        .map_or_else(String::new, |t| t.format("%-d %b %Y, %H:%M").to_string())
}

/// "2 hours ago".
pub fn ago(secs: i64) -> String {
    let unit = |n: i64, name: &str| format!("{n} {name}{} ago", if n == 1 { "" } else { "s" });
    match Local::now().timestamp() - secs {
        ..=59 => "just now".into(),
        s @ 60..=3599 => unit(s / 60, "minute"),
        s @ 3600..=86_399 => unit(s / 3600, "hour"),
        s => unit(s / 86_400, "day"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readable_times() {
        let noon = Local
            .with_ymd_and_hms(2026, 11, 12, 14, 3, 0)
            .unwrap()
            .timestamp();
        assert_eq!(day(noon), "12 Nov 2026");
        assert_eq!(stamp(noon), "12 Nov 2026, 14:03");
        assert_eq!(ago(Local::now().timestamp() - 7200), "2 hours ago");
        assert_eq!(ago(Local::now().timestamp()), "just now");
    }
}
