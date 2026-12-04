//! The pages of the quick settings for the desktop's own services
//! (`super::services`): Nearby Share — who may see this machine, what
//! comes and goes, and Bluetooth's questions that need a number typed —
//! and casting a screen to a device that shows it; recording one is in
//! `super::recording`. Each shows only what its service says, and tells it what the user
//! chose.

use oriel_ui::*;
use oriel_ui_lucide::{
    CAST, CHECK, DOWNLOAD, FOLDER_OPEN, LAPTOP, MONITOR, SMARTPHONE, TABLET, TV, UPLOAD, X, icon,
};
use oriel_ui_widgets::{button, switch, text_field};
use serde_json::{Value, json};

use super::panel::{Page, choice, heading, line, small_button, to_settings};
use super::services::{self, Service, over, peer, what};
use crate::lang::{Msg, msg, tr};
use crate::look::look;

/// Words that say less, under or beside what they are of.
pub fn dim(words: impl IntoValue<String>) -> El<kind::Text> {
    text(words).font_size(11.0).color(move || look().card_dim)
}

/// The little title over a part of a page.
fn part_title(words: Msg) -> El<kind::Text> {
    text(words.text())
        .font_size(11.0)
        .bold()
        .color(move || look().card_dim)
        .padding(Edges::x(6.0))
}

/// Keeps `chosen` the name of a screen there is, the first to begin with.
pub fn keep_a_screen(chosen: Signal<String>) {
    effect(move || {
        let all = outputs();
        if !all.iter().any(|o| o.name == chosen.get_untracked())
            && let Some(first) = all.first()
        {
            chosen.set(first.name.clone());
        }
    });
}

/// The screens there are, the chosen one marked; `picked` is told when
/// one is pressed.
pub fn screen_list(chosen: Signal<String>, picked: impl Fn() + Copy + 'static) -> ForEach {
    for_each(
        outputs,
        |o| o.name.clone(),
        move |o| {
            let name = o.name.clone();
            let detail = format!("{} × {}", o.pixels.0, o.pixels.1);
            choice(
                MONITOR,
                o.name.clone(),
                detail,
                move || chosen.with(|c| *c == name),
                move || {
                    chosen.set(o.name.clone());
                    picked();
                },
            )
        },
    )
}

/// The screens to choose among, while there is more than one.
fn screens(chosen: Signal<String>) -> El<kind::Div> {
    keep_a_screen(chosen);
    col().child(dynamic(move || {
        (outputs().len() > 1).then(|| {
            col()
                .child(part_title(msg!("Screen")))
                .child(screen_list(chosen, || {}))
        })
    }))
}

// --- Nearby Share.

