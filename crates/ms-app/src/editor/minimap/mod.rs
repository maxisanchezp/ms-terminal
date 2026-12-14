//! A VS Code-style minimap beside the text editor.
//!
//! The whole file is drawn as tiny coloured blocks (1 px per column, 2 px per
//! line) with a slider over the visible part. Geometry lives in `layout`, the
//! per-line colours in `runs` and the git/error marks in `data`; this module
//! paints them and turns mouse input into editor scrolling.

mod data;
mod layout;
mod runs;

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::input::EditorState;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

pub(super) use data::{MinimapData, build};

use crate::app_state::AppState;
use crate::theme_apply::hsla;
use layout::{LINE_H, WIDTH, layout, scroll_for_click, scroll_for_drag, visible_lines};
use runs::bucket_color;

/// Width of the git change lane at the left edge.
const GIT_LANE: f32 = 3.0;
/// Space between the git lane and the first column of code.
const LANE: f32 = 4.0;
/// Width of the syntax-error mark at the right edge.
const ERROR_LANE: f32 = 2.0;
/// Block height: slightly under `LINE_H` so consecutive lines stay distinct.
const BLOCK_H: f32 = LINE_H - 0.5;

/// A drag in progress: where the pointer and the editor were when it began.
/// Movement is applied relative to these, so nothing jumps when it starts.
#[derive(Clone, Copy)]
struct Drag {
    start_pointer_y: f32,
    start_scroll_y: f32,
}

pub(super) struct Minimap {
    state: Entity<EditorState>,
    data: Rc<MinimapData>,
    /// Where the minimap was last painted, in window coordinates.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    hovered: bool,
    drag: Option<Drag>,
    _observe: Subscription,
}

impl Minimap {
    pub(super) fn new(state: &Entity<EditorState>, cx: &mut Context<Self>) -> Self {
        Self {
            state: state.clone(),
            data: Rc::new(MinimapData::default()),
            bounds: Rc::new(Cell::new(Bounds::default())),
            hovered: false,
            drag: None,
            _observe: cx.observe(state, |_, _, cx| cx.notify()),
        }
    }

    pub(super) fn set_data(&mut self, data: MinimapData, cx: &mut Context<Self>) {
        self.data = Rc::new(data);
        cx.notify();
    }

    /// Line count, viewport height, editor content height and editor scroll
    /// offset: the inputs every `layout` function takes.
    fn metrics(&self, cx: &App) -> (usize, f32, f32, f32) {
        let editor = self.state.read(cx);
        (
            self.data.runs.len(),
            f32::from(self.bounds.get().size.height),
            editor.content_height_f64() as f32,
            editor.scroll_y_f64() as f32,
        )
    }

    fn set_scroll(&self, y: f32, cx: &mut Context<Self>) {
        self.state.update(cx, |editor, cx| {
            let mut offset = editor.scroll_offset();
            offset.y = px(y);
            editor.set_scroll_offset(offset, cx);
        });
    }

    fn local_y(&self, window_y: Pixels) -> f32 {
        f32::from(window_y - self.bounds.get().origin.y)
    }

    /// Mouse down: grab the slider, or jump so the clicked line is centred.
    /// Either way the pointer then drags relative to where the editor now is.
    fn press(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let (lines, view_h, editor_h, scroll_y) = self.metrics(cx);
        let y = self.local_y(position.y);
        let current = layout(lines, view_h, editor_h, scroll_y);
        let start_scroll_y =
            if y >= current.slider_top && y <= current.slider_top + current.slider_h {
                scroll_y
            } else {
                let target = scroll_for_click(lines, view_h, editor_h, current.scroll_top, y);
                self.set_scroll(target, cx);
                target
            };
        self.drag = Some(Drag {
            start_pointer_y: y,
            start_scroll_y,
        });
        cx.notify();
    }

    fn drag_to(&mut self, window_y: Pixels, cx: &mut Context<Self>) {
        let Some(drag) = self.drag else {
            return;
        };
        let (lines, view_h, editor_h, _) = self.metrics(cx);
        let target = scroll_for_drag(
            lines,
            view_h,
            editor_h,
            drag.start_scroll_y,
            drag.start_pointer_y,
            self.local_y(window_y),
        );
        self.set_scroll(target, cx);
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            cx.notify();
        }
    }
}

