# gpui-kit 0.11 editor / picker / search API map (Plan 3)

Companion to `2026-11-27-gpui-kit-0.11-api-map.md` (the "shell map"). Not repeated here: dock, Dialog/Command basics, `cx.spawn`/timers, clipboard, theme bootstrap.

Verified by reading source in `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`. Nothing was compiled or run for this document.
The one build-level evidence is the removed spike (`git show 8b7de0f^:spikes/gpui-shell/Cargo.toml` and `.../FINDINGS.md`): `gpui-kit = { version = "0.11", features = ["tree-sitter", "tree-sitter-rust"] }` built and launched with an `Editor` on a 14,155-line file.

Path abbreviations:
- `BASE` = `gpui-base-0.11.0/src` (editing engine; `input/base/state.rs` is a 14k-line file)
- `COMP` = `gpui-component-0.11.0/src`
- `PRE` = `gpui-pre-0.3.14/src`
- `APP` = `/home/macsi/Personal/Projects/Codebases/ms-terminal/crates/ms-app/src`

Markers: **NOT FOUND** = searched, absent. **INFERRED** = deduced from reading, not stated or executed.

## 0. Headline findings (read first)

1. **Our router will treat the editor as an overlay and ignore every one of our bindings in it** (ctrl-p, ctrl-f, ctrl-shift-p, ctrl-tab, FocusPane, ...). The focused editor's context is `Input mode=editor` (primary name `Input`), which is neither in `OURS` nor `KIT_ALLOWED` (`APP/input_router.rs:15-22`, `overlay_active` L50-55). Section 6 has the fix.
2. Our interceptor runs before the kit keymap, so `ctrl-f` in an `Editor` context resolves to our `editor::Find` and never reaches kit's `Search` action. We must open the built-in bar ourselves: `state.update(cx, |s, cx| s.open_search(false, cx))` (section 2).
3. There is no dirty/modified flag, no revision accessor, no extension-to-language function, no regex search, no "select next occurrence", and no public `undo()`/`redo()` method. All are ours to build (sections 1.3, 1.1, 2).
4. `set_value` resets selection, scroll and undo history; reload-preserving-cursor needs a save/restore dance (section 1.9).
5. Kit says the editor "handles large text up to about 50K lines" (`BASE/input/base/state.rs:13890`). Highlighting is tree-sitter with a 2 ms synchronous-parse budget and background re-parse after 150 ms debounce; no hard cap on file size exists, so **our app must cap what it opens** (section 1.8).
6. gpui-component ships a read-only, virtualized, syntax-highlighting **`Diff` component** (`COMP/diff/`). It is a better fit for Plan 4 than decorating the editor (section 3).

---------------------------------------------------------------------------

## 1. The code editor

### 1.1 Types, creation, features, languages

| Item | Path |
|---|---|
| `gpui_component::input::EditorState` = re-export of `gpui_base::input::EditorState` = `type EditorState = InputBaseState<EditorMode>` | `BASE/input/editor/mod.rs:105`, re-exported `COMP/input/mod.rs:35-54` |
| `gpui_component::input::Editor` (styled element, `RenderOnce`) | `COMP/input/editor.rs:18` (re-export `COMP/input/mod.rs:62`) |
| `gpui_base::input::Editor` (unstyled, generic over line-number renderer; do not use directly) | `BASE/input/editor/mod.rs:~270` |

In the app: `use gpui_kit::component::input::{Editor, EditorState, InputEvent, InputEditsEvent};`. (`gpui_kit::component` = `gpui_component`.) Kit init (`gpui_kit::init(cx)`, already called in `main.rs`) installs the key bindings (`BASE/input/mod.rs:84` -> `base/state.rs:167`) and the language provider (`COMP/input/language_config.rs`).

```rust
// Creation (spike pattern, still valid). `cx` is Context<Self> of the owning view.
let state: Entity<EditorState> = cx.new(|cx| {
    EditorState::new(window, cx)          // BASE/input/base/state.rs:13895
        .language("rust")                 // :13905, name or alias, see below
        .soft_wrap(false)                 // :13773 (#[doc(hidden)] but pub); default true
        .tab_size(TabSize { tab_size: 4, hard_tabs: false }) // BASE/input/editor/indent.rs:502
});
// Render: Editor::new(&state).h_full().bordered(false)   // COMP/input/editor.rs:41
```
Builders are `#[doc(hidden)]` but public: `line_number(bool)` :14069, `folding(bool)` :13930, `auto_close(bool)` :14128, `smart_indent(bool)` :14145, `indent_guides(bool)` indent.rs:175, `soft_wrap` :13773, `tab_size` indent.rs:502. Runtime variants are `set_*` with `(…, window, cx)` or `(…, cx)`: `set_line_number` :14077, `set_soft_wrap` :13779, `set_folding` :13940, `set_tab_size` indent.rs:511, `set_indent_guides` indent.rs:186, `set_language` is `set_highlighter(name, cx)` :1120, `language_name()` :13919. `show_whitespaces(bool)`/`set_show_whitespaces` :1595/:1601, `scroll_beyond_last_line` :1615, `cursor_surrounding_lines` :1647.
Defaults (`BASE/input/base/state.rs:13884-13896`): line numbers on, tab size 2 soft tabs, indent guides on, soft wrap on, searchable on, folding on.

