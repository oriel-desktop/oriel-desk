//! How the machine is doing, in the bar before the tray: the layout of the keyboard, while it has more than
//! one, a press turning it to the next; and then, as one button, the
//! icons of a recording (or the seconds until one begins) or a cast going on, of a program listening to a microphone, the network, Bluetooth
//! while something is joined over it, sound and the battery, with all of
//! it in words while the pointer rests there. The button brings out the
//! quick settings (`panel`).
//!
//! What it shows is followed by `state`, and the desktop's services with
//! pages there (Nearby Share, casting, recording) by `services`, started
//! after the notifications, through which it asks about what comes in.

mod countdown;
mod pages;
mod panel;
mod recording;
mod services;
pub(crate) mod state;

use std::process::{Command, Stdio};
use std::time::Duration;

use oriel_ui::*;
use oriel_ui_lucide::{
    BATTERY_CHARGING, BATTERY_EXCLAMATION_POINT, BATTERY_FULL, BATTERY_LOW, BATTERY_MEDIUM,
    BLUETOOTH, CAST, CIRCLE_DOT, ETHERNET_PORT, HEADPHONE_OFF, HEADPHONES, Icon, MIC,
    SHIELD_CHECK, VOLUME, VOLUME_1, VOLUME_2, VOLUME_X, WIFI, WIFI_HIGH, WIFI_LOW, WIFI_OFF,
    WIFI_ZERO, icon,
};

use crate::compositor;
use crate::lang::tr;
use crate::look::look;
use crate::parts::{bar_button, label};

pub use services::{invoked, send as share, start as start_services};
use state::{Net, Power};
pub use state::{Sound, keyboards_changed, start, status};

/// The icon of the network as it is.
fn net_icon(n: &Net) -> Icon {
    if n.wired.is_some() {
        return ETHERNET_PORT;
    }
    match n.connected() {
        Some(w) => strength(w.signal),
        None => WIFI_OFF,
    }
}

pub fn strength(signal: u32) -> Icon {
    match signal {
        75.. => WIFI,
        50.. => WIFI_HIGH,
        25.. => WIFI_LOW,
        _ => WIFI_ZERO,
    }
}

/// Headphones while what plays is headphones (struck through when silent),
/// else a speaker with as many waves as it is loud.
pub fn volume_icon(s: &Sound) -> Icon {
    let silent = s.muted || s.volume <= 0.0;
    match s.volume {
        _ if s.headphones => {
            if silent {
                HEADPHONE_OFF
            } else {
                HEADPHONES
            }
        }
        _ if s.muted => VOLUME_X,
        v if v <= 0.0 => VOLUME_X,
        v if v < 0.34 => VOLUME,
        v if v < 0.67 => VOLUME_1,
        _ => VOLUME_2,
    }
}

/// Whether the battery is nearly empty and nothing is charging it, when its
/// icon is red.
pub fn battery_low(p: &Power) -> bool {
    p.battery
        .is_some_and(|(level, plugged, _)| !plugged && level <= 0.1)
}

pub fn battery_icon(p: &Power) -> Option<Icon> {
    let (level, plugged, _) = p.battery?;
    Some(match level {
        _ if plugged && level < 0.995 => BATTERY_CHARGING,
        _ if battery_low(p) => BATTERY_EXCLAMATION_POINT,
        l if l <= 0.35 => BATTERY_LOW,
        l if l <= 0.75 => BATTERY_MEDIUM,
        _ => BATTERY_FULL,
    })
}

/// How long until the battery is empty, or full, in words.
pub fn battery_words(p: &Power) -> String {
    let Some((level, plugged, left)) = p.battery else {
        return String::new();
    };
    let percent = format!("{}%", (level * 100.0).round());
    if left <= 0 {
        let how = if plugged { tr!("Plugged in") } else { tr!("On battery") };
        return format!("{percent} · {how}");
    }
    let (h, m) = (left / 3600, (left % 3600 + 30) / 60);
    let time = if h > 0 {
        tr!("%1 h %2 min", h, m)
    } else {
        tr!("%1 min", m)
    };
    let time = if plugged {
        tr!("Full in %1", time)
    } else {
        tr!("%1 left", time)
    };
    format!("{percent} · {time}")
}

/// Opens the settings window at a page: the one that is open is asked
/// to show it over its socket; when none answers, it is started as an
/// application.
pub fn settings(page: &'static str) {
    std::thread::spawn(move || {
        let request = serde_json::json!({"do": "show", "page": page});
        let shown = oriel_ipc::socket_path("settings", "ORIEL_SETTINGS_SOCKET")
            .and_then(|path| oriel_ipc::client::Client::connect(&path).ok())
            .is_some_and(|mut c| matches!(c.call(request, Duration::from_secs(3)), Ok(Ok(_))));
        if shown {
            return;
        }
        let program = "oriel-settings";
        let ran = Command::new("oriel-run")
            .args(["--app", program, "--", program, page])
            .stdin(Stdio::null())
            .status();
        if !ran.is_ok_and(|s| s.success())
            && let Err(e) = Command::new(program).arg(page).stdin(Stdio::null()).spawn()
        {
            log::warn!("cannot start {program}: {e}");
        }
    });
}

pub fn view() -> El<kind::Div> {
    row()
        .h_full()
        .items_center()
        .gap(2.0)
        .child(layout())
        .child(icons())
}

