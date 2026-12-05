use crate::model::LimitWindow;

#[derive(Clone, Debug, PartialEq)]
pub enum LimitStatus {
    Active {
        used_percent: f64,
        resets_in_s: Option<i64>,
    },
    Expired,
}

pub fn limit_status(w: &LimitWindow, now_s: i64) -> LimitStatus {
    match w.resets_at_s {
        Some(at) if at <= now_s => LimitStatus::Expired,
        at => LimitStatus::Active {
            used_percent: w.used_percent.clamp(0.0, 100.0),
            resets_in_s: at.map(|at| at - now_s),
        },
    }
}

pub fn window_label(window_minutes: u64) -> String {
    match window_minutes {
        300 => "5 hours".to_string(),
        1440 => "Daily".to_string(),
        10080 => "Weekly".to_string(),
        n if n > 0 && n % 60 == 0 => format!("{} hours", n / 60),
        n => format!("{n} minutes"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(used: f64, resets: Option<i64>) -> LimitWindow {
        LimitWindow {
            label: "x".into(),
            used_percent: used,
            resets_at_s: resets,
        }
    }

    #[test]
    fn limit_status_expired_and_clamped() {
        assert_eq!(
            limit_status(&window(140.0, Some(2000)), 1000),
            LimitStatus::Active {
                used_percent: 100.0,
                resets_in_s: Some(1000)
            }
        );
        assert_eq!(
            limit_status(&window(-5.0, None), 1000),
            LimitStatus::Active {
                used_percent: 0.0,
                resets_in_s: None
            }
        );
        assert_eq!(
            limit_status(&window(10.0, Some(1000)), 1000),
            LimitStatus::Expired
        );
        assert_eq!(
            limit_status(&window(10.0, Some(999)), 1000),
            LimitStatus::Expired
        );
    }

    #[test]
    fn window_label_values() {
        assert_eq!(window_label(300), "5 hours");
        assert_eq!(window_label(1440), "Daily");
        assert_eq!(window_label(10080), "Weekly");
        assert_eq!(window_label(120), "2 hours");
        assert_eq!(window_label(45), "45 minutes");
        assert_eq!(window_label(0), "0 minutes");
    }
}
