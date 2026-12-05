//! Pure workspace logic: pane navigation, tab cycling, font zoom and the
//! quit decision.

use std::path::{Path, PathBuf};

/// cwd for a new terminal: the directory it inherits (the focused terminal's
/// last OSC 7 one), else the workspace root.
pub fn new_terminal_cwd(inherited: Option<&Path>, root: &Path) -> PathBuf {
    inherited.unwrap_or(root).to_path_buf()
}

/// A direction for moving pane focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

/// Where a pane was last painted, in window coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// The nearest pane whose rect lies in `dir` from `panes[from]` and overlaps
/// it on the other axis. `None` at an edge or for an out-of-range `from`.
pub fn neighbour(panes: &[PaneRect], from: usize, dir: Dir) -> Option<usize> {
    let me = panes.get(from)?;
    let overlap = |a0: f32, a1: f32, b0: f32, b1: f32| (a1.min(b1) - a0.max(b0)).max(0.0);
    // Rects of neighbouring panes share an edge, so allow a pixel of slack.
    const SLACK: f32 = 1.0;
    panes
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != from)
        .filter_map(|(i, p)| {
            // `gap` is the distance along the movement axis, `shared` the
            // overlap on the other axis.
            let (gap, shared) = match dir {
                Dir::Right => (
                    p.x - (me.x + me.w),
                    overlap(me.y, me.y + me.h, p.y, p.y + p.h),
                ),
                Dir::Left => (
                    me.x - (p.x + p.w),
                    overlap(me.y, me.y + me.h, p.y, p.y + p.h),
                ),
                Dir::Down => (
                    p.y - (me.y + me.h),
                    overlap(me.x, me.x + me.w, p.x, p.x + p.w),
                ),
                Dir::Up => (
                    me.y - (p.y + p.h),
                    overlap(me.x, me.x + me.w, p.x, p.x + p.w),
                ),
            };
            (gap >= -SLACK && shared > 0.0).then_some((i, gap.max(0.0), shared))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1).then(b.2.total_cmp(&a.2)))
        .map(|(i, ..)| i)
}

/// The tab index after `current` (or before it when `!forward`), wrapping.
pub fn next_index(len: usize, current: usize, forward: bool) -> usize {
    if len == 0 {
        return 0;
    }
    if forward {
        (current + 1) % len
    } else {
        (current + len - 1) % len
    }
}

/// Smallest and largest terminal font size, in points.
pub const MIN_FONT_SIZE: f32 = 6.0;
pub const MAX_FONT_SIZE: f32 = 72.0;

/// `size + delta`, clamped to `MIN_FONT_SIZE..=MAX_FONT_SIZE`.
pub fn zoomed(size: f32, delta: f32) -> f32 {
    (size + delta).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)
}

/// What a quit request does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuitDecision {
    /// Nothing unsaved: quit now.
    Quit,
    /// Unsaved buffers: ask first.
    Prompt,
    /// A quit is already in progress (dialog open or saving): do nothing.
    Ignore,
}

/// Decide a quit request given the number of dirty buffers and whether a
/// previous request is still being handled.
pub fn quit_decision(dirty: usize, busy: bool) -> QuitDecision {
    match (busy, dirty) {
        (true, _) => QuitDecision::Ignore,
        (false, 0) => QuitDecision::Quit,
        (false, _) => QuitDecision::Prompt,
    }
}

/// The kinds of tab the workspace holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabKind {
    Terminal,
    Editor,
    Search,
    Diff,
    Usage,
}

/// Whether the app should quit after a tab closed, given the kinds that are
/// left. A search or diff tab alone is not a reason to keep the app open.
pub fn should_quit_when_closed(remaining: &[TabKind]) -> bool {
    !remaining
        .iter()
        .any(|k| matches!(k, TabKind::Terminal | TabKind::Editor))
}

/// Indices of the diff tabs whose repository top belongs to another tree than
/// `new_root`: neither containing it, equal to it, nor inside it.
pub fn stale_diff_tabs(repo_tops: &[PathBuf], new_root: &Path) -> Vec<usize> {
    repo_tops
        .iter()
        .enumerate()
        .filter(|(_, top)| !new_root.starts_with(top) && !top.starts_with(new_root))
        .map(|(i, _)| i)
        .collect()
}

/// Which panel the left sidebar shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarKind {
    Explorer,
    Git,
}

/// The sidebar after `pressed` was toggled while `shown` was showing: pressing
/// the shown kind hides it, anything else shows `pressed`.
pub fn sidebar_toggle(shown: Option<SidebarKind>, pressed: SidebarKind) -> Option<SidebarKind> {
    if shown == Some(pressed) {
        None
    } else {
        Some(pressed)
    }
}

