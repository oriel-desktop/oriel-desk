//! Where on the screen a picture or a colour is taken for a program: the
//! `screenshot` question (`choose`: `area`, `window` or `any`) and
//! `pick-color`. Every screen is covered by a layer surface on the
//! overlay layer showing it still, as it was drawn before the question
//! showed ([`crate::shots`]), so that what is chosen is what was there
//! when the program asked (the daemon takes the picture from its own
//! drawing, made then too).
//!
//! An area is dragged out, the rest darkened; Enter takes the whole
//! screen that has the keyboard. A window is the one shown frontmost
//! under the pointer, lit while the pointer is over it, and taken with a
//! click. Where either may be chosen, a drag is an area and a click a
//! window, or the screen when no window is there. A colour is picked with
//! a click, the screen shown as it is, with the pixels round the pointer
//! made large beside it and the colour of the one it is on. Escape, or
//! the right button, is no. What is chosen is said in desktop
//! coordinates, in logical pixels, as the daemon reads them.

use std::cell::OnceCell;
use std::rc::Rc;

use oriel_ipc::client::Client;
use oriel_ui::*;
use serde_json::{Value, json};

use crate::lang::tr;
use crate::look::look;
use crate::shots::{Picture, Screen};
use crate::view::{self, Answer};

/// The smallest area, in logical pixels either way, taken as meant.
const LEAST: f32 = 4.0;
/// How dark what is left out is.
const SHADE: Color = Color::rgba(0.0, 0.0, 0.0, 0.45);

/// What is chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Area,
    Window,
    /// An area or a window.
    Any,
    Colour,
}

impl Mode {
    /// What a question has chosen, if it is one of these.
    pub fn of(question: &Value) -> Option<Mode> {
        match (question["kind"].as_str()?, question["choose"].as_str()) {
            ("pick-color", _) => Some(Mode::Colour),
            ("screenshot", Some("area")) => Some(Mode::Area),
            ("screenshot", Some("window")) => Some(Mode::Window),
            ("screenshot", _) => Some(Mode::Any),
            _ => None,
        }
    }

    fn windows(self) -> bool {
        matches!(self, Mode::Window | Mode::Any)
    }

    fn areas(self) -> bool {
        matches!(self, Mode::Area | Mode::Any)
    }
}

/// A rectangle: left, top, width and height.
type Rect = [f32; 4];

fn contains([x, y, w, h]: Rect, p: Vec2) -> bool {
    p.x >= x && p.y >= y && p.x < x + w && p.y < y + h
}

/// What of `rect` is within `within`, if anything.
fn clipped([x, y, w, h]: Rect, [cx, cy, cw, ch]: Rect) -> Option<Rect> {
    let (left, top) = (x.max(cx), y.max(cy));
    let (right, bottom) = ((x + w).min(cx + cw), (y + h).min(cy + ch));
    (right > left && bottom > top).then(|| [left, top, right - left, bottom - top])
}

/// The windows shown, frontmost first: where each is on the desktop. Those
/// minimized or on a workspace not shown are left out (oriel tells how
/// long ago a window had the focus, `recent`, only of those shown, and
/// the one that had it last is in front of the others).
pub fn windows(oriel: &mut Client) -> Result<Vec<Rect>, String> {
    let all = crate::call(oriel, json!({"do": "windows"}))?;
    let mut shown: Vec<(u64, Rect)> = all
        .as_array()
        .into_iter()
        .flatten()
        .filter(|window| window["minimized"] != true)
        .filter_map(|window| {
            let recent = window["recent"].as_u64()?;
            let side = |i: usize| window["rect"][i].as_f64().map(|n| n as f32);
            Some((recent, [side(0)?, side(1)?, side(2)?, side(3)?]))
        })
        .collect();
    shown.sort_by_key(|(recent, _)| *recent);
    Ok(shown.into_iter().map(|(_, rect)| rect).collect())
}

/// What every screen's surface shares: the one answer, and the window
/// under the pointer, wherever it is.
#[derive(Clone, Copy)]
struct Shared {
    answer: Answer,
    under: Signal<Option<usize>>,
}

thread_local! {
    static SHARED: OnceCell<Shared> = const { OnceCell::new() };
}

fn shared(say: fn(Value)) -> Shared {
    SHARED.with(|cell| {
        *cell.get_or_init(|| Shared {
            answer: Answer::new(say),
            under: signal(None),
        })
    })
}

