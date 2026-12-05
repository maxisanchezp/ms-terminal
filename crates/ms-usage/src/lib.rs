//! AI tool usage: model types, local-day summary and limit helpers.
//!
//! UI-free; every IO call blocks, so run it on a background thread.

mod limits;
mod model;
mod summary;

pub use limits::{LimitStatus, limit_status, window_label};
pub use model::{Availability, LimitWindow, Tokens, Tool, UsageRecord};
pub use summary::{DayPoint, Row, Summary, summarize};
