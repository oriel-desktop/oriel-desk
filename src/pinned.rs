//! The applications kept in the dock, by desktop entry id: oriel-config's
//! `pinned` in `oriel.dock` (`crate::config`); while it has nothing, the
//! file manager.

use std::cell::OnceCell;

use oriel_ui::{Memo, memo};
use serde_json::Value;

use crate::config::{self, DOCK};

thread_local! {
    static PINNED: OnceCell<Memo<Vec<String>>> = const { OnceCell::new() };
}

fn defaults() -> Vec<String> {
    vec!["org.gnome.Nautilus".into()]
}

/// Starts following them, after `config::start`.
pub fn start() {
    let pinned = memo(|| match config::get(DOCK, "pinned") {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => defaults(),
    });
    PINNED.with(|c| {
        let _ = c.set(pinned);
    });
}

/// The ids kept, followed.
pub fn pinned() -> Memo<Vec<String>> {
    PINNED.with(|c| *c.get().expect("pinned::start was called"))
}

/// Keeps an application in the dock, or stops keeping it.
pub fn set(id: &str, keep: bool) {
    let mut list = pinned().get_untracked();
    list.retain(|x| x != id);
    if keep {
        list.push(id.to_owned());
    }
    config::set(DOCK, "pinned", list.into());
}

/// Puts an application kept in the dock at `at` among those kept.
pub fn put(id: &str, at: usize) {
    let mut list = pinned().get_untracked();
    list.retain(|x| x != id);
    list.insert(at.min(list.len()), id.to_owned());
    config::set(DOCK, "pinned", list.into());
}
