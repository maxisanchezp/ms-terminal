# gpui-kit + alacritty_terminal spike: FINDINGS

Status: built and launched (headless-checked only). Items marked TO VERIFY BY AUTHOR need a human at the window.

## What was built
`src/main.rs`: one gpui-kit window with a `DockArea` (DockSkin appearance), `DockLayout::h_split()` containing one tab group with two tabs:
1. `editor`: gpui-kit `Editor`/`EditorState` (language "rust", tree-sitter-rust feature) loading a 14,155-line Rust file (gpui-base `state.rs`; override with `BIG_FILE=/path`).
2. `terminal`: custom panel rendering an `alacritty_terminal::Term` grid (fg/bg runs, cursor block) fed by a PTY (`$SHELL` default) via `EventLoop`; keys forwarded (printable, Enter, Backspace, Tab, Esc, arrows, Ctrl+letter). Fixed 100x30 grid, no resize, no scrollback UI, no selection (spike scope). Rendering is a div-per-run (not a custom `Element`), so its speed is a pessimistic baseline.

Build: `cargo build --release` OK on first compile (Rust 1.98.1, about 4 min cold, 61 MB binary). Launch on Hyprland (wayland-1): ran 6 s under `timeout` (exit 124, no panic, stderr only the "editor: loaded ... 14155 lines" line).
Note: the split holds a single tab group; a true two-pane split needs a second `.child(DockLayout::tabs()...)` (API supports it: `DockLayout::h_split().child(..).child(..)`, `DockArea::split_at`).

## Editor capabilities (from source, gpui-base 0.11.0 `src/input/`)
- Multi-cursor: YES. Actions `AddCursorAbove`/`AddCursorBelow` (bound ctrl-alt-up/down, shift-alt-up/down, cmd-alt-up/down) in `base/state.rs` (`add_cursor_vertical` ~L2720); Alt+click adds a cursor (`add_cursor_at` ~L2768, mouse handler ~L2935); Alt+Shift drag (or Ctrl+Alt on Linux) does column/block selection. Undo manager is multi-cursor aware (`base/undo_manager.rs`). No "select next occurrence" (Ctrl+D) action found.
- Find/replace: YES. Built-in search panel, on by default for the code editor (`searchable`): ctrl-f = Search, ctrl-h = Replace (`base/state.rs` ~L336-342), panel in gpui-component `input/search.rs` (Replace / Replace All buttons), engine `gpui_base::input::SearchMatcher`/`SearchSession`, `editor/search.rs::replace_all_search_matches`.
- Soft wrap: YES. `soft_wrap` field defaults true (`base/state.rs` L1002), `set_soft_wrap(bool, ..)` public; the builder `soft_wrap()` is `#[doc(hidden)]`. Display map handles wrap (`display_map.on_layout_changed`).
- Also: folding, indent guides, line numbers, LSP hooks (`Editor` state `lsp()`), diagnostics, decorations.
- Caveat from its own docs: "aims at simple code editing or display ... handles large text up to about 50K lines". Not rope-scale like Zed's editor; large-file perf TO VERIFY BY AUTHOR.

## Version / snapshot findings
- gpui-kit 0.11 pulls GPUI as the crates.io snapshot `gpui-pre` 0.3.14 (+ `gpui-pre-*` platform crates), plus `gpui-base` 0.11 and `gpui-component` 0.11 (the gpui-kit docs/README is stale: says 0.7). An alternative `gpui-fast` 0.1.19 backend is a feature flag.
- No version blocker hit: everything resolved from crates.io, no git deps, no patch needed. Cargo.lock has about 820 packages.
- Dock API is high-level (`DockArea`, `DockLayout`, `PanelHandle`, `DockSkin`); panels implement both `gpui_base::dock::Panel` and `gpui_component::dock::Panel`. Docs are in module comments; there are no shipped examples in the crates.io tarballs.

## TO VERIFY BY AUTHOR
1. Run: `cd spikes/gpui-shell && cargo build --release && ./target/release/gpui-shell`. Confirm window shows tab bar with `editor` and `terminal`, syntax-highlighted Rust, smooth scroll over 14k lines, ctrl-f / ctrl-h, alt+click multi-cursor.
2. Terminal throughput: `head -c 50000000 /dev/urandom | base64 > /tmp/big50.txt` (about 67 MB; or `yes "lorem ipsum dolor sit amet" | head -c 50000000 > /tmp/big50.txt`), then in the spike terminal tab: `time cat /tmp/big50.txt`, and the same in Ghostty. Record both.
3. Typing feel: run `claude` inside the spike terminal tab; type, backspace, Ctrl+C, check latency and colors vs Ghostty.
4. Check fonts: the terminal uses family "monospace"; confirm alignment/width of glyphs.
5. Known gaps in spike terminal: no resize, no scrollback, no mouse, wide chars approximated.

## Verdict (proposed): GO (gpui-kit)
Reasons: compiled and launched first try with zero blockers; dock, tabs, tree-sitter editor with multi-cursor, find/replace and soft wrap all exist out of the box; alacritty_terminal 0.26 integrates trivially. Risks: GPUI is a `gpui-pre` snapshot and gpui-kit/gpui-component churn fast (0.7 to 0.11); editor targets <=50K lines; terminal render path performance unproven. Flip to FALLBACK (raw GPUI from a Zed git revision) only if step 2/3 above show unacceptable throughput or latency.
