use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::{Flags, LineLength};
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{
    ClearMode, Color, Handler, NamedColor, Processor, StdSyncHandler,
};

use crate::command_output::CommandOutput;
use crate::osc7::Osc7Scanner;
use crate::palette::{Palette, Rgb8};
use crate::search::SearchState;
use crate::selection::{GridPoint, SelectionKind};
use crate::signals::{ProgramStatus, Signals};
use crate::snapshot::{CellView, CursorView, ScreenSnapshot};

/// Events surfaced to the UI. `Cwd` comes from the OSC 7 scanner, `ChildExit` by Task 10.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TermEvent {
    Title(String),
    ResetTitle,
    Bell,
    ClipboardStore(String),
    PtyWrite(String),
    Cwd(PathBuf),
    /// A directory on the other machine of an SSH session, in its own bytes.
    RemoteCwd(Vec<u8>),
    /// The shell started a command, and later got its prompt back (OSC 133).
    CommandStarted,
    CommandFinished,
    /// A program asked to notify the user (OSC 9 or 777).
    Notification {
        title: Option<String>,
        body: String,
    },
    /// What the program says it is doing changed (OSC 7501).
    Status(Option<ProgramStatus>),
    /// An interactive `ssh` started from the local shell, with its arguments.
    SshStarted(Vec<String>),
    SshEnded,
    ChildExit(Option<i32>),
    Wakeup,
}

pub(crate) type EventQueue = Arc<Mutex<Vec<TermEvent>>>;

#[derive(Clone)]
pub(crate) struct Proxy {
    queue: EventQueue,
}

impl EventListener for Proxy {
    fn send_event(&self, event: Event) {
        // Wakeup is mapped (not dropped) so callers can use it as a redraw hint.
        // ClipboardLoad (OSC 52 read) is ignored on purpose: it would let any
        // program read the user's clipboard.
        let mapped = match event {
            Event::Title(t) => TermEvent::Title(t),
            Event::ResetTitle => TermEvent::ResetTitle,
            Event::Bell => TermEvent::Bell,
            Event::ClipboardStore(_, text) => TermEvent::ClipboardStore(text),
            Event::PtyWrite(s) => TermEvent::PtyWrite(s),
            Event::Wakeup => TermEvent::Wakeup,
            _ => return,
        };
        if let Ok(mut q) = self.queue.lock() {
            q.push(mapped);
        }
    }
}

pub(crate) struct Dims {
    cols: usize,
    rows: usize,
}

impl Dimensions for Dims {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// alacritty panics when resizing populated content below 2 columns (MIN_COLUMNS).
pub(crate) const MIN_COLS: u16 = 2;

pub(crate) fn size(cols: u16, rows: u16) -> Dims {
    Dims {
        cols: cols.max(MIN_COLS) as usize,
        rows: rows.max(1) as usize,
    }
}

pub struct TerminalCore {
    pub(crate) term: Term<Proxy>,
    parser: Processor<StdSyncHandler>,
    osc7: Osc7Scanner,
    remote_directory: bool,
    command_output: CommandOutput,
    signals: Signals,
    events: EventQueue,
    pub(crate) search: SearchState,
    select_all: bool,
}

impl TerminalCore {
    pub fn track_remote_directory(&mut self, remote: bool) {
        if self.remote_directory != remote {
            self.command_output.clear();
            self.signals.reset_command();
        }
        self.osc7 = if remote {
            Osc7Scanner::remote()
        } else {
            Osc7Scanner::new()
        };
        self.remote_directory = remote;
    }

    pub fn new(cols: u16, rows: u16, scrollback: usize) -> Self {
        let events: EventQueue = Arc::default();
        let config = Config {
            scrolling_history: scrollback,
            kitty_keyboard: true,
            ..Default::default()
        };
        let term = Term::new(
            config,
            &size(cols, rows),
            Proxy {
                queue: events.clone(),
            },
        );
        Self {
            term,
            parser: Processor::new(),
            osc7: Osc7Scanner::new(),
            remote_directory: false,
            command_output: CommandOutput::new(cols, rows, scrollback),
            signals: Signals::new(),
            events,
            search: SearchState::default(),
            select_all: false,
        }
    }

