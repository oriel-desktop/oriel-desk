//! What happens when nothing is done for a while: after how long the
//! screen locks, goes dark and the machine sleeps, each one of a few
//! lengths, or never. They are oriel-settings' (`lock-after`,
//! `screen-off-after`, `suspend-on-battery-after`, `suspend-after` in
//! `oriel.desk`, in seconds), which oriel-desk-lock follows; while one is
//! unset, oriel-desk-lock's default. A window that shows a film keeps all of them
//! from happening while it is to be seen.

use oriel_ui::*;

use super::config_away;
use crate::kit::{self, card, line, section, select_of};
use crate::lang::{Msg, count, msg, tr};
use crate::service::{DESK, Services};

/// A length in words: `Never`, `5 minutes`, `1 hour`.
fn words(seconds: u64) -> String {
    match seconds {
        0 => tr!("Never").into(),
        s if s % 3600 == 0 => count!((s / 3600) as usize, "%1 hour", "%1 hours"),
        s if s % 60 == 0 => count!((s / 60) as usize, "%1 minute", "%1 minutes"),
        s => count!(s as usize, "%1 second", "%1 seconds"),
    }
}

/// One of the lengths, as a menu: the usual ones, and what is set if it
/// is none of them; never is the last.
fn wait(
    s: Services,
    title: Msg,
    key: &'static str,
    default: u64,
    usual: &'static [u64],
) -> kit::Line {
    let now = move || s.get(DESK, key).and_then(|v| v.as_u64()).unwrap_or(default);
    let options = move || {
        let mut all = usual.to_vec();
        let set = now();
        if !all.contains(&set) {
            all.push(set);
        }
        all.sort_by_key(|&s| if s == 0 { u64::MAX } else { s });
        all.into_iter().map(|s| (s, words(s))).collect()
    };
    line(title.text())
        .disabled(move || s.config.with(Option::is_none))
        .trailing(select_of(options, now, move |v: u64| {
            s.set(DESK, key, v.into())
        }))
}

pub fn page(s: Services) -> El {
    kit::page()
        .child(config_away(s))
        .child(
            section(tr!("Screen"))
                .child(kit::note(tr!(
                    "After this long without a key, a click or the pointer moving"
                )))
                .child(
                    card()
                        .child(wait(
                            s,
                            msg!("Lock the screen"),
                            "lock-after",
                            300,
                            &[0, 60, 300, 600, 1800],
                        ))
                        .child(wait(
                            s,
                            msg!("Turn the screen off"),
                            "screen-off-after",
                            600,
                            &[0, 60, 300, 600, 1800],
                        )),
                ),
        )
        .child(
            section(tr!("Sleep"))
                .child(kit::note(tr!("The screen is locked before suspending")))
                .child(
                    card()
                        .child(wait(
                            s,
                            msg!("Suspend on battery"),
                            "suspend-on-battery-after",
                            900,
                            &[0, 300, 900, 1800, 3600],
                        ))
                        .child(wait(
                            s,
                            msg!("Suspend when plugged in"),
                            "suspend-after",
                            0,
                            &[0, 900, 1800, 3600, 7200],
                        )),
                ),
        )
        .any()
}
