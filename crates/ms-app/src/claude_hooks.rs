//! Claude Code notifications on Windows. Claude Code reports its status on its
//! own where the terminal can answer its query, but ConPTY answers first on
//! Windows. There, two hooks in Claude Code's settings ask it to send a
//! notification when it finishes or needs input. The hooks stay silent in other
//! terminals, and are only written when the user asks for them.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

/// Both are in every command written here, and identify it later.
const ONLY_HERE: &str = "$env:TERM_PROGRAM -eq 'ms-terminal'";
const FIELD: &str = "terminalSequence";
const EVENTS: [(&str, Option<&str>, &str); 2] = [
    ("Stop", None, "Finished"),
    (
        "Notification",
        Some("permission_prompt|elicitation_dialog"),
        "Needs your input",
    ),
];

/// The PowerShell command of one hook: print the JSON that has Claude Code
/// write an OSC 777 notification.
fn command(body: &str) -> String {
    format!(
        "if({ONLY_HERE}){{ '{{\"{FIELD}\":\"\\u001b]777;notify;Claude Code;{body}\\u0007\"}}' }}"
    )
}

fn is_ours(hook: &Value) -> bool {
    hook["command"]
        .as_str()
        .is_some_and(|command| command.contains(ONLY_HERE) && command.contains(FIELD))
}

pub fn is_installed(settings: &Value) -> bool {
    EVENTS.iter().all(|(event, _, _)| {
        settings["hooks"][event].as_array().is_some_and(|groups| {
            groups.iter().any(|group| {
                group["hooks"]
                    .as_array()
                    .is_some_and(|hooks| hooks.iter().any(is_ours))
            })
        })
    })
}

/// Take our hooks out, along with anything left empty by that.
fn remove(settings: &mut Value) {
    let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) else {
        return;
    };
    for (event, _, _) in EVENTS {
        let Some(groups) = hooks.get_mut(event).and_then(Value::as_array_mut) else {
            continue;
        };
        groups.retain_mut(|group| {
            let Some(list) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                return true;
            };
            let before = list.len();
            list.retain(|hook| !is_ours(hook));
            before == list.len() || !list.is_empty()
        });
        if groups.is_empty() {
            hooks.shift_remove(event);
        }
    }
    if hooks.is_empty()
        && let Some(settings) = settings.as_object_mut()
    {
        settings.shift_remove("hooks");
    }
}

/// Add our hooks, keeping every other setting and hook.
fn install(settings: &mut Value) -> Result<(), &'static str> {
    const UNEXPECTED: &str = "The hooks in settings.json have an unexpected form";
    remove(settings);
    let root = settings.as_object_mut().ok_or(UNEXPECTED)?;
    let hooks = root
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or(UNEXPECTED)?;
    for (event, matcher, body) in EVENTS {
        let groups = hooks
            .entry(event)
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .ok_or(UNEXPECTED)?;
        let mut group = Map::new();
        if let Some(matcher) = matcher {
            group.insert("matcher".into(), matcher.into());
        }
        group.insert(
            "hooks".into(),
            json!([{ "type": "command", "shell": "powershell", "command": command(body) }]),
        );
        groups.push(group.into());
    }
    Ok(())
}

fn settings_path() -> Option<PathBuf> {
    let set = |key| std::env::var_os(key).filter(|value| !value.is_empty());
    set("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            set("USERPROFILE")
                .or_else(|| set("HOME"))
                .map(|home| PathBuf::from(home).join(".claude"))
        })
        .map(|dir| dir.join("settings.json"))
}

fn read(path: &Path) -> Result<Value, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("Could not read {}: {error}", path.display())),
    };
    let text = text.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    serde_json::from_str(text).map_err(|error| {
        format!(
            "{} is not valid JSON, so it was left alone: {error}",
            path.display()
        )
    })
}

/// Whether the hooks are in the user's settings now.
pub fn installed() -> bool {
    settings_path()
        .and_then(|path| read(&path).ok())
        .is_some_and(|settings| is_installed(&settings))
}

/// Add or take out the hooks in the user's settings. The file as it was is
/// kept beside it.
pub fn set_installed(wanted: bool) -> Result<(), String> {
    let path = settings_path().ok_or("There is no home folder for Claude Code settings")?;
    let mut settings = read(&path)?;
    if wanted {
        install(&mut settings)?;
    } else {
        remove(&mut settings);
    }
    let text = serde_json::to_string_pretty(&settings).map_err(|error| error.to_string())?;
    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        if path.exists() {
            std::fs::copy(&path, path.with_extension("json.ms-terminal-backup"))?;
        }
        let temporary = path.with_extension("json.ms-terminal-new");
        std::fs::write(&temporary, text + "\n")?;
        std::fs::rename(&temporary, &path)
    };
    write().map_err(|error| format!("Could not write {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn installing_keeps_other_settings_and_is_reversible() {
        let original = json!({
            "model": "opus",
            "hooks": {
                "Stop": [{ "hooks": [{ "type": "command", "command": "say done" }] }]
            }
        });
        let mut settings = original.clone();
        install(&mut settings).unwrap();
        assert!(is_installed(&settings));
        assert_eq!(settings["model"], "opus");
        assert_eq!(settings["hooks"]["Stop"].as_array().unwrap().len(), 2);
        // Installing twice does not repeat them.
        let once = settings.clone();
        install(&mut settings).unwrap();
        assert_eq!(settings, once);
        remove(&mut settings);
        assert_eq!(settings, original);
        assert!(!is_installed(&settings));
    }

    #[test]
    fn an_empty_file_goes_back_to_empty() {
        let mut settings = json!({});
        install(&mut settings).unwrap();
        remove(&mut settings);
        assert_eq!(settings, json!({}));
        assert!(install(&mut json!({ "hooks": 3 })).is_err());
    }

    #[test]
    fn the_command_prints_the_json_claude_code_reads() {
        let command = command("Finished");
        let printed = command.split('\'').nth(3).unwrap();
        let output: Value = serde_json::from_str(printed).unwrap();
        assert_eq!(output[FIELD], "\u{1b}]777;notify;Claude Code;Finished\u{7}");
    }
}
