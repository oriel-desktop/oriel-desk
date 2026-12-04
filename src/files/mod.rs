//! The files on the desktop: what is in the desktop's directory
//! (`XDG_DESKTOP_DIR` as `user-dirs.dirs` says it, or `~/Desktop`), shown
//! over the wallpaper of oriel's primary screen (the one chosen in the
//! settings), as icons in a grid, each in the cell it was put in, which
//! is kept (`arrange`). A folder shows the theme's folder, a picture a
//! small copy of itself, a desktop entry that may be executed the
//! application's icon and name (one that may not is opened as any file
//! is, as file managers do with launchers they do not trust), any other
//! file the icon of its kind (`kinds`).
//!
//! A click chooses one (with Ctrl, one more or one less), a drag from
//! the empty desktop chooses those it goes over, and a double click (or
//! Enter) opens it, with what opens files of its kind or as the
//! application. What is chosen is dragged as files, by the same drag
//! whether it goes: into other programs, copied or moved; over a folder
//! on the desktop, moved into it; elsewhere on the desktop, put there,
//! each keeping where it was beside the one held. F2, or Rename in the
//! menu the right button brings out, has its name edited in place (Enter
//! or going elsewhere renames, Escape does not); Delete moves what is
//! chosen to the trash (`act`). On the empty desktop the menu is the
//! desktop's (`menu`): a folder made there is put where it was brought
//! out, and arranging by an order is done from it. The desktop's layer
//! takes the keyboard when pressed, for typing a name and those keys. The
//! directory is read again when inotify says something in it changed
//! (`list`, on a thread of its own).

mod act;
mod arrange;
mod kinds;
mod list;
mod menu;

pub use act::GNOME_FILES;

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use oriel_ui::*;

use crate::apps::Entry;
use crate::look::look;
use crate::parts::submenu_box;
use act::How;
use arrange::{Cell, Grid, Sort, arrange, dropped, key};

/// Each icon's cell, and where the first one is.
const CELL_W: f32 = 96.0;
const CELL_H: f32 = 100.0;
const EDGE: f32 = 12.0;
const ICON: f32 = 56.0;

/// A file on the desktop, as the thread that reads them tells of it.
#[derive(Clone, Debug)]
pub struct Item {
    pub path: PathBuf,
    /// Its file's name, or an application's.
    pub name: String,
    pub folder: bool,
    /// Its type (`image/png`), `inode/directory` for a folder and
    /// `application/x-desktop` for a launcher, which it is sorted by.
    pub kind: String,
    /// The picture of its icon, when one was found.
    pub icon: Option<PathBuf>,
    /// The application it starts, for a launcher.
    pub launcher: Option<Entry>,
    /// A picture a small copy of which is being made.
    pub picture: bool,
    pub modified: SystemTime,
}

/// What the thread tells.
pub enum News {
    Items(Vec<Item>),
    /// A small copy of a picture, as straight RGBA.
    Thumb(PathBuf, u32, u32, Arc<[u8]>),
}

/// What the desktop's files are and what is being done to them, as
/// signals.
#[derive(Clone, Copy)]
struct Desk {
    items: Signal<Vec<Item>>,
    thumbs: Signal<HashMap<PathBuf, Image>>,
    chosen: Signal<HashSet<PathBuf>>,
    /// The cells the user put files in, by name.
    places: Signal<HashMap<String, Cell>>,
    /// The file whose name is being edited.
    renaming: Signal<Option<PathBuf>>,
    /// A folder just made, to be named once it is seen.
    pending: Signal<Option<PathBuf>>,
    /// What is being dragged from here, while it is, for how it looks;
    /// where it is let go of reads it from the drag (`Content::value`).
    held: Signal<Option<Held>>,
    /// Whether the files glide to their cells, as they do when the
    /// desktop is arranged by an order, rather than going there at once.
    glide: Signal<bool>,
}

/// Files dragged from the desktop.
#[derive(Clone, PartialEq)]
struct Held {
    paths: Vec<PathBuf>,
    /// The one the pointer took them by, and where in its cell.
    by: PathBuf,
    at: Vec2,
}

thread_local! {
    static DESK: OnceCell<(Desk, PathBuf)> = const { OnceCell::new() };
}

fn desk() -> (Desk, PathBuf) {
    DESK.with(|d| d.get().expect("files::start was called").clone())
}

