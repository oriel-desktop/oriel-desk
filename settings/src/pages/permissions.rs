//! What applications have been let have, or not, through the portal: the
//! camera, where the user is, screenshots taken without asking, running in
//! the background, notifications, changing the wallpaper, and sharing the
//! screen or being controlled again without asking. xdg-desktop-portal-oriel
//! reads what was kept and changes it (`permissions` events,
//! `set-permission`); this only shows it.
//!
//! Two pages, the second gone to from the first: the applications that
//! were asked anything, each with what it was let have; and one of them,
//! each of its answers to change, or to forget, for it to be asked again.

use std::cell::RefCell;

use oriel_ui::*;
use serde_json::{Value, json};

use crate::kit::{self, by, card, confirm_button, crumbs, line, section, select_of};
use crate::lang::{Msg, msg, tr};
use crate::service::{Service, Services};
use crate::system::app_name;

/// The questions, in the order the portal tells of them, with what each
/// is called and the answers it can have; the empty one is to ask again.
const QUESTIONS: &[(&str, Msg, &[(&str, Msg)])] = &[
    ("camera", msg!("Camera"), YES_OR_NO),
    (
        "location",
        msg!("Location"),
        &[
            ("EXACT", msg!("Exact")),
            ("STREET", msg!("Street")),
            ("NEIGHBORHOOD", msg!("Neighborhood")),
            ("CITY", msg!("City")),
            ("COUNTRY", msg!("Country")),
            ("NONE", msg!("Not allowed")),
            ("", msg!("Ask next time")),
        ],
    ),
    ("screenshot", msg!("Screenshots without asking"), YES_OR_NO),
    ("background", msg!("Run in the background"), YES_OR_NO),
    ("notifications", msg!("Notifications"), YES_OR_NO),
    ("wallpaper", msg!("Change the wallpaper"), YES_OR_NO),
    (
        "screencast",
        msg!("Screen sharing without asking"),
        YES_OR_ASK,
    ),
    (
        "remote-desktop",
        msg!("Remote control without asking"),
        YES_OR_ASK,
    ),
];
const YES_OR_NO: &[(&str, Msg)] = &[
    ("yes", msg!("Allowed")),
    ("no", msg!("Not allowed")),
    ("", msg!("Ask next time")),
];
const YES_OR_ASK: &[(&str, Msg)] = &[("yes", msg!("Allowed")), ("", msg!("Ask next time"))];

fn name(app: &str) -> String {
    if app.is_empty() {
        tr!("Programs outside a sandbox").to_owned()
    } else {
        app_name(app).unwrap_or_else(|| app.to_owned())
    }
}

/// An answer as text: the portal keeps a list of words for some.
fn word(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.first().map(word).unwrap_or_default(),
        Value::Bool(true) => "yes".into(),
        Value::Bool(false) => "no".into(),
        _ => String::new(),
    }
}

fn allows(answer: &str) -> bool {
    answer != "no" && answer != "NONE"
}

