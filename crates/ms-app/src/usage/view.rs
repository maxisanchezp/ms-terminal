//! The AI usage tab: owns the engine and refreshes it in the background.
//!
//! The engine does all its blocking work (parsing, SQLite, `curl`) inside
//! `cx.background_spawn`; its lock is never taken on the UI thread. Refreshes
//! never overlap: a request that arrives while one runs is remembered and
//! runs once the current one is done.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::chart::BarChart;
use gpui_kit::component::description_list::DescriptionList;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;
use ms_usage::{
    Availability, LimitWindow, LimitsFetcher, RefreshOptions, Row, Summary, Tokens, Tool,
    ToolReport, UsageEngine, UsagePaths, limit_status,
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

pub struct UsageView {
    /// `None` when `$HOME` is unset: nothing can be read.
    engine: Option<Arc<Mutex<UsageEngine>>>,
    reports: Option<Vec<ToolReport>>,
    tool: Tool,
    /// `$HOME`, resolved once, for shortening paths.
    home: Option<PathBuf>,
    updated_at: Option<i64>,
    in_flight: bool,
    pending_force: bool,
    refresh_task: Task<()>,
    /// The Claude limits fetch (curl) runs on its own so a slow network never
    /// delays the log refreshes. Dropping the view cancels it.
    limits_task: Task<()>,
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
            home: std::env::var_os("HOME").map(PathBuf::from),
            updated_at: None,
            in_flight: false,
            pending_force: false,
            refresh_task: Task::ready(()),
            limits_task: Task::ready(()),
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
            let (reports, due) = cx
                .background_spawn(async move {
                    let now_ms = chrono::Utc::now().timestamp_millis();
                    // A poisoned lock only means an earlier refresh panicked.
                    let mut engine = engine.lock().unwrap_or_else(|e| e.into_inner());
                    let reports = engine.refresh(now_ms, &chrono::Local, opts);
                    let due = engine.claude_limits_due(now_ms, opts);
                    (reports, due.map(|fetcher| (fetcher, now_ms)))
                })
                .await;
            let _ = this.update(cx, |this, cx| this.apply(reports, due, cx));
        });
    }

    fn apply(
        &mut self,
        reports: Vec<ToolReport>,
        due: Option<(LimitsFetcher, i64)>,
        cx: &mut Context<Self>,
    ) {
        self.reports = Some(reports);
        self.updated_at = Some(chrono::Utc::now().timestamp_millis());
        self.in_flight = false;
        if let Some((fetcher, now_ms)) = due {
            self.fetch_claude_limits(fetcher, now_ms, cx);
        }
        cx.notify();
        if std::mem::take(&mut self.pending_force) {
            self.refresh(true, cx);
        }
    }
}

impl UsageView {
    /// Runs the blocking fetch in the background, outside the engine lock,
    /// then records the outcome and patches the Claude report.
    fn fetch_claude_limits(&mut self, fetcher: LimitsFetcher, now_ms: i64, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        self.limits_task = cx.spawn(async move |this, cx| {
            let shown = cx
                .background_spawn(async move {
                    let result = fetcher(now_ms);
                    let mut engine = engine.lock().unwrap_or_else(|e| e.into_inner());
                    engine.record_claude_limits(result)
                })
                .await;
            let _ = this.update(cx, |this, cx| this.apply_claude_limits(shown, cx));
        });
    }

    fn apply_claude_limits(
        &mut self,
        (limits, note): (Vec<LimitWindow>, Option<String>),
        cx: &mut Context<Self>,
    ) {
        let claude = self
            .reports
            .iter_mut()
            .flatten()
            .find(|r| r.tool == Tool::ClaudeCode);
        if let Some(report) = claude {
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
        .gap_1()
        .child(div().text_sm().child(w.label.clone()))
        .child(
            Progress::new(("usage-limit", ix))
                .value(percent)
                .color(color),
        )
        .child(muted(limit_line(&status), cx))
}

fn totals(summary: &Summary, cx: &App) -> DescriptionList {
    let muted_fg = cx.theme().muted_foreground;
    let item = |label: &'static str, t: &Tokens| {
        let value = v_flex()
            .child(format!("{} tokens", format_tokens(t.fresh())))
            .child(
                div()
                    .text_xs()
                    .text_color(muted_fg)
                    .child(token_breakdown(t)),
            )
            .into_any_element();
        (label, value)
    };
    let mut list = DescriptionList::vertical().bordered(false).columns(3);
    for (label, value) in [
        item("Today", &summary.today),
        item("Last 7 days", &summary.last_7_days),
        item("Last 30 days", &summary.last_30_days),
    ] {
        list = list.item(label, value, 1);
    }
    list
}

fn daily_chart(summary: &Summary) -> Option<impl IntoElement> {
    if summary.daily.is_empty() {
        return None;
    }
    let chart = BarChart::new(summary.daily.clone())
        .band(|d| day_label(d.date))
        .value(|d| d.tokens.fresh() as f64)
        .tooltip_value(|_, v| format_tokens(v as u64).into());
    Some(div().h(px(CHART_HEIGHT)).w_full().child(chart))
}

/// A table of per-name token counts: name left, four numbers right.
fn rows_table(title: &str, rows: &[Row], home: Option<&Path>, paths: bool, cx: &App) -> Div {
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
        let name = if paths {
            tilde(&r.name, home)
        } else {
            r.name.clone()
        };
        h_flex()
            .gap_2()
            .text_sm()
            .child(div().flex_1().min_w_0().truncate().child(name))
            .child(cell(format_tokens(r.tokens.input)))
            .child(cell(format_tokens(r.tokens.output)))
            .child(cell(format_tokens(r.tokens.cache_read)))
            .child(cell(format_tokens(r.tokens.cache_write)))
    });
    v_flex()
        .gap_1()
        .child(section_title(title, cx))
        .child(header)
        .children(body)
}

