//! The git panel: branch line, remote buttons, commit box and the Staged and
//! Changes lists.
//!
//! Every git call runs on the background executor; the panel only holds the
//! last result. Discovery is lazy (first show or first git action), only one
//! status run is in flight at a time (a trigger during a run queues exactly
//! one more) and only one operation runs at a time.

use std::cell::Cell;
use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ms_files::{TrashDir, TrashError, move_to_trash};
use ms_git::{Change, DiffSide, Entry, Git, GitError, Repo, Status, needs_editor};

use super::model::{
    Sections, branch_line, can_commit, commit_blocker, has_diff, row_badge, sections,
};
use crate::editor::prompt::{self, Kind, Prompt};
use crate::picker::QueryTracker;
use crate::workspace::Workspace;

/// How often the status is read while the panel is shown.
const POLL: Duration = Duration::from_secs(2);
const ROW_HEIGHT: f32 = 44.0;
const GIT_DOWNLOAD_URL: &str = "https://git-scm.com/downloads/";

/// A git command the palette (or the commit shortcut) can run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitAction {
    Commit,
    Fetch,
    Pull,
    Push,
    Refresh,
}

enum RepoState {
    /// Not looked for yet.
    Unknown,
    NoRepo,
    NoGit,
    Failed(String),
    Ready(Arc<Repo>),
}

/// The operation running now.
struct Busy {
    name: &'static str,
    /// Set for fetch, pull and push.
    cancel: Option<Arc<AtomicBool>>,
}

/// The toast for an action dropped because there is no usable repository.
fn unavailable_notice(state: &RepoState) -> Option<String> {
    match state {
        RepoState::NoRepo => Some("Not a git repository".to_owned()),
        RepoState::NoGit => Some("git is not installed".to_owned()),
        RepoState::Failed(e) => Some(e.clone()),
        RepoState::Unknown | RepoState::Ready(_) => None,
    }
}

/// The failed operation shown in the strip; its stderr is in `error_text`.
struct OpError {
    op: &'static str,
    needs_terminal: bool,
    needs_editor: bool,
}

impl OpError {
    fn from_git(op: &'static str, error: &GitError) -> (Self, String) {
        let (text, needs_terminal) = match error {
            GitError::NeedsTerminal { stderr } => (stderr.trim_end().to_owned(), true),
            GitError::Failed { stderr, .. } => (stderr.trim_end().to_owned(), false),
            other => (other.to_string(), false),
        };
        let needs_editor = matches!(error, GitError::Failed { stderr, .. } if needs_editor(stderr));
        (
            Self {
                op,
                needs_terminal,
                needs_editor,
            },
            text,
        )
    }
}

/// Include worktrees and submodules, whose .git marker is a file.
fn repository_choices(directory: &Path) -> Vec<PathBuf> {
    let mut choices = Vec::new();
    if let Ok(entries) = directory.read_dir() {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.join(".git").exists() {
                choices.push(path);
            }
        }
    }
    choices.sort();
    if directory.join(".git").exists() {
        choices.insert(0, directory.to_owned());
    }
    choices
}

