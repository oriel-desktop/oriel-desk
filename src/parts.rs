//! What the dock and the tray both draw, in the manner of macOS Sierra:
//! a bubble with a small point under it (a name over an icon, a menu),
//! a panel without one (the quick settings, the player, the windows of
//! an application…), and the lines of a menu.

use std::rc::Rc;
use std::time::Duration;

use oriel_ui::*;
use oriel_ui_effect::Effect;
use oriel_ui_lucide::{CHECK, CHEVRON_RIGHT, icon};

use crate::look::look;

/// A rounded box over what it is of, with a small point towards that:
/// under it, or over it where the compositor put it below for want of
/// room. However far the compositor slid it along the screen's edge, the
/// point stays over the middle of what it is of, as far as the rounded
/// corners let it go. The point's tip is `clear` away from what it is of.
pub fn bubble(
    clear: f32,
    fill: impl Fn() -> Color + 'static,
    rim: impl Fn() -> Color + 'static,
    content: El<kind::Div>,
) -> El<kind::Div> {
    // The point goes this far out of the box; the popup is that much
    // bigger, and `clear` more.
    const POINT: f32 = 7.0;
    const RADIUS: f32 = 5.0;
    let placed = popup_placed();
    let content = content
        .background(fill)
        .border(1.0, rim)
        .radius(RADIUS)
        .shadow(move || look().shadow)
        .shape(move |r, s| {
            let p = placed.get();
            let reach = RADIUS + POINT + 2.0;
            let mid = (r.w / 2.0 - p.moved.x).clamp(reach, (r.w - reach).max(reach));
            let (base, tip) = if p.flipped {
                (2.0, -POINT)
            } else {
                (r.h - 2.0, r.h + POINT)
            };
            // A triangle from a little inside the box, its tip a little
            // round, joined smoothly so that its sides run into the box's
            // and the rim and shadow go round it as one.
            s.add(
                Triangle::new(
                    (mid - POINT - 2.0, base),
                    (mid + POINT + 2.0, base),
                    (mid, tip),
                )
                .round(1.0),
            )
            .smooth(3.0);
        });
    let gap = POINT + clear;
    zooms(
        col()
            .padding(move || {
                if placed.get().flipped {
                    Edges::new(gap, 0.0, 0.0, 0.0)
                } else {
                    Edges::new(0.0, 0.0, gap, 0.0)
                }
            })
            .child(content),
    )
}

/// What a popup shows, which grows a little as it fades in and shrinks
/// as it fades out, as the compositor draws it: every box the desk's
/// popups are made of is one.
fn zooms(content: El<kind::Div>) -> El<kind::Div> {
    oriel_ui_effect::popup(content, Effect::Zoom, Effect::Zoom)
}

