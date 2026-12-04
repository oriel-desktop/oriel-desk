//! The language the session speaks and the formats of dates, numbers and
//! money, each to pick from what glibc has been made to know (`locale -a`,
//! in UTF-8). What is chosen is written to `~/.config/locale.conf`, in the
//! words of locale.conf(5), which oriel-session reads before it starts
//! anything; it is taken at the next login, which is said while it
//! differs from what there is now. Lines of other names in the file are
//! kept as they are.

use oriel_ui::*;

use crate::kit::{self, by, card, line, section, select_of};
use crate::lang::tr;
use crate::system::{config_home, run};

/// The names that are of the formats; all are given the same one.
const FORMATS: [&str; 5] = [
    "LC_NUMERIC",
    "LC_TIME",
    "LC_MONETARY",
    "LC_PAPER",
    "LC_MEASUREMENT",
];
/// The names that say which language there is to be, which a choice of
/// it takes the place of.
const LANGUAGE: [&str; 5] = ["LANG", "LANGUAGE", "LC_MESSAGES", "LC_CTYPE", "LC_ALL"];

/// glibc's way of writing it (en_US.utf8) the way locale.conf has it.
fn usual(value: &str) -> String {
    let lower = value.to_lowercase();
    match lower.find(".utf8").or_else(|| lower.find(".utf-8")) {
        Some(at) => {
            let end = at
                + if lower[at..].starts_with(".utf8") {
                    5
                } else {
                    6
                };
            format!("{}.UTF-8{}", &value[..at], &value[end..])
        }
        None => value.to_owned(),
    }
}

fn env(names: &[&str]) -> String {
    names
        .iter()
        .find_map(|n| std::env::var(n).ok().filter(|v| !v.is_empty()))
        .map(|v| usual(&v))
        .unwrap_or_default()
}

/// What the file says, by name; `None` when there is no file.
fn written() -> Option<Vec<(String, String)>> {
    let text = std::fs::read_to_string(config_home().join("locale.conf")).ok()?;
    Some(
        text.lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| {
                (
                    k.trim().to_owned(),
                    v.trim().trim_matches(['"', '\'']).to_owned(),
                )
            })
            .collect(),
    )
}

/// What there is now, and what the next session is to have: the language,
/// and the formats where they are not the language's.
#[derive(Clone, Default, PartialEq)]
struct Locales {
    language: String,
    formats: String,
    next_language: String,
    next_formats: String,
    known: Vec<String>,
}

fn apart(formats: String, language: &str) -> String {
    if formats == language {
        String::new()
    } else {
        formats
    }
}

fn locales() -> Locales {
    let language = env(&["LC_ALL", "LC_MESSAGES", "LANG"]);
    let formats = apart(env(&["LC_ALL", "LC_TIME", "LANG"]), &language);
    let (next_language, next_formats) = match written() {
        Some(w) => {
            let get = |k: &str| w.iter().find(|(n, _)| n == k).map(|(_, v)| usual(v));
            let l = get("LC_MESSAGES")
                .or_else(|| get("LANG"))
                .unwrap_or_default();
            let f = apart(get("LC_TIME").unwrap_or_default(), &l);
            (l, f)
        }
        None => (language.clone(), formats.clone()),
    };
    let mut known: Vec<String> = run(&["locale", "-a"])
        .unwrap_or_default()
        .lines()
        .filter(|v| {
            let l = v.to_lowercase();
            (l.contains(".utf8") || l.contains(".utf-8")) && !l.starts_with("c.")
        })
        .map(usual)
        .collect();
    known.sort();
    Locales {
        language,
        formats,
        next_language,
        next_formats,
        known,
    }
}

