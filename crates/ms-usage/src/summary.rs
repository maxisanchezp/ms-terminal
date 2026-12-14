use chrono::{DateTime, Days, NaiveDate, TimeZone};
use std::collections::HashMap;

use crate::model::{Tokens, UsageRecord};

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub name: String,
    pub tokens: Tokens,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelRow {
    pub name: String,
    pub today: Tokens,
    pub last_7_days: Tokens,
    pub tokens: Tokens,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DayPoint {
    pub date: NaiveDate,
    pub tokens: Tokens,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Summary {
    pub today: Tokens,
    pub last_7_days: Tokens,
    pub previous_7_days: Tokens,
    pub last_30_days: Tokens,
    pub by_model: Vec<ModelRow>,
    pub by_project: Vec<Row>,
    pub daily: Vec<DayPoint>,
}

pub struct Activity<'a> {
    pub active_days: usize,
    pub average_fresh_tokens: u64,
    pub peak: Option<&'a DayPoint>,
}

impl Summary {
    pub fn activity(&self) -> Activity<'_> {
        let active_days = self
            .daily
            .iter()
            .filter(|day| !day.tokens.is_zero())
            .count();
        let peak = self
            .daily
            .iter()
            .filter(|day| day.tokens.fresh() > 0)
            .max_by_key(|day| day.tokens.fresh());
        Activity {
            active_days,
            average_fresh_tokens: self
                .last_30_days
                .fresh()
                .checked_div(active_days as u64)
                .unwrap_or(0),
            peak,
        }
    }
}

const DAYS: usize = 30;
const UNKNOWN_PROJECT: &str = "(unknown)";

fn local_date<Tz: TimeZone>(ms: i64, tz: &Tz) -> Option<NaiveDate> {
    DateTime::from_timestamp_millis(ms).map(|d| d.with_timezone(tz).date_naive())
}

fn into_rows(map: HashMap<String, Tokens>) -> Vec<Row> {
    let mut rows: Vec<Row> = map
        .into_iter()
        .filter(|(_, t)| !t.is_zero())
        .map(|(name, tokens)| Row { name, tokens })
        .collect();
    rows.sort_by(|a, b| {
        b.tokens
            .fresh()
            .cmp(&a.tokens.fresh())
            .then_with(|| a.name.cmp(&b.name))
    });
    rows
}

