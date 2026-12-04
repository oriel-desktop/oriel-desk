//! The thread that reads the desktop's directory: what is in it, each
//! with its icon looked for in the theme, then a small picture of each
//! picture, and again whenever inotify says something in it changed.

use std::collections::HashMap;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use super::kinds::Kinds;
use super::{Item, News};
use crate::apps::{self, Entry};
use crate::icons;
use crate::watch::Watch;

/// The icons' size looked for: the desktop's at a scale of two.
const ICON: u32 = 128;
/// How big a small picture is made, at most, either way.
const THUMB: u32 = 192;
/// A picture bigger than this is not opened to be made small.
const BIGGEST: u64 = 64 << 20;
/// How long nothing changes before the directory is read again, so that
/// a file copied in or many moved at once are read once.
const QUIET: Duration = Duration::from_millis(200);

/// Reads `dir` and tells `tell` what is there, then again after each
/// change, for as long as the program runs. A directory that is not there
/// yet is looked for again every few seconds.
pub fn run(dir: PathBuf, tell: impl Fn(News)) {
    let kinds = Kinds::read(&apps::data_dirs());
    let mut icons: HashMap<String, Option<PathBuf>> = HashMap::new();
    let mut thumbs: HashMap<PathBuf, SystemTime> = HashMap::new();
    loop {
        let watch = Watch::new().filter(|w| w.add(&dir));
        let items = read(&dir, &kinds, &mut icons);
        let pictures: Vec<(PathBuf, SystemTime)> = items
            .iter()
            .filter(|i| i.picture)
            .map(|i| (i.path.clone(), i.modified))
            .collect();
        thumbs.retain(|p, _| pictures.iter().any(|(q, _)| q == p));
        tell(News::Items(items));
        for (path, modified) in pictures {
            if thumbs.get(&path) == Some(&modified) {
                continue;
            }
            thumbs.insert(path.clone(), modified);
            if let Some((w, h, pixels)) = thumbnail(&path) {
                tell(News::Thumb(path, w, h, pixels));
            }
        }
        match watch {
            Some(w) => w.wait(QUIET),
            None => std::thread::sleep(Duration::from_secs(5)),
        }
    }
}

/// What is in the directory, but what is hidden, in no order: they are
/// put in one where they are shown (`arrange`).
fn read(dir: &Path, kinds: &Kinds, icons: &mut HashMap<String, Option<PathBuf>>) -> Vec<Item> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    read.flatten()
        .filter(|e| !e.file_name().as_bytes().starts_with(b"."))
        .filter_map(|e| item(e.path(), kinds, icons))
        .collect()
}

fn item(
    path: PathBuf,
    kinds: &Kinds,
    icons: &mut HashMap<String, Option<PathBuf>>,
) -> Option<Item> {
    // What a link points at, and a link to nothing as a file.
    let meta = std::fs::metadata(&path)
        .or_else(|_| std::fs::symlink_metadata(&path))
        .ok()?;
    let file_name = path.file_name()?.to_string_lossy().into_owned();
    let mut look = |names: Vec<String>| {
        names.iter().find_map(|n| {
            icons
                .entry(n.clone())
                .or_insert_with(|| icons::lookup(n, ICON))
                .clone()
        })
    };
    let launcher = launcher(&path, &meta);
    let mut name = file_name.clone();
    let mut picture = false;
    let mut kind = String::from("inode/directory");
    let icon = if meta.is_dir() {
        look(vec!["folder".into()])
    } else if let Some(entry) = &launcher {
        name = entry.name.clone();
        kind = "application/x-desktop".into();
        let own = entry.icon.clone().filter(|i| !i.is_empty());
        match own {
            Some(i) if i.starts_with('/') => Some(PathBuf::from(i)),
            Some(i) => look(vec![i, "application-x-executable".into()]),
            None => look(vec!["application-x-executable".into()]),
        }
    } else {
        let mime = kinds.mime(&file_name).unwrap_or("application/octet-stream");
        kind = mime.to_owned();
        if mime == "image/svg+xml" {
            Some(path.clone())
        } else {
            picture = matches!(
                mime,
                "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp"
            ) && meta.len() <= BIGGEST;
            look(kinds.icons(mime))
        }
    };
    Some(Item {
        name,
        folder: meta.is_dir(),
        kind,
        icon,
        launcher,
        picture,
        modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        path,
    })
}

/// The application a desktop entry on the desktop starts, when it is one
/// the user may run: it may be executed, as file managers ask of a
/// launcher before trusting it. Another is opened as any file is.
fn launcher(path: &Path, meta: &std::fs::Metadata) -> Option<Entry> {
    if path.extension()? != "desktop" || !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let id = path.file_stem()?.to_string_lossy().into_owned();
    apps::parse(id, &text)
}

/// A picture made small enough for the desktop, as straight RGBA.
fn thumbnail(path: &Path) -> Option<(u32, u32, Arc<[u8]>)> {
    let mut reader = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(512 << 20);
    reader.limits(limits);
    let picture = reader.decode().ok()?.thumbnail(THUMB, THUMB).into_rgba8();
    let (w, h) = picture.dimensions();
    Some((w, h, picture.into_raw().into()))
}
