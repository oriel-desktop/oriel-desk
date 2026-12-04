//! The tray: the icons programs keep there (StatusNotifierItem), near the
//! right end of the bar, folded away behind an arrow
//! until it is pressed, when they slide out from behind it in a
//! faint bubble of the accent that grows out with them. Out, they fold
//! away by themselves five seconds after the pointer was last on them,
//! unless the menu of one is out; a new one coming brings them all out,
//! to fold away three seconds after (those there in the first moments
//! after the desk starts are not new). Each is a round button. A
//! click is the program's to answer (or opens its menu, for one that is
//! only a menu); the middle button is its second action; the right one
//! opens its menu, drawn here as the dock's are; the wheel is passed on.
//! Resting on one shows its name. Those that say they are of no interest
//! for now (`Passive`) are not shown.
//!
//! What there is comes from `bus`, on a thread of its own; here it is
//! signals the view follows.

mod bus;
mod menu;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use oriel_ui::*;
use oriel_ui_lucide::{CHEVRON_LEFT, CHEVRON_RIGHT, icon};
use tokio::sync::mpsc::UnboundedSender;

use crate::icons;
use crate::lang::tr;
use crate::look::look;
use crate::parts::{Mark, bar_button, label};

/// What an item shows.
#[derive(Debug, Clone, PartialEq)]
pub enum Icon {
    None,
    /// A name in the icon theme, or first in a directory of the item's
    /// own.
    Named {
        name: String,
        theme: Option<String>,
    },
    /// Pixels of its own, RGBA.
    Pixels {
        width: u32,
        height: u32,
        rgba: Arc<[u8]>,
    },
}

/// An item in the tray.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// Who it is on the bus and its path, together.
    pub key: String,
    /// Its name, as its tool tip or title says.
    pub tip: String,
    pub passive: bool,
    pub icon: Icon,
    /// A click is to open its menu rather than to do anything.
    pub only_menu: bool,
    /// It has a menu over DBusMenu.
    pub menu: bool,
}

/// A line of an item's menu.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub separator: bool,
    pub mark: Mark,
    /// It opens a menu of its own, of `children`.
    pub submenu: bool,
    pub children: Vec<Entry>,
}

/// What the bus's thread tells.
pub enum News {
    Item(Item),
    Gone(String),
    /// An item's menu changed: what of it shows is asked for again.
    Menu(String),
    /// The menu asked for (`Ask::Layout`).
    Layout {
        asked: u64,
        entries: Vec<Entry>,
    },
}

/// What the user does, for the bus's thread to pass on.
pub enum Ask {
    Activate(String),
    Secondary(String),
    Context(String),
    Scroll {
        key: String,
        delta: i32,
    },
    Layout {
        asked: u64,
        key: String,
    },
    /// A menu inside the menu is about to show.
    Opened {
        key: String,
        id: i32,
    },
    Clicked {
        key: String,
        id: i32,
    },
}

#[derive(Clone)]
struct Tray {
    items: Signal<Vec<Item>>,
    /// How many times each item's menu changed, for menus open to ask
    /// for it again.
    changes: Signal<HashMap<String, u64>>,
    asks: UnboundedSender<Ask>,
}

thread_local! {
    static TRAY: OnceCell<Tray> = const { OnceCell::new() };
    /// Menus asked for and not yet answered, by number.
    static ASKED: RefCell<HashMap<u64, Signal<Option<Vec<Entry>>>>> = RefCell::default();
    static NEXT: Cell<u64> = const { Cell::new(0) };
}

fn tray() -> Tray {
    TRAY.with(|t| t.get().expect("tray::start was called").clone())
}

fn ask(a: Ask) {
    let _ = tray().asks.send(a);
}

/// Starts the bus's thread. Called once, before anything asks.
pub fn start() {
    let items = signal(Vec::new());
    let changes = signal(HashMap::new());
    let ui = UiDispatcher::current();
    let asks = bus::start(move |news| ui.post(move || heard(news)));
    TRAY.with(|t| {
        let _ = t.set(Tray {
            items,
            changes,
            asks,
        });
    });
}

fn heard(news: News) {
    let t = tray();
    match news {
        News::Item(item) => {
            t.items
                .update(|all| match all.iter_mut().find(|i| i.key == item.key) {
                    Some(old) => *old = item,
                    None => all.push(item),
                })
        }
        News::Gone(key) => t.items.update(|all| all.retain(|i| i.key != key)),
        News::Menu(key) => t.changes.update(|c| *c.entry(key).or_default() += 1),
        News::Layout { asked, entries } => {
            if let Some(menu) = ASKED.with(|a| a.borrow_mut().remove(&asked)) {
                menu.set(Some(entries));
            }
        }
    }
}

