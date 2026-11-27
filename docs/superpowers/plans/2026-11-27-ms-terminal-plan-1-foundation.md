# ms-terminal Plan 1 — Foundation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Prove the GPUI/gpui-kit foundation with a throwaway spike (go/no-go gate), then build the UI-independent core crates every later plan depends on: keymap + command registry, config with hot reload, and the terminal core (emulation, input encoding, PTY).

**Architecture:** Cargo workspace with small, UI-free library crates under `crates/`, each unit-tested in isolation. The UI shell (Plan 2) will consume them. The spike lives outside the workspace in `spikes/` and is never imported.

**Tech Stack:** Rust 1.98 (stable), gpui-kit 0.11 (spike only), alacritty_terminal 0.26 (+ its re-exported `vte`), serde/serde_json, notify 9, libc, tempfile (dev).

**Spec:** `docs/superpowers/specs/2026-11-27-ms-terminal-design.md`

### Roadmap (later plans, written after this one ships)

- Plan 2 — App shell: GPUI window, terminal element, tabs/splits, command palette, keymap dispatch, themes.
- Plan 3 — Editor: editor tabs, find/replace, open-file picker, project search, disk-change reload.
- Plan 4 — Sidebar: file explorer, git panel.
- Plan 5 — AI usage tab: Claude Code, Codex, OpenCode providers.

## Global Constraints

- Linux only (Wayland + Vulkan required; X11 best-effort). No macOS/Windows code paths.
- Rust stable 1.98; edition 2024 for all crates.
- Pinned majors: `gpui-kit = "0.11"`, `alacritty_terminal = "0.26"`, `notify = "9"`.
- No network access in any default code path.
- Every shortcut must be remappable; no hard-coded key handling outside the keymap.
- Default shortcuts: Ctrl+Shift+P command palette, Ctrl+F search in file, Ctrl+Shift+F search all files, Ctrl+P open file, Ctrl+Shift+E explorer, Ctrl+Shift+G git panel.
- In terminal context, Ctrl+P and Ctrl+F pass through to the program in the terminal.
- No Vim/modal behaviour anywhere.
- Commits: Conventional Commits, no AI attribution / Co-Authored-By lines.
- Strict TDD for all library logic: failing test first.
- Config directory: `$XDG_CONFIG_HOME/ms-terminal`, falling back to `$HOME/.config/ms-terminal`.

## Review Focus

1. **Broken user keymap or settings file** (invalid JSON, unknown action, bad keystroke string): app keeps the last good config, reports a readable error, never panics. → Tasks 3, 4, 5.
2. **Multibyte UTF-8 / wide characters split across PTY read chunks** (emoji, CJK from agent output): rendered as the right glyphs with correct wide-cell spacing. → Task 7.
3. **OSC 7 split across chunks or with percent-encoded paths** (`/home/me/My%20Project`): cwd decoded correctly. → Task 8.
4. **Resize to zero or tiny sizes** (window minimized, split dragged closed): clamped to 1×1, no panic. → Task 7, Task 10.
5. **Shell exits** (`exit`, crash): a `ChildExit` event is delivered, reader thread ends, no hang or panic. → Task 10.

---

### Task 1: Foundation spike (THROWAWAY, go/no-go gate)

No TDD; this code is deleted or left in `spikes/` and never imported.

**Files:**
- Create: `spikes/gpui-shell/Cargo.toml`, `spikes/gpui-shell/src/main.rs` (standalone, not a workspace member)

- [ ] **Step 1:** `cargo new spikes/gpui-shell`; add `gpui-kit = { version = "0.11", features = ["tree-sitter", "tree-sitter-rust"] }` (adjust feature names to what gpui-kit 0.11 actually exposes; check its `example-editor` and `example-dock`) and `alacritty_terminal = "0.26"`.
- [ ] **Step 2:** Open one window with gpui-kit's dock layout: a tab bar, two tabs, and a horizontal split.
- [ ] **Step 3:** Tab 1: gpui-kit code editor loading a large Rust file (≥10k lines) with tree-sitter highlighting.
- [ ] **Step 4:** Tab 2: a minimal custom GPUI element that renders an `alacritty_terminal::Term` grid (monospace text, fg/bg colours, cursor) fed by a PTY running `$SHELL`, with keyboard input forwarded (printable chars, Enter, Backspace, Ctrl+C are enough).
- [ ] **Step 5:** Build in release: `cargo build --release --manifest-path spikes/gpui-shell/Cargo.toml`. Expected: binary builds and launches on the author's Hyprland session.
- [ ] **Step 6:** Record findings in `spikes/gpui-shell/FINDINGS.md`:
  - Does gpui-kit's editor support multi-cursor? Find/replace? Soft wrap? (yes/no + how)
  - Terminal: `time cat` a 50 MB text file in the spike vs Ghostty; typing feel in `claude` running inside the spike.
  - Any GPUI snapshot/version blocker hit.
  - Verdict: GO (gpui-kit) / FALLBACK (raw GPUI from a Zed git revision) with reasons.
- [ ] **Step 7: STOP.** Present FINDINGS.md to the author and ask them to run the spike and confirm the verdict. Do not start Task 2 without their confirmation. A FALLBACK verdict changes Plan 2, not Tasks 2–10.

