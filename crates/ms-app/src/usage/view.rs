//! The AI usage tab: owns the engine and refreshes it in the background.
//!
//! The engine does all its blocking work (parsing, SQLite, `curl`) inside
//! `cx.background_spawn`; its lock is never taken on the UI thread. Refreshes
//! never overlap: a request that arrives while one runs is remembered and
//! runs once the current one is done.

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::chart::BarChart;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, IconName, Selectable as _, Sizable as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ms_usage::{
    Availability, CLAUDE_LIMITS_OFF, LimitWindow, LimitsFetcher, RefreshOptions, Row, Summary,
    Tokens, Tool, ToolReport, UsageEngine, UsagePaths, limit_status,
};

use super::format::{day_label, format_tokens, limit_line, tilde};
use crate::app_state::AppState;

/// How often the open tab looks at the logs again.
const POLL: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UsageViewEvent {
    /// The user asked to close the tab. It never needs a prompt.
    CloseRequested,
    /// The dock removed the tab.
    Closed,
}

/// What a refresh request does, given whether one is already running.
#[derive(Debug, PartialEq, Eq)]
enum Refresh {
    /// Nothing runs: start a refresh now.
    Start,
    /// One runs: remember a forced request for when it ends.
    Queue,
}

fn plan_refresh(in_flight: bool) -> Refresh {
    if in_flight {
        Refresh::Queue
    } else {
        Refresh::Start
    }
}

struct UsageUpdate {
    reports: Vec<ToolReport>,
    limits_due: Vec<(Tool, LimitsFetcher)>,
    now_ms: i64,
}

fn available_tools() -> (Vec<Tool>, Option<PathBuf>) {
    let usage_paths = UsagePaths::resolve(|key| std::env::var_os(key));
    let mut paths = std::env::var_os("PATH")
        .map_or_else(Vec::new, |value| std::env::split_paths(&value).collect());
    if let Some(home) = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
    {
        paths.extend([home.join(".local/bin"), home.join(".opencode/bin")]);
    }
    #[cfg(target_os = "macos")]
    paths.extend(["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"].map(PathBuf::from));
    #[cfg(windows)]
    if let Some(appdata) = std::env::var_os("APPDATA").filter(|path| !path.is_empty()) {
        paths.push(PathBuf::from(appdata).join("npm"));
    }
    #[cfg(windows)]
    if let Some(appdata) = std::env::var_os("LOCALAPPDATA").filter(|path| !path.is_empty()) {
        paths.push(PathBuf::from(appdata).join("agy/bin"));
    }
    let paths = std::env::join_paths(paths)
        .ok()
        .or_else(|| std::env::var_os("PATH"));

    let find = |executable| {
        which::which_in_global(executable, paths.as_ref())
            .ok()?
            .next()
    };
    let agy = find("agy");
    let tools = Tool::ALL
        .into_iter()
        .filter(|tool| {
            let has_source = usage_paths.as_ref().is_some_and(|paths| match tool {
                Tool::ClaudeCode => {
                    paths.claude_dir.join("projects").is_dir()
                        || paths.claude_dir.join(".credentials.json").is_file()
                }
                Tool::Codex => paths.codex_home.join("sessions").is_dir(),
                Tool::OpenCode => {
                    paths.opencode_db.is_file()
                        || std::env::var_os("OPENCODE_API_KEY").is_some_and(|key| !key.is_empty())
                }
                Tool::Antigravity => false,
            });
            has_source
                || match tool {
                    Tool::ClaudeCode => find("claude").is_some(),
                    Tool::Codex => find("codex").is_some(),
                    Tool::OpenCode => find("opencode").is_some(),
                    Tool::Antigravity => agy.is_some(),
                }
        })
        .collect();
    (tools, agy)
}

fn read_usage(
    engine: &Mutex<UsageEngine>,
    opts: RefreshOptions,
    tools: &[Tool],
    agy: Option<PathBuf>,
) -> Option<UsageUpdate> {
    catch_unwind(AssertUnwindSafe(|| {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let mut engine = engine.lock().unwrap_or_else(|e| e.into_inner());
        let reports = engine.refresh_tools(now_ms, &chrono::Local, opts, tools);
        let limits_due = tools
            .iter()
            .filter_map(|&tool| {
                let fetcher = match tool {
                    Tool::ClaudeCode => engine.claude_limits_due(now_ms, opts),
                    Tool::OpenCode => engine.go_limits_due(now_ms, opts.force),
                    Tool::Antigravity => agy.as_ref().and_then(|program| {
                        engine.antigravity_limits_due(program.clone(), now_ms, opts.force)
                    }),
                    Tool::Codex => None,
                }?;
                Some((tool, fetcher))
            })
            .collect();
        UsageUpdate {
            reports,
            limits_due,
            now_ms,
        }
    }))
    .ok()
}

