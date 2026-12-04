//! The pages of the window, one module each, and what they share: the
//! window's own look, which is the desk's, and what went wrong last.

mod about;
mod appearance;
mod autostart;
mod bluetooth;
mod clipboard;
mod defaults;
mod displays;
mod dock;
mod idle;
mod input_method;
mod keyboard;
mod language;
mod nearby;
mod network;
mod notifications;
mod osk;
mod permissions;
mod pointers;
mod power;
mod sound;
mod users;
mod workspaces;

use oriel_ui::*;

use crate::Page;
use crate::kit::{self, by};
use crate::lang::{Msg, msg, tr};
use crate::service::{DESK, Services};

/// Has the window look as the desk does: its mode, accent and font, as the
/// desk itself takes them; with rounder corners than a panel's.
pub fn follow_look(s: Services) {
    effect(move || {
        let mode = s.word(DESK, "mode");
        let accent = s.word(DESK, "accent");
        let font = s.word(DESK, "font").filter(|f| !f.is_empty());
        let mut t = Theme::from_desk(mode.as_deref(), accent.as_deref());
        t.font = font.map(Into::into);
        t.radius_small = 6.0;
        t.radius = 8.0;
        t.radius_large = 12.0;
        theme().set(t);
    });
}

/// What went wrong with the last change, while it is so.
pub fn failed(s: Services) -> Show {
    show(
        move || s.error.with(Option::is_some),
        move || {
            text(move || {
                let why = s.error.get().unwrap_or_default();
                format!("{}: {why}", tr!("Could not save"))
            })
            .font_size(13.0)
            .color(by(|l| l.danger))
        },
    )
}

/// A card that says a service is away while it is.
pub fn away(away: impl Fn() -> bool + 'static, title: Msg, desc: Msg) -> Show {
    show(away, move || kit::notice(title.text(), desc.text()))
}

pub fn config_away(s: Services) -> Show {
    away(
        move || s.config.with(Option::is_none),
        msg!("oriel-config is not running"),
        msg!("The desk's settings can be neither read nor changed without it"),
    )
}

/// The page of a place.
pub fn page(s: Services, page: Page, tab: usize) -> El {
    match page {
        Page::Network => network::page(),
        Page::Bluetooth => bluetooth::page(s),
        Page::Nearby => nearby::page(s),
        Page::Displays => displays::page(s, tab),
        Page::Sound => sound::page(s),
        Page::Keyboard if tab == 0 => keyboard::page(s),
        Page::Keyboard if tab == 1 => input_method::page(s),
        Page::Keyboard if tab == 2 => osk::page(s),
        Page::Keyboard => clipboard::page(s),
        Page::Pointers => pointers::page(s, tab == 0),
        Page::Power if tab == 0 => power::page(),
        Page::Power => idle::page(s),
        Page::Appearance => match tab {
            0 => appearance::style(s),
            1 => appearance::wallpaper(s, "desktop"),
            _ => appearance::wallpaper(s, "lock"),
        },
        Page::Dock => dock::page(s),
        Page::Workspaces => workspaces::page(s),
        Page::Notifications => notifications::page(s),
        Page::Users => users::page(),
        Page::Language => language::page(),
        Page::Permissions => permissions::page(s),
        Page::Defaults => defaults::page(),
        Page::Autostart => autostart::page(),
        Page::About => about::page(),
    }
}
