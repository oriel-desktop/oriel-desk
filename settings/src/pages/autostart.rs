//! What starts by itself when the session begins, as the XDG Autostart
//! Specification has it: the desktop entries in the autostart directory
//! of the user and in those of the system. Of entries of one name the one
//! in the directory that comes first counts, the user's before the
//! system's; one that says `Hidden=true` starts nothing, which is how one
//! is turned off here: by an entry of that name in the user's directory,
//! copied from the system's, and done away with again when it says
//! nothing more than that one. What starts them is systemd
//! (`xdg-desktop-autostart.target`, which the session wants), so those its
//! generator leaves out are not here either: what runs nothing, and what
//! says `X-systemd-skip`, being a unit of its own.

use std::path::{Path, PathBuf};

use oriel_ui::*;
use oriel_ui_widgets::*;

use crate::apps;
use crate::kit::{self, by, card, line, section};
use crate::lang::tr;
use crate::system::{config_home, entry_keys, said};

#[derive(Clone, PartialEq)]
struct Entry {
    id: String,
    name: String,
    detail: String,
    /// The system's entry it stands before or is, if there is one.
    below: Option<PathBuf>,
    enabled: bool,
}

fn home() -> PathBuf {
    config_home().join("autostart")
}

fn dirs() -> Vec<PathBuf> {
    let system = std::env::var("XDG_CONFIG_DIRS")
        .ok()
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| "/etc/xdg".into());
    std::iter::once(home())
        .chain(
            system
                .split(':')
                .filter(|d| !d.is_empty())
                .map(|d| Path::new(d).join("autostart")),
        )
        .collect()
}

fn on_path(program: &str) -> bool {
    if program.starts_with('/') {
        return Path::new(program).exists();
    }
    std::env::var("PATH")
        .unwrap_or_default()
        .split(':')
        .any(|d| Path::new(d).join(program).exists())
}

fn entries() -> Vec<Entry> {
    let home = home();
    let mut found: Vec<(Entry, bool)> = Vec::new();
    for dir in dirs() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = read.flatten().map(|e| e.path()).collect();
        files.sort();
        for path in files {
            let Some(id) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            if !id.ends_with(".desktop") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let keys = entry_keys(&text);
            let get = |k: &str| keys.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
            let fit = get("Type").as_deref() == Some("Application")
                && get("Exec").is_some()
                && get("X-systemd-skip").as_deref() != Some("true")
                && get("TryExec").is_none_or(|t| on_path(&t))
                && apps::meant(
                    &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
                    get("OnlyShowIn").as_deref(),
                    get("NotShowIn").as_deref(),
                );
            let name =
                said(&keys, "Name").unwrap_or_else(|| id.trim_end_matches(".desktop").to_owned());
            let detail = said(&keys, "Comment")
                .or_else(|| get("Exec"))
                .unwrap_or_default();
            match found.iter_mut().find(|(e, _)| e.id == id) {
                None => found.push((
                    Entry {
                        id,
                        name,
                        detail,
                        below: (!path.starts_with(&home)).then_some(path),
                        enabled: get("Hidden").as_deref() != Some("true"),
                    },
                    fit,
                )),
                Some((e, f)) if e.below.is_none() => {
                    e.below = Some(path);
                    // One turned off may say nothing else: what it is is
                    // then what it would be.
                    if !e.enabled {
                        e.name = name;
                        e.detail = detail;
                        *f = fit;
                    }
                }
                Some(_) => {}
            }
        }
    }
    let mut all: Vec<Entry> = found
        .into_iter()
        .filter(|(_, fit)| *fit)
        .map(|(e, _)| e)
        .collect();
    all.sort_by_key(|e| e.name.to_lowercase());
    all
}

/// Turns an entry on or off, in the user's directory.
fn set(entry: Entry, enabled: bool) -> Result<(), String> {
    let mine = home().join(&entry.id);
    std::fs::create_dir_all(home()).map_err(|e| e.to_string())?;
    if !mine.exists()
        && let Some(below) = &entry.below
    {
        std::fs::copy(below, &mine).map_err(|e| e.to_string())?;
    }
    let text = std::fs::read_to_string(&mine).map_err(|e| e.to_string())?;
    let mut lines: Vec<String> = text
        .lines()
        .filter(|l| !l.trim_start().starts_with("Hidden") || !l.contains('='))
        .map(str::to_owned)
        .collect();
    if !enabled {
        if let Some(at) = lines.iter().position(|l| l.trim() == "[Desktop Entry]") {
            lines.insert(at + 1, "Hidden=true".into());
        }
    } else if let Some(below) = &entry.below {
        // Nothing more than the system's own, or nothing to run: gone.
        let same = std::fs::read_to_string(below)
            .is_ok_and(|b| b.lines().eq(lines.iter().map(String::as_str)));
        let runs = lines.iter().any(|l| l.starts_with("Exec"));
        if same || !runs {
            return std::fs::remove_file(&mine).map_err(|e| e.to_string());
        }
    }
    std::fs::write(&mine, lines.join("\n") + "\n").map_err(|e| e.to_string())
}

pub fn page() -> El {
    let known = signal(None::<Vec<Entry>>);
    let read = move || background(entries, move |e| known.set(Some(e)));
    read();
    let error = signal(None::<String>);
    let list = memo(move || known.get().unwrap_or_default());
    kit::page()
        .child(
            section("")
                .child(kit::note(tr!("Programs that start by themselves after logging in. One turned off does not start at the next login; one that is running keeps running")))
                .child(
                    card().child(
                        for_each(
                            move || list.get(),
                            |e: &Entry| e.id.clone(),
                            move |e| {
                                // As it is now.
                                let now = memo(move || {
                                    list.with(|l| l.iter().find(|x| x.id == e.id).cloned())
                                        .unwrap_or_else(|| e.clone())
                                });
                                line(move || now.with(|e| e.name.clone()))
                                    .desc(move || now.with(|e| e.detail.clone()))
                                    .trailing(switch(move || now.with(|e| e.enabled)).on_change(move |on| {
                                        let e = now.get_untracked();
                                        background(move || set(e, on), move |r| {
                                            error.set(r.err());
                                            read();
                                        })
                                    }))
                                    .el()
                            },
                        )
                        .fallback(move || {
                            line(tr!("Nothing starts by itself"))
                                .desc(tr!("Programs put themselves here when they are set to start at login"))
                                .el()
                        }),
                    ),
                ),
        )
        .child(show(
            move || error.with(Option::is_some),
            move || {
                text(move || format!("{}: {}", tr!("Could not change autostart"), error.get().unwrap_or_default()))
                    .font_size(13.0)
                    .color(by(|l| l.danger))
            },
        ))
        .any()
}
