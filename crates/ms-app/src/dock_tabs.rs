//! Workspace tab strip and drop targets. The dock still owns the layout.

use std::{cell::Cell, rc::Rc};

use gpui_kit::assets::IconName as Glyph;
use gpui_kit::base::{
    LayoutDirection, Placement, ResizeHandleContext,
    dock::{
        AnyDrag, DockAreaRenderer, DropIndicator, DropPlaceholderBounds, InsertTarget, NodeId,
        PanelId, TabGroupContext, TabGroupRenderer,
    },
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    dock::{DockSkin, PanelHandle},
    tab::{Tab, TabBar},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::workspace::Workspace;

#[derive(Clone, Default)]
pub(crate) struct TabDragState(Rc<Cell<Option<TabDrag>>>);

impl TabDragState {
    pub(crate) fn is_active(&self) -> bool {
        self.0.get().is_some()
    }
}

pub struct WorkspaceDock {
    skin: Rc<DockSkin>,
    workspace: WeakEntity<Workspace>,
    dragging: TabDragState,
}

impl WorkspaceDock {
    pub fn new(
        skin: Rc<DockSkin>,
        workspace: WeakEntity<Workspace>,
        dragging: TabDragState,
    ) -> Self {
        Self {
            skin,
            workspace,
            dragging,
        }
    }
}

impl DockAreaRenderer for WorkspaceDock {
    fn tab_group_renderer(&self) -> Rc<dyn TabGroupRenderer> {
        Rc::new(Tabs {
            skin: self.skin.tab_group_renderer(),
            workspace: self.workspace.clone(),
            dragging: self.dragging.0.clone(),
            scroll: ScrollHandle::new(),
            active: Cell::new(None),
            scrolling_drag: Rc::default(),
        })
    }

    fn render_split_handle(
        &self,
        handle: &ResizeHandleContext,
        w: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.skin.render_split_handle(handle, w, cx)
    }
}

struct Tabs {
    skin: Rc<dyn TabGroupRenderer>,
    workspace: WeakEntity<Workspace>,
    dragging: Rc<Cell<Option<TabDrag>>>,
    scroll: ScrollHandle,
    active: Cell<Option<PanelId>>,
    scrolling_drag: Rc<Cell<bool>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct TabDrag {
    panel: PanelId,
    source: NodeId,
}

struct Preview {
    drag: TabDrag,
    dragging: Rc<Cell<Option<TabDrag>>>,
    title: SharedString,
    icon: Glyph,
    agent: Option<ms_term_core::Agent>,
    offset: Point<Pixels>,
}

impl Drop for Preview {
    fn drop(&mut self) {
        if self.dragging.get() == Some(self.drag) {
            self.dragging.set(None);
        }
    }
}

impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let pointer = window.mouse_position();
        let viewport = window.viewport_size();
        let width = px(192.).min(viewport.width);
        let height = px(32.);
        let gap = px(10.);
        let origin = point(
            if pointer.x + gap + width <= viewport.width {
                pointer.x + gap
            } else {
                (pointer.x - gap - width).max(px(0.))
            },
            if pointer.y + gap + height <= viewport.height {
                pointer.y + gap
            } else {
                (pointer.y - gap - height).max(px(0.))
            },
        );
        // GPUI lays the preview out from the original grab point.
        let offset = self.offset + origin - pointer;
        div()
            .relative()
            .left(offset.x)
            .top(offset.y)
            .flex()
            .items_center()
            .gap_2()
            .w(width)
            .h(height)
            .px_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .text_sm()
            .shadow_md()
            .child(match self.agent {
                Some(agent) => crate::agent_icon::agent(agent, cx).into_any_element(),
                None => Icon::new(self.icon)
                    .small()
                    .flex_shrink_0()
                    .into_any_element(),
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(self.title.clone()),
            )
    }
}

struct Strip {
    node: NodeId,
    scroll: ScrollHandle,
    visible: Vec<(usize, PanelId)>,
    panels: usize,
    rtl: bool,
}

impl Strip {
    fn slot(&self, x: Pixels, drag: TabDrag) -> Option<(usize, Pixels)> {
        let mut trailing = None;
        let offset = self.scroll.offset().x;
        let mut slot = self.panels;
        let mut marker = self.scroll.bounds().left();
        for (visible, (index, _)) in self.visible.iter().enumerate() {
            let child = if self.rtl {
                self.visible.len() - 1 - visible
            } else {
                visible
            };
            let bounds = self.scroll.bounds_for_item(child)?;
            let (left, right) = (bounds.left() + offset, bounds.right() + offset);
            let (start, end) = if self.rtl {
                (right, left)
            } else {
                (left, right)
            };
            marker = end;
            if (x < (left + right) / 2.) != self.rtl {
                slot = *index;
                marker = trailing.map_or(start, |previous| (previous + start) / 2.);
                break;
            }
            trailing = Some(end);
        }
        let source = (drag.source == self.node)
            .then(|| {
                self.visible
                    .iter()
                    .find(|(_, panel)| *panel == drag.panel)
                    .map(|(ix, _)| *ix)
            })
            .flatten();
        Some((insertion_index(slot, source)?, marker))
    }
}

/// The dock inserts into the remaining tabs after removing the source.
fn insertion_index(slot: usize, source: Option<usize>) -> Option<usize> {
    match source {
        Some(source) => {
            let index = slot - usize::from(source < slot);
            (index != source).then_some(index)
        }
        None => Some(slot),
    }
}

fn split_edge(bounds: Bounds<Pixels>, pointer: Point<Pixels>) -> Option<Placement> {
    let x_zone = (bounds.size.width * 0.24).min(px(128.));
    let y_zone = (bounds.size.height * 0.24).min(px(112.));
    [
        (pointer.x - bounds.left(), x_zone, Placement::Left),
        (bounds.right() - pointer.x, x_zone, Placement::Right),
        (pointer.y - bounds.top(), y_zone, Placement::Top),
        (bounds.bottom() - pointer.y, y_zone, Placement::Bottom),
    ]
    .into_iter()
    .filter(|(distance, zone, _)| *distance >= px(0.) && *distance < *zone)
    .min_by(|(a, az, _), (b, bz, _)| {
        (f32::from(*a) / f32::from(*az)).total_cmp(&(f32::from(*b) / f32::from(*bz)))
    })
    .map(|(_, _, placement)| placement)
}

fn content_target(
    bounds: Bounds<Pixels>,
    pointer: Point<Pixels>,
    node: NodeId,
    panels: usize,
    drag: TabDrag,
) -> Option<(InsertTarget, Option<Placement>)> {
    if !bounds.contains(&pointer) {
        return None;
    }
    if let Some(placement) = split_edge(bounds, pointer)
        && (drag.source != node || panels > 1)
    {
        return Some((
            InsertTarget::Split {
                node,
                placement,
                size: None,
            },
            Some(placement),
        ));
    }
    (drag.source != node).then_some((
        InsertTarget::Tabs {
            node,
            ix: None,
            activate: true,
        },
        None,
    ))
}

fn scroll_tabs_on_drag(
    scroll: ScrollHandle,
    running: Rc<Cell<bool>>,
    dragging: Rc<Cell<Option<TabDrag>>>,
    window: &mut Window,
    cx: &mut App,
) {
    let viewport = scroll.bounds();
    let position = window.mouse_position();
    let edge = px(28.).min(viewport.size.width / 4.);
    if dragging.get().is_none()
        || !cx.has_active_drag()
        || !viewport.contains(&position)
        || edge <= px(0.)
    {
        running.set(false);
        return;
    }
    let delta = if position.x < viewport.left() + edge {
        viewport.left() + edge - position.x
    } else if position.x > viewport.right() - edge {
        viewport.right() - edge - position.x
    } else {
        px(0.)
    };
    let offset = scroll.offset();
    let next = (offset.x + delta * 0.4).clamp(-scroll.max_offset().x, px(0.));
    if next == offset.x {
        running.set(false);
        return;
    }
    scroll.set_offset(point(next, offset.y));
    window.refresh();
    window.on_next_frame(move |window, cx| {
        scroll_tabs_on_drag(scroll, running, dragging, window, cx)
    });
}

impl TabGroupRenderer for Tabs {
    fn frame(&self, g: &TabGroupContext, w: &mut Window, cx: &mut App) -> Stateful<Div> {
        self.skin.frame(g, w, cx).when(
            cx.global::<crate::app_state::AppState>().theme.glass,
            |frame| frame.bg(transparent_black()),
        )
    }

    fn content_frame(
        &self,
        group: &TabGroupContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Stateful<Div> {
        let frame = self.skin.content_frame(group, window, cx);
        if !group.is_droppable() {
            return frame;
        }
        let node = group.node();
        let panels = group.panels().len();
        let workspace = self.workspace.clone();
        let dragging = self.dragging.clone();
        let measured = Rc::new(Cell::new(Bounds::default()));
        let record = measured.clone();
        let accent = cx.theme().primary;
        frame
            .relative()
            .child(
                deferred(
                    canvas(
                        move |bounds, _, _| record.set(bounds),
                        move |bounds, _, window, cx| {
                            let Some(drag) = dragging.get().filter(|_| cx.has_active_drag()) else {
                                return;
                            };
                            let Some((_, placement)) =
                                content_target(bounds, window.mouse_position(), node, panels, drag)
                            else {
                                return;
                            };
                            let target = DropPlaceholderBounds::for_placement(bounds, placement);
                            let inset = px(5.);
                            let rect = Bounds::new(
                                bounds.origin + target.origin() + point(inset, inset),
                                size(
                                    (target.size().width - inset * 2.).max(px(0.)),
                                    (target.size().height - inset * 2.).max(px(0.)),
                                ),
                            );
                            window.paint_quad(quad(
                                rect,
                                px(8.),
                                accent.opacity(0.15),
                                px(1.),
                                accent.opacity(0.65),
                                BorderStyle::default(),
                            ));
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
                .with_priority(1),
            )
            .on_drop(move |drag: &TabDrag, window, cx| {
                if let Some((target, _)) =
                    content_target(measured.get(), window.mouse_position(), node, panels, *drag)
                {
                    let _ = workspace.update(cx, |workspace, cx| {
                        workspace.move_dragged_tab(drag.panel, target, window, cx)
                    });
                }
            })
    }

    fn render_active_panel(
        &self,
        panel: AnyView,
        g: &TabGroupContext,
        w: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        self.skin.render_active_panel(panel, g, w, cx)
    }

    fn render_drop_indicator(
        &self,
        indicator: DropIndicator,
        w: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.skin.render_drop_indicator(indicator, w, cx)
    }

    fn render_tab_bar(
        &self,
        group: &TabGroupContext,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let mut tabs = Vec::new();
        let mut visible = Vec::new();
        let mut visible_active = None;
        let active = group.active_panel().map(|panel| panel.panel_id(cx));
        let changed = self.active.replace(active) != active;
        for (index, entry) in group.panels().iter().enumerate() {
            if !entry.visible(cx) {
                continue;
            }
            let Some(handle) = PanelHandle::of(entry) else {
                continue;
            };
            let id = entry.panel_id(cx);
            if Some(id) == active {
                visible_active = Some(tabs.len());
                if changed {
                    self.scroll.scroll_to_item(tabs.len());
                }
            }
            visible.push((index, id));
            let select = group.clone();
            let tab = Tab::new()
                .child(handle.panel().title(window, cx))
                .on_click(move |_, w, cx| select.select_tab(index, w, cx))
                .when(group.is_draggable(), |tab| {
                    let drag = TabDrag {
                        panel: id,
                        source: group.node(),
                    };
                    let dragging = self.dragging.clone();
                    let workspace = self.workspace.clone();
                    tab.cursor(CursorStyle::OpenHand)
                        .on_drag(drag, move |drag, offset, _, cx| {
                            cx.stop_propagation();
                            let (title, icon, agent) = workspace
                                .upgrade()
                                .and_then(|workspace| {
                                    workspace.read(cx).tab_drag_label(drag.panel, cx)
                                })
                                .unwrap_or_else(|| ("Tab".into(), Glyph::Files, None));
                            dragging.set(Some(*drag));
                            cx.new(|_| Preview {
                                drag: *drag,
                                dragging: dragging.clone(),
                                title,
                                icon,
                                agent,
                                offset,
                            })
                        })
                });
            tabs.push(tab);
        }
        let bar = TabBar::new("workspace-tabs")
            .folder()
            .track_scroll(&self.scroll)
            .when_some(visible_active, |bar, active| bar.selected_index(active))
            .children(tabs)
            .when(group.is_zoomed(), |bar| {
                let group = group.clone();
                bar.suffix(
                    Button::new("restore-split")
                        .icon(IconName::Minimize)
                        .ghost()
                        .xsmall()
                        .accessibility_label("Restore split panes")
                        .tooltip("Restore split panes")
                        .on_click(move |_, w, cx| group.toggle_zoom(w, cx)),
                )
            });
        if !group.is_droppable() {
            return bar.into_any_element();
        }

        let node = group.node();
        let strip = Rc::new(Strip {
            node,
            scroll: self.scroll.clone(),
            visible,
            panels: group.panels().len(),
            rtl: LayoutDirection::global(cx).is_rtl(),
        });
        let marker = strip.clone();
        let scroll = self.scroll.clone();
        let scrolling = self.scrolling_drag.clone();
        let scroll_drag = self.dragging.clone();
        let dragging = self.dragging.clone();
        let accent = cx.theme().primary;
        let workspace = self.workspace.clone();
        let group = group.clone();
        div()
            .id("workspace-tab-drop")
            .relative()
            .child(bar)
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        let position = window.mouse_position();
                        let Some(drag) = dragging
                            .get()
                            .filter(|_| cx.has_active_drag() && bounds.contains(&position))
                        else {
                            return;
                        };
                        if let Some((_, x)) = marker.slot(position.x, drag) {
                            let viewport = marker.scroll.bounds().intersect(&bounds);
                            if viewport.size.width > px(4.) {
                                let x =
                                    x.clamp(viewport.left() + px(2.), viewport.right() - px(2.));
                                window.paint_quad(quad(
                                    Bounds::new(
                                        point(x - px(1.), bounds.top() + px(5.)),
                                        size(px(2.), bounds.size.height - px(10.)),
                                    ),
                                    px(1.),
                                    accent,
                                    px(0.),
                                    accent,
                                    BorderStyle::default(),
                                ));
                            }
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .on_drag_move(move |_: &DragMoveEvent<TabDrag>, window, cx| {
                if !scrolling.replace(true) {
                    scroll_tabs_on_drag(
                        scroll.clone(),
                        scrolling.clone(),
                        scroll_drag.clone(),
                        window,
                        cx,
                    );
                }
            })
            .on_drop(move |drag: &TabDrag, window, cx| {
                if let Some((ix, _)) = strip.slot(window.mouse_position().x, *drag) {
                    let target = InsertTarget::Tabs {
                        node,
                        ix: Some(ix),
                        activate: true,
                    };
                    let _ = workspace.update(cx, |workspace, cx| {
                        workspace.move_dragged_tab(drag.panel, target, window, cx)
                    });
                }
            })
            .on_drop(move |item: &AnyDrag, w, cx| group.drop_item(item.clone(), None, w, cx))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn drops_use_slots_after_detaching_the_source_tab() {
        assert_eq!(insertion_index(0, Some(2)), Some(0));
        assert_eq!(insertion_index(3, Some(0)), Some(2));
        assert_eq!(insertion_index(1, Some(1)), None);
        assert_eq!(insertion_index(2, Some(1)), None);
        assert_eq!(insertion_index(3, None), Some(3));
    }

    #[test]
    fn split_uses_near_edges_and_preserves_a_wide_merge_area() {
        let bounds = Bounds::new(point(px(30.), px(50.)), size(px(900.), px(600.)));
        assert_eq!(split_edge(bounds, point(px(230.), px(350.))), None);
        assert_eq!(
            split_edge(bounds, point(px(48.), px(350.))),
            Some(Placement::Left)
        );
        assert_eq!(
            split_edge(bounds, point(px(100.), px(55.))),
            Some(Placement::Top)
        );
        assert_eq!(
            split_edge(bounds, point(px(920.), px(350.))),
            Some(Placement::Right)
        );
        assert_eq!(
            split_edge(bounds, point(px(500.), px(645.))),
            Some(Placement::Bottom)
        );
    }
}
