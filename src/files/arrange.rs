//! Where each file on the desktop goes: a grid of cells, columns from
//! the left and in each rows from the top. Every file keeps its cell,
//! kept by name in `$XDG_STATE_HOME/oriel-desk/desktop.json`, so that
//! the desktop looks the same each time it is shown; one that has none
//! yet (it just came) takes the first free cell, folders first and then
//! by name, and keeps that. Arranging by an order (`Sort`) is something
//! done once, that puts every file where that order says and keeps that.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::json;

use super::Item;

/// A cell: its column and its row.
pub type Cell = (u32, u32);

/// How many cells there are each way on the screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Grid {
    pub cols: u32,
    pub rows: u32,
}

/// An order the files may be arranged in, folders always first.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sort {
    Name,
    /// The latest changed first.
    Modified,
    /// By what kind of file it is, then by name.
    Kind,
}

/// The items' indices in that order.
pub fn sorted(items: &[Item], sort: Sort) -> Vec<usize> {
    let mut order: Vec<usize> = (0..items.len()).collect();
    let name = |i: usize| items[i].name.to_lowercase();
    order.sort_by(|&a, &b| {
        let (x, y) = (&items[a], &items[b]);
        let first = (!x.folder).cmp(&!y.folder);
        let then = match sort {
            Sort::Name => std::cmp::Ordering::Equal,
            Sort::Modified => y.modified.cmp(&x.modified),
            Sort::Kind => x.kind.cmp(&y.kind),
        };
        first.then(then).then_with(|| name(a).cmp(&name(b)))
    });
    order
}

/// Every cell in the order files fill them: down each column, then the
/// next to the right, on past the screen's right edge if they must.
fn cells(grid: Grid) -> impl Iterator<Item = Cell> {
    let rows = grid.rows.max(1);
    (0..).map(move |i| (i / rows, i % rows))
}

fn inside(c: Cell, grid: Grid) -> bool {
    c.0 < grid.cols.max(1) && c.1 < grid.rows.max(1)
}

/// The cell of each file: its own where it has one on the screen and
/// nobody had it first, the next free one in order otherwise.
pub fn arrange(
    items: &[Item],
    sort: Sort,
    places: &HashMap<String, Cell>,
    grid: Grid,
) -> HashMap<PathBuf, Cell> {
    let order = sorted(items, sort);
    let mut out = HashMap::new();
    let mut taken = HashSet::new();
    for &i in &order {
        if let Some(&c) = places.get(&key(&items[i].path))
            && inside(c, grid)
            && taken.insert(c)
        {
            out.insert(items[i].path.clone(), c);
        }
    }
    let mut free = cells(grid).filter(|c| !taken.contains(c));
    for &i in &order {
        if !out.contains_key(&items[i].path) {
            let c = free.next().expect("cells never end");
            out.insert(items[i].path.clone(), c);
        }
    }
    out
}

/// The free cell on the screen nearest to `want`; `want` itself where
/// none is.
fn nearest_free(want: Cell, taken: &HashSet<Cell>, grid: Grid) -> Cell {
    let (cols, rows) = (grid.cols.max(1), grid.rows.max(1));
    let far = |c: &Cell| {
        let dx = c.0 as i64 - want.0 as i64;
        let dy = c.1 as i64 - want.1 as i64;
        (dx * dx + dy * dy, c.0, c.1)
    };
    (0..cols)
        .flat_map(|x| (0..rows).map(move |y| (x, y)))
        .filter(|c| !taken.contains(c))
        .min_by_key(far)
        .unwrap_or(want)
}

/// Where everything is after `moving`, among which `grabbed` is the one
/// the pointer held, were let go of with `grabbed` over cell `to`: each
/// keeps where it was beside `grabbed`, as far as the screen goes, or
/// takes the free cell nearest that; what did not move stays.
pub fn dropped(
    now: &HashMap<PathBuf, Cell>,
    moving: &[PathBuf],
    grabbed: &Path,
    to: Cell,
    grid: Grid,
) -> HashMap<PathBuf, Cell> {
    let mut out: HashMap<PathBuf, Cell> = now
        .iter()
        .filter(|(p, _)| !moving.contains(p))
        .map(|(p, c)| (p.clone(), *c))
        .collect();
    let mut taken: HashSet<Cell> = out.values().copied().collect();
    let Some(&base) = now.get(grabbed) else {
        return now.clone();
    };
    let clamp = |v: i64, n: u32| v.clamp(0, n.max(1) as i64 - 1) as u32;
    // The one held first, so that it is where the pointer let go.
    let order = moving
        .iter()
        .filter(|p| p.as_path() == grabbed)
        .chain(moving.iter().filter(|p| p.as_path() != grabbed));
    for p in order {
        let Some(&c) = now.get(p) else { continue };
        let want = (
            clamp(to.0 as i64 + c.0 as i64 - base.0 as i64, grid.cols),
            clamp(to.1 as i64 + c.1 as i64 - base.1 as i64, grid.rows),
        );
        let cell = if taken.contains(&want) {
            nearest_free(want, &taken, grid)
        } else {
            want
        };
        taken.insert(cell);
        out.insert(p.clone(), cell);
    }
    out
}