pub fn share(page: Signal<Page>, open: Signal<bool>) -> El<kind::Div> {
    let s = services::share();
    let status = s.status;
    let visibility = move || {
        status.with(|s| {
            s.as_ref()
                .and_then(|s| s["visibility"].as_str().map(str::to_owned))
                .unwrap_or_default()
        })
    };
    let visible = move || visibility() != "hidden";
    let toggle = {
        let s = s.clone();
        move |on: bool| {
            let to = if on { "visible" } else { "hidden" };
            s.tell(json!({"do": "set", "visibility": to}));
        }
    };
    let way = |s: &Service, to: &'static str, words: Msg| {
        let s = s.clone();
        let detail = move || {
            if to != "temporary" {
                return String::new();
            }
            status.with(
                |st| match st.as_ref().and_then(|st| st["visible-for"].as_u64()) {
                    Some(left) => tr!("%1 min left", left.div_ceil(60)),
                    None => tr!("Hidden again after 5 minutes").to_owned(),
                },
            )
        };
        choice(
            match to {
                "hidden" => X,
                _ => oriel_ui_lucide::SEND,
            },
            words.text().to_owned(),
            detail,
            move || visibility() == to,
            move || s.tell(json!({"do": "set", "visibility": to})),
        )
    };
    let name = move || {
        status.with(|s| {
            let name = s.as_ref().and_then(|s| s["name"].as_str()).unwrap_or("");
            tr!("Others see this computer as %1", name)
        })
    };
    let jobs = s.jobs;
    // What goes on, then what went on lately.
    let shown = memo(move || {
        jobs.with(|j| {
            let mut list: Vec<Value> = j.iter().filter(|t| !over(t)).cloned().collect();
            list.extend(j.iter().filter(|t| over(t)).take(3).cloned());
            list
        })
    });
    let questions = s.questions;
    col()
        .gap(6.0)
        .child(heading(
            page,
            msg!("Nearby Share"),
            Some(switch(visible).on_change(toggle).el().any()),
        ))
        .child(way(&s, "hidden", msg!("Hidden")))
        .child(way(&s, "visible", msg!("Visible to everyone nearby")))
        .child(way(&s, "temporary", msg!("Visible for a while")))
        .child(dim(name).padding(Edges::x(6.0)))
        .child(for_each(
            move || {
                questions.with(|q| {
                    q.iter()
                        .filter(|q| matches!(q["kind"].as_str(), Some("pin" | "passkey")))
                        .cloned()
                        .collect::<Vec<_>>()
                })
            },
            |q| q["id"].to_string(),
            {
                let s = s.clone();
                move |q| typed_answer(&s, q)
            },
        ))
        .child(show(
            move || shown.with(|l| !l.is_empty()),
            move || {
                let s = s.clone();
                col()
                    .gap(2.0)
                    .child(line())
                    .child(part_title(msg!("Transfers")))
                    .child(for_each(
                        move || shown.get(),
                        // Remade as it changes, but for its progress.
                        |t| format!("{}:{}", t["id"], t["state"]),
                        move |t| transfer(&s, t),
                    ))
            },
        ))
        .child(line())
        .child(to_settings(open, msg!("Nearby Share Settings…"), "nearby"))
}

/// A number Bluetooth asks to be typed to pair.
fn typed_answer(s: &Service, q: Value) -> El<kind::Div> {
    let typed = signal(String::new());
    let id = q["id"].clone();
    let answer = {
        let s = s.clone();
        let id = id.clone();
        move |accepted: bool| {
            let mut a = json!({"do": "answer-pairing", "question": id, "accepted": accepted});
            if accepted {
                a["value"] = json!(typed.get_untracked());
            }
            s.tell(a);
        }
    };
    let answer2 = answer.clone();
    let answer3 = answer.clone();
    col()
        .gap(6.0)
        .padding(Edges::x(6.0))
        .child(line())
        .child(
            text(tr!(
                "Type the PIN shown on %1",
                q["name"].as_str().unwrap_or_default()
            ))
            .font_size(13.0),
        )
        .child(
            text_field(typed)
                .on_change(move |v| typed.set(v))
                .on_submit(move || answer(true)),
        )
        .child(
            row()
                .gap(6.0)
                .justify_end()
                .child(
                    button(tr!("Cancel"))
                        .small()
                        .on_click(move || answer2(false)),
                )
                .child(
                    button(tr!("Pair"))
                        .small()
                        .primary()
                        .on_click(move || answer3(true)),
                ),
        )
}

/// What a device is, by its kind.
fn kind_icon(kind: &str) -> oriel_ui_lucide::Icon {
    match kind {
        "phone" | "foldable" => SMARTPHONE,
        "tablet" => TABLET,
        "laptop" => LAPTOP,
        _ => oriel_ui_lucide::SEND,
    }
}

