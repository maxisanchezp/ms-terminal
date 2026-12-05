# Plan 5 acceptance checklist (AI usage tab)

## How to run

```sh
cd ~/Personal/Projects/Codebases/ms-terminal-worktrees/plan-5-ai-usage
cargo build --release -p ms-app
./target/release/ms-terminal
```

Tick each box only after observing the expected result.
Privacy: every command below reads your real logs but prints only counts and sums, never message text or credentials. Do not paste raw log lines or `~/.claude/.credentials.json` anywhere.
The Plan 3 and Plan 4 checklists are still pending and are linked in section 10.

Shortcuts: Ctrl+Shift+P (palette). The tab is opened with the palette command "Open AI Usage" (action `usage::Open`); it has no default key.
What the tab shows, per tool (Claude Code, Codex, OpenCode; segmented tabs at the top):
- "Limits" (progress bars), then "Today" / "Last 7 days" / "Last 30 days" totals, then a 30-day bar chart, then "By model" and "By project" tables.
- "tokens" in the headline = input + output. The grey line under it is `in / out / cache read / cache write`.
- Header: "Updated HH:MM:SS" and a Refresh button. The tab polls every 5 s.

## 0. Setup (once, in a normal shell)

```sh
# Local-day bounds converted to UTC (the author is UTC-3), used by the Claude comparison below.
# (Local midnight as an epoch, then printed in UTC; `date -u -d 'today 00:00'` would be UTC midnight instead.)
export S=$(date -u -d @$(date -d 'today 00:00' +%s) +%Y-%m-%dT%H:%M:%S)
export E=$(date -u -d @$(date -d 'tomorrow 00:00' +%s) +%Y-%m-%dT%H:%M:%S)
echo "local day = [$S, $E) UTC"
```

Quick headless check of the data layer (opt-in off; prints counts, labels and timings only):

```sh
cargo run --release -p ms-usage --example usage_dump
```

- [ ] The dump prints one block per tool with `Ready`, `NotFound` or `Failed`, record counts, today and 30-day fresh tokens, and two refresh timings (the second is much faster than the first). No paths, project names or credentials appear.

## 1. Opening, singleton, closing

- [ ] Ctrl+Shift+P, type "usage", pick "Open AI Usage". Expect: a tab titled "AI Usage" opens in the focused pane with a close (x) button.
- [ ] Run "Open AI Usage" again, also while another tab is active and from the other pane if you have split. Expect: the existing tab is focused; no second tab appears.
- [ ] Close it with the x, then with middle-click on the tab, then with the tab's usual close path (its keyboard close shortcut, if you have one). Expect: it closes each time without a "save changes" prompt.
- [ ] Reopen it after closing. Expect: a fresh tab that loads again.
- [ ] Close every other tab, leave only "AI Usage", then close it and quit normally. Expect: the app exits cleanly and `pgrep -a ms-terminal` shows nothing (an open usage tab does not keep the app alive and never marks the window dirty).
- [ ] With the tab open, quit the app (window close button). Expect: no unsaved-changes prompt caused by this tab.

## 2. First load and responsiveness

- [ ] Open the tab (cold). Expect: "Loading usage…" appears at once, then the sections fill in; "Updated HH:MM:SS" shows the current local time.
- [ ] While it loads, type in a terminal or editor tab, and switch tabs. Expect: the window stays responsive; nothing freezes.
- [ ] Click Refresh repeatedly. Expect: the time advances, the UI never blocks, and the numbers do not double on each click.
- [ ] Leave the tab open 30 s, with an active Claude Code or Codex session producing output. Expect: the "Updated" time advances about every 5 s and the numbers grow as you use the tool.
- [ ] `top -b -n 1 -p $(pgrep -n ms-terminal) | tail -2` with the tab open and idle. Expect: a few percent CPU at most.

## 3. Claude Code (compare with a manual count)

Today's output tokens from the logs, deduplicated by `message.id` + `requestId`, within the local day (read-only; prints only three numbers):

```sh
find ~/.claude/projects -name '*.jsonl' -print0 | xargs -0 cat 2>/dev/null \
| jq -R -n --arg s "$S" --arg e "$E" '
    [inputs | fromjson? | select((.message.usage != null) and (.message.id != null)
        and (.timestamp >= $s) and (.timestamp < $e))
      | {k: (.message.id + "|" + (.requestId // "")),
         i: (.message.usage.input_tokens // 0),
         o: (.message.usage.output_tokens // 0)}]
    | unique_by(.k)
    | {messages: length, input: (map(.i) | add // 0), output: (map(.o) | add // 0)}'
```

