//! Notifications, which oriel-notify keeps: whether new ones show in the
//! corner, whether one coming is heard, and doing away with those kept.

use oriel_ui::*;
use oriel_ui_widgets::*;
use serde_json::json;

use crate::kit::{self, card, confirm_button, line, section};
use crate::lang::{msg, tr};
use crate::service::{Service, Services};

use super::away;

pub fn page(s: Services) -> El {
    let off = move || s.notify.with(Option::is_none);
    let quiet = move || s.notify.with(|n| n.is_some_and(|n| n.quiet));
    let kept = move || s.notify.with(|n| n.map_or(0, |n| n.count));
    kit::page()
        .child(away(
            off,
            msg!("oriel-notify is not running"),
            msg!("Notifications are neither shown nor kept without it"),
        ))
        .child(
            section("").child(
                card().child(
                    line(tr!("Do not disturb"))
                        .desc(tr!("New notifications do not show in the corner; they are still kept in the notification center"))
                        .disabled(off)
                        .trailing(switch(quiet).on_change(move |on| {
                            s.tell(Service::Notify, json!({"do": "set", "quiet": on}))
                        })),
                ),
            ),
        )
        .child(
            section(tr!("Notification center")).child(
                card().child(
                    line(tr!("Clear all notifications"))
                        .desc(move || {
                            let n = kept();
                            if n > 0 {
                                tr!("%1 in the notification center", n)
                            } else {
                                tr!("The notification center is empty").to_owned()
                            }
                        })
                        .disabled(move || off() || kept() == 0)
                        .trailing(confirm_button(
                            msg!("Clear all"),
                            msg!("They cannot be brought back."),
                            msg!("Clear all"),
                            true,
                            move || s.tell(Service::Notify, json!({"do": "dismiss-all"})),
                        )),
                ),
            ),
        )
        .any()
}
