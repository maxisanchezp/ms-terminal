use crate::palette::Rgb8;

/// One rendered cell with colours already resolved.
///
/// `inverse` is a flag only: fg/bg are not swapped here, the renderer does it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CellView {
    pub ch: char,
    pub fg: Rgb8,
    pub bg: Rgb8,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub wide: bool,
    pub wide_spacer: bool,
    pub hyperlink: Option<String>,
    pub selected: bool,
    /// Part of the current scrollback-search match.
    pub search_match: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorView {
    pub row: u16,
    pub col: u16,
    pub visible: bool,
}

/// The visible viewport (including scrollback offset) at a point in time.
#[derive(Clone, Debug)]
pub struct ScreenSnapshot {
    pub cols: u16,
    pub rows: u16,
    pub cells: Vec<Vec<CellView>>,
    pub cursor: CursorView,
    pub display_offset: usize,
}

impl ScreenSnapshot {
    /// Text of a row, skipping wide-char spacers and trimming trailing spaces.
    /// Out-of-range rows yield an empty string.
    pub fn row_text(&self, row: usize) -> String {
        let Some(cells) = self.cells.get(row) else {
            return String::new();
        };
        let text: String = cells
            .iter()
            .filter(|c| !c.wide_spacer)
            .map(|c| c.ch)
            .collect();
        text.trim_end_matches(' ').to_string()
    }
}