/// The answer for an area of the desktop.
fn area(rect: Rect) -> Option<Value> {
    Some(json!({ "rect": rect }))
}

/// What is told while choosing, by what is chosen.
fn telling(mode: Mode) -> &'static str {
    match mode {
        Mode::Area => tr!("Drag to choose an area · Enter for the whole screen · Esc to cancel"),
        Mode::Window => tr!("Click a window · Esc to cancel"),
        Mode::Any => tr!(
            "Click a window or drag to choose an area · Enter for the whole screen · Esc to cancel"
        ),
        Mode::Colour => tr!("Click to pick a colour · Esc to cancel"),
    }
}

pub fn view(
    screen: Rc<Screen>,
    mode: Mode,
    windows: Rc<Vec<Rect>>,
    question: Value,
    say: fn(Value),
) -> El<kind::Div> {
    let Shared { answer, under } = shared(say);
    let who = view::who(&question);
    let [ox, oy, sw, sh] = screen.rect;
    let origin = Vec2::new(ox, oy);
    let whole = screen.rect;
    // Where a drag began and where it is now, on this screen.
    let drag = signal(None::<(Vec2, Vec2)>);
    // Where the pointer is on this screen, while it is.
    let pointer = signal(None::<Vec2>);

    let dragged = memo(move || {
        drag.get().map(|(a, b)| {
            let (x, y) = (a.x.min(b.x), a.y.min(b.y));
            [x, y, (a.x - b.x).abs(), (a.y - b.y).abs()]
        })
    });
    // What is not darkened, on this screen: what is dragged out, else the
    // window under the pointer, as much of it as is here.
    let lit = {
        let windows = windows.clone();
        memo(move || {
            dragged.get().or_else(|| {
                let window = windows.get(under.get()?)?;
                let [x, y, w, h] = clipped(*window, whole)?;
                Some([x - ox, y - oy, w, h])
            })
        })
    };
    let window_at = {
        let windows = windows.clone();
        move |p: Vec2| windows.iter().position(|&rect| contains(rect, p))
    };

    let click = {
        let windows = windows.clone();
        let window_at = window_at.clone();
        move |c: &Click| {
            let p = c.local + origin;
            let chosen = match mode {
                Mode::Colour => Some(json!({ "point": [p.x, p.y] })),
                Mode::Window => window_at(p).and_then(|i| area(windows[i])),
                Mode::Any => area(window_at(p).map_or(whole, |i| windows[i])),
                Mode::Area => None,
            };
            if let Some(chosen) = chosen {
                answer.yes(Some(chosen));
            }
        }
    };
    let key = {
        let windows = windows.clone();
        move |k: &Key| {
            if k.is(Keysym::Escape) {
                answer.no();
            } else if k.is(Keysym::Return) || k.is(Keysym::KP_Enter) {
                let chosen = match mode {
                    Mode::Area | Mode::Any => area(whole),
                    Mode::Window => under.get_untracked().and_then(|i| area(windows[i])),
                    Mode::Colour => pointer
                        .get_untracked()
                        .map(|p| json!({ "point": [p.x + ox, p.y + oy] })),
                };
                if let Some(chosen) = chosen {
                    answer.yes(Some(chosen));
                }
            } else {
                return false;
            }
            true
        }
    };

    let picture = &screen.picture;
    let still = Image::rgba(picture.width, picture.height, picture.rgba.clone());
    let mut root = div()
        .w_full()
        .h_full()
        .background(Color::BLACK)
        .focusable()
        // It is the whole screen: no ring round it.
        .focused(|l| l)
        .autofocus()
        .on_key(key)
        .on_pointer_move(move |p| {
            pointer.set(Some(p.local));
            if mode.windows() {
                let at = window_at(p.local + origin);
                if under.get_untracked() != at {
                    under.set(at);
                }
            }
        })
        .on_hover(move |inside| {
            if !inside {
                pointer.set(None);
            }
        })
        .on_click(click)
        // The right button gives up, as Escape does.
        .on_right_click(move |_| answer.no())
        .child(image(still).absolute().left(0.0).top(0.0).w_full().h_full());
    if mode.areas() {
        root = root.on_drag(move |d| match d.phase {
            Phase::Start if answer.armed.get_untracked() => drag.set(Some((d.start, d.pos))),
            Phase::Update => drag.update(|g| {
                if let Some((_, now)) = g {
                    *now = d.pos;
                }
            }),
            Phase::End => match dragged.get_untracked() {
                Some([x, y, w, h]) if w >= LEAST && h >= LEAST => {
                    answer.yes(area([x + ox, y + oy, w, h]));
                }
                _ => drag.set(None),
            },
            _ => drag.set(None),
        });
    }
    if mode != Mode::Colour {
        root = shaded(root, lit);
    }
    let words = move || match mode {
        Mode::Colour => tr!("%1 wants to pick a colour", &who.get()),
        _ => tr!("%1 wants a picture of the screen", &who.get()),
    };
    root = root.child(show(
        move || drag.with(Option::is_none),
        move || telling_box(words.clone(), telling(mode)),
    ));
    if mode == Mode::Colour {
        let screen = screen.clone();
        root = root.child(dynamic(move || {
            let shown = pointer.get().and_then(|p| {
                let (px, py) = (
                    (p.x * picture_scale(&screen, 0)) as i64,
                    (p.y * picture_scale(&screen, 1)) as i64,
                );
                let around = around(&screen.picture, px, py)?;
                Some(magnifier(p, &around, [sw, sh]).any())
            });
            shown.into_iter().collect::<Vec<_>>()
        }));
    }
    root
}

