//! How the desktop looks. Whether it is dark or light, its accent colour, and
//! its font are oriel-config's (`mode`, `accent` and `font` in `oriel.desk`,
//! `crate::config`), followed; light, cool grey-blue and the system's font
//! while they are unset. Every colour in [`Look`] and [`compositor_theme`] is
//! derived from `oriel_ui::theme()` so the shell, widgets and compositor stay
//! strictly in sync.

use oriel_ui::{Color, Shadow, Theme, effect, theme};
use serde_json::{Value, json};

use crate::config::{self, DESK};

/// Sets the theme from the settings, and again whenever they change.
/// Called after `config::start`.
pub fn follow() {
    effect(|| {
        let mode = config::word(DESK, "mode");
        let accent = config::word(DESK, "accent");
        let font = config::word(DESK, "font").filter(|f| !f.is_empty());
        let mut t = Theme::from_desk(mode.as_deref(), accent.as_deref());
        t.font = font.map(Into::into);
        theme().set(t);
    });
}

/// The colours of what is drawn, derived from the active [`Theme`]. Text is
/// given opaque colours: a translucent black, mixed in linear light, comes
/// out much lighter than it reads in sRGB.
#[derive(Clone, Copy)]
pub struct Look {
    /// The dock's glass, and the rim of what floats over it.
    pub glass: Color,
    pub rim: Color,
    /// The thin lines of the bar: between the applications kept in it and
    /// the others, and before the way to the desktop.
    pub divider: Color,
    /// The name over an icon.
    pub label: Color,
    pub label_text: Color,
    /// Under what can be pressed, while the pointer is on it; on the
    /// bar's glass, which needs more to be seen.
    pub hover: Color,
    pub bar_hover: Color,
    /// Menus.
    pub menu: Color,
    pub menu_rim: Color,
    pub menu_text: Color,
    /// A line of a menu that cannot be chosen.
    pub menu_dim: Color,
    pub menu_line: Color,
    pub selected: Color,
    pub selected_text: Color,
    pub shadow: Shadow,
    /// What a key did, shown over the bar on glass of its own; the words
    /// of that and of a notification, and those that say less.
    pub card: Color,
    pub card_text: Color,
    pub card_dim: Color,
    /// A notification's buttons, and under the pointer.
    pub button: Color,
    pub button_hover: Color,
    /// A link in what a notification says.
    pub link: Color,
    /// The rim of one that is urgent, and the dot by the time while there
    /// are notifications.
    pub danger: Color,
    pub accent: Color,
}

impl Look {
    fn of(t: &Theme, clear: f32) -> Self {
        let dark = t.dark;
        Self {
            glass: t
                .surface
                .alpha((if dark { 0.76 } else { 0.78 } * clear).min(0.95)),
            rim: if dark {
                Color::WHITE.alpha(0.16)
            } else {
                Color::WHITE.alpha(0.55)
            },
            divider: t.text.alpha(if dark { 0.22 } else { 0.16 }),
            hover: t.text.alpha(if dark { 0.14 } else { 0.08 }),
            bar_hover: t.text.alpha(if dark { 0.2 } else { 0.16 }),
            label: t
                .surface
                .mix(t.text, if dark { 0.04 } else { 0.03 })
                .alpha(if dark { 0.95 } else { 0.96 }),
            label_text: t.text,
            menu: t.surface.alpha(0.97),
            menu_rim: t.text.alpha(if dark { 0.12 } else { 0.14 }),
            menu_text: t.text,
            menu_dim: t.text_faint,
            menu_line: t.text.alpha(if dark { 0.12 } else { 0.1 }),
            selected: t.accent,
            selected_text: t.accent_text,
            shadow: Shadow::new(
                0.0,
                6.0,
                20.0,
                Color::BLACK.alpha(if dark { 0.45 } else { 0.28 }),
            ),
            card: t
                .card()
                .alpha((if dark { 0.72 } else { 0.78 } * clear).min(0.95)),
            card_text: t.text,
            card_dim: t.text_dim,
            button: t.text.alpha(if dark { 0.12 } else { 0.07 }),
            button_hover: t.text.alpha(if dark { 0.2 } else { 0.13 }),
            link: t.link,
            danger: t.danger,
            accent: t.accent,
        }
    }
}

/// The look, followed: read in a closure, it follows the theme and
/// whether the compositor blurs.
pub fn look() -> Look {
    // Where nothing behind is blurred, glass this clear would show the
    // windows sharp through it.
    let clear: f32 = if oriel_ui_blur::supported() { 1.0 } else { 2.0 };
    theme().with(|t| Look::of(t, clear))
}

/// The colours of what the compositor draws itself — title bars, menus,
/// tooltips, the task switcher — serialised directly from `oriel_ui::theme()`
/// so they always match the desk and widgets. Followed in a closure, it
/// follows mode and accent changes.
pub fn compositor_theme() -> Value {
    theme().with(|t| {
        json!({
            "dark": t.dark,
            "surface": t.surface.to_hex(),
            "text": t.text.to_hex(),
            "textDim": t.text_dim.to_hex(),
            "textFaint": t.text_faint.to_hex(),
            "accent": t.accent.to_hex(),
            "link": t.link.to_hex(),
            "danger": t.danger.to_hex(),
            "frame": t.frame.to_hex(),
            "frameInactive": t.frame_inactive.to_hex(),
        })
    })
}
