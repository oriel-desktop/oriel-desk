//! The windows of the application the pointer rests on in the dock, each
//! as it looks now, in a row over its icon: they come once the pointer has rested
//! on the icon a moment, or at once when an icon with several windows is
//! clicked, which is how one of those is chosen. They stay while the
//! pointer goes over to them, and go a moment after it has left both.
//! While they show, another application takes their place only once the
//! pointer has rested on it a little, so that going over others on the
//! way to them leaves them as they are.
//!
//! There is one row of them for the whole dock, over a box that sits
//! where the icon whose windows show is, and that box glides from one
//! icon to the next, so that the windows go over with the pointer rather
//! than going and coming again.
//!
//! Something dragged does as the pointer does: the windows stay while
//! it is over them, and the one it rests on a moment comes forward, for
//! it to be let go of there.

use std::time::Duration;

use oriel_ui::*;
use oriel_ui_lucide::{X, icon};

use super::{Tile, capture};
use crate::compositor::{self, windows};
use crate::look::look;
use crate::parts::panel_box;

/// How big a window's card is, and the room around and between them.
const CARD_W: f32 = 228.0;
const HEADER: f32 = 24.0;
const SHOT: f32 = 128.0;
const PAD: f32 = 8.0;
const CARD_H: f32 = PAD + HEADER + PAD + SHOT + PAD;
const GAP: f32 = 4.0;
/// How many cards show side by side; the rest are a turn of the wheel
/// away.
const MOST: usize = 4;
/// How the row goes over to another icon, and grows or shrinks to its
/// number of windows.
const GLIDE: Curve = Curve::ms(180);

#[derive(Clone, Copy)]
enum Timer {
    /// The first moment the pointer rests on an icon.
    Wait,
    /// The moment it rests on another while windows show.
    Swap,
    /// The moment after it left them and their icon.
    Away,
}

/// Which application's windows show in one dock, and the moments waited
/// before they come, change or go.
#[derive(Clone, Copy)]
pub struct Peek {
    tiles: Memo<Vec<Tile>>,
    /// The application whose windows show, or are about to.
    target: Signal<Option<String>>,
    /// Whether the first moment is still being waited.
    waiting: Signal<bool>,
    /// The icon the pointer is on while another's windows show, whose
    /// own show if it stays there.
    next: Signal<Option<String>>,
    /// The icon the pointer is on.
    on: Signal<Option<String>>,
    /// Whether the pointer is on the windows rather than on an icon.
    held: Signal<bool>,
    /// How often each timer was started or stopped: one that goes off
    /// does what it was for only if it was neither since.
    timers: Signal<[u64; 3]>,
    /// Where the icon of `target` is in the dock's surface (x, y, width,
    /// height), told by that icon (`place`).
    spot: Signal<Option<[f32; 4]>>,
    /// The icon whose menu is open, while one is: its windows do not
    /// show then.
    menu: Signal<Option<String>>,
    scope: Scope,
}

impl Peek {
    pub fn new(tiles: Memo<Vec<Tile>>) -> Self {
        Self {
            tiles,
            target: signal(None),
            waiting: signal(false),
            next: signal(None),
            on: signal(None),
            held: signal(false),
            timers: signal([0; 3]),
            spot: signal(None),
            menu: signal(None),
            scope: Scope::current(),
        }
    }

    fn has_windows(self, key: &str) -> bool {
        self.tiles
            .with(|t| t.iter().any(|t| t.key == key && !t.windows.is_empty()))
    }

    /// Whether any windows show; followed.
    fn shows(self) -> bool {
        self.target
            .get()
            .is_some_and(|key| !self.waiting.get() && self.has_windows(&key))
    }

    /// Whether any show, as it is now.
    fn showing(self) -> bool {
        untrack(|| self.shows())
    }

    /// The icon of `key` is `rect` in the dock's surface, as it last
    /// showed; followed by the icon, which tells it only while its
    /// windows show or are about to.
    pub fn place(self, key: &str, rect: Option<[f32; 4]>) {
        if self.target.with(|t| t.as_deref() == Some(key))
            && let Some(rect) = rect
        {
            self.spot.set_if_changed(Some(rect));
        }
    }

    /// The menu of `key` is open, or closed.
    pub fn menu(self, key: &str, open: bool) {
        if open {
            self.menu.set(Some(key.to_owned()));
        } else if self.menu.with_untracked(|m| m.as_deref() == Some(key)) {
            self.menu.set(None);
        }
    }