/// How many of the picture's pixels a logical pixel is, across (0) or
/// down (1).
fn picture_scale(screen: &Screen, side: usize) -> f32 {
    let pixels = [screen.picture.width, screen.picture.height][side] as f32;
    pixels / screen.rect[2 + side]
}

/// Darkens all of `root` but `lit`, in four bands round it.
fn shaded(root: El<kind::Div>, lit: Memo<Option<Rect>>) -> El<kind::Div> {
    let at = move || lit.get().unwrap_or([0.0; 4]);
    let shade = || div().absolute().pass_through().background(SHADE);
    root.child(shade().left(0.0).right(0.0).top(0.0).h(move || at()[1]))
        .child(
            shade()
                .left(0.0)
                .right(0.0)
                .bottom(0.0)
                .top(move || at()[1] + at()[3]),
        )
        .child(
            shade()
                .left(0.0)
                .top(move || at()[1])
                .w(move || at()[0])
                .h(move || at()[3]),
        )
        .child(
            shade()
                .right(0.0)
                .top(move || at()[1])
                .left(move || at()[0] + at()[2])
                .h(move || at()[3]),
        )
        .child(show(
            move || lit.with(Option::is_some),
            move || {
                div()
                    .absolute()
                    .pass_through()
                    .left(move || at()[0] - 1.0)
                    .top(move || at()[1] - 1.0)
                    .w(move || at()[2] + 2.0)
                    .h(move || at()[3] + 2.0)
                    .border(1.0, Color::WHITE)
            },
        ))
}

/// Who asks and what to do, at the top of the screen.
fn telling_box(words: impl Fn() -> String + 'static, how: &'static str) -> El<kind::Div> {
    row()
        .absolute()
        .left(0.0)
        .right(0.0)
        .top(32.0)
        .justify_center()
        .pass_through()
        .child(
            col()
                .items_center()
                .gap(2.0)
                .padding(Edges::new(8.0, 16.0, 8.0, 16.0))
                .radius(16.0)
                .background(move || look().card)
                .child(
                    text(words)
                        .font_size(14.0)
                        .font_weight(600)
                        .color(move || look().card_text),
                )
                .child(text(how).font_size(13.0).color(move || look().card_dim)),
        )
}

/// How many pixels the magnifier shows either way, the one picked in
/// the middle, and how big each is shown.
const AROUND: i64 = 11;
const CELL: f32 = 8.0;

/// The pixels round the one at `x`, `y` of a picture, row by row, those
/// off the picture `None`; nothing if that one is off it.
fn around(picture: &Picture, x: i64, y: i64) -> Option<Vec<Option<[u8; 3]>>> {
    let pixel = |x: i64, y: i64| {
        let (x, y) = (u32::try_from(x).ok()?, u32::try_from(y).ok()?);
        picture.at(x, y)
    };
    pixel(x, y)?;
    let half = AROUND / 2;
    let rows = (y - half..=y + half).flat_map(|y| (x - half..=x + half).map(move |x| (x, y)));
    Some(rows.map(|(x, y)| pixel(x, y)).collect())
}

fn colour([r, g, b]: [u8; 3]) -> Color {
    Color::hex((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b))
}

