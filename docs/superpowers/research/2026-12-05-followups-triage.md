# Follow-ups triage (Plans 1-5), main @ 996981a

Sources: P1..P5 = `docs/superpowers/plans/*-plan-N-followups.md`. Paths below are under `crates/` unless noted.
Tiers: T1 data loss/crash/security/hang; T2 wrong behaviour in a core flow; T3 perf or rare edge; T4 polish/docs/tests.
Spec anti-goals (§4) checked: terminal speed/correctness is the product; no usage data leaves the machine. The opt-in Claude limits fetch (P5) is spec §7.5, not an anti-goal breach.

## Counts
T1: 1 | T2: 6 | T3: ~45 line items (33 bullets, several merged) | T4: ~35 items (15 bullets) | Already fixed: 12 | Acceptance-only: 3 groups. T3/T4 counts are approximate because bullets merge items.

## Already fixed (drop)
- P1 sync-output timeout: `TerminalCore::sync_deadline/flush_sync` ms-term-core/src/core.rs:139-146, driven by `flush_sync_if_due` pty.rs:202; timer in ms-app/src/terminal/view.rs:291.
- P1 on-disk config loading + last-good holder: ms-config/src/loader.rs:17,26 (`load_settings`, `LastGood`).
- P1 mouse reporting encoder: ms-term-core/src/mouse.rs:38 `encode_mouse`.
- P1 `resize` 1x1 px cell: pty.rs:189-194 takes `GridSize` with cell_width/height.
- P1 detached reader/dropped tab in wakeup: wakeup task ends when view is gone, ms-app/src/terminal/view.rs:109-137.
- P2 spawn failure aborts app: `Session::Failed`, view.rs:54-126 (falls back to /bin/sh, then error state).
- P2 tab close blocks UI: `Drop` hands shutdown to a detached "pty-reaper" thread, pty.rs:245-273.
- P2 stuck IME preedit on Escape: `clear_preedit` view.rs:199, called from input_router.rs:346.
- P2 unknown `settings.theme` silent: notified once, app_state.rs:184-196.
- P2 `fc-match` on render path: cached per family, metrics.rs:23,99,127.
- P2 remote OSC 7 cwd accepted: `host_is_local` filter, ms-term-core/src/osc7.rs:128,156-176.
- P3 picker "No matching files" flash: `empty_message` suppresses it while ranking, picker/mod.rs:43-48. P3 `save_step` tests and P4/P5 doc items are already struck in the sources.
- P1 "ChildExit vs trailing output": partly addressed, tab closes on the next frame after Exited (workspace.rs:214-221). Residual in T3.

## T1 (1)
- ~~No crash safety for unsaved edits (P3, restated P4): no SIGTERM/SIGHUP handler and no backup/recovery file (grep for SIGTERM/backup/swp finds none in ms-app/src). `kill`, logout or WM kill loses every dirty buffer; only the in-app quit/close paths prompt (ms-app/src/workspace.rs:194,1044-1056). Fix: install a signal handler (signal-hook or libc) that routes to the same quit path, and/or periodically write dirty buffers to `$XDG_STATE_HOME/ms-terminal/recovery/` and offer restore. Size M (signal path S; recovery file L). Spec §7.6.5 says no session restore, so do the signal path + backup write only, restore prompt optional.~~ (done in Plan 6)

## T2 (6)
1. ~~Diff view loses scroll/selection whenever the patch changes (P4): ms-app/src/git/diff_view.rs:71 (only identical patches kept). With agents editing files and the 2 s poll this fires constantly. Fix: on changed patch keep scroll offset and clamp; clear selection only. M.~~ (done in Plan 6)
2. ~~Git commit/stage cannot be cancelled; a hung hook keeps the panel busy forever (P4): ms-app/src/git/panel.rs `busy`/`cancel_op` (set_root calls it at :174) vs non-cancellable ops. Fix: run commit/stage/discard through the same cancellable runner as fetch/pull (ms-git/src/cmd.rs reap :241-257) and show Cancel. M.~~ (done in Plan 6)
3. ~~Trash fails for workspaces on another filesystem than the home Trash (P4): ms-files/src/trash.rs:71 maps `EXDEV` to `CrossDevice`, UI toasts and refuses. Any project on a second disk cannot delete from the explorer. Fix: use `$topdir/.Trash-$uid` for the file's mount (XDG spec) or copy+delete fallback. M.~~ (done in Plan 6)
4. ~~Terminal drag-select defects (P2): (a) pending origin is a viewport cell, scroll between press and move shifts the start, view.rs:49,543,588; (b) release outside the window drops the drag without writing PRIMARY, view.rs ~576 (`pressed_button.is_none()` branch); (c) no edge autoscroll while dragging, view.rs mouse_move Select arm ~602. Fix: store origin in absolute line coords; write PRIMARY in the lost-release branch; autoscroll timer while dragging outside bounds. M.~~ (done in Plan 6)
5. ~~`set_root` (Open Folder) leaves diff tabs of the old repository open (P4): ms-app/src/workspace.rs set_root path (canonicalize at :458) never closes `Item::Diff` tabs; their stage/refresh act on a stale repo. Fix: close diff tabs whose repo root is outside the new root. S.~~ (done in Plan 6)
6. Terminal scrollback search runs on the UI thread under the core lock (P3): view.rs:369-380 -> pty.rs:232 -> core.rs search. 22 ms at default 10k lines, scales to the 1M cap (settings.rs:55,102); every Enter/F3 stalls rendering of the product's main surface. Fix: run search on a background task over a snapshot, apply result on completion. M.

