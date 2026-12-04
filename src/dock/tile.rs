//! One icon of the dock.
//!
//! Clicked, an application with no windows is started, and hops until
//! its first window comes (ten seconds at most); one with a window has it
//! brought forward, or put away if it is in front already; one with
//! several shows them (`super::peek`), for the one wanted to be chosen
//! there. A window that asks for the user's attention has the square
//! behind its application's icon light up in the accent and fade again
//! and again until it is given the focus. Resting on an icon shows
//! its application's windows above it, or its name while it has none;
//! the right button, its menu; the middle one closes its window, if it
//! has only one. Something dragged that rests on an icon a moment
//! (`SPRING`) brings its application's window forward, so that it can
//! be let go of there; with several, they show, and the one it rests on
//! comes forward. One kept in the dock dragged sideways is put elsewhere
//! among those kept (`super::reorder`).

use std::time::Duration;

use oriel_ui::*;

use super::peek::Peek;
use super::reorder::Reorder;
use super::{ICON, SIZE, Tile, menu};
use crate::apps;
use crate::compositor::{self, windows};
use crate::icons;
use crate::look::look;
use crate::parts::label;

/// How high an icon hops, and how long one hop takes.
const HOP: f32 = 4.0;
const HOP_SECONDS: f32 = 0.55;
/// How long the square behind an icon that calls for attention takes to
/// light up and fade once, and how strongly it is lit at most.
const GLOW_SECONDS: f32 = 1.2;
const GLOW: f32 = 0.55;
/// How long an application started may take to show a window before the
/// dock stops hopping for it.
const LAUNCH: Duration = Duration::from_secs(10);
/// How long an icon's room takes to open or close.
const ROOM: Curve = Curve::ms(200);
/// How long something dragged rests on an icon, or a window over it,
/// before that window comes forward.
pub const SPRING: Duration = Duration::from_millis(500);

/// Does `then` once something dragged has rested on an element for
/// `SPRING`, if it is still there: what `on_drag_enter` calls with the
/// element's own count of drags that came or went, which `on_drag_leave`
/// bumps.
pub fn spring(drags: Signal<u64>, then: impl FnOnce() + 'static) {
    drags.update(|n| *n += 1);
    let n = drags.get_untracked();
    spawn_local(async move {
        sleep(SPRING).await;
        if drags.try_with_untracked(|d| *d) == Some(n) {
            then();
        }
    })
    .detach();
}

/// The picture of an icon by name, `size` on a side, or the theme's for a
/// program with none; nothing until it is found.
pub fn picture(name: impl Fn() -> String + 'static, size: f32) -> El<kind::Image> {
    image(move || {
        icons::path(&name())
            .or_else(|| icons::path("application-x-executable"))
            .map_or_else(|| Image::rgba(0, 0, Vec::<u8>::new()), Image::from)
    })
    .size(size, size)
    .contain()
}

/// A signal of how far up an icon is while `hopping`: it goes up and
/// comes down again and again, as though bouncing, with a clock that
/// lives only while it does.
fn hop(hopping: Memo<bool>) -> Signal<f32> {
    let up = signal(0.0);
    effect(move || {
        if !hopping.get() {
            up.set(0.0);
            return;
        }
        let time = clock();
        effect(move || {
            let t = (time.get() / HOP_SECONDS).fract();
            // A ball thrown up: a parabola each hop.
            up.set(HOP * 4.0 * t * (1.0 - t));
        });
    });
    up
}

/// A signal of how lit the square behind an icon is while `calling`: from
/// nothing up to 1 and back, smoothly, again and again, with a clock that
/// lives only while it does.
fn glow(calling: Memo<bool>) -> Signal<f32> {
    let lit = signal(0.0);
    effect(move || {
        if !calling.get() {
            lit.set(0.0);
            return;
        }
        let time = clock();
        effect(move || {
            let turn = time.get() / GLOW_SECONDS * std::f32::consts::TAU;
            lit.set(0.5 - 0.5 * turn.cos());
        });
    });
    lit
}

/// The shape all icons share: a rounded
/// square nearly as tall as the bar, grey under the pointer, filled
/// with the accent while what it brings out is out (`active`) and lit
/// with it as far as `lit` says while it calls for attention, what is
/// in it a little above its middle, and near its foot a short bar of the
/// accent while it is the application with the focus (`focused`).
pub fn slot(
    content: El,
    up: Signal<f32>,
    lit: Signal<f32>,
    focused: impl Fn() -> bool + 'static,
    active: impl Fn() -> bool + Copy + 'static,
) -> El<kind::Div> {
    let length = animate(move || if focused() { 16.0 } else { 0.0 }, Curve::ms(160));
    div()
        .size(SIZE, SIZE)
        .center()
        .radius(8.0)
        .background(move || {
            if active() {
                look().accent
            } else {
                look().accent.alpha(GLOW * lit.get())
            }
        })
        .hover(move |l| {
            if active() {
                l
            } else {
                l.background(look().bar_hover)
            }
        })
        .active(move |l| {
            if active() {
                l
            } else {
                l.background(look().button_hover)
            }
        })
        .child(div().offset_y(move || -2.0 - up.get()).child(content))
        .child(
            div()
                .absolute()
                .bottom(1.0)
                .left(move || (SIZE - length.get()) / 2.0)
                .w(move || length.get())
                .h(4.0)
                .radius(2.0)
                .opacity(move || length.get().min(1.0))
                .background(move || look().accent),
        )
}

