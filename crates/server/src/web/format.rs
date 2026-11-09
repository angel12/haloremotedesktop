//! How the pages show times.

use chrono::DateTime;

/// `2023-11-14 22:13 UTC`; times are shown in UTC.
pub fn when(unix_secs: i64) -> String {
    DateTime::from_timestamp(unix_secs, 0)
        .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|| unix_secs.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_utc() {
        assert_eq!(when(1_700_000_000), "2023-11-14 22:13 UTC");
    }
}
