//! The clipboard's: whether oriel-desk keeps what was copied lately for
//! Super+V to bring out (`clipboard-history` in `oriel.desk`, on while
//! unset). Turned off, the desk forgets what it kept at once.

use oriel_ui::*;
use oriel_ui_widgets::*;

use crate::kit::{self, card, line, section};
use crate::lang::tr;
use crate::service::{DESK, Services};

use super::config_away;

pub fn page(s: Services) -> El {
    let off = move || s.config.with(Option::is_none);
    let on = move || s.get(DESK, "clipboard-history").and_then(|v| v.as_bool()) != Some(false);
    kit::page()
        .child(config_away(s))
        .child(
            section("").child(
                card().child(
                    line(tr!("Clipboard history"))
                        .desc(tr!("Super+V shows what was copied lately, to paste again; it is kept only until you log out, and never what a password manager marks as a password"))
                        .disabled(off)
                        .trailing(
                            switch(on).on_change(move |v| s.set(DESK, "clipboard-history", v.into())),
                        ),
                ),
            ),
        )
        .any()
}
