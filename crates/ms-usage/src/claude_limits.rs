//! Opt-in Claude subscription limits via the unofficial OAuth usage endpoint.
//!
//! The access token is only ever written to curl's stdin as config; it never
//! appears in argv, the environment, error text or logs.

use crate::model::LimitWindow;
use serde::Deserialize;
use std::fmt;
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Clone, Debug, PartialEq)]
pub enum LimitsError {
    NotSignedIn,
    Expired,
    Unauthorized,
    RateLimited,
    CurlMissing,
    CliFailed,
    TimedOut,
    Http(u16),
    Network(String),
    BadResponse,
}

impl fmt::Display for LimitsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotSignedIn => write!(f, "No Claude Code sign-in found."),
            Self::Expired => write!(f, "Claude Code sign-in expired. Run claude to refresh it."),
            Self::Unauthorized => {
                write!(
                    f,
                    "Claude rejected the stored sign-in. Run claude to refresh it."
                )
            }
            Self::RateLimited => write!(f, "Claude's usage endpoint is rate limiting; will retry."),
            Self::CurlMissing => write!(f, "curl not found on PATH."),
            Self::CliFailed => write!(f, "The quota command failed."),
            Self::TimedOut => write!(f, "The quota command timed out."),
            Self::Http(code) => write!(f, "Claude's usage endpoint returned HTTP {code}."),
            Self::Network(msg) => write!(f, "Couldn't reach Claude's usage endpoint: {msg}"),
            Self::BadResponse => write!(
                f,
                "Unexpected response from Claude's usage endpoint (unofficial, may have changed)."
            ),
        }
    }
}

#[derive(Deserialize)]
struct Credentials {
    #[serde(rename = "claudeAiOauth")]
    oauth: Option<OAuth>,
}

#[derive(Deserialize)]
struct OAuth {
    #[serde(rename = "accessToken")]
    access_token: Option<String>,
    /// Epoch milliseconds.
    #[serde(rename = "expiresAt")]
    expires_at: Option<i64>,
}

/// Reads the OAuth access token. Never logs or echoes it.
pub fn read_access_token(credentials: &Path, now_ms: i64) -> Result<String, LimitsError> {
    let text = std::fs::read_to_string(credentials).map_err(|_| LimitsError::NotSignedIn)?;
    let parsed: Credentials = serde_json::from_str(&text).map_err(|_| LimitsError::NotSignedIn)?;
    let oauth = parsed.oauth.ok_or(LimitsError::NotSignedIn)?;
    let token = oauth
        .access_token
        .filter(|t| !t.is_empty())
        .ok_or(LimitsError::NotSignedIn)?;
    if oauth.expires_at.is_some_and(|e| e <= now_ms) {
        return Err(LimitsError::Expired);
    }
    if token.contains(['"', '\\', '\r', '\n']) {
        return Err(LimitsError::NotSignedIn);
    }
    Ok(token)
}

/// curl config fed through stdin so the token stays out of argv.
pub fn curl_config(token: &str) -> String {
    format!(
        "url = \"https://api.anthropic.com/api/oauth/usage\"\n\
         header = \"Authorization: Bearer {token}\"\n\
         header = \"anthropic-beta: oauth-2025-04-20\"\n\
         header = \"Accept: application/json\"\n\
         write-out = \"\\n%{{http_code}}\"\n"
    )
}

/// Maps curl's output to the response body or a typed error.
pub fn interpret_curl(exit_ok: bool, stdout: &str, stderr: &str) -> Result<String, LimitsError> {
    if !exit_ok {
        let line = stderr.lines().next().unwrap_or("").trim();
        return Err(LimitsError::Network(line.chars().take(200).collect()));
    }
    let (body, code) = stdout.rsplit_once('\n').ok_or(LimitsError::BadResponse)?;
    let code = code.trim();
    if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(LimitsError::BadResponse);
    }
    match code.parse::<u16>().map_err(|_| LimitsError::BadResponse)? {
        200 => Ok(body.to_string()),
        401 | 403 => Err(LimitsError::Unauthorized),
        429 => Err(LimitsError::RateLimited),
        other => Err(LimitsError::Http(other)),
    }
}

const WINDOWS: [(&str, &str); 4] = [
    ("five_hour", "5 hours"),
    ("seven_day", "Weekly"),
    ("seven_day_opus", "Weekly (Opus)"),
    ("seven_day_sonnet", "Weekly (Sonnet)"),
];