/// A button of the bar's ends: a pill as tall as
/// the room an icon has, grey under the pointer and filled with the
/// accent while what it brings out is out (`active`).
pub fn bar_button(active: impl Fn() -> bool + Copy + 'static) -> El<kind::Div> {
    row()
        .h(32.0)
        .min_w(32.0)
        .padding(Edges::x(8.0))
        .gap(8.0)
        .items_center()
        .justify_center()
        .radius(16.0)
        .color(move || {
            if active() {
                look().selected_text
            } else {
                look().menu_text
            }
        })
        .background(move || {
            if active() {
                look().accent
            } else {
                Color::TRANSPARENT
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
}

/// A rounded box a little over what it is of, with no point: what
/// brings out more than a menu has, as the quick settings, the player
/// and the windows of an application, is a panel rather than a bubble.
/// It keeps clear of the bar, under it or over it as the compositor put
/// it.
pub fn panel_box(content: El<kind::Div>) -> El<kind::Div> {
    const GAP: f32 = 12.0;
    let placed = popup_placed();
    let content = content
        .background(|| look().menu)
        .border(1.0, || look().menu_rim)
        .radius(10.0)
        .shadow(move || look().shadow);
    zooms(
        col()
            .padding(move || {
                if placed.get().flipped {
                    Edges::new(GAP, 0.0, 0.0, 0.0)
                } else {
                    Edges::new(0.0, 0.0, GAP, 0.0)
                }
            })
            .child(content),
    )
}

/// How wide a name over an element may be: a longer one, such as the
/// title of what is playing, goes on to another line, three at most.
const LABEL_WIDTH: f32 = 320.0;

/// A name shown over an element while `open`, taking no input.
pub fn label(open: Signal<bool>, name: impl Fn() -> String + 'static) -> Popup {
    let name = Rc::new(name);
    Popup::label(open, move || {
        let name = name.clone();
        bubble(
            8.0,
            || look().label,
            || look().rim,
            row().padding(Edges::xy(11.0, 3.0)).child(
                text(move || name())
                    .font_size(14.0)
                    .color(move || look().label_text)
                    .max_w(LABEL_WIDTH)
                    .max_lines(3),
            ),
        )
    })
    .placement(Placement::AboveCentered)
}

/// A menu's box, in a bubble over what it is of.
pub fn menu_box(content: El<kind::Div>) -> El<kind::Div> {
    bubble(
        4.0,
        || look().menu,
        || look().menu_rim,
        content.padding(Edges::y(5.0)).min_w(200.0).max_w(420.0),
    )
}

/// A menu beside another, for what is inside one of its lines: no point,
/// as macOS's have none.
pub fn submenu_box(content: El<kind::Div>) -> El<kind::Div> {
    zooms(
        content
            .padding(Edges::y(5.0))
            .min_w(180.0)
            .max_w(420.0)
            .background(|| look().menu)
            .border(1.0, || look().menu_rim)
            .radius(5.0)
            .shadow(move || look().shadow),
    )
}

/// The lines of one menu with menus of their own, one at a time out
/// beside it while the pointer is on its line, as macOS's are. Going
/// over another line puts that one away, but not while the pointer is
/// on its way to it: crossing other lines on a slant towards a menu
/// beside, within the triangle from where the pointer was to that
/// menu's near edge, only puts off the change, which is made once the
/// pointer stops short of it for a moment, and not at all once it gets
/// there.
#[derive(Clone, Copy)]
pub struct Submenus {
    /// Which line's menu is out.
    open: Signal<Option<i32>>,
    /// Where the menu out is, in this menu's pixels, once it is placed.
    beside: Signal<Option<Beside>>,
    /// Where the pointer was last seen over this menu's lines.
    last: Signal<Option<Vec2>>,
    /// The line the pointer is over while a change is put off; each put
    /// off is counted, so that only the latest is made.
    waiting: Signal<(u64, Option<i32>)>,
}

/// A menu beside another, in the pixels of that other.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Beside {
    rect: Rect,
    /// It is to the left, where the compositor put it for want of room.
    left: bool,
}

/// How long the pointer may stop short of a menu beside before going
/// over another line puts it away.
const AIM_WAIT: Duration = Duration::from_millis(300);

impl Submenus {
    pub fn new() -> Self {
        Submenus {
            open: signal(None),
            beside: signal(None),
            last: signal(None),
            waiting: signal((0, None)),
        }
    }

    /// Whether line `id`'s menu is out.
    pub fn is_open(self, id: i32) -> bool {
        self.open.get() == Some(id)
    }

    /// A line with no menu of its own.
    pub fn line(self, line: El<kind::Div>) -> El<kind::Div> {
        line.on_pointer_move(move |p| self.over(None, p.pos))
    }

    /// Line `id`, with `content` in a menu out beside it while the pointer
    /// is on it, or once it is clicked.
    pub fn more(
        self,
        id: i32,
        line: El<kind::Div>,
        content: impl Fn() -> El<kind::Div> + 'static,
    ) -> El<kind::Div> {
        let shown = signal(false);
        effect(move || {
            shown.set_if_changed(self.open.get() == Some(id));
        });
        // Where the line is, and where the menu out beside it was put and
        // how big it is, which together say where that menu is.
        let at = signal(None::<Rect>);
        let placed = signal(Placed::default());
        let menu = NodeRef::<kind::Div>::new();
        let size = menu.shown();
        effect(move || {
            if !shown.get() {
                return;
            }
            let (Some(at), Some(size)) = (at.get(), size.get()) else {
                return;
            };
            let p = placed.get();
            let w = size.rect.w;
            let x = if p.flipped { at.x - w } else { at.x + at.w };
            self.beside.set(Some(Beside {
                rect: Rect::new(x, at.y + p.moved.y, w, size.rect.h),
                left: p.flipped,
            }));
        });
        let content = Rc::new(content);
        line.on_pointer_move(move |p| {
            at.set_if_changed(Some(p.bounds));
            self.over(Some(id), p.pos);
        })
        .on_click(move |_| self.show(Some(id)))
        .popup(
            Popup::menu(shown, move || {
                let p = popup_placed();
                effect(move || placed.set(p.get()));
                // Once the pointer is in it, nothing put off is made.
                submenu_box(content()).node_ref(menu).on_hover(move |over| {
                    if over {
                        self.cancel()
                    }
                })
            })
            .placement(Placement::Right)
            .on_dismiss(move || self.open.set(None)),
        )
    }

    /// The pointer is at `pos` over line `id` (or a line with no menu).
    fn over(self, id: Option<i32>, pos: Vec2) {
        let from = self.last.get_untracked();
        self.last.set(Some(pos));
        let open = self.open.get_untracked();
        if open == id {
            self.cancel();
            return;
        }
        let aiming = open.is_some()
            && from
                .zip(self.beside.get_untracked())
                .is_some_and(|(from, b)| aiming(from, pos, b));
        if !aiming {
            self.show(id);
            return;
        }
        let n = self.waiting.get_untracked().0 + 1;
        self.waiting.set((n, id));
        spawn_local(async move {
            sleep(AIM_WAIT).await;
            // The menu may have closed while this waited.
            if let Some((m, id)) = self.waiting.try_with_untracked(|w| *w)
                && m == n
            {
                self.show(id);
            }
        });
    }

    /// Line `id`'s menu out at once, and whatever was put off forgotten.
    fn show(self, id: Option<i32>) {
        self.cancel();
        if self.open.get_untracked() != id {
            self.beside.set(None);
            self.open.set(id);
        }
    }

    fn cancel(self) {
        self.waiting.update(|w| *w = (w.0 + 1, None));
    }
}

/// Whether the pointer, gone from `from` to `to`, is on its way to the
/// menu beside: `to` within the triangle of `from` and the ends of that
/// menu's near edge, which are taken a little further out so that a
/// hand that wavers is not held to the line.
fn aiming(from: Vec2, to: Vec2, b: Beside) -> bool {
    const SLACK: f32 = 6.0;
    let r = b.rect;
    let edge = if b.left { r.x + r.w } else { r.x };
    let top = Vec2::new(edge, r.y - SLACK);
    let bottom = Vec2::new(edge, r.y + r.h + SLACK);
    // On the same side of each of the triangle's three sides as the
    // corner across from it.
    let side = |a: Vec2, b: Vec2, p: Vec2| (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
    let d1 = side(from, top, to);
    let d2 = side(top, bottom, to);
    let d3 = side(bottom, from, to);
    let neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    to != from && !(neg && pos)
}

/// What is before a line's words.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mark {
    None,
    /// A tick.
    Check,
    /// A dot, for one of several.
    Radio,
}

/// A line of a menu as it looks, without what it does: blue under the
/// pointer unless it is not `enabled`, its `mark` before its words, and
/// an arrow after them when there is `more` in it.
pub fn line_of(
    mark: impl Fn() -> Mark + 'static,
    words: impl IntoValue<String>,
    enabled: bool,
    more: bool,
) -> El<kind::Div> {
    let mark = memo(mark);
    let line = row()
        .h(22.0)
        .padding(Edges::new(0.0, if more { 8.0 } else { 22.0 }, 0.0, 6.0))
        .gap(4.0)
        .items_center()
        .color(move || {
            if enabled {
                look().menu_text
            } else {
                look().menu_dim
            }
        })
        .child(div().w(16.0).center().child(choose(
            move || mark.get(),
            |mark| match mark {
                Mark::None => vec![],
                Mark::Check => vec![icon(CHECK).size(12.0, 12.0).symbolic().any()],
                Mark::Radio => vec![
                        div()
                            .size(6.0, 6.0)
                            .radius(3.0)
                            .background(move || look().menu_text)
                            .any(),
                    ],
            },
        )))
        .child(
            text(words)
                .font_size(14.0)
                .nowrap()
                .ellipsis(Ellipsis::End)
                .grow(),
        );
    let line = if more {
        line.child(icon(CHEVRON_RIGHT).size(12.0, 12.0).symbolic())
    } else {
        line
    };
    if enabled {
        line.hover(|l| l.background(look().selected).color(look().selected_text))
    } else {
        line
    }
}

/// A line that closes the menu (`open` false) and does `act`.
pub fn item(
    open: Signal<bool>,
    mark: impl Fn() -> Mark + 'static,
    words: impl IntoValue<String>,
    act: impl Fn() + 'static,
) -> El<kind::Div> {
    line_of(mark, words, true, false).on_click(move |_| {
        open.set(false);
        act();
    })
}

/// What separates the parts of a menu.
pub fn separator() -> El<kind::Div> {
    div()
        .h(1.0)
        .margin(Edges::xy(0.0, 5.0))
        .background(move || look().menu_line)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A menu beside, to the right from x 200, from y 40 to 120.
    const RIGHT: Beside = Beside {
        rect: Rect::new(200.0, 40.0, 180.0, 80.0),
        left: false,
    };

    #[test]
    fn on_a_slant_towards_it_is_aiming() {
        // Down and right from the line it is of, towards the menu's foot.
        assert!(aiming(
            Vec2::new(100.0, 50.0),
            Vec2::new(104.0, 53.0),
            RIGHT
        ));
        // Up and right, towards its top.
        assert!(aiming(
            Vec2::new(100.0, 110.0),
            Vec2::new(104.0, 107.0),
            RIGHT
        ));
    }

    #[test]
    fn down_or_away_is_not() {
        // Straight down the menu, to the next line.
        assert!(!aiming(
            Vec2::new(100.0, 50.0),
            Vec2::new(100.0, 54.0),
            RIGHT
        ));
        // Away from it.
        assert!(!aiming(
            Vec2::new(100.0, 50.0),
            Vec2::new(96.0, 52.0),
            RIGHT
        ));
        // Too steeply, past its foot.
        assert!(!aiming(
            Vec2::new(100.0, 110.0),
            Vec2::new(102.0, 130.0),
            RIGHT
        ));
        // Not moving.
        assert!(!aiming(
            Vec2::new(100.0, 50.0),
            Vec2::new(100.0, 50.0),
            RIGHT
        ));
    }

    #[test]
    fn a_menu_put_to_the_left_is_aimed_at_leftwards() {
        let left = Beside {
            rect: Rect::new(-180.0, 40.0, 180.0, 80.0),
            left: true,
        };
        assert!(aiming(Vec2::new(100.0, 50.0), Vec2::new(96.0, 53.0), left));
        assert!(!aiming(
            Vec2::new(100.0, 50.0),
            Vec2::new(104.0, 53.0),
            left
        ));
    }
}
