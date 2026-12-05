# Plan 5 follow-ups (carry into Plan 6+)

Deferred from Plan 5's task and whole-branch reviews, after the final fix wave. None blocked acceptance.

## Acceptance still pending
- The author has not yet run `docs/superpowers/acceptance/2026-12-05-plan-5-checklist.md` (AI usage tab). Failures are fixed forward.
- The Plan 4 and Plan 3 checklists (`2026-12-05-plan-4-checklist.md`, `2026-11-27-plan-3-checklist.md`) are also still pending; run them against a Plan 5 or later build.
- Highest-value Plan 5 checks, all verified only in code or unit tests so far:
  - the `utilization` scale of the Claude usage endpoint against Claude Code's `/usage`;
  - today's Claude output tokens against the `jq` one-liner;
  - the visual render of the tab (progress bar fill, 30-bar chart, muted secondary line);
  - Codex forked or resumed sessions (see below).

## Claude Code
- Explicit-null token fields were tolerated in the fix wave, but a line whose `usage` is otherwise malformed is still dropped whole.
- A symlinked `.jsonl` file is skipped.
- A file rewritten in place (same inode) that grows past the old offset cannot be detected, so its tail is read as if appended.
- Claude history memory: every record is kept in memory for 30 days of summaries.
- A non-integer `expiresAt` in the credentials file reports "No Claude Code sign-in found." instead of something more precise.
- Only 3 of the 8 `LimitsError` Display texts are covered by a test.
- A backwards clock step delays the next non-forced limits fetch until the clock catches up (a forced Refresh still works, bounded by the 10 s gap).

## Codex
- Forked or resumed Codex sessions: the reviewer could not judge whether replayed history is counted twice. Check at acceptance (checklist section 4).
- `cache_write` semantics were inferred from data that is all zero, so a future Codex version that reports it may be mapped wrongly.
- Stale records after a file Reset re-read error self-heal on the next refresh but are shown meanwhile.
- `delta_since` is hard to read (readability only).

## OpenCode
- A failed query keeps the previous records, but there is no test that proves it.
- `NotFound` keeps the stale records in the engine; the view hides them.
- When `modelID` is null the row falls back to the provider name; this is untested against real data.
- Dependency order in `crates/ms-usage/Cargo.toml` is not alphabetical.

## Engine and refresh
- `with_parts` omits tools that have no provider.
- `usage_dump` uses `unwrap_or(0)` on a clock error.
- A refresh that panics inside the engine is not caught: `in_flight` stays true until the tab is reopened, and the lock is only recovered from poisoning. The gpui background-task panic behaviour (whether it aborts or is swallowed) was not verified.
- A non-forced tick that arrives while a refresh is in flight is dropped by design; a forced one is queued.
- Races, both benign: a log refresh can briefly show older Claude limits than a fetch that just recorded newer ones; switching the opt-in off and on quickly can clear `fetch_in_flight` early, giving at most one extra fetch (bounded by the fetch gap).
- `plan_refresh` is near-tautological as a unit test; `open_usage`, `refresh` and the poll are untested because they need a gpui test context.
- `UsageViewEvent` duplicates `DiffViewEvent`.

## View
- Failed with zero usage still shows zero totals under the failure message.
- Percentages use `{:.0}` formatting, which rounds half to even (41.5 shows 42, 40.5 shows 40).
- `rows_table` takes a bool flag instead of two functions.
- The view assumes the single window already used by the other tabs.

## Known limits
- No cost: fast-mode and long-context token pricing do not matter, so they are not modelled.
- Antigravity is out of scope.
- The 5 s poll keeps running while the tab is open but in the background; there is no pause on hide.
- Claude limits come from an unofficial endpoint (`curl` with the OAuth token on stdin) and may break; there is no fallback.
