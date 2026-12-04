//! oriel-settings: the window where the desktop is set: on the left what it can be about, in four
//! groups, with a search over every setting above them; on the right the
//! page chosen, under its name and the tabs it is split into, if it is, in
//! a column no wider than is easy to read. Narrower than 760 pixels, the
//! list on the left is only icons.
//!
//! It is an ordinary program, which ends when its window is closed.
//! `oriel-settings wallpaper` (or `network`, `sound`, `dock`, any page's
//! name, or a tab's: `lock-wallpaper`, `mouse`, `idle`…) opens it there;
//! while one is open, it is asked over its socket (`serve`) to show that
//! page instead, and the one started ends.
//!
//! What it sets is kept elsewhere and followed as it changes (`service`,
//! `system`): the desk's own settings in oriel-config, the wallpapers and
//! what applications may do by xdg-desktop-portal-oriel, the screens and
//! input devices by the compositor, the rest by the system's own services
//! and files.

// The desk's, for opening a folder as the desk opens one.
#[allow(dead_code)]
#[path = "../../src/apps.rs"]
mod apps;
mod kit;
mod lang;
// The desk's, which asks the system's services directly; some of it is
// only the desk's.
#[allow(dead_code)]
#[path = "../../src/machine/mod.rs"]
mod machine;
mod pages;
mod serve;
mod service;
mod system;

use std::cell::{Cell, OnceCell};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use oriel_ipc::client::Client;

use oriel_ui::*;
use oriel_ui_lucide::{
    BATTERY, BELL, BLUETOOTH, CIRCLE_USER, DOCK, GLOBE, INFO, Icon, KEYBOARD, LAYOUT_GRID, MONITOR,
    MOUSE, PALETTE, ROCKET, SEARCH, SEND, SETTINGS as GEAR, SHIELD, STAR, VOLUME_2, WIFI, icon,
};

use kit::{MEDIUM, SEMIBOLD, by, look};
use lang::{Msg, msg, tr};
use serde_json::{Map, json};
use service::Services;

/// The pages there are, in the order of the list.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Network,
    Bluetooth,
    Nearby,
    Displays,
    Sound,
    Keyboard,
    Pointers,
    Power,
    Appearance,
    Dock,
    Workspaces,
    Notifications,
    Users,
    Language,
    Permissions,
    Defaults,
    Autostart,
    About,
}

impl Page {
    const ALL: [Page; 18] = [
        Page::Network,
        Page::Bluetooth,
        Page::Nearby,
        Page::Displays,
        Page::Sound,
        Page::Keyboard,
        Page::Pointers,
        Page::Power,
        Page::Appearance,
        Page::Dock,
        Page::Workspaces,
        Page::Notifications,
        Page::Users,
        Page::Language,
        Page::Permissions,
        Page::Defaults,
        Page::Autostart,
        Page::About,
    ];

