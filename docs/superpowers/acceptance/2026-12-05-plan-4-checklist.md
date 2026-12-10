# Plan 4 acceptance checklist (explorer, git panel, diff tab, Open Folder)

## How to run

```sh
cd ~/Personal/Projects/Codebases/ms-terminal-worktrees/plan-4-explorer-git
cargo build --release -p ms-app
./target/release/ms-terminal
```

Config lives in `~/.config/ms-terminal/` (`settings.json`, `keymap.json`, `themes/`).
Tick each box only after observing the expected result. Items marked (optional) need network access or a second filesystem.
Workspace root = the directory ms-terminal was launched from. Launch it from `$T` (below) unless an item says otherwise.
`git` must be on `PATH`. The Plan 3 checklist is still pending and is linked in section 13.

Shortcuts used here: Ctrl+Shift+E (explorer), Ctrl+Shift+G (git panel), Ctrl+Shift+P (palette), Ctrl+P (file picker), Ctrl+Shift+F (search), Ctrl+Shift+T (new terminal).
Explorer keys (only while the explorer has focus): `a` new file, Shift+A new folder, F2 rename, Delete move to trash, Right expand, Left collapse, Enter or click open / toggle.

## 0. Setup (run once, in a normal shell)

```sh
# A local bare remote, the workspace repo with origin + upstream, and odd states.
export R=$(mktemp -d /tmp/ms-p4-remote.XXXXXX); git init -q --bare -b main "$R"
export T=$(mktemp -d /tmp/ms-p4.XXXXXX); cd "$T"
git init -q -b main
git config user.name tester; git config user.email tester@example.com
git remote add origin "$R"
mkdir -p src docs
printf 'fn main() {}\n' > src/main.rs
printf 'pub fn lib() {}\n' > src/lib.rs
printf 'readme\n' > docs/readme.md
printf 'one\ntwo\nthree\n' > notes.txt
printf 'to be renamed\n' > old-name.txt
printf 'star file\n' > '*'
printf 'other file\n' > other.txt
printf 'spaced\n' > 'my file.txt'
seq 1 400 > long.txt
printf 'target/\n' > .gitignore
git add -A && git commit -q -m "initial" && git push -q -u origin main

# Working-tree state: staged add, staged rename, unstaged edits, untracked, ignored.
printf 'staged addition\n' > staged-new.txt; git add staged-new.txt
git mv old-name.txt renamed.txt
printf 'one\ntwo changed\nthree\n' > notes.txt
printf 'star changed\n' > '*'
printf 'other changed\n' > other.txt
printf 'spaced changed\n' > 'my file.txt'
seq 1 400 | sed 's/$/ edited/' > long.txt
printf 'untracked\n' > untracked.txt
mkdir untracked-dir; printf 'inner\n' > untracked-dir/inner.txt
mkdir -p target/debug/deps; printf 'artifact\n' > target/debug/app; printf 'n\n' > target/debug/deps/dep.rlib; printf 'n\n' > target/note.txt
# Odd names: newline, quote, non-UTF-8 byte.
printf 'x\n' > "$(printf 'new\nline.txt')"
printf 'x\n' > "q'uote.txt"
printf 'x\n' > "$(printf 'bad\377.txt')"
git status --short

# A fresh `git init` (no commits), a non-repo folder, and a second non-repo for Open Folder.
export F=$(mktemp -d /tmp/ms-p4-fresh.XXXXXX); git -C "$F" init -q -b main
export N=$(mktemp -d /tmp/ms-p4-norepo.XXXXXX); printf 'plain\n' > "$N/plain.txt"; mkdir "$N/sub"

# A repo whose origin hangs (unroutable address), for Cancel.
export H=$(mktemp -d /tmp/ms-p4-hung.XXXXXX); git -C "$H" init -q -b main
git -C "$H" remote add origin ssh://10.255.255.1/x.git
printf 'a\n' > "$H/a.txt"; git -C "$H" add -A; git -C "$H" -c user.name=t -c user.email=t@e.x commit -q -m init

# (optional, needs network) a repo whose origin is an HTTPS URL that wants credentials.
export C=$(mktemp -d /tmp/ms-p4-creds.XXXXXX); git -C "$C" init -q -b main
git -C "$C" remote add origin https://github.com/ms-terminal-acceptance/does-not-exist-private.git
printf 'a\n' > "$C/a.txt"; git -C "$C" add -A; git -C "$C" -c user.name=t -c user.email=t@e.x commit -q -m init

echo "T=$T R=$R F=$F N=$N H=$H C=$C"
```