/// Where everything is once files of `names`, not yet on the desktop,
/// come at cell `at` (a drop, or a paste where the menu was): every file
/// there now keeps its cell, and the new ones take `at` and the free
/// cells nearest it. By name, as the places are kept.
pub fn put(
    now: &HashMap<PathBuf, Cell>,
    names: &[String],
    at: Cell,
    grid: Grid,
) -> HashMap<String, Cell> {
    let mut out: HashMap<String, Cell> = now.iter().map(|(p, c)| (key(p), *c)).collect();
    let mut taken: HashSet<Cell> = out.values().copied().collect();
    for name in names {
        let cell = if taken.contains(&at) {
            nearest_free(at, &taken, grid)
        } else {
            at
        };
        taken.insert(cell);
        out.insert(name.clone(), cell);
    }
    out
}

/// What a file's place is kept by: its name, as the desktop is one
/// directory.
pub fn key(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn places_file() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(state.join("oriel-desk/desktop.json"))
}

/// The places kept, none if there is no file or it cannot be read.
pub fn load() -> HashMap<String, Cell> {
    let read = places_file().and_then(|f| std::fs::read_to_string(f).ok());
    let Some(v) = read.and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()) else {
        return HashMap::new();
    };
    v["places"]
        .as_object()
        .map(|o| {
            o.iter()
                .filter_map(|(name, c)| {
                    let col = c.get(0)?.as_u64()?;
                    let row = c.get(1)?.as_u64()?;
                    Some((name.clone(), (col as u32, row as u32)))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Keeps the places, written beside the file and put in its place, on a
/// thread of its own.
pub fn save(places: &HashMap<String, Cell>) {
    let Some(file) = places_file() else { return };
    let text = json!({ "places": places }).to_string();
    std::thread::spawn(move || {
        let new = file.with_extension("json.new");
        let written = file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&new, text))
            .and_then(|()| std::fs::rename(&new, &file));
        if let Err(e) = written {
            log::warn!("cannot keep where the desktop's files are: {e}");
        }
    });
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use super::*;

    fn item(name: &str, folder: bool, kind: &str, age: u64) -> Item {
        Item {
            path: PathBuf::from("/d").join(name),
            name: name.into(),
            folder,
            kind: kind.into(),
            icon: None,
            launcher: None,
            picture: false,
            modified: SystemTime::UNIX_EPOCH + Duration::from_secs(1000 - age),
        }
    }

    fn names(items: &[Item], order: Vec<usize>) -> Vec<&str> {
        order.into_iter().map(|i| items[i].name.as_str()).collect()
    }

    fn p(name: &str) -> PathBuf {
        PathBuf::from("/d").join(name)
    }

    #[test]
    fn orders() {
        let items = [
            item("b.txt", false, "text/plain", 5),
            item("A.png", false, "image/png", 1),
            item("z", true, "inode/directory", 9),
            item("c.png", false, "image/png", 3),
        ];
        assert_eq!(
            names(&items, sorted(&items, Sort::Name)),
            ["z", "A.png", "b.txt", "c.png"]
        );
        assert_eq!(
            names(&items, sorted(&items, Sort::Modified)),
            ["z", "A.png", "c.png", "b.txt"]
        );
        assert_eq!(
            names(&items, sorted(&items, Sort::Kind)),
            ["z", "A.png", "c.png", "b.txt"]
        );
    }

    #[test]
    fn placed_first_then_the_rest_in_order() {
        let items = [
            item("a", false, "", 0),
            item("b", false, "", 0),
            item("c", false, "", 0),
        ];
        let grid = Grid { cols: 4, rows: 2 };
        let auto = arrange(&items, Sort::Name, &HashMap::new(), grid);
        assert_eq!(auto[&p("a")], (0, 0));
        assert_eq!(auto[&p("c")], (1, 0));
        // c put in the first cell: a and b fill the next ones.
        let places = HashMap::from([("c".to_owned(), (0, 0)), ("b".to_owned(), (9, 9))]);
        let some = arrange(&items, Sort::Name, &places, grid);
        assert_eq!(some[&p("c")], (0, 0));
        assert_eq!(some[&p("a")], (0, 1));
        // Off the screen as it is now: as though it had none.
        assert_eq!(some[&p("b")], (1, 0));
    }

    #[test]
    fn let_go_of_together() {
        let grid = Grid { cols: 3, rows: 3 };
        let now = HashMap::from([(p("a"), (0, 0)), (p("b"), (0, 1)), (p("c"), (0, 2))]);
        // a and b, held by b, let go of with b on (2, 2): a goes over it.
        let after = dropped(&now, &[p("a"), p("b")], &p("b"), (2, 2), grid);
        assert_eq!(after[&p("b")], (2, 2));
        assert_eq!(after[&p("a")], (2, 1));
        assert_eq!(after[&p("c")], (0, 2));
        // a let go of on c: the free cell nearest, b's being taken.
        let after = dropped(&now, &[p("a")], &p("a"), (0, 2), grid);
        assert_eq!(after[&p("c")], (0, 2));
        assert_eq!(after[&p("a")], (1, 2));
    }

    #[test]
    fn new_ones_round_where_they_came() {
        let grid = Grid { cols: 3, rows: 3 };
        let now = HashMap::from([(p("a"), (0, 0)), (p("b"), (1, 1))]);
        let names = ["x".to_owned(), "y".to_owned()];
        let after = put(&now, &names, (1, 1), grid);
        assert_eq!(after["a"], (0, 0));
        assert_eq!(after["b"], (1, 1));
        // (1, 1) is b's: x and y take the free cells nearest it.
        assert_eq!(after["x"], (0, 1));
        assert_eq!(after["y"], (1, 0));
    }
}