pub struct GitPanel {
    workspace: WeakEntity<Workspace>,
    root: PathBuf,
    directory: PathBuf,
    choices: Vec<PathBuf>,
    choices_task: Task<()>,
    repo: RepoState,
    discovering: bool,
    discovery: QueryTracker,
    discover_task: Task<()>,
    status: Option<Status>,
    sections: Sections,
    selected: [HashSet<PathBuf>; 2],
    /// The last status run failed with this.
    status_error: Option<String>,
    status_running: bool,
    status_queued: bool,
    status_task: Task<()>,
    branches_task: Option<Task<()>>,
    /// An action waiting for discovery and the first status.
    pending: Option<GitAction>,
    busy: Option<Busy>,
    op_task: Task<()>,
    error: Option<OpError>,
    /// Read-only, so the stderr can be selected and scrolled.
    error_text: Entity<TextareaState>,
    message: Entity<TextareaState>,
    amend: bool,
    shown: bool,
    poll: Option<Task<()>>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl GitPanel {
    pub fn new(
        root: PathBuf,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let message = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 10)
                .placeholder("Commit message")
        });
        let error_text = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 12));
        // The Commit button follows the message.
        let on_message = cx.subscribe(&message, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        Self {
            workspace,
            directory: root.clone(),
            choices: Vec::new(),
            choices_task: Task::ready(()),
            root,
            repo: RepoState::Unknown,
            discovering: false,
            discovery: QueryTracker::default(),
            discover_task: Task::ready(()),
            status: None,
            sections: Sections::default(),
            selected: Default::default(),
            status_error: None,
            status_running: false,
            status_queued: false,
            status_task: Task::ready(()),
            branches_task: None,
            pending: None,
            busy: None,
            op_task: Task::ready(()),
            error: None,
            error_text,
            message,
            amend: false,
            shown: false,
            poll: None,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            _subscriptions: vec![on_message],
        }
    }

    /// Look at another folder: forget the repository and the status.
    pub fn set_root(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.update_directory(&root, cx);
        self.cancel_op(cx);
        self.reset_root(root);
        if self.poll.is_some() {
            self.discover(window, cx);
        }
        cx.notify();
    }

    /// Keep a running operation and panel state when cd stays in its repository.
    pub fn follow_directory(
        &mut self,
        root: PathBuf,
        result: Result<Option<Repo>, GitError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_directory(&root, cx);
        if let (RepoState::Ready(current), Ok(Some(next))) = (&self.repo, &result)
            && current.top() == next.top()
        {
            self.root = root;
            return;
        }
        // Navigating the shell does not cancel an operation the user already started.
        std::mem::replace(&mut self.op_task, Task::ready(())).detach();
        self.reset_root(root);
        let generation = self.discovery.begin();
        self.discovered(generation, result, window, cx);
    }

    fn update_directory(&mut self, root: &Path, cx: &mut Context<Self>) {
        self.directory = root.to_owned();
        self.choices.clear();
        if self.shown {
            self.scan_choices(cx);
        } else {
            self.choices_task = Task::ready(());
        }
        cx.notify();
    }

    fn scan_choices(&mut self, cx: &mut Context<Self>) {
        let directory = self.directory.clone();
        self.choices_task = cx.spawn(async move |this, cx| {
            let choices = cx
                .background_executor()
                .spawn(async move { repository_choices(&directory) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.choices = choices;
                cx.notify();
            });
        });
    }

    fn reset_root(&mut self, root: PathBuf) {
        self.root = root;
        self.repo = RepoState::Unknown;
        // Invalidates any discovery in flight; dropping the tasks cancels the rest.
        self.discovery.begin();
        self.discovering = false;
        self.discover_task = Task::ready(());
        self.status = None;
        self.sections = Sections::default();
        self.selected = Default::default();
        self.status_error = None;
        self.status_running = false;
        self.status_queued = false;
        self.status_task = Task::ready(());
        self.branches_task = None;
        self.pending = None;
        self.amend = false;
        self.busy = None;
        self.op_task = Task::ready(());
        self.error = None;
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    /// Both sidebar panels use Git status. Repository choices belong to the Git panel.
    pub fn set_shown(
        &mut self,
        shown: bool,
        sidebar_visible: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opening_git = shown && !self.shown;
        self.shown = shown;
        if !sidebar_visible {
            self.poll = None;
            return;
        }
        if opening_git {
            self.scan_choices(cx);
        }
        if self.poll.is_some() {
            if opening_git {
                self.refresh(window, cx);
            }
            return;
        }
        self.poll = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                if this
                    .update_in(cx, |this, window, cx| this.refresh(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
        if matches!(self.repo, RepoState::Ready(_)) {
            self.refresh(window, cx);
        } else {
            self.discover(window, cx);
        }
    }

    /// Run a command from the palette, a shortcut or the workspace. It works
    /// with the sidebar hidden: the repository is found first if needed.
    pub fn run(&mut self, action: GitAction, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.repo, RepoState::Ready(_)) {
            // A commit needs the staged count: wait for the first status.
            if action == GitAction::Commit && self.status.is_none() {
                self.pending = Some(action);
                self.refresh(window, cx);
            } else {
                self.dispatch(action, window, cx);
            }
        } else {
            self.pending = Some(action);
            self.discover(window, cx);
        }
    }

    fn dispatch(&mut self, action: GitAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            GitAction::Refresh => self.refresh(window, cx),
            GitAction::Commit => self.commit(window, cx),
            GitAction::Fetch => self.start_op(
                "Fetch",
                true,
                |repo, cancel| repo.fetch(cancel),
                |_, _, _| {},
                window,
                cx,
            ),
            GitAction::Pull => self.start_op(
                "Pull",
                true,
                |repo, cancel| repo.pull(cancel),
                |_, _, _| {},
                window,
                cx,
            ),
            GitAction::Push => self.start_op(
                "Push",
                true,
                |repo, cancel| repo.push(cancel),
                |_, _, _| {},
                window,
                cx,
            ),
        }
    }

    // ---- discovery and status ------------------------------------------

    fn discover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.discovering {
            return;
        }
        self.discovering = true;
        let generation = self.discovery.begin();
        let root = self.root.clone();
        self.discover_task = cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { Repo::discover(Git::system(), &root) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.discovered(generation, result, window, cx)
            });
        });
    }

    fn discovered(
        &mut self,
        generation: u64,
        result: Result<Option<Repo>, GitError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.discovery.accept(generation) {
            return;
        }
        self.discovering = false;
        match result {
            Ok(Some(repo)) => {
                self.repo = RepoState::Ready(Arc::new(repo));
                self.refresh(window, cx);
            }
            Ok(None) => self.repo = RepoState::NoRepo,
            Err(GitError::NotInstalled) => self.repo = RepoState::NoGit,
            Err(e) => self.repo = RepoState::Failed(e.to_string()),
        }
        if !matches!(self.repo, RepoState::Ready(_)) {
            let dropped = self.pending.take();
            if dropped.is_some_and(|a| a != GitAction::Refresh)
                && let Some(text) = unavailable_notice(&self.repo)
            {
                window.push_notification(Notification::error(text), cx);
            }
        }
        cx.notify();
    }

    /// Read the status again (and run every open diff again afterwards). With
    /// no repository yet this looks for one while the sidebar is visible.
    pub fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let RepoState::Ready(repo) = &self.repo else {
            if self.shown || (self.poll.is_some() && matches!(self.repo, RepoState::Unknown)) {
                self.discover(window, cx);
            }
            return;
        };
        if self.status_running {
            self.status_queued = true;
            return;
        }
        self.status_running = true;
        let repo = repo.clone();
        self.status_task = cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { repo.status() })
                .await;
            let _ = this.update_in(cx, |this, window, cx| this.status_done(result, window, cx));
        });
    }

    fn status_done(
        &mut self,
        result: Result<Status, GitError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.status_running = false;
        match result {
            Ok(status) => {
                if let RepoState::Ready(repo) = &self.repo {
                    let head_changed = self
                        .status
                        .as_ref()
                        .is_some_and(|old| old.branch != status.branch);
                    let _ = self.workspace.update(cx, |ws, cx| {
                        ws.update_git_badges(repo.top(), &status, cx);
                        if head_changed {
                            ws.refresh_editor_annotations(repo.top(), cx);
                        }
                        ws.refresh_diffs(cx);
                    });
                }
                self.sections = sections(&status);
                for (selected, entries) in self
                    .selected
                    .iter_mut()
                    .zip([&self.sections.changes, &self.sections.staged])
                {
                    if !selected.is_empty() {
                        *selected = entries
                            .iter()
                            .filter(|entry| selected.contains(&entry.path))
                            .map(|entry| entry.path.clone())
                            .collect();
                    }
                }
                self.status = Some(status);
                self.status_error = None;
                if let Some(action) = self.pending.take()
                    && action != GitAction::Refresh
                {
                    self.dispatch(action, window, cx);
                }
            }
            Err(e) => {
                let text = e.to_string();
                if matches!(e, GitError::NotInstalled) {
                    self.repo = RepoState::NoGit;
                } else {
                    self.status_error = Some(text.clone());
                }
                if self.pending.take().is_some_and(|a| a != GitAction::Refresh) {
                    let text = unavailable_notice(&self.repo).unwrap_or(text);
                    window.push_notification(Notification::error(text), cx);
                }
            }
        }
        if std::mem::take(&mut self.status_queued) {
            self.refresh(window, cx);
        }
        cx.notify();
    }

    // ---- operations ------------------------------------------------------

    fn showing_repo(&self, expected: &Arc<Repo>) -> bool {
        matches!(&self.repo, RepoState::Ready(current) if Arc::ptr_eq(current, expected))
    }

    /// Run `run` on the background executor as the one current operation.
    /// `after` runs on success; the status is read again either way.
    fn start_op(
        &mut self,
        name: &'static str,
        cancellable: bool,
        run: impl FnOnce(&Repo, &AtomicBool) -> Result<(), GitError> + Send + 'static,
        after: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let RepoState::Ready(repo) = &self.repo else {
            return;
        };
        if self.busy.is_some() {
            return;
        }
        let operation_repo = Arc::clone(repo);
        let repo = repo.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        self.busy = Some(Busy {
            name,
            cancel: cancellable.then(|| cancel.clone()),
        });
        self.error = None;
        self.op_task = cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { run(&repo, &cancel) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.showing_repo(&operation_repo) {
                    return;
                }
                this.busy = None;
                match result {
                    Ok(()) => after(this, window, cx),
                    Err(GitError::Cancelled) if name == "Commit" => {
                        window.push_notification(
                            Notification::warning(
                                "Commit interrupted. Check Git history before retrying.",
                            ),
                            cx,
                        );
                    }
                    Err(GitError::Cancelled) => {}
                    Err(e) => this.fail(name, &e, window, cx),
                }
                if matches!(name, "Commit" | "Pull") {
                    let _ = this.workspace.update(cx, |ws, cx| {
                        ws.refresh_editor_annotations(operation_repo.top(), cx);
                    });
                }
                this.refresh(window, cx);
                cx.notify();
            });
        });
        cx.notify();
    }

    /// Show the failed operation in the strip. With the panel hidden a toast
    /// says so as well, since nobody sees the strip.
    fn fail(
        &mut self,
        op: &'static str,
        error: &GitError,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (failure, text) = OpError::from_git(op, error);
        self.error_text
            .update(cx, |state, cx| state.set_value(text, window, cx));
        self.error = Some(failure);
        if !self.shown {
            window.push_notification(Notification::error(format!("git {op} failed")), cx);
        }
        cx.notify();
    }

    fn cancel_op(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = self.busy.as_ref().and_then(|b| b.cancel.as_ref()) {
            cancel.store(true, Ordering::SeqCst);
            cx.notify();
        }
    }

    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Never logged.
        let message = self.message.read(cx).value().to_string();
        let amend = self.amend;
        if self.busy.is_some() {
            return;
        }
        if !can_commit(self.sections.staged.len(), &message, amend) {
            // With the panel shown the disabled Commit button says it all.
            if !self.shown
                && let Some(text) = commit_blocker(self.sections.staged.len(), &message, amend)
            {
                window.push_notification(Notification::error(text), cx);
            }
            return;
        }
        self.start_op(
            "Commit",
            true,
            move |repo, cancel| repo.commit(&message, amend, Some(cancel)),
            |this, window, cx| {
                this.message
                    .update(cx, |state, cx| state.set_value("", window, cx));
                this.amend = false;
            },
            window,
            cx,
        );
    }

    fn set_amend(&mut self, checked: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.amend = checked;
        cx.notify();
        let RepoState::Ready(repo) = &self.repo else {
            return;
        };
        if !checked || !self.message.read(cx).value().is_empty() {
            return;
        }
        let expected = Arc::clone(repo);
        let repo = repo.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { repo.last_commit_message() })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.showing_repo(&expected) {
                    return;
                }
                match result {
                    // Only into a box that is still empty and still amending.
                    Ok(Some(text)) if this.amend && this.message.read(cx).value().is_empty() => {
                        let text = text.trim_end().to_owned();
                        this.message
                            .update(cx, |state, cx| state.set_value(text, window, cx));
                    }
                    Ok(_) => {}
                    Err(e) => this.fail("Amend", &e, window, cx),
                }
            });
        })
        .detach();
    }

    fn paths_of(entry: &Entry, staged: bool) -> impl Iterator<Item = PathBuf> + '_ {
        let change = if staged { entry.staged } else { entry.unstaged };
        std::iter::once(entry.path.clone()).chain(
            entry
                .orig_path
                .iter()
                .filter(move |_| change == Some(Change::Renamed))
                .cloned(),
        )
    }

    fn toggle_stage(
        &mut self,
        staged: bool,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let unborn = self.status.as_ref().is_some_and(|s| s.branch.unborn);
        self.start_op(
            if staged { "Unstage" } else { "Stage" },
            true,
            move |repo, cancel| {
                if staged {
                    repo.unstage(&paths, unborn, Some(cancel))
                } else {
                    repo.stage(&paths, Some(cancel))
                }
            },
            |_, _, _| {},
            window,
            cx,
        );
    }

    fn discard(
        &mut self,
        entries: Vec<Entry>,
        all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let RepoState::Ready(repo) = &self.repo else {
            return;
        };
        if self.busy.is_some() || entries.is_empty() {
            return;
        }
        let expected = Arc::clone(repo);
        let unsaved = self.workspace.upgrade().is_some_and(|ws| {
            entries.iter().any(|entry| {
                ws.read(cx)
                    .has_unsaved_under(&repo.top().join(&entry.path), cx)
            })
        });
        let mut lines = Vec::new();
        if all || entries.len() > 1 {
            lines.push("Working tree edits will be lost. Staged changes will be kept.".to_owned());
            if self.sections.changes.iter().any(|entry| entry.conflicted) {
                lines.push("Files with merge conflicts will be skipped.".to_owned());
            }
        }
        if entries.iter().any(|entry| entry.untracked) {
            lines.push("Untracked files will be moved to Trash.".to_owned());
        }
        if unsaved {
            lines.push("Some of these files have unsaved edits in open tabs.".to_owned());
        }
        let question = Prompt {
            title: if all || entries.len() > 1 {
                format!("Discard changes to {} files?", entries.len())
            } else {
                format!("Discard changes to “{}”?", entries[0].path.display())
            },
            lines,
            buttons: vec![
                (if all { "Discard All" } else { "Discard" }, Kind::Danger),
                ("Cancel", Kind::Plain),
            ],
            initial_focus: 1,
        };
        let view = cx.weak_entity();
        prompt::open(question, window, cx, move |choice, window, cx| {
            if choice == Some(0) {
                let _ = view.update(cx, |this, cx| {
                    if this.showing_repo(&expected) {
                        this.do_discard(entries, all, window, cx);
                    }
                });
            }
        });
    }

    fn do_discard(
        &mut self,
        entries: Vec<Entry>,
        all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cancellable = all || entries.len() > 1 || entries.iter().any(|entry| !entry.untracked);
        self.start_op(
            if all { "Discard All" } else { "Discard" },
            cancellable,
            move |repo, cancel| {
                for entry in entries {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(GitError::Cancelled);
                    }
                    if !entry.untracked {
                        repo.discard(&entry, Some(cancel))?;
                        continue;
                    }
                    let target = repo.top().join(&entry.path);
                    TrashDir::for_path(&target)
                        .and_then(|trash| move_to_trash(&target, &trash))
                        .map_err(|err| {
                            let detail = match err {
                                TrashError::CrossDevice => {
                                    "File is on another filesystem.".to_owned()
                                }
                                TrashError::Io(err) => err.to_string(),
                            };
                            GitError::Failed {
                                code: None,
                                stderr: format!(
                                    "Could not move “{}” to Trash. {detail}",
                                    entry.path.display()
                                ),
                            }
                        })?;
                }
                Ok(())
            },
            |_, _, _| {},
            window,
            cx,
        );
    }

    /// A click on a row: its diff (staged side for staged rows), or the file
    /// itself when it is conflicted.
    fn open_entry(
        &mut self,
        staged_row: bool,
        entry: &Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let RepoState::Ready(repo) = &self.repo else {
            return;
        };
        if !has_diff(entry) && !entry.conflicted {
            return;
        }
        let repo = repo.clone();
        let path = entry.path.clone();
        let (conflicted, untracked) = (entry.conflicted, entry.untracked);
        let _ = self.workspace.update(cx, |ws, cx| {
            if conflicted {
                ws.open_file(&repo.top().join(&path), None, window, cx);
                return;
            }
            let side = if staged_row {
                DiffSide::Staged
            } else if untracked {
                DiffSide::Untracked
            } else {
                DiffSide::Unstaged
            };
            ws.open_diff(repo, path, side, window, cx);
        });
    }

    // ---- rendering -------------------------------------------------------

    fn row_count(&self) -> usize {
        [self.sections.staged.len(), self.sections.changes.len()]
            .into_iter()
            .filter(|&len| len > 0)
            .map(|len| len + 1)
            .sum()
    }

    fn section_entries(&self, staged: bool) -> &[Entry] {
        if staged {
            &self.sections.staged
        } else {
            &self.sections.changes
        }
    }

    fn action_entries(&self, staged: bool, all: bool) -> impl Iterator<Item = &Entry> {
        let selected = &self.selected[usize::from(staged)];
        self.section_entries(staged)
            .iter()
            .filter(move |entry| all || selected.contains(&entry.path))
    }

    fn render_row(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let staged_len = self.sections.staged.len();
        let changes_start = staged_len + usize::from(staged_len > 0);
        let theme = cx.theme();
        let header = |staged: bool, entries: &[Entry]| {
            let selected_count = self.selected[usize::from(staged)].len();
            let all = selected_count == 0;
            let (label, action) = match (staged, all) {
                (true, true) => ("Staged", "Unstage All"),
                (true, false) => ("Staged", "Unstage"),
                (false, true) => ("Changes", "Stage All"),
                (false, false) => ("Changes", "Stage"),
            };
            let fully_selected = selected_count == entries.len();
            let count = if all {
                entries.len().to_string()
            } else {
                format!("{selected_count}/{}", entries.len())
            };
            let select_action = if fully_selected {
                "Clear selection"
            } else {
                "Select all"
            };
            h_flex()
                .id(("git-header", ix))
                .w_full()
                .h(px(ROW_HEIGHT))
                .px_4()
                .flex_wrap()
                .content_center()
                .items_center()
                .gap_x_2()
                .bg(theme.sidebar)
                .border_b_1()
                .border_color(theme.border)
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_2()
                        .items_center()
                        .child(
                            Checkbox::new(("git-select-all", ix))
                                .large()
                                .p_px()
                                .rounded_md()
                                .border_1()
                                .border_color(theme.muted_foreground)
                                .bg(theme.muted_foreground.opacity(0.28))
                                .hover(|style| {
                                    style
                                        .border_color(theme.primary)
                                        .bg(theme.primary.opacity(0.35))
                                })
                                .checked(fully_selected)
                                .indeterminate(!all && !fully_selected)
                                .tooltip(select_action)
                                .accessibility_label(format!("{select_action} in {label}"))
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    let selected = if *checked {
                                        this.section_entries(staged)
                                            .iter()
                                            .map(|entry| entry.path.clone())
                                            .collect()
                                    } else {
                                        HashSet::new()
                                    };
                                    this.selected[usize::from(staged)] = selected;
                                    cx.notify();
                                })),
                        )
                        .child(label)
                        .child(
                            div()
                                .rounded_full()
                                .px_1p5()
                                .bg(theme.muted)
                                .text_color(theme.muted_foreground)
                                .child(count),
                        ),
                )
                .child(
                    h_flex()
                        .ml_auto()
                        .flex_shrink_0()
                        .gap_1()
                        .child(
                            Button::new(("git-toggle-all", ix))
                                .label(action)
                                .secondary()
                                .xsmall()
                                .px_2()
                                .disabled(self.busy.is_some())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let paths = this
                                        .action_entries(staged, all)
                                        .flat_map(|entry| Self::paths_of(entry, staged))
                                        .collect();
                                    this.toggle_stage(staged, paths, window, cx);
                                })),
                        )
                        .children((!staged).then(|| {
                            Button::new(("git-discard-all", ix))
                                .label(if all { "Discard All" } else { "Discard" })
                                .danger()
                                .outline()
                                .xsmall()
                                .px_2()
                                .disabled(
                                    self.busy.is_some()
                                        || self
                                            .action_entries(false, all)
                                            .all(|entry| entry.conflicted),
                                )
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let entries: Vec<_> = this
                                        .action_entries(false, all)
                                        .filter(|entry| !entry.conflicted)
                                        .cloned()
                                        .collect();
                                    this.discard(entries, all, window, cx);
                                }))
                        })),
                )
                .into_any_element()
        };
        let (staged_row, entry) = if staged_len > 0 && ix == 0 {
            return header(true, &self.sections.staged);
        } else if ix < changes_start {
            (true, self.sections.staged[ix - 1].clone())
        } else if ix == changes_start {
            return header(false, &self.sections.changes);
        } else {
            (false, self.sections.changes[ix - changes_start - 1].clone())
        };

        let badge = row_badge(&entry, staged_row);
        let badge_colour = match badge {
            'A' | '?' => theme.success,
            'M' | 'R' | 'C' | 'T' => theme.warning,
            'D' | 'U' => theme.danger,
            _ => theme.muted_foreground,
        };
        let idle = self.busy.is_none();
        let directory = entry.path.parent().filter(|p| !p.as_os_str().is_empty());
        let name = entry
            .path
            .file_name()
            .unwrap_or(entry.path.as_os_str())
            .to_string_lossy()
            .into_owned();
        let directory = directory.map(|p| p.to_string_lossy().into_owned());

        let selection_index = usize::from(staged_row);
        let path = entry.path.clone();
        let selected = self.selected[selection_index].contains(&path);
        let checkbox_bg = if selected {
            theme.primary.opacity(0.15)
        } else {
            theme.muted
        };
        let toggle = Checkbox::new(("git-select-file", ix))
            .large()
            .p_1()
            .rounded_md()
            .bg(checkbox_bg)
            .hover(|style| style.bg(theme.primary.opacity(0.24)))
            .accessibility_label(format!("Select {name}"))
            .checked(selected)
            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                cx.stop_propagation();
                let selection = &mut this.selected[selection_index];
                if *checked {
                    selection.insert(path.clone());
                } else {
                    selection.remove(&path);
                }
                cx.notify();
            }));
        let discard = (!staged_row && !entry.conflicted).then(|| {
            let target = entry.clone();
            Button::new(("git-discard", ix))
                .icon(IconName::Undo)
                .ghost()
                .xsmall()
                .tooltip("Discard changes")
                .disabled(!idle)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.discard(vec![target.clone()], false, window, cx)
                }))
        });

        let full_path = match &self.repo {
            RepoState::Ready(repo) => repo.top().join(&entry.path),
            _ => entry.path.clone(),
        };
        let target = entry;
        h_flex()
            .id(("git-row", ix))
            .w_full()
            .h(px(ROW_HEIGHT))
            .px_4()
            .gap_2()
            .items_center()
            .cursor_pointer()
            .hover(|s| s.bg(theme.list_hover))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_entry(staged_row, &target, window, cx)
            }))
            .child(
                h_flex()
                    .id(("git-row-selection", ix))
                    .flex_shrink_0()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(toggle),
            )
            .child(
                div()
                    .w_5()
                    .flex_shrink_0()
                    .rounded_sm()
                    .bg(badge_colour.opacity(0.12))
                    .text_center()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(badge_colour)
                    .child(badge.to_string()),
            )
            .child(
                v_flex()
                    .id(("git-path", ix))
                    .tooltip(crate::file_icon::path_tooltip(full_path))
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().text_sm().child(name))
                    .children(directory.map(|path| {
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(path)
                    })),
            )
            .children(discard.map(|discard| {
                h_flex()
                    .id(("git-row-actions", ix))
                    .flex_shrink_0()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(discard)
            }))
            .into_any_element()
    }

    fn repository_selector(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let panel = cx.weak_entity();
        let choices = self.choices.clone();
        let current = match &self.repo {
            RepoState::Ready(repo) => Some(repo.top().to_path_buf()),
            _ => None,
        };
        let name = |path: &Path| {
            path.file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned()
        };
        if choices.is_empty() || (choices.len() == 1 && current.as_ref() == choices.first()) {
            return current.as_deref().map(|path| {
                div()
                    .truncate()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child(name(path))
                    .into_any_element()
            });
        }
        let label = current
            .as_deref()
            .map(name)
            .unwrap_or_else(|| "Select repository".into());
        Some(
            Button::new("git-select-repository")
                .label(label)
                .dropdown_caret(true)
                .ghost()
                .small()
                .disabled(self.busy.is_some())
                .dropdown_menu_with_anchor(Anchor::BottomLeft, move |mut menu, _, _| {
                    for path in &choices {
                        let panel = panel.clone();
                        let path = path.clone();
                        let selected = current.as_ref() == Some(&path);
                        menu =
                            menu.item(PopupMenuItem::new(name(&path)).checked(selected).on_click(
                                move |_, window, cx| {
                                    let _ = panel.update(cx, |this, cx| {
                                        if selected
                                            || this.busy.is_some()
                                            || !this.choices.contains(&path)
                                        {
                                            return;
                                        }
                                        this.reset_root(path.clone());
                                        this.discover(window, cx);
                                        cx.notify();
                                    });
                                },
                            ));
                    }
                    menu.scrollable(true)
                })
                .into_any_element(),
        )
    }

    fn choose_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let RepoState::Ready(repo) = &self.repo else {
            return;
        };
        if self.busy.is_some() || self.branches_task.is_some() || window.has_active_dialog(cx) {
            return;
        }
        let repo = Arc::clone(repo);
        let listing_repo = Arc::clone(&repo);
        self.branches_task = Some(cx.spawn_in(window, async move |panel, cx| {
            let result = cx
                .background_spawn(async move { listing_repo.local_branches() })
                .await;
            let _ = panel.update_in(cx, |this, window, cx| {
                if !this.showing_repo(&repo) {
                    return;
                }
                this.branches_task = None;
                match result {
                    Ok(branches)
                        if this.shown && this.busy.is_none() && !window.has_active_dialog(cx) =>
                    {
                        this.show_branches(repo, branches, window, cx);
                    }
                    Err(error) => this.fail("List branches", &error, window, cx),
                    _ => {}
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn show_branches(
        &self,
        repo: Arc<Repo>,
        branches: Vec<OsString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self
            .status
            .as_ref()
            .and_then(|status| status.branch.head.as_deref());
        let items: Vec<_> = branches
            .iter()
            .map(|branch| {
                let label = branch.to_string_lossy();
                CommandItem::new()
                    .label(label.as_ref().to_owned())
                    .checked(Some(label.as_ref()) == current)
            })
            .collect();
        let empty = if branches.is_empty() {
            "No local branches"
        } else {
            "No matching branches"
        };
        let branches = Rc::new(branches);
        let panel = cx.weak_entity();
        let state = cx.new(|cx| CommandState::new(window, cx));
        let initial_focus = Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if initial_focus.replace(false) {
                state.update(cx, |state, cx| state.focus(window, cx));
            }
            let (panel, branches, repo) = (panel.clone(), branches.clone(), repo.clone());
            dialog
                .w(px(440.).min(window.viewport_size().width - px(32.)))
                .margin_top(px(60.))
                .title("Switch Branch")
                .close_button(false)
                .child(
                    Command::new(&state)
                        .bordered(false)
                        .w_full()
                        .placeholder("Find a local branch…")
                        .items(items.iter().cloned())
                        .empty(move |_, _, cx| {
                            div()
                                .p_3()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(empty)
                        })
                        .on_confirm(move |index, window, cx| {
                            let Some(branch) = branches.get(index.row).cloned() else {
                                return;
                            };
                            window.close_dialog(cx);
                            let _ = panel.update(cx, |this, cx| {
                                if this.showing_repo(&repo)
                                    && !this
                                        .status
                                        .as_ref()
                                        .and_then(|status| status.branch.head.as_ref())
                                        .is_some_and(|current| branch == current.as_str())
                                {
                                    this.start_op(
                                        "Switch branch",
                                        false,
                                        move |repo, _| repo.switch_branch(&branch),
                                        |_, _, _| {},
                                        window,
                                        cx,
                                    );
                                }
                            });
                        }),
                )
        });
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let idle = matches!(self.repo, RepoState::Ready(_)) && self.busy.is_none();
        let panel = cx.weak_entity();
        let remote = Button::new("git-remote-actions")
            .label("Sync")
            .accessibility_label("Remote actions")
            .dropdown_caret(true)
            .ghost()
            .small()
            .disabled(!idle)
            .dropdown_menu(move |mut menu, _, _| {
                for (label, action) in [
                    ("Fetch", GitAction::Fetch),
                    ("Pull", GitAction::Pull),
                    ("Push", GitAction::Push),
                ] {
                    let panel = panel.clone();
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        let _ = panel.update(cx, |this, cx| this.run(action, window, cx));
                    }));
                }
                menu
            });
        let branch = self
            .status
            .as_ref()
            .map(|s| branch_line(&s.branch))
            .unwrap_or_else(|| "Checking branch…".into());
        let busy = self.busy.as_ref().map(|busy| {
            let cancel = busy.cancel.as_ref().map(|_| {
                Button::new("git-cancel")
                    .label("Cancel")
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_op(cx)))
            });
            h_flex()
                .h(px(ROW_HEIGHT))
                .px_4()
                .gap_2()
                .items_center()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(Spinner::new().icon(IconName::LoaderCircle).xsmall())
                .child(div().flex_1().child(busy.name))
                .children(cancel)
        });
        let ready = matches!(self.repo, RepoState::Ready(_));
        v_flex()
            .flex_shrink_0()
            .bg(theme.sidebar)
            .border_b_1()
            .border_color(theme.border)
            .px_4()
            .py_3()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_sm()
                            .child("Git"),
                    )
                    .when(ready, |el| el.child(remote))
                    .child(
                        Button::new("git-refresh")
                            .icon(gpui_kit::assets::IconName::RotateCw)
                            .ghost()
                            .xsmall()
                            .tooltip("Refresh Git status")
                            .accessibility_label("Refresh Git status")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.run(GitAction::Refresh, window, cx)
                            })),
                    ),
            )
            .when(ready, |el| {
                el.child(
                    Button::new("git-switch-branch")
                        .w_full()
                        .min_w_0()
                        .ghost()
                        .small()
                        .dropdown_caret(true)
                        .disabled(!idle || self.branches_task.is_some())
                        .accessibility_label("Switch branch")
                        .tooltip("Switch branch")
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_2()
                                .items_center()
                                .child(
                                    Icon::new(gpui_kit::assets::IconName::GitBranch)
                                        .small()
                                        .flex_shrink_0()
                                        .text_color(theme.primary),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(theme.sidebar_foreground)
                                        .child(branch),
                                ),
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| this.choose_branch(window, cx)),
                        ),
                )
            })
            .children(busy)
    }

    fn render_error(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let error = self.error.as_ref()?;
        let theme = cx.theme();
        let hint = error.needs_terminal.then(|| {
            div().text_xs().child(format!(
                "This needs a terminal (credentials, passphrase or signing prompt). \
                 Run `git {}` in a terminal tab.",
                error.op.to_lowercase()
            ))
        });
        let editor_hint = error.needs_editor.then(|| {
            div().text_xs().child(
                "This needs an editor (for example pull.rebase=interactive). \
                 Run it in a terminal tab.",
            )
        });
        Some(
            v_flex()
                .flex_shrink_0()
                .gap_1()
                .p_2()
                .bg(theme.danger.opacity(0.15))
                .border_b_1()
                .border_color(theme.danger)
                .text_color(theme.danger)
                .child(
                    h_flex()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("{} failed", error.op)),
                        )
                        .child(
                            Button::new("git-error-dismiss")
                                .icon(IconName::Close)
                                .ghost()
                                .xsmall()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.error = None;
                                    cx.notify();
                                })),
                        ),
                )
                .child(Textarea::new(&self.error_text).readonly(true).small())
                .children(hint)
                .children(editor_hint),
        )
    }

    fn render_commit_box(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let message = self.message.read(cx).value();
        let enabled = self.busy.is_none()
            && can_commit(self.sections.staged.len(), message.as_ref(), self.amend);
        v_flex()
            .flex_shrink_0()
            .gap_2()
            .px_4()
            .py_3()
            .bg(theme.sidebar)
            .border_t_1()
            .border_color(theme.border)
            .child(Textarea::new(&self.message).small())
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div().flex_1().child(
                            Checkbox::new("git-amend")
                                .label("Amend")
                                .checked(self.amend)
                                .on_click(cx.listener(|this, checked: &bool, window, cx| {
                                    this.set_amend(*checked, window, cx)
                                })),
                        ),
                    )
                    .child(
                        Button::new("git-commit")
                            .label("Commit")
                            .primary()
                            .small()
                            .disabled(!enabled)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.run(GitAction::Commit, window, cx)
                            })),
                    ),
            )
    }

    fn render_message(cx: &App, icon: Icon, title: &str, detail: Option<&str>) -> Div {
        let theme = cx.theme();
        v_flex()
            .p_4()
            .gap_2()
            .items_start()
            .child(icon.small().text_color(theme.primary))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.to_owned()),
            )
            .children(detail.map(|text| {
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(text.to_owned())
            }))
    }
}

