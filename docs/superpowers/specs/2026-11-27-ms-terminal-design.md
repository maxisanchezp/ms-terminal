# ms-terminal — Design (v1)

Date: 2026-11-27
Status: Draft, pending author approval

## 1. Intent

The author's daily workflow is Ghostty (terminal) + Zed (editor). With AI coding agents (Claude Code, Codex, OpenCode) now doing most of the code writing, the editor is opened far less, but still needed for reading, reviewing and small fixes. Switching apps for that is friction.

ms-terminal is a lightweight, GPU-rendered Rust terminal for Linux whose primary job is to be an excellent terminal for running coding agents, with a "good enough" built-in code editor, file explorer, git panel and an AI usage stats tab, so the user never has to leave it during an agent-driven session.

Inspirations: Zed (look, feel, keybindings, editor behaviour), Ghostty (terminal quality and speed), Terax (the idea of a terminal-first, AI-era dev environment).

## 2. Goals (v1)

1. A fast, correct terminal emulator with tabs and splits, comfortable for long-running TUI agents (Claude Code, Codex, OpenCode).
2. A built-in code editor with standard (non-modal) editing behaviour, covering only what is needed to avoid leaving the terminal:
   - open files in tabs, save, undo/redo
   - syntax highlighting (tree-sitter)
   - find / replace in file
   - multi-cursor
   - Zed's default text-editing shortcuts
3. Sidebar file explorer (tree view of the project directory, open file on click/enter, live refresh on file system changes).
4. Sidebar git panel: list changed files, view diff of a file, stage/unstage files, commit with a message, push.
5. Project-wide search (search in all files) with results that open in the editor.
6. Fuzzy "open file" picker.
7. Command palette listing every command with its current shortcut.
8. Fully remappable keyboard shortcuts.
9. Themes: ship several polished themes; user can switch at runtime and add their own.
10. AI usage tab: read-only stats for Claude Code, Codex and OpenCode.

### Default shortcuts (all remappable)

| Shortcut | Action |
|---|---|
| Ctrl+Shift+P | Command palette |
| Ctrl+F | Search in current file |
| Ctrl+Shift+F | Search in all files |
| Ctrl+P | Open file (fuzzy picker) |
| Ctrl+Shift+E | Toggle sidebar: file explorer |
| Ctrl+Shift+G | Toggle sidebar: git panel |

Other defaults follow Zed's Linux defaults where an equivalent action exists (builder's call).

## 3. Non-goals (v1)

- Vim / modal editing (possible future addition if there is demand).
- Language servers (go-to-definition, diagnostics, completion). Explicitly deferred.
- A built-in AI agent or chat panel. Agents run in the terminal as normal CLI tools.
- Git history graph, branch management UI, merge-conflict UI, hunk-level staging.
- macOS and Windows builds. Linux only for v1; ports come once the terminal is solid.
- Plugin/extension system.
- Antigravity usage support (planned "later, if feasible"; see §7.5).
- Remote/SSH workspaces, collaboration.

## 4. Anti-goals (would make v1 a failure even if it technically works)

- The terminal feels slower, laggier or less correct than Ghostty when running agent TUIs. The terminal is the product; everything else is secondary.
- Any shortcut that cannot be remapped.
- An ugly or "developer-placeholder" UI. Visual quality matters; a small performance cost for polish is acceptable.
- Usage tab sending data anywhere or requiring logins by default.
- Vim-style behaviour leaking into the default editing experience.

## 5. Constraints

- Language: Rust.
- Platform: Linux only (author runs Omarchy / Hyprland, i.e. Wayland). X11 support is nice-to-have, not required.
- Greenfield: empty repository.
- The author tests everything manually on their own Linux machine.

## 6. Approaches considered

