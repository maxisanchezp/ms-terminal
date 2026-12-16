//! Per-line coloured runs for the minimap: tree-sitter captures reduced to the
//! theme's syntax buckets, laid out in columns (1 column = 1 pixel).

use std::ops::Range;

use gpui_kit::component::highlighter::LanguageRegistry;
use ms_term_core::Rgb8;
use ms_theme::SyntaxColors;
use tree_sitter::StreamingIterator as _;

/// Columns past this are not drawn, as in VS Code's default `maxColumn`.
pub(super) const MAX_COLS: usize = 120;
pub(super) const TAB_COLS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::editor) enum Bucket {
    Keyword,
    String,
    Comment,
    Function,
    Type,
    Number,
    Constant,
    Variable,
    Operator,
    Punctuation,
    Property,
    Tag,
    Attribute,
    Plain,
}

/// Columns `start..end` of one line drawn in one colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::editor) struct Run {
    pub start: u16,
    pub end: u16,
    pub bucket: Bucket,
}

/// The bucket for a tree-sitter capture name: the full name first, then the
/// name with trailing `.segment`s removed (`keyword.control` -> `keyword`).
pub(super) fn bucket_for_capture(name: &str) -> Bucket {
    let mut name = name;
    loop {
        let bucket = match name {
            "keyword" | "preproc" => Some(Bucket::Keyword),
            "string" => Some(Bucket::String),
            "comment" => Some(Bucket::Comment),
            "function" | "constructor" => Some(Bucket::Function),
            "type" | "enum" | "variant" => Some(Bucket::Type),
            "number" => Some(Bucket::Number),
            "constant" | "boolean" => Some(Bucket::Constant),
            "variable" => Some(Bucket::Variable),
            "operator" => Some(Bucket::Operator),
            "punctuation" => Some(Bucket::Punctuation),
            "property" => Some(Bucket::Property),
            "tag" => Some(Bucket::Tag),
            "attribute" | "label" => Some(Bucket::Attribute),
            _ => None,
        };
        if let Some(bucket) = bucket {
            return bucket;
        }
        match name.rsplit_once('.') {
            Some((head, _)) => name = head,
            None => return Bucket::Plain,
        }
    }
}

/// One bucket per byte of the text. Uncaptured bytes are `Plain`; wider
/// captures are applied first so a narrower one inside them wins.
pub(super) fn resolve(len: usize, captures: &[(Range<usize>, Bucket)]) -> Vec<Bucket> {
    let mut bytes = vec![Bucket::Plain; len];
    // As in GPUI, the first capture wins for an identical range (e.g. JSX tags).
    let mut ordered: Vec<_> = captures.iter().rev().collect();
    ordered.sort_by_key(|(range, _)| std::cmp::Reverse(range.len()));
    for (range, bucket) in ordered {
        let end = range.end.min(len);
        if range.start < end {
            bytes[range.start..end].fill(*bucket);
        }
    }
    bytes
}

/// Highlighted runs for every line, or plain runs when `language` has no
/// grammar or its highlights query does not compile.
pub(super) fn line_runs(language: &str, text: &str) -> Vec<Vec<Run>> {
    match highlight_bytes(language, text) {
        Some(bytes) => layout_runs(text, |offset| bytes[offset]),
        None => plain_runs(text),
    }
}

pub(super) fn plain_runs(text: &str) -> Vec<Vec<Run>> {
    layout_runs(text, |_| Bucket::Plain)
}

pub(super) fn bucket_color(syntax: &SyntaxColors, foreground: Rgb8, bucket: Bucket) -> Rgb8 {
    match bucket {
        Bucket::Keyword => syntax.keyword,
        Bucket::String => syntax.string,
        Bucket::Comment => syntax.comment,
        Bucket::Function => syntax.function,
        Bucket::Type => syntax.ty,
        Bucket::Number => syntax.number,
        Bucket::Constant => syntax.constant,
        Bucket::Variable => syntax.variable,
        Bucket::Operator => syntax.operator,
        Bucket::Punctuation => syntax.punctuation,
        Bucket::Property => syntax.property,
        Bucket::Tag => syntax.tag,
        Bucket::Attribute => syntax.attribute,
        Bucket::Plain => foreground,
    }
}

fn highlight_bytes(language: &str, text: &str) -> Option<Vec<Bucket>> {
    let config = LanguageRegistry::singleton().language(language)?;
    let grammar = config.language?;
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&grammar).ok()?;
    let tree = parser.parse(text, None)?;
    let query = tree_sitter::Query::new(&grammar, &config.highlights).ok()?;
    let names = query.capture_names();
    let mut cursor = tree_sitter::QueryCursor::new();
    let mut captures = Vec::new();
    let mut matches = cursor.captures(&query, tree.root_node(), text.as_bytes());
    while let Some((found, index)) = matches.next() {
        let capture = found.captures[*index];
        captures.push((
            capture.node.byte_range(),
            bucket_for_capture(names[capture.index as usize]),
        ));
    }
    Some(resolve(text.len(), &captures))
}