fn paint_minimap(
    entity: &Entity<Minimap>,
    data: &MinimapData,
    state: &Entity<EditorState>,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let (hovered, dragging) = {
        let minimap = entity.read(cx);
        (minimap.hovered, minimap.drag.is_some())
    };
    let (editor_h, scroll_y) = {
        let editor = state.read(cx);
        (
            editor.content_height_f64() as f32,
            editor.scroll_y_f64() as f32,
        )
    };
    let view_h = f32::from(bounds.size.height);
    let lines = data.runs.len();
    let placed = layout(lines, view_h, editor_h, scroll_y);
    let (origin_x, origin_y) = (bounds.origin.x, bounds.origin.y);
    let line_y = |line: usize| origin_y + px(line as f32 * LINE_H - placed.scroll_top);

    let (syntax, foreground, danger) = {
        let theme = &cx.global::<AppState>().theme;
        (theme.syntax.clone(), theme.ui.foreground, cx.theme().danger)
    };
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        for index in visible_lines(lines, placed.scroll_top, view_h) {
            let Some(runs) = data.runs.get(index) else {
                continue;
            };
            let y = line_y(index);
            for run in runs {
                let color = hsla(bucket_color(&syntax, foreground, run.bucket));
                window.paint_quad(fill(
                    Bounds::new(
                        point(origin_x + px(LANE + f32::from(run.start)), y),
                        size(px(f32::from(run.end - run.start)), px(BLOCK_H)),
                    ),
                    color,
                ));
            }
        }
        for mark in &data.marks {
            let top = line_y(mark.first as usize);
            let height = px((mark.last - mark.first + 1) as f32 * LINE_H);
            window.paint_quad(fill(
                Bounds::new(point(origin_x, top), size(px(GIT_LANE), height)),
                crate::git::change_color(mark.change, cx),
            ));
        }
        for &line in &data.errors {
            window.paint_quad(fill(
                Bounds::new(
                    point(
                        origin_x + bounds.size.width - px(ERROR_LANE),
                        line_y(line as usize),
                    ),
                    size(px(ERROR_LANE), px(LINE_H)),
                ),
                danger,
            ));
        }
        if hovered || dragging {
            let slider = Bounds::new(
                point(origin_x, origin_y + px(placed.slider_top)),
                size(bounds.size.width, px(placed.slider_h)),
            );
            let alpha = if dragging {
                0.25
            } else if slider.contains(&window.mouse_position()) {
                0.18
            } else {
                0.10
            };
            window.paint_quad(fill(slider, hsla(foreground).opacity(alpha)));
        }
    });
}

impl Render for Minimap {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let data = self.data.clone();
        let state = self.state.clone();
        let bounds = self.bounds.clone();
        let dragging = self.drag.is_some();
        div()
            .id("minimap")
            .relative()
            .flex_none()
            .w(px(WIDTH))
            .h_full()
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.hovered = *hovered;
                cx.notify();
            }))
            // The slider brightens while the pointer is over it.
            .on_mouse_move(cx.listener(|_, _: &MouseMoveEvent, _, cx| cx.notify()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.press(event.position, cx);
                    cx.stop_propagation();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.release(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.release(cx)),
            )
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                // Same scale as the editor's own wheel handling.
                this.state.update(cx, |editor, cx| {
                    let line_height = editor.line_height().unwrap_or(px(20.));
                    let delta = event.delta.pixel_delta(line_height);
                    editor.scroll_by_y_f64(f64::from(f32::from(delta.y)), cx)
                });
                cx.stop_propagation();
            }))
            .child(
                canvas(
                    {
                        let bounds = bounds.clone();
                        move |area, _, _| bounds.set(area)
                    },
                    move |area, (), window, cx| {
                        paint_minimap(&entity, &data, &state, area, window, cx);
                        if dragging {
                            // While dragging, move and release arrive even
                            // when the pointer has left the minimap.
                            let moved = entity.clone();
                            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                                if phase != DispatchPhase::Bubble {
                                    return;
                                }
                                moved.update(cx, |this, cx| {
                                    // A release we never saw (it happened before
                                    // this listener existed) must not leave the
                                    // minimap following a button-less pointer.
                                    if event.pressed_button == Some(MouseButton::Left) {
                                        this.drag_to(event.position.y, cx);
                                    } else {
                                        this.release(cx);
                                    }
                                });
                            });
                            let released = entity.clone();
                            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                                if phase == DispatchPhase::Bubble {
                                    released.update(cx, |this, cx| this.release(cx));
                                }
                            });
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
    }
}
