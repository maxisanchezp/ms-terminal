# ms-terminal Plan 5 — AI Usage Tab Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a read-only "AI Usage" center tab that shows token usage for Claude Code, Codex and OpenCode, plus usage limits where available:
- today, 7 days and 30 days;
- by model and by project;
- a daily chart.

**Architecture:**
- A new UI-free crate, `ms-usage`, holds everything that blocks or parses. It has one provider per tool behind a `Provider` trait (spec §7.5 "one provider module per tool behind a common interface") and incremental readers, so a refresh reads only appended bytes. It also has a pure `summarize`, the opt-in Claude limits fetch (through `curl`), and a `UsageEngine` that ties them together.
- `ms-app` gains:
  - a singleton `Usage` center tab (`UsageView`, router context `UsageView`) that runs `UsageEngine::refresh` on a background thread when it opens and every 5 s after that;
  - a palette command "Open AI Usage".

**Tech Stack:**
- Rust 1.98, edition 2024.
- gpui-kit 0.11: `TabBar`, `BarChart`, `Progress`, `DescriptionList`, `Button`.
- `rusqlite` 0.41 (`bundled`), which is new.
- `chrono` 0.4, `serde` and `serde_json`, all already locked.
- The `curl` CLI, only for the opt-in Claude limits.

**Spec:** `docs/superpowers/specs/2026-11-27-ms-terminal-design.md`. Relevant sections:
- §2 goal 10;
- §7.2, where the central area holds AI usage tabs;
- §7.5, amended 2026-12-05: **no cost anywhere**; the setting is named `usage.claude_limits_opt_in`.

**API references for implementers:**
- `docs/superpowers/research/2026-12-05-plan-5-ai-usage-map.md` ("p5 map §N"). It holds the data formats, kit components and app wiring.
- `docs/superpowers/research/2026-12-05-plan-4-explorer-git-map.md` ("p4 map §N").
- `docs/superpowers/research/2026-11-27-gpui-kit-0.11-api-map.md` ("map §N").

Items marked UNVERIFIED there must be confirmed against `~/.cargo/registry/src/` before you rely on them.

**Inputs from Plan 4:** `docs/superpowers/plans/2026-12-05-plan-4-followups.md`, only its "Router / docs" section (Task 7).

## Global Constraints

- Linux only (Wayland + Vulkan). Pinned majors: `gpui-kit = "0.11"`, `alacritty_terminal = "0.26"`, `notify = "9"`.
- **Dependencies:**
  - The only new crates.io dependency is `rusqlite = { version = "0.41", features = ["bundled"] }`, in `ms-usage` only.
  - Already-locked crates may become direct dependencies: `serde` (`derive`), `serde_json`, `chrono = "0.4"` (default features; `clock` is already enabled in the lock), and `tempfile` as a dev-dependency.
  - No HTTP crate. If anything else seems necessary, report NEEDS_CONTEXT.
- **No cost, price or money figure anywhere** (spec §7.5, author decision 2026-12-05). Show tokens and limits only.
- **Local-only by default.** The only network access is one `curl` GET to `https://api.anthropic.com/api/oauth/usage`, and only while `usage.claude_limits_opt_in` is `true`. When the setting is false, the credentials file is not even opened.
- **The data sources are read-only.** Never write, lock, truncate or rewrite any file under `~/.claude`, `~/.codex` or the OpenCode data dir.
  - Open the OpenCode DB with `OpenFlags::SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX`, never with `immutable=1`.
  - Query only the `message` table, by explicit column list. Never `SELECT *`: the same DB holds credentials (p5 map §3.3).
