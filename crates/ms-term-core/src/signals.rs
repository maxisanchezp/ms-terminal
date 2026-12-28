//! Sequences a program uses to tell the terminal what it is doing: command
//! boundaries (OSC 133), notifications (OSC 9 and 777), the Program Status
//! Protocol (OSC 7501) and the markers around an SSH session started from a
//! local shell. None of them draws anything, so the emulator ignores them.

use std::collections::BTreeMap;

use alacritty_terminal::vte::{Params, Parser, Perform};

use crate::core::TermEvent;
use crate::ssh::{MARKER_OSC, parse_marker};

/// Reported status records are capped so a program cannot grow them forever.
const MAX_RECORDS: usize = 64;
/// The longest notification or status text handed to the UI, in characters.
const MAX_TEXT: usize = 200;
const QUERY_REPLY: &str =
    "\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";

/// What the program in a terminal is doing, as it reported it.
///
/// Ordered by how much it matters to the user: with several records, the
/// greatest one describes the terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProgramState {
    Idle,
    Done,
    Error,
    Working,
    Blocked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramStatus {
    pub state: ProgramState,
    /// The program's stable name, such as `claude-code`.
    pub app: Option<String>,
    /// One line about the status.
    pub message: Option<String>,
}

#[derive(Default)]
struct Collector {
    events: Vec<TermEvent>,
    records: BTreeMap<String, ProgramStatus>,
    reported: Option<ProgramStatus>,
    running: bool,
    ssh_token: Option<String>,
    /// ConPTY asked for keys in its own input format (mode 9001).
    win32_input: bool,
}

pub(crate) struct Signals {
    parser: Parser,
    collector: Collector,
}

impl Signals {
    pub(crate) fn new() -> Self {
        Self {
            parser: Parser::new(),
            collector: Collector::default(),
        }
    }

    /// SSH markers carry `token`; without one they are ignored.
    #[cfg(any(windows, test))]
    pub(crate) fn set_ssh_token(&mut self, token: String) {
        self.collector.ssh_token = Some(token);
    }

    pub(crate) fn win32_input(&self) -> bool {
        self.collector.win32_input
    }

    /// Forget the command in progress: what follows belongs to another shell.
    pub(crate) fn reset_command(&mut self) {
        self.collector.running = false;
    }

    /// Forget everything the program reported.
    pub(crate) fn reset(&mut self) {
        self.parser = Parser::new();
        self.collector.running = false;
        self.collector.records.clear();
        self.collector.publish();
    }

    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Vec<TermEvent> {
        self.parser.advance(&mut self.collector, bytes);
        std::mem::take(&mut self.collector.events)
    }

    /// Events produced by [`Signals::reset`].
    pub(crate) fn take(&mut self) -> Vec<TermEvent> {
        std::mem::take(&mut self.collector.events)
    }
}

impl Collector {
    /// Emit the terminal's overall status when it changes.
    fn publish(&mut self) {
        let next = self
            .records
            .values()
            .max_by_key(|record| record.state)
            .cloned();
        if next != self.reported {
            self.reported.clone_from(&next);
            self.events.push(TermEvent::Status(next));
        }
    }

    /// A prompt is back, so whatever was running has ended.
    fn command_ended(&mut self) {
        if std::mem::take(&mut self.running) {
            self.events.push(TermEvent::CommandFinished);
        }
        self.records
            .retain(|_, record| matches!(record.state, ProgramState::Done | ProgramState::Error));
        self.publish();
    }

    fn program_status(&mut self, report: &[u8]) {
        if report == b"?" {
            self.events.push(TermEvent::PtyWrite(QUERY_REPLY.into()));
            return;
        }
        let Some(report) = Report::parse(report) else {
            return;
        };
        match report.state {
            // `clear` removes a record and everything under it.
            None => match report.id {
                Some(id) => {
                    let below = format!("{id}/");
                    self.records
                        .retain(|key, _| key != id && !key.starts_with(&below));
                }
                None => self.records.clear(),
            },
            Some(state) => {
                let id = report.id.unwrap_or_default().to_owned();
                if self.records.len() >= MAX_RECORDS && !self.records.contains_key(&id) {
                    return;
                }
                let record = ProgramStatus {
                    state,
                    app: report.app,
                    message: report.message,
                };
                self.records.insert(id, record);
            }
        }
        self.publish();
    }

