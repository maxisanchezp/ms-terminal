//! Custom GPUI element that paints the terminal grid.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::*;
use ms_term_core::{GridSize, Palette, Rgb8, ScreenSnapshot, TerminalHandle};

use super::runs::{SearchColors, StyleRun, row_runs, run_end_col, run_segments};
use super::view::TerminalView;
use crate::metrics::{CellMetrics, centered_grid};

fn hsla(c: Rgb8) -> Hsla {
    rgb((u32::from(c.r) << 16) | (u32::from(c.g) << 8) | u32::from(c.b)).into()
}

/// Everything the element needs; built by the view on each render.
pub struct TerminalElement {
    pub handle: Arc<TerminalHandle>,
    pub palette: Palette,
    pub selection: Rgb8,
    /// Colours of the current scrollback-search match.
    pub search: SearchColors,
    pub family: SharedString,
    pub font_size: Pixels,
    pub cell: CellMetrics,
    pub focused: bool,
    /// Last size sent to the PTY; shared with the view so resizes dedupe.
    pub last_size: Rc<Cell<Option<GridSize>>>,
    /// Registers the IME input handler while this handle is focused.
    pub focus: FocusHandle,
    pub view: Entity<TerminalView>,
    /// Composition text to draw underlined at the cursor.
    pub preedit: Option<SharedString>,
    /// Receives the painted cursor `(row, col)` for IME popup placement.
    pub cursor_cell: Rc<Cell<(u16, u16)>>,
    /// Receives the painted grid bounds (mouse mapping, pane navigation).
    pub painted_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub copied_revision: Option<u64>,
}

pub struct Prepaint {
    grid_bounds: Bounds<Pixels>,
    hitbox: Hitbox,
    snapshot: ScreenSnapshot,
    rows: Vec<Vec<StyleRun>>,
    ascent: Pixels,
    descent: Pixels,
    copy_output: Option<AnyElement>,
    copy_hover: Option<(Bounds<Pixels>, bool)>,
}

impl TerminalElement {
    fn font_for(&self, bold: bool, italic: bool) -> Font {
        Font {
            weight: if bold {
                FontWeight::BOLD
            } else {
                FontWeight::NORMAL
            },
            style: if italic {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            },
            ..font(self.family.clone())
        }
    }

