use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable};

use ms_term_core::Agent;

use super::*;

const SWITCHER_DELAY: Duration = Duration::from_millis(200);

struct Row {
    id: PanelId,
    title: SharedString,
    path: Option<PathBuf>,
    detail: Option<SharedString>,
    icon: IconName,
    /// Shown instead of `icon` for a terminal running an agent.
    agent: Option<Agent>,
}

impl Row {
    fn new(item: &Item, cx: &App) -> Self {
        let mut agent = None;
        let (title, path, icon) = match item {
            Item::Terminal(view) => {
                let view = view.read(cx);
                agent = view.agent();
                (
                    view.title(),
                    view.last_cwd().cloned(),
                    IconName::SquareTerminal,
                )
            }
            Item::Editor(view) => {
                let view = view.read(cx);
                (
                    view.tab_title(),
                    Some(view.path().to_path_buf()),
                    IconName::FileText,
                )
            }
            Item::Diff(view) => {
                let (_, path, side) = view.read(cx).key();
                (
                    crate::git::diff_title(&path, side).into(),
                    Some(path),
                    IconName::GitBranch,
                )
            }
            Item::Search(_) => ("Search".into(), None, IconName::Search),
            Item::Usage(_) => ("AI Usage".into(), None, IconName::Activity),
        };
        Self {
            id: item.id(),
            title,
            path,
            detail: None,
            icon,
            agent,
        }
    }
}

pub(super) struct TabSwitcher {
    rows: Vec<Row>,
    selected: usize,
    scroll: UniformListScrollHandle,
    visible: bool,
    _reveal: Task<()>,
}

impl TabSwitcher {
    fn select(&mut self, index: usize) {
        self.selected = index;
        self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
    }
}

impl Workspace {
    pub(crate) fn tab_drag_label(
        &self,
        id: PanelId,
        cx: &App,
    ) -> Option<(SharedString, IconName, Option<Agent>)> {
        let row = Row::new(&self.item_for(id)?, cx);
        Some((row.title, row.icon, row.agent))
    }

    pub(crate) fn is_switching_tabs(&self) -> bool {
        self.tab_switcher.is_some()
    }

    pub(crate) fn start_tab_switch(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tabs.len() < 2 {
            return;
        }
        let Some(tree) = self.dock.read(cx).layout(DockPlacement::Center) else {
            return;
        };
        let tabs: HashMap<_, _> = self
            .tabs
            .iter()
            .map(|tab| (tab.item.id(), &tab.item))
            .collect();
        let items: Vec<_> = tree
            .panels()
            .filter_map(|id| tabs.get(&id).copied())
            .collect();
        let current = self
            .focused(window, cx)
            .map(|item| item.id())
            .or(self.sidebar_return);
        let index = current
            .and_then(|id| items.iter().position(|item| item.id() == id))
            .map_or_else(
                || {
                    if forward {
                        0
                    } else {
                        items.len().saturating_sub(1)
                    }
                },
                |current| next_index(items.len(), current, forward),
            );
        if items.len() < 3 {
            if let Some(item) = items.get(index)
                && Some(item.id()) != current
            {
                self.activate_switcher_tab(item.id(), window, cx);
            }
            return;
        }

        let mut rows: Vec<_> = items.iter().map(|item| Row::new(item, cx)).collect();
        let mut title_counts = HashMap::new();
        let mut location_counts = HashMap::new();
        for row in &rows {
            *title_counts.entry(row.title.clone()).or_insert(0usize) += 1;
            *location_counts
                .entry((row.title.clone(), row.path.clone()))
                .or_insert(0usize) += 1;
        }
        for (index, row) in rows.iter_mut().enumerate() {
            if title_counts[&row.title] > 1 {
                row.detail = Some(match row.path.as_deref() {
                    Some(path) if location_counts[&(row.title.clone(), row.path.clone())] == 1 => {
                        path.strip_prefix(&self.root)
                            .ok()
                            .filter(|relative| !relative.as_os_str().is_empty())
                            .unwrap_or(path)
                            .display()
                            .to_string()
                            .into()
                    }
                    _ => format!("Tab {}", index + 1).into(),
                });
            }
        }
        let mut switcher = TabSwitcher {
            rows,
            selected: index,
            scroll: UniformListScrollHandle::new(),
            visible: false,
            _reveal: cx.spawn(async move |workspace, cx| {
                cx.background_executor().timer(SWITCHER_DELAY).await;
                let _ = workspace.update(cx, |workspace, cx| {
                    if let Some(switcher) = workspace.tab_switcher.as_mut() {
                        switcher.visible = true;
                        cx.notify();
                    }
                });
            }),
        };
        switcher.select(index);
        self.tab_switcher = Some(switcher);
    }

