# Plan 6 acceptance checklist (hardening)

## How to run

```sh
cd ~/Personal/Projects/Codebases/ms-terminal-worktrees/plan-6-hardening
cargo build --release -p ms-app
```

Tick each box only after observing the expected result.
Every command below that creates test data uses a temp dir, so your real state, recovery and trash directories are not touched. Only inspect them (`ls`); never edit them by hand.
The Plan 3, 4 and 5 checklists are still pending and are linked in section 9.

Shortcuts: Ctrl+Shift+P (palette). Dirty buffer = an editor tab with unsaved edits.
Recovery facts used below:
- The recovery dir is `<XDG_STATE_HOME or ~/.local/state>/ms-terminal/recovery`. Backups are written every 5 s while a buffer is dirty, as `<hash>-<name>` plus a `.origin` file naming the real path. The dir is `0700`, the files `0600`.
- After SIGTERM, SIGHUP or SIGINT the app writes a backup for every dirty buffer and exits without any prompt.
- A second signal at least 2 s after the first force-exits a hung app (earlier repeats are ignored).

## 0. Setup (once, in a normal shell)

```sh
export MST=$(git rev-parse --show-toplevel)/target/release/ms-terminal   # run this from the worktree, before any cd
export WORK=$(mktemp -d /tmp/ms-p6-work.XXXXXX)
export XDG_STATE_HOME=$(mktemp -d /tmp/ms-p6-state.XXXXXX)
export REC=$XDG_STATE_HOME/ms-terminal/recovery
printf 'one\ntwo\nthree\n' > $WORK/a.txt
printf 'alpha\nbeta\n' > $WORK/b.txt
echo "work=$WORK rec=$REC"
```

The app takes no file argument: its root is the shell's current directory. Launch with `cd "$WORK" && "$MST"`, then open `a.txt` with Ctrl+P or the explorer.
A section run in a new shell needs these lines run again (new temp dirs), otherwise `XDG_STATE_HOME` is unset and the app uses your real recovery dir.

Use this same shell for every launch in sections 1 and 2, so the app reads and writes only `$XDG_STATE_HOME`.

## 1. Crash safety: signals

Launch with `cd "$WORK" && "$MST"` in one terminal (the "launching terminal"), and `pgrep -n ms-terminal` in another to get the pid. Open `a.txt` (Ctrl+P) and type a few characters so the tab is dirty. Do not save.

- [ ] SIGTERM with a dirty buffer. Wait at least 6 s (one backup cycle), then `kill -TERM <pid>`. Expect: the app exits at once with no prompt, `pgrep -a ms-terminal` shows nothing, and `ls -l $REC` shows a content file and a matching `.origin` file (`cat` the `.origin`: it names `$WORK/a.txt`). Mode of the dir is `drwx------`.
- [ ] Relaunch with the same `XDG_STATE_HOME`. Expect: a notification "Unsaved edits from an earlier session were saved in <the recovery dir> (1 file). Open them from a terminal; they are kept until you delete them." The backup file is still there (nothing is deleted automatically); its text is your edit.
- [ ] Quit that session normally (nothing dirty). Expect: the earlier backup is still in `$REC`.
- [ ] SIGTERM within 5 s of the first edit (type, then kill straight away). Expect: still no prompt and a backup holding the latest text (the signal path writes backups itself, it does not wait for the cycle).
- [ ] SIGTERM while the prompt is open: dirty `a.txt`, press Ctrl+Q so "Save changes before quitting?" shows, then `kill -TERM <pid>`. Expect: the prompt does not block it; the app exits, and `$REC` holds a backup of the dirty buffer.
- [ ] SIGHUP: run the app from a throwaway terminal window with a dirty buffer and close that terminal window (or `kill -HUP <pid>`). Expect: the app exits without a prompt and leaves a backup.
- [ ] SIGINT: with a dirty buffer, press Ctrl+C in the launching terminal. Expect: the same as SIGTERM (the app does not die silently; a backup is written, no prompt).
- [ ] Two dirty buffers: first `[ -n "$REC" ] && rm -rf "$REC"/*` (the temp dir from section 0). Then dirty `a.txt` and `b.txt` and SIGTERM. Expect: two backup pairs; the notice on the next launch says "(2 files)".
- Not tested by hand: the 2 s force-exit of a hung app. `kill -STOP` freezes the signal thread too and pending signals coalesce, so it cannot be exercised that way; it is covered by the `signal_action` unit test.
- [ ] Clean up what this section created: `[ -n "$REC" ] && rm -rf "$REC"/*` is fine here because `$REC` is under the temp dir from section 0.

## 2. Crash safety: crash, clean save, reopened file

