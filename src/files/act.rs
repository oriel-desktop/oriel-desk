//! What can be done to the files on the desktop: opening, renaming,
//! moving into a folder, making a folder, moving to the trash, putting
//! on the clipboard, and bringing files in from elsewhere (pasted, or
//! dropped by another program). What is done to the directory is seen
//! again by its thread through inotify; the places kept by name follow a
//! file renamed or moved away at once.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use super::arrange::{key, save};
use super::{Desk, Item};
use crate::apps;
use crate::lang::tr;

/// Opens a file with what opens its kind, or starts a launcher's
/// application.
pub fn open(it: &Item) {
    match &it.launcher {
        Some(entry) => apps::launch(entry),
        None => apps::open(&it.path.to_string_lossy()),
    }
}

/// The files chosen, in the order they are listed.
pub fn chosen(d: Desk) -> Vec<Item> {
    d.items.with_untracked(|items| {
        d.chosen.with_untracked(|c| {
            items
                .iter()
                .filter(|i| c.contains(&i.path))
                .cloned()
                .collect()
        })
    })
}

/// Moves files to the trash, with `gio`, on a thread of its own.
pub fn trash(paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        let trashed = Command::new("gio")
            .arg("trash")
            .arg("--")
            .args(&paths)
            .stdin(Stdio::null())
            .status();
        if !trashed.is_ok_and(|s| s.success()) {
            log::warn!("cannot move {paths:?} to the trash");
        }
    });
}

/// Whether a name may be given to a file: something, with no `/`, and
/// neither `.` nor `..`.
fn fit_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\0']) && name != "." && name != ".."
}

/// Renames a file in its directory, unless the name is not one a file
/// may have or another file has it already; it stays chosen, and keeps
/// its place.
pub fn rename(d: Desk, from: &Path, to: &str) {
    let to = to.trim();
    let old = key(from);
    if to == old || !fit_name(to) {
        return;
    }
    let dest = from.with_file_name(to);
    if dest.symlink_metadata().is_ok() {
        log::warn!("cannot rename {}: {to} is there already", from.display());
        return;
    }
    if let Err(e) = std::fs::rename(from, &dest) {
        log::warn!("cannot rename {}: {e}", from.display());
        return;
    }
    d.places.update(|p| {
        if let Some(c) = p.remove(&old) {
            p.insert(to.to_owned(), c);
        }
    });
    save(&d.places.get_untracked());
    d.chosen.set(HashSet::from([dest]));
}

/// Moves files into a folder, each unless one of its name is there
/// already; they are no longer on the desktop, nor their places kept.
pub fn move_into(d: Desk, paths: &[PathBuf], folder: &Path) {
    let mut gone = Vec::new();
    for p in paths {
        if p == folder || folder.starts_with(p) {
            continue;
        }
        let Some(name) = p.file_name() else { continue };
        let dest = folder.join(name);
        if dest.symlink_metadata().is_ok() {
            log::warn!(
                "cannot move {}: {} is there already",
                p.display(),
                dest.display()
            );
            continue;
        }
        match std::fs::rename(p, &dest) {
            Ok(()) => gone.push(key(p)),
            Err(e) => log::warn!("cannot move {} into {}: {e}", p.display(), folder.display()),
        }
    }
    if !gone.is_empty() {
        d.places
            .update(|p| p.retain(|name, _| !gone.contains(name)));
        save(&d.places.get_untracked());
    }
}

/// Makes a folder on the desktop, named as no other there is, and says
/// which.
pub fn new_folder(dir: &Path) -> Option<PathBuf> {
    let base = tr!("Untitled Folder");
    let _ = std::fs::create_dir_all(dir);
    for n in 1.. {
        let name = if n == 1 {
            base.to_owned()
        } else {
            format!("{base} {n}")
        };
        let path = dir.join(name);
        match std::fs::create_dir(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                log::warn!("cannot make a folder in {}: {e}", dir.display());
                return None;
            }
            Ok(()) => return Some(path),
        }
    }
    None
}

/// How files are brought in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum How {
    Copy,
    Move,
}

/// What a file manager puts on the clipboard for files, which says
/// whether they were cut: `copy` or `cut`, then a `file://` address a
/// line. Nautilus's and most others'.
pub const GNOME_FILES: &str = "x-special/gnome-copied-files";