- [ ] Open the Claude Code section, "Today" line. Expect: `out` equals `output` from the one-liner and `in` equals `input` (the tab abbreviates, e.g. 12.3K; the headline is input + output). Do it with no Claude Code session running, otherwise the two numbers drift by seconds.
- [ ] If they differ, run the same one-liner without the `.timestamp` filters and compare "Last 30 days" is NOT expected to match (only today is). Note the difference in the follow-ups doc; do not paste log lines.
- [ ] Day boundary: the one-liner uses your local midnight (UTC-3 here). Expect: a message sent between 21:00 and 23:59 local counts in today's number, not tomorrow's.
- [ ] No double counting: a resumed session (`claude --resume`) does not make "Today" jump by the whole old history.
- [ ] "By model" lists your models and "By project" lists project folders as `~/...` paths; the sums are consistent with the totals row.
- [ ] Append check: send one short prompt in Claude Code, wait up to 5 s. Expect: "Today" grows by about that message's tokens, with no click.

## 4. Codex

- [ ] Codex section, "Limits": a "Weekly" bar (and a 5-hour bar if Codex reports one). In Codex run `/status` and compare the weekly percentage used. Expect: they match (the tab shows the figure from the newest rate-limit snapshot in the logs, so run a Codex prompt first if it is stale; a window that has already reset shows "Window has reset; waiting for new data").
- [ ] "Today" and "Last 30 days" are plausible; "cache write" is `0` (Codex does not report it).
- [ ] Forked or resumed Codex session (reviewer could not judge this): resume an old Codex session (`codex resume`), send nothing, and look at "Today". Expect: it does not jump by the replayed history. If it does, note it in the follow-ups doc.
- [ ] With no rate-limit data (e.g. a fresh `CODEX_HOME`, section 8), the Limits area says "No rate-limit data in the Codex logs yet."

## 5. OpenCode

Read-only SQL, explicit columns only. Adjust the DB path if `$XDG_DATA_HOME` is set. This prints sums, never message data.

```sh
DB=${XDG_DATA_HOME:-$HOME/.local/share}/opencode/opencode.db
sqlite3 -readonly "$DB" "
SELECT count(*),
       sum(json_extract(data,'\$.tokens.input')),
       sum(json_extract(data,'\$.tokens.output') + coalesce(json_extract(data,'\$.tokens.reasoning'),0)),
       sum(json_extract(data,'\$.tokens.cache.read')),
       sum(json_extract(data,'\$.tokens.cache.write'))
FROM message
WHERE json_extract(data,'\$.role') = 'assistant'
  AND json_extract(data,'\$.tokens') IS NOT NULL
  AND time_created >= $(date -d 'today 00:00' +%s)000
  AND time_created <  $(date -d 'tomorrow 00:00' +%s)000;"
```

- [ ] Expect: rows with input / output(+reasoning) / cache read / cache write equal the OpenCode section's "Today" breakdown (`output` in the tab includes reasoning tokens). Use `date -d '29 days ago 00:00'` as the lower bound to check "Last 30 days" (30 days inclusive of today).
- [ ] If you have not used OpenCode in the last 30 days: the section shows "No usage recorded in the last 30 days." (the usage_dump from Task 6 saw 0 for you).
- [ ] While OpenCode is running and writing, the tab does not error and does not lock the DB: OpenCode keeps working.

## 6. Claude limits, opt-in OFF (the default)

- [ ] In `~/.config/ms-terminal/settings.json` make sure `usage.claude_limits_opt_in` is absent or `false`.
- [ ] Claude Code section. Expect: no "Limits" bars; the hint reads: `5-hour and weekly limits are off. Set "usage": { "claude_limits_opt_in": true } in settings.json to read them from Claude's unofficial usage endpoint (may break).`
- [ ] In a second shell: `watch -n 0.2 'pgrep -a curl'` (or `while true; do pgrep -a curl; sleep 0.1; done`). Click Refresh about ten times and wait through three 5 s polls. Expect: no `curl` line ever appears.
- [ ] `strace -f -e trace=openat -p $(pgrep -n ms-terminal) 2>&1 | grep -c credentials` while pressing Refresh (optional, needs strace). Expect: 0 (the credentials file is not even opened).

## 7. Claude limits, opt-in ON

Set `"usage": { "claude_limits_opt_in": true }` in `~/.config/ms-terminal/settings.json` (it reloads live; restart if the numbers do not change). This calls Claude's unofficial usage endpoint through `curl` with your real token; the token goes through stdin only.