pub fn page(s: Services) -> El {
    let chosen = signal(None::<String>);
    let known = memo(move || s.portal.with(|p| p.as_ref().map(|p| p.permissions.clone())));
    // What each question has of an application, by question.
    let asked = move |app: &str| -> Vec<(usize, String)> {
        known.with(|k| {
            let Some(k) = k else { return Vec::new() };
            QUESTIONS
                .iter()
                .enumerate()
                .filter_map(|(i, (q, _, _))| k.get(*q)?.get(app).map(|a| (i, word(a))))
                .collect()
        })
    };
    let apps = memo(move || {
        let mut all: Vec<String> = known.with(|k| {
            k.iter()
                .flat_map(|k| k.values())
                .filter_map(Value::as_object)
                .flat_map(|o| o.keys().cloned())
                .collect()
        });
        all.sort_by_key(|a| (a.is_empty(), name(a).to_lowercase()));
        all.dedup();
        all
    });
    // A page of an application that is no longer there goes back.
    effect(move || {
        if let Some(c) = chosen.get()
            && !apps.with(|a| a.contains(&c))
        {
            chosen.set(None);
        }
    });
    let failure = signal(None::<String>);
    let set = move |app: String, question: &'static str, answer: String| {
        failure.set(None);
        let answer = if answer.is_empty() {
            Value::Null
        } else {
            answer.into()
        };
        s.ask(
            Service::Portal,
            json!({"do": "set-permission", "permission": question, "app": app, "answer": answer}),
            move |r| failure.set(r.err()),
        );
    };

    let list = move |was: Option<String>| {
        // Only as it is made.
        let was = signal(was);
        let page = kit::page()
            .child(
                section("")
                    .child(kit::note(tr!("Applications ask for these through the portal, and are asked the first time they want each. A change counts from the next time they ask")))
                    .child(
                        card()
                            .child(show(
                                move || known.with(Option::is_none),
                                || {
                                    line(tr!("xdg-desktop-portal-oriel is not running"))
                                        .desc(tr!("What applications have been allowed is not known without it"))
                                        .el()
                                },
                            ))
                            .child(
                                for_each(
                                    move || apps.get(),
                                    String::clone,
                                    move |app| {
                                        let summary = {
                                            let app = app.clone();
                                            move || {
                                                let all = asked(&app);
                                                let titles = |yes: bool| {
                                                    all.iter()
                                                        .filter(|(_, a)| allows(a) == yes)
                                                        .map(|(i, _)| QUESTIONS[*i].1.text())
                                                        .collect::<Vec<_>>()
                                                        .join(tr!(", "))
                                                };
                                                let (yes, no) = (titles(true), titles(false));
                                                [
                                                    (!yes.is_empty()).then(|| tr!("Allowed: %1", yes)),
                                                    (!no.is_empty()).then(|| tr!("Not allowed: %1", no)),
                                                ]
                                                .into_iter()
                                                .flatten()
                                                .collect::<Vec<_>>()
                                                .join(" · ")
                                            }
                                        };
                                        let go = app.clone();
                                        let l = line(name(&app))
                                            .desc(summary)
                                            .link("", move || {
                                                failure.set(None);
                                                chosen.set(Some(go.clone()))
                                            });
                                        let back = was.with_untracked(|w| w.as_ref() == Some(&app));
                                        if back { l.autofocus() } else { l }.el()
                                    },
                                )
                                .fallback(move || {
                                    line(tr!("No application has asked"))
                                        .desc(tr!("An application shows here once it has been allowed or refused something"))
                                        .disabled(true)
                                        .el()
                                }),
                            ),
                    ),
            )
            .child(
                section(tr!("Microphone")).child(
                    card().child(
                        line(tr!("Not asked through the portal"))
                            .desc(tr!("Any application that can reach the sound server can record")),
                    ),
                ),
            );
        was.set(None);
        page.any()
    };

    let one = move |app: String| {
        let list = app.clone();
        let rows = for_each(
            move || asked(&list).into_iter().map(|(i, _)| i).collect::<Vec<_>>(),
            |i| *i,
            {
                let app = app.clone();
                move |i: usize| {
                    let (question, title, answers) = QUESTIONS[i];
                    let app = app.clone();
                    let of = app.clone();
                    let answer = memo(move || {
                        let all = asked(&of);
                        all.into_iter()
                            .find(|a| a.0 == i)
                            .map(|a| a.1)
                            .unwrap_or_default()
                    });
                    line(title.text())
                        .trailing(select_of(
                            move || {
                                let mut all: Vec<(String, String)> = answers
                                    .iter()
                                    .map(|(v, n)| (v.to_string(), n.text().to_owned()))
                                    .collect();
                                // What it was answered is among them, even one
                                // something else wrote.
                                let answer = answer.get();
                                if !all.iter().any(|(v, _)| *v == answer) {
                                    all.insert(0, (answer.clone(), answer));
                                }
                                all
                            },
                            move || answer.get(),
                            move |v: String| set(app.clone(), question, v),
                        ))
                        .el()
                }
            },
        );
        let forget = app.clone();
        kit::page()
            .child(crumbs(vec![
                (tr!("App permissions").to_owned(), Some(Box::new(move || chosen.set(None)))),
                (name(&app), None),
            ]))
            .child(
                card().child(
                    line(name(&app))
                        .desc(if app.is_empty() {
                            tr!("The portal could not tell which program asked").to_owned()
                        } else {
                            app.clone()
                        })
                        .trailing(confirm_button(msg!("Reset all"), msg!("Ask again for everything?"), msg!("Reset"), true, {
                            let forget = forget.clone();
                            let forget = std::rc::Rc::new(forget);
                            let f = move || {
                                for (i, _) in asked(&forget) {
                                    set((*forget).clone(), QUESTIONS[i].0, String::new());
                                }
                            };
                            // Copy wants what it holds to be Copy: keep it
                            // in a signal.
                            let f = store(f);
                            move || f.with_untracked(|f| f())
                        })),
                ),
            )
            .child(
                section("")
                    .child(kit::note(tr!("Only what it has asked for is here. What it already has, it keeps until it stops using it")))
                    .child(show(
                        move || failure.with(Option::is_some),
                        move || {
                            text(move || format!("{}: {}", tr!("Not changed"), failure.get().unwrap_or_default()))
                                .font_size(13.0)
                                .color(by(|l| l.danger))
                        },
                    ))
                    .child(card().child(rows)),
            )
            .any()
    };

    let before = RefCell::new(None);
    div()
        .child(choose(
            move || chosen.get(),
            move |app| match (app.clone(), before.replace(app)) {
                (None, was) => list(was),
                (Some(app), _) => one(app),
            },
        ))
        .any()
}

/// Keeps a closure in a signal, for a handler that must be `Copy`.
fn store<F: Fn() + 'static>(f: F) -> Signal<Box<dyn Fn()>> {
    signal(Box::new(f) as Box<dyn Fn()>)
}
