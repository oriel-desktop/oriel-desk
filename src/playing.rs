//! What is playing, in the bar after the tray, while a player is there
//! (`crate::player`): a button with a record and the title, cut short
//! where it would run too long, whose name is the title and who sings it.
//! A click brings out the player: its picture, what it is and by whom, how
//! far along it is, and the buttons to go back, to stop it or play it on,
//! and to skip, with the way to the others while there is more than one.
//! The right button brings out a menu to play or pause, skip, and show or
//! hide the title (`media-title` in `oriel.desk`; said while unset).

use std::time::Duration;

use oriel_ui::*;
use oriel_ui_lucide::{CHEVRON_LEFT, CHEVRON_RIGHT, DISC_3, icon};
use serde_json::json;

use crate::config::{self, DESK};
use crate::lang::{Msg, msg, tr};
use crate::look::look;
use crate::parts::{Mark, bar_button, item, label, line_of, menu_box, panel_box, separator};
use crate::player::view::{controls, cover, round};
use crate::player::{self, Player, players};

/// Whether the bar says the title; followed.
fn titled() -> bool {
    config::get(DESK, "media-title")
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

pub fn view() -> Show {
    let meant = players().meant;
    show(move || meant.with(Option::is_some), button)
}

fn button() -> El<kind::Div> {
    let meant = players().meant;
    let open = signal(false);
    let menu_open = signal(false);
    let hovered = signal(false);
    let name_open = signal(false);
    effect(move || name_open.set(hovered.get() && !open.get() && !menu_open.get()));
    let heading = move || meant.with(|p| p.as_ref().map(Player::heading).unwrap_or_default());
    crate::compositor::close_overview_on(open);
    bar_button(move || open.get() || menu_open.get())
        .on_hover(move |over| hovered.set(over))
        // One of the two at a time: the player, or the menu.
        .on_click(move |_| {
            menu_open.set(false);
            open.update(|o| *o = !*o)
        })
        .on_right_click(move |_| {
            open.set(false);
            menu_open.set(true)
        })
        // Held, as a finger has no right button.
        .on_long_press(move |_| {
            open.set(false);
            menu_open.set(true)
        })
        .popup(label(name_open, move || {
            meant.with(|p| match p {
                Some(p) if !p.artist.is_empty() => format!("{} — {}", p.heading(), p.artist),
                Some(p) => p.heading(),
                None => String::new(),
            })
        }))
        .popup(Popup::menu(open, || panel_box(panel())).placement(Placement::AboveCentered))
        .popup(Popup::menu(menu_open, move || menu(menu_open)).placement(Placement::AboveCentered))
        .child(icon(DISC_3).size(16.0, 16.0).symbolic())
        .child(show(titled, move || {
            text(heading)
                .font_size(14.0)
                .nowrap()
                .ellipsis(Ellipsis::End)
                .max_w(130.0)
        }))
}

/// The right button's menu.
fn menu(open: Signal<bool>) -> El<kind::Div> {
    let meant = players().meant;
    let with = move |f: fn(&Player)| {
        move || {
            if let Some(p) = meant.get_untracked() {
                f(&p)
            }
        }
    };
    let playing = meant.get_untracked().is_some_and(|p| p.playing);
    let can = move |f: fn(&Player) -> bool| meant.get_untracked().is_some_and(|p| f(&p));
    let line = move |words: Msg, enabled: bool, act: fn(&Player)| {
        if enabled {
            item(open, || Mark::None, words.text(), with(act))
        } else {
            line_of(|| Mark::None, words.text(), false, false)
        }
    };
    menu_box(
        col()
            .child(line(
                if playing { msg!("Pause") } else { msg!("Play") },
                can(Player::can_toggle),
                player::play_pause,
            ))
            .child(line(
                msg!("Previous"),
                can(|p| p.can_control && p.can_previous),
                player::previous,
            ))
            .child(line(
                msg!("Next"),
                can(|p| p.can_control && p.can_next),
                player::next,
            ))
            .child(separator())
            .child(item(
                open,
                || Mark::None,
                if untrack(titled) {
                    tr!("Hide Title")
                } else {
                    tr!("Show Title")
                },
                || config::set(DESK, "media-title", json!(!untrack(titled))),
            )),
    )
}

/// `3:07`.
fn clock(seconds: f64) -> String {
    let whole = seconds.max(0.0) as u64;
    format!("{}:{:02}", whole / 60, whole % 60)
}

/// The player, as the button brings it out.
fn panel() -> El<kind::Div> {
    let ps = players();
    let meant = ps.meant;
    // A player says how far along it is only when asked.
    spawn_local(async move {
        let mut tick = interval(Duration::from_secs(1));
        loop {
            tick.tick().await;
            if let Some(p) = meant.get_untracked().filter(|p| p.playing) {
                player::ask_position(&p);
            }
        }
    });
    let get = move |f: fn(&Player) -> String| {
        move || meant.with(|p| p.as_ref().map(f).unwrap_or_default())
    };
    let many = move || ps.all.with(|a| a.len() > 1);
    let length = move || meant.with(|p| p.as_ref().map_or(0.0, |p| p.length));
    let position = move || meant.with(|p| p.as_ref().map_or(0.0, |p| p.position));
    col()
        .w(260.0)
        .padding(14.0)
        .gap(8.0)
        .items_center()
        .color(move || look().menu_text)
        .child(show(many, move || {
            row()
                .w_full()
                .items_center()
                .child(round(
                    || CHEVRON_LEFT,
                    26.0,
                    false,
                    || true,
                    move || ps.turn(-1),
                ))
                .child(
                    text(move || {
                        let at = meant
                            .get()
                            .and_then(|m| ps.all.with(|a| a.iter().position(|p| p.name == m.name)))
                            .map_or(0, |i| i + 1);
                        let name = meant
                            .with(|p| p.as_ref().map(|p| p.identity.clone()).unwrap_or_default());
                        format!("{name}  {at} / {}", ps.all.with(Vec::len))
                    })
                    .font_size(12.0)
                    .color(move || look().menu_dim)
                    .align(TextAlign::Center)
                    .nowrap()
                    .ellipsis(Ellipsis::End)
                    .grow(),
                )
                .child(round(
                    || CHEVRON_RIGHT,
                    26.0,
                    false,
                    || true,
                    move || ps.turn(1),
                ))
        }))
        .child(cover(
            move || meant.with(|p| p.as_ref().and_then(|p| p.art.clone())),
            132.0,
        ))
        .child(
            text(move || {
                let t = get(|p| p.title.clone())();
                if t.is_empty() {
                    tr!("Nothing is playing").to_owned()
                } else {
                    t
                }
            })
            .font_size(14.0)
            .bold()
            .w_full()
            .align(TextAlign::Center),
        )
        .child(show(
            move || meant.with(|p| p.as_ref().is_some_and(|p| !p.artist.is_empty())),
            move || {
                text(get(|p| p.artist.clone()))
                    .font_size(12.0)
                    .color(move || look().menu_dim)
                    .w_full()
                    .align(TextAlign::Center)
            },
        ))
        .child(show(
            move || length() > 0.0,
            move || {
                row()
                    .w_full()
                    .gap(8.0)
                    .items_center()
                    .child(
                        text(move || clock(position()))
                            .font_size(11.0)
                            .color(move || look().menu_dim),
                    )
                    .child(
                        div()
                            .h(4.0)
                            .grow()
                            .radius(2.0)
                            .background(move || look().hover)
                            .child(
                                div()
                                    .h(4.0)
                                    .radius(2.0)
                                    .w(part(move || {
                                        (position() / length().max(1.0)).clamp(0.0, 1.0) as f32
                                    }))
                                    .background(move || look().accent),
                            ),
                    )
                    .child(
                        text(move || clock(length()))
                            .font_size(11.0)
                            .color(move || look().menu_dim),
                    )
            },
        ))
        .child(controls(32.0))
}
