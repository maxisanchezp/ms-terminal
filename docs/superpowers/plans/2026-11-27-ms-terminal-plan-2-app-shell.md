# ms-terminal Plan 2 — App Shell Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Ship the first usable ms-terminal: a dark, GPU-rendered window with real terminal tabs and splits, our own remappable keymap in charge of every keystroke, a fuzzy command palette, live-reloading settings/keymap/themes, mouse selection and clipboard.

**Architecture:** A new binary crate `ms-app` (binary name `ms-terminal`) on gpui-kit 0.11. Logic that can be tested without a window lives in pure modules (keystroke conversion, style-run grouping, grid metrics, fuzzy ranking, theme parsing) or in the Plan 1 crates, which gain the small APIs Plan 1's reviews asked for. GPUI-bound code (views, element painting, dock) is verified by the author's manual checklist in the final task.

**Tech Stack:** Rust 1.98, gpui-kit 0.11 (gpui-pre 0.3.14), alacritty_terminal 0.26 / vte 0.15, smol (wakeup channel), Plan 1 crates.

**Spec:** `docs/superpowers/specs/2026-11-27-ms-terminal-design.md`

**API reference for implementers:** `docs/superpowers/research/2026-11-27-gpui-kit-0.11-api-map.md`. Section numbers below (e.g. "map §6.3") point into it. It was read from source. Items marked INFERRED there must be confirmed against the crate source in `~/.cargo/registry/src/` before use.

**Inputs from Plan 1:** `docs/superpowers/plans/2026-11-27-plan-1-followups.md`.

## Global Constraints

- Linux only; Wayland + Vulkan required, X11 best-effort.
- Pinned majors: `gpui-kit = "0.11"`, `alacritty_terminal = "0.26"`, `notify = "9"`.
- **Dark only:** only dark themes ship; default `ms-dark`; the whole window (gpui-kit chrome included) is dark from the first frame. gpui-kit's own default is light and must be overridden at startup (map §2.1).
- Every shortcut is remappable. Our `ms_keymap::Keymap` is authoritative: no shortcut may be handled only through a GPUI `KeyBinding`.
- Default shortcuts (unchanged from Plan 1):
  - Ctrl+Shift+P: command palette
  - Ctrl+F: search in file
  - Ctrl+Shift+F: search in all files
  - Ctrl+P: open file
  - Ctrl+Shift+E: explorer
  - Ctrl+Shift+G: git panel
- In a terminal, Ctrl+P and Ctrl+F (and Tab, Shift+Tab, Ctrl+C) reach the program running in the terminal.
- No network access in default code paths. No Vim/modal behaviour.
- Context names: exactly `Workspace`, `Editor`, `Terminal`. The command palette uses gpui-kit's own context and is never intercepted.
- Commits: Conventional Commits, **no Co-Authored-By / AI attribution**, never change git config or signing.
- Strict TDD for all pure logic: failing test first.

## Review Focus

1. **Keys swallowed or doubled in the terminal.** Tab, Ctrl+C, Ctrl+P, Ctrl+F, arrows and IME/compose text must reach the shell exactly once, and gpui-kit's Root bindings (Tab, Shift+Tab, Ctrl+C) must not steal them. → Task 7.
2. **Agent TUIs freezing.** A synchronized-output begin (DEC 2026) with no end must be flushed after the timeout. → Task 1, Task 6.
3. **Window resize / font change.** The grid size and the PTY size must follow window size, splits and font-size changes. A pane dragged very small must not panic. → Tasks 1, 5, 6.
4. **Broken config edits while running** (invalid JSON in keymap/settings/theme). The app keeps the last good config and shows a readable notification instead of crashing. → Tasks 3, 10.
5. **Shell exits in one tab of many.** Only that tab closes, after its final output has been drained. Focus moves to a neighbour, and closing the last tab quits. → Task 8.

---

### Task 1: Terminal core additions: sync-output deadline, cell pixel size, selection

**Files:**
- Modify: `crates/ms-term-core/src/core.rs`, `crates/ms-term-core/src/pty.rs`, `crates/ms-term-core/src/lib.rs`
- Create: `crates/ms-term-core/src/selection.rs`

**Interfaces:**
- Consumes: `vte::ansi::{Processor, StdSyncHandler}`. Use `Processor::<StdSyncHandler>`, `processor.sync_timeout().sync_timeout() -> Option<Instant>` and `processor.stop_sync(&mut term)`. Also `alacritty_terminal::selection::{Selection, SelectionType}`, `index::{Point, Side, Line, Column}` and `Term::selection_to_string`.
- Produces:
  - `impl TerminalCore { pub fn sync_deadline(&self) -> Option<Instant>; pub fn flush_sync(&mut self); }`. `flush_sync` applies buffered synchronized output immediately.
  - `TerminalHandle::resize(&self, size: GridSize)`, replacing `resize(cols, rows)`. Add `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct GridSize { pub cols: u16, pub rows: u16, pub cell_width: u16, pub cell_height: u16 }` in `lib.rs`, with all fields clamped to ≥ 1. `TerminalCore::resize(cols, rows)` keeps its signature.
  - `TerminalHandle::flush_sync_if_due(&self, now: Instant) -> bool` returns true if it flushed.
  - `pub enum SelectionKind { Simple, Word, Line }` and `pub struct GridPoint { pub row: u16, pub col: u16 }`. Viewport-relative; row 0 is the top visible row.
  - On `TerminalCore`:
    - `pub fn start_selection(&mut self, at: GridPoint, kind: SelectionKind)`
    - `pub fn update_selection(&mut self, to: GridPoint)`
    - `pub fn clear_selection(&mut self)`
    - `pub fn selection_text(&self) -> Option<String>`
  - `CellView` gains `pub selected: bool`.

- [ ] **Step 1: Write failing tests** (in `core.rs` / `selection.rs` tests):