/// Split `text` into lines (`str::lines` semantics) and turn each into runs,
/// asking `bucket_at` for the bucket of the byte at each visible character.
fn layout_runs(text: &str, bucket_at: impl Fn(usize) -> Bucket) -> Vec<Vec<Run>> {
    let mut lines = Vec::new();
    let mut line_start = 0;
    for raw in text.split_inclusive('\n') {
        lines.push(line_to_runs(raw, line_start, &bucket_at));
        line_start += raw.len();
    }
    lines
}

fn line_to_runs(raw: &str, line_start: usize, bucket_at: &impl Fn(usize) -> Bucket) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    let mut column = 0;
    for (index, ch) in raw.char_indices() {
        if column >= MAX_COLS {
            break;
        }
        if ch.is_whitespace() {
            column += if ch == '\t' { TAB_COLS } else { 1 };
            continue;
        }
        let bucket = bucket_at(line_start + index);
        let (start, end) = (column as u16, (column + 1) as u16);
        match runs.last_mut() {
            Some(last) if last.bucket == bucket && last.end == start => last.end = end,
            _ => runs.push(Run { start, end, bucket }),
        }
        column += 1;
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(start: u16, end: u16, bucket: Bucket) -> Run {
        Run { start, end, bucket }
    }

    #[test]
    fn jsx_tags_and_attributes_keep_their_specific_colours() {
        crate::editor::languages::register();
        let bytes = highlight_bytes("jsx", r#"<div title="hello" />"#).unwrap();
        assert_eq!(bytes[1], Bucket::Tag);
        assert_eq!(bytes[5], Bucket::Attribute);
    }

    #[test]
    fn capture_names_map_by_longest_prefix() {
        for (name, bucket) in [
            ("keyword", Bucket::Keyword),
            ("keyword.control", Bucket::Keyword),
            ("preproc", Bucket::Keyword),
            ("string.special", Bucket::String),
            ("comment.doc", Bucket::Comment),
            ("function.method", Bucket::Function),
            ("constructor", Bucket::Function),
            ("type.builtin", Bucket::Type),
            ("number", Bucket::Number),
            ("boolean", Bucket::Constant),
            ("variable.parameter", Bucket::Variable),
            ("operator", Bucket::Operator),
            ("punctuation.bracket", Bucket::Punctuation),
            ("property", Bucket::Property),
            ("tag", Bucket::Tag),
            ("label", Bucket::Attribute),
            ("unknown.thing", Bucket::Plain),
        ] {
            assert_eq!(bucket_for_capture(name), bucket, "{name}");
        }
    }

    #[test]
    fn narrower_capture_overrides_wider() {
        let bytes = resolve(10, &[(0..10, Bucket::String), (2..4, Bucket::Keyword)]);
        assert_eq!(bytes.len(), 10);
        assert_eq!(bytes[1], Bucket::String);
        assert_eq!(bytes[2], Bucket::Keyword);
        assert_eq!(bytes[3], Bucket::Keyword);
        assert_eq!(bytes[4], Bucket::String);
        assert_eq!(resolve(3, &[])[0], Bucket::Plain);
    }

    #[test]
    fn plain_runs_skip_whitespace() {
        assert_eq!(
            plain_runs("  ab  cd\n"),
            vec![vec![run(2, 4, Bucket::Plain), run(6, 8, Bucket::Plain)]]
        );
    }

    #[test]
    fn long_lines_are_clipped() {
        let text = "x".repeat(200);
        assert_eq!(plain_runs(&text), vec![vec![run(0, 120, Bucket::Plain)]]);
    }

    #[test]
    fn tabs_expand_to_four_columns() {
        assert_eq!(plain_runs("\tx"), vec![vec![run(4, 5, Bucket::Plain)]]);
    }

    #[test]
    fn multibyte_text_counts_chars() {
        assert_eq!(
            plain_runs("é é\n"),
            vec![vec![run(0, 1, Bucket::Plain), run(2, 3, Bucket::Plain)]]
        );
    }

    #[test]
    fn line_count_matches_lines_semantics() {
        assert_eq!(plain_runs("a\n").len(), 1);
        assert_eq!(plain_runs("").len(), 0);
        assert_eq!(plain_runs("a\n\nb").len(), 3);
        assert!(plain_runs("a\n\nb")[1].is_empty());
    }

    #[test]
    fn rust_keywords_and_functions_are_coloured() {
        let lines = line_runs("rust", "fn main() {}\n");
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].contains(&run(0, 2, Bucket::Keyword)),
            "{:?}",
            lines[0]
        );
        assert!(
            lines[0].contains(&run(3, 7, Bucket::Function)),
            "{:?}",
            lines[0]
        );
    }

    #[test]
    fn unknown_language_falls_back_to_plain() {
        assert_eq!(line_runs("no-such-language", "a b\n"), plain_runs("a b\n"));
    }

    #[test]
    fn bucket_color_uses_theme_and_foreground() {
        let theme = ms_theme::bundled_themes().remove(0);
        let fg = theme.ui.foreground;
        assert_eq!(
            bucket_color(&theme.syntax, fg, Bucket::Keyword),
            theme.syntax.keyword
        );
        assert_eq!(
            bucket_color(&theme.syntax, fg, Bucket::Comment),
            theme.syntax.comment
        );
        assert_eq!(bucket_color(&theme.syntax, fg, Bucket::Plain), fg);
    }
}