---

### Task 2: Workspace scaffold + `Keystroke` parsing

**Files:**
- Create: `Cargo.toml` (workspace, `members = ["crates/*"]`, `exclude = ["spikes"]`, `resolver = "3"`), `.gitignore` (`target/`), `rust-toolchain.toml` (`channel = "1.98"`)
- Create: `crates/ms-keymap/Cargo.toml`, `crates/ms-keymap/src/lib.rs`, `crates/ms-keymap/src/keystroke.rs`

**Interfaces:**
- Produces:
  - `pub struct Keystroke { pub ctrl: bool, pub shift: bool, pub alt: bool, pub super_key: bool, pub key: String }` (derive `Clone, Debug, PartialEq, Eq, Hash`); `key` is lowercase (`"p"`, `"enter"`, `"up"`, `"f5"`, `"-"`).
  - `impl FromStr for Keystroke { type Err = KeystrokeParseError; }` parsing Zed format `"ctrl-shift-p"`.
  - `impl Display for Keystroke` producing canonical order `ctrl-alt-shift-super-<key>`.
  - `pub struct KeystrokeParseError(pub String)` implementing `std::error::Error`.

- [ ] **Step 1:** `git init`; create workspace files; `git add docs .gitignore Cargo.toml rust-toolchain.toml`.
- [ ] **Step 2: Write failing tests** in `keystroke.rs`:

```rust
#[test] fn parses_modifiers_and_key() {
    let k: Keystroke = "ctrl-shift-p".parse().unwrap();
    assert!(k.ctrl && k.shift && !k.alt && !k.super_key);
    assert_eq!(k.key, "p");
}
#[test] fn modifier_order_is_irrelevant_and_case_insensitive() {
    assert_eq!("Shift-Ctrl-P".parse::<Keystroke>().unwrap(), "ctrl-shift-p".parse().unwrap());
}
#[test] fn minus_key() { assert_eq!("ctrl--".parse::<Keystroke>().unwrap().key, "-"); }
#[test] fn rejects_unknown_modifier() { assert!("hyper-p".parse::<Keystroke>().is_err()); }
#[test] fn rejects_empty_and_modifier_only() {
    assert!("".parse::<Keystroke>().is_err());
    assert!("ctrl-".parse::<Keystroke>().is_err());
}
#[test] fn display_is_canonical() {
    assert_eq!("shift-ctrl-p".parse::<Keystroke>().unwrap().to_string(), "ctrl-shift-p");
}
```

- [ ] **Step 3:** Run `cargo test -p ms-keymap`. Expected: FAIL (type not defined).
- [ ] **Step 4:** Implement `Keystroke` parsing. A trailing `"--"` means the key is `-`. Otherwise split on `-`: every segment except the last must be `ctrl|shift|alt|super`.
- [ ] **Step 5:** Run `cargo test -p ms-keymap`. Expected: PASS.
- [ ] **Step 6: Commit** `git add -A && git commit -m "feat(keymap): add workspace and keystroke parsing"`

---

### Task 3: Keymap loading, layering and context resolution

**Files:**
- Create: `crates/ms-keymap/src/keymap.rs`, `crates/ms-keymap/default-keymap.json`

**Interfaces:**
- Consumes: `Keystroke` (Task 2).
- Produces:
  - `pub struct Keymap` with `pub fn defaults() -> Keymap` (parses `include_str!("../default-keymap.json")`), `pub fn with_user_overrides(defaults: &Keymap, user_json: &str) -> Result<Keymap, KeymapError>`, `pub fn resolve(&self, keystroke: &Keystroke, context_stack: &[&str]) -> Option<&str>`.
  - `pub enum KeymapError { Json(String), Keystroke { context: Option<String>, key: String, reason: String } }` implementing `Display` + `Error`.
- File format (Zed-style), array of blocks: `[{ "context": "Terminal", "bindings": { "ctrl-p": null, "ctrl-shift-c": "terminal::Copy" } }]`. `context` is optional; absent means global. A `null` value unbinds.

Resolution rules:
- `context_stack` is ordered outer → inner, for example `["Workspace", "Terminal"]`.
- Search runs from the innermost context to the outermost, then the global blocks.
- Within one context, user blocks are checked before default blocks, and later blocks before earlier ones.
- The first match wins. A `null` match returns `None` and stops the search, which means "pass through to the focused element".

- [ ] **Step 1: Write `default-keymap.json`** with exactly:
  - Global: `ctrl-shift-p` → `command_palette::Toggle`, `ctrl-shift-f` → `workspace::SearchAllFiles`, `ctrl-p` → `file_finder::Toggle`, `ctrl-shift-e` → `workspace::ToggleExplorer`, `ctrl-shift-g` → `workspace::ToggleGitPanel`.
  - `Editor`: `ctrl-f` → `editor::Find`.
  - `Terminal`: `ctrl-p` → `null`, `ctrl-shift-c` → `terminal::Copy`, `ctrl-shift-v` → `terminal::Paste`.
- [ ] **Step 2: Write failing tests:**

