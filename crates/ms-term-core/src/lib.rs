//! Terminal emulation core: wraps `alacritty_terminal` and produces
//! colour-resolved screen snapshots plus events.

mod core;
mod input;
mod osc7;
mod palette;
mod pty;
mod snapshot;

pub use alacritty_terminal::term::TermMode;
pub use core::{TermEvent, TerminalCore};
pub use input::{encode_key, encode_paste};
pub use palette::{Palette, Rgb8};
pub use pty::{SpawnOptions, TerminalHandle};
pub use snapshot::{CellView, CursorView, ScreenSnapshot};
