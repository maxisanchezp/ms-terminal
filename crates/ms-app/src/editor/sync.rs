//! Keeping the editor and the file on disk in step: reload when an agent
//! rewrites the file, a banner when that would lose unsaved work, and saves
//! that never clobber a newer disk version without asking.
//!
//! All file I/O runs on the background executor. Every decision is taken
//! after the await, from the buffer as it is then, so an edit made while the
//! file was being read is never overwritten.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::*;
use ms_files::{
    DiskState, Loaded, Observed, atomic_write_checked, hash_bytes, load_file_hashed, observe,
};

use super::banner::Banner;
use super::buffer::{hash_text, line_col, offset_at};
use super::conflict::{DiskEvent, SaveDecision, Verdict, observed_event, observed_save_decision};
use super::prompt::{self, Kind, Prompt};
use super::view::{Body, EditorView, EditorViewEvent, file_name};
use super::watch;

/// How a save request ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveResult {
    Saved,
    /// The file changed on disk and the user chose not to overwrite it.
    Declined,
    Failed(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SaveState {
    #[default]
    Idle,
    /// The background write is running.
    Writing,
    /// Waiting for the user to answer the overwrite question.
    Confirming,
}

/// What happened to a save, as seen by the state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SaveEvent {
    /// Someone asked to save.
    Request,
    /// The background write finished.
    WriteOk,
    /// The background write failed.
    WriteFailed,
    /// The file changed on disk; the user must say whether to overwrite.
    NeedsConfirm,
    /// The user chose Overwrite.
    ConflictConfirmed,
    /// The user chose Cancel (or the question could not be shown).
    ConflictCancelled,
}

/// What the caller must do after a step. The step decides, the caller does I/O.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SaveAction {
    None,
    BeginWrite,
    AskOverwrite,
    /// Saved: release the gate, resolve waiters with `Saved`.
    FinishSaved,
    /// Failed: release the gate, resolve waiters with the failure.
    FinishFailed,
    /// Declined: release the gate, resolve waiters with `Declined`.
    FinishDeclined,
}

/// The save/queue/confirm decisions, free of I/O. Takes the current state and
/// the "another save is queued" flag; returns the new state, what to do, and
/// the new queued flag.
pub(super) fn save_step(
    state: SaveState,
    event: SaveEvent,
    queued: bool,
) -> (SaveState, SaveAction, bool) {
    use SaveAction as A;
    use SaveEvent as E;
    use SaveState as S;
    // Impossible pairs: a write result (`WriteOk`, `WriteFailed`,
    // `NeedsConfirm`) only comes from a write in flight, so never in `Idle` or
    // `Confirming`; an overwrite answer (`ConflictConfirmed`,
    // `ConflictCancelled`) only answers the question shown in `Confirming`,
    // so never in `Idle` or `Writing`. The wildcard arms below still handle
    // them, so release builds behave as before.
    debug_assert!(
        !matches!(
            (state, event),
            (
                S::Idle | S::Confirming,
                E::WriteOk | E::WriteFailed | E::NeedsConfirm
            ) | (
                S::Idle | S::Writing,
                E::ConflictConfirmed | E::ConflictCancelled
            )
        ),
        "impossible save event {event:?} in state {state:?}"
    );
    match (state, event) {
        (S::Idle, E::Request) => (S::Writing, A::BeginWrite, queued),
        (S::Writing, E::Request) => (S::Writing, A::None, true),
        // The question is already on screen; this request shares its answer.
        (S::Confirming, E::Request) => (S::Confirming, A::None, queued),
        (_, E::WriteOk) if queued => (S::Writing, A::BeginWrite, false),
        (_, E::WriteOk) => (S::Idle, A::FinishSaved, false),
        (_, E::WriteFailed) => (S::Idle, A::FinishFailed, false),
        // Overwrite re-reads the live text when it starts, so a queued
        // re-save would only write the same thing twice.
        (_, E::NeedsConfirm) => (S::Confirming, A::AskOverwrite, false),
        (_, E::ConflictConfirmed) => (S::Writing, A::BeginWrite, false),
        (_, E::ConflictCancelled) => (S::Idle, A::FinishDeclined, false),
    }
}

