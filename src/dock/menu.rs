//! An application's menu in the dock, as Sierra's has it: its windows
//! (a tick by the one in front), the actions its desktop entry offers,
//! whether it is kept in the dock, showing all windows, and hiding or
//! quitting it; or, with no windows, opening it.

use oriel_ui::*;

use super::Tile;
use crate::compositor::{self, windows};
use crate::lang::tr;
use crate::parts::{Mark, item, menu_box, separator};
use crate::pinned;

/// A mark for a line that is ticked when `on`.
fn tick(on: bool) -> Mark {
    if on { Mark::Check } else { Mark::None }
}

pub fn menu(
    tile: Memo<Option<Tile>>,
    open: Signal<bool>,
    launching: Signal<bool>,
) -> El<kind::Div> {
    let w = windows();
    let Some(t) = tile.get_untracked() else {
        return div();
    };
    let mut menu = col();
    let running = !t.windows.is_empty();
    if running {
        let all = w.all.get_untracked();
        for &id in &t.windows {
            let title = all
                .iter()
                .find(|x| x.id == id)
                .map(|x| x.title.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| t.name.clone());
            menu = menu.child(item(
                open,
                move || tick(w.focused.get() == Some(id)),
                title,
                move || compositor::focus(id),
            ));
        }
        menu = menu.child(separator());
    }
    if let Some(entry) = t.entry.as_ref().filter(|e| !e.actions.is_empty()) {
        for action in &entry.actions {
            let (entry, action) = (entry.clone(), action.clone());
            menu = menu.child(item(
                open,
                || Mark::None,
                action.name.clone(),
                move || crate::apps::launch_action(&entry, &action),
            ));
        }
        menu = menu.child(separator());
    }
    // One that is kept can be let go of though its program is no longer
    // installed, by the name it is kept under; only one with an entry is
    // worth keeping.
    let pinned = t.pinned;
    let id = if pinned {
        Some(t.key.clone())
    } else {
        t.entry.as_ref().map(|e| e.id.clone())
    };
    if let Some(id) = id {
        menu = menu.child(item(
            open,
            move || tick(pinned),
            tr!("Keep in Dock"),
            move || pinned::set(&id, !pinned),
        ));
    }
    if let Some(entry) = t.entry.clone().filter(|_| running) {
        menu = menu.child(item(
            open,
            || Mark::None,
            tr!("New Window"),
            move || crate::apps::launch(&entry),
        ));
    }
    if running {
        let mine = t.windows.clone();
        let hide = mine.clone();
        menu = menu
            .child(item(
                open,
                || Mark::None,
                tr!("Show All Windows"),
                compositor::overview,
            ))
            .child(separator())
            .child(item(
                open,
                || Mark::None,
                tr!("Hide"),
                move || hide.iter().for_each(|&id| compositor::minimize(id)),
            ))
            .child(item(
                open,
                || Mark::None,
                tr!("Quit"),
                move || mine.iter().for_each(|&id| compositor::close(id)),
            ));
    } else if t.entry.is_some() {
        let t = t.clone();
        menu = menu.child(separator()).child(item(
            open,
            || Mark::None,
            tr!("Open"),
            move || super::tile::activate(&t, launching),
        ));
    }
    menu_box(menu)
}
