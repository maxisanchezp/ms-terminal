# Plan 6 follow-ups (carry into Plan 7+)

Deferred from Plan 6's task reviews, the final review and its fix wave. None blocked acceptance. Items the fix wave fixed are not listed. Items from Plans 1-5 that Plan 6 did not touch stay in their own follow-ups docs.

## Acceptance still pending
- The author has not yet run `docs/superpowers/acceptance/2026-12-05-plan-6-checklist.md`. Failures are fixed forward.
- The Plan 5, 4 and 3 checklists (`2026-12-05-plan-5-checklist.md`, `2026-12-05-plan-4-checklist.md`, `2026-11-27-plan-3-checklist.md`) are also still pending; run them against a Plan 6 or later build.
- Verified only in code or unit tests so far: the GUI paths of crash safety (signals with the prompt open, the startup notice), drag-select autoscroll and the lost-release PRIMARY write, the diff strip, Cancel on a hung hook. The filesystem path for trash placement was exercised on a real second filesystem.

## Deferred by ruling: terminal scrollback search on the UI thread
- Still on the UI thread under the core lock (about 22 ms per search at the default 10k lines, scaling with `scrollback_lines` up to 1M).
- Ruling: not moved to a background task. `Term` is not `Clone`, and the render path takes the same core mutex, so an off-thread search frees the UI thread but the tab's own render still blocks on the lock for the same time.
- Real fix: a text snapshot plus a separate regex engine. That is its own design and is cheap at the default size; do it if a large `scrollback_lines` becomes common.

## Crash safety and recovery

- Plan 7 gives each instance a locked recovery directory. Startup lists backups from inactive sessions and older versions. Discovery preserves non-UTF-8 paths.
- The background job hashes the captured text and writes changed buffers. Normal quit waits for the last file operation and enumerates that session's backups before removing them.
- A signal writes each dirty buffer directly. Failures go to stderr and, when storage allows, to a private error log that the next launch reports.
- A forced exit can lose edits since the last five-second cycle. A second signal after two seconds still forces exit when the UI hangs.
- Crash remnants stay in their session directory. The user opens saved copies manually, per spec 7.6.5.

## Terminal drag-select

- A plain press creates an empty selection in the terminal core. Incoming output moves its anchor before the first drag event.
- A missed mouse-report release is sent on the next move with no pressed button. Resizing the viewport recomputes edge autoscroll for the last pointer position.
- Core tests cover selection across incoming output, viewport scrolling and out-of-range anchors.

## Diff view

- Refresh restores a selected range only when both endpoints exist. If focus is unavailable, a changed patch waits behind the strip. Updating an already visible strip avoids an extra redraw.
- With the git panel hidden, a deferred patch waits for “Show latest” or another refresh, as designed.

## Git cancel

- Untracked-file discard offers cancellation at confirmation. The subsequent trash rename has no Cancel control.
- An interrupted commit warns that it may have landed and directs the user to Git history. A panel error test covers the interactive-pull editor hint.
- The reaper keeps the leader PID reserved through the final group signal. Its regression test accepts a terminated child awaiting reaping.

## Open Folder

- Only the most recent folder request can change the workspace or show its error. Stale diff tabs are identified directly from canonical repository and folder paths.
- Folder validation still runs on the background executor.

## Trash (ms-files)

- Mount discovery and the recorded origin resolve the parent path while retaining the final entry, including a dangling symlink.
- The shared-directory fallback handles missing or inaccessible per-user directories. Other I/O errors reach the caller. An untrusted home trash subdirectory still reports a trust error.
- Tests cover private directory permissions, a symlinked parent, and placement and name collisions on a real second filesystem. The mount integration test takes a disposable writable mount and a separate data home.
