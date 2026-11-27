// THROWAWAY SPIKE: gpui-kit dock + code editor + alacritty_terminal panel.
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use alacritty_terminal::{
    event::{Event, EventListener, WindowSize},
    event_loop::{EventLoop, EventLoopSender, Msg, Notifier},
    grid::Dimensions,
    sync::FairMutex,
    term::{Config, Term, cell::Flags},
    tty::{self, Options},
    vte::ansi::{Color as AColor, NamedColor},
};
use gpui_kit::component::{
    dock::{DockArea, DockLayout, DockSkin, PanelHandle, PanelEvent},
    dock::Panel as _,
    input::{Editor, EditorState},
};
use gpui_kit::*;

const COLS: usize = 100;
const ROWS: usize = 30;

// ---------------- Editor panel ----------------
struct EditorPanel {
    state: Entity<EditorState>,
    focus: FocusHandle,
}

impl EditorPanel {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let path = std::env::var("BIG_FILE").unwrap_or_else(|_| {
            let home = std::env::var("HOME").unwrap();
            glob_state_rs(&home)
        });
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| format!("// cannot read {path}: {e}"));
        eprintln!("editor: loaded {path} ({} lines)", text.lines().count());
        let state = cx.new(|cx| {
            let mut s = EditorState::new(window, cx).language("rust");
            s.set_value(text, window, cx);
            s
        });
        Self { state, focus: cx.focus_handle() }
    }
}

fn glob_state_rs(home: &str) -> String {
    let base = format!("{home}/.cargo/registry/src");
    for reg in std::fs::read_dir(&base).into_iter().flatten().flatten() {
        let p = reg.path().join("gpui-base-0.11.0/src/input/base/state.rs");
        if p.exists() {
            return p.to_string_lossy().into_owned();
        }
    }
    "src/main.rs".into()
}

impl EventEmitter<PanelEvent> for EditorPanel {}
impl Focusable for EditorPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl gpui_kit::base::dock::Panel for EditorPanel {
    fn panel_name(&self) -> &'static str {
        "EditorPanel"
    }
}
impl gpui_kit::component::dock::Panel for EditorPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some("editor".into())
    }
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        "editor.rs"
    }
}
impl Render for EditorPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(Editor::new(&self.state).h_full())
    }
}

// ---------------- Terminal panel ----------------
#[derive(Clone)]
struct Listener {
    dirty: Arc<AtomicBool>,
    sender: Arc<std::sync::Mutex<Option<EventLoopSender>>>,
}
impl EventListener for Listener {
    fn send_event(&self, ev: Event) {
        match ev {
            Event::PtyWrite(s) => {
                if let Some(tx) = self.sender.lock().unwrap().as_ref() {
                    let _ = tx.send(Msg::Input(s.into_bytes().into()));
                }
            }
            Event::Wakeup | Event::Title(_) | Event::ChildExit(_) | Event::Exit => {
                self.dirty.store(true, Ordering::Relaxed)
            }
            _ => {}
        }
    }
}

struct Size(usize, usize);
impl Dimensions for Size {
    fn total_lines(&self) -> usize { self.1 }
    fn screen_lines(&self) -> usize { self.1 }
    fn columns(&self) -> usize { self.0 }
}

struct TerminalPanel {
    term: Arc<FairMutex<Term<Listener>>>,
    notifier: Notifier,
    focus: FocusHandle,
}

impl TerminalPanel {
    fn new(cx: &mut Context<Self>) -> Self {
        let dirty = Arc::new(AtomicBool::new(true));
        let listener = Listener { dirty: dirty.clone(), sender: Default::default() };
        let term = Arc::new(FairMutex::new(Term::new(Config::default(), &Size(COLS, ROWS), listener.clone())));
        let ws = WindowSize { num_lines: ROWS as u16, num_cols: COLS as u16, cell_width: 8, cell_height: 18 };
        let mut opts = Options::default();
        opts.env.insert("TERM".into(), "xterm-256color".into());
        opts.env.insert("COLORTERM".into(), "truecolor".into());
        let pty = tty::new(&opts, ws, 0).expect("pty");
        let el = EventLoop::new(term.clone(), listener.clone(), pty, false, false).expect("event loop");
        let tx = el.channel();
        *listener.sender.lock().unwrap() = Some(tx.clone());
        el.spawn();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(8)).await;
                if dirty.swap(false, Ordering::Relaxed) {
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }
        })
        .detach();
        Self { term, notifier: Notifier(tx), focus: cx.focus_handle() }
    }

    fn send(&self, bytes: Vec<u8>) {
        use alacritty_terminal::event::Notify;
        self.notifier.notify(bytes);
    }
}

fn named_rgb(n: u8, dim_fg: bool) -> Hsla {
    const P: [u32; 16] = [
        0x1d1f21, 0xcc6666, 0xb5bd68, 0xf0c674, 0x81a2be, 0xb294bb, 0x8abeb7, 0xc5c8c6, 0x969896, 0xd54e53, 0xb9ca4a, 0xe7c547,
        0x7aa6da, 0xc397d8, 0x70c0b1, 0xeaeaea,
    ];
    let _ = dim_fg;
    rgb(P[n as usize & 15]).into()
}

