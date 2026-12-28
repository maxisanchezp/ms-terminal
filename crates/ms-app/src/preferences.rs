//! Standalone preferences window. Each control updates its own key in settings.json.

use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, TitleBar, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ms_config::{ConfigChange, config_dir};
use serde_json::Value;

use crate::actions::workspace;
use crate::app_state::{AppState, write_preference};
use crate::update::{self, Updater};

mod shortcuts;
use gpui_kit::component::tab::{Tab, TabBar};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Appearance,
    Editor,
    Terminal,
    Notifications,
    Shortcuts,
    Updates,
}
const PAGES: [(Page, &str); 6] = [
    (Page::Appearance, "Appearance"),
    (Page::Editor, "Editor"),
    (Page::Terminal, "Terminal"),
    (Page::Notifications, "Notifications"),
    (Page::Shortcuts, "Shortcuts"),
    (Page::Updates, "Updates"),
];

struct Preferences {
    page: Page,
    /// Whether Claude Code has our notification hooks (Windows).
    claude_hooks: bool,
    shortcuts: Entity<shortcuts::Shortcuts>,
    search: Entity<InputState>,
    _search_sub: Subscription,
    _updates: Subscription,
}

impl Preferences {
    /// Turn to the page a "Details" button or command asked for.
    fn show_wanted_page(&mut self, cx: &mut Context<Self>) {
        if cx.try_global::<Updater>().is_some_and(|u| u.page_wanted) {
            cx.global_mut::<Updater>().page_wanted = false;
            self.page = Page::Updates;
        }
        cx.notify();
    }

    fn update_panel(&self, cx: &Context<Self>) -> Div {
        let Some(updater) = cx.try_global::<Updater>() else {
            return div();
        };
        let kind = updater.kind;
        let busy = matches!(
            updater.state,
            update::State::Checking | update::State::Downloading(_)
        );
        let (status, release) = match &updater.state {
            update::State::Unchecked => ("Not checked since MS Terminal started".into(), None),
            update::State::Checking => ("Checking…".into(), None),
            update::State::UpToDate => ("You have the latest version".into(), None),
            update::State::Available(release) => (
                format!("Version {} is available", release.label),
                Some(release.clone()),
            ),
            update::State::Downloading(release) => {
                (format!("Downloading version {}…", release.label), None)
            }
            update::State::Failed(error) => (error.clone(), None),
        };
        let muted = cx.theme().muted_foreground;
        let mut buttons = h_flex().gap_2().child(
            Button::new("update-check")
                .small()
                .label("Check Now")
                .disabled(busy)
                .on_click(|_, _, cx| update::check(false, cx)),
        );
        if let Some(release) = &release {
            if kind.installs() {
                buttons = buttons.child(
                    Button::new("update-install")
                        .small()
                        .primary()
                        .label("Update Now")
                        .on_click(|_, _, cx| update::install(cx)),
                );
            } else {
                let url = kind
                    .asset_name()
                    .and_then(|name| release.asset(name))
                    .map_or_else(|| release.page.clone(), |asset| asset.url.clone());
                buttons = buttons.child(
                    Button::new("update-download")
                        .small()
                        .primary()
                        .label("Download")
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                );
            }
            let page = release.page.clone();
            buttons = buttons.child(
                Button::new("update-notes")
                    .small()
                    .ghost()
                    .label("Release Notes")
                    .on_click(move |_, _, cx| cx.open_url(&page)),
            );
        }
        v_flex()
            .gap_2()
            .py_1()
            .child(
                div()
                    .text_sm()
                    .child(format!("MS Terminal {}", update::CURRENT)),
            )
            .child(div().text_sm().text_color(muted).child(status))
            .when(release.is_some(), |panel| {
                panel.child(div().text_xs().text_color(muted).child(kind.instructions()))
            })
            .child(buttons)
    }
}

pub(crate) use shortcuts::capture_key;

