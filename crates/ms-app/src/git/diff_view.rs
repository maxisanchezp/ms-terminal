//! The diff tab for one file and one side (unstaged, staged or
//! untracked).
//!
//! `git diff` and the patch parse run on the background executor. Every run
//! has a generation; a result of an older run never overwrites a newer one.

use std::cell::Cell;
use std::hash::{Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::diff::{
    Diff, DiffFile, DiffHoverHighlight, DiffLinePosition, DiffParseOptions, DiffSide as LineSide,
    DiffState,
};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, WindowExt as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;
use ms_git::{DiffHunk, DiffSide, HunkAction, Patch, Repo};

use crate::editor::prompt::{self, Kind, Prompt};
use crate::picker::QueryTracker;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffViewEvent {
    /// The user asked to close the tab. It never needs a prompt.
    CloseRequested,
    /// The dock removed the tab.
    Closed,
    /// An inline operation changed the index or working tree.
    HunkChanged,
}

/// The tab title: `"a.rs (diff)"`, `"a.rs (staged)"` or `"a.rs (new)"`.
pub fn diff_title(path: &Path, side: DiffSide) -> String {
    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy();
    let suffix = match side {
        DiffSide::Unstaged => "diff",
        DiffSide::Staged => "staged",
        DiffSide::Untracked => "new",
    };
    format!("{name} ({suffix})")
}

/// What the tab shows, once a run has finished.
enum Body {
    Empty,
    Binary,
    Files,
    Error(String),
}

/// The result of one background run.
struct Loaded {
    /// Identity of the patch (or error) this result was built from.
    fingerprint: u64,
    body: Body,
    files: Vec<DiffFile>,
    truncated: bool,
    hunks: Option<Hunks>,
}

struct Hunks {
    patch: Arc<Patch>,
    ranges: Vec<DiffHunk>,
}

/// A hash of what a run produced: the patch text and truncation flag, or the
/// error message. Equal fingerprints mean an identical view.
fn fingerprint(result: &Result<(&str, bool), &str>) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    result.hash(&mut hasher);
    hasher.finish()
}

/// True when a refresh produced the same patch the view already shows, so
/// replacing it would only reset the user's scroll, selection and expansion.
fn keeps_view(shown: Option<u64>, new: u64) -> bool {
    shown == Some(new)
}

/// What to do with a freshly loaded patch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RefreshAction {
    /// Same patch as shown; leave everything alone.
    Skip,
    /// The patch changed while the user is working in the view; hold it back.
    Defer,
    /// Replace the view now.
    Apply,
}

/// Decide in this order: an identical patch is skipped, an explicit request
/// applies, a focused view defers, anything else applies.
pub(crate) fn refresh_action(identical: bool, focused: bool, user_asked: bool) -> RefreshAction {
    if identical {
        RefreshAction::Skip
    } else if user_asked || !focused {
        RefreshAction::Apply
    } else {
        RefreshAction::Defer
    }
}

/// Run `git diff` for `path` and parse it.
fn load(repo: &Repo, path: &Path, side: DiffSide) -> Loaded {
    let patch = match repo.diff(path, side) {
        Ok(patch) => patch,
        Err(e) => {
            let message = e.to_string();
            return Loaded {
                fingerprint: fingerprint(&Err(&message)),
                body: Body::Error(message),
                files: Vec::new(),
                truncated: false,
                hunks: None,
            };
        }
    };
    let truncated = patch.truncated;
    let fingerprint = fingerprint(&Ok((patch.text.as_str(), truncated)));
    if patch.text.trim().is_empty() {
        return Loaded {
            fingerprint,
            body: Body::Empty,
            files: Vec::new(),
            truncated,
            hunks: None,
        };
    }
    let parsed = if truncated {
        DiffFile::parse_with(&patch.text, DiffParseOptions::new().truncated_hunks(true))
    } else {
        DiffFile::parse(&patch.text)
    };
    match parsed {
        Err(e) => Loaded {
            fingerprint,
            body: Body::Error(format!("Cannot read the diff: {e}")),
            files: Vec::new(),
            truncated,
            hunks: None,
        },
        Ok(files) if files.is_empty() => Loaded {
            fingerprint,
            body: Body::Empty,
            files,
            truncated,
            hunks: None,
        },
        Ok(files) if files.iter().all(DiffFile::is_binary) => Loaded {
            fingerprint,
            body: Body::Binary,
            files,
            truncated,
            hunks: None,
        },
        Ok(files) => Loaded {
            fingerprint,
            body: Body::Files,
            files,
            truncated,
            hunks: (side != DiffSide::Untracked)
                .then(|| patch.hunks())
                .filter(|ranges| !ranges.is_empty())
                .map(|ranges| Hunks {
                    ranges,
                    patch: Arc::new(patch),
                }),
        },
    }
}

