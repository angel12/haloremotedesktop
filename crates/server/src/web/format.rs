//! How the pages show times, sizes and ids.

use chrono::DateTime;
use uuid::Uuid;

/// `2023-11-14 22:13 UTC`; times are shown in UTC.
pub fn when(unix_secs: i64) -> String {
    DateTime::from_timestamp(unix_secs, 0)
        .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|| unix_secs.to_string())
}

/// [`when`], or `never` / a dash for `None`.
pub fn when_opt(unix_secs: Option<i64>, none: &str) -> String {
    unix_secs.map_or_else(|| none.to_string(), when)
}

/// `512 B`, `1.5 KiB`, `12.0 MiB`, …
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// A vault's short id: the first 8 hex digits of its UUID.
pub fn short_id(id: Uuid) -> String {
    id.simple().to_string()[..8].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(when(1_700_000_000), "2023-11-14 22:13 UTC");
        assert_eq!(when_opt(None, "never"), "never");
        assert_eq!(size(0), "0 B");
        assert_eq!(size(1023), "1023 B");
        assert_eq!(size(1536), "1.5 KiB");
        assert_eq!(size(16 * 1024 * 1024), "16.0 MiB");
        let id = Uuid::parse_str("0123abcd-0000-4000-8000-000000000000").unwrap();
        assert_eq!(short_id(id), "0123abcd");
    }
}
