//! The read-only diff tab for one file and one side (unstaged, staged or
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
use gpui_kit::component::diff::{Diff, DiffFile, DiffLinePosition, DiffParseOptions, DiffState};
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;
use ms_git::{DiffSide, Repo};

use crate::picker::QueryTracker;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffViewEvent {
    /// The user asked to close the tab. It never needs a prompt.
    CloseRequested,
    /// The dock removed the tab.
    Closed,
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
        },
        Ok(files) if files.is_empty() => Loaded {
            fingerprint,
            body: Body::Empty,
            files,
            truncated,
        },
        Ok(files) if files.iter().all(DiffFile::is_binary) => Loaded {
            fingerprint,
            body: Body::Binary,
            files,
            truncated,
        },
        Ok(files) => Loaded {
            fingerprint,
            body: Body::Files,
            files,
            truncated,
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
        } = loaded;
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

impl Render for DiffView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = self.painted_bounds.clone();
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
            Some(Body::Files) => Diff::new(&self.state)
                .line_number(true)
                .syntax_highlight(true)
                .into_any_element(),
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
            .child(
                canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .children(changed)
            .children(strip)
            .child(div().flex_1().min_h_0().child(content))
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
