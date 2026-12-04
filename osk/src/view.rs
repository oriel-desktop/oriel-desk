//! The keyboard as it shows: a layer surface over everything (the
//! overlay layer), floating where the user drags it by the strip along
//! its top, with a button there that puts it away. It never takes the
//! keyboard (`KeyboardMode::None`), so that pressing its keys leaves the
//! focus in the window they are typed into.
//!
//! Floating is a layer surface held to the top left corner of its screen
//! and placed by its margins. While the strip is held, oriel reports the
//! pointer from where the surface was when it was pressed, however far
//! the surface has moved since, so where it is dragged to is where it
//! was then and how far the pointer has gone. Where it was left is kept
//! for the next time it shows while the service runs.

use std::cell::Cell;
use std::rc::Rc;

use oriel_ui::*;
use oriel_ui_layer::{KeyboardMode, Layer, LayerRef, LayerSurface};
use oriel_ui_lucide::{GRIP_HORIZONTAL, X, icon};

use crate::keys::{Board, Cap, Does, Face, Latch, Modifier, ROW_WIDTH, ROWS, shift_icon};
use crate::look::look;

/// A letter's key, the room between keys, and around them all.
const UNIT: f32 = 46.0;
const GAP: f32 = 6.0;
const PAD: f32 = 10.0;
/// The strip it is dragged by.
const STRIP: f32 = 26.0;
const RADIUS: f32 = 14.0;
/// How far above the bottom of the screen it first shows: over the dock.
const ABOVE_BOTTOM: i32 = 64;

pub const WIDTH: f32 = ROW_WIDTH * UNIT + (ROW_WIDTH - 1.0) * GAP + 2.0 * PAD;
pub const HEIGHT: f32 = STRIP + 5.0 * UNIT + 4.0 * GAP + PAD;

/// Where it is on its screen, as its margins from the top and the left.
pub type Place = Signal<Option<(i32, i32)>>;

/// Opens it on `screen`, where it was left (kept within the screen), or
/// else in the middle of the bottom. `put_away` is called when its own
/// button is pressed. `board` outlives the window, so that what it still
/// holds down can be let go of once the window has gone.
pub fn open(
    screen: &Output,
    place: Place,
    board: Board,
    put_away: impl Fn() + Copy + 'static,
) -> WindowRef {
    let bounds = (screen.size.0, screen.size.1);
    let (x, y) = within(
        place.get_untracked().unwrap_or((
            (bounds.0 - WIDTH as i32) / 2,
            bounds.1 - HEIGHT as i32 - ABOVE_BOTTOM,
        )),
        bounds,
    );
    place.set(Some((x, y)));
    let window = LayerSurface::new(Layer::Overlay, "oriel-osk")
        .output(screen.name.clone())
        .anchor(true, false, false, true)
        .margin(y, 0, 0, x)
        .size(WIDTH, HEIGHT)
        .keyboard(KeyboardMode::None)
        .window();
    open_window(window, move || keyboard(place, bounds, board, put_away))
}

/// `at` moved as little as keeps all of the keyboard on a screen that big.
fn within((x, y): (i32, i32), (w, h): (i32, i32)) -> (i32, i32) {
    let right = (w - WIDTH as i32).max(0);
    let bottom = (h - HEIGHT as i32).max(0);
    (x.clamp(0, right), y.clamp(0, bottom))
}

fn keyboard(
    place: Place,
    bounds: (i32, i32),
    board: Board,
    put_away: impl Fn() + Copy + 'static,
) -> El<kind::Div> {
    oriel_ui_blur::behind(true, RADIUS);
    let mut rows = col().gap(GAP).padding(Edges::new(0.0, PAD, PAD, PAD));
    for caps in ROWS {
        let mut r = row().gap(GAP);
        for cap in caps {
            r = r.child(key(*cap, board));
        }
        rows = rows.child(r);
    }
    col()
        .w(WIDTH)
        .h(HEIGHT)
        .radius(RADIUS)
        .background(move || look().glass)
        .border(1.0, move || look().rim)
        .color(move || look().menu_text)
        .child(strip(place, bounds, put_away))
        .child(rows)
}

