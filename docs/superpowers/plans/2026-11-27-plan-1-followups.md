# Plan 1 follow-ups (carry into Plan 2)

Deferred from Plan 1's reviews. Plan 2 should schedule these.

## Must address early in Plan 2
- **Synchronized output timeout** (spec §7.6.3): `TerminalCore` never calls vte's `sync_timeout()`/`stop_sync()`. A lost ESU freezes the grid. Add e.g. `TerminalCore::sync_deadline() -> Option<Instant>` + `flush_sync()`, driven by `TerminalHandle`.
- **ChildExit vs. trailing output:** `ChildExit` can arrive before the reader has drained the child's final output. The UI must keep rendering output after `ChildExit` (don't close the tab on it immediately).
- **Detached reader after drop:** if a background job holds the PTY slave, the reader thread outlives the handle and keeps calling `on_wakeup`. The UI's wakeup closure must tolerate a dropped tab.
- **On-disk config loading:** `ms-config` has only pure parsers. Add `load_settings(dir)` / keymap text loading with NotFound semantics, and a "last good value" holder used by both settings and keymap.
- **Mouse reporting encoder** (spec §7.6.3 floor): not built yet.

## Decide before Plan 2 codes against them
- Error-type convention across crates (`ConfigError` String-based vs structured `KeymapError`; `KeystrokeParseError(pub String)`).
- `TerminalHandle::resize` currently assumes a 1×1 px cell; pass real cell pixel size.

## Minor
- `snapshot()` clones every cell and allocates a hyperlink `String` per cell; consider dirty rows.
- Config watcher: notify `Err` events are dropped silently; a `themes/` dir created after spawn isn't watched; callback runs on the debounce thread; no per-kind independence test.
- `encode_key`: alt-shift-tab encodes `ESC ESC[Z`.
- Keymap: user global bindings can't override a default context block (Zed semantics) — document for users; lenient keystroke parsing (`--`, duplicate modifiers); a block without `bindings` fails the whole file; two `impl Keymap` blocks.
- OSC 7 scanner: an unterminated OSC absorbs later sequences until a terminator (bounded by 4096 cap, CAN/SUB).
- gpui-kit editor targets ~50K lines (spec said 200K from README).
