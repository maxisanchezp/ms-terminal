use std::ops::Range;

use super::lines::LineEdit;

fn delimiters(language: &str, block: &str) -> (&'static str, &'static str) {
    match language {
        "jsx" | "tsx"
            if block.trim_start().starts_with('<') || block.trim_start().starts_with("{/*") =>
        {
            ("{/*", "*/}")
        }
        "html" | "xml" | "dtd" | "markdown" | "svelte" | "vue" | "astro" => ("<!--", "-->"),
        "css" => ("/*", "*/"),
        "erb" | "ejs" => ("<%#", "%>"),
        "ocaml" => ("(*", "*)"),
        "sql" | "lua" | "haskell" => ("--", ""),
        "latex" | "erlang" => ("%", ""),
        "clojure" | "asm" | "ini" => (";", ""),
        "fortran" => ("!", ""),
        "bash" | "python" | "ruby" | "perl" | "r" | "julia" | "elixir" | "fish" | "powershell"
        | "yaml" | "toml" | "graphql" | "dockerfile" | "make" | "cmake" | "nginx" | "nix"
        | "properties" | "gitignore" | "hcl" | "text" => ("#", ""),
        _ => ("//", ""),
    }
}

/// One replacement keeps the entire operation in a single undo step. Map
/// both selection endpoints through the edits in the original byte space.
pub(super) fn toggle(
    language: &str,
    block: &str,
    start: usize,
    selection: Range<usize>,
) -> Option<LineEdit> {
    let (open, close) = delimiters(language, block);
    let blank = block.trim().is_empty();
    let remove = !blank
        && block
            .split('\n')
            .filter(|line| !line.trim().is_empty())
            .all(|line| {
                line.trim()
                    .strip_prefix(open)
                    .is_some_and(|rest| rest.ends_with(close))
            });

    let mut text = String::new();
    let mut mapped = selection.clone();
    let mut offset = start;
    for line in block.split('\n') {
        if offset != start {
            text.push('\n');
        }
        let body = line.trim_start();
        let indent = line.len() - body.len();
        let edit = blank || !body.is_empty();
        let new_line = start + text.len();
        text.push_str(&line[..indent]);
        let (content, removed) = if remove && edit {
            let rest = body.strip_prefix(open)?;
            let rest = rest.strip_prefix(' ').unwrap_or(rest);
            let content = if close.is_empty() {
                rest
            } else {
                let inner = rest.trim_end().strip_suffix(close)?;
                inner.strip_suffix(' ').unwrap_or(inner)
            };
            (content, body.len() - rest.len())
        } else {
            if edit {
                text.push_str(open);
                text.push(' ');
            }
            (body, 0)
        };

        let new_content = start + text.len();
        let map = |pos: usize| {
            if !(offset..=offset + line.len()).contains(&pos) {
                return None;
            }
            let col = pos - offset;
            Some(if col < indent {
                new_line + col
            } else {
                new_content + col.saturating_sub(indent + removed).min(content.len())
            })
        };
        if let Some(pos) = map(selection.start) {
            mapped.start = pos;
        }
        if let Some(pos) = map(selection.end) {
            mapped.end = pos;
        }

        text.push_str(content);
        if edit && !close.is_empty() {
            if remove {
                text.push_str(&body[body.trim_end().len()..]);
            } else {
                text.push(' ');
                text.push_str(close);
            }
        }
        offset += line.len() + 1;
    }
    if selection.end > start + block.len() {
        mapped.end = selection.end - block.len() + text.len();
    }
    Some(LineEdit {
        range: start..start + block.len(),
        text,
        selection: mapped,
    })
}