    fn notify(&mut self, title: Option<&[&[u8]]>, body: &[&[u8]]) {
        let body = text(&body.join(&b';'));
        if body.is_empty() {
            return;
        }
        let title = title
            .map(|parts| text(&parts.join(&b';')))
            .filter(|title| !title.is_empty());
        self.events.push(TermEvent::Notification { title, body });
    }
}

impl Perform for Collector {
    fn osc_dispatch(&mut self, params: &[&[u8]], _: bool) {
        match params {
            [b"133", b"C", ..] => {
                if !std::mem::replace(&mut self.running, true) {
                    self.events.push(TermEvent::CommandStarted);
                }
            }
            [b"133", b"D" | b"A", ..] => self.command_ended(),
            // `OSC 9 ; <number> ; ...` is ConEmu's family (progress, cwd), not
            // a message.
            [b"9", first, rest @ ..] if !first.iter().all(u8::is_ascii_digit) => {
                let mut body = vec![*first];
                body.extend_from_slice(rest);
                self.notify(None, &body);
            }
            [b"777", b"notify", title, body @ ..] => {
                if body.is_empty() {
                    self.notify(None, &[title]);
                } else {
                    self.notify(Some(&[title]), body);
                }
            }
            [b"7501", report] => self.program_status(report),
            [number, rest @ ..] if *number == MARKER_OSC.as_bytes() => {
                let Some(token) = &self.ssh_token else {
                    return;
                };
                if let Some(event) = parse_marker(token, rest) {
                    // The remote shell reports its own commands from here on.
                    self.running = false;
                    self.events.push(event);
                }
            }
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], _: bool, action: char) {
        if intermediates == b"?" && params.iter().any(|param| param == [9001]) {
            match action {
                'h' => self.win32_input = true,
                'l' => self.win32_input = false,
                _ => {}
            }
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], _: bool, byte: u8) {
        // RIS, a full reset, removes every record.
        if intermediates.is_empty() && byte == b'c' {
            self.records.clear();
            self.publish();
        }
    }
}

struct Report<'a> {
    /// `None` for `clear`.
    state: Option<ProgramState>,
    id: Option<&'a str>,
    app: Option<String>,
    message: Option<String>,
}

impl<'a> Report<'a> {
    fn parse(report: &'a [u8]) -> Option<Self> {
        if report.len() > 4096 {
            return None;
        }
        let report = std::str::from_utf8(report).ok()?;
        let (mut state, mut id, mut app, mut message) = (None, None, None, None);
        for pair in report.split(':') {
            let Some((key, value)) = pair.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "state" => state = Some(value),
                "id" => id = (value.len() <= 128).then_some(value),
                "app" => {
                    app = (!value.is_empty() && value.len() <= 32).then(|| text(value.as_bytes()))
                }
                "msg" => {
                    let decoded = base64(value)?;
                    let decoded = String::from_utf8(decoded).ok()?;
                    if decoded.chars().any(char::is_control) {
                        return None;
                    }
                    message = Some(text(decoded.as_bytes())).filter(|text| !text.is_empty());
                }
                _ => {}
            }
        }
        let state = match state? {
            "idle" => Some(ProgramState::Idle),
            "working" => Some(ProgramState::Working),
            "blocked" => Some(ProgramState::Blocked),
            "done" => Some(ProgramState::Done),
            "error" => Some(ProgramState::Error),
            "clear" => None,
            _ => return None,
        };
        Some(Self {
            state,
            id,
            app,
            message,
        })
    }
}