pub fn open(existing: &mut Option<AnyWindowHandle>, owner: &Window, cx: &mut App) -> Result<()> {
    if existing.is_some_and(|handle| {
        handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    }) {
        return Ok(());
    }
    let display = owner.display(cx).map(|display| display.id());
    let options = WindowOptions {
        window_background: crate::theme_apply::window_backdrop(&cx.global::<AppState>().theme),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            display,
            size(px(600.), px(650.)),
            cx,
        ))),
        window_min_size: Some(size(px(360.), px(320.))),
        window_decorations: Some(WindowDecorations::Client),
        app_id: Some("ms-terminal".into()),
        icon: crate::branding::window_icon(),
        ..TitleBar::window_options()
    };
    let (handle, _) = gpui_kit::open_window(options, cx, |window, cx| {
        window.set_window_title("Settings — MS Terminal");
        #[cfg(windows)]
        crate::branding::set_taskbar_icon(window);
        cx.new(|cx: &mut Context<Preferences>| {
            let updates = cx.observe_global::<Updater>(Preferences::show_wanted_page);
            let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search settings"));
            search.update(cx, |input, cx| input.focus(window, cx));
            let search_sub = cx.subscribe(&search, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = input.read(cx).value().trim().to_lowercase();
                    this.shortcuts
                        .update(cx, |shortcuts, cx| shortcuts.set_query(query, cx));
                    cx.notify();
                }
            });
            let mut preferences = Preferences {
                page: Page::Appearance,
                claude_hooks: cfg!(windows) && crate::claude_hooks::installed(),
                shortcuts: cx.new(shortcuts::Shortcuts::new),
                search,
                _search_sub: search_sub,
                _updates: updates,
            };
            preferences.show_wanted_page(cx);
            preferences
        })
    })?;
    *existing = Some(handle);
    Ok(())
}

pub(crate) fn save(
    section: Option<&str>,
    key: &str,
    value: Value,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(dir) = config_dir() else {
        window.push_notification(Notification::error("No config directory is available"), cx);
        return;
    };
    match write_preference(&dir, section, key, value) {
        Ok(()) => cx.defer(move |cx| {
            let notes = crate::live_config::apply(ConfigChange::Settings, &dir, cx);
            crate::live_config::push_notes(notes, cx);
        }),
        Err(e) => window.push_notification(Notification::error(e.to_string()), cx),
    }
}

fn row(label: &'static str, control: impl IntoElement) -> Div {
    h_flex()
        .min_h(px(36.))
        .gap_2()
        .justify_between()
        .items_center()
        .child(div().text_sm().child(label))
        .child(control)
}

/// Put a subtitle over the rows added since `start`, if there are any.
fn heading(rows: &mut Vec<AnyElement>, start: usize, title: &'static str, cx: &App) {
    if rows.len() == start {
        return;
    }
    let subtitle = div()
        .pt_2()
        .pb_1()
        .border_b_1()
        .border_color(cx.theme().border)
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground)
        .child(title);
    rows.insert(start, subtitle.into_any_element());
}

/// A line that explains the settings above it.
fn note(text: &'static str, cx: &App) -> AnyElement {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text)
        .into_any_element()
}

fn toggle(
    label: &'static str,
    section: Option<&'static str>,
    key: &'static str,
    value: bool,
) -> Div {
    row(
        label,
        Switch::new(key)
            .small()
            .checked(value)
            .accessibility_label(label)
            .on_click(move |next, w, cx| save(section, key, (*next).into(), w, cx)),
    )
}

fn choice<T: Into<Value> + ToString + Copy + 'static>(
    label: &'static str,
    section: Option<&'static str>,
    key: &'static str,
    current: String,
    options: &'static [T],
) -> Div {
    row(
        label,
        Button::new(key)
            .small()
            .ghost()
            .label(current.clone())
            .accessibility_label(format!("{label}, {current}"))
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for &value in options {
                    let name = value.to_string();
                    menu = menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(name == current)
                            .on_click(move |_, w, cx| save(section, key, value.into(), w, cx)),
                    );
                }
                menu.scrollable(true)
            }),
    )
}