    fn bump(self, t: Timer) -> u64 {
        let mut n = 0;
        self.timers.update(|c| {
            c[t as usize] += 1;
            n = c[t as usize];
        });
        n
    }

    fn stop(self, t: Timer) {
        self.bump(t);
        if matches!(t, Timer::Wait) {
            self.waiting.set(false);
        }
    }

    /// Does `then` once `ms` have gone by, unless the timer is started
    /// again or stopped before.
    fn start(self, t: Timer, ms: u64, then: fn(Peek)) {
        let n = self.bump(t);
        self.scope.run(|| {
            spawn_local(async move {
                sleep(Duration::from_millis(ms)).await;
                if self.timers.with_untracked(|c| c[t as usize]) == n {
                    then(self);
                }
            })
            .detach();
        });
    }

    /// The pointer came over the icon of `key`.
    pub fn over(self, key: &str) {
        self.on.set(Some(key.to_owned()));
        self.stop(Timer::Away);
        self.next.set(None);
        self.stop(Timer::Swap);
        if self.target.with_untracked(|t| t.as_deref() == Some(key)) {
            return;
        }
        // Coming from another that was showing, this one only if the
        // pointer stays on it.
        if self.showing() {
            self.next.set(Some(key.to_owned()));
            self.start(Timer::Swap, 250, |p| {
                p.target.set(p.next.get_untracked());
                p.next.set(None);
            });
        } else {
            self.target.set(Some(key.to_owned()));
            self.waiting.set(true);
            self.start(Timer::Wait, 500, |p| p.waiting.set(false));
        }
    }

    /// The pointer left the icon of `key`.
    pub fn leave(self, key: &str) {
        if self.on.with_untracked(|o| o.as_deref() == Some(key)) {
            self.on.set(None);
        }
        if self.next.with_untracked(|n| n.as_deref() == Some(key)) {
            self.next.set(None);
            self.stop(Timer::Swap);
        }
        self.away();
    }

    fn away(self) {
        self.start(Timer::Away, 300, |p| {
            if !p.held.get_untracked()
                && p.next.with_untracked(Option::is_none)
                && p.on.get_untracked() != p.target.get_untracked()
            {
                p.target.set(None);
            }
        });
    }

    /// Shows the windows of `key` at once, as a click on its icon asks.
    pub fn show(self, key: &str) {
        self.stop(Timer::Away);
        self.stop(Timer::Wait);
        self.stop(Timer::Swap);
        self.next.set(None);
        self.target.set(Some(key.to_owned()));
    }

    /// The pointer is on the windows, or left them.
    fn hold(self, on: bool) {
        self.held.set(on);
        if on {
            self.stop(Timer::Away);
            self.stop(Timer::Swap);
            self.next.set(None);
        } else {
            self.away();
        }
    }

    pub fn hide(self) {
        self.stop(Timer::Wait);
        self.stop(Timer::Away);
        self.stop(Timer::Swap);
        self.next.set(None);
        self.held.set(false);
        self.target.set(None);
    }
}

/// The box the windows show over: put out of the dock's flow, taking
/// no pointer, where the icon whose windows show is, and gliding to
/// another while they show; the popup goes with it, as the compositor
/// is told where it now is at each frame. It jumps there while they do
/// not show, so that they come over the icon they are of.
pub fn anchor(peek: Peek) -> El<kind::Div> {
    let open = signal(false);
    effect(move || open.set(peek.shows() && peek.menu.with(Option::is_none)));
    // Whether the row shows already: told once it has been drawn, so
    // that the spot it is opened at is never glided to.
    let up = signal(false);
    effect(move || {
        if !open.get() {
            up.set(false);
        }
    });
    let spot = move || peek.spot.get().unwrap_or([0.0; 4]);
    let curve = move |_: &f32| {
        if up.get_untracked() {
            GLIDE
        } else {
            Curve::JUMP
        }
    };
    let x = animate_by(move || spot()[0], curve);
    let y = animate_by(move || spot()[1], curve);
    div()
        .absolute()
        .left(move || x.get())
        .top(move || y.get())
        .w(move || spot()[2])
        .h(move || spot()[3])
        .pass_through()
        .popup(
            Popup::dropdown(open, move || view(peek, up))
                .placement(Placement::AboveCentered)
                .on_dismiss(move || peek.hide()),
        )
}