```rust
#[test] fn sync_output_is_buffered_until_end() {
    let mut t = TerminalCore::new(20, 5, 100);
    t.feed(b"\x1b[?2026hhidden");
    assert_eq!(t.snapshot(&Palette::default_dark()).row_text(0), "");
    assert!(t.sync_deadline().is_some());
    t.feed(b"\x1b[?2026l");
    assert_eq!(t.snapshot(&Palette::default_dark()).row_text(0), "hidden");
    assert!(t.sync_deadline().is_none());
}
#[test] fn flush_sync_applies_buffer_without_end_marker() {
    let mut t = TerminalCore::new(20, 5, 100);
    t.feed(b"\x1b[?2026hstuck");
    t.flush_sync();
    assert_eq!(t.snapshot(&Palette::default_dark()).row_text(0), "stuck");
    assert!(t.sync_deadline().is_none());
}
#[test] fn simple_selection_copies_text() {
    let mut t = TerminalCore::new(20, 5, 100); t.feed(b"hello world");
    t.start_selection(GridPoint { row: 0, col: 0 }, SelectionKind::Simple);
    t.update_selection(GridPoint { row: 0, col: 4 });
    assert_eq!(t.selection_text().as_deref(), Some("hello"));
    assert!(t.snapshot(&Palette::default_dark()).cells[0][0].selected);
}
#[test] fn word_selection_expands() {
    let mut t = TerminalCore::new(20, 5, 100); t.feed(b"hello world");
    t.start_selection(GridPoint { row: 0, col: 7 }, SelectionKind::Word);
    assert_eq!(t.selection_text().as_deref(), Some("world"));
}
#[test] fn line_selection_takes_row() { /* feed "a\r\nbcd", Line at row 1 → Some("bcd") */ }
#[test] fn clear_selection_removes_it() { /* start, clear → selection_text() == None, no cell selected */ }
#[test] fn selection_point_out_of_range_is_clamped() { /* start at row 99 col 99 on 20x5 → no panic */ }
```
  In `tests/pty.rs`: `resize_with_cell_size_reaches_child`. Spawn `sh -c 'sleep 0.3; stty size; sleep 1'`, call `resize(GridSize { cols: 80, rows: 24, cell_width: 9, cell_height: 18 })`, and wait for `"24 80"`. Update existing call sites to `GridSize`.

- [ ] **Step 2:** Run `cargo test -p ms-term-core`. Expected: FAIL.
- [ ] **Step 3:** Implement:
  - Switch the processor to `Processor<StdSyncHandler>`.
  - `flush_sync` calls `stop_sync`.
  - `TerminalHandle::resize` passes the real `cell_width` / `cell_height` into `WindowSize`.
  - Selection maps `GridPoint` to alacritty `Point` with `Line(row as i32 - display_offset as i32)`, and `selected` comes from `renderable_content().selection`.
- [ ] **Step 4:** Run `cargo test -p ms-term-core`, then the pty stability loop `for i in 1 2 3 4 5; do cargo test -p ms-term-core --test pty || break; done`. Expected: PASS.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(term-core): add sync-output flush, cell pixel size and selection"`

---

### Task 2: Mouse and scroll encoding

**Files:**
- Create: `crates/ms-term-core/src/mouse.rs`; Modify: `crates/ms-term-core/src/lib.rs`

**Interfaces:**
- Produces:
  - `pub enum MouseButton { Left, Middle, Right, WheelUp, WheelDown }` and `pub enum MouseAction { Press, Release, Drag }`.
  - `pub struct MouseEvent { pub button: MouseButton, pub action: MouseAction, pub at: GridPoint, pub shift: bool, pub alt: bool, pub ctrl: bool }`.
  - `pub fn encode_mouse(ev: &MouseEvent, mode: TermMode) -> Option<Vec<u8>>`.
  - `pub fn wheel_to_keys(lines: i32, mode: TermMode) -> Option<Vec<u8>>`. This covers alternate scroll: in `ALT_SCREEN` with `ALTERNATE_SCROLL` and no mouse mode, wheel becomes arrow keys.
  - `pub fn mouse_reporting_active(mode: TermMode) -> bool`. True if any of `MOUSE_REPORT_CLICK | MOUSE_DRAG | MOUSE_MOTION` is set.
- Encoding rules:
  - Return `None` unless `mouse_reporting_active`.
  - Drag is only reported when `MOUSE_DRAG` or `MOUSE_MOTION` is set.
  - Button codes: Left 0, Middle 1, Right 2, WheelUp 64, WheelDown 65.
  - Modifiers add shift +4, alt +8, ctrl +16. Drag adds +32.
  - With `SGR_MOUSE`: `\x1b[<{code};{col+1};{row+1}M` for press/drag, `m` for release.
  - Without SGR (X10/normal): `\x1b[M` followed by the bytes `32+code`, `32+col+1`, `32+row+1`, with code 3 for release. If col+1 or row+1 > 223, return `None`.
- `wheel_to_keys`: positive `lines` means up. Repeat `\x1bOA` (up) or `\x1bOB` (down) `|lines|` times. Return `None` if not in the alt-scroll case.

- [ ] **Step 1: Write failing tests:**

```rust
let sgr = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
#[test] fn no_reporting_mode_sends_nothing() { assert_eq!(encode_mouse(&press(Left, 0, 0), TermMode::empty()), None); }
#[test] fn sgr_left_press_and_release() {
    assert_eq!(encode_mouse(&press(Left, 2, 4), sgr), Some(b"\x1b[<0;5;3M".to_vec()));
    assert_eq!(encode_mouse(&release(Left, 2, 4), sgr), Some(b"\x1b[<0;5;3m".to_vec()));
}
#[test] fn sgr_wheel_up_with_ctrl() { /* WheelUp, ctrl → "\x1b[<80;1;1M" */ }
#[test] fn drag_requires_drag_mode() { /* Drag with only CLICK → None; with MOUSE_DRAG → "\x1b[<32;..M" */ }
#[test] fn x10_encoding_and_limit() { /* no SGR: press Left at (0,0) → b"\x1b[M\x20\x21\x21"; col 300 → None */ }
#[test] fn alternate_scroll_turns_wheel_into_arrows() {
    let m = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL;
    assert_eq!(wheel_to_keys(2, m), Some(b"\x1bOA\x1bOA".to_vec()));
    assert_eq!(wheel_to_keys(-1, m), Some(b"\x1bOB".to_vec()));
    assert_eq!(wheel_to_keys(1, TermMode::empty()), None);
}
```
  (`press`/`release` are small test helpers that take `(button, row, col)`.)