/// What a background look at the file found.
pub(super) enum Probe {
    Gone,
    Read(Loaded, DiskState, Option<u64>),
    /// Unreadable for some other reason: no information, no action.
    Failed,
}

fn probe(path: &std::path::Path) -> Probe {
    match load_file_hashed(path) {
        Ok((loaded, state, hash)) => Probe::Read(loaded, state, hash),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Probe::Gone,
        Err(_) => Probe::Failed,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WriteMode {
    Auto,
    Manual,
    ConfirmedOverwrite(Option<Observed>),
}

enum Job {
    AutoConflict(Banner),
    NeedsConfirm(Option<Observed>),
    Written(DiskState),
    Failed(String),
}

fn write_buffer(
    path: &std::path::Path,
    bytes: &[u8],
    mode: WriteMode,
    known: DiskState,
    known_hash: Option<u64>,
) -> Job {
    let mut conflict = None;
    let result = atomic_write_checked(path, bytes, |target| {
        let now = observe(target)?;
        let changed = observed_save_decision(&known, known_hash, now.as_ref())
            == SaveDecision::ConfirmOverwrite;
        conflict = match mode {
            WriteMode::ConfirmedOverwrite(expected) if expected != now => {
                Some(Job::NeedsConfirm(now))
            }
            WriteMode::Auto if now.is_none() => Some(Job::AutoConflict(Banner::Deleted)),
            WriteMode::Auto if changed => now.map(|seen| {
                Job::AutoConflict(Banner::Changed {
                    state: seen.state,
                    hash: seen.hash,
                })
            }),
            WriteMode::Manual if changed && now.is_some() => Some(Job::NeedsConfirm(now)),
            _ => None,
        };
        Ok(conflict.is_none())
    });
    match result {
        Ok(true) => {}
        Ok(false) => return conflict.expect("validation recorded a save conflict"),
        Err(e) => return Job::Failed(e.to_string()),
    }
    Job::Written(DiskState::read(path).unwrap_or(DiskState {
        mtime: None,
        len: bytes.len() as u64,
    }))
}

impl EditorView {
    // ---- watching ----------------------------------------------------

    /// Subscribe to changes of the file. A watcher that cannot be created is
    /// reported once; the check at save time still protects the user.
    pub(super) fn ensure_watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.watch.is_some() {
            return;
        }
        let hub = watch::hub(cx);
        match hub.subscribe(&self.path) {
            Ok((handle, rx)) => {
                self.watch = Some(handle);
                self.watch_task = Some(cx.spawn_in(window, async move |this, cx| {
                    while rx.recv().await.is_ok() {
                        let alive = this.update_in(cx, |this, window, cx| {
                            this.on_disk_event(window, cx);
                        });
                        if alive.is_err() {
                            break;
                        }
                    }
                }));
                // The file may have changed between the load and now.
                self.on_disk_event(window, cx);
            }
            Err(message) => {
                if hub.first_failure() {
                    window.defer(cx, move |window, cx| {
                        window.push_notification(
                            Notification::warning(format!(
                                "{message} — edits made outside ms-terminal are only noticed when you save"
                            )),
                            cx,
                        );
                    });
                }
            }
        }
    }

    // ---- reacting to disk changes ------------------------------------

    /// The watcher saw the file change (debounced). Look at it in the
    /// background, then decide.
    pub(super) fn on_disk_event(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Body::Text { meta, .. } = &self.body else {
            self.retry_if_notice(window, cx);
            return;
        };
        if !self.gate.on_event() {
            return;
        }
        let generation = self.gate.begin_probe();
        let path = meta.path.clone();
        self.probe_task = Some(cx.spawn_in(window, async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move { probe(&path) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.apply_probe(generation, found, window, cx);
            });
        }));
    }

    fn apply_probe(
        &mut self,
        generation: u64,
        found: Probe,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.gate.verdict(generation) == Verdict::Drop {
            return;
        }
        let Body::Text { state, meta } = &mut self.body else {
            return;
        };
        let (loaded, disk, hash) = match found {
            Probe::Failed => return,
            Probe::Gone => {
                if self.banner != Some(Banner::Deleted) {
                    self.banner = Some(Banner::Deleted);
                    cx.notify();
                }
                return;
            }
            Probe::Read(loaded, disk, hash) => (loaded, disk, hash),
        };
        let current = state.read(cx).value();
        let dirty = meta.is_dirty(&current);
        let seen = Observed { state: disk, hash };
        match observed_event(dirty, &meta.disk, meta.disk_hash, Some(&seen)) {
            DiskEvent::Unchanged => {
                // A `touch`, or our own write seen again: same bytes.
                if hash.is_some() {
                    meta.adopt_disk(disk, hash);
                }
                if self.banner.take().is_some() {
                    cx.notify();
                }
            }
            DiskEvent::ChangedClean => self.apply_loaded(loaded, disk, hash, window, cx),
            DiskEvent::ChangedDirty => match &loaded {
                // What the file now holds is what the buffer holds: not a
                // conflict, just clean.
                Loaded::Text { text, .. } if hash_text(text) == hash_text(&current) => {
                    self.apply_loaded(loaded, disk, hash, window, cx)
                }
                _ => {
                    self.banner = Some(Banner::Changed { state: disk, hash });
                    cx.notify();
                }
            },
            DiskEvent::Deleted => {
                self.banner = Some(Banner::Deleted);
                cx.notify();
            }
        }
    }

    /// Make the tab show `loaded`, which was just read from disk. Keeps the
    /// caret (by line and column) and the scroll position, and does not move
    /// keyboard focus.
    fn apply_loaded(
        &mut self,
        loaded: Loaded,
        disk: DiskState,
        hash: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Loaded::Text {
            text,
            line_ending,
            trailing_newline,
        } = loaded
        else {
            let message = match loaded {
                Loaded::Binary => "Binary file — not shown",
                Loaded::TooLarge { .. } => "File is larger than 4 MB — open it in a terminal",
                _ => "Not UTF-8 — not shown",
            };
            self.show_notice(message.to_string(), cx);
            return;
        };
        let Body::Text { state, meta } = &mut self.body else {
            return;
        };
        let state = state.clone();
        if state.read(cx).value().as_ref() != text.as_str() {
            replace_keeping_caret(&state, &text, window, cx);
        }
        meta.replace_loaded(line_ending, trailing_newline, disk, hash, &text);
        self.refresh_annotations(cx);
        self.banner = None;
        self.occurrences.reset();
        self.refresh_dirty(cx);
        cx.notify();
    }

    /// Banner button: take the file's content, dropping the buffer's edits.
    pub(super) fn reload_discarding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Body::Text { state, meta } = &self.body else {
            return;
        };
        if self.save_state != SaveState::Idle {
            return;
        }
        let path = meta.path.clone();
        let at_click = hash_text(&state.read(cx).value());
        let ticket = self.gate.begin_reload();
        self.reload_task = Some(cx.spawn_in(window, async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move { probe(&path) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                // Typing while the file was read: the user has not seen what
                // they would discard. The banner stays; they can click again.
                let unchanged = matches!(&this.body, Body::Text { state, .. }
                    if hash_text(&state.read(cx).value()) == at_click);
                if !unchanged || !this.gate.reload_valid(ticket) {
                    return;
                }
                match found {
                    Probe::Read(loaded, disk, hash) => {
                        this.apply_loaded(loaded, disk, hash, window, cx)
                    }
                    Probe::Gone => {
                        this.banner = Some(Banner::Deleted);
                        cx.notify();
                    }
                    Probe::Failed => {}
                }
            });
        }));
    }

    /// Banner button: keep the buffer, and treat the file as it is now as the
    /// one we know, so the next save doesn't ask about this change again.
    pub(super) fn keep_mine(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Banner::Changed { state, hash }) = self.banner.take()
            && let Body::Text { meta, .. } = &mut self.body
        {
            meta.adopt_disk(state, hash);
            self.schedule_auto_save(window, cx);
        }
        cx.notify();
    }

    /// Opening a file whose tab shows a notice looks at the file again.
    pub fn retry_if_notice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_notice() {
            return;
        }
        let path = self.path.clone();
        self.reload_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { super::preview::open(&path) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.is_notice() {
                    this.install(result, window, cx);
                }
            });
        }));
    }

    // ---- saving ------------------------------------------------------

    /// Write the buffer to disk in the background, asking first when the
    /// file changed since it was loaded or last saved. A request during a
    /// running save queues one more save after it. The task resolves when the
    /// save(s) finish.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<SaveResult> {
        if !matches!(self.body, Body::Text { .. }) {
            return Task::ready(SaveResult::Saved);
        }
        let (tx, rx) = smol::channel::bounded(1);
        self.waiters.push(tx);
        self.request_save(window, cx);
        cx.spawn(async move |_, _| {
            rx.recv()
                .await
                .unwrap_or_else(|_| SaveResult::Failed("the editor was closed".to_string()))
        })
    }

    /// Ctrl+S needs only one failure notification per completed batch.
    pub(super) fn request_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.body, Body::Text { .. })
            && let SaveAction::BeginWrite = self.step_save(SaveEvent::Request)
        {
            self.write(WriteMode::Manual, window, cx);
        }
    }

    /// Feed one event to `save_step` and store the new state and queued flag.
    fn step_save(&mut self, event: SaveEvent) -> SaveAction {
        let (state, action, queued) = save_step(self.save_state, event, self.resave_queued);
        self.save_state = state;
        self.resave_queued = queued;
        action
    }

    pub(super) fn start_auto_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let SaveAction::BeginWrite = self.step_save(SaveEvent::Request) {
            self.write(WriteMode::Auto, window, cx);
        }
    }

    fn write(&mut self, mode: WriteMode, window: &mut Window, cx: &mut Context<Self>) {
        let Body::Text { state, meta } = &self.body else {
            self.save_state = SaveState::Idle;
            self.resave_queued = false;
            self.finish_waiters(SaveResult::Saved);
            return;
        };
        self.gate.save_started();
        let text = state.read(cx).value().to_string();
        let bytes = meta.disk_text(&text).into_bytes();
        let hash = hash_bytes(&bytes);
        let paths = cx
            .global::<crate::app_state::AppState>()
            .editor_paths
            .clone();
        let (known, known_hash) = (meta.disk, meta.disk_hash);
        cx.spawn_in(window, async move |this, cx| {
            let _saving = paths.read().await;
            let Ok(path) = this.update(cx, |editor, _| editor.path.clone()) else {
                return;
            };
            let job = cx
                .background_executor()
                .spawn(async move { write_buffer(&path, &bytes, mode, known, known_hash) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish_write(job, &text, hash, window, cx);
            });
        })
        .detach();
    }

    fn finish_write(
        &mut self,
        job: Job,
        text: &str,
        hash: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match job {
            Job::Written(disk) => {
                let action = self.step_save(SaveEvent::WriteOk);
                if let Body::Text { meta, .. } = &mut self.body {
                    meta.mark_saved(text, disk, Some(hash));
                }
                self.banner = None;
                self.refresh_dirty(cx);
                cx.emit(EditorViewEvent::Saved);
                cx.notify();
                match action {
                    SaveAction::BeginWrite => self.write(WriteMode::Manual, window, cx),
                    _ => self.finish_save(SaveResult::Saved, window, cx),
                }
            }
            Job::AutoConflict(banner) => {
                self.banner = Some(banner);
                cx.notify();
                // A manual request may have arrived while the background check ran.
                let manual = self.resave_queued;
                self.step_save(SaveEvent::WriteFailed);
                if manual {
                    self.request_save(window, cx);
                } else {
                    self.finish_save(SaveResult::Declined, window, cx);
                }
            }
            Job::NeedsConfirm(observed) => {
                self.step_save(SaveEvent::NeedsConfirm);
                self.ask_overwrite(observed, window, cx);
            }
            Job::Failed(message) => {
                self.step_save(SaveEvent::WriteFailed);
                self.finish_save(SaveResult::Failed(message), window, cx);
            }
        }
    }

    /// The save(s) are over: release the gate, answer the waiters, and look
    /// at any disk events that arrived meanwhile.
    fn finish_save(&mut self, result: SaveResult, window: &mut Window, cx: &mut Context<Self>) {
        self.gate.save_finished();
        // Close/quit waiters already report their own failures.
        if self.waiters.is_empty()
            && let SaveResult::Failed(error) = &result
        {
            window.push_notification(
                Notification::error(format!("Couldn't save {}: {error}", file_name(&self.path))),
                cx,
            );
        }
        self.finish_waiters(result);
        self.run_pending_recheck(window, cx);
    }

    fn ask_overwrite(
        &mut self,
        observed: Option<Observed>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = file_name(&self.path);
        let view = cx.weak_entity();
        let shown = prompt::open(
            Prompt {
                title: format!("{name} changed on disk since you opened it"),
                lines: vec!["Saving now replaces the version on disk with yours.".to_string()],
                buttons: vec![("Overwrite", Kind::Danger), ("Cancel", Kind::Plain)],
                // Enter must not overwrite by reflex.
                initial_focus: 1,
            },
            window,
            cx,
            move |choice, window, cx| {
                let _ = view.update(cx, |this, cx| match choice {
                    Some(0) => {
                        this.step_save(SaveEvent::ConflictConfirmed);
                        this.write(WriteMode::ConfirmedOverwrite(observed), window, cx)
                    }
                    _ => this.decline_save(window, cx),
                });
            },
        );
        if !shown {
            self.decline_save(window, cx);
        }
    }

    fn decline_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.step_save(SaveEvent::ConflictCancelled);
        self.finish_save(SaveResult::Declined, window, cx);
    }

    fn finish_waiters(&mut self, result: SaveResult) {
        for waiter in self.waiters.drain(..) {
            let _ = waiter.try_send(result.clone());
        }
    }

    /// Disk events that arrived during a save are looked at once it is over.
    fn run_pending_recheck(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.gate.take_recheck() {
            self.on_disk_event(window, cx);
        }
    }
}