Launch: `cd "$T" && ~/Personal/Projects/Codebases/ms-terminal-worktrees/plan-4-explorer-git/target/release/ms-terminal`

Look at the Trash: `ls -la ~/.local/share/Trash/files ~/.local/share/Trash/info` (or `$XDG_DATA_HOME/Trash` if that is set).
Look at the CPU: `top -b -n 1 -p $(pgrep -n ms-terminal) | tail -2`.

## 1. Sidebar toggles and focus

- [ ] On launch the sidebar is hidden (no left panel). Ctrl+Shift+E. Expect: a left panel about 260 px wide appears showing the explorer; its header shows the root folder name (`ms-p4.XXXXXX`).
- [ ] Immediately after that first Ctrl+Shift+E, press Down, Down, Up with no click. Expect: a selection highlight appears and moves in the explorer list (focus is in the explorer straight away).
- [ ] Press Ctrl+Shift+E again. Expect: the sidebar hides and focus returns to the tab that had it before (type in the terminal; text arrives).
- [ ] Ctrl+Shift+G. Expect: the git panel shows (commit box with placeholder "Commit message (Ctrl+Enter to commit)", Fetch / Pull / Push buttons, "Staged (N)" and "Changes (N)" sections). Ctrl+Shift+G again hides it.
- [ ] Show the explorer, then press Ctrl+Shift+G. Expect: the panel switches to git in place (sidebar stays open, focus in the panel). Ctrl+Shift+E switches back; the explorer keeps its expanded folders and selection. Pressing the shortcut of the panel shown hides the sidebar.
- [ ] Drag the sidebar's right edge. Expect: it resizes between about 180 and 560 px; hiding and showing keeps the width.
- [ ] Ctrl+Shift+P, type `Toggle File Explorer`, Enter. Expect: it toggles the explorer like the shortcut. Same for `Toggle Git Panel`.
- [ ] Click a tab in the centre (terminal or editor), then Ctrl+Shift+E. Expect: the sidebar shows with focus inside it. Ctrl+Shift+E hides it and focus returns to that same tab.
- [ ] From a terminal or editor, press F6 twice. Focus moves to the sidebar and returns to the original tab. Use the Files and Source control icons to switch panels while keeping the sidebar visible. Hover over each footer icon to check its label.
- [ ] With Git selected, click the title-bar sidebar button twice. Verify Git hides and reopens, including when the terminal had focus. F6 still switches focus. Verify the tab strip has no three-dot Zoom In menu with one tab, multiple tabs, or split panes. Open a dirty editor and quit with Settings open; Cancel should keep the workspace and the edit.
- [ ] Open AI Usage twice from its chart icon. Check that the existing tab gains focus. Open Settings from its sliders icon. Reopen it from the command palette and verify the same separate window comes forward. Change editor font size and turn line numbers off, then close Settings. Verify the workspace and its selected sidebar panel stay open. Restart and verify both preferences.
- [ ] In Settings, choose ms-paper and inspect the editor, terminal, dialogs and file tree. Duplicate the theme, edit its UI accent in the opened file and save. Verify the custom theme updates and the bundled theme still has its original accent.
- [ ] From a folder containing two Git checkouts, open the Git sidebar and select each repository in turn. Verify the branch and changes belong to the selected repository and that Ctrl+P still lists files from the parent folder.
- [ ] Global shortcuts inside the sidebar: with the explorer focused press Ctrl+Shift+P (palette opens), Escape, Ctrl+P (picker opens), Escape, Ctrl+Shift+F (Search tab opens). Repeat with the git panel focused, and with the caret in the commit box. Expect: all three work in all three places.
- [ ] No leaking into a PTY: in a terminal tab run `cat -v`. Click the explorer, press `a`, Escape, arrows, F2, Delete, then click into the git commit box and type `hello`, Enter. Expect: nothing appears in the `cat -v` terminal. Ctrl+C it afterwards.
- [ ] A dialog opened from the sidebar (explorer `a`) is still a modal: Ctrl+P and Ctrl+Shift+P do nothing while it is open. Escape closes it.