pub struct DiffView {
    repo: Arc<Repo>,
    /// Relative to `repo.top()`.
    path: PathBuf,
    side: DiffSide,
    state: Entity<DiffState>,
    body: Option<Body>,
    shown: Option<u64>,
    /// A changed patch held back while the user works in the view.
    pending: Option<Loaded>,
    truncated: bool,
    generation: QueryTracker,
    task: Task<()>,
    hunks: Option<Hunks>,
    hovered_hunk: Option<(usize, Pixels)>,
    hunk_task: Option<Task<()>>,
    root_focus: FocusHandle,
    painted_bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl EventEmitter<DiffViewEvent> for DiffView {}
impl EventEmitter<PanelEvent> for DiffView {}

impl Focusable for DiffView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.body {
            Some(Body::Files) => self.state.focus_handle(cx),
            _ => self.root_focus.clone(),
        }
    }
}

impl DiffView {
    pub fn new(
        repo: Arc<Repo>,
        path: PathBuf,
        side: DiffSide,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = cx.new(|cx| DiffState::new(Vec::new(), cx));
        let mut view = Self {
            repo,
            path,
            side,
            state,
            body: None,
            shown: None,
            pending: None,
            truncated: false,
            generation: QueryTracker::default(),
            task: Task::ready(()),
            hunks: None,
            hovered_hunk: None,
            hunk_task: None,
            root_focus: cx.focus_handle(),
            painted_bounds: Rc::new(Cell::new(Bounds::default())),
        };
        view.refresh(cx);
        view
    }

    /// What this tab shows; the workspace uses it to find an existing tab.
    pub fn key(&self) -> (PathBuf, PathBuf, DiffSide) {
        (self.repo.top().to_path_buf(), self.path.clone(), self.side)
    }

    /// The top of the repository this diff belongs to.
    pub fn repo_top(&self) -> &Path {
        self.repo.top()
    }

    pub fn painted_bounds(&self) -> Bounds<Pixels> {
        self.painted_bounds.get()
    }

    /// True when keyboard focus is anywhere in the tab.
    pub fn has_focus_within(&self, window: &Window, cx: &App) -> bool {
        self.root_focus.contains_focused(window, cx)
    }

