//! OpenCode provider: read-only queries against its SQLite database.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use rusqlite::types::Value;
use rusqlite::{Connection, OpenFlags};

use crate::{Availability, Provider, Tokens, Tool, UsageRecord};

/// Every extraction is guarded by `json_valid` so one malformed row can never
/// make `json_extract` error for the whole query.
const QUERY: &str = "SELECT time_created,
       CASE WHEN json_valid(data) THEN json_extract(data, '$.providerID') END,
       CASE WHEN json_valid(data) THEN json_extract(data, '$.modelID') END,
       CASE WHEN json_valid(data) THEN json_extract(data, '$.path.cwd') END,
       CASE WHEN json_valid(data) THEN json_extract(data, '$.tokens.input') END,
       CASE WHEN json_valid(data) THEN json_extract(data, '$.tokens.output') END,
       CASE WHEN json_valid(data) THEN json_extract(data, '$.tokens.reasoning') END,
       CASE WHEN json_valid(data) THEN json_extract(data, '$.tokens.cache.read') END,
       CASE WHEN json_valid(data) THEN json_extract(data, '$.tokens.cache.write') END
FROM message
WHERE CASE WHEN json_valid(data) THEN json_extract(data, '$.role') END = 'assistant'
  AND CASE WHEN json_valid(data) THEN json_extract(data, '$.tokens') END IS NOT NULL";

/// Lenient numeric read: any odd storage class degrades to 0, never an error.
fn count(v: Value) -> u64 {
    match v {
        Value::Integer(i) => i.max(0) as u64,
        Value::Real(f) => float_count(f),
        Value::Text(t) => {
            let t = t.trim();
            t.parse::<i64>()
                .map(|i| i.max(0) as u64)
                .or_else(|_| t.parse::<f64>().map(float_count))
                .unwrap_or(0)
        }
        _ => 0,
    }
}

fn float_count(f: f64) -> u64 {
    if f.is_finite() { f.max(0.0) as u64 } else { 0 }
}

fn text(v: Value) -> Option<String> {
    match v {
        Value::Text(t) => Some(t),
        _ => None,
    }
}

type Stamp = Option<(SystemTime, u64)>;
type Fingerprint = (Stamp, Stamp);

pub struct OpenCodeProvider {
    db_path: PathBuf,
    fingerprint: Option<Fingerprint>,
    records: Vec<UsageRecord>,
}

impl OpenCodeProvider {
    pub fn new(db_path: PathBuf) -> Self {
        Self {
            db_path,
            fingerprint: None,
            records: Vec::new(),
        }
    }

    fn fingerprint(&self) -> Fingerprint {
        let stamp = |path: &PathBuf| {
            let meta = std::fs::metadata(path).ok()?;
            Some((meta.modified().ok()?, meta.len()))
        };
        let mut wal = self.db_path.clone().into_os_string();
        wal.push("-wal");
        (stamp(&self.db_path), stamp(&PathBuf::from(wal)))
    }

    fn query(&self) -> rusqlite::Result<Vec<UsageRecord>> {
        let conn = Connection::open_with_flags(
            &self.db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(Duration::from_secs(2))?;
        let mut stmt = conn.prepare(QUERY)?;
        let rows = stmt.query_map([], |row| {
            let provider = text(row.get::<_, Value>(1)?);
            let model_id = text(row.get::<_, Value>(2)?);
            let model = match (provider, model_id) {
                (Some(p), Some(m)) => format!("{p}/{m}"),
                (None, Some(m)) => m,
                (Some(p), None) => p,
                (None, None) => String::new(),
            };
            let reasoning = count(row.get(6)?);
            let at_ms = match row.get::<_, Value>(0)? {
                Value::Integer(i) => i,
                Value::Real(f) if f.is_finite() => f as i64,
                _ => 0,
            };
            Ok(UsageRecord {
                at_ms,
                model,
                project: text(row.get::<_, Value>(3)?),
                tokens: Tokens {
                    input: count(row.get(4)?),
                    output: count(row.get(5)?).saturating_add(reasoning),
                    cache_read: count(row.get(7)?),
                    cache_write: count(row.get(8)?),
                },
            })
        })?;
        let mut records = Vec::new();
        for row in rows {
            // Value reads cannot fail, so an Err here is a real SQLite error.
            let record = row?;
            if !record.tokens.is_zero() {
                records.push(record);
            }
        }
        Ok(records)
    }
}

impl Provider for OpenCodeProvider {
    fn tool(&self) -> Tool {
        Tool::OpenCode
    }

    fn refresh(&mut self) -> Availability {
        if !self.db_path.exists() {
            self.fingerprint = None;
            return Availability::NotFound(self.db_path.clone());
        }
        let current = self.fingerprint();
        if self.fingerprint == Some(current) {
            return Availability::Ready;
        }
        match self.query() {
            Ok(records) => {
                self.records = records;
                self.fingerprint = Some(current);
                Availability::Ready
            }
            Err(e) => Availability::Failed(format!("Can't read OpenCode database: {e}")),
        }
    }

