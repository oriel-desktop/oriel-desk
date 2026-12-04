//! Choosing an area of a screen to keep: the screen as it was drawn when
//! the choosing began, shown still over everything on it (a layer surface
//! on the overlay layer, over the bar too, taking the keyboard), darkened
//! but for the rectangle the user drags out with the mouse or a finger.
//! Letting go keeps that area; Enter keeps the whole screen, and Escape
//! (or a drag too small to be meant) keeps nothing.

use std::cell::Cell;
use std::sync::Arc;

use oriel_ui::*;
use oriel_ui_layer::{KeyboardMode, Layer, LayerSurface};

use super::{Shot, done, keep};
use crate::lang::tr;
use crate::look::look;

/// The smallest area, in logical pixels either way, taken as meant.
const LEAST: f32 = 4.0;
/// How dark what is left out is.
const SHADE: Color = Color::rgba(0.0, 0.0, 0.0, 0.45);

thread_local! {
    /// The surface while the user chooses, so that only one is open.
    static OPEN: Cell<Option<WindowRef>> = const { Cell::new(None) };
}

/// Whether the user is choosing now.
pub fn choosing() -> bool {
    OPEN.with(Cell::get).is_some_and(WindowRef::is_open)
}

/// Shows `shot` over its screen for the user to choose from.
pub fn open(shot: Arc<Shot>) {
    if choosing() {
        return;
    }
    let window = LayerSurface::new(Layer::Overlay, "oriel-desk-screenshot")
        .output(shot.output.clone())
        .anchor(true, true, true, true)
        .exclusive_zone(-1)
        .keyboard(KeyboardMode::Exclusive)
        .size(0.0, 0.0)
        .window();
    let opened = open_window(window, move || view(shot));
    OPEN.with(|o| o.set(Some(opened)));
}

/// A rectangle: left, top, width and height, in logical pixels.
type Area = (f32, f32, f32, f32);

fn view(shot: Arc<Shot>) -> El<kind::Div> {
    let me = current_window();
    // Where the drag began and where it is now.
    let drag = signal(None::<(Vec2, Vec2)>);
    let area = memo(move || {
        drag.get().map(|(a, b)| {
            let (x, y) = (a.x.min(b.x), a.y.min(b.y));
            (x, y, (a.x - b.x).abs(), (a.y - b.y).abs())
        })
    });
    // Nothing chosen darkens it all: the band above is then empty and the
    // one below the whole screen.
    let at = move || area.get().unwrap_or((0.0, 0.0, 0.0, 0.0));
    let finish = {
        let shot = shot.clone();
        move |chosen: Option<Area>| {
            if let Some(me) = me {
                me.close();
            }
            let pixels = chosen.map(|a| in_pixels(&shot, a));
            let shot = shot.clone();
            background(move || keep(&shot, pixels), done);
        }
    };
    let picture = Image::rgba(shot.width, shot.height, shot.rgba.clone());
    let shade = || div().absolute().background(SHADE);
    div()
        .w_full()
        .h_full()
        .background(Color::BLACK)
        .focusable()
        .autofocus()
        .on_key({
            let finish = finish.clone();
            move |k| {
                if k.is(Keysym::Escape) {
                    if let Some(me) = me {
                        me.close();
                    }
                } else if k.is(Keysym::Return) || k.is(Keysym::KP_Enter) {
                    finish(None);
                } else {
                    return false;
                }
                true
            }
        })
        .on_drag(move |d| match d.phase {
            Phase::Start => drag.set(Some((d.start, d.pos))),
            Phase::Update => drag.update(|g| {
                if let Some((_, now)) = g {
                    *now = d.pos;
                }
            }),
            Phase::End => match area.get_untracked() {
                Some(a) if a.2 >= LEAST && a.3 >= LEAST => finish(Some(a)),
                _ => drag.set(None),
            },
            Phase::Cancel => drag.set(None),
        })
        .child(
            image(picture)
                .absolute()
                .left(0.0)
                .top(0.0)
                .w_full()
                .h_full(),
        )
        // What is left out, in four bands round the area.
        .child(shade().left(0.0).right(0.0).top(0.0).h(move || at().1))
        .child(
            shade()
                .left(0.0)
                .right(0.0)
                .bottom(0.0)
                .top(move || at().1 + at().3),
        )
        .child(
            shade()
                .left(0.0)
                .top(move || at().1)
                .w(move || at().0)
                .h(move || at().3),
        )
        .child(
            shade()
                .right(0.0)
                .top(move || at().1)
                .left(move || at().0 + at().2)
                .h(move || at().3),
        )
        .child(show(
            move || area.with(Option::is_some),
            move || {
                div()
                    .absolute()
                    .left(move || at().0 - 1.0)
                    .top(move || at().1 - 1.0)
                    .w(move || at().2 + 2.0)
                    .h(move || at().3 + 2.0)
                    .border(1.0, Color::WHITE)
            },
        ))
        .child(show(
            move || area.with(Option::is_none),
            || {
                row()
                    .absolute()
                    .left(0.0)
                    .right(0.0)
                    .top(32.0)
                    .justify_center()
                    .pass_through()
                    .child(
                        text(tr!(
                            "Drag to choose an area · Enter for the whole screen · Esc to cancel"
                        ))
                        .font_size(14.0)
                        .padding(Edges::new(8.0, 16.0, 8.0, 16.0))
                        .radius(16.0)
                        .background(move || look().card)
                        .color(move || look().card_text),
                    )
            },
        ))
}

/// An area in logical pixels as the pixels of the picture, kept within it.
fn in_pixels(shot: &Shot, (x, y, w, h): Area) -> [u32; 4] {
    let (fx, fy) = (
        shot.width as f32 / shot.logical.0.max(1.0),
        shot.height as f32 / shot.logical.1.max(1.0),
    );
    let left = ((x * fx).round() as u32).min(shot.width - 1);
    let top = ((y * fy).round() as u32).min(shot.height - 1);
    let right = (((x + w) * fx).round() as u32).clamp(left + 1, shot.width);
    let bottom = (((y + h) * fy).round() as u32).clamp(top + 1, shot.height);
    [left, top, right - left, bottom - top]
}
