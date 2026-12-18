//! OSC 133 delimits command output independently of prompt formatting.

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::LineLength;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
use alacritty_terminal::vte::{Parser, Perform};

use crate::core::size;

#[derive(Default)]
struct Boundary {
    marker: Option<Marker>,
}

enum Marker {
    Start,
    End,
}

impl Perform for Boundary {
    fn osc_dispatch(&mut self, params: &[&[u8]], _: bool) {
        self.marker = match params {
            [b"133", b"C", ..] => Some(Marker::Start),
            [b"133", b"D" | b"A", ..] => Some(Marker::End),
            _ => None,
        };
    }

    fn terminated(&self) -> bool {
        self.marker.is_some()
    }
}

pub(crate) struct CommandOutput {
    scanner: Parser,
    capture: Option<(Processor<StdSyncHandler>, Term<VoidListener>)>,
    latest: Option<String>,
    revision: u64,
    cols: u16,
    rows: u16,
    scrollback: usize,
}

impl CommandOutput {
    pub(crate) fn new(cols: u16, rows: u16, scrollback: usize) -> Self {
        Self {
            scanner: Parser::new(),
            capture: None,
            latest: None,
            revision: 0,
            cols,
            rows,
            scrollback: scrollback.min(10_000),
        }
    }

    pub(crate) fn feed(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let mut boundary = Boundary::default();
            let consumed = self.scanner.advance_until_terminated(&mut boundary, bytes);
            let (chunk, rest) = bytes.split_at(consumed);
            bytes = rest;
            if !matches!(chunk.last(), Some(0x07 | 0x1b)) {
                // CAN and SUB abort an OSC rather than completing its marker.
                boundary.marker = None;
            }
            if let Some((parser, term)) = &mut self.capture {
                parser.advance(term, chunk);
            }
            match boundary.marker {
                Some(Marker::Start) => {
                    let mut parser = Processor::new();
                    let mut term = Term::new(
                        Config {
                            scrolling_history: self.scrollback,
                            ..Default::default()
                        },
                        &size(self.cols, self.rows),
                        VoidListener,
                    );
                    // The scanner stops on ESC in ST (ESC backslash). Keep the
                    // capture parser in Escape state for the remaining byte.
                    if chunk.last() == Some(&0x1b) {
                        parser.advance(&mut term, b"\x1b");
                    }
                    self.capture = Some((parser, term));
                }
                Some(Marker::End) => self.finish(),
                None => {}
            }
        }
    }

    fn finish(&mut self) {
        let Some((mut parser, mut term)) = self.capture.take() else {
            return;
        };
        self.revision = self.revision.wrapping_add(1);
        parser.stop_sync(&mut term);
        let grid = term.grid();
        let first = grid.topmost_line();
        let Some(last) = (first.0..=grid.bottommost_line().0)
            .rev()
            .map(Line)
            .find(|&line| grid[line].line_length().0 > 0)
        else {
            self.latest = None;
            return;
        };
        let text = term.bounds_to_string(
            Point::new(first, Column(0)),
            Point::new(last, grid.last_column()),
        );
        self.latest = (!text.is_empty()).then_some(text);
    }

    pub(crate) fn resize(&mut self, cols: u16, rows: u16) {
        self.cols = cols;
        self.rows = rows;
        if let Some((_, term)) = &mut self.capture {
            term.resize(size(cols, rows));
        }
    }

    pub(crate) fn latest(&self) -> Option<&str> {
        self.latest.as_deref()
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn clear(&mut self) {
        self.capture = None;
        self.latest = None;
        self.scanner = Parser::new();
    }
}

#[cfg(test)]
mod tests {
    use crate::{GridPoint, TerminalCore};

    #[test]
    fn copies_only_completed_output_across_split_markers_and_scrollback() {
        let mut terminal = TerminalCore::new(8, 2, 20);
        terminal.feed(b"prompt> ls\r\n\x1b]13");
        terminal.feed(b"3;C\x1b");
        terminal.feed(b"\\\x1b[32mfirst-directory\x1b[0m\r\nsecond\r\n\r\nthird\r\n");
        assert_eq!(terminal.last_command_output(), None);

        terminal.feed(b"\x1b]133;D;0\x07prompt> ");
        assert_eq!(
            terminal.last_command_output(),
            Some("first-directory\nsecond\n\nthird")
        );

        terminal.feed(b"true\r\n\x1b]133;C\x07\x1b]133;D\x1b\\prompt> ");
        assert_eq!(terminal.last_command_output(), None);
    }

    #[test]
    fn finds_command_and_output_rows_across_wrapping_and_scrollback() {
        let mut terminal = TerminalCore::new(12, 6, 20);
        terminal.feed(
            b"prompt> ls\r\n\x1b]133;C\x07first-directory\r\n\r\ntwo\r\n\x1b]133;D\x07prompt> ",
        );
        assert_eq!(
            terminal.last_command_output_rows(),
            Some((GridPoint { row: 0, col: 10 }, 4))
        );
        terminal.feed(b"\r\n");
        assert_eq!(terminal.last_command_output_rows(), None);
        terminal.scroll_to_top();
        assert_eq!(
            terminal.last_command_output_rows(),
            Some((GridPoint { row: 0, col: 10 }, 4))
        );
    }

    #[test]
    fn copies_rendered_text_and_clears_with_scrollback() {
        let mut terminal = TerminalCore::new(30, 5, 20);
        terminal.feed(b"\x1b]133;C\x07working\r\x1b[2Kdone\x1b]133;A\x07prompt");
        assert_eq!(terminal.last_command_output(), Some("done"));
        terminal.clear_scrollback();
        assert_eq!(terminal.last_command_output(), None);
    }

    #[cfg(unix)]
    #[test]
    fn ssh_session_boundaries_reset_command_capture() {
        let mut terminal = TerminalCore::new(80, 24, 100);
        terminal.feed(b"\x1b]133;C\x07ssh login\r\n");
        terminal.track_remote_directory(true);
        terminal.feed(b"remote welcome\r\n\x1b]133;D\x07");
        assert_eq!(terminal.last_command_output(), None);
        terminal.feed(b"\x1b]133;C\x07remote result\r\n\x1b]133;D\x07");
        assert_eq!(terminal.last_command_output(), Some("remote result"));
        terminal.track_remote_directory(false);
        terminal.feed(b"\x1b]133;D\x07");
        assert_eq!(terminal.last_command_output(), None);
        terminal.feed(b"\x1b]133;C\x07local result\r\n\x1b]133;D\x07");
        assert_eq!(terminal.last_command_output(), Some("local result"));
    }
}