```rust
fn ks(s: &str) -> Keystroke { s.parse().unwrap() }
#[test] fn global_binding_resolves_everywhere() {
    let km = Keymap::defaults();
    assert_eq!(km.resolve(&ks("ctrl-shift-p"), &["Workspace", "Terminal"]), Some("command_palette::Toggle"));
    assert_eq!(km.resolve(&ks("ctrl-shift-p"), &["Workspace", "Editor"]), Some("command_palette::Toggle"));
}
#[test] fn ctrl_p_opens_file_in_editor_but_passes_through_in_terminal() {
    let km = Keymap::defaults();
    assert_eq!(km.resolve(&ks("ctrl-p"), &["Workspace", "Editor"]), Some("file_finder::Toggle"));
    assert_eq!(km.resolve(&ks("ctrl-p"), &["Workspace", "Terminal"]), None);
}
#[test] fn ctrl_f_is_find_in_editor_and_unbound_in_terminal() {
    let km = Keymap::defaults();
    assert_eq!(km.resolve(&ks("ctrl-f"), &["Workspace", "Editor"]), Some("editor::Find"));
    assert_eq!(km.resolve(&ks("ctrl-f"), &["Workspace", "Terminal"]), None);
}
#[test] fn user_override_beats_default_in_same_context() {
    let km = Keymap::with_user_overrides(&Keymap::defaults(),
        r#"[{"bindings":{"ctrl-shift-p":"workspace::ToggleExplorer"}}]"#).unwrap();
    assert_eq!(km.resolve(&ks("ctrl-shift-p"), &["Workspace"]), Some("workspace::ToggleExplorer"));
}
#[test] fn user_can_unbind_with_null() {
    let km = Keymap::with_user_overrides(&Keymap::defaults(), r#"[{"bindings":{"ctrl-p":null}}]"#).unwrap();
    assert_eq!(km.resolve(&ks("ctrl-p"), &["Workspace", "Editor"]), None);
}
#[test] fn invalid_json_is_error_not_panic() {
    assert!(matches!(Keymap::with_user_overrides(&Keymap::defaults(), "[{"), Err(KeymapError::Json(_))));
}
#[test] fn bad_keystroke_is_reported_with_context() {
    let err = Keymap::with_user_overrides(&Keymap::defaults(),
        r#"[{"context":"Editor","bindings":{"hyper-x":"editor::Find"}}]"#).unwrap_err();
    assert!(matches!(err, KeymapError::Keystroke { ref key, .. } if key == "hyper-x"));
}
#[test] fn empty_user_file_equals_defaults() {
    let km = Keymap::with_user_overrides(&Keymap::defaults(), "[]").unwrap();
    assert_eq!(km.resolve(&ks("ctrl-p"), &["Workspace", "Editor"]), Some("file_finder::Toggle"));
}
```

- [ ] **Step 3:** Run `cargo test -p ms-keymap keymap`. Expected: FAIL.
- [ ] **Step 4:** Implement `Keymap`. Store blocks as `Vec<Block { context: Option<String>, layer: Layer::{Default,User}, bindings: Vec<(Keystroke, Option<String>)> }>`. Deserialize `bindings` with `serde_json::Map` to preserve order.
- [ ] **Step 5:** Run `cargo test -p ms-keymap`. Expected: PASS.
- [ ] **Step 6: Commit** `git add -A && git commit -m "feat(keymap): add layered context-aware keymap with defaults"`.

---

### Task 4: Command registry, keymap validation, reverse lookup

**Files:**
- Create: `crates/ms-keymap/src/commands.rs`

**Interfaces:**
- Consumes: `Keymap`, `Keystroke` (Tasks 2–3).
- Produces:
  - `pub struct CommandInfo { pub id: &'static str, pub title: &'static str }`
  - `pub struct CommandRegistry` with `pub fn new() -> Self`, `pub fn register(&mut self, id: &'static str, title: &'static str)`, `pub fn get(&self, id: &str) -> Option<&CommandInfo>`, `pub fn all(&self) -> impl Iterator<Item = &CommandInfo>` (registration order), `pub fn with_builtin_commands() -> Self`.
  - `impl Keymap { pub fn unknown_actions(&self, registry: &CommandRegistry) -> Vec<String>; pub fn keystrokes_for(&self, action: &str, context_stack: &[&str]) -> Vec<Keystroke>; }`. `keystrokes_for` returns only keystrokes whose `resolve` in that stack really yields `action`, so it respects unbinding and shadowing.
- Builtins (`id` → `title`): `command_palette::Toggle` "Command Palette", `workspace::SearchAllFiles` "Search in All Files", `file_finder::Toggle` "Open File", `workspace::ToggleExplorer` "Toggle File Explorer", `workspace::ToggleGitPanel` "Toggle Git Panel", `editor::Find` "Find in File", `terminal::Copy` "Copy", `terminal::Paste` "Paste", `workspace::OpenKeymap` "Open Keymap File", `workspace::OpenSettings` "Open Settings File".

- [ ] **Step 1: Write failing tests:**

