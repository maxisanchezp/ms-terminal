//! Account quotas from Antigravity CLI's read-only usage subcommand.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use chrono::DateTime;

use crate::{LimitWindow, LimitsError};

const OUTPUT_CAP: u64 = 256 * 1024;

pub(crate) fn fetch_antigravity_limits(program: &Path) -> Result<Vec<LimitWindow>, LimitsError> {
    let output = usage_output(program, Duration::from_secs(15))?;
    parse_quota(&output)
}

fn usage_output(program: &Path, timeout: Duration) -> Result<Vec<u8>, LimitsError> {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .args(["usage", "--json"])
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| LimitsError::CliFailed)?;
    let stdout = child.stdout.take().expect("piped stdout");
    let reader = thread::Builder::new().spawn(move || {
        let mut bytes = Vec::new();
        stdout.take(OUTPUT_CAP + 1).read_to_end(&mut bytes)?;
        Ok::<_, std::io::Error>(bytes)
    });

    let result = match reader {
        Ok(reader) => {
            let started = Instant::now();
            loop {
                match child.try_wait() {
                    Ok(Some(status)) if !status.success() => break Err(LimitsError::CliFailed),
                    Ok(Some(_)) if reader.is_finished() => {
                        break reader
                            .join()
                            .ok()
                            .and_then(Result::ok)
                            .filter(|bytes| bytes.len() as u64 <= OUTPUT_CAP)
                            .ok_or(LimitsError::BadResponse);
                    }
                    Ok(_) if started.elapsed() >= timeout => break Err(LimitsError::TimedOut),
                    Ok(_) => thread::sleep(Duration::from_millis(25)),
                    Err(_) => break Err(LimitsError::CliFailed),
                }
            }
        }
        Err(_) => Err(LimitsError::CliFailed),
    };
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn parse_quota(bytes: &[u8]) -> Result<Vec<LimitWindow>, LimitsError> {
    let result: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| LimitsError::BadResponse)?;
    if result["status"].as_str() != Some("SUCCESS") {
        return Err(LimitsError::CliFailed);
    }
    let command = &result["command"];
    if command["name"].as_str() != Some("usage") {
        return Err(LimitsError::BadResponse);
    }
    let mut windows = Vec::new();
    for group in command["data"]["groups"].as_array().into_iter().flatten() {
        let Some(group_name) = group["name"].as_str().filter(|name| !name.is_empty()) else {
            continue;
        };
        for bucket in group["buckets"].as_array().into_iter().flatten() {
            if bucket["disabled"].as_bool() == Some(true) {
                continue;
            }
            let Some(remaining) = bucket["remaining_fraction"]
                .as_f64()
                .filter(|value| (0.0..=1.0).contains(value))
            else {
                continue;
            };
            let label = match bucket["window"].as_str() {
                Some("5h") => "5 hours",
                Some("weekly") => "Weekly",
                _ => match bucket["name"].as_str().filter(|name| !name.is_empty()) {
                    Some(name) => name,
                    None => continue,
                },
            };
            let resets_at_s = bucket["reset_time"]
                .as_str()
                .and_then(|time| DateTime::parse_from_rfc3339(time).ok())
                .map(|time| time.timestamp())
                .filter(|time| *time > 0);
            windows.push(LimitWindow {
                label: format!("{group_name} · {label}"),
                used_percent: (1.0 - remaining) * 100.0,
                resets_at_s,
            });
        }
    }
    Ok(windows)
}

pub(crate) fn antigravity_error(error: LimitsError) -> String {
    match error {
        LimitsError::TimedOut => "Antigravity CLI usage timed out.".to_owned(),
        LimitsError::BadResponse => "Unexpected quota response from Antigravity CLI.".to_owned(),
        _ => "Antigravity usage is unavailable. Sign in with agy and use CLI v1.5.22 or later."
            .to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUOTA: &[u8] = br#"{
        "status":"SUCCESS",
        "command":{"name":"usage","data":{"groups":[
            {"name":"Gemini Models","buckets":[
                {"window":"5h","remaining_fraction":0.75,"reset_time":"2026-11-21T15:00:00Z"},
                {"window":"weekly","remaining_fraction":0.5}
            ]},
            {"name":"Claude and GPT models","buckets":[
                {"window":"5h","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"},
                {"window":"weekly","remaining_fraction":1,"disabled":true}
            ]}
        ]}}
    }"#;

    #[test]
    fn reads_model_groups_and_keeps_missing_resets_unknown() {
        let windows = parse_quota(QUOTA).unwrap();
        assert_eq!(windows.len(), 3);
        assert_eq!(windows[0].label, "Gemini Models · 5 hours");
        assert_eq!(windows[0].used_percent, 25.0);
        assert_eq!(windows[0].resets_at_s, Some(1795273200));
        assert_eq!(windows[1].label, "Gemini Models · Weekly");
        assert_eq!(windows[1].used_percent, 50.0);
        assert_eq!(windows[1].resets_at_s, None);
        assert_eq!(windows[2].label, "Claude and GPT models · 5 hours");
        assert_eq!(windows[2].used_percent, 0.0);
        assert_eq!(windows[2].resets_at_s, None);
    }

    #[test]
    fn failed_or_unrelated_cli_results_are_not_quotas() {
        assert_eq!(
            parse_quota(br#"{"status":"ERROR"}"#),
            Err(LimitsError::CliFailed)
        );
        assert_eq!(
            parse_quota(br#"{"status":"SUCCESS"}"#),
            Err(LimitsError::BadResponse)
        );
        assert!(
            parse_quota(br#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[]}}}"#)
                .unwrap()
                .is_empty()
        );
    }

    #[cfg(unix)]
    #[test]
    fn runs_only_the_usage_subcommand_and_times_out() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("agy");
        fs::write(&program, "#!/bin/sh\ntest \"$*\" = 'usage --json' || exit 1\nprintf '%s' '{\"status\":\"SUCCESS\",\"command\":{\"name\":\"usage\",\"data\":{\"groups\":[]}}}'\n").unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(fetch_antigravity_limits(&program).unwrap().is_empty());
        fs::write(&program, "#!/bin/sh\nexec sleep 10\n").unwrap();
        assert_eq!(
            usage_output(&program, Duration::from_millis(100)),
            Err(LimitsError::TimedOut)
        );
    }
}