pub struct UsageView {
    /// `None` when `$HOME` is unset: nothing can be read.
    engine: Option<Arc<Mutex<UsageEngine>>>,
    reports: Option<Vec<ToolReport>>,
    tool: Tool,
    show_details: bool,
    /// `$HOME`, resolved once, for shortening paths.
    home: Option<PathBuf>,
    updated_at: Option<i64>,
    refresh_failed: bool,
    in_flight: bool,
    pending_force: bool,
    refresh_task: Task<()>,
    /// Network requests run independently of each other and of the log refresh.
    claude_limits_task: Task<()>,
    go_limits_task: Task<()>,
    antigravity_limits_task: Task<()>,
    /// Dropping the view cancels the poll.
    _poll: Task<()>,
    root_focus: FocusHandle,
    painted_bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl EventEmitter<UsageViewEvent> for UsageView {}
impl EventEmitter<PanelEvent> for UsageView {}

impl Focusable for UsageView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.root_focus.clone()
    }
}

impl UsageView {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let engine = UsagePaths::resolve(|k| std::env::var_os(k))
            .map(|paths| Arc::new(Mutex::new(UsageEngine::new(&paths))));
        let poll = if engine.is_some() {
            cx.spawn(async move |this, cx| {
                loop {
                    if this.update(cx, |this, cx| this.refresh(false, cx)).is_err() {
                        break;
                    }
                    cx.background_executor().timer(POLL).await;
                }
            })
        } else {
            Task::ready(())
        };
        Self {
            engine,
            reports: None,
            tool: Tool::ClaudeCode,
            show_details: false,
            home: std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .filter(|home| !home.is_empty())
                .map(PathBuf::from),
            updated_at: None,
            refresh_failed: false,
            in_flight: false,
            pending_force: false,
            refresh_task: Task::ready(()),
            claude_limits_task: Task::ready(()),
            go_limits_task: Task::ready(()),
            antigravity_limits_task: Task::ready(()),
            _poll: poll,
            root_focus: cx.focus_handle(),
            painted_bounds: Rc::new(Cell::new(Bounds::default())),
        }
    }

    pub fn painted_bounds(&self) -> Bounds<Pixels> {
        self.painted_bounds.get()
    }

    /// True when keyboard focus is anywhere in the tab.
    pub fn has_focus_within(&self, window: &Window, cx: &App) -> bool {
        self.root_focus.contains_focused(window, cx)
    }

    /// Read the logs again in the background. While a refresh runs, a forced
    /// request is kept and runs right after it.
    pub fn refresh(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        if plan_refresh(self.in_flight) == Refresh::Queue {
            self.pending_force |= force;
            return;
        }
        self.in_flight = true;
        let opts = RefreshOptions {
            claude_limits_opt_in: cx
                .global::<AppState>()
                .settings
                .get()
                .usage
                .claude_limits_opt_in,
            force,
        };
        self.refresh_task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let (tools, agy) = available_tools();
                    read_usage(&engine, opts, &tools, agy)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.in_flight = false;
                this.refresh_failed = result.is_none();
                if let Some(update) = result {
                    if !update.reports.iter().any(|report| report.tool == this.tool)
                        && let Some(first) = update.reports.first()
                    {
                        this.tool = first.tool;
                    }
                    this.reports = Some(update.reports);
                    this.updated_at = Some(chrono::Utc::now().timestamp_millis());
                    for (tool, fetcher) in update.limits_due {
                        this.fetch_limits(tool, fetcher, update.now_ms, cx);
                    }
                }
                cx.notify();
                if std::mem::take(&mut this.pending_force) {
                    this.refresh(true, cx);
                }
            });
        });
    }
}