/// One transfer: what, with whom, how far along, and what may be done.
fn transfer(s: &Service, t: Value) -> El<kind::Div> {
    let id = t["id"].clone();
    let jobs = s.jobs;
    let incoming = t["direction"] == "in";
    let state = t["state"].as_str().unwrap_or_default().to_owned();
    // How far along, followed without making it again.
    let id2 = id.clone();
    let done = move || {
        jobs.with(|j| {
            j.iter().find(|x| x["id"] == id2).map_or(0.0, |x| {
                let total = x["total"].as_f64().unwrap_or(0.0);
                if total > 0.0 {
                    (x["done"].as_f64().unwrap_or(0.0) / total) as f32
                } else {
                    0.0
                }
            })
        })
    };
    let words = match state.as_str() {
        "connecting" => tr!("Connecting…").to_owned(),
        "waiting" if incoming => match t["pin"].as_str() {
            Some(pin) if !pin.is_empty() => {
                format!("{} · {} {pin}", tr!("Waiting for you"), tr!("PIN"))
            }
            _ => tr!("Waiting for you").to_owned(),
        },
        "waiting" => tr!("Waiting for the other device").to_owned(),
        "transferring" => if incoming {
            tr!("Receiving…")
        } else {
            tr!("Sending…")
        }
        .to_owned(),
        "done" => if incoming {
            tr!("Received")
        } else {
            tr!("Sent")
        }
        .to_owned(),
        "rejected" => tr!("Declined").to_owned(),
        "cancelled" => tr!("Cancelled").to_owned(),
        _ => tr!("Failed").to_owned(),
    };
    let detail = format!("{} · {words}", peer(&t));
    let tell = |s: &Service, what: &'static str| {
        let s = s.clone();
        let id = id.clone();
        move || s.tell(json!({"do": what, "transfer": id}))
    };
    let mut buttons: Vec<El> = Vec::new();
    match state.as_str() {
        "waiting" if incoming => {
            buttons.push(small_button(CHECK, tell(s, "accept")).any());
            buttons.push(small_button(X, tell(s, "reject")).any());
        }
        "connecting" | "waiting" | "transferring" => {
            buttons.push(small_button(X, tell(s, "cancel")).any());
        }
        "done" if incoming => {
            // The folder of what came, or the first file.
            let saved = t["saved"][0].as_str().map(str::to_owned);
            if let Some(saved) = saved {
                buttons.push(
                    small_button(FOLDER_OPEN, move || {
                        let folder = std::path::Path::new(&saved)
                            .parent()
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_else(|| saved.clone());
                        crate::apps::open(&folder);
                    })
                    .any(),
                );
            }
        }
        _ => {}
    }
    let moving = state == "transferring";
    row()
        .min_h(40.0)
        .padding(Edges::x(6.0))
        .gap(10.0)
        .items_center()
        .child(
            icon(match (incoming, t["kind"].as_str()) {
                (true, _) => DOWNLOAD,
                (false, Some(k)) if k != "unknown" => kind_icon(k),
                _ => UPLOAD,
            })
            .size(16.0, 16.0)
            .symbolic(),
        )
        .child(
            col()
                .grow()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(what(&t))
                        .font_size(13.0)
                        .nowrap()
                        .ellipsis(Ellipsis::End),
                )
                .child(dim(detail).nowrap().ellipsis(Ellipsis::End))
                .children(moving.then(|| bar(done))),
        )
        .children(buttons)
}

/// How far along something is, as a thin bar.
fn bar(done: impl Fn() -> f32 + 'static) -> El<kind::Div> {
    div()
        .h(3.0)
        .w_full()
        .radius(1.5)
        .background(move || look().hover)
        .child(
            div()
                .h(3.0)
                .radius(1.5)
                .w(part(move || done().clamp(0.0, 1.0)))
                .background(move || look().accent),
        )
}

// --- Casting.