    /// Run the diff again in the background. The old content stays visible
    /// until the new one arrives.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.hunk_task.is_some() {
            return;
        }
        let generation = self.generation.begin();
        let (repo, path, side) = (self.repo.clone(), self.path.clone(), self.side);
        self.task = cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_spawn(async move { load(&repo, &path, side) })
                .await;
            let _ = this.update(cx, |this, cx| this.apply(generation, loaded, cx));
        });
    }

    /// True when keyboard focus is in this tab. Reads the workspace window, as
    /// `apply_loaded` does; no window is threaded into background callbacks.
    fn focused_now(&self, cx: &mut Context<Self>) -> bool {
        let Some(window) = cx.try_global::<crate::MainWindow>().map(|w| w.0) else {
            return true;
        };
        let root_focus = self.root_focus.clone();
        window
            .update(cx, move |_, window, cx| {
                root_focus.contains_focused(window, cx)
            })
            .unwrap_or(true)
    }

    fn apply(&mut self, generation: u64, loaded: Loaded, cx: &mut Context<Self>) {
        if !self.generation.accept(generation) {
            return;
        }
        let identical = keeps_view(self.shown, loaded.fingerprint);
        // The first result always lands; there is no place to keep yet.
        let user_asked = self.shown.is_none();
        let focused = !identical && !user_asked && self.focused_now(cx);
        match refresh_action(identical, focused, user_asked) {
            RefreshAction::Skip => {
                // The file went back to what is shown; nothing is newer.
                if self.pending.take().is_some() {
                    cx.notify();
                }
            }
            RefreshAction::Defer => {
                if self.pending.replace(loaded).is_none() {
                    cx.notify();
                }
            }
            RefreshAction::Apply => self.apply_loaded(loaded, cx),
        }
    }

    /// Apply the held-back patch because the user asked for it.
    fn show_latest(&mut self, cx: &mut Context<Self>) {
        if let Some(loaded) = self.pending.take() {
            self.apply_loaded(loaded, cx);
        }
    }

    fn apply_loaded(&mut self, loaded: Loaded, cx: &mut Context<Self>) {
        self.pending = None;
        let Loaded {
            fingerprint,
            body,
            files,
            truncated,
            hunks,
        } = loaded;
        self.hunks = hunks;
        self.hovered_hunk = None;
        // The diff body is about to go away; focus must not point at it.
        let left_files = matches!(self.body, Some(Body::Files)) && !matches!(body, Body::Files);
        let (diff_focus, root_focus) = (self.state.focus_handle(cx), self.root_focus.clone());
        let selection = self.state.read(cx).selected_lines();
        self.state.update(cx, |state, cx| {
            state.set_files(files, cx);
            if let Some(range) = selection {
                let start =
                    DiffLinePosition::new(range.path().clone(), range.side(), range.start());
                let end = DiffLinePosition::new(range.path().clone(), range.side(), range.end());
                if state.has_line(&start) && state.has_line(&end) {
                    state.set_selected_lines(Some(range), cx);
                    state.scroll_to_line(start, cx);
                }
            }
        });
        self.body = Some(body);
        self.shown = Some(fingerprint);
        if left_files && let Some(window) = cx.try_global::<crate::MainWindow>().map(|w| w.0) {
            let _ = window.update(cx, move |_, window, cx| {
                if diff_focus.contains_focused(window, cx) {
                    window.focus(&root_focus, cx);
                }
            });
        }
        self.truncated = truncated;
        cx.notify();
    }
}

impl gpui_kit::base::dock::Panel for DiffView {
    fn panel_name(&self) -> &'static str {
        "DiffView"
    }

    // Closing goes through the workspace.
    fn closable(&self, _: &App) -> bool {
        false
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DiffViewEvent::Closed);
    }
}

impl gpui_kit::component::dock::Panel for DiffView {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let close = div()
            // The tab must not start a drag or select itself for this click.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Button::new("close-diff")
                    .icon(IconName::Close)
                    .ghost()
                    .xsmall()
                    .tab_stop(false)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DiffViewEvent::CloseRequested))),
            );
        h_flex()
            .gap_1()
            .items_center()
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|_, _: &MouseDownEvent, _, cx| cx.emit(DiffViewEvent::CloseRequested)),
            )
            .child(diff_title(&self.path, self.side))
            .child(close)
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

fn hunk_label(action: HunkAction) -> &'static str {
    match action {
        HunkAction::Stage => "Stage Hunk",
        HunkAction::Unstage => "Unstage Hunk",
        HunkAction::Discard => "Discard Hunk",
    }
}

impl DiffView {
    fn hover_hunk(
        &mut self,
        position: Option<&DiffLinePosition>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Leaving a row to reach its toolbar also produces a None event.
        // The surrounding diff clears the toolbar when the pointer leaves.
        let (Some(position), Some(hunks)) = (position, self.hunks.as_ref()) else {
            return;
        };
        let range = |hunk: &DiffHunk| match position.side() {
            LineSide::Original => hunk.original.clone(),
            LineSide::Modified => hunk.modified.clone(),
        };
        let line = position.line();
        let index = hunks.ranges.partition_point(|hunk| range(hunk).end <= line);
        let hovered = hunks
            .ranges
            .get(index)
            .filter(|hunk| range(hunk).contains(&line))
            .map(|_| index);
        let bounds = self.painted_bounds.get();
        let y = (window.mouse_position().y - bounds.origin.y - px(12.))
            .clamp(px(0.), (bounds.size.height - px(28.)).max(px(0.)));
        let hovered = hovered.map(|index| (index, y));
        if self.hovered_hunk != hovered {
            self.hovered_hunk = hovered;
            cx.notify();
        }
    }

