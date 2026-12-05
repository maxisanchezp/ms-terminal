//! Claude Code provider: `~/.claude/projects/**/*.jsonl`.

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::PathBuf;

use chrono::DateTime;
use serde::Deserialize;

use crate::discover::discover;
use crate::{
    Availability, Provider, TailOutcome, TailState, Tokens, Tool, UsageRecord, read_appended,
};

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    cwd: Option<String>,
    #[serde(rename = "requestId")]
    request_id: Option<String>,
    message: Option<Message>,
}

#[derive(Deserialize)]
struct Message {
    id: Option<String>,
    model: Option<String>,
    usage: Option<Usage>,
}

#[derive(Deserialize, Default)]
struct Usage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
}

pub fn parse_claude_line(line: &[u8]) -> Option<(String, UsageRecord)> {
    const NEEDLE: &[u8] = b"\"assistant\"";
    if !line.windows(NEEDLE.len()).any(|w| w == NEEDLE) {
        return None;
    }
    let parsed: Line = serde_json::from_slice(line).ok()?;
    if parsed.kind.as_deref() != Some("assistant") {
        return None;
    }
    let message = parsed.message?;
    let id = message.id?;
    let usage = message.usage?;
    let model = message.model.unwrap_or_default();
    if model == "<synthetic>" {
        return None;
    }
    let tokens = Tokens {
        input: usage.input_tokens.unwrap_or(0),
        output: usage.output_tokens.unwrap_or(0),
        cache_read: usage.cache_read_input_tokens.unwrap_or(0),
        cache_write: usage.cache_creation_input_tokens.unwrap_or(0),
    };
    if tokens.is_zero() {
        return None;
    }
    let at_ms = DateTime::parse_from_rfc3339(parsed.timestamp.as_deref()?)
        .ok()?
        .timestamp_millis();
    let key = format!("{id}\u{0}{}", parsed.request_id.unwrap_or_default());
    Some((
        key,
        UsageRecord {
            at_ms,
            model,
            project: parsed.cwd,
            tokens,
        },
    ))
}

pub struct ClaudeProvider {
    projects_dir: PathBuf,
    files: BTreeMap<PathBuf, TailState>,
    keys: HashSet<String>,
    records: Vec<UsageRecord>,
}

impl ClaudeProvider {
    pub fn new(projects_dir: PathBuf) -> Self {
        ClaudeProvider {
            projects_dir,
            files: BTreeMap::new(),
            keys: HashSet::new(),
            records: Vec::new(),
        }
    }

    fn clear(&mut self) {
        self.files.clear();
        self.keys.clear();
        self.records.clear();
    }

    /// Reads what was appended everywhere. Returns true when the derived
    /// state is stale and must be rebuilt from scratch.
    fn read_all(&mut self, found: &[PathBuf]) -> bool {
        let present: HashSet<&PathBuf> = found.iter().collect();
        if self.files.keys().any(|known| !present.contains(known)) {
            return true;
        }
        for path in found {
            let state = self.files.entry(path.clone()).or_default();
            let keys = &mut self.keys;
            let records = &mut self.records;
            let result = read_appended(path, state, &mut |line| {
                if let Some((key, record)) = parse_claude_line(line)
                    && keys.insert(key)
                {
                    records.push(record);
                }
            });
            match result {
                Ok(TailOutcome::Reset) => return true,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return true,
                // Unreadable file: skip it this round, keep the rest.
                Ok(_) | Err(_) => {}
            }
        }
        false
    }
}

impl Provider for ClaudeProvider {
    fn tool(&self) -> Tool {
        Tool::ClaudeCode
    }