pub fn cast(page: Signal<Page>) -> El<kind::Div> {
    let s = services::cast();
    // Devices are looked for while this shows.
    s.tell(json!({"do": "discover", "on": true}));
    {
        let s = s.clone();
        on_cleanup(move || s.tell(json!({"do": "discover", "on": false})));
    }
    let chosen = signal(String::new());
    let (devices, jobs) = (s.devices, s.jobs);
    let casting =
        memo(move || jobs.with(|j| j.iter().filter(|c| !over(c)).cloned().collect::<Vec<_>>()));
    // The last one that failed, said once.
    let failed = memo(move || {
        jobs.with(|j| {
            j.first()
                .filter(|c| c["state"] == "failed")
                .and_then(|c| c["error"].as_str().map(str::to_owned))
        })
    });
    let s2 = s.clone();
    col()
        .gap(6.0)
        .child(heading(page, msg!("Screen Cast"), None))
        .child(for_each(
            move || casting.get(),
            |c| format!("{}:{}", c["id"], c["state"]),
            {
                let s = s.clone();
                move |c| one_cast(&s, c)
            },
        ))
        .child(show(
            move || failed.with(Option::is_some),
            move || {
                dim(move || tr!("Could not cast: %1", failed.get().unwrap_or_default()))
                    .color(move || look().danger)
                    .padding(Edges::x(6.0))
            },
        ))
        .child(screens(chosen))
        .child(part_title(msg!("Devices")))
        .child(
            scroll().max_h(240.0).child(
                col().child(
                    for_each(
                        move || devices.get(),
                        |d| format!("{}:{}", d["id"], d["name"]),
                        move |d| {
                            let s = s2.clone();
                            let id = d["id"].clone();
                            let name = d["name"].as_str().unwrap_or_default().to_owned();
                            let on = {
                                let name = name.clone();
                                move || casting.with(|c| c.iter().any(|c| c["device"] == name))
                            };
                            let detail = match (d["model"].as_str(), d["password"] == true) {
                                (_, true) => tr!("Needs a password").to_owned(),
                                (Some(m), _) => m.to_owned(),
                                _ => String::new(),
                            };
                            choice(TV, name, detail, on, move || {
                                s.tell(json!({
                                    "do": "cast",
                                    "output": chosen.get_untracked(),
                                    "device": id,
                                }));
                            })
                        },
                    )
                    .fallback(|| dim(tr!("Looking for devices…")).padding(Edges::x(6.0))),
                ),
            ),
        )
}

/// A cast going on: to what, how it is, and the way to stop it, with
/// the device's password asked for when it wants one.
fn one_cast(s: &Service, c: Value) -> El<kind::Div> {
    let id = c["id"].clone();
    let state = c["state"].as_str().unwrap_or_default().to_owned();
    let words = match state.as_str() {
        "connecting" => tr!("Connecting…").to_owned(),
        "needs-password" => tr!("Needs a password").to_owned(),
        _ => match c["size"].as_array() {
            Some(size) if size.len() == 2 => {
                format!("{} · {} × {}", tr!("Casting"), size[0], size[1])
            }
            _ => tr!("Casting").to_owned(),
        },
    };
    let detail = format!("{} · {words}", c["output"].as_str().unwrap_or_default());
    let stop = {
        let s = s.clone();
        let id = id.clone();
        move || s.tell(json!({"do": "stop", "cast": id}))
    };
    let typed = signal(String::new());
    let answer = {
        let s = s.clone();
        move || {
            s.tell(json!({"do": "answer", "cast": id, "password": typed.get_untracked()}));
            typed.set(String::new());
        }
    };
    let wrong = c["error"].as_str().is_some_and(|e| !e.is_empty());
    col()
        .gap(6.0)
        .child(
            row()
                .min_h(40.0)
                .padding(Edges::x(6.0))
                .gap(10.0)
                .items_center()
                .child(icon(CAST).size(16.0, 16.0).tint(move || look().accent))
                .child(
                    col()
                        .grow()
                        .min_w(0.0)
                        .child(
                            text(c["device"].as_str().unwrap_or_default().to_owned())
                                .font_size(13.0)
                                .bold()
                                .nowrap()
                                .ellipsis(Ellipsis::End),
                        )
                        .child(dim(detail).nowrap().ellipsis(Ellipsis::End)),
                )
                .child(button(tr!("Stop")).small().on_click(stop)),
        )
        .children((state == "needs-password").then(|| {
            let answer2 = answer.clone();
            row()
                .gap(6.0)
                .padding(Edges::x(6.0))
                .items_center()
                .child(
                    text_field(typed)
                        .password(true)
                        .placeholder(if wrong {
                            tr!("Wrong password, again")
                        } else {
                            tr!("Password")
                        })
                        .on_change(move |v| typed.set(v))
                        .on_submit(answer)
                        .el()
                        .grow(),
                )
                .child(button(tr!("OK")).small().primary().on_click(answer2))
        }))
        .child(line())
}
