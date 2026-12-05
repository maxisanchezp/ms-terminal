//! Ties the providers, the summary and the opt-in Claude limits together.

use std::ffi::OsString;
use std::path::PathBuf;

use chrono::TimeZone;

use crate::{
    Availability, ClaudeProvider, CodexProvider, LimitWindow, LimitsError, OpenCodeProvider,
    Provider, Summary, Tool, fetch_claude_limits, summarize,
};

pub const CLAUDE_LIMITS_OFF: &str = "5-hour and weekly limits are off. Set \"usage\": { \"claude_limits_opt_in\": true } in settings.json to read them from Claude's unofficial usage endpoint (may break).";
pub const CODEX_NO_LIMITS: &str = "No rate-limit data in the Codex logs yet.";

/// Minimum gap between two Claude usage fetches, unless forced.
const FETCH_INTERVAL_MS: i64 = 60_000;

#[derive(Clone, Debug, PartialEq)]
pub struct UsagePaths {
    pub claude_dir: PathBuf,
    pub codex_home: PathBuf,
    pub opencode_db: PathBuf,
}

impl UsagePaths {
    /// `None` when `HOME` is unset or empty.
    pub fn resolve(env: impl Fn(&str) -> Option<OsString>) -> Option<UsagePaths> {
        let non_empty = |k: &str| env(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        let home = non_empty("HOME")?;
        Some(UsagePaths {
            claude_dir: non_empty("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude")),
            codex_home: non_empty("CODEX_HOME").unwrap_or_else(|| home.join(".codex")),
            opencode_db: non_empty("XDG_DATA_HOME")
                .unwrap_or_else(|| home.join(".local/share"))
                .join("opencode/opencode.db"),
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RefreshOptions {
    pub claude_limits_opt_in: bool,
    pub force: bool,
}

#[derive(Clone)]
pub struct ToolReport {
    pub tool: Tool,
    pub availability: Availability,
    pub summary: Summary,
    pub limits: Vec<LimitWindow>,
    pub limits_note: Option<String>,
}

pub type LimitsFetcher = Box<dyn FnMut(i64) -> Result<Vec<LimitWindow>, LimitsError> + Send>;

/// Claude limits state: the last attempt and the last successful windows,
/// kept apart so a failed fetch never drops good data.
#[derive(Default)]
struct ClaudeLimits {
    last_attempt_ms: Option<i64>,
    good: Vec<LimitWindow>,
    note: Option<String>,
}

pub struct UsageEngine {
    providers: Vec<Box<dyn Provider>>,
    fetcher: LimitsFetcher,
    claude: ClaudeLimits,
}

impl UsageEngine {
    pub fn new(paths: &UsagePaths) -> UsageEngine {
        let credentials = paths.claude_dir.join(".credentials.json");
        UsageEngine::with_parts(
            vec![
                Box::new(ClaudeProvider::new(paths.claude_dir.join("projects"))),
                Box::new(CodexProvider::new(paths.codex_home.join("sessions"))),
                Box::new(OpenCodeProvider::new(paths.opencode_db.clone())),
            ],
            Box::new(move |now| fetch_claude_limits(&credentials, now)),
        )
    }

    pub fn with_parts(providers: Vec<Box<dyn Provider>>, fetcher: LimitsFetcher) -> UsageEngine {
        UsageEngine {
            providers,
            fetcher,
            claude: ClaudeLimits::default(),
        }
    }

    /// Blocking: reads logs and may spawn `curl`. Reports follow `Tool::ALL`.
    pub fn refresh<Tz: TimeZone>(
        &mut self,
        now_ms: i64,
        tz: &Tz,
        opts: RefreshOptions,
    ) -> Vec<ToolReport> {
        self.refresh_claude_limits(now_ms, opts);
        let mut reports: Vec<ToolReport> = self
            .providers
            .iter_mut()
            .map(|p| {
                let tool = p.tool();
                let availability = p.refresh();
                let summary = summarize(p.records(), now_ms, tz);
                let (limits, limits_note) = match tool {
                    Tool::ClaudeCode => (self.claude.good.clone(), self.claude.note.clone()),
                    Tool::Codex => {
                        let limits = p.limits();
                        let note = limits.is_empty().then(|| CODEX_NO_LIMITS.to_owned());
                        (limits, note)
                    }
                    Tool::OpenCode => (Vec::new(), None),
                };
                ToolReport {
                    tool,
                    availability,
                    summary,
                    limits,
                    limits_note,
                }
            })
            .collect();
        reports.sort_by_key(|r| Tool::ALL.iter().position(|t| *t == r.tool));
        reports
    }

    fn refresh_claude_limits(&mut self, now_ms: i64, opts: RefreshOptions) {
        if !opts.claude_limits_opt_in {
            self.claude = ClaudeLimits {
                note: Some(CLAUDE_LIMITS_OFF.to_owned()),
                ..ClaudeLimits::default()
            };
            return;
        }
        let due = opts.force
            || self
                .claude
                .last_attempt_ms
                .is_none_or(|at| now_ms.saturating_sub(at) >= FETCH_INTERVAL_MS);
        if !due {
            return;
        }
        self.claude.last_attempt_ms = Some(now_ms);
        match (self.fetcher)(now_ms) {
            Ok(windows) => {
                self.claude.good = windows;
                self.claude.note = None;
            }
            Err(e) => self.claude.note = Some(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Tokens, UsageRecord};
    use chrono::Utc;
    use std::sync::{Arc, Mutex};

    struct Fake {
        tool: Tool,
        availability: Availability,
        records: Vec<UsageRecord>,
        limits: Vec<LimitWindow>,
    }

    impl Fake {
        fn new(tool: Tool) -> Self {
            Fake {
                tool,
                availability: Availability::Ready,
                records: Vec::new(),
                limits: Vec::new(),
            }
        }
    }

    impl Provider for Fake {
        fn tool(&self) -> Tool {
            self.tool
        }
        fn refresh(&mut self) -> Availability {
            self.availability.clone()
        }
        fn records(&self) -> &[UsageRecord] {
            &self.records
        }
        fn limits(&self) -> Vec<LimitWindow> {
            self.limits.clone()
        }
    }

    fn win(label: &str, pct: f64) -> LimitWindow {
        LimitWindow {
            label: label.into(),
            used_percent: pct,
            resets_at_s: None,
        }
    }

    type Script = Arc<Mutex<Vec<Result<Vec<LimitWindow>, LimitsError>>>>;

    /// A fetcher that pops scripted results and counts its calls.
    fn counting(
        script: Vec<Result<Vec<LimitWindow>, LimitsError>>,
    ) -> (LimitsFetcher, Arc<Mutex<u32>>) {
        let calls = Arc::new(Mutex::new(0u32));
        let counter = calls.clone();
        let script: Script = Arc::new(Mutex::new(script));
        let fetcher: LimitsFetcher = Box::new(move |_now| {
            *counter.lock().unwrap() += 1;
            let mut s = script.lock().unwrap();
            if s.is_empty() {
                Ok(vec![win("5h", 1.0)])
            } else {
                s.remove(0)
            }
        });
        (fetcher, calls)
    }

    fn all_fakes() -> Vec<Box<dyn Provider>> {
        vec![
            Box::new(Fake::new(Tool::ClaudeCode)),
            Box::new(Fake::new(Tool::Codex)),
            Box::new(Fake::new(Tool::OpenCode)),
        ]
    }

    const OFF: RefreshOptions = RefreshOptions {
        claude_limits_opt_in: false,
        force: false,
    };
    const ON: RefreshOptions = RefreshOptions {
        claude_limits_opt_in: true,
        force: false,
    };

    fn report(reports: &[ToolReport], tool: Tool) -> &ToolReport {
        reports.iter().find(|r| r.tool == tool).unwrap()
    }

    #[test]
    fn engine_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<UsageEngine>();
    }

    #[test]
    fn opt_out_never_calls_fetcher_and_sets_hint() {
        let (fetcher, calls) = counting(vec![]);
        let mut engine = UsageEngine::with_parts(all_fakes(), fetcher);
        let reports = engine.refresh(1_000_000, &Utc, OFF);
        let claude = report(&reports, Tool::ClaudeCode);
        assert_eq!(*calls.lock().unwrap(), 0);
        assert!(claude.limits.is_empty());
        assert_eq!(claude.limits_note.as_deref(), Some(CLAUDE_LIMITS_OFF));
    }

    #[test]
    fn opt_out_clears_cached_windows() {
        let (fetcher, _calls) = counting(vec![]);
        let mut engine = UsageEngine::with_parts(all_fakes(), fetcher);
        let reports = engine.refresh(0, &Utc, ON);
        assert_eq!(report(&reports, Tool::ClaudeCode).limits.len(), 1);
        let reports = engine.refresh(1_000, &Utc, OFF);
        assert!(report(&reports, Tool::ClaudeCode).limits.is_empty());
    }

    #[test]
    fn opt_in_fetches_at_most_once_a_minute_unless_forced() {
        let (fetcher, calls) = counting(vec![]);
        let mut engine = UsageEngine::with_parts(all_fakes(), fetcher);
        let t = 10_000_000;
        engine.refresh(t, &Utc, ON);
        engine.refresh(t + 30_000, &Utc, ON);
        engine.refresh(t + 61_000, &Utc, ON);
        engine.refresh(
            t + 62_000,
            &Utc,
            RefreshOptions {
                claude_limits_opt_in: true,
                force: true,
            },
        );
        assert_eq!(*calls.lock().unwrap(), 3);
    }

    #[test]
    fn fetch_error_keeps_last_good_windows_with_note() {
        let (fetcher, _calls) = counting(vec![
            Ok(vec![win("5h", 40.0)]),
            Err(LimitsError::Network("down".into())),
            Ok(vec![win("5h", 50.0)]),
        ]);
        let mut engine = UsageEngine::with_parts(all_fakes(), fetcher);
        let r = engine.refresh(0, &Utc, ON);
        assert_eq!(report(&r, Tool::ClaudeCode).limits_note, None);

        let r = engine.refresh(61_000, &Utc, ON);
        let claude = report(&r, Tool::ClaudeCode);
        assert_eq!(claude.limits, vec![win("5h", 40.0)]);
        assert_eq!(
            claude.limits_note.as_deref(),
            Some(LimitsError::Network("down".into()).to_string().as_str())
        );

        // Throttled refresh still shows the last attempt's outcome.
        let r = engine.refresh(70_000, &Utc, ON);
        let claude = report(&r, Tool::ClaudeCode);
        assert_eq!(claude.limits, vec![win("5h", 40.0)]);
        assert!(claude.limits_note.is_some());

        let r = engine.refresh(130_000, &Utc, ON);
        let claude = report(&r, Tool::ClaudeCode);
        assert_eq!(claude.limits, vec![win("5h", 50.0)]);
        assert_eq!(claude.limits_note, None);
    }

    #[test]
    fn reports_follow_tool_order_with_availability() {
        let mut codex = Fake::new(Tool::Codex);
        codex.availability = Availability::Failed("boom".into());
        let mut claude = Fake::new(Tool::ClaudeCode);
        claude.availability = Availability::NotFound(PathBuf::from("/x"));
        claude.records = vec![UsageRecord {
            at_ms: 1_000,
            model: "m".into(),
            project: None,
            tokens: Tokens {
                input: 5,
                output: 7,
                ..Tokens::default()
            },
        }];
        let providers: Vec<Box<dyn Provider>> = vec![
            Box::new(Fake::new(Tool::OpenCode)),
            Box::new(codex),
            Box::new(claude),
        ];
        let (fetcher, _) = counting(vec![]);
        let mut engine = UsageEngine::with_parts(providers, fetcher);
        let reports = engine.refresh(2_000, &Utc, OFF);
        let tools: Vec<_> = reports.iter().map(|r| r.tool).collect();
        assert_eq!(tools, Tool::ALL);
        assert_eq!(
            reports[0].availability,
            Availability::NotFound(PathBuf::from("/x"))
        );
        assert_eq!(reports[0].summary.today.fresh(), 12);
        assert_eq!(reports[1].availability, Availability::Failed("boom".into()));
        assert_eq!(reports[2].availability, Availability::Ready);
    }

    #[test]
    fn codex_without_limits_gets_note() {
        let providers: Vec<Box<dyn Provider>> = vec![Box::new(Fake::new(Tool::Codex))];
        let (fetcher, _) = counting(vec![]);
        let mut engine = UsageEngine::with_parts(providers, fetcher);
        let r = engine.refresh(0, &Utc, OFF);
        assert_eq!(r[0].limits_note.as_deref(), Some(CODEX_NO_LIMITS));

        let mut with = Fake::new(Tool::Codex);
        with.limits = vec![win("5h", 3.0)];
        let (fetcher, _) = counting(vec![]);
        let mut engine = UsageEngine::with_parts(vec![Box::new(with)], fetcher);
        let r = engine.refresh(0, &Utc, OFF);
        assert_eq!(r[0].limits, vec![win("5h", 3.0)]);
        assert_eq!(r[0].limits_note, None);
    }

    #[test]
    fn opencode_has_no_limits_and_no_note() {
        let (fetcher, _) = counting(vec![]);
        let mut engine = UsageEngine::with_parts(all_fakes(), fetcher);
        let r = engine.refresh(0, &Utc, OFF);
        let oc = report(&r, Tool::OpenCode);
        assert!(oc.limits.is_empty());
        assert_eq!(oc.limits_note, None);
    }

    fn env(pairs: &[(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        let pairs = pairs.to_vec();
        move |k| {
            pairs
                .iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| OsString::from(*v))
        }
    }

    #[test]
    fn paths_resolve_defaults_and_overrides() {
        let p = UsagePaths::resolve(env(&[("HOME", "/h")])).unwrap();
        assert_eq!(p.claude_dir, PathBuf::from("/h/.claude"));
        assert_eq!(p.codex_home, PathBuf::from("/h/.codex"));
        assert_eq!(
            p.opencode_db,
            PathBuf::from("/h/.local/share/opencode/opencode.db")
        );

        let p = UsagePaths::resolve(env(&[
            ("HOME", "/h"),
            ("CLAUDE_CONFIG_DIR", "/c"),
            ("CODEX_HOME", "/x"),
            ("XDG_DATA_HOME", "/d"),
        ]))
        .unwrap();
        assert_eq!(p.claude_dir, PathBuf::from("/c"));
        assert_eq!(p.codex_home, PathBuf::from("/x"));
        assert_eq!(p.opencode_db, PathBuf::from("/d/opencode/opencode.db"));
    }

    #[test]
    fn paths_none_without_home() {
        assert_eq!(UsagePaths::resolve(env(&[])), None);
        assert_eq!(UsagePaths::resolve(env(&[("HOME", "")])), None);
    }
}