```rust
#[test] fn defaults_reference_only_builtin_commands() {
    assert!(Keymap::defaults().unknown_actions(&CommandRegistry::with_builtin_commands()).is_empty());
}
#[test] fn unknown_user_action_is_reported() {
    let km = Keymap::with_user_overrides(&Keymap::defaults(), r#"[{"bindings":{"ctrl-k":"nope::Nothing"}}]"#).unwrap();
    assert_eq!(km.unknown_actions(&CommandRegistry::with_builtin_commands()), vec!["nope::Nothing".to_string()]);
}
#[test] fn reverse_lookup_respects_context() {
    let km = Keymap::defaults();
    let ctrl_p: Keystroke = "ctrl-p".parse().unwrap();
    assert!(km.keystrokes_for("file_finder::Toggle", &["Workspace", "Editor"]).contains(&ctrl_p));
    assert!(!km.keystrokes_for("file_finder::Toggle", &["Workspace", "Terminal"]).contains(&ctrl_p));
}
#[test] fn registry_keeps_order_and_dedupes() {
    let mut r = CommandRegistry::new();
    r.register("a::A", "A"); r.register("b::B", "B"); r.register("a::A", "A2");
    let ids: Vec<_> = r.all().map(|c| c.id).collect();
    assert_eq!(ids, ["a::A", "b::B"]);
    assert_eq!(r.get("a::A").unwrap().title, "A2");
}
```

- [ ] **Step 2:** Run `cargo test -p ms-keymap commands`. Expected: FAIL.
- [ ] **Step 3:** Implement `commands.rs` and the two `Keymap` methods.
- [ ] **Step 4:** Run `cargo test -p ms-keymap`. Expected: PASS.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(keymap): add command registry and keymap validation"`

---

### Task 5: Config paths and settings loading

**Files:**
- Create: `crates/ms-config/Cargo.toml`, `crates/ms-config/src/lib.rs`, `crates/ms-config/src/paths.rs`, `crates/ms-config/src/settings.rs`

**Interfaces:**
- Produces:
  - `pub fn config_dir_from(xdg_config_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf>` (pure, for tests) and `pub fn config_dir() -> Option<PathBuf>` (reads env). An empty `XDG_CONFIG_HOME` counts as unset.
  - `pub const SETTINGS_FILE: &str = "settings.json"; pub const KEYMAP_FILE: &str = "keymap.json"; pub const THEMES_DIR: &str = "themes";`
  - `#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)] #[serde(default)] pub struct Settings { pub theme: String, pub buffer_font_family: String, pub buffer_font_size: f32, pub terminal_font_family: String, pub terminal_font_size: f32, pub scrollback_lines: usize, pub usage: UsageSettings }`
  - `#[serde(default)] pub struct UsageSettings { pub claude_limits_opt_in: bool }`
  - `impl Default for Settings`: `theme: "ms-dark"`, `buffer_font_family: "monospace"`, `buffer_font_size: 14.0`, `terminal_font_family: "monospace"`, `terminal_font_size: 14.0`, `scrollback_lines: 10_000`, `usage.claude_limits_opt_in: false`.
  - `pub fn parse_settings(json: &str) -> Result<Settings, ConfigError>`; `pub enum ConfigError { Json(String), Invalid(String) }`.
  - Validation: font sizes must be within `6.0..=72.0` and `scrollback_lines <= 1_000_000`, otherwise `ConfigError::Invalid`.

- [ ] **Step 1: Write failing tests:**

```rust
#[test] fn xdg_wins_then_home_fallback() {
    assert_eq!(config_dir_from(Some("/x".as_ref()), Some("/h".as_ref())), Some("/x/ms-terminal".into()));
    assert_eq!(config_dir_from(Some("".as_ref()), Some("/h".as_ref())), Some("/h/.config/ms-terminal".into()));
    assert_eq!(config_dir_from(None, None), None);
}
#[test] fn partial_settings_merge_with_defaults() {
    let s = parse_settings(r#"{"theme":"ms-light"}"#).unwrap();
    assert_eq!(s.theme, "ms-light");
    assert_eq!(s.terminal_font_size, 14.0);
    assert!(!s.usage.claude_limits_opt_in);
}
#[test] fn unknown_fields_are_ignored() { assert!(parse_settings(r#"{"future_option":1}"#).is_ok()); }
#[test] fn invalid_json_is_error() { assert!(matches!(parse_settings("{"), Err(ConfigError::Json(_)))); }
#[test] fn out_of_range_font_size_is_invalid() {
    assert!(matches!(parse_settings(r#"{"terminal_font_size":0}"#), Err(ConfigError::Invalid(_))));
}
#[test] fn empty_file_is_defaults() { assert_eq!(parse_settings("").unwrap(), Settings::default()); }
```

- [ ] **Step 2:** Run `cargo test -p ms-config`. Expected: FAIL.
- [ ] **Step 3:** Implement. Treat whitespace-only input as `{}`.
- [ ] **Step 4:** Run `cargo test -p ms-config`. Expected: PASS.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(config): add config paths and settings parsing"`

---

### Task 6: Config hot-reload watcher

**Files:**
- Create: `crates/ms-config/src/watcher.rs`
- Test: `crates/ms-config/tests/watcher.rs` (uses `tempfile`)

