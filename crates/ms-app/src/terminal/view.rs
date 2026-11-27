//! The terminal view: owns the PTY handle and drives repaints.

use std::cell::Cell;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::dock::PanelEvent;
use gpui_kit::*;
use ms_term_core::{GridSize, SpawnOptions, TermEvent, TerminalHandle, encode_paste};

use super::element::TerminalElement;
use crate::actions::terminal as term_actions;
use crate::app_config::ShellConfig;
use crate::input_router::TerminalRegistry;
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
    /// IME composition text (preedit), drawn underlined at the cursor.
    preedit: Option<String>,
    /// Cursor `(row, col)` as last painted; positions the IME popup.
    cursor_cell: Rc<Cell<(u16, u16)>>,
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

        TerminalRegistry::register(cx.weak_entity(), cx);

        Self {
            handle: Arc::new(handle),
            focus: cx.focus_handle(),
            title: None,
            exited: false,
            sync_timer: None,
            font_cache: None,
            last_size: Rc::default(),
            preedit: None,
            cursor_cell: Rc::default(),
            _wakeups: wakeups,
        }
    }

    pub fn handle(&self) -> &TerminalHandle {
        &self.handle
    }

    pub fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    /// True while IME preedit text is shown.
    pub fn is_composing(&self) -> bool {
        self.preedit.is_some()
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
        self.drain_events(window, cx);
        self.schedule_sync_flush(window, cx);
        cx.notify();
    }

    /// Handle every queued core event (title, clipboard, child exit, ...).
    fn drain_events(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
    fn schedule_sync_flush(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(deadline) = self.handle.with_core(|c| c.sync_deadline()) else {
            self.sync_timer = None;
            return;
        };
        let wait = deadline.saturating_duration_since(Instant::now());
        self.sync_timer = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.handle.flush_sync_if_due(Instant::now()) {
                    // Events flushed output produced (title, clipboard, exit)
                    // must not wait for the next PTY wakeup.
                    this.drain_events(window, cx);
                    cx.notify();
                }
                this.schedule_sync_flush(window, cx);
            });
        }));
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.handle.with_core(|c| c.selection_text()) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        let mode = self.handle.with_core(|c| c.mode());
        self.handle.write(encode_paste(&text, mode));
    }

    fn clear_scrollback(&mut self, cx: &mut Context<Self>) {
        self.handle.with_core(|c| c.clear_scrollback());
        cx.notify();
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
            .on_action(cx.listener(|this, _: &term_actions::Copy, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &term_actions::Paste, _, cx| this.paste(cx)))
            .on_action(
                cx.listener(|this, _: &term_actions::Clear, _, cx| this.clear_scrollback(cx)),
            )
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
                focus: self.focus.clone(),
                view: cx.entity(),
                preedit: self.preedit.clone().map(Into::into),
                cursor_cell: self.cursor_cell.clone(),
            })
    }
}

/// IME integration (map section 5.3). Plain typed text, shifted text and
/// dead-key/compose results arrive through `replace_text_in_range`; the router
/// never encodes them, so each reaches the PTY once. A terminal has no text
/// model, so the document-query methods answer "empty".
impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _range: Range<usize>,
        _adjusted: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.preedit.as_ref().map(|p| 0..p.encode_utf16().count())
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.preedit.take().is_some() {
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.preedit.take().is_some() {
            cx.notify();
        }
        if !text.is_empty() {
            self.handle.write(text.as_bytes().to_vec());
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preedit = (!new_text.is_empty()).then(|| new_text.to_string());
        cx.notify();
    }

    /// The cursor cell, so the IME popup sits at the cursor.
    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let cell = self.font_cache.as_ref()?.cell;
        let (row, col) = self.cursor_cell.get();
        Some(Bounds::new(
            point(
                element_bounds.origin.x + cell.width * f32::from(col),
                element_bounds.origin.y + cell.height * f32::from(row),
            ),
            size(cell.width, cell.height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}
