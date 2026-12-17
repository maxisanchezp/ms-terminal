//! Codex provider: `~/.codex/sessions/YYYY/MM/DD/*.jsonl`.

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::PathBuf;

use chrono::DateTime;
use serde::Deserialize;

use crate::discover::discover;
use crate::{
    Availability, LimitWindow, Provider, TailOutcome, TailState, Tokens, Tool, UsageRecord,
    read_appended, window_label,
};

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    payload: Option<Payload>,
}

#[derive(Deserialize)]
struct Payload {
    #[serde(rename = "type")]
    kind: Option<String>,
    cwd: Option<String>,
    model: Option<String>,
    info: Option<Info>,
    rate_limits: Option<RateLimits>,
}

#[derive(Deserialize)]
struct Info {
    total_token_usage: Option<Totals>,
}

/// Cumulative counters of one session; a null leaf counts as 0.
#[derive(Deserialize, Default, Clone, Copy)]
struct Totals {
    input_tokens: Option<u64>,
    cached_input_tokens: Option<u64>,
    cache_write_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

impl Totals {
    fn fields(&self) -> [u64; 4] {
        [
            self.input_tokens.unwrap_or(0),
            self.cached_input_tokens.unwrap_or(0),
            self.cache_write_input_tokens.unwrap_or(0),
            self.output_tokens.unwrap_or(0),
        ]
    }

    /// Tokens consumed since `previous`. A decreased counter means the session restarted.
    fn delta_since(&self, previous: &Totals) -> Tokens {
        let (now, before) = (self.fields(), previous.fields());
        let restarted = now.iter().zip(&before).any(|(n, b)| n < b);
        let [input, cached, write, output] = if restarted {
            now
        } else {
            [0, 1, 2, 3].map(|i| now[i] - before[i])
        };
        Tokens {
            input: input.saturating_sub(cached).saturating_sub(write),
            output,
            cache_read: cached,
            cache_write: write,
        }
    }
}

#[derive(Deserialize)]
struct RateLimits {
    limit_id: Option<String>,
    primary: Option<RawWindow>,
    secondary: Option<RawWindow>,
}

#[derive(Deserialize)]
struct RawWindow {
    used_percent: Option<f64>,
    window_minutes: Option<u64>,
    resets_at: Option<i64>,
}

impl RawWindow {
    fn into_limit(self) -> Option<LimitWindow> {
        Some(LimitWindow {
            label: window_label(self.window_minutes.filter(|minutes| *minutes > 0)?),
            used_percent: self.used_percent?,
            resets_at_s: Some(self.resets_at?),
        })
    }
}

/// Everything derived from one session file; dropped as a unit.
#[derive(Default)]
struct Derived {
    model: Option<String>,
    project: Option<String>,
    last: Totals,
    records: Vec<UsageRecord>,
    /// Newest rate-limit snapshot in this file, with its timestamp in ms.
    rate: Option<(i64, Vec<LimitWindow>)>,
}

impl Derived {
    fn apply(&mut self, line: &[u8]) {
        const NEEDLES: [&[u8]; 3] = [b"session_meta", b"turn_context", b"token_count"];
        if !NEEDLES
            .iter()
            .any(|n| line.windows(n.len()).any(|w| w == *n))
        {
            return;
        }
        let Ok(parsed) = serde_json::from_slice::<Line>(line) else {
            return;
        };
        let (Some(kind), Some(payload)) = (parsed.kind.as_deref(), parsed.payload) else {
            return;
        };
        match kind {
            "session_meta" => self.project = payload.cwd.or(self.project.take()),
            "turn_context" => {
                self.model = payload.model.or(self.model.take());
                self.project = payload.cwd.or(self.project.take());
            }
            "event_msg" if payload.kind.as_deref() == Some("token_count") => {
                let at_ms = parsed
                    .timestamp
                    .as_deref()
                    .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                    .map(|t| t.timestamp_millis());
                self.token_count(at_ms, payload);
            }
            _ => {}
        }
    }