**Interfaces:**
- Produces:
  - `pub enum ConfigChange { Settings, Keymap, Themes }`
  - `pub struct ConfigWatcher` (keeps the `notify` watcher alive; dropping it stops watching) with `pub fn spawn(dir: &Path, on_change: impl Fn(ConfigChange) + Send + 'static) -> Result<ConfigWatcher, ConfigError>`.
  - Watches `dir` non-recursively plus `dir/themes` if it exists. Events are debounced for 150 ms per `ConfigChange` kind, because editors write files in several steps. If `dir` doesn't exist, it is created.

- [ ] **Step 1: Write failing tests:**

```rust
#[test] fn writing_settings_emits_one_settings_change() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let _w = ConfigWatcher::spawn(dir.path(), move |c| tx.send(c).unwrap()).unwrap();
    std::fs::write(dir.path().join("settings.json"), "{}").unwrap();
    std::fs::write(dir.path().join("settings.json"), r#"{"theme":"x"}"#).unwrap();
    assert!(matches!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), ConfigChange::Settings));
    assert!(rx.recv_timeout(Duration::from_millis(500)).is_err(), "debounced into one event");
}
#[test] fn writing_keymap_emits_keymap_change() { /* same shape, keymap.json → ConfigChange::Keymap */ }
#[test] fn unrelated_file_emits_nothing() { /* write notes.txt → recv_timeout(1s) is Err */ }
#[test] fn missing_dir_is_created() { /* spawn on tempdir/"nested" → dir exists afterwards */ }
```

- [ ] **Step 2:** Run `cargo test -p ms-config --test watcher`. Expected: FAIL.
- [ ] **Step 3:** Implement with `notify::recommended_watcher` plus a debounce thread (`mpsc` channel with a per-kind last-seen `Instant`).
- [ ] **Step 4:** Run `cargo test -p ms-config`. Expected: PASS, and stable over 5 runs: `for i in 1 2 3 4 5; do cargo test -p ms-config --test watcher || break; done`.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(config): add debounced config hot-reload watcher"`

---

### Task 7: Terminal core — emulation and snapshots

**Files:**
- Create: `crates/ms-term-core/Cargo.toml`, `crates/ms-term-core/src/lib.rs`, `crates/ms-term-core/src/core.rs`, `crates/ms-term-core/src/snapshot.rs`, `crates/ms-term-core/src/palette.rs`