fn view(peek: Peek, up: Signal<bool>) -> El<kind::Div> {
    let tile = memo(move || {
        let key = peek.target.get()?;
        peek.tiles
            .with(|t| t.iter().find(|t| t.key == key).cloned())
    });
    let ids = move || tile.with(|t| t.as_ref().map(|t| t.windows.clone()).unwrap_or_default());
    let icon = memo(move || tile.with(|t| t.as_ref().map(|t| t.icon.clone()).unwrap_or_default()));
    let count = memo(move || ids().len().clamp(1, MOST) as f32);
    let width = animate(
        move || count.get() * CARD_W + (count.get() - 1.0) * GAP,
        GLIDE,
    );
    let strip = NodeRef::new();
    let offset = signal(0.0);
    // Another application's windows begin at their first.
    let target = memo(move || peek.target.get());
    effect(move || {
        let _ = target.get();
        strip.scroll_to(0.0);
    });
    let panel = NodeRef::new();
    let drawn = panel.shown();
    effect(move || {
        if drawn.get().is_some_and(|s| s.visible) {
            up.set(true);
        }
    });
    let cards = scroll_x()
        .node_ref(strip)
        .w(move || width.get())
        .h(CARD_H)
        .gap(GAP)
        .on_scroll(move |s| offset.set(s.offset))
        // The wheel goes along the row, as it goes down elsewhere.
        .on_wheel(move |w| {
            if w.delta.x != 0.0 || w.delta.y == 0.0 {
                return false;
            }
            strip.scroll_to(offset.get_untracked() + w.delta.y);
            true
        })
        .child(for_each(ids, |id| *id, move |id| card(peek, id, icon)));
    panel_box(col().padding(GAP).child(cards))
        .node_ref(panel)
        .on_hover(move |over| peek.hold(over))
        .on_drag_enter(move |_| peek.hold(true))
        .on_drag_leave(move || peek.hold(false))
}

/// One window: its icon, title and a cross to close it, over how it
/// looks now (its icon until that is known). Clicked, it comes forward.
fn card(peek: Peek, id: u64, icon: Memo<String>) -> El<kind::Div> {
    let w = windows();
    let win = memo(move || w.all.with(|a| a.iter().find(|x| x.id == id).cloned()));
    let title = move || win.with(|x| x.as_ref().map(|x| x.title.clone()).unwrap_or_default());
    let identifier = win.with_untracked(|x| x.as_ref().map(|x| x.identifier.clone()));
    let spot = NodeRef::new();
    let shown = spot.shown();
    let tex = capture::live(identifier.unwrap_or_default(), move || {
        shown.get().is_some_and(|s| s.visible)
    });
    let has_picture = move || tex.size().is_some();
    let drags = signal(0u64);
    col()
        .w(CARD_W)
        .h(CARD_H)
        .no_shrink()
        .padding(PAD)
        .gap(PAD)
        .radius(6.0)
        .color(move || look().menu_text)
        .background(move || {
            if w.focused.get() == Some(id) {
                look().hover
            } else {
                Color::TRANSPARENT
            }
        })
        .hover(|l| l.background(look().hover))
        .on_click(move |_| {
            compositor::focus(id);
            peek.hide();
        })
        .on_drag_enter(move |_| {
            super::tile::spring(drags, move || {
                compositor::focus(id);
                peek.hide();
            })
        })
        .on_drag_leave(move || drags.update(|n| *n += 1))
        .child(
            row()
                .w_full()
                .h(HEADER)
                .items_center()
                .gap(6.0)
                .child(super::tile::picture(move || icon.get(), 16.0))
                .child(
                    text(title)
                        .font_size(13.0)
                        .nowrap()
                        .ellipsis(Ellipsis::End)
                        .grow()
                        .min_w(0.0),
                )
                .child(
                    div()
                        .size(HEADER, HEADER)
                        .no_shrink()
                        .radius(HEADER / 2.0)
                        .center()
                        .hover(|l| l.background(look().hover))
                        .on_click(move |_| compositor::close(id))
                        .child(icon_x()),
                ),
        )
        .child(
            div().w_full().h(SHOT).center().node_ref(spot).child(
                show(has_picture, move || {
                    image(tex).size(CARD_W - 2.0 * PAD, SHOT).contain()
                })
                .otherwise(move || super::tile::picture(move || icon.get(), 48.0)),
            ),
        )
}

fn icon_x() -> El<kind::Image> {
    icon(X).size(14.0, 14.0).symbolic()
}
