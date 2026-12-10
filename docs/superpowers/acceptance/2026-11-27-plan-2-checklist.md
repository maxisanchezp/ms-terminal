# Plan 2 acceptance checklist

## How to run

```sh
cd ms-terminal-worktrees/plan-2-app-shell
cargo build --release -p ms-app
./target/release/ms-terminal
```

Config lives in `~/.config/ms-terminal/` (`settings.json`, `keymap.json`, `themes/`) and is created on demand.
Tick each box only after observing the expected result.

## 1. Launch & look

- [ ] Start `./target/release/ms-terminal`. Expect: window is dark from the very first frame (no light flash); dark title bar with "ms-terminal" legible; min/max/close work; dragging the title bar moves the window.
- [ ] Look at every surface (title bar, tabs, panes, palette, notifications, dialogs, scrollbars). Expect: no light-coloured surface anywhere.
- [ ] Look at the shell prompt. Expect: rendered in the resolved monospace font (not a proportional UI font) with correct colours.
- [ ] Run `ls --color`. Expect: colours match the theme.
- [ ] Focus and unfocus the window. Expect: cursor is a filled block with the glyph visible when focused, a hollow outline when unfocused.
- [ ] Inspect underlined text and coloured backgrounds. Expect: underline sits at the right position; no seams between background quads.
- [ ] Run `printf '\e]0;hello\a'`. Expect: window title becomes "hello"; title follows the focused tab.

## 2. Typing & keys

- [ ] Type plain letters and Shift+letters, including key repeat. Expect: each types exactly once (no doubles, none missing).
- [ ] In zsh press Tab once on a partial command. Expect: completion works; focus does not jump.
- [ ] Run `sleep 10`, then press Ctrl+C. Expect: it is interrupted.
- [ ] Press Up / Down in the shell to recall history. Ctrl+P opens the file picker.
- [ ] Use arrows, Alt+B and Alt+F. Expect: cursor and word movement work.
- [ ] Press Ctrl+Q in the terminal. Expect: shell receives ^Q, the app does not quit (Ctrl+Q quits only outside a terminal context).
- [ ] Run `cat -v`, press Shift+Tab, then Ctrl+F, then Ctrl+C to leave. Expect: `^[[Z` and `^F` are printed (both keys reach the program).
- [ ] Type é via a dead key (`'` then `e` on a US-intl layout) or Compose. Expect: exactly one é, with no stray `'`; underlined preedit shows at the cursor and the IME popup sits at the cursor (Wayland and X11).
- [ ] Run `echo '🚀 日本語'`. Expect: emoji and CJK render correctly, wide characters take two cells.

## 3. Mouse & selection

- [ ] Drag to select text, then Ctrl+Shift+C, then Ctrl+Shift+V at the prompt. Expect: copied and pasted (bracketed paste in zsh).
- [ ] Double-click a word, triple-click a line, single-click, drag. Expect: word / line selected; single click clears; drag extends.
- [ ] Select text, then middle-click. Expect: selection sets PRIMARY and middle-click pastes it.
- [ ] Run `printf '\e]8;;https://example.com\e\\link\e]8;;\e\\\n'` and Ctrl+click `link`. Expect: opens https://example.com; non-http/https/file schemes are ignored.
- [ ] Scroll the wheel over scrollback. Expect: up = history, correct direction on Wayland and X11.
- [ ] Scroll the wheel inside `htop` and `lazygit`. Expect: wheel works in both.
- [ ] Place a terminal and a text editor side by side. In each pane, use Ctrl+= and Ctrl+- to choose a different font size. Each shortcut changes only panes of the focused type. Ctrl+0 restores that type's configured size. Terminal grids resize with their font. Both sizes stay within 6..72.
- [ ] With two terminal tabs in different directories, switch between them and use `cd` and `cd ..`. The explorer follows the last focused terminal. The Git panel shows the repository containing that directory, including a nested repository, or its no-repository state.

## 4. Tabs & splits

