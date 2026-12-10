# Plan 3 acceptance checklist (editor and search)

## How to run

```sh
cd ~/Personal/Projects/Codebases/ms-terminal-worktrees/plan-3-editor-search
cargo build --release -p ms-app
./target/release/ms-terminal
```

Config lives in `~/.config/ms-terminal/` (`settings.json`, `keymap.json`, `themes/`).
Tick each box only after observing the expected result. Items marked (optional) need a slow filesystem or an IME.
Workspace root = the directory ms-terminal was launched from. Launch it from `$T` (below) unless an item says otherwise.

## 0. Setup (run once, in a normal shell)

```sh
export T=$(mktemp -d /tmp/ms-p3.XXXXXX); cd "$T"
mkdir -p src docs sub
printf 'fn main() {\n    println!("hello");\n}\n' > src/main.rs
printf 'pub fn workspace_model() {}\nfn main_helper() {}\n' > src/workspace_model.rs
printf 'let main = 1;\nlet mane = 2;\nlet ma1n = 3;\n' > docs/regex.txt
printf 'line one\r\nline two\r\nline three\r\n' > crlf.txt
printf 'no trailing newline' > nonl.txt
printf 'secret\n' > mode0600.txt; chmod 600 mode0600.txt
printf 'real content\n' > real.txt; ln -s real.txt link.txt
head -c 4096 /dev/urandom > binary.bin
head -c 5000000 /dev/zero | tr '\0' 'a' > big.txt
printf 'caf\xe9 latin1\n' > latin1.txt
printf 'ignored needle\n' > ignored.log; echo '*.log' > .gitignore
printf 'needle one\nneedle two\n' > sub/needle.txt
printf 'agent target\nsecond line\n' > agent.txt
ls -l "$T"
```

Large tree for responsiveness: `~/.cargo/registry/src` (launch ms-terminal from there, `cd ~/.cargo/registry/src && /path/to/ms-terminal`). Check it exists: `ls ~/.cargo/registry/src | head`.

Launch: `cd "$T" && ~/Personal/Projects/Codebases/ms-terminal-worktrees/plan-3-editor-search/target/release/ms-terminal`

## 1. Editor basics

- [ ] Ctrl+Shift+P, type `Open Settings File`, Enter. Expect: a `settings.json` editor tab opens, highlighted as JSON (keys, strings, numbers in distinct colours).
- [ ] Type a character. Expect: tab title shows `name ●` (dirty dot) after about 150 ms; undo (Ctrl+Z) back to the saved text clears the dot.
- [ ] Type text, then Ctrl+S. Expect: dot clears; file on disk updated (`cat` it from a terminal); pressing Ctrl+S twice quickly does not error.
- [ ] Ctrl+F. Expect: find bar opens; typing a term highlights matches. Ctrl+H opens find with replace; replace works.
- [ ] Shift+Alt+Down. Expect: an extra cursor is added on the next line; typing edits both lines.
- [ ] Alt+Z. Expect: soft wrap toggles (default off); long line wraps and unwraps.
- [ ] Ctrl+Y (and Ctrl+Shift+Z) after an undo. Expect: redo works.
- [ ] Open the same file twice (Ctrl+P, `main.rs`, Enter, twice). Expect: second time focuses the existing tab, no duplicate.
- [ ] Open a Rust file (`src/main.rs`) and switch theme (Ctrl+Shift+P, Select Theme). Expect: editor colours and syntax highlighting follow the theme live.
- [ ] Open two terminals and two editors in different groups; Ctrl+Tab, Ctrl+Shift+Tab, Ctrl+Alt+arrows. Expect: focus cycles across editor and terminal tabs.
- [ ] Open `binary.bin` via Ctrl+P. Expect: a "binary file" notice tab, no crash, nothing editable.
- [ ] With the binary notice open, replace the fixture with plain text from another terminal. The same tab becomes editable and shows the new text. Repeat with focus in another tab and check that focus stays there.
- [ ] Open `big.txt` (5 MB) via Ctrl+P. Expect: "too large" notice (limit 4 MiB), no hang.
- [ ] Open `latin1.txt` via Ctrl+P. Expect: "not valid UTF-8" notice, file untouched.
- [ ] Open a ~3-4 MiB text file: `head -c 3500000 /dev/zero | tr '\0' 'b' > $T/med.txt`, then Ctrl+P, `med`. Expect: opens (synchronously; a brief hitch is acceptable, note it).
- [ ] Open `crlf.txt`, `nonl.txt`: Expect: content shown with no stray `^M` or odd characters.
- [ ] Look at tab strip: editor tabs each show their own close X (also on a single-tab group), and clicking X does not start a drag or select.
- [ ] Open an editor tab, then press Ctrl+Shift+P and Ctrl+P while the caret is in the text and while it is in the find bar. Expect: both still open (palette / picker); Ctrl+S saves and Ctrl+Tab switches tabs even from the find bar.

