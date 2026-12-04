//! Icons by name in the icon theme, as the freedesktop specification
//! looks for them: the user's theme, the themes it inherits, `hicolor`,
//! then `/usr/share/pixmaps`. A name is looked for once, on another
//! thread, and what was found kept; until then the icon is not there, and
//! what is there is looked at again only when told to (`again`).

use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use oriel_ui::{Signal, UiDispatcher, background, signal};

/// The size looked for, in pixels: the dock's icons at a scale of two.
const SIZE: u32 = 96;

thread_local! {
    /// What was found for each name looked for.
    static FOUND: OnceCell<Signal<HashMap<String, Option<PathBuf>>>> = const { OnceCell::new() };
    /// The names being looked for. Not a signal: asking is no change.
    static LOOKING: RefCell<HashSet<String>> = RefCell::default();
}

/// Makes the cache. Called once, before anything asks.
pub fn start() {
    FOUND.with(|c| {
        let _ = c.set(signal(HashMap::new()));
    });
}

/// The picture of an icon, followed: a name in the icon theme, or a path.
/// `None` until it is found, and when it is not there.
pub fn path(name: &str) -> Option<PathBuf> {
    path_in(name, None)
}

/// The same, looked for first in a directory of a program's own (a tray
/// item's `IconThemePath`).
pub fn path_in(name: &str, own: Option<&str>) -> Option<PathBuf> {
    if name.starts_with('/') {
        return Some(PathBuf::from(name));
    }
    let key = match own {
        Some(dir) => format!("{dir}\n{name}"),
        None => name.to_owned(),
    };
    let found = FOUND.with(|c| *c.get().expect("icons::start was called"));
    if let Some(f) = found.with(|m| m.get(&key).cloned()) {
        return f;
    }
    if !LOOKING.with(|l| l.borrow_mut().insert(key.clone())) {
        return None;
    }
    let ui = UiDispatcher::current();
    let (name, own) = (name.to_owned(), own.map(PathBuf::from));
    std::thread::spawn(move || {
        let path = own
            .and_then(|dir| in_dir(&dir, &name, 3))
            .or_else(|| lookup(&name, SIZE));
        ui.post(move || {
            FOUND.with(|c| {
                if let Some(found) = c.get() {
                    LOOKING.with(|l| l.borrow_mut().remove(&key));
                    found.update(|m| {
                        m.insert(key, path);
                    });
                }
            })
        });
    });
    None
}

/// Has the names that were not found, and those whose picture is no
/// longer there, looked for again when next asked for, in the themes as
/// they are now: icons came or went. Not called on the UI thread, whose
/// `ui` is.
pub fn again(ui: &UiDispatcher) {
    themes().lock().unwrap_or_else(|e| e.into_inner()).clear();
    ui.post(|| {
        let Some(found) = FOUND.with(|c| c.get().copied()) else {
            return;
        };
        let kept = found.get_untracked();
        let gone = move || -> Vec<String> {
            kept.into_iter()
                .filter(|(_, path)| !path.as_ref().is_some_and(|p| p.is_file()))
                .map(|(key, _)| key)
                .collect()
        };
        background(gone, move |gone| {
            if !gone.is_empty() {
                found.update(|m| m.retain(|key, _| !gone.contains(key)));
            }
        });
    });
}

/// `name.svg` or `name.png` in a directory or those under it, `depth`
/// deep at most, the largest PNG of those found when there is no SVG.
fn in_dir(dir: &Path, name: &str, depth: u32) -> Option<PathBuf> {
    let svg = dir.join(format!("{name}.svg"));
    if svg.is_file() {
        return Some(svg);
    }
    let png = dir.join(format!("{name}.png"));
    let mut found = png.is_file().then_some(png);
    if depth > 0
        && let Ok(read) = std::fs::read_dir(dir)
    {
        for sub in read.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
            if let Some(f) = in_dir(&sub, name, depth - 1) {
                if f.extension().is_some_and(|e| e == "svg") {
                    return Some(f);
                }
                let size = |p: &Path| image_side(p).unwrap_or(0);
                if found.as_deref().is_none_or(|old| size(&f) > size(old)) {
                    found = Some(f);
                }
            }
        }
    }
    found
}

/// The width of a PNG, from its header.
fn image_side(p: &Path) -> Option<u32> {
    use std::io::Read;
    let mut head = [0u8; 24];
    std::fs::File::open(p).ok()?.read_exact(&mut head).ok()?;
    Some(u32::from_be_bytes([head[16], head[17], head[18], head[19]]))
}

/// What one directory of a theme holds.
struct Dir {
    path: String,
    size: u32,
    scale: u32,
    min: u32,
    max: u32,
    threshold: u32,
    kind: Kind,
}

#[derive(PartialEq)]
enum Kind {
    Fixed,
    Scalable,
    Threshold,
}

impl Dir {
    /// How far its icons are from `size`, as the specification measures.
    fn distance(&self, size: u32) -> u32 {
        let (lo, hi) = match self.kind {
            Kind::Fixed => (self.size, self.size),
            Kind::Scalable => (self.min, self.max),
            Kind::Threshold => (
                self.size.saturating_sub(self.threshold),
                self.size + self.threshold,
            ),
        };
        let (lo, hi) = (lo * self.scale, hi * self.scale);
        if size < lo {
            lo - size
        } else {
            size.saturating_sub(hi)
        }
    }
}

