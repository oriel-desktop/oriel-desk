//! The on-screen keyboard's: whether its button is on the bar
//! (`virtual-keyboard` in `oriel.desk`, off while unset), which oriel-desk
//! follows, showing the button or taking it away, and putting the
//! keyboard away when it is turned off. The keyboard itself is oriel-osk,
//! which runs either way.

use oriel_ui::*;
use oriel_ui_widgets::*;

use crate::kit::{self, card, line, section};
use crate::lang::tr;
use crate::service::{DESK, Services};

use super::config_away;

pub fn page(s: Services) -> El {
    let off = move || s.config.with(Option::is_none);
    let on = move || s.get(DESK, "virtual-keyboard").and_then(|v| v.as_bool()) == Some(true);
    kit::page()
        .child(config_away(s))
        .child(
            section("").child(
                card().child(
                    line(tr!("On-screen keyboard"))
                        .desc(tr!("A button on the bar shows a keyboard that floats over the windows, to be dragged where it is wanted; its keys go to the window being typed into, past the input method"))
                        .disabled(off)
                        .trailing(
                            switch(on).on_change(move |v| s.set(DESK, "virtual-keyboard", v.into())),
                        ),
                ),
            ),
        )
        .any()
}