/// Untrusted text for the UI: one bounded line without control or
/// direction-override characters.
fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(MAX_TEXT)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Standard base64 with optional padding.
fn base64(value: &str) -> Option<Vec<u8>> {
    let value = value.trim_end_matches('=');
    if value.len() % 4 == 1 {
        return None;
    }
    let mut decoded = Vec::with_capacity(value.len() * 3 / 4);
    let (mut bits, mut count) = (0u32, 0);
    for byte in value.bytes() {
        let digit = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(digit);
        count += 6;
        if count >= 8 {
            count -= 8;
            decoded.push((bits >> count) as u8);
        }
    }
    Some(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(bytes: &[u8]) -> Vec<TermEvent> {
        Signals::new().feed(bytes)
    }

    fn status(state: ProgramState, app: Option<&str>, message: Option<&str>) -> TermEvent {
        TermEvent::Status(Some(ProgramStatus {
            state,
            app: app.map(str::to_owned),
            message: message.map(str::to_owned),
        }))
    }

    #[test]
    fn commands_are_paired_and_a_bare_prompt_is_ignored() {
        assert_eq!(feed(b"\x1b]133;D\x07"), []);
        assert_eq!(
            feed(b"\x1b]133;C\x07out\x1b]133;D;0\x1b\\\x1b]133;D\x07"),
            [TermEvent::CommandStarted, TermEvent::CommandFinished]
        );
    }

    #[test]
    fn notifications_skip_conemu_sequences() {
        let note = |title: Option<&str>, body: &str| TermEvent::Notification {
            title: title.map(str::to_owned),
            body: body.into(),
        };
        assert_eq!(feed(b"\x1b]9;4;3\x07\x1b]9;9;C:/x\x07"), []);
        assert_eq!(feed(b"\x1b]9;Build; done\x07"), [note(None, "Build; done")]);
        assert_eq!(
            feed(b"\x1b]777;notify;Codex;Turn complete\x1b\\"),
            [note(Some("Codex"), "Turn complete")]
        );
        // A bell is the emulator's business, not an OSC.
        assert_eq!(feed(b"\x07"), []);
    }

    #[test]
    fn status_query_is_answered() {
        assert_eq!(
            feed(b"\x1b]7501;?\x1b\\"),
            [TermEvent::PtyWrite(QUERY_REPLY.into())]
        );
    }

    #[test]
    fn status_reports_keep_the_most_urgent_record() {
        let mut signals = Signals::new();
        // "QnVpbGRpbmc=" is "Building".
        assert_eq!(
            signals.feed(b"\x1b]7501;state=working:app=make:msg=QnVpbGRpbmc=\x07"),
            [status(
                ProgramState::Working,
                Some("make"),
                Some("Building")
            )]
        );
        // A finished child does not hide the work still going on.
        assert_eq!(signals.feed(b"\x1b]7501;state=done:id=sub\x07"), []);
        assert_eq!(
            signals.feed(b"\x1b]7501;state=blocked:id=sub/a:kind=permission\x07"),
            [status(ProgramState::Blocked, None, None)]
        );
        // `clear` with an id removes its whole subtree.
        assert_eq!(
            signals.feed(b"\x1b]7501;state=clear:id=sub\x07"),
            [status(
                ProgramState::Working,
                Some("make"),
                Some("Building")
            )]
        );
        assert_eq!(
            signals.feed(b"\x1b]7501;state=clear\x07"),
            [TermEvent::Status(None)]
        );
    }

    #[test]
    fn a_new_prompt_drops_unfinished_records() {
        let mut signals = Signals::new();
        signals.feed(b"\x1b]7501;state=working\x07");
        assert_eq!(signals.feed(b"\x1b]133;D\x07"), [TermEvent::Status(None)]);
        signals.feed(b"\x1b]7501;state=done\x07");
        assert_eq!(signals.feed(b"\x1b]133;A\x07"), []);
        assert_eq!(signals.feed(b"\x1bc"), [TermEvent::Status(None)]);
    }

    #[test]
    fn hostile_reports_are_discarded() {
        assert_eq!(feed(b"\x1b]7501;state=sleeping\x07"), []);
        assert_eq!(feed(b"\x1b]7501;app=x\x07"), []);
        // "YQpi" decodes to "a\nb".
        assert_eq!(feed(b"\x1b]7501;state=done:msg=YQpi\x07"), []);
        assert_eq!(feed(b"\x1b]7501;state=done:msg=***\x07"), []);
    }

    #[test]
    fn ssh_markers_need_the_right_token() {
        let begin = crate::ssh::begin_marker("secret", &["-p".into(), "22".into(), "host".into()]);
        assert_eq!(feed(begin.as_bytes()), []);
        let mut signals = Signals::new();
        signals.set_ssh_token("other".into());
        assert_eq!(signals.feed(begin.as_bytes()), []);
        signals.set_ssh_token("secret".into());
        assert_eq!(
            signals.feed(begin.as_bytes()),
            [TermEvent::SshStarted(vec![
                "-p".into(),
                "22".into(),
                "host".into()
            ])]
        );
        assert_eq!(
            signals.feed(crate::ssh::end_marker("secret").as_bytes()),
            [TermEvent::SshEnded]
        );
    }
}
