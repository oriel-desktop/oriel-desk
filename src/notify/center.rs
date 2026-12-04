//! The notification center: every notification not yet dealt with, the
//! newest at the top, under the ways to be rid of them all and to have
//! none pop up. It is the lower part of what opens from the time
//! (`crate::clock`); opening it takes those in the corner away, since
//! they are all here.
//!
//! One that comes while it is open unfolds into its place, and one dealt
//! with folds away, so that those below it and the panel around them
//! glide rather than jump; the words for none fold out once the last has
//! gone.

use std::cell::Cell;

use oriel_ui::*;
use oriel_ui_lucide::{BELL, BELL_OFF, BRUSH_CLEANING, icon};

use super::card::{WIDTH, card};
use super::{all, dismiss_all, hide_all, quiet, set_quiet, up};
use crate::lang::tr;
use crate::look::look;

/// How tall the list may get before it scrolls.
const ROOM: f32 = 440.0;
/// The room under each card, which folds away with it.
const GAP: f32 = 8.0;
/// How long a card takes to fold away or out.
const FOLD: Curve = Curve::ms(220);

pub fn center() -> El<kind::Div> {
    hide_all();
    let ids = memo(move || all().with(|a| a.iter().map(|n| n.id).collect::<Vec<_>>()));
    // What the list shows: every notification there is, and those just
    // gone where they were, until they have folded away.
    let listed = signal(ids.get_untracked());
    effect(move || {
        let now = ids.get();
        listed.update(|l| *l = with_those_going(l, &now));
    });
    // Those there when it opened are there at once; only what comes
    // after unfolds.
    let at_first = ids.get_untracked();
    // The words for none unfold too, but when it opened with none.
    let opened_empty = Cell::new(at_first.is_empty());
    let nothing = memo(move || ids.with(Vec::is_empty));
    let none = memo(move || listed.with(Vec::is_empty));
    let heading = row()
        .w(WIDTH)
        .h(28.0)
        .items_center()
        .gap(4.0)
        .child(
            text(tr!("Notifications"))
                .font_size(14.0)
                .bold()
                .color(move || look().menu_text)
                .grow(),
        )
        .child(
            small_button(move || if quiet().get() { BELL_OFF } else { BELL })
                .background(move || {
                    if quiet().get() {
                        look().selected
                    } else {
                        Color::TRANSPARENT
                    }
                })
                .color(move || {
                    if quiet().get() {
                        look().selected_text
                    } else {
                        look().menu_text
                    }
                })
                .tooltip(tr!("Do Not Disturb"))
                .on_click(move |_| set_quiet(!quiet().get_untracked())),
        )
        .child(
            small_button(|| BRUSH_CLEANING)
                .color(move || {
                    if nothing.get() {
                        look().menu_dim
                    } else {
                        look().menu_text
                    }
                })
                .tooltip(tr!("Clear All"))
                .on_click(move |_| dismiss_all()),
        );
    let list = move || {
        let at_first = at_first.clone();
        scroll()
            .w(WIDTH)
            .max_h(ROOM)
            // The room under the last card is the panel's own edge.
            .margin(Edges::new(0.0, 0.0, -GAP, 0.0))
            .child(col().child(for_each(
                move || listed.get(),
                |id| *id,
                move |id| {
                    let here = memo(move || ids.with(|ids| ids.contains(&id)));
                    let t = folding(!at_first.contains(&id), move || here.get());
                    // Gone, and folded away: out of the list.
                    effect(move || {
                        if t.get() == 0.0 && !here.get() {
                            listed.update(|l| l.retain(|o| *o != id));
                        }
                    });
                    unfolded(
                        t,
                        col()
                            .padding(Edges::new(0.0, 0.0, GAP, 0.0))
                            .child(card(id, false)),
                    )
                },
            )))
    };
    let empty = move || {
        let t = folding(!opened_empty.replace(false), || true);
        unfolded(
            t,
            col()
                .w(WIDTH)
                .padding(Edges::y(28.0))
                .items_center()
                .gap(8.0)
                .color(move || look().menu_dim)
                .child(icon(BELL).size(28.0, 28.0).symbolic())
                .child(
                    text(move || {
                        if up().get() {
                            tr!("No Notifications").to_owned()
                        } else {
                            tr!("Notifications are not running").to_owned()
                        }
                    })
                    .font_size(13.0),
                ),
        )
    };
    col()
        .gap(6.0)
        .child(heading)
        .child(show(move || none.get(), empty).otherwise(list))
}

/// `now` with those of `old` that are not in it any more put back where
/// they were: each after what was before it, or else before what was
/// after it (so that what came meanwhile stays at the top), or last.
fn with_those_going(old: &[u32], now: &[u32]) -> Vec<u32> {
    let mut out = now.to_vec();
    let at = |out: &[u32], id: &u32| out.iter().position(|o| o == id);
    for (i, id) in old.iter().enumerate() {
        if out.contains(id) {
            continue;
        }
        let place = old[..i]
            .iter()
            .rev()
            .find_map(|before| at(&out, before).map(|p| p + 1))
            .or_else(|| old[i + 1..].iter().find_map(|after| at(&out, after)))
            .unwrap_or(out.len());
        out.insert(place, *id);
    }
    out
}

#[cfg(test)]
#[test]
fn those_going_keep_their_places() {
    assert_eq!(with_those_going(&[1, 2, 3], &[1, 3]), [1, 2, 3]);
    assert_eq!(with_those_going(&[1, 2, 3], &[]), [1, 2, 3]);
    assert_eq!(with_those_going(&[1, 2, 3], &[4, 2]), [4, 1, 2, 3]);
    assert_eq!(with_those_going(&[2, 3], &[5, 4, 2, 3]), [5, 4, 2, 3]);
}

/// From 0 to 1 while `here` says so and back to 0 once it does not;
/// at 1 from the start unless it is `fresh`.
fn folding(fresh: bool, here: impl Fn() -> bool + 'static) -> Signal<f32> {
    let to = signal(if fresh { 0.0 } else { 1.0 });
    let t = animate(move || to.get(), FOLD);
    effect(move || to.set(if here() { 1.0 } else { 0.0 }));
    t
}

/// `whole` as far as `t` has unfolded it, fading with it: all of it at 1,
/// none at 0. It is laid out whole all the while, to be measured.
fn unfolded(t: Signal<f32>, whole: El<kind::Div>) -> El<kind::Div> {
    let r = NodeRef::new();
    let shown = r.shown();
    div()
        .clip()
        .opacity(move || t.get())
        .max_h(move || {
            let t = t.get();
            if t == 1.0 {
                f32::INFINITY
            } else {
                shown.with(|s| s.as_ref().map_or(0.0, |s| s.rect.h)) * t
            }
        })
        .child(whole.node_ref(r).no_shrink())
}

fn small_button(which: impl Fn() -> oriel_ui_lucide::Icon + Copy + 'static) -> El<kind::Div> {
    div()
        .size(26.0, 26.0)
        .radius(6.0)
        .center()
        .hover(|l| l.background(look().hover))
        .child(dynamic(move || {
            vec![icon(which()).size(15.0, 15.0).symbolic().any()]
        }))
}