## 2. Explorer: browsing

- [ ] Rows: folders first (`docs`, `src`, `target`, `untracked-dir`), then files sorted ignoring case; `.gitignore` is shown, `.git` is not. Names with spaces (`my file.txt`), `*` and the quote / newline / non-UTF-8 names are listed without breaking the layout (the non-UTF-8 name shows a replacement character).
- [ ] Click `src`. Expect: it expands (chevron turns down, folder icon opens) listing `lib.rs`, `main.rs`. Click again: it collapses.
- [ ] Select `src` and press Right, then Left. Expect: expands, then collapses. With `src` expanded and `main.rs` selected press Left. Expect: selection moves to `src`; Left again collapses it and the selection stays on the `src` row (never on a hidden row).
- [ ] Click `src/main.rs`, or select it and press Enter. Expect: it opens in an editor tab. Do it twice: the second time focuses the existing tab.
- [ ] Expand `target`. Expect: `target`, `debug`, `deps`, `app`, `dep.rlib`, `note.txt` are all drawn in the muted colour (ignored dir and everything under it). Nothing in `target` appears in the git panel.
- [ ] Hold Down arrow on a long expansion (expand everything). Expect: the selection scrolls into view; no flicker or jump.
- [ ] Right-click `notes.txt`. Expect: the row becomes selected and a menu shows New File, New Folder, Rename, Move to Trash. Escape closes it.

## 3. Explorer: live refresh (an agent changes files under it)

Expand `src` first. Run these in a terminal tab (or another terminal); the explorer must follow within about 1 s, with no click.

- [ ] `touch $T/src/agent-a.rs`. Expect: `agent-a.rs` appears in the `src` listing in sorted position.
- [ ] `mkdir $T/src/agent-dir; touch $T/src/agent-dir/x.rs`. Expect: `agent-dir` appears as a folder row (collapsed).
- [ ] `echo more >> $T/src/main.rs`. Expect: no visible change in the list (no flicker, selection unchanged).
- [ ] Select `src/main.rs`, then `touch $T/src/aaa.rs $T/src/zzz.rs`. Expect: the selection stays on `main.rs` after the rows shift.
- [ ] With `src/lib.rs` selected, `rm $T/src/lib.rs`. Expect: the row disappears and the selection moves to its neighbour (the row now at that position), not nowhere and not the top.
- [ ] Expand `src/agent-dir`, then `rm -r $T/src/agent-dir`. Expect: the folder row and its children vanish quietly; no toast, no panic, the app stays responsive.
- [ ] Expand `docs`, then `rm -r $T/docs`. Expect: `docs` and children vanish quietly. Recreate with `mkdir $T/docs; echo r > $T/docs/readme.md`. Expect: `docs` reappears (collapsed).
- [ ] Open `src/main.rs` in an editor tab, type a character, Ctrl+S (this writes a `.main.rs.ms-tmp-<pid>` temp file briefly). Expect: no `.main.rs.ms-tmp-*` row ever appears in the explorer. Repeat 5 times quickly.
- [ ] `for i in $(seq 1 200); do touch $T/src/burst-$i.txt; done`, then `rm $T/src/burst-*.txt`. Expect: the list settles on the real contents within about 1 s; no stale rows, app responsive.
- [ ] Atomic replace by an agent: `printf 'x\n' > $T/n && mv $T/n $T/src/lib.rs` (recreate `lib.rs` first if needed). Expect: one `lib.rs` row, no duplicates.

## 4. Explorer: file operations

