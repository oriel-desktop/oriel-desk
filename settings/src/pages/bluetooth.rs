//! Bluetooth and what else is connected: Bluetooth on or off, the devices
//! that are paired, to connect or forget, those that are near, to pair
//! with, and what runs on a battery of its own, with how much it has left.
//! BlueZ's and UPower's (`crate::machine`), asked every two seconds while
//! the page shows; devices are looked for meanwhile (which BlueZ stops
//! too should this window go) and, while oriel-share is there to answer a
//! phone that pairs, this one can be found. Numbers to compare while
//! pairing are oriel-share's to ask.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use oriel_ui::*;
use oriel_ui_lucide::{
    BLUETOOTH, COMPUTER, GAMEPAD_2, HEADPHONES, Icon, KEYBOARD, MOUSE, SMARTPHONE, SPEAKER, TABLET,
    TRASH,
};
use oriel_ui_widgets::*;

use crate::kit::{self, card, icon_button, line, section};
use crate::lang::{msg, tr};
use crate::machine::bluetooth::{self, Device};
use crate::machine::power;
use crate::service::Services;
use crate::system::poll;

#[derive(Clone, Default, PartialEq)]
struct Blue {
    there: bool,
    /// The first adapter, by its path, whether it is on, and its name.
    adapter: Option<(String, bool, String)>,
    /// Those paired, and of those only near, those that say what they are.
    devices: Vec<Device>,
    /// What UPower knows of that runs on a battery of its own: its kind,
    /// its model, and how full.
    powered: Vec<(u32, String, f64)>,
}

fn blue() -> Blue {
    let mut b = bluetooth::read();
    b.devices.retain(|d| d.paired || d.named);
    Blue {
        there: b.there,
        adapter: b.adapter.map(|a| (a.path, a.on, a.name)),
        devices: b.devices,
        powered: power::others(),
    }
}

/// The icon of a Bluetooth device by what BlueZ says it is.
fn device_icon(name: &str) -> Icon {
    match name {
        n if n.starts_with("audio-head") => HEADPHONES,
        n if n.starts_with("audio") => SPEAKER,
        "input-mouse" => MOUSE,
        "input-keyboard" => KEYBOARD,
        "input-gaming" => GAMEPAD_2,
        "input-tablet" => TABLET,
        "phone" => SMARTPHONE,
        "computer" => COMPUTER,
        _ => BLUETOOTH,
    }
}

/// The icon of what UPower knows by its kind.
fn kind_icon(kind: u32) -> Icon {
    match kind {
        5 | 19 => MOUSE,
        6 => KEYBOARD,
        8 => SMARTPHONE,
        12 | 17 => HEADPHONES,
        16 => SPEAKER,
        20 => TABLET,
        25 => GAMEPAD_2,
        _ => COMPUTER,
    }
}

/// Does something to a device off the UI thread, showing it busy until
/// done.
fn act(
    work: impl FnOnce() -> Result<(), String> + Send + 'static,
    again: Signal<u32>,
    busy: Signal<Vec<String>>,
    path: String,
) {
    busy.update(|b| b.push(path.clone()));
    background(work, move |done| {
        if let Err(e) = done {
            log::warn!("bluetooth: {e}");
        }
        busy.update(|b| b.retain(|p| *p != path));
        again.update(|n| *n += 1);
    });
}