/// An item's menu, asked for now and again whenever it changes: `None`
/// until it is answered.
fn layout(key: String) -> Signal<Option<Vec<Entry>>> {
    let menu = signal(None);
    let changes = tray().changes;
    effect(move || {
        changes.with(|c| c.get(&key).copied());
        let asked = NEXT.with(|n| {
            n.set(n.get() + 1);
            n.get()
        });
        ASKED.with(|a| a.borrow_mut().insert(asked, menu));
        ask(Ask::Layout {
            asked,
            key: key.clone(),
        });
    });
    menu
}

/// How wide a button is, and the room between two.
const BUTTON: f32 = 32.0;
const GAP: f32 = 4.0;

/// The icons, folded away behind their arrow.
pub fn view() -> Show {
    let t = tray();
    let keys = memo(move || {
        t.items.with(|all| {
            all.iter()
                .filter(|i| !i.passive)
                .map(|i| i.key.clone())
                .collect::<Vec<_>>()
        })
    });
    let open = signal(false);
    // Whether they came out by themselves, for a new one.
    let by_itself = signal(false);
    let over = signal(false);
    // Whether the menu of one of them is out.
    let menu_out = signal(false);

    // Out and left alone, they fold away after a while; the count is
    // started anew whenever any of that changes, or `again` is touched.
    let again = signal(0u32);
    let round = signal(0u64);
    effect(move || {
        again.get();
        let at = round.get_untracked() + 1;
        round.set(at);
        if open.get() && !over.get() && !menu_out.get() {
            let wait = if by_itself.get_untracked() { 3 } else { 5 };
            spawn_local(async move {
                sleep(Duration::from_secs(wait)).await;
                if round.get_untracked() == at {
                    open.set(false);
                }
            })
            .detach();
        }
    });

    // A new one brings them out, once the first moments are over.
    let settled = signal(false);
    spawn_local(async move {
        sleep(Duration::from_secs(3)).await;
        settled.set(true);
    })
    .detach();
    let known = Rc::new(RefCell::new(Vec::<String>::new()));
    effect(move || {
        let now = keys.get();
        let new = now.iter().any(|k| !known.borrow().contains(k));
        *known.borrow_mut() = now;
        if new && settled.get_untracked() {
            if !open.get_untracked() {
                by_itself.set(true);
            }
            open.set(true);
            again.update(|n| *n += 1);
        }
    });

    let shown = animate(move || if open.get() { 1.0 } else { 0.0 }, Curve::ms(300));
    let count = memo(move || keys.with(Vec::len));
    show(
        move || count.get() > 0,
        move || {
            row()
                .items_center()
                .radius(BUTTON / 2.0)
                // Gone while they are folded away, so that the arrow
                // alone looks as it did.
                .background(move || look().accent.alpha(0.2 * shown.get()))
                .on_hover(move |on| over.set(on))
                .child(icons(keys, count, shown, menu_out))
                .child(arrow(open, by_itself))
        },
    )
}

/// As much of the icons as has slid out (`shown`, from 0 to 1): they
/// keep to the far end of what shows, so that as it grows they come out
/// from behind the arrow, and go back behind it as it shrinks.
fn icons(
    keys: Memo<Vec<String>>,
    count: Memo<usize>,
    shown: Signal<f32>,
    menu_out: Signal<bool>,
) -> El<kind::Div> {
    let full = move || count.get() as f32 * (BUTTON + GAP);
    row()
        .h(BUTTON)
        .justify_end()
        .clip()
        .w(move || (full() * shown.get()).round())
        .opacity(move || shown.get())
        .child(
            row()
                .no_shrink()
                .gap(GAP)
                .padding(Edges::new(0.0, GAP, 0.0, 0.0))
                .child(for_each(
                    move || keys.get(),
                    String::clone,
                    move |key| button(key, menu_out),
                )),
        )
}

