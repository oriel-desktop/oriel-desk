//! The clipboard's history, brought out by Super+V: what was copied
//! lately (`history.rs`), the newest first, each as the beginning of its
//! text, the names of its files or its picture, in a box by the cursor of
//! the text field the user is in, or in the middle of the focused screen.
//!
//! Where that cursor is the compositor knows from the window, as far as
//! it says so over text-input-v3 (`caret` in oriel's `windows`), and is
//! asked before the box comes, which takes the keyboard and so the text
//! field from the window. The box goes under the cursor, or over it where
//! there is more room there than under it and not enough for the box at
//! its tallest, kept within what the screen has room for beside the bar,
//! and its list made shorter where even that is not enough.
//!
//! It is a layer surface over the whole screen on the overlay layer,
//! clear but for the box, that takes the keyboard while it shows: a
//! click outside the box, Escape or Super+V again puts it away. The
//! arrows choose a copy and Enter (or a click) puts it on the clipboard
//! and pastes it into the window that had the keyboard, once that has it
//! back, by pressing Shift+Insert there (`send-shortcut` on the
//! compositor's socket), which pastes in terminals and other programs
//! alike, where Ctrl+V would not in a terminal. Most terminals paste
//! what is selected (the primary selection) on Shift+Insert, and most
//! other programs the clipboard, so the copy is made both. It is
//! not typed in as an input method would, which would keep no
//! formatting, and which a terminal would take as typed, running each
//! line. Delete, or its cross, forgets one.

use std::cell::Cell;
use std::time::Duration;

use oriel_ipc::client::Client;
use oriel_ui::*;
use oriel_ui_effect::Effect;
use oriel_ui_layer::{KeyboardMode, Layer, LayerSurface};
use oriel_ui_lucide::{BRUSH_CLEANING, CLIPBOARD, FILE, FILES, X, icon};
use serde_json::{Value, json};

use super::history::{self, Entry, Shows};
use crate::config::{self, DESK};
use crate::lang::tr;
use crate::look::look;

const WIDTH: f32 = 400.0;
/// How tall the list may grow before it scrolls.
const ROOM: f32 = 460.0;
const RADIUS: f32 = 12.0;
/// How tall a picture is shown at most.
const PICTURE: f32 = 96.0;
/// How long the window that had the keyboard is given to have it back
/// before pasting into it.
const SETTLE: Duration = Duration::from_millis(100);
/// The keys that paste the clipboard, in terminals too.
const PASTE: &str = "shift+insert";
/// How long the compositor is given to answer.
const WAIT: Duration = Duration::from_secs(2);
/// How tall the box is besides its list: its padding, rim and heading.
const HEAD: f32 = 60.0;
/// How far from the text cursor the box is, and at least from the
/// screen's edges.
const GAP: f32 = 6.0;
const EDGE: f32 = 8.0;

thread_local! {
    /// The surface while it shows, so that only one is open.
    static OPEN: Cell<Option<WindowRef>> = const { Cell::new(None) };
    /// Whether the compositor is being asked where the cursor is, so that
    /// a second press meanwhile opens no second box.
    static ASKING: Cell<bool> = const { Cell::new(false) };
}

/// A rectangle: left, top, width and height, in logical pixels.
type Rect = [f32; 4];

/// The text cursor of the window being typed in, and the screen it is
/// on, by its name, with the part of it that has room for the box; both
/// rectangles from the screen's corner.
#[derive(Debug, Clone, PartialEq)]
struct Caret {
    output: String,
    caret: Rect,
    usable: Rect,
}

/// Where the box goes over the screen: its left edge; its top edge, or
/// its bottom edge from the screen's top where it is over the cursor; and
/// how tall its list may be.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Placed {
    left: f32,
    top: Option<f32>,
    bottom: Option<f32>,
    room: f32,
}

