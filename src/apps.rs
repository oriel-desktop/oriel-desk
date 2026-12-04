//! The applications the desktop knows of: their desktop entries, read on
//! another thread, by which a window's app id is given a name and an
//! icon, and by which an application is started.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use oriel_ui::{Signal, signal};

/// A desktop entry, as far as the dock wants one.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// Its id: the file's path under `applications/`, `/` made `-`,
    /// without `.desktop`.
    pub id: String,
    /// In the session's language where the entry has it.
    pub name: String,
    pub icon: Option<String>,
    /// What `Exec` says, split into words, field codes left out.
    pub exec: Vec<String>,
    pub terminal: bool,
    pub dir: Option<String>,
    pub wm_class: Option<String>,
    /// Whether it is shown among the applications: it does not ask not
    /// to be (`NoDisplay`), it is for this desktop (`meant`), and it is
    /// not another desktop's settings. One that is not may still be what
    /// a window is of.
    pub shown: bool,
    /// What else it offers to do (`Actions`), in the order it lists them.
    pub actions: Vec<Action>,
}

/// One of an entry's actions (a `[Desktop Action …]` group): another
/// way to start it, such as a private window.
#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    /// In the session's language where the entry has it.
    pub name: String,
    /// As `Entry::exec`.
    pub exec: Vec<String>,
}

/// The settings of other desktops, which would set nothing here, whose
/// entries ask to be shown everywhere all the same: KDE has one for
/// every desktop but its own, and Deepin's names no desktop. Those of
/// the rest say whose they are (`OnlyShowIn`).
const OTHERS_SETTINGS: [&str; 3] = [
    "kdesystemsettings",
    "dde-control-center",
    "org.deepin.dde.control-center",
];

thread_local! {
    static ENTRIES: OnceCell<Signal<Vec<Entry>>> = const { OnceCell::new() };
}

/// Makes the entries, none until whoever reads them (`read_all`) sets
/// them. Called once, before anything asks.
pub fn start() {
    ENTRIES.with(|c| {
        let _ = c.set(signal(Vec::new()));
    });
}

/// Puts what was read in place of the entries there were.
pub fn set(all: Vec<Entry>) {
    entries().set(all);
}

/// The entries, followed: none until they have been read.
pub fn entries() -> Signal<Vec<Entry>> {
    ENTRIES.with(|c| *c.get().expect("apps::start was called"))
}

/// The entry an app id is of, as best it can be told: its id, the same
/// but for case, its `StartupWMClass`, the last part of a reverse-domain
/// id (`org.gnome.Nautilus` for `nautilus`), or the program it runs.
pub fn find<'a>(entries: &'a [Entry], app: &str) -> Option<&'a Entry> {
    if app.is_empty() {
        return None;
    }
    let lower = app.to_lowercase();
    let last = |id: &str| id.rsplit('.').next().unwrap_or(id).to_lowercase();
    let program = |e: &Entry| {
        e.exec
            .first()
            .and_then(|p| Path::new(p).file_name())
            .map(|p| p.to_string_lossy().to_lowercase())
    };
    entries
        .iter()
        .find(|e| e.id == app)
        .or_else(|| entries.iter().find(|e| e.id.to_lowercase() == lower))
        .or_else(|| {
            entries.iter().find(|e| {
                e.wm_class
                    .as_ref()
                    .is_some_and(|c| c.to_lowercase() == lower)
            })
        })
        .or_else(|| entries.iter().find(|e| last(&e.id) == lower))
        .or_else(|| {
            entries
                .iter()
                .find(|e| program(e).as_deref() == Some(&lower))
        })
}

/// Where desktop entries are: the user's first, so that theirs hide the
/// system's of the same id.
pub fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    let system = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    home.into_iter()
        .chain(
            system
                .split(':')
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
        )
        .collect()
}

pub fn icon_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".icons"))
        .into_iter()
        .collect();
    dirs.extend(data_dirs().into_iter().map(|d| d.join("icons")));
    dirs
}

/// Reads every entry there is; `into` is told each directory before it
/// is read.
pub fn read_all(into: impl Fn(&Path)) -> Vec<Entry> {
    let mut seen = HashSet::new();
    let mut all = Vec::new();
    for dir in data_dirs() {
        walk(&dir.join("applications"), "", &into, &mut seen, &mut all);
    }
    all
}

fn walk(
    dir: &Path,
    prefix: &str,
    into: &impl Fn(&Path),
    seen: &mut HashSet<String>,
    all: &mut Vec<Entry>,
) {
    into(dir);
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    let mut names: Vec<_> = read.flatten().collect();
    names.sort_by_key(|e| e.file_name());
    for e in names {
        let name = e.file_name().to_string_lossy().into_owned();
        let path = e.path();
        if path.is_dir() {
            walk(&path, &format!("{prefix}{name}-"), into, seen, all);
        } else if let Some(stem) = name.strip_suffix(".desktop") {
            let id = format!("{prefix}{stem}");
            if seen.insert(id.clone())
                && let Some(entry) = std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|text| parse(id, &text))
            {
                all.push(entry);
            }
        }
    }
}

