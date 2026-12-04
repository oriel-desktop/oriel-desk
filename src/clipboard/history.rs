//! What was copied lately, for the user to put back on the clipboard
//! (`panel.rs`, Super+V).
//!
//! It is what `keep.rs` reads of each copy anyway, so nothing more is
//! asked of the programs that copy: every copy another program makes is
//! read at once, as the types worth keeping, and what the desk copies
//! itself (a screenshot, files) is had as it is put there. The newest is
//! first. A copy that is the same as one already there, every type and
//! byte of it, is not there twice but brought to the front, which is
//! what putting one back does too.
//!
//! It is kept in memory only, never written down: what is copied is
//! often a password a manager does not mark as one. At most [`COUNT`]
//! copies are kept, and no more than [`ROOM`] bytes of them in all, the
//! oldest going first. Files that were cut are not kept, since pasting
//! them again would move what is no longer there. Turned off
//! (`clipboard-history` in `oriel.desk`, on while unset), nothing is
//! kept and what was is forgotten.

use std::cell::{Cell, OnceCell};
use std::path::Path;
use std::sync::Arc;

use oriel_ui::{Scope, Signal, effect, signal, untrack};

use super::keep::Kept;
use crate::config::{self, DESK};
use crate::files::GNOME_FILES;

/// How many copies are kept.
pub const COUNT: usize = 30;
/// How many bytes of them, in all.
pub const ROOM: usize = 64 << 20;

/// The types text is offered as, the best first.
const TEXT: [&str; 6] = [
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "TEXT",
    "STRING",
    "COMPOUND_TEXT",
];
/// How much of a text is shown of it.
const SHOWN: usize = 600;

/// One copy kept.
#[derive(Clone)]
pub struct Entry {
    /// A number of its own, by which it is shown and taken away.
    pub id: u64,
    pub kept: Kept,
    pub shows: Shows,
}

/// What a copy is shown as.
#[derive(Clone, PartialEq, Debug)]
pub enum Shows {
    /// The beginning of its text.
    Text(String),
    /// The names of the files it is.
    Files(Vec<String>),
    /// A picture, in the format it was copied as.
    Picture(Arc<Vec<u8>>),
    /// Something with none of those, by its first type.
    Other(String),
}

thread_local! {
    static HISTORY: OnceCell<Signal<Vec<Entry>>> = const { OnceCell::new() };
    static NEXT: Cell<u64> = const { Cell::new(0) };
}

/// The copies kept, the newest first, followed.
pub fn history() -> Signal<Vec<Entry>> {
    HISTORY.with(|h| {
        *h.get_or_init(|| {
            Scope::root().run(|| {
                let all = signal(Vec::new());
                // Turned off, what was kept is forgotten at once.
                effect(move || {
                    if !on() {
                        all.set(Vec::new());
                    }
                });
                all
            })
        })
    })
}

/// Whether copies are kept, followed: on while unset.
pub fn on() -> bool {
    config::get(DESK, "clipboard-history").and_then(|v| v.as_bool()) != Some(false)
}

/// Keeps a copy just made, as the newest.
pub fn remember(kept: &Kept) {
    if kept.is_empty() || cut(kept) || !untrack(on) {
        return;
    }
    let id = NEXT.with(|n| {
        n.set(n.get() + 1);
        n.get()
    });
    let entry = Entry {
        id,
        kept: kept.clone(),
        shows: shows(kept),
    };
    history().update(|all| add(all, entry));
}

/// Forgets one copy.
pub fn forget(id: u64) {
    history().update(|all| all.retain(|e| e.id != id));
}

/// Forgets them all.
pub fn forget_all() {
    history().set(Vec::new());
}

/// Puts `entry` first in `all`, in place of the same one there if there
/// is, and leaves out the oldest past what is kept.
fn add(all: &mut Vec<Entry>, entry: Entry) {
    match all.iter().position(|e| same(&e.kept, &entry.kept)) {
        Some(at) => {
            let old = all.remove(at);
            all.insert(0, old);
        }
        None => all.insert(0, entry),
    }
    all.truncate(COUNT);
    let mut room = ROOM;
    let fits = all
        .iter()
        .take_while(|e| {
            let size = size(&e.kept);
            let fits = size <= room;
            room = room.saturating_sub(size);
            fits
        })
        .count();
    // The newest stays whatever its size: keep.rs never reads more than
    // fits.
    all.truncate(fits.max(1));
}

fn size(kept: &Kept) -> usize {
    kept.iter().map(|(_, b)| b.len()).sum()
}

/// Whether two copies are the same, every type and byte.
fn same(a: &Kept, b: &Kept) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|((ma, ba), (mb, bb))| ma == mb && (Arc::ptr_eq(ba, bb) || ba == bb))
}