impl UsageView {
    /// Runs the blocking request outside the engine lock, then updates its report.
    fn fetch_limits(
        &mut self,
        tool: Tool,
        fetcher: LimitsFetcher,
        now_ms: i64,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        let (task, record) = match tool {
            Tool::ClaudeCode => (
                &mut self.claude_limits_task,
                UsageEngine::record_claude_limits as fn(&mut UsageEngine, _) -> _,
            ),
            Tool::OpenCode => (
                &mut self.go_limits_task,
                UsageEngine::record_go_limits as fn(&mut UsageEngine, _) -> _,
            ),
            Tool::Antigravity => (
                &mut self.antigravity_limits_task,
                UsageEngine::record_antigravity_limits as fn(&mut UsageEngine, _) -> _,
            ),
            Tool::Codex => return,
        };
        *task = cx.spawn(async move |this, cx| {
            let shown = cx
                .background_spawn(async move {
                    let result = catch_unwind(AssertUnwindSafe(|| fetcher(now_ms)))
                        .unwrap_or(Err(ms_usage::LimitsError::BadResponse));
                    let mut engine = engine.lock().unwrap_or_else(|e| e.into_inner());
                    record(&mut engine, result)
                })
                .await;
            let _ = this.update(cx, |this, cx| this.apply_limits(tool, shown, cx));
        });
    }

    fn apply_limits(
        &mut self,
        tool: Tool,
        (limits, note): (Vec<LimitWindow>, Option<String>),
        cx: &mut Context<Self>,
    ) {
        if let Some(report) = self.reports.iter_mut().flatten().find(|r| r.tool == tool) {
            report.limits = limits;
            report.limits_note = note;
            cx.notify();
        }
    }
}

impl gpui_kit::base::dock::Panel for UsageView {
    fn panel_name(&self) -> &'static str {
        "UsageView"
    }

    // Closing goes through the workspace.
    fn closable(&self, _: &App) -> bool {
        false
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(UsageViewEvent::Closed);
    }
}

impl gpui_kit::component::dock::Panel for UsageView {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let close = div()
            // The tab must not start a drag or select itself for this click.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Button::new("close-usage")
                    .icon(IconName::Close)
                    .ghost()
                    .xsmall()
                    .tab_stop(false)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(UsageViewEvent::CloseRequested))),
            );
        h_flex()
            .gap_1()
            .items_center()
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|_, _: &MouseDownEvent, _, cx| cx.emit(UsageViewEvent::CloseRequested)),
            )
            .child("AI Usage")
            .child(close)
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

/// Fixed height of the daily chart.
const CHART_HEIGHT: f32 = 180.0;

fn section_title(text: &str, cx: &App) -> Div {
    div()
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().foreground)
        .child(text.to_string())
}

fn muted(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

fn token_breakdown(t: &Tokens) -> String {
    format!(
        "in {} · out {} · cache read {} · cache write {}",
        format_tokens(t.input),
        format_tokens(t.output),
        format_tokens(t.cache_read),
        format_tokens(t.cache_write),
    )
}

fn limit_row(ix: usize, w: &LimitWindow, now_s: i64, cx: &App) -> impl IntoElement {
    let status = limit_status(w, now_s);
    let (percent, color) = match status {
        ms_usage::LimitStatus::Active { used_percent, .. } => {
            let theme = cx.theme();
            let color = if used_percent >= 90.0 {
                theme.danger
            } else if used_percent >= 75.0 {
                theme.warning
            } else {
                theme.primary
            };
            (used_percent as f32, color)
        }
        ms_usage::LimitStatus::Expired => (0.0, cx.theme().muted_foreground),
    };
    v_flex()
        .flex_1()
        .min_w(px(154.))
        .gap_1()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .child(w.label.clone()),
        )
        .child(
            Progress::new(("usage-limit", ix))
                .value(percent)
                .color(color),
        )
        .child(muted(limit_line(&status), cx))
}

fn metric(label: &str, value: String, cx: &App) -> Div {
    v_flex()
        .flex_1()
        .min_w(px(126.))
        .gap_1()
        .child(muted(label.to_owned(), cx))
        .child(
            div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .child(value),
        )
}

