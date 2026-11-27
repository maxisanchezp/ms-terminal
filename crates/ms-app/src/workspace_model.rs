//! Pure workspace logic: pane navigation, tab cycling and font zoom.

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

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
}