/// Starts reading the desktop's directory. Called once, before the
/// wallpaper is shown.
pub fn start() {
    let dir = user_dir("XDG_DESKTOP_DIR", "Desktop");
    let d = Desk {
        items: signal(Vec::new()),
        thumbs: signal(HashMap::new()),
        chosen: signal(HashSet::new()),
        places: signal(arrange::load()),
        renaming: signal(None),
        pending: signal(None),
        held: signal(None),
        glide: signal(false),
    };
    DESK.with(|c| {
        let _ = c.set((d, dir.clone()));
    });
    let ui = UiDispatcher::current();
    std::thread::spawn(move || {
        list::run(dir, move |news| ui.post(move || heard(desk().0, news)));
    });
}

fn heard(d: Desk, news: News) {
    match news {
        News::Items(items) => {
            let there = |p: &PathBuf| items.iter().any(|i| &i.path == p);
            d.chosen.update(|c| c.retain(there));
            d.thumbs.update(|t| t.retain(|p, _| there(p)));
            d.items.set(items);
        }
        News::Thumb(path, w, h, pixels) => d.thumbs.update(|t| {
            t.insert(path, Image::rgba(w, h, pixels));
        }),
    }
}

/// A directory of the user's as `user-dirs.dirs` names it (`XDG_…_DIR`),
/// or `default` in the home directory.
pub fn user_dir(key: &str, default: &str) -> PathBuf {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let said = std::fs::read_to_string(config.join("user-dirs.dirs")).ok();
    said.as_deref()
        .and_then(|text| {
            text.lines()
                .filter_map(|l| l.trim().strip_prefix(key)?.strip_prefix('='))
                .next_back()
        })
        .map(|v| v.trim().trim_matches('"'))
        .map(|v| match v.strip_prefix("$HOME") {
            Some(rest) => home.join(rest.trim_start_matches('/')),
            None => PathBuf::from(v),
        })
        .filter(|p| p.is_absolute() && p != Path::new("/"))
        .unwrap_or_else(|| home.join(default))
}

/// The top left corner of a cell, in the surface.
fn corner(c: Cell) -> (f32, f32) {
    (EDGE + c.0 as f32 * CELL_W, EDGE + c.1 as f32 * CELL_H)
}

/// The cell a point is in, on the screen.
fn cell_at(p: Vec2, grid: Grid) -> Cell {
    let col = ((p.x - EDGE) / CELL_W).floor().max(0.0) as u32;
    let row = ((p.y - EDGE) / CELL_H).floor().max(0.0) as u32;
    (col.min(grid.cols.max(1) - 1), row.min(grid.rows.max(1) - 1))
}

/// Which menu the right button brought out.
#[derive(Clone, Copy, PartialEq)]
enum Menu {
    Desktop,
    Chosen,
}

/// Where the files are on this screen, for what puts new ones in a cell.
#[derive(Clone, Copy)]
struct Here {
    cells: Memo<HashMap<PathBuf, Cell>>,
    grid: Memo<Grid>,
}