fn totals(summary: &Summary, details: bool, cx: &App) -> Div {
    let previous = summary.previous_7_days.fresh();
    let weekly_change = (previous > 0).then(|| {
        let change = (summary.last_7_days.fresh() as f64 / previous as f64 - 1.0) * 100.0;
        let percentage = if change.round() == 0.0 {
            "0%".into()
        } else {
            format!("{change:+.0}%")
        };
        format!("{percentage} vs prior 7 days")
    });
    h_flex().flex_wrap().items_start().gap_4().children(
        [
            ("Today", &summary.today, None),
            ("Last 7 days", &summary.last_7_days, weekly_change),
            ("Last 30 days", &summary.last_30_days, None),
        ]
        .map(|(label, tokens, comparison)| {
            metric(
                label,
                format!("{} tokens", format_tokens(tokens.fresh())),
                cx,
            )
            .children(comparison.map(|text| muted(text, cx)))
            .when(details, |col| col.child(muted(token_breakdown(tokens), cx)))
        }),
    )
}

fn activity_metrics(summary: &Summary, cx: &App) -> Option<Div> {
    let activity = summary.activity();
    if activity.active_days == 0 {
        return None;
    }
    let peak = activity.peak.map(|day| {
        metric(
            "Peak day",
            format!("{} tokens", format_tokens(day.tokens.fresh())),
            cx,
        )
        .child(muted(day_label(day.date), cx))
    });
    Some(
        v_flex()
            .gap_3()
            .pt_3()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(section_title("Activity · Last 30 days", cx))
            .child(
                h_flex()
                    .flex_wrap()
                    .items_start()
                    .gap_4()
                    .child(metric(
                        "Active days",
                        format!("{} of 30", activity.active_days),
                        cx,
                    ))
                    .child(metric(
                        "Average per active day",
                        format!("{} tokens", format_tokens(activity.average_fresh_tokens)),
                        cx,
                    ))
                    .children(peak),
            ),
    )
}

fn daily_chart(summary: &Summary, cx: &App) -> Option<impl IntoElement> {
    if summary.daily.is_empty() {
        return None;
    }
    let accent = cx.theme().primary;
    let chart = BarChart::new(summary.daily.clone())
        .fill(move |_, _, _, _| accent)
        .band_tick_count(5)
        .band(|d| day_label(d.date))
        .value(|d| d.tokens.fresh() as f64)
        .tooltip_value(|_, v| format_tokens(v as u64).into());
    Some(div().h(px(CHART_HEIGHT)).w_full().child(chart))
}

fn model_table(summary: &Summary, details: bool, cx: &App) -> Div {
    let cell = |value: String| div().w(px(84.)).flex_none().text_right().child(value);
    let header = h_flex()
        .gap_2()
        .py_1()
        .border_b_1()
        .border_color(cx.theme().border)
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(div().flex_1().child("Model"))
        .children(["Today", "7 days", "30 days"].map(|label| cell(label.into())))
        .when(details, |el| {
            el.children(
                ["Input", "Output", "Cache read", "Cache write"].map(|label| cell(label.into())),
            )
        });
    let rows = summary.by_model.iter().map(|model| {
        h_flex()
            .gap_2()
            .py_1()
            .text_sm()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(model.name.clone()),
            )
            .children(
                [
                    model.today.fresh(),
                    model.last_7_days.fresh(),
                    model.tokens.fresh(),
                ]
                .map(|n| cell(format_tokens(n))),
            )
            .when(details, |el| {
                el.children(
                    [
                        model.tokens.input,
                        model.tokens.output,
                        model.tokens.cache_read,
                        model.tokens.cache_write,
                    ]
                    .map(|n| cell(format_tokens(n))),
                )
            })
    });
    v_flex()
        .gap_1()
        .child(section_title(
            if details {
                "By model · Token breakdown for 30 days"
            } else {
                "By model · Input and output tokens"
            },
            cx,
        ))
        .child(
            div()
                .id("usage-model-table")
                .w_full()
                .overflow_x_scroll()
                .child(
                    v_flex()
                        .min_w(px(if details { 760. } else { 370. }))
                        .child(header)
                        .children(rows),
                ),
        )
}

