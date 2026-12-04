//! How the desk looks, all in oriel-settings' `oriel.desk`: light or dark,
//! the accent colour and the font; and the pictures behind the windows and
//! behind a locked screen (`wallpaper`, `lock-wallpaper`), with how the desk
//! fits the first.

use std::path::{Path, PathBuf};

use oriel_ui::palette::{ACCENTS, WALLPAPER_GRADIENT};
use oriel_ui::*;
use oriel_ui_widgets::*;
use serde_json::Value;

use crate::kit::{self, ACROSS, by, card, line, look, section, segmented, step};
use crate::lang::tr;
use crate::service::{DESK, Services};
use crate::system;

use super::config_away;

/// What the accent a preset is known by is called.
fn accent_name(id: &str) -> &'static str {
    match id {
        "blue" => tr!("Blue"),
        "teal" => tr!("Teal"),
        "green" => tr!("Green"),
        "amber" => tr!("Amber"),
        "orange" => tr!("Orange"),
        "red" => tr!("Red"),
        "pink" => tr!("Pink"),
        "purple" => tr!("Purple"),
        "slate" => tr!("Slate"),
        _ => "",
    }
}

pub fn style(s: Services) -> El {
    let off = move || s.config.with(Option::is_none);
    // What is typed, until applied; again what is set whenever that
    // changes.
    let font = signal(String::new());
    effect(move || font.set(s.word(DESK, "font").unwrap_or_default()));
    let apply = move || {
        let typed = font.get_untracked();
        let typed = typed.trim();
        let value = if typed.is_empty() {
            Value::Null
        } else {
            typed.into()
        };
        s.set(DESK, "font", value);
    };
    let mode = move || s.word(DESK, "mode").unwrap_or_else(|| "light".into());
    let accent = move || {
        s.word(DESK, "accent")
            .filter(|a| !a.trim().is_empty())
            .unwrap_or_else(|| "blue".into())
    };
    let set_accent = move |id: &'static str| {
        let value = if id == "blue" { Value::Null } else { id.into() };
        s.set(DESK, "accent", value);
    };
    let swatches = row()
        .items_center()
        .gap(8.0)
        .focus_group(FocusGroup::horizontal())
        .children(ACCENTS.iter().enumerate().map(move |(i, preset)| {
            let id = preset.id;
            let on = move || accent().eq_ignore_ascii_case(id);
            div()
                .size(24.0, 24.0)
                .radius(12.0)
                .center()
                .cursor(Cursor::Pointer)
                .background(move || Color::from_rgb(preset.accent(theme().with(|t| t.dark))))
                .border(1.0, by(|l| l.border))
                .focus_default(on)
                .tooltip(accent_name(preset.id))
                .on_key(move |k| {
                    if let Some(to) = step(k, ACROSS, i, ACCENTS.len()) {
                        set_accent(ACCENTS[to].id);
                    }
                    false
                })
                .on_click(move |_| set_accent(id))
                .child(div().size(8.0, 8.0).radius(4.0).background(move || {
                    if on() {
                        let dark = theme().with(|t| t.dark);
                        Color::from_rgb(oriel_ui::palette::contrast_text(preset.accent(dark)))
                    } else {
                        Color::TRANSPARENT
                    }
                }))
        }));
    kit::page()
        .child(config_away(s))
        .child(
            section("").child(
                card()
                    .child(
                        line(tr!("Theme"))
                            .desc(tr!("The desk and this window"))
                            .disabled(off)
                            .trailing(segmented(
                                vec![
                                    ("light".to_owned(), tr!("Light").to_owned()),
                                    ("dark".to_owned(), tr!("Dark").to_owned()),
                                ],
                                mode,
                                move |v: String| s.set(DESK, "mode", v.into()),
                            )),
                    )
                    .child(
                        line(tr!("Accent colour"))
                            .desc(tr!(
                                "Buttons, highlights and applications that follow the desktop"
                            ))
                            .disabled(off)
                            .trailing(swatches),
                    ),
            ),
        )
        .child(
            section(tr!("Text")).child(
                card().child(
                    line(tr!("Font"))
                        .desc(tr!("Left empty, the font is the system's"))
                        .disabled(off)
                        .below(
                            row()
                                .items_center()
                                .gap(8.0)
                                .child(
                                    text_field(font)
                                        .placeholder(tr!(
                                            "The font's family, as fontconfig knows it"
                                        ))
                                        .on_change(move |v| font.set(v))
                                        .on_submit(apply)
                                        .el()
                                        .grow(),
                                )
                                .child(button(tr!("Apply")).primary().on_click(apply))
                                .child(
                                    button(tr!("Default"))
                                        .on_click(move || s.set(DESK, "font", Value::Null)),
                                ),
                        ),
                ),
            ),
        )
        .any()
}

