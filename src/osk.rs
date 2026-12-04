//! The on-screen keyboard's button on the bar, while `virtual-keyboard`
//! in `oriel.desk` is on (the Keyboard page of the settings): a keyboard
//! icon, filled with the accent while the keyboard shows, that shows it
//! on the primary screen or puts it away. The keyboard is oriel-osk's, a
//! service of its own followed over its socket (`osk.sock`) as the
//! others are (`crate::link`), so that it can say when it was put away
//! by its own button. Turned off in the settings, it is put away too.

use std::cell::OnceCell;
use std::path::PathBuf;

use oriel_ui::*;
use oriel_ui_lucide::{KEYBOARD, icon};
use serde_json::{Value, json};

use crate::config::{self, DESK};
use crate::lang::tr;
use crate::link::{Link, Said};
use crate::parts::{bar_button, label};

thread_local! {
    /// Whether it shows, as oriel-osk last said (`None` while it is not
    /// there), and the link.
    static OSK: OnceCell<(Signal<Option<bool>>, Link)> = const { OnceCell::new() };
}

/// Starts following it. Called once, after `config::start`.
pub fn start() {
    let shown = signal(None::<bool>);
    let path = || {
        std::env::var_os("ORIEL_OSK_SOCKET")
            .map(PathBuf::from)
            .or_else(|| crate::link::runtime("osk.sock"))
    };
    let link = Link::open(
        "oriel-osk",
        path,
        vec![json!({"do": "subscribe"})],
        move |said| match said {
            Said::Up => {}
            Said::Down => shown.set(None),
            Said::Event(e) if e["event"] == "state" => shown.set(e["shown"].as_bool()),
            Said::Event(_) => {}
        },
    );
    // Turned off while it shows, it goes.
    let told = link.clone();
    effect(move || {
        if !on() && shown.get() == Some(true) {
            told.tell(json!({"do": "hide"}));
        }
    });
    OSK.with(|o| {
        let _ = o.set((shown, link));
    });
}

/// Whether the button is wanted, followed: off while unset.
fn on() -> bool {
    config::get(DESK, "virtual-keyboard").and_then(|v| v.as_bool()) == Some(true)
}

fn known() -> (Signal<Option<bool>>, Link) {
    OSK.with(|o| o.get().expect("osk::start was called").clone())
}

pub fn view() -> Show {
    show(on, || {
        let (shown, link) = known();
        let active = move || shown.get() == Some(true);
        let hovered = signal(false);
        bar_button(active)
            .on_hover(move |over| hovered.set(over))
            .on_click(move |_| {
                let output: Value = crate::compositor::primary()
                    .map(|o| o.name.into())
                    .unwrap_or(Value::Null);
                link.tell(json!({"do": "toggle", "output": output}));
            })
            .popup(label(hovered, move || {
                match shown.get() {
                    None => tr!("The on-screen keyboard is not running"),
                    Some(true) => tr!("Hide the on-screen keyboard"),
                    Some(false) => tr!("Show the on-screen keyboard"),
                }
                .to_owned()
            }))
            .child(icon(KEYBOARD).size(16.0, 16.0).symbolic())
    })
}