- [ ] **Step 2:** Run `cargo test -p ms-term-core mouse`. Expected: FAIL.
- [ ] **Step 3:** Implement per the rules above.
- [ ] **Step 4:** Run `cargo test -p ms-term-core`. Expected: PASS.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(term-core): encode mouse reports and alternate scroll"`

---

### Task 3: Config loading and last-good holder

**Files:**
- Create: `crates/ms-config/src/loader.rs`; Modify: `crates/ms-config/src/lib.rs`, `crates/ms-config/src/settings.rs`

**Interfaces:**
- Produces:
  - `pub fn read_config_file(dir: &Path, name: &str) -> Result<Option<String>, ConfigError>`. Returns `Ok(None)` on NotFound and `Err(Io)` on any other read error.
  - `pub fn load_settings(dir: &Path) -> Result<Settings, ConfigError>`. A missing file gives `Settings::default()`.
  - `pub struct LastGood<T> { current: T, last_error: Option<String> }` with these methods:
    - `pub fn new(initial: T) -> Self`
    - `pub fn apply(&mut self, result: Result<T, impl Display>) -> bool`. Returns true if it changed. On `Err` it keeps `current` and sets `last_error`.
    - `pub fn get(&self) -> &T`
    - `pub fn take_error(&mut self) -> Option<String>`
  - `Settings` gains `pub cursor_blink: bool` (default `true`). The spec doesn't fix this, so it is the builder's call.

- [ ] **Step 1: Write failing tests:**

```rust
#[test] fn missing_file_is_none() { let d = tempfile::tempdir().unwrap(); assert_eq!(read_config_file(d.path(), "settings.json").unwrap(), None); }
#[test] fn missing_settings_are_defaults() { let d = tempfile::tempdir().unwrap(); assert_eq!(load_settings(d.path()).unwrap(), Settings::default()); }
#[test] fn bad_settings_file_is_error() { /* write "{" → Err(ConfigError::Json(_)) */ }
#[test] fn last_good_keeps_value_on_error() {
    let mut lg = LastGood::new(1);
    assert!(lg.apply(Ok::<_, String>(2)));
    assert!(!lg.apply(Err::<i32, _>("broken".to_string())));
    assert_eq!(*lg.get(), 2);
    assert_eq!(lg.take_error().as_deref(), Some("broken"));
    assert_eq!(lg.take_error(), None);
}
#[test] fn unreadable_file_is_io_error() { /* create settings.json as a directory → Err(ConfigError::Io(_)) */ }
```
- [ ] **Step 2:** Run `cargo test -p ms-config`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test -p ms-config`. Expected: PASS.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(config): add config file loading and last-good holder"`

---

### Task 4: `ms-theme` crate with bundled dark themes

**Files:**
- Create: `crates/ms-theme/Cargo.toml`, `crates/ms-theme/src/lib.rs`, `crates/ms-theme/themes/ms-dark.json`, `crates/ms-theme/themes/ms-midnight.json`

**Interfaces:**
- Consumes: `ms_term_core::{Palette, Rgb8}`, `ms_config::ConfigError`.
- Produces:
  - `#[derive(Clone, Debug, PartialEq)] pub struct ThemeDef { pub name: String, pub ui: UiColors, pub terminal: Palette, pub selection: Rgb8 }`
  - `pub struct UiColors { pub background: Rgb8, pub panel: Rgb8, pub border: Rgb8, pub foreground: Rgb8, pub muted_foreground: Rgb8, pub selection: Rgb8, pub accent: Rgb8 }`
  - `pub fn parse_theme(json: &str) -> Result<ThemeDef, ConfigError>`
  - `pub fn bundled_themes() -> Vec<ThemeDef>`
  - `pub struct ThemeSet` with `pub fn new(user_themes: Vec<ThemeDef>) -> Self` (user themes override bundled ones with the same name), `pub fn names(&self) -> Vec<String>` (sorted), and `pub fn get_or_default(&self, name: &str) -> &ThemeDef` (falls back to `ms-dark`).
  - `pub fn load_user_themes(themes_dir: &Path) -> (Vec<ThemeDef>, Vec<String>)` returns the themes plus readable per-file errors. Non-`.json` files are ignored.
- File format (colours are `#rrggbb`):
  ```json
  { "name": "...",
    "ui": { "background": "", "panel": "", "border": "", "foreground": "", "muted_foreground": "", "selection": "", "accent": "" },
    "terminal": { "foreground": "", "background": "", "cursor": "", "selection": "", "ansi": ["16 entries"] } }
  ```
- Validation: `ansi` must have exactly 16 entries. Every colour must match `#[0-9a-fA-F]{6}`. Violations return `ConfigError::Invalid` naming the field.
- `ms-dark` values:
  - terminal: the same as `Palette::default_dark()`, with `terminal.selection` `#3e4451`
  - ui: background `#282c34`, panel `#21252b`, border `#3e4451`, foreground `#abb2bf`, muted_foreground `#7f848e`, selection `#3e4451`, accent `#61afef`