- [ ] Select `src` and press `a`. Expect: a "New File" dialog with an empty "Name" input focused and an empty message line. Type `new.rs`, Enter. Expect: dialog closes, `src/new.rs` appears under `src` (expanded, selected) and opens in an editor tab.
- [ ] Select the file `notes.txt` and press `a`, name `beside.txt`. Expect: it is created next to `notes.txt` (in the root), not inside a folder.
- [ ] On a fresh launch with nothing selected, Ctrl+Shift+E then `a`. Expect: the new file goes into the root.
- [ ] Press Shift+A with `src` selected, name `newdir`. Expect: "New Folder" dialog; `src/newdir` appears and is selected. No editor opens.
- [ ] In the New File dialog type: nothing then Enter -> "Enter a name"; `a/b` -> "Names can't contain /"; `..` -> "That name is reserved"; `notes.txt` -> "A file or folder with that name already exists". Expect: red message under the input, Enter does not close the dialog or create anything.
- [ ] Open the New File dialog, type `late.txt`, then from a shell `touch $T/late.txt` and press Enter. Expect: the dialog refuses with the "already exists" message; `late.txt` is untouched (`cat` shows empty, not overwritten).
- [ ] Escape in a New File dialog. Expect: closes, nothing created, focus back in the explorer.
- [ ] Select `renamed.txt`, press F2. Expect: "Rename" dialog prefilled with `renamed.txt`, the part before the `.` selected. Type `renamed2`, Enter. Expect: the row becomes `renamed2.txt`, selected, and the file is renamed on disk.
- [ ] Rename a folder (select `src`, F2). Expect: dialog prefilled with `src`; renaming to `srcx` keeps the folder expanded with children, selection stays on it. Rename back to `src`.
- [ ] Rename onto an existing name (`other.txt` -> `notes.txt`). Expect: "A file or folder with that name already exists", Enter refuses, both files untouched. Renaming to the same name submits as a no-op.
- [ ] Focus after a right-click dialog: right-click `notes.txt`, Rename, then Escape. Expect: the dialog closes; press Down and Up. Expect: the explorer selection moves (focus is back in the explorer list, not lost).
- [ ] Right-click `other.txt` -> New File, type a name, Enter. Expect: created in the root. Right-click `src` -> New Folder: created inside `src`. Right-click row -> Rename and Move to Trash both act on the row you right-clicked, not on the previous selection.
- [ ] Select `other.txt`, press Delete. Expect: a prompt titled "Move “other.txt” to Trash?" with buttons "Move to Trash" (focused) and "Cancel". Escape cancels (file stays). Press Delete again, Enter. Expect: the row disappears, and `ls ~/.local/share/Trash/files` lists `other.txt` and `~/.local/share/Trash/info/other.txt.trashinfo` exists.
- [ ] `cat ~/.local/share/Trash/info/other.txt.trashinfo`. Expect: `[Trash Info]`, `Path=` with the absolute (percent-encoded) original path, and `DeletionDate=` in local time `YYYY-MM-DDThh:mm:ss`. Trash a second file with the same name (`touch $T/other.txt`, trash it): Expect: a second entry with a distinct name, the first intact.
- [ ] Trash a folder with children (`docs`). Expect: the folder moves into `Trash/files`, with its contents, and a `.trashinfo`.
- [ ] After creating, renaming and trashing files, press Ctrl+P. Expect: the picker reflects the new names (a new file is listed, the trashed file is not).

## 5. Explorer with open buffers (never lose data)

- [ ] Open `notes.txt`, type text (dirty dot). Select `notes.txt` in the explorer, F2, rename to `notes-new.txt`. Expect: the tab title changes to `notes-new.txt ●`, your unsaved text is still there. Ctrl+S, then `cat $T/notes-new.txt` shows the edit and `ls $T` shows no `notes.txt` re-created.
- [ ] Save an edited file and immediately rename it in the explorer. Verify the renamed file contains the edit, the old pathname stays absent, and the editor shows the new name without a deletion warning.
- [ ] Rename a folder that contains an open dirty file (`src` with a dirty `src/lib.rs` open). Expect: the tab title keeps working; after Ctrl+S the file is written inside the renamed folder (`cat`).
- [ ] Dirty file trashed: open `my file.txt`, type, then in the explorer select it and press Delete. Expect: the prompt has the line "It has unsaved changes in an open tab." Confirm. Expect: the row vanishes, the tab keeps your buffer and shows the "File deleted on disk" banner; Ctrl+S re-creates the file with your text.
- [ ] Trash a directory that contains an open dirty file (open and edit `src/main.rs`, trash `src`). Expect: the prompt warns "It has unsaved changes in an open tab." Confirm. Then Ctrl+S in that tab. Expect: an error notification (the directory no longer exists) and the buffer stays dirty with your text; nothing is lost silently. Cancel on the prompt leaves everything untouched.
- [ ] Trash a clean open file. Expect: no unsaved line in the prompt; the tab shows "File deleted on disk" afterwards.

