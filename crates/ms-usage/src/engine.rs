//! Ties the providers, the summary and the opt-in Claude limits together.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use chrono::TimeZone;

use crate::{
    Availability, ClaudeProvider, CodexProvider, LimitWindow, LimitsError, OpenCodeProvider,
    Provider, Summary, Tool, fetch_claude_limits, summarize,
};

use crate::antigravity::{antigravity_error, fetch_antigravity_limits};
use crate::opencode_limits::{NO_KEY, fetch_go_limits, go_error};

pub const CLAUDE_LIMITS_OFF: &str =
    "Enable limits to read your account quota from Claude’s unofficial usage endpoint.";
pub const CODEX_NO_LIMITS: &str = "No rate-limit data in the Codex logs yet.";

/// Minimum gap between usage requests to the same provider, unless forced.
const FETCH_INTERVAL_MS: i64 = 60_000;
/// Minimum gap even for a forced fetch.
const FORCED_FETCH_INTERVAL_MS: i64 = 10_000;

#[derive(Clone, Debug, PartialEq)]
pub struct UsagePaths {
    pub claude_dir: PathBuf,
    pub codex_home: PathBuf,
    pub opencode_db: PathBuf,
}

impl UsagePaths {
    /// `None` when neither `HOME` nor `USERPROFILE` (Windows) is set.
    pub fn resolve(env: impl Fn(&str) -> Option<OsString>) -> Option<UsagePaths> {
        let non_empty = |k: &str| env(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        let home = non_empty("HOME").or_else(|| non_empty("USERPROFILE"))?;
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

/// Blocking (curl); run it off the engine lock, never on the UI thread.
pub type LimitsFetcher = Arc<dyn Fn(i64) -> Result<Vec<LimitWindow>, LimitsError> + Send + Sync>;

/// The last attempt and the last successful windows, kept apart so a
/// failed request never drops the last known quotas.
#[derive(Default)]
struct RemoteLimits {
    fetch_in_flight: bool,
    last_attempt_ms: Option<i64>,
    good: Vec<LimitWindow>,
    note: Option<String>,
}

impl RemoteLimits {
    fn begin(&mut self, now_ms: i64, force: bool) -> bool {
        let min_gap = if force {
            FORCED_FETCH_INTERVAL_MS
        } else {
            FETCH_INTERVAL_MS
        };
        if self.fetch_in_flight
            || self
                .last_attempt_ms
                .is_some_and(|at| (0..min_gap).contains(&now_ms.saturating_sub(at)))
        {
            return false;
        }
        self.last_attempt_ms = Some(now_ms);
        self.fetch_in_flight = true;
        true
    }

    fn shown(&self) -> (Vec<LimitWindow>, Option<String>) {
        (self.good.clone(), self.note.clone())
    }

    fn record(&mut self, result: Result<Vec<LimitWindow>, String>) {
        self.fetch_in_flight = false;
        match result {
            Ok(windows) => {
                self.good = windows;
                self.note = None;
            }
            Err(note) => self.note = Some(note),
        }
    }
}

pub struct UsageEngine {
    providers: Vec<Box<dyn Provider>>,
    fetcher: LimitsFetcher,
    claude_enabled: bool,
    claude: RemoteLimits,
    go_fetcher: Option<LimitsFetcher>,
    go: RemoteLimits,
    antigravity: RemoteLimits,
}

impl UsageEngine {
    pub fn new(paths: &UsagePaths) -> UsageEngine {
        let credentials = paths.claude_dir.join(".credentials.json");
        let mut engine = UsageEngine::with_parts(
            vec![
                Box::new(ClaudeProvider::new(paths.claude_dir.join("projects"))),
                Box::new(CodexProvider::new(paths.codex_home.join("sessions"))),
                Box::new(OpenCodeProvider::new(paths.opencode_db.clone())),
            ],
            Arc::new(move |now| fetch_claude_limits(&credentials, now)),
        );
        if let Some(key) = std::env::var("OPENCODE_API_KEY")
            .ok()
            .filter(|key| !key.is_empty())
        {
            engine.go_fetcher = Some(Arc::new(move |_| fetch_go_limits(&key)));
            engine.go.note = None;
        }
        engine
    }

    pub fn with_parts(providers: Vec<Box<dyn Provider>>, fetcher: LimitsFetcher) -> UsageEngine {
        UsageEngine {
            providers,
            fetcher,
            claude_enabled: false,
            claude: RemoteLimits::default(),
            go_fetcher: None,
            go: RemoteLimits {
                note: Some(NO_KEY.to_owned()),
                ..RemoteLimits::default()
            },
            antigravity: RemoteLimits::default(),
        }
    }

    /// Blocking: reads logs only; never spawns `curl`. Reports follow `Tool::ALL`.
    pub fn refresh<Tz: TimeZone>(
        &mut self,
        now_ms: i64,
        tz: &Tz,
        opts: RefreshOptions,
    ) -> Vec<ToolReport> {
        self.refresh_tools(now_ms, tz, opts, &Tool::ALL)
    }

    pub fn refresh_tools<Tz: TimeZone>(
        &mut self,
        now_ms: i64,
        tz: &Tz,
        opts: RefreshOptions,
        tools: &[Tool],
    ) -> Vec<ToolReport> {
        self.apply_claude_opt_in(opts);
        let mut reports: Vec<ToolReport> = self
            .providers
            .iter_mut()
            .filter(|p| tools.contains(&p.tool()))
            .map(|p| {
                let tool = p.tool();
                let availability = p.refresh();
                let summary = summarize(p.records(), now_ms, tz);
                let (limits, limits_note) = match tool {
                    Tool::ClaudeCode => self.claude.shown(),
                    Tool::Codex => {
                        let limits = p.limits();
                        let note = limits.is_empty().then(|| CODEX_NO_LIMITS.to_owned());
                        (limits, note)
                    }
                    Tool::OpenCode => self.go.shown(),
                    Tool::Antigravity => self.antigravity.shown(),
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
        // Antigravity supplies account quotas, independent of local session history.
        if tools.contains(&Tool::Antigravity)
            && !reports.iter().any(|r| r.tool == Tool::Antigravity)
        {
            let (limits, limits_note) = self.antigravity.shown();
            reports.push(ToolReport {
                tool: Tool::Antigravity,
                availability: Availability::Ready,
                summary: Summary::default(),
                limits,
                limits_note,
            });
        }
        reports.sort_by_key(|r| Tool::ALL.iter().position(|t| *t == r.tool));
        reports
    }

    /// Opt-out drops cached Claude quota data and ignores any pending response.
    fn apply_claude_opt_in(&mut self, opts: RefreshOptions) {
        let changed = self.claude_enabled != opts.claude_limits_opt_in;
        self.claude_enabled = opts.claude_limits_opt_in;
        if !self.claude_enabled {
            self.claude.good.clear();
            self.claude.note = Some(CLAUDE_LIMITS_OFF.to_owned());
        } else if changed {
            self.claude.note = None;
            self.claude.last_attempt_ms = None;
        }
    }

    /// Reserves a request. Run the returned fetcher off the engine lock.
    pub fn claude_limits_due(
        &mut self,
        now_ms: i64,
        opts: RefreshOptions,
    ) -> Option<LimitsFetcher> {
        self.apply_claude_opt_in(opts);
        (self.claude_enabled && self.claude.begin(now_ms, opts.force)).then(|| self.fetcher.clone())
    }

    pub fn record_claude_limits(
        &mut self,
        result: Result<Vec<LimitWindow>, LimitsError>,
    ) -> (Vec<LimitWindow>, Option<String>) {
        if !self.claude_enabled {
            self.claude.fetch_in_flight = false;
            return self.claude.shown();
        }
        let empty = matches!(&result, Ok(windows) if windows.is_empty());
        self.claude
            .record(result.map_err(|error| error.to_string()));
        if empty {
            self.claude.note = Some("Claude did not report account limits.".to_owned());
        }
        self.claude.shown()
    }

    pub fn go_limits_due(&mut self, now_ms: i64, force: bool) -> Option<LimitsFetcher> {
        let fetcher = self.go_fetcher.as_ref()?;
        self.go.begin(now_ms, force).then(|| fetcher.clone())
    }

    pub fn record_go_limits(
        &mut self,
        result: Result<Vec<LimitWindow>, LimitsError>,
    ) -> (Vec<LimitWindow>, Option<String>) {
        self.go.record(result.map_err(go_error));
        self.go.shown()
    }
    pub fn antigravity_limits_due(
        &mut self,
        program: PathBuf,
        now_ms: i64,
        force: bool,
    ) -> Option<LimitsFetcher> {
        if !self.antigravity.begin(now_ms, force) {
            return None;
        }
        Some(Arc::new(move |_| fetch_antigravity_limits(&program)))
    }

    pub fn record_antigravity_limits(
        &mut self,
        result: Result<Vec<LimitWindow>, LimitsError>,
    ) -> (Vec<LimitWindow>, Option<String>) {
        let empty = matches!(&result, Ok(windows) if windows.is_empty());
        self.antigravity.record(result.map_err(antigravity_error));
        if empty {
            self.antigravity.note =
                Some("Antigravity did not report percentage-based account limits.".to_owned());
        }
        self.antigravity.shown()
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
        let fetcher: LimitsFetcher = Arc::new(move |_now| {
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

    fn forced() -> RefreshOptions {
        RefreshOptions {
            claude_limits_opt_in: true,
            force: true,
        }
    }

    fn claude_limits(r: &[ToolReport]) -> (Vec<LimitWindow>, Option<String>) {
        let c = report(r, Tool::ClaudeCode);
        (c.limits.clone(), c.limits_note.clone())
    }

    #[test]
    fn refresh_never_calls_fetcher() {
        let (fetcher, calls) = counting(vec![]);
        let mut engine = UsageEngine::with_parts(all_fakes(), fetcher);
        let r = engine.refresh(0, &Utc, ON);
        engine.refresh(100_000, &Utc, forced());
        assert_eq!(*calls.lock().unwrap(), 0);
        assert_eq!(claude_limits(&r), (vec![], None));
    }

    #[test]
    fn opt_out_sets_hint_and_due_is_none() {
        let (fetcher, calls) = counting(vec![]);
        let mut engine = UsageEngine::with_parts(all_fakes(), fetcher);
        let reports = engine.refresh(1_000_000, &Utc, OFF);
        let claude = report(&reports, Tool::ClaudeCode);
        assert!(claude.limits.is_empty());
        assert_eq!(claude.limits_note.as_deref(), Some(CLAUDE_LIMITS_OFF));
        assert!(engine.claude_limits_due(1_000_000, OFF).is_none());
        assert_eq!(*calls.lock().unwrap(), 0);
    }

    #[test]
    fn due_at_most_once_a_minute() {
        let (fetcher, calls) = counting(vec![]);
        let mut engine = UsageEngine::with_parts(all_fakes(), fetcher);
        let t = 10_000_000;
        let f = engine.claude_limits_due(t, ON).expect("first is due");
        assert_eq!(f(t), Ok(vec![win("5h", 1.0)]));
        engine.record_claude_limits(Ok(vec![win("5h", 1.0)]));
        assert!(engine.claude_limits_due(t + 30_000, ON).is_none());
        assert!(engine.claude_limits_due(t + 61_000, ON).is_some());
        assert_eq!(*calls.lock().unwrap(), 1);
    }

    #[test]
    fn force_has_10s_minimum_gap() {
        let (fetcher, _) = counting(vec![]);
        let mut engine = UsageEngine::with_parts(all_fakes(), fetcher);
        let t = 10_000_000;
        assert!(engine.claude_limits_due(t, ON).is_some());
        engine.record_claude_limits(Ok(vec![]));
        assert!(engine.claude_limits_due(t + 5_000, forced()).is_none());
        assert!(engine.claude_limits_due(t + 11_000, forced()).is_some());
    }

    #[test]
    fn no_second_fetch_while_in_flight() {
        let (fetcher, _) = counting(vec![]);
        let mut engine = UsageEngine::with_parts(all_fakes(), fetcher);
        assert!(engine.claude_limits_due(0, ON).is_some());
        assert!(engine.claude_limits_due(100_000, ON).is_none());
        assert!(engine.claude_limits_due(100_000, forced()).is_none());
        engine.record_claude_limits(Ok(vec![]));
        assert!(engine.claude_limits_due(100_000, ON).is_some());
    }

    #[test]
    fn record_error_keeps_last_good_windows_with_note() {
        let (fetcher, _) = counting(vec![]);
        let mut engine = UsageEngine::with_parts(all_fakes(), fetcher);
        engine.refresh(0, &Utc, ON);
        engine.claude_limits_due(0, ON).unwrap();
        let shown = engine.record_claude_limits(Ok(vec![win("5h", 40.0)]));
        assert_eq!(shown, (vec![win("5h", 40.0)], None));

        engine.claude_limits_due(61_000, ON).unwrap();
        let err = LimitsError::Network("down".into());
        let shown = engine.record_claude_limits(Err(err.clone()));
        assert_eq!(shown, (vec![win("5h", 40.0)], Some(err.to_string())));

        // A later log refresh keeps showing the last outcome.
        let r = engine.refresh(70_000, &Utc, ON);
        assert_eq!(claude_limits(&r), shown);

        engine.claude_limits_due(130_000, ON).unwrap();
        let shown = engine.record_claude_limits(Ok(vec![win("5h", 50.0)]));
        assert_eq!(shown, (vec![win("5h", 50.0)], None));
    }

    #[test]
    fn record_after_opt_out_is_ignored() {
        let (fetcher, _) = counting(vec![]);
        let mut engine = UsageEngine::with_parts(all_fakes(), fetcher);
        engine.refresh(0, &Utc, ON);
        engine.claude_limits_due(0, ON).unwrap();
        engine.refresh(1_000, &Utc, OFF);
        let shown = engine.record_claude_limits(Ok(vec![win("5h", 9.0)]));
        assert_eq!(shown, (vec![], Some(CLAUDE_LIMITS_OFF.to_owned())));
        let r = engine.refresh(2_000, &Utc, OFF);
        assert!(report(&r, Tool::ClaudeCode).limits.is_empty());
    }

    #[test]
    fn backwards_clock_counts_as_due() {
        let (fetcher, _) = counting(vec![]);
        let mut engine = UsageEngine::with_parts(all_fakes(), fetcher);
        assert!(engine.claude_limits_due(10_000_000, ON).is_some());
        engine.record_claude_limits(Ok(vec![]));
        assert!(engine.claude_limits_due(5_000_000, ON).is_some());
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
    fn opencode_without_a_key_has_a_setup_note() {
        let (fetcher, _) = counting(vec![]);
        let mut engine = UsageEngine::with_parts(all_fakes(), fetcher);
        let r = engine.refresh(0, &Utc, OFF);
        let oc = report(&r, Tool::OpenCode);
        assert!(oc.limits.is_empty());
        assert_eq!(oc.limits_note.as_deref(), Some(NO_KEY));
        assert!(engine.go_limits_due(0, true).is_none());
    }

    #[test]
    fn go_quota_runs_independently_and_keeps_its_last_success() {
        let (claude, claude_calls) = counting(vec![]);
        let (go, go_calls) = counting(vec![
            Ok(vec![win("5 hours", 22.0), win("Weekly", 30.0)]),
            Err(LimitsError::Unauthorized),
        ]);
        let mut engine = UsageEngine::with_parts(all_fakes(), claude);
        engine.go_fetcher = Some(go);
        let fetch = engine.go_limits_due(0, false).unwrap();
        assert!(engine.go_limits_due(70_000, true).is_none());
        engine.record_go_limits(fetch(0));

        assert!(engine.go_limits_due(5_000, true).is_none());
        let fetch = engine.go_limits_due(61_000, false).unwrap();
        engine.record_go_limits(fetch(61_000));
        let reports = engine.refresh(61_000, &Utc, OFF);
        let go = report(&reports, Tool::OpenCode);
        assert_eq!(go.limits, vec![win("5 hours", 22.0), win("Weekly", 30.0)]);
        assert!(
            go.limits_note
                .as_deref()
                .unwrap()
                .starts_with("OpenCode Go")
        );
        assert_eq!(*go_calls.lock().unwrap(), 2);
        assert_eq!(*claude_calls.lock().unwrap(), 0);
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
    fn paths_fall_back_to_userprofile_without_home() {
        // Windows sets USERPROFILE, not HOME.
        let p = UsagePaths::resolve(env(&[("USERPROFILE", "/u")])).unwrap();
        assert_eq!(p.claude_dir, PathBuf::from("/u/.claude"));
        let p = UsagePaths::resolve(env(&[("HOME", "/h"), ("USERPROFILE", "/u")])).unwrap();
        assert_eq!(p.claude_dir, PathBuf::from("/h/.claude"));
    }

    #[test]
    fn paths_none_without_home() {
        assert_eq!(UsagePaths::resolve(env(&[])), None);
        assert_eq!(UsagePaths::resolve(env(&[("HOME", "")])), None);
    }
}