pub fn page(s: Services) -> El {
    let (known, again) = poll(Duration::from_secs(2), blue);
    let get = move || known.get().unwrap_or_default();
    let on = move || get().adapter.is_some_and(|a| a.1);
    // What is being done to which device, by its path.
    let busy = signal(Vec::<String>::new());

    // Devices are looked for while the page shows and Bluetooth is on,
    // by the adapter that looks.
    let scanning: Rc<RefCell<Option<String>>> = Rc::default();
    let held = scanning.clone();
    on_cleanup(move || {
        if let Some(adapter) = held.borrow_mut().take() {
            std::thread::spawn(move || bluetooth::discover(&adapter, false));
        }
    });
    let share = move || s.share.with(Option::is_some);
    let made_found = Rc::new(RefCell::new(None::<String>));
    let undo = made_found.clone();
    on_cleanup(move || {
        if let Some(adapter) = undo.borrow_mut().take() {
            std::thread::spawn(move || bluetooth::set_discoverable(&adapter, false));
        }
    });
    effect(move || {
        let adapter = get().adapter;
        let mut looking = scanning.borrow_mut();
        match adapter {
            Some((path, true, _)) => {
                if looking.is_none() {
                    *looking = Some(path.clone());
                    let p = path.clone();
                    std::thread::spawn(move || bluetooth::discover(&p, true));
                }
                // So that a phone can pair with it, while there is one to
                // answer it.
                if share() && made_found.borrow().is_none() {
                    *made_found.borrow_mut() = Some(path.clone());
                    std::thread::spawn(move || bluetooth::set_discoverable(&path, true));
                }
            }
            // Off, BlueZ has stopped looking by itself.
            _ => {
                looking.take();
            }
        }
    });

    let detail = move |d: &Device| {
        if busy.with(|b| b.contains(&d.path)) {
            return if d.paired {
                if d.connected {
                    tr!("Disconnecting…")
                } else {
                    tr!("Connecting…")
                }
            } else {
                tr!("Pairing…")
            }
            .to_owned();
        }
        if !d.paired {
            return String::new();
        }
        match (d.connected, d.battery) {
            (true, Some(b)) => format!("{} · {}", tr!("Connected"), tr!("Battery %1%", b)),
            (true, None) => tr!("Connected").to_owned(),
            _ => tr!("Not connected").to_owned(),
        }
    };
    let devices = move |paired: bool| {
        memo(move || {
            get()
                .devices
                .into_iter()
                .filter(|d| d.paired == paired)
                .collect::<Vec<_>>()
        })
    };
    let mine = devices(true);
    let near = devices(false);
    let adapter_path = move || get().adapter.map(|a| a.0).unwrap_or_default();

    kit::page()
        .child(section("").child(card().child(choose(
            move || {
                (
                    known.with(Option::is_some) && get().adapter.is_none(),
                    get().there,
                )
            },
            move |(missing, there)| {
                if missing {
                    return line(tr!("Bluetooth"))
                        .desc(if there {
                            tr!("No Bluetooth adapter")
                        } else {
                            tr!("BlueZ is not running")
                        })
                        .el();
                }
                line(tr!("Bluetooth"))
                    .desc(move || {
                        let b = get();
                        match b.adapter {
                            Some((_, true, name)) if share() => {
                                tr!("Visible to devices nearby as “%1”", name)
                            }
                            Some((_, true, _)) => tr!("On").to_owned(),
                            _ => tr!("Off").to_owned(),
                        }
                    })
                    .trailing(switch(on).on_change(move |v| {
                        let path = adapter_path();
                        let p = path.clone();
                        act(move || bluetooth::set_powered(&p, v), again, busy, path)
                    }))
                    .el()
            },
        ))))
        .child(show(
            move || on() && mine.with(|m| !m.is_empty()),
            move || {
                section(tr!("My devices")).child(card().child(for_each(
                    move || mine.get(),
                    |d: &Device| d.path.clone(),
                    move |d| {
                        let path = d.path.clone();
                        let (p1, p2) = (path.clone(), path.clone());
                        // As it is now.
                        let now = memo(move || {
                            mine.with(|m| m.iter().find(|x| x.path == d.path).cloned())
                                .unwrap_or_else(|| d.clone())
                        });
                        let connected = move || now.with(|d| d.connected);
                        line(move || now.with(|d| d.name.clone()))
                            .icon_by(move || now.with(|d| device_icon(&d.icon)))
                            .desc(move || now.with(detail))
                            .trailing(icon_button(TRASH, msg!("Forget"), {
                                let p = p1.clone();
                                move || {
                                    let (adapter, device) = (adapter_path(), p.clone());
                                    act(
                                        move || bluetooth::forget(&adapter, &device),
                                        again,
                                        busy,
                                        p.clone(),
                                    )
                                }
                            }))
                            .trailing(
                                button(move || {
                                    if connected() {
                                        tr!("Disconnect")
                                    } else {
                                        tr!("Connect")
                                    }
                                    .to_owned()
                                })
                                .disabled(move || busy.with(|b| b.contains(&p2)))
                                .on_click(move || {
                                    let device = path.clone();
                                    let to = !now.with_untracked(|d| d.connected);
                                    act(
                                        move || bluetooth::connect(&device, to),
                                        again,
                                        busy,
                                        path.clone(),
                                    )
                                }),
                            )
                            .el()
                    },
                )))
            },
        ))
        .child(show(on, move || {
            section(tr!("Available devices")).child(
                card().child(
                    for_each(
                        move || near.get(),
                        |d: &Device| d.path.clone(),
                        move |d| {
                            let path = d.path.clone();
                            let p2 = path.clone();
                            let d2 = d.clone();
                            line(d.name.clone())
                                .icon(device_icon(&d.icon))
                                .desc(move || detail(&d2))
                                .trailing(
                                    button(tr!("Pair"))
                                        .disabled(move || busy.with(|b| b.contains(&p2)))
                                        .on_click(move || {
                                            let device = path.clone();
                                            act(
                                                move || bluetooth::pair(&device),
                                                again,
                                                busy,
                                                path.clone(),
                                            )
                                        }),
                                )
                                .el()
                        },
                    )
                    .fallback(|| {
                        line(tr!("Looking for devices…"))
                            .desc(tr!("A device shows here once it can be paired"))
                            .el()
                    }),
                ),
            )
        }))
        .child(show(
            move || !get().powered.is_empty(),
            move || {
                section(tr!("Other devices"))
                    .child(kit::note(tr!("What runs on a battery of its own")))
                    .child(card().child(for_each(
                        move || get().powered,
                        |p: &(u32, String, f64)| format!("{}:{}:{}", p.0, p.1, p.2),
                        |(kind, model, level)| {
                            line(model)
                                .icon(kind_icon(kind))
                                .desc_colored(
                                    tr!("Battery %1%", level.round().to_string()),
                                    move || {
                                        if level <= 15.0 {
                                            kit::look().danger
                                        } else {
                                            kit::look().text2
                                        }
                                    },
                                )
                                .el()
                        },
                    )))
            },
        ))
        .any()
}
