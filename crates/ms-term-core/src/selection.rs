//! Viewport-relative selection types.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionKind {
    Simple,
    Word,
    Line,
}

/// Viewport-relative cell position; row 0 is the top visible row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridPoint {
    pub row: u16,
    pub col: u16,
}