/// Where `path` lives after `from` was renamed to `to`: `Some` when `path` is
/// `from` or inside it, `None` for anything else (`srcx` is not inside `src`).
pub fn retarget_path(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(from).ok()?;
    Some(if rest.as_os_str().is_empty() {
        to.to_path_buf()
    } else {
        to.join(rest)
    })
}

/// How many unsaved names the quit dialog lists before summarising.
const LISTED_UNSAVED: usize = 8;

/// The lines naming the unsaved files in the quit dialog.
pub fn unsaved_lines(names: &[String]) -> Vec<String> {
    let mut lines: Vec<String> = names.iter().take(LISTED_UNSAVED).cloned().collect();
    if names.len() > LISTED_UNSAVED {
        lines.push(format!("…and {} more", names.len() - LISTED_UNSAVED));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn new_terminal_uses_inherited_cwd_else_root() {
        let root = Path::new("/work/root");
        assert_eq!(
            new_terminal_cwd(Some(Path::new("/work/other")), root),
            PathBuf::from("/work/other")
        );
        assert_eq!(new_terminal_cwd(None, root), PathBuf::from("/work/root"));
    }

    const L: PaneRect = PaneRect {
        x: 0.0,
        y: 0.0,
        w: 100.0,
        h: 100.0,
    };
    const R: PaneRect = PaneRect {
        x: 100.0,
        y: 0.0,
        w: 100.0,
        h: 100.0,
    };
    const RB: PaneRect = PaneRect {
        x: 100.0,
        y: 100.0,
        w: 100.0,
        h: 100.0,
    };

    #[test]
    fn right_neighbour() {
        assert_eq!(neighbour(&[L, R], 0, Dir::Right), Some(1));
    }

    #[test]
    fn left_neighbour() {
        assert_eq!(neighbour(&[L, R], 1, Dir::Left), Some(0));
    }

    #[test]
    fn no_neighbour_at_edge() {
        assert_eq!(neighbour(&[L, R], 1, Dir::Right), None);
        assert_eq!(neighbour(&[L, R], 0, Dir::Left), None);
    }

    #[test]
    fn down_neighbour_requires_overlap() {
        assert_eq!(neighbour(&[L, R, RB], 1, Dir::Down), Some(2));
        assert_eq!(neighbour(&[L, R, RB], 0, Dir::Down), None);
        assert_eq!(neighbour(&[L, R, RB], 2, Dir::Up), Some(1));
    }

    #[test]
    fn nearest_of_several_wins() {
        let far = PaneRect {
            x: 300.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
        };
        assert_eq!(neighbour(&[L, far, R], 0, Dir::Right), Some(2));
    }

    #[test]
    fn larger_overlap_breaks_a_distance_tie() {
        let from = PaneRect {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
        };
        let top = PaneRect {
            x: 100.0,
            y: 0.0,
            w: 100.0,
            h: 20.0,
        };
        let bottom = PaneRect {
            x: 100.0,
            y: 20.0,
            w: 100.0,
            h: 80.0,
        };
        assert_eq!(neighbour(&[from, top, bottom], 0, Dir::Right), Some(2));
    }

    #[test]
    fn out_of_range_from_is_none() {
        assert_eq!(neighbour(&[L], 5, Dir::Right), None);
        assert_eq!(neighbour(&[], 0, Dir::Right), None);
    }

    #[test]
    fn next_index_wraps() {
        assert_eq!(next_index(3, 2, true), 0);
        assert_eq!(next_index(3, 0, false), 2);
        assert_eq!(next_index(3, 1, true), 2);
        assert_eq!(next_index(3, 1, false), 0);
    }

    #[test]
    fn next_index_single() {
        assert_eq!(next_index(1, 0, true), 0);
        assert_eq!(next_index(1, 0, false), 0);
    }

    #[test]
    fn next_index_empty_is_zero() {
        assert_eq!(next_index(0, 0, true), 0);
    }

    #[test]
    fn zoom_steps_and_clamps() {
        assert_eq!(zoomed(14.0, 1.0), 15.0);
        assert_eq!(zoomed(14.0, -1.0), 13.0);
        assert_eq!(zoomed(72.0, 1.0), 72.0);
        assert_eq!(zoomed(6.0, -1.0), 6.0);
        assert_eq!(zoomed(100.0, 0.0), 72.0);
        assert_eq!(zoomed(1.0, 0.0), 6.0);
    }

    #[test]
    fn quit_with_nothing_unsaved_quits() {
        assert_eq!(quit_decision(0, false), QuitDecision::Quit);
    }

    #[test]
    fn quit_with_unsaved_prompts() {
        assert_eq!(quit_decision(1, false), QuitDecision::Prompt);
        assert_eq!(quit_decision(7, false), QuitDecision::Prompt);
    }

    #[test]
    fn quit_while_busy_is_ignored() {
        assert_eq!(quit_decision(0, true), QuitDecision::Ignore);
        assert_eq!(quit_decision(3, true), QuitDecision::Ignore);
    }

    #[test]
    fn quits_when_nothing_is_left() {
        assert!(should_quit_when_closed(&[]));
    }

    #[test]
    fn diff_tabs_do_not_keep_app_alive() {
        assert!(should_quit_when_closed(&[TabKind::Diff]));
        assert!(!should_quit_when_closed(&[TabKind::Diff, TabKind::Editor]));
    }

    #[test]
    fn usage_tabs_do_not_keep_app_alive() {
        assert!(should_quit_when_closed(&[TabKind::Usage]));
        assert!(!should_quit_when_closed(&[
            TabKind::Usage,
            TabKind::Terminal
        ]));
    }

    #[test]
    fn a_lone_search_tab_does_not_keep_the_app_open() {
        assert!(should_quit_when_closed(&[TabKind::Search]));
        assert!(should_quit_when_closed(&[TabKind::Search, TabKind::Search]));
    }

    #[test]
    fn a_terminal_or_editor_keeps_the_app_open() {
        assert!(!should_quit_when_closed(&[TabKind::Terminal]));
        assert!(!should_quit_when_closed(&[
            TabKind::Search,
            TabKind::Editor
        ]));
    }

    #[test]
    fn unsaved_lines_list_every_name_when_few() {
        let names = vec!["a.rs".to_string(), "b.rs".to_string()];
        assert_eq!(unsaved_lines(&names), vec!["a.rs", "b.rs"]);
    }

    #[test]
    fn unsaved_lines_summarise_the_rest() {
        let names: Vec<String> = (0..11).map(|i| format!("f{i}")).collect();
        let lines = unsaved_lines(&names);
        assert_eq!(lines.len(), 9);
        assert_eq!(lines[7], "f7");
        assert_eq!(lines[8], "…and 3 more");
    }

    #[test]
    fn toggle_from_hidden_shows_pressed_kind() {
        assert_eq!(
            sidebar_toggle(None, SidebarKind::Explorer),
            Some(SidebarKind::Explorer)
        );
    }

    #[test]
    fn toggle_shown_kind_hides() {
        assert_eq!(
            sidebar_toggle(Some(SidebarKind::Git), SidebarKind::Git),
            None
        );
    }

    #[test]
    fn toggle_other_kind_switches() {
        assert_eq!(
            sidebar_toggle(Some(SidebarKind::Explorer), SidebarKind::Git),
            Some(SidebarKind::Git)
        );
    }

    #[test]
    fn retarget_matches_file_and_descendants_only() {
        let (from, to) = (Path::new("/p/src"), Path::new("/p/lib"));
        assert_eq!(
            retarget_path(Path::new("/p/src/a.rs"), from, to),
            Some(PathBuf::from("/p/lib/a.rs"))
        );
        assert_eq!(
            retarget_path(Path::new("/p/src"), from, to),
            Some(PathBuf::from("/p/lib"))
        );
        assert_eq!(retarget_path(Path::new("/p/srcx/a.rs"), from, to), None);
    }

    #[test]
    fn stale_diff_tabs_cases() {
        let tops = [PathBuf::from("/w/a"), PathBuf::from("/w/b")];
        // Same root as a repo: nothing is stale for it, the sibling is.
        assert_eq!(stale_diff_tabs(&tops, Path::new("/w/a")), vec![1]);
        // New root inside a repo.
        assert_eq!(
            stale_diff_tabs(&[PathBuf::from("/w/a")], Path::new("/w/a/src")),
            Vec::<usize>::new()
        );
        // Repo inside the new root.
        assert_eq!(stale_diff_tabs(&tops, Path::new("/w")), Vec::<usize>::new());
        // A sibling repo is stale; a name prefix is not an ancestor.
        assert_eq!(stale_diff_tabs(&tops, Path::new("/x")), vec![0, 1]);
        assert_eq!(
            stale_diff_tabs(&[PathBuf::from("/w/ab")], Path::new("/w/a")),
            vec![0]
        );
    }
}