/// The pixels round the pointer made large, the one it is on framed in
/// the middle, and that one's colour in hex under them; beside the
/// pointer, kept on the screen.
fn magnifier(p: Vec2, around: &[Option<[u8; 3]>], [sw, sh]: [f32; 2]) -> El<kind::Div> {
    let side = CELL * AROUND as f32;
    let size = (side + 16.0, side + 40.0);
    let x = if p.x + 16.0 + size.0 > sw {
        p.x - 16.0 - size.0
    } else {
        p.x + 16.0
    };
    let y = if p.y + 16.0 + size.1 > sh {
        p.y - 16.0 - size.1
    } else {
        p.y + 16.0
    };
    let picked = around[around.len() / 2].unwrap_or_default();
    let [r, g, b] = picked;
    let mut grid = div().w(side).h(side).clip();
    for (i, pixel) in around.iter().enumerate() {
        let (cx, cy) = ((i as i64 % AROUND) as f32, (i as i64 / AROUND) as f32);
        grid = grid.child(
            div()
                .absolute()
                .left(cx * CELL)
                .top(cy * CELL)
                .w(CELL)
                .h(CELL)
                .background(pixel.map_or(Color::TRANSPARENT, colour)),
        );
    }
    let middle = (AROUND / 2) as f32 * CELL;
    grid = grid.child(
        div()
            .absolute()
            .left(middle - 1.0)
            .top(middle - 1.0)
            .w(CELL + 2.0)
            .h(CELL + 2.0)
            .border(1.0, Color::WHITE)
            .shadow(Shadow::new(0.0, 0.0, 2.0, Color::BLACK.alpha(0.8))),
    );
    col()
        .absolute()
        .pass_through()
        .left(x)
        .top(y)
        .w(size.0)
        .gap(6.0)
        .padding(Edges::all(8.0))
        .items_center()
        .radius(8.0)
        .background(move || look().menu)
        .border(1.0, move || look().menu_rim)
        .child(grid)
        .child(
            row()
                .gap(6.0)
                .items_center()
                .child(
                    div()
                        .w(14.0)
                        .h(14.0)
                        .radius(3.0)
                        .background(colour(picked))
                        .border(1.0, move || look().menu_rim),
                )
                .child(
                    text(format!("#{r:02X}{g:02X}{b:02X}"))
                        .font_size(13.0)
                        .color(move || look().menu_text),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_chosen_is_read_from_the_question() {
        let of = |q: Value| Mode::of(&q);
        assert_eq!(of(json!({"kind": "pick-color"})), Some(Mode::Colour));
        assert_eq!(
            of(json!({"kind": "screenshot", "choose": "area"})),
            Some(Mode::Area)
        );
        assert_eq!(
            of(json!({"kind": "screenshot", "choose": "window"})),
            Some(Mode::Window)
        );
        assert_eq!(
            of(json!({"kind": "screenshot", "choose": "any"})),
            Some(Mode::Any)
        );
        assert_eq!(of(json!({"kind": "wallpaper"})), None);
    }

    #[test]
    fn the_pixels_round_one_are_read_row_by_row_and_none_off_the_picture() {
        let rgba: Vec<u8> = (0..4u8).flat_map(|i| [i, 0, 0, 255]).collect();
        let picture = Picture {
            width: 2,
            height: 2,
            rgba: rgba.into(),
        };
        let round = around(&picture, 0, 0).unwrap();
        assert_eq!(round.len() as i64, AROUND * AROUND);
        // The middle is the one picked, its right and lower ones beside it.
        let middle = round.len() / 2;
        assert_eq!(round[middle], Some([0, 0, 0]));
        assert_eq!(round[middle + 1], Some([1, 0, 0]));
        assert_eq!(round[middle + AROUND as usize], Some([2, 0, 0]));
        assert_eq!(round[middle - 1], None);
        assert!(around(&picture, 2, 0).is_none());
    }

    #[test]
    fn a_window_is_lit_as_much_as_is_on_a_screen() {
        let screen = [1280.0, 0.0, 1920.0, 1080.0];
        assert_eq!(
            clipped([1200.0, 100.0, 300.0, 200.0], screen),
            Some([1280.0, 100.0, 220.0, 200.0])
        );
        assert_eq!(clipped([0.0, 0.0, 300.0, 200.0], screen), None);
        assert!(contains([10.0, 10.0, 5.0, 5.0], Vec2::new(10.0, 14.9)));
        assert!(!contains([10.0, 10.0, 5.0, 5.0], Vec2::new(15.0, 12.0)));
    }
}