## T3, grouped by area
Terminal
- Residual P1 ChildExit: tab closes next frame, output still in reader pipe may be dropped (view.rs:256-260, workspace.rs:214-221) UNVERIFIED.
- ~~Middle-drag does not reset `last_report_cell` (P2), view.rs ~552.~~ (done in Plan 6)
- Hidden tabs resize PTY only on first paint after font zoom (P2); UNVERIFIED not re-read.
- `snapshot()` clones all cells every frame (P1/P2), ms-term-core/src/core.rs:219.
- Search: highlight on wrong row with repeated identical lines at full history; zero-width match highlights one cell (P3) (ms-term-core/src/search.rs).
- OSC 7 scanner: unterminated OSC absorbs later sequences (P1), bounded by cap (osc7.rs); two FQDNs with same short name compare equal (P3), osc7.rs:176.
- Palette: second palette can overwrite `ActivePalette` (view.rs:65,90); `close` does not call `restore_focus` (view.rs:70-76); greedy fuzzy matching (ms-search/src/rank.rs).
Config/theme
- Settings/theme reload while theme picker open overwrites preview; `watching_themes` not reset on themes/ recreate; fixed `.tmp` name; symlinked settings.json target outside dir unwatched; watcher drops notify `Err`s (P1/P2).
Editor / files
- `load_file` metadata->open TOCTOU (FIFO swap) ms-files/src/load.rs:116-130.
- Mixed line endings normalised on save; dangling symlink target replaced; no dir fsync (save.rs:42 fsyncs the file only); hardlinks/xattrs not preserved; temp name pid-only (save.rs:14), stale same-pid temp fails once (P3).
- `retarget` does not clear Deleted banner; save in flight during rename writes old path (editor/view.rs:220).
- Notice tab does not recover to text when the file changes; reopening notice ignores line (P3).
- Ctrl+D tracker stale after double-click collapse (editor/occurrence.rs); `EditorRegistry` prunes only on register, single-window assumption (editor/view.rs:441-454).
- Unsaved prompt / Ctrl+Q over an open palette or picker, Ctrl+P over non-dialog overlays (P3): input_router.rs:54-87 handles dialog-vs-dialog only; UNVERIFIED for non-dialog overlays.
Search
- Matches of 300+ bytes open the file without selecting the match (ms-search/src/text.rs:45); fingerprint builds full match text once; no e2e reconcile test.
Explorer / trash
- Unwatchable dir fails silently; lists and watches while sidebar hidden; deleted workspace root unwatched (explorer/mod.rs:86-100).
- Name validation stats the fs on UI thread per keystroke (name_prompt.rs:174).
- `list_dir` aborts whole listing when an entry vanishes (ms-files/src/dir.rs); ~~`localtime_r` unchecked (trash.rs:121-126); trash dirs 0755 (trash.rs:50-51)~~ (done in Plan 6); raw EINVAL from `renameat2` without RENAME_NOREPLACE; `.trashinfo` Path not normalised.
Git
- ~~Reaper returns without SIGKILLing the group when the leader exits in grace (ms-git/src/cmd.rs:249-257).~~ (done in Plan 6)
- `pull.rebase=interactive` fails; `GIT_MERGE_AUTOEDIT` untested; no-repo panel re-runs `rev-parse` every 2 s (ms-git/src/lib.rs:30-33); ~~`set_root` canonicalizes on UI thread (workspace.rs:458, explorer/view.rs:688)~~ (done in Plan 6); old-repo op keeps running after set_root.
Usage
- Panic in engine refresh leaves `in_flight` true until tab reopened (ms-app/src/usage/view.rs:140,155).
- 5 s poll continues while tab hidden (view.rs:33,99); Claude history kept in memory 30 days; in-place rewrite tail misread; symlinked .jsonl skipped (ms-usage/src/discover.rs:22); stale Codex records after Reset until next refresh.
- Failed state with zero usage still shows zero totals (view.rs:403).
- Backwards clock step delays limits fetch; unofficial endpoint no fallback (claude_limits.rs).

