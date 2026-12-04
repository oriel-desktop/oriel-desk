//! The input method's: whether oriel-im is it at all (turned off, another
//! may be), and what of it is changed most often — the theme of its panel,
//! which way the words go and how many a page has — in `oriel.im`, which
//! oriel-im follows as it changes. What oriel-im does when a key is unset
//! is its own default, which this shows too; the rest of its keys are set
//! from the command line. What librime itself reads, the schemas among
//! it, is files in a folder of the user's, which can be opened from here.

use std::path::PathBuf;

use oriel_ui::*;
use oriel_ui_widgets::*;
use serde_json::{Value, json};

use crate::kit::{self, card, line, section, segmented, select_of};
use crate::lang::{Msg, msg, tr};
use crate::service::{IM, Service, Services};
use crate::{apps, system};

use super::config_away;

/// How many words a page has where nothing says otherwise, as librime's
/// own `default.yaml` has it.
const PAGE_SIZE: u64 = 5;

/// The keys of the panel, which Restore defaults unsets; whether there is
/// an input method is not among them, so that none comes on by surprise.
const KEYS: [&str; 3] = ["theme", "layout", "page_size"];

/// Where librime's files of the user's are, as oriel-im has it.
fn rime_dir() -> PathBuf {
    system::data_home().join("oriel-im/rime")
}

/// Shows that folder in the file manager, made first if oriel-im has not
/// run yet.
fn open_rime_dir() {
    let dir = rime_dir();
    match std::fs::create_dir_all(&dir) {
        Ok(()) => apps::open(&dir.to_string_lossy()),
        Err(e) => log::warn!("{}: {e}", dir.display()),
    }
}

pub fn page(s: Services) -> El {
    let away = move || s.config.with(Option::is_none);
    let enabled = move || s.get(IM, "enabled").and_then(|v| v.as_bool()) != Some(false);
    let off = move || away() || !enabled();
    let word = move |key: &str, default: &str| s.word(IM, key).unwrap_or_else(|| default.into());
    let choices = |pairs: &[(&'static str, Msg)]| {
        pairs
            .iter()
            .map(|&(value, title)| (value.to_owned(), title.text().to_owned()))
            .collect::<Vec<_>>()
    };
    let per_page = move || {
        s.get(IM, "page_size")
            .and_then(|v| v.as_u64())
            .unwrap_or(PAGE_SIZE)
    };
    let restore = move || {
        let unset: serde_json::Map<String, Value> =
            KEYS.iter().map(|k| (k.to_string(), Value::Null)).collect();
        s.tell(
            Service::Config,
            json!({"do": "set", "settings": {IM: unset}}),
        );
    };
    kit::page()
        .child(config_away(s))
        .child(
            section("").child(
                card().child(
                    line(tr!("Use oriel's input method"))
                        .desc(tr!("Turn it off to use another, such as fcitx5; one that was started while this was on may have to be started again"))
                        .disabled(away)
                        .trailing(
                            switch(enabled).on_change(move |v| s.set(IM, "enabled", v.into())),
                        ),
                ),
            ),
        )
        .child(
            section(tr!("The panel of candidates")).child(
                card()
                    .child(
                        line(tr!("Theme")).disabled(off).trailing(segmented(
                            choices(&[
                                ("auto", msg!("Follow the desktop")),
                                ("light", msg!("Light")),
                                ("dark", msg!("Dark")),
                            ]),
                            move || word("theme", "auto"),
                            move |v: String| s.set(IM, "theme", v.into()),
                        )),
                    )
                    .child(
                        line(tr!("Direction")).disabled(off).trailing(segmented(
                            choices(&[("horizontal", msg!("Horizontal")), ("vertical", msg!("Vertical"))]),
                            move || word("layout", "horizontal"),
                            move |v: String| s.set(IM, "layout", v.into()),
                        )),
                    )
                    .child(
                        line(tr!("Per page"))
                            .desc(tr!("A schema that sets its own number keeps it. A new number has the input method rebuild its dictionaries, which takes a few seconds."))
                            .disabled(off)
                            .trailing(select_of(
                                || (3..=10u64).map(|n| (n, n.to_string())).collect(),
                                per_page,
                                move |n: u64| s.set(IM, "page_size", n.into()),
                            )),
                    ),
            ),
        )
        .child(
            section("Rime").child(
                card().child(
                    line(tr!("Rime's folder"))
                        .desc(tr!("Schemas, dictionaries and default.custom.yaml. A change here counts once the input method is turned off and on again."))
                        .trailing(button(tr!("Open folder")).on_click(open_rime_dir)),
                ),
            ),
        )
        .child(
            row()
                .items_center()
                .justify_between()
                .gap(16.0)
                .child(kit::note(tr!("The rest of its settings are set with oriel-config set oriel.im; oriel-im's README says which there are.")))
                .child(
                    button(tr!("Restore defaults"))
                        .disabled(off)
                        .on_click(restore),
                ),
        )
        .any()
}
