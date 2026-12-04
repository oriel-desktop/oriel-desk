//! The dock: a bar of frosted glass along the whole bottom of each
//! screen. In the middle
//! the drawer of all applications (`drawer`), a ring; then the
//! applications kept in it and, after a thin line while there are both,
//! those that have windows but are not kept, each once however many
//! windows it has, each a rounded square grey under the pointer, with a
//! short bar of the accent under the one with the focus. Those kept are
//! put in another order by dragging them (`reorder`). An icon that comes opens its room from nothing and one
//! that goes closes it, so that those beside it glide aside or back
//! rather than jump (`listed`, `tile::room`). Windows keep out of it.
//!
//! The bar is three columns: the icons in the middle one, as wide as
//! they are, and two of the same width either side, so that the icons
//! stay in the middle of the screen. The left one has, for
//! a moment after another workspace is shown, a dot for each workspace
//! (`crate::workspaces`); the right one has the tray, folded away
//! behind an arrow (`crate::tray`), what is playing (`crate::playing`),
//! the on-screen keyboard's button while it is wanted (`crate::osk`),
//! how the machine is doing (`crate::status`), the time
//! (`crate::clock`), and in the corner the way to the desktop
//! (`crate::desktop`).

mod capture;
mod drawer;
mod menu;
mod peek;
mod reorder;
mod tile;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use oriel_ui::*;
use oriel_ui_layer::{KeyboardMode, Layer, LayerSurface};

use crate::apps::{self, Entry};
use crate::compositor::{Win, windows};
use crate::look::look;
use crate::pinned::pinned;

/// The sizes of the dock, in logical pixels: the bar's height, the square each icon has,
/// nearly as tall, with nothing between one and the next, and the icon.
pub const HEIGHT: f32 = 44.0;
pub const SIZE: f32 = HEIGHT - 8.0;
pub const ICON: f32 = 24.0;
/// The room the line between the applications kept and the others takes.
const DIVIDER: f32 = 9.0;
/// The line's key among the applications' (`listed`): one that none of
/// them has, as a desktop entry's id has no slash.
const LINE: &str = "/";

/// One application in the dock.
#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    /// What it is known by: its desktop entry's id, else the app id of
    /// its windows, else the number of its one window.
    pub key: String,
    pub entry: Option<Entry>,
    pub name: String,
    /// A name in the icon theme or a path.
    pub icon: String,
    /// Its windows, in the order they came.
    pub windows: Vec<u64>,
    pub pinned: bool,
}

/// What is in the dock: the applications kept, then the others with
/// windows, in the order their first came.
fn tiles() -> Memo<Vec<Tile>> {
    let w = windows();
    let entries = apps::entries();
    memo(move || {
        let pinned = pinned().get();
        let all = w.all.get();
        entries.with(|entries| {
            let mut tiles: Vec<Tile> = pinned
                .iter()
                .map(|id| {
                    let entry = entries
                        .iter()
                        .find(|e| &e.id == id)
                        .or_else(|| apps::find(entries, id))
                        .cloned();
                    make(id.clone(), entry, true)
                })
                .collect();
            for win in &all {
                let entry = apps::find(entries, &win.app);
                let key = match (entry, win.app.is_empty()) {
                    (Some(e), _) => e.id.clone(),
                    (None, false) => win.app.clone(),
                    (None, true) => format!("window-{}", win.id),
                };
                let at = match tiles.iter().position(|t| t.key == key) {
                    Some(at) => at,
                    None => {
                        tiles.push(make(key, entry.cloned(), false));
                        tiles.len() - 1
                    }
                };
                let tile = &mut tiles[at];
                if tile.windows.is_empty() {
                    given_by(tile, win);
                }
                tile.windows.push(win.id);
            }
            tiles
        })
    })
}

fn make(key: String, entry: Option<Entry>, pinned: bool) -> Tile {
    Tile {
        name: entry
            .as_ref()
            .map_or_else(|| key.clone(), |e| e.name.clone()),
        icon: entry
            .as_ref()
            .and_then(|e| e.icon.clone())
            .unwrap_or_else(|| key.clone()),
        entry,
        key,
        windows: Vec::new(),
        pinned,
    }
}

/// What an application with no desktop entry is called and shown as: as
/// its first window says.
fn given_by(tile: &mut Tile, win: &Win) {
    if tile.entry.is_some() {
        return;
    }
    if let Some(icon) = &win.icon {
        tile.icon = icon.clone();
    } else if !win.app.is_empty() {
        tile.icon = win.app.clone();
    }
    if win.app.is_empty() && !win.title.is_empty() {
        tile.name = win.title.clone();
    }
}

/// Opens the dock on the primary screen alone (the one oriel says shows
/// the workspaces), and again on whichever is primary after one comes or goes: the
/// compositor closes a layer surface when its screen goes, and a dock
/// left on a screen that is no longer the primary one is closed here.
pub fn start() {
    let tiles = tiles();
    let open: Rc<RefCell<HashMap<String, WindowRef>>> = Rc::default();
    effect(move || {
        let primary = crate::compositor::primary();
        open.borrow_mut().retain(|name, r| {
            let keep = primary.as_ref().is_some_and(|o| &o.name == name);
            if !keep && r.is_open() {
                r.close();
            }
            keep
        });
        if let Some(o) = primary {
            if open.borrow().get(&o.name).is_some_and(|r| r.is_open()) {
                return;
            }
            let window = LayerSurface::new(Layer::Top, "oriel-dock")
                .output(o.name.clone())
                .anchor(false, true, true, true)
                .size(0.0, HEIGHT)
                .exclusive_zone(HEIGHT as i32)
                .keyboard(KeyboardMode::None)
                .window();
            let name = o.name.clone();
            let r = open_window(window, move || dock(tiles, name.clone()));
            open.borrow_mut().insert(o.name, r);
        }
    });
}

