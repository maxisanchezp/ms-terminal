//! AI tool usage: model types, local-day summary and limit helpers.
//!
//! UI-free; every IO call blocks, so run it on a background thread.

mod antigravity;
mod claude;
mod claude_limits;
mod codex;
mod discover;
mod engine;
mod limits;
mod model;
mod opencode;
mod opencode_limits;
pub mod provider;
mod summary;
pub mod tail;

pub use claude::{ClaudeProvider, parse_claude_line};
pub use claude_limits::{
    LimitsError, curl_config, fetch_claude_limits, interpret_curl, parse_usage_response,
    read_access_token,
};
pub use codex::CodexProvider;
pub use engine::{
    CLAUDE_LIMITS_OFF, CODEX_NO_LIMITS, LimitsFetcher, RefreshOptions, ToolReport, UsageEngine,
    UsagePaths,
};
pub use limits::{LimitStatus, limit_status, window_label};
pub use model::{Availability, LimitWindow, Tokens, Tool, UsageRecord};
pub use opencode::OpenCodeProvider;
pub use provider::Provider;
pub use summary::{DayPoint, ModelRow, Row, Summary, summarize};
pub use tail::{TailOutcome, TailState, read_appended};
