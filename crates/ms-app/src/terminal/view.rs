//! The terminal view: owns the PTY handle and drives repaints.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::dock::PanelEvent;
use gpui_kit::*;
use ms_term_core::{GridSize, SpawnOptions, TermEvent, TerminalHandle};

use super::element::TerminalElement;
use crate::app_config::ShellConfig;
use crate::metrics::{CellMetrics, measure_cell, resolve_mono_family};

/// Minimum gap between repaints caused by PTY output.
const COALESCE: Duration = Duration::from_millis(4);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalViewEvent {
    TitleChanged,
    Exited,
}

/// Resolved font and cell size for one `(family, size)` request.
struct FontCache {
    requested: (String, f32),
    family: SharedString,
    cell: CellMetrics,
}

pub struct TerminalView {
    handle: Arc<TerminalHandle>,
    focus: FocusHandle,
    title: Option<SharedString>,
    exited: bool,
    sync_timer: Option<Task<()>>,
    font_cache: Option<FontCache>,
    last_size: Rc<Cell<Option<GridSize>>>,
    _wakeups: Task<()>,
}

impl EventEmitter<TerminalViewEvent> for TerminalView {}
impl EventEmitter<PanelEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TerminalView {
    pub fn new(cwd: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let scrollback = cx.global::<ShellConfig>().settings.scrollback_lines;
        let (tx, rx) = smol::channel::bounded::<()>(1);
        let wake = move || {
            // Full means a wakeup is already pending; Closed means the view is gone.
            let _ = tx.try_send(());
        };
        let opts = |shell| SpawnOptions {
            cwd: cwd.clone(),
            shell,
            cols: 80,
            rows: 24,
            scrollback,
        };
        let handle = TerminalHandle::spawn(opts(None), wake.clone())
            .or_else(|e| {
                eprintln!("ms-terminal: default shell failed ({e}); trying /bin/sh");
                TerminalHandle::spawn(opts(Some(("/bin/sh".into(), Vec::new()))), wake)
            })
            .expect("spawn a shell");

        let wakeups = cx.spawn_in(window, async move |this, cx| {
            while rx.recv().await.is_ok() {
                // Let a burst of output settle into one repaint.
                cx.background_executor().timer(COALESCE).await;
                let _ = rx.try_recv();
                if this
                    .update_in(cx, |this, window, cx| this.on_wakeup(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        });

        Self {
            handle: Arc::new(handle),
            focus: cx.focus_handle(),
            title: None,
            exited: false,
            sync_timer: None,
            font_cache: None,
            last_size: Rc::default(),
            _wakeups: wakeups,
        }
    }

    #[allow(dead_code)] // used by input handling in Task 7
    pub fn handle(&self) -> &TerminalHandle {
        &self.handle
    }

    /// The OSC title if set, else "shell".
    pub fn title(&self) -> SharedString {
        self.title.clone().unwrap_or_else(|| "shell".into())
    }

    #[allow(dead_code)] // used by tab closing in Task 8
    pub fn has_exited(&self) -> bool {
        self.exited
    }

    fn on_wakeup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for event in self.handle.poll_events() {
            match event {
                TermEvent::Title(t) => self.set_title(Some(t.into()), window, cx),
                TermEvent::ResetTitle => self.set_title(None, window, cx),
                TermEvent::ClipboardStore(text) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                TermEvent::ChildExit(_) => {
                    self.exited = true;
                    cx.emit(TerminalViewEvent::Exited);
                }
                TermEvent::Bell
                | TermEvent::PtyWrite(_)
                | TermEvent::Cwd(_)
                | TermEvent::Wakeup => {}
            }
        }
        self.schedule_sync_flush(cx);
        cx.notify();
    }

    fn set_title(
        &mut self,
        title: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.title = title;
        if self.focus.is_focused(window) {
            window.set_window_title(&self.title());
        }
        cx.emit(TerminalViewEvent::TitleChanged);
    }

    /// Arm a timer for the pending synchronized-output deadline, replacing any older one.
    fn schedule_sync_flush(&mut self, cx: &mut Context<Self>) {
        let Some(deadline) = self.handle.with_core(|c| c.sync_deadline()) else {
            self.sync_timer = None;
            return;
        };
        let wait = deadline.saturating_duration_since(Instant::now());
        self.sync_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                if this.handle.flush_sync_if_due(Instant::now()) {
                    cx.notify();
                }
                this.schedule_sync_flush(cx);
            });
        }));
    }

    /// Resolve the font once per `(family, size)` and reuse it.
    fn font_for(
        &mut self,
        family: &str,
        size: f32,
        window: &Window,
    ) -> (SharedString, CellMetrics) {
        let stale = self
            .font_cache
            .as_ref()
            .is_none_or(|c| c.requested.0 != family || c.requested.1 != size);
        if stale {
            let resolved = resolve_mono_family(family, window);
            let cell = measure_cell(&resolved, size, window);
            self.font_cache = Some(FontCache {
                requested: (family.to_string(), size),
                family: resolved,
                cell,
            });
        }
        let c = self.font_cache.as_ref().expect("cache just filled");
        (c.family.clone(), c.cell)
    }
}

impl gpui_kit::base::dock::Panel for TerminalView {
    fn panel_name(&self) -> &'static str {
        "TerminalView"
    }
}

impl gpui_kit::component::dock::Panel for TerminalView {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(self.title())
    }

    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        TerminalView::title(self)
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (palette, selection, family, size) = {
            let config = cx.global::<ShellConfig>();
            (
                config.theme.terminal.clone(),
                config.theme.selection,
                config.settings.terminal_font_family.clone(),
                config.settings.terminal_font_size,
            )
        };
        let (family, cell) = self.font_for(&family, size, window);
        let background: Hsla = rgb((u32::from(palette.background.r) << 16)
            | (u32::from(palette.background.g) << 8)
            | u32::from(palette.background.b))
        .into();
        div()
            .id("terminal")
            .key_context("Terminal")
            .track_focus(&self.focus)
            .size_full()
            .bg(background)
            .child(TerminalElement {
                handle: self.handle.clone(),
                palette,
                selection,
                family,
                font_size: px(size),
                cell,
                focused: self.focus.is_focused(window),
                last_size: self.last_size.clone(),
            })
    }
}