/// The room an application's icon takes in the dock, `width` wide, or the
/// line's among them (`super::listed` says whether it is still there): it
/// opens from nothing when what is in it comes, so that those after it are
/// pushed aside, and closes when that goes, fading with it and taken away
/// once it has closed.
pub fn room(
    key: String,
    width: f32,
    listed: Signal<Vec<(String, bool)>>,
    icon: El<kind::Div>,
) -> El<kind::Div> {
    let here = {
        let key = key.clone();
        memo(move || listed.with(|l| l.iter().any(|(k, here)| *k == key && *here)))
    };
    // Made at nothing, it opens once it is there.
    let made = signal(false);
    spawn_local(async move { made.set(true) }).detach();
    let open = animate(
        move || if made.get() && here.get() { 1.0 } else { 0.0 },
        ROOM,
    );
    effect(move || {
        if open.get() == 0.0 && made.get() && !here.get() {
            listed.update(|l| l.retain(|(k, here)| *here || *k != key));
        }
    });
    row()
        .w(move || width * open.get())
        .h(SIZE)
        .no_shrink()
        .justify_center()
        .opacity(move || open.get())
        .disabled(move || !here.get())
        .child(icon)
}

pub fn app(key: String, tiles: Memo<Vec<Tile>>, peek: Peek, reorder: Reorder) -> El<kind::Div> {
    let w = windows();
    let tile = {
        let key = key.clone();
        memo(move || tiles.with(|t| t.iter().find(|t| t.key == key).cloned()))
    };
    // What it was last, for the icon to keep while its room closes.
    let last = signal(None::<Tile>);
    effect(move || {
        if let Some(t) = tile.get() {
            last.set(Some(t));
        }
    });
    let running = memo(move || tile.with(|t| t.as_ref().is_some_and(|t| !t.windows.is_empty())));
    let launching = signal(false);
    effect(move || {
        if running.get() {
            launching.set(false);
        }
    });
    let calling = memo(move || {
        let mine = tile.with(|t| t.as_ref().map(|t| t.windows.clone()).unwrap_or_default());
        w.calling.with(|c| c.iter().any(|id| mine.contains(id)))
    });
    let up = hop(memo(move || launching.get()));
    let lit = glow(calling);

    let hovered = signal(false);
    let menu_open = signal(false);
    let label_open = signal(false);
    // What has windows shows them instead.
    effect(move || {
        label_open.set(hovered.get() && !menu_open.get() && !running.get() && !reorder.dragging())
    });

    let name = move || last.with(|t| t.as_ref().map(|t| t.name.clone()).unwrap_or_default());
    let icon = move || last.with(|t| t.as_ref().map(|t| t.icon.clone()).unwrap_or_default());
    // The windows show over the icon whose they are, which says where
    // it is (`Peek::place`), and not while its menu is open.
    let spot = NodeRef::new();
    let at = spot.shown();
    {
        let key = key.clone();
        effect(move || {
            let rect = at.get().map(|s| [s.rect.x, s.rect.y, s.rect.w, s.rect.h]);
            peek.place(&key, rect);
        });
    }
    {
        let key = key.clone();
        effect(move || peek.menu(&key, menu_open.get()));
    }
    let (over, leave, shown) = (key.clone(), key.clone(), key.clone());
    let (dragged, dragged_off, moved) = (key.clone(), key.clone(), key.clone());
    let offset = reorder.offset(key);
    let drags = signal(0u64);
    let focused = memo(move || {
        let f = w.focused.get();
        tile.with(|t| {
            t.as_ref()
                .is_some_and(|t| f.is_some_and(|f| t.windows.contains(&f)))
        })
    });
    slot(
        picture(icon, ICON).any(),
        up,
        lit,
        move || focused.get(),
        || false,
    )
    .offset_x(move || offset.get())
    .on_drag_x(move |d| {
        reorder.drag(&moved, d);
        if d.phase == Phase::Start && reorder.dragging() {
            peek.hide();
        }
    })
    .on_hover(move |on| {
        hovered.set(on);
        if on && !reorder.dragging() {
            peek.over(&over);
        } else {
            peek.leave(&leave);
        }
    })
    .on_click(move |_| {
        let Some(t) = tile.get_untracked() else {
            return;
        };
        if t.windows.len() > 1 {
            peek.show(&shown);
        } else {
            peek.hide();
            activate(&t, launching);
        }
    })
    .on_drag_enter(move |_| {
        let key = dragged.clone();
        spring(drags, move || {
            let Some(t) = tile.get_untracked() else {
                return;
            };
            match t.windows[..] {
                [] => {}
                [id] => {
                    peek.hide();
                    compositor::focus(id);
                }
                _ => peek.show(&key),
            }
        });
    })
    .on_drag_leave(move || {
        drags.update(|n| *n += 1);
        peek.leave(&dragged_off);
    })
    .on_middle_click(move |_| {
        if let Some(t) = tile.get_untracked()
            && let [id] = t.windows[..]
        {
            compositor::close(id);
        }
    })
    .on_right_click(move |_| {
        peek.hide();
        menu_open.set(true);
    })
    // Held, as a finger has no right button.
    .on_long_press(move |_| {
        peek.hide();
        menu_open.set(true);
    })
    .node_ref(spot)
    .popup(label(label_open, name))
    .popup(
        Popup::menu(menu_open, move || menu::menu(tile, menu_open, launching))
            .placement(Placement::AboveCentered),
    )
}

/// What a click on an application with no window or one does: it is
/// started, or its window comes forward, or is put away if it is in front
/// already. One with several has them chosen among (`super::peek`).
pub fn activate(t: &Tile, launching: Signal<bool>) {
    match t.windows[..] {
        [] => {
            let Some(entry) = &t.entry else { return };
            apps::launch(entry);
            launching.set(true);
            spawn_local(async move {
                sleep(LAUNCH).await;
                launching.set(false);
            })
            .detach();
        }
        [id] if windows().focused.get_untracked() == Some(id) => compositor::minimize(id),
        [id] => compositor::focus(id),
        _ => {}
    }
}