**Interfaces:**
- Consumes: `alacritty_terminal::{Term, term::Config, grid::Dimensions, event::{EventListener, Event}, vte::ansi::Processor}`.
- Produces:
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct Rgb8 { pub r: u8, pub g: u8, pub b: u8 }`
  - `pub struct Palette { pub ansi: [Rgb8; 16], pub foreground: Rgb8, pub background: Rgb8, pub cursor: Rgb8 }` with `pub fn default_dark() -> Palette` and `pub fn resolve_indexed(&self, index: u8) -> Rgb8`. Indices 0–15 come from `ansi`. 16–231 form the 6×6×6 cube with levels `[0, 95, 135, 175, 215, 255]`. 232–255 are grays with value `8 + 10 * (i - 232)`.
  - `pub enum TermEvent { Title(String), ResetTitle, Bell, ClipboardStore(String), PtyWrite(String), Cwd(PathBuf), ChildExit(Option<i32>), Wakeup }`. `Cwd` comes from Task 8 and `ChildExit` from Task 10. OSC 52 clipboard *load* requests are ignored (security).
  - `pub struct TerminalCore` with:
    - `pub fn new(cols: u16, rows: u16, scrollback: usize) -> Self`
    - `pub fn feed(&mut self, bytes: &[u8])`
    - `pub fn resize(&mut self, cols: u16, rows: u16)` (clamps both to ≥ 1)
    - `pub fn take_events(&mut self) -> Vec<TermEvent>`
    - `pub fn mode(&self) -> alacritty_terminal::term::TermMode`
    - `pub fn snapshot(&self, palette: &Palette) -> ScreenSnapshot`
    - `pub fn scroll_display(&mut self, delta_lines: i32)`
  - `pub struct ScreenSnapshot { pub cols: u16, pub rows: u16, pub cells: Vec<Vec<CellView>>, pub cursor: CursorView, pub display_offset: usize }`, with `pub fn row_text(&self, row: usize) -> String` (skips wide-char spacers, trims trailing spaces).
  - `pub struct CellView { pub ch: char, pub fg: Rgb8, pub bg: Rgb8, pub bold: bool, pub italic: bool, pub underline: bool, pub inverse: bool, pub wide: bool, pub wide_spacer: bool, pub hyperlink: Option<String> }`
  - `pub struct CursorView { pub row: u16, pub col: u16, pub visible: bool }`
- Colour resolution: a cell's `Color::Spec` maps directly. `Color::Indexed(i)` uses `term.colors()[i]` if the program set it (OSC 4), otherwise `palette.resolve_indexed(i)`. `Color::Named` uses the palette (foreground/background/cursor/ansi).
- Define a private `GridSize { cols, rows }` implementing `Dimensions`.

- [ ] **Step 1: Write failing tests:**

```rust
fn core() -> TerminalCore { TerminalCore::new(20, 5, 100) }
#[test] fn plain_text_appears() { let mut t = core(); t.feed(b"hello"); assert_eq!(t.snapshot(&Palette::default_dark()).row_text(0), "hello"); }
#[test] fn crlf_moves_to_next_row() { let mut t = core(); t.feed(b"a\r\nb"); let s = t.snapshot(&Palette::default_dark()); assert_eq!((s.row_text(0).as_str(), s.row_text(1).as_str()), ("a", "b")); }
#[test] fn truecolor_foreground() {
    let mut t = core(); t.feed(b"\x1b[38;2;10;20;30mX");
    assert_eq!(t.snapshot(&Palette::default_dark()).cells[0][0].fg, Rgb8 { r: 10, g: 20, b: 30 });
}
#[test] fn indexed_256_colour_uses_cube() {
    let mut t = core(); t.feed(b"\x1b[38;5;196mX");
    assert_eq!(t.snapshot(&Palette::default_dark()).cells[0][0].fg, Rgb8 { r: 255, g: 0, b: 0 });
}
#[test] fn utf8_split_across_feeds() {
    let mut t = core(); let bytes = "héllo🚀".as_bytes();
    for b in bytes { t.feed(std::slice::from_ref(b)); }
    assert_eq!(t.snapshot(&Palette::default_dark()).row_text(0), "héllo🚀");
}
#[test] fn wide_char_marks_spacer() {
    let mut t = core(); t.feed("日".as_bytes());
    let s = t.snapshot(&Palette::default_dark());
    assert!(s.cells[0][0].wide && s.cells[0][1].wide_spacer);
}
#[test] fn cursor_position_tracks_output() { let mut t = core(); t.feed(b"abc"); let c = t.snapshot(&Palette::default_dark()).cursor; assert_eq!((c.row, c.col), (0, 3)); }
#[test] fn title_event() { let mut t = core(); t.feed(b"\x1b]0;my title\x07"); assert!(t.take_events().iter().any(|e| matches!(e, TermEvent::Title(s) if s == "my title"))); }
#[test] fn device_status_report_produces_pty_write() { let mut t = core(); t.feed(b"\x1b[6n"); assert!(t.take_events().iter().any(|e| matches!(e, TermEvent::PtyWrite(s) if s == "\x1b[1;1R"))); }
#[test] fn osc8_hyperlink_on_cell() {
    let mut t = core(); t.feed(b"\x1b]8;;https://example.com\x1b\\L\x1b]8;;\x1b\\");
    assert_eq!(t.snapshot(&Palette::default_dark()).cells[0][0].hyperlink.as_deref(), Some("https://example.com"));
}
#[test] fn resize_to_zero_is_clamped() { let mut t = core(); t.resize(0, 0); let s = t.snapshot(&Palette::default_dark()); assert_eq!((s.cols, s.rows), (1, 1)); }
#[test] fn scrollback_is_reachable() {
    let mut t = core(); for i in 0..20 { t.feed(format!("line{i}\r\n").as_bytes()); }
    t.scroll_display(5); assert!(t.snapshot(&Palette::default_dark()).display_offset > 0);
}
```

- [ ] **Step 2:** Run `cargo test -p ms-term-core`. Expected: FAIL.
- [ ] **Step 3:** Implement. The `EventListener` proxy pushes into an `Arc<Mutex<Vec<TermEvent>>>` that `take_events` drains. Map alacritty's `Event::Title`/`ResetTitle`/`Bell`/`ClipboardStore`/`PtyWrite`/`Wakeup`. The `Processor` lives in `TerminalCore` so partial sequences survive across `feed` calls.
- [ ] **Step 4:** Run `cargo test -p ms-term-core`. Expected: PASS.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(term-core): add terminal emulation core with colour snapshots"`

---

### Task 8: OSC 7 working-directory scanner

**Files:**
- Create: `crates/ms-term-core/src/osc7.rs`
- Modify: `crates/ms-term-core/src/core.rs`: `feed` runs bytes through the scanner and pushes `TermEvent::Cwd`.

**Interfaces:**
- Produces: `pub struct Osc7Scanner` with `pub fn new() -> Self` and `pub fn scan(&mut self, bytes: &[u8]) -> Vec<PathBuf>`. The scanner is stateful across calls. It recognises `ESC ] 7 ; file://<host>/<path>` terminated by BEL or `ESC \`, percent-decodes the path, ignores the host, and drops payloads over 4096 bytes. It only observes the bytes; the emulator still receives every one of them.

- [ ] **Step 1: Write failing tests:**

```rust
#[test] fn bel_terminated() { assert_eq!(Osc7Scanner::new().scan(b"\x1b]7;file://box/home/me\x07"), vec![PathBuf::from("/home/me")]); }
#[test] fn st_terminated() { assert_eq!(Osc7Scanner::new().scan(b"\x1b]7;file:///tmp\x1b\\"), vec![PathBuf::from("/tmp")]); }
#[test] fn percent_decoded() { assert_eq!(Osc7Scanner::new().scan(b"\x1b]7;file://h/home/me/My%20Project\x07"), vec![PathBuf::from("/home/me/My Project")]); }
#[test] fn split_across_chunks() {
    let mut s = Osc7Scanner::new();
    assert!(s.scan(b"out\x1b]7;fi").is_empty());
    assert_eq!(s.scan(b"le://h/srv\x07more"), vec![PathBuf::from("/srv")]);
}
#[test] fn other_osc_ignored() { assert!(Osc7Scanner::new().scan(b"\x1b]0;title\x07").is_empty()); }
#[test] fn oversized_payload_dropped() {
    let mut v = b"\x1b]7;file://h/".to_vec(); v.extend(std::iter::repeat(b'a').take(5000)); v.push(7);
    assert!(Osc7Scanner::new().scan(&v).is_empty());
}
#[test] fn core_emits_cwd_event() {
    let mut t = TerminalCore::new(20, 5, 100); t.feed(b"\x1b]7;file://h/var\x07");
    assert!(t.take_events().iter().any(|e| matches!(e, TermEvent::Cwd(p) if p == Path::new("/var"))));
}
```

- [ ] **Step 2:** Run `cargo test -p ms-term-core osc7`. Expected: FAIL.
- [ ] **Step 3:** Implement as a small byte state machine (`Ground → Esc → OscStart → Collecting`).
- [ ] **Step 4:** Run `cargo test -p ms-term-core`. Expected: PASS.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(term-core): track working directory via OSC 7"`

