# ms-terminal Plan 6 — Hardening Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Fix the one data-loss risk and the five wrong-in-normal-use behaviours left over from Plans 1–5:
- unsaved edits lost on SIGTERM, SIGHUP or a crash;
- terminal drag-select defects;
- diff tabs jumping back to the top while you read them;
- git commit and stage that can't be cancelled;
- stale diff tabs after Open Folder;
- trash failing on a second disk.

**Architecture:**
- **Crash safety.** Pure helpers come first: a state-dir resolver in `ms-config` and a `RecoveryStore` in `ms-files`. `ms-app` then adds:
  - a 5 s backup cycle for dirty buffers;
  - a SIGTERM/SIGHUP/SIGINT path that writes backups and quits without prompting;
  - a startup notice when backups exist.
- **Other fixes.** Each stays in its own area, with new pure helpers so they can be tested without a window.

**Tech Stack:**
- Rust 1.98, edition 2024, gpui-kit 0.11.
- `signal-hook` 0.4, already in `Cargo.lock`; it becomes a direct dependency of `ms-app`.
- `libc` 0.2.

**Spec:** `docs/superpowers/specs/2026-11-27-ms-terminal-design.md`. Relevant sections:
- §4 anti-goals;
- §7.6.5: there is no session restore, so recovery is a safety net and not a restore;
- §7.6.6;
- §7.6.7: delete means trash;
- §7.6.8: git.

**Inputs:**
- `docs/superpowers/research/2026-12-05-followups-triage.md` ("triage"): T1 and T2.
- `docs/superpowers/research/2026-12-05-plan-6-hardening-map.md` ("p6 map §N"): exact code anchors. Items marked UNVERIFIED there must be confirmed against the source before you rely on them.

