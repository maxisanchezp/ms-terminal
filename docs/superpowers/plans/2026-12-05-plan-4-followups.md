# Plan 4 follow-ups (carry into Plan 5+)

Deferred from Plan 4's task and whole-branch reviews. None blocked the merge.

## Acceptance still pending
- The author has not yet run `docs/superpowers/acceptance/2026-12-05-plan-4-checklist.md` (explorer, git panel, diff tab, Open Folder). Failures are fixed forward.
- The author has not yet run `docs/superpowers/acceptance/2026-11-27-plan-3-checklist.md` either (it was already pending when Plan 3 merged). Run it against a Plan 4 or later build.
- Highest-value Plan 4 checks, all verified only in code or unit tests so far:
  - first-show focus of the explorer (arrow keys work straight away) and focus after a dialog started from the right-click menu;
  - the diff tab keeping its scroll across the 2 s poll with the git panel open;
  - HTTPS or ssh remotes needing credentials: the hint shows and nothing prompts on the launching terminal; Cancel on a hung fetch returns within about 3 s;
  - a deleted or renamed workspace root: no CPU spin;
  - trashing a directory with an open dirty file, then saving.

## Explorer
- An unwatchable directory fails silently (no toast); it is listed once and then does not update by itself.
- The explorer lists and watches its expanded folders while the sidebar is hidden.
- A deleted workspace root is not watched, so it does not reappear until Open Folder (`set_root`).
- `ExplorerModel::remap` does not re-sort the listing until the next relist, and `select()` on a path that is not yet listed is untested.
- The right-click menu calls the same methods as the actions instead of dispatching action objects, so a keymap-level override of an action does not affect it.
- Name validation in the New / Rename dialog stats the filesystem on the UI thread for each keystroke.
- A `false` from `name_prompt::open` (another dialog already open) is ignored silently.

## Files / trash (ms-files)
- `list_dir` aborts the whole listing when one entry vanishes mid-read; the caller retries on the next watch event.
- ~~The trash's `localtime_r` result is not checked.~~ (done in Plan 6)
- ~~Trash directories are created 0755, not 0700.~~ (done in Plan 6)
- `renameat2` returning `EINVAL` on a filesystem without `RENAME_NOREPLACE` surfaces the raw error.
- The `Path=` line of a `.trashinfo` is not lexically normalised.
- ~~Moving to the Trash from another filesystem than the home Trash is refused (`EXDEV`, toast); there is no copy-and-delete fallback.~~ (done in Plan 6) Files on other filesystems now go to the topdir trash.
- Saving into a directory that was trashed fails with an error (the buffer stays dirty). This is the intended no-data-loss behaviour; it is on the acceptance checklist.

## Git (ms-git and the panel)
- A parse failure of `git status` output is reported as `GitError::Failed { code: None }`.
- `pull` with `GIT_MERGE_AUTOEDIT` is untested.
- `last_commit_message` returns `"\n"` for a commit with an empty message.
- ~~Commit and stage are not cancellable: a hung hook keeps the panel busy.~~ (done in Plan 6)
- `pull.rebase=interactive` needs an editor and fails (it can be cancelled).
- ~~The reaper returns early, without SIGKILLing the process group, when the group leader exits within the grace period.~~ (done in Plan 6)
- With no repository the panel re-runs `git rev-parse` every 2 s while it is shown.
- There is no Discard on conflicted rows (defensible, but undecided).
- `set_root` does not cancel a non-cancellable operation of the old repository; its result is discarded, but it keeps running.
- The commit-queue branch (a Commit action arriving before the first status loads) is untested.
- ~~`set_root` canonicalizes the path on the UI thread.~~ (done in Plan 6)

## Diff tab
- `open_diff` dedupe and refresh-on-reopen are untested (they need a gpui test context).
- `DiffView` assumes a single window (`cx.windows().first()`).
- ~~`set_root` leaves diff tabs of the old repository open.~~ (done in Plan 6)
- ~~A changed patch still resets the view's scroll and selection; only an identical patch keeps them.~~ (done in Plan 6)

## Editor
- `retarget` (rename of an open file) does not clear an already-applied Deleted banner.
- A save in flight while a file is renamed writes the old path.
- `rerun_text` has an unused `_last` parameter (its signature was fixed by the plan).
- Carried from Plan 3 and still open: ~~crash safety for unsaved edits~~ (done in Plan 6), the failed-terminal tab focus, and the other items in `docs/superpowers/plans/2026-11-27-plan-3-followups.md` that Plan 4 did not touch.

## Router / docs
- ~~The `input_router.rs` doc line "Dialog, PopupMenu and Command stay overlays" is indented under the GitDiff bullet.~~ (done in Plan 5)
- ~~A blank line is missing before the new router tests.~~ (done in Plan 5)
- ~~The router tests do not assert that `Dialog` and `Command` stay overlays under the new `Explorer`, `GitPanel` and `GitDiff` contexts.~~ (done in Plan 5)