/// Reads an entry: its `[Desktop Entry]` group and the actions it
/// lists; none for one hidden or not an application.
pub fn parse(id: String, text: &str) -> Option<Entry> {
    let mut groups: HashMap<&str, HashMap<&str, String>> = HashMap::new();
    let mut group = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            group = Some(name);
            continue;
        }
        let (Some(g), false) = (group, line.starts_with('#')) else {
            continue;
        };
        if let Some((k, v)) = line.split_once('=') {
            groups
                .entry(g)
                .or_default()
                .insert(k.trim(), unescape(v.trim()));
        }
    }
    let langs = oriel_ui_i18n::entry_languages();
    let main = groups.get("Desktop Entry")?;
    let get =
        |keys: &HashMap<&str, String>, k: &str| keys.get(k).filter(|v| !v.is_empty()).cloned();
    let named = |keys: &HashMap<&str, String>| {
        langs
            .iter()
            .find_map(|l| get(keys, &format!("Name[{l}]")))
            .or_else(|| get(keys, "Name"))
    };
    let exec = |keys: &HashMap<&str, String>| {
        get(keys, "Exec")
            .map(|e| split_exec(&e))
            .unwrap_or_default()
    };
    if get(main, "Type").as_deref() != Some("Application")
        || get(main, "Hidden").as_deref() == Some("true")
    {
        return None;
    }
    let actions = get(main, "Actions")
        .unwrap_or_default()
        .split(';')
        .filter(|a| !a.is_empty())
        .filter_map(|a| {
            let keys = groups.get(format!("Desktop Action {a}").as_str())?;
            let action = Action {
                name: named(keys)?,
                exec: exec(keys),
            };
            (!action.exec.is_empty()).then_some(action)
        })
        .collect();
    Some(Entry {
        name: named(main)?,
        icon: get(main, "Icon"),
        exec: exec(main),
        terminal: get(main, "Terminal").as_deref() == Some("true"),
        dir: get(main, "Path"),
        wm_class: get(main, "StartupWMClass"),
        shown: get(main, "NoDisplay").as_deref() != Some("true")
            && meant(
                &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
                get(main, "OnlyShowIn").as_deref(),
                get(main, "NotShowIn").as_deref(),
            )
            && !OTHERS_SETTINGS.contains(&id.as_str()),
        actions,
        id,
    })
}

/// Whether an entry that says this of where to show it (`OnlyShowIn`,
/// `NotShowIn`) is for the desktop of these names (`XDG_CURRENT_DESKTOP`):
/// the first of them that the entry speaks of decides.
pub fn meant(desktops: &str, only: Option<&str>, not: Option<&str>) -> bool {
    let says = |list: Option<&str>, d| list.is_some_and(|l| l.split(';').any(|x| x == d));
    for d in desktops.split(':').filter(|d| !d.is_empty()) {
        if says(only, d) {
            return true;
        }
        if says(not, d) {
            return false;
        }
    }
    only.is_none()
}

/// A value's escapes: `\s`, `\n`, `\t`, `\r`, `\\`.
fn unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(o) => out.push(o),
            None => {}
        }
    }
    out
}

/// `Exec` as words: quoted ones as one, without the field codes, since
/// the dock gives an application no files.
fn split_exec(exec: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut any = false;
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            '\\' if quoted => {
                if let Some(n) = chars.next() {
                    word.push(n);
                }
            }
            ' ' | '\t' if !quoted => {
                if any || !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                any = false;
            }
            // A field code (%f, %U, %i…) says what is given; nothing is.
            '%' => {
                if chars.next() == Some('%') {
                    word.push('%');
                }
            }
            c => word.push(c),
        }
    }
    if any || !word.is_empty() {
        words.push(word);
    }
    words.retain(|w| !w.is_empty());
    words
}

/// Starts an application as the desktop starts them: with `oriel-run`,
/// a service of the user's systemd of its own; without it, as a child.
pub fn launch(entry: &Entry) {
    run(entry, &entry.exec);
}

/// Starts one of an application's actions, as the application itself
/// would be.
pub fn launch_action(entry: &Entry, action: &Action) {
    run(entry, &action.exec);
}

fn run(entry: &Entry, exec: &[String]) {
    let mut command = exec.to_vec();
    if command.is_empty() {
        return;
    }
    if entry.terminal {
        command.insert(0, "xdg-terminal-exec".into());
    }
    run_as(&entry.id, entry.dir.clone(), command);
}