---

### Task 9: Key and paste encoding

**Files:**
- Create: `crates/ms-term-core/src/input.rs`
- Modify: `crates/ms-term-core/Cargo.toml` (depend on `ms-keymap` for `Keystroke`)

**Interfaces:**
- Consumes: `ms_keymap::Keystroke`; `TermMode` (`APP_CURSOR`, `BRACKETED_PASTE`).
- Produces: `pub fn encode_key(k: &Keystroke, mode: TermMode) -> Option<Vec<u8>>` and `pub fn encode_paste(text: &str, mode: TermMode) -> Vec<u8>`.
- Encoding table:

| Key | Bytes |
|---|---|
| printable single char | its UTF-8 bytes |
| Shift on a letter | uppercase |
| Ctrl + a–z | `0x01`–`0x1a` |
| Ctrl + `[` | `0x1b` |
| Ctrl + `\` | `0x1c` |
| Ctrl + `]` | `0x1d` |
| Ctrl + space | `0x00` |
| Alt + any of the above | `ESC` prefix |
| `enter` | `\r` |
| `tab` | `\t` |
| shift-`tab` | `\x1b[Z` |
| `backspace` | `0x7f` |
| `escape` | `0x1b` |
| `up` / `down` / `right` / `left` | `\x1b[A` / `B` / `C` / `D`; with `APP_CURSOR`: `\x1bOA` / `\x1bOB` / `\x1bOC` / `\x1bOD` |
| modified arrows | `\x1b[1;<m>A` etc., with m = 1 + (shift·1 + alt·2 + ctrl·4) |
| `home` / `end` | `\x1b[H` / `\x1b[F` |
| `pageup` / `pagedown` | `\x1b[5~` / `\x1b[6~` |
| `delete` / `insert` | `\x1b[3~` / `\x1b[2~` |
| `f1`–`f4` | `\x1bOP` / `\x1bOQ` / `\x1bOR` / `\x1bOS` |
| `f5`–`f12` | `\x1b[15~ 17~ 18~ 19~ 20~ 21~ 23~ 24~` |
| keys with `super` | `None` |
| unknown key names | `None` |

Paste: wrap the text in `\x1b[200~` … `\x1b[201~` when `BRACKETED_PASTE` is set. Strip any `\x1b[201~` inside the text so a paste can't break out of the bracket. Without bracketed paste, convert `\n` to `\r`.

- [ ] **Step 1: Write failing tests** (one per row group):

```rust
fn ks(s: &str) -> Keystroke { s.parse().unwrap() }
#[test] fn ctrl_p_is_0x10() { assert_eq!(encode_key(&ks("ctrl-p"), TermMode::empty()), Some(vec![0x10])); }
#[test] fn ctrl_f_is_0x06() { assert_eq!(encode_key(&ks("ctrl-f"), TermMode::empty()), Some(vec![0x06])); }
#[test] fn alt_prefixes_escape() { assert_eq!(encode_key(&ks("alt-b"), TermMode::empty()), Some(b"\x1bb".to_vec())); }
#[test] fn arrows_respect_app_cursor() {
    assert_eq!(encode_key(&ks("up"), TermMode::empty()), Some(b"\x1b[A".to_vec()));
    assert_eq!(encode_key(&ks("up"), TermMode::APP_CURSOR), Some(b"\x1bOA".to_vec()));
}
#[test] fn ctrl_right_is_modified() { assert_eq!(encode_key(&ks("ctrl-right"), TermMode::empty()), Some(b"\x1b[1;5C".to_vec())); }
#[test] fn shift_tab() { assert_eq!(encode_key(&ks("shift-tab"), TermMode::empty()), Some(b"\x1b[Z".to_vec())); }
#[test] fn f5() { assert_eq!(encode_key(&ks("f5"), TermMode::empty()), Some(b"\x1b[15~".to_vec())); }
#[test] fn super_is_not_sent() { assert_eq!(encode_key(&ks("super-k"), TermMode::empty()), None); }
#[test] fn utf8_char() { assert_eq!(encode_key(&Keystroke { ctrl: false, shift: false, alt: false, super_key: false, key: "é".into() }, TermMode::empty()), Some("é".as_bytes().to_vec())); }
#[test] fn bracketed_paste_wraps_and_sanitizes() {
    assert_eq!(encode_paste("a\x1b[201~b", TermMode::BRACKETED_PASTE), b"\x1b[200~ab\x1b[201~".to_vec());
}
#[test] fn plain_paste_converts_newlines() { assert_eq!(encode_paste("a\nb", TermMode::empty()), b"a\rb".to_vec()); }
```

- [ ] **Step 2:** Run `cargo test -p ms-term-core input`. Expected: FAIL.
- [ ] **Step 3:** Implement per the table.
- [ ] **Step 4:** Run `cargo test -p ms-term-core`. Expected: PASS.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(term-core): encode keystrokes and pastes for the pty"`

---

### Task 10: PTY session handle

**Files:**
- Create: `crates/ms-term-core/src/pty.rs`
- Test: `crates/ms-term-core/tests/pty.rs`

**Interfaces:**
- Consumes: `TerminalCore`, `TermEvent` (Task 7); `alacritty_terminal::tty::{self, Options, Shell}`, `alacritty_terminal::event::{WindowSize, OnResize}`.
- Produces:
  - `pub struct SpawnOptions { pub cwd: Option<PathBuf>, pub shell: Option<(String, Vec<String>)>, pub cols: u16, pub rows: u16, pub scrollback: usize }`. A `None` shell means `$SHELL`, via alacritty's default.
  - `pub struct TerminalHandle` (`Send + Sync`) with:
    - `pub fn spawn(opts: SpawnOptions, on_wakeup: impl Fn() + Send + Sync + 'static) -> std::io::Result<TerminalHandle>`
    - `pub fn write(&self, bytes: Vec<u8>)`
    - `pub fn resize(&self, cols: u16, rows: u16)` (clamped to ≥ 1; resizes both the core and the pty)
    - `pub fn with_core<R>(&self, f: impl FnOnce(&mut TerminalCore) -> R) -> R`
    - `pub fn poll_events(&self) -> Vec<TermEvent>` (excludes `PtyWrite`, which the handle writes back to the pty itself)
  - Dropping the handle kills the child and joins the threads.
- Environment for the child: `TERM=xterm-256color`, `COLORTERM=truecolor`, `TERM_PROGRAM=ms-terminal`.
- Threading:
  - After `tty::new`, clear `O_NONBLOCK` on the master fd with `libc::fcntl`. alacritty sets it for its own poll loop, which we don't use.
  - Reader thread: does blocking 64 KiB reads, calls `core.feed`, forwards `PtyWrite` events to the writer, then calls `on_wakeup`.
  - On EOF or `EIO`, the reader pushes `ChildExit(code)`, using the exit code from `pty.child().try_wait()`, and stops.
  - Writer thread: drains an `mpsc::Receiver<Vec<u8>>` into a `try_clone` of the master file.

- [ ] **Step 1: Write failing tests** (each waits with a 5 s deadline, polling every 10 ms):

```rust
fn sh(cmd: &str) -> SpawnOptions { SpawnOptions { cwd: None, shell: Some(("/bin/sh".into(), vec!["-c".into(), cmd.into()])), cols: 40, rows: 10, scrollback: 100 } }
#[test] fn output_reaches_core() { /* spawn sh("printf hello; sleep 1"), wait until row_text(0) == "hello" */ }
#[test] fn input_is_echoed_by_cat() { /* spawn sh("cat"), write(b"ping\r"), wait until any row contains "ping" */ }
#[test] fn child_exit_reports_code() { /* spawn sh("exit 3"), wait for TermEvent::ChildExit(Some(3)) */ }
#[test] fn cwd_option_is_respected() { /* tempdir; spawn with cwd, sh("pwd; sleep 1"), row_text(0) == tempdir path */ }
#[test] fn env_advertises_truecolor() { /* sh("printf $COLORTERM; sleep 1") → "truecolor" */ }
#[test] fn resize_reaches_child() { /* sh("sleep 0.3; stty size; sleep 1"), resize(80, 24) immediately; wait for "24 80" */ }
#[test] fn resize_zero_does_not_panic() { /* spawn sh("sleep 1"), resize(0, 0) */ }
#[test] fn drop_kills_child_without_hanging() { /* spawn sh("sleep 100"), drop inside a thread, join within 2 s */ }
```

- [ ] **Step 2:** Run `cargo test -p ms-term-core --test pty`. Expected: FAIL.
- [ ] **Step 3:** Implement `pty.rs` per the threading notes above.
- [ ] **Step 4:** Run `cargo test -p ms-term-core`. Expected: PASS. Then run the suite 5 times in a row to confirm the timing-based tests are stable: `for i in 1 2 3 4 5; do cargo test -p ms-term-core --test pty || break; done`.
- [ ] **Step 5:** Run the full workspace check: `cargo test --workspace && cargo clippy --workspace -- -D warnings`. Expected: all pass, no warnings.
- [ ] **Step 6: Commit** `git add -A && git commit -m "feat(term-core): add pty session handle with io threads"`