## T4
- Editor: queued re-save failure shows duplicate toast (P3). `rerun_text` unused `_last` param (P4).
- Failed terminal tab still takes Tab focus (view.rs:798 `track_focus`).
- Wide glyphs left-aligned in 2-cell span (terminal/element.rs:237-278).
- Explorer: right-click menu calls methods not actions (P4); `false` from `name_prompt::open` ignored; `remap` unsorted, `select()` untested.
- Git: parse failure reported as `Failed{code:None}` (ms-git/src/status.rs:98, ops.rs:103); `last_commit_message` returns "\n" for empty message (ops.rs:117); no Discard on conflicted rows; commit-queue branch untested; `open_diff` dedupe untested; `DiffView` single-window.
- Usage: percent `{:.0}` half-even (usage/format.rs:52,56); `rows_table` bool flag; `UsageViewEvent` duplicates `DiffViewEvent`; `plan_refresh` tautological test; `LimitsError` Display coverage 3/8; `delta_since` readability; Cargo.toml dependency order (ms-usage/Cargo.toml: chrono, serde, rusqlite, serde_json); non-integer `expiresAt` message (claude_limits.rs:59-72); `usage_dump` `unwrap_or(0)`; `with_parts` omits provider-less tools.
- Cross-crate error-type convention (P1-P3), duplicate `impl TerminalRegistry`/`impl Keymap` blocks, duplicated `build_action` (P2); future panel contexts in router `OURS` (P2/P3; Explorer/GitPanel/GitDiff now handled at input_router.rs:143-158); `ms_dark_syntax` re-parses JSON; `FamilyCache` clear; PTY reaper comment; gpui-kit editor 50K-line note; keymap doc/lenient parsing items (P1).

## Acceptance-only (author manual check, no plan)
- Plan 3 checklist (pending since merge): close button with unsaved edits, external rewrite with/without edits, every close/quit path with dirty buffers.
- Plan 4 checklist: explorer first focus and focus after context-menu dialog, diff scroll across 2 s poll, credential-needing remotes (no prompt, Cancel within ~3 s), deleted/renamed root no CPU spin, trash dir with dirty file then save. Note: T2 #1 will likely fail the diff-scroll check when the patch changes.
- Plan 5 checklist: `utilization` scale vs `/usage`, today's Claude output tokens vs jq, visual render, Codex forked/resumed double counting (if it fails it becomes T2 in ms-usage/src/codex.rs), `cache_write` mapping.

## Suggested Plan 6 scope (T1 + bundled T2, 8 tasks)
1. Unsaved-edit crash safety: signal handler to quit path + dirty-buffer backup file (T1; ms-app main.rs/workspace.rs, editor/sync.rs). M.
2. Terminal search off the UI thread (T2 #6; terminal/view.rs, ms-term-core search.rs). M.
3. Terminal drag-select: absolute-line origin, PRIMARY on lost release, edge autoscroll, middle-drag reset (T2 #4 + T3 middle-drag; terminal/view.rs, pointer.rs). M.
4. Diff view keeps scroll across changed patches (T2 #1; git/diff_view.rs). M.
5. Cancellable commit/stage/discard (T2 #2; git/panel.rs, ms-git/src/ops.rs/cmd.rs); bundle reaper group-SIGKILL fix and `pull.rebase=interactive` message. M.
6. Open Folder closes stale diff tabs and moves canonicalize/rev-parse off the UI thread (T2 #5 + two T3; workspace.rs, git/panel.rs). S.
7. Trash on other filesystems via `$topdir/.Trash-uid` (T2 #3; ms-files/src/trash.rs, explorer). M; bundle 0700 dirs and `localtime_r` check.
8. Acceptance fix-forward slot: reserve for failures from the Plan 3/4/5 checklists (esp. Codex double-count in ms-usage/src/codex.rs).

T2 left out: none. The three T3 candidates identified for spare capacity were implemented in Plan 7: usage refresh panic recovery, full-length project-search match selection, and notice-tab recovery.
