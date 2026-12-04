//! The picture behind the windows, on every screen: a layer surface on
//! the background layer, as big as the screen.
//!
//! Which picture it is, and how it is fitted to a screen, are
//! oriel-config's (`wallpaper` and `wallpaper-fit` in `oriel.desk`),
//! which the settings window sets, and xdg-desktop-portal-oriel when the
//! user takes a picture a program offers through the `Wallpaper` portal;
//! no picture, or no settings, is the gradient drawn here. It is fitted
//! by `cover` (the default: the whole screen covered, what is outside cut
//! off), `contain` (all of it shown, on black) or `stretch`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use oriel_ui::*;
use oriel_ui_layer::{KeyboardMode, Layer, LayerSurface};

use crate::config::{self, DESK};

/// How a picture is fitted to a screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fit {
    Cover,
    Contain,
    Stretch,
}

impl Fit {
    fn read() -> Fit {
        match config::word(DESK, "wallpaper-fit").as_deref() {
            Some("contain") => Fit::Contain,
            Some("stretch") => Fit::Stretch,
            _ => Fit::Cover,
        }
    }
}

/// Opens a background on every screen, and again on one that comes back.
pub fn start() {
    let picture = memo(|| config::word(DESK, "wallpaper").map(PathBuf::from));
    let open: Rc<RefCell<HashMap<String, WindowRef>>> = Rc::default();
    effect(move || {
        for o in outputs() {
            if open.borrow().get(&o.name).is_some_and(|r| r.is_open()) {
                continue;
            }
            let window = LayerSurface::new(Layer::Background, "oriel-wallpaper")
                .output(o.name.clone())
                .anchor(true, true, true, true)
                .size(0.0, 0.0)
                .exclusive_zone(-1)
                // Pressed, it has the keyboard: the files on the desktop
                // are renamed and their keys heard there.
                .keyboard(KeyboardMode::OnDemand)
                .window();
            let name = o.name.clone();
            let r = open_window(window, move || view(picture, name));
            open.borrow_mut().insert(o.name, r);
        }
    });
}

fn view(picture: Memo<Option<PathBuf>>, screen: String) -> El<kind::Div> {
    let primary = memo(move || crate::compositor::primary().is_some_and(|o| o.name == screen));
    div()
        .size(part(1.0), part(1.0))
        .background(Color::BLACK)
        .pass_through()
        .child(choose(
            move || (picture.get(), Fit::read()),
            |shown| match shown {
                (Some(path), fit) => {
                    let img = image(Image::file(path)).size(part(1.0), part(1.0));
                    match fit {
                        Fit::Cover => img.cover(),
                        Fit::Contain => img.contain(),
                        Fit::Stretch => img,
                    }
                    .any()
                }
                (None, _) => {
                    let (top, bottom) = oriel_ui::palette::WALLPAPER_GRADIENT;
                    div()
                        .size(part(1.0), part(1.0))
                        .gradient(Gradient::linear(
                            Angle::deg(160.0),
                            [(0.0, Color::from_rgb(top)), (1.0, Color::from_rgb(bottom))],
                        ))
                        .any()
                }
            },
        ))
        .child(show(
            move || primary.get(),
            || crate::files::view(crate::dock::HEIGHT),
        ))
}