    fn token_count(&mut self, at_ms: Option<i64>, payload: Payload) {
        if let Some(totals) = payload.info.and_then(|i| i.total_token_usage) {
            let tokens = totals.delta_since(&self.last);
            self.last = totals;
            if let (false, Some(at_ms)) = (tokens.is_zero(), at_ms) {
                self.records.push(UsageRecord {
                    at_ms,
                    model: self.model.clone().unwrap_or_else(|| "unknown".to_string()),
                    project: self.project.clone(),
                    tokens,
                });
            }
        }
        if let (Some(limits), Some(at_ms)) = (payload.rate_limits, at_ms)
            && limits.limit_id.as_deref().is_none_or(|id| id == "codex")
            && self.rate.as_ref().is_none_or(|(known, _)| at_ms >= *known)
        {
            let windows: Vec<LimitWindow> = [limits.primary, limits.secondary]
                .into_iter()
                .flatten()
                .filter_map(RawWindow::into_limit)
                .collect();
            // A snapshot without any complete window must not hide an older one.
            if !windows.is_empty() {
                self.rate = Some((at_ms, windows));
            }
        }
    }
}

#[derive(Default)]
struct FileState {
    tail: TailState,
    derived: Derived,
}

impl FileState {
    /// Returns true when the derived data changed.
    fn read(&mut self, path: &std::path::Path) -> io::Result<bool> {
        let FileState { tail, derived } = self;
        let mut outcome = read_appended(path, tail, &mut |l| derived.apply(l))?;
        if outcome == TailOutcome::Reset {
            *derived = Derived::default();
            // The offset is back at 0: re-read the replacement from the start.
            read_appended(path, tail, &mut |l| derived.apply(l))?;
            outcome = TailOutcome::Reset;
        }
        Ok(outcome != TailOutcome::Unchanged)
    }
}

pub struct CodexProvider {
    sessions_dir: PathBuf,
    files: BTreeMap<PathBuf, FileState>,
    records: Vec<UsageRecord>,
}

impl CodexProvider {
    pub fn new(sessions_dir: PathBuf) -> Self {
        CodexProvider {
            sessions_dir,
            files: BTreeMap::new(),
            records: Vec::new(),
        }
    }

    fn rebuild(&mut self) {
        self.records = self
            .files
            .values()
            .flat_map(|f| f.derived.records.iter().cloned())
            .collect();
    }
}

impl Provider for CodexProvider {
    fn tool(&self) -> Tool {
        Tool::Codex
    }