- `ms-midnight` values:
  - ui: background `#0f111a`, panel `#0b0d14`, border `#1f2233`, foreground `#a6accd`, muted_foreground `#676e95`, selection `#1f2233`, accent `#82aaff`
  - terminal: foreground `#a6accd`, background `#0f111a`, cursor `#82aaff`, selection `#2a2f45`
  - ansi: `#1b1e2b #ff5370 #c3e88d #ffcb6b #82aaff #c792ea #89ddff #a6accd #464b5d #ff757f #d4f0a5 #ffd98e #a2c0ff #d7b0f5 #a8e9ff #ffffff`

- [ ] **Step 1: Write failing tests:**

```rust
#[test] fn bundled_themes_parse_and_are_dark() {
    let t = bundled_themes();
    assert_eq!(t.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["ms-dark", "ms-midnight"]);
    for th in &t { let b = th.ui.background; assert!((b.r as u32 + b.g as u32 + b.b as u32) < 3 * 64, "{} must be dark", th.name); }
}
#[test] fn ms_dark_terminal_matches_default_palette() { assert_eq!(bundled_themes()[0].terminal, Palette::default_dark()); }
#[test] fn wrong_ansi_length_is_invalid() { /* 15 entries → Err(Invalid) mentioning "ansi" */ }
#[test] fn bad_colour_is_invalid() { /* "#12345" → Err(Invalid) naming the field */ }
#[test] fn unknown_theme_falls_back_to_ms_dark() { assert_eq!(ThemeSet::new(vec![]).get_or_default("nope").name, "ms-dark"); }
#[test] fn user_theme_overrides_bundled_by_name() { /* user "ms-dark" with different accent wins */ }
#[test] fn load_user_themes_reports_bad_files() { /* tempdir: good.json, bad.json("{"), notes.txt → 1 theme, 1 error naming bad.json */ }
```
- [ ] **Step 2:** Run `cargo test -p ms-theme`. Expected: FAIL.
- [ ] **Step 3:** Implement. Embed the bundled JSON with `include_str!`.
- [ ] **Step 4:** Run `cargo test -p ms-theme`. Expected: PASS.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(theme): add theme model and bundled dark themes"`

---

### Task 5: App crate bootstrap: dark window, theme applied

**Files:**
- Create: `crates/ms-app/Cargo.toml` (`[[bin]] name = "ms-terminal"`), `crates/ms-app/src/main.rs`, `crates/ms-app/src/theme_apply.rs`, `crates/ms-app/src/metrics.rs`

**Interfaces:**
- Consumes: map §1, §2, §4.4, §10; `ms_theme::ThemeDef`; `ms_config::load_settings`.
- Produces:
  - `pub fn apply_theme(theme: &ThemeDef, settings: &Settings, cx: &mut App)`. It calls `Theme::change(ThemeMode::Dark, None, cx)`, then in a separate `Theme::update`:
    - Sets these colours from `theme.ui`: `background`, `foreground`, `border`, `muted_foreground`, `selection`, `primary` (= accent), and `popover` / `sidebar` (= panel).
    - Sets `caret` from `terminal.cursor`.
    - Sets `mono_font_family` / `mono_font_size` from settings.
    - Then refreshes windows.
  - `pub struct CellMetrics { pub width: Pixels, pub height: Pixels, pub ascent: Pixels }` and `pub fn measure_cell(font_family: &str, font_size: f32, window: &Window) -> CellMetrics`. Width is the advance of `'m'`; height is `(font_size * 1.3).round()`.
  - `pub fn grid_for(bounds: Size<Pixels>, cell: &CellMetrics) -> (u16, u16)`. This is pure: floor division, clamped to ≥ 1.
- Window options:
  - `WindowDecorations::Client` with gpui-kit's `TitleBar` (map §10). Title "ms-terminal".
  - `window_min_size` 480×300.
  - Assets registered (`with_assets(gpui_kit::assets::Assets)`).
  - `QuitMode::LastWindowClosed`.
- Startup order: load settings → `ThemeSet::new(load_user_themes(..).0)` → `apply_theme` → open the window. The first frame is dark.

- [ ] **Step 1: Write failing tests** for the pure function `grid_for` in `metrics.rs`:

```rust
let cell = CellMetrics { width: px(9.0), height: px(18.0), ascent: px(14.0) };
#[test] fn grid_floors() { assert_eq!(grid_for(size(px(905.0), px(370.0)), &cell), (100, 20)); }
#[test] fn grid_never_zero() { assert_eq!(grid_for(size(px(3.0), px(0.0)), &cell), (1, 1)); }
```
- [ ] **Step 2:** Run `cargo test -p ms-app`. Expected: FAIL.
- [ ] **Step 3:** Implement `metrics.rs`, `theme_apply.rs`, and a `main.rs` that opens an empty dark window with a titlebar.
- [ ] **Step 4:** Run `cargo test -p ms-app`. Expected: PASS. Then run `cargo run -p ms-app --release`, which runs the `ms-terminal` binary. Expected: a dark window opens with no light flash. Record it in the report as "TO VERIFY BY AUTHOR" if you can't see the screen. Launch-check with `timeout 5 ./target/release/ms-terminal; echo $?`. Expected exit is 124 with no panic.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(app): bootstrap dark ms-terminal window"`

---

### Task 6: Terminal view and grid element

**Files:**
- Create: `crates/ms-app/src/terminal/mod.rs`, `crates/ms-app/src/terminal/runs.rs`, `crates/ms-app/src/terminal/element.rs`, `crates/ms-app/src/terminal/view.rs`

**Interfaces:**
- Consumes:
  - `ms_term_core::{TerminalHandle, SpawnOptions, GridSize, ScreenSnapshot, CellView, Palette, TermEvent}`
  - `CellMetrics`, `grid_for` (Task 5)
  - map §3.4, §4, §8
