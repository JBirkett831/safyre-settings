//! The time shown in the middle of the home screen.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// "3:42 PM": 12-hour, no leading zero on the hour.
pub fn twelve_hour(h: u32, mi: u32) -> String {
    let half = if h < 12 { "AM" } else { "PM" };
    let h12 = match h % 12 {
        0 => 12,
        n => n,
    };
    format!("{h12}:{mi:02} {half}")
}

/// "15:42" (as `date +%H:%M` prints it) to (15, 42).
pub fn parse_hm(text: &str) -> Option<(u32, u32)> {
    let (h, m) = text.trim().split_once(':')?;
    let (h, m) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some((h, m))
}

/// The local hour and minute now (`date` knows the time zone).
pub fn local_now() -> Option<(u32, u32)> {
    let out = std::process::Command::new("date")
        .arg("+%H:%M")
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| parse_hm(&String::from_utf8_lossy(&out.stdout)))
        .flatten()
}

/// How long until the next whole minute (the same moment in every zone).
pub fn next_minute(now: SystemTime) -> Duration {
    let ms = now
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    Duration::from_millis(60_000 - ms % 60_000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn twelve_hour_times() {
        assert_eq!(twelve_hour(0, 5), "12:05 AM");
        assert_eq!(twelve_hour(9, 7), "9:07 AM");
        assert_eq!(twelve_hour(12, 0), "12:00 PM");
        assert_eq!(twelve_hour(15, 42), "3:42 PM");
        assert_eq!(twelve_hour(23, 59), "11:59 PM");
    }

    #[test]
    fn next_minute_waits_for_the_boundary() {
        let t = UNIX_EPOCH + Duration::from_millis(60_000 * 5 + 12_500);
        assert_eq!(next_minute(t), Duration::from_millis(47_500));
        let on = UNIX_EPOCH + Duration::from_secs(120);
        assert_eq!(next_minute(on), Duration::from_secs(60));
    }

    #[test]
    fn date_output_is_parsed() {
        assert_eq!(parse_hm("15:42\n"), Some((15, 42)));
        assert_eq!(parse_hm("garbage"), None);
        assert_eq!(parse_hm("25:00"), None);
    }
}