/// The icons, over the whole of the wallpaper's surface; `under` is how
/// much of its foot the bar covers.
pub fn view(under: f32) -> El<kind::Div> {
    crate::clipboard::start();
    let (d, dir) = desk();
    let window = current_window();
    let grid = memo(move || {
        let (w, h) = window.map_or((0.0, 0.0), |w| w.state().size);
        Grid {
            cols: ((w - 2.0 * EDGE) / CELL_W).floor().max(1.0) as u32,
            rows: ((h - under - 2.0 * EDGE) / CELL_H).floor().max(1.0) as u32,
        }
    });
    let cells = memo(move || {
        d.items
            .with(|items| d.places.with(|p| arrange(items, Sort::Name, p, grid.get())))
    });
    let here = Here { cells, grid };
    // A file that has no cell kept yet keeps the one it was given, once
    // the screen's size is known, so that every file stays where it is.
    let sized = memo(move || window.is_some_and(|w| w.state().size.0 > 0.0));
    effect(move || {
        if !sized.get() {
            return;
        }
        let new: Vec<(String, Cell)> = cells.with(|cells| {
            d.places.with_untracked(|p| {
                cells
                    .iter()
                    .map(|(path, c)| (key(path), *c))
                    .filter(|(name, _)| !p.contains_key(name))
                    .collect()
            })
        });
        if !new.is_empty() {
            d.places.update(|p| p.extend(new));
            arrange::save(&d.places.get_untracked());
        }
    });
    // A folder just made is named as soon as it shows.
    effect(move || {
        if let Some(p) = d.pending.get()
            && d.items.with(|items| items.iter().any(|i| i.path == p))
        {
            d.pending.set(None);
            d.chosen.set(HashSet::from([p.clone()]));
            d.renaming.set(Some(p));
        }
    });
    let band = signal(None::<(Vec2, Vec2)>);
    let menu_open = signal(false);
    let menu = signal(Menu::Desktop);
    let menu_at = signal(Vec2::ZERO);
    let ask = move |which: Menu, at: Vec2| {
        menu.set(which);
        menu_at.set(at);
        menu_open.set(true);
    };
    // Those whose cells the band covers.
    let choose_in = move |a: Vec2, b: Vec2| {
        let (x0, x1) = (a.x.min(b.x), a.x.max(b.x));
        let (y0, y1) = (a.y.min(b.y), a.y.max(b.y));
        let inside = cells.with_untracked(|cells| {
            cells
                .iter()
                .filter(|(_, c)| {
                    let (x, y) = corner(**c);
                    x < x1 && x + CELL_W > x0 && y < y1 && y + CELL_H > y0
                })
                .map(|(p, _)| p.clone())
                .collect()
        });
        d.chosen.set(inside);
    };
    // The cell what is held would go to, the pointer at `pos`.
    let target = move |pos: Vec2, held: &Held| {
        let middle = Vec2::new(CELL_W / 2.0, CELL_H / 2.0);
        cell_at(pos - held.at + middle, grid.get_untracked())
    };
    let root = NodeRef::new();
    div()
        .absolute()
        .top(0.0)
        .left(0.0)
        .size(part(1.0), part(1.0))
        .cursor(Cursor::Default)
        .focus(Focus::Press)
        .node_ref(root)
        .on_click(move |c| {
            root.focus();
            if !c.mods.ctrl {
                d.chosen.set(HashSet::new());
            }
        })
        .on_right_click(move |c| {
            d.chosen.set(HashSet::new());
            ask(Menu::Desktop, c.pos);
        })
        // Held, as a finger has no right button. A finger held on a file
        // drags it out instead (`on_drag_out` below), so it has none.
        .on_long_press(move |p| {
            d.chosen.set(HashSet::new());
            ask(Menu::Desktop, p.pos);
        })
        .on_key({
            let dir = dir.clone();
            move |k| keys(d, here, &dir, k)
        })
        .on_drag(move |g| match g.phase {
            Phase::Start | Phase::Update => {
                band.set(Some((g.start, g.pos)));
                choose_in(g.start, g.pos);
            }
            Phase::End | Phase::Cancel => band.set(None),
        })
        // What is dragged from here, let go of elsewhere on it, is put
        // there; files another program drags are copied there, or moved
        // if that is what it is told.
        .on_drag_over(move |o| match o.from_here() {
            true => Some(Take::value().prefer(Action::Move)),
            false if o.has(&Mime::URI_LIST) => Some(Take::new(Mime::URI_LIST)),
            false => None,
        })
        .on_drop({
            let dir = dir.clone();
            move |o| {
                let Some(held) = o.value::<Held>() else {
                    let at = cell_at(o.pos, grid.get_untracked());
                    take_dropped(d, here, o.clone(), dir.clone(), Some(at));
                    return;
                };
                let to = target(o.pos, &held);
                let now = cells.get_untracked();
                let after = dropped(&now, &held.paths, &held.by, to, grid.get_untracked());
                place(d, after.iter().map(|(p, c)| (key(p), *c)).collect());
            }
        })
        .child(for_each(
            move || d.items.get(),
            |i: &Item| (i.path.clone(), i.name.clone(), i.icon.clone()),
            move |i| tile(d, i, here, ask),
        ))
        .child(dynamic(move || {
            band.get().map(|(a, b)| {
                div()
                    .absolute()
                    .left(a.x.min(b.x))
                    .top(a.y.min(b.y))
                    .size((a.x - b.x).abs(), (a.y - b.y).abs())
                    .background(look().accent.alpha(0.2))
                    .border(1.0, look().accent.alpha(0.7))
                    .radius(2.0)
                    .pass_through()
            })
        }))
        // What the menu is beside: a point where the button was pressed.
        .child(
            div()
                .absolute()
                .left(move || menu_at.get().x)
                .top(move || menu_at.get().y)
                .size(1.0, 1.0)
                .pass_through()
                .popup(
                    Popup::menu(menu_open, move || {
                        submenu_box(match menu.get_untracked() {
                            Menu::Desktop => {
                                let at = cell_at(menu_at.get_untracked(), grid.get_untracked());
                                menu::desktop(d, here, menu_open, dir.clone(), at)
                            }
                            Menu::Chosen => menu::chosen(d, menu_open),
                        })
                    })
                    .placement(Placement::Below),
                ),
        )
}

