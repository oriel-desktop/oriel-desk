//! What is playing, on a locked screen, while a player is there: a card
//! over the other with the track's picture, what it is and by whom, and
//! the buttons to go back, to stop it or play it on, and to skip. The
//! player is the one that plays, else the first (`crate::player`).

use oriel_ui::*;

use crate::look::look;
use crate::player::view::{controls, cover};
use crate::player::{Player, players};

pub fn card() -> Show {
    let meant = players().meant;
    show(
        move || meant.with(Option::is_some),
        move || {
            let get = move |f: fn(&Player) -> String| {
                move || meant.with(|p| p.as_ref().map(f).unwrap_or_default())
            };
            row()
                .w(320.0)
                .padding(16.0)
                .gap(14.0)
                .items_center()
                .radius(18.0)
                .background(move || look().menu)
                .border(1.0, move || look().menu_rim)
                .shadow(move || look().shadow)
                .color(move || look().menu_text)
                .child(cover(
                    move || meant.with(|p| p.as_ref().and_then(|p| p.art.clone())),
                    72.0,
                ))
                .child(
                    col()
                        .grow()
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(get(Player::heading))
                                .font_size(15.0)
                                .bold()
                                .nowrap()
                                .ellipsis(Ellipsis::End),
                        )
                        .child(
                            text(get(|p| p.artist.clone()))
                                .font_size(13.0)
                                .color(move || look().menu_dim)
                                .nowrap()
                                .ellipsis(Ellipsis::End),
                        )
                        .child(controls(28.0).margin(Edges::new(6.0, 0.0, 0.0, 0.0))),
                )
        },
    )
}
