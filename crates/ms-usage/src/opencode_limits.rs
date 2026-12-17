//! OpenCode Go account quota from the documented inference usage endpoint.

use crate::claude_limits::request_usage;
use crate::{LimitWindow, LimitsError};

pub(crate) const NO_KEY: &str =
    "OpenCode Go limits require OPENCODE_API_KEY for a workspace with a Go subscription.";

pub(crate) fn fetch_go_limits(key: &str) -> Result<Vec<LimitWindow>, LimitsError> {
    if key.is_empty()
        || key
            .bytes()
            .any(|b| b.is_ascii_control() || matches!(b, b'"' | b'\\'))
    {
        return Err(LimitsError::Unauthorized);
    }
    let config = format!(
        "url = \"https://opencode.ai/inference/go/v1/usage\"\n\
         header = \"Authorization: Bearer {key}\"\n\
         header = \"Accept: application/json\"\n\
         write-out = \"\\n%{{http_code}}\"\n"
    );
    parse_go_limits(&request_usage(&config)?)
}

fn parse_go_limits(body: &str) -> Result<Vec<LimitWindow>, LimitsError> {
    let body: serde_json::Value =
        serde_json::from_str(body).map_err(|_| LimitsError::BadResponse)?;
    let usage = body.get("usage").ok_or(LimitsError::BadResponse)?;
    let windows: Vec<_> = [
        ("rolling", "5 hours"),
        ("weekly", "Weekly"),
        ("monthly", "Monthly"),
    ]
    .into_iter()
    .filter_map(|(key, label)| {
        let meter = usage.get(key)?;
        Some(LimitWindow {
            label: label.to_owned(),
            used_percent: meter.get("percent")?.as_f64()?.clamp(0.0, 100.0),
            resets_at_s: meter
                .get("resetsAt")
                .and_then(|time| time.as_str())
                .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
                .map(|time| time.timestamp()),
        })
    })
    .collect();
    if windows.is_empty() {
        return Err(LimitsError::BadResponse);
    }
    Ok(windows)
}

pub(crate) fn go_error(error: LimitsError) -> String {
    match error {
        LimitsError::Unauthorized => {
            "OpenCode Go could not verify your API key or find a Go subscription.".to_owned()
        }
        LimitsError::Http(code) => format!("OpenCode Go usage returned HTTP {code}."),
        LimitsError::RateLimited => "OpenCode Go is rate limiting usage requests.".to_owned(),
        LimitsError::CurlMissing => error.to_string(),
        LimitsError::BadResponse => "Unexpected response from OpenCode Go usage.".to_owned(),
        _ => "Couldn't reach the OpenCode Go usage endpoint.".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meters_use_the_provider_percent_and_reset_time() {
        let windows = parse_go_limits(
            r#"{"usage":{
                "rolling":{"percent":30,"resetsAt":"2026-11-21T15:00:00Z"},
                "weekly":{"percent":100,"resetsAt":"2026-11-23T00:00:00Z"},
                "monthly":{"percent":50,"resetsAt":null}
            }}"#,
        )
        .unwrap();
        assert_eq!(
            windows.iter().map(|w| w.label.as_str()).collect::<Vec<_>>(),
            ["5 hours", "Weekly", "Monthly"]
        );
        assert_eq!(windows[0].used_percent, 30.0);
        assert_eq!(windows[0].resets_at_s, Some(1795273200));
        assert_eq!(windows[1].used_percent, 100.0);
        assert_eq!(windows[2].resets_at_s, None);
        assert_eq!(
            parse_go_limits(r#"{"usage":{}}"#),
            Err(LimitsError::BadResponse)
        );
    }
}