**Cargo features** (`gpui-kit-0.11.0/Cargo.toml` `[features]`, forwarding to `gpui-component`):
- `tree-sitter` = enables the engine and bundled `tree-sitter-json`. Only JSON (and `"text"` plain) highlights with just this.
- One feature per grammar: `tree-sitter-{astro,bash,c,cmake,cpp,csharp,css,diff,ejs,elixir,erb,go,graphql,html,java,javascript,jsdoc,kotlin,lua,make,markdown,markdown-inline,php,proto,python,ruby,rust,scala,sql,svelte,swift,toml,tsx,typescript,yaml,zig}`; aggregate `tree-sitter-languages` turns on all of them. The pinned stack is `tree-sitter` 0.26 (registry has `tree-sitter-0.26.13`).
- Alternative lighter backend: feature `syntect` (`COMP/highlighter/mod.rs:18-24`, used only when `tree-sitter` is off; sync parse cap 64 KiB, `syntect_backend.rs:35`). Not recommended; unexplored.
- With neither feature, `input_highlighter_factory()` returns `None` -> text shows unhighlighted (`COMP/highlighter/mod.rs:23`). No error.
- **Cargo.lock today has NO tree-sitter crates** (`grep` of the workspace `Cargo.lock`): enabling them adds C grammar compile time. The spike measured about 4 min cold for the whole tree (FINDINGS.md).
- Suggested Plan 3 line: `gpui-kit = { version = "0.11", features = ["tree-sitter", "tree-sitter-rust", "tree-sitter-toml", "tree-sitter-markdown", "tree-sitter-bash", "tree-sitter-python", "tree-sitter-javascript", "tree-sitter-typescript", "tree-sitter-tsx", "tree-sitter-yaml", "tree-sitter-css", "tree-sitter-html", "tree-sitter-go", "tree-sitter-c", "tree-sitter-cpp"] }`. `tree-sitter-typescript` and `-tsx` share the one `tree-sitter-typescript` dep (Cargo.toml `tree-sitter-tsx`).

**Language names shipped** (`COMP/highlighter/languages.rs:7-170`, gated per feature): `json` (+`jsonc`), `text`/`plain`/`plaintext`, `astro bash c cmake cpp csharp css diff ejs elixir erb go graphql html java javascript jsdoc kotlin lua make markdown markdown_inline php proto python ruby rust scala sql svelte swift toml tsx typescript yaml zig`. Aliases resolved by `Language::from_name` (`:179-221`, `pub(crate)`) and `language_name()` (`COMP/highlighter/language_name.rs`): `sh`->bash, `c++`->cpp, `cs`, `scss`->css, `ex`, `js`, `kt/kts/ktm`, `makefile`->make, `md/mdx`->markdown, `py/pyi`, `rb`, `rs`, `ts`, `yml`, `protobuf`, `php3-5/phtml`.
- Public: `gpui_component::highlighter::Language` (enum, `Language::from_str(&str) -> Language`, `.name()`, `Language::all()`; **`from_str` takes a language name/alias, not a filename**), `LanguageRegistry::singleton().languages()/language(name)/register(..)/register_parser_factory(..)` (`COMP/highlighter/registry.rs:538-660`). Unknown names fall back to plain text.
- **Extension -> language mapping: NOT FOUND.** We write it. Sketch (our code, returns names that `.language()`/`set_highlighter` accept):
```rust
fn language_for(path: &Path) -> &'static str {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    match name { "Makefile" | "makefile" | "GNUmakefile" => return "make", "CMakeLists.txt" => return "cmake",
                 "Dockerfile" => return "text", _ => {} }
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "rs" => "rust", "toml" => "toml", "md" | "markdown" => "markdown", "json" | "jsonc" => "json",
        "py" | "pyi" => "python", "js" | "mjs" | "cjs" => "javascript", "ts" => "typescript", "tsx" => "tsx",
        "sh" | "bash" | "zsh" => "bash", "yml" | "yaml" => "yaml", "css" | "scss" => "css", "html" | "htm" => "html",
        "go" => "go", "c" | "h" => "c", "cc" | "cpp" | "cxx" | "hpp" => "cpp", "diff" | "patch" => "diff", _ => "text" }
}
```
  Shebang sniffing is also ours. A name with its feature compiled out simply renders unhighlighted (`has_parser` check, `COMP/highlighter/input_adapter.rs:25-30`).

### 1.2 Loading and getting text
- Load: `EditorState::set_value(value: impl Into<InputContent>, window, cx)` (`BASE/.../state.rs:1312`; `&str`/`String`/`SharedString` convert). Clears undo history, resets selection to `0..0`, resets scroll to top, emits **no** `InputEvent::Change` (L1306-1328, `reset_selection`/`reset_scroll_to_start` L1411-1450). Builder form `.default_value(text)` :1667 (applied at first layout).
- Get: `value() -> SharedString` :1683 (allocates a full copy, O(n)); `text() -> &Rope` :1713 (borrowed, free; `Rope` = `ropey` 2.0.0-beta.1, `RopeExt` adds `offset_to_position`, `position_to_offset`, `offset_to_point`, ... `BASE/input/base/rope_ext.rs`); `selected_value()` :1692; `selected_text() -> RopeSlice` :4472. Save with `state.text().chunks()` written to a file to avoid a big `String`.
- Line endings: CR/LF are stored as typed (no normalization in `normalize_input`, L4366-4378; only single-line inputs strip them). Enter inserts `\n` regardless of file style, so a CRLF file becomes mixed after edits. INFERRED from reading; decide whether to detect and convert on save.
- Events (both `EventEmitter` on `InputBaseState<M>`, :760-761): `InputEvent::{Change, PressEnter{secondary,shift}, Focus, Blur}` (:133-144) and `InputEditsEvent` with `.edits() -> &[(InputEdit, Rope)]` (:150-161). Programmatic `insert`/`replace`/`replace_all`/search-replace and Undo/Redo emit `Change`; **`set_value` does not**.
```rust
cx.subscribe(&state, |this, _s, ev: &InputEvent, cx| if matches!(ev, InputEvent::Change) { this.on_edited(cx) }).detach();
```

### 1.3 Dirty / modified tracking
**NOT FOUND.** No `is_dirty`, `is_modified`, or public revision getter. `document_revision` exists but is `pub(super)` (`state.rs:454`). Hooks to build it:
- Mark dirty on `InputEvent::Change`; clear on save and after our own `set_value` (which emits nothing).
- Undo to the saved text still leaves "dirty" under that scheme. To be exact, on `Change` compare cheaply: keep `saved_len` + a hash of `state.text()` chunks (computed on a debounce, e.g. 200 ms via a stored `Task`), or compare `Rope` equality lazily. INFERRED: `Rope: PartialEq` exists in ropey 2.
- Keep `{path, mtime/len at load, dirty: bool}` in our own `EditorView` struct.

