//! What MS Terminal needs to know about an `ssh` command line, shared by the
//! app, the Unix `ssh` shim and the Windows `mst` helper.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::{Command, Stdio};

use crate::core::TermEvent;

const MAX_DESTINATION: usize = 1024;
const MAX_MARKER_ARGS: usize = 8192;
/// The private OSC that reports a session started from a local shell.
pub(crate) const MARKER_OSC: &str = "7473";

/// The destination of a command line that starts an interactive login.
/// Commands, forwarding-only modes and invocations that configure their own
/// multiplexing or terminal return `None` and run untouched.
pub fn interactive_destination(args: &[OsString]) -> Option<&str> {
    let mut args = args.iter();
    let mut host = None;
    while let Some(arg) = args.next() {
        let arg = arg.to_str()?;
        if arg == "--" {
            let host = match host {
                Some(host) => host,
                None => args.next()?.to_str()?,
            };
            return args.next().is_none().then_some(host).and_then(destination);
        }
        let Some(flags) = arg.strip_prefix('-') else {
            if host.replace(arg).is_some() {
                return None;
            }
            continue;
        };
        if flags.is_empty() {
            return None;
        }
        for (index, flag) in flags.char_indices() {
            match flag {
                '4' | '6' | 'A' | 'a' | 'C' | 'g' | 'K' | 'k' | 'q' | 't' | 'v' | 'X' | 'x'
                | 'Y' | 'y' => {}
                'B' | 'b' | 'c' | 'D' | 'E' | 'e' | 'F' | 'I' | 'i' | 'J' | 'L' | 'l' | 'm'
                | 'o' | 'P' | 'p' | 'R' | 'w' => {
                    let value = &flags[index + 1..];
                    let value = if value.is_empty() {
                        args.next()?.as_os_str()
                    } else {
                        OsStr::new(value)
                    };
                    if flag == 'o' && conflicts_with_tracking(value.to_str()?) {
                        return None;
                    }
                    break;
                }
                _ => return None,
            }
        }
    }
    host.and_then(destination)
}

fn conflicts_with_tracking(option: &str) -> bool {
    let key = option
        .trim_start()
        .split(|c: char| c == '=' || c.is_ascii_whitespace())
        .next()
        .unwrap_or("");
    [
        "ControlMaster",
        "ControlPath",
        "ControlPersist",
        "ForkAfterAuthentication",
        "RemoteCommand",
        "RequestTTY",
        "SessionType",
        "StdinNull",
    ]
    .iter()
    .any(|option| key.eq_ignore_ascii_case(option))
}

fn destination(host: &str) -> Option<&str> {
    (!host.starts_with('-')
        && !host.is_empty()
        && host.len() <= MAX_DESTINATION
        && !host.chars().any(char::is_control))
    .then_some(host)
}

/// The options of an interactive command line that a second connection to the
/// same server needs (port, identity, jump host, configuration). Forwardings,
/// terminal and verbosity flags stay behind. `args` must be a command line
/// [`interactive_destination`] accepted.
pub fn connection_options(args: &[String]) -> Vec<String> {
    let mut options = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--" {
            break;
        }
        let Some(flags) = arg.strip_prefix('-') else {
            continue;
        };
        for (index, flag) in flags.char_indices() {
            match flag {
                '4' | '6' | 'C' => options.push(format!("-{flag}")),
                'B' | 'b' | 'c' | 'D' | 'E' | 'e' | 'F' | 'I' | 'i' | 'J' | 'L' | 'l' | 'm'
                | 'o' | 'P' | 'p' | 'R' | 'w' => {
                    let attached = &flags[index + 1..];
                    let value = if attached.is_empty() {
                        args.next().cloned()
                    } else {
                        Some(attached.to_owned())
                    };
                    if matches!(
                        flag,
                        'B' | 'b' | 'c' | 'F' | 'I' | 'i' | 'J' | 'l' | 'm' | 'o' | 'P' | 'p'
                    ) && let Some(value) = value
                    {
                        options.push(format!("-{flag}"));
                        options.push(value);
                    }
                    break;
                }
                _ => {}
            }
        }
    }
    options
}

/// Respect effective SSH configuration, including aliases with custom remote
/// commands or sessions that do not request an interactive terminal.
pub fn supports_shell_integration(program: &Path, args: &[OsString]) -> bool {
    let mut command = Command::new(program);
    command.arg("-G").args(args).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let Ok(output) = command.output() else {
        return false;
    };
    output.status.success()
        && String::from_utf8_lossy(&output.stdout).lines().all(|line| {
            match line.trim_end().split_once(' ') {
                Some(("remotecommand", value)) => value == "none",
                // Windows OpenSSH prints booleans where others print words.
                Some(("requesttty", value)) => matches!(value, "auto" | "yes" | "true" | "force"),
                Some(("sessiontype", value)) => value == "default",
                Some(("stdinnull", value)) => !matches!(value, "yes" | "true"),
                _ => true,
            }
        })
}

