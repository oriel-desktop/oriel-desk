//! What the bar's player and the lock's card both show of the player
//! meant: round buttons, the track's picture, and the buttons to go back,
//! to stop or play on, and to skip.

use oriel_ui::*;
use oriel_ui_lucide::{DISC_3, Icon, PAUSE, PLAY, SKIP_BACK, SKIP_FORWARD, icon};

use super::{Player, players};
use crate::look::look;

/// A round button with an icon; filled with the accent when `main`, and
/// faded while it cannot be pressed.
pub fn round(
    glyph: impl Fn() -> Icon + 'static,
    size: f32,
    main: bool,
    enabled: impl Fn() -> bool + Copy + 'static,
    press: impl Fn() + 'static,
) -> El<kind::Div> {
    let glyph = memo(glyph);
    div()
        .size(size, size)
        .radius(size / 2.0)
        .center()
        .no_shrink()
        .opacity(move || if enabled() { 1.0 } else { 0.4 })
        .background(move || {
            if main {
                look().accent
            } else {
                Color::TRANSPARENT
            }
        })
        .color(move || {
            if main {
                look().selected_text
            } else {
                look().menu_text
            }
        })
        .hover(move |l| if main { l } else { l.background(look().hover) })
        .on_click(move |_| {
            if enabled() {
                press()
            }
        })
        .child(dynamic(move || {
            let side = (size * 0.45).round();
            icon(glyph.get()).size(side, side).symbolic()
        }))
}

/// The track's picture, square, or a record where there is none.
pub fn cover(art: impl Fn() -> Option<std::path::PathBuf> + 'static, side: f32) -> El<kind::Div> {
    let art = memo(art);
    div()
        .size(side, side)
        .no_shrink()
        .radius(8.0)
        .clip()
        .center()
        .background(move || look().hover)
        .color(move || look().menu_dim)
        .child(choose(
            move || art.get(),
            move |art| match art {
                Some(path) => vec![image(Image::file(path)).size(side, side).cover().any()],
                None => {
                    let glyph = (side * 0.3).round();
                    vec![icon(DISC_3).size(glyph, glyph).symbolic().any()]
                }
            },
        ))
}

/// The buttons to go back, to stop or play on, and to skip.
pub fn controls(size: f32) -> El<kind::Div> {
    let meant = players().meant;
    let can = move |f: fn(&Player) -> bool| move || meant.with(|p| p.as_ref().is_some_and(f));
    let with = move |f: fn(&Player)| {
        move || {
            if let Some(p) = meant.get_untracked() {
                f(&p)
            }
        }
    };
    row()
        .gap(8.0)
        .items_center()
        .child(round(
            || SKIP_BACK,
            size,
            false,
            can(|p| p.can_control && p.can_previous),
            with(super::previous),
        ))
        .child(round(
            move || {
                if meant.with(|p| p.as_ref().is_some_and(|p| p.playing)) {
                    PAUSE
                } else {
                    PLAY
                }
            },
            size + 8.0,
            true,
            can(Player::can_toggle),
            with(super::play_pause),
        ))
        .child(round(
            || SKIP_FORWARD,
            size,
            false,
            can(|p| p.can_control && p.can_next),
            with(super::next),
        ))
}