    fn request_hunk_action(
        &mut self,
        index: usize,
        patch: Arc<Patch>,
        action: HunkAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if action != HunkAction::Discard {
            self.run_hunk_action(index, patch, action, window, cx);
            return;
        }
        let path = self.repo.top().join(&self.path);
        let unsaved = cx
            .try_global::<crate::MainWindow>()
            .and_then(|main| main.1.upgrade())
            .is_some_and(|workspace| workspace.read(cx).has_unsaved_under(&path, cx));
        let mut lines = vec!["The working tree changes in this hunk will be lost.".into()];
        if unsaved {
            lines.push("This file also has unsaved edits in the editor.".into());
        }
        let view = cx.weak_entity();
        prompt::open(
            Prompt {
                title: "Discard this hunk?".into(),
                lines,
                buttons: vec![("Discard Hunk", Kind::Danger), ("Cancel", Kind::Plain)],
                initial_focus: 1,
            },
            window,
            cx,
            move |choice, window, cx| {
                if choice == Some(0) {
                    let _ = view.update(cx, |this, cx| {
                        this.run_hunk_action(index, patch, action, window, cx)
                    });
                }
            },
        );
    }

    fn run_hunk_action(
        &mut self,
        index: usize,
        patch: Arc<Patch>,
        action: HunkAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.hunk_task.is_some()
            || self.pending.is_some()
            || self
                .hunks
                .as_ref()
                .is_none_or(|shown| !Arc::ptr_eq(&shown.patch, &patch))
        {
            return;
        }
        self.generation.begin();
        self.task = Task::ready(());
        self.hovered_hunk = None;
        let (repo, path, side) = (self.repo.clone(), self.path.clone(), self.side);
        self.hunk_task = Some(cx.spawn_in(window, async move |view, cx| {
            let (result, loaded) = cx
                .background_spawn(async move {
                    let result = repo.apply_hunk(&path, &patch, index, action);
                    (result, load(&repo, &path, side))
                })
                .await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.hunk_task = None;
                if !keeps_view(this.shown, loaded.fingerprint) {
                    this.apply_loaded(loaded, cx);
                }
                match result {
                    Ok(()) => cx.emit(DiffViewEvent::HunkChanged),
                    Err(error) => window.push_notification(
                        Notification::error(format!("{}: {error}", hunk_label(action))),
                        cx,
                    ),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn hunk_toolbar(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let (index, top) = self.hovered_hunk?;
        let patch = &self.hunks.as_ref()?.patch;
        if self.pending.is_some() || self.hunk_task.is_some() {
            return None;
        }
        let actions: &[_] = match self.side {
            DiffSide::Unstaged => &[HunkAction::Stage, HunkAction::Discard],
            DiffSide::Staged => &[HunkAction::Unstage],
            DiffSide::Untracked => return None,
        };
        let theme = cx.theme();
        let (background, border, danger) = (theme.popover, theme.border, theme.danger);
        Some(
            h_flex()
                .id("diff-hunk-toolbar")
                .absolute()
                .right_3()
                .top(top)
                .occlude()
                .gap_1()
                .px_1()
                .rounded_md()
                .border_1()
                .border_color(border)
                .bg(background)
                .shadow_sm()
                .children(actions.iter().copied().map(|action| {
                    let patch = Arc::clone(patch);
                    let button = Button::new(hunk_label(action))
                        .ghost()
                        .xsmall()
                        .label(hunk_label(action))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.request_hunk_action(index, Arc::clone(&patch), action, window, cx);
                        }));
                    if action == HunkAction::Discard {
                        button.text_color(danger)
                    } else {
                        button
                    }
                })),
        )
    }
}

impl Render for DiffView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let toolbar = self.hunk_toolbar(cx);
        let bounds = self.painted_bounds.clone();
        let weak = cx.weak_entity();
        let theme = cx.theme();
        let message = |text: String, danger: bool| {
            div()
                .p_3()
                .text_sm()
                .text_color(if danger {
                    theme.danger
                } else {
                    theme.muted_foreground
                })
                .child(text)
        };
        let content = match &self.body {
            None => message("Loading...".into(), false).into_any_element(),
            Some(Body::Empty) => message("No changes".into(), false).into_any_element(),
            Some(Body::Binary) => message("Binary file".into(), false).into_any_element(),
            Some(Body::Error(text)) => message(text.clone(), true).into_any_element(),
            Some(Body::Files) => {
                let diff = Diff::new(&self.state)
                    .line_number(true)
                    .syntax_highlight(true);
                if self.hunks.is_some() && self.pending.is_none() && self.hunk_task.is_none() {
                    diff.hover_highlight(DiffHoverHighlight::Line)
                        .on_line_hover(move |position, window, cx| {
                            let _ =
                                weak.update(cx, |this, cx| this.hover_hunk(position, window, cx));
                        })
                        .into_any_element()
                } else {
                    diff.into_any_element()
                }
            }
        };
        let changed = self.pending.is_some().then(|| {
            h_flex()
                .px_3()
                .py_1()
                .gap_2()
                .items_center()
                .text_sm()
                .bg(theme.muted)
                .text_color(theme.muted_foreground)
                .border_b_1()
                .border_color(theme.border)
                .child("File changed on disk.")
                .child(
                    Button::new("diff-show-latest")
                        .small()
                        .label("Show latest")
                        .on_click(cx.listener(|this, _, _, cx| this.show_latest(cx))),
                )
        });
        let strip = self.truncated.then(|| {
            div()
                .px_3()
                .py_1()
                .text_sm()
                .text_color(theme.muted_foreground)
                .border_b_1()
                .border_color(theme.border)
                .child("Diff truncated at 2 MiB")
        });

        v_flex()
            .id("git-diff")
            .key_context("GitDiff")
            .track_focus(&self.root_focus)
            .size_full()
            .relative()
            .bg(theme.background)
            .on_hover(cx.listener(|this, hovered: &bool, window, cx| {
                if !hovered
                    && !this.painted_bounds.get().contains(&window.mouse_position())
                    && this.hovered_hunk.take().is_some()
                {
                    cx.notify();
                }
            }))
            .on_scroll(cx.listener(|this, _, _, cx| {
                if this.hovered_hunk.take().is_some() {
                    cx.notify();
                }
            }))
            .child(
                canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .children(changed)
            .children(strip)
            .child(div().flex_1().min_h_0().child(content))
            .children(toolbar)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::prelude::v1::test;

    use ms_git::DiffSide;

    use super::*;

    #[test]
    fn identical_patch_keeps_view() {
        let a = fingerprint(&Ok(("diff --git a b", false)));
        let again = fingerprint(&Ok(("diff --git a b", false)));
        assert!(keeps_view(Some(a), again));
        let err = fingerprint(&Err("boom"));
        assert!(keeps_view(Some(err), fingerprint(&Err("boom"))));
    }

    #[test]
    fn changed_patch_replaces_view() {
        let a = fingerprint(&Ok(("diff --git a b", false)));
        assert!(!keeps_view(None, a));
        assert!(!keeps_view(
            Some(a),
            fingerprint(&Ok(("diff --git a c", false)))
        ));
        assert!(!keeps_view(
            Some(a),
            fingerprint(&Ok(("diff --git a b", true)))
        ));
        assert!(!keeps_view(Some(a), fingerprint(&Err("diff --git a b"))));
    }

    #[test]
    fn refresh_action_table() {
        use RefreshAction::{Apply, Defer, Skip};
        for focused in [false, true] {
            for user_asked in [false, true] {
                assert_eq!(refresh_action(true, focused, user_asked), Skip);
            }
        }
        assert_eq!(refresh_action(false, false, false), Apply);
        assert_eq!(refresh_action(false, false, true), Apply);
        assert_eq!(refresh_action(false, true, false), Defer);
        assert_eq!(refresh_action(false, true, true), Apply);
    }

    #[test]
    fn diff_tab_title_by_side() {
        assert_eq!(
            diff_title(Path::new("src/a.rs"), DiffSide::Unstaged),
            "a.rs (diff)"
        );
        assert_eq!(
            diff_title(Path::new("src/a.rs"), DiffSide::Staged),
            "a.rs (staged)"
        );
        assert_eq!(
            diff_title(Path::new("a.rs"), DiffSide::Untracked),
            "a.rs (new)"
        );
    }
}