### 1.4 Saving hooks (ours)
- No built-in save action or key. `ctrl-s` is **unbound** in kit (checked every `KeyBinding::new` in `state.rs:167-343`). Add `editor::Save` to `APP/actions.rs` (`editor: [Find, Save]`) and bind `ctrl-s` in the `Editor` block of `ms-keymap/default-keymap.json`.
- Read bytes to write from `state.read(cx).text()` (Rope) inside the action handler; write on `cx.background_executor().spawn(..)` (atomic temp + rename), then `view.update(cx, |v, cx| { v.dirty = false; v.disk_mtime = .. })`.
- `Editor::on_paste(Fn(&ClipboardItem,&mut Window,&mut App)->bool)` (`COMP/input/editor.rs:133`) intercepts paste (return true to consume) if we ever want special paste handling.

### 1.5 Undo/redo, multi-cursor, wrap, line numbers
- **Undo/redo**: actions `Undo`/`Redo` (`gpui_component::input::{Undo, Redo}`, declared in the `actions!` at `state.rs:~80-130`). Keys on Linux: `ctrl-z` `state.rs:328`, `ctrl-y` `:330`. **No ctrl-shift-z on Linux** (only macOS `cmd-shift-z` :310). The methods are `pub(super)` (`state.rs:3570/3574`); trigger programmatically with `window.dispatch_action(Box::new(Undo), cx)` while the editor is focused. History caps: 1000 transactions, 1000 changes/transaction (`BASE/input/base/undo_manager.rs:6-7`). Undo history is cleared by `set_value`, kept by `replace_all` (:1345). No `can_undo()` accessor (**NOT FOUND**).
- **Multi-cursor**: yes. `AddCursorAbove`/`AddCursorBelow` on Linux = `shift-alt-up` (:248) / `shift-alt-down` (:252); Alt+click adds a cursor (`add_cursor_at` :2768, mouse handler ~:2935); Alt+Shift drag or Ctrl+Alt drag = column selection (FINDINGS.md; INFERRED not re-verified). Programmatic: `add_selection(range, cx)` :3841 (doc: "programmatic equivalent of Alt-clicking"). `Escape` first collapses extra cursors (`state.rs:2608-2614`). **No "select next occurrence" (Ctrl+D) action: NOT FOUND.**
- **Soft wrap**: `set_soft_wrap(bool, window, cx)` :13779, default true; `set_wrapping_indent(WrappingIndent, ..)` :13808.
- **Line numbers**: `set_line_number(bool, window, cx)` :14077; style via `Editor::gutter_style(GutterStyle)` (`COMP/input/editor.rs:~54`, `GutterStyle::with_gap/with_line_number_color/with_active_line_number_color/with_line_number_font_family/with_line_number_font_size`, `COMP/input/gutter_style.rs:121-173`).
- Folding: `fold_all`/`unfold_all`/`fold_at_level`/`set_folded` :13953-13999 (no default keys: **NOT FOUND** bindings for fold).

### 1.6 Built-in find/replace: see section 2.

### 1.7 Keybindings the kit registers (Linux build), and contexts
All are in context `"Input"` (const `CONTEXT`, `BASE/input/base/state.rs:165`) and registered once at `init` (:167). The editor's element sets key context **`Input mode=editor`** (`BASE/input/editor/mod.rs:293`, replacing the plain `"Input"` set at `state.rs:5478`; `Interactivity::key_context` overwrites, `PRE/elements/div.rs:854-863`). `"Input"` bindings therefore match; a binding written for `"Input && mode == editor"` would match only editors. Single-line `Input` and `Textarea` use just `"Input"`, so `KeyContext::get("mode")` distinguishes the editor (`PRE/keymap/context.rs:140`).

Active on Linux with file:line (all `state.rs`):
- Edit: `backspace` 169, `shift-backspace` 170, `delete` 173, `shift-delete` 174, `ctrl-backspace` (word) 182, `ctrl-delete` (word) 186, `enter` 187, `shift-enter` 195, `ctrl-enter` (secondary) 203, `escape` 215, `tab` (IndentInline) 222, `shift-tab` (OutdentInline) 223, `ctrl-]` Indent 227, `ctrl-[` Outdent 231.
- Move: `up down left right` 216-219, `pageup pagedown` 220-221, `home end` 253-254, `ctrl-home` 256, `ctrl-end` 258, `ctrl-left`/`ctrl-right` (word) 320/322.
- Select: `shift-left/right/up/down` 232-235, `shift-home/end` 263-264, `ctrl-shift-home/end` 260/262, `alt-shift-left/right` 274/278, `ctrl-shift-left/right` 276/280, `ctrl-a` SelectAll 286.
- Clipboard/history: `ctrl-c` 290, `ctrl-x` 294, `ctrl-v` 298, `ctrl-z` 328, `ctrl-y` 330.
- Multi-cursor: `shift-alt-up` 248, `shift-alt-down` 252.
- Code actions: `ctrl-.` ToggleCodeActions 334 (only does anything with a `CodeActionProvider`).
- Search: `ctrl-f` Search 338, `ctrl-h` Replace 342.
- Not bound anywhere: ShowCompletions, GoToDefinition (editor-mode actions registered at `editor/mod.rs:294-296` but no keys), ctrl-s, ctrl-d, ctrl-g, ctrl-/, fold keys.
Other contexts the editor can put on the focus path (see section 6): `SearchPanel` (`COMP/input/search.rs:23,332`), `PopupMenu` (right-click menu, `COMP/menu/popup_menu.rs:21`), completion/code-action popovers (no key context of their own found).