    /// What it is called on the command line.
    fn name(self) -> &'static str {
        match self {
            Page::Network => "network",
            Page::Bluetooth => "bluetooth",
            Page::Nearby => "nearby",
            Page::Displays => "monitors",
            Page::Sound => "sound",
            Page::Keyboard => "keyboard",
            Page::Pointers => "pointers",
            Page::Power => "power",
            Page::Appearance => "appearance",
            Page::Dock => "dock",
            Page::Workspaces => "workspaces",
            Page::Notifications => "notifications",
            Page::Users => "users",
            Page::Language => "language",
            Page::Permissions => "permissions",
            Page::Defaults => "defaults",
            Page::Autostart => "autostart",
            Page::About => "about",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Page::Network => tr!("Network"),
            Page::Bluetooth => tr!("Bluetooth and devices"),
            Page::Nearby => tr!("Nearby Share"),
            Page::Displays => tr!("Displays"),
            Page::Sound => tr!("Sound"),
            Page::Keyboard => tr!("Keyboard"),
            Page::Pointers => tr!("Mouse and touchpad"),
            Page::Power => tr!("Power and brightness"),
            Page::Appearance => tr!("Appearance"),
            Page::Dock => tr!("Dock"),
            Page::Workspaces => tr!("Workspaces"),
            Page::Notifications => tr!("Notifications"),
            Page::Users => tr!("Users"),
            Page::Language => tr!("Language and region"),
            Page::Permissions => tr!("App permissions"),
            Page::Defaults => tr!("Default applications"),
            Page::Autostart => tr!("Autostart"),
            Page::About => tr!("About"),
        }
    }

    fn icon(self) -> Icon {
        match self {
            Page::Network => WIFI,
            Page::Bluetooth => BLUETOOTH,
            Page::Nearby => SEND,
            Page::Displays => MONITOR,
            Page::Sound => VOLUME_2,
            Page::Keyboard => KEYBOARD,
            Page::Pointers => MOUSE,
            Page::Power => BATTERY,
            Page::Appearance => PALETTE,
            Page::Dock => DOCK,
            Page::Workspaces => LAYOUT_GRID,
            Page::Notifications => BELL,
            Page::Users => CIRCLE_USER,
            Page::Language => GLOBE,
            Page::Permissions => SHIELD,
            Page::Defaults => STAR,
            Page::Autostart => ROCKET,
            Page::About => INFO,
        }
    }

    /// The tabs it is split into, by their names and titles; none, and it
    /// is one page.
    fn tabs(self) -> &'static [(&'static str, Msg)] {
        match self {
            Page::Displays => &[
                ("output", msg!("Settings")),
                ("layout", msg!("Arrangement")),
            ],
            Page::Keyboard => &[
                ("layouts", msg!("Layouts")),
                ("input-method", msg!("Input method")),
                ("on-screen-keyboard", msg!("On-screen keyboard")),
                ("clipboard", msg!("Clipboard")),
            ],
            Page::Pointers => &[("touchpad", msg!("Touchpad")), ("mouse", msg!("Mouse"))],
            Page::Power => &[("power", msg!("Power")), ("idle", msg!("Idle"))],
            Page::Appearance => &[
                ("style", msg!("Style")),
                ("wallpaper", msg!("Desktop wallpaper")),
                ("lock-wallpaper", msg!("Lock screen wallpaper")),
            ],
            _ => &[],
        }
    }

    /// The title of the group it begins, if it is the first of one.
    fn group(self) -> Option<&'static str> {
        match self {
            Page::Network => Some(tr!("Connectivity")),
            Page::Displays => Some(tr!("Hardware")),
            Page::Appearance => Some(tr!("Personalization")),
            Page::Users => Some(tr!("System")),
            _ => None,
        }
    }
}

/// Where the window is: a page and its tab.
pub type Place = (Page, usize);

/// The place a name on the command line says, a page's or a tab's.
pub fn named(name: &str) -> Option<Place> {
    Page::ALL.iter().find_map(|&page| {
        if page.name() == name {
            return Some((page, 0));
        }
        let tab = page.tabs().iter().position(|(n, _)| *n == name)?;
        Some((page, tab))
    })
}