impl Render for GitPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (background, danger, panel, border) =
            (theme.background, theme.danger, theme.sidebar, theme.border);
        let repository = (!matches!(self.repo, RepoState::NoGit))
            .then(|| self.repository_selector(cx))
            .flatten();
        let body = match &self.repo {
            RepoState::Unknown => Self::render_message(
                cx,
                Icon::new(IconName::LoaderCircle),
                "Checking for a repository…",
                None,
            )
            .into_any_element(),
            RepoState::NoRepo if !self.choices.is_empty() => Self::render_message(
                cx,
                Icon::new(IconName::FolderOpen),
                "Select a repository",
                Some("Choose a repository below to view its changes."),
            )
            .into_any_element(),
            RepoState::NoRepo => Self::render_message(
                cx,
                Icon::new(IconName::FolderOpen),
                "No Git repository",
                Some("Run git init in a terminal tab to initialize this folder."),
            )
            .into_any_element(),
            RepoState::NoGit => Self::render_message(
                cx,
                Icon::new(gpui_kit::assets::IconName::GitBranch),
                "Git unavailable",
                Some("Install Git to view and commit repository changes."),
            )
            .child(
                Button::new("git-download")
                    .label("Download Git")
                    .icon(IconName::ExternalLink)
                    .primary()
                    .small()
                    .on_click(|_, _, cx| cx.open_url(GIT_DOWNLOAD_URL)),
            )
            .into_any_element(),
            RepoState::Failed(text) => Self::render_message(
                cx,
                Icon::new(IconName::CircleAlert),
                "Could not open the repository",
                Some(text),
            )
            .into_any_element(),
            RepoState::Ready(_) => {
                let status_error = self.status_error.as_ref().map(|text| {
                    div()
                        .px_4()
                        .py_1()
                        .text_xs()
                        .text_color(danger)
                        .child(text.clone())
                });
                let list = if self.status.is_none() {
                    if status_error.is_none() {
                        Self::render_message(
                            cx,
                            Icon::new(IconName::LoaderCircle),
                            "Reading changes…",
                            None,
                        )
                        .flex_1()
                        .into_any_element()
                    } else {
                        div().flex_1().into_any_element()
                    }
                } else if self.row_count() == 0 {
                    div()
                        .flex_1()
                        .children(status_error.is_none().then(|| {
                            Self::render_message(
                                cx,
                                Icon::new(IconName::CircleCheck),
                                "Working tree clean",
                                Some("Staged and unstaged changes will appear here."),
                            )
                        }))
                        .into_any_element()
                } else {
                    uniform_list(
                        "git-rows",
                        self.row_count(),
                        cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                            range.map(|ix| this.render_row(ix, cx)).collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(&self.scroll)
                    .flex_1()
                    .min_h_0()
                    .into_any_element()
                };
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .children(status_error)
                    .child(list)
                    .child(self.render_commit_box(cx))
                    .into_any_element()
            }
        };
        v_flex()
            .id("git-panel")
            .key_context("GitPanel")
            .track_focus(&self.focus)
            .size_full()
            .bg(background)
            .child(self.render_header(cx))
            .children(self.render_error(cx))
            .child(v_flex().flex_1().min_h_0().child(body))
            .children(repository.map(|selector| {
                h_flex()
                    .flex_shrink_0()
                    .gap_2()
                    .px_4()
                    .py_2()
                    .items_center()
                    .border_t_1()
                    .border_color(border)
                    .bg(panel)
                    .child(Icon::new(IconName::FolderOpen).small().flex_shrink_0())
                    .child(div().min_w_0().flex_1().overflow_hidden().child(selector))
            }))
    }
}