pub fn summarize<Tz: TimeZone>(records: &[UsageRecord], now_ms: i64, tz: &Tz) -> Summary {
    let Some(today) = local_date(now_ms, tz) else {
        return Summary::default();
    };
    let mut daily: Vec<DayPoint> = (0..DAYS as u64)
        .rev()
        .filter_map(|back| today.checked_sub_days(Days::new(back)))
        .map(|date| DayPoint {
            date,
            tokens: Tokens::default(),
        })
        .collect();
    let mut summary = Summary::default();
    let mut by_model: HashMap<&str, ModelRow> = HashMap::new();
    let mut by_project: HashMap<String, Tokens> = HashMap::new();

    for r in records {
        let Some(date) = local_date(r.at_ms, tz) else {
            continue;
        };
        let date = date.min(today);
        let back = (today - date).num_days();
        if !(0..DAYS as i64).contains(&back) {
            continue;
        }
        if back == 0 {
            summary.today.add(&r.tokens);
        }
        if back < 7 {
            summary.last_7_days.add(&r.tokens);
        } else if back < 14 {
            summary.previous_7_days.add(&r.tokens);
        }
        summary.last_30_days.add(&r.tokens);
        if let Some(point) = daily.get_mut(DAYS - 1 - back as usize) {
            point.tokens.add(&r.tokens);
        }
        let model = by_model.entry(&r.model).or_default();
        model.tokens.add(&r.tokens);
        if back == 0 {
            model.today.add(&r.tokens);
        }
        if back < 7 {
            model.last_7_days.add(&r.tokens);
        }
        let project = r
            .project
            .clone()
            .unwrap_or_else(|| UNKNOWN_PROJECT.to_string());
        by_project.entry(project).or_default().add(&r.tokens);
    }
    summary.by_model = by_model
        .into_iter()
        .filter(|(_, model)| !model.tokens.is_zero())
        .map(|(name, mut model)| {
            model.name = name.to_owned();
            model
        })
        .collect();
    summary.by_model.sort_by(|a, b| {
        b.tokens
            .fresh()
            .cmp(&a.tokens.fresh())
            .then_with(|| a.name.cmp(&b.name))
    });
    summary.by_project = into_rows(by_project);
    summary.daily = daily;
    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, Utc};

    fn tz() -> FixedOffset {
        FixedOffset::west_opt(3 * 3600).unwrap()
    }

    fn ms(rfc: &str) -> i64 {
        DateTime::parse_from_rfc3339(rfc)
            .unwrap()
            .with_timezone(&Utc)
            .timestamp_millis()
    }

    fn now() -> i64 {
        ms("2026-12-05T02:00:00Z")
    }

    fn rec(at_ms: i64, model: &str, project: Option<&str>, input: u64) -> UsageRecord {
        UsageRecord {
            at_ms,
            model: model.into(),
            project: project.map(String::from),
            tokens: Tokens {
                input,
                ..Tokens::default()
            },
        }
    }

    fn days_back(n: i64) -> i64 {
        now() - n * 86_400_000
    }

    #[test]
    fn record_at_local_evening_counts_today() {
        let records = [
            rec(ms("2026-12-05T01:00:00Z"), "m", None, 10),
            rec(ms("2026-12-04T02:30:00Z"), "m", None, 5),
        ];
        let s = summarize(&records, now(), &tz());
        assert_eq!(s.today.input, 10);
        assert_eq!(s.last_7_days.input, 15);
    }

    #[test]
    fn seven_and_thirty_day_windows_are_inclusive() {
        let records = [
            rec(days_back(6), "m", None, 1),
            rec(days_back(7), "m", None, 10),
            rec(days_back(13), "m", None, 20),
            rec(days_back(14), "m", None, 40),
            rec(days_back(29), "m", None, 100),
            rec(days_back(30), "m", None, 1000),
        ];
        let s = summarize(&records, now(), &tz());
        assert_eq!(s.last_7_days.input, 1);
        assert_eq!(s.previous_7_days.input, 30);
        assert_eq!(s.last_30_days.input, 171);
    }

    #[test]
    fn daily_has_30_points_oldest_first() {
        let records = [rec(days_back(2), "m", None, 7)];
        let s = summarize(&records, now(), &tz());
        assert_eq!(s.daily.len(), 30);
        assert_eq!(
            s.daily[29].date,
            NaiveDate::from_ymd_opt(2026, 12, 4).unwrap()
        );
        assert_eq!(
            s.daily[0].date,
            NaiveDate::from_ymd_opt(2026, 11, 5).unwrap()
        );
        assert_eq!(s.daily[27].tokens.input, 7);
        assert!(s.daily[28].tokens.is_zero());
        assert!(s.daily.windows(2).all(|w| w[0].date < w[1].date));
    }

    #[test]
    fn activity_counts_usage_days_and_breaks_peak_ties_by_recency() {
        let mut cached = rec(days_back(3), "m", None, 0);
        cached.tokens.cache_read = 20;
        let s = summarize(
            &[
                rec(days_back(2), "m", None, 12),
                rec(days_back(1), "m", None, 12),
                rec(days_back(30), "m", None, 1000),
                cached,
            ],
            now(),
            &tz(),
        );
        let activity = s.activity();
        assert_eq!(activity.active_days, 3);
        assert_eq!(activity.average_fresh_tokens, 8);
        assert_eq!(
            activity.peak.unwrap().date,
            local_date(days_back(1), &tz()).unwrap()
        );
        let empty = Summary::default();
        assert_eq!(empty.activity().average_fresh_tokens, 0);
        assert!(empty.activity().peak.is_none());
    }

    #[test]
    fn rows_sorted_by_fresh_then_name_and_unknown_project() {
        let records = [
            rec(now(), "b", Some("/p/x"), 5),
            rec(now(), "a", Some("/p/x"), 5),
            rec(now(), "c", None, 9),
            rec(now(), "zero", Some("/p/z"), 0),
        ];
        let s = summarize(&records, now(), &tz());
        let models: Vec<_> = s.by_model.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(models, ["c", "a", "b"]);
        let projects: Vec<_> = s.by_project.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(projects, ["/p/x", "(unknown)"]);
        assert_eq!(s.by_project[0].tokens.input, 10);
    }

    #[test]
    fn model_windows_count_only_the_matching_model_and_dates() {
        let s = summarize(
            &[
                rec(now(), "a", None, 10),
                rec(days_back(6), "a", None, 20),
                rec(days_back(7), "a", None, 40),
                rec(days_back(30), "a", None, 1000),
                rec(now(), "b", None, 5),
            ],
            now(),
            &tz(),
        );
        let a = &s.by_model[0];
        assert_eq!(a.name, "a");
        assert_eq!(
            [a.today.input, a.last_7_days.input, a.tokens.input],
            [10, 30, 70]
        );
        assert_eq!(s.by_model[1].today.input, 5);
    }

    #[test]
    fn future_record_counts_as_today() {
        let records = [rec(now() + 3 * 86_400_000, "m", None, 4)];
        let s = summarize(&records, now(), &tz());
        assert_eq!(s.today.input, 4);
        assert_eq!(s.daily[29].tokens.input, 4);
    }
}