    fn refresh(&mut self) -> Availability {
        let mut found = Vec::new();
        match discover(&self.sessions_dir, 1, &mut found) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.files.clear();
                self.records.clear();
                return Availability::NotFound(self.sessions_dir.clone());
            }
            Err(e) => return Availability::Failed(format!("can't read logs: {e}")),
        }
        let before = self.files.len();
        let present: HashSet<&PathBuf> = found.iter().collect();
        self.files.retain(|path, _| present.contains(path));
        let mut changed = self.files.len() != before;
        for path in found {
            let state = self.files.entry(path.clone()).or_default();
            match state.read(&path) {
                Ok(c) => changed |= c,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    self.files.remove(&path);
                    changed = true;
                }
                // Unreadable file: skip it this round, keep the rest.
                Err(_) => {}
            }
        }
        if changed {
            self.rebuild();
        }
        Availability::Ready
    }

    fn records(&self) -> &[UsageRecord] {
        &self.records
    }

    fn limits(&self) -> Vec<LimitWindow> {
        self.files
            .values()
            .filter_map(|f| f.derived.rate.as_ref())
            .max_by_key(|(at_ms, _)| *at_ms)
            .map(|(_, windows)| windows.clone())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Availability, LimitWindow, Provider, Tokens};
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::Path;

    const TS: &str = "2026-12-05T10:00:00.000Z";

    fn meta(cwd: &str) -> String {
        format!(
            r#"{{"timestamp":"{TS}","type":"session_meta","payload":{{"id":"s","cwd":"{cwd}"}}}}"#
        )
    }

    fn turn(model: &str) -> String {
        format!(
            r#"{{"timestamp":"{TS}","type":"turn_context","payload":{{"model":"{model}","cwd":"/p/turn"}}}}"#
        )
    }

    fn totals(input: u64, cached: u64, write: u64, output: u64) -> String {
        format!(
            r#"{{"input_tokens":{input},"cached_input_tokens":{cached},"cache_write_input_tokens":{write},"output_tokens":{output},"reasoning_output_tokens":0,"total_tokens":0}}"#
        )
    }

    fn token_count_with(ts: &str, info: &str, rate: &str) -> String {
        format!(
            r#"{{"timestamp":"{ts}","type":"event_msg","payload":{{"type":"token_count","info":{info},"rate_limits":{rate}}}}}"#
        )
    }

    fn tokens_line(ts: &str, input: u64, cached: u64, write: u64, output: u64) -> String {
        let info = format!(
            r#"{{"total_token_usage":{},"last_token_usage":{}}}"#,
            totals(input, cached, write, output),
            totals(1, 1, 1, 1)
        );
        token_count_with(ts, &info, "null")
    }

    fn out_line(output: u64) -> String {
        tokens_line(TS, output, 0, 0, output)
    }

    fn write(path: &Path, lines: &[String]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut text = lines.join("\n");
        text.push('\n');
        fs::write(path, text).unwrap();
    }

    fn append(path: &Path, lines: &[String]) {
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
    }

    fn outputs(p: &CodexProvider) -> Vec<u64> {
        p.records().iter().map(|r| r.tokens.output).collect()
    }

    fn setup(lines: &[String]) -> (tempfile::TempDir, std::path::PathBuf, CodexProvider) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("2026/12/05/rollout-a.jsonl");
        write(&file, lines);
        let p = CodexProvider::new(dir.path().to_path_buf());
        (dir, file, p)
    }

    #[test]
    fn cumulative_totals_become_deltas() {
        let lines = [100, 150, 150, 400].map(out_line);
        let (_d, _f, mut p) = setup(&lines);
        assert_eq!(p.refresh(), Availability::Ready);
        assert_eq!(outputs(&p), [100, 50, 250]);
        assert_eq!(p.tool(), crate::Tool::Codex);
    }

    #[test]
    fn counter_restart_starts_new_delta() {
        let lines = [100, 150, 30, 80].map(out_line);
        let (_d, _f, mut p) = setup(&lines);
        p.refresh();
        assert_eq!(outputs(&p), [100, 50, 30, 50]);
    }

    #[test]
    fn cached_input_is_split_out() {
        let lines = [tokens_line(TS, 1000, 800, 0, 5)];
        let (_d, _f, mut p) = setup(&lines);
        p.refresh();
        assert_eq!(
            p.records()[0].tokens,
            Tokens {
                input: 200,
                output: 5,
                cache_read: 800,
                cache_write: 0
            }
        );
        let lines = [tokens_line(TS, 1000, 600, 100, 5)];
        let (_d, _f, mut p) = setup(&lines);
        p.refresh();
        let t = &p.records()[0].tokens;
        assert_eq!((t.input, t.cache_read, t.cache_write), (300, 600, 100));
    }

    #[test]
    fn model_from_latest_turn_context_and_unknown_before_any() {
        let lines = [
            meta("/p/meta"),
            out_line(10),
            turn("gpt-a"),
            out_line(20),
            turn("gpt-b"),
            out_line(30),
        ];
        let (_d, _f, mut p) = setup(&lines);
        p.refresh();
        let models: Vec<_> = p.records().iter().map(|r| r.model.as_str()).collect();
        assert_eq!(models, ["unknown", "gpt-a", "gpt-b"]);
        let projects: Vec<_> = p.records().iter().map(|r| r.project.as_deref()).collect();
        assert_eq!(
            projects,
            [Some("/p/meta"), Some("/p/turn"), Some("/p/turn")]
        );
    }

    #[test]
    fn null_info_and_token_usage_record_ignored() {
        let usage_record = format!(
            r#"{{"timestamp":"{TS}","type":"token_usage_record","payload":{{"usage":{}}}}}"#,
            totals(999, 0, 0, 999)
        );
        let lines = [
            token_count_with(TS, "null", "null"),
            usage_record,
            "not json".to_string(),
            out_line(7),
        ];
        let (_d, _f, mut p) = setup(&lines);
        p.refresh();
        assert_eq!(outputs(&p), [7]);
    }

    #[test]
    fn explicit_null_leaves_do_not_drop_the_line() {
        let info = r#"{"total_token_usage":{"input_tokens":50,"cached_input_tokens":null,"cache_write_input_tokens":null,"output_tokens":9}}"#;
        let rate = r#"{"primary":{"used_percent":3.5,"window_minutes":300,"resets_at":null}}"#;
        let lines = [token_count_with(TS, info, rate)];
        let (_d, _f, mut p) = setup(&lines);
        p.refresh();
        assert_eq!(outputs(&p), [9]);
        assert_eq!(p.records()[0].tokens.input, 50);
        // resets_at null skips that window per the brief (non-null required).
        assert!(p.limits().is_empty());
    }

    fn rate(primary: &str, secondary: &str) -> String {
        format!(r#"{{"primary":{primary},"secondary":{secondary}}}"#)
    }

    #[test]
    fn latest_rate_limits_win_across_files() {
        let dir = tempfile::tempdir().unwrap();
        let old = token_count_with(
            "2026-12-05T09:00:00.000Z",
            "null",
            &rate(
                r#"{"used_percent":10.0,"window_minutes":10080,"resets_at":111}"#,
                "null",
            ),
        );
        let new = token_count_with(
            "2026-12-05T11:00:00.000Z",
            "null",
            &rate(
                r#"{"used_percent":42.0,"window_minutes":300,"resets_at":222}"#,
                r#"{"used_percent":7.5,"window_minutes":10080,"resets_at":333}"#,
            ),
        );
        let newer_null_secondary = token_count_with(
            "2026-12-05T10:00:00.000Z",
            "null",
            &rate(
                r#"{"used_percent":99.0,"window_minutes":10080,"resets_at":1}"#,
                "null",
            ),
        );
        write(&dir.path().join("2026/12/05/a.jsonl"), &[new, old]);
        write(
            &dir.path().join("2026/12/04/b.jsonl"),
            &[newer_null_secondary],
        );
        let mut p = CodexProvider::new(dir.path().to_path_buf());
        p.refresh();
        assert_eq!(
            p.limits(),
            vec![
                LimitWindow {
                    label: "5 hours".into(),
                    used_percent: 42.0,
                    resets_at_s: Some(222)
                },
                LimitWindow {
                    label: "Weekly".into(),
                    used_percent: 7.5,
                    resets_at_s: Some(333)
                },
            ]
        );
    }

    #[test]
    fn snapshot_without_windows_does_not_hide_older_limits() {
        let old = token_count_with(
            "2026-12-05T09:00:00.000Z",
            "null",
            &rate(
                r#"{"used_percent":10.0,"window_minutes":300,"resets_at":111}"#,
                "null",
            ),
        );
        let empty = token_count_with("2026-12-05T11:00:00.000Z", "null", &rate("null", "null"));
        let incomplete = token_count_with(
            "2026-12-05T12:00:00.000Z",
            "null",
            &rate(r#"{"used_percent":50.0,"window_minutes":300}"#, "null"),
        );
        let (_d, _f, mut p) = setup(&[old, empty, incomplete]);
        p.refresh();
        let limits = p.limits();
        assert_eq!(limits.len(), 1);
        assert_eq!(limits[0].used_percent, 10.0);
    }

    #[test]
    fn model_specific_windows_do_not_replace_account_limits() {
        let account = token_count_with(
            "2026-12-05T09:00:00.000Z",
            "null",
            r#"{"limit_id":"codex","primary":{"used_percent":10,"window_minutes":300,"resets_at":111}}"#,
        );
        let model = token_count_with(
            "2026-12-05T11:00:00.000Z",
            "null",
            r#"{"limit_id":"model-specific","primary":{"used_percent":98,"window_minutes":300,"resets_at":222}}"#,
        );
        let (_d, _f, mut provider) = setup(&[account, model]);
        provider.refresh();
        assert_eq!(provider.limits()[0].used_percent, 10.0);
    }

    #[test]
    fn null_secondary_is_skipped_and_weekly_labelled() {
        let l = token_count_with(
            TS,
            "null",
            &rate(
                r#"{"used_percent":10.0,"window_minutes":10080,"resets_at":5}"#,
                "null",
            ),
        );
        let (_d, _f, mut p) = setup(&[l]);
        p.refresh();
        let limits = p.limits();
        assert_eq!(limits.len(), 1);
        assert_eq!(limits[0].label, "Weekly");
    }

    #[test]
    fn appended_lines_picked_up_on_next_refresh() {
        let (_d, file, mut p) = setup(&[out_line(100)]);
        p.refresh();
        assert_eq!(outputs(&p), [100]);
        append(&file, &[out_line(160)]);
        p.refresh();
        assert_eq!(outputs(&p), [100, 60]);
    }

    #[test]
    fn truncated_file_resets_only_its_own_state() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("2026/12/05/a.jsonl");
        let b = dir.path().join("2026/12/05/b.jsonl");
        write(&a, &[out_line(100), out_line(200)]);
        write(&b, &[out_line(5)]);
        let mut p = CodexProvider::new(dir.path().to_path_buf());
        p.refresh();
        assert_eq!(outputs(&p), [100, 100, 5]);
        write(&a, &[out_line(40)]);
        p.refresh();
        assert_eq!(outputs(&p), [40, 5]);
    }

    #[test]
    fn vanished_file_is_dropped_on_next_refresh() {
        let (_d, file, mut p) = setup(&[out_line(100)]);
        p.refresh();
        fs::remove_file(&file).unwrap();
        assert_eq!(p.refresh(), Availability::Ready);
        assert!(p.records().is_empty());
        assert!(p.limits().is_empty());
    }

    #[test]
    fn missing_dir_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope");
        let mut p = CodexProvider::new(missing.clone());
        assert_eq!(p.refresh(), Availability::NotFound(missing));
        assert!(p.records().is_empty());
    }
}