#[cfg(test)]
mod tests {
    use std::prelude::v1::test;

    use super::*;

    #[test]
    fn repository_choices_include_child_worktrees_and_skip_ordinary_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let worktree = root.join("a-worktree");
        let repo = root.join("b-repository");
        std::fs::create_dir(&worktree).unwrap();
        std::fs::write(worktree.join(".git"), "gitdir: ../main/.git/worktrees/a").unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir(root.join("ordinary")).unwrap();
        assert_eq!(repository_choices(root), [worktree.clone(), repo.clone()]);
        std::fs::create_dir(root.join(".git")).unwrap();
        assert_eq!(repository_choices(root), [root.to_owned(), worktree, repo]);
    }

    #[test]
    fn interactive_pull_failure_shows_editor_hint() {
        let err = GitError::Failed {
            code: Some(1),
            stderr: "error: Terminal is dumb, but EDITOR unset".to_owned(),
        };
        let (failure, _) = OpError::from_git("Pull", &err);
        assert!(failure.needs_editor);
        assert!(!failure.needs_terminal);
    }

    #[test]
    fn unavailable_repo_has_a_notice() {
        assert_eq!(
            unavailable_notice(&RepoState::NoRepo).as_deref(),
            Some("Not a git repository")
        );
        assert_eq!(
            unavailable_notice(&RepoState::NoGit).as_deref(),
            Some("git is not installed")
        );
        assert_eq!(
            unavailable_notice(&RepoState::Failed("boom".into())).as_deref(),
            Some("boom")
        );
        assert_eq!(unavailable_notice(&RepoState::Unknown), None);
    }
}