## 2. Ctrl+D & settings

- [ ] In `docs/regex.txt` place the caret in `let`, press Ctrl+D. Expect: the word is selected. Press again: next match is added (wraps around at the end); once all are selected, Ctrl+D does nothing. Type a replacement. Expect: all selections change.
- [ ] Press Ctrl+Shift+P and run **Toggle AutoSave**. Verify the enabled notification and that **Open Settings File** shows `"auto_save": true` inside the `editor` object. Edit another file, pause for one second and check its contents on disk. Change the setting to `false` and verify the next edit stays dirty until Ctrl+S.
- [ ] With AutoSave enabled, edit a file and immediately replace or delete it from another process. Verify the buffer stays open with its edits and a change or deletion banner, and the external version stays on disk.
- [ ] With an editor open on any file, edit `~/.config/ms-terminal/settings.json` to `"editor": {"soft_wrap": true}` and save. Expect: open editors wrap live.
- [ ] Set `"editor": {"tab_size": 8}` and `"line_numbers": false`, save. Expect: both apply live to open editors.
- [ ] Press Alt+Z to override wrap, then save a settings change that does not touch `soft_wrap`. Expect: the Alt+Z override persists.
- [ ] Write `"theme": "nope"` in settings.json. Expect: notification "Unknown theme 'nope' - using ms-dark". Restore afterwards.

## 3. Disk changes & unsaved work

- [ ] Open `settings.json` clean. From a terminal: `echo '{}' > ~/.config/ms-terminal/settings.json` (back it up first with `cp`). Expect: editor updates within about 0.5 s; caret stays on its line/column; scroll position unchanged; focus stays in the terminal.
- [ ] Open a long file, scroll far down, rewrite it from a terminal (`cat file > file.new && mv file.new file`). Expect: scroll offset restored (note any one-frame jump).
- [ ] Open `agent.txt`, type a character (dirty). From a terminal: `echo changed > $T/agent.txt`. Expect: a banner appears at the top with legible colours; "Reload (discard mine)" loads the disk text; "Keep mine" dismisses it and the next Ctrl+S saves without asking; a second external change shows the banner again.
- [ ] Dirty buffer, external rewrite, then Ctrl+S without touching the banner. Expect: Overwrite / Cancel dialog; Cancel is focused; Enter keeps the disk file; Tab reaches Overwrite; Escape cancels.
- [ ] Clean buffer, agent atomic replace: `printf 'new\n' > $T/n && mv $T/n $T/agent.txt`. Expect: buffer follows the disk with no "deleted" banner flash.
- [ ] Clean buffer, `rm $T/agent.txt`. Expect: "File deleted on disk" banner; Ctrl+S re-creates the file.
- [ ] Clean buffer, `rm` the file, then close the tab (X). Expect: unsaved-work prompt (deleted file counts as unsaved); Save re-creates it; Ctrl+Q does the same.
- [ ] Dirty buffer whose directory is removed (`rm -r $T/sub` with `sub/needle.txt` dirty), Ctrl+S. Expect: error notification, buffer stays dirty.
- [ ] Two dirty files, one changed on disk, then Ctrl+Q and Save All. Expect: asks per file for the changed one; Cancel there aborts the quit.
- [ ] Prompt visuals: Enter on a focused dialog button activates it; Escape returns focus to the previously focused tab; while a prompt is open, a second Ctrl+Q or Ctrl+Shift+P does nothing.
- [ ] (optional) Open a file on a slow or network filesystem. Expect: note any UI hitch on open (opening is synchronous, up to 4 MiB).

## 4. Open file picker

- [ ] In an editor press Ctrl+P. Expect: picker opens, query focused.
- [ ] In a terminal, change directories and press Ctrl+P. Choose a file from that directory and verify its contents in the editor. Repeat in another directory that has a file with the same name.
- [ ] Type `wsm`. Expect: `src/workspace_model.rs` is listed first. Enter. Expect: opens in the group focused before, caret in the editor.
- [ ] Open the same file again via the picker. Expect: the existing tab is focused.
- [ ] Type a query then Enter immediately. Expect: nothing opens until rows refresh (expected, harmless).
- [ ] Type `ignored`. Expect: `ignored.log` is not listed (`.gitignore` respected even without a git repo).
- [ ] Escape, click backdrop, and Ctrl+P again each close the picker and restore focus to where it was. With the picker open, Ctrl+Shift+P switches to the palette with focus restored first.
- [ ] Open the palette or an unsaved-work prompt, then Ctrl+P. Expect: nothing happens over a dialog.
- [ ] Look at the picker. Expect: padding, 320 px list, name + muted dir per row, selected-row highlight, footer when truncated, "Indexing..." on first open and instant on a second open within 30 s, no flash of "No matching files" with a warm cache.
- [ ] Launch from `~/.cargo/registry/src`, Ctrl+P, type quickly. Expect: UI stays responsive (typing, tab switching), results cap, no freeze.

