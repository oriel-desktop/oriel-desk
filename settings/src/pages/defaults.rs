//! Which application opens a web address, a folder, a picture… and which
//! terminal programs that want one are started in. What opens a kind of
//! file is in mimeapps.list, as the XDG MIME Applications Specification
//! has it, which every toolkit reads; gio is asked what it says and told
//! what it is to say. The terminal is the first of those in
//! xdg-terminals.list that is there, as xdg-terminal-exec has it.

use oriel_ui::*;

use crate::kit::{self, by, card, line, section, select_of};
use crate::lang::{Msg, msg, tr};
use crate::system::{app_name, applications, config_home, run};

/// What there is to choose an application for: those that may open the
/// first of the types are the ones to choose among; the one chosen opens
/// every one of them it says it can open.
const KINDS: &[(Msg, &[&str])] = &[
    (
        msg!("Web browser"),
        &[
            "x-scheme-handler/https",
            "x-scheme-handler/http",
            "text/html",
            "application/xhtml+xml",
        ],
    ),
    (msg!("Mail"), &["x-scheme-handler/mailto"]),
    (msg!("File manager"), &["inode/directory"]),
    (msg!("Text editor"), &["text/plain"]),
    (
        msg!("Image viewer"),
        &[
            "image/png",
            "image/jpeg",
            "image/gif",
            "image/webp",
            "image/bmp",
            "image/tiff",
            "image/svg+xml",
            "image/avif",
            "image/heif",
            "image/jxl",
        ],
    ),
    (
        msg!("Video player"),
        &[
            "video/mp4",
            "video/x-matroska",
            "video/webm",
            "video/quicktime",
            "video/x-msvideo",
            "video/mpeg",
            "video/ogg",
            "video/mp2t",
        ],
    ),
    (
        msg!("Music player"),
        &[
            "audio/mpeg",
            "audio/flac",
            "audio/x-vorbis+ogg",
            "audio/ogg",
            "audio/opus",
            "audio/mp4",
            "audio/aac",
            "audio/x-wav",
        ],
    ),
    (msg!("PDF reader"), &["application/pdf"]),
];

/// Of one type, the entry that opens it (empty when none does) and those
/// that may.
#[derive(Clone, Default, PartialEq)]
struct Known {
    opens: String,
    able: Vec<String>,
}

/// What gio says of a type: a line naming the one that opens it, then
/// those that may, each on a line of its own that begins with a tab,
/// then those thought best of them, again.
fn gio(ty: &str) -> Known {
    let Ok(said) = run(&["gio", "mime", ty]) else {
        return Known::default();
    };
    let mut lines = said.lines();
    let opens = lines
        .next()
        .and_then(|l| l.rsplit_once(": "))
        .map(|(_, id)| id.trim().to_owned())
        .unwrap_or_default();
    let mut able = Vec::new();
    for l in lines {
        if l == "Registered applications:" {
            continue;
        }
        if !l.starts_with('\t') {
            break;
        }
        able.push(l.trim().to_owned());
    }
    Known { opens, able }
}

#[derive(Clone, Default, PartialEq)]
struct Defaults {
    /// Of each kind, what gio says of every one of its types.
    kinds: Vec<Vec<Known>>,
    /// Whether xdg-terminal-exec is there, the one it starts, and the
    /// terminals there are.
    terminals: Option<(String, Vec<String>)>,
}

fn defaults() -> Defaults {
    let kinds = KINDS
        .iter()
        .map(|(_, types)| types.iter().map(|t| gio(t)).collect())
        .collect();
    let terminals = run(&["sh", "-c", "command -v xdg-terminal-exec"])
        .ok()
        .map(|_| {
            let now = run(&["xdg-terminal-exec", "--print-id"])
                .map(|t| t.trim().to_owned())
                .unwrap_or_default();
            let mut all: Vec<String> = applications()
                .into_iter()
                .filter(|(_, keys)| {
                    keys.iter().any(|(k, v)| {
                        k == "Categories" && v.split(';').any(|c| c == "TerminalEmulator")
                    })
                })
                .map(|(id, _)| format!("{id}.desktop"))
                .collect();
            all.sort();
            (now, all)
        });
    Defaults { kinds, terminals }
}

