//! The AI usage tab: owns the engine and refreshes it in the background.
//!
//! The engine does all its blocking work (parsing, SQLite, `curl`) inside
//! `cx.background_spawn`; its lock is never taken on the UI thread. Refreshes
//! never overlap: a request that arrives while one runs is remembered and
//! runs once the current one is done.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;
use ms_usage::{Availability, RefreshOptions, ToolReport, UsageEngine, UsagePaths};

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

/// The placeholder text for one tool's availability.
fn availability_text(availability: &Availability) -> String {
    match availability {
        Availability::Ready => "ready".to_string(),
        Availability::NotFound(_) => "not found".to_string(),
        Availability::Failed(message) => message.clone(),
    }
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
    updated_at: Option<i64>,
    in_flight: bool,
    pending_force: bool,
    refresh_task: Task<()>,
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
            updated_at: None,
            in_flight: false,
            pending_force: false,
            refresh_task: Task::ready(()),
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
            let reports = cx
                .background_spawn(async move {
                    let now_ms = chrono::Utc::now().timestamp_millis();
                    // A poisoned lock only means an earlier refresh panicked.
                    let mut engine = engine.lock().unwrap_or_else(|e| e.into_inner());
                    engine.refresh(now_ms, &chrono::Local, opts)
                })
                .await;
            let _ = this.update(cx, |this, cx| this.apply(reports, cx));
        });
    }

    fn apply(&mut self, reports: Vec<ToolReport>, cx: &mut Context<Self>) {
        self.reports = Some(reports);
        self.updated_at = Some(chrono::Utc::now().timestamp_millis());
        self.in_flight = false;
        cx.notify();
        if std::mem::take(&mut self.pending_force) {
            self.refresh(true, cx);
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

impl Render for UsageView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = self.painted_bounds.clone();
        let theme = cx.theme();
        let line = |text: String, danger: bool| {
            div()
                .text_sm()
                .text_color(if danger {
                    theme.danger
                } else {
                    theme.muted_foreground
                })
                .child(text)
        };
        let lines: Vec<Div> = if self.engine.is_none() {
            vec![line(
                "Can't find your home directory ($HOME is not set).".into(),
                true,
            )]
        } else if let Some(reports) = &self.reports {
            reports
                .iter()
                .map(|r| {
                    line(
                        format!("{}: {}", r.tool.label(), availability_text(&r.availability)),
                        false,
                    )
                })
                .collect()
        } else {
            vec![line("Loading usage…".into(), false)]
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
            .child(v_flex().p_3().gap_1().children(lines))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::prelude::v1::test;

    use super::*;

    #[test]
    fn availability_placeholder_text() {
        assert_eq!(availability_text(&Availability::Ready), "ready");
        assert_eq!(
            availability_text(&Availability::NotFound(PathBuf::from("/x"))),
            "not found"
        );
        assert_eq!(
            availability_text(&Availability::Failed("boom".into())),
            "boom"
        );
    }

    #[test]
    fn a_refresh_during_a_refresh_is_queued() {
        assert_eq!(plan_refresh(false), Refresh::Start);
        assert_eq!(plan_refresh(true), Refresh::Queue);
    }
}
