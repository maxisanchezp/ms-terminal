# Plan 6 follow-ups (carry into Plan 7+)

Deferred from Plan 6's task reviews, the final review and its fix wave. None blocked acceptance. Items the fix wave fixed are not listed. Items from Plans 1-5 that Plan 6 did not touch stay in their own follow-ups docs.

## Acceptance still pending
- The author has not yet run `docs/superpowers/acceptance/2026-12-05-plan-6-checklist.md`. Failures are fixed forward.
- The Plan 5, 4 and 3 checklists (`2026-12-05-plan-5-checklist.md`, `2026-12-05-plan-4-checklist.md`, `2026-11-27-plan-3-checklist.md`) are also still pending; run them against a Plan 6 or later build.
- Verified only in code or unit tests so far: the GUI paths of crash safety (signals with the prompt open, the startup notice), drag-select autoscroll and the lost-release PRIMARY write, the diff strip, Cancel on a hung hook, and trash on a real second filesystem.

## Deferred by ruling: terminal scrollback search on the UI thread
- Still on the UI thread under the core lock (about 22 ms per search at the default 10k lines, scaling with `scrollback_lines` up to 1M).
- Ruling: not moved to a background task. `Term` is not `Clone`, and the render path takes the same core mutex, so an off-thread search frees the UI thread but the tab's own render still blocks on the lock for the same time.
- Real fix: a text snapshot plus a separate regex engine. That is its own design and is cheap at the default size; do it if a large `scrollback_lines` becomes common.

## Crash safety and recovery
- A buffer edited in the last 5 s before a hang or `kill -KILL` is not backed up. After a second signal at least 2 s later the app force-exits without a new backup.
- An in-flight background write at a normal quit may leave one backup behind (a safe failure, reported on the next start).
- Dirty texts are read and hashed on the UI thread every 5 s; move the hashing to a background job if large buffers lag.
- Two live instances share one recovery dir.
- Signal-path write errors and a failed `preserve` on the signal path are only `eprintln`ed.
- `.tmp` files left by a crash are never cleaned up (accepted: an earlier session's files are never deleted).
- There is no round-trip test for a non-UTF-8 original path.
- `run_backup_plan` has an unreachable silent skip.
- There is no restore prompt by design (spec 7.6.5); the user opens the saved copy by hand.

## Terminal drag-select
- The Pending anchor is a viewport cell until the first move, so it can drift if the output scrolls between press and the first move.
- A lost release during a Report (mouse-reporting) drag is not handled.
- Mid-drag window resize leaves stale bounds until the next move (self-corrects).
- `display_offset` is undocumented, and `start_selection_at` has no clamp test.

## Diff view
- Restore checks only the start line; the end of the range may be stale.
- `focused_now` fails open to Apply when focus cannot be read.
- A redundant notify fires every 2 s while focused with an identical pending patch.
- With the git panel hidden, no refresh ticks arrive, so a deferred change waits behind the strip until "Show latest" (visible, accepted).

## Git cancel
- The check that a killed process is gone uses `kill(pid, 0)`; under a non-reaping PID 1 a zombie could make it flaky.
- Cancel on discarding an untracked file is a no-op (the trash move is not interruptible).
- The editor hint for `pull.rebase=interactive` has no panel-path test.
- A commit that was cancelled but had already landed shows as cancelled.
- The reaper's pid reuse window is theoretical.

## Open Folder
- Two racing `set_root` calls apply in completion order (the modal picker makes it unlikely).
- The unzip-plus-index mapping is roundabout.
- The raw-path comparison relies on both sides being canonical (true by construction).
- `set_root` is applied a tick later than before because the canonicalize moved off the UI thread.

## Trash (ms-files)
- `find_topdir` walks lexical, not canonical, ancestors.
- `for_path` is untested (it needs real devices); there is no cross-device test.
- The `open_top` Private-case `0700` creation is untested.
- Behaviour change: a symlinked home `Trash/files` or `info` is rejected as "untrusted trash directory" and is not mapped to the "another filesystem" message.
- The Shared (`.Trash/<uid>`) case falls through to Private on any error.
- Two permission-trick tests skip assertions when run as root.