    fn records(&self) -> &[UsageRecord] {
        &self.records
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn make_db(dir: &Path) -> PathBuf {
        let path = dir.join("opencode.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE message(id TEXT, session_id TEXT, time_created INTEGER, time_updated INTEGER, data TEXT);
             CREATE TABLE credential(value TEXT);
             INSERT INTO credential VALUES ('secret');",
        )
        .unwrap();
        path
    }

    fn insert(path: &Path, at: i64, data: &str) {
        let conn = Connection::open(path).unwrap();
        conn.execute(
            "INSERT INTO message VALUES ('m', 's', ?1, ?1, ?2)",
            rusqlite::params![at, data],
        )
        .unwrap();
    }

    const ASSISTANT: &str = r#"{"role":"assistant","providerID":"anthropic","modelID":"sonnet","path":{"cwd":"/p/one"},"tokens":{"input":10,"output":5,"reasoning":3,"cache":{"read":7,"write":2}}}"#;

    #[test]
    fn assistant_rows_become_records_with_reasoning_in_output() {
        let dir = tempfile::tempdir().unwrap();
        let path = make_db(dir.path());
        insert(&path, 1_000, ASSISTANT);
        let mut p = OpenCodeProvider::new(path);
        assert_eq!(p.refresh(), Availability::Ready);
        assert_eq!(
            p.records(),
            [UsageRecord {
                at_ms: 1_000,
                model: "anthropic/sonnet".into(),
                project: Some("/p/one".into()),
                tokens: Tokens {
                    input: 10,
                    output: 8,
                    cache_read: 7,
                    cache_write: 2
                },
            }]
        );
    }

    #[test]
    fn user_rows_and_rows_without_tokens_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = make_db(dir.path());
        insert(&path, 1, r#"{"role":"user","tokens":{"input":9}}"#);
        insert(&path, 2, r#"{"role":"assistant","modelID":"m"}"#);
        insert(
            &path,
            3,
            r#"{"role":"assistant","modelID":"m","tokens":{"input":0,"output":0}}"#,
        );
        let mut p = OpenCodeProvider::new(path);
        assert_eq!(p.refresh(), Availability::Ready);
        assert!(p.records().is_empty());
    }

    #[test]
    fn provider_less_model_uses_model_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = make_db(dir.path());
        insert(
            &path,
            1,
            r#"{"role":"assistant","modelID":"solo","tokens":{"input":4}}"#,
        );
        let mut p = OpenCodeProvider::new(path);
        p.refresh();
        assert_eq!(p.records()[0].model, "solo");
        assert_eq!(p.records()[0].project, None);
        assert_eq!(p.records()[0].tokens.input, 4);
    }

    #[test]
    fn new_rows_picked_up_on_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let path = make_db(dir.path());
        insert(&path, 1, ASSISTANT);
        let mut p = OpenCodeProvider::new(path.clone());
        p.refresh();
        assert_eq!(p.records().len(), 1);
        assert_eq!(p.refresh(), Availability::Ready);
        assert_eq!(p.records().len(), 1);
        for i in 0..50 {
            insert(&path, 10 + i, ASSISTANT);
        }
        assert_eq!(p.refresh(), Availability::Ready);
        assert_eq!(p.records().len(), 51);
    }

    #[test]
    fn malformed_json_row_is_skipped_others_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = make_db(dir.path());
        insert(&path, 1, ASSISTANT);
        insert(&path, 2, "{not json");
        insert(&path, 3, ASSISTANT);
        let mut p = OpenCodeProvider::new(path);
        assert_eq!(p.refresh(), Availability::Ready);
        assert_eq!(p.records().len(), 2);
    }

    #[test]
    fn real_and_text_token_values_are_coerced() {
        let dir = tempfile::tempdir().unwrap();
        let path = make_db(dir.path());
        insert(
            &path,
            1,
            r#"{"role":"assistant","modelID":"m","tokens":{"input":12.0,"output":"7","reasoning":null,"cache":{"read":-4,"write":"x"}}}"#,
        );
        let mut p = OpenCodeProvider::new(path);
        assert_eq!(p.refresh(), Availability::Ready);
        let t = p.records()[0].tokens;
        assert_eq!(
            t,
            Tokens {
                input: 12,
                output: 7,
                cache_read: 0,
                cache_write: 0
            }
        );
    }

    #[test]
    fn failed_query_keeps_previous_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = make_db(dir.path());
        insert(&path, 1, ASSISTANT);
        let mut p = OpenCodeProvider::new(path.clone());
        assert_eq!(p.refresh(), Availability::Ready);
        Connection::open(&path)
            .unwrap()
            .execute_batch("ALTER TABLE message RENAME TO message_old")
            .unwrap();
        match p.refresh() {
            Availability::Failed(s) => {
                assert!(s.starts_with("Can't read OpenCode database: "), "{s}")
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(p.records().len(), 1);
    }

    #[test]
    fn missing_db_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nope.db");
        let mut p = OpenCodeProvider::new(path.clone());
        assert_eq!(p.refresh(), Availability::NotFound(path));
    }

    #[test]
    fn db_without_message_table_fails_with_reason() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.db");
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE other(a)")
            .unwrap();
        let mut p = OpenCodeProvider::new(path);
        match p.refresh() {
            Availability::Failed(s) => {
                assert!(s.starts_with("Can't read OpenCode database"), "{s}")
            }
            other => panic!("{other:?}"),
        }
    }
}