    pub(crate) fn tab_switch_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match key.key.as_str() {
            "escape" => self.cancel_tab_switch(cx),
            "enter" => self.confirm_tab_switch(window, cx),
            "tab" | "up" | "down" => {
                if let Some(switcher) = &mut self.tab_switcher {
                    let forward = key.key == "down" || (key.key == "tab" && !key.modifiers.shift);
                    switcher.select(next_index(switcher.rows.len(), switcher.selected, forward));
                    if switcher.visible {
                        cx.notify();
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn cancel_tab_switch(&mut self, cx: &mut Context<Self>) {
        if self
            .tab_switcher
            .take()
            .is_some_and(|switcher| switcher.visible)
        {
            cx.notify();
        }
    }

    pub(super) fn confirm_tab_switch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(switcher) = self.tab_switcher.take() {
            self.activate_switcher_tab(switcher.rows[switcher.selected].id, window, cx);
            if switcher.visible {
                cx.notify();
            }
        }
    }

    fn activate_switcher_tab(&mut self, id: PanelId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.item_for(id) else {
            return;
        };
        if item.has_focus(window, cx) {
            return;
        }
        let dock = self.dock.read(cx);
        let target = dock
            .layout(DockPlacement::Center)
            .and_then(|tree| tree.find_panel_node(id));
        if let Some(target) = target {
            if dock.zoomed_group().is_some_and(|zoomed| zoomed != target) {
                self.dock
                    .update(cx, |dock, cx| dock.set_zoomed_out(window, cx));
            }
            self.focus_item(&item, window, cx);
        }
    }

    pub(super) fn render_tab_switcher(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let switcher = self
            .tab_switcher
            .as_ref()
            .filter(|switcher| switcher.visible)?;
        let theme = cx.theme();
        let (background, border, text, muted) = (
            theme.popover,
            theme.border,
            theme.popover_foreground,
            theme.muted_foreground,
        );
        let viewport = window.viewport_size();
        let row_height = px(36.);
        let capacity = (f32::from(viewport.height - px(88.)) / f32::from(row_height))
            .floor()
            .clamp(1., 8.) as usize;
        let count = switcher.rows.len();
        let list = uniform_list(
            "tab-switcher-list",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                let Some(switcher) = &this.tab_switcher else {
                    return Vec::new();
                };
                range
                    .filter_map(|index| {
                        switcher.rows.get(index).map(|row| {
                            this.render_switcher_row(row, index == switcher.selected, cx)
                        })
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&switcher.scroll)
        .h(row_height * count.min(capacity) as f32)
        .w_full();
        let panel = div()
            .id("tab-switcher")
            .occlude()
            .w(px(420.).min(viewport.width - px(32.)))
            .p_1p5()
            .rounded_xl()
            .border_1()
            .border_color(border)
            .bg(background)
            .text_color(text)
            .shadow_lg()
            .child(list)
            .child(
                h_flex()
                    .mt_1()
                    .pt_1p5()
                    .pb_0p5()
                    .px_2()
                    .border_t_1()
                    .border_color(border)
                    .text_xs()
                    .text_color(muted)
                    .justify_between()
                    .child("Release Ctrl to switch")
                    .child("Esc to cancel"),
            );
        Some(
            deferred(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .occlude()
                            .bg(black().opacity(0.20))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| this.cancel_tab_switch(cx)),
                            ),
                    )
                    .child(panel),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    fn render_switcher_row(
        &self,
        row: &Row,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = cx.theme();
        let (active, hover, muted, accent) = (
            theme.list_active,
            theme.list_hover,
            theme.muted_foreground,
            theme.primary,
        );
        let id = row.id;
        let icon = if let Some(agent) = row.agent {
            crate::agent_icon::agent(agent, cx).into_any_element()
        } else if let Some(path) = row
            .path
            .as_deref()
            .filter(|_| row.icon == IconName::FileText)
        {
            crate::file_icon::file(path, false, cx).into_any_element()
        } else {
            Icon::new(row.icon)
                .small()
                .flex_shrink_0()
                .into_any_element()
        };
        h_flex()
            .id(("tab-switcher-row", id.as_u64()))
            .w_full()
            .h(px(36.))
            .rounded_md()
            .gap_2()
            .px_2()
            .items_center()
            .cursor_pointer()
            .when(selected, |row| row.bg(active))
            .when(!selected, |row| row.hover(move |row| row.bg(hover)))
            .child(icon)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .child(row.title.clone()),
            )
            .children(row.detail.clone().map(|detail| {
                div()
                    .max_w(relative(0.46))
                    .truncate()
                    .text_xs()
                    .text_color(muted)
                    .child(detail)
            }))
            .children(selected.then(|| {
                div()
                    .flex_shrink_0()
                    .text_color(accent)
                    .child(Icon::new(IconName::Check).small())
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.cancel_tab_switch(cx);
                this.activate_switcher_tab(id, window, cx);
            }))
    }
}