- [ ] Claude Code section. Expect: a "Limits" heading, a "unofficial, may break" tag, and bars "5 hours" and "Weekly" (and others Claude reports, e.g. per-model weekly), each with `NN% used · resets in Xh Ym`.
- [ ] In Claude Code run `/usage` and compare the "current session" and "current week" percentages with the tab. Expect: they match within 1 point. This settles the `utilization` scale ruling: if the tab shows 100x too small (e.g. 0% or 1% where Claude shows 42%), or values above 100, the scale assumption is wrong; record the numbers in follow-ups and fix forward.
- [ ] A bar shows a fill proportional to the percentage (visual check: a 50% bar is half full; the colour changes as it gets high).
- [ ] Click Refresh twice quickly. Expect: at most one request per 10 s (check `pgrep -a curl` shows a short-lived process at most once per click burst); no HTTP 429 message.
- [ ] While `pgrep -a curl` shows the process, `ps -o args= -p <pid>`. Expect: the args are only `curl -q --silent --show-error --max-time 15 --config -`; no token and no URL on the command line.
- [ ] Network down (turn off Wi-Fi) with the opt-in on, then Refresh. Expect: log totals for all tools still update at once (they never wait for the network); the Claude Limits area shows a one-line "Couldn't reach Claude's usage endpoint: ..." (after at most 15 s), and the last good bars stay.
- [ ] Turn the opt-in back off. Expect: the bars disappear on the next refresh and the hint returns.

## 8. Expired or invalid token, and tools not installed

Never edit your real `~/.claude/.credentials.json`. Use a fake config dir.

```sh
export FAKE=$(mktemp -d /tmp/ms-p5-claude.XXXXXX)
printf '{"claudeAiOauth":{"accessToken":"not-a-real-token","expiresAt":1}}' > "$FAKE/.credentials.json"
mkdir -p "$FAKE/projects/x"; : > "$FAKE/projects/x/empty.jsonl"   # so the Claude section is "Ready" and shows its limits note
CLAUDE_CONFIG_DIR=$FAKE ./target/release/ms-terminal
```

- [ ] With the opt-in on, Claude Code section, expired token (`expiresAt` is in 1970). Expect: the one line "Claude Code sign-in expired. Run claude to refresh it." and no crash, no blank section, and no `curl` process.
- [ ] Change the fake file to `"expiresAt":99999999999999` (far future) and Refresh. Expect: the request is made with a bogus token and the line reads "Claude rejected the stored sign-in. Run claude to refresh it." (HTTP 401). If you are offline you see the "Couldn't reach ..." line instead.
- [ ] Delete the fake file and Refresh. Expect: "No Claude Code sign-in found."
- [ ] With the fake dir the Claude section has no log data, so below the limits line it reads "No usage recorded in the last 30 days." That is expected. (Without the `projects` dir it would read `Not found: ... Is Claude Code installed?` and the limits line would not be shown.)
- [ ] Codex not installed: `CODEX_HOME=$(mktemp -d) ./target/release/ms-terminal`, open the tab, Codex section. Expect: `Not found: /tmp/.... Is Codex installed?` (one line), while the Claude Code and OpenCode sections still show their data.
- [ ] OpenCode not installed: `XDG_DATA_HOME=$(mktemp -d) ./target/release/ms-terminal`. Expect: `Not found: ... Is OpenCode installed?`; the other tools are unaffected.
- [ ] Locked or odd DB (optional): `chmod 000` a copy of the DB and point `XDG_DATA_HOME` at it, or use an empty file as `opencode/opencode.db`. Expect: a one-line "Can't read OpenCode database: ..." in the OpenCode section only.
- [ ] `rm -r "$FAKE"` afterwards.

## 9. Visual items (deferred from the tasks, nobody has seen them yet)

- [ ] Tab title reads "AI Usage" with its x button, and looks right when inactive and active.
- [ ] The segmented tool tabs switch sections; the selected one is highlighted.
- [ ] A progress bar at a known value: with the opt-in on and a known percentage (e.g. 42%), the bar is filled about that far and the text says "42% used".
- [ ] The daily chart shows 30 bars, the last one is today, labels look like "Dec 5" and are not cramped, and a day with no usage is an empty slot (not a missing one).
- [ ] Totals: the main number "NNN tokens" is the normal colour; the `in ... · out ... · cache read ... · cache write ...` line under it is muted and smaller.
- [ ] The "Updated HH:MM:SS" text and the Refresh button sit on the right of the header; the text updates every 5 s.
- [ ] Resize the window narrow and wide: the tables and chart do not overflow or overlap; dark and light themes are both readable.

## 10. Build gates and the still-open checklists

- [ ] `cargo clippy --workspace --all-targets -- -D warnings`. Expect: no warnings.
- [ ] `cargo fmt --check`. Expect: no output.
- [ ] `cargo test --workspace`. Expect: all pass (baseline before Plan 5 was 640 tests; the number now is higher).
- [ ] `cargo build --release -p ms-app`. Expect: succeeds.
- [ ] Plan 4 acceptance is still pending: run `docs/superpowers/acceptance/2026-12-05-plan-4-checklist.md` against this build.
- [ ] Plan 3 acceptance is still pending: run `docs/superpowers/acceptance/2026-11-27-plan-3-checklist.md` against this build.

## Known limits (not checkboxes)

- No cost figures: tokens only (spec section 7.5 amended).
- Antigravity is not covered.
- The poll keeps running while the tab is open but in the background.
- Claude limits use an unofficial endpoint and may break without notice.
- See `docs/superpowers/plans/2026-12-05-plan-5-followups.md`.
