//! Pure text formatting for the usage view.

use std::path::Path;

use chrono::NaiveDate;
use ms_usage::LimitStatus;

/// `1234` -> `"1.2K"`; one decimal, a trailing `.0` dropped.
pub fn format_tokens(n: u64) -> String {
    if n < 1000 {
        return n.to_string();
    }
    let mut value = n as f64;
    for suffix in ["K", "M", "B"] {
        value /= 1000.0;
        let tenths = (value * 10.0).round() as u64;
        // 999_999 rounds to 1000.0K: that is 1M, so go up a unit.
        if tenths < 10_000 || suffix == "B" {
            return if tenths.is_multiple_of(10) {
                format!("{}{suffix}", tenths / 10)
            } else {
                format!("{}.{}{suffix}", tenths / 10, tenths % 10)
            };
        }
    }
    unreachable!("the loop returns on its last unit")
}

/// Time left until a limit resets.
pub fn format_countdown(secs: i64) -> String {
    match secs {
        s if s <= 0 => "now".to_string(),
        s if s < 60 => "<1m".to_string(),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86400 => format!("{}h {}m", s / 3600, s % 3600 / 60),
        s => format!("{}d {}h", s / 86400, s % 86400 / 3600),
    }
}

/// `"Dec 5"`.
pub fn day_label(d: NaiveDate) -> String {
    d.format("%b %-d").to_string()
}

/// The one-line state of a limit window.
pub fn limit_line(s: &LimitStatus) -> String {
    match s {
        LimitStatus::Active {
            used_percent,
            resets_in_s: Some(secs),
        } => format!(
            "{:.0}% used · resets in {}",
            used_percent,
            format_countdown(*secs)
        ),
        LimitStatus::Active { used_percent, .. } => format!("{used_percent:.0}% used"),
        LimitStatus::Expired => "Window has reset; waiting for new data".to_string(),
    }
}

/// Replace a leading home directory with `~`.
pub fn tilde(path: &str, home: Option<&Path>) -> String {
    let Some(home) = home else {
        return path.to_string();
    };
    match Path::new(path).strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::prelude::v1::test;

    use super::*;

    #[test]
    fn format_tokens_cases() {
        for (n, want) in [
            (0, "0"),
            (999, "999"),
            (1000, "1K"),
            (1234, "1.2K"),
            (1_234_567, "1.2M"),
            (6_110_000, "6.1M"),
            (1_060_000_000, "1.1B"),
        ] {
            assert_eq!(format_tokens(n), want, "{n}");
        }
    }

    #[test]
    fn format_countdown_cases() {
        for (s, want) in [
            (-5, "now"),
            (0, "now"),
            (1, "<1m"),
            (59, "<1m"),
            (60, "1m"),
            (2700, "45m"),
            (3600, "1h 0m"),
            (3 * 3600 + 12 * 60, "3h 12m"),
            (86400, "1d 0h"),
            (2 * 86400 + 4 * 3600, "2d 4h"),
        ] {
            assert_eq!(format_countdown(s), want, "{s}");
        }
    }

    #[test]
    fn day_label_case() {
        let d = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        assert_eq!(day_label(d), "Dec 5");
    }

    #[test]
    fn limit_line_cases() {
        let active = |p, r| LimitStatus::Active {
            used_percent: p,
            resets_in_s: r,
        };
        assert_eq!(
            limit_line(&active(42.0, Some(3 * 3600 + 12 * 60))),
            "42% used · resets in 3h 12m"
        );
        assert_eq!(limit_line(&active(41.6, None)), "42% used");
        assert_eq!(
            limit_line(&LimitStatus::Expired),
            "Window has reset; waiting for new data"
        );
    }

    #[test]
    fn tilde_cases() {
        let home = Path::new("/home/u");
        assert_eq!(tilde("/home/u/proj/x", Some(home)), "~/proj/x");
        assert_eq!(tilde("/home/u", Some(home)), "~");
        assert_eq!(tilde("/home/user2/x", Some(home)), "/home/user2/x");
        assert_eq!(tilde("/etc/x", Some(home)), "/etc/x");
        assert_eq!(tilde("/home/u/x", None), "/home/u/x");
    }
}