    fn refresh(&mut self) -> Availability {
        let mut found = Vec::new();
        match discover(&self.projects_dir, 1, &mut found) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.clear();
                return Availability::NotFound(self.projects_dir.clone());
            }
            Err(e) => return Availability::Failed(format!("can't read logs: {e}")),
        }
        found.sort();
        // The second pass starts from empty states, so it cannot ask for another rebuild
        // unless a file changes under us; the next refresh handles that.
        if self.read_all(&found) {
            self.clear();
            self.read_all(&found);
        }
        Availability::Ready
    }

    fn records(&self) -> &[UsageRecord] {
        &self.records
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Tokens;
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::Path;

    fn line(id: &str, req: Option<&str>, ts: &str, input: u64, output: u64) -> String {
        let req = match req {
            Some(r) => format!("\"{r}\""),
            None => "null".to_string(),
        };
        format!(
            r#"{{"type":"assistant","timestamp":"{ts}","cwd":"/p/x","requestId":{req},"message":{{"id":"{id}","model":"claude-opus-5-5","usage":{{"input_tokens":{input},"output_tokens":{output},"cache_read_input_tokens":7,"cache_creation_input_tokens":3}}}}}}"#
        )
    }

    fn write(path: &Path, lines: &[String]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut text = lines.join("\n");
        text.push('\n');
        fs::write(path, text).unwrap();
    }

    fn append(path: &Path, lines: &[String]) {
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
    }

    const TS: &str = "2026-12-05T10:00:00.500Z";

    #[test]
    fn parse_maps_usage_fields_and_timestamp() {
        let l = line("m1", Some("r1"), TS, 10, 20);
        let (key, rec) = parse_claude_line(l.as_bytes()).unwrap();
        assert_eq!(key, "m1\u{0}r1");
        assert_eq!(rec.at_ms, 1_796_464_800_500);
        assert_eq!(rec.model, "claude-opus-5-5");
        assert_eq!(rec.project.as_deref(), Some("/p/x"));
        assert_eq!(
            rec.tokens,
            Tokens {
                input: 10,
                output: 20,
                cache_read: 7,
                cache_write: 3
            }
        );
        let (key, _) = parse_claude_line(line("m2", None, TS, 1, 1).as_bytes()).unwrap();
        assert_eq!(key, "m2\u{0}");
    }

    #[test]
    fn synthetic_non_assistant_and_malformed_lines_ignored() {
        let synthetic = line("m1", Some("r"), TS, 1, 1).replace("claude-opus-5-5", "<synthetic>");
        assert!(parse_claude_line(synthetic.as_bytes()).is_none());
        let zero = line("m1", Some("r"), TS, 0, 0)
            .replace(
                "\"cache_read_input_tokens\":7",
                "\"cache_read_input_tokens\":0",
            )
            .replace(
                "\"cache_creation_input_tokens\":3",
                "\"cache_creation_input_tokens\":0",
            );
        assert!(parse_claude_line(zero.as_bytes()).is_none());
        let user = line("m1", Some("r"), TS, 1, 1).replace("\"assistant\"", "\"user\"");
        assert!(parse_claude_line(user.as_bytes()).is_none());
        let no_id = line("m1", Some("r"), TS, 1, 1).replace("\"id\":\"m1\",", "");
        assert!(parse_claude_line(no_id.as_bytes()).is_none());
        let bad_ts = line("m1", Some("r"), "yesterday", 1, 1);
        assert!(parse_claude_line(bad_ts.as_bytes()).is_none());
        assert!(parse_claude_line(b"{\"type\":\"assistant\",").is_none());
        assert!(parse_claude_line(b"not json at all").is_none());
        assert!(parse_claude_line(b"").is_none());
    }

    #[test]
    fn explicit_null_usage_field_counts_as_zero() {
        let l = line("m1", Some("r1"), TS, 10, 20).replace(
            "\"cache_read_input_tokens\":7",
            "\"cache_read_input_tokens\":null",
        );
        let (_, rec) = parse_claude_line(l.as_bytes()).unwrap();
        assert_eq!(
            rec.tokens,
            Tokens {
                input: 10,
                output: 20,
                cache_read: 0,
                cache_write: 3
            }
        );
    }

    #[test]
    fn partial_last_line_counted_once_when_completed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proj/s.jsonl");
        let l = line("m1", Some("r1"), TS, 10, 20);
        let (head, rest) = l.split_at(l.len() / 2);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, head).unwrap();
        let mut p = ClaudeProvider::new(dir.path().to_path_buf());
        assert_eq!(p.refresh(), Availability::Ready);
        assert_eq!(p.records().len(), 0);
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(f, "{rest}").unwrap();
        p.refresh();
        assert_eq!(p.records().len(), 1);
        p.refresh();
        assert_eq!(p.records().len(), 1);
    }

    #[test]
    fn streamed_duplicates_count_once() {
        let dir = tempfile::tempdir().unwrap();
        let l = line("m1", Some("r1"), TS, 10, 20);
        write(&dir.path().join("proj/s.jsonl"), &[l.clone(), l.clone(), l]);
        let mut p = ClaudeProvider::new(dir.path().to_path_buf());
        assert_eq!(p.refresh(), Availability::Ready);
        assert_eq!(p.records().len(), 1);
    }

    #[test]
    fn duplicates_across_files_count_once() {
        let dir = tempfile::tempdir().unwrap();
        let l = line("m1", Some("r1"), TS, 10, 20);
        write(&dir.path().join("proj/s.jsonl"), std::slice::from_ref(&l));
        write(&dir.path().join("proj/s/subagents/agent-x.jsonl"), &[l]);
        let mut p = ClaudeProvider::new(dir.path().to_path_buf());
        p.refresh();
        assert_eq!(p.records().len(), 1);
    }

    #[test]
    fn subagent_files_are_included() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join("proj/s.jsonl"),
            &[line("m1", Some("r1"), TS, 1, 1)],
        );
        write(
            &dir.path().join("proj/s/subagents/agent-x.jsonl"),
            &[line("m2", Some("r2"), TS, 2, 2)],
        );
        let mut p = ClaudeProvider::new(dir.path().to_path_buf());
        p.refresh();
        assert_eq!(p.records().len(), 2);
    }

    #[test]
    fn appended_lines_picked_up_on_next_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("proj/s.jsonl");
        write(&file, &[line("m1", Some("r1"), TS, 1, 1)]);
        let mut p = ClaudeProvider::new(dir.path().to_path_buf());
        p.refresh();
        assert_eq!(p.records().len(), 1);
        append(&file, &[line("m2", Some("r2"), TS, 2, 2)]);
        write(
            &dir.path().join("proj/t.jsonl"),
            &[line("m3", Some("r3"), TS, 3, 3)],
        );
        assert_eq!(p.refresh(), Availability::Ready);
        assert_eq!(p.records().len(), 3);
    }

    #[test]
    fn rewritten_file_triggers_full_rebuild_without_double_count() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("proj/s.jsonl");
        write(
            &file,
            &[
                line("m1", Some("r1"), TS, 1, 1),
                line("m2", Some("r2"), TS, 2, 2),
            ],
        );
        write(
            &dir.path().join("proj/t.jsonl"),
            &[line("m3", Some("r3"), TS, 3, 3)],
        );
        let mut p = ClaudeProvider::new(dir.path().to_path_buf());
        p.refresh();
        assert_eq!(p.records().len(), 3);
        // Truncated and rewritten with one line.
        write(&file, &[line("m1", Some("r1"), TS, 1, 1)]);
        p.refresh();
        assert_eq!(p.records().len(), 2);
        // A file that disappears also rebuilds.
        fs::remove_file(dir.path().join("proj/t.jsonl")).unwrap();
        p.refresh();
        assert_eq!(p.records().len(), 1);
    }

    #[test]
    fn missing_dir_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope");
        let mut p = ClaudeProvider::new(missing.clone());
        assert_eq!(p.refresh(), Availability::NotFound(missing));
        assert!(p.records().is_empty());
    }
}
