//! An item's menu, as DBusMenu says it, drawn as the dock's menus are. A
//! line with a menu inside it opens that beside it while the pointer is
//! on it, as macOS's do, and the item is told it is about to show; a
//! line chosen closes the whole menu and tells the item.

use oriel_ui::*;

use super::{Ask, Entry, ask, layout};
use crate::parts::{Submenus, line_of, menu_box, separator};

pub fn menu(key: String, open: Signal<bool>) -> El<kind::Div> {
    let entries = layout(key.clone());
    menu_box(col().child(dynamic(move || {
        entries.with(|e| match e {
            Some(e) => lines(&key, e, open),
            None => Vec::new(),
        })
    })))
}

/// The lines of one menu, of which one at a time may have its own open.
fn lines(key: &str, entries: &[Entry], open: Signal<bool>) -> Vec<El> {
    let subs = Submenus::new();
    entries
        .iter()
        .map(|e| line(key.to_owned(), e, open, subs))
        .collect()
}

fn line(key: String, e: &Entry, open: Signal<bool>, subs: Submenus) -> El {
    if e.separator {
        return separator().any();
    }
    let (id, mark) = (e.id, e.mark);
    let base = line_of(move || mark, e.label.clone(), e.enabled, e.submenu);
    if !e.enabled {
        return base.any();
    }
    if !e.submenu {
        return subs
            .line(base)
            .on_click(move |_| {
                open.set(false);
                ask(Ask::Clicked {
                    key: key.clone(),
                    id,
                });
            })
            .any();
    }
    // The item is told each time its menu is about to show.
    let told = key.clone();
    let shown = memo(move || subs.is_open(id));
    effect(move || {
        if shown.get() {
            ask(Ask::Opened {
                key: told.clone(),
                id,
            });
        }
    });
    let children = e.children.clone();
    subs.more(id, base, move || {
        lines(&key, &children, open)
            .into_iter()
            .fold(col(), |c, l| c.child(l))
    })
    .any()
}