/// The desktop's keys, while it has the keyboard and no name is edited.
fn keys(d: Desk, here: Here, dir: &Path, k: &Key) -> bool {
    if d.renaming.get_untracked().is_some() {
        return false;
    }
    let chosen = act::chosen(d);
    if k.is(Keysym::F2) {
        if let [one] = chosen.as_slice() {
            d.renaming.set(Some(one.path.clone()));
        }
    } else if k.is(Keysym::Delete) {
        act::trash(chosen.into_iter().map(|i| i.path).collect());
    } else if k.is(Keysym::Return) || k.is(Keysym::KP_Enter) {
        chosen.iter().for_each(act::open);
    } else if k.ctrl(Keysym::a) {
        d.chosen.set(
            d.items
                .with_untracked(|i| i.iter().map(|i| i.path.clone()).collect()),
        );
    } else if k.ctrl(Keysym::c) || k.ctrl(Keysym::x) {
        let how = if k.ctrl(Keysym::x) {
            How::Move
        } else {
            How::Copy
        };
        let paths: Vec<PathBuf> = chosen.into_iter().map(|i| i.path).collect();
        act::put_on_clipboard(&paths, how);
    } else if k.ctrl(Keysym::v) {
        paste(d, here, dir.to_owned(), None);
    } else if k.is(Keysym::Escape) {
        d.chosen.set(HashSet::new());
    } else {
        return false;
    }
    true
}

/// Whether there are files on the clipboard to paste.
fn can_paste() -> bool {
    let types = crate::clipboard::types();
    types
        .iter()
        .any(|t| t == act::GNOME_FILES || t == Mime::URI_LIST.as_str())
}

/// Brings the files on the clipboard to the desktop, copied, or moved if
/// they were cut, and with them gone from the clipboard then; at cell
/// `at`, if given (where the menu was), else where the order puts them.
fn paste(d: Desk, here: Here, dir: PathBuf, at: Option<Cell>) {
    let types = crate::clipboard::types();
    let gnome = types.iter().any(|t| t == act::GNOME_FILES);
    if !gnome && !types.iter().any(|t| t == Mime::URI_LIST.as_str()) {
        return;
    }
    let mime = if gnome {
        act::GNOME_FILES
    } else {
        Mime::URI_LIST.as_str()
    };
    crate::clipboard::read(mime, move |data| {
        let Some(data) = data else { return };
        let (how, paths) = if gnome {
            act::read_gnome_files(&data)
        } else {
            (How::Copy, file_paths(&data))
        };
        land(d, here, paths, &dir, how, at);
        if how == How::Move {
            crate::clipboard::clear();
        }
    });
}

/// Brings files to the desktop, and puts them at `at` and round it.
fn land(d: Desk, here: Here, paths: Vec<PathBuf>, dir: &Path, how: How, at: Option<Cell>) {
    let names = act::bring(paths, dir, how);
    if let Some(at) = at {
        put_new(d, here, &names, at);
    }
}

/// Puts files of `names`, not on the desktop yet, at cell `at` and the
/// free cells nearest it.
fn put_new(d: Desk, here: Here, names: &[String], at: Cell) {
    if names.is_empty() {
        return;
    }
    let now = here.cells.get_untracked();
    place(d, arrange::put(&now, names, at, here.grid.get_untracked()));
}

/// Every file's cell, as the user put them: kept, and gone to at once.
fn place(d: Desk, places: HashMap<String, Cell>) {
    arrange::save(&places);
    d.glide.set(false);
    d.places.set(places);
}

/// Puts every file where `sort` says, gliding there, and keeps that.
fn arrange_by(d: Desk, here: Here, sort: Sort) {
    let grid = here.grid.get_untracked();
    let cells = d
        .items
        .with_untracked(|items| arrange(items, sort, &HashMap::new(), grid));
    let places: HashMap<String, Cell> = cells.iter().map(|(p, c)| (key(p), *c)).collect();
    arrange::save(&places);
    d.glide.set(true);
    d.places.set(places);
}

