//! The menus the right button brings out on the desktop: one for the
//! files chosen, one for the desktop itself.

use std::path::PathBuf;

use oriel_ui::*;

use super::act::How;
use super::arrange::{Cell, Sort, key};
use super::{Desk, Here, act};
use crate::apps::{self, Entry};
use crate::lang::{Msg, msg, tr};
use crate::parts::{Mark, Submenus, item, line_of, separator};

pub fn chosen(d: Desk, open: Signal<bool>) -> El<kind::Div> {
    let one = d.chosen.with_untracked(|c| c.len() == 1);
    let menu = col().child(item(
        open,
        || Mark::None,
        tr!("Open"),
        move || {
            for it in act::chosen(d) {
                act::open(&it);
            }
        },
    ));
    let menu = if one {
        menu.child(item(
            open,
            || Mark::None,
            tr!("Rename…"),
            move || {
                d.renaming
                    .set(act::chosen(d).first().map(|i| i.path.clone()))
            },
        ))
    } else {
        menu
    };
    menu.child(separator())
        .child(item(
            open,
            || Mark::None,
            tr!("Copy"),
            move || act::put_on_clipboard(&paths_of(d), How::Copy),
        ))
        .child(item(
            open,
            || Mark::None,
            tr!("Cut"),
            move || act::put_on_clipboard(&paths_of(d), How::Move),
        ))
        .child(separator())
        .child(item(
            open,
            || Mark::None,
            tr!("Send with Nearby Share…"),
            move || crate::status::share(paths_of(d), None),
        ))
        .child(separator())
        .child(item(
            open,
            || Mark::None,
            tr!("Move to Trash"),
            move || act::trash(act::chosen(d).into_iter().map(|i| i.path).collect()),
        ))
}

fn paths_of(d: Desk) -> Vec<PathBuf> {
    act::chosen(d).into_iter().map(|i| i.path).collect()
}

/// The desktop's menu, brought out over cell `at`, where a folder made
/// and what is pasted go.
pub fn desktop(d: Desk, here: Here, open: Signal<bool>, dir: PathBuf, at: Cell) -> El<kind::Div> {
    let (d1, d2, d3, d4) = (dir.clone(), dir.clone(), dir.clone(), dir);
    let paste = if super::can_paste() {
        item(
            open,
            || Mark::None,
            tr!("Paste"),
            move || super::paste(d, here, d4.clone(), Some(at)),
        )
    } else {
        line_of(|| Mark::None, tr!("Paste"), false, false)
    };
    // Arrange By's lines, out beside it.
    let subs = Submenus::new();
    let line = move |l: El<kind::Div>| subs.line(l);
    col()
        .child(line(item(
            open,
            || Mark::None,
            tr!("New Folder"),
            move || {
                // Where the menu was, and named at once, once it is seen.
                let made = act::new_folder(&d1);
                if let Some(p) = &made {
                    super::put_new(d, here, &[key(p)], at);
                }
                d.pending.set(made);
            },
        )))
        .child(line(item(
            open,
            || Mark::None,
            tr!("Open Desktop in Files"),
            move || apps::open(&d2.to_string_lossy()),
        )))
        .child(line(item(
            open,
            || Mark::None,
            tr!("Open in Terminal"),
            move || {
                apps::launch(&Entry {
                    id: "xdg-terminal-exec".into(),
                    name: String::new(),
                    icon: None,
                    exec: vec!["xdg-terminal-exec".into()],
                    terminal: false,
                    dir: Some(d3.to_string_lossy().into_owned()),
                    wm_class: None,
                    shown: false,
                    actions: Vec::new(),
                })
            },
        )))
        .child(separator())
        .child(line(paste))
        .child(separator())
        .child(arrange_by(d, here, open, subs))
        .child(separator())
        .child(line(item(
            open,
            || Mark::None,
            tr!("Change Wallpaper…"),
            || crate::status::settings("appearance"),
        )))
        .child(line(item(
            open,
            || Mark::None,
            tr!("Display Settings…"),
            || crate::status::settings("monitors"),
        )))
}

/// Arrange By, and beside it while the pointer is on it the orders,
/// each of which puts every file where it says once.
fn arrange_by(d: Desk, here: Here, open: Signal<bool>, subs: Submenus) -> El<kind::Div> {
    let by = move |sort: Sort, words: Msg| {
        item(
            open,
            || Mark::None,
            words.text(),
            move || super::arrange_by(d, here, sort),
        )
    };
    subs.more(
        0,
        line_of(|| Mark::None, tr!("Arrange By"), true, true),
        move || {
            col()
                .child(by(Sort::Name, msg!("Name")))
                .child(by(Sort::Modified, msg!("Date Modified")))
                .child(by(Sort::Kind, msg!("Kind")))
        },
    )
}