/// Brings it out by the text cursor, or on the screen that has the focus,
/// or puts it away.
pub fn toggle() {
    if let Some(open) = OPEN.with(Cell::get).filter(|w| w.is_open()) {
        open.close();
        return;
    }
    if ASKING.with(|a| a.replace(true)) {
        return;
    }
    super::start();
    background(find_caret, |caret| {
        ASKING.with(|a| a.set(false));
        open(caret);
    });
}

fn open(caret: Option<Caret>) {
    // With no screen named, the compositor puts it on the one that has
    // the focus.
    let mut window = LayerSurface::new(Layer::Overlay, "oriel-desk-clipboard")
        .anchor(true, true, true, true)
        .exclusive_zone(-1)
        .keyboard(KeyboardMode::Exclusive)
        .size(0.0, 0.0);
    if let Some(c) = &caret {
        window = window.output(c.output.clone());
    }
    let placed = caret.as_ref().map(place);
    let opened = open_window(window.window(), move || view(placed));
    OPEN.with(|o| o.set(Some(opened)));
}

/// Asks the compositor where the text cursor of the window being typed
/// in is: `None` where it has none, or did not say.
fn find_caret() -> Option<Caret> {
    let socket = crate::compositor::socket()?;
    let mut oriel = Client::connect(&socket).ok()?;
    let mut ask = |request: Value| oriel.call(request, WAIT).ok()?.ok();
    let windows = ask(json!({"do": "windows"}))?;
    let outputs = ask(json!({"do": "outputs"}))?;
    caret_in(&windows, &outputs)
}

/// The focused window's text cursor, from what oriel says of its windows
/// and its outputs, and the screen that has it.
fn caret_in(windows: &Value, outputs: &Value) -> Option<Caret> {
    let rect = |v: &Value| -> Option<Rect> {
        let n = |i: usize| v.get(i)?.as_f64().map(|n| n as f32);
        Some([n(0)?, n(1)?, n(2)?, n(3)?])
    };
    let focused = windows.as_array()?.iter().find(|w| w["focused"] == true)?;
    let caret = rect(&focused["caret"])?;
    let output = outputs["outputs"].as_array()?.iter().find(|o| {
        rect(&o["rect"]).is_some_and(|[x, y, w, h]| {
            (x..x + w).contains(&caret[0]) && (y..y + h).contains(&caret[1])
        })
    })?;
    let [ox, oy, ..] = rect(&output["rect"])?;
    let usable = rect(&output["usable"])?;
    Some(Caret {
        output: output["name"].as_str()?.to_owned(),
        caret: [caret[0] - ox, caret[1] - oy, caret[2], caret[3]],
        usable: [usable[0] - ox, usable[1] - oy, usable[2], usable[3]],
    })
}

/// Where the box goes by a text cursor: under it, or over it where there
/// is more room there and not enough under it for the box at its
/// tallest; never past the edges of the room the screen has.
fn place(c: &Caret) -> Placed {
    let [cx, cy, _, ch] = c.caret;
    let [ux, uy, uw, uh] = c.usable;
    let tallest = HEAD + ROOM;
    let under = uy + uh - EDGE - (cy + ch + GAP);
    let over = cy - GAP - (uy + EDGE);
    let left = cx.min(ux + uw - EDGE - WIDTH).max(ux + EDGE);
    if under < tallest && over > under {
        Placed {
            left,
            top: None,
            bottom: Some(cy - GAP),
            room: (over - HEAD).clamp(0.0, ROOM),
        }
    } else {
        Placed {
            left,
            top: Some(cy + ch + GAP),
            bottom: None,
            room: (under - HEAD).clamp(0.0, ROOM),
        }
    }
}