    /// Shape and paint `text` with its first cell at `origin`.
    #[allow(clippy::too_many_arguments)]
    fn paint_text(
        &self,
        text: &str,
        origin: Point<Pixels>,
        color: Hsla,
        bold: bool,
        italic: bool,
        force_width: Option<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let run = TextRun {
            len: text.len(),
            font: self.font_for(bold, italic),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window.text_system().shape_line(
            text.to_string().into(),
            self.font_size,
            &[run],
            force_width,
        );
        let _ = line.paint(origin, self.cell.height, TextAlign::Left, None, window, cx);
    }
}

impl TerminalElement {
    /// Forward mouse events to the view. Press and wheel need the pointer over
    /// this terminal; move and release are delivered while a drag is active
    /// even when the pointer has left it.
    fn register_mouse(&self, hitbox: &Hitbox, bounds: Bounds<Pixels>, window: &mut Window) {
        let view = self.view.clone();
        let hb = hitbox.clone();
        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && hb.is_hovered(window) {
                view.update(cx, |v, cx| v.mouse_down(e, bounds, window, cx));
            }
        });
        let view = self.view.clone();
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble {
                view.update(cx, |v, cx| v.mouse_move(e, bounds, cx));
            }
        });
        let view = self.view.clone();
        window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble {
                view.update(cx, |v, cx| v.mouse_up(e, bounds, cx));
            }
        });
        let view = self.view.clone();
        let hb = hitbox.clone();
        window.on_mouse_event(move |e: &ScrollEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && hb.should_handle_scroll(window) {
                view.update(cx, |v, cx| v.wheel(e, bounds, cx));
            }
        });
    }
}

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let (grid_bounds, cols, rows) = centered_grid(bounds, &self.cell);
        let grid_size = GridSize::new(
            cols,
            rows,
            f32::from(self.cell.width).round() as u16,
            f32::from(self.cell.height).round() as u16,
        );
        if self.last_size.get() != Some(grid_size) {
            self.last_size.set(Some(grid_size));
            self.handle.resize(grid_size);
        }
        // Lock only for the snapshot copy.
        let (snapshot, output_anchor, revision) = self.handle.with_core(|core| {
            (
                core.snapshot(&self.palette),
                core.last_command_output_rows(),
                core.last_command_output_revision(),
            )
        });
        let rows = snapshot
            .cells
            .iter()
            .map(|row| row_runs(row, self.selection, self.search))
            .collect();
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let mut copy_hover = None;
        let copy_output = output_anchor.and_then(|(command, output_end)| {
            let side = self.cell.height;
            let right_edge = bounds.right() - side;
            let text_end = grid_bounds.origin.x + self.cell.width * f32::from(command.col);
            if text_end + px(4.) > right_edge {
                return None;
            }
            let origin = point(
                right_edge,
                grid_bounds.origin.y + self.cell.height * f32::from(command.row),
            );

            let hover_bounds = Bounds::new(
                point(bounds.left(), origin.y),
                size(
                    bounds.size.width,
                    self.cell.height * f32::from(output_end - command.row + 1),
                ),
            );
            let hovered = hover_bounds.contains(&window.mouse_position());
            copy_hover = Some((hover_bounds, hovered));
            let copied = self.copied_revision == Some(revision);
            if !hovered && !copied {
                return None;
            }
            let view = self.view.downgrade();
            let mut button = div()
                .occlude()
                .child(
                    Button::new("terminal-copy-command-output")
                        .ghost()
                        .size(side)
                        .icon(if copied {
                            IconName::Check
                        } else {
                            IconName::Copy
                        })
                        .tab_stop(false)
                        .accessibility_label("Copy Output")
                        .tooltip("Copy Output")
                        .on_click(move |_, window, cx| {
                            let _ =
                                view.update(cx, |this, cx| this.copy_command_output(window, cx));
                        }),
                )
                .into_any_element();
            button.prepaint_as_root(origin, size(side.into(), side.into()), window, cx);
            Some(button)
        });
        let ts = window.text_system();
        let id = ts.resolve_font(&font(self.family.clone()));
        Prepaint {
            grid_bounds,
            hitbox,
            snapshot,
            rows,
            ascent: ts.ascent(id, self.font_size),
            descent: ts.descent(id, self.font_size),
            copy_output,
            copy_hover,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let bounds = prepaint.grid_bounds;
        window.handle_input(
            &self.focus,
            ElementInputHandler::new(bounds, self.view.clone()),
            cx,
        );
        if self.painted_bounds.replace(bounds) != bounds {
            let view = self.view.downgrade();
            cx.defer(move |cx| {
                let _ = view.update(cx, |view, cx| view.update_autoscroll(cx));
            });
        }
        self.register_mouse(&prepaint.hitbox, bounds, window);
        if let Some((hover_bounds, hovered)) = prepaint.copy_hover {
            let view = self.view.downgrade();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture
                    && hover_bounds.contains(&event.position) != hovered
                {
                    let _ = view.update(cx, |_, cx| cx.notify());
                }
            });
        }
        let (cw, ch) = (self.cell.width, self.cell.height);
        let default_bg = self.palette.background;
        let baseline = (ch - prepaint.ascent - prepaint.descent) / 2. + prepaint.ascent;
        let cell_origin = |row: usize, col: u16| {
            point(
                bounds.origin.x + cw * f32::from(col),
                bounds.origin.y + ch * row as f32,
            )
        };

        for (r, runs) in prepaint.rows.iter().enumerate() {
            // Backgrounds first so text of neighbouring runs is never covered.
            for run in runs.iter().filter(|run| run.bg != default_bg) {
                let width = cw * f32::from(run_end_col(run) - run.col);
                window.paint_quad(fill(
                    Bounds::new(cell_origin(r, run.col), size(width, ch)),
                    hsla(run.bg),
                ));
            }
            for run in runs {
                for (col, text) in run_segments(run) {
                    if text.trim().is_empty() {
                        continue;
                    }
                    // A wide char is shaped alone; narrow text is pinned to the grid.
                    let is_wide = text.chars().next().is_some_and(|c| {
                        text.chars().count() == 1
                            && unicode_width::UnicodeWidthChar::width(c) == Some(2)
                    });
                    self.paint_text(
                        &text,
                        cell_origin(r, col),
                        hsla(run.fg),
                        run.bold,
                        run.italic,
                        (!is_wide).then_some(cw),
                        window,
                        cx,
                    );
                }
                if run.underline {
                    let origin = cell_origin(r, run.col);
                    let width = cw * f32::from(run_end_col(run) - run.col);
                    window.paint_quad(fill(
                        Bounds::new(
                            point(origin.x, origin.y + baseline + px(1.)),
                            size(width, px(1.)),
                        ),
                        hsla(run.fg),
                    ));
                }
            }
        }

        let cursor = &prepaint.snapshot.cursor;
        self.cursor_cell.set((cursor.row, cursor.col));
        if cursor.visible
            && prepaint
                .snapshot
                .cells
                .get(usize::from(cursor.row))
                .is_some()
        {
            let (row, col) = (usize::from(cursor.row), cursor.col);
            let cell = prepaint.snapshot.cells[row].get(usize::from(col));
            let span = if cell.is_some_and(|c| c.wide) { 2. } else { 1. };
            let rect = Bounds::new(cell_origin(row, col), size(cw * span, ch));
            let color = hsla(self.palette.cursor);
            if self.focused {
                window.paint_quad(fill(rect, color));
                if let Some(cell) = cell
                    && !cell.ch.is_whitespace()
                    && cell.ch != '\0'
                {
                    self.paint_text(
                        &cell.ch.to_string(),
                        rect.origin,
                        hsla(self.palette.background),
                        cell.bold,
                        cell.italic,
                        None,
                        window,
                        cx,
                    );
                }
            } else {
                window.paint_quad(outline(rect, color, BorderStyle::default()));
            }
        }

        if let Some(text) = self.preedit.as_ref().filter(|_| self.focused) {
            let origin = cell_origin(usize::from(cursor.row), cursor.col);
            let cells = unicode_width::UnicodeWidthStr::width(text.as_ref()).max(1);
            let width = cw * cells as f32;
            window.paint_quad(fill(Bounds::new(origin, size(width, ch)), hsla(default_bg)));
            let fg = hsla(self.palette.foreground);
            self.paint_text(text, origin, fg, false, false, None, window, cx);
            window.paint_quad(fill(
                Bounds::new(
                    point(origin.x, origin.y + baseline + px(1.)),
                    size(width, px(1.)),
                ),
                fg,
            ));
        }
        if let Some(button) = &mut prepaint.copy_output {
            button.paint(window, cx);
        }
    }
}
