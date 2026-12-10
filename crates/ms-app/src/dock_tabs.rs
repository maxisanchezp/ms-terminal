//! Workspace tab strip. The dock owns layout, drag/drop, selection and resizing.
//! Panel titles supply the editor's dirty marker and its guarded close button.

use std::{cell::Cell, rc::Rc};

use gpui_kit::base::{
    ResizeHandleContext,
    dock::{
        AnyDrag, DockAreaRenderer, DragPanel, DropIndicator, TabGroupContext, TabGroupRenderer,
    },
};
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    dock::{DockSkin, PanelHandle},
    tab::{Tab, TabBar},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

pub struct WorkspaceDock(pub Rc<DockSkin>);

impl DockAreaRenderer for WorkspaceDock {
    fn tab_group_renderer(&self) -> Rc<dyn TabGroupRenderer> {
        Rc::new(Tabs {
            skin: self.0.tab_group_renderer(),
            scroll: ScrollHandle::new(),
            active: Cell::new(None),
        })
    }

    fn render_split_handle(
        &self,
        handle: &ResizeHandleContext,
        w: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.0.render_split_handle(handle, w, cx)
    }
}

struct Tabs {
    skin: Rc<dyn TabGroupRenderer>,
    scroll: ScrollHandle,
    active: Cell<Option<usize>>,
}

struct Preview(std::sync::Arc<dyn gpui_kit::component::dock::PanelView>);

impl Render for Preview {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .bg(cx.theme().tab_active)
            .px_2()
            .child(self.0.title(w, cx))
    }
}

impl TabGroupRenderer for Tabs {
    fn frame(&self, g: &TabGroupContext, w: &mut Window, cx: &mut App) -> Stateful<Div> {
        self.skin.frame(g, w, cx).when(
            cx.global::<crate::app_state::AppState>().theme.glass,
            |frame| frame.bg(transparent_black()),
        )
    }

    fn content_frame(&self, g: &TabGroupContext, w: &mut Window, cx: &mut App) -> Stateful<Div> {
        self.skin.content_frame(g, w, cx)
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
        let active = group.active_ix();
        let mut visible_active = None;
        let changed = self.active.replace(Some(active)) != Some(active);
        for (index, entry) in group.panels().iter().enumerate() {
            if !entry.visible(cx) {
                continue;
            }
            let Some(handle) = PanelHandle::of(entry) else {
                continue;
            };
            let panel = handle.panel();
            if index == active {
                visible_active = Some(tabs.len());
                if changed {
                    self.scroll.scroll_to_item(tabs.len());
                }
            }
            let select = group.clone();
            let drag = group
                .is_draggable()
                .then(|| group.drag_panel(index, cx))
                .flatten();
            let tab = Tab::new()
                .child(panel.title(window, cx))
                .on_click(move |_, w, cx| select.select_tab(index, w, cx))
                .when_some(drag, |tab, drag| {
                    tab.on_drag(drag, move |drag, offset, _, cx| {
                        cx.stop_propagation();
                        drag.set_drag_offset(offset);
                        drag.set_preview_size(size(px(96.), px(30.)));
                        cx.new(|_| Preview(panel.clone()))
                    })
                })
                .when(group.is_droppable(), |tab| {
                    let target = group.clone();
                    let items = group.clone();
                    tab.drag_over::<DragPanel>(|tab, _, _, cx| {
                        tab.border_l_2().border_color(cx.theme().primary)
                    })
                    .on_drop(move |drag: &DragPanel, w, cx| {
                        target.drop_panel(drag.clone(), Some(index), true, w, cx)
                    })
                    .on_drop(move |item: &AnyDrag, w, cx| {
                        items.drop_item(item.clone(), None, w, cx)
                    })
                });
            tabs.push(tab);
        }
        let end = div()
            .id("after-tabs")
            .h_full()
            .flex_grow_1()
            .min_w_8()
            .when(group.is_droppable(), |end| {
                let target = group.clone();
                let items = group.clone();
                end.on_drop(move |drag: &DragPanel, w, cx| {
                    let slot = (drag.source() == target.node())
                        .then(|| target.panels().len().saturating_sub(1));
                    target.drop_panel(drag.clone(), slot, false, w, cx);
                })
                .on_drop(move |item: &AnyDrag, w, cx| items.drop_item(item.clone(), None, w, cx))
            });
        TabBar::new("workspace-tabs")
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
            })
            .last_empty_space(end)
            .into_any_element()
    }
}
