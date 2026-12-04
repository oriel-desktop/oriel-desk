//! The drawer of applications: an icon at the start of the dock that,
//! clicked, opens a box floating over it with every application the
//! desktop knows of (those whose entries ask to be shown), by name, in
//! rows, and a field over them to look for one in.
//!
//! It is a popup of the dock that takes the pointer and the keyboard, so
//! what is typed goes into the field at once; a click outside it or
//! Escape puts it away, as does starting an application. Typing keeps
//! those whose name, entry or program has what was typed in it, those
//! that begin with it first; the arrows move the choice through them,
//! Enter starts the one chosen, and the right button offers to keep one
//! in the dock.

use oriel_ui::*;
use oriel_ui_lucide::{SEARCH, icon};

use super::tile::slot;
use crate::apps::{self, Entry};
use crate::compositor;
use crate::icons;
use crate::lang::tr;
use crate::look::look;
use crate::parts::{Mark, item, label, menu_box, panel_box, separator};
use crate::pinned;

/// How many applications a row has, and the room each takes.
const COLUMNS: usize = 6;
const CELL_W: f32 = 104.0;
const CELL_H: f32 = 100.0;
/// How many rows show at once; the rest scroll.
const ROWS: f32 = 4.0;
const APP_ICON: f32 = 52.0;

/// The icon in the dock that opens the drawer.
pub fn tile() -> El<kind::Div> {
    let open = signal(false);
    let hovered = signal(false);
    let label_open = memo(move || hovered.get() && !open.get());
    let name_open = signal(false);
    effect(move || name_open.set(label_open.get()));
    // A ring, drawn here: no icon of a
    // theme says whose desktop this is.
    let ring = div().size(20.0, 20.0).radius(10.0).border(3.0, move || {
        if open.get() {
            look().selected_text
        } else {
            look().menu_text
        }
    });
    slot(
        ring.any(),
        signal(0.0),
        signal(0.0),
        || false,
        move || open.get(),
    )
    .on_hover(move |over| hovered.set(over))
    .on_click(move |_| open.update(|o| *o = !*o))
    .popup(label(name_open, || tr!("Applications").to_owned()))
    .popup(Popup::menu(open, move || drawer(open)).placement(Placement::AboveCentered))
}

/// Those of `all` that `query` finds, best first: those whose name
/// begins with it, then those that have it anywhere in their name, then
/// in their entry's id or the program they run.
fn found(all: &[Entry], query: &str) -> Vec<Entry> {
    let q = query.trim().to_lowercase();
    let mut shown: Vec<&Entry> = all
        .iter()
        .filter(|e| e.shown && !e.exec.is_empty())
        .collect();
    shown.sort_by_cached_key(|e| e.name.to_lowercase());
    if q.is_empty() {
        return shown.into_iter().cloned().collect();
    }
    let rank = |e: &Entry| {
        let name = e.name.to_lowercase();
        let program = e.exec[0].rsplit('/').next().unwrap_or("").to_lowercase();
        if name.starts_with(&q) {
            Some(0)
        } else if name.contains(&q) {
            Some(1)
        } else if e.id.to_lowercase().contains(&q) || program.contains(&q) {
            Some(2)
        } else {
            None
        }
    };
    let mut ranked: Vec<(u8, &Entry)> = shown
        .into_iter()
        .filter_map(|e| rank(e).map(|r| (r, e)))
        .collect();
    // Stable, so each rank stays by name.
    ranked.sort_by_key(|(r, _)| *r);
    ranked.into_iter().map(|(_, e)| e.clone()).collect()
}

