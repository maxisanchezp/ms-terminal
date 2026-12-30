//! Terminal emulation core: wraps `alacritty_terminal` and produces
//! colour-resolved screen snapshots plus events.

mod agent;
mod command_output;
mod core;
mod input;
mod mouse;
mod osc7;
mod palette;
mod pty;
mod search;
mod selection;
mod signals;
mod snapshot;
mod ssh;

pub use agent::Agent;
pub use alacritty_terminal::term::TermMode;
pub use core::{TermEvent, TerminalCore};
pub use input::{encode_key, encode_paste};
pub use mouse::{
    MouseAction, MouseButton, MouseEvent, encode_mouse, mouse_reporting_active, wheel_to_keys,
};
pub use palette::{Palette, Rgb8};
pub use pty::{SpawnOptions, TerminalHandle, ssh_shell_command};
pub use search::{SearchMatch, pattern_is_valid};
pub use selection::{GridPoint, SelectionKind};
pub use signals::{ProgramState, ProgramStatus};
pub use snapshot::{CellView, CursorView, ScreenSnapshot};
pub use ssh::{
    begin_marker as ssh_begin_marker, connection_options as ssh_connection_options,
    end_marker as ssh_end_marker, interactive_destination as ssh_interactive_destination,
    supports_shell_integration as ssh_supports_shell_integration,
};

/// Terminal grid size in cells plus the pixel size of one cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridSize {
    pub cols: u16,
    pub rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

impl GridSize {
    /// Builds a size with cols clamped to at least 2 (alacritty's minimum) and every other field to at least 1.
    pub fn new(cols: u16, rows: u16, cell_width: u16, cell_height: u16) -> Self {
        Self {
            cols: cols.max(2),
            rows: rows.max(1),
            cell_width: cell_width.max(1),
            cell_height: cell_height.max(1),
        }
    }
}
