# ms-terminal Plan 3 — Editor & Search Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add the built-in editor so the user never leaves the terminal:
- editor tabs with syntax highlighting, save, find/replace and multi-cursor;
- safe handling of files an agent rewrites on disk;
- Ctrl+P fuzzy open-file;
- Ctrl+Shift+F project search;
- terminal scrollback search;
- the hardening items left over from Plan 2.

**Architecture:**
- UI-free logic goes in two new crates, each unit-tested in isolation:
  - `ms-files`: file loading and classification, line endings, atomic save, language detection, disk-change detection.
  - `ms-search`: workspace file index, path fuzzy ranking, project text search.
- `ms-term-core` gains scrollback search.
- `ms-app` gets an `EditorView` panel (wrapping gpui-kit's `Editor`), a file picker, a search results tab, and a terminal search bar. All of them live in the existing dock next to the terminal tabs.

**Tech Stack:**
- Rust 1.98.
- gpui-kit 0.11, adding the `tree-sitter` + grammar features.
- `ignore` 0.4, `regex`, and `notify` 9, all already locked.
- alacritty_terminal 0.26, for `RegexSearch`.

**Spec:** `docs/superpowers/specs/2026-11-27-ms-terminal-design.md` (§2 goals 2, 5, 6; §7.3; §7.6 items 2 and 6).

**API references for implementers:**
- `docs/superpowers/research/2026-11-27-gpui-kit-editor-api-map.md` ("editor map §N")
- `docs/superpowers/research/2026-11-27-gpui-kit-0.11-api-map.md` ("map §N")

Items marked INFERRED there must be confirmed against `~/.cargo/registry/src/` before you rely on them.

**Inputs from Plan 2:** `docs/superpowers/plans/2026-11-27-plan-2-followups.md`.

## Global Constraints

- Linux only. Wayland + Vulkan.
- Pinned majors: `gpui-kit = "0.11"`, `alacritty_terminal = "0.26"`, `notify = "9"`.
- **No new crates.io dependencies beyond those already in `Cargo.lock`**, plus the gpui-kit `tree-sitter*` features. If something else seems necessary, report NEEDS_CONTEXT.
- Dark only. Every editor surface, syntax colour and search UI uses the active `ms-theme` theme.
- Every shortcut is remappable, and our `ms_keymap::Keymap` is authoritative.
- Default shortcuts:
  - Ctrl+Shift+P: command palette
  - Ctrl+F: find in file (in the editor)
  - Ctrl+Shift+F: search in all files
  - Ctrl+P: open file
  - Ctrl+Shift+E: explorer (Plan 4)
  - Ctrl+Shift+G: git panel (Plan 4)
- In a terminal, Ctrl+P and Ctrl+F still go to the program.
- Standard (non-modal) editing only. No Vim.
- Editor limits (spec §7.6.2):
  - UTF-8 only. Invalid UTF-8 opens as a read-only notice.
  - Binary files open as a read-only notice. A file is binary if it has a NUL byte in its first 8 KiB.
  - Files over 4 MiB open as a read-only notice.
  - Soft wrap can be toggled.
- Files changed on disk (spec §7.6.6):
  - Clean buffer: reload silently, keeping cursor and scroll.
  - Dirty buffer: show a non-blocking banner, "Reload (discard mine)" / "Keep mine".
  - Closing or quitting with unsaved buffers asks Save / Discard / Cancel.
- Workspace root = launch cwd (spec §7.6.4). Picker and project search respect `.gitignore`.
- Context names: `Workspace`, `Editor`, `Terminal`.
- Commits: Conventional Commits. **No Co-Authored-By / AI attribution.** Never change git config or signing.
- Strict TDD for pure logic.

## Review Focus

1. **Agent rewrites an open file.** No data loss in either direction:
   - A clean buffer follows the disk.
   - A dirty buffer never gets silently overwritten.
   - A save never clobbers a newer disk version without asking.
   → Tasks 2, 6.
2. **App shortcuts dead inside the editor or its find bar.** gpui-kit's `Input mode=editor` and `SearchPanel` contexts must not count as overlays. Ctrl+S, Ctrl+P, Ctrl+Shift+P, Ctrl+Tab and FocusPane must work while editing. → Task 1.
3. **Line endings / encoding round-trip.** A CRLF file saved after editing stays CRLF. A file without a trailing newline doesn't gain one. A symlinked file stays a symlink. → Task 2.
4. **Huge repos.** The picker and project search on a 100k-file tree must not freeze the UI. Both run off the UI thread, are cancellable when the query changes, and have capped results. → Tasks 7–10.
5. **Unsaved work on quit or close.** No path discards a dirty buffer without the prompt. That includes Ctrl+Q, closing the window, Ctrl+Shift+W, and the last tab. → Task 6.

---

### Task 1: Router: editor contexts and new editor bindings

**Files:**
- Modify:
  - `crates/ms-app/src/input_router.rs`
  - `crates/ms-app/src/actions.rs`
  - `crates/ms-keymap/default-keymap.json`
  - `crates/ms-keymap/src/commands.rs`

**Interfaces:**
- Produces: `overlay_active(ctx)`, which no longer treats either of these as an overlay when an `Editor` context is also on the stack (editor map §6):
  - `Input` with `mode=editor`
  - `SearchPanel`, together with a plain `Input` nested under it
- Produces: new builtins and defaults.

  | Context | Keys | Command | Title |
  |---|---|---|---|
  | `Editor` | `ctrl-s` | `editor::Save` | "Save" |
  | `Editor` | `ctrl-shift-z` | `editor::Redo` | "Redo" |
  | `Editor` | `alt-z` | `editor::ToggleSoftWrap` | "Toggle Soft Wrap" |
  | `Editor` | `ctrl-d` | `editor::SelectNextOccurrence` | "Select Next Occurrence" |
  | global | `ctrl-alt-f` | `terminal::SearchScrollback` | "Search Terminal Scrollback" |

  Notes:
  - `ctrl-d` is the builder's call: implement it in Task 5 only if the editor exposes a public way to add a selection. Otherwise drop the binding and record it.
  - `ctrl-alt-f` is unbound (`null`) in `Editor`.
- Kit's own `ctrl-z`, `ctrl-y`, `ctrl-a`, `ctrl-c`/`x`/`v`, `shift-alt-up`/`down` and `ctrl-h` stay kit-handled. They are unbound in our keymap, so the router lets them propagate.

- [ ] **Step 1: Write failing tests** (`input_router.rs`, with KeyContexts built as in the existing tests):

```rust
#[test] fn editor_body_is_not_overlay() { /* [Root, Workspace, Editor, Input mode=editor] → !overlay_active */ }
#[test] fn editor_find_bar_is_not_overlay() { /* [Root, Workspace, Editor, Input mode=editor, SearchPanel, Input] → !overlay_active */ }
#[test] fn stray_editor_input_without_editor_ancestor_is_overlay() { /* [Root, Dialog, Input mode=editor] → overlay_active */ }
#[test] fn list_and_popup_remain_overlays() { /* [Root, Workspace, Editor, Input mode=editor, PopupMenu] → overlay_active */ }
#[test] fn ctrl_s_in_editor_routes_to_save() { /* route(ctrl-s, editor stack) → Dispatch("editor::Save") */ }
#[test] fn ctrl_z_in_editor_propagates_to_kit() { /* route(ctrl-z, editor stack) → Propagate (not encoded, not dispatched) */ }
#[test] fn ctrl_p_in_editor_opens_file_finder() { /* → Dispatch("file_finder::Toggle") */ }
```
  Also update `every_default_binding_has_an_action_type`.
- [ ] **Step 2:** Run `cargo test -p ms-app input_router` and `cargo test -p ms-keymap`. Expected: FAIL.
- [ ] **Step 3:** Implement. An unbound key in the `Editor` context returns `Propagate`, because the kit editor handles text and its own bindings. It is never encoded, since there is no PTY there.
- [ ] **Step 4:** Run `cargo test --workspace`. Expected: PASS.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(app): route editor contexts and add editor bindings"`

---

### Task 2: `ms-files` crate: load, classify, save, language, disk state

**Files:**
- Create: `crates/ms-files/Cargo.toml`, `crates/ms-files/src/{lib.rs,load.rs,save.rs,language.rs,disk.rs}`
- Modify: `crates/ms-app/src/app_state.rs`. `write_setting_theme` reuses `ms_files::atomic_write`, and its symlink/permission behaviour moves there.

**Interfaces:**
- Produces:
  - `pub enum LineEnding { Lf, CrLf }`
  - `pub enum Loaded { Text { text: String, line_ending: LineEnding, trailing_newline: bool }, Binary, TooLarge { bytes: u64 }, NotUtf8 }`
  - `pub const MAX_EDIT_BYTES: u64 = 4 * 1024 * 1024`
  - `pub fn classify(bytes: &[u8]) -> Loaded`. This is pure:
    - A NUL byte in the first 8192 bytes → `Binary`.
    - Invalid UTF-8 → `NotUtf8`.
    - Otherwise `Text`. `line_ending` is `CrLf` if `\r\n` occurrences are ≥ half of all `\n`. `text` has `\r\n` normalised to `\n`.
  - `pub fn load_file(path: &Path) -> std::io::Result<(Loaded, DiskState)>`. Checks the size before reading. Over the limit gives `TooLarge` without reading the content.
  - `pub fn to_disk_text(text: &str, le: LineEnding) -> String`. Converts `\n` → `\r\n` for `CrLf`. It never adds or removes a final newline.
  - `pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()>`:
    - Canonicalises the path, falling back to `path` when it doesn't exist.
    - Writes a temp file next to the resolved file, named `.<name>.ms-tmp-<pid>`.
    - Copies the existing permissions, then renames.
  - `pub struct DiskState { pub mtime: Option<SystemTime>, pub len: u64 }`, with `pub fn read(path) -> io::Result<DiskState>` and `pub fn differs(&self, other: &DiskState) -> bool`.
  - `pub fn language_for(path: &Path, first_line: Option<&str>) -> &'static str`:
    - Uses the editor map §1.1 mapping.
    - Adds shebang sniffing: a first line starting with `#!` that contains `bash`/`sh`/`zsh` → `bash`, `python` → `python`, `node` → `javascript`.
    - Falls back to `"text"`.
- Note: `LineEnding` and `trailing_newline` are kept per buffer so a save round-trips them (Review Focus 3).

- [ ] **Step 1: Write failing tests:**

```rust
#[test] fn nul_in_head_is_binary() { assert_eq!(classify(b"ab\0cd"), Loaded::Binary); }
#[test] fn invalid_utf8_is_not_utf8() { assert_eq!(classify(&[0xff, 0xfe, b'a']), Loaded::NotUtf8); }
#[test] fn crlf_detected_and_normalised() {
    let Loaded::Text { text, line_ending, trailing_newline } = classify(b"a\r\nb\r\n") else { panic!() };
    assert_eq!((text.as_str(), line_ending, trailing_newline), ("a\nb\n", LineEnding::CrLf, true));
}
#[test] fn no_trailing_newline_kept() { /* b"a\nb" → trailing_newline false; to_disk_text("a\nb", Lf) == "a\nb" */ }
#[test] fn crlf_round_trip() { assert_eq!(to_disk_text("a\nb\n", LineEnding::CrLf), "a\r\nb\r\n"); }
#[test] fn too_large_is_not_read() { /* tempfile with set_len(MAX_EDIT_BYTES + 1) → TooLarge { bytes } */ }
#[test] fn atomic_write_keeps_symlink_and_mode() { /* unix: link → real (0600); write → link still symlink, real has new bytes, mode 0600 */ }
#[test] fn atomic_write_creates_new_file() { /* missing path → created with content */ }
#[test] fn disk_state_detects_change() { /* write, read state, rewrite different len → differs */ }
#[test] fn language_by_extension_and_shebang() {
    assert_eq!(language_for(Path::new("a.rs"), None), "rust");
    assert_eq!(language_for(Path::new("Makefile"), None), "make");
    assert_eq!(language_for(Path::new("run"), Some("#!/usr/bin/env bash")), "bash");
    assert_eq!(language_for(Path::new("x.unknown"), None), "text");
}
```
  Also keep `ms-app`'s existing `write_theme_writes_through_a_symlink_and_keeps_mode` test green after the refactor.
- [ ] **Step 2:** Run `cargo test -p ms-files`. Expected: FAIL.
- [ ] **Step 3:** Implement, and refactor `write_setting_theme` onto `atomic_write`.
- [ ] **Step 4:** Run `cargo test --workspace`. Expected: PASS.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(files): add file loading, classification and atomic save"`

---

### Task 3: Syntax colours in `ms-theme` and the editor theme

**Files:**
- Modify:
  - `crates/ms-theme/src/lib.rs`
  - `crates/ms-theme/themes/ms-dark.json`
  - `crates/ms-theme/themes/ms-midnight.json`
  - `crates/ms-app/src/theme_apply.rs`

**Interfaces:**
- Produces:
  - `pub struct SyntaxColors { pub keyword, string, comment, function, r#type, number, constant, variable, operator, punctuation, property, tag, attribute: Rgb8 }`
  - `ThemeDef.syntax: SyntaxColors`. A JSON `"syntax"` object holds these keys, plus an optional `"comment_italic": bool` (default true).
  - A user theme without `"syntax"` falls back to `ms-dark`'s syntax colours. It does not fail.
  - `apply_theme` builds a gpui-kit `HighlightTheme` from the theme via serde JSON (editor map §1.8):
    - editor background = `ui.background`
    - foreground = `ui.foreground`
    - line numbers = `ui.muted_foreground`
    - active line = `ui.panel`
    - syntax keys mapped to the kit's capture names (the builder confirms them in `COMP/highlighter/registry.rs`)

    It assigns this in the second `Theme::update`.
- Values:
  - `ms-dark`: keyword `#c678dd`, string `#98c379`, comment `#7f848e`, function `#61afef`, type `#e5c07b`, number `#d19a66`, constant `#d19a66`, variable `#e06c75`, operator `#56b6c2`, punctuation `#abb2bf`, property `#e06c75`, tag `#e06c75`, attribute `#d19a66`.
  - `ms-midnight`: keyword `#c792ea`, string `#c3e88d`, comment `#676e95`, function `#82aaff`, type `#ffcb6b`, number `#f78c6c`, constant `#f78c6c`, variable `#f07178`, operator `#89ddff`, punctuation `#a6accd`, property `#f07178`, tag `#f07178`, attribute `#ffcb6b`.

- [ ] **Step 1: Write failing tests** (`ms-theme`):

```rust
#[test] fn bundled_themes_have_syntax() { assert_eq!(bundled_themes()[0].syntax.keyword, Rgb8 { r: 0xc6, g: 0x78, b: 0xdd }); }
#[test] fn missing_syntax_falls_back_to_ms_dark() { /* user theme JSON without "syntax" parses; syntax == ms-dark's */ }
#[test] fn bad_syntax_colour_is_invalid() { /* "syntax.keyword": "#12" → Err(Invalid) naming "syntax.keyword" */ }
```
  In `ms-app`, add a pure `fn highlight_theme_json(&ThemeDef) -> serde_json::Value` with a test that it deserialises into `HighlightTheme`.
- [ ] **Step 2:** Run `cargo test -p ms-theme` and `cargo test -p ms-app theme_apply`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --workspace`. Expected: PASS.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(theme): add syntax colours and editor highlight theme"`

---

### Task 4: Editor view: open, highlight, dirty, save, find

**Files:**
- Create: `crates/ms-app/src/editor/{mod.rs,view.rs,buffer.rs}`
- Modify:
  - `crates/ms-app/Cargo.toml`. Enable gpui-kit features `tree-sitter`, plus `tree-sitter-` + each of: `rust`, `toml`, `markdown`, `markdown-inline`, `bash`, `python`, `javascript`, `typescript`, `tsx`, `yaml`, `css`, `html`, `go`, `c`, `cpp`, `diff`, `lua`, `sql`.
  - `crates/ms-app/src/workspace.rs`: `open_file(path, line: Option<u32>)`, and editor panels in the dock.

**Interfaces:**
- Consumes:
  - `ms_files::{load_file, Loaded, to_disk_text, atomic_write, DiskState, language_for}`
  - editor map §1.1–§1.8 and §2
- Produces:
  - `buffer.rs`, pure: `pub struct BufferMeta { pub path: PathBuf, pub line_ending: LineEnding, pub trailing_newline: bool, pub disk: DiskState, pub saved_hash: u64 }`, with:
    - `pub fn is_dirty(&self, current_text: &str) -> bool`: compares a hash of the text with `saved_hash`. Undoing back to the saved text is therefore clean again.
    - `pub fn mark_saved(&mut self, text: &str, disk: DiskState)`
    - `pub fn disk_text(&self, text: &str) -> String`: writes the buffer text as-is (the editor never adds or removes a final newline), with `\n` converted to the file's line ending.
  - `pub struct EditorView` (Panel + Focusable + Render; the root div has `key_context("Editor")`):
    - `pub fn open(path: PathBuf, window, cx) -> Entity<EditorView>`
    - `pub fn path(&self) -> &Path`
    - `pub fn is_dirty(&self, cx) -> bool`
    - `pub fn save(&mut self, window, cx) -> Task<Result<(), String>>`
    - `pub fn goto_line(&mut self, line: u32, window, cx)`
    - Emits `EditorViewEvent::{DirtyChanged, Saved, Closed}`.
  - Non-text results (`Binary` / `TooLarge` / `NotUtf8`) render a centred read-only notice. Examples: "Binary file — not shown", "File is larger than 4 MB — open it in a terminal", "Not UTF-8 — not shown". Save is disabled.
  - Tab title is the file name, with a "●" suffix when dirty. Tooltip: path relative to the workspace root.
  - Editor font: `settings.buffer_font_family` via `resolve_mono_family`, and `buffer_font_size`.
  - Actions on the root div:
    - `editor::Save`: save in the background. On error, notify with "Couldn't save <name>: <error>".
    - `editor::Find`: `open_search(false, cx)`.
    - `editor::Redo`: dispatch the kit's `input::Redo`.
    - `editor::ToggleSoftWrap`
- `workspace::OpenSettings` / `workspace::OpenKeymap` now open the file in an editor tab. The file is still created if missing.

- [ ] **Step 1: Write failing tests** (`buffer.rs`):

```rust
#[test] fn fresh_buffer_is_clean() { /* BufferMeta from "a\n" → !is_dirty("a\n") */ }
#[test] fn edit_makes_dirty_and_undo_cleans() { /* is_dirty("ab\n") true; is_dirty("a\n") false */ }
#[test] fn mark_saved_resets() { /* mark_saved("ab\n", ..) → !is_dirty("ab\n") */ }
#[test] fn disk_text_applies_crlf() { /* CrLf meta → disk_text("a\nb\n") == "a\r\nb\r\n" */ }
```
- [ ] **Step 2:** Run `cargo test -p ms-app editor`. Expected: FAIL.
- [ ] **Step 3:** Implement `buffer.rs`, then the view and the workspace wiring. Until Task 7 lands, opening a file is reachable only via `OpenSettings`/`OpenKeymap`.
- [ ] **Step 4:** Run `cargo test --workspace`, `cargo build --release -p ms-app`, and the headless launch check. Expected: PASS, exit 124, no panic.

  Record for the author:
  - `OpenSettings` opens `settings.json` highlighted as JSON.
  - Typing marks the tab ●.
  - Ctrl+S saves and clears ●.
  - Ctrl+F opens the find bar, Ctrl+H opens replace.
  - Shift+Alt+Down adds a cursor.
  - Alt+Z toggles wrap.
  - Ctrl+P and Ctrl+Shift+P still work while typing in the editor and in the find bar.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(app): add editor tabs with highlighting, save and find"`

---

### Task 5: Editor polish: select next occurrence and settings-driven behaviour

**Files:**
- Modify: `crates/ms-app/src/editor/view.rs`, `crates/ms-config/src/settings.rs`

**Interfaces:**
- Produces `Settings.editor: EditorSettings`:

  ```rust
  #[serde(default)]
  pub struct EditorSettings {
      pub soft_wrap: bool,          // default false
      pub tab_size: u8,             // default 4, validated to 1..=16
      pub line_numbers: bool,       // default true
  }
  ```

  It is applied to open editors on settings reload.
- `editor::SelectNextOccurrence` (Ctrl+D), Zed behaviour:
  - With no selection, select the word under the cursor.
  - With a selection, add the next occurrence of the selected text, wrapping around, as an extra cursor.
  - Implement it only on a public kit API, confirmed in source: `add_cursor_at` / a selections setter. If none exists, keep the action out, remove the binding, and record it as deferred. Pure helper either way: `next_occurrence(text: &str, needle: &str, after: usize) -> Option<Range<usize>>`, with tests.

- [ ] **Step 1: Write failing tests:**

```rust
#[test] fn next_occurrence_after_offset() { assert_eq!(next_occurrence("ab ab ab", "ab", 1), Some(3..5)); }
#[test] fn next_occurrence_wraps() { assert_eq!(next_occurrence("ab ab", "ab", 4), Some(0..2)); }
#[test] fn next_occurrence_none() { assert_eq!(next_occurrence("abc", "x", 0), None); }
#[test] fn editor_settings_defaults_and_validation() { /* defaults; tab_size 0 → Err(Invalid) */ }
```
- [ ] **Step 2:** Run `cargo test -p ms-app editor` and `cargo test -p ms-config`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --workspace`. Expected: PASS. Record for the author: Ctrl+D selects the word, then adds the next match, and typing edits all of them. Editing `"editor": {"soft_wrap": true}` applies live.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(app): add select-next-occurrence and editor settings"`

---

### Task 6: Disk changes and unsaved-work prompts

**Files:**
- Create: `crates/ms-app/src/editor/watch.rs`, `crates/ms-app/src/editor/conflict.rs`
- Modify:
  - `crates/ms-app/src/editor/view.rs`
  - `crates/ms-app/src/workspace.rs`
  - `crates/ms-app/src/main.rs` (window close)

**Interfaces:**
- Produces:
  - `conflict.rs`, pure:
    - `pub enum DiskEvent { Unchanged, ChangedClean, ChangedDirty, Deleted }`
    - `pub fn on_disk_change(dirty: bool, before: &DiskState, now: Option<DiskState>) -> DiskEvent`
    - `pub fn save_decision(before: &DiskState, now: Option<&DiskState>) -> SaveDecision { Write, ConfirmOverwrite }`. Saving over a file that changed on disk since load or last save asks first.
  - `watch.rs`: one `notify` watcher per open file's parent directory, shared and refcounted per dir. Events are debounced 150 ms and delivered to the owning `EditorView` on the main thread (smol channel + `cx.spawn`, map §8).
- Behaviour:
  - `ChangedClean`: reload, keeping cursor and scroll (editor map §1.9). Re-check `set_scroll_offset` against the cursor-follow scroll, and set it on the next frame if needed.
  - `ChangedDirty`: a non-blocking banner at the top of the editor, "File changed on disk", with buttons "Reload (discard mine)" and "Keep mine". "Keep mine" leaves the buffer dirty and stores the new `DiskState` as the known disk state, so the next save doesn't re-prompt for this change.
  - `Deleted`: banner "File deleted on disk". Saving re-creates the file.
  - Save with `ConfirmOverwrite`: dialog "<name> changed on disk since you opened it" with Overwrite / Cancel.
  - Closing a dirty editor tab (Ctrl+Shift+W or the tab close button): dialog "Save changes to <name>?" with Save / Don't Save / Cancel.
  - Quit (Ctrl+Q, window close via `on_window_should_close`, last tab): if any buffer is dirty, one dialog listing them, with Save All / Discard All / Cancel.
- The exit lifecycle from Plan 2 (terminal tabs) is unchanged. A shell exiting never closes an editor tab.

- [ ] **Step 1: Write failing tests** (`conflict.rs`):

```rust
#[test] fn unchanged_when_same_state() { /* same mtime/len → Unchanged */ }
#[test] fn clean_buffer_follows_disk() { /* dirty=false, len differs → ChangedClean */ }
#[test] fn dirty_buffer_gets_banner() { /* dirty=true, len differs → ChangedDirty */ }
#[test] fn deleted_detected() { /* now=None → Deleted */ }
#[test] fn save_over_newer_disk_asks() { /* before != now → ConfirmOverwrite; equal → Write; now None → Write */ }
```
- [ ] **Step 2:** Run `cargo test -p ms-app conflict`. Expected: FAIL.
- [ ] **Step 3:** Implement `conflict.rs`, then the watcher, banner, dialogs and quit guard.
- [ ] **Step 4:** Run `cargo test --workspace`. Expected: PASS. Record for the author:
  - With `settings.json` open and clean, run `echo '{}' > ~/.config/ms-terminal/settings.json` in a terminal. The editor updates within ~0.5 s and the cursor stays.
  - Type in the buffer (dirty), rewrite the file from a terminal. The banner appears, and both buttons behave.
  - Ctrl+S after an external change asks before overwriting.
  - Ctrl+Q with a dirty buffer asks.
  - Closing the window with a dirty buffer asks.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(app): reload on disk changes and guard unsaved work"`

---

### Task 7: `ms-search`: workspace file index and path ranking

**Files:**
- Create: `crates/ms-search/Cargo.toml`, `crates/ms-search/src/{lib.rs,files.rs,rank.rs}`

**Interfaces:**
- Produces:
  - `pub const MAX_FILES: usize = 200_000`
  - `pub fn list_files(root: &Path, cancel: &AtomicBool) -> FileList`:
    - Walks with `ignore::WalkBuilder`: `.gitignore`, `.ignore` and git excludes respected; hidden files skipped, but `.github` and `.config` are included. The `.git` dir is always skipped.
    - Returns paths relative to `root`, sorted.
    - Stops at `MAX_FILES`, with a `truncated` flag.
    - Stops early when `cancel` is set.
  - `pub struct FileList { pub files: Vec<PathBuf>, pub truncated: bool }`
  - `pub fn rank_paths(query: &str, files: &[PathBuf], limit: usize) -> Vec<(usize, u32)>`. Returns indices and scores, best first, at most `limit`. Path-aware and pure:
    - The query must be a subsequence of the path. Case-insensitive.
    - Matches inside the file name score double.
    - Contiguous matches and matches at segment starts (after `/`, `_`, `-`, `.`, or a camelCase boundary) get a bonus.
    - Ties go to the shorter path.
    - An empty query returns the first `limit` files in order.

- [ ] **Step 1: Write failing tests:**

```rust
#[test] fn respects_gitignore() { /* tempdir with .git/, .gitignore "target/\n", files src/a.rs, target/x → ["src/a.rs"] */ }
#[test] fn skips_dot_git_and_hidden_but_keeps_github() { /* .git/config, .hidden, .github/w.yml → only .github/w.yml */ }
#[test] fn truncates_at_cap() { /* use a test-only cap parameter via list_files_capped(root, cap, cancel) */ }
#[test] fn cancel_stops_walk() { /* cancel set before call → empty, not truncated */ }
#[test] fn filename_match_beats_dir_match() {
    let f = vec!["src/main/view.rs".into(), "src/view/main.rs".into()];
    assert_eq!(rank_paths("main", &f, 10)[0].0, 1);
}
#[test] fn segment_starts_win() { /* "wsm" ranks "src/workspace_model.rs" above "src/awesome.rs" */ }
#[test] fn non_subsequence_excluded() { /* "zzz" → empty */ }
#[test] fn empty_query_returns_first_n() { /* limit 2 → [0, 1] */ }
```
- [ ] **Step 2:** Run `cargo test -p ms-search`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test -p ms-search`. Expected: PASS.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(search): add workspace file index and path ranking"`

---

### Task 8: Open-file picker (Ctrl+P)

**Files:**
- Create: `crates/ms-app/src/picker/{mod.rs,view.rs}`
- Modify: `crates/ms-app/src/workspace.rs`

**Interfaces:**
- Consumes:
  - `ms_search::{list_files, rank_paths}`
  - `ListState` / `ListDelegate` (editor map §4)
  - `Workspace::open_file`
- Behaviour:
  - `file_finder::Toggle` opens a dialog, styled like the palette (560 px wide, 80 px from the top), with a query input and a virtualised list.
  - The file list is built on the background executor when the picker opens, and cached on Workspace for 30 s.
  - Each query change cancels the previous ranking (`AtomicBool`) and re-ranks in the background with `limit` 200.
  - Results stream back. Stale results (older query generation) are dropped.
  - Each row shows the file name, then the relative directory in muted text.
  - Enter opens the file in the focused tab group, or focuses its existing tab if it's already open. Escape closes the picker and restores focus. Ctrl+Shift+P still toggles the palette, per the Plan 2 F3 rule.
  - `truncated` shows a footer: "Showing first 200,000 files".
  - Pure helper: `fn split_display(rel: &Path) -> (String, String)`, which gives the file name and the parent directory (or "").

- [ ] **Step 1: Write failing test:** `split_display("src/editor/view.rs") == ("view.rs", "src/editor")` and `split_display("README.md") == ("README.md", "")`.
- [ ] **Step 2:** Run `cargo test -p ms-app picker`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --workspace`. Expected: PASS. Record for the author:
  - Ctrl+P from a terminal and from the editor both open the picker.
  - Typing "wsm" finds `workspace_model.rs`.
  - Enter opens the file. Opening the same file again focuses the existing tab.
  - In a large repo (e.g. `~/.cargo/registry/src`, by launching ms-terminal there), the UI stays responsive while typing.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(app): add fuzzy open-file picker"`

---

### Task 9: `ms-search`: project text search

**Files:**
- Create: `crates/ms-search/src/text.rs`

**Interfaces:**
- Produces:
  - `pub struct SearchQuery { pub text: String, pub case_sensitive: Option<bool>, pub regex: bool }`. `case_sensitive: None` means smart case: sensitive if the text has an uppercase char.
  - `pub struct Hit { pub path: PathBuf, pub line: u32, pub col: u32, pub line_text: String, pub match_range: Range<usize> }`
    - `path` is relative.
    - `line` and `col` are 1-based.
    - `line_text` is trimmed to 300 chars around the match.
    - `match_range` is within `line_text`.
  - `pub const MAX_HITS: usize = 10_000`
  - `pub fn search(root: &Path, files: &[PathBuf], q: &SearchQuery, cancel: &AtomicBool, mut on_hit: impl FnMut(Hit) -> bool) -> SearchSummary`:
    - Skips files that `ms_files::classify` treats as non-text, and files larger than `ms_files::MAX_EDIT_BYTES`.
    - Literal search escapes the query into a `regex::Regex`.
    - Stops at `MAX_HITS`, on cancel, or when `on_hit` returns false.
  - `pub struct SearchSummary { pub files_searched: usize, pub hits: usize, pub truncated: bool, pub error: Option<String> }`. An invalid regex sets `error` and returns zero hits.

- [ ] **Step 1: Write failing tests** (tempdir fixtures):

```rust
#[test] fn literal_finds_with_positions() { /* "a.rs": "fn main() {}\nlet x = main;\n" query "main" → 2 hits, (1,4) and (2,9) */ }
#[test] fn literal_escapes_regex_chars() { /* query "a.b" doesn't match "axb" */ }
#[test] fn smart_case() { /* "Main" doesn't match "main"; "main" matches "Main" */ }
#[test] fn regex_mode() { /* regex "ma.n" matches "main" */ }
#[test] fn invalid_regex_reports_error() { /* "(" regex → error Some, hits 0 */ }
#[test] fn skips_binary_and_large() { /* file with NUL → not searched */ }
#[test] fn caps_hits_and_reports_truncated() { /* MAX via test-only search_capped */ }
#[test] fn long_lines_are_trimmed_around_match() { /* 2000-char line → line_text.len() <= 300 and contains match */ }
```
- [ ] **Step 2:** Run `cargo test -p ms-search text`. Expected: FAIL.
- [ ] **Step 3:** Implement. Add `ms-files` as a path dependency for `classify` and `MAX_EDIT_BYTES`.
- [ ] **Step 4:** Run `cargo test -p ms-search`. Expected: PASS.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(search): add project text search"`

---

### Task 10: Search-in-all-files tab (Ctrl+Shift+F)

**Files:**
- Create: `crates/ms-app/src/project_search/{mod.rs,view.rs}`
- Modify: `crates/ms-app/src/workspace.rs`

**Interfaces:**
- Behaviour:
  - `workspace::SearchAllFiles` opens a single "Search" tab, or focuses it if it's already open. The query input gets focus, pre-filled with the editor's current selection if one is focused.
  - The tab has a toggle for Aa (case: smart, then on, then off) and one for `.*` (regex).
  - Enter runs the search on the background executor. Results are batched to the UI every 50 ms. A new search cancels the running one.
  - Results are grouped by file: a header with the relative path and hit count, then rows of `line:col  line_text`, with the match highlighted using the accent colour.
  - Enter or click on a row opens the file at that line (`open_file(path, Some(line))`) and selects the match range.
  - Status line: "N results in M files", plus "(truncated)", or the error text.
  - Root div `key_context("Workspace")`. The input is a kit `Input`, so keys typed into it are kit-handled. Our global shortcuts still work (Task 1 rule). If the kit `List` context makes the results list count as an overlay, add `"List"` to `KIT_ALLOWED` **only when an ancestor has our `ProjectSearch` context**. Use the same pattern as the editor rule, with a router test, and set `key_context("ProjectSearch")` on the tab root.
  - Pure helper: `fn group_hits(hits: &[Hit]) -> Vec<(PathBuf, Vec<usize>)>`, which keeps order of first appearance.

- [ ] **Step 1: Write failing tests:** `group_hits` grouping and order, plus the router test for `ProjectSearch` + `List`.
- [ ] **Step 2:** Run `cargo test -p ms-app project_search` and `input_router`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --workspace`. Expected: PASS. Record for the author:
  - Ctrl+Shift+F, type `fn main`, Enter: results appear grouped.
  - Enter on a result opens the file at the line.
  - Regex `ma.n` works.
  - Searching `~/.cargo/registry/src` stays responsive, and a new search cancels the old one.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat(app): add search in all files"`

---

### Task 11: Terminal scrollback search

**Files:**
- Modify:
  - `crates/ms-term-core/src/core.rs` (or a new `search.rs`)
  - `crates/ms-app/src/terminal/view.rs`
  - `crates/ms-app/src/terminal/element.rs`

**Interfaces:**
- Produces, in `ms-term-core`:
  - `pub struct SearchMatch { pub start: GridPoint, pub end: GridPoint, pub line_offset: i32 }`. Here `line_offset` is the absolute line (negative = scrollback), so the view can scroll to it.
  - `pub fn search(&mut self, query: &str, regex: bool, forward: bool) -> Option<SearchMatch>`. Uses `alacritty_terminal::term::search::RegexSearch` (escape it for literal mode). Searches from the last match, or the cursor, in the given direction and wraps. It scrolls the display so the match is visible and records it as the "current match".
  - `pub fn clear_search(&mut self)`
  - `CellView.search_match: bool`, true for cells in the current match.
- UI:
  - `terminal::SearchScrollback` opens a slim search bar at the top-right of the focused terminal.
  - Enter goes to the next (older) match, Shift+Enter to the newer one.
  - Escape closes the bar, clears the highlight and scrolls back to the bottom.
  - The match cell bg uses the theme accent.
  - The bar's input is a kit `Input` inside our `Terminal` context. Add a router rule so keys typed into the bar's `Input` go to the input, not the PTY. Do this by giving the bar root `key_context("TerminalSearch")` and treating it like the editor rule, with tests.

- [ ] **Step 1: Write failing tests** (`ms-term-core`):

```rust
#[test] fn finds_match_in_scrollback() { /* 5-row core; feed 30 lines "line N"; search("line 3", false, false) → Some, display_offset > 0, cell marked search_match */ }
#[test] fn next_moves_and_wraps() { /* two hits; successive searches alternate and wrap */ }
#[test] fn literal_escapes() { /* "a.c" doesn't match "abc" */ }
#[test] fn no_match_is_none() { /* "zzz" → None, display unchanged */ }
#[test] fn clear_removes_highlight() { /* clear_search → no cell search_match */ }
```
  Router test: `[Workspace, Terminal, TerminalSearch, Input]` → the key is not encoded to the PTY.
- [ ] **Step 2:** Run `cargo test -p ms-term-core` and `cargo test -p ms-app input_router`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --workspace`. Expected: PASS. Record for the author:
  - Run `seq 1 5000`, press Ctrl+Alt+F, type `4242`, press Enter: the view jumps to the line and highlights it.
  - Escape returns to the bottom.
  - Typing in the bar doesn't reach the shell.
- [ ] **Step 5: Commit** `git add -A && git commit -m "feat: add terminal scrollback search"`

---

### Task 12: Hardening from Plan 2 follow-ups

**Files:**
- Modify:
  - `crates/ms-app/src/terminal/view.rs`
  - `crates/ms-term-core/src/pty.rs`
  - `crates/ms-app/src/input_router.rs`
  - `crates/ms-app/src/live_config.rs`
  - `crates/ms-app/src/metrics.rs`
  - `crates/ms-term-core/src/osc7.rs`

**Interfaces / behaviour:**
1. **Spawn failure:** `TerminalView::new` no longer panics. A failed spawn renders an in-tab error, "Couldn't start a shell: <error>", and the tab can be closed normally.
2. **Tab close never blocks the UI:** `TerminalHandle`'s drop wait (SIGHUP → 500 ms → SIGKILL → join) moves to a detached reaper thread. `Drop` returns immediately.
3. **Escape clears a stuck IME preedit.**
4. **Unknown `settings.theme` notifies:** "Unknown theme '<name>' — using ms-dark".
5. **`resolve_mono_family` results are cached** per requested family in `AppState`. They are invalidated on settings reload, so `fc-match` never runs on the render path after the first call.
6. **OSC 7 from a remote host is ignored for new-tab cwd:** the host must be empty, `localhost`, or equal to the local hostname from `libc::gethostname`.

- [ ] **Step 1: Write failing tests** for the pure parts:
  - `osc7` host acceptance: `"file://otherhost/x"` with local host "me" → ignored; `"file:///x"` and `"file://me/x"` → accepted.
  - The mono-family cache: a pure `FamilyCache` with get / insert / clear.
  - `pty`: a `drop_returns_quickly_even_if_shell_ignores_hup` test. It uses `sh -c "trap '' HUP; sleep 30"`, and drop must return in under 100 ms.
  - Preedit: a pure `route` test that Escape with preedit active returns `ClearPreedit`, or an equivalent new `Route` variant.
- [ ] **Step 2:** Run the covering tests. Expected: FAIL.
- [ ] **Step 3:** Implement all six.
- [ ] **Step 4:** Run `cargo test --workspace` and the pty stability loop (`for i in 1 2 3 4 5; do cargo test -p ms-term-core --test pty || break; done`). Expected: PASS.
- [ ] **Step 5: Commit** `git add -A && git commit -m "fix: harden spawn, tab close, preedit, theme and cwd handling"`

---

### Task 13: Author acceptance

**Files:**
- Create: `docs/superpowers/acceptance/2026-11-27-plan-3-checklist.md`

- [ ] **Step 1:** Write the checklist from every "Record for the author" item in Tasks 4–12, plus each Review Focus item end to end. Each line is a checkbox with the exact command and expected result. Same format as the Plan 2 checklist.
- [ ] **Step 2:** Run `cargo build --release -p ms-app && cargo test --workspace && cargo clippy --workspace -- -D warnings && cargo fmt --all --check`. Expected: all clean.
- [ ] **Step 3: STOP.** Ask the author to run the checklist. Fix-forward any failures.
- [ ] **Step 4: Commit** `git add -A && git commit -m "docs: add plan 3 acceptance checklist"`

---

## Deferred to Plan 4 or later

- Find/replace is substring-only (kit limit). Regex and whole-word in-file find would need a custom bar.
- Folding keybindings.
- Language servers (spec non-goal for v1).
- Remaining Plan 2 minors not listed in Task 12 (see the follow-ups doc).
- Diff view: Plan 4 uses gpui-component's `Diff` component (editor map §3).
