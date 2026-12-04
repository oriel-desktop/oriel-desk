//! Quick Share, which oriel-share does: who can see this device, what
//! other devices see it as, where what arrives goes, whether it is taken
//! without asking, and the port, for a firewall to let through.

use oriel_ui::*;
use oriel_ui_widgets::*;
use serde_json::{Value, json};

use crate::kit::{self, card, line, section, select_of};
use crate::lang::{msg, tr};
use crate::service::{Service, Services};

use super::away;

/// A text field that holds what is typed until Enter or Apply sends it,
/// and is what the service says again whenever that changes.
fn typed(
    now: impl Fn() -> String + 'static,
    placeholder: &'static str,
    wrong: impl Fn(&str) -> Option<String> + 'static,
    done: impl Fn(String) + Copy + 'static,
) -> El<kind::Div> {
    let field = signal(String::new());
    effect(move || field.set(now()));
    let apply = move || {
        let t = field.get_untracked();
        done(t.trim().to_owned())
    };
    row()
        .items_center()
        .gap(8.0)
        .child(
            text_field(field)
                .placeholder(placeholder)
                .error(move || wrong(&field.get()))
                .on_change(move |v| field.set(v))
                .on_submit(apply)
                .el()
                .grow(),
        )
        .child(button(tr!("Apply")).on_click(apply))
}

pub fn page(s: Services) -> El {
    let off = move || s.share.with(Option::is_none);
    let status = move |key: &str| {
        s.share
            .with(|v| v.as_ref().map_or(Value::Null, |v| v[key].clone()))
    };
    let set = move |what: Value| {
        let mut request = json!({"do": "set"});
        if let (Some(r), Some(w)) = (request.as_object_mut(), what.as_object()) {
            r.extend(w.clone());
        }
        s.tell(Service::Share, request)
    };
    let auto = move || status("auto-accept") == true;
    kit::page()
        .child(away(
            off,
            msg!("Nearby Share is not running"),
            msg!("Start the oriel-share service to send and receive files"),
        ))
        .child(show(move || !off(), move || {
            kit::page()
                .child(
                    section("").child(
                        card()
                            .child(
                                line(tr!("Who can see this device"))
                                    .desc(move || {
                                        if auto() {
                                            tr!("Anyone on the same network can send you something")
                                        } else {
                                            tr!("Anyone on the same network can offer you something; nothing arrives until you accept it")
                                        }
                                        .to_owned()
                                    })
                                    .trailing(select_of(
                                        || {
                                            vec![
                                                ("hidden".to_owned(), tr!("Hidden").to_owned()),
                                                ("temporary".to_owned(), tr!("Visible for 5 minutes").to_owned()),
                                                ("visible".to_owned(), tr!("Visible").to_owned()),
                                            ]
                                        },
                                        move || status("visibility").as_str().unwrap_or("hidden").to_owned(),
                                        move |v| set(json!({"visibility": v})),
                                    )),
                            )
                            .child(
                                line(tr!("Accept automatically"))
                                    .desc(tr!("What arrives is taken without asking you. Anyone who can see this device can then put files in its folder"))
                                    .trailing(switch(auto).on_change(move |on| set(json!({"auto-accept": on})))),
                            ),
                    ),
                )
                .child(
                    section(tr!("This device")).child(
                        card()
                            .child(line(tr!("Device name")).desc(tr!("What phones nearby see it as")).below(typed(
                                move || status("name").as_str().unwrap_or_default().to_owned(),
                                "",
                                |_| None,
                                move |t| set(json!({"name": t})),
                            )))
                            .child(line(tr!("Received files")).desc(tr!("The folder they are put in")).below(typed(
                                move || status("directory").as_str().unwrap_or_default().to_owned(),
                                "",
                                |_| None,
                                move |t| set(json!({"directory": t})),
                            )))
                            .child(
                                line(tr!("Port"))
                                    .desc(tr!("A firewall has to let through UDP port 5353 and this port."))
                                    .below(typed(
                                        move || match status("port").as_u64() {
                                            Some(p) if p > 0 => p.to_string(),
                                            _ => String::new(),
                                        },
                                        tr!("Any free port"),
                                        |t| {
                                            let t = t.trim();
                                            (!t.is_empty() && t.parse::<u16>().is_err())
                                                .then(|| tr!("Enter a number up to 65535").to_owned())
                                        },
                                        move |t| {
                                            if t.is_empty() || t.parse::<u16>().is_ok() {
                                                set(json!({"port": t.parse::<u16>().unwrap_or(0)}))
                                            }
                                        },
                                    )),
                            ),
                    ),
                )
        }))
        .any()
}
