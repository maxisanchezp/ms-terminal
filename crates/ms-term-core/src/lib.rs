//! Terminal emulation core: wraps `alacritty_terminal` and produces
//! colour-resolved screen snapshots plus events.

mod core;
mod palette;
mod snapshot;

pub use core::{TermEvent, TerminalCore};
pub use palette::{Palette, Rgb8};
pub use snapshot::{CellView, CursorView, ScreenSnapshot};