/// A table of per-name token counts: name left, four numbers right.
fn rows_table(title: &str, rows: &[Row], home: Option<&Path>, cx: &App) -> Div {
    const NUM: f32 = 84.0;
    let cell = |text: String| div().w(px(NUM)).flex_none().text_right().child(text);
    let header = h_flex()
        .gap_2()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(div().flex_1().child("Name"))
        .child(cell("Input".into()))
        .child(cell("Output".into()))
        .child(cell("Cache read".into()))
        .child(cell("Cache write".into()));
    let body = rows.iter().map(|r| {
        let name = tilde(&r.name, home);
        h_flex()
            .gap_2()
            .py_1()
            .text_sm()
            .child(div().flex_1().min_w_0().truncate().child(name))
            .child(cell(format_tokens(r.tokens.input)))
            .child(cell(format_tokens(r.tokens.output)))
            .child(cell(format_tokens(r.tokens.cache_read)))
            .child(cell(format_tokens(r.tokens.cache_write)))
    });
    v_flex().gap_1().child(section_title(title, cx)).child(
        div()
            .id("usage-project-table")
            .w_full()
            .overflow_x_scroll()
            .child(v_flex().min_w(px(520.)).child(header).children(body)),
    )
}

impl UsageView {
    fn quota_panel(report: &ToolReport, now_s: i64, cx: &Context<Self>) -> Div {
        let is_claude = report.tool == Tool::ClaudeCode;
        let enabled = cx
            .global::<AppState>()
            .settings
            .get()
            .usage
            .claude_limits_opt_in;
        let windows = if is_claude && !enabled {
            &[][..]
        } else {
            &report.limits
        };
        let note = if is_claude && !enabled {
            Some(CLAUDE_LIMITS_OFF)
        } else {
            report
                .limits_note
                .as_deref()
                .filter(|note| *note != CLAUDE_LIMITS_OFF)
                .or_else(|| windows.is_empty().then_some("Waiting for usage limits…"))
        };
        let control = is_claude.then(|| {
            Button::new("usage-claude-limits")
                .label(if enabled { "Disable" } else { "Enable" })
                .accessibility_label(if enabled {
                    "Disable Claude usage limits"
                } else {
                    "Enable Claude usage limits"
                })
                .ghost()
                .small()
                .on_click(cx.listener(move |_, _, window, cx| {
                    crate::preferences::save(
                        Some("usage"),
                        "claude_limits_opt_in",
                        (!enabled).into(),
                        window,
                        cx,
                    );
                    let view = cx.weak_entity();
                    window.defer(cx, move |_, cx| {
                        let _ = view.update(cx, |view, cx| view.refresh(true, cx));
                    });
                }))
        });
        let title = if report.tool == Tool::OpenCode {
            "OpenCode Go limits"
        } else {
            "Usage limits"
        };
        v_flex()
            .gap_3()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().popover)
            .p_3()
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(section_title(title, cx))
                    .children(control),
            )
            .children((!windows.is_empty()).then(|| {
                h_flex().flex_wrap().items_start().gap_4().children(
                    windows
                        .iter()
                        .enumerate()
                        .map(|(ix, window)| limit_row(ix, window, now_s, cx)),
                )
            }))
            .children(note.map(|text| muted(text.to_owned(), cx)))
    }

    fn tool_body(&self, report: &ToolReport, now_s: i64, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let mut col = v_flex().gap_6().child(Self::quota_panel(report, now_s, cx));
        if report.tool == Tool::Antigravity {
            return col;
        }
        match &report.availability {
            Availability::NotFound(p) => {
                return col.child(
                    v_flex()
                        .gap_2()
                        .child(muted("No local usage data yet.", cx))
                        .when(self.show_details, |el| {
                            let path = tilde(&p.to_string_lossy(), self.home.as_deref());
                            el.child(muted(format!("Expected at {path}"), cx))
                        }),
                );
            }
            Availability::Failed(m) => {
                col = col.child(div().text_sm().text_color(theme.warning).child(m.clone()));
            }
            Availability::Ready => {}
        }

        let summary = &report.summary;
        if matches!(report.availability, Availability::Ready) && summary.last_30_days.is_zero() {
            return col.child(muted("No usage recorded in the last 30 days.", cx));
        }
        col = col
            .child(totals(summary, self.show_details, cx))
            .children(activity_metrics(summary, cx));
        if let Some(chart) = daily_chart(summary, cx) {
            col = col.child(
                v_flex()
                    .gap_2()
                    .child(section_title("Daily tokens · Last 30 days", cx))
                    .child(chart),
            );
        }
        if !summary.by_model.is_empty() {
            col = col.child(model_table(summary, self.show_details, cx));
        }
        if !self.show_details {
            return col;
        }
        let home = self.home.as_deref();
        if !summary.by_project.is_empty() {
            col = col.child(rows_table(
                "By project (last 30 days)",
                &summary.by_project,
                home,
                cx,
            ));
        }
        col
    }
}