| | Approach | Trade-off | Verdict |
|---|---|---|---|
| A | Native GPU app on **GPUI** (Zed's UI framework) via **gpui-kit** (formerly gpui-component), terminal emulation via **alacritty_terminal** | Same foundation as Zed → look, feel and performance match the inspiration. gpui-kit ships a code editor (tree-sitter, stated stable at 200K lines), dock/panels, tabs, theming. Cost: GPUI is pre-1.0, API churn, thin docs; file tree, git panel and keymap layer are ours to build; multi-cursor support in the editor unconfirmed. | **Chosen** |
| B | Tauri + web frontend (xterm.js, CodeMirror), Terax's approach | Fastest to build, easy to make pretty. On Linux the webview is WebKitGTK, known for weak WebGL performance and jank — hurts the terminal most. Higher memory. Conflicts with "performance is key". | Rejected |
| C | Native with iced or egui | More stable APIs than GPUI, but primitive text editing (we'd build most of the editor) and harder to reach Zed-level polish. More work, worse result. | Rejected |

Terminal engine: libghostty was considered and deferred (early, Zig, unstable API). The terminal engine sits behind an internal interface so it can be swapped later.

## 7. Decided design

### 7.1 Stack

- UI: GPUI through `gpui-kit` (crates.io, which pins its own GPUI snapshot).
- Terminal emulation: `alacritty_terminal` (VT parsing, grid, scrollback), rendered by our own GPUI element, PTY spawned via the crate's PTY support or `portable-pty` (builder's call).
- Editor: gpui-kit's code editor component with tree-sitter highlighting. If multi-cursor is missing, it is added on top or upstreamed (builder decides how).
- Git: a Rust git library (`git2` or `gix`) for status/diff/stage/commit; push may shell out to `git push` to reuse the user's existing credentials/SSH setup (builder's call).
- Search: ripgrep's libraries (`grep-searcher`, `ignore`) for project search, respecting `.gitignore`.
- File watching: `notify`.

### 7.2 Layout

```
┌──────────────────────────────────────────────────────────────┐
│ [tab: zsh] [tab: claude] [tab: main.rs] [tab: AI Usage]   +  │
├────────────┬─────────────────────────────────────────────────┤
│ SIDEBAR    │                                                 │
│ (Explorer  │   Active tab content: terminal, editor,         │
│  or Git)   │   or AI usage. Splits allowed.                  │
│            │                                                 │
│ toggled by │                                                 │
│ Ctrl+Sh+E  │                                                 │
│ / Ctrl+Sh+G│                                                 │
└────────────┴─────────────────────────────────────────────────┘
```

