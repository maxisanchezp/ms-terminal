//! The editor tab: a gpui-kit `Editor` with file bookkeeping, or a read-only
//! notice for files that cannot be edited.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::input::{Editor, EditorState, InputEvent, Position, Redo, TabSize};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _};
use gpui_kit::*;
use ms_files::{DiskState, Loaded, atomic_write, language_for, load_file};

use super::buffer::BufferMeta;
use crate::actions::editor as actions;
use crate::app_state::AppState;
use crate::metrics::resolve_mono_family;

/// Quiet time after the last edit before the dirty flag is recomputed.
const DIRTY_DEBOUNCE: Duration = Duration::from_millis(150);

const BINARY_NOTICE: &str = "Binary file — not shown";
const TOO_LARGE_NOTICE: &str = "File is larger than 4 MB — open it in a terminal";
const NOT_UTF8_NOTICE: &str = "Not UTF-8 — not shown";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorViewEvent {
    DirtyChanged,
    Saved,
    Closed,
}

enum Body {
    Text {
        state: Entity<EditorState>,
        meta: BufferMeta,
    },
    /// A read-only message in place of the file.
    Notice(SharedString),
}

pub struct EditorView {
    path: PathBuf,
    body: Body,
    /// Ancestor of the editor and its find bar; focus anywhere inside counts
    /// as "this editor is focused".
    root_focus: FocusHandle,
    dirty: bool,
    saving: bool,
    soft_wrap: bool,
    dirty_task: Option<Task<()>>,
    painted_bounds: Rc<Cell<Bounds<Pixels>>>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<EditorViewEvent> for EditorView {}
impl EventEmitter<PanelEvent> for EditorView {}

impl Focusable for EditorView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.body {
            Body::Text { state, .. } => state.focus_handle(cx),
            Body::Notice(_) => self.root_focus.clone(),
        }
    }
}

impl EditorView {
    /// Load `path` (already canonical when it exists) into a new editor.
    pub fn open(path: PathBuf, window: &mut Window, cx: &mut App) -> Entity<EditorView> {
        cx.new(|cx| Self::new(path, window, cx))
    }