    /// Accept SSH session markers that carry `token`.
    #[cfg(any(windows, test))]
    pub(crate) fn set_ssh_token(&mut self, token: String) {
        self.signals.set_ssh_token(token);
    }

    /// Feed PTY output. Partial escape/UTF-8 sequences persist across calls.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.command_output.feed(bytes);
        let mut found = Vec::new();
        // An SSH marker changes how the directories after it are read, so look
        // at the output in pieces that end where an OSC can (BEL or ESC \).
        for piece in bytes.split_inclusive(|&b| b == 0x07 || b == b'\\') {
            if self.remote_directory {
                let cwds = self.osc7.scan_remote(piece);
                found.extend(cwds.into_iter().map(TermEvent::RemoteCwd));
            } else {
                let cwds = self.osc7.scan(piece);
                found.extend(cwds.into_iter().map(TermEvent::Cwd));
            }
            for event in self.signals.feed(piece) {
                match event {
                    TermEvent::SshStarted(_) => self.track_remote_directory(true),
                    TermEvent::SshEnded => self.track_remote_directory(false),
                    _ => {}
                }
                found.push(event);
            }
        }
        if !found.is_empty()
            && let Ok(mut q) = self.events.lock()
        {
            q.extend(found);
        }
        let before = self.grid_shape();
        self.parser.advance(&mut self.term, bytes);
        self.reconcile_search(before);
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        let before = self.grid_shape();
        self.term.resize(size(cols, rows));
        self.command_output.resize(cols, rows);
        self.reconcile_search(before);
    }

    /// When buffered synchronized output (DEC 2026) must be flushed, if any is pending.
    pub fn sync_deadline(&self) -> Option<Instant> {
        self.parser.sync_timeout().sync_timeout()
    }

    /// Apply buffered synchronized output immediately.
    pub fn flush_sync(&mut self) {
        let before = self.grid_shape();
        self.parser.stop_sync(&mut self.term);
        self.reconcile_search(before);
    }

    fn to_point(&self, p: GridPoint) -> Point {
        let grid = self.term.grid();
        let row = (p.row as usize).min(grid.screen_lines().saturating_sub(1));
        let col = (p.col as usize).min(grid.columns().saturating_sub(1));
        Point::new(Line(row as i32 - grid.display_offset() as i32), Column(col))
    }

    /// Number of history rows between the displayed viewport and the live screen.
    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    pub fn start_selection(&mut self, at: GridPoint, kind: SelectionKind) {
        let line = self.to_point(at).line.0;
        self.start_selection_at(line, at.col, kind);
    }

    /// Start a selection at an absolute grid line (viewport row minus display
    /// offset; negative lines are scrollback), so it survives scrolling.
    pub fn start_selection_at(&mut self, line: i32, col: u16, kind: SelectionKind) {
        let grid = self.term.grid();
        let col = (col as usize).min(grid.columns().saturating_sub(1));
        let line = line.clamp(grid.topmost_line().0, grid.bottommost_line().0);
        let point = Point::new(Line(line), Column(col));
        let (ty, side) = match kind {
            SelectionKind::Simple => (SelectionType::Simple, Side::Left),
            SelectionKind::Word => (SelectionType::Semantic, Side::Right),
            SelectionKind::Line => (SelectionType::Lines, Side::Right),
        };
        self.select_all = false;
        self.term.selection = Some(Selection::new(ty, point, side));
    }

    pub fn update_selection(&mut self, to: GridPoint) {
        let point = self.to_point(to);
        if let Some(sel) = self.term.selection.as_mut() {
            sel.update(point, Side::Right);
        }
    }