- One window = one workspace rooted at a directory (the directory the app was launched in, or the shell's cwd).
- The central area holds tabs of mixed kind: terminal, editor, AI usage. Tabs can be split horizontally/vertically.
- The sidebar is a single left panel that shows either the file explorer or the git panel; the shortcut for the panel already shown hides the sidebar.
- On launch with no previous state: one terminal tab, sidebar hidden.

### 7.3 Keybindings and configuration

- All actions are named commands (e.g. `workspace::ToggleExplorer`). The command palette, menus and keymap all reference the same command registry, so anything in the palette is bindable.
- Keymap stored in a user-editable file under `~/.config/ms-terminal/` (format: JSON with Zed-style contexts, so bindings can differ between terminal, editor and global contexts; builder may pick TOML if it fits better — Zed-like familiarity is the aim).
- A command palette entry opens the keymap file in the built-in editor; changes hot-reload.
- Defaults ship in the binary; the user file only contains overrides.
- **Terminal context (author's decision):** when a terminal tab has focus, Ctrl+P and Ctrl+F are passed through to the program running in the terminal (shell history / cursor movement, agent TUIs). The Ctrl+Shift defaults (palette, search all files, explorer, git) work in every context. In the editor context all six defaults apply as listed in §2. Terminal scrollback search is available from the command palette; its default binding is the builder's call but must not collide with the above.
- Settings (theme, font, font size, etc.) live in a sibling settings file with the same hot-reload behaviour.

### 7.4 Themes

- **Dark only (author's decision, 2026-11-27).** Ship a handful of polished *dark* themes covering UI chrome, editor syntax and the 16-colour terminal palette; no bundled light theme. The default theme (`ms-dark`) applies to the whole window, including gpui-kit components (whose own default is light and must be overridden at startup). Users may still add their own theme files.
- Theme files live in `~/.config/ms-terminal/themes/`; switching is instant via the command palette.
- Theme format follows gpui-kit's theme schema, extended with terminal palette colours.

### 7.5 AI usage tab

Read-only, local-only by default. One provider module per tool behind a common interface, so new tools can be added without touching the others.

| Tool | Data source (verified on author's machine) | What we can show |
|---|---|---|
| Claude Code | `~/.claude/projects/**/*.jsonl` — per-message model and token usage | Tokens by model / day / project |
| Codex | `~/.codex/sessions/**/*.jsonl` — `token_count` events, including `rate_limits` (used %, window, reset time) | Tokens, **limits** |
| OpenCode | SQLite at `~/.local/share/opencode/opencode.db` (`message`, `session`, ... tables) | Tokens by model |

- No cost is shown, estimated or stored (author decision 2026-12-05): the tab reports tokens and limits only, so no price table is bundled.
- Claude Code 5-hour/weekly limits are not in the local logs. An **opt-in** setting (`usage.claude_limits_opt_in` in `settings.json`) enables calling the same undocumented endpoint Claude Code's `/usage` uses, with the credentials Claude Code already stores; labelled "unofficial, may break". Off by default.
- Views: summary per tool (today / 7 days / 30 days), breakdown by model, daily chart, limits with reset countdown where available.
- Refreshes when the tab is opened and on file changes; never blocks the UI.

#### Antigravity (later)

Local state exists in `~/.gemini/antigravity` (protobuf state, conversation files) but no usage numbers were found. Investigate after v1.

### 7.6 Additional decisions (Claude's calls, pending author review)

These were settled during design review; each is a proposal the author can override.

1. **Foundation spike gate.** The plan starts with a throwaway spike: one GPUI window via gpui-kit containing a custom terminal element (alacritty_terminal), a gpui-kit editor tab, tabs and a split. Go/no-go on: terminal rendering performance, editor usability, multi-cursor availability. Fallback if gpui-kit fails: stay on raw GPUI (depending on a Zed git revision is acceptable) and build the missing pieces; do not switch to approach B or C without returning to the author.
2. **Editor "good enough" line.** UTF-8 only (other encodings: show a read-only notice). Soft wrap toggle. Large files handled by the component's own limits; files over a size threshold or binary files open as a read-only notice instead of the editor. Git diff view is **inline, read-only**, rendered with the same editor component if feasible.
3. **Terminal feature floor** (what agent TUIs need): truecolor, mouse reporting, bracketed paste, synchronized output, OSC 8 hyperlinks, OSC 52 clipboard, OSC 7 cwd reporting, IME input, font fallback including emoji, scrollback search. Ligatures and kitty graphics protocol: out of v1. Kitty keyboard protocol: nice-to-have, added if an agent TUI needs it. Acceptance TUIs: Claude Code, Codex, OpenCode, htop, lazygit. Performance bar: input latency and large-output throughput (`cat` of a large file) measured side by side with Ghostty on the author's machine; must not be noticeably worse.
4. **Workspace root.** Fixed per window: the launch directory. Explorer, git panel, open-file picker and project search all use it. A command "Open Folder" changes it. Terminal tabs may `cd` anywhere without affecting the root. Multiple windows are independent processes-or-windows (builder's call); no single-instance requirement.
5. **Session restore.** Not in v1. Every launch starts with one terminal tab, sidebar hidden.
6. **Files changed on disk** (agents editing files open in the editor — the core use case): if the buffer has no unsaved changes, reload silently, preserving cursor/scroll where possible. If it has unsaved changes, show a non-blocking banner offering "Reload (discard mine)" or "Keep mine". Closing a tab or quitting with unsaved buffers asks to save/discard/cancel.
7. **Explorer file operations.** Create file, create folder, rename, delete (to trash). No drag-and-drop in v1.
8. **Git scope and library.** Status (including untracked files), inline diff, stage/unstage file, discard changes in a file (with confirmation), commit, amend last commit, fetch, pull, push. Read operations (status, diff) via `gix` or `git2`; write operations (commit, push, pull, fetch) shell out to the `git` CLI so hooks, signing and the user's credentials/SSH agent work unchanged. Failures show git's stderr in a panel; operations needing an interactive TTY prompt are reported with a hint to run them in a terminal tab.
9. **Packaging and platform.** Built from source with `cargo`; an AUR `PKGBUILD` once v1 is usable. Wayland + Vulkan required; X11 best-effort; on GPU init failure, print a clear error and exit. Client-side window decorations styled by the active theme.

## 8. Left to the builder

- Crate structure and module boundaries (expected: separate crates/modules for terminal core, editor glue, git, search, usage providers, app shell, so core logic is unit-testable without the UI).
- PTY library, git library, exact config file format (within §7.3's aim).
- Remaining default shortcuts beyond the six listed (follow Zed's Linux defaults).
- Which themes to ship.
- ~~Price table source and update mechanism.~~ Not needed: cost was dropped (§7.5).
- Testing strategy (Strict TDD is the author's default for logic; UI verified manually by the author).

## 9. Open questions

None. All design-review questions were resolved (see §7.3 and §7.6).
