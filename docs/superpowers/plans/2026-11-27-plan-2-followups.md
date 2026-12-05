# Plan 2 follow-ups (carry into Plan 3+)

Deferred from Plan 2's task and whole-branch reviews. None blocked acceptance.

## Worth doing early in Plan 3
- **Spawn failure UX:** `TerminalView::new` `.expect("spawn a shell")` aborts the app if even `/bin/sh` fails (PTY/fd exhaustion). Show an error state in the tab instead.
- **Tab close can block the UI:** `TerminalHandle::drop` waits up to ~1.5 s per tab when a shell ignores SIGHUP. Move the wait off the UI thread.
- **Stuck IME preedit** swallows Enter/Tab/arrows/Esc until the IME clears it. Clear on Escape.
- **Unknown `settings.theme`** silently falls back to ms-dark. Notify.
- **`resolve_mono_family` runs `fc-match` synchronously** on the render path when family/size changes. Cache it or move it to startup/reload.
- **Remote OSC 7 cwd:** a remote host's path is accepted as a local cwd for new tabs. Ignore OSC 7 whose host isn't the local hostname.

## Palette / overlay
- A non-dialog overlay plus Ctrl+Shift+P could open a second palette. `ActivePalette` is overwritten if a second palette opens over a theme palette.
- `palette::close` (Toggle) relies on the dialog's own focus return. It doesn't call `restore_focus`.
- Greedy leftmost fuzzy matching can miss better word-start alignments.
- Duplicate `impl TerminalRegistry` blocks. `build_action` + unknown-command notification duplicated between palette and router.
- Future panel contexts (explorer, git, editor) must be added to the router's `OURS`/`KIT_ALLOWED` allowlist, or global shortcuts get treated as overlays.

## Mouse / selection
- ~~The pending drag origin is stored as a viewport cell, so scrolling between press and first move shifts the selection start.~~ (done in Plan 6)
- ~~Releasing outside the window doesn't write PRIMARY. A middle-drag doesn't reset `last_report_cell`.~~ (done in Plan 6)
- ~~No edge autoscroll while drag-selecting.~~ (done in Plan 6)

## Config
- A settings/themes reload while the theme picker is open overwrites the previewed theme (converges on cancel/confirm).
- `reload_themes` always restyles. `watching_themes` isn't reset if `themes/` is deleted and recreated. Fixed `.tmp` filename.
- Edits to a symlinked `settings.json`'s target outside the config dir aren't watched (the watcher is non-recursive).

## Rendering
- Wide glyphs (CJK/emoji) are left-aligned in their 2-cell span, not centred.
- Hidden tabs resize their PTY only on first paint after a font zoom.
- `snapshot()` clones all cells every frame. Consider dirty rows if `cat` throughput lags Ghostty.

## Carried from Plan 1, still open
- Error-type convention across crates (`ConfigError` String-based vs structured `KeymapError`).
- Terminal scrollback search (spec §7.6.3): scheduled for Plan 3 with find/project search.