/// What a search finds: each setting there is a row for, by its title,
/// with the page and the tab it is on. Rows of things that come and go
/// (networks, devices) are not among them.
const SETTINGS: &[(Page, usize, &[Msg])] = &[
    (
        Page::Network,
        0,
        &[
            msg!("Wi-Fi"),
            msg!("Available networks"),
            msg!("Wired network"),
            msg!("WireGuard VPN"),
            msg!("Import WireGuard config…"),
        ],
    ),
    (
        Page::Bluetooth,
        0,
        &[
            msg!("Bluetooth"),
            msg!("My devices"),
            msg!("Available devices"),
            msg!("Other devices"),
        ],
    ),
    (
        Page::Nearby,
        0,
        &[
            msg!("Who can see this device"),
            msg!("Device name"),
            msg!("Received files"),
            msg!("Port"),
        ],
    ),
    (
        Page::Displays,
        0,
        &[
            msg!("Display"),
            msg!("Scale"),
            msg!("Orientation"),
            msg!("Refresh rate"),
            msg!("Primary display"),
            msg!("HDR"),
            msg!("Brightness of white"),
        ],
    ),
    (Page::Displays, 1, &[msg!("Arrangement")]),
    (
        Page::Sound,
        0,
        &[
            msg!("Output device"),
            msg!("Input device"),
            msg!("Volume"),
            msg!("Applications"),
        ],
    ),
    (
        Page::Keyboard,
        0,
        &[
            msg!("Add a layout"),
            msg!("Keys to switch layouts"),
            msg!("Each keyboard"),
        ],
    ),
    (
        Page::Keyboard,
        1,
        &[
            msg!("Input method"),
            msg!("Use oriel's input method"),
            msg!("Direction"),
            msg!("Per page"),
            msg!("Rime's folder"),
        ],
    ),
    (Page::Keyboard, 2, &[msg!("On-screen keyboard")]),
    (Page::Keyboard, 3, &[msg!("Clipboard history")]),
    (
        Page::Pointers,
        0,
        &[
            msg!("Use the touchpad"),
            msg!("Pointer speed"),
            msg!("Acceleration"),
            msg!("Tap to click"),
            msg!("Tap and drag"),
            msg!("Natural scrolling"),
            msg!("Scrolling method"),
            msg!("Ignore touchpad while typing"),
        ],
    ),
    (
        Page::Pointers,
        1,
        &[
            msg!("Pointer speed"),
            msg!("Acceleration"),
            msg!("Natural scrolling"),
            msg!("Left-handed"),
        ],
    ),
    (
        Page::Power,
        0,
        &[
            msg!("Battery"),
            msg!("Power saver"),
            msg!("Balanced"),
            msg!("Performance"),
            msg!("Screen brightness"),
        ],
    ),
    (
        Page::Power,
        1,
        &[
            msg!("Lock the screen"),
            msg!("Turn the screen off"),
            msg!("Suspend on battery"),
            msg!("Suspend when plugged in"),
        ],
    ),
    (
        Page::Appearance,
        0,
        &[msg!("Theme"), msg!("Accent colour"), msg!("Font")],
    ),
    (
        Page::Appearance,
        1,
        &[msg!("Desktop wallpaper"), msg!("Fit")],
    ),
    (Page::Appearance, 2, &[msg!("Lock screen wallpaper")]),
    (Page::Dock, 0, &[msg!("Kept in the Dock")]),
    (Page::Workspaces, 0, &[msg!("Number of workspaces")]),
    (
        Page::Notifications,
        0,
        &[msg!("Do not disturb"), msg!("Clear all notifications")],
    ),
    (
        Page::Users,
        0,
        &[
            msg!("Full name"),
            msg!("User name"),
            msg!("Account picture"),
            msg!("Password"),
            msg!("Account type"),
            msg!("Log in automatically"),
        ],
    ),
    (Page::Language, 0, &[msg!("Language"), msg!("Formats")]),
    (
        Page::Permissions,
        0,
        &[
            msg!("Camera"),
            msg!("Location"),
            msg!("Screenshots without asking"),
            msg!("Run in the background"),
            msg!("Change the wallpaper"),
            msg!("Microphone"),
        ],
    ),
    (
        Page::Defaults,
        0,
        &[
            msg!("Web browser"),
            msg!("Mail"),
            msg!("File manager"),
            msg!("Text editor"),
            msg!("Image viewer"),
            msg!("Video player"),
            msg!("Music player"),
            msg!("PDF reader"),
            msg!("Terminal"),
        ],
    ),
    (
        Page::About,
        0,
        &[
            msg!("Kernel"),
            msg!("Processor"),
            msg!("Memory"),
            msg!("System disk"),
        ],
    ),
];