/// The marker written to the local terminal before a tracked session.
pub fn begin_marker(token: &str, args: &[String]) -> String {
    let joined = args.join("\0");
    let hex: String = joined.bytes().map(|b| format!("{b:02x}")).collect();
    format!("\x1b]{MARKER_OSC};{token};begin;{hex}\x07")
}

/// The marker written after the session ends.
pub fn end_marker(token: &str) -> String {
    format!("\x1b]{MARKER_OSC};{token};end\x07")
}

/// The event a marker stands for, if it carries `token`.
pub(crate) fn parse_marker(token: &str, params: &[&[u8]]) -> Option<TermEvent> {
    match params {
        [sent, b"end"] if *sent == token.as_bytes() => Some(TermEvent::SshEnded),
        [sent, b"begin", hex] if *sent == token.as_bytes() => {
            if hex.len() % 2 != 0 || hex.len() > 2 * MAX_MARKER_ARGS {
                return None;
            }
            let (pairs, _) = hex.as_chunks::<2>();
            let bytes = pairs
                .iter()
                .map(|pair| {
                    let pair = std::str::from_utf8(pair).ok()?;
                    u8::from_str_radix(pair, 16).ok()
                })
                .collect::<Option<Vec<u8>>>()?;
            let args: Vec<String> = String::from_utf8(bytes)
                .ok()?
                .split('\0')
                .map(str::to_owned)
                .collect();
            // The shell only reports lines this accepts; check them again.
            let checked: Vec<OsString> = args.iter().map(OsString::from).collect();
            interactive_destination(&checked)?;
            Some(TermEvent::SshStarted(args))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| (*arg).to_owned()).collect()
    }

    #[test]
    fn only_interactive_logins_are_tracked() {
        let destination = |args: &[&str]| {
            let args: Vec<_> = args.iter().map(OsString::from).collect();
            interactive_destination(&args).map(str::to_owned)
        };
        assert_eq!(
            destination(&["-vt", "-p2222", "-i", "key", "-J", "bastion", "user@dev"]).as_deref(),
            Some("user@dev")
        );
        assert_eq!(
            destination(&["--", "ssh://user@dev:2222"]).as_deref(),
            Some("ssh://user@dev:2222")
        );
        assert_eq!(destination(&["dev", "-p", "2222"]).as_deref(), Some("dev"));
        for args in [
            &["dev", "ls"][..],
            &["-N", "dev"],
            &["-S", "/tmp/existing", "dev"],
            &["-oControlPath=/tmp/existing", "dev"],
            &["-o", "SessionType none", "dev"],
            &["-p"],
        ] {
            assert_eq!(destination(args), None, "{args:?}");
        }
    }

    #[test]
    fn shell_integration_respects_effective_ssh_configuration() {
        let program = Path::new("ssh");
        if Command::new(program).arg("-V").output().is_err() {
            return;
        }
        // Not a NamedTempFile: ssh on Windows cannot open a file we hold open.
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        std::fs::write(
            &config,
            "Host custom\n  RemoteCommand tmux attach\nHost no-tty\n  RequestTTY no\n",
        )
        .unwrap();
        for (host, expected) in [("plain", true), ("custom", false), ("no-tty", false)] {
            let args = [
                OsString::from("-F"),
                config.clone().into_os_string(),
                OsString::from(host),
            ];
            assert_eq!(
                supports_shell_integration(program, &args),
                expected,
                "{host}"
            );
        }
    }

    #[test]
    fn a_second_connection_keeps_how_to_reach_the_server() {
        let args = strings(&[
            "-4At",
            "-p2222",
            "-i",
            "C:\\keys\\id",
            "-L",
            "80:localhost:80",
            "-D8080",
            "-J",
            "bastion",
            "-oStrictHostKeyChecking=no",
            "user@dev",
        ]);
        assert_eq!(
            connection_options(&args),
            strings(&[
                "-4",
                "-p",
                "2222",
                "-i",
                "C:\\keys\\id",
                "-J",
                "bastion",
                "-o",
                "StrictHostKeyChecking=no",
            ])
        );
    }

    #[test]
    fn markers_round_trip_and_reject_other_commands() {
        let marker = begin_marker("t", &strings(&["host"]));
        let params: Vec<&[u8]> = marker[2..marker.len() - 1]
            .split(';')
            .map(str::as_bytes)
            .skip(1)
            .collect();
        assert_eq!(
            parse_marker("t", &params),
            Some(TermEvent::SshStarted(strings(&["host"])))
        );
        assert_eq!(parse_marker("x", &params), None);
        // "host\0rm" is a remote command, not an interactive login.
        assert_eq!(
            parse_marker("t", &[b"t", b"begin", b"686f737400726d"]),
            None
        );
        assert_eq!(parse_marker("t", &[b"t", b"begin", b"zz"]), None);
    }
}