/// Replace the text, then put the caret back by (line, column) and restore
/// the scroll offset. `set_cursor_position` would also steal keyboard focus,
/// so the selection is set by byte offset instead.
fn replace_keeping_caret(
    state: &Entity<gpui_kit::component::input::EditorState>,
    new_text: &str,
    window: &mut Window,
    cx: &mut App,
) {
    let (old, range, reversed, scroll) = {
        let s = state.read(cx);
        (
            s.value(),
            s.selected_range(),
            s.is_selection_reversed(),
            s.scroll_offset(),
        )
    };
    let (start, end) = (line_col(&old, range.start), line_col(&old, range.end));
    state.update(cx, |s, cx| {
        s.set_value(new_text.to_string(), window, cx);
        let a = offset_at(new_text, start.0, start.1);
        let b = offset_at(new_text, end.0, end.1);
        s.set_selected_range_with_direction(a..b, reversed, cx);
        s.set_scroll_offset(scroll, cx);
    });
    // Moving the selection may queue a scroll-to-caret that wins over the
    // restored offset; set it again once that frame has been laid out.
    let state = state.clone();
    window.on_next_frame(move |_, cx| {
        state.update(cx, |s, cx| s.set_scroll_offset(scroll, cx));
    });
}

#[cfg(test)]
mod tests {
    use std::prelude::v1::test;