    pub fn select_all(&mut self) {
        let grid = self.term.grid();
        let lines = grid.topmost_line().0..=grid.bottommost_line().0;
        let Some(first_line) = lines
            .clone()
            .find(|&line| grid[Line(line)].line_length().0 > 0)
        else {
            self.clear_selection();
            return;
        };
        let last_line = lines
            .rev()
            .find(|&line| grid[Line(line)].line_length().0 > 0)
            .unwrap_or(first_line);
        let first = Point::new(Line(first_line), Column(0));
        let last = Point::new(Line(last_line), Column(grid.columns() - 1));
        self.select_all = true;
        let mut selection = Selection::new(SelectionType::Simple, first, Side::Left);
        selection.update(last, Side::Right);
        self.term.selection = Some(selection);
    }

    pub fn clear_selection(&mut self) {
        self.select_all = false;
        self.term.selection = None;
    }

    /// Selected text, or `None` when nothing (or an empty range) is selected.
    pub fn selection_text(&self) -> Option<String> {
        let is_line = matches!(
            self.term.selection.as_ref().map(|s| s.ty),
            Some(SelectionType::Lines)
        );
        let text = self.term.selection_to_string()?;
        let text = if is_line {
            text.strip_suffix('\n').unwrap_or(&text).to_string()
        } else {
            text
        };
        (!text.is_empty()).then_some(text)
    }

    /// Plain text from the most recent completed shell command in this pane.
    pub fn last_command_output(&self) -> Option<&str> {
        self.command_output.latest()
    }

    pub fn last_command_output_revision(&self) -> u64 {
        self.command_output.revision()
    }

    /// The command row (and its occupied columns) and the last visible output
    /// row, in viewport coordinates. Match grid rows from the end so wrapped
    /// output follows the terminal's reflow after a resize.
    pub fn last_command_output_rows(&self) -> Option<(GridPoint, u16)> {
        let mut remaining = self.last_command_output()?;
        let grid = self.term.grid();
        if self.mode().contains(TermMode::ALT_SCREEN) {
            return None;
        }

        let top = -(grid.display_offset() as i32);
        let bottom = top + grid.screen_lines() as i32 - 1;
        let mut output_end = None;
        for row in (top + 1..=grid.cursor.point.line.0).rev() {
            let line = Line(row);
            let text = self.term.bounds_to_string(
                Point::new(line, Column(0)),
                Point::new(line, grid.last_column()),
            );
            if output_end.is_some() {
                if !grid[line][grid.last_column()]
                    .flags
                    .contains(Flags::WRAPLINE)
                {
                    remaining = remaining.strip_suffix('\n')?;
                }
            } else if text.is_empty() || !remaining.ends_with(&text) {
                continue;
            } else {
                output_end = Some(row);
            }
            remaining = remaining.strip_suffix(&text)?;
            if remaining.is_empty() {
                let command = row - 1;
                if command > bottom {
                    return None;
                }
                return Some((
                    GridPoint {
                        row: (command - top) as u16,
                        col: grid[Line(command)].line_length().0 as u16,
                    },
                    (output_end?.min(bottom) - top) as u16,
                ));
            }
        }
        None
    }