fn command<A: Action + Default>(label: &'static str, icon: IconName) -> Button {
    Button::new(label)
        .icon(icon)
        .label(label)
        .small()
        .ghost()
        .on_click(|_, _, cx| {
            let owner = cx.global::<crate::MainWindow>().0;
            let _ = owner.update(cx, |_, window, cx| {
                window.activate_window();
                if !window.has_active_dialog(cx) {
                    window.dispatch_action(Box::new(A::default()), cx);
                }
            });
        })
}

const FONT_SIZES: &[i32] = &[10, 12, 13, 14, 15, 16, 18, 20, 24, 28, 32];
const FONT_FAMILIES: &[&str] = &["monospace", "JetBrains Mono", "IBM Plex Mono", "Fira Code"];

fn matches_query(query: &str, fields: &[&str]) -> bool {
    let text = fields.join(" ").to_lowercase();
    query.split_whitespace().all(|word| text.contains(word))
}

impl Preferences {
    fn claude_row(&self, cx: &Context<Self>) -> Div {
        let installed = self.claude_hooks;
        let label = if installed { "Remove" } else { "Set up" };
        row(
            "Claude Code notifications",
            Button::new("claude-hooks")
                .small()
                .label(label)
                .accessibility_label(format!("{label} Claude Code notifications"))
                .tooltip("Adds two hooks to Claude Code's settings.json, used only in MS Terminal")
                .on_click(cx.listener(move |this, _, window, cx| {
                    let note = match crate::claude_hooks::set_installed(!installed) {
                        Ok(()) if installed => Notification::info("Claude Code hooks removed"),
                        Ok(()) => Notification::success(
                            "Claude Code is set up. Restart sessions that are already open.",
                        ),
                        Err(error) => Notification::error(error),
                    };
                    this.claude_hooks = crate::claude_hooks::installed();
                    window.push_notification(note, cx);
                    cx.notify();
                })),
        )
    }