    use super::*;

    #[test]
    fn auto_save_writes_edits_and_preserves_external_changes_and_deletions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes");
        std::fs::write(&path, b"first").unwrap();
        let known = observe(&path).unwrap().unwrap();
        let write = |mode| write_buffer(&path, b"edited", mode, known.state, known.hash);
        assert!(matches!(write(WriteMode::Auto), Job::Written(_)));
        assert_eq!(std::fs::read(&path).unwrap(), b"edited");
        std::fs::write(&path, b"other").unwrap();
        assert!(matches!(
            write(WriteMode::Auto),
            Job::AutoConflict(Banner::Changed { .. })
        ));
        assert_eq!(std::fs::read(&path).unwrap(), b"other");
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(
            write(WriteMode::Auto),
            Job::AutoConflict(Banner::Deleted)
        ));
        assert!(!path.exists());
        assert!(matches!(write(WriteMode::Manual), Job::Written(_)));
    }

    #[test]
    fn confirmed_overwrite_rechecks_the_version_shown_to_the_user() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes");
        std::fs::write(&path, b"initial").unwrap();
        let initial = observe(&path).unwrap().unwrap();
        std::fs::write(&path, b"first external edit").unwrap();
        let Job::NeedsConfirm(expected) = write_buffer(
            &path,
            b"buffer",
            WriteMode::Manual,
            initial.state,
            initial.hash,
        ) else {
            panic!("expected a conflict");
        };
        std::fs::write(&path, b"second external edit").unwrap();
        assert!(matches!(
            write_buffer(
                &path,
                b"buffer",
                WriteMode::ConfirmedOverwrite(expected),
                initial.state,
                initial.hash
            ),
            Job::NeedsConfirm(_)
        ));
        assert_eq!(std::fs::read(&path).unwrap(), b"second external edit");
    }

    const BEGIN: SaveAction = SaveAction::BeginWrite;

    #[test]
    fn request_while_idle_starts_a_write() {
        assert_eq!(
            save_step(SaveState::Idle, SaveEvent::Request, false),
            (SaveState::Writing, BEGIN, false)
        );
    }

    #[test]
    fn request_while_writing_sets_queued() {
        assert_eq!(
            save_step(SaveState::Writing, SaveEvent::Request, false),
            (SaveState::Writing, SaveAction::None, true)
        );
        assert_eq!(
            save_step(SaveState::Writing, SaveEvent::Request, true),
            (SaveState::Writing, SaveAction::None, true)
        );
    }

    #[test]
    fn request_while_confirming_shares_the_question() {
        assert_eq!(
            save_step(SaveState::Confirming, SaveEvent::Request, false),
            (SaveState::Confirming, SaveAction::None, false)
        );
    }

    #[test]
    fn write_ok_without_queue_finishes() {
        assert_eq!(
            save_step(SaveState::Writing, SaveEvent::WriteOk, false),
            (SaveState::Idle, SaveAction::FinishSaved, false)
        );
    }

    #[test]
    fn write_ok_with_queue_starts_another_write_and_clears_queued() {
        assert_eq!(
            save_step(SaveState::Writing, SaveEvent::WriteOk, true),
            (SaveState::Writing, BEGIN, false)
        );
    }

    #[test]
    fn write_failed_clears_queue_and_fails_waiters() {
        for queued in [false, true] {
            assert_eq!(
                save_step(SaveState::Writing, SaveEvent::WriteFailed, queued),
                (SaveState::Idle, SaveAction::FinishFailed, false)
            );
        }
    }

    #[test]
    fn needs_confirm_asks_and_drops_the_queue() {
        for queued in [false, true] {
            assert_eq!(
                save_step(SaveState::Writing, SaveEvent::NeedsConfirm, queued),
                (SaveState::Confirming, SaveAction::AskOverwrite, false)
            );
        }
    }

    #[test]
    fn conflict_confirmed_writes_with_overwrite() {
        assert_eq!(
            save_step(SaveState::Confirming, SaveEvent::ConflictConfirmed, false),
            (SaveState::Writing, SaveAction::BeginWrite, false)
        );
    }

    #[test]
    fn conflict_cancelled_declines() {
        for queued in [false, true] {
            assert_eq!(
                save_step(SaveState::Confirming, SaveEvent::ConflictCancelled, queued),
                (SaveState::Idle, SaveAction::FinishDeclined, false)
            );
        }
    }
}