- [ ] Crash simulation: first `[ -n "$REC" ] && rm -rf "$REC"/*`. Launch (`cd "$WORK" && "$MST"`), make `a.txt` dirty, wait more than 5 s, `kill -KILL <pid>`. Expect: `$REC` has the backup pair written by the 5 s cycle; relaunch shows the startup notice with the dir and "(1 file)".
- [ ] A clean save removes the backup: launch, dirty `a.txt`, wait more than 6 s (a backup appears in `$REC`), save with Ctrl+S. Expect: within about 5 s the backup pair for it is gone, and the earlier crash's backup (from the previous item) is still there.
- [ ] Reopening a crashed file: first `[ -n "$REC" ] && rm -rf "$REC"/*`, then crash once more as above (dirty `a.txt`, wait more than 5 s, `kill -KILL`) so exactly one backup of `a.txt` is in `$REC`. Then launch, open `a.txt`, edit it (dirty), wait more than 6 s. Expect: `ls $REC` now shows the earlier copy aside, renamed `<hash>-a.txt~<seconds>` (plus its `.origin`), and a new `<hash>-a.txt` pair: two entries for `a.txt`. The earlier copy keeps its old text.
- [ ] A backup never overwrites a real file: `cat $WORK/a.txt` still shows the text you last saved, never the backup text.
- [ ] Quit normally with a dirty buffer and choose Discard. Expect: the existing prompts behave as before (Save / Discard / Cancel); no new prompt appears.
- [ ] `rm -r "$XDG_STATE_HOME" "$WORK"` when done with sections 1 and 2 (these are the temp dirs). Before sections 3 to 8, run the section 0 `mktemp` lines again for new dirs.

## 3. Terminal drag-select

Run a steady stream in a terminal tab: `for i in $(seq 1 100000); do echo "line $i"; sleep 0.02; done`.

- [ ] Select during streaming output. Press on a word, keep the stream running, drag across a few lines, release. Expect: the selection stays on the text you pressed (the start does not slide up as the output scrolls) and the highlighted text is that text.
- [ ] Middle-click paste (PRIMARY) in another terminal tab or app. Expect: the pasted text equals the selection.
- [ ] Edge autoscroll: scroll back a few screens (mouse wheel), press in the middle, drag below the bottom edge and hold still, then above the top edge. Expect: the view keeps scrolling while the pointer is outside the grid and the selection grows with it; it stops when you move back inside, release, or reach the start or end of the history.
- [ ] Autoscroll stops at the history edge: hold the pointer above the top while at the very top of the scrollback. Expect: no jitter and no CPU spike (`top -b -n 1 -p $(pgrep -n ms-terminal) | tail -2`).
- [ ] Release outside the window: press inside, drag out past the window edge, release there. Expect: the selection stays, and PRIMARY holds it (middle-click paste elsewhere pastes the text).
- [ ] The first selecting move outside the grid also autoscrolls (no need to wiggle back inside first).
- [ ] Middle-drag in an app that reports the mouse (for example `less` with `set mouse`, or `htop`): a middle-button drag then a left click do not send a stale cell.

## 4. Diff view

Set up: `git init $WORK/r && cd $WORK/r && seq 1 400 > f.txt && git add f.txt && git -c user.name=t -c user.email=t@t commit -qm init && seq 1 400 | sed 's/^200$/changed/' > f.txt` (re-run the section 0 `mktemp` lines first if you removed them), then launch with `cd $WORK/r && "$MST"`. Open the folder, open the git panel, and open f.txt's diff.

- [ ] While the diff tab is focused, scroll it down and modify the file from another terminal (`sed -i 's/^300$/again/' $WORK/r/f.txt`). Expect: the scroll position does not move and the selection is kept; the strip "File changed on disk." with a "Show latest" button appears.
- [ ] Click "Show latest". Expect: the diff updates, the scroll position is kept (clamped if the patch got shorter), and the strip goes away.
- [ ] Unfocus the diff tab (click another tab), change the file again. Expect: the diff updates by itself within about 2 s while the git panel is shown, with no strip.
- [ ] Focus the diff again with a pending strip, then switch away. Expect: the pending patch applies on its own once unfocused.
- [ ] An identical patch (touch the file with no content change) does not show the strip.
- [ ] With the git panel hidden, a change made while the diff is focused waits behind the strip; click "Show latest" to apply it.

## 5. Git cancel

Use the repo from section 4.

- [ ] `printf '#!/bin/sh\nsleep 30\n' > $WORK/r/.git/hooks/pre-commit && chmod +x $WORK/r/.git/hooks/pre-commit`. Stage a file and commit from the panel. Expect: the panel shows busy and a Cancel button.
- [ ] Click Cancel. Expect: the panel is idle again within about 3 s and shows no error beyond the cancellation. Then `pgrep -a sleep`: no `sleep 30` from this hook remains (the whole process group was killed).
- [ ] Stage and unstage a file with the hook still in place: unaffected by the hook, completes at once.
- [ ] Remove the hook (`rm $WORK/r/.git/hooks/pre-commit`) and commit normally. Expect: it succeeds.
- [ ] Optional: `git -C $WORK/r config pull.rebase interactive`, add a remote that has new commits, press Pull. Expect: the hint "This needs an editor (for example pull.rebase=interactive). Run it in a terminal tab." and nothing waits for input.
- [ ] Note the known limit: if you cancel just as git finishes, the commit may still land. Check the log after a Cancel; that is expected, not a failure.

## 6. Open Folder closes old diff tabs