/// The applications whose icons are shown, by key, and the line between
/// those kept and the others (`LINE`), each with whether it
/// is still in the dock: one that has gone stays where it was until its
/// room has closed, and `tile::room` then takes it away.
fn listed(tiles: Memo<Vec<Tile>>) -> Signal<Vec<(String, bool)>> {
    let listed = signal(Vec::new());
    effect(move || {
        let keys = tiles.with(|t| keys(t));
        listed.update(|l| *l = merge(l, &keys));
    });
    listed
}

/// The keys of `tiles`, with the line's after those kept if there are
/// others after them.
fn keys(tiles: &[Tile]) -> Vec<String> {
    let mut keys: Vec<String> = tiles.iter().map(|t| t.key.clone()).collect();
    let kept = tiles.iter().take_while(|t| t.pinned).count();
    if 0 < kept && kept < tiles.len() {
        keys.insert(kept, LINE.to_owned());
    }
    keys
}

/// `keys` in their order, with those of `old` that are not among them put
/// back after what they followed there.
fn merge(old: &[(String, bool)], keys: &[String]) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = keys.iter().map(|k| (k.clone(), true)).collect();
    let mut after = None;
    for (key, _) in old {
        match out.iter().position(|(k, _)| k == key) {
            Some(i) => after = Some(i),
            None => {
                let i = after.map_or(0, |a| a + 1);
                out.insert(i, (key.clone(), false));
                after = Some(i);
            }
        }
    }
    out
}

fn dock(tiles: Memo<Vec<Tile>>, output: String) -> El<kind::Div> {
    oriel_ui_blur::behind(true, 0.0);
    let peek = peek::Peek::new(tiles);
    let reorder = reorder::Reorder::new(tiles);
    let listed = listed(tiles);
    let shown = move || listed.with(|l| l.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>());
    let icons = row()
        .h_full()
        .items_center()
        .child(drawer::tile())
        .child(for_each(shown, String::clone, move |key| {
            if key == LINE {
                tile::room(key, DIVIDER, listed, line())
            } else {
                let icon = tile::app(key.clone(), tiles, peek, reorder);
                tile::room(key, SIZE, listed, icon)
            }
        }));
    grid()
        .w_full()
        .h(HEIGHT)
        .columns([Track::fr(1.0), Track::auto(), Track::fr(1.0)])
        .background(move || look().glass)
        // The start of the bar: the workspaces, while they show.
        .child(row().h_full().items_center().child(crate::workspaces::view()))
        .child(icons)
        // The end of the bar: the tray, what is playing, the on-screen
        // keyboard, how the machine is doing, the time, and in the
        // corner the way to the desktop.
        .child(
            row()
                .h_full()
                .items_center()
                .justify_end()
                .child(
                    row()
                        .items_center()
                        .padding(Edges::new(0.0, 8.0, 0.0, 0.0))
                        .gap(8.0)
                        .child(crate::tray::view())
                        .child(crate::storage::view())
                        .child(crate::playing::view())
                        .child(crate::osk::view())
                        .child(crate::status::view())
                        .child(crate::clock::view()),
                )
                .child(crate::desktop::view(output)),
        )
        // What the windows of the icon the pointer rests on show over.
        .child(peek::anchor(peek))
}

/// The thin line between the applications kept and the others.
fn line() -> El<kind::Div> {
    div()
        .size(DIVIDER, SIZE)
        .center()
        .child(div().w(1.0).h(18.0).background(move || look().divider))
}

#[cfg(test)]
mod tests {
    use super::{LINE, make, merge};

    fn keys(l: &[&str]) -> Vec<String> {
        l.iter().map(|k| k.to_string()).collect()
    }

    #[test]
    fn a_line_between_the_kept_and_the_others() {
        let of = |l: &[(&str, bool)]| {
            let tiles: Vec<_> = l
                .iter()
                .map(|(k, pinned)| make(k.to_string(), None, *pinned))
                .collect();
            super::keys(&tiles)
        };
        let both = of(&[("a", true), ("b", true), ("c", false)]);
        assert_eq!(both, keys(&["a", "b", LINE, "c"]));
        // Only between the two.
        assert_eq!(of(&[("a", true)]), keys(&["a"]));
        assert_eq!(of(&[("c", false)]), keys(&["c"]));
        assert!(of(&[]).is_empty());
        // It goes with the last of the others, from where it was.
        let old: Vec<_> = both.into_iter().map(|k| (k, true)).collect();
        let gone = merge(&old, &keys(&["a", "b"]));
        assert_eq!(gone[2], (LINE.into(), false));
        assert_eq!(gone[3], ("c".into(), false));
    }

    #[test]
    fn gone_stay_where_they_were() {
        let old = vec![("a".into(), true), ("b".into(), true), ("c".into(), true)];
        let new = merge(&old, &keys(&["a", "c", "d"]));
        let want: Vec<(String, bool)> = vec![
            ("a".into(), true),
            ("b".into(), false),
            ("c".into(), true),
            ("d".into(), true),
        ];
        assert_eq!(new, want);
        // Back again before it has gone, it is there once.
        let again = merge(&new, &keys(&["a", "b", "c", "d"]));
        assert!(again.iter().all(|(_, here)| *here));
        assert_eq!(again.len(), 4);
        // The first gone stays first.
        let first = merge(&old, &keys(&["b", "c"]));
        assert_eq!(first[0], ("a".into(), false));
    }
}
