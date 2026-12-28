//! What in a terminal deserves the user's attention, and the system
//! notification for it.

use std::time::Duration;

use gpui_kit::{App, SystemNotification};
use ms_config::NotificationSettings;
use ms_term_core::{ProgramState, ProgramStatus};

/// Used for the Windows AppUserModelID, which owns the notifications.
const APP_ID: &str = "MSTerminal";
const APP_NAME: &str = "MS Terminal";
const TAG_PREFIX: &str = "terminal-";

/// Why a tab is marked, from least to most pressing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Attention {
    Done,
    Error,
    NeedsInput,
}

/// Where an alert comes from. Each can be turned off.
#[derive(Clone, Copy, Debug)]
pub enum Source {
    Command,
    Program,
    Bell,
}

/// Whether the user wants to be notified about this.
pub fn wanted(source: Source, settings: &NotificationSettings) -> bool {
    settings.enabled
        && match source {
            Source::Command => settings.commands,
            Source::Program => settings.programs,
            Source::Bell => settings.bell,
        }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Alert {
    pub attention: Attention,
    pub body: String,
}

/// The alert for a program's new status: it finished, failed or is waiting
/// since `previous`.
pub fn status_alert(previous: Option<ProgramState>, status: &ProgramStatus) -> Option<Alert> {
    if previous == Some(status.state) {
        return None;
    }
    let (attention, fallback) = match status.state {
        ProgramState::Blocked => (Attention::NeedsInput, "Needs your input"),
        ProgramState::Done => (Attention::Done, "Finished"),
        ProgramState::Error => (Attention::Error, "Stopped with an error"),
        ProgramState::Idle | ProgramState::Working => return None,
    };
    Some(Alert {
        attention,
        body: status.message.clone().unwrap_or_else(|| fallback.into()),
    })
}

/// The alert for a command that ran for `elapsed`. A threshold of zero turns
/// these off.
pub fn command_alert(elapsed: Duration, threshold_seconds: u32) -> Option<Alert> {
    let long = threshold_seconds > 0 && elapsed.as_secs() >= u64::from(threshold_seconds);
    long.then(|| Alert {
        attention: Attention::Done,
        body: format!("Command finished after {}", duration_text(elapsed)),
    })
}

fn duration_text(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m {s}s"),
        (h, m, _) => format!("{h}h {m}m"),
    }
}

/// A tab title fit for a notification. The Windows console names a shell's
/// window after the whole path of its program.
pub fn tidy_title(title: &str) -> &str {
    let is_program = title
        .get(title.len().saturating_sub(4)..)
        .is_some_and(|end| end.eq_ignore_ascii_case(".exe"));
    match title.rsplit_once('\\') {
        Some((_, name)) if is_program => &name[..name.len() - 4],
        _ => title,
    }
}