impl UsageView {
    fn tool_body(&self, report: &ToolReport, now_s: i64, cx: &App) -> Div {
        let theme = cx.theme();
        let mut col = v_flex().gap_4();
        match &report.availability {
            Availability::NotFound(p) => {
                let shown = tilde(&p.to_string_lossy(), self.home.as_deref());
                return col.child(muted(
                    format!("Not found: {shown}. Is {} installed?", report.tool.label()),
                    cx,
                ));
            }
            Availability::Failed(m) => {
                col = col.child(div().text_sm().text_color(theme.warning).child(m.clone()));
            }
            Availability::Ready => {}
        }

        if !report.limits.is_empty() || report.limits_note.is_some() {
            let mut limits = v_flex().gap_3().child(section_title("Limits", cx));
            if report.tool == Tool::ClaudeCode && !report.limits.is_empty() {
                limits = limits
                    .child(div().child(Tag::warning().small().child("unofficial, may break")));
            }
            for (ix, w) in report.limits.iter().enumerate() {
                limits = limits.child(limit_row(ix, w, now_s, cx));
            }
            if let Some(note) = &report.limits_note {
                limits = limits.child(muted(note.clone(), cx));
            }
            col = col.child(limits);
        }

        let summary = &report.summary;
        if matches!(report.availability, Availability::Ready) && summary.last_30_days.is_zero() {
            return col.child(muted("No usage recorded in the last 30 days.", cx));
        }
        col = col.child(totals(summary, cx));
        if let Some(chart) = daily_chart(summary) {
            col = col.child(
                v_flex()
                    .gap_2()
                    .child(section_title("Daily, last 30 days (input + output)", cx))
                    .child(chart),
            );
        }
        let home = self.home.as_deref();
        if !summary.by_model.is_empty() {
            col = col.child(rows_table(
                "By model (last 30 days)",
                &summary.by_model,
                home,
                false,
                cx,
            ));
        }
        if !summary.by_project.is_empty() {
            col = col.child(rows_table(
                "By project (last 30 days)",
                &summary.by_project,
                home,
                true,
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

        let selected = Tool::ALL.iter().position(|t| *t == self.tool).unwrap_or(0);
        let tabs = TabBar::new("usage-tools")
            .segmented()
            .selected_index(selected)
            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                if let Some(tool) = Tool::ALL.get(*ix) {
                    this.tool = *tool;
                    cx.notify();
                }
            }))
            .children(Tool::ALL.iter().map(|t| Tab::new().label(t.label())));
        let updated = self.updated_at.and_then(|ms| {
            chrono::DateTime::from_timestamp_millis(ms).map(|t| {
                t.with_timezone(&chrono::Local)
                    .format("Updated %H:%M:%S")
                    .to_string()
            })
        });
        let header = h_flex()
            .p_3()
            .gap_3()
            .items_center()
            .justify_between()
            .child(tabs)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .children(updated.map(|u| muted(u, cx)))
                    .child(
                        Button::new("usage-refresh")
                            .label("Refresh")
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
        } else if let Some(report) = self
            .reports
            .as_ref()
            .and_then(|rs| rs.iter().find(|r| r.tool == self.tool))
        {
            self.tool_body(report, now_s, cx)
        } else {
            muted("Loading usage…", cx)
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
                    .px_3()
                    .pb_3()
                    .child(content),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::prelude::v1::test;

    use super::*;

    #[test]
    fn a_refresh_during_a_refresh_is_queued() {
        assert_eq!(plan_refresh(false), Refresh::Start);
        assert_eq!(plan_refresh(true), Refresh::Queue);
    }
}