/// What floats over the dock while the drawer is open.
fn drawer(open: Signal<bool>) -> El<kind::Div> {
    let entries = apps::entries();
    let query = signal(String::new());
    let chosen = signal(0usize);
    // Whether the choice last moved by the keys rather than by the
    // pointer: only then is it scrolled into view, since one hovered is
    // already where the pointer is, and scrolling to it would fight the
    // scrolling that brought it under the pointer.
    let by_key = signal(true);
    let found = memo(move || entries.with(|all| query.with(|q| found(all, q))));
    // The applications in rows, each row known by its place: a row's
    // applications are read from `found` when it is made.
    let rows = memo(move || (0..found.with(Vec::len).div_ceil(COLUMNS)).collect::<Vec<_>>());
    effect(move || {
        query.with(|_| ());
        by_key.set(true);
        chosen.set(0);
    });
    let start = move |e: &Entry| {
        apps::launch(e);
        compositor::close_overview();
        open.set(false);
    };
    let step = move |by: isize| {
        let n = found.with(Vec::len);
        if n == 0 {
            return;
        }
        let at = chosen.get_untracked() as isize + by;
        // Along a row it stops at the ends; up and down it stays put
        // where there is no row to go to.
        by_key.set(true);
        if (0..n as isize).contains(&at) {
            chosen.set(at as usize);
        } else if by.unsigned_abs() == 1 {
            chosen.set(at.clamp(0, n as isize - 1) as usize);
        }
    };
    let field = row()
        .h(30.0)
        .margin(Edges::new(0.0, 0.0, 10.0, 0.0))
        .padding(Edges::x(9.0))
        .gap(6.0)
        .items_center()
        .radius(7.0)
        .background(move || look().hover)
        .child(icon(SEARCH).size(14.0, 14.0).color(move || look().menu_dim))
        .child(
            input(query)
                .grow()
                .font_size(14.0)
                .color(move || look().menu_text)
                .placeholder(tr!("Search"))
                .autofocus()
                .on_change(move |t| query.set(t))
                .on_submit(move || {
                    if let Some(e) = found.with(|f| f.get(chosen.get_untracked()).cloned()) {
                        start(&e);
                    }
                })
                .on_key(move |k| {
                    let by = match k.sym {
                        Keysym::Left if !k.mods.ctrl => -1,
                        Keysym::Right if !k.mods.ctrl => 1,
                        Keysym::Up => -(COLUMNS as isize),
                        Keysym::Down => COLUMNS as isize,
                        _ => return false,
                    };
                    // Left and Right move in the text while there is any.
                    if by.abs() == 1 && !query.with_untracked(String::is_empty) {
                        return false;
                    }
                    step(by);
                    true
                }),
        );
    let grid = list(
        rows,
        |r: &usize| *r,
        move |&r| {
            let mut line = row().h(CELL_H);
            for i in r * COLUMNS..(r + 1) * COLUMNS {
                line = line.child(cell(found, i, chosen, by_key, open));
            }
            line.any()
        },
    )
    .row_height(CELL_H)
    .w(CELL_W * COLUMNS as f32 + 8.0)
    .h(CELL_H * ROWS);
    let nothing = show(
        move || found.with(Vec::is_empty) && entries.with(|e| !e.is_empty()),
        move || {
            div()
                .absolute()
                .top(0.0)
                .right(0.0)
                .bottom(0.0)
                .left(0.0)
                .center()
                .child(
                    text(tr!("No applications found"))
                        .font_size(14.0)
                        .color(move || look().menu_dim),
                )
        },
    );
    panel_box(
        col()
            .padding(Edges::new(14.0, 10.0, 10.0, 14.0))
            .child(field)
            .child(div().child(grid).child(nothing)),
    )
}

