//! What a key just did, shown for a moment over the bar of every screen:
//! how loud it is now, or how bright, as an icon and a bar, or a few words
//! (the microphone turned off). Each screen has a layer surface of its own
//! on the overlay layer while it shows, small and rounded, with what is
//! behind it blurred; another key while it shows changes it and keeps it
//! longer.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use oriel_ui::*;
use oriel_ui_effect::Effect;
use oriel_ui_layer::{KeyboardMode, Layer, LayerSurface};
use oriel_ui_lucide::{Icon, icon};

use crate::look::look;

const WIDTH: f32 = 280.0;
const HEIGHT: f32 = 52.0;
const RADIUS: f32 = HEIGHT / 2.0;
/// How far over the bar.
const ABOVE: i32 = 28;
/// How long it shows after the last key.
const LASTS: Duration = Duration::from_millis(1500);

/// What it shows: an icon, then how far along (0 to 1) or words.
#[derive(Clone, PartialEq)]
struct Shown {
    glyph: Icon,
    level: Option<f32>,
    words: Option<&'static str>,
}

thread_local! {
    static SHOWN: OnceCell<Signal<Option<Shown>>> = const { OnceCell::new() };
    /// Which showing it is, so that only the last one's time hides it.
    static TIMES: Cell<u64> = const { Cell::new(0) };
}

fn shown() -> Signal<Option<Shown>> {
    SHOWN.with(|s| *s.get().expect("osd::start was called"))
}

/// Opens it on every screen while there is something to show.
pub fn start() {
    let shown = signal(None::<Shown>);
    SHOWN.with(|s| {
        let _ = s.set(shown);
    });
    let open: Rc<RefCell<HashMap<String, WindowRef>>> = Rc::default();
    effect(move || {
        let on = shown.with(Option::is_some);
        let screens = outputs();
        let mut open = open.borrow_mut();
        open.retain(|name, r| {
            let stays = on && screens.iter().any(|s| &s.name == name) && r.is_open();
            if !stays {
                r.close();
            }
            stays
        });
        if !on {
            return;
        }
        for screen in &screens {
            if open.contains_key(&screen.name) {
                continue;
            }
            let window = LayerSurface::new(Layer::Overlay, "oriel-desk-osd")
                .output(screen.name.clone())
                .anchor(false, false, true, false)
                .margin(0, 0, ABOVE, 0)
                .size(WIDTH, HEIGHT)
                .keyboard(KeyboardMode::None)
                .window();
            open.insert(screen.name.clone(), open_window(window, face));
        }
    });
}

/// Shows an icon with a level or words, for a moment.
pub fn show(glyph: Icon, level: Option<f32>, words: Option<&'static str>) {
    let shown = shown();
    shown.set(Some(Shown {
        glyph,
        level,
        words,
    }));
    let time = TIMES.with(|t| {
        t.set(t.get() + 1);
        t.get()
    });
    spawn_local(async move {
        sleep(LASTS).await;
        if TIMES.with(Cell::get) == time {
            shown.set(None);
        }
    })
    .detach();
}

fn face() -> El<kind::Div> {
    oriel_ui_blur::behind(true, RADIUS);
    // It grows a little as it fades in, and fades away.
    oriel_ui_effect::comes(Effect::Zoom, Effect::Fade);
    let shown = shown();
    let glyph = memo(move || shown.with(|s| s.as_ref().map(|s| s.glyph)));
    let level = move || shown.with(|s| s.as_ref().and_then(|s| s.level));
    let words = move || shown.with(|s| s.as_ref().and_then(|s| s.words));
    row()
        .w_full()
        .h_full()
        .padding(Edges::x(18.0))
        .gap(14.0)
        .items_center()
        .radius(RADIUS)
        .background(move || look().card)
        .border(1.0, move || look().rim)
        .color(move || look().card_text)
        .child(dynamic(move || {
            glyph.get().map(|g| icon(g).size(20.0, 20.0).symbolic())
        }))
        .child(oriel_ui::show(
            move || level().is_some(),
            move || {
                div()
                    .h(6.0)
                    .grow()
                    .radius(3.0)
                    .background(move || look().hover)
                    .child(
                        div()
                            .h(6.0)
                            .radius(3.0)
                            .w(part(move || level().unwrap_or(0.0).clamp(0.0, 1.0)))
                            .background(move || look().card_text),
                    )
            },
        ))
        .child(oriel_ui::show(
            move || level().is_some(),
            move || {
                text(move || format!("{}", (level().unwrap_or(0.0) * 100.0).round()))
                    .font_size(13.0)
                    .w(28.0)
                    .align(TextAlign::End)
                    .color(move || look().card_dim)
            },
        ))
        .child(oriel_ui::show(
            move || words().is_some(),
            move || {
                text(move || words().unwrap_or_default().to_owned())
                    .font_size(14.0)
                    .grow()
                    .nowrap()
            },
        ))
}
