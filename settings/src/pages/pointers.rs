//! The touchpads or the mice: how fast the pointer is, how a click and a
//! scroll are made, and the rest of what libinput can be asked. One set
//! for every touchpad and one for every mouse, which the compositor keeps
//! (`pointers`, `set-touchpad`, `set-mouse`); each holds as soon as it is
//! chosen. What none of those plugged in can do is not shown.

use oriel_ui::*;
use oriel_ui_widgets::*;
use serde_json::{Map, Value, json};

use crate::kit::{self, card, line, section, segmented, select_of, slider_line};
use crate::lang::{Msg, count, msg, tr};
use crate::service::{Service, Services};

pub fn page(s: Services, touchpad: bool) -> El {
    let kind: &'static str = if touchpad { "touchpad" } else { "mouse" };
    let told = memo(move || {
        s.compositor
            .with(|c| c.as_ref().map(|c| c.pointers.clone()))
    });
    // What is decided now, with what was asked for and not yet told back,
    // so that a slider that is dragged does not jump back.
    let asked = signal(None::<Map<String, Value>>);
    let decided = memo(move || {
        asked.get().unwrap_or_else(|| {
            told.with(|t| {
                t.as_ref()
                    .and_then(|t| t[kind].as_object().cloned())
                    .unwrap_or_default()
            })
        })
    });
    effect(move || {
        told.with(|_| ());
        asked.set(None);
    });
    let devices = memo(move || {
        told.with(|t| {
            t.as_ref()
                .and_then(|t| t["devices"].as_array().cloned())
                .unwrap_or_default()
                .into_iter()
                .filter(|d| (d["touchpad"] == true) == touchpad)
                .collect::<Vec<_>>()
        })
    });
    // What any of them can do, or be asked of a list, all together.
    let can = move |key: &str| {
        devices.with(|d| {
            d.iter().any(|d| {
                d["can"]
                    .as_array()
                    .is_some_and(|c| c.iter().any(|c| c == key))
            })
        })
    };
    let choices = move |list: &str| -> Vec<String> {
        let mut all: Vec<String> = devices.with(|d| {
            d.iter()
                .flat_map(|d| d[list].as_array().cloned().unwrap_or_default())
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        });
        all.dedup();
        all
    };
    let set = move |key: &str, value: Value| {
        let mut now = decided.get_untracked();
        now.insert(key.to_owned(), value);
        asked.set(Some(now.clone()));
        s.tell(
            Service::Compositor,
            json!({"do": format!("set-{kind}"), kind: now}),
        );
    };
    // What one of a kind does of something left to it: what is decided,
    // else what the first of them does.
    let doing = move |key: &'static str| -> String {
        decided
            .with(|d| d.get(key).and_then(|v| v.as_str().map(str::to_owned)))
            .or_else(|| devices.with(|d| d.iter().find_map(|d| d[key].as_str().map(str::to_owned))))
            .unwrap_or_default()
    };
    let flag = move |key: &'static str| decided.with(|d| d.get(key) == Some(&Value::Bool(true)));
    let toggle = move |key: &'static str, title: Msg, desc: Msg| {
        show(
            move || can(key),
            move || {
                line(title.text())
                    .desc(desc.text())
                    .trailing(switch(move || flag(key)).on_change(move |on| set(key, on.into())))
                    .el()
            },
        )
    };
    // Ways a setting can be that those plugged in have, from `names`.
    let ways = move |list: &'static str, names: &'static [(&'static str, Msg)]| {
        let can = choices(list);
        names
            .iter()
            .filter(|(v, _)| can.iter().any(|c| c == v))
            .map(|(v, n)| (v.to_string(), n.text().to_owned()))
            .collect::<Vec<_>>()
    };
    let speed = move || {
        show(
            move || can("speed"),
            move || {
                slider_line(
                    tr!("Pointer speed"),
                    "",
                    (msg!("Slow"), msg!("Fast")),
                    (-1.0, 1.0),
                    move || {
                        decided.with(|d| d.get("speed").and_then(Value::as_f64).unwrap_or(0.0))
                            as f32
                    },
                    move |v| set("speed", json!(((v * 20.0).round() / 20.0) as f64)),
                )
                .el()
            },
        )
    };
    let accel = move || {
        let names = move || {
            ways(
                "accels",
                &[("adaptive", msg!("Adaptive")), ("flat", msg!("Flat"))],
            )
        };
        choose(names, move |names| {
            (names.len() > 1).then(|| {
                line(tr!("Acceleration"))
                    .desc(move || {
                        if doing("accel") == "flat" {
                            tr!("Only how far you move counts, not how fast")
                        } else {
                            tr!("The faster you move, the farther the pointer goes")
                        }
                        .to_owned()
                    })
                    .trailing(segmented(
                        names,
                        move || doing("accel"),
                        move |v: String| set("accel", v.into()),
                    ))
                    .el()
            })
        })
    };

    let none = move || {
        show(
            move || devices.with(Vec::is_empty),
            move || {
                kit::notice(
                    move || {
                        if told.with(Option::is_none) {
                            tr!("The compositor did not answer")
                        } else if touchpad {
                            tr!("No touchpad found")
                        } else {
                            tr!("No mouse found")
                        }
                        .to_owned()
                    },
                    move || {
                        if told.with(Option::is_none) {
                            tr!("It may not be oriel, or too old a one")
                        } else {
                            tr!("Running in a window of another desktop, that desktop sets it")
                        }
                        .to_owned()
                    },
                )
            },
        )
    };

    if !touchpad {
        return kit::page()
            .child(none())
            .child(show(
                move || !devices.with(Vec::is_empty),
                move || {
                    kit::page()
                        .child(
                            section(tr!("Pointer"))
                                .child(show(
                                    move || devices.with(|d| d.len() > 1),
                                    move || {
                                        kit::note(move || {
                                            count!(
                                                devices.with(Vec::len),
                                                "%1 mouse",
                                                "%1 mice, all set the same",
                                            )
                                        })
                                    },
                                ))
                                .child(card().child(speed()).child(accel())),
                        )
                        .child(
                            section(tr!("Buttons and wheel")).child(
                                card()
                                    .child(toggle(
                                        "natural_scroll",
                                        msg!("Natural scrolling"),
                                        msg!(
                                            "The content moves with the wheel, the other way round"
                                        ),
                                    ))
                                    .child(toggle(
                                        "left_handed",
                                        msg!("Left-handed"),
                                        msg!("The left and right buttons are swapped"),
                                    )),
                            ),
                        )
                },
            ))
            .any();
    }

    let off = move || doing("send_events") == "disabled";
    kit::page()
        .child(none())
        .child(show(move || !devices.with(Vec::is_empty), move || {
            kit::page()
                .child(choose(move || {
                    let uses = ways(
                        "send_events",
                        &[
                            ("enabled", msg!("On")),
                            ("disabled", msg!("Off")),
                            ("disabled-on-external-mouse", msg!("Off when a mouse is connected")),
                        ],
                    );
                    (uses, devices.with(Vec::len))
                }, move |(uses, n)| {
                    let several = n > 1;
                    (uses.len() > 1 || several).then(|| {
                        let mut s = section("");
                        if several {
                            s = s.child(kit::note(count!(n, "%1 touchpad", "%1 touchpads, all set the same")));
                        }
                        if uses.len() > 1 {
                            s = s.child(
                                card().child(
                                    line(tr!("Use the touchpad"))
                                        .desc(move || {
                                            if off() { tr!("Only the mouse and the keyboard can be used").to_owned() } else { String::new() }
                                        })
                                        .trailing(select_of(
                                            move || uses.clone(),
                                            move || doing("send_events"),
                                            move |v: String| set("send_events", v.into()),
                                        )),
                                ),
                            );
                        }
                        s
                    })
                }))
                .child(
                    kit::page()
                        .disabled(off)
                        .opacity(move || if off() { 0.45 } else { 1.0 })
                        .child(section(tr!("Pointer")).child(card().child(speed()).child(accel())))
                        .child(
                            section(tr!("Clicking")).child(
                                card()
                                    .child(
                                        line(tr!("Tap to click"))
                                            .desc(tr!("Tap with one finger to click, with two to right-click, with three to middle-click"))
                                            .trailing(switch(move || flag("tap")).on_change(move |on| set("tap", on.into()))),
                                    )
                                    .child(
                                        line(tr!("Tap and drag"))
                                            .sub()
                                            .desc(move || {
                                                if flag("tap") {
                                                    tr!("Tap, keep the finger down and move it to drag")
                                                } else {
                                                    tr!("Turn on Tap to click to use this")
                                                }
                                                .to_owned()
                                            })
                                            .disabled(move || !flag("tap"))
                                            .trailing(switch(move || flag("tap_drag")).on_change(move |on| set("tap_drag", on.into()))),
                                    ),
                            ),
                        )
                        .child(choose(move || {
                            let names: &'static [(&str, Msg, Msg)] = &[
                                ("button-areas", msg!("Bottom-right corner"), msg!("Press the bottom-right corner to right-click")),
                                ("clickfinger", msg!("Two-finger press"), msg!("Press with two fingers to right-click, with three to middle-click")),
                            ];
                            let can = choices("clicks");
                            names.iter().copied().filter(|(v, _, _)| can.iter().any(|c| c == v)).collect::<Vec<_>>()
                        }, move |names| {
                            let values: Vec<&str> = names.iter().map(|n| n.0).collect();
                            (names.len() > 1).then(|| {
                                section(tr!("Secondary click")).child(kit::choices().children(names.into_iter().enumerate().map(
                                    move |(i, (value, title, detail))| {
                                        let values = values.clone();
                                        line(title.text())
                                            .desc(detail.text())
                                            .choice(move || doing("click") == value)
                                            .on_key(move |k| {
                                                if let Some(to) = kit::step(k, kit::DOWN, i, values.len()) {
                                                    set("click", values[to].into());
                                                }
                                                // The focus goes there by itself.
                                                false
                                            })
                                            .on_click(move || set("click", value.into()))
                                            .el()
                                    },
                                )))
                            })
                        }))
                        .child(
                            section(tr!("Scrolling")).child(
                                card()
                                    .child(toggle("natural_scroll", msg!("Natural scrolling"), msg!("The content moves with your fingers, like on a phone")))
                                    .child(choose(move || ways("scrolls", &[("two-finger", msg!("Two fingers")), ("edge", msg!("Edge"))]), move |names| {
                                        (names.len() > 1).then(|| {
                                            line(tr!("Scrolling method"))
                                                .desc(move || {
                                                    if doing("scroll") == "edge" {
                                                        tr!("Slide one finger along the right or bottom edge")
                                                    } else {
                                                        tr!("Slide two fingers together")
                                                    }
                                                    .to_owned()
                                                })
                                                .trailing(segmented(names, move || doing("scroll"), move |v: String| set("scroll", v.into())))
                                                .el()
                                        })
                                    })),
                            ),
                        )
                        .child(show(move || can("disable_while_typing"), move || {
                            section(tr!("Typing")).child(card().child(toggle(
                                "disable_while_typing",
                                msg!("Ignore touchpad while typing"),
                                msg!("So that a palm does not move the pointer"),
                            )))
                        })),
                )
        }))
        .any()
}