pub fn parse_usage_response(body: &str) -> Result<Vec<LimitWindow>, LimitsError> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|_| LimitsError::BadResponse)?;
    let obj = value.as_object().ok_or(LimitsError::BadResponse)?;
    let mut out = Vec::new();
    for (key, label) in WINDOWS {
        let Some(win) = obj.get(key).and_then(|w| w.as_object()) else {
            continue;
        };
        let Some(util) = win.get("utilization").and_then(|u| u.as_f64()) else {
            continue;
        };
        let resets_at_s = win
            .get("resets_at")
            .and_then(|r| r.as_str())
            .and_then(|r| chrono::DateTime::parse_from_rfc3339(r).ok())
            .map(|d| d.timestamp());
        out.push(LimitWindow {
            label: label.to_string(),
            used_percent: util.clamp(0.0, 100.0),
            resets_at_s,
        });
    }
    Ok(out)
}

/// curl arguments. `-q` must come first: curl only honours it as the first
/// argument, and it keeps a user `~/.curlrc` (verbose/trace) from echoing the
/// bearer token to stderr or disk.
pub fn curl_args() -> [&'static str; 7] {
    [
        "-q",
        "--silent",
        "--show-error",
        "--max-time",
        "15",
        "--config",
        "-",
    ]
}

/// Blocking; reads the stored sign-in and fetches the account quota.
pub fn fetch_claude_limits(
    credentials: &Path,
    now_ms: i64,
) -> Result<Vec<LimitWindow>, LimitsError> {
    let token = read_access_token(credentials, now_ms)?;
    parse_usage_response(&request_usage(&curl_config(&token))?)
}