/// The picture behind the windows (`place` `desktop`) or behind a locked
/// screen (`lock`): the one drawn when there is none, the one in use if
/// it is kept elsewhere, and those found where pictures are usually kept.
pub fn wallpaper(s: Services, place: &'static str) -> El {
    let key = if place == "lock" {
        "lock-wallpaper"
    } else {
        "wallpaper"
    };
    let chosen = memo(move || s.word(DESK, key));
    let gone = memo(move || s.config.with(Option::is_none));
    // The pictures found, `None` while they are looked for.
    let found = signal(None::<Vec<String>>);
    background(pictures, move |p| found.set(Some(p)));

    let tile = move |path: Option<String>| {
        let on = {
            let path = path.clone();
            move || chosen.with(|c| *c == path)
        };
        let picture = match &path {
            Some(p) => image(Image::file(p))
                .size(part(1.0), part(1.0))
                .cover()
                .any(),
            None => {
                let (top, bottom) = WALLPAPER_GRADIENT;
                div()
                    .size(part(1.0), part(1.0))
                    .gradient(Gradient::linear(
                        Angle::deg(160.0),
                        [(0.0, Color::from_rgb(top)), (1.0, Color::from_rgb(bottom))],
                    ))
                    .center()
                    .child(text(tr!("Default")).color(Color::WHITE))
                    .any()
            }
        };
        let name = path
            .as_deref()
            .and_then(|p| Path::new(p).file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| tr!("Default").to_owned());
        div().padding(4.0).child(
            div()
                .h(100.0)
                .radius(8.0)
                .clip()
                .focus_default(on.clone())
                .border(2.0, move || {
                    if on() {
                        look().accent
                    } else {
                        Color::TRANSPARENT
                    }
                })
                .hover(|l| l.border_color(look().control))
                .tooltip(name)
                .on_click(move |_| {
                    if !gone.get_untracked() {
                        s.set(DESK, key, path.clone().into())
                    }
                })
                .child(picture),
        )
    };

    let fit = move || {
        s.word(DESK, "wallpaper-fit")
            .unwrap_or_else(|| "cover".into())
    };
    let fitting = (place == "desktop").then(|| {
        section("").child(
            card().child(
                line(tr!("Fit"))
                    .desc(tr!("Filling the screen cuts off what does not fit; fitting shows all of it, on black; stretching changes its proportions"))
                    .disabled(move || gone.get())
                    .trailing(segmented(
                        vec![
                            ("cover".to_owned(), tr!("Fill").to_owned()),
                            ("contain".to_owned(), tr!("Fit").to_owned()),
                            ("stretch".to_owned(), tr!("Stretch").to_owned()),
                        ],
                        fit,
                        move |v: String| {
                            let value = if v == "cover" { Value::Null } else { v.into() };
                            s.set(DESK, "wallpaper-fit", value)
                        },
                    )),
            ),
        )
    });

    kit::page()
        .child(config_away(s))
        .children(fitting)
        .child(
            section("")
                .child(kit::note(tr!("Pictures in your Pictures folder, in Wallpapers there, and the system's backgrounds")))
                .child(card().padding(8.0).child(dynamic(move || {
                    let Some(found) = found.get() else {
                        return text(tr!("Looking for pictures…"))
                            .color(by(|l| l.text2))
                            .padding(8.0)
                            .any();
                    };
                    // The default first, then the one in use if it is kept
                    // elsewhere, then those found.
                    let mut all = vec![None];
                    if let Some(c) = chosen.get_untracked()
                        && !found.contains(&c)
                    {
                        all.push(Some(c));
                    }
                    all.extend(found.into_iter().map(Some));
                    grid()
                        .columns(Tracks::fill(Track::fr(1.0).at_least(160.0)))
                        .focus_group(FocusGroup::grid())
                        .children(all.into_iter().map(tile))
                        .any()
                }))),
        )
        .any()
}

/// The folder `user-dirs.dirs` gives for pictures, else `~/Pictures`.
pub(super) fn pictures_dir(home: &Path) -> PathBuf {
    std::fs::read_to_string(system::config_home().join("user-dirs.dirs"))
        .ok()
        .and_then(|dirs| {
            dirs.lines().find_map(|l| {
                let v = l.trim().strip_prefix("XDG_PICTURES_DIR=")?;
                let v = v.trim_matches('"');
                Some(match v.strip_prefix("$HOME") {
                    Some(rest) => home.join(rest.trim_start_matches('/')),
                    None => PathBuf::from(v),
                })
            })
        })
        .unwrap_or_else(|| home.join("Pictures"))
}

/// The pictures where pictures are usually kept: in the Pictures folder
/// itself, everything under Wallpapers there, the user's backgrounds and
/// the system's, each folder's sorted by name.
fn pictures() -> Vec<String> {
    let home = system::home();
    let pics = pictures_dir(&home);
    let mut all = Vec::new();
    find(&pics, false, &mut all);
    for dir in [
        pics.join("Wallpapers"),
        system::data_home().join("backgrounds"),
        PathBuf::from("/usr/share/backgrounds"),
    ] {
        find(&dir, true, &mut all);
    }
    let mut seen = std::collections::HashSet::new();
    all.retain(|p| seen.insert(p.clone()));
    all
}

pub(super) fn find(dir: &Path, deep: bool, out: &mut Vec<String>) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    let mut here: Vec<PathBuf> = read.flatten().map(|e| e.path()).collect();
    here.sort();
    for path in here {
        if path.is_dir() {
            if deep {
                find(&path, true, out);
            }
            continue;
        }
        let picture = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
            ["jpg", "jpeg", "png", "webp"]
                .iter()
                .any(|x| e.eq_ignore_ascii_case(x))
        });
        if picture {
            out.push(path.to_string_lossy().into_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_accent_is_called_something() {
        for preset in ACCENTS {
            assert!(!accent_name(preset.id).is_empty(), "{}", preset.id);
        }
    }
}