/// The bytes of one type of a copy.
fn of<'a>(kept: &'a Kept, mime: &str) -> Option<&'a [u8]> {
    kept.iter()
        .find(|(m, _)| m == mime)
        .map(|(_, b)| b.as_slice())
}

/// Whether what was copied is files that were cut, as GNOME's type or
/// KDE's says.
fn cut(kept: &Kept) -> bool {
    of(kept, GNOME_FILES).is_some_and(|g| g.starts_with(b"cut"))
        || of(kept, "application/x-kde-cutselection") == Some(b"1")
}

/// A copy's text, as the best type of text it was offered as.
fn text_of(kept: &Kept) -> Option<String> {
    let bytes = TEXT.iter().find_map(|t| of(kept, t))?;
    Some(String::from_utf8_lossy(bytes).into_owned())
}

/// What a copy is shown as: files if it names any, then a picture, then
/// its text.
fn shows(kept: &Kept) -> Shows {
    let files = of(kept, "text/uri-list")
        .map(oriel_ui::file_paths)
        .unwrap_or_default();
    if !files.is_empty() {
        return Shows::Files(files.iter().map(|p| name_of(p)).collect());
    }
    if let Some((_, png)) = kept.iter().find(|(m, _)| m.starts_with("image/")) {
        return Shows::Picture(png.clone());
    }
    if let Some(text) = text_of(kept) {
        let text = text.trim();
        let end = text
            .char_indices()
            .nth(SHOWN)
            .map_or(text.len(), |(i, _)| i);
        return Shows::Text(text[..end].to_owned());
    }
    Shows::Other(kept[0].0.clone())
}

/// A file's name, or its path if it has none (`/`).
fn name_of(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(types: &[(&str, &str)]) -> Kept {
        types
            .iter()
            .map(|(m, b)| (m.to_string(), Arc::new(b.as_bytes().to_vec())))
            .collect()
    }

    fn entry(id: u64, k: Kept) -> Entry {
        let shows = shows(&k);
        Entry { id, kept: k, shows }
    }

    #[test]
    fn the_same_copy_comes_to_the_front() {
        let mut all = Vec::new();
        add(&mut all, entry(1, kept(&[("text/plain", "a")])));
        add(&mut all, entry(2, kept(&[("text/plain", "b")])));
        add(&mut all, entry(3, kept(&[("text/plain", "a")])));
        let ids: Vec<_> = all.iter().map(|e| e.id).collect();
        assert_eq!(ids, [1, 2]);
        // Another type makes another copy.
        add(&mut all, entry(4, kept(&[("text/plain", "b"), ("text/html", "b")])));
        assert_eq!(all.len(), 3);
    }

    #[test]
    fn no_more_than_fit() {
        let mut all = Vec::new();
        for id in 0..COUNT as u64 + 5 {
            add(&mut all, entry(id, kept(&[("text/plain", &id.to_string())])));
        }
        assert_eq!(all.len(), COUNT);
        assert_eq!(all[0].id, COUNT as u64 + 4);

        let big = |id: u64| {
            let b = Arc::new(vec![id as u8; ROOM / 2 + 1]);
            entry(id, vec![("image/png".into(), b)])
        };
        let mut all = Vec::new();
        add(&mut all, big(1));
        add(&mut all, big(2));
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, 2);
    }

    #[test]
    fn what_it_shows() {
        let files = kept(&[
            (GNOME_FILES, "copy\nfile:///home/a/notes%20b.txt"),
            ("text/uri-list", "file:///home/a/notes%20b.txt\r\nfile:///home/a/x\r\n"),
            ("text/plain;charset=utf-8", "/home/a/notes b.txt\n/home/a/x"),
        ]);
        assert_eq!(
            shows(&files),
            Shows::Files(vec!["notes b.txt".into(), "x".into()])
        );
        assert_eq!(
            shows(&kept(&[("STRING", "x"), ("UTF8_STRING", "  héllo\n")])),
            Shows::Text("héllo".into())
        );
        let long = "字".repeat(SHOWN + 10);
        let Shows::Text(t) = shows(&kept(&[("text/plain", &long)])) else {
            panic!("not text")
        };
        assert_eq!(t.chars().count(), SHOWN);
        assert!(matches!(
            shows(&kept(&[("text/html", "<b>x</b>"), ("image/png", "png")])),
            Shows::Picture(_)
        ));
        assert_eq!(
            shows(&kept(&[("application/x-thing", "?")])),
            Shows::Other("application/x-thing".into())
        );
    }

    #[test]
    fn cut_files_are_not_kept() {
        assert!(cut(&kept(&[(GNOME_FILES, "cut\nfile:///a")])));
        assert!(cut(&kept(&[("application/x-kde-cutselection", "1")])));
        assert!(!cut(&kept(&[(GNOME_FILES, "copy\nfile:///a")])));
    }
}