    fn settings_rows(
        &self,
        page: Page,
        section: &str,
        query: &str,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let state = cx.global::<AppState>();
        let s = state.settings.get();
        let ui = state.theme.ui;
        let mut rows = Vec::new();
        let matches = |label: &str, key: &str| {
            matches_query(query, &[section, label, &key.replace('_', " ")])
        };
        macro_rules! setting {
            ($control:ident, $label:literal, $scope:expr, $key:literal, $($args:tt)*) => {
                if matches($label, $key) {
                    rows.push($control($label, $scope, $key, $($args)*).into_any_element());
                }
            };
        }
        match page {
            Page::Appearance => {
                if query.is_empty() {
                    rows.push(
                        h_flex()
                            .bg(cx.theme().sidebar)
                            .rounded_lg()
                            .px_4()
                            .py_4()
                            .gap_1()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(state.theme.name.clone()),
                            )
                            .children(
                                [
                                    ui.background,
                                    ui.panel,
                                    ui.selection,
                                    ui.foreground,
                                    ui.accent,
                                ]
                                .map(|c| {
                                    div()
                                        .w_4()
                                        .h_6()
                                        .rounded_sm()
                                        .border_1()
                                        .border_color(cx.theme().border)
                                        .bg(rgb(u32::from_be_bytes([0, c.r, c.g, c.b])))
                                }),
                            )
                            .into_any_element(),
                    );
                }
                if matches("Choose theme", "theme") {
                    let names = state.themes.names();
                    let current = state.theme.name.clone();
                    rows.push(
                        Button::new("choose-theme")
                            .label("Choose theme")
                            .icon(IconName::Palette)
                            .dropdown_caret(true)
                            .small()
                            .ghost()
                            .dropdown_menu(move |mut menu, _, _| {
                                for name in &names {
                                    let name = name.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(name.clone())
                                            .checked(current == name)
                                            .on_click(move |_, w, cx| {
                                                save(None, "theme", name.clone().into(), w, cx)
                                            }),
                                    );
                                }
                                menu.scrollable(true)
                            })
                            .into_any_element(),
                    );
                }
                if matches("Duplicate theme", "theme") {
                    rows.push(
                        command::<workspace::DuplicateTheme>("Duplicate theme", IconName::Copy)
                            .into_any_element(),
                    );
                }
                if matches("Edit theme colors", "theme") {
                    rows.push(
                        command::<workspace::EditTheme>("Edit theme colors", IconName::Settings2)
                            .into_any_element(),
                    );
                }
                setting!(
                    choice,
                    "Sidebar position",
                    None,
                    "sidebar_position",
                    match s.sidebar_position {
                        ms_config::SidebarPosition::Left => "left",
                        ms_config::SidebarPosition::Right => "right",
                    }
                    .to_owned(),
                    &["left", "right"],
                );
            }
            Page::Editor => {
                let start = rows.len();
                setting!(
                    choice,
                    "Font size",
                    None,
                    "buffer_font_size",
                    s.buffer_font_size.to_string(),
                    FONT_SIZES,
                );
                setting!(
                    choice,
                    "Font family",
                    None,
                    "buffer_font_family",
                    s.buffer_font_family.clone(),
                    FONT_FAMILIES,
                );
                setting!(
                    choice,
                    "Tab width",
                    Some("editor"),
                    "tab_size",
                    s.editor.tab_size.to_string(),
                    &[2, 4, 8],
                );
                heading(&mut rows, start, "Text", cx);
                let start = rows.len();
                setting!(
                    toggle,
                    "Wrap lines",
                    Some("editor"),
                    "soft_wrap",
                    s.editor.soft_wrap,
                );
                setting!(
                    toggle,
                    "Line numbers",
                    Some("editor"),
                    "line_numbers",
                    s.editor.line_numbers,
                );
                setting!(
                    toggle,
                    "Minimap",
                    Some("editor"),
                    "minimap",
                    s.editor.minimap,
                );
                setting!(
                    toggle,
                    "Blink text caret",
                    None,
                    "cursor_blink",
                    s.cursor_blink,
                );
                heading(&mut rows, start, "View", cx);
                let start = rows.len();
                setting!(
                    toggle,
                    "AutoSave",
                    Some("editor"),
                    "auto_save",
                    s.editor.auto_save,
                );
                heading(&mut rows, start, "Files", cx);
            }
            Page::Terminal => {
                let start = rows.len();
                setting!(
                    choice,
                    "Font size",
                    None,
                    "terminal_font_size",
                    s.terminal_font_size.to_string(),
                    FONT_SIZES,
                );
                setting!(
                    choice,
                    "Font family",
                    None,
                    "terminal_font_family",
                    s.terminal_font_family.clone(),
                    FONT_FAMILIES,
                );
                heading(&mut rows, start, "Text", cx);
                let start = rows.len();
                setting!(
                    choice,
                    "History (new tabs)",
                    None,
                    "scrollback_lines",
                    s.scrollback_lines.to_string(),
                    &[1000, 10000, 50000, 100000, 1000000],
                );
                if matches("Let programs copy to the clipboard", "allow_osc52_write") {
                    rows.push(
                        toggle(
                            "Let programs copy to the clipboard",
                            None,
                            "allow_osc52_write",
                            s.allow_osc52_write,
                        )
                        .into_any_element(),
                    );
                    rows.push(note(
                        "Used by vim or tmux, also over SSH (OSC 52). Off by default: any output could then replace what you are about to paste.",
                        cx,
                    ));
                }
                heading(&mut rows, start, "Behavior", cx);
            }
            Page::Notifications => {
                let start = rows.len();
                setting!(
                    toggle,
                    "Notifications",
                    Some("notifications"),
                    "enabled",
                    s.notifications.enabled,
                );
                setting!(
                    toggle,
                    "Play a sound",
                    Some("notifications"),
                    "sound",
                    s.notifications.sound,
                );
                if rows.len() > start {
                    rows.push(note(
                        "Only for tabs you are not looking at. A dot marks the tab even with notifications off.",
                        cx,
                    ));
                }
                heading(&mut rows, start, "General", cx);
                let start = rows.len();
                setting!(
                    toggle,
                    "When a long command ends",
                    Some("notifications"),
                    "commands",
                    s.notifications.commands,
                );
                setting!(
                    choice,
                    "Long means at least (seconds)",
                    Some("notifications"),
                    "command_seconds",
                    s.notifications.command_seconds.to_string(),
                    &[5u32, 10, 30, 60, 300],
                );
                setting!(
                    toggle,
                    "When a program rings the bell",
                    Some("notifications"),
                    "bell",
                    s.notifications.bell,
                );
                heading(&mut rows, start, "Terminal", cx);
                let start = rows.len();
                setting!(
                    toggle,
                    "Messages from AI agents and other programs",
                    Some("notifications"),
                    "programs",
                    s.notifications.programs,
                );
                if cfg!(windows) && matches("Claude Code notifications", "notifications") {
                    rows.push(self.claude_row(cx).into_any_element());
                }
                if rows.len() > start {
                    rows.push(note(
                        if cfg!(windows) {
                            "Claude Code needs the setup above once. Codex and others work on their own, some through the bell."
                        } else {
                            "Claude Code, Codex and others work on their own, some through the bell."
                        },
                        cx,
                    ));
                }
                heading(&mut rows, start, "AI agents and programs", cx);
            }
            Page::Shortcuts => {}
            Page::Updates => {
                if matches("Check for updates", "updates version") {
                    rows.push(self.update_panel(cx).into_any_element());
                }
                setting!(
                    toggle,
                    "Check for updates automatically",
                    None,
                    "check_for_updates",
                    s.check_for_updates,
                );
            }
        }
        rows
    }
}