**Deferred, by ruling:** terminal scrollback search on the UI thread (triage T2 #6).
- **Why:** `Term` is not `Clone`, and the render path takes the same core mutex (p6 map §2). Moving the search to a background task frees the UI thread, but the tab's own render still blocks on that lock for the same ~22 ms.
- **Real fix:** a text snapshot plus a separate regex engine. That is its own design, and it is cheap at the default 10k lines.
- **Recorded:** in the Plan 6 follow-ups.

## Global Constraints

- Linux only. Pinned majors: `gpui-kit = "0.11"`, `alacritty_terminal = "0.26"`, `notify = "9"`.
- **Dependencies:** the only new direct dependency is `signal-hook = "0.4"` in `ms-app`, which is already in `Cargo.lock`. `libc = "0.2"` may also become a direct dependency of any crate. No other crate. If something else seems necessary, report NEEDS_CONTEXT.
- **Never lose user data:**
  - recovery files are written next to nothing the user owns, only under the state dir;
  - a recovery file from an earlier session is never deleted automatically;
  - trash still never unlinks;
  - the existing Save / Discard / Cancel prompts are unchanged for normal quits.
- **Recovery files are private.** The directory is `0700` and files are `0600`. Their content is never logged, never shown in a notification, and never sent anywhere.
- **Git rules from Plan 4 still apply:** every call uses `-C`, `GIT_TERMINAL_PROMPT=0`, `GIT_LITERAL_PATHSPECS=1`, `setsid`, stdin null except `commit -F -`, and no `-c` overrides. Never delete `.git/index.lock` or any other file in `.git`.
- **Never block the UI thread** with filesystem or process work. This plan removes the `canonicalize` call in `set_root` from it.
- **Exact copy:** UI strings exactly as given in the tasks.
- **Tests:**
  - Test modules in `ms-app` start with `use std::prelude::v1::test;`.
  - Tests never touch the real home, state or trash directories; use tempdirs.
  - Strict TDD for pure logic: observe RED before GREEN, and put it in the report.
- Commits: Conventional Commits. **No Co-Authored-By / AI attribution.** Never change git config or signing.

## Review Focus

1. **A signal arriving at a bad moment.** SIGTERM while the Save/Discard prompt is open, or during "Save All", still writes backups for every dirty buffer and exits. It never hangs on the prompt. → Task 2.
2. **Recovery files misbehaving:**
   - a backup overwrites a real file;
   - the next session deletes an earlier crash's backups;
   - a clean save leaves a stale backup behind.

   None of these may happen. → Tasks 1 and 2.
3. **Selecting while output scrolls.** A drag that starts while a build streams output (`display_offset` changing) keeps its anchor on the text that was pressed. → Task 3.
4. **Cancel leaves orphans.** Cancelling a commit whose hook spawned children kills the whole process group, even when the group leader exits within the grace period. → Task 5.
5. **Trash on another filesystem:**
   - it uses `$topdir/.Trash/$uid` or `$topdir/.Trash-$uid`;
   - `Path=` is relative to `$topdir`;
   - it never falls back to deleting.

   → Task 7.

---

### Task 1: State dir and `RecoveryStore` (pure)

**Files:**
- Modify: `crates/ms-config/src/paths.rs` and its `lib.rs` export.
- Create: `crates/ms-files/src/recovery.rs` (exported from `crates/ms-files/src/lib.rs`).

**Interfaces:**
- Produces, in `ms-config`:
  - `pub fn state_dir_from(xdg_state_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf>`. An absolute `XDG_STATE_HOME` gives `<it>/ms-terminal`; otherwise an absolute `HOME` gives `$HOME/.local/state/ms-terminal`. Empty or relative values count as unset, the same rules as `config_dir_from` (p6 map §1.5).
  - `pub fn state_dir() -> Option<PathBuf>`.
- Produces, in `ms-files::recovery`:
  - `pub struct RecoveryStore { dir: PathBuf }`;
  - `pub struct RecoveryEntry { pub file: PathBuf, pub original: PathBuf }`;
  - `RecoveryStore::new(dir: PathBuf) -> RecoveryStore`. Nothing touches the disk until the first write.
  - `fn entry_name(original: &Path) -> String`. The name is `"{h:016x}-{name}"`, where:
    - `h` is a stable 64-bit FNV-1a hash of the original path's bytes;
    - `name` is the file name with every byte outside `[A-Za-z0-9._-]` replaced by `_`, truncated to 100 bytes;
    - a missing file name becomes `untitled`.
  - `pub fn write(&self, original: &Path, text: &str) -> io::Result<PathBuf>`:
    - creates `dir` with mode `0700` if missing;
    - writes the text to `<dir>/<entry_name>` and the original path's raw bytes to `<dir>/<entry_name>.origin`;
    - each file is written to a temp file (`create_new`, mode `0600`), fsynced, then renamed into place;
    - returns the content path.
  - `pub fn remove(&self, original: &Path) -> io::Result<()>`: removes both files; `NotFound` is OK.
  - `pub fn list(&self) -> io::Result<Vec<RecoveryEntry>>`:
    - lists every content file that has a matching `.origin`, sorted by file name;
    - skips orphans and temp files;
    - a missing `dir` gives `Ok(vec![])`.
  - `pub fn dir(&self) -> &Path`.

- [ ] **Step 1: Write failing tests:**
  - In `paths.rs`: `state_dir_rules`, with the same matrix as the config-dir tests.
  - In `recovery.rs`:
    - `entry_name_is_stable_and_sanitized`: the same path gives the same name; a different directory with the same file name gives a different name; spaces and unicode become `_`; a path ending in `..` gives `untitled`.
    - `write_then_list_round_trips`: text and original path both round-trip.
    - `write_overwrites_same_original`.
    - `dir_is_0700_and_files_0600`.
    - `remove_is_idempotent`.
    - `list_skips_orphans_and_missing_dir`.
- [ ] **Step 2:** Run `cargo test -p ms-config -p ms-files`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --workspace`, clippy and fmt. Expected: clean.
- [ ] **Step 5:** `git commit -m "feat(files): add recovery store and state dir"`

---

### Task 2: Crash safety wiring (backups, signals, startup notice)

**Files:**
- Modify:
  - `crates/ms-app/Cargo.toml` (adds `signal-hook = "0.4"`);
  - `crates/ms-app/src/editor/view.rs`;
  - `crates/ms-app/src/workspace.rs`;
  - `crates/ms-app/src/workspace_model.rs`;
  - `crates/ms-app/src/main.rs`.
- Create: `crates/ms-app/src/recovery.rs`.

**Interfaces:**
- Consumes: `RecoveryStore`, `state_dir` (Task 1); `Workspace::dirty_editors`, `ask_unsaved_on_quit`, `save_all_then_quit` (p6 map §1.1).
- Produces:
  - `EditorView::text(&self, cx: &App) -> Option<SharedString>`, which is `None` for a notice body.
  - In `recovery.rs` (pure):
    - `pub struct BackupPlan { pub write: Vec<(PathBuf, u64)>, pub remove: Vec<PathBuf> }`;
    - `pub fn plan_backups(dirty: &[(PathBuf, u64 /* text hash */)], written: &HashMap<PathBuf, u64>) -> BackupPlan`.

    It writes each dirty path whose hash differs from `written` (or is absent), and removes each path in `written` that is no longer dirty. It never removes a path that this session never wrote.
  - `Workspace` gains a `recovery: Option<RecoveryStore>` field (`None` when `state_dir()` is `None`), and `written: HashMap<PathBuf, u64>`.
  - A backup cycle runs every 5 s while the workspace lives, as a task stored in a field:
    - collect `(path, text, hash)` for `dirty_editors` on the UI thread;
    - compute the plan with `plan_backups`;
    - run the writes and removes on the background executor;
    - update `written` only for the operations that succeeded.

    Write errors are reported once per session as `Notification::warning("Couldn't save a recovery copy of unsaved edits: <error>")`.
  - Normal quit cleanup:
    - **Discard All** (`ask_unsaved_on_quit`) removes every path in `written` before `cx.quit()`;
    - **Save All** removes them after all saves succeed;
    - a plain quit with nothing dirty also removes them. These removals are synchronous, since they are small and run once.
  - `pub fn quit_for_signal(&mut self, cx: &mut Context<Self>)`:
    - writes every dirty buffer synchronously (no plan; write all of them);
    - **does not** remove anything;
    - calls `cx.quit()`;
    - ignores `quit_decision`, `prompt::is_open` and `quit_saving`.
  - **Signals.** In `main.rs`, a thread with `signal_hook::iterator::Signals::new([SIGTERM, SIGHUP, SIGINT])` sends `()` on a `smol::channel` on the first signal. A `cx.spawn` loop, following the `live_config::start` pattern (p6 map §1.4), finds the workspace and calls `quit_for_signal`. A second signal while quitting is ignored.
  - **Startup.** If `RecoveryStore::list()` is non-empty, push `Notification::warning(format!("Unsaved edits from an earlier session were saved in {dir} ({n} file{s}). Open them from a terminal; they are kept until you delete them."))`. Nothing is restored automatically (spec §7.6.5).

- [ ] **Step 1: Write failing tests:**
  - `recovery.rs`:
    - `plan_writes_new_and_changed_only`;
    - `plan_removes_only_what_this_session_wrote`;
    - `plan_is_empty_when_nothing_changed`.
  - `editor/view.rs`: if a gpui test context is impractical, skip it; `text()` is exercised manually.
- [ ] **Step 2:** Run `cargo test -p ms-app recovery`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --workspace`, clippy, fmt and `cargo build --release`. Then smoke-test the signal path:
  1. Start `./target/release/ms-terminal` in the background with `XDG_STATE_HOME` set to a tempdir.
  2. After 3 s, `kill -TERM` it.
  3. Expect the process to exit within 2 s, with no panic. There are no dirty buffers, so nothing is written.

  Report the commands and the result.
- [ ] **Step 5:** `git commit -m "feat(app): back up unsaved edits and save them on SIGTERM/SIGHUP"`

---

### Task 3: Terminal drag-select

**Files:**
- Modify:
  - `crates/ms-term-core/src/core.rs`;
  - `crates/ms-app/src/terminal/view.rs`;
  - `crates/ms-app/src/terminal/pointer.rs`.

**Interfaces:**
- Produces, in `ms-term-core`:
  - `TerminalCore::display_offset(&self) -> usize`;
  - `TerminalCore::start_selection_at(&mut self, line: i32 /* absolute: viewport row − display_offset */, col: u16, kind: SelectionKind)`.

  The existing `start_selection(GridPoint, kind)` stays, now implemented through it.
- Produces, in `pointer.rs` (pure):
  - `pub fn absolute_line(row: u16, display_offset: usize) -> i32`;
  - `pub fn autoscroll_lines(y: f32, top: f32, bottom: f32) -> i32`: `+1` when `y < top` (scroll toward history), `-1` when `y > bottom`, `0` inside.
- Changes in `view.rs`:
  - **Absolute anchor.** `Drag::Pending` stores `{ line: i32, col: u16 }`, computed at press time from the press row and the current `display_offset`. The first move starts the selection with `start_selection_at`.
  - **Lost release.** In the `pressed_button.is_none()` branch of `mouse_move`, if the drag was `Select`, write the selection to PRIMARY exactly as `mouse_up` does, then clear the drag.
  - **Edge autoscroll.** While the drag is `Select` and the pointer is above or below the terminal bounds:
    - an autoscroll task stored in a field ticks every 50 ms;
    - each tick calls `scroll_display(autoscroll_lines(..))`, then `update_selection` to the edge row under the last pointer x, then `cx.notify()`.

    The task stops when the pointer returns inside, on release, or on the lost-release branch.
  - **Middle drag.** A middle press in Report mode sets `last_report_cell = Some(at)`.

- [ ] **Step 1: Write failing tests:**
  - In `ms-term-core`: `selection_anchor_survives_scroll`. Feed enough lines to create history, scroll up 5 lines, call `start_selection_at` with the absolute line, scroll back down, extend the selection, and assert that `selection_text` starts with the originally pressed text.
  - In `pointer.rs`: `absolute_line_cases` and `autoscroll_lines_cases`.
- [ ] **Step 2:** Run `cargo test -p ms-term-core -p ms-app pointer`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --workspace`, clippy, fmt and the release build. Expected: clean.
- [ ] **Step 5:** `git commit -m "fix(terminal): anchor drag selection, autoscroll at edges, keep primary on lost release"`

---

### Task 4: Diff tab keeps your place when the patch changes

**Files:**
- Modify: `crates/ms-app/src/git/diff_view.rs`.

**Interfaces:**
- Consumes: the kit `DiffState::{selected_lines, set_selected_lines, scroll_to_line, has_line}` (p6 map §4). The kit gives no scroll offset, so this task uses no vendored patch.
- Produces (pure):
  - `pub(crate) enum RefreshAction { Skip, Defer, Apply }`;
  - `pub(crate) fn refresh_action(identical: bool, focused: bool, user_asked: bool) -> RefreshAction`, decided in this order:
    - identical → `Skip`;
    - `user_asked` → `Apply`;
    - `focused` → `Defer`;
    - otherwise `Apply`.
- Behaviour:
  - **Deferring.** `apply()` asks `refresh_action` with `focused = self.has_focus_within(window)`. On `Defer` it keeps the new `Loaded` in `pending: Option<Loaded>` and shows a strip at the top: `File changed on disk.` with a small button `Show latest` (id `diff-show-latest`), which applies the pending result.
  - **When focus is lost.** A pending result is applied on the next refresh tick when the view no longer has focus.
  - **Restoring the place.** Before `set_files`, read `selected_lines()`. After it, if the selection's start line still exists (`has_line`), call `set_selected_lines(..)` and `scroll_to_line(start)`.
  - **No-op.** The strip never shows for identical patches.

- [ ] **Step 1: Write a failing test:** `refresh_action_table`, covering all 8 combinations.
- [ ] **Step 2:** Run `cargo test -p ms-app diff_view`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --workspace`, clippy, fmt and the release build. Expected: clean.
- [ ] **Step 5:** `git commit -m "fix(git): keep the diff view in place while it is focused"`

---

### Task 5: Cancellable commit, stage and discard; reaper; editor hint

**Files:**
- Modify:
  - `crates/ms-git/src/cmd.rs`;
  - `crates/ms-git/src/ops.rs`;
  - `crates/ms-git/tests/repo.rs`;
  - `crates/ms-app/src/git/panel.rs`.

**Interfaces:**
- Produces, in `ms-git`:
  - `reap` always sends `SIGKILL` to the process group (`kill_group(pid, SIGKILL)`, ignoring `ESRCH`) after the leader exits or the 2 s grace ends. Its return value is unchanged.
  - `Repo::stage(&self, paths, cancel: Option<&AtomicBool>)`, `unstage(&self, paths, unborn, cancel)`, `discard(&self, entry, cancel)` and `commit(&self, message, amend, cancel)` each gain the `cancel` parameter. All callers are updated.
  - `pub fn needs_editor(stderr: &str) -> bool`. It is true when the stderr contains, case-insensitively, any of these markers:
    - `terminal is dumb`;
    - `problem with the editor`;
    - `unable to start editor`.
- Produces, in the panel:
  - commit, stage, unstage and discard run with `cancellable = true`, passing `Some(cancel)`;
  - the existing Cancel button therefore shows for them too;
  - a failed op whose stderr satisfies `needs_editor` appends the hint `This needs an editor (for example pull.rebase=interactive). Run it in a terminal tab.` to the shown error.
- Ruling: no `index.lock` handling. If a cancel leaves one, git's own next error message says so. Never delete files in `.git`.

- [ ] **Step 1: Write failing tests:**
  - In `cmd.rs`: `cancel_kills_whole_group_even_if_leader_exits_in_grace`. The program is a tempdir shell script that:
    - starts `sleep 30 &`;
    - writes the sleeper's pid to a file;
    - traps TERM with `exit 0`;
    - waits.

    Cancel it, then assert that `kill(sleeper_pid, 0)` fails with `ESRCH` within 3 s. Retry on ETXTBSY like the existing helper.
  - `needs_editor_markers`.
  - Update the `repo.rs` tests to pass `None`.
- [ ] **Step 2:** Run `cargo test -p ms-git`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --workspace`, clippy, fmt and the release build. Expected: clean.
- [ ] **Step 5:** `git commit -m "fix(git): make commit and stage cancellable and kill the whole group on cancel"`

---

### Task 6: Open Folder: off-thread canonicalize and stale diff tabs

**Files:**
- Modify:
  - `crates/ms-app/src/workspace.rs`;
  - `crates/ms-app/src/git/diff_view.rs`;
  - `crates/ms-app/src/workspace_model.rs`.

**Interfaces:**
- Produces:
  - `DiffView::repo_top(&self) -> &Path`.
  - The diff tab key becomes `(PathBuf /* repo top */, PathBuf, DiffSide)`. `open_diff` dedupes on it, so the same relative path in another repository opens a new tab.
  - Pure, in `workspace_model.rs`: `pub fn stale_diff_tabs(repo_tops: &[PathBuf], new_root: &Path) -> Vec<usize>`. It returns the indices of tops that are not ancestors of, equal to, or descendants of `new_root`, i.e. that belong to another repository tree.
  - `set_root`:
    - runs `canonicalize` and the `is_dir` check in `cx.background_executor()` inside `cx.spawn_in(window, ..)`;
    - then, on the UI thread, does exactly what it does today;
    - additionally closes the `Item::Diff` tabs selected by `stale_diff_tabs`, through `close_item`.

    The error strings are unchanged.

- [ ] **Step 1: Write a failing test:** `stale_diff_tabs_cases`:
  - same root → none;
  - new root inside the repo → none;
  - repo inside the new root → none;
  - a sibling repo → stale.
- [ ] **Step 2:** Run `cargo test -p ms-app workspace_model`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --workspace`, clippy, fmt and the release build. Expected: clean.
- [ ] **Step 5:** `git commit -m "fix(app): canonicalize Open Folder off the UI thread and close other repos' diff tabs"`

---

### Task 7: Trash across filesystems

**Files:**
- Modify:
  - `crates/ms-files/src/trash.rs`;
  - `crates/ms-app/src/explorer/view.rs`;
  - `crates/ms-app/src/git/panel.rs`.

**Interfaces:**
- Produces, in `ms-files`:
  - `TrashDir` gains `topdir: Option<PathBuf>`. It is `None` for the home trash; when set, `Path=` in `.trashinfo` is the path relative to `topdir`, percent-encoded as before.
  - `pub fn find_topdir(path: &Path, dev_of: &dyn Fn(&Path) -> Option<u64>) -> PathBuf` walks the parents of the absolute path. It returns the highest ancestor whose device equals the path's, which is the mount root.
  - `pub enum TopTrash { Shared(PathBuf), Private(PathBuf) }`.
  - `pub fn top_trash(topdir: &Path, uid: u32, dot_trash_ok: bool) -> TopTrash`:
    - `dot_trash_ok` gives `Shared(topdir/.Trash/<uid>)`;
    - otherwise `Private(topdir/.Trash-<uid>)`.
  - `fn dot_trash_ok(topdir: &Path) -> bool`: `.Trash` is checked with `symlink_metadata` and must be a real directory, not a symlink, with the sticky bit set.
  - `pub fn for_path(path: &Path) -> io::Result<TrashDir>`:
    - if the file is on the same device as the home trash, use the home trash (`TrashDir::home()`). The device is taken from the nearest existing ancestor of `$XDG_DATA_HOME/Trash`.
    - otherwise compute `topdir` with `find_topdir`, take the uid from `libc::getuid()`, and use `top_trash`.
  - Every trash directory this code creates (home or top, plus `files` and `info`) is created with mode `0700`.
  - `move_to_trash` keeps returning `CrossDevice` only when the chosen trash is still on another device. The callers' message is unchanged.
  - `local_timestamp`: if `localtime_r` returns null, fall back to `gmtime_r`. If that fails too, use `"1970-01-01T00:00:00"`.
- In `ms-app`: the explorer's `trash_entry` and the panel's `do_discard` call `TrashDir::for_path(&target)` instead of `TrashDir::home()`.

- [ ] **Step 1: Write failing tests** (all pure, tempdir-based):
  - `find_topdir_with_fake_devices`: a fake `dev_of` map where `/mnt/disk` and below are device 2 and everything else is device 1.
  - `top_trash_shared_vs_private`.
  - `dot_trash_rejects_symlink_and_non_sticky`: build `.Trash` in a tempdir, once as a symlink and once as a plain dir without the sticky bit, then once with it via `set_permissions(0o1777)`.
  - `topdir_trash_writes_relative_path`: use `TrashDir { files, info, topdir: Some(tmp) }` on the same filesystem and assert `Path=sub/file.txt`.
  - `created_trash_dirs_are_0700`.
  - Optional: a cross-device test that runs only when `/dev/shm` and the tempdir have different `dev()`, and otherwise returns early with a comment.
- [ ] **Step 2:** Run `cargo test -p ms-files`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --workspace`, clippy, fmt and the release build. Expected: clean.
- [ ] **Step 5:** `git commit -m "fix(files): trash files on other filesystems via the topdir trash"`

---

### Task 8: Acceptance checklist, follow-ups and STOP

**Files:**
- Create:
  - `docs/superpowers/acceptance/2026-12-05-plan-6-checklist.md`;
  - `docs/superpowers/plans/2026-12-05-plan-6-followups.md`.
- Modify: the five earlier follow-ups docs, to strike the items this plan fixed (use `~~…~~ (done in Plan 6)`).

- [ ] **Step 1: Write the checklist**, in the Plan 5 checklist's format. It covers every Review Focus line, including:
  - `kill -TERM` and `kill -HUP` with dirty buffers, with and without the prompt open, then the startup notice on the next launch;
  - a crash simulation (`kill -KILL` after more than 5 s dirty), which must still leave a backup;
  - a clean save removing the backup;
  - drag-select during streaming output, edge autoscroll, and release outside the window;
  - the diff strip while focused, and the auto-apply when unfocused;
  - Cancel on a commit with a slow hook (`sleep 30` in `pre-commit`), then `pgrep sleep`;
  - Open Folder to another repo closing the old diff tabs;
  - trash on a second filesystem (for example a USB stick or a tmpfs mount) landing in `.Trash-$UID`;
  - clippy and the release build.

  Link the open Plan 3–5 checklists.
- [ ] **Step 2: Write the follow-ups doc:** deferred review findings, plus the deferred terminal search with its ruling.
- [ ] **Step 3:** Run `cargo test --workspace`, clippy, fmt and the release build. Expected: clean. Commit `docs: add plan 6 acceptance checklist and follow-ups`.
- [ ] **Step 4: STOP.** Ask the author to run the checklist. Fix forward any failures.