struct Theme {
    /// The directories of icons with that theme's name in them.
    roots: Vec<PathBuf>,
    dirs: Vec<Dir>,
    inherits: Vec<String>,
}

fn themes() -> &'static Mutex<HashMap<String, Option<Arc<Theme>>>> {
    static THEMES: OnceLock<Mutex<HashMap<String, Option<Arc<Theme>>>>> = OnceLock::new();
    THEMES.get_or_init(Default::default)
}

fn theme(name: &str) -> Option<Arc<Theme>> {
    let mut themes = themes().lock().unwrap_or_else(|e| e.into_inner());
    themes
        .entry(name.to_owned())
        .or_insert_with(|| read_theme(name).map(Arc::new))
        .clone()
}

fn read_theme(name: &str) -> Option<Theme> {
    let roots: Vec<PathBuf> = crate::apps::icon_dirs()
        .into_iter()
        .map(|d| d.join(name))
        .filter(|d| d.is_dir())
        .collect();
    let index = roots
        .iter()
        .find_map(|r| std::fs::read_to_string(r.join("index.theme")).ok())?;
    let mut groups: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut group = String::new();
    for line in index.lines().map(str::trim) {
        if let Some(g) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            group = g.to_owned();
        } else if let Some((k, v)) = line.split_once('=') {
            groups
                .entry(group.clone())
                .or_default()
                .insert(k.trim().to_owned(), v.trim().to_owned());
        }
    }
    let head = groups.get("Icon Theme")?;
    let list = |k: &str| -> Vec<String> {
        head.get(k)
            .map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut names = list("Directories");
    names.extend(list("ScaledDirectories"));
    let dirs = names
        .into_iter()
        .filter_map(|path| {
            let g = groups.get(&path)?;
            let num = |k: &str| g.get(k).and_then(|v| v.parse().ok());
            let size = num("Size")?;
            let kind = match g.get("Type").map(String::as_str) {
                Some("Fixed") => Kind::Fixed,
                Some("Scalable") => Kind::Scalable,
                _ => Kind::Threshold,
            };
            Some(Dir {
                size,
                scale: num("Scale").unwrap_or(1).max(1),
                min: num("MinSize").unwrap_or(size),
                max: num("MaxSize").unwrap_or(size),
                threshold: num("Threshold").unwrap_or(2),
                kind,
                path,
            })
        })
        .collect();
    Some(Theme {
        roots,
        dirs,
        inherits: list("Inherits"),
    })
}

/// The icon theme the user chose: GTK's settings, then GNOME's, then
/// Adwaita.
fn chosen() -> String {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    let from_ini = config
        .iter()
        .flat_map(|c| ["gtk-4.0", "gtk-3.0"].map(|g| c.join(g).join("settings.ini")));
    for ini in from_ini {
        let Ok(text) = std::fs::read_to_string(ini) else {
            continue;
        };
        for line in text.lines() {
            if let Some((k, v)) = line.split_once('=')
                && k.trim() == "gtk-icon-theme-name"
            {
                return v.trim().trim_matches('"').to_owned();
            }
        }
    }
    let gsettings = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "icon-theme"])
        .output();
    if let Ok(out) = gsettings
        && out.status.success()
    {
        let name = String::from_utf8_lossy(&out.stdout)
            .trim()
            .trim_matches('\'')
            .to_owned();
        if !name.is_empty() {
            return name;
        }
    }
    "Adwaita".into()
}

fn chosen_once() -> &'static str {
    static CHOSEN: OnceLock<String> = OnceLock::new();
    CHOSEN.get_or_init(chosen)
}

/// Looks for an icon in the theme chosen and those it inherits, then in
/// hicolor and the pixmaps.
pub fn lookup(name: &str, size: u32) -> Option<PathBuf> {
    let mut order = Vec::new();
    let mut queue = vec![chosen_once().to_owned()];
    while let Some(t) = queue.pop() {
        if t == "hicolor" || order.contains(&t) {
            continue;
        }
        if let Some(theme) = theme(&t) {
            // Depth first, in the order given.
            queue.extend(theme.inherits.iter().rev().cloned());
        }
        order.push(t);
    }
    order.push("hicolor".into());
    for t in order {
        if let Some(theme) = theme(&t)
            && let Some(found) = in_theme(&theme, name, size)
        {
            return Some(found);
        }
    }
    ["png", "svg", "xpm"]
        .iter()
        .map(|ext| Path::new("/usr/share/pixmaps").join(format!("{name}.{ext}")))
        .find(|p| p.is_file())
}

fn in_theme(theme: &Theme, name: &str, size: u32) -> Option<PathBuf> {
    let mut dirs: Vec<&Dir> = theme.dirs.iter().collect();
    // The nearest first; of those as near, the larger first, so that an
    // icon is drawn smaller rather than larger.
    dirs.sort_by_key(|d| (d.distance(size), std::cmp::Reverse(d.size * d.scale)));
    for dir in dirs {
        for root in &theme.roots {
            for ext in ["svg", "png"] {
                let p = root.join(&dir.path).join(format!("{name}.{ext}"));
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}