- **Credentials.** Deserialize only `claudeAiOauth.accessToken` and `claudeAiOauth.expiresAt`. Never refresh the token. It never appears in argv, environment, logs, errors, notifications or the UI; it reaches `curl` only through stdin (`--config -`).
- **Never block the UI thread.** All parsing, SQLite and `curl` run in `cx.background_spawn`. The first full read of the Claude logs (about 360 MB on the author's machine) must not freeze the window.
- **Tolerant parsing.** Skip unknown line types, malformed JSON and missing fields: every leaf is `Option` or `#[serde(default)]`. A tool's failure becomes a one-line reason in its section; it never panics and never hides the other tools.
- **Timestamps.** Log timestamps are UTC. Bucket them by **local** calendar day: `chrono::Local` in the app, generic `TimeZone` in `ms-usage`.
- **Token fields** are the same for every tool:
  - `input` = uncached input;
  - `output` = output, including reasoning;
  - `cache_read`;
  - `cache_write`.

  "Input + output" is what the daily chart and the headline numbers show.
- **Exact copy:**
  - tab title `AI Usage`;
  - command id `usage::Open`, titled `Open AI Usage`;
  - tool labels `Claude Code`, `Codex`, `OpenCode`;
  - other strings exactly as given in the tasks.
- **UI rules:**
  - Dark only; all colours come from the active theme.
  - Context names: the existing ones plus `UsageView`.
  - No default key binding: the command is palette-only, since the spec's six default shortcuts are fixed.
- **Tests:**
  - Tests never read the real home directory: every test uses a tempdir and explicit paths.
  - Test modules in `ms-app` start with `use std::prelude::v1::test;` (p4 map §8).
  - Strict TDD for pure logic.
- Commits: Conventional Commits. **No Co-Authored-By / AI attribution.** Never change git config or signing.

## Review Focus

1. **Double-counted Claude usage.**
   - Streamed content blocks repeat one (`message.id`, `requestId`) on 2–13 lines with identical usage.
   - Resumed sessions copy history into a new file.

   Totals must count each key once, globally across files (p5 map §3.1). → Task 2.
2. **Logs appended while being read.**
   - A half-written last line is neither lost nor counted twice.
   - A file that shrinks or is replaced is re-read from the start.
   - Appends show up on the next 5 s refresh.

   → Tasks 2 and 3.
3. **A tool that is not installed, or whose data changed shape:**
   - a missing `~/.codex`;
   - a missing OpenCode DB;
   - a DB without a `message` table;
   - a locked DB.

   Each shows a one-line reason in its own section; the other tools still show. → Tasks 2, 3, 4 and 6.
4. **Day boundaries in a non-UTC zone** (the author is UTC-3). A message sent at 22:00 local time counts for that local day, not the next UTC day. 7 and 30 days are inclusive of today. → Task 1.
5. **Claude limits handling.**
   - With the opt-in off, no file read and no process spawn.
   - With it on, the token never reaches argv or error text.
   - An expired token, a 401 or a 429 each show a specific message instead of a panic or a blank section.

   → Tasks 5 and 6.

---

### Task 1: `ms-usage` crate: model types, summary and limit helpers

**Files:**
- Create:
  - `crates/ms-usage/Cargo.toml`
  - `crates/ms-usage/src/lib.rs`
  - `crates/ms-usage/src/model.rs`
  - `crates/ms-usage/src/summary.rs`
  - `crates/ms-usage/src/limits.rs`

**Interfaces:**
- Produces, re-exported from `lib.rs` (crate doc: "UI-free; every IO call blocks, so run it on a background thread"):
  - `enum Tool { ClaudeCode, Codex, OpenCode }`, with `Tool::ALL: [Tool; 3]` in that order and `fn label(self) -> &'static str` returning the exact copy above.
  - `#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)] struct Tokens { input: u64, output: u64, cache_read: u64, cache_write: u64 }`, with:
    - `fn add(&mut self, other: &Tokens)`;
    - `fn fresh(&self) -> u64` (input + output);
    - `fn is_zero(&self) -> bool`.
  - `#[derive(Clone, Debug, PartialEq)] struct UsageRecord { at_ms: i64 /* unix ms, UTC */, model: String, project: Option<String> /* cwd as recorded */, tokens: Tokens }`.
  - `#[derive(Clone, Debug, PartialEq)] struct LimitWindow { label: String, used_percent: f64, resets_at_s: Option<i64> }`.
  - `#[derive(Clone, Debug, PartialEq)] enum Availability { Ready, NotFound(PathBuf), Failed(String) }`.
  - In `summary.rs`:
    - `struct Row { name: String, tokens: Tokens }`;
    - `struct DayPoint { date: chrono::NaiveDate, tokens: Tokens }`;
    - `#[derive(Default)] struct Summary { today: Tokens, last_7_days: Tokens, last_30_days: Tokens, by_model: Vec<Row>, by_project: Vec<Row>, daily: Vec<DayPoint> }`;
    - `fn summarize<Tz: chrono::TimeZone>(records: &[UsageRecord], now_ms: i64, tz: &Tz) -> Summary`.
  - In `limits.rs`:
    - `enum LimitStatus { Active { used_percent: f64, resets_in_s: Option<i64> }, Expired }`;
    - `fn limit_status(w: &LimitWindow, now_s: i64) -> LimitStatus`;
    - `fn window_label(window_minutes: u64) -> String`.
- Rules for `summarize`:
  - A record's day is its local date in `tz`. "Today" is the local date of `now_ms`.
  - A record dated after today counts as today (clock skew).
  - The 7-day window is `[today-6, today]` and the 30-day window is `[today-29, today]`, both inclusive.
  - `by_model` and `by_project` cover 30 days, omit all-zero rows, and are sorted by `fresh()` descending, then name ascending. Records with `project: None` go under the project `(unknown)`.
  - `daily` has exactly 30 entries, oldest first, including zero days.
- Rules for `limit_status`: `Expired` when `resets_at_s <= now_s`, otherwise `Active`, with `used_percent` clamped to 0..=100.
- `window_label` values:
  - 300 → `"5 hours"`;
  - 1440 → `"Daily"`;
  - 10080 → `"Weekly"`;
  - other multiples of 60 → `"{n/60} hours"`;
  - anything else → `"{n} minutes"`.

- [ ] **Step 1: Write failing tests** in `summary.rs` and `limits.rs`. Use `tz = FixedOffset::west_opt(3 * 3600)` and `now` = `2026-12-05T02:00:00Z`, which is Dec 4, 23:00 local.
  - `record_at_local_evening_counts_today`: a record at `2026-12-05T01:00:00Z` (Dec 4, 22:00 local) is in `today`. A record at `2026-12-04T02:30:00Z` (Dec 3, 23:30 local) is not in `today`, but is in `last_7_days`.
  - `seven_and_thirty_day_windows_are_inclusive`: a record 6 local days back is in 7 days. One 7 days back is in 30 days only. One 30 days back is in neither.
  - `daily_has_30_points_oldest_first`: the length is 30, `daily[29].date` is Dec 4, and a gap day has zero tokens.
  - `rows_sorted_by_fresh_then_name_and_unknown_project`.
  - `future_record_counts_as_today`.
  - `limit_status_expired_and_clamped`: 140.0 becomes 100.0, and `resets_at_s == now` gives `Expired`.
  - `window_label_values`: one assertion per rule above.
- [ ] **Step 2:** Run `cargo test -p ms-usage`. Expected: FAIL (does not compile).
- [ ] **Step 3: Implement.** In `Cargo.toml`, use `chrono = "0.4"`, `serde = { version = "1", features = ["derive"] }`, `serde_json = "1"`, and dev `tempfile = "3"`. The workspace already globs `crates/*`.
- [ ] **Step 4:** Run `cargo test -p ms-usage` and `cargo clippy -p ms-usage --all-targets -- -D warnings`. Expected: PASS and clean.
- [ ] **Step 5:** `git commit -m "feat(usage): add usage model, local-day summary and limit helpers"`

---

### Task 2: Incremental JSONL reader and the Claude Code provider

**Files:**
- Create:
  - `crates/ms-usage/src/tail.rs`
  - `crates/ms-usage/src/provider.rs`
  - `crates/ms-usage/src/claude.rs`

**Interfaces:**
- Produces, in `tail.rs`:
  - `#[derive(Default)] struct TailState` (byte offset of the first unconsumed byte, plus `(dev, ino)` from `std::os::unix::fs::MetadataExt`);
  - `enum TailOutcome { Unchanged, Appended, Reset }`;
  - `fn read_appended(path: &Path, state: &mut TailState, on_line: &mut dyn FnMut(&[u8])) -> io::Result<TailOutcome>`.
- Rules for `read_appended`:
  - It delivers only complete lines (`\n`-terminated, without the `\n`) and advances the offset past the last `\n`. A trailing partial line stays for the next call.
  - When the file shrank below the offset, or its `(dev, ino)` changed, it delivers nothing, sets the offset to 0, and returns `Reset`. The caller discards what it derived from the file and calls again.
  - Read with `BufReader::read_until`; never read the whole file into a `String`.
- Produces, in `provider.rs`:

```rust
pub trait Provider: Send {
    fn tool(&self) -> Tool;
    /// Re-reads whatever changed since the last call. Blocking IO.
    fn refresh(&mut self) -> Availability;
    fn records(&self) -> &[UsageRecord];
    fn limits(&self) -> Vec<LimitWindow> { Vec::new() }
}
```

- Produces, in `claude.rs`:
  - `ClaudeProvider::new(projects_dir: PathBuf)`;
  - `fn parse_claude_line(line: &[u8]) -> Option<(String /* dedup key */, UsageRecord)>`.
- Rules for `parse_claude_line` (field paths in p5 map §3.1):
  - Only `type == "assistant"` lines with `message.usage` and a `message.id` produce a record.
  - Skip `message.model == "<synthetic>"` and all-zero usage.
  - The key is `"{message.id}\u{0}{requestId or ""}"`.
  - Field mapping:
    - `input_tokens` → `input`;
    - `output_tokens` → `output`;
    - `cache_read_input_tokens` → `cache_read`;
    - `cache_creation_input_tokens` → `cache_write`.
  - `timestamp` is RFC 3339 → `at_ms`; an unparsable timestamp skips the line. `project` = `cwd`.
  - Before calling `serde_json`, skip lines that do not contain the bytes `"assistant"`.
- Rules for `ClaudeProvider::refresh`:
  - **Discovery.** Find every `*.jsonl` under `projects_dir` to depth 4, which includes `<slug>/<session>/subagents/*.jsonl`.
  - **Dedup.** Keep one global `HashSet` of keys across all files.
  - **Full rebuild.** A `Reset` from any file, or a previously seen file that disappeared, clears all records, keys and tail states, then re-reads everything.
  - **Missing directory.** `projects_dir` missing gives `NotFound(projects_dir)` and no records.

- [ ] **Step 1: Write failing tests.** Fixtures are JSON lines written inline into a `tempfile::tempdir()`.
  - In `tail.rs`:
    - `delivers_complete_lines_and_keeps_partial`: write `"a\nb"` and get `["a"]`; append `"c\n"` and get `["bc"]`.
    - `unchanged_when_nothing_appended`.
    - `reset_when_truncated`.
    - `reset_when_replaced_by_rename`.
  - In `claude.rs`:
    - `parse_maps_usage_fields_and_timestamp`.
    - `synthetic_non_assistant_and_malformed_lines_ignored`.
    - `streamed_duplicates_count_once`: 3 lines with the same `message.id` and `requestId` give 1 record.
    - `duplicates_across_files_count_once`: a main file plus a `subagents/agent-x.jsonl` copying one line.
    - `subagent_files_are_included`.
    - `appended_lines_picked_up_on_next_refresh`.
    - `rewritten_file_triggers_full_rebuild_without_double_count`.
    - `missing_dir_is_not_found`.
- [ ] **Step 2:** Run `cargo test -p ms-usage`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test -p ms-usage` and clippy. Expected: PASS and clean.
- [ ] **Step 5:** `git commit -m "feat(usage): add incremental jsonl reader and claude code provider"`

---

### Task 3: Codex provider (tokens and rate limits)

**Files:**
- Create: `crates/ms-usage/src/codex.rs`

**Interfaces:**
- Consumes: `tail::read_appended`, `Provider`, `window_label`.
- Produces: `CodexProvider::new(sessions_dir: PathBuf)`, implementing `Provider` with `limits()`.
- Per-file state: the tail, `model: String` (initially `"unknown"`), `project: Option<String>`, the last cumulative totals, and the file's records. A `Reset` on a file clears only that file's state and records.
- Line rules (field paths in p5 map §3.2):
  - `type == "session_meta"` → `project = payload.cwd`.
  - `type == "turn_context"` → `model = payload.model`. Also `project = payload.cwd` when present.
  - `type == "event_msg"` and `payload.type == "token_count"` with a non-null `payload.info.total_token_usage` → read the cumulative `{input_tokens, cached_input_tokens, cache_write_input_tokens, output_tokens}`.
    - **Delta.** The delta is the current total minus the previous one. If any field decreased, the counter restarted, so the delta is the current total.
    - **Zero delta.** A zero delta adds no record.
    - **Record.** Otherwise add a record at the line's `timestamp`, with:
      - `input` = Δinput − Δcached − Δcache_write (saturating);
      - `cache_read` = Δcached;
      - `cache_write` = Δcache_write;
      - `output` = Δoutput.
    - Ignore `token_usage_record` lines: they would double count.
  - `payload.rate_limits` on a `token_count` line → a candidate snapshot timestamped with the line. The provider keeps the newest snapshot across all files.
    - `primary` and `secondary`, each with non-null `{used_percent, window_minutes, resets_at}`, become `LimitWindow { label: window_label(window_minutes), used_percent, resets_at_s: resets_at }`.
    - Null windows are skipped.
- Discovery: `*.jsonl` under `sessions_dir`, to depth 4 (`YYYY/MM/DD/file`). A missing directory gives `NotFound`.

- [ ] **Step 1: Write failing tests:**
  - `cumulative_totals_become_deltas`: totals of 100, 150, 150 and 400 output tokens give records of 100, 50 and 250.
  - `counter_restart_starts_new_delta`.
  - `cached_input_is_split_out`: input 1000 with cached 800 gives `input` 200 and `cache_read` 800.
  - `model_from_latest_turn_context_and_unknown_before_any`.
  - `null_info_and_token_usage_record_ignored`.
  - `latest_rate_limits_win_across_files`, with a null `secondary` skipped and 10080 labelled `"Weekly"`.
  - `appended_lines_picked_up_on_next_refresh`.
  - `missing_dir_is_not_found`.
- [ ] **Step 2:** Run `cargo test -p ms-usage`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test -p ms-usage` and clippy. Expected: PASS and clean.
- [ ] **Step 5:** `git commit -m "feat(usage): add codex provider with rate limits"`

---

### Task 4: OpenCode provider (read-only SQLite)

**Files:**
- Create: `crates/ms-usage/src/opencode.rs`
- Modify: `crates/ms-usage/Cargo.toml` (adds `rusqlite = { version = "0.41", features = ["bundled"] }`)

**Interfaces:**
- Produces: `OpenCodeProvider::new(db_path: PathBuf)`, implementing `Provider`.
- Rules:
  - **Missing DB.** A missing `db_path` gives `NotFound(db_path)`.
  - **Fingerprint.** The fingerprint is `(mtime, len)` of `db_path` and of `<db_path>-wal` (absent counts as `None`). While it is unchanged, return `Ready` without querying.
  - **Connection.** Open a fresh connection per query with `OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX` and `busy_timeout(2 s)`, then drop it. Never hold a connection between refreshes.
  - **Query.** Exactly:

```sql
SELECT time_created,
       json_extract(data, '$.providerID'), json_extract(data, '$.modelID'),
       json_extract(data, '$.path.cwd'),
       json_extract(data, '$.tokens.input'), json_extract(data, '$.tokens.output'),
       json_extract(data, '$.tokens.reasoning'),
       json_extract(data, '$.tokens.cache.read'), json_extract(data, '$.tokens.cache.write')
FROM message
WHERE json_extract(data, '$.role') = 'assistant'
  AND json_extract(data, '$.tokens') IS NOT NULL
```

  - **Mapping:**
    - `model` = `"{providerID}/{modelID}"`, or `modelID` alone when the provider is null;
    - `project` = `path.cwd`;
    - `input` = `tokens.input`;
    - `output` = `tokens.output + tokens.reasoning`;
    - `cache_read` = `tokens.cache.read`;
    - `cache_write` = `tokens.cache.write`;
    - `at_ms` = `time_created`;
    - null counts are 0, and all-zero rows are skipped.
  - **Failure.** Any SQLite error gives `Failed(format!("Can't read OpenCode database: {e}"))`, and the previous records are kept.

- [ ] **Step 1: Write failing tests.** Build a temp DB with `CREATE TABLE message(id TEXT, session_id TEXT, time_created INTEGER, time_updated INTEGER, data TEXT)` plus a decoy `CREATE TABLE credential(value TEXT)`.
  - `assistant_rows_become_records_with_reasoning_in_output`.
  - `user_rows_and_rows_without_tokens_ignored`.
  - `provider_less_model_uses_model_id`.
  - `new_rows_picked_up_on_refresh`.
  - `missing_db_is_not_found`.
  - `db_without_message_table_fails_with_reason`: `Failed(s)` where `s` starts with `"Can't read OpenCode database"`.
- [ ] **Step 2:** Run `cargo test -p ms-usage`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test -p ms-usage`, clippy, and `cargo build --release -p ms-usage` (the bundled SQLite compiles). Expected: clean.
- [ ] **Step 5:** `git commit -m "feat(usage): add read-only opencode provider"`

---

### Task 5: Opt-in Claude limits (credentials, `curl`, response parsing)

**Files:**
- Create: `crates/ms-usage/src/claude_limits.rs`

**Interfaces:**
- Produces: `#[derive(Clone, Debug, PartialEq)] enum LimitsError`. Its `Display` text is exact:

| Variant | Message |
|---|---|
| `NotSignedIn` | `No Claude Code sign-in found.` |
| `Expired` | `Claude Code sign-in expired. Run claude to refresh it.` |
| `Unauthorized` | `Claude rejected the stored sign-in. Run claude to refresh it.` |
| `RateLimited` | `Claude's usage endpoint is rate limiting; will retry.` |
| `CurlMissing` | `curl not found on PATH.` |
| `Http(u16)` | `Claude's usage endpoint returned HTTP {code}.` |
| `Network(String)` | `Couldn't reach Claude's usage endpoint: {msg}` |
| `BadResponse` | `Unexpected response from Claude's usage endpoint (unofficial, may have changed).` |

- Produces these functions:
  - `fn read_access_token(credentials: &Path, now_ms: i64) -> Result<String, LimitsError>`.
    - Deserialize only `{ claudeAiOauth: { accessToken, expiresAt } }`, ignoring every other key.
    - A missing or unreadable file, or a missing token, gives `NotSignedIn`.
    - `expiresAt <= now_ms` gives `Expired`.
    - A token containing `"`, `\`, `\r` or `\n` gives `NotSignedIn`, because it can't be put in curl config safely.
  - `fn curl_config(token: &str) -> String`, which returns exactly:

```
url = "https://api.anthropic.com/api/oauth/usage"
header = "Authorization: Bearer <token>"
header = "anthropic-beta: oauth-2025-04-20"
header = "Accept: application/json"
write-out = "\n%{http_code}"
```

  - `fn interpret_curl(exit_ok: bool, stdout: &str, stderr: &str) -> Result<String /* body */, LimitsError>`.
    - A failed exit gives `Network` with the first stderr line, capped at 200 chars.
    - Otherwise the last stdout line is the HTTP code:
      - 200 → the body;
      - 401 or 403 → `Unauthorized`;
      - 429 → `RateLimited`;
      - anything else → `Http(code)`.
  - `fn parse_usage_response(body: &str) -> Result<Vec<LimitWindow>, LimitsError>`.
    - Recognised keys, in this order:
      - `five_hour` → `"5 hours"`;
      - `seven_day` → `"Weekly"`;
      - `seven_day_opus` → `"Weekly (Opus)"`;
      - `seven_day_sonnet` → `"Weekly (Sonnet)"`.
    - Each is `{utilization, resets_at}`. `utilization` is a percentage (0–100), clamped. `resets_at` is RFC 3339; if it doesn't parse, `resets_at_s` is `None`.
    - A null or missing window, or a missing `utilization`, is skipped.
    - A body that is not a JSON object gives `BadResponse`.
  - `fn fetch_claude_limits(credentials: &Path, now_ms: i64) -> Result<Vec<LimitWindow>, LimitsError>`. It runs `curl --silent --show-error --max-time 15 --config -` with `curl_config` written to stdin and stdout and stderr piped. A spawn `NotFound` gives `CurlMissing`. The token is never in the args or the environment.
- Ruling (p5 map §3.4 marks the scale UNVERIFIED): `utilization` is treated as a percentage. If it turns out to be a fraction, the bars read near 0 %. The acceptance checklist compares the values against Claude Code's `/usage`.

- [ ] **Step 1: Write failing tests** (none spawns `curl` or touches the network):
  - `read_token_ok_ignores_other_keys`: the file has an extra `mcpOAuth` object.
  - `read_token_missing_file_expired_and_unsafe`.
  - `curl_config_exact_text`.
  - `interpret_curl_codes`: 200, 401, 403, 429 and 500, plus a failed exit.
  - `parse_windows_in_order_with_labels`.
  - `parse_skips_null_windows_and_clamps`.
  - `parse_bad_resets_at_is_none`.
  - `parse_non_object_is_bad_response`.
- [ ] **Step 2:** Run `cargo test -p ms-usage`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test -p ms-usage` and clippy. Expected: PASS and clean.
- [ ] **Step 5:** `git commit -m "feat(usage): add opt-in claude limits via curl"`

---

### Task 6: `UsageEngine` and data paths

**Files:**
- Create: `crates/ms-usage/src/engine.rs`

**Interfaces:**
- Produces:
  - `#[derive(Clone, Debug, PartialEq)] struct UsagePaths { claude_dir: PathBuf, codex_home: PathBuf, opencode_db: PathBuf }`.
  - `UsagePaths::resolve(env: impl Fn(&str) -> Option<OsString>) -> Option<UsagePaths>`, which returns `None` when `HOME` is unset or empty. Paths:
    - `claude_dir`: `$CLAUDE_CONFIG_DIR`, else `$HOME/.claude`;
    - `codex_home`: `$CODEX_HOME`, else `$HOME/.codex`;
    - `opencode_db`: `$XDG_DATA_HOME/opencode/opencode.db`, else `$HOME/.local/share/opencode/opencode.db`.
  - `struct RefreshOptions { claude_limits_opt_in: bool, force: bool }`.
  - `#[derive(Clone)] struct ToolReport { tool: Tool, availability: Availability, summary: Summary, limits: Vec<LimitWindow>, limits_note: Option<String> }`.
  - `type LimitsFetcher = Box<dyn FnMut(i64 /* now_ms */) -> Result<Vec<LimitWindow>, LimitsError> + Send>`.
  - `UsageEngine::new(paths: &UsagePaths) -> UsageEngine`. It uses the three real providers (`claude_dir/projects`, `codex_home/sessions`, `opencode_db`) and a fetcher calling `fetch_claude_limits(&claude_dir.join(".credentials.json"), now)`.
  - `UsageEngine::with_parts(providers: Vec<Box<dyn Provider>>, fetcher: LimitsFetcher) -> UsageEngine`.
  - `fn refresh<Tz: TimeZone>(&mut self, now_ms: i64, tz: &Tz, opts: RefreshOptions) -> Vec<ToolReport>`. It refreshes every provider, then calls `summarize`. Reports come in `Tool::ALL` order.
  - `pub const CLAUDE_LIMITS_OFF: &str = "5-hour and weekly limits are off. Set \"usage\": { \"claude_limits_opt_in\": true } in settings.json to read them from Claude's unofficial usage endpoint (may break).";`
  - `pub const CODEX_NO_LIMITS: &str = "No rate-limit data in the Codex logs yet.";`
- Rules for Claude limits:
  - **Opt-in off.** The fetcher is never called, the cache is cleared, `limits` is empty, and `limits_note` is `Some(CLAUDE_LIMITS_OFF)`.
  - **Opt-in on.** Fetch when there is no cached attempt, when the last attempt is ≥ 60 s old, or when `force` is set.
  - **On error.** `limits` keeps the last successful windows (if any), and `limits_note` is `Some(err.to_string())`.
  - **On success.** `limits_note` is `None`.
- Codex: `limits` comes from the provider. When it is empty, `limits_note` is `Some(CODEX_NO_LIMITS)`.
- OpenCode: no limits, and the note is `None`.

- [ ] **Step 1: Write failing tests**, with fake providers and a fetcher that counts its calls:
  - `opt_out_never_calls_fetcher_and_sets_hint`.
  - `opt_in_fetches_at_most_once_a_minute_unless_forced`: refreshes at t, t+30 s, t+61 s, and t+62 s with force give 3 calls.
  - `fetch_error_keeps_last_good_windows_with_note`.
  - `reports_follow_tool_order_with_availability`.
  - `codex_without_limits_gets_note`.
  - `paths_resolve_defaults_and_overrides`.
  - `paths_none_without_home`.
- [ ] **Step 2:** Run `cargo test -p ms-usage`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test -p ms-usage` and clippy. Expected: PASS and clean.
- [ ] **Step 5:** `git commit -m "feat(usage): add usage engine and data path resolution"`

---

### Task 7: App wiring: command, router context and the `Usage` tab skeleton

**Files:**
- Create:
  - `crates/ms-app/src/usage/mod.rs`
  - `crates/ms-app/src/usage/view.rs`
- Modify:
  - `crates/ms-app/Cargo.toml` (adds `ms-usage` and `chrono = "0.4"`)
  - `crates/ms-app/src/main.rs`
  - `crates/ms-app/src/actions.rs`
  - `crates/ms-keymap/src/commands.rs`
  - `crates/ms-app/src/input_router.rs`
  - `crates/ms-app/src/workspace.rs`
  - `crates/ms-app/src/workspace_model.rs`
  - `docs/superpowers/plans/2026-12-05-plan-4-followups.md`

**Interfaces:**
- Consumes: `ms_usage::{UsageEngine, UsagePaths, RefreshOptions, ToolReport, Tool}`; `AppState.settings.get().usage.claude_limits_opt_in` (p5 map §1.4); the panel-view contract from `git/diff_view.rs` (p5 map §1.1).
- Produces:
  - Action `usage::Open` in `define_actions!`, with registry title `("usage::Open", "Open AI Usage")`. There is no default binding.
  - Router: `"UsageView"` is added to `OURS` (array length 9; update the doc comment).
  - Carry-ins from the Plan 4 follow-ups "Router / docs" section:
    - fix the doc-line indentation;
    - add the missing blank line;
    - add tests asserting that `Dialog` and `Command` stay overlays under `Explorer`, `GitPanel`, `GitDiff` and `UsageView`.

    Tick those items in the follow-ups doc.
  - `TabKind::Usage` and `Item::Usage(Entity<UsageView>)`, with arms in `id`, `focus_handle`, `panel`, `has_focus`, `painted_bounds`, `kind`, `terminal` and `close_item` (p5 map §1.1). `should_quit_when_closed` is unchanged: a Usage tab does not keep the app alive.
  - `Workspace::open_usage(&mut self, window, cx)`:
    - it is a singleton, like `search_all_files`;
    - an existing tab is focused and gets `refresh(true, cx)`;
    - otherwise a new tab is placed in `tabs_target(focused)` and focused.

    The `.on_action` handler sits next to `ToggleGitPanel`.
  - `UsageView` (`usage/view.rs`):
    - `.key_context("UsageView")`, panel title `AI Usage`, `closable=false` on the base `Panel`, a close button on the component `Panel` (as in `DiffView`);
    - `new(window, cx)` resolves `UsagePaths::resolve(|k| std::env::var_os(k))` and holds an `Arc<std::sync::Mutex<UsageEngine>>`;
    - `refresh(&mut self, force: bool, cx)`:
      - if a refresh is already in flight, it only sets a `pending_force` flag;
      - otherwise it reads the opt-in flag, runs `engine.lock().refresh(now_ms, &chrono::Local, opts)` in `cx.background_spawn`, stores `reports: Option<Vec<ToolReport>>` and `updated_at`, then calls `cx.notify()`;
    - a poll task, started in `new` and stored in a field so dropping the view cancels it, calls `refresh(false)` immediately and then every 5 s via `cx.background_executor().timer(..)`.
  - Ruling: spec §7.5's "on file changes" is met by this 5 s poll, not the watcher `Hub`. The Hub is non-recursive and carries no paths (p5 map §1.5). Claude alone would need about 250 directory subscriptions, and the OpenCode WAL would wake it constantly. Each provider's refresh is a stat of about 300 files plus the appended bytes. The cost if wrong: up to 5 s of latency, and one stat sweep every 5 s while the tab is open.
  - Render states in this task:
    - `HOME` unset → `Can't find your home directory ($HOME is not set).`;
    - before the first report → `Loading usage…`;
    - after it → one line per tool, `"<label>: <availability>"`. This is a placeholder; Task 8 replaces it.

- [ ] **Step 1: Write failing tests:**
  - In `workspace_model.rs`: `usage_tabs_do_not_keep_app_alive` (`should_quit_when_closed(&[TabKind::Usage]) == true`).
  - In `input_router.rs`:
    - `usage_view_is_ours_and_global_keys_route`, mirroring the existing `GitDiff` routing test;
    - `dialog_and_command_stay_overlays_under_sidebar_and_usage_contexts`.
  - `every_builtin_command_has_an_action_type` covers `usage::Open` once the title is added. Add the title first and watch that test fail.
- [ ] **Step 2:** Run `cargo test -p ms-app -p ms-keymap`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo build --release`. Expected: clean.
- [ ] **Step 5:** `git commit -m "feat(app): add AI usage tab skeleton and open command"`

---

### Task 8: Usage view rendering

**Files:**
- Create: `crates/ms-app/src/usage/format.rs`
- Modify: `crates/ms-app/src/usage/view.rs`

**Interfaces:**
- Consumes: `ToolReport`, `Summary`, `limit_status`, and the kit `TabBar`, `Tab`, `Progress`, `DescriptionList`, `BarChart`, `Button` and `Tag` (signatures in p5 map §2). No `DataTable`: it would need a router exemption (p5 map §1.2).
- Produces, in `format.rs` (pure):
  - `fn format_tokens(n: u64) -> String`:
    - below 1,000 → the plain number;
    - then `K`, `M` and `B`, with one decimal place and a trailing `.0` dropped.
    - Exact cases: 0 → `"0"`, 999 → `"999"`, 1000 → `"1K"`, 1234 → `"1.2K"`, 1_234_567 → `"1.2M"`, 6_110_000 → `"6.1M"`, 1_060_000_000 → `"1.1B"`.
  - `fn format_countdown(secs: i64) -> String`:
    - ≤ 0 → `"now"`;
    - < 60 → `"<1m"`;
    - < 3600 → `"45m"`;
    - < 86400 → `"3h 12m"`;
    - otherwise `"2d 4h"`.
  - `fn day_label(d: NaiveDate) -> String`, e.g. `"Dec 5"`.
  - `fn limit_line(s: &LimitStatus) -> String`:
    - `Active` with a reset time → `"42% used · resets in 3h 12m"`;
    - `Active` without one → `"42% used"`;
    - `Expired` → `"Window has reset; waiting for new data"`.

    The percentage is rounded to an integer.
  - `fn tilde(path: &str, home: Option<&Path>) -> String`: replaces a leading home directory with `~`.
- Layout, top to bottom:
  1. **Header.** A segmented `TabBar` of the three tool labels; the selection lives in the view and starts at `Claude Code`. On the right, a small ghost `Refresh` button calling `refresh(true)`, and muted `Updated HH:MM:SS` (local time).
  2. **Body.** A vertically scrollable column for the selected tool:
     - **Availability.**
       - `NotFound(p)` → `Not found: <tilde(p)>. Is <label> installed?`, and nothing else for that tool.
       - `Failed(m)` → `m` in the warning colour, then the data that is still available.
     - **Limits** (Claude Code and Codex only). For each window:
       - its label;
       - a `Progress` bar whose colour is danger at ≥ 90 %, warning at ≥ 75 %, and primary otherwise;
       - `limit_line`.

       Then `limits_note`, muted. When Claude windows are shown, add a `Tag` reading `unofficial, may break`.
     - **Totals.** A 3-column `DescriptionList` with `Today`, `Last 7 days` and `Last 30 days`. Each value is `"<format_tokens(fresh)> tokens"`, with a secondary line `"in X · out Y · cache read Z · cache write W"`.
     - **Daily chart.** Headed `Daily, last 30 days (input + output)`. A `BarChart` over `summary.daily` with `band = day_label`, `value = fresh() as f64`, and a tooltip value from `format_tokens`, inside a 180 px-high container.
     - **By model** and **By project** (last 30 days). Rows with a name column (projects through `tilde`) and right-aligned `Input`, `Output`, `Cache read` and `Cache write` columns, under a muted header row.
     - **No data.** When the tool is `Ready` but `last_30_days` is zero, show only `No usage recorded in the last 30 days.` below Limits.
- The countdown updates on each 5 s poll; no extra timer.

- [ ] **Step 1: Write failing tests** in `format.rs`: `format_tokens_cases`, `format_countdown_cases`, `day_label_case`, `limit_line_cases` and `tilde_cases`, each with the exact values above.
- [ ] **Step 2:** Run `cargo test -p ms-app`. Expected: FAIL.
- [ ] **Step 3:** Implement `format.rs` and the render.
- [ ] **Step 4:** Run `cargo test --workspace`, clippy, fmt and `cargo build --release`. Then launch `cargo run --release`, run `Open AI Usage` from the palette and check that each tool section renders against the author's real data. Note in the report what you saw, without copying any project path. Expected: clean, and the window stays responsive during the first load.
- [ ] **Step 5:** `git commit -m "feat(app): render AI usage summaries, limits and daily chart"`

---

### Task 9: Acceptance checklist, follow-ups and STOP

**Files:**
- Create:
  - `docs/superpowers/acceptance/2026-12-05-plan-5-checklist.md`
  - `docs/superpowers/plans/2026-12-05-plan-5-followups.md`

- [ ] **Step 1: Write the checklist** in the format of the Plan 4 checklist. It must cover:
  - every Review Focus line;
  - opening the tab from the palette, and its singleton behaviour;
  - closing it, and that it doesn't keep the app alive;
  - the window staying responsive during the first load;
  - each tool section against a manual check:
    - Claude Code: compare today's output tokens with a `jq` one-liner over today's logs, deduplicated by `message.id` + `requestId`, given in the checklist;
    - Codex: compare the weekly % with Codex's `/status`;
    - OpenCode: compare with `sqlite3 -readonly` sums;
  - with the opt-in off: the hint, and no `curl` process (check with `ps` while refreshing);
  - with the opt-in on: the 5-hour and weekly values compared with Claude Code's `/usage`, which settles the `utilization` scale ruling;
  - the opt-in on with an expired or invalid token;
  - a tool that isn't installed (temporarily point `CODEX_HOME` at an empty dir);
  - clippy and the release build;
  - links to the still-open Plan 3 and Plan 4 checklists.
- [ ] **Step 2: Write the follow-ups doc:** deferred review findings, plus the known limits:
  - fast-mode and long-context token pricing don't matter, since there is no cost;
  - Antigravity is out of scope;
  - the poll keeps running while the tab is in the background;
  - Codex `cache_write` semantics were inferred from all-zero data.
- [ ] **Step 3:** Run `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check` and the release build. Expected: clean. Commit `docs: add plan 5 acceptance checklist and follow-ups`.
- [ ] **Step 4: STOP.** Ask the author to run the checklist. Fix forward any failures.