/// The `i`th application found, or room for none past the last.
fn cell(
    found: Memo<Vec<Entry>>,
    i: usize,
    chosen: Signal<usize>,
    by_key: Signal<bool>,
    open: Signal<bool>,
) -> El<kind::Div> {
    let entry = memo(move || found.with(|f| f.get(i).cloned()));
    let is_chosen = memo(move || chosen.get() == i && entry.with(Option::is_some));
    let menu_open = signal(false);
    let me = NodeRef::new();
    effect(move || {
        if is_chosen.get() && by_key.get_untracked() {
            me.scroll_into_view();
        }
    });
    let name = move || entry.with(|e| e.as_ref().map(|e| e.name.clone()).unwrap_or_default());
    let picture = image(move || {
        let name = entry.with(|e| e.as_ref().and_then(|e| e.icon.clone()));
        name.and_then(|n| icons::path(&n))
            .or_else(|| {
                entry
                    .with(Option::is_some)
                    .then(|| icons::path("application-x-executable"))
                    .flatten()
            })
            .map_or_else(|| Image::rgba(0, 0, Vec::<u8>::new()), Image::from)
    })
    .size(APP_ICON, APP_ICON)
    .contain();
    col()
        .node_ref(me)
        .w(CELL_W)
        .h(CELL_H)
        .padding(Edges::new(8.0, 4.0, 4.0, 4.0))
        .gap(5.0)
        .items_center()
        .radius(10.0)
        .background(move || {
            if is_chosen.get() {
                look().hover
            } else {
                Color::TRANSPARENT
            }
        })
        .hover(|l| l.background(look().hover))
        .active(|l| l.opacity(0.65))
        .opacity(move || {
            if entry.with(Option::is_some) {
                1.0
            } else {
                0.0
            }
        })
        .disabled(move || entry.with(Option::is_none))
        .child(picture)
        .child(
            text(name)
                .font_size(12.0)
                .color(move || look().menu_text)
                .align(TextAlign::Center)
                .max_lines(2)
                .ellipsis(Ellipsis::End)
                .w_full(),
        )
        .on_hover(move |over| {
            if over {
                by_key.set(false);
                chosen.set(i);
            }
        })
        .on_click(move |_| {
            if let Some(e) = entry.get_untracked() {
                apps::launch(&e);
                compositor::close_overview();
                open.set(false);
            }
        })
        .on_right_click(move |_| menu_open.set(true))
        // Held, as a finger has no right button.
        .on_long_press(move |_| menu_open.set(true))
        .popup(
            Popup::menu(menu_open, move || cell_menu(entry, menu_open, open))
                .placement(Placement::AboveCentered),
        )
}

/// An application's menu in the drawer: opening it, the actions its
/// desktop entry offers, and keeping it in the dock or not.
fn cell_menu(
    entry: Memo<Option<Entry>>,
    open: Signal<bool>,
    drawer: Signal<bool>,
) -> El<kind::Div> {
    let Some(e) = entry.get_untracked() else {
        return div();
    };
    let id = e.id.clone();
    let kept = memo(move || pinned::pinned().with(|p| p.contains(&id)));
    let id = e.id.clone();
    // Starting it, or one of its actions, closes the drawer as Enter does.
    let start = move |e: &Entry, action: Option<&apps::Action>| {
        match action {
            Some(a) => apps::launch_action(e, a),
            None => apps::launch(e),
        }
        compositor::close_overview();
        drawer.set(false);
    };
    let mut menu = col();
    let first = e.clone();
    menu = menu.child(item(
        open,
        || Mark::None,
        tr!("Open"),
        move || start(&first, None),
    ));
    for action in &e.actions {
        let (e, action) = (e.clone(), action.clone());
        menu = menu.child(item(
            open,
            || Mark::None,
            action.name.clone(),
            move || start(&e, Some(&action)),
        ));
    }
    menu_box(menu.child(separator()).child(item(
        open,
        move || if kept.get() { Mark::Check } else { Mark::None },
        tr!("Keep in Dock"),
        move || pinned::set(&id, !kept.get_untracked()),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, name: &str, program: &str, shown: bool) -> Entry {
        Entry {
            id: id.into(),
            name: name.into(),
            icon: None,
            exec: vec![program.into()],
            terminal: false,
            dir: None,
            wm_class: None,
            shown,
            actions: Vec::new(),
        }
    }

    #[test]
    fn found_by_name_first() {
        let all = [
            entry("org.gnome.Nautilus", "Files", "nautilus", true),
            entry("firefox", "Firefox", "/usr/bin/firefox", true),
            entry("gimp", "GNU Image Manipulation Program", "gimp", true),
            entry("fi-hidden", "Find", "find", false),
        ];
        let names = |q: &str| {
            found(&all, q)
                .into_iter()
                .map(|e| e.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(""),
            ["Files", "Firefox", "GNU Image Manipulation Program"]
        );
        assert_eq!(names("fi"), ["Files", "Firefox"]);
        assert_eq!(names("image"), ["GNU Image Manipulation Program"]);
        assert_eq!(names("NAUT"), ["Files"]);
        assert!(names("zzz").is_empty());
    }
}