/// What brings them out or puts them back, pointing the way they go.
fn arrow(open: Signal<bool>, by_itself: Signal<bool>) -> El<kind::Div> {
    let hovered = signal(false);
    div()
        .size(BUTTON, BUTTON)
        .radius(BUTTON / 2.0)
        .center()
        .color(move || look().menu_text)
        .background(move || look().button)
        .hover(|l| l.background(look().bar_hover))
        .active(|l| l.background(look().button_hover))
        .on_hover(move |on| hovered.set(on))
        .on_click(move |_| {
            by_itself.set(false);
            open.update(|o| *o = !*o);
        })
        .popup(label(hovered, move || {
            if open.get() {
                tr!("Hide tray icons")
            } else {
                tr!("Show tray icons")
            }
            .to_owned()
        }))
        .child(dynamic(move || {
            let glyph = if open.get() {
                CHEVRON_RIGHT
            } else {
                CHEVRON_LEFT
            };
            icon(glyph).size(16.0, 16.0).symbolic()
        }))
}

/// The picture of an icon, twenty pixels square; one of the theme's
/// symbolic ones in the colour of the text, as the theme means it.
fn picture(icon: Memo<Option<Icon>>) -> El<kind::Fragment> {
    let symbolic = memo(move || {
        icon.with(|i| matches!(i, Some(Icon::Named { name, .. }) if name.ends_with("-symbolic")))
    });
    let shown = memo(move || match icon.get() {
        Some(Icon::Named { name, theme }) => icons::path_in(&name, theme.as_deref())
            .or_else(|| icons::path("application-x-executable"))
            .map(Image::from),
        Some(Icon::Pixels {
            width,
            height,
            rgba,
        }) => Some(Image::rgba(width, height, rgba)),
        _ => None,
    });
    let img = move || {
        image(move || {
            shown
                .get()
                .unwrap_or_else(|| Image::rgba(0, 0, Vec::<u8>::new()))
        })
        .size(20.0, 20.0)
        .contain()
    };
    choose(
        move || symbolic.get(),
        move |symbolic| match symbolic {
            true => img().symbolic().any(),
            false => img().any(),
        },
    )
}

fn button(key: String, menu_out: Signal<bool>) -> El<kind::Div> {
    let t = tray();
    let item = {
        let key = key.clone();
        memo(move || {
            t.items
                .with(|all| all.iter().find(|i| i.key == key).cloned())
        })
    };
    let icon = memo(move || item.with(|i| i.as_ref().map(|i| i.icon.clone())));
    let hovered = signal(false);
    let menu_open = signal(false);
    let label_open = signal(false);
    effect(move || label_open.set(hovered.get() && !menu_open.get()));
    // One menu is out at a time: whichever last opened or closed says.
    effect(move || menu_out.set(menu_open.get()));
    let tip = move || item.with(|i| i.as_ref().map(|i| i.tip.clone()).unwrap_or_default());
    let (left, middle, right, held, wheel, inside) = (
        key.clone(),
        key.clone(),
        key.clone(),
        key.clone(),
        key.clone(),
        key,
    );
    // The right button's menu: the item's own, or the item asked for one.
    let context = move |key: &str| match item.get_untracked() {
        Some(i) if i.menu => menu_open.set(true),
        Some(_) => ask(Ask::Context(key.to_owned())),
        None => {}
    };
    bar_button(move || menu_open.get())
        .w(BUTTON)
        .padding(0.0)
        .no_shrink()
        .on_hover(move |over| hovered.set(over))
        .on_click(move |_| match item.get_untracked() {
            Some(i) if i.only_menu && i.menu => menu_open.set(true),
            Some(_) => ask(Ask::Activate(left.clone())),
            None => {}
        })
        .on_middle_click(move |_| ask(Ask::Secondary(middle.clone())))
        .on_right_click(move |_| context(&right))
        // Held, as a finger has no right button.
        .on_long_press(move |_| context(&held))
        .on_wheel(move |w| {
            // Up is more, and a wheel's notch is 120, as Qt's angle
            // deltas, which items expect, have it; the touchpad goes as
            // far for every fifteen pixels.
            let notches = if w.notches.y != 0.0 {
                w.notches.y
            } else {
                w.delta.y / 15.0
            };
            let delta = (-notches * 120.0).round() as i32;
            if delta != 0 {
                ask(Ask::Scroll {
                    key: wheel.clone(),
                    delta,
                });
            }
            true
        })
        .popup(label(label_open, tip))
        .popup(
            Popup::menu(menu_open, move || menu::menu(inside.clone(), menu_open))
                .placement(Placement::AboveCentered),
        )
        .child(picture(icon))
}