impl Render for UsageView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = self.painted_bounds.clone();
        let theme = cx.theme();
        let now_s = chrono::Utc::now().timestamp();

        let reports = self.reports.as_deref().unwrap_or_default();
        let tabs = (!reports.is_empty()).then(|| {
            let selected = reports
                .iter()
                .position(|r| r.tool == self.tool)
                .unwrap_or(0);
            TabBar::new("usage-tools")
                .segmented()
                .selected_index(selected)
                .on_click(cx.listener(|this, ix: &usize, _, cx| {
                    if let Some(report) =
                        this.reports.as_deref().and_then(|reports| reports.get(*ix))
                    {
                        this.tool = report.tool;
                        cx.notify();
                    }
                }))
                .children(reports.iter().map(|r| Tab::new().label(r.tool.label())))
        });
        let updated = self.updated_at.and_then(|ms| {
            chrono::DateTime::from_timestamp_millis(ms).map(|t| {
                t.with_timezone(&chrono::Local)
                    .format("Updated %H:%M:%S")
                    .to_string()
            })
        });
        let header = h_flex()
            .flex_wrap()
            .flex_shrink_0()
            .px_5()
            .py_3()
            .gap_3()
            .items_center()
            .justify_between()
            .children(tabs)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .when(!reports.is_empty(), |el| {
                        el.child(
                            Button::new("usage-details")
                                .label("Details")
                                .ghost()
                                .small()
                                .selected(self.show_details)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_details = !this.show_details;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Button::new("usage-refresh")
                            .label("Refresh")
                            .tooltip(updated.unwrap_or_else(|| "Refresh usage".into()))
                            .ghost()
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(true, cx))),
                    ),
            );

        let content = if self.engine.is_none() {
            div()
                .text_sm()
                .text_color(theme.danger)
                .child("Can't find your home directory ($HOME is not set).")
        } else if let Some(report) = reports.iter().find(|r| r.tool == self.tool) {
            self.tool_body(report, now_s, cx)
        } else if self.refresh_failed {
            div()
        } else if self.reports.is_some() {
            muted("No supported AI agents found.", cx)
        } else {
            muted("Checking for AI agents…", cx)
        };

        v_flex()
            .id("usage")
            .key_context("UsageView")
            .track_focus(&self.root_focus)
            .size_full()
            .relative()
            .bg(theme.background)
            .child(
                canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(header)
            .child(
                div()
                    .id("usage-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_5()
                    .pt_2()
                    .pb_5()
                    .when(self.refresh_failed, |el| {
                        el.child(muted(
                            "Usage refresh failed. Retrying on the next update.",
                            cx,
                        ))
                    })
                    .child(content),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::prelude::v1::test;

    use super::*;

    #[test]
    fn refresh_can_retry_a_panicking_provider() {
        struct PanicOnce(bool);
        impl ms_usage::Provider for PanicOnce {
            fn tool(&self) -> Tool {
                Tool::Codex
            }
            fn refresh(&mut self) -> Availability {
                assert!(!std::mem::take(&mut self.0), "injected provider failure");
                Availability::Ready
            }
            fn records(&self) -> &[ms_usage::UsageRecord] {
                &[]
            }
        }
        let engine = Mutex::new(UsageEngine::with_parts(
            vec![Box::new(PanicOnce(true))],
            Arc::new(|_| Ok(Vec::new())),
        ));
        let opts = RefreshOptions {
            force: true,
            claude_limits_opt_in: false,
        };
        let absent = read_usage(&engine, opts, &[], None).expect("skips absent provider");
        assert!(absent.reports.is_empty());
        assert!(absent.limits_due.is_empty());
        assert!(read_usage(&engine, opts, &[Tool::Codex], None).is_none());
        let update = read_usage(&engine, opts, &[Tool::Codex], None).expect("retry recovers");
        assert_eq!(update.reports[0].availability, Availability::Ready);
    }

    #[test]
    fn a_refresh_during_a_refresh_is_queued() {
        assert_eq!(plan_refresh(false), Refresh::Start);
        assert_eq!(plan_refresh(true), Refresh::Queue);
    }
}
