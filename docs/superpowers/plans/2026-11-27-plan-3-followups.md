# Plan 3 follow-ups (carry into Plan 4+)

Deferred from Plan 3's task and whole-branch reviews. None blocked the merge.

## Acceptance still pending
- The author has not yet run `docs/superpowers/acceptance/2026-11-27-plan-3-checklist.md`. Plan 3 was merged ahead of it at the author's request. The checklist is to be run against a later build, and any failures fixed forward.
- Highest-value checks: the title-bar close button with unsaved edits (verified only in code), external rewrites of an open file with and without edits, and every close/quit path with unsaved edits.

## Worth doing early in Plan 4
- **Scrollback search runs on the UI thread** holding the core lock. It takes about 22 ms worst case at 10k lines in a release build and scales with `scrollback_lines` (up to 1M). Move it to a background job over a snapshot.
- ~~**The save/queue/confirm state machine lacks pure unit tests.** It is covered only through the gpui tests. Extract the decisions into a pure function and table-test them.~~ (done in Plan 4: `save_step` in `editor/sync.rs`)
- ~~**No crash safety for unsaved edits:** there is no SIGTERM handler and no backup file, so killing the process loses edits.~~ (done in Plan 6)
- **A failed terminal tab** (spawn error state) still accepts Tab focus without doing anything useful.

## Editor
- Double-clicking so that the selection collapses to the same primary range leaves the Ctrl+D occurrence tracker stale.
- `EditorRegistry` prunes dead entries only on register. `apply_settings_to_all` assumes a single window.
- A queued re-save that fails shows a duplicate failure toast.
- A notice tab (binary, too large, or a load error) does not recover to text by itself when the file changes. Reopening a notice ignores the requested line.
- `load_file` has a metadata→open TOCTOU window in which the file could be swapped for a FIFO.
- `create_new` temp creation fails once on a stale temp left by the same pid. It heals itself on the next save.
- The unsaved-changes prompt can be raised over an open palette or picker. The same happens with Ctrl+Q.

## Files (ms-files)
- Mixed line endings are normalised on save (to be documented). Temp names are keyed by pid only. A dangling symlink target gets replaced. There is no directory fsync. Hardlinks and xattrs are not preserved.

## Search
- ~~Project search toggles re-run the last submitted query rather than the edited text.~~ (done in Plan 4)
- Matches of 300 bytes or more open the file without selecting the match.
- Terminal search: with a full history and repeated identical lines, the highlight can stay on the wrong row. A zero-width match highlights one cell.
- The find-time fingerprint builds the full match text once. There is no end-to-end test for a reconcile beyond the bound.

## Picker
- The first frame can flash "No matching files" while a cached list is shown. A stale `file_cache` is kept in memory.
- Ctrl+P can open the picker over non-dialog kit overlays.

## Theme / rendering / platform
- `ms_dark_syntax` re-parses its embedded JSON once per theme.
- Clearing `FamilyCache` doesn't refresh each view's font cache.
- OSC 7 host check: two FQDNs with the same short name (`me.a.com` and `me.b.com`) compare equal.
- A PTY reaper comment overstates the SIGHUP that a master close sends.

## Carried from Plans 1–2, still open
- The error-type convention across crates (`ConfigError` is String-based, `KeymapError` is structured).
- Future panel contexts (explorer, git) must be added to the input router's context rules, or global shortcuts get treated as overlays.