- [ ] Make a second repo (`git init $WORK/r2`, add and change a file). With the first repo open, open a diff tab for it, then use Open Folder to switch to `$WORK/r2`. Expect: the diff tab of the first repo is closed; the git panel shows `r2`'s changes. A diff tab of `r2` is kept if you open Open Folder on `r2` again.
- [ ] Open a diff in `r2`, then Open Folder back to a folder inside the same repo (a subdirectory of `r2`). Expect: the diff tab stays (same repo).
- [ ] Open Folder on a very slow or large path (for example `~`). Expect: the UI does not freeze while the path resolves.
- [ ] A dirty editor tab of the old folder is not closed by Open Folder.

## 7. Trash on a second filesystem

Needs sudo only for the mount. Everything lives in a throwaway tmpfs.

```sh
sudo mkdir -p /mnt/mst
sudo mount -t tmpfs -o uid=$(id -u),mode=0755 tmpfs /mnt/mst
mkdir /mnt/mst/proj && printf 'x\n' > /mnt/mst/proj/gone.txt && printf 'y\n' > /mnt/mst/proj/gone2.txt
```

- [ ] Open `/mnt/mst/proj` as the folder, right-click `gone.txt` in the explorer, Move to Trash, confirm. Expect: it leaves the explorer, no error. `ls -la /mnt/mst/.Trash-$UID/files/` shows `gone.txt`, and `cat /mnt/mst/.Trash-$UID/info/gone.txt.trashinfo` shows `Path=proj/gone.txt` (relative to `/mnt/mst`, not absolute) and a `DeletionDate=` in your local time. `stat -c %a /mnt/mst/.Trash-$UID` prints `700`.
- [ ] Nothing was unlinked: `ls ~/.local/share/Trash/files` did not get the file, and `/mnt/mst/proj/gone.txt` no longer exists only because it was moved.
- [ ] Trash the same name again (recreate `gone.txt`, trash it). Expect: the second one gets a different name in `files/` (`gone.txt` stays, no overwrite).
- [ ] Untrusted dir: unmount and remount a clean tmpfs, then `mkdir -m 0755 /mnt/mst/.Trash-$UID` and recreate `proj/gone2.txt`. Move it to Trash. Expect: the toast "This file is on another filesystem. Delete it from a terminal." and `gone2.txt` is still in place (nothing moved, nothing deleted).
- [ ] Same-filesystem trash still works: in a project under your home, move a file to Trash. Launch with `XDG_DATA_HOME=$(mktemp -d)` set so your real Trash is untouched, use a throwaway file, and expect it in `$XDG_DATA_HOME/Trash/files`. Note that `/tmp` may itself be a tmpfs, in which case a project under `/tmp` is on its own filesystem and lands in `/tmp/.Trash-$UID` instead.
- [ ] Known behaviour change: a symlinked `~/.local/share/Trash/files` (or `info`) is now rejected as untrusted instead of followed. If yours is a symlink, trash from a home project shows an error; this is intended, record it if it matters to you.
- [ ] Before unmounting, Open Folder somewhere else and close any terminal tabs whose cwd is inside `/mnt/mst` (otherwise "target busy"). Unmount afterwards: `sudo umount /mnt/mst && sudo rmdir /mnt/mst`.

## 8. Visual and misc

- [ ] The diff strip "File changed on disk." and its "Show latest" button look right in dark and light themes (muted bar above the diff, no overlap).
- [ ] The startup notice is readable and not truncated beyond use; it does not appear when `$REC` is empty or missing.
- [ ] Idle CPU with a dirty buffer open (launch with `XDG_STATE_HOME` set to a temp dir so the backups do not go to your real recovery dir): `top -b -n 1 -p $(pgrep -n ms-terminal) | tail -2`. Expect: a few percent at most (the 5 s cycle reads and hashes dirty buffers on the UI thread; a very large dirty file would show up here).

## 9. Build gates and the still-open checklists

- [ ] `cargo clippy --workspace --all-targets -- -D warnings`. Expect: no warnings.
- [ ] `cargo fmt --check`. Expect: no output.
- [ ] `cargo test --workspace`. Expect: all pass (baseline before Plan 6 was 719 tests; the number now is higher). Two trash tests skip some assertions when run as root.
- [ ] `cargo build --release -p ms-app`. Expect: succeeds.
- [ ] Plan 5 acceptance is still pending: run `docs/superpowers/acceptance/2026-12-05-plan-5-checklist.md` against this build.
- [ ] Plan 4 acceptance is still pending: run `docs/superpowers/acceptance/2026-12-05-plan-4-checklist.md` against this build. Its diff-scroll check should now pass.
- [ ] Plan 3 acceptance is still pending: run `docs/superpowers/acceptance/2026-11-27-plan-3-checklist.md` against this build.

## Known limits (not checkboxes)

- Recovery is a safety net, not a session restore (spec 7.6.5): there is no restore prompt; you open the saved copy yourself.
- A buffer edited in the last 5 s before a hang or `kill -KILL` is not backed up.
- Terminal scrollback search still runs on the UI thread (deferred, see the follow-ups).
- See `docs/superpowers/plans/2026-12-05-plan-6-followups.md`.
