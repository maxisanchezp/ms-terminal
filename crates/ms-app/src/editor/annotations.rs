use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::base::input::{
    Diagnostic, DiagnosticSeverity, EditorState, GutterDecoration, GutterDecorationCollection,
};
use gpui_kit::component::RopeExt as _;
use gpui_kit::component::highlighter::LanguageRegistry;
use gpui_kit::{App, Context, Entity, Task, WeakEntity};
use ms_git::{Change, Git, Repo};
use similar::TextDiff;

use super::minimap::{Minimap, MinimapData, build};

#[derive(Default)]
pub(super) struct Annotations {
    gutter: GutterDecorationCollection,
    task: Option<Task<()>>,
}

impl Annotations {
    pub(super) fn new(state: &Entity<EditorState>, cx: &mut App) -> Self {
        Self {
            gutter: state.update(cx, |state, cx| {
                state.create_gutter_decorations_collection(Vec::new(), cx)
            }),
            task: None,
        }
    }

    pub(super) fn refresh<T: 'static>(
        &mut self,
        state: &Entity<EditorState>,
        path: PathBuf,
        minimap: Option<WeakEntity<Minimap>>,
        cx: &mut Context<T>,
    ) {
        let state = state.downgrade();
        let gutter = self.gutter.clone();
        self.task = Some(cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let Ok(text) = state.read_with(cx, |state, _| state.text().clone()) else {
                return;
            };
            let snapshot = text.clone();
            let (marks, errors, minimap_data) = cx
                .background_executor()
                .spawn(async move {
                    if text.len() as u64 > ms_files::MAX_EDIT_BYTES {
                        return (Vec::new(), Vec::new(), MinimapData::default());
                    }
                    let text = text.to_string();
                    let language = ms_files::language_for(&path, text.lines().next());
                    let marks = git_marks(&path, &text);
                    let errors = syntax_errors(language, &text);
                    let minimap_data = build(language, &text, &marks, &errors);
                    (marks, errors, minimap_data)
                })
                .await;
            cx.update(|cx| {
                if !state
                    .read_with(cx, |state, _| state.text() == &snapshot)
                    .unwrap_or(false)
                {
                    return;
                }
                if let Some(minimap) = &minimap {
                    let _ = minimap.update(cx, |minimap, cx| minimap.set_data(minimap_data, cx));
                }
                gutter.set(
                    marks
                        .into_iter()
                        .map(|(range, change)| {
                            GutterDecoration::new(range)
                                .with_color(crate::git::change_color(change, cx))
                        })
                        .collect(),
                    cx,
                );
                let _ = state.update(cx, |state, cx| {
                    let text = state.text().clone();
                    if let Some(diagnostics) = state.diagnostics_mut() {
                        diagnostics.reset(&text);
                        diagnostics.extend(errors.into_iter().map(|(range, message)| Diagnostic {
                            range: text.offset_to_position(range.start)
                                ..text.offset_to_position(range.end),
                            severity: DiagnosticSeverity::Error,
                            source: Some("Tree-sitter".into()),
                            message: message.into(),
                            ..Diagnostic::default()
                        }));
                        cx.notify();
                    }
                });
            });
        }));
    }
}

fn git_marks(path: &Path, text: &str) -> Vec<(Range<usize>, Change)> {
    let base = Repo::discover(Git::system(), path.parent().unwrap_or(path))
        .ok()
        .flatten()
        .and_then(|repo| repo.editor_base(path))
        .and_then(|bytes| match ms_files::classify(&bytes) {
            ms_files::Loaded::Text { text, .. } => Some(text),
            _ => None,
        });
    base.map_or_else(Vec::new, |base| line_marks(&base, text))
}

fn line_marks(base: &str, text: &str) -> Vec<(Range<usize>, Change)> {
    let old_lines: Vec<_> = base.split_inclusive('\n').collect();
    let new_lines: Vec<_> = text.split_inclusive('\n').collect();
    let mut offsets = vec![0];
    for line in &new_lines {
        offsets.push(offsets.last().unwrap() + line.len());
    }
    let diff = TextDiff::configure()
        .timeout(Duration::from_millis(75))
        .diff_slices(&old_lines, &new_lines);
    let mut marks = Vec::new();
    for op in diff.ops() {
        let (tag, old, new) = op.as_tag_tuple();
        use similar::DiffTag::*;
        match tag {
            Equal => {}
            Insert => marks.push((offsets[new.start]..offsets[new.end], Change::Added)),
            Delete => marks.push((offsets[new.start]..offsets[new.start], Change::Deleted)),
            Replace => {
                let end = new.start + old.len().min(new.len());
                marks.push((offsets[new.start]..offsets[end], Change::Modified));
                if end < new.end {
                    marks.push((offsets[end]..offsets[new.end], Change::Added));
                } else if old.len() > new.len() {
                    marks.push((offsets[end]..offsets[end], Change::Deleted));
                }
            }
        }
    }
    marks
}

fn syntax_errors(language: &str, text: &str) -> Vec<(Range<usize>, String)> {
    let Some(grammar) = LanguageRegistry::singleton()
        .language(language)
        .and_then(|config| config.language)
    else {
        return Vec::new();
    };
    let mut parser = tree_sitter::Parser::new();
    if parser.set_language(&grammar).is_err() {
        return Vec::new();
    }
    let Some(tree) = parser.parse(text, None) else {
        return Vec::new();
    };
    let mut errors = Vec::new();
    let mut pending = vec![tree.root_node()];
    while let Some(node) = pending.pop() {
        if node.is_error() || node.is_missing() {
            let mut range = node.byte_range();
            if range.is_empty() {
                if let Some(ch) = text[range.end..].chars().next() {
                    range.end += ch.len_utf8();
                } else if let Some(ch) = text[..range.start].chars().next_back() {
                    range.start -= ch.len_utf8();
                }
            }
            let message = if node.is_missing() {
                format!("Expected {}", node.kind())
            } else {
                "Syntax error".into()
            };
            errors.push((range, message));
            if errors.len() == 100 {
                break;
            }
        } else if node.has_error() {
            let mut cursor = node.walk();
            let start = pending.len();
            pending.extend(node.children(&mut cursor).filter(|child| child.has_error()));
            pending[start..].reverse();
        }
    }
    errors.sort_by_key(|(range, _)| range.start);
    errors
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_live_line_changes_and_deletion_boundaries() {
        assert_eq!(line_marks("é\n", "é\n"), vec![]);
        assert_eq!(
            line_marks("a\nkeep\ngone\nlast\n", "é\nextra\nkeep\nlast\n"),
            vec![
                (0..3, Change::Modified),
                (3..9, Change::Added),
                (14..14, Change::Deleted),
            ]
        );
        assert_eq!(line_marks("gone\n", ""), vec![(0..0, Change::Deleted)]);
        assert_eq!(line_marks("", "a\rb\n"), vec![(0..4, Change::Added)]);
    }

    #[test]
    fn reports_syntax_errors_for_supported_languages() {
        crate::editor::languages::register();
        assert!(syntax_errors("jsx", "const A = () => <Button />;").is_empty());
        assert!(!syntax_errors("jsx", "const A = () => <Button;").is_empty());
        assert!(syntax_errors("rust", "fn main() {}").is_empty());
        assert!(!syntax_errors("rust", "fn main( {").is_empty());
        assert!(syntax_errors("text", "fn main( {").is_empty());
    }
}