fn view(placed: Option<Placed>) -> El<kind::Div> {
    oriel_ui_effect::comes(Effect::Fade, Effect::Fade);
    let me = current_window();
    let close = move || {
        if let Some(me) = me {
            me.close();
        }
    };
    let all = history::history();
    let chosen = signal(0usize);
    // Whether the choice last moved by the keys, as in the drawer: only
    // then is it scrolled into view.
    let by_key = signal(true);
    // Whether the pointer has moved since the box came: until then one
    // it happens to rest on is not chosen, as the newest is.
    let rest = signal(None::<Vec2>);
    let moved = signal(false);
    let ids = memo(move || all.with(|a| a.iter().map(|e| e.id).collect::<Vec<_>>()));
    // Kept within what there is as copies come and go.
    effect(move || {
        let n = ids.with(Vec::len);
        if chosen.get_untracked() >= n {
            chosen.set(n.saturating_sub(1));
        }
    });
    let pick = move |id: u64| {
        let Some(entry) = all.with_untracked(|a| a.iter().find(|e| e.id == id).cloned()) else {
            return;
        };
        close();
        paste(entry);
    };
    let chosen_id = move || ids.with_untracked(|i| i.get(chosen.get_untracked()).copied());
    let step = move |by: isize| {
        let n = ids.with_untracked(Vec::len) as isize;
        if n > 0 {
            by_key.set(true);
            chosen.set((chosen.get_untracked() as isize + by).clamp(0, n - 1) as usize);
        }
    };

    let heading = row()
        .items_center()
        .padding(Edges::new(0.0, 0.0, 0.0, 4.0))
        .child(
            text(tr!("Clipboard"))
                .font_size(15.0)
                .bold()
                .color(move || look().menu_text)
                .grow(),
        )
        .child(
            small_button(BRUSH_CLEANING)
                .color(move || {
                    if ids.with(Vec::is_empty) {
                        look().menu_dim
                    } else {
                        look().menu_text
                    }
                })
                .tooltip(tr!("Clear All"))
                .on_click(|_| history::forget_all()),
        );
    let list = move || {
        scroll().w_full().max_h(placed.map_or(ROOM, |p| p.room)).child(
            col()
                .gap(6.0)
                .child(for_each(
                    move || ids.get(),
                    |id| *id,
                    move |id| card(id, ids, chosen, by_key, moved, pick),
                ))
                .el(),
        )
    };
    let empty = move || {
        col()
            .w_full()
            .padding(Edges::y(36.0))
            .items_center()
            .gap(10.0)
            .color(move || look().menu_dim)
            .child(icon(CLIPBOARD).size(28.0, 28.0).symbolic())
            .child(
                text(move || {
                    if history::on() {
                        tr!("Nothing copied yet").to_owned()
                    } else {
                        tr!("Clipboard history is turned off").to_owned()
                    }
                })
                .font_size(13.0),
            )
            .child(show(
                move || !history::on(),
                move || {
                    text(tr!("Turn On"))
                        .font_size(13.0)
                        .padding(Edges::new(5.0, 14.0, 5.0, 14.0))
                        .radius(6.0)
                        .background(move || look().button)
                        .hover(|l| l.background(look().button_hover))
                        .color(move || look().menu_text)
                        .on_click(|_| config::set(DESK, "clipboard-history", Value::Null))
                },
            ))
    };
    let panel = col()
        .w(WIDTH)
        .padding(12.0)
        .gap(8.0)
        .radius(RADIUS)
        .background(move || look().menu)
        .border(1.0, move || look().menu_rim)
        .shadow(move || look().shadow)
        // A click in the box is not one outside it; neither is anything
        // to click but its copies and buttons.
        .on_click(|_| {})
        .cursor(Cursor::Default)
        .child(heading)
        .child(show(move || ids.with(Vec::is_empty), empty).otherwise(list));
    let screen = current_window();
    // Over the cursor, it is held by its bottom edge, so that it stays
    // by the cursor as copies are taken away.
    let panel = match placed {
        None => panel,
        Some(p) => {
            let panel = panel.absolute().left(p.left);
            match (p.top, p.bottom) {
                (Some(top), _) => panel.top(top),
                (_, bottom) => {
                    let bottom = bottom.unwrap_or_default();
                    let height = move || screen.map_or(0.0, |w| w.state().size.1);
                    panel.bottom(move || height() - bottom)
                }
            }
        }
    };
    div()
        .w_full()
        .h_full()
        .center()
        .focusable()
        .autofocus()
        .on_click(move |_| close())
        .cursor(Cursor::Default)
        .on_pointer_move(move |p| match rest.get_untracked() {
            None => rest.set(Some(p.pos)),
            Some(at) if at != p.pos => moved.set(true),
            Some(_) => {}
        })
        .on_key(move |k| {
            match k.sym {
                Keysym::Escape => close(),
                Keysym::Up => step(-1),
                Keysym::Down => step(1),
                Keysym::Home => step(isize::MIN / 2),
                Keysym::End => step(isize::MAX / 2),
                Keysym::Return | Keysym::KP_Enter => {
                    if let Some(id) = chosen_id() {
                        pick(id);
                    }
                }
                // Not a click of the clear part round the box.
                Keysym::space => {}
                Keysym::Delete => {
                    if let Some(id) = chosen_id() {
                        history::forget(id);
                    }
                }
                // Super+V again, which the compositor gives the surface
                // that takes the keyboard rather than the shortcut.
                Keysym::v | Keysym::V if k.mods.logo => close(),
                _ => return false,
            }
            true
        })
        .child(panel)
}