## 6. Git panel: repository states

Launch from `$T` for the first items.

- [ ] Ctrl+Shift+G in `$T`. Expect: header shows `main` and a Sync menu with Fetch, Pull and Push; the panel first shows "Loading..." then the lists. "Staged (N)" lists at least `renamed.txt` (badge `R`) and `staged-new.txt` (badge `A`). "Changes (N)" lists `*`, `long.txt`, `my file.txt`, `notes.txt`, `other.txt` (badge `M`, warning colour) and the untracked files (badge `?`), sorted by path.
- [ ] The odd names: the `*` row is shown as `*`, `my file.txt` with its space, `untracked-dir/` with a trailing slash, the newline and quote files each as one row. No row is missing and no path is shown mangled (the non-UTF-8 file shows a replacement character).
- [ ] A file changed both staged and unstaged appears in both sections: `echo more >> $T/staged-new.txt`. Expect: within about 2 s it is in Staged (`A`) and in Changes (`M`).
- [ ] Ignored files: `target/` and its contents are not listed.
- [ ] Poll: from a shell `touch $T/poll-test.txt`. Expect: `poll-test.txt` appears in Changes within about 2 s without any click. `rm` it: it disappears within about 2 s.
- [ ] Palette `Git: Refresh`. Expect: the status is read again now (no visible error).
- [ ] Ahead / behind (do this after the first commit of section 7): after one local commit made from the panel the header reads `main ↑1`. In another clone push a commit (`C2=$(mktemp -d); git clone -q $R $C2; git -C $C2 -c user.name=t -c user.email=t@e.x commit -q --allow-empty -m remote-1; git -C $C2 push -q`), then click Fetch. Expect: `main ↑1 ↓1`. Pull: the `↓` clears. Push: `↑` clears and `git -C $R log --oneline` shows the commit.
- [ ] Detached HEAD: `git -C $T checkout -q --detach`. Expect: the header reads `detached HEAD` within about 2 s. `git -C $T checkout -q main` restores it.
- [ ] Fresh `git init`: quit and launch from `$F` (`cd $F && .../ms-terminal`), Ctrl+Shift+G. Expect: header `main (no commits yet)`, a “Working tree clean” message. `echo hi > $F/a.txt`: `a.txt` appears with `?`.
- [ ] In `$F`: stage `a.txt` (the `+` button), type `first` in the commit box, Commit. Expect: it lands in a commit, the header becomes `main`, the box clears.
- [ ] In `$F` with no remote (do this before section 9's remote setup): click Push. Expect: it fails with an error strip "Push failed" containing git's message (no remote configured). No terminal hint (it is not a credential problem). The strip's X dismisses it.
- [ ] Unborn-branch unstage: make another fresh repo (`F2=$(mktemp -d /tmp/ms-p4-fresh2.XXXXXX); git -C $F2 init -q -b main; echo b > $F2/b.txt`), launch from it, click `+` on `b.txt`, then `-` (Unstage). Expect: the file moves Changes -> Staged -> Changes with no error.
- [ ] Non-repo: launch from `$N`, Ctrl+Shift+G. Expect: the panel says "Not a git repository" and "Run `git init` in a terminal tab"; the Sync menu is hidden.
- [ ] Palette `Git: Push` in the non-repo folder, with the sidebar hidden and with it shown. Expect: a red toast "Not a git repository" each time; nothing else happens, the UI stays responsive.
- [ ] Subdirectory of a repo: `cd $T/src && .../ms-terminal`, Ctrl+Shift+G. Expect: the panel shows the repository's status (not "Not a git repository"); the explorer shows `src`'s contents; clicking a row opens its diff.
- [ ] Palette commands work with the sidebar never shown: launch from `$T`, do not open the sidebar, Ctrl+Shift+P `Git: Fetch`. Expect: no error toast (fetch with the local bare remote succeeds). Then Ctrl+Shift+G: the panel is already loaded or loads normally.

## 7. Git panel: staging, discard, commit, amend

- [ ] Stage: click `+` on `notes.txt` (Changes). Expect: it moves to Staged with its badge; `+` on `*` stages only `*` (`git -C $T diff --cached --name-only` lists `*` and not `other.txt`). Unstage with `-`: it moves back.
- [ ] Stage the untracked directory row `untracked-dir/` (`+`). Expect: it is replaced by `untracked-dir/inner.txt` (badge `A`) in Staged.
- [ ] Stage and unstage `my file.txt`, the newline file and the quote file. Expect: each moves intact; `git -C $T status --short` agrees.
- [ ] Discard a tracked file: click the undo icon (tooltip "Discard changes") on `other.txt`. Expect: a prompt "Discard changes to “other.txt”?" with buttons "Discard" and "Cancel", and Cancel focused (press Enter: nothing happens). Open it again, click Discard. Expect: the file returns to its committed content (`cat`) and leaves Changes.
- [ ] Discard the file literally named `*`: undo icon on the `*` row. Expect: the prompt names `*`; after Discard only `*` is restored (`cat '$T/*'` shows `star file`) and `other.txt`, `notes.txt`, `my file.txt`, `long.txt` still have their edits (`git -C $T diff --stat`). No other file is touched.
- [ ] Discard an untracked file (`untracked.txt`). Expect: the prompt has the line "The file will be moved to Trash."; after Discard the file is gone from `$T` and listed in `~/.local/share/Trash/files` with a `.trashinfo`; it is not unlinked.
- [ ] Discard the untracked directory row `untracked-dir/`. Expect: the same prompt; the directory with `inner.txt` moves to Trash intact.
- [ ] Discard a file that is open dirty in an editor: open `my file.txt`, type, then Discard it in the panel. Expect: the prompt has the extra line "It has unsaved changes in an open tab." and the buffer is not silently lost (it follows the "changed on disk" behaviour of Plan 3).
- [ ] No Discard button on a staged row. (Conflicted rows have none either.)
- [ ] Commit button: disabled while the message is empty or nothing is staged; enabled with both. Stage `notes.txt`, type `fix: notes` in the box, click Commit. Expect: a spinner strip "Commit" briefly, then the box clears, Staged empties and `git -C $T log -1 --format=%s` is `fix: notes`.
- [ ] Ctrl+Enter in the commit box with a message and something staged. Expect: it commits (same result). Ctrl+Enter on the panel with an empty message does nothing.
- [ ] With the sidebar hidden: palette `Git: Commit` with nothing staged. Expect: a toast "Nothing to commit". With something staged but no message: toast "Enter a commit message".
- [ ] Amend: tick "Amend" with an empty box. Expect: the box fills with the last commit message. Change it, click Commit. Expect: `git -C $T log --oneline | wc -l` unchanged and the subject changed; the checkbox and box reset.
- [ ] Hook failure: `printf '#!/bin/sh\necho no >&2\nexit 1\n' > $T/.git/hooks/pre-commit; chmod +x $T/.git/hooks/pre-commit`; stage something and Commit. Expect: error strip "Commit failed" with the hook's output; message box keeps your text. Remove the hook afterwards.
- [ ] Error strip: select text inside it and Ctrl+C-copy works (it is a read-only text area); the X dismisses it. A new operation clears it.
- [ ] Panel hidden, operation fails (palette `Git: Pull` in `$F`): Expect: a toast "git Pull failed" (the strip is shown when the panel is next opened).
- [ ] The Sync menu and the staging buttons are disabled while an operation runs.

## 8. Diff tab

- [ ] Click the `notes.txt` row in Changes. Expect: a centre tab titled `notes.txt (diff)` opens with a unified diff, line numbers and syntax colours. Clicking it again focuses the same tab (no duplicate).
- [ ] Click a row in Staged (`staged-new.txt`). Expect: a tab `staged-new.txt (staged)`. Click an untracked row (`untracked.txt` if still there, else create one): a tab `untracked.txt (new)` showing the whole file as added.
- [ ] `*` and `my file.txt` rows: their diffs open normally (no error body, the right file).
- [ ] The untracked directory row `untracked-dir/`: click it. Expect: nothing opens, no toast and no error body.
- [ ] "Loading..." appears briefly on first open of a big diff, then the diff.
- [ ] "No changes": open the diff of `notes.txt`, then `git -C $T checkout -- notes.txt` from a shell. Expect: within about 2 s the tab shows "No changes".
- [ ] "Binary file": `head -c 3000 /dev/urandom > $T/blob.bin`, then click `blob.bin` (untracked) in Changes. Expect: a tab with the text "Binary file".
- [ ] "Diff truncated": `seq 1 700000 > $T/huge.txt`, click `huge.txt`. Expect: the tab shows a strip "Diff truncated at 2 MiB" above the diff, and the UI stays responsive.
- [ ] Close a diff tab with its X and with middle-click. Expect: closes with no prompt. With only a diff tab and a terminal open, closing the terminal quits the app (a lone diff tab does not keep it open); with an editor open it stays.
- [ ] Keys in the diff: click in it, press Up / Down / PageDown / Ctrl+C on selected text. Expect: it scrolls and copies; nothing reaches a terminal. Ctrl+P, Ctrl+Shift+P, Ctrl+Tab, Ctrl+Shift+W work while the diff has focus.
- [ ] Scroll preserved across the poll: open `long.txt`'s diff (400 changed lines), keep the git panel open (shown), scroll the diff to the middle and select some text. Wait 10 seconds without touching anything (5 polls). Expect: scroll position and selection do not move.
- [ ] Diff follows content: with the same diff scrolled in the middle and the git panel open, run `echo 'agent line' >> $T/long.txt`. Expect: within about 2 s the diff now includes `agent line` at the end (scroll may reset on a real content change; note it). A shell edit and an edit from an editor tab (type + Ctrl+S) both update it.
- [ ] Focus stays valid when the body changes: click inside the `notes.txt (diff)` tab so it has focus, then revert the file from a shell (body becomes "No changes"). Expect: Ctrl+Tab and Ctrl+P still work (focus is not lost into nothing).

## 9. Git operations that need a terminal, hang, or cancel

- [ ] Local remote round trip in `$T`: make a commit (section 7), then Push. Expect: spinner strip "Push" with a Cancel button, then it clears; `git -C $R log --oneline -1` shows the commit. Fetch and Pull with nothing new complete silently.
- [ ] Pull a remote change: `C2=$(mktemp -d); git clone -q $R $C2; echo r >> $C2/notes.txt; git -C $C2 -c user.name=t -c user.email=t@e.x commit -qam r; git -C $C2 push -q`. In the app click Pull (clean tree). Expect: the file changes, header `↓` clears.
- [ ] Push with no upstream: in `$F` add `git -C $F remote add origin $R` (using a different empty bare remote works best: `git init -q --bare $F.git; git -C $F remote add origin $F.git`), commit something, click Push. Expect: it succeeds and sets the upstream (`git -C $F rev-parse --abbrev-ref @{u}` prints `origin/main`).
- [ ] Hung fetch and Cancel: launch from `$H`, Ctrl+Shift+G, click Fetch. Expect: the busy strip shows a spinner, "Fetch" and a Cancel button; the UI stays responsive (type in the commit box, switch tabs). Click Cancel. Expect: the strip disappears within about 3 s and no error strip is shown. Repeat with Pull and Push.
- [ ] `pgrep -a git; pgrep -a ssh` after the Cancel. Expect: no leftover `git fetch` or `ssh 10.255.255.1` processes.
- [ ] (optional, network) HTTPS credentials: launch from `$C`, click Fetch. Expect: no prompt appears in the terminal you launched ms-terminal from (no "Username for ..."); after a moment an error strip "Fetch failed" shows git's stderr (mentioning that terminal prompts are disabled / authentication) plus the line "This needs a terminal (credentials, passphrase or signing prompt). Run `git fetch` in a terminal tab." If you have a credential helper that supplies a valid token for github.com the case does not apply.
- [ ] (optional) Same with ssh needing a passphrase or unknown host key: set the remote to an ssh URL you must authenticate to; Fetch. Expect: no prompt on the launching terminal; the strip shows stderr and the hint.
- [ ] Signing prompt: with `commit.gpgsign=true` and a pinentry that needs a tty (or a bad `user.signingkey`) in a scratch repo, Commit. Expect: an error strip with git's output and, if gpg wanted a terminal, the hint. The UI never freezes. (optional)

## 10. Open Folder

- [ ] Ctrl+Shift+P, type `Open Folder`, Enter. Expect: the system folder picker opens (folders only, single selection). Cancelling it changes nothing and shows no error.
- [ ] Pick `$N`. Expect: the explorer header becomes the new folder name and lists `plain.txt` and `sub`; the git panel (open it) shows "Not a git repository"; Ctrl+P lists `plain.txt`. Open terminals and editors stay open and untouched.
- [ ] After Open Folder, Ctrl+Shift+T. Expect: the new terminal starts in `$N` (`pwd`).
- [ ] Pick `$T` again. Expect: explorer and git panel show the repository again; expanded folders from the previous root are not carried over.
- [ ] With the git panel shown while a Fetch is running (use `$H`), Open Folder to `$N`. Expect: the busy strip clears, no error from the old repository appears in the new view.
- [ ] Pick `$N/sub` through the picker. Expect: opens as an empty folder (explorer shows an empty list, no error). Picking a path that has since been removed shows an error toast.
- [ ] Ctrl+Shift+E before and after Open Folder: first show of the explorer still gives focus (arrow keys work).

## 11. Hostile and edge cases

- [ ] Root removed under the explorer: `X=$(mktemp -d /tmp/ms-p4-gone.XXXXXX); touch $X/a $X/b; cd $X && .../ms-terminal`, Ctrl+Shift+E. In another shell `mv $X $X.moved` (also try `rm -r $X`). Expect: the explorer list becomes empty (the header keeps the name), the app stays responsive, and CPU stays idle: `top -b -n 1 -p $(pgrep -n ms-terminal) | tail -2` shows a few percent at most, with no fan spin or growth over 30 s. Recreate `mkdir $X` (known limit: it may not reappear until Open Folder).
- [ ] Same with the git panel shown: it reports its error or "Not a git repository" and does not spin or panic.
- [ ] Very large directory: launch from `~/.cargo/registry/src`, Ctrl+Shift+E, expand a few crates. Expect: the UI stays responsive; scrolling is smooth.
- [ ] Symlinks: `ln -s src $T/linkdir`, `ln -s real $T/dangling`. Expect: `linkdir` is shown as a folder and expands; `dangling` is a file row and does not crash anything.
- [ ] Trashing across filesystems (optional): trash a file on another mount (e.g. a tmpfs mount). Expect: a toast "This file is on another filesystem. Delete it from a terminal." and the file is untouched.
- [ ] A single `git status` call never blocks the UI: put the git panel on a repo with 20k untracked files (`mkdir $T/many; for i in $(seq 1 20000); do : > $T/many/$i; done`) and type in an editor. Expect: typing stays smooth; remove `many` afterwards.

## 12. Build gates

- [ ] `cd ~/Personal/Projects/Codebases/ms-terminal-worktrees/plan-4-explorer-git && cargo clippy --workspace --all-targets -- -D warnings`. Expect: no warnings.
- [ ] `cargo fmt --check`. Expect: no output.
- [ ] `cargo test --workspace`. Expect: all pass (baseline before Plan 4 was 522 tests; the number now is higher).
- [ ] `cargo build --release -p ms-app`. Expect: succeeds.

## 13. Plan 3 acceptance is still pending

- [ ] Run `docs/superpowers/acceptance/2026-11-27-plan-3-checklist.md` against this build. Plan 3 merged ahead of it. Highest-value items: the title-bar close button with unsaved edits, external rewrites of an open file with and without edits, and every close and quit path with unsaved edits. File failures against Plan 3 as follow-ups.

## Known limits (not checkboxes)

- A commit or stage that hangs on a git hook cannot be cancelled; only fetch, pull and push can.
- EXDEV: moving to Trash from a different filesystem than the home Trash is refused with a toast (no copy fallback).
- A deleted workspace root is not watched, so it does not reappear until Open Folder.
- Open Folder leaves old repository diff tabs open.
- `pull.rebase=interactive` needs an editor; it fails (cancellable) rather than prompting.
- A changed patch resets the diff view (only an identical patch keeps scroll and selection).