- Produces:
  - `pub struct StyleRun { pub col: u16, pub text: String, pub fg: Rgb8, pub bg: Rgb8, pub bold: bool, pub italic: bool, pub underline: bool }`
  - `pub fn row_runs(cells: &[CellView], selection: Rgb8) -> Vec<StyleRun>`. This is pure. It merges consecutive cells with identical style and skips `wide_spacer` cells (a wide char's run still advances 2 columns). `inverse` swaps fg/bg. `selected` sets bg to `selection`.
  - `pub struct TerminalView` (an Entity implementing both Panel traits, `Focusable`, `Render`) with:
    - `pub fn new(cwd: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self`
    - `pub fn handle(&self) -> &TerminalHandle`
    - `pub fn title(&self) -> SharedString` (the OSC title if set, else `"shell"`)
    - `pub fn has_exited(&self) -> bool`
  - Emits `TerminalViewEvent::{TitleChanged, Exited}` (`EventEmitter`).
- Behaviour:
  - **Wakeups:** the wakeup goes through a `smol::channel::bounded(1)` channel plus `cx.spawn` (map §8). Each wakeup drains `poll_events()`.
    - Title: update the title and set the window title when this tab is focused.
    - Bell: ignore it for now.
    - `ClipboardStore`: write to the clipboard.
    - `ChildExit`: set `exited`, emit `Exited`.
    - Then call `cx.notify()`.
  - **Sync deadline:** after each wakeup, if `with_core(|c| c.sync_deadline())` is `Some(t)`, schedule a timer to `t`. When it fires, call `flush_sync_if_due(Instant::now())` and notify. Keep the timer `Task` in a field so a newer one replaces it.
  - **Element:**
    - `prepaint` computes the grid from bounds via `grid_for` and calls `handle.resize(GridSize{..})` only when it changed.
    - `paint`, for each row, paints bg quads for runs whose bg ≠ terminal background, then shapes and paints text runs in the mono font. Bold and italic use font weight and style.
    - Then it paints the cursor (block, `palette.cursor`) when `cursor.visible` and the view is focused, and a hollow block when unfocused.
  - The palette comes from the active `ThemeDef`, held in a global set by Task 10. Until then use `ms-dark`.
  - Spawn options: `cwd` is the given cwd, else the workspace root; `scrollback` from settings.

- [ ] **Step 1: Write failing tests** for `runs.rs`:

```rust
#[test] fn merges_same_style() { /* "ab" same style → 1 run "ab" at col 0 */ }
#[test] fn splits_on_colour_change() { /* "a" red, "b" blue → 2 runs at cols 0 and 1 */ }
#[test] fn wide_char_skips_spacer() { /* "日x" same style → one run with text "日x" (spacer cell not included), col 0, run_end_col == 3 */ }
#[test] fn inverse_swaps_colours() { /* inverse cell → run.fg == cell.bg, run.bg == cell.fg */ }
#[test] fn selected_uses_selection_bg() { /* selected cell → run.bg == selection */ }
#[test] fn empty_row_has_no_runs_beyond_blank() { /* all-blank default row → runs only for non-default bg or text; assert text trimmed is empty */ }
```
  Ruling for the wide-char test: a run's columns are `col..col + Σ(width of each char)`, with width 2 for `wide` cells. Add `pub fn run_end_col(run: &StyleRun) -> u16` using `unicode-width` and test that "日x" from col 0 ends at col 3.
- [ ] **Step 2:** Run `cargo test -p ms-app terminal`. Expected: FAIL.
- [ ] **Step 3:** Implement `runs.rs`, then `element.rs` and `view.rs`, following map §4.1–§4.5 and §8. For now the window shows a single `TerminalView` filling the content area.
- [ ] **Step 4:** Run `cargo test -p ms-app`. Expected: PASS. Run `cargo build -p ms-app --release` and launch-check as in Task 5. Record for the author: the shell prompt renders in colour, and the `ls --color` and `htop` layouts look right.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(app): render terminal grid in a GPUI element"`

---

### Task 7: Input routing: our keymap authoritative, terminal key passthrough, IME

**Files:**
- Create: `crates/ms-app/src/keys.rs`, `crates/ms-app/src/input_router.rs`, `crates/ms-app/src/actions.rs`
- Modify: `crates/ms-app/src/terminal/view.rs`, `crates/ms-app/src/main.rs`

**Interfaces:**
- Consumes:
  - `ms_keymap::{Keymap, Keystroke, CommandRegistry}`
  - `ms_term_core::{encode_key, encode_paste}`
  - map §5, §6.1–§6.3
- Produces:
  - `pub fn to_ms_keystroke(k: &gpui::Keystroke) -> ms_keymap::Keystroke`. This is pure. It maps GPUI key names to ours (`"escape"`, `"enter"`, `"backspace"`, `"tab"`, `"up"`, `"pageup"`, `"f5"`, `"space"`, …); the builder confirms GPUI's names against source. Letters are lowercase. `modifiers.platform` maps to `super_key`.
  - `pub fn context_stack(ctx: &[KeyContext]) -> Vec<&'static str>`. This is pure. It keeps only `Workspace`, `Editor` and `Terminal`, in order.
  - `pub fn overlay_active(ctx: &[KeyContext]) -> bool`. This is pure. It is true if any context is not one of ours and not gpui-kit's root/dock contexts. The builder lists the allowed gpui-kit contexts from source.
  - `actions.rs`: `gpui_kit::actions!` for every builtin `CommandRegistry` id, plus the new commands below. Also `pub fn register_commands(reg: &mut CommandRegistry)`.
  - `pub struct InputRouter`, installed with `cx.intercept_keystrokes` (map §6.3) and held for the app's lifetime.
- New default bindings, added to `crates/ms-keymap/default-keymap.json` with new builtins. These are the builder's call; all remappable.

  | Context | Keys | Command | Title |
  |---|---|---|---|
  | global | `ctrl-shift-t` | `workspace::NewTerminal` | "New Terminal" |
  | global | `ctrl-shift-w` | `workspace::CloseTab` | "Close Tab" |
  | global | `ctrl-shift-d` | `workspace::SplitRight` | "Split Right" |
  | global | `ctrl-shift-alt-d` | `workspace::SplitDown` | "Split Down" |
  | global | `ctrl-tab` / `ctrl-shift-tab` | `workspace::NextTab` / `workspace::PrevTab` | |
  | global | `ctrl-alt-left` / `right` / `up` / `down` | `workspace::FocusPaneLeft` / `Right` / `Up` / `Down` | |
  | global | `ctrl-=` / `ctrl--` / `ctrl-0` | `workspace::FontLarger` / `FontSmaller` / `FontReset` | |
  | global | `ctrl-q` | `workspace::Quit` | "Quit" |
  | (palette only) | — | `theme::Select` | "Select Theme" |
  | (palette only) | — | `terminal::Clear` | "Clear Scrollback" |

  `ctrl-q` is unbound inside `Terminal` (`null`), so it still reaches the program running there.
- Routing algorithm (in the interceptor, for each keystroke):
  1. If `overlay_active`, return and let gpui-kit handle it (palette, dialogs).
  2. `stack = ["Workspace"] + context_stack(..)`. Then `keymap.resolve(to_ms_keystroke(..), &stack)`.
  3. `Some(action)` → `cx.build_action(action, None)`. If that is Ok, `window.dispatch_action(..)` and `cx.stop_propagation()`. If it is Err, push a notification "Unknown command: {action}" and `stop_propagation()`.
  4. `None` and the focused context is `Terminal`: if `encode_key(..)` gives bytes, write them to the focused terminal and `stop_propagation()`. This makes Tab, Ctrl+C, Ctrl+P and Ctrl+F reach the shell, ahead of gpui-kit's Root bindings. If it gives `None` (a printable char with no modifiers), do NOT stop; text arrives through IME (step 5).
  5. `TerminalView` registers an `EntityInputHandler` (map §5.3). `replace_text_in_range` writes the composed text to the PTY. `on_key_down` calls `stop_propagation()` for keys already sent, to avoid double input (map Appendix A.3). Marked/preedit text is shown at the cursor while composing.
- Paste (`terminal::Paste`) uses `encode_paste` with the terminal's mode. Copy (`terminal::Copy`) copies `selection_text()`.

- [ ] **Step 1: Write failing tests** (`keys.rs`, `input_router.rs` pure parts):

```rust
#[test] fn ctrl_shift_p_converts() { /* gpui Keystroke{ctrl, shift, key:"p"} → "ctrl-shift-p".parse() */ }
#[test] fn named_keys_convert() { /* gpui "escape","enter","up","pageup","f5","space" → same names in ours */ }
#[test] fn platform_modifier_is_super() { /* modifiers.platform → super_key */ }
#[test] fn context_stack_keeps_ours_in_order() { /* [Root, Workspace, Dock, Terminal] → ["Workspace","Terminal"] */ }
#[test] fn palette_context_is_overlay() { /* stack containing gpui-kit "Command" context → overlay_active == true */ }
#[test] fn ctrl_p_in_terminal_resolves_to_none() { /* Keymap::defaults().resolve(ctrl-p, ["Workspace","Terminal"]) == None — guards the routing contract */ }
#[test] fn every_default_binding_has_an_action_type() { /* for each action name in Keymap::defaults() bound actions, actions::ALL_NAMES contains it */ }
```
- [ ] **Step 2:** Run `cargo test -p ms-app` and `cargo test -p ms-keymap`. Expected: FAIL.
- [ ] **Step 3:** Implement. Keep `actions::ALL_NAMES: &[&str]` in sync with `actions!`. Update `CommandRegistry::with_builtin_commands` and the default keymap with the table above.
- [ ] **Step 4:** Run `cargo test --workspace`. Expected: PASS. Record for the author:
  - Tab completion works in zsh.
  - Ctrl+C interrupts `sleep 10`.
  - Ctrl+P recalls history.
  - Ctrl+Shift+P does nothing visible yet (the palette comes in Task 9).
  - Dead keys / compose produce one character, not two.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(app): route keystrokes through ms keymap with terminal passthrough"`

---

### Task 8: Workspace: tabs, splits, focus, exit handling, mouse

**Files:**
- Create: `crates/ms-app/src/workspace.rs`, `crates/ms-app/src/workspace_model.rs`
- Modify: `crates/ms-app/src/terminal/view.rs`, `crates/ms-app/src/main.rs`

**Interfaces:**
- Consumes: `TerminalView` (Task 6); actions (Task 7); map §3.2–§3.5.
- Produces:
  - `workspace_model.rs`, pure:
    - `pub enum Dir { Left, Right, Up, Down }`
    - `pub fn neighbour(panes: &[PaneRect], from: usize, dir: Dir) -> Option<usize>`. Picks the nearest pane whose rect lies in `dir` and overlaps on the other axis.
    - `pub struct PaneRect { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }`
    - `pub fn next_index(len: usize, current: usize, forward: bool) -> usize` (wraps around).
  - `pub struct Workspace` (the root view) owns the `DockArea`, the workspace root path and the list of `TerminalView`s. It sets `key_context("Workspace")`, and terminal views set `key_context("Terminal")`. It handles these actions:
    - `NewTerminal`: a new tab in the focused group, cwd = the focused terminal's last OSC 7 cwd, else the root.
    - `CloseTab`
    - `SplitRight` / `SplitDown`: a new terminal in a new group via `add_panel_view` + `move_panel` with `InsertTarget::Split` (map §3.3, INFERRED; confirm first).
    - `NextTab` / `PrevTab`
    - `FocusPane*`, using `neighbour` over the group bounds.
    - `FontLarger` / `FontSmaller` / `FontReset`: ±1 pt, clamped 6–72, back to the settings value; affects all terminals.
    - `Quit`
  - Workspace root: the process's cwd at launch.
- Exit handling (spec decision: tab closes when its shell exits; Ghostty-like, builder's call): on `TerminalViewEvent::Exited`, wait one wakeup cycle so the final output is drained, then close that tab. Focus goes to the neighbouring tab or pane. If it was the last terminal, quit.
- Mouse, in `TerminalView`:
  - **Wheel:**
    - If `mouse_reporting_active`, send `encode_mouse` WheelUp/WheelDown.
    - Else if `wheel_to_keys` gives bytes, send them.
    - Else call `scroll_display(lines)`. 3 lines per notch; pixel deltas use `delta / cell.height`.
  - **Left button:**
    - If mouse reporting is active and Shift is not held, send press, drag and release reports.
    - Otherwise do selection: a single click starts `Simple`, a double click `Word`, a triple click `Line`. Dragging updates the selection.
    - On release, if there is a selection, also write it to the Linux PRIMARY selection.
  - **Middle click:** paste from PRIMARY.
  - **Ctrl+click** on a cell with a hyperlink: open it with `xdg-open` (no shell interpolation; pass it as an argument).

- [ ] **Step 1: Write failing tests** (`workspace_model.rs`):

```rust
let l = PaneRect { x: 0.0, y: 0.0, w: 100.0, h: 100.0 };
let r = PaneRect { x: 100.0, y: 0.0, w: 100.0, h: 100.0 };
let rb = PaneRect { x: 100.0, y: 100.0, w: 100.0, h: 100.0 };
#[test] fn right_neighbour() { assert_eq!(neighbour(&[l, r], 0, Dir::Right), Some(1)); }
#[test] fn no_neighbour_at_edge() { assert_eq!(neighbour(&[l, r], 1, Dir::Right), None); }
#[test] fn down_neighbour_requires_overlap() { assert_eq!(neighbour(&[l, r, rb], 1, Dir::Down), Some(2)); assert_eq!(neighbour(&[l, r, rb], 0, Dir::Down), None); }
#[test] fn next_index_wraps() { assert_eq!(next_index(3, 2, true), 0); assert_eq!(next_index(3, 0, false), 2); }
#[test] fn next_index_single() { assert_eq!(next_index(1, 0, true), 0); }
```
- [ ] **Step 2:** Run `cargo test -p ms-app workspace_model`. Expected: FAIL.
- [ ] **Step 3:** Implement `workspace_model.rs`, then `workspace.rs` and the mouse handling. Before relying on `move_panel` for splits, confirm it in the gpui-kit source. If it doesn't work, report DONE_WITH_CONCERNS with what you found. Do not swap in another layout system.
- [ ] **Step 4:** Run `cargo test --workspace`. Expected: PASS. Record the author checklist:
  - Ctrl+Shift+T, W and D, plus Ctrl+Tab and Ctrl+Alt+arrows, behave as described.
  - `exit` in one of three tabs closes only that tab.
  - Selecting text and pressing Ctrl+Shift+C copies it.
  - Wheel scrollback works, and the wheel inside `htop` and `lazygit` works.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(app): add tabs, splits, pane focus, exit handling and mouse"`

---

### Task 9: Command palette with fuzzy ranking

**Files:**
- Create: `crates/ms-app/src/palette/mod.rs`, `crates/ms-app/src/palette/fuzzy.rs`, `crates/ms-app/src/palette/view.rs`

**Interfaces:**
- Consumes:
  - `CommandRegistry::all()`
  - `Keymap::keystrokes_for(action, stack)`
  - map §7 (`Command` with `.filterable(false)` + `.on_query`, inside `open_dialog`)
- Produces:
  - `pub fn fuzzy_score(query: &str, candidate: &str) -> Option<u32>`. This is pure and case-insensitive. It returns `None` unless every query char appears in order. Higher is better.
    - +10 per matched char
    - +15 bonus when a match is at a word start (after a space, `:`, or at index 0)
    - +5 per consecutive match
    - −1 per skipped candidate char before the first match
    - An empty query scores 0 for everything.
  - `pub fn rank(query: &str, items: &[(String, String)]) -> Vec<usize>`. Items are `(title, id)`. Scores use `max(score(title), score(id))`. Ordered by score desc, then title asc.
  - `pub struct CommandPalette` opens as a dialog (≈560 px wide, 80 px from the top). Rows show the title and, right-aligned, the first keystroke from `keystrokes_for` using the context stack captured when the palette opened. Enter dispatches to the previously focused element; Escape closes.
  - Sub-mode for `theme::Select`: the same palette listing `ThemeSet::names()`. Moving the highlight previews the theme live; Enter keeps it and writes `"theme"` to the settings file (Task 10 handles the write); Escape restores the previous theme.

- [ ] **Step 1: Write failing tests** (`fuzzy.rs`):

```rust
#[test] fn subsequence_required() { assert!(fuzzy_score("tgx", "Toggle Git Panel").is_none()); assert!(fuzzy_score("tgp", "Toggle Git Panel").is_some()); }
#[test] fn word_starts_beat_scattered() { assert!(fuzzy_score("tgp", "Toggle Git Panel") > fuzzy_score("tgp", "settings group")); }
#[test] fn case_insensitive() { assert_eq!(fuzzy_score("OPEN", "open file"), fuzzy_score("open", "Open File")); }
#[test] fn empty_query_matches_all_equally() { assert_eq!(fuzzy_score("", "anything"), Some(0)); }
#[test] fn rank_orders_by_score_then_title() {
    let items = vec![("Split Right".into(), "workspace::SplitRight".into()), ("Search in All Files".into(), "workspace::SearchAllFiles".into()), ("Select Theme".into(), "theme::Select".into())];
    assert_eq!(rank("sr", &items)[0], 0);
    assert_eq!(rank("", &items), vec![1, 2, 0]);
}
#[test] fn id_can_match() { /* query "togglegit" matches via id "workspace::ToggleGitPanel" */ }
```
- [ ] **Step 2:** Run `cargo test -p ms-app fuzzy`. Expected: FAIL.
- [ ] **Step 3:** Implement `fuzzy.rs`, then the palette view, bound to `command_palette::Toggle`.
- [ ] **Step 4:** Run `cargo test --workspace`. Expected: PASS. Record for the author:
  - Ctrl+Shift+P opens the palette from a terminal tab.
  - Typing "spr" ranks Split Right first.
  - Shortcuts are shown.
  - Enter runs the command.
  - Escape closes the palette, and focus returns to the terminal.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(app): add fuzzy command palette and theme picker"`

---

### Task 10: Live config: settings, keymap and themes hot reload

**Files:**
- Create: `crates/ms-app/src/app_state.rs`; Modify: `crates/ms-app/src/main.rs`, `crates/ms-app/src/input_router.rs`, `crates/ms-app/src/palette/view.rs`

**Interfaces:**
- Consumes:
  - `ms_config::{config_dir, load_settings, read_config_file, ConfigWatcher, ConfigChange, LastGood}`
  - `ms_keymap::Keymap::with_user_overrides`
  - `ms_theme::{ThemeSet, load_user_themes}`
  - `apply_theme`
- Produces:
  - `pub struct AppState { pub settings: LastGood<Settings>, pub keymap: LastGood<Keymap>, pub themes: ThemeSet, pub registry: CommandRegistry }`. It is stored as a GPUI `Global` and read by the router, the palette and the terminals.
  - `pub fn write_setting_theme(dir: &Path, name: &str) -> Result<(), ConfigError>`. It updates only the `"theme"` key, keeps the other keys, creates the file if it's missing, and writes atomically (temp file + rename). Pure enough to test with a tempdir.
- Behaviour:
  - Startup loads everything. Errors go to `LastGood` and then show as a gpui-kit notification once the window is open.
  - `ConfigWatcher` events go over a smol channel to `cx.spawn` on the main thread:
    - **Settings:** reload, re-apply the theme and font, and resize all terminals.
    - **Keymap:** reload, then warn with a notification listing `unknown_actions`.
    - **Themes:** reload the theme set and re-apply the current theme.
  - If the config dir has no `themes/` folder at startup, also watch the dir for it appearing. Plan 1 follow-up: respawn the watcher when it appears.
  - Every failure shows one notification: "settings.json: <error> — keeping previous settings". The same applies to keymap and themes.
  - `workspace::OpenSettings` / `workspace::OpenKeymap`: create the file if it's missing (`{}` / `[]`) and show a notification with its path. Opening it in the built-in editor comes in Plan 3.

- [ ] **Step 1: Write failing tests** (`app_state.rs`):

```rust
#[test] fn write_theme_preserves_other_keys() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("settings.json"), r#"{"terminal_font_size":16}"#).unwrap();
    write_setting_theme(d.path(), "ms-midnight").unwrap();
    let s = ms_config::load_settings(d.path()).unwrap();
    assert_eq!((s.theme.as_str(), s.terminal_font_size), ("ms-midnight", 16.0));
}
#[test] fn write_theme_creates_file() { /* empty tempdir → file created, theme set */ }
#[test] fn write_theme_refuses_to_clobber_invalid_json() { /* settings.json = "{" → Err, file unchanged */ }
```
- [ ] **Step 2:** Run `cargo test -p ms-app app_state`. Expected: FAIL.
- [ ] **Step 3:** Implement. Switch the router, palette and terminals over to reading `AppState`.
- [ ] **Step 4:** Run `cargo test --workspace`. Expected: PASS. Record for the author:
  - Editing `~/.config/ms-terminal/keymap.json` to rebind the palette to `ctrl-shift-k` takes effect without a restart.
  - Saving broken JSON shows a notification and the old bindings keep working.
  - Switching themes via the palette persists across restart.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(app): hot-reload settings, keymap and themes"`

---

### Task 11: Author acceptance pass and spike removal

**Files:**
- Create: `docs/superpowers/acceptance/2026-11-27-plan-2-checklist.md`
- Delete: `spikes/` (the whole directory, once the author confirms Plan 2 supersedes it)

- [ ] **Step 1:** Write the checklist file from every "Record for the author" item in Tasks 5–10, plus the spec §7.6.3 terminal floor and performance bar:
  - Acceptance TUIs: Claude Code, Codex, OpenCode, htop, lazygit.
  - `time cat` of a 50 MB file vs Ghostty: `yes "lorem ipsum dolor sit amet" | head -c 50000000 > /tmp/big50.txt`.
  - Typing latency feel vs Ghostty.
  - Truecolor: `printf '\x1b[38;2;255;100;0mTRUECOLOR\x1b[0m\n'`.
  - Emoji / CJK: `echo '🚀 日本語'`.
  - OSC 8 link: `printf '\e]8;;https://example.com\e\\link\e]8;;\e\\\n'`.
  - No light-coloured surface anywhere.

  Each line is a checkbox with the exact command to run and the expected result.
- [ ] **Step 2:** Build the release binary: `cargo build --release -p ms-app`. Expected: success. Then `cargo test --workspace && cargo clippy --workspace -- -D warnings && cargo fmt --all --check`. Expected: all clean.
- [ ] **Step 3: STOP.** Ask the author to run `./target/release/ms-terminal` through the checklist. Fix-forward any failures as normal review findings. Delete `spikes/` only after the author confirms.
- [ ] **Step 4: Commit** `git add -A && git commit -m "chore: add plan 2 acceptance checklist and remove spike"`

---

## Deferred to later plans (from Plan 1 follow-ups)

- Terminal scrollback search (spec §7.6.3) moves to Plan 3, alongside find-in-file and project search, which share the search UI.
- Error-type convention across crates: unchanged in Plan 2. `ConfigError` is used for config and theme errors. Revisit if Plan 3 needs structured errors.
- `snapshot()` performance (dirty rows): only if Task 11's `cat` benchmark is noticeably slower than Ghostty.
- File explorer and git panel: the commands exist in the palette but do nothing until Plan 4. Their shortcuts are already reserved in the keymap.