/// The lines of these names give way to those given; the rest are kept.
/// A file that is not there yet starts from what the session has now.
fn write(l: &Locales, names: &[&str], given: Vec<String>) -> Result<(), String> {
    let path = config_home().join("locale.conf");
    let now: Vec<String> = std::iter::once(l.language.clone())
        .filter(|v| !v.is_empty())
        .map(|v| format!("LANG={v}"))
        .chain(
            (!l.formats.is_empty())
                .then(|| FORMATS.map(|n| format!("{n}={}", l.formats)))
                .into_iter()
                .flatten(),
        )
        .collect();
    let before = match std::fs::read_to_string(&path) {
        Ok(t) => t.lines().map(str::to_owned).collect(),
        Err(_) => now,
    };
    let mut lines: Vec<String> = before
        .into_iter()
        .filter(|line| {
            let name = line.split('=').next().unwrap_or_default().trim();
            !line.trim().is_empty() && !names.contains(&name)
        })
        .collect();
    lines.extend(given);
    let _ = std::fs::create_dir_all(config_home());
    let new = path.with_extension("conf.new");
    std::fs::write(&new, lines.join("\n") + "\n")
        .and_then(|_| std::fs::rename(&new, &path))
        .map_err(|e| e.to_string())
}

/// What a locale is shown as: its code, which says language and country.
fn name(value: &str) -> String {
    value.replace(".UTF-8", "")
}

pub fn page() -> El {
    let known = signal(None::<Locales>);
    let read = move || background(locales, move |l| known.set(Some(l)));
    read();
    let error = signal(None::<String>);
    let get = move || known.get().unwrap_or_default();
    let among = move |chosen: String, first: Option<(String, String)>| {
        let l = get();
        let mut all: Vec<(String, String)> = first.into_iter().collect();
        if !chosen.is_empty() && !l.known.contains(&chosen) {
            all.push((chosen.clone(), tr!("%1 (not on the system)", name(&chosen))));
        }
        all.extend(l.known.iter().map(|v| (v.clone(), name(v))));
        all
    };
    let done = move |r: Result<(), String>| {
        error.set(r.err());
        read();
    };
    let pending = move || {
        let l = get();
        l.next_language != l.language || l.next_formats != l.formats
    };
    kit::page()
        .child(
            section("")
                .child(kit::note(tr!("Saved in ~/.config/locale.conf. The desktop itself is in English and Chinese, and in English where the language is another.")))
                .child(
                    card()
                        .child(
                            line(tr!("Language"))
                                .desc_colored(
                                    move || {
                                        if pending() {
                                            tr!("Takes effect at the next login")
                                        } else {
                                            tr!("Menus and messages, where applications have them in it")
                                        }
                                        .to_owned()
                                    },
                                    move || if pending() { kit::look().accent_text } else { kit::look().text2 },
                                )
                                .trailing(select_of(
                                    move || among(get().next_language, None),
                                    move || get().next_language,
                                    move |v: String| {
                                        let l = get();
                                        // Formats that were the new language's are so again.
                                        let mut names = LANGUAGE.to_vec();
                                        if l.next_formats == v {
                                            names.extend(FORMATS);
                                        }
                                        done(write(&l, &names, vec![format!("LANG={v}")]))
                                    },
                                )),
                        )
                        .child(
                            line(tr!("Formats"))
                                .desc(tr!("Dates, numbers and money"))
                                .trailing(select_of(
                                    move || among(get().next_formats, Some((String::new(), tr!("Same as the language").to_owned()))),
                                    move || get().next_formats,
                                    move |v: String| {
                                        let l = get();
                                        let given = if v.is_empty() || v == l.next_language {
                                            Vec::new()
                                        } else {
                                            FORMATS.iter().map(|n| format!("{n}={v}")).collect()
                                        };
                                        done(write(&l, &FORMATS, given))
                                    },
                                )),
                        ),
                ),
        )
        .child(show(
            move || error.with(Option::is_some),
            move || {
                text(move || format!("{}: {}", tr!("Could not save"), error.get().unwrap_or_default()))
                    .font_size(13.0)
                    .color(by(|l| l.danger))
            },
        ))
        .any()
}