/// One copy in the list.
fn card(
    id: u64,
    ids: Memo<Vec<u64>>,
    chosen: Signal<usize>,
    by_key: Signal<bool>,
    moved: Signal<bool>,
    pick: impl Fn(u64) + Copy + 'static,
) -> El<kind::Div> {
    let at = memo(move || ids.with(|i| i.iter().position(|&x| x == id)));
    let is_chosen = memo(move || at.get().is_some_and(|at| at == chosen.get()));
    let hovered = signal(false);
    let me = NodeRef::new();
    effect(move || {
        if is_chosen.get() && by_key.get_untracked() {
            me.scroll_into_view();
        }
    });
    let shows = history::history().with_untracked(|a| {
        a.iter()
            .find(|e| e.id == id)
            .map(|e: &Entry| e.shows.clone())
    });
    let content = match shows {
        Some(Shows::Text(t)) => words(t, false).any(),
        Some(Shows::Files(names)) => {
            let glyph = if names.len() > 1 { FILES } else { FILE };
            row()
                .gap(8.0)
                .items_center()
                .child(
                    icon(glyph)
                        .size(16.0, 16.0)
                        .symbolic()
                        .color(move || look().menu_dim),
                )
                .child(words(names.join(", "), false).grow())
                .any()
        }
        Some(Shows::Picture(bytes)) => image(Image::bytes(bytes.as_slice()))
            .max_h(PICTURE)
            .max_w(WIDTH - 60.0)
            .contain()
            .radius(4.0)
            .any(),
        Some(Shows::Other(mime)) => words(mime, true).any(),
        None => div().any(),
    };
    let cross = small_button(X)
        .absolute()
        .top(4.0)
        .right(4.0)
        .color(move || look().menu_dim)
        .opacity(move || if hovered.get() || is_chosen.get() { 1.0 } else { 0.0 })
        .tooltip(tr!("Remove"))
        .on_click(move |_| history::forget(id));
    div()
        .node_ref(me)
        .w_full()
        .padding(Edges::new(9.0, 34.0, 9.0, 10.0))
        .radius(8.0)
        .background(move || {
            if is_chosen.get() {
                look().hover
            } else {
                look().card
            }
        })
        .active(|l| l.opacity(0.65))
        .on_hover(move |over| hovered.set(over))
        // Chosen as the pointer moves over it, not as the list scrolls
        // under a pointer at rest.
        .on_pointer_move(move |_| {
            if moved.get_untracked()
                && let Some(at) = at.get_untracked()
                && chosen.get_untracked() != at
            {
                by_key.set(false);
                chosen.set(at);
            }
        })
        .on_click(move |_| pick(id))
        .child(content)
        .child(cross)
}