/// Files another program let go of over the desktop or a folder on it,
/// read and then copied there, or moved if that is what the user chose.
fn take_dropped(d: Desk, here: Here, offer: DropOffer, into: PathBuf, at: Option<Cell>) {
    let how = match offer.action() {
        Action::Move => How::Move,
        Action::Copy => How::Copy,
        Action::Ask => {
            offer.choose(Action::Copy);
            How::Copy
        }
    };
    spawn_local(async move {
        let paths = offer.files().await;
        land(d, here, paths, &into, how, at);
    })
    .detach();
}

/// One file's icon and name, in its cell.
fn tile(d: Desk, it: Item, here: Here, ask: impl Fn(Menu, Vec2) + Copy + 'static) -> El<kind::Div> {
    let cells = here.cells;
    let path = it.path.clone();
    let p = path.clone();
    let cell = memo(move || cells.with(|c| c.get(&p).copied().unwrap_or((0, 0))));
    // Gliding to where an order puts it, at once where the user put it.
    let curve = move |_: &f32| {
        if d.glide.get_untracked() {
            Curve::ms(180)
        } else {
            Curve::JUMP
        }
    };
    let x = animate_by(move || corner(cell.get()).0, curve);
    let y = animate_by(move || corner(cell.get()).1, curve);
    let p = path.clone();
    let chosen = memo(move || d.chosen.with(|c| c.contains(&p)));
    let p = path.clone();
    let lifted = memo(move || {
        d.held
            .with(|h| h.as_ref().is_some_and(|h| h.paths.contains(&p)))
    });
    let p = path.clone();
    let thumb = memo(move || d.thumbs.with(|t| t.get(&p).cloned()));
    // A folder something is dragged over.
    let over = signal(false);
    let opened = it.clone();
    let (p1, p2, p3, p4) = (path.clone(), path.clone(), path.clone(), path.clone());
    let icon = it.icon.clone();
    let dragged_name = it.name.clone();
    let el = cell_box()
        .absolute()
        .left(x)
        .top(y)
        .radius(6.0)
        .cursor(Cursor::Default)
        .opacity(move || if lifted.get() { 0.5 } else { 1.0 })
        .background(move || {
            if over.get() {
                Color::WHITE.alpha(0.25)
            } else if chosen.get() {
                look().accent.alpha(0.35)
            } else {
                Color::TRANSPARENT
            }
        })
        .border(1.0, move || {
            if over.get() {
                Color::WHITE.alpha(0.6)
            } else if chosen.get() {
                look().accent.alpha(0.6)
            } else {
                Color::TRANSPARENT
            }
        })
        .hover(move |l| {
            if chosen.get_untracked() {
                l
            } else {
                l.background(Color::WHITE.alpha(0.12))
            }
        })
        .on_click(move |c| {
            let p = p1.clone();
            if c.mods.ctrl {
                d.chosen.update(|s| {
                    if !s.remove(&p) {
                        s.insert(p);
                    }
                });
                return;
            }
            d.chosen.set(HashSet::from([p]));
            if c.count == 2 {
                act::open(&opened);
            }
        })
        .on_right_click(move |c| {
            if !d.chosen.with_untracked(|s| s.contains(&p2)) {
                d.chosen.set(HashSet::from([p2.clone()]));
            }
            ask(Menu::Chosen, c.pos);
        })
        .on_drag_out(move |s| {
            if d.renaming.get_untracked().is_some() {
                return None;
            }
            if !d.chosen.with_untracked(|c| c.contains(&p3)) {
                d.chosen.set(HashSet::from([p3.clone()]));
            }
            let paths: Vec<PathBuf> = act::chosen(d).into_iter().map(|i| i.path).collect();
            let held = Held {
                paths: paths.clone(),
                by: p3.clone(),
                at: s.start - s.bounds.origin(),
            };
            d.held.set(Some(held.clone()));
            let (icon, thumb) = (icon.clone(), thumb.get_untracked());
            let name = dragged_name.clone();
            let at = s.start - s.bounds.origin();
            // As the icon looks in its cell, its name under it, held
            // where it was taken.
            Some(
                Give::new(Content::new().files(paths).value(held))
                    .actions(Actions::COPY | Actions::MOVE)
                    .icon(move || {
                        cell_box()
                            .opacity(0.8)
                            .child(picture(thumb, icon))
                            .child(label(name))
                    })
                    .icon_at(at.x, at.y)
                    .on_end(move |_| d.held.set(None)),
            )
        })
        .child({
            let icon = it.icon.clone();
            dynamic(move || picture(thumb.get(), icon.clone()))
        })
        .child({
            let name = it.name.clone();
            choose(
                move || d.renaming.get().as_ref() == Some(&p4),
                move |editing| {
                    if editing {
                        editor(d, path.clone(), it.folder).any()
                    } else {
                        label(name.clone()).any()
                    }
                },
            )
        });
    if !it.folder {
        return el;
    }
    // What is dragged from the desktop and let go of over a folder goes
    // into it; what another program drags is copied into it, or moved.
    let folder = it.path.clone();
    let f = folder.clone();
    el.on_drag_over(move |o| {
        let take = match o.value::<Held>() {
            Some(held) if held.paths.contains(&f) => return None,
            Some(_) => Take::value().only(Action::Move),
            None if o.has(&Mime::URI_LIST) => Take::new(Mime::URI_LIST),
            None => return None,
        };
        over.set(true);
        Some(take)
    })
    .on_drag_leave(move || over.set(false))
    .on_drop(move |o| {
        over.set(false);
        match o.value::<Held>() {
            Some(held) => act::move_into(d, &held.paths, &folder),
            None => take_dropped(d, here, o.clone(), folder.clone(), None),
        }
    })
}