/// One thing a search found: where it is, what it is called, and the way
/// to it in words.
#[derive(Clone, PartialEq)]
struct Hit {
    place: Place,
    title: String,
    path: String,
}

fn search(query: &str) -> Vec<Hit> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let path = |page: Page, tab: usize| match page.tabs().get(tab) {
        Some((_, t)) if page.tabs().len() > 1 => format!("{} › {}", page.title(), t.text()),
        _ => page.title().to_owned(),
    };
    let pages = Page::ALL
        .iter()
        .filter(|p| p.title().to_lowercase().contains(&query))
        .map(|&p| Hit {
            place: (p, 0),
            title: p.title().to_owned(),
            path: String::new(),
        });
    let rows = SETTINGS
        .iter()
        .flat_map(|&(page, tab, titles)| titles.iter().map(move |t| (page, tab, t.text())));
    let rows = rows
        .filter(|(_, _, t)| t.to_lowercase().contains(&query))
        .map(|(page, tab, t)| Hit {
            place: (page, tab),
            title: t.to_owned(),
            path: path(page, tab),
        });
    pages.chain(rows).take(40).collect()
}

const USAGE: &str = "usage: oriel-settings [PAGE]   shows the window, at a page or tab";

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let page = match args.as_slice() {
        [] => None,
        [page] if named(page).is_some() => Some(page.as_str()),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    let Some(socket) = oriel_ipc::socket_path("settings", "ORIEL_SETTINGS_SOCKET") else {
        eprintln!("oriel-settings: XDG_RUNTIME_DIR is not set");
        return ExitCode::FAILURE;
    };
    if let Some(shown) = show_there(&socket, page) {
        return shown;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime for the socket");
    let listener = match runtime.block_on(oriel_ipc::server::listen(&socket, "oriel-settings")) {
        Ok(listener) => listener,
        // One started at the same moment was quicker.
        Err(error) => {
            return show_there(&socket, page).unwrap_or_else(|| {
                eprintln!("oriel-settings: {}: {error}", socket.display());
                ExitCode::FAILURE
            });
        }
    };
    let ui = UiDispatcher::current();
    std::thread::spawn(move || runtime.block_on(serve::run(listener, ui)));
    open(page);
    let ran = App::new().run();
    let _ = std::fs::remove_file(&socket);
    match ran {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("oriel-settings: no window can be shown: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Asks the window that is open to show `page`, if one is; `None` when
/// none answers.
fn show_there(socket: &Path, page: Option<&str>) -> Option<ExitCode> {
    let mut running = Client::connect(socket).ok()?;
    Some(
        match running.call(json!({"do": "show", "page": page}), Duration::from_secs(5)) {
            Ok(Ok(_)) => ExitCode::SUCCESS,
            Ok(Err(refusal)) => {
                eprintln!("oriel-settings: {refusal}");
                ExitCode::FAILURE
            }
            Err(error) => {
                eprintln!("oriel-settings: {error}");
                ExitCode::FAILURE
            }
        },
    )
}

thread_local! {
    /// The window while it is open.
    static SHOWN: Cell<Option<WindowRef>> = const { Cell::new(None) };
    /// What the window shows, followed while the process runs; and where
    /// it is.
    static KEPT: OnceCell<(Services, Signal<Place>)> = const { OnceCell::new() };
}

/// Shows the window, at `page` (a page's or a tab's name) if one is
/// given: brought forward if it is open, else made.
pub fn open(page: Option<&str>) {
    let (s, chosen) = KEPT.with(|k| {
        *k.get_or_init(|| Scope::root().run(|| (Services::start(), signal((Page::Network, 0)))))
    });
    let place = page.and_then(named);
    if SHOWN.get().is_some_and(|w| w.is_open()) {
        if let Some(place) = place {
            chosen.set(place);
        }
        service::bring_forward();
        return;
    }
    chosen.set(place.unwrap_or((Page::Network, 0)));
    s.error.set(None);
    s.draft.set(Map::new());
    let window = Window::new(tr!("Settings"))
        .app_id("oriel-settings")
        .size(1100.0, 760.0)
        .min_size(560.0, 420.0)
        .background(by(|l| l.page));
    SHOWN.set(Some(open_window(window, move || view(s, chosen))));
}

fn view(s: Services, chosen: Signal<Place>) -> El<kind::Div> {
    pages::follow_look(s);
    let window = current_window();
    let narrow =
        memo(move || window.is_some_and(|w| w.state().size.0 < 760.0 && w.state().size.0 > 0.0));
    let query = signal(String::new());
    let searching = signal(false);

    let back = signal(None::<kit::Way>);
    provide_context(kit::Back(back));
    // Whether anything in it has the focus.
    let focused = Cell::new(false);
    let focused = std::rc::Rc::new(focused);
    let told = focused.clone();
    // Whether what has it is of the page, and the list of pages.
    let in_page = std::rc::Rc::new(Cell::new(false));
    let told_page = in_page.clone();
    let pages = NodeRef::<kind::Scroll>::new();

    row()
        .size(part(1.0), part(1.0))
        .background(by(|l| l.page))
        .on_focus(move |on| told.set(on))
        .on_key(move |k| {
            if let Some(way) = back.get_untracked()
                && goes_back(k, way.form, focused.get())
            {
                (way.go)();
                return true;
            }
            if let Some(to) = moved(k, chosen.get_untracked()) {
                chosen.set(to);
                // What had the focus goes with the page: it is the list's
                // then, and not whatever comes in its place.
                if in_page.get() {
                    pages.focus_next();
                }
                return true;
            }
            if k.ctrl(Keysym::w) {
                if let Some(w) = window {
                    w.close();
                }
                return true;
            }
            if k.ctrl(Keysym::k) {
                searching.set(true);
                return true;
            }
            false
        })
        .child(sidebar(chosen, narrow, query, searching, pages))
        .child(
            scroll()
                .grow()
                .h_full()
                .on_focus(move |on| told_page.set(on))
                .child(
                    col().w_full().items_center().child(
                        col()
                            .w_full()
                            .max_w(kit::COLUMN)
                            .padding(move || {
                                let side = if narrow.get() { 20.0 } else { 40.0 };
                                Edges::new(28.0, side, 48.0, side)
                            })
                            .gap(kit::SECTION_GAP)
                            .child(header(chosen))
                            .child(choose(
                                move || chosen.get(),
                                move |(page, tab)| pages::page(s, page, tab),
                            ))
                            .child(pages::failed(s)),
                    ),
                ),
        )
}

/// Whether a key goes back from a page of a page: Alt+Left, or Escape,
/// which in one with fields to type in first leaves what has the focus.
fn goes_back(k: &Key, form: bool, focused: bool) -> bool {
    let alt = k.mods.alt && !k.mods.ctrl && !k.mods.logo;
    (alt && k.sym == Keysym::Left) || (k.is(Keysym::Escape) && !(form && focused))
}

/// Where a key of the window's goes from a place: Ctrl+Tab to the next of
/// the page's tabs, Ctrl+Page Down to the next page, with Shift and Page Up
/// to the one before; the tabs go round, the pages do not.
fn moved(k: &Key, (page, tab): Place) -> Option<Place> {
    let tabs = page.tabs().len();
    let pages = Page::ALL.len();
    let at = Page::ALL.iter().position(|&p| p == page)?;
    if k.ctrl(Keysym::ISO_Left_Tab) || k.ctrl(Keysym::Tab) && k.mods.shift {
        (tabs > 1).then(|| (page, (tab + tabs - 1) % tabs))
    } else if k.ctrl(Keysym::Tab) {
        (tabs > 1).then(|| (page, (tab + 1) % tabs))
    } else if k.ctrl(Keysym::Page_Down) {
        (at + 1 < pages).then(|| (Page::ALL[at + 1], 0))
    } else if k.ctrl(Keysym::Page_Up) {
        (at > 0).then(|| (Page::ALL[at - 1], 0))
    } else {
        None
    }
}

/// The name of the page and its tabs.
fn header(chosen: Signal<Place>) -> El<kind::Div> {
    col()
        .gap(20.0)
        .child(kit::page_title(move || chosen.get().0.title().to_owned()))
        .child(choose(
            move || chosen.get().0,
            move |page| {
                let tabs = page.tabs();
                (!tabs.is_empty()).then(|| {
                    row()
                        .gap(24.0)
                        .focus_group(FocusGroup::horizontal())
                        .children(tabs.iter().enumerate().map(move |(i, (_, title))| {
                            let on = move || chosen.get() == (page, i);
                            col()
                                .gap(6.0)
                                .focus_default(on)
                                .on_key(move |k| {
                                    if let Some(to) = kit::step(k, kit::ACROSS, i, tabs.len()) {
                                        chosen.set((page, to));
                                    }
                                    // The focus goes there by itself.
                                    false
                                })
                                .on_click(move |_| chosen.set((page, i)))
                                .child(
                                    text(title.text())
                                        .font_size(14.0)
                                        .font_weight(move || if on() { SEMIBOLD } else { MEDIUM })
                                        .color(move || {
                                            let l = look();
                                            if on() { l.text } else { l.text2 }
                                        }),
                                )
                                .child(div().h(2.0).radius(1.0).background(move || {
                                    if on() {
                                        look().accent
                                    } else {
                                        Color::TRANSPARENT
                                    }
                                }))
                        }))
                })
            },
        ))
}

/// The list of pages in their groups, with the search over it; or, while
/// something is searched for, what was found.
fn sidebar(
    chosen: Signal<Place>,
    narrow: Memo<bool>,
    query: Signal<String>,
    searching: Signal<bool>,
    pages: NodeRef<kind::Scroll>,
) -> El<kind::Div> {
    let slim = memo(move || narrow.get() && !searching.get());
    let found = memo(move || search(&query.get()));
    // Which of them Enter goes to: Up and Down in the search box change it.
    let picked = signal(0usize);
    effect(move || {
        query.with(|_| ());
        picked.set(0);
    });
    let go = move |place: Place| {
        query.set(String::new());
        searching.set(false);
        chosen.set(place);
    };
    col()
        .w(move || if slim.get() { 64.0 } else { 256.0 })
        .no_shrink()
        .h_full()
        .gap(16.0)
        .padding(move || {
            let m = if slim.get() { 8.0 } else { 12.0 };
            Edges::new(m, m, 16.0, m)
        })
        .background(by(|l| l.sidebar))
        .child(
            row()
                .h(32.0)
                .items_center()
                .gap(8.0)
                .padding(move || Edges::new(0.0, 0.0, 0.0, if slim.get() { 15.0 } else { 10.0 }))
                .child(icon(GEAR).size(18.0, 18.0).tint(by(|l| l.text2)))
                .child(show(
                    move || !slim.get(),
                    || {
                        text(tr!("Settings"))
                            .font_size(13.0)
                            .font_weight(SEMIBOLD)
                            .color(by(|l| l.text2))
                    },
                )),
        )
        .child(choose(
            move || slim.get(),
            move |slim| {
                if slim {
                    return div()
                        .h(36.0)
                        .center()
                        .radius(8.0)
                        .hover(|l| l.background(look().hover))
                        .on_click(move |_| searching.set(true))
                        .child(icon(SEARCH).size(18.0, 18.0).tint(by(|l| l.text3)))
                        .any();
                }
                let input = NodeRef::new();
                effect(move || {
                    if searching.get() {
                        input.focus();
                    }
                });
                row()
                    .h(36.0)
                    .items_center()
                    .gap(8.0)
                    .padding(Edges::new(0.0, 8.0, 0.0, 10.0))
                    .radius(8.0)
                    .background(by(|l| l.card))
                    .border(1.0, by(|l| l.border))
                    .child(icon(SEARCH).size(16.0, 16.0).tint(by(|l| l.text3)))
                    .child(
                        input_box(query)
                            .node_ref(input)
                            .grow()
                            .on_focus(move |on| {
                                if !on && query.with_untracked(String::is_empty) {
                                    searching.set(false);
                                }
                            })
                            .on_key(move |k| {
                                if k.is(Keysym::Return) {
                                    let hit = picked.get_untracked();
                                    if let Some(hit) = found.get_untracked().get(hit) {
                                        go(hit.place);
                                    }
                                    return true;
                                }
                                let n = found.with_untracked(Vec::len);
                                let up_or_down = k.is(Keysym::Up) || k.is(Keysym::Down);
                                if let Some(to) = kit::step(k, kit::DOWN, picked.get_untracked(), n)
                                    .filter(|_| up_or_down)
                                {
                                    picked.set(to);
                                    return true;
                                }
                                if k.is(Keysym::Escape) {
                                    if query.with_untracked(String::is_empty) {
                                        input.blur();
                                    }
                                    query.set(String::new());
                                    return true;
                                }
                                false
                            }),
                    )
                    .any()
            },
        ))
        .child(scroll().node_ref(pages).grow().child(choose(
            move || query.with(|q| q.trim().is_empty()),
            move |plain| {
                if plain {
                    places(chosen, slim).any()
                } else {
                    hits(found, picked, go).any()
                }
            },
        )))
}

/// A text box for the search, its words in the look of the rows' words.
fn input_box(value: Signal<String>) -> El<kind::Input> {
    input(value)
        .on_change(move |v| value.set(v))
        .font_size(13.0)
        .placeholder(tr!("Search settings"))
}

/// The pages, under the titles of their groups.
fn places(chosen: Signal<Place>, slim: Memo<bool>) -> El<kind::Div> {
    col()
        .gap(2.0)
        .focus_group(FocusGroup::vertical())
        .children(Page::ALL.map(|page| {
            let on = move || chosen.get().0 == page;
            let group = page.group().map(|title| {
                choose(
                    move || slim.get(),
                    move |slim| {
                        if slim {
                            div()
                                .h(1.0)
                                .margin(Edges::new(6.0, 4.0, 6.0, 4.0))
                                .background(by(|l| l.border))
                                .any()
                        } else {
                            text(title)
                                .font_size(12.0)
                                .font_weight(SEMIBOLD)
                                .color(by(|l| l.text3))
                                .padding(Edges::new(
                                    if page == Page::Network { 0.0 } else { 14.0 },
                                    10.0,
                                    6.0,
                                    10.0,
                                ))
                                .any()
                        }
                    },
                )
            });
            col().children(group).child(
                row()
                    .h(36.0)
                    .items_center()
                    .gap(12.0)
                    .padding(move || {
                        Edges::new(0.0, 10.0, 0.0, if slim.get() { 13.0 } else { 10.0 })
                    })
                    .radius(8.0)
                    .background(move || {
                        if on() {
                            look().accent_subtle
                        } else {
                            Color::TRANSPARENT
                        }
                    })
                    .hover(|l| l.background(look().hover))
                    .tooltip(move || {
                        if slim.get() {
                            page.title().to_owned()
                        } else {
                            String::new()
                        }
                    })
                    // Where Tab comes into the list.
                    .focus_default(on)
                    .on_click(move |_| chosen.set((page, 0)))
                    .child(icon(page.icon()).size(18.0, 18.0).tint(move || {
                        if on() {
                            look().accent_text
                        } else {
                            look().text2
                        }
                    }))
                    .child(show(
                        move || !slim.get(),
                        move || {
                            text(page.title())
                                .font_size(14.0)
                                .font_weight(move || if on() { SEMIBOLD } else { MEDIUM })
                                .color(move || {
                                    if on() {
                                        look().accent_text
                                    } else {
                                        look().text
                                    }
                                })
                                .nowrap()
                        },
                    )),
            )
        }))
}

/// What a search found, each with the way to it; the one Enter goes to
/// from the search box, `picked`, is lit and in view.
fn hits(
    found: Memo<Vec<Hit>>,
    picked: Signal<usize>,
    go: impl Fn(Place) + Copy + 'static,
) -> El<kind::Div> {
    let list = col().gap(2.0).focus_group(FocusGroup::vertical());
    list.child(dynamic(move || {
        let all = found.get();
        if all.is_empty() {
            return vec![
                text(tr!("Nothing found"))
                    .font_size(13.0)
                    .color(by(|l| l.text3))
                    .padding(Edges::new(0.0, 10.0, 0.0, 10.0))
                    .any(),
            ];
        }
        all.into_iter()
            .enumerate()
            .map(|(i, hit)| {
                let place = hit.place;
                let me = NodeRef::new();
                effect(move || {
                    if picked.get() == i && i > 0 {
                        me.scroll_into_view();
                    }
                });
                col()
                    .node_ref(me)
                    .background(move || {
                        if picked.get() == i {
                            look().hover
                        } else {
                            Color::TRANSPARENT
                        }
                    })
                    .focus_default(move || picked.get() == i)
                    .padding(Edges::from((8.0, 10.0)))
                    .radius(8.0)
                    .hover(|l| l.background(look().hover))
                    .on_click(move |_| go(place))
                    .child(text(hit.title).font_size(14.0).font_weight(MEDIUM))
                    .children((!hit.path.is_empty()).then(|| kit::caption(hit.path)))
                    .any()
            })
            .collect()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use oriel_ui::Mods;

    #[test]
    fn the_window_s_keys_go_through_tabs_and_pages() {
        let go = |sym, shift, from| {
            let mods = Mods {
                ctrl: true,
                shift,
                ..Mods::default()
            };
            let text = String::new();
            moved(&Key { sym, text, mods }, from)
        };
        let tabs = Page::Keyboard.tabs().len();
        assert_eq!(
            go(Keysym::Tab, false, (Page::Keyboard, tabs - 1)),
            Some((Page::Keyboard, 0))
        );
        assert_eq!(
            go(Keysym::ISO_Left_Tab, true, (Page::Keyboard, 0)),
            Some((Page::Keyboard, tabs - 1))
        );
        assert_eq!(go(Keysym::Tab, false, (Page::Network, 0)), None);
        let last = Page::ALL[Page::ALL.len() - 1];
        assert_eq!(go(Keysym::Page_Down, false, (last, 0)), None);
        assert_eq!(
            go(Keysym::Page_Down, false, (Page::ALL[0], 0)),
            Some((Page::ALL[1], 0))
        );
        assert_eq!(go(Keysym::Page_Up, false, (Page::ALL[0], 0)), None);
    }

    #[test]
    fn escape_and_alt_left_go_back() {
        let key = |sym, alt| Key {
            sym,
            text: String::new(),
            mods: Mods {
                alt,
                ..Mods::default()
            },
        };
        for (form, focused) in [(false, false), (false, true), (true, false), (true, true)] {
            assert!(goes_back(&key(Keysym::Left, true), form, focused));
            assert!(!goes_back(&key(Keysym::Left, false), form, focused));
        }
        let escape = key(Keysym::Escape, false);
        assert!(goes_back(&escape, false, true));
        assert!(!goes_back(&escape, true, true), "it leaves the field first");
        assert!(goes_back(&escape, true, false));
    }
}