    pub fn take_events(&mut self) -> Vec<TermEvent> {
        match self.events.lock() {
            Ok(mut q) => std::mem::take(&mut *q),
            Err(_) => Vec::new(),
        }
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    /// The bytes of a key press as the console on the other end reads them.
    ///
    /// ConPTY takes a bare LF, which Shift+Enter and Ctrl+J send, for
    /// Ctrl+Enter. Codex does not start a new line on that and PowerShell
    /// starts it above, so once ConPTY offers its input format the key goes
    /// as Ctrl+J, pressed and released.
    pub fn key_bytes(&self, bytes: Vec<u8>) -> Vec<u8> {
        if bytes == b"\n" && self.signals.win32_input() {
            return b"\x1b[74;36;10;1;8;1_\x1b[74;36;10;0;8;1_".to_vec();
        }
        bytes
    }

    /// Drop all scrollback history, keeping the visible screen (`CSI 3 J`).
    pub fn clear_scrollback(&mut self) {
        self.command_output.clear();
        let before = self.grid_shape();
        self.term.clear_screen(ClearMode::Saved);
        self.reconcile_search(before);
    }

    /// Clear the screen and scrollback without resetting terminal modes.
    pub fn clear_terminal(&mut self) {
        self.flush_sync();
        self.term.clear_screen(ClearMode::All);
        self.clear_scrollback();
        self.term.goto(0, 0);
        self.clear_selection();
        self.clear_search();
        self.scroll_to_bottom();
    }

    pub fn scroll_display(&mut self, delta_lines: i32) {
        self.term.scroll_display(Scroll::Delta(delta_lines));
    }

    pub fn scroll_page(&mut self, up: bool) {
        self.term
            .scroll_display(if up { Scroll::PageUp } else { Scroll::PageDown });
    }

    pub fn scroll_to_top(&mut self) {
        self.term.scroll_display(Scroll::Top);
    }

    pub fn reset(&mut self) {
        self.command_output.clear();
        self.flush_sync();
        self.parser = Processor::new();
        self.osc7 = Osc7Scanner::new();
        self.signals.reset();
        if let Ok(mut q) = self.events.lock() {
            q.extend(self.signals.take());
        }
        self.term.reset_state();
        self.clear_search();
    }

    /// Show the live bottom of the screen (display offset 0).
    pub fn scroll_to_bottom(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    pub fn snapshot(&self, palette: &Palette) -> ScreenSnapshot {
        let grid = self.term.grid();
        let cols = grid.columns();
        let rows = grid.screen_lines();
        let offset = grid.display_offset();
        let colors = self.term.colors();
        let selection = self.term.renderable_content().selection;

        let resolve = |color: Color, is_fg: bool| -> Rgb8 {
            match color {
                Color::Spec(c) => Rgb8 {
                    r: c.r,
                    g: c.g,
                    b: c.b,
                },
                Color::Indexed(i) => match colors[i as usize] {
                    Some(c) => Rgb8 {
                        r: c.r,
                        g: c.g,
                        b: c.b,
                    },
                    None => palette.resolve_indexed(i),
                },
                Color::Named(n) => match n {
                    NamedColor::Foreground => palette.foreground,
                    NamedColor::Background => palette.background,
                    NamedColor::Cursor => palette.cursor,
                    n if (n as usize) < 16 => palette.ansi[n as usize],
                    NamedColor::BrightForeground | NamedColor::DimForeground => palette.foreground,
                    _ => {
                        // Dim* ANSI colours: fall back to fg/bg per the ruling.
                        if is_fg {
                            palette.foreground
                        } else {
                            palette.background
                        }
                    }
                },
            }
        };

        let cells = (0..rows)
            .map(|r| {
                let line = Line(r as i32 - offset as i32);
                (0..cols)
                    .map(|c| {
                        let cell = &grid[line][Column(c)];
                        CellView {
                            ch: cell.c,
                            fg: resolve(cell.fg, true),
                            bg: resolve(cell.bg, false),
                            bold: cell.flags.contains(Flags::BOLD),
                            italic: cell.flags.contains(Flags::ITALIC),
                            underline: cell.flags.intersects(Flags::ALL_UNDERLINES),
                            inverse: cell.flags.contains(Flags::INVERSE),
                            wide: cell.flags.contains(Flags::WIDE_CHAR),
                            wide_spacer: cell.flags.contains(Flags::WIDE_CHAR_SPACER),
                            hyperlink: cell.hyperlink().map(|h| h.uri().to_string()),
                            selected: (!self.select_all
                                || !cell.c.is_whitespace()
                                || cell.zerowidth().is_some_and(|chars| !chars.is_empty())
                                || cell.flags.contains(Flags::WIDE_CHAR_SPACER))
                                && selection
                                    .is_some_and(|s| s.contains(Point::new(line, Column(c)))),
                            search_match: self.search.contains(line.0, c),
                        }
                    })
                    .collect()
            })
            .collect();

        let point = grid.cursor.point;
        let cursor = CursorView {
            row: (point.line.0.max(0) as u16).min(rows.saturating_sub(1) as u16),
            col: point.column.0 as u16,
            visible: self.term.mode().contains(TermMode::SHOW_CURSOR) && offset == 0,
        };

        ScreenSnapshot {
            cols: cols as u16,
            rows: rows as u16,
            cells,
            cursor,
            display_offset: offset,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn core() -> TerminalCore {
        TerminalCore::new(20, 5, 100)
    }
    fn dark() -> Palette {
        Palette::default_dark()
    }

    #[test]
    fn a_line_feed_key_goes_to_conpty_as_ctrl_j() {
        let mut t = core();
        let key = |t: &TerminalCore, bytes: &[u8]| t.key_bytes(bytes.to_vec());
        assert_eq!(key(&t, b"\n"), b"\n");
        t.feed(b"\x1b[?9001h");
        assert!(key(&t, b"\n").starts_with(b"\x1b[74;36;10;1;8;1_"));
        assert_eq!(key(&t, b"\r"), b"\r");
        t.feed(b"\x1b[?9001l");
        assert_eq!(key(&t, b"\n"), b"\n");
    }

    #[test]
    fn clear_scrollback_drops_history_but_keeps_screen() {
        let mut t = core();
        for i in 0..30 {
            t.feed(format!("line{i}\r\n").as_bytes());
        }
        t.scroll_display(1000);
        assert!(t.snapshot(&dark()).display_offset > 0, "history exists");
        t.scroll_display(-1000);
        let before = t.snapshot(&dark()).row_text(0);
        t.clear_scrollback();
        t.scroll_display(1000);
        let after = t.snapshot(&dark());
        assert_eq!(after.display_offset, 0, "no history left to scroll into");
        assert_eq!(after.row_text(0), before, "visible screen is untouched");
    }

    #[test]
    fn clear_terminal_wipes_screen_and_history_without_resetting_modes() {
        let mut t = core();
        for i in 0..30 {
            t.feed(format!("line{i}\r\n").as_bytes());
        }
        t.feed(b"\x1b[?2004h\x1b]133;C\x07command output\x1b]133;D\x07");
        t.select_all();
        t.scroll_to_top();
        t.clear_terminal();
        t.scroll_to_top();
        let snapshot = t.snapshot(&dark());
        assert_eq!(snapshot.display_offset, 0);
        assert!((0..snapshot.rows as usize).all(|row| snapshot.row_text(row).is_empty()));
        assert_eq!(snapshot.cursor.row, 0);
        assert_eq!(snapshot.cursor.col, 0);
        assert!(t.mode().contains(TermMode::BRACKETED_PASTE));
        assert!(t.selection_text().is_none());
        assert!(t.last_command_output().is_none());
    }

    #[test]
    fn select_all_keeps_both_history_and_live_output_selected() {
        let mut t = core();
        for i in 0..30 {
            t.feed(format!("line{i}\r\n").as_bytes());
        }
        t.scroll_to_top();
        t.select_all();
        let text = t.selection_text().unwrap();
        assert!(text.starts_with("line0\n"));
        assert!(text.contains("\nline29"));
        assert!(t.display_offset() > 0);
    }

    #[test]
    fn select_all_does_not_highlight_empty_rows_or_trailing_padding() {
        let mut t = core();
        t.feed("hi界\r\n\r\n  there".as_bytes());
        t.select_all();
        let snapshot = t.snapshot(&dark());
        let highlighted = |row: usize| snapshot.cells[row].iter().filter(|c| c.selected).count();
        assert_eq!(highlighted(0), 4);
        assert_eq!(highlighted(1), 0);
        assert_eq!(highlighted(2), 5);
        assert_eq!(highlighted(3), 0);
    }

    #[test]
    fn reset_clears_output_and_leaves_alternate_screen() {
        let mut t = core();
        t.feed(b"old output\x1b[?1049h\x1b[?2004hnew output");
        t.select_all();
        t.reset();
        assert!(
            !t.mode()
                .intersects(TermMode::ALT_SCREEN | TermMode::BRACKETED_PASTE)
        );
        assert!(t.selection_text().is_none());
        assert_eq!(t.snapshot(&dark()).row_text(0).trim(), "");
        assert_eq!(t.display_offset(), 0);
    }

    #[test]
    fn scroll_to_bottom_resets_display_offset() {
        let mut t = core();
        for i in 0..30 {
            t.feed(format!("line{i}\r\n").as_bytes());
        }
        t.scroll_display(10);
        assert_eq!(t.snapshot(&dark()).display_offset, 10);
        t.scroll_to_bottom();
        assert_eq!(t.snapshot(&dark()).display_offset, 0);
    }

    #[test]
    fn plain_text_appears() {
        let mut t = core();
        t.feed(b"hello");
        assert_eq!(t.snapshot(&dark()).row_text(0), "hello");
    }
    #[test]
    fn crlf_moves_to_next_row() {
        let mut t = core();
        t.feed(b"a\r\nb");
        let s = t.snapshot(&dark());
        assert_eq!((s.row_text(0).as_str(), s.row_text(1).as_str()), ("a", "b"));
    }
    #[test]
    fn truecolor_foreground() {
        let mut t = core();
        t.feed(b"\x1b[38;2;10;20;30mX");
        assert_eq!(
            t.snapshot(&dark()).cells[0][0].fg,
            Rgb8 {
                r: 10,
                g: 20,
                b: 30
            }
        );
    }
    #[test]
    fn indexed_256_colour_uses_cube() {
        let mut t = core();
        t.feed(b"\x1b[38;5;196mX");
        assert_eq!(
            t.snapshot(&dark()).cells[0][0].fg,
            Rgb8 { r: 255, g: 0, b: 0 }
        );
    }
    #[test]
    fn osc4_overrides_indexed_colour() {
        let mut t = core();
        t.feed(b"\x1b]4;196;rgb:11/22/33\x07\x1b[38;5;196mX");
        assert_eq!(
            t.snapshot(&dark()).cells[0][0].fg,
            Rgb8 {
                r: 0x11,
                g: 0x22,
                b: 0x33
            }
        );
    }
    #[test]
    fn named_colour_uses_palette() {
        let mut t = core();
        t.feed(b"\x1b[31mX");
        let p = dark();
        assert_eq!(t.snapshot(&p).cells[0][0].fg, p.ansi[1]);
    }
    #[test]
    fn utf8_split_across_feeds() {
        let mut t = core();
        let bytes = "héllo🚀".as_bytes();
        for b in bytes {
            t.feed(std::slice::from_ref(b));
        }
        assert_eq!(t.snapshot(&dark()).row_text(0), "héllo🚀");
    }
    #[test]
    fn wide_char_marks_spacer() {
        let mut t = core();
        t.feed("日".as_bytes());
        let s = t.snapshot(&dark());
        assert!(s.cells[0][0].wide && s.cells[0][1].wide_spacer);
    }
    #[test]
    fn cursor_position_tracks_output() {
        let mut t = core();
        t.feed(b"abc");
        let c = t.snapshot(&dark()).cursor;
        assert_eq!((c.row, c.col), (0, 3));
        assert!(c.visible);
    }
    #[test]
    fn hidden_cursor_is_not_visible() {
        let mut t = core();
        t.feed(b"\x1b[?25l");
        assert!(!t.snapshot(&dark()).cursor.visible);
    }
    #[test]
    fn title_event() {
        let mut t = core();
        t.feed(b"\x1b]0;my title\x07");
        assert!(
            t.take_events()
                .iter()
                .any(|e| matches!(e, TermEvent::Title(s) if s == "my title"))
        );
    }
    #[test]
    fn device_status_report_produces_pty_write() {
        let mut t = core();
        t.feed(b"\x1b[6n");
        assert!(
            t.take_events()
                .iter()
                .any(|e| matches!(e, TermEvent::PtyWrite(s) if s == "\x1b[1;1R"))
        );
    }
    #[test]
    fn osc8_hyperlink_on_cell() {
        let mut t = core();
        t.feed(b"\x1b]8;;https://example.com\x1b\\L\x1b]8;;\x1b\\");
        assert_eq!(
            t.snapshot(&dark()).cells[0][0].hyperlink.as_deref(),
            Some("https://example.com")
        );
    }
    #[test]
    fn clipboard_load_is_ignored() {
        let mut t = core();
        t.feed(b"\x1b]52;c;?\x07");
        assert!(
            t.take_events()
                .iter()
                .all(|e| !matches!(e, TermEvent::PtyWrite(_)))
        );
    }
    #[test]
    fn resize_to_zero_is_clamped() {
        let mut t = core();
        t.resize(0, 0);
        let s = t.snapshot(&dark());
        assert_eq!((s.cols, s.rows), (2, 1));
    }
    #[test]
    fn narrow_resize_with_content_does_not_panic() {
        let mut t = core();
        for i in 0..30 {
            t.feed(format!("line {i} 日本🚀 wide text\r\n").as_bytes());
        }
        for (c, r) in [(1, 1), (1, 5), (1, 24)] {
            t.resize(c, r);
            let s = t.snapshot(&dark());
            assert_eq!(s.cols, 2);
            assert_eq!(s.rows, r);
        }
    }
    #[test]
    fn pressed_anchor_tracks_output_before_drag() {
        let mut t = TerminalCore::new(12, 2, 10);
        t.feed(b"first\r\nsecond");
        t.start_selection(GridPoint { row: 0, col: 0 }, SelectionKind::Simple);
        assert!(t.selection_text().is_none());
        t.feed(b"\r\nthird");
        t.update_selection(GridPoint { row: 0, col: 5 });
        assert_eq!(t.selection_text().as_deref(), Some("first\nsecond"));
    }

    #[test]
    fn selection_anchor_clamps_both_coordinates() {
        let mut t = TerminalCore::new(4, 2, 0);
        t.feed(b"abcd\r\nefgh");
        t.start_selection_at(i32::MIN, u16::MAX, SelectionKind::Simple);
        t.update_selection(GridPoint { row: 1, col: 0 });
        assert_eq!(t.selection_text().as_deref(), Some("d\ne"));
    }

    #[test]
    fn selection_anchor_survives_scroll() {
        let mut t = core();
        for i in 0..30 {
            t.feed(format!("line{i}\r\n").as_bytes());
        }
        t.scroll_display(5);
        assert_eq!(t.display_offset(), 5);
        let pressed = t.snapshot(&dark()).row_text(0);
        t.start_selection_at(-5, 0, SelectionKind::Simple);
        t.scroll_display(-5);
        t.update_selection(GridPoint { row: 2, col: 5 });
        let text = t.selection_text().expect("selection");
        assert!(text.starts_with(&pressed), "{text:?} vs {pressed:?}");
        assert!(text.contains("line28"), "{text:?}");
    }
    #[test]
    fn scrollback_is_reachable() {
        let mut t = core();
        for i in 0..20 {
            t.feed(format!("line{i}\r\n").as_bytes());
        }
        t.scroll_display(5);
        let s = t.snapshot(&dark());
        assert!(s.display_offset > 0);
        assert!(!s.cursor.visible);
        assert_eq!(s.row_text(0), "line11");
    }
    /// A program sends the status query followed by DA1 and takes a DA1 reply
    /// arriving first as "not supported".
    #[test]
    fn the_status_query_is_answered_before_device_attributes() {
        let mut t = core();
        t.feed(b"\x1b]7501;?\x1b\\\x1b[c");
        let replies: Vec<String> = t
            .take_events()
            .into_iter()
            .filter_map(|event| match event {
                TermEvent::PtyWrite(reply) => Some(reply),
                _ => None,
            })
            .collect();
        assert_eq!(replies.len(), 2, "{replies:?}");
        assert!(replies[0].starts_with("\x1b]7501;?"), "{replies:?}");
        assert!(replies[1].starts_with("\x1b[?"), "{replies:?}");
    }

    /// A marker and the directories around it can arrive in one read.
    #[test]
    fn ssh_markers_switch_how_directories_are_read() {
        let mut t = core();
        t.set_ssh_token("t".into());
        let begin = crate::ssh::begin_marker("t", &["host".into()]);
        let end = crate::ssh::end_marker("t");
        let inside = "\x1b]7;file://box/srv/a\x07";
        let outside = "\x1b]7;file://box/srv/b\x1b\\";
        t.feed(format!("{begin}{inside}{end}{outside}").as_bytes());
        let events: Vec<_> = t
            .take_events()
            .into_iter()
            .filter(|event| !matches!(event, TermEvent::Cwd(_)))
            .collect();
        assert_eq!(
            events,
            [
                TermEvent::SshStarted(vec!["host".into()]),
                TermEvent::RemoteCwd(b"/srv/a".to_vec()),
                TermEvent::SshEnded,
            ]
        );
    }

    #[test]
    fn core_emits_cwd_event() {
        #[cfg(unix)]
        let (payload, expected) = (&b"\x1b]7;file:///var\x07"[..], "/var");
        #[cfg(windows)]
        let (payload, expected) = (&b"\x1b]7;file:///C:/Users\x07"[..], "C:/Users");
        let mut t = core();
        t.feed(payload);
        assert!(
            t.take_events()
                .iter()
                .any(|e| matches!(e, TermEvent::Cwd(p) if p == std::path::Path::new(expected)))
        );
    }
    #[test]
    fn sgr_attributes_set_cell_flags() {
        let mut t = core();
        t.feed(b"\x1b[1;3;4;7mX");
        let c = &t.snapshot(&dark()).cells[0][0];
        assert!(c.bold && c.italic && c.underline && c.inverse);
    }

    #[test]
    fn sync_output_is_buffered_until_end() {
        let mut t = core();
        t.feed(b"\x1b[?2026hhidden");
        assert_eq!(t.snapshot(&dark()).row_text(0), "");
        assert!(t.sync_deadline().is_some());
        t.feed(b"\x1b[?2026l");
        assert_eq!(t.snapshot(&dark()).row_text(0), "hidden");
        assert!(t.sync_deadline().is_none());
    }
    #[test]
    fn flush_sync_applies_buffer_without_end_marker() {
        let mut t = core();
        t.feed(b"\x1b[?2026hstuck");
        t.flush_sync();
        assert_eq!(t.snapshot(&dark()).row_text(0), "stuck");
        assert!(t.sync_deadline().is_none());
    }
    #[test]
    fn simple_selection_copies_text() {
        let mut t = core();
        t.feed(b"hello world");
        t.start_selection(GridPoint { row: 0, col: 0 }, SelectionKind::Simple);
        t.update_selection(GridPoint { row: 0, col: 4 });
        assert_eq!(t.selection_text().as_deref(), Some("hello"));
        let s = t.snapshot(&dark());
        assert!(s.cells[0][0].selected && s.cells[0][4].selected);
        assert!(!s.cells[0][5].selected);
    }
    #[test]
    fn word_selection_expands() {
        let mut t = core();
        t.feed(b"hello world");
        t.start_selection(GridPoint { row: 0, col: 7 }, SelectionKind::Word);
        assert_eq!(t.selection_text().as_deref(), Some("world"));
    }
    #[test]
    fn line_selection_takes_row() {
        let mut t = core();
        t.feed(b"a\r\nbcd");
        t.start_selection(GridPoint { row: 1, col: 0 }, SelectionKind::Line);
        assert_eq!(t.selection_text().as_deref(), Some("bcd"));
    }
    #[test]
    fn clear_selection_removes_it() {
        let mut t = core();
        t.feed(b"hello");
        t.start_selection(GridPoint { row: 0, col: 0 }, SelectionKind::Word);
        t.clear_selection();
        assert_eq!(t.selection_text(), None);
        assert!(
            t.snapshot(&dark())
                .cells
                .iter()
                .flatten()
                .all(|c| !c.selected)
        );
    }
    #[test]
    fn selection_point_out_of_range_is_clamped() {
        let mut t = core();
        t.feed(b"hello");
        t.start_selection(GridPoint { row: 99, col: 99 }, SelectionKind::Simple);
        t.update_selection(GridPoint { row: 99, col: 99 });
        let _ = t.selection_text();
        let _ = t.snapshot(&dark());
    }
}