- [ ] Ctrl+Shift+T. Expect: new tab (inherits cwd if the shell emits OSC 7).
- [ ] Ctrl+Shift+W. Expect: tab closes.
- [ ] Ctrl+Shift+D (and the split keys per the default keymap). Expect: pane splits.
- [ ] Ctrl+Tab / Ctrl+Shift+Tab. Expect: cycle tabs.
- [ ] Ctrl+Alt+arrows. Expect: pane focus moves.
- [ ] Open three tabs, run `exit` in one. Expect: only that tab closes, focus goes to a neighbour; exiting the last tab quits.
- [ ] Activate a non-first group, then add a tab. Expect: the first group keeps its shown tab.
- [ ] Split repeatedly, then drag a pane very small. Expect: no panic.
- [ ] Change a tab title via OSC title. Expect: tab title updates.
- [ ] With two terminal tabs, right-click the inactive tab label and choose Rename Terminal Tab. Enter a name and verify only that tab changes. Focus it and send a new OSC title; the custom label should stay. Use Ctrl+Shift+P → Rename Terminal Tab, clear the field, and press Enter to restore the latest shell title. Escape should leave a name unchanged.
- [ ] Resize the window (also very small), then `tput cols`. Expect: value changes with the window; shell reflows.
- [ ] Run a sync-output TUI. Expect: no freeze.
- [ ] Run `printf '\e[?2026hX'; sleep 2`. Expect: X appears within about 1 s without further output.
- [ ] Open three tabs; in a background (non-focused) tab run `exit` (e.g. via a second window or `kill -HUP` of its shell). Expect: only that tab closes; the others and focus are untouched.
- [ ] Run `echo bye; exit`. Expect: `bye` is visible before the tab closes (or the tab closes only after drawing it).
- [ ] Split, then drag the divider until a pane is only a column or two wide, then also try a one-row pane. Expect: no crash; content stays intact after widening again.

## 5. Palette & themes

- [ ] Ctrl+Shift+P from a terminal. Expect: palette opens, query box focused; terminal gets no stray bytes.
- [ ] Type `spr`. Expect: Split Right ranks first.
- [ ] Look at command rows. Expect: shortcuts right-aligned (e.g. `Ctrl+Shift+E`).
- [ ] Press Enter on a command. Expect: it runs and focus returns to the terminal.
- [ ] Press Escape. Expect: first Escape clears a non-empty query, second closes; focus returns to the terminal.
- [ ] Run "Select Theme". Expect: palette closes and theme list opens with no stacking or glitch.
- [ ] Type `mid` in the theme picker. Expect: ms-midnight previews live. Note whether the first highlight previews the first theme at open (harmless).
- [ ] In the theme picker press Escape. Expect: original theme reverts. Enter keeps the theme.
- [ ] In the theme picker: (a) click dialog padding then Escape, (b) Ctrl+Shift+P to toggle closed, (c) in command mode click the backdrop. Expect: each reverts a previewed theme (may lag a few frames).
- [ ] With the palette open, press Ctrl+Shift+P. Expect: the palette closes and a previewed theme reverts; focus returns to the terminal.
- [ ] Open the palette, then make the terminal exit (e.g. `sleep 3; exit` typed before opening) while it is open, then press Escape. Expect: focus lands on another live terminal and typing works.
- [ ] Open the palette many times (optional). Expect: memory does not grow (no leak).

## 6. Live config

- [ ] Rebind palette to `ctrl-shift-k` in `~/.config/ms-terminal/keymap.json`. Expect: works without restart.
- [ ] Bind a bad id, e.g. `"ctrl-k": "nope::X"`. Expect: "Unknown command" notification.
- [ ] Break the JSON in keymap or settings. Expect: notification, old bindings keep working.
- [ ] Change `terminal_font_size` in `settings.json`. Expect: terminals resize live.
- [ ] Select a user theme from `themes/`, then break that theme's JSON (e.g. save `{`) and also try saving an empty file. Expect: a notification names the file; the active theme and colours stay unchanged.
- [ ] Pick a theme in the palette, quit and relaunch. Expect: theme persisted.
- [ ] Zoom the font, then pick a theme. Expect: zoom survives the settings write.
- [ ] Copy `ms-dark.json` to `~/.config/ms-terminal/themes/` under a new name. Expect: shows in Select Theme.
- [ ] Introduce a startup error (broken settings) and relaunch. Expect: notification appears on the first frame and looks right.

## 7. Terminal floor & TUIs

- [ ] Run `printf '\x1b[38;2;255;100;0mTRUECOLOR\x1b[0m\n'`. Expect: orange text, smooth truecolor.
- [ ] Run `htop`. Expect: layout correct (wide chars, bold, inverse).
- [ ] Run `lazygit`. Expect: renders and responds correctly.
- [ ] Run Claude Code. Expect: renders and behaves correctly.
- [ ] Run Codex. Expect: renders and behaves correctly.
- [ ] Run OpenCode. Expect: renders and behaves correctly.
- [ ] Look at the title bar, tab strip and every dialog once more. Expect: no light-coloured surface anywhere.

## 8. Performance vs Ghostty

- [ ] Run `yes "lorem ipsum dolor sit amet" | head -c 50000000 > /tmp/big50.txt`, then `time cat /tmp/big50.txt` in ms-terminal and in Ghostty. Expect: not noticeably slower than Ghostty (if it is, `snapshot()` dirty-row optimisation is needed).
- [ ] Type quickly and hold keys down in both terminals. Expect: typing latency feels comparable to Ghostty.
- [ ] Scroll scrollback after the `cat`. Expect: smooth, no stalls.