/// Runs an HTTPS usage request with the bearer credential in stdin only.
pub(crate) fn request_usage(config: &str) -> Result<String, LimitsError> {
    let mut command = Command::new("curl");
    // The app has no console, so Windows would flash one for each request.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .args(curl_args())
        .env_remove("OPENCODE_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            ErrorKind::NotFound => LimitsError::CurlMissing,
            _ => LimitsError::Network(e.kind().to_string()),
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        // A write failure surfaces through curl's exit status below.
        let _ = stdin.write_all(config.as_bytes());
    }
    let output = child
        .wait_with_output()
        .map_err(|e| LimitsError::Network(e.kind().to_string()))?;
    interpret_curl(
        output.status.success(),
        &String::from_utf8_lossy(&output.stdout),
        &String::from_utf8_lossy(&output.stderr),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write_creds(dir: &tempfile::TempDir, json: &str) -> std::path::PathBuf {
        let p = dir.path().join("creds.json");
        fs::write(&p, json).unwrap();
        p
    }

    #[test]
    fn read_token_ok_ignores_other_keys() {
        let d = tempfile::tempdir().unwrap();
        let p = write_creds(
            &d,
            r#"{"claudeAiOauth":{"accessToken":"tok-1","expiresAt":2000,"refreshToken":"x"},"mcpOAuth":{"a":{"b":1}}}"#,
        );
        assert_eq!(read_access_token(&p, 1000), Ok("tok-1".to_string()));
    }

    #[test]
    fn read_token_missing_file_expired_and_unsafe() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(
            read_access_token(&d.path().join("nope.json"), 1),
            Err(LimitsError::NotSignedIn)
        );
        let p = write_creds(
            &d,
            r#"{"claudeAiOauth":{"accessToken":"t","expiresAt":1000}}"#,
        );
        assert_eq!(read_access_token(&p, 1000), Err(LimitsError::Expired));
        let p = write_creds(&d, r#"{"claudeAiOauth":{"expiresAt":5000}}"#);
        assert_eq!(read_access_token(&p, 1), Err(LimitsError::NotSignedIn));
        let p = write_creds(&d, r#"not json"#);
        assert_eq!(read_access_token(&p, 1), Err(LimitsError::NotSignedIn));
        for bad in ["a\\\"b", "a\\\\b", "a\\nb", "a\\rb"] {
            let p = write_creds(
                &d,
                &format!(r#"{{"claudeAiOauth":{{"accessToken":"{bad}"}}}}"#),
            );
            assert_eq!(read_access_token(&p, 1), Err(LimitsError::NotSignedIn));
        }
        // Missing expiresAt is not known to be expired.
        let p = write_creds(&d, r#"{"claudeAiOauth":{"accessToken":"ok"}}"#);
        assert_eq!(read_access_token(&p, 1), Ok("ok".to_string()));
    }

    #[test]
    fn curl_config_exact_text() {
        assert_eq!(
            curl_config("TOKEN"),
            "url = \"https://api.anthropic.com/api/oauth/usage\"\n\
             header = \"Authorization: Bearer TOKEN\"\n\
             header = \"anthropic-beta: oauth-2025-04-20\"\n\
             header = \"Accept: application/json\"\n\
             write-out = \"\\n%{http_code}\"\n"
        );
    }

    #[test]
    fn interpret_curl_codes() {
        assert_eq!(
            interpret_curl(true, "{\"a\":1}\n200", ""),
            Ok("{\"a\":1}".to_string())
        );
        assert_eq!(
            interpret_curl(true, "x\n401", ""),
            Err(LimitsError::Unauthorized)
        );
        assert_eq!(
            interpret_curl(true, "x\n403", ""),
            Err(LimitsError::Unauthorized)
        );
        assert_eq!(
            interpret_curl(true, "x\n429", ""),
            Err(LimitsError::RateLimited)
        );
        assert_eq!(
            interpret_curl(true, "x\n500", ""),
            Err(LimitsError::Http(500))
        );
        assert_eq!(
            interpret_curl(true, "x\nabc", ""),
            Err(LimitsError::BadResponse)
        );
        let long = "e".repeat(300);
        let Err(LimitsError::Network(m)) =
            interpret_curl(false, "", &format!("{long}\nsecond line"))
        else {
            panic!("expected Network");
        };
        assert_eq!(m.len(), 200);
        assert!(!m.contains("second"));
    }

    #[test]
    fn curl_args_disable_curlrc_first() {
        assert_eq!(curl_args()[0], "-q");
        assert_eq!(
            curl_args(),
            [
                "-q",
                "--silent",
                "--show-error",
                "--max-time",
                "15",
                "--config",
                "-"
            ]
        );
    }

    #[test]
    fn interpret_curl_edge_shapes() {
        assert_eq!(interpret_curl(true, "\n200", ""), Ok(String::new()));
        // No newline before the status code: the write-out is missing.
        assert_eq!(
            interpret_curl(true, "200", ""),
            Err(LimitsError::BadResponse)
        );
    }

    #[test]
    fn display_texts_are_exact() {
        assert_eq!(
            LimitsError::Expired.to_string(),
            "Claude Code sign-in expired. Run claude to refresh it."
        );
        assert_eq!(
            LimitsError::Unauthorized.to_string(),
            "Claude rejected the stored sign-in. Run claude to refresh it."
        );
        assert_eq!(
            LimitsError::RateLimited.to_string(),
            "Claude's usage endpoint is rate limiting; will retry."
        );
        assert_eq!(
            LimitsError::CurlMissing.to_string(),
            "curl not found on PATH."
        );
        assert_eq!(
            LimitsError::BadResponse.to_string(),
            "Unexpected response from Claude's usage endpoint (unofficial, may have changed)."
        );
        assert_eq!(
            LimitsError::NotSignedIn.to_string(),
            "No Claude Code sign-in found."
        );
        assert_eq!(
            LimitsError::Network("boom".into()).to_string(),
            "Couldn't reach Claude's usage endpoint: boom"
        );
        assert_eq!(
            LimitsError::Http(502).to_string(),
            "Claude's usage endpoint returned HTTP 502."
        );
    }

    #[test]
    fn parse_windows_in_order_with_labels() {
        let body = r#"{
            "seven_day_sonnet": {"utilization": 4.0, "resets_at": "2026-12-10T00:00:00Z"},
            "five_hour": {"utilization": 12.5, "resets_at": "2026-12-05T10:00:00Z"},
            "seven_day_opus": {"utilization": 3.0, "resets_at": null},
            "seven_day": {"utilization": 40.0, "resets_at": "2026-12-09T00:00:00+00:00"}
        }"#;
        const EXPECTED: i64 = 1_796_464_800;
        let w = parse_usage_response(body).unwrap();
        let labels: Vec<_> = w.iter().map(|x| x.label.as_str()).collect();
        assert_eq!(
            labels,
            ["5 hours", "Weekly", "Weekly (Opus)", "Weekly (Sonnet)"]
        );
        assert_eq!(w[0].used_percent, 12.5);
        assert_eq!(w[0].resets_at_s, Some(EXPECTED));
        assert_eq!(w[2].resets_at_s, None);
    }

    #[test]
    fn parse_skips_null_windows_and_clamps() {
        let body = r#"{
            "five_hour": {"utilization": 150.0, "resets_at": null},
            "seven_day": null,
            "seven_day_opus": {"resets_at": "2026-12-10T00:00:00Z"},
            "seven_day_sonnet": {"utilization": -5, "resets_at": null}
        }"#;
        let w = parse_usage_response(body).unwrap();
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].label, "5 hours");
        assert_eq!(w[0].used_percent, 100.0);
        assert_eq!(w[1].label, "Weekly (Sonnet)");
        assert_eq!(w[1].used_percent, 0.0);
    }

    #[test]
    fn parse_bad_resets_at_is_none() {
        let w =
            parse_usage_response(r#"{"five_hour":{"utilization":1,"resets_at":"soon"}}"#).unwrap();
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].resets_at_s, None);
    }

    #[test]
    fn parse_non_object_is_bad_response() {
        assert_eq!(parse_usage_response("[1]"), Err(LimitsError::BadResponse));
        assert_eq!(parse_usage_response("nope"), Err(LimitsError::BadResponse));
        assert_eq!(parse_usage_response("3"), Err(LimitsError::BadResponse));
    }
}