/// Puts files on the clipboard, copied or cut, as file managers put them
/// there: for those that know GNOME's or KDE's type for it, as a
/// `text/uri-list`, and as their paths for what takes only text.
pub fn put_on_clipboard(paths: &[PathBuf], how: How) {
    if paths.is_empty() {
        return;
    }
    let list = oriel_ui::uri_list(paths);
    let mut gnome = match how {
        How::Copy => b"copy\n".to_vec(),
        How::Move => b"cut\n".to_vec(),
    };
    gnome.extend_from_slice(&list);
    let plain: Vec<String> = paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let cut = if how == How::Move { "1" } else { "0" };
    crate::clipboard::copy(vec![
        (GNOME_FILES.into(), Arc::new(gnome)),
        ("text/uri-list".into(), Arc::new(list)),
        (
            "application/x-kde-cutselection".into(),
            Arc::new(cut.into()),
        ),
        (
            "text/plain;charset=utf-8".into(),
            Arc::new(plain.join("\n").into_bytes()),
        ),
    ]);
}

/// What GNOME's type for files on the clipboard says: whether they were
/// cut, and which.
pub fn read_gnome_files(data: &[u8]) -> (How, Vec<PathBuf>) {
    let (first, rest) = match data.iter().position(|&b| b == b'\n') {
        Some(i) => (&data[..i], &data[i + 1..]),
        None => (data, &[][..]),
    };
    let how = if first.trim_ascii() == b"cut" {
        How::Move
    } else {
        How::Copy
    };
    (how, oriel_ui::file_paths(rest))
}

/// Brings files into a directory, copied or moved, each under its own
/// name or, where another file has it, with a number after it
/// (`notes (2).txt`), with `cp -a` or `mv` on a thread of its own. A file
/// moved into the directory it is in already, or a folder into itself,
/// is left. Says the names they will have, for placing them before
/// they are there.
pub fn bring(sources: Vec<PathBuf>, into: &Path, how: How) -> Vec<String> {
    let mut taken = HashSet::new();
    let mut jobs = Vec::new();
    for src in sources {
        let Some(name) = src.file_name() else {
            continue;
        };
        if into.starts_with(&src) || (how == How::Move && src.parent() == Some(into)) {
            continue;
        }
        let dest = free_name(into, name, &mut taken);
        jobs.push((src, dest));
    }
    let names = jobs.iter().map(|(_, d)| key_of(d)).collect();
    if jobs.is_empty() {
        return names;
    }
    std::thread::spawn(move || {
        for (src, dest) in jobs {
            let mut run = match how {
                How::Copy => {
                    let mut c = Command::new("cp");
                    c.arg("-a");
                    c
                }
                How::Move => Command::new("mv"),
            };
            let done = run
                .arg("-T")
                .arg("--")
                .arg(&src)
                .arg(&dest)
                .stdin(Stdio::null())
                .status();
            if !done.is_ok_and(|s| s.success()) {
                log::warn!("cannot bring {} to {}", src.display(), dest.display());
            }
        }
    });
    names
}

fn key_of(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `name` in `dir`, or the first `stem (n).ext` there that no file has
/// and is not `taken` already.
fn free_name(dir: &Path, name: &OsStr, taken: &mut HashSet<PathBuf>) -> PathBuf {
    let free =
        |p: &Path, taken: &HashSet<PathBuf>| p.symlink_metadata().is_err() && !taken.contains(p);
    let first = dir.join(name);
    let found = if free(&first, taken) {
        first
    } else {
        let name = name.to_string_lossy();
        let (stem, ext) = match name.rfind('.') {
            Some(i) if i > 0 => (&name[..i], &name[i..]),
            _ => (&name[..], ""),
        };
        (2..)
            .map(|n| dir.join(format!("{stem} ({n}){ext}")))
            .find(|p| free(p, taken))
            .expect("numbers never end")
    };
    taken.insert(found.clone());
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_a_file_may_have() {
        assert!(fit_name("notes.txt"));
        assert!(fit_name(".hidden"));
        assert!(!fit_name(""));
        assert!(!fit_name("a/b"));
        assert!(!fit_name(".."));
    }

    #[test]
    fn files_on_the_clipboard() {
        let (how, paths) = read_gnome_files(b"cut\nfile:///d/a%20b.txt\nfile:///d/c");
        assert_eq!(how, How::Move);
        assert_eq!(paths, [PathBuf::from("/d/a b.txt"), PathBuf::from("/d/c")]);
        assert_eq!(read_gnome_files(b"copy\n").0, How::Copy);
    }

    #[test]
    fn a_name_of_its_own() {
        let dir = std::env::temp_dir().join(format!("oriel-desk-names-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("notes.txt"), "").unwrap();
        let mut taken = HashSet::new();
        let a = free_name(&dir, OsStr::new("notes.txt"), &mut taken);
        let b = free_name(&dir, OsStr::new("notes.txt"), &mut taken);
        let c = free_name(&dir, OsStr::new("new"), &mut taken);
        assert_eq!(a, dir.join("notes (2).txt"));
        assert_eq!(b, dir.join("notes (3).txt"));
        assert_eq!(c, dir.join("new"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
