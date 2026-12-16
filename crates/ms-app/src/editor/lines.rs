use std::ops::Range;

use gpui_kit::component::RopeExt as _;
use gpui_kit::component::input::Rope;

pub(super) enum LineCommand {
    DuplicateUp,
    DuplicateDown,
    MoveUp,
    MoveDown,
    Delete,
    ToggleComment(gpui_kit::SharedString),
}

pub(super) struct LineEdit {
    pub range: Range<usize>,
    pub text: String,
    pub selection: Range<usize>,
}

impl LineCommand {
    pub(super) fn edit(self, buffer: &Rope, selection: Range<usize>) -> Option<LineEdit> {
        let first = buffer.offset_to_position(selection.start).line as usize;
        let last = buffer.offset_to_position(selection.end).line as usize;
        // A selection ending at column one excludes the line at that endpoint.
        let last = if !selection.is_empty() && selection.end == buffer.line_start_offset(last) {
            last - 1
        } else {
            last
        };
        let start = buffer.line_start_offset(first);
        let end = buffer.line_end_offset(last);
        let has_next = last + 1 < buffer.lines_len();
        let block = || buffer.slice(start..end);
        let shift = |destination: usize| {
            destination + (selection.start - start)..destination + (selection.end - start)
        };

        let (range, text, selection) = match self {
            Self::ToggleComment(language) => {
                return super::comments::toggle(&language, &block().to_string(), start, selection);
            }
            Self::DuplicateUp => (start..start, format!("{}\n", block()), selection),
            Self::DuplicateDown => (end..end, format!("\n{}", block()), shift(end + 1)),
            Self::MoveUp if first > 0 => {
                let previous = buffer.line_start_offset(first - 1);
                let line = buffer.slice_line(first - 1);
                (
                    previous..end,
                    format!("{}\n{line}", block()),
                    shift(previous),
                )
            }
            Self::MoveDown if has_next => {
                let next = buffer.line_end_offset(last + 1);
                let line = buffer.slice_line(last + 1);
                (
                    start..next,
                    format!("{line}\n{}", block()),
                    shift(start + line.len() + 1),
                )
            }
            Self::Delete => {
                let range = if has_next {
                    start..buffer.line_start_offset(last + 1)
                } else {
                    start.saturating_sub(1)..end
                };
                let cursor = range.start;
                (range, String::new(), cursor..cursor)
            }
            _ => return None,
        };
        Some(LineEdit {
            range,
            text,
            selection,
        })
    }
}

pub(super) fn cut_line(buffer: &Rope, cursor: usize) -> Option<(Range<usize>, String)> {
    let edit = LineCommand::Delete.edit(buffer, cursor..cursor)?;
    if edit.range.is_empty() {
        return None;
    }
    let line = buffer.offset_to_position(cursor).line as usize;
    let start = buffer.line_start_offset(line);
    // Deleting the last line can consume the preceding newline.
    let text = buffer.slice(start..edit.range.end).to_string();
    Some((edit.range, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(
        command: LineCommand,
        original: &str,
        selection: Range<usize>,
    ) -> (String, Range<usize>) {
        let edit = command.edit(&Rope::from(original), selection).unwrap();
        let mut text = original.to_string();
        text.replace_range(edit.range, &edit.text);
        (text, edit.selection)
    }

    #[test]
    fn comments_preserve_indent_unicode_and_exclude_the_next_line() {
        let cmd = || LineCommand::ToggleComment("python".into());
        let original = "a\n  é\n\n  b\nc";
        let selection = 4..original.find('c').unwrap();
        let (text, selected) = apply(cmd(), original, selection.clone());
        assert_eq!(text, "a\n  # é\n\n  # b\nc");
        assert_eq!(apply(cmd(), &text, selected), (original.into(), selection));
    }

    #[test]
    fn comment_shortcut_round_trips_at_the_cursor() {
        for (language, source, expected) in [
            ("jsx", "<Button />", "{/* <Button /> */}"),
            ("tsx", "const a = 1;", "// const a = 1;"),
            ("css", "  color: red;", "  /* color: red; */"),
            ("html", "<div>", "<!-- <div> -->"),
            ("sql", "SELECT 1", "-- SELECT 1"),
            ("rust", "", "// "),
        ] {
            let cmd = || LineCommand::ToggleComment(language.into());
            let cursor = source.len()..source.len();
            let (text, selected) = apply(cmd(), source, cursor.clone());
            assert_eq!(text, expected);
            assert_eq!(apply(cmd(), &text, selected), (source.into(), cursor));
        }
    }

    #[test]
    fn duplicates_selected_lines_and_keeps_the_selection_on_the_copy() {
        use LineCommand::*;
        assert_eq!(
            apply(DuplicateUp, "α\nb\nc", 0..5),
            ("α\nb\nα\nb\nc".into(), 0..5)
        );
        assert_eq!(apply(DuplicateDown, "a\nβ", 2..4), ("a\nβ\nβ".into(), 5..7));
        assert_eq!(
            apply(DuplicateDown, "a\nb\nc", 0..2),
            ("a\na\nb\nc".into(), 2..4)
        );
    }

    #[test]
    fn moves_and_deletes_lines_at_the_end_of_a_buffer() {
        use LineCommand::*;
        assert_eq!(apply(MoveDown, "α\nb", 0..2), ("b\nα".into(), 2..4));
        assert_eq!(apply(MoveUp, "α\nb", 3..4), ("b\nα".into(), 0..1));
        assert_eq!(apply(Delete, "α\nb", 3..4), ("α".into(), 2..2));
        assert_eq!(apply(Delete, "α\nb\n", 3..4), ("α\n".into(), 3..3));
        assert!(MoveUp.edit(&Rope::from("a"), 0..0).is_none());
        assert!(MoveDown.edit(&Rope::from("a"), 0..0).is_none());
    }

    #[test]
    fn cut_line_copies_the_line_and_deletes_its_separator() {
        let text = Rope::from("a\nβ\nc");
        assert_eq!(cut_line(&text, 4), Some((2..5, "β\n".into())));
        assert_eq!(cut_line(&text, 5), Some((4..6, "c".into())));
        assert_eq!(cut_line(&Rope::from("β"), 0), Some((0..2, "β".into())));
        assert_eq!(cut_line(&Rope::from(""), 0), None);
    }
}