/// The layout of the keyboard in use, while there is another to turn to.
fn layout() -> Show {
    let s = status();
    let layouts = s.layouts;
    let shown =
        memo(move || layouts.with(|l| l.as_ref().is_some_and(|l| l.names.len() > 1 || l.own)));
    show(
        move || shown.get(),
        move || {
            let hovered = signal(false);
            bar_button(|| false)
                .on_hover(move |over| hovered.set(over))
                .on_click(|_| compositor::next_layout())
                .popup(label(hovered, move || {
                    let title =
                        layouts.with(|l| l.as_ref().map(|l| l.title.clone()).unwrap_or_default());
                    tr!("%1, click to switch", title)
                }))
                .child(
                    text(move || {
                        layouts.with(|l| {
                            l.as_ref()
                                .and_then(|l| l.names.get(l.active))
                                .map(|n| n.to_uppercase())
                                .unwrap_or_default()
                        })
                    })
                    .font_size(12.0)
                    .bold(),
                )
        },
    )
}

/// The icons, as one button that brings out the quick settings.
fn icons() -> El<kind::Div> {
    let s = status();
    let (net, blue, sound, power) = (s.net.shown, s.blue.shown, s.sound.shown, s.power.shown);
    let open = signal(false);
    let hovered = signal(false);
    let name_open = signal(false);
    effect(move || name_open.set(hovered.get() && !open.get()));
    let glyph = |g: Icon| icon(g).size(16.0, 16.0).symbolic();
    let (casts, recordings) = (services::cast().jobs, services::record().jobs);
    let casting = move || {
        casts.with(|c| {
            c.iter()
                .find(|c| !services::over(c))
                .and_then(|c| c["device"].as_str().map(str::to_owned))
        })
    };
    let recording = move || recordings.with(|r| r.iter().any(|r| !services::over(r)));
    // A number until it begins, then a dot.
    let counting = countdown::now();
    let left = memo(move || counting.with(|c| c.as_ref().map_or(0, |c| c.left)));
    let dot = move || left.get() == 0 && (recording() || counting.with(Option::is_some));
    let words = move || {
        let mut words = Vec::new();
        if let Some(c) = counting.get()
            && c.left > 0
        {
            words.push(tr!("Recording starts in %1 s", c.left));
        } else if recording() {
            words.push(tr!("Recording the screen").to_owned());
        }
        if let Some(to) = casting() {
            words.push(tr!("Casting to %1", to));
        }
        if let Some(s) = sound.get()
            && !s.listening.is_empty()
        {
            words.push(tr!("%1 is using the microphone", s.listening.join(tr!(", "))));
        }
        if let Some(n) = net.get() {
            words.push(match (&n.wired, n.connected()) {
                (Some(_), _) => tr!("Wired network").to_owned(),
                (None, Some(w)) => w.ssid.clone(),
                (None, None) if n.wifi.is_some() && !n.wifi_on => tr!("Wi-Fi is off").to_owned(),
                _ => tr!("Not connected").to_owned(),
            });
            let vpn: Vec<&str> = n.active_wireguard().map(|w| w.name.as_str()).collect();
            if !vpn.is_empty() {
                words.push(tr!("VPN: %1", vpn.join(tr!(", "))));
            }
        }
        if let Some(b) = blue.get() {
            let joined: Vec<String> = b.joined().map(|d| d.name.clone()).collect();
            if !joined.is_empty() {
                words.push(joined.join(tr!(", ")));
            }
        }
        if let Some(s) = sound.get() {
            words.push(if s.muted {
                tr!("Muted").to_owned()
            } else {
                tr!("Volume %1%", (s.volume * 100.0).round())
            });
        }
        if let Some(p) = power.get()
            && p.battery.is_some()
        {
            words.push(tr!("Battery %1", battery_words(&p)));
        }
        words.join("\n")
    };
    compositor::close_overview_on(open);
    bar_button(move || open.get())
        .on_hover(move |over| hovered.set(over))
        .on_click(move |_| open.update(|o| *o = !*o))
        .popup(label(name_open, words))
        .popup(Popup::menu(open, move || panel::panel(open)).placement(Placement::AboveCentered))
        .child(show(
            move || left.get() > 0,
            move || {
                row()
                    .size(20.0, 20.0)
                    .center()
                    .radius(10.0)
                    .background(|| look().danger)
                    .child(
                        text(move || left.get().to_string())
                            .font_size(13.0)
                            .bold()
                            .color(Color::WHITE),
                    )
            },
        ))
        .child(show(dot, move || {
            icon(CIRCLE_DOT).size(16.0, 16.0).tint(move || {
                if open.get() {
                    look().selected_text
                } else {
                    look().danger
                }
            })
        }))
        .child(show(move || casting().is_some(), move || glyph(CAST)))
        .child(show(
            move || sound.with(|s| s.as_ref().is_some_and(|s| !s.listening.is_empty())),
            move || {
                icon(MIC).size(16.0, 16.0).tint(move || {
                    if open.get() {
                        look().selected_text
                    } else {
                        look().danger
                    }
                })
            },
        ))
        .child(dynamic(move || {
            net.get().filter(|n| n.there).map(|n| glyph(net_icon(&n)))
        }))
        .child(show(
            move || {
                net.with(|n| {
                    n.as_ref()
                        .is_some_and(|n| n.active_wireguard().next().is_some())
                })
            },
            move || glyph(SHIELD_CHECK),
        ))
        .child(show(
            move || {
                blue.with(|b| {
                    b.as_ref()
                        .is_some_and(|b| b.on() && b.joined().next().is_some())
                })
            },
            move || glyph(BLUETOOTH),
        ))
        .child(dynamic(move || {
            sound
                .get()
                .filter(|s| s.there)
                .map(|s| glyph(volume_icon(&s)))
        }))
        .child(dynamic(move || {
            let p = power.get()?;
            let g = glyph(battery_icon(&p)?);
            Some(if battery_low(&p) {
                g.tint(move || {
                    if open.get() {
                        look().selected_text
                    } else {
                        look().danger
                    }
                })
            } else {
                g
            })
        }))
}