/// The strip along the top: a grip in the middle to drag it by, and the
/// button that puts it away at the right.
fn strip(place: Place, bounds: (i32, i32), put_away: impl Fn() + Copy + 'static) -> El<kind::Div> {
    let me = current_window().expect("the keyboard's view is made for its window");
    // Where it was when the strip was pressed.
    let from = Rc::new(Cell::new((0, 0)));
    let close = row()
        .size(STRIP - 4.0, STRIP - 4.0)
        .center()
        .radius((STRIP - 4.0) / 2.0)
        .hover(|l| l.background(look().hover))
        .active(|l| l.background(look().button_hover))
        .on_click(move |_| put_away())
        .child(icon(X).size(14.0, 14.0).symbolic());
    row()
        .w_full()
        .h(STRIP)
        .padding(Edges::new(2.0, 4.0, 0.0, 4.0))
        .items_center()
        .cursor(Cursor::Grab)
        .on_drag(move |d| {
            if d.phase == Phase::Start {
                from.set(place.get_untracked().unwrap_or_default());
            }
            let (x0, y0) = from.get();
            let moved = (d.pos.x - d.start.x, d.pos.y - d.start.y);
            let at = within(
                (x0 + moved.0.round() as i32, y0 + moved.1.round() as i32),
                bounds,
            );
            if place.get_untracked() != Some(at) {
                place.set(Some(at));
                me.set_margin(at.1, 0, 0, at.0);
            }
        })
        .child(div().size(STRIP - 4.0, STRIP - 4.0))
        .child(
            row().grow().h_full().center().child(
                icon(GRIP_HORIZONTAL)
                    .size(16.0, 16.0)
                    .tint(move || look().menu_dim),
            ),
        )
        .child(close)
}

/// One key. It is sent going down as it is pressed and up as it is let
/// go of (or the pointer leaves it), so that the window's own repeat
/// repeats one held; a click too quick for the press to be seen is sent
/// both ways as it is made.
fn key(cap: Cap, board: Board) -> El<kind::Div> {
    let i = Interaction::new();
    let down = Rc::new(Cell::new(false));
    {
        let down = down.clone();
        effect(move || {
            let pressed = i.pressed();
            if pressed != down.get() {
                down.set(pressed);
                untrack(|| {
                    if pressed {
                        board.press(&cap);
                    } else {
                        board.release(&cap);
                    }
                });
            }
        });
    }
    // Put away while held, it is let go of all the same, or the window
    // would go on repeating it.
    {
        let down = down.clone();
        on_cleanup(move || {
            if down.get() {
                untrack(|| board.release(&cap));
            }
        });
    }
    let held = move || match cap.does {
        Does::Hold(m) => board.latch(m) != Latch::Up,
        Does::Caps => board.caps(),
        Does::Send => false,
    };
    let width = cap.width * UNIT + (cap.width - 1.0) * GAP;
    row()
        .w(width)
        .h(UNIT)
        .center()
        .radius(8.0)
        .focus(Focus::Never)
        .interaction(i)
        .background(move || if held() { look().accent } else { look().button })
        .color(move || {
            if held() {
                look().selected_text
            } else {
                look().menu_text
            }
        })
        .hover(move |l| {
            if held() {
                l
            } else {
                l.background(look().button_hover)
            }
        })
        .active(move |l| l.background(look().accent).color(look().selected_text))
        .on_click(move |_| {
            if !down.get() {
                board.press(&cap);
                board.release(&cap);
            }
        })
        .child(face(cap, board))
}

fn face(cap: Cap, board: Board) -> El {
    let shifted = move || board.shifted(cap.face);
    match cap.face {
        Face::Char(plain, upper) => text(move || if shifted() { upper } else { plain }.to_owned())
            .font_size(17.0)
            .any(),
        Face::Letter(l) => text(move || {
            if shifted() {
                l.to_uppercase()
            } else {
                l.to_owned()
            }
        })
        .font_size(17.0)
        .any(),
        Face::Word(w) => text(w).font_size(13.0).any(),
        Face::Icon(_) if matches!(cap.does, Does::Hold(Modifier::Shift)) => dynamic(move || {
            icon(shift_icon(board.latch(Modifier::Shift)))
                .size(18.0, 18.0)
                .symbolic()
        })
        .any(),
        Face::Icon(g) => icon(g).size(18.0, 18.0).symbolic().any(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_stays_on_its_screen() {
        let screen = (1920, 1080);
        assert_eq!(within((-50, -10), screen), (0, 0));
        let far = within((5000, 5000), screen);
        assert_eq!(far, (1920 - WIDTH as i32, 1080 - HEIGHT as i32));
        // A screen smaller than it holds it in its corner.
        assert_eq!(within((30, 30), (400, 200)), (0, 0));
    }
}
