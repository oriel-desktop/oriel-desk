//! How many workspaces the primary display has (`workspaces` in
//! `oriel.desk`, four while unset), which oriel-desk sets on the
//! compositor as it starts and whenever it changes.

use oriel_ui::*;

use crate::kit::{self, card, line, section, select_of};
use crate::lang::tr;
use crate::service::{DESK, Services};

use super::config_away;

/// How many workspaces there are while nothing is set.
const DEFAULT: u64 = 4;
/// One at least; nine at most, for Super+1 to Super+9.
const MIN: u64 = 1;
const MAX: u64 = 9;

pub fn page(s: Services) -> El {
    let off = move || s.config.with(Option::is_none);
    let now = move || {
        s.get(DESK, "workspaces")
            .and_then(|v| v.as_u64())
            .unwrap_or(DEFAULT)
            .clamp(MIN, MAX)
    };
    kit::page()
        .child(config_away(s))
        .child(
            section("").child(
                card().child(
                    line(tr!("Number of workspaces"))
                        .desc(tr!("Only the primary display switches workspaces; windows on removed ones move to the workspace before them"))
                        .disabled(off)
                        .trailing(select_of(
                            || (MIN..=MAX).map(|n| (n, n.to_string())).collect(),
                            now,
                            move |n: u64| s.set(DESK, "workspaces", n.into()),
                        )),
                ),
            ),
        )
        .any()
}