/// Lets an application open what it may of a kind.
fn choose(types: Vec<(String, bool)>, id: String) -> Result<String, String> {
    for (ty, able) in types {
        if able {
            run(&["gio", "mime", &ty, &id])?;
        }
    }
    Ok(String::new())
}

/// Puts a terminal first in the user's list, before those that were.
fn choose_terminal(id: String) -> Result<String, String> {
    let path = config_home().join("xdg-terminals.list");
    let before = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines = vec![id.clone()];
    lines.extend(before.lines().filter(|l| *l != id).map(str::to_owned));
    let _ = std::fs::create_dir_all(config_home());
    std::fs::write(&path, lines.join("\n") + "\n").map_err(|e| e.to_string())?;
    Ok(String::new())
}

fn name(id: &str) -> String {
    app_name(id).unwrap_or_else(|| id.trim_end_matches(".desktop").to_owned())
}

/// The ones to choose among, the one in use first among them even if it
/// does not say it can.
fn options(now: &str, able: &[String]) -> Vec<(String, String)> {
    let mut ids: Vec<String> = Vec::new();
    if !now.is_empty() {
        ids.push(now.to_owned());
    }
    for a in able {
        if !ids.contains(a) {
            ids.push(a.clone());
        }
    }
    ids.into_iter()
        .map(|id| {
            let n = name(&id);
            (id, n)
        })
        .collect()
}

pub fn page() -> El {
    let known = signal(None::<Defaults>);
    let read = move || background(defaults, move |d| known.set(Some(d)));
    read();
    let error = signal(None::<String>);
    let done = move |r: Result<String, String>| {
        error.set(r.err());
        read();
    };
    let get = move || known.get().unwrap_or_default();
    let rows = KINDS.iter().enumerate().map(move |(i, (title, types))| {
        let first = move || {
            get()
                .kinds
                .get(i)
                .and_then(|k| k.first().cloned())
                .unwrap_or_default()
        };
        line(title.text())
            .desc(move || {
                let f = first();
                if known.with(Option::is_none) {
                    String::new()
                } else if f.able.is_empty() && f.opens.is_empty() {
                    tr!("No application can").to_owned()
                } else if f.opens.is_empty() {
                    tr!("Not set").to_owned()
                } else {
                    String::new()
                }
            })
            .disabled(move || {
                let f = first();
                known.with(Option::is_some) && f.able.is_empty() && f.opens.is_empty()
            })
            .trailing(select_of(
                move || {
                    let f = first();
                    options(&f.opens, &f.able)
                },
                move || first().opens,
                move |id: String| {
                    let all = get().kinds.get(i).cloned().unwrap_or_default();
                    let types: Vec<(String, bool)> = types
                        .iter()
                        .zip(all)
                        .map(|(t, k)| (t.to_string(), k.able.contains(&id) || k.opens == id))
                        .collect();
                    background(move || choose(types, id), done);
                },
            ))
            .el()
    });
    kit::page()
        .child(
            section("")
                .child(kit::note(tr!("Which application opens links, folders and each kind of file. Applications mostly go by this, though a few keep to settings of their own")))
                .child(
                    card().children(rows).child(show(
                        move || get().terminals.is_some(),
                        move || {
                            line(tr!("Terminal")).trailing(select_of(
                                move || {
                                    let (now, all) = get().terminals.unwrap_or_default();
                                    options(&now, &all)
                                },
                                move || get().terminals.unwrap_or_default().0,
                                move |id: String| background(move || choose_terminal(id), done),
                            ))
                            .el()
                        },
                    )),
                ),
        )
        .child(show(
            move || error.with(Option::is_some),
            move || {
                text(move || format!("{}: {}", tr!("Could not change the default application"), error.get().unwrap_or_default()))
                    .font_size(13.0)
                    .color(by(|l| l.danger))
            },
        ))
        .any()
}