fn color(c: AColor, is_fg: bool) -> Hsla {
    match c {
        AColor::Spec(r) => rgb(((r.r as u32) << 16) | ((r.g as u32) << 8) | r.b as u32).into(),
        AColor::Indexed(i) if i < 16 => named_rgb(i, false),
        AColor::Indexed(i) if i >= 232 => {
            let v = 8 + (i as u32 - 232) * 10;
            rgb((v << 16) | (v << 8) | v).into()
        }
        AColor::Indexed(i) => {
            let i = i as u32 - 16;
            let f = |x: u32| if x == 0 { 0 } else { 55 + x * 40 };
            rgb((f(i / 36) << 16) | (f((i / 6) % 6) << 8) | f(i % 6)).into()
        }
        AColor::Named(n) => match n {
            NamedColor::Foreground | NamedColor::BrightForeground => rgb(0xc5c8c6).into(),
            NamedColor::Background => rgb(0x1d1f21).into(),
            NamedColor::Cursor => rgb(0xffffff).into(),
            n if (n as usize) < 16 => named_rgb(n as u8, false),
            _ => if is_fg { rgb(0xc5c8c6).into() } else { rgb(0x1d1f21).into() },
        },
    }
}

impl EventEmitter<PanelEvent> for TerminalPanel {}
impl Focusable for TerminalPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl gpui_kit::base::dock::Panel for TerminalPanel {
    fn panel_name(&self) -> &'static str {
        "TerminalPanel"
    }
}
impl gpui_kit::component::dock::Panel for TerminalPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some("terminal".into())
    }
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        "terminal"
    }
}

impl Render for TerminalPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Build rows of (text, fg, bg) runs from the alacritty grid.
        let mut rows: Vec<Vec<(String, Hsla, Option<Hsla>)>> = vec![Vec::new(); ROWS];
        {
            let term = self.term.lock();
            let content = term.renderable_content();
            let cur = content.cursor.point;
            for ic in content.display_iter {
                let row = ic.point.line.0;
                if row < 0 || row as usize >= ROWS || ic.cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                let mut fg = color(ic.cell.fg, true);
                let mut bg = color(ic.cell.bg, false);
                if ic.cell.flags.contains(Flags::INVERSE) {
                    std::mem::swap(&mut fg, &mut bg);
                }
                let is_default_bg = matches!(ic.cell.bg, AColor::Named(NamedColor::Background));
                let mut bgo = if is_default_bg { None } else { Some(bg) };
                if ic.point == cur {
                    bgo = Some(rgb(0xc5c8c6).into());
                    fg = rgb(0x1d1f21).into();
                }
                let r = &mut rows[row as usize];
                match r.last_mut() {
                    Some((s, f, b)) if *f == fg && *b == bgo => s.push(ic.cell.c),
                    _ => r.push((ic.cell.c.to_string(), fg, bgo)),
                }
            }
        }
        let focus = self.focus.clone();
        div()
            .id("term")
            .track_focus(&focus)
            .size_full()
            .bg(rgb(0x1d1f21))
            .font_family("monospace")
            .text_size(px(14.))
            .text_color(rgb(0xc5c8c6))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                window.focus(&this.focus, cx);
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, _| {
                let k = &ev.keystroke;
                let m = &k.modifiers;
                let bytes: Option<Vec<u8>> = match k.key.as_str() {
                    "enter" => Some(b"\r".to_vec()),
                    "backspace" => Some(vec![0x7f]),
                    "tab" => Some(b"\t".to_vec()),
                    "escape" => Some(vec![0x1b]),
                    "up" => Some(b"\x1b[A".to_vec()),
                    "down" => Some(b"\x1b[B".to_vec()),
                    "right" => Some(b"\x1b[C".to_vec()),
                    "left" => Some(b"\x1b[D".to_vec()),
                    key if m.control && key.len() == 1 => Some(vec![key.as_bytes()[0] & 0x1f]),
                    _ => k.key_char.as_ref().map(|s| s.clone().into_bytes()),
                };
                if let Some(b) = bytes {
                    this.send(b);
                }
            }))
            .children(rows.into_iter().map(|runs| {
                div().flex().flex_row().h(px(18.)).whitespace_nowrap().children(runs.into_iter().map(|(s, fg, bg)| {
                    let mut d = div().text_color(fg).child(s);
                    if let Some(bg) = bg {
                        d = d.bg(bg);
                    }
                    d
                }))
            }))
    }
}

// ---------------- Root ----------------
struct Shell {
    dock: Entity<DockArea>,
}
impl Render for Shell {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.dock.clone())
    }
}

fn main() {
    gpui_kit::application().run(|cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            let editor = cx.new(|cx| EditorPanel::new(window, cx));
            let term = cx.new(|cx| TerminalPanel::new(cx));
            let dock = cx.new(|cx| DockArea::new("main", Some(1), window, cx).with_renderer(DockSkin::new(cx)));
            dock.update(cx, |dock, cx| {
                // horizontal split: [tabs(editor, terminal)] | [tabs(terminal-2 placeholder)] kept simple
                let layout = DockLayout::h_split().child(
                    DockLayout::tabs()
                        .panel_view(Arc::new(PanelHandle::new(editor)), cx)
                        .panel_view(Arc::new(PanelHandle::new(term)), cx),
                    None,
                );
                dock.set_center(layout, window, cx);
            });
            cx.new(|_| Shell { dock })
        })
        .expect("open window");
        cx.activate(true);
    });
}