/// The name shown for a program that reports its status.
pub fn program_name(app: &str) -> String {
    app.split(['-', '_'])
        .map(|word| {
            let mut letters = word.chars();
            letters.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(letters).collect()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Give the process the identity its notifications are shown under.
pub fn init(cx: &mut App) {
    cx.set_app_identity(APP_ID, APP_NAME);
    #[cfg(windows)]
    cx.background_executor()
        .spawn(async { register_icon() })
        .detach();
}

/// Windows shows a generic icon unless the identity names a picture file.
#[cfg(windows)]
fn register_icon() {
    let Some(dir) = ms_config::state_dir() else {
        return;
    };
    let icon = dir.join("notification-icon.png");
    let picture = include_bytes!("../../../assets/branding/png/ms-terminal-128.png");
    let written = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&icon, picture));
    let (Ok(()), Some(icon)) = (written, icon.to_str()) else {
        return;
    };
    let registered = windows_registry::CURRENT_USER
        .create(format!(r"Software\Classes\AppUserModelId\{APP_ID}"))
        .and_then(|key| key.set_string("IconUri", icon));
    if let Err(error) = registered {
        eprintln!("ms-terminal: could not set the notification icon ({error})");
    }
}

/// The notification of one terminal tab; a newer one replaces it.
pub fn show(tab: u64, title: &str, body: &str, cx: &App) {
    cx.show_system_notification(SystemNotification {
        tag: tag(tab).into(),
        title: title.to_owned().into(),
        body: body.to_owned().into(),
        actions: Vec::new(),
    });
}

/// The system notification itself is silent, so the sound is played here.
#[cfg(windows)]
pub fn play_sound(_: &App) {
    use windows_sys::Win32::Media::Audio::{
        PlaySoundW, SND_ALIAS, SND_ASYNC, SND_NODEFAULT, SND_SYSTEM,
    };

    // The sound Windows gives notifications: the user picks it, or none, in
    // the system's sound settings.
    let alias = windows_sys::w!("Notification.Default");
    let flags = SND_ALIAS | SND_ASYNC | SND_NODEFAULT | SND_SYSTEM;
    // SAFETY: the name is a terminated string that lives for the program.
    unsafe { PlaySoundW(alias, std::ptr::null_mut(), flags) };
}

/// The system notification itself is silent, so the sound is played here.
#[cfg(not(windows))]
pub fn play_sound(cx: &App) {
    cx.background_executor()
        .spawn(async { run_sound_player() })
        .detach();
}

/// The first player that works is enough; without one there is no sound.
#[cfg(not(windows))]
fn run_sound_player() {
    use std::process::{Command, Stdio};

    const COMPLETE: &str = "/usr/share/sounds/freedesktop/stereo/complete.oga";
    let players: &[(&str, &str)] = if cfg!(target_os = "macos") {
        &[("afplay", "/System/Library/Sounds/Glass.aiff")]
    } else {
        &[
            ("canberra-gtk-play", "--id=complete"),
            ("paplay", COMPLETE),
            ("pw-play", COMPLETE),
        ]
    };
    for (program, argument) in players {
        let played = Command::new(program)
            .arg(argument)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if played.is_ok_and(|status| status.success()) {
            break;
        }
    }
}

pub fn dismiss(tab: u64, cx: &App) {
    cx.dismiss_system_notification(&tag(tab)).detach();
}

fn tag(tab: u64) -> String {
    format!("{TAG_PREFIX}{tab}")
}

/// The tab a clicked notification belongs to.
pub fn tab_of(tag: &str) -> Option<u64> {
    tag.strip_prefix(TAG_PREFIX)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn status(state: ProgramState, message: Option<&str>) -> ProgramStatus {
        ProgramStatus {
            state,
            app: None,
            message: message.map(str::to_owned),
        }
    }

    #[test]
    fn only_a_change_to_a_stopped_state_alerts() {
        let blocked = status(ProgramState::Blocked, Some("Allow edit?"));
        assert_eq!(
            status_alert(Some(ProgramState::Working), &blocked),
            Some(Alert {
                attention: Attention::NeedsInput,
                body: "Allow edit?".into()
            })
        );
        assert_eq!(status_alert(Some(ProgramState::Blocked), &blocked), None);
        for state in [ProgramState::Idle, ProgramState::Working] {
            assert_eq!(status_alert(None, &status(state, None)), None);
        }
    }

    #[test]
    fn short_commands_stay_quiet() {
        let seconds = Duration::from_secs;
        assert_eq!(command_alert(seconds(9), 10), None);
        assert_eq!(command_alert(seconds(500), 0), None);
        assert_eq!(
            command_alert(seconds(75), 10).map(|alert| alert.body),
            Some("Command finished after 1m 15s".into())
        );
        assert_eq!(duration_text(seconds(3_720)), "1h 2m");
    }

    #[test]
    fn each_source_has_its_own_switch() {
        let all = NotificationSettings::default();
        let no_commands = NotificationSettings {
            commands: false,
            ..all
        };
        assert!(!wanted(Source::Command, &no_commands));
        assert!(wanted(Source::Program, &no_commands));
        assert!(wanted(Source::Bell, &no_commands));
        let off = NotificationSettings {
            enabled: false,
            ..all
        };
        for source in [Source::Command, Source::Program, Source::Bell] {
            assert!(wanted(source, &all));
            assert!(!wanted(source, &off));
        }
    }

    #[test]
    fn names_and_tags() {
        assert_eq!(program_name("claude-code"), "Claude Code");
        assert_eq!(program_name("codex"), "Codex");
        assert_eq!(tab_of(&tag(42)), Some(42));
        assert_eq!(tab_of("other-42"), None);
        let shell = r"C:\WINDOWS\System32\WindowsPowerShell\v1.0\powershell.exe";
        assert_eq!(tidy_title(shell), "powershell");
        assert_eq!(tidy_title(r"C:\Users\ana"), r"C:\Users\ana");
        assert_eq!(tidy_title("vim ñ"), "vim ñ");
    }
}