## 5. Search in all files

- [ ] Ctrl+Shift+F. Expect: a Search tab opens in the focused group, query focused. Press it again: same tab focused. With a one-line selection in an editor, the query is prefilled with it; otherwise existing text is selected.
- [ ] From a terminal, `cd` into one of two sibling directories that contain the same search term in different files. Open Search in Files and submit the term. Verify only the first directory’s file appears. Leave the search tab open, change to the sibling in the terminal, then return to Search. Verify the same query now shows only the sibling’s file and opening the result goes to that file.
- [ ] Type `needle`, Enter. Expect: results grouped by file with header (path + count), `line:col` and the match in the accent colour; one line per row, uniform height; `ignored.log` absent.
- [ ] Press Down or Tab in the query. Expect: focus moves to results with first hit selected. Up/Down move; Escape returns to the query. Shift+Tab from the query reaches the toggles.
- [ ] Enter (or click) on a result. Expect: file opens at that line with the match selected.
- [ ] Click the `Aa` toggle repeatedly. Expect: cycles "Aa smart" -> "Aa match" -> "aa ignore" with tooltips and re-runs the search each time.
- [ ] Enable `.*`, search `ma.n` (in `docs/regex.txt`). Expect: 3 hits (`main`, `mane`, `ma1n`); with `.*` off, 0 hits. A bad regex such as `(` shows its error in red.
- [ ] Type in the query, including Ctrl+C and arrows. Expect: nothing reaches any terminal.
- [ ] While the query or results have focus: Ctrl+Tab, Ctrl+Alt+arrows, Ctrl+Shift+W, Ctrl+P, Ctrl+Shift+P all work.
- [ ] Close the Search tab with its X, middle-click and Ctrl+Shift+W. Expect: no prompt each time.
- [ ] Search `fn main` from the launched `$T`. Expect: status line reads singular/plural correctly; "(truncated)" appears when capped.
- [ ] Launch from `~/.cargo/registry/src`, search `fn main`, then change the query mid-search. Expect: UI stays responsive; the new search cancels the old; results capped.
- [ ] Look: row/section heights (22/26 px) fit the buffer font; scrollbar and selected-row highlight look right.

## 6. Terminal scrollback search

- [ ] In a terminal run `seq 1 5000`, press Ctrl+Alt+F, type `4242`, press Enter. Expect: view jumps to the line and highlights it (accent colour, readable).
- [ ] Press Enter again, then Shift+Enter. Expect: Enter goes to the older match, Shift+Enter to the newer match.
- [ ] Type a term and wait without pressing Enter. Expect: no search runs (Enter only). Search `zzzzqq` + Enter: status "No matches". Toggle `.*` on, search `(` + Enter: status "Invalid pattern". With `.*` off, `(` is searched literally.
- [ ] Press Escape. Expect: returns to the bottom and refocuses the terminal.
- [ ] Type, Ctrl+C, arrows, paste in the bar. Expect: none reach the shell; the terminal cursor shows unfocused while the bar has focus.
- [ ] Press Ctrl+Alt+F again with the bar open. Expect: input text is selected.
- [ ] While the terminal search bar has focus: Ctrl+Shift+W, Ctrl+Tab, Ctrl+Shift+T (new tab keeps group and cwd), splits, Ctrl+P (stays with terminal rules), Ctrl+Shift+F all act on that terminal. The palette opened from there lists terminal commands.
- [ ] Check bar position and looks, and highlight on selected/inverse text.

## 7. Hardening

- [ ] Force a spawn failure: `SHELL=/nonexistent ./target/release/ms-terminal`. Expect: no panic; the tab shows "Couldn't start a shell: <error>" and can be closed normally. (If the shell falls back, note it.)
- [ ] Open a tab running `trap '' HUP; sleep 100`, close it (Ctrl+Shift+W). Expect: UI returns immediately, no freeze; the child is gone shortly after (`pgrep -a sleep`).
- [ ] (optional) With an IME active, start a preedit and press Escape. Expect: preedit clears and no stuck underlined text.
- [ ] Unknown theme notification: see section 2.
- [ ] Run `printf '\e]7;file://otherhost/tmp\a'` then Ctrl+Shift+T. Expect: the new tab does NOT inherit `/tmp`. Run `printf '\e]7;file:///tmp\a'` then Ctrl+Shift+T: new tab starts in `/tmp`.
- [ ] Open the palette repeatedly and change fonts in settings. Expect: no stalls (the mono family lookup is cached; `fc-match` is not run per frame).