/// What an icon and its name are laid out in, in a cell.
fn cell_box() -> El<kind::Div> {
    col()
        .size(CELL_W - 4.0, CELL_H - 4.0)
        .padding(Edges::new(6.0, 4.0, 2.0, 4.0))
        .gap(4.0)
        .items_center()
}

fn label(name: String) -> El<kind::Text> {
    text(name)
        .font_size(12.0)
        .color(Color::WHITE)
        .text_shadow(TextShadow::new(0.0, 1.0, Color::BLACK.alpha(0.75)))
        .align(TextAlign::Center)
        .max_lines(2)
        .ellipsis(Ellipsis::End)
        .w_full()
}

/// A file's name being edited, its name chosen without its extension so
/// that typing replaces that; Enter or the focus going elsewhere renames
/// it, Escape leaves it.
fn editor(d: Desk, path: PathBuf, folder: bool) -> El<kind::Input> {
    let old = key(&path);
    let value = signal(old.clone());
    let field = NodeRef::new();
    let commit = std::rc::Rc::new(move || {
        if d.renaming.get_untracked().as_ref() != Some(&path) {
            return;
        }
        d.renaming.set(None);
        act::rename(d, &path, &value.get_untracked());
    });
    let (c1, c2) = (commit.clone(), commit);
    let el = input(value)
        .on_change(move |t| value.set(t))
        .autofocus()
        .node_ref(field)
        .align(TextAlign::Center)
        .font_size(12.0)
        .w_full()
        .padding(Edges::xy(4.0, 2.0))
        .background(Color::WHITE)
        .color(Color::BLACK)
        .radius(3.0)
        .on_submit(move || c1())
        .on_key(move |k| {
            if k.is(Keysym::Escape) {
                d.renaming.set(None);
                return true;
            }
            false
        })
        .on_focus(move |focused| {
            if !focused {
                c2();
            }
        });
    let stem = match old.rfind('.') {
        Some(i) if i > 0 && !folder => i,
        _ => old.len(),
    };
    field.select(0..stem);
    el
}

/// A file's picture: the small copy of a picture, else its icon.
fn picture(thumb: Option<Image>, icon: Option<PathBuf>) -> El<kind::Div> {
    let shown = match (thumb, icon) {
        (Some(t), _) => image(t).size(ICON, ICON).contain().any(),
        (None, Some(path)) => image(Image::file(path)).size(ICON, ICON).contain().any(),
        (None, None) => div().any(),
    };
    div().size(ICON, ICON).center().child(shown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_and_points() {
        let grid = Grid { cols: 3, rows: 2 };
        assert_eq!(corner((1, 1)), (EDGE + CELL_W, EDGE + CELL_H));
        assert_eq!(
            cell_at(Vec2::new(EDGE + CELL_W + 5.0, EDGE + 5.0), grid),
            (1, 0)
        );
        // Past the edges is the last cell there.
        assert_eq!(cell_at(Vec2::new(5000.0, 5000.0), grid), (2, 1));
        assert_eq!(cell_at(Vec2::new(-50.0, 0.0), grid), (0, 0));
    }
}
