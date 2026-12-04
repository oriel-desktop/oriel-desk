//! What the dock keeps, in oriel-settings' `oriel.dock` (`pinned`), to put
//! in another order or take away; adding is done from the dock itself.

use oriel_ui::*;
use oriel_ui_lucide::{ARROW_DOWN, ARROW_UP, X};
use oriel_ui_widgets::*;
use serde_json::Value;

use crate::kit::{self, card, icon_button, line, section};
use crate::lang::{msg, tr};
use crate::service::{DOCK, Services};
use crate::system::app_name;

use super::config_away;

/// What the dock keeps while nothing is set, as the desk has it: the file
/// manager.
fn dock_defaults() -> Vec<String> {
    vec!["org.gnome.Nautilus".into()]
}

pub fn page(s: Services) -> El {
    let off = move || s.config.with(Option::is_none);
    let kept = memo(move || match s.get(DOCK, "pinned") {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => dock_defaults(),
    });
    let put = move |list: Vec<String>| s.set(DOCK, "pinned", list.into());
    let shift = move |id: &str, by: isize| {
        let mut list = kept.get_untracked();
        let Some(at) = list.iter().position(|x| x == id) else {
            return;
        };
        let to = at as isize + by;
        if to < 0 || to as usize >= list.len() {
            return;
        }
        list.swap(at, to as usize);
        put(list);
    };

    let rows = for_each(
        move || kept.get(),
        String::clone,
        move |id| {
            let name = app_name(&id).unwrap_or_else(|| id.clone());
            let (up, down, gone) = (id.clone(), id.clone(), id.clone());
            line(name)
                .desc(id)
                .disabled(off)
                .trailing(icon_button(ARROW_UP, msg!("Move up"), move || {
                    shift(&up, -1)
                }))
                .trailing(icon_button(ARROW_DOWN, msg!("Move down"), move || {
                    shift(&down, 1)
                }))
                .trailing(icon_button(X, msg!("Remove from Dock"), move || {
                    let mut list = kept.get_untracked();
                    list.retain(|x| x != &gone);
                    put(list);
                }))
                .el()
        },
    );

    kit::page()
        .child(config_away(s))
        .child(
            section(tr!("Kept in the Dock"))
                .child(kit::note(tr!("Applications are kept from the dock's drawer, or from the menu of one that is open")))
                .child(card().child(rows.fallback(|| {
                    line(tr!("Nothing is kept in the Dock")).el()
                }))),
        )
        .child(
            section("").child(
                card().child(
                    line(tr!("Restore defaults"))
                        .desc(tr!("The file manager"))
                        .disabled(off)
                        .trailing(
                            button(tr!("Restore"))
                                .on_click(move || s.set(DOCK, "pinned", Value::Null)),
                        ),
                ),
            ),
        )
        .any()
}