## 8. Review Focus, end to end

### 8.1 Agent rewrites an open file

- [ ] Clean buffer follows the disk: open `real.txt`, run `echo agent >> $T/real.txt`. Expect: text updates, no banner, caret stays.
- [ ] Dirty buffer is never overwritten silently: type in `agent.txt`, rewrite from a terminal. Expect: banner only; your text intact until you choose Reload.
- [ ] Save over a newer disk version asks first: Ctrl+S on the dirty buffer after the external change. Expect: Overwrite / Cancel dialog; Cancel leaves the disk file as the agent wrote it.
- [ ] Same-length rewrite within the same mtime tick: `printf 'AAAA\n' > $T/agent.txt; printf 'BBBB\n' > $T/agent.txt` quickly with a dirty buffer open. Expect: content change is still detected (banner).

### 8.2 Shortcuts inside the editor and its find bar

- [ ] In the editor text and in the open find bar: Ctrl+S saves, Ctrl+P opens the picker, Ctrl+Shift+P opens the palette, Ctrl+Tab switches tab, Ctrl+Alt+arrows move pane focus. Expect: all work in both places.

### 8.3 Round trips

- [ ] CRLF: open `crlf.txt`, add a character, save. Run `file $T/crlf.txt; od -c $T/crlf.txt | head`. Expect: still CRLF throughout.
- [ ] No trailing newline: open `nonl.txt`, edit, save. Run `tail -c 3 $T/nonl.txt | od -c`. Expect: no `\n` added.
- [ ] Symlink: open `link.txt`, edit, save. Run `ls -l $T/link.txt $T/real.txt`. Expect: `link.txt` is still a symlink to `real.txt`; the edit is in `real.txt`.
- [ ] File mode: open `mode0600.txt`, edit, save. Run `stat -c '%a' $T/mode0600.txt`. Expect: `600`.
- [ ] No leftovers: `ls -a $T`. Expect: no stray temp files after saves.

### 8.4 Huge repo responsiveness

- [ ] Launch from `~/.cargo/registry/src` and exercise picker (section 4) and search (section 5) while typing and switching tabs. Expect: UI never freezes; both cancel on query change; results capped.

### 8.5 Unsaved work on quit or close

For each path below make a dirty buffer first (type in `agent.txt`). Expect: a Save / Discard / Cancel prompt every time, and Cancel keeps the app and buffer.

- [ ] Ctrl+Q from the editor.
- [ ] With a dirty editor, open the file picker and press Ctrl+Q twice. Only one save prompt should appear. Press Escape and type in the editor. Verify the earlier edit is intact and the file on disk is unchanged.
- [ ] Repeat with the command palette and the title-bar X. Click Cancel and verify typing resumes in the dirty editor. Repeat with Save All and verify the edit on disk after exit. On a fresh edit repeat with Discard All and verify the previous contents remain on disk.
- [ ] Title-bar X (click it). With no dirty buffer the app closes at once; minimize, maximize and dragging still work.
- [ ] Compositor close: Super+W (or `hyprctl dispatch killactive` from another terminal).
- [ ] Ctrl+Shift+W on the editor tab.
- [ ] The editor tab's own X.
- [ ] Middle-click on the editor tab.
- [ ] Closing the last tab when it is the dirty editor.
- [ ] Shell exit: with a dirty editor open, run `exit` in the last terminal. Expect: the app does not discard the buffer silently (the editor tab keeps it alive or a prompt appears).
- [ ] Discard actually discards and Save actually saves, verified with `cat`.
- [ ] Quit rules: close every terminal/editor tab with only a Search tab left. Expect: the app quits (a lone Search tab does not keep it open). `exit` in the last terminal while an editor tab is open: the app stays open.

## Known limits (not checkboxes)

- Scrollback search cost grows with `scrollback_lines` (about 22 ms at 10k lines in release; up to 1M is slow). It runs on the UI thread.
- Unsaved edits are lost on SIGKILL or SIGTERM (no backup/recovery).
- Opening a file is synchronous (up to 4 MiB), so a slow filesystem can hitch the UI.
- Mixed line endings are normalised on save; hardlinks and xattrs are not preserved; find/replace is substring-only.