    fn new(path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();
        let body = match load_file(&path) {
            Err(e) => Body::Notice(format!("Couldn't open {}: {e}", file_name(&path)).into()),
            Ok((Loaded::Binary, _)) => Body::Notice(BINARY_NOTICE.into()),
            Ok((Loaded::TooLarge { .. }, _)) => Body::Notice(TOO_LARGE_NOTICE.into()),
            Ok((Loaded::NotUtf8, _)) => Body::Notice(NOT_UTF8_NOTICE.into()),
            Ok((
                Loaded::Text {
                    text,
                    line_ending,
                    trailing_newline,
                },
                disk,
            )) => {
                let language = language_for(&path, text.lines().next());
                let state = cx.new(|cx| {
                    let mut state = EditorState::new(window, cx)
                        .language(language)
                        .soft_wrap(false)
                        .tab_size(TabSize {
                            tab_size: 4,
                            hard_tabs: false,
                        });
                    state.set_value(text.clone(), window, cx);
                    state
                });
                subs.push(cx.subscribe_in(
                    &state,
                    window,
                    |this, _, event: &InputEvent, window, cx| {
                        if matches!(event, InputEvent::Change) {
                            this.schedule_dirty_check(window, cx);
                        }
                    },
                ));
                let meta =
                    BufferMeta::new(path.clone(), line_ending, trailing_newline, disk, &text);
                Body::Text { state, meta }
            }
        };
        Self {
            path,
            body,
            root_focus: cx.focus_handle(),
            dirty: false,
            saving: false,
            soft_wrap: false,
            dirty_task: None,
            painted_bounds: Rc::new(Cell::new(Bounds::default())),
            _subs: subs,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Read by Task 6's close and quit prompts.
    #[allow(dead_code)]
    pub fn is_dirty(&self, _cx: &App) -> bool {
        self.dirty
    }

    /// Where the editor was last painted, in window coordinates.
    pub fn painted_bounds(&self) -> Bounds<Pixels> {
        self.painted_bounds.get()
    }

    /// True when keyboard focus is on the editor or its find bar.
    pub fn has_focus_within(&self, window: &Window, cx: &App) -> bool {
        self.root_focus.contains_focused(window, cx)
    }

    /// Move the cursor to 1-based `line`.
    pub fn goto_line(&mut self, line: u32, window: &mut Window, cx: &mut Context<Self>) {
        if let Body::Text { state, .. } = &self.body {
            let position = Position::new(line.saturating_sub(1), 0);
            state.update(cx, |s, cx| s.set_cursor_position(position, window, cx));
        }
    }

    /// Restart the debounce; the flag is recomputed when edits go quiet.
    fn schedule_dirty_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dirty_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(DIRTY_DEBOUNCE).await;
            let _ = this.update(cx, |this, cx| this.refresh_dirty(cx));
        }));
    }

    /// Compare the buffer with the saved text. Emits and notifies the dock
    /// only when the value flips.
    fn refresh_dirty(&mut self, cx: &mut Context<Self>) {
        let Body::Text { state, meta } = &self.body else {
            return;
        };
        let dirty = meta.is_dirty(&state.read(cx).value());
        if dirty != self.dirty {
            self.dirty = dirty;
            cx.emit(EditorViewEvent::DirtyChanged);
            cx.emit(PanelEvent::LayoutChanged);
            cx.notify();
        }
    }

    /// Write the buffer to disk in the background. A save while another is
    /// running is ignored; notices have nothing to save.
    pub fn save(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let Body::Text { state, meta } = &self.body else {
            return Task::ready(Ok(()));
        };
        if self.saving {
            return Task::ready(Ok(()));
        }
        // Task 6: check the disk for a newer version before writing.
        let text = state.read(cx).value().to_string();
        let bytes = meta.disk_text(&text).into_bytes();
        let path = meta.path.clone();
        self.saving = true;
        cx.spawn_in(window, async move |this, cx| {
            let written = cx
                .background_executor()
                .spawn(async move {
                    atomic_write(&path, &bytes)?;
                    DiskState::read(&path)
                })
                .await;
            this.update(cx, |this, cx| {
                this.saving = false;
                let disk = written.map_err(|e| e.to_string())?;
                if let Body::Text { meta, .. } = &mut this.body {
                    meta.mark_saved(&text, disk);
                }
                this.refresh_dirty(cx);
                cx.emit(EditorViewEvent::Saved);
                Ok(())
            })
            .unwrap_or_else(|e| Err(e.to_string()))
        })
    }

    fn save_with_notice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = self.save(window, cx);
        let name = file_name(&self.path);
        cx.spawn_in(window, async move |this, cx| {
            if let Err(e) = task.await {
                let _ = this.update_in(cx, |_, window, cx| {
                    window.push_notification(
                        Notification::error(format!("Couldn't save {name}: {e}")),
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    fn find(&mut self, cx: &mut Context<Self>) {
        if let Body::Text { state, .. } = &self.body {
            state.update(cx, |s, cx| s.open_search(false, cx));
        }
    }

    fn redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Body::Text { state, .. } = &self.body {
            state.focus_handle(cx).dispatch_action(&Redo, window, cx);
        }
    }

    fn toggle_soft_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Body::Text { state, .. } = &self.body {
            self.soft_wrap = !self.soft_wrap;
            let wrap = self.soft_wrap;
            state.update(cx, |s, cx| s.set_soft_wrap(wrap, window, cx));
        }
    }

    fn tab_title(&self) -> SharedString {
        let name = file_name(&self.path);
        if self.dirty {
            format!("{name} ●").into()
        } else {
            name.into()
        }
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

impl gpui_kit::base::dock::Panel for EditorView {
    fn panel_name(&self) -> &'static str {
        "EditorView"
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(EditorViewEvent::Closed);
    }
}

// The dock `Panel` trait has no tooltip hook, so the tab shows the file name
// only (the brief's path tooltip is skipped).
impl gpui_kit::component::dock::Panel for EditorView {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(self.tab_title())
    }

    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.tab_title()
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl Render for EditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = self.painted_bounds.clone();
        let root = div()
            .id("editor")
            .key_context("Editor")
            .track_focus(&self.root_focus)
            .on_action(cx.listener(|this, _: &actions::Save, w, cx| this.save_with_notice(w, cx)))
            .on_action(cx.listener(|this, _: &actions::Find, _, cx| this.find(cx)))
            .on_action(cx.listener(|this, _: &actions::Redo, w, cx| this.redo(w, cx)))
            .on_action(
                cx.listener(|this, _: &actions::ToggleSoftWrap, w, cx| {
                    this.toggle_soft_wrap(w, cx)
                }),
            )
            .size_full()
            .relative()
            .bg(cx.theme().background)
            .child(
                canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            );
        match &self.body {
            Body::Notice(text) => root
                .flex()
                .items_center()
                .justify_center()
                .text_color(cx.theme().muted_foreground)
                .child(text.clone()),
            Body::Text { state, .. } => {
                let (family, size) = {
                    let s = cx.global::<AppState>().settings.get();
                    (s.buffer_font_family.clone(), s.buffer_font_size)
                };
                let family = resolve_mono_family(&family, window);
                root.child(
                    Editor::new(state)
                        .size_full()
                        .bordered(false)
                        .font_family(family)
                        .text_size(px(size)),
                )
            }
        }
    }
}
