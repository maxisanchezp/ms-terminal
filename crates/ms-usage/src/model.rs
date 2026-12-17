use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tool {
    ClaudeCode,
    Codex,
    OpenCode,
    Antigravity,
}

impl Tool {
    pub const ALL: [Tool; 4] = [
        Tool::ClaudeCode,
        Tool::Codex,
        Tool::OpenCode,
        Tool::Antigravity,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tool::ClaudeCode => "Claude Code",
            Tool::Codex => "Codex",
            Tool::OpenCode => "OpenCode",
            Tool::Antigravity => "Antigravity",
        }
    }
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl Tokens {
    pub fn add(&mut self, other: &Tokens) {
        self.input = self.input.saturating_add(other.input);
        self.output = self.output.saturating_add(other.output);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
    }

    /// Input plus output: what the chart and headline numbers show.
    pub fn fresh(&self) -> u64 {
        self.input.saturating_add(self.output)
    }

    pub fn is_zero(&self) -> bool {
        *self == Tokens::default()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct UsageRecord {
    /// Unix milliseconds, UTC.
    pub at_ms: i64,
    pub model: String,
    /// The cwd as recorded.
    pub project: Option<String>,
    pub tokens: Tokens,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LimitWindow {
    pub label: String,
    pub used_percent: f64,
    pub resets_at_s: Option<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Availability {
    Ready,
    NotFound(PathBuf),
    Failed(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_labels_and_order() {
        let labels: Vec<_> = Tool::ALL.iter().map(|t| t.label()).collect();
        assert_eq!(labels, ["Claude Code", "Codex", "OpenCode", "Antigravity"]);
    }

    #[test]
    fn tokens_add_fresh_and_zero() {
        let mut t = Tokens::default();
        assert!(t.is_zero());
        t.add(&Tokens {
            input: 1,
            output: 2,
            cache_read: 3,
            cache_write: 4,
        });
        assert_eq!(t.fresh(), 3);
        assert!(!t.is_zero());
        assert_eq!(t.cache_write, 4);
    }
}