/// Starts a command as the application `id` would be started, for a
/// program of the desktop's own that has no entry to go by.
pub fn run_as(id: &str, dir: Option<String>, command: Vec<String>) {
    if command.is_empty() {
        return;
    }
    let id = id.to_owned();
    std::thread::spawn(move || {
        let mut run = Command::new("oriel-run");
        run.args(["--app", &id]);
        if let Some(dir) = &dir {
            run.args(["--dir", dir]);
        }
        run.arg("--").args(&command).stdin(Stdio::null());
        if run.status().is_ok_and(|s| s.success()) {
            return;
        }
        let mut direct = Command::new(&command[0]);
        direct.args(&command[1..]).stdin(Stdio::null());
        if let Some(dir) = &dir {
            direct.current_dir(dir);
        }
        if let Err(e) = direct.spawn() {
            log::warn!("cannot start {id}: {e}");
        }
    });
}

/// Opens an address or a file with what opens it.
pub fn open(address: &str) {
    let address = address.to_owned();
    std::thread::spawn(move || {
        for (program, args) in [
            ("oriel-run", &["--open"][..]),
            ("gio", &["open"]),
            ("xdg-open", &[]),
        ] {
            let status = Command::new(program)
                .args(args)
                .arg(&address)
                .stdin(Stdio::null())
                .status();
            if status.is_ok_and(|s| s.success()) {
                return;
            }
        }
        log::warn!("cannot open {address}");
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_words() {
        assert_eq!(split_exec("firefox %u"), ["firefox"]);
        assert_eq!(
            split_exec(r#""/opt/My App/app" --flag=%% -x "a \"b\"" %F"#),
            ["/opt/My App/app", "--flag=%", "-x", "a \"b\""]
        );
    }

    #[test]
    fn walked_into_every_directory() {
        let top = std::env::temp_dir().join(format!("oriel-desk-apps-{}", std::process::id()));
        std::fs::create_dir_all(top.join("wine/Programs")).unwrap();
        let text = "[Desktop Entry]\nType=Application\nName=A\nExec=a\n";
        std::fs::write(top.join("a.desktop"), text).unwrap();
        std::fs::write(top.join("wine/Programs/b.desktop"), text).unwrap();
        let dirs = std::cell::RefCell::new(Vec::new());
        let mut all = Vec::new();
        let into = |d: &Path| dirs.borrow_mut().push(d.to_owned());
        walk(&top, "", &into, &mut HashSet::new(), &mut all);
        std::fs::remove_dir_all(&top).unwrap();
        let ids: Vec<_> = all.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["a", "wine-Programs-b"]);
        let dirs = dirs.into_inner();
        assert_eq!(
            dirs,
            [top.clone(), top.join("wine"), top.join("wine/Programs")]
        );
    }

    #[test]
    fn meant_for_this_desktop() {
        assert!(meant("oriel", None, None));
        assert!(!meant("oriel", Some("GNOME;Unity;"), None));
        assert!(!meant("oriel", Some("COSMIC"), None));
        assert!(meant("oriel", None, Some("KDE;")));
        assert!(!meant("oriel", None, Some("KDE;oriel")));
        // The first name that is spoken of decides.
        assert!(meant("oriel:GNOME", Some("GNOME;"), None));
        assert!(meant("oriel:GNOME", Some("oriel;"), Some("GNOME;")));
    }

    #[test]
    fn others_settings_not_shown() {
        let shown = |id: &str, more: &str| {
            let text = format!("[Desktop Entry]\nType=Application\nName=S\nExec=s\n{more}");
            parse(id.into(), &text).unwrap().shown
        };
        assert!(shown("oriel-settings", ""));
        assert!(!shown("other-settings", "OnlyShowIn=Other;\n"));
        assert!(!shown("kdesystemsettings", "NotShowIn=KDE;\n"));
        assert!(!shown("org.deepin.dde.control-center", ""));
    }

    #[test]
    fn entry_parsed() {
        let e = parse(
            "org.gnome.Nautilus".into(),
            "[Desktop Entry]\nType=Application\nName=Files\nIcon=org.gnome.Nautilus\n\
             Exec=nautilus --new-window %U\nActions=new;gone;\n\
             [Desktop Action new]\nName=New\nExec=nautilus --new %U\n",
        )
        .unwrap();
        assert_eq!(e.exec, ["nautilus", "--new-window"]);
        assert_eq!(e.actions.len(), 1);
        assert_eq!(e.actions[0].name, "New");
        assert_eq!(e.actions[0].exec, ["nautilus", "--new"]);
        let all = [e];
        assert!(find(&all, "nautilus").is_some());
        assert!(find(&all, "org.gnome.nautilus").is_some());
        assert!(find(&all, "firefox").is_none());
    }
}
