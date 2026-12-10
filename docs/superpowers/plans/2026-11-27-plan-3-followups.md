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
- Resolved in Plan 7. A double-click resets the Ctrl+D occurrence tracker before the editor handles the selection.
- `EditorRegistry` prunes dead entries only on register. `apply_settings_to_all` assumes a single window.
- Resolved in Plan 7. Repeated Ctrl+S requests share a single failure notification.
- Resolved in Plan 7. Notice tabs watch for file changes and apply pending line or search-match navigation when text becomes available.
- Resolved in Plan 7. File reads validate the opened descriptor and use nonblocking open to handle FIFO replacements.
- Resolved in Plan 7. Each atomic save owns a unique temporary file in the target directory.
- [x] Window close and Ctrl+Q dismiss the palette or picker before asking about unsaved edits.

## Files (ms-files)
- Mixed line endings are normalised on save (documented in the Plan 3 checklist). Saves follow dangling symlinks and sync the parent directory after replacement. Atomic replacement still breaks hardlink identity and drops extended attributes.

## Search
- ~~Project search toggles re-run the last submitted query rather than the edited text.~~ (done in Plan 4)
- Resolved in Plan 7. Project search verifies the full match against the editor buffer before selecting it, including matches longer than the preview.
- Terminal search: with a full history and repeated identical lines, the highlight can stay on the wrong row. A zero-width match highlights one cell.
- The find-time fingerprint builds the full match text once. There is no end-to-end test for a reconcile beyond the bound.

## Picker
- The first frame can flash "No matching files" while a cached list is shown. A stale `file_cache` is kept in memory.
- [x] Ctrl+P leaves non-dialog kit overlays open.

## Theme / rendering / platform
- `ms_dark_syntax` re-parses its embedded JSON once per theme.
- Clearing `FamilyCache` doesn't refresh each view's font cache.
- OSC 7 host check: two FQDNs with the same short name (`me.a.com` and `me.b.com`) compare equal.
- A PTY reaper comment overstates the SIGHUP that a master close sends.

## Carried from Plans 1–2, still open
- The error-type convention across crates (`ConfigError` is String-based, `KeymapError` is structured).
- Future panel contexts (explorer, git) must be added to the input router's context rules, or global shortcuts get treated as overlays.
