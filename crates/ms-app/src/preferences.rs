//! Standalone preferences window. Each control updates its own key in settings.json.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _, TitleBar, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::*;
use ms_config::{ConfigChange, config_dir};
use serde_json::Value;

use crate::actions::workspace;
use crate::app_state::{AppState, write_preference};

mod shortcuts;
use gpui_kit::component::tab::{Tab, TabBar};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Appearance,
    Editor,
    Terminal,
    Shortcuts,
}
const PAGES: [(Page, &str); 4] = [
    (Page::Appearance, "Appearance"),
    (Page::Editor, "Editor"),
    (Page::Terminal, "Terminal"),
    (Page::Shortcuts, "Shortcuts"),
];

struct Preferences {
    page: Page,
    shortcuts: Entity<shortcuts::Shortcuts>,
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
        cx.new(|cx| Preferences {
            page: Page::Appearance,
            shortcuts: cx.new(shortcuts::Shortcuts::new),
        })
    })?;
    *existing = Some(handle);
    Ok(())
}

fn save(section: Option<&str>, key: &str, value: Value, window: &mut Window, cx: &mut App) {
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

impl Render for Preferences {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = cx.global::<AppState>();
        let s = state.settings.get();
        let ui = state.theme.ui;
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
        let body = match self.page {
            Page::Appearance => v_flex()
                .gap_2()
                .child(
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
                        ),
                )
                .child({
                    let names = state.themes.names();
                    let current = state.theme.name.clone();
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
                })
                .child(command::<workspace::DuplicateTheme>(
                    "Duplicate theme",
                    IconName::Copy,
                ))
                .child(command::<workspace::EditTheme>(
                    "Edit theme colors",
                    IconName::Settings2,
                ))
                .child(choice(
                    "Sidebar position",
                    None,
                    "sidebar_position",
                    match s.sidebar_position {
                        ms_config::SidebarPosition::Left => "left",
                        ms_config::SidebarPosition::Right => "right",
                    }
                    .to_owned(),
                    &["left", "right"],
                ))
                .into_any_element(),
            Page::Editor => v_flex()
                .gap_2()
                .child(choice(
                    "Font size",
                    None,
                    "buffer_font_size",
                    s.buffer_font_size.to_string(),
                    FONT_SIZES,
                ))
                .child(choice(
                    "Font family",
                    None,
                    "buffer_font_family",
                    s.buffer_font_family.clone(),
                    FONT_FAMILIES,
                ))
                .child(choice(
                    "Tab width",
                    Some("editor"),
                    "tab_size",
                    s.editor.tab_size.to_string(),
                    &[2, 4, 8],
                ))
                .child(toggle(
                    "AutoSave",
                    Some("editor"),
                    "auto_save",
                    s.editor.auto_save,
                ))
                .child(toggle(
                    "Wrap lines",
                    Some("editor"),
                    "soft_wrap",
                    s.editor.soft_wrap,
                ))
                .child(toggle(
                    "Line numbers",
                    Some("editor"),
                    "line_numbers",
                    s.editor.line_numbers,
                ))
                .child(toggle(
                    "Blink text caret",
                    None,
                    "cursor_blink",
                    s.cursor_blink,
                ))
                .into_any_element(),
            Page::Terminal => v_flex()
                .gap_2()
                .child(toggle(
                    "Allow programs to write to the clipboard (OSC 52)",
                    None,
                    "allow_osc52_write",
                    s.allow_osc52_write,
                ))
                .child(choice(
                    "Font size",
                    None,
                    "terminal_font_size",
                    s.terminal_font_size.to_string(),
                    FONT_SIZES,
                ))
                .child(choice(
                    "Font family",
                    None,
                    "terminal_font_family",
                    s.terminal_font_family.clone(),
                    FONT_FAMILIES,
                ))
                .child(choice(
                    "History (new tabs)",
                    None,
                    "scrollback_lines",
                    s.scrollback_lines.to_string(),
                    &[1000, 10000, 50000, 100000, 1000000],
                ))
                .into_any_element(),
            Page::Shortcuts => self.shortcuts.clone().into_any_element(),
        };
        v_flex()
            .size_full()
            .child(TitleBar::new().child(crate::branding::title("Settings")))
            .child(div().px_5().py_3().child(tabs))
            .child(
                v_flex()
                    .id(("preferences-scroll", self.page as usize))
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
