//! What the program in a tab is doing, and telling the user about it while
//! they look elsewhere. Also the focus reports programs ask for (mode 1004),
//! which they use to decide the same thing.

use std::time::{Duration, Instant};

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;
use ms_term_core::{ProgramState, ProgramStatus, TermMode};

use super::view::{TerminalView, TerminalViewEvent};
use crate::app_state::AppState;
use crate::notify::{self, Alert, Attention, Source};

/// A program often says the same thing twice (a status and a bell).
const ALERT_GAP: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct Activity {
    command_started: Option<Instant>,
    status: Option<ProgramStatus>,
    /// Set until the tab is looked at.
    attention: Option<Attention>,
    last_alert: Option<Instant>,
    reported_focus: bool,
}

impl Activity {
    /// The shell is gone: nothing runs any more.
    pub(super) fn exited(&mut self) {
        self.command_started = None;
        self.status = None;
    }
}

impl TerminalView {
    pub(super) fn command_started(&mut self) {
        self.activity.command_started = Some(Instant::now());
    }

    pub(super) fn command_finished(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(started) = self.activity.command_started.take() else {
            return;
        };
        let settings = cx.global::<AppState>().settings.get().notifications;
        if let Some(alert) = notify::command_alert(started.elapsed(), settings.command_seconds) {
            self.alert(alert, Source::Command, None, window, cx);
        }
    }

    pub(super) fn program_status(
        &mut self,
        status: Option<ProgramStatus>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = self.activity.status.as_ref().map(|status| status.state);
        self.activity.status = status;
        cx.emit(TerminalViewEvent::TitleChanged);
        let Some(status) = &self.activity.status else {
            return;
        };
        let program = status.app.as_deref().map(notify::program_name);
        if let Some(alert) = notify::status_alert(previous, status) {
            self.alert(alert, Source::Program, program, window, cx);
        }
    }

    /// A notification or bell from the program itself.
    pub(super) fn program_alert(
        &mut self,
        source: Source,
        title: Option<String>,
        body: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let alert = Alert {
            attention: Attention::Done,
            body,
        };
        self.alert(alert, source, title, window, cx);
    }

    /// Whether the user can be assumed to see this tab.
    fn is_watched(&self, window: &Window, cx: &App) -> bool {
        window.is_window_active() && self.has_focus_within(window, cx)
    }

    fn alert(
        &mut self,
        alert: Alert,
        source: Source,
        title: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_watched(window, cx) {
            return;
        }
        let activity = &mut self.activity;
        let more_urgent = activity.attention.is_none_or(|old| alert.attention > old);
        activity.attention = activity.attention.max(Some(alert.attention));
        cx.emit(TerminalViewEvent::TitleChanged);
        cx.notify();
        let repeated = activity
            .last_alert
            .is_some_and(|at| at.elapsed() < ALERT_GAP);
        let settings = cx.global::<AppState>().settings.get().notifications;
        if !notify::wanted(source, &settings) || (repeated && !more_urgent) {
            return;
        }
        self.activity.last_alert = Some(Instant::now());
        if !window.is_window_active() {
            window.request_attention();
        }
        let title = title.unwrap_or_else(|| notify::tidy_title(&self.title()).to_owned());
        notify::show(cx.entity_id().as_u64(), &title, &alert.body, cx);
        if settings.sound {
            notify::play_sound(cx);
        }
    }

    /// Follow where the user is looking: clear the tab's mark when it is seen
    /// and report the change to a program that asked for it. `here` is whether
    /// keyboard focus is inside this tab.
    pub(super) fn sync_focus(&mut self, here: bool, window: &mut Window, cx: &mut Context<Self>) {
        let watched = here && window.is_window_active();
        if watched {
            if self.activity.attention.take().is_some() {
                cx.emit(TerminalViewEvent::TitleChanged);
                cx.notify();
            }
            if self.activity.last_alert.take().is_some() {
                notify::dismiss(cx.entity_id().as_u64(), cx);
            }
        }
        if watched != self.activity.reported_focus {
            self.activity.reported_focus = watched;
            if let Some(handle) = self.handle()
                && handle
                    .with_core(|core| core.mode())
                    .contains(TermMode::FOCUS_IN_OUT)
            {
                handle.write(if watched { b"\x1b[I" } else { b"\x1b[O" }.to_vec());
            }
        }
    }

    /// The dot a tab shows: waiting for the user, finished unseen or working.
    pub(super) fn activity_marker(&self, cx: &App) -> Option<impl IntoElement> {
        let theme = cx.theme();
        let working = self
            .activity
            .status
            .as_ref()
            .is_some_and(|status| status.state == ProgramState::Working);
        let (color, label) = match self.activity.attention {
            Some(Attention::NeedsInput) => (theme.warning, "Needs your input"),
            Some(Attention::Error) => (theme.danger, "Stopped with an error"),
            Some(Attention::Done) => (theme.primary, "Finished"),
            None if working => (theme.muted_foreground, "Working"),
            None => return None,
        };
        Some(
            div()
                .id("terminal-activity")
                .flex_shrink_0()
                .size(px(7.))
                .rounded_full()
                .bg(color)
                .aria_label(label),
        )
    }
}