/// What a copy says, three lines at most.
fn words(t: String, dim: bool) -> El<kind::Text> {
    text(t)
        .font_size(13.0)
        .max_lines(3)
        .ellipsis(Ellipsis::End)
        .w_full()
        .color(move || if dim { look().menu_dim } else { look().menu_text })
}

fn small_button(glyph: oriel_ui_lucide::Icon) -> El<kind::Div> {
    div()
        .size(26.0, 26.0)
        .radius(6.0)
        .center()
        .hover(|l| l.background(look().hover))
        .child(icon(glyph).size(15.0, 15.0).symbolic())
}

/// Puts a copy on the clipboard and, once the window that had the
/// keyboard has it back, pastes it there.
fn paste(entry: Entry) {
    super::copy_everywhere(entry.kept);
    spawn_local(async move {
        sleep(SETTLE).await;
        background(|| press(PASTE), |done| {
            if let Err(e) = done {
                log::info!("the clipboard's history: not pasted: {e}");
            }
        });
    })
    .detach();
}

/// Has the compositor press `keys` in the window that has the keyboard.
fn press(keys: &str) -> Result<(), String> {
    let socket = crate::compositor::socket().ok_or("no compositor socket")?;
    let mut oriel = Client::connect(&socket).map_err(|e| format!("{}: {e}", socket.display()))?;
    match oriel.call(json!({"do": "send-shortcut", "keys": keys}), WAIT) {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(refused)) => Err(refused.message),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caret(at: Rect) -> Caret {
        Caret {
            output: "DP-1".into(),
            caret: at,
            usable: [0.0, 0.0, 1600.0, 956.0],
        }
    }

    #[test]
    fn under_the_cursor_where_there_is_room() {
        let p = place(&caret([100.0, 200.0, 2.0, 20.0]));
        assert_eq!(p.top, Some(226.0));
        assert_eq!(p.bottom, None);
        assert_eq!(p.left, 100.0);
        assert_eq!(p.room, ROOM);
    }

    #[test]
    fn over_it_near_the_foot_and_within_the_sides() {
        let p = place(&caret([1500.0, 900.0, 2.0, 20.0]));
        assert_eq!(p.top, None);
        assert_eq!(p.bottom, Some(894.0));
        assert_eq!(p.left, 1600.0 - EDGE - WIDTH);
        assert_eq!(p.room, ROOM);
    }

    #[test]
    fn shorter_where_neither_way_has_room() {
        let mut c = caret([10.0, 300.0, 2.0, 20.0]);
        c.usable = [0.0, 0.0, 1600.0, 700.0];
        let p = place(&c);
        // 700 − 8 − 326 under it, 294 − 8 over it: under has more.
        assert_eq!(p.top, Some(326.0));
        assert_eq!(p.room, 700.0 - EDGE - 326.0 - HEAD);
        assert_eq!(p.left, EDGE + 2.0);
    }

    #[test]
    fn the_caret_and_its_screen_from_what_oriel_says() {
        let windows = json!([
            {"id": 1, "focused": false, "caret": null},
            {"id": 2, "focused": true, "caret": [2010, 300, 1, 18]},
        ]);
        let outputs = json!({"outputs": [
            {"name": "eDP-1", "rect": [0, 0, 1600, 1000], "usable": [0, 0, 1600, 956]},
            {"name": "DP-1", "rect": [1600, 0, 1920, 1080], "usable": [1600, 0, 1920, 1080]},
        ]});
        assert_eq!(
            caret_in(&windows, &outputs),
            Some(Caret {
                output: "DP-1".into(),
                caret: [410.0, 300.0, 1.0, 18.0],
                usable: [0.0, 0.0, 1920.0, 1080.0],
            })
        );
        let none = json!([{"id": 2, "focused": true, "caret": null}]);
        assert_eq!(caret_in(&none, &outputs), None);
    }
}