**Collisions with our default keymap** (`ms-keymap/default-keymap.json`) on Linux: none of our keys equals a kit `Input` key. `ctrl-alt-up/down` (our FocusPane) are only bound by kit on Windows (:244-252 cfg). Our `ctrl-p`, `ctrl-tab`, `ctrl-=`, `ctrl--`, `ctrl-0`, `ctrl-q`, `ctrl-shift-*` are free in kit. Only user keymap overrides could collide. `Root` (`BASE/root.rs:44-49`) binds `tab`, `shift-tab`, `ctrl-c` in `"Root"`; the deeper `"Input"` bindings win for these when the editor is focused (INFERRED from gpui's deepest-context-first resolution; shell map risk 1 covers the terminal side).

### 1.8 Font, theme, syntax colours, size limits
- **Font**: `Editor` applies `font_family(cx.theme().mono_font_family)`, `text_size(cx.theme().mono_font_size)`, `line_height(relative(1.5))` first and then `refine_style(&self.style)` (`COMP/input/editor.rs:14,166-171`), so our existing `apply_theme` (sets `t.mono_font_family`/`mono_font_size`, `APP/theme_apply.rs:51-52`) already drives the editor. Per-editor override: `Editor::new(&s).font_family("Fira Code").text_size(px(14.))` (inherited `Styled`). Line-height constant is private (1.5).
- **Colours**: UI colours come from `Theme.colors` (`background`, `foreground`, `selection`, `caret`, `border`, `muted_foreground`), pushed per render by `COMP/input/input.rs:~614-640` into `InputEditorStyle`. Editor background = `theme.highlight_theme.style.editor_background` else `input_background()` (`COMP/theme/mod.rs:512-516`; note it is `pub(crate)`). So set `editor.background` in the highlight theme or the editor will use the input colour (translucent in dark mode).
- **Syntax colours**: `Theme.highlight_theme: Arc<HighlightTheme>` (`COMP/theme/mod.rs:170`). `HighlightTheme { name, appearance, style: HighlightThemeStyle }` (`COMP/highlighter/registry.rs:498`), `HighlightThemeStyle` has `editor_background/foreground/active_line/line_number/active_line_number/invisible/editor_gutter_background`, `status: StatusColors`, `syntax: SyntaxColors` (:468-486), `SyntaxColors` has ~40 `Option<ThemeStyle>` slots keyed by tree-sitter capture (`keyword string comment comment_doc function type_ number boolean operator property variable constant constructor attribute tag label title link_text link_uri punctuation(.bracket/.delimiter/.special/.list_marker) string(.escape/.regex/.special) embedded emphasis(.strong) preproc primary hint predictive variant enum_ text_literal ...`, :117-178). **All three structs are `#[non_exhaustive]` and `ThemeStyle`'s fields are private (:227-231), so they cannot be built with struct literals from our crate.** Build them with serde (they derive `Deserialize`, Zed theme JSON format, JSON keys like `"editor.background"`, `"syntax": {"keyword": {"color": "#ff79c6"}}`):
```rust
let json = serde_json::json!({
  "name": "ms", "appearance": "dark",
  "style": { "editor.background": "#1e1e2e", "editor.line_number": "#6c7086",
             "syntax": { "keyword": {"color":"#cba6f7"}, "string": {"color":"#a6e3a1"},
                         "comment": {"color":"#6c7086","font_style":"italic"} } } });
let ht: HighlightTheme = serde_json::from_value(json)?;           // colour strings parse into Hsla (INFERRED: hex accepted)
Theme::update(cx, |t| t.highlight_theme = Arc::new(ht));          // after Theme::change(Dark); see theme/mod.rs:311-346
```
  `Theme::change(mode)` reloads the registered theme's highlight set (`apply_config`, `COMP/theme/schema.rs:1075-1094`), so assign `highlight_theme` in the **second** `Theme::update` (as `apply_theme` already does for colours). Defaults if untouched: `HighlightTheme::default_dark()` (`registry.rs:514`). ms-theme currently has no syntax palette (`ThemeDef` has `ui` and `terminal` only), so Plan 3 needs a derived or new `syntax` section.
- **Large files**: kit doc: "handles large text up to about 50K lines" (`state.rs:13889-13891`). Concrete limits found: highlighter sync parse only when buffer <= 256 KiB and within 2 ms, else background parse after a 150 ms debounce (`COMP/highlighter/input_adapter.rs:33-35`); syntect backend 64 KiB sync; per-line highlight skipped above 10,000 chars (`BASE/input/base/element.rs:64`, `MAX_HIGHLIGHT_LINE_LENGTH`); injection caps 4096 ranges / 512 KiB / 20 ms (`highlighter.rs:20-28`); line numbers up to 9 digits. No hard size refusal. **Recommendation**: our open path caps at about 5 MB or 50K lines and shows a "too large, open anyway?" read-only plain view (`language("text")` + `set_readonly(true)`); also refuse binary (NUL byte in first 8 KiB) and show a notice instead. Those thresholds are our policy, not kit's.

### 1.9 Replacing content while keeping cursor and scroll (agent edits the file on disk)
Relevant accessors: `selected_range() -> Range<usize>` :3775 (byte offsets), `is_selection_reversed()` :3783, `set_selected_range_with_direction(range, reversed, cx)` :3809 (clips to char boundaries, drops extra cursors), `scroll_offset() -> Point<Pixels>` :3717, `set_scroll_offset(Point<Pixels>, cx)` :3726 and `scroll_y_f64()`/`set_scroll_y_f64(f64, cx)` :3733/:3738 (applied **after the next layout**, i.e. deferred, clamped), `cursor_position() -> lsp_types::Position` :1743 (0-based line/char), `set_cursor_position(Position, window, cx)` :1751 (also focuses!), `visible_row_range()` :3712, `refresh(cx)` :1786.
```rust
// Reload: keep caret and scroll, drop undo (use replace_all instead to keep undo as one atomic step).
let (sel, rev, scroll) = state.read(cx).selected_range_info();   // our helper: (selected_range(), is_selection_reversed(), scroll_offset())
state.update(cx, |s, cx| {
    s.set_value(new_text, window, cx);                          // resets sel/scroll/undo, no Change event
    let max = s.text().len();
    s.set_selected_range_with_direction(sel.start.min(max)..sel.end.min(max), rev, cx);
    s.set_scroll_offset(scroll, cx);                            // deferred until next layout
});
```
Caveats:
- `set_selected_range*` runs `move_to`/`select_to`, which may queue a cursor-follow scroll that competes with `set_scroll_offset` on the next frame (INFERRED, not verified): test and, if it fights, set scroll one frame later via `window.on_next_frame`.
- Byte offsets are not stable across an external edit; for a better caret use `(line, column)` from `cursor_position()` and re-clamp.
- `replace_all(text, window, cx)` :1345 records one undo step (so Ctrl-Z can revert the reload) but also resets selection and scroll, so restore the same way.
- A minimal-diff replacement (replace only changed ranges, preserving folds, decorations, and scroll naturally) is not public: `replace_text_in_ranges` is `pub(crate)` (:4525). The public `EntityInputHandler::replace_text_in_range(Some(utf16_range), text, window, cx)` works but is rejected when the state is readonly/disabled (L4920-4928) and uses UTF-16 offsets (`range_to_utf16` is `pub(crate)`; compute from the Rope). INFERRED usable for a prefix/suffix-trimmed diff replace.
- `set_value` wipes tracked decorations whose range it overwrites (`adjust_for_edit` clips them, `decorations.rs:904-916` doc), so re-apply gutter/range decorations after a reload.
- Never call `set_value` while the user has unsaved edits without our own conflict prompt; the kit has no merge or external-change concept (**NOT FOUND**).

---------------------------------------------------------------------------

## 2. Find/replace in the editor

- **Built-in bar exists.** `EditorState::new` sets `searchable = true` (`state.rs:13897`). The bar is `SearchPanel` (`COMP/input/search.rs:60`, context `"SearchPanel"` :23/:332) rendered above the editor body by `Input::render_editor` (`COMP/input/input.rs:~556-575`): a search field, a replace field (replace mode), prev/next buttons, match count (`SearchSession::matcher.label()`), Replace and Replace All buttons.
- **Keys** (kit): `ctrl-f` -> `Search` (`state.rs:338`) calls `open_search(false)`; `ctrl-h` -> `Replace` (`:342`) calls `open_search(true)` (`editor/search.rs:~255-275`). Inside the bar: `enter` next, `shift-enter` previous (`search.rs:204-211`), `escape` closes and refocuses the editor (`:212`), `tab`/`shift-tab` cycle search<->replace (:216-246), `ctrl-h` toggles replace mode (:247).
- **Our `ctrl-f` never reaches it** because `editor::Find` is bound in our `Editor` context and the interceptor stops propagation. Handle `editor::Find` in our editor view:
```rust
.on_action(cx.listener(|this, _: &editor_actions::Find, window, cx| {
    this.state.update(cx, |s, cx| s.open_search(false, cx));   // BASE/input/editor/search.rs:104
}))
```
  `open_search` seeds the query with the current selection, advances `search_activation_revision` and the panel re-focuses and selects its field (doc at :97-103: call from an action, never from render). Add `editor::Replace` the same way with `open_search(true, cx)`. Programmatic, UI-less: `set_search_query(query, case_insensitive, cx)` :175, `next_search_match(cx) -> Option<Range<usize>>` :207, `previous_search_match` :216, `replace_current_search_match(&str, window, cx) -> bool` :227, `replace_all_search_matches(&str, window, cx) -> usize` :260, `close_search(cx)` :202, `search_session() -> &SearchSession` :136 (`.query`, `.matcher.matched_ranges()`, `.matcher.len()`, `.matcher.current_match_index()`, `.open`).
- **Limits**: matching is Aho-Corasick **substring only** (`SearchMatcher.query: Option<AhoCorasick>`, `editor/search.rs:13-17`; only `case_insensitive` toggle in the session). **Regex and whole-word search: NOT FOUND** (no UI toggle, no field). Case toggle button is in the panel (`search.rs` render; `SearchSession.case_insensitive` default true).
- **Disabling the built-in bar** (to drive our own UI): `EditorState::set_searchable(false, cx)` (`:13746`): `Search`/`Replace` then `cx.propagate()` (`editor/search.rs:~283`), but our interceptor already preempts them anyway.
- Replace is blocked when `readonly`/`disabled` (`is_replaceable()` :160); the panel hides replace UI then.

---------------------------------------------------------------------------

## 3. Read-only mode, diff decorations

- **Read-only**: two routes. Element: `Editor::new(&state).readonly(true)` (`COMP/input/editor.rs:93`; "keeps normal appearance, can be focused, selected, copied; rejects user edits"; `disabled(true)` greys it out instead). State: `EditorState::set_readonly(bool, cx)` :1491, `is_editable()` :1509. Programmatic `set_value`/`insert`/`replace` still work in readonly mode (`with_edits_allowed`, :1410-1420). Edit actions (backspace, enter, escape, paste, cut, undo, redo, indent) are only registered when editable (`state.rs:5514-5530`), so Esc is not consumed; copy, select-all, movement, and Search (if `searchable`) still work. Use `language("text")` for the binary-notice/too-large view.
- **Decoration primitives** (all on `EditorState`, `BASE/input/editor/decorations.rs`):
  - `create_decorations_collection(Vec<TextDecoration>, cx) -> TextDecorationCollection` :950 (`TextDecoration::new(range, HighlightStyle)` :210; `.set/.append/.clear`). Inline text styling (background, colour, underline).
  - `create_range_decorations_collection(Vec<RangeDecoration>, cx)` :918 (`RangeDecoration::new(range).with_style(Fill|Frame).with_color(Hsla)` :31-61): geometric fill/frame behind a byte range; no layout effect.
  - `create_gutter_decorations_collection(Vec<GutterDecoration>, cx)` :981, `GutterDecoration::new(range).with_color(..).with_folded_color(..)` :87-118; a 3 px strip before the line numbers ("such as added, modified, deleted lines in a version-control diff", doc :968-971); width `set_gutter_decorations_width(Pixels, cx)` :1030.
  - `create_overview_ruler_decorations_collection(..)` :1006 (`OverviewRulerDecoration::new(range).with_lane(OverviewRulerLane).with_color(..)`): marks on the scrollbar track.
  - Ranges are UTF-8 byte offsets and **track edits** (inserts at an edge do not grow them); collections live until `dispose()` or the editor drops. After `set_value` re-apply them.
  - `HighlightThemeStyle.status` has `created/modified/deleted` colours (`registry.rs:447-466`; `StatusColors::deleted(cx)` falls back to `error`) to colour them from the theme.
- **Better for Plan 4: the `Diff` component** (`COMP/diff/mod.rs`): "Readonly, virtualized patch display". `DiffFile::parse(patch: &str) -> Result<Vec<DiffFile>, DiffParseError>` (`diff/document.rs:437`; `parse_with(patch, DiffParseOptions)` :444; `.with_language(name)` :506; `is_binary()` :543, `is_truncated()` :548, `additions()/deletions()`), `DiffState::new(files, cx)` (`diff/state.rs:264`; `with_mode(DiffMode)`, `with_context_lines`, `with_syntax_highlighter(F)`, `set_files`, `set_mode`, `scroll_to_line(DiffLinePosition, cx)`, `set_file_collapsed`), `Diff::new(&Entity<DiffState>)` (`diff/mod.rs:264`) with `.line_number(bool)`, `.syntax_highlight(bool)`, `.soft_wrap(bool)`, `.hunk_separator(..)`, `.annotations(..)`, `.on_line_click(..)`, gutter markers and span highlights. Key context `"Diff"` with up/down/left/right/pageup/pagedown/home/end/shift-up/shift-down/ctrl-c/ctrl-a (`diff/mod.rs:70-100`). **`Diff` is not in `OURS`/`KIT_ALLOWED`**: add `"Diff"` to the allowlist if our bindings must work there. (Not read in depth: INFERRED to work with plain `git diff` output.)

---------------------------------------------------------------------------

## 4. A list component for a fuzzy file picker (10k+ items)

Both candidates are virtualized (render only the visible range):
- `Command` (the palette's widget): flattens rows and renders through `v_virtual_list` (`COMP/command/state.rs:1043`). Its filter is substring, so the palette already uses `filterable(false)` and rebuilds the whole `CommandItem` list per keystroke (`APP/palette/view.rs` doc L1-5). For 10k+ paths that rebuild allocates 10k items per key: acceptable for ~1k commands, wasteful for files.
- **`ListState<D: ListDelegate>` + `List`** (`COMP/list/`): rows are produced lazily by `render_item` only for the visible range (`list.rs:676-700`), item sizes come from a cached `RowsCache` (`list/cache.rs`) rebuilt when counts change. **Recommended for the file picker.**

API (shell map §7 already lists the trait; extra detail here):
- `ListDelegate` required: `type Item: Selectable + IntoElement` (use `ListItem`, `COMP/list/list_item.rs:27`, `ListItem::new(id).child(..).selected(bool).suffix(..)`), `items_count(&self, section, &App) -> usize` (`delegate.rs:35`), `render_item(&mut self, IndexPath, &mut Window, &mut Context<ListState<Self>>) -> Option<Self::Item>` (:42; **every row must have equal height**), `set_selected_index` (:119). Optional: `perform_search(&mut self, &str, window, cx) -> Task<()>` (:15), `confirm(secondary, window, cx)` (:139), `cancel` (:143), `sections_count`, `render_section_header` (:52, equal heights too), `render_empty`, `render_initial`, `loading`, `has_more`/`load_more`.
- `ListState::new(delegate, window, cx)` (`list.rs:110`) builds its own query `InputState`; `.searchable(true)` :148 shows it; `focus(&mut self, window, &mut App)` :181 (focuses the query field when searchable); `selected_index()` :219; `set_query(&str, window, cx)` :240; `scroll_to_item(IndexPath, ScrollStrategy, window, cx)` :264; `delegate()/delegate_mut()` :172/176. `List::new(&Entity<ListState<D>>)` :849 (+`.scrollbar_visible`, `.search_placeholder`). Events: `ListEvent::{Select(IndexPath), Confirm(IndexPath), Cancel}` (:46) via `cx.subscribe_in(&state, ..)`.
- Keys in context `"List"`: `escape` Cancel, `enter` Confirm, `ctrl-enter` Confirm{secondary}, `up`, `down` (`list.rs:26-44`). `IndexPath::new(row).section(s)` (`BASE/index_path.rs:39-48`). The query field adds `Input` context inside it.
- **Do fuzzy ranking in `perform_search` off the UI thread** and return the `Task` (the list awaits it, then re-measures):
```rust
fn perform_search(&mut self, q: &str, _w: &mut Window, cx: &mut Context<ListState<Self>>) -> Task<()> {
    let (q, all) = (q.to_string(), self.all.clone());          // all: Arc<Vec<PathBuf-like Arc<str>>>
    cx.spawn(async move |this, cx| {
        let ranked = cx.background_executor().spawn(async move { rank_paths(&q, &all) }).await; // Vec<u32> indices
        let _ = this.update(cx, |state, cx| { state.delegate_mut().ranked = ranked; cx.notify(); });
    })
}
// items_count = self.ranked.len(); render_item reads self.all[self.ranked[ix.row]]
```
  `Context<ListState<D>>::spawn` signature is `spawn(async move |WeakEntity<T>, &mut AsyncApp| ..) -> Task<R>` (`PRE/app/context.rs:225`; shell map §8). `perform_search` is also called with an empty query when the list opens (INFERRED: `start_search` on query change; `render_initial` can show recents).
- **Matcher**: our `palette/fuzzy.rs::rank` is O(items) per key, allocates a `Vec<char>` per candidate, and scores greedily (not best-alignment). Fine for ~10k on a background thread; not path-aware (no basename bonus). `nucleo`/`fuzzy-matcher`/`skim` are **absent** from `Cargo.lock`; adding `nucleo-matcher` is a new network dependency. INFERRED: write a basename-weighted variant of `fuzzy_score` first.
- Dialog hosting: same as the palette (`window.open_dialog`, create the `ListState` before opening, one-shot `Cell<bool>` to focus inside the builder; shell map §7, `APP/palette/view.rs:80-110`). In a dialog the `Dialog` context is on the stack, so our router already yields (overlay).
- Tree (explorer, for reference only): `gpui_component::tree::{tree, Tree, TreeState, TreeItem{id,label,children}}` (`COMP/tree.rs:18-68`, `BASE/tree.rs`), key context `"Tree"` (`BASE/tree.rs:18`), left/right bound for expand/collapse. Not read in depth.

---------------------------------------------------------------------------

## 5. Project search support

### 5.1 Crates already in the workspace `Cargo.lock`
Present: `ignore` 0.4.35 (via `globwalk`, i.e. rust-i18n build dependency, lock L1969, L3410), `globset` 0.4.22, `regex` 1.13.2, `regex-automata` 0.4.19, `aho-corasick` 1.1.5, `memchr` 2.8.3, `walkdir` 2.5.1, `notify` 8.2.2 (kit) and 9.0.0 (ms-config), `smol` 2.0.2, `async-channel` 2.5.0, `flume` 0.12.0, `futures` 0.3.34, `similar` 2.7.0, `encoding_rs` 0.8.44, `ropey` 2.0.0-beta.1.
**Absent**: `grep-searcher`, `grep-regex`, `grep-matcher`, `grep`, `nucleo*`, `fuzzy-matcher`, `crossbeam-channel`, `tree-sitter*`, `content_inspector`, `infer`, `imara-diff`. Only `ignore-0.4.35` is in the local registry cache (`ls` of `registry/src`: no `grep-*`), so the grep crates would need a network fetch.
Adding `ignore = "0.4"` to `ms-app` resolves to the locked 0.4.35 with no new download. Recommended minimal stack: **`ignore::WalkBuilder` + `regex::Regex` (or `regex::bytes`) + `memchr`**, scanning lines yourself; skip `grep-searcher` unless you want its binary detection and context lines (**INFERRED**, it does handle that; you can reproduce with a NUL check on the first 8 KiB). `similar` is available for Plan 4 diffs of in-memory text.

### 5.2 Background work streaming to the UI
Patterns (primitives in shell map §8; this is the search-specific composition):
```rust
// Controller entity owned by the search view; `task` field holds the search Task (dropping = cancel).
fn start(&mut self, query: String, root: PathBuf, cx: &mut Context<Self>) {
    self.results.clear(); self.cancel.store(true, Relaxed);                 // stop old walkers
    let cancel = Arc::new(AtomicBool::new(false)); self.cancel = cancel.clone();
    let (tx, rx) = smol::channel::bounded::<Vec<Hit>>(64);                  // batches, not single hits
    cx.background_executor().spawn(async move {                             // runs on the pool
        let re = regex::RegexBuilder::new(&query).case_insensitive(true).build();   // or escape() for literal
        ignore::WalkBuilder::new(root).build_parallel().run(|| { let tx = tx.clone(); let cancel = cancel.clone();
            Box::new(move |entry| { if cancel.load(Relaxed) { return ignore::WalkState::Quit }
                /* read file (cap size, skip binary), match lines, tx.send_blocking(batch) */ ignore::WalkState::Continue }) });
    }).detach();
    self.task = cx.spawn(async move |this, cx| {                            // main thread
        while let Ok(batch) = rx.recv().await {
            if this.update(cx, |t, cx| { t.results.extend(batch); cx.notify(); }).is_err() { break }
        }
    });
}
```
Notes:
- `BackgroundExecutor::spawn` needs `Send + 'static` futures; `build_parallel().run(..)` blocks its calling thread, which is acceptable inside the pool task but occupies one worker (INFERRED; use `std::thread::spawn` if you want the pool free).
- Use `try_send`/`send_blocking` from walker threads; `smol::channel` is already a transitive dependency and `ms-app` already lists `smol`. Precedent for thread -> channel -> `cx.spawn` is the theme-dir watcher (shell map §8).
- Coalesce: send `Vec<Hit>` batches (about 50-200 hits or 16 ms) and call `cx.notify()` once per batch; cap total hits (e.g. 5,000) and show "results truncated".
- Cancel on new keystroke: replace the `Task` field (dropping it cancels the foreground reader) **and** flip the `AtomicBool` the walker polls; a dropped background task is not interrupted if it is already inside a blocking walk.
- Respect `.gitignore` by default (`WalkBuilder` default), add `hidden(false)` toggle, skip files > about 2 MB and binary (NUL byte).

### 5.3 Results list UI (file:line rows)
Use the same `ListState`/`ListDelegate` (section 4) with **one section per file** and one row per hit:
- `sections_count` = files, `items_count(section)` = hits in that file; `render_section_header(section)` returns an `h_flex` with the relative path and a hit count (headers must be equal height); `render_item(IndexPath{section,row})` returns `ListItem::new(("hit", ix_flat)).child(div().flex().child(format!("{}:", line)).child(preview))` with the match span coloured via `StyledText::with_highlights` or three `div()`s (before / match / after).
- `confirm` (Enter/click; `ListEvent::Confirm(IndexPath)`) -> workspace opens the file and calls `EditorState::set_cursor_position(Position{line: line-1, character: col}, window, cx)` (:1751, 0-based, also focuses) then optionally `set_selected_range` over the match.
- Virtualization means only visible rows are built; with streaming appends call `cx.notify()` on the `ListState` entity (INFERRED: rows cache re-prepares when `items_count` changes, `list.rs:560-566`).
- Alternative if sections feel heavy: flat rows, each with the path+line prefix (simpler, more repetition).
- Placement: either a `Dialog` like the palette (transient) or a dock panel / `Sheet` (`window.open_sheet`, shell map §7) for a persistent results pane. A persistent panel owns its own key context; remember section 6.

---------------------------------------------------------------------------

## 6. Key contexts and our router allowlist (`APP/input_router.rs`)

Names that appear on the focus path with an editor or its helpers (all from source):

| Context string | Set by | When it appears |
|---|---|---|
| `Input mode=editor` (primary `Input`, `mode=editor`) | `BASE/input/editor/mod.rs:293` (replaces plain `Input` from `state.rs:5478`) | editor focused |
| `Input` (no mode) | `state.rs:5478` | single-line inputs: search/replace fields in the bar, `ListState` query, `CommandState` query, dialog fields |
| `SearchPanel` | `COMP/input/search.rs:23,332` | the find/replace bar and its two inputs |
| `List` | `COMP/list/list.rs:783` | file picker / results list |
| `Command` | `COMP/command/state.rs:29,951` | palette |
| `Dialog` | `BASE/dialog.rs:18,576` | any dialog (only when `keyboard` is on) |
| `PopupMenu` | `COMP/menu/popup_menu.rs:21,1617` | editor right-click menu |
| `Diff` | `COMP/diff/mod.rs:70` | diff viewer |
| `Tree` | `BASE/tree.rs:18` | explorer tree |
| `Root` | `BASE/root.rs:12,285` | always (already allowed) |

**Current behaviour** (`overlay_active`, `input_router.rs:50-55`): any named context outside `OURS = [Workspace, Editor, Terminal]` and `KIT_ALLOWED = [Root]` makes the router `Ignore` the key (except the palette toggle). With an editor focused the stack is `[os, Root, Workspace, ..., Editor(ours), Input mode=editor]`, so `Input` is flagged and **all of our bindings die inside the editor**. The existing test `palette_context_is_overlay` even uses `Input mode=editor` under `Dialog` (L~330), which remains correct because `Dialog` still flags.

**Proposed rule** (keep overlay detection by name, but exempt editor internals when an `Editor` ancestor exists):
```rust
pub fn overlay_active(ctx: &[KeyContext]) -> bool {
    let in_editor = ctx.iter().filter_map(primary).any(|n| n == "Editor");
    ctx.iter().any(|c| {
        let Some(n) = primary(c) else { return false };
        if OURS.contains(&n) || KIT_ALLOWED.contains(&n) { return false }
        // The editor body itself, and (policy choice) its find/replace bar.
        if in_editor && n == "Input" && c.get("mode").is_some_and(|m| m == "editor") { return false }
        if in_editor && matches!(n, "SearchPanel") { return false }          // optional
        true
    })
}
```
Decisions to make explicitly:
- Minimum: allow `Input mode=editor` only when an `Editor` context is also on the stack (so a stray kit editor in some dialog still counts as overlay; `Dialog` is on the stack there anyway).
- Find bar: while its field has focus the stack ends `... Editor, SearchPanel, Input`. If left as overlay, `ctrl-s`, `ctrl-p`, `ctrl-tab` do nothing until Esc. If exempted (`SearchPanel` + nested `Input`), our bindings work, but any user override on a **plain key** would hijack typing in the find field (all defaults have modifiers). Exempting nested `Input` requires `in_editor && has SearchPanel` logic, not a bare `Input` allow (that would unblock every palette/list field).
- `KIT_ALLOWED` stays `["Root"]`. Add `"Diff"` and `"Tree"` only if our bindings must work while those are focused (Plan 4/explorer).
- `PopupMenu`, `List`, `Command`, `Dialog`, `Popover*`: keep as overlays.
- `context_stack(ctx)` (L38-45) picks `Workspace`/`Editor`/`Terminal` by primary name only and is unaffected; `route` then resolves `["Workspace","Editor"]` against `default-keymap.json` blocks, i.e. the `Editor` block (`ctrl-f`) and the global block (`ctrl-p`, ...). After resolution unbound keys return `Route::Propagate` because `ours.last() != Some("Terminal")` (L~85), so typing, arrows, ctrl-c/v/z reach the kit's `Input` bindings. Verified by reading; add router tests for `["Root","Workspace","Editor","Input mode=editor"]` (not overlay), `["Root","Dialog","Input mode=editor"]` (overlay), and the find-bar stack.
- `Editor` context ownership: the wrapper view that renders `gpui_component::input::Editor` must call `.key_context("Editor")` on an **ancestor** div of the editor element (kit focuses the inner `Input` div; ancestors contribute to the path). Our `Editor` context is **not** set by kit. Without it, `ours` has no `Editor` and `editor::Find` would not resolve.
- Actions we dispatch by name (`cx.build_action`) land via `window.dispatch_action` on the focused element, so handlers go on our editor view's root div with `.on_action(cx.listener(..))`, same pattern as `terminal/view.rs:570-574`. If the find bar has focus, the bubbling path still includes our `Editor` ancestor (INFERRED), so `editor::Find` while in the bar re-invokes `open_search` (selects the field) as kit's own ctrl-f does.
- Registered kit actions that clash by name: kit defines `Copy`, `Paste`, `Undo`, `Redo`, `Search`, `Replace` in namespace `input` (`BASE/input/base/state.rs:~80-130`, `actions!(input, ..)`; `COMP/input/search.rs:25` also `actions!(input, [Tab])`). Ours are `terminal::Copy` etc., so no collision, but a user keymap string like `"input::Search"` would resolve to the kit's action via `build_action` (potentially handy: `editor::Find` could simply map to it, but the interceptor-swallows-it problem makes our own handler the cleaner path).

---------------------------------------------------------------------------

## 7. Gaps and risks, ranked

1. **Router overlay misclassification (HIGH, certain).** Editor focus = `Input mode=editor` => all app shortcuts silently disabled. Fix and tests in section 6 are mandatory for Plan 3's first task.
2. **No dirty flag / revision / external-change model (MEDIUM).** Save, close-with-unsaved prompts, and agent-edit reloads are entirely ours (sections 1.3, 1.9). Reload needs a save/restore of selection and scroll and the scroll-vs-cursor-follow race is unverified.
3. **Find is substring-only, no regex/whole-word; no Ctrl+D; no Ctrl-shift-z (MEDIUM).** If those matter, build our own bar over `set_search_query` and friends (the engine accepts only literal text; regex needs our own matcher) or accept the limits.
4. **Size and perf (MEDIUM).** Kit's own claim is about 50K lines; large-file behaviour was never measured (FINDINGS.md item 1 still "TO VERIFY"). We must cap/size-gate, binary-detect, and degrade to plain text.
5. **Build cost and theming of syntax (MEDIUM).** Tree-sitter grammars add C compile time and no tree-sitter crates are locked yet; `HighlightTheme` is `#[non_exhaustive]` with private fields, so syntax colours need serde construction and ms-theme has no syntax palette.
6. **Search crates (LOW-MEDIUM).** `grep-*` and fuzzy-matching crates are not available offline; `ignore` + `regex` are. The in-tree `fuzzy_score` is not path-aware.
7. **Unverified (LOW):** multi-cursor/column-select modifiers beyond what the spike's FINDINGS state; serde hex-colour parsing for `HighlightTheme`; whether `DiffFile::parse` accepts raw `git diff` output; focus-path behaviour for actions from the find bar; whether `Editor` inside our dock panel needs `track_focus` plumbing identical to `TerminalView` (the spike's `EditorPanel` just returned `Editor::new(&state).h_full()` and implemented `Focusable` on its own handle, so route focus to `state.read(cx).focus_handle(cx)` in `Focusable for EditorView` to make `TerminalRegistry`-style focus checks and dock focus work).