impl Render for Preferences {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let tabs = TabBar::new("preferences-tabs")
            .segmented()
            .small()
            .selected_index(
                PAGES
                    .iter()
                    .position(|(page, _)| *page == self.page)
                    .unwrap_or(0),
            )
            .on_click(cx.listener(|this, index: &usize, _, cx| {
                this.page = PAGES[*index].0;
                this.shortcuts.update(cx, |s, cx| s.cancel(cx));
                cx.notify();
            }))
            .children(PAGES.iter().map(|(_, title)| Tab::new().label(*title)));
        let mut groups = Vec::new();
        for (page, title) in PAGES {
            if query.is_empty() && page != self.page {
                continue;
            }
            if page == Page::Shortcuts {
                if query.is_empty() || self.shortcuts.read(cx).has_matches(cx) {
                    groups.push((title, vec![self.shortcuts.clone().into_any_element()]));
                }
            } else {
                let rows = self.settings_rows(page, title, &query, cx);
                if !rows.is_empty() {
                    groups.push((title, rows));
                }
            }
        }
        let body = v_flex()
            .gap_5()
            .when(groups.is_empty(), |el| {
                el.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("No settings found."),
                )
            })
            .children(groups.into_iter().map(|(title, rows)| {
                v_flex()
                    .gap_2()
                    .when(!query.is_empty(), |el| {
                        el.child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                    })
                    .children(rows)
            }));
        v_flex()
            .size_full()
            .child(TitleBar::new().child(crate::branding::title("Settings")))
            .child(
                div().px_5().pt_3().child(
                    Input::new(&self.search)
                        .prefix(Icon::new(IconName::Search).small())
                        .cleanable(true),
                ),
            )
            .when(query.is_empty(), |el| {
                el.child(div().px_5().pt_3().child(tabs))
            })
            .child(
                v_flex()
                    .id((
                        "preferences-scroll",
                        if query.is_empty() {
                            self.page as usize
                        } else {
                            PAGES.len()
                        },
                    ))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_5()
                    .py_3()
                    .child(body),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().sidebar)
                    .px_5()
                    .py_2()
                    .gap_2()
                    .child(command::<workspace::OpenSettings>(
                        "Settings JSON",
                        IconName::FileText,
                    ))
                    .child(command::<workspace::OpenKeymap>(
                        "Keymap JSON",
                        IconName::SquareTerminal,
                    )),
            )
    }
}
