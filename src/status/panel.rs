//! The quick settings: what the status icons bring out, in a panel over
//! them. A tile each for the network, Bluetooth, Nearby Share, whether
//! notifications pop up, whether the desktop is dark (`mode` in
//! `oriel.desk`, as the settings window's Appearance page sets it), and
//! the power mode; how loud it is and how bright; and at the foot how
//! full the battery is, with a button for the settings window and one
//! for the ways out of the session; while the desktop's services are
//! there, a tile each for Nearby Share, casting the screen and recording
//! it. A press on the tile of the network, Bluetooth or a service, on the
//! arrow beside how loud, or on the power button, goes to a page of its
//! own, with an arrow to come back: the networks to join, the devices to
//! connect, the outputs to play through, the ways out (`crate::power`),
//! and the services' own (`super::pages`, `super::recording`).

use std::time::{Duration, Instant};

use super::services::{self, over};
use super::state::status;
use super::{battery_icon, battery_low, battery_words, settings, strength, volume_icon};
use super::{countdown, pages, recording};
use crate::config::{self, DESK};
use crate::lang::{Msg, msg, tr};
use crate::look::look;
use crate::machine::bluetooth::{connect, set_powered};
use crate::machine::network::{join, rescan, set_wifi, wireguard_down, wireguard_up};
use crate::machine::power::{backlight, set_brightness, set_profile};
use crate::machine::sound::{Kind, set_default, set_mute, set_volume};
use crate::notify;
use crate::parts::panel_box;
use oriel_ui::*;
use oriel_ui_lucide::{
    BELL_OFF, BLUETOOTH, BLUETOOTH_OFF, CAMERA, CAST, CHECK, CHEVRON_LEFT, CHEVRON_RIGHT,
    CIRCLE_DOT, CIRCLE_STOP, ETHERNET_PORT, GAUGE, Icon, LEAF, LOCK, MOON, POWER, ROCKET, SEND,
    SETTINGS, SHIELD, SHIELD_CHECK, SUN, WIFI, WIFI_OFF, icon,
};
use oriel_ui_widgets::{slider, switch};

/// How wide it is, on every page.
const WIDTH: f32 = 348.0;

/// How tall the main page is at least.
const MIN_HEIGHT: f32 = 340.0;

/// How a page of its own slides in over the main page, and back out.
const SLIDE: Curve = Curve::ms(240);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Main,
    Network,
    Bluetooth,
    Sound,
    Power,
    Share,
    Cast,
    Record,
}

pub fn panel(open: Signal<bool>) -> El<kind::Div> {
    // While the session is being left, it opens on the wait for that, and
    // while a recording is about to begin, on what calls that off.
    let page = signal(if crate::power::is_leaving() {
        Page::Power
    } else if countdown::now().with_untracked(Option::is_some) {
        Page::Record
    } else {
        Page::Main
    });
    // The page of its own last gone to, which stays while it slides back
    // out after the main page is asked for.
    let other = signal(page.get_untracked());
    effect(move || {
        let p = page.get();
        if p != Page::Main {
            other.set_if_changed(p);
        }
    });
    // How far the main page has gone out to the left, from 0 while it
    // shows to 1 while another does: the other comes in from the right as
    // far as this one goes. The page the panel opens on is there at once.
    let away = animate(
        move || if page.get() == Page::Main { 0.0 } else { 1.0 },
        SLIDE,
    );
    // The main page is always there, so that the panel is as tall as it
    // is on every page and going to one and back leaves it as it was.
    let main = main(page, open)
        .padding(12.0)
        .min_h(MIN_HEIGHT)
        .offset_x(move || -away.get() * WIDTH);
    let other_page = transition(
        move || page.get() != Page::Main,
        SLIDE,
        move |_| {
            col()
                .absolute()
                .top(0.0)
                .left(0.0)
                .right(0.0)
                .bottom(0.0)
                .padding(12.0)
                .offset_x(move || (1.0 - away.get()) * WIDTH)
                .child(choose(
                    move || other.get(),
                    move |p| {
                        match p {
                            Page::Main => return None,
                            Page::Network => network(page, open),
                            Page::Bluetooth => bluetooth(page, open),
                            Page::Sound => sound(page, open),
                            Page::Power => col()
                                .gap(10.0)
                                .child(heading(page, msg!("Power"), None))
                                .child(crate::power::ways(open)),
                            Page::Share => pages::share(page, open),
                            Page::Cast => pages::cast(page),
                            Page::Record => recording::page(page, open),
                        }
                        .grow()
                        .min_h(0.0)
                        .into()
                    },
                ))
        },
    );
    panel_box(
        col()
            .w(WIDTH)
            .clip()
            .color(move || look().menu_text)
            .child(main)
            .child(other_page),
    )
}

/// Something that is on or off: a round icon, what it is, and a few
/// words under that; on, the icon is filled with the accent.
fn tile(
    glyph: impl Fn() -> Icon + 'static,
    title: impl IntoValue<String>,
    detail: impl IntoValue<String>,
    on: impl Fn() -> bool + Copy + 'static,
    press: impl Fn() + 'static,
) -> El<kind::Div> {
    let glyph = memo(glyph);
    row()
        .h(52.0)
        .padding(Edges::x(10.0))
        .gap(10.0)
        .items_center()
        .radius(10.0)
        .background(move || look().button)
        .hover(|l| l.background(look().button_hover))
        .on_click(move |_| press())
        .child(
            div()
                .size(30.0, 30.0)
                .no_shrink()
                .radius(15.0)
                .center()
                .background(move || if on() { look().selected } else { look().button })
                .color(move || {
                    if on() {
                        look().selected_text
                    } else {
                        look().menu_text
                    }
                })
                .child(dynamic(move || {
                    icon(glyph.get()).size(16.0, 16.0).symbolic()
                })),
        )
        .child(
            col()
                .grow()
                .min_w(0.0)
                .child(
                    text(title)
                        .font_size(13.0)
                        .bold()
                        .nowrap()
                        .ellipsis(Ellipsis::End),
                )
                .child(
                    text(detail)
                        .font_size(11.0)
                        .color(move || look().card_dim)
                        .nowrap()
                        .ellipsis(Ellipsis::End),
                ),
        )
}

/// A slider with its icon before it.
fn level(
    glyph: impl Fn() -> Icon + 'static,
    value: impl Fn() -> f32 + 'static,
    moved: impl Fn(f32) + 'static,
) -> El<kind::Div> {
    let glyph = memo(glyph);
    row()
        .h(28.0)
        .gap(10.0)
        .items_center()
        .child(dynamic(move || {
            icon(glyph.get()).size(16.0, 16.0).symbolic()
        }))
        .child(slider(value).on_change(moved).el().grow())
}

pub fn small_button(glyph: Icon, press: impl Fn() + 'static) -> El<kind::Div> {
    div()
        .size(26.0, 26.0)
        .center()
        .radius(13.0)
        .hover(|l| l.background(look().button_hover))
        .on_click(move |_| press())
        .child(icon(glyph).size(14.0, 14.0).symbolic())
}

pub fn line() -> El<kind::Div> {
    div().h(1.0).background(move || look().menu_line)
}

/// A line that goes to the settings window, closing the panel.
pub fn to_settings(open: Signal<bool>, words: Msg, page: &'static str) -> El<kind::Div> {
    row()
        .h(26.0)
        .padding(Edges::x(6.0))
        .items_center()
        .radius(5.0)
        .hover(|l| l.background(look().selected).color(look().selected_text))
        .on_click(move |_| {
            open.set(false);
            settings(page);
        })
        .child(text(words.text()).font_size(13.0))
}

/// A page's top: the way back, its name, and a switch at its end.
pub fn heading(page: Signal<Page>, title: Msg, end: Option<El>) -> El<kind::Div> {
    row()
        .h(30.0)
        .gap(6.0)
        .items_center()
        .child(small_button(CHEVRON_LEFT, move || page.set(Page::Main)))
        .child(text(title.text()).font_size(14.0).bold().grow())
        .children(end)
}

/// A line of a list in a page: an icon, a name, a few words, and a mark
/// at its end while it is the one in use.
pub fn choice(
    glyph: Icon,
    name: String,
    detail: impl IntoValue<String> + 'static,
    on: impl Fn() -> bool + 'static,
    press: impl Fn() + 'static,
) -> El<kind::Div> {
    row()
        .min_h(34.0)
        .padding(Edges::x(6.0))
        .gap(10.0)
        .items_center()
        .radius(6.0)
        .hover(|l| l.background(look().button_hover))
        .on_click(move |_| press())
        .child(icon(glyph).size(16.0, 16.0).symbolic())
        .child(
            col()
                .grow()
                .min_w(0.0)
                .child(text(name).font_size(13.0).nowrap().ellipsis(Ellipsis::End))
                .children(match detail.into_value() {
                    Value::Static(d) if d.is_empty() => None,
                    d => Some(text(d).font_size(11.0).color(move || look().card_dim)),
                }),
        )
        .child(show(on, || icon(CHECK).size(14.0, 14.0).symbolic()))
}

fn main(page: Signal<Page>, open: Signal<bool>) -> El<kind::Div> {
    let s = status();
    let (net, blue, sound, power) = (
        s.net.clone(),
        s.blue.clone(),
        s.sound.clone(),
        s.power.clone(),
    );
    let (share, cast, record) = (
        services::share().status,
        services::cast(),
        services::record(),
    );
    let (n, b, so, p) = (net.shown, blue.shown, sound.shown, power.shown);
    let quiet = notify::quiet();
    let dark = || config::word(DESK, "mode").as_deref() == Some("dark");

    // The backlight says nothing when it changes: it is read while this
    // shows, and what the slider was moved to shows for a moment over it.
    let light = signal(backlight());
    let moved = signal(None::<(f32, Instant)>);
    spawn_local(async move {
        let mut tick = interval(Duration::from_secs(1));
        loop {
            tick.tick().await;
            light.set_if_changed(unblock(backlight).await);
        }
    });
    let brightness = move || {
        moved
            .get()
            .filter(|(_, at)| at.elapsed() < Duration::from_millis(1500))
            .map(|(v, _)| v)
            .unwrap_or_else(|| {
                light
                    .get()
                    .map_or(0.0, |(_, now, max)| now as f32 / max as f32)
            })
    };
    let set_brightness = move |v: f32| {
        let Some((device, _, max)) = light.get_untracked() else {
            return;
        };
        // Never all the way down: on some screens that is off.
        let v = v.clamp(0.01, 1.0);
        moved.set(Some((v, Instant::now())));
        let value = (v * max as f32).round() as u32;
        std::thread::spawn(move || {
            if let Err(e) = set_brightness(&device, value) {
                log::warn!("the backlight: {e}");
            }
        });
    };
    let volume_moved = signal(None::<(f32, Instant)>);
    let volume = move || {
        volume_moved
            .get()
            .filter(|(_, at)| at.elapsed() < Duration::from_millis(1500))
            .map(|(v, _)| v)
            .unwrap_or_else(|| {
                so.with(|s| {
                    s.as_ref()
                        .map_or(0.0, |s| if s.muted { 0.0 } else { s.volume })
                })
            })
    };
    let set_volume = {
        let sound = sound.clone();
        move |v: f32| {
            volume_moved.set(Some((v, Instant::now())));
            let Some(node) = so.with_untracked(|s| s.as_ref().and_then(|s| s.node.clone())) else {
                return;
            };
            sound.act(move || {
                set_volume(Kind::Sink, &node, v)?;
                crate::chime::volume_changed();
                Ok(())
            })
        }
    };

    let wired = move || n.with(|n| n.as_ref().is_some_and(|n| n.wired.is_some()));
    let net_on = move || {
        n.with(|n| {
            n.as_ref()
                .is_some_and(|n| n.wired.is_some() || (n.wifi.is_some() && n.wifi_on))
        })
    };
    let blue_on = move || b.with(|b| b.as_ref().is_some_and(|b| b.on()));
    let visible = move || share.with(|s| s.as_ref().is_some_and(|s| s["visibility"] != "hidden"));
    let casts = cast.jobs;
    // The device cast to, while one is.
    let casting = move || {
        casts.with(|c| {
            c.iter()
                .find(|c| !over(c))
                .and_then(|c| c["device"].as_str().map(str::to_owned))
        })
    };
    let recordings = record.jobs;
    let recording = move || recordings.with(|r| r.iter().any(|r| !over(r)));
    let profile = move || p.with(|p| p.as_ref().map(|p| p.profile.clone()).unwrap_or_default());

    let tiles = grid()
        .columns([Track::fr(1.0), Track::fr(1.0)])
        .gap(8.0)
        .child(show(
            move || n.with(|n| n.as_ref().is_some_and(|n| n.there)),
            move || {
                tile(
                    move || {
                        n.with(|n| match n {
                            Some(n) if n.wired.is_some() => ETHERNET_PORT,
                            Some(n) => n
                                .connected()
                                .map_or(if n.wifi_on { WIFI } else { WIFI_OFF }, |w| {
                                    strength(w.signal)
                                }),
                            None => WIFI_OFF,
                        })
                    },
                    move || if wired() { tr!("Wired network") } else { tr!("Wi-Fi") }.to_owned(),
                    move || {
                        n.with(|n| {
                            let Some(n) = n else {
                                return String::new();
                            };
                            let base = if let Some(l) = &n.wired {
                                l.connection.clone()
                            } else if !n.wifi_on {
                                tr!("Off").to_owned()
                            } else {
                                n.connected()
                                    .map_or_else(|| tr!("Not connected").to_owned(), |w| w.ssid.clone())
                            };
                            if n.active_wireguard().next().is_some() {
                                if base.is_empty() {
                                    "VPN".to_owned()
                                } else {
                                    format!("{base} · VPN")
                                }
                            } else {
                                base
                            }
                        })
                    },
                    net_on,
                    move || page.set(Page::Network),
                )
            },
        ))
        .child(show(
            move || b.with(|b| b.as_ref().is_some_and(|b| b.adapter.is_some())),
            move || {
                tile(
                    move || if blue_on() { BLUETOOTH } else { BLUETOOTH_OFF },
                    tr!("Bluetooth"),
                    move || {
                        b.with(|b| {
                            let Some(b) = b.as_ref().filter(|b| b.on()) else {
                                return tr!("Off").to_owned();
                            };
                            let joined: Vec<&str> = b.joined().map(|d| d.name.as_str()).collect();
                            if joined.is_empty() {
                                tr!("On").to_owned()
                            } else {
                                joined.join(tr!(", "))
                            }
                        })
                    },
                    blue_on,
                    move || page.set(Page::Bluetooth),
                )
            },
        ))
        .child(show(
            move || share.with(Option::is_some),
            move || {
                tile(
                    || SEND,
                    tr!("Nearby Share"),
                    move || if visible() { tr!("Visible") } else { tr!("Hidden") }.to_owned(),
                    visible,
                    move || page.set(Page::Share),
                )
            },
        ))
        .child(show(
            move || cast.status.with(Option::is_some),
            move || {
                tile(
                    || CAST,
                    tr!("Screen Cast"),
                    move || casting().unwrap_or_else(|| tr!("Off").to_owned()),
                    move || casting().is_some(),
                    move || page.set(Page::Cast),
                )
            },
        ))
        .child(show(
            move || record.status.with(Option::is_some),
            move || {
                let counting = countdown::now();
                let on = move || recording() || counting.with(Option::is_some);
                tile(
                    move || if on() { CIRCLE_STOP } else { CIRCLE_DOT },
                    tr!("Recorder"),
                    move || {
                        match counting.get() {
                            _ if recording() => tr!("Recording"),
                            Some(_) => tr!("Starting…"),
                            None => tr!("Off"),
                        }
                        .to_owned()
                    },
                    on,
                    move || page.set(Page::Record),
                )
            },
        ))
        .child(tile(
            || BELL_OFF,
            tr!("Do Not Disturb"),
            move || if quiet.get() { tr!("On") } else { tr!("Off") }.to_owned(),
            move || quiet.get(),
            move || notify::set_quiet(!quiet.get_untracked()),
        ))
        .child(tile(
            || MOON,
            tr!("Dark Mode"),
            move || if dark() { tr!("On") } else { tr!("Off") }.to_owned(),
            dark,
            move || {
                let mode = if untrack(dark) { "light" } else { "dark" };
                config::set(DESK, "mode", mode.into())
            },
        ))
        .child(show(
            move || p.with(|p| p.as_ref().is_some_and(|p| !p.profiles.is_empty())),
            move || {
                let power = power.clone();
                tile(
                    move || match profile().as_str() {
                        "power-saver" => LEAF,
                        "performance" => ROCKET,
                        _ => GAUGE,
                    },
                    tr!("Power mode"),
                    move || {
                        match profile().as_str() {
                            "power-saver" => tr!("Power saver"),
                            "performance" => tr!("Performance"),
                            _ => tr!("Balanced"),
                        }
                        .to_owned()
                    },
                    || false,
                    // A press turns it to the next way.
                    move || {
                        let Some(pw) = p.get_untracked() else { return };
                        let at = pw
                            .profiles
                            .iter()
                            .position(|x| *x == pw.profile)
                            .unwrap_or(0);
                        let next = pw.profiles[(at + 1) % pw.profiles.len()].clone();
                        power.act(move || set_profile(&next))
                    },
                )
            },
        ));

    col()
        .gap(10.0)
        .child(tiles)
        .child(show(
            move || so.with(|s| s.as_ref().is_some_and(|s| s.there)),
            move || {
                let set_volume = set_volume.clone();
                row()
                    .gap(4.0)
                    .items_center()
                    .child(
                        level(
                            move || {
                                so.get()
                                    .map_or(oriel_ui_lucide::VOLUME_X, |s| volume_icon(&s))
                            },
                            volume,
                            set_volume,
                        )
                        .grow(),
                    )
                    .child(small_button(CHEVRON_RIGHT, move || page.set(Page::Sound)))
            },
        ))
        .child(show(
            move || light.with(Option::is_some),
            move || {
                level(|| SUN, brightness, set_brightness).margin(Edges::new(0.0, 30.0, 0.0, 0.0))
            },
        ))
        .child(line())
        // How full the battery is, when there is one, and the buttons.
        .child(
            row()
                .gap(4.0)
                .items_center()
                .child(
                    row()
                        .grow()
                        .min_w(0.0)
                        .gap(10.0)
                        .items_center()
                        .child(dynamic(move || {
                            let p = p.get()?;
                            let g = icon(battery_icon(&p)?).size(16.0, 16.0).symbolic();
                            Some(if battery_low(&p) {
                                g.tint(move || look().danger)
                            } else {
                                g
                            })
                        }))
                        .child(
                            text(move || p.get().map(|p| battery_words(&p)).unwrap_or_default())
                                .font_size(13.0)
                                .color(move || look().card_dim)
                                .nowrap()
                                .ellipsis(Ellipsis::End),
                        ),
                )
                .child(small_button(CAMERA, move || {
                    open.set(false);
                    crate::screenshot::choose_after_close();
                }))
                .child(small_button(SETTINGS, move || {
                    open.set(false);
                    settings("network");
                }))
                .child(small_button(POWER, move || page.set(Page::Power))),
        )
}

fn network(page: Signal<Page>, open: Signal<bool>) -> El<kind::Div> {
    let net = status().net;
    let n = net.shown;
    // The networks are looked for again while this shows.
    {
        let net = net.clone();
        spawn_local(async move {
            loop {
                let device = n.with_untracked(|n| {
                    n.as_ref()
                        .and_then(|n| n.wifi.as_ref().map(|w| w.device.clone()))
                });
                if let Some(device) = device {
                    let _ = unblock(move || rescan(&device)).await;
                }
                net.again();
                sleep(Duration::from_secs(10)).await;
            }
        });
    }
    let has_wifi = move || n.with(|n| n.as_ref().is_some_and(|n| n.wifi.is_some()));
    let wifi_on = move || n.with(|n| n.as_ref().is_some_and(|n| n.wifi_on));
    let toggle = {
        let net = net.clone();
        move |on: bool| net.act(move || set_wifi(on))
    };
    let list = memo(move || n.with(|n| n.as_ref().map(|n| n.networks.clone()).unwrap_or_default()));
    let wg_list = memo(move || {
        n.with(|n| n.as_ref().map(|n| n.wireguard.clone()).unwrap_or_default())
    });
    let net2 = net.clone();
    let net3 = net.clone();
    col()
        .gap(6.0)
        .child(heading(
            page,
            msg!("Wi-Fi"),
            Some(
                dynamic(move || has_wifi().then(|| switch(wifi_on).on_change(toggle.clone()).el()))
                    .any(),
            ),
        ))
        .child(show(
            move || n.with(|n| n.as_ref().is_some_and(|n| n.wired.is_some())),
            move || {
                choice(
                    ETHERNET_PORT,
                    tr!("Wired network").to_owned(),
                    move || {
                        n.with(|n| {
                            n.as_ref()
                                .and_then(|n| n.wired.as_ref())
                                .map(|l| l.connection.clone())
                                .unwrap_or_default()
                        })
                    },
                    || true,
                    || {},
                )
            },
        ))
        .child(show(wifi_on, move || {
            let net = net2.clone();
            scroll().max_h(300.0).child(
                col().child(
                    for_each(
                        // The one joined first, then the strongest.
                        move || {
                            let mut all = list.get();
                            all.sort_by_key(|w| !w.connected);
                            all.truncate(12);
                            all
                        },
                        |w| format!("{}:{}:{}:{}", w.ssid, w.connected, w.known(), w.signal / 25),
                        move |w| {
                            let net = net.clone();
                            let connected = w.connected;
                            let detail = if connected {
                                tr!("Connected")
                            } else if w.known() {
                                tr!("Saved")
                            } else if w.secured {
                                tr!("Secured")
                            } else {
                                tr!("Not secured")
                            };
                            let glyph = if w.secured && !w.known() && !connected {
                                LOCK
                            } else {
                                strength(w.signal)
                            };
                            choice(
                                glyph,
                                w.ssid.clone(),
                                detail,
                                move || connected,
                                move || {
                                    if connected {
                                        return;
                                    }
                                    if w.secured && !w.known() {
                                        // Its password is asked for in the settings.
                                        open.set(false);
                                        settings("network");
                                        return;
                                    }
                                    let device = n.with_untracked(|n| {
                                        n.as_ref()
                                            .and_then(|n| n.wifi.as_ref().map(|l| l.device.clone()))
                                    });
                                    if let Some(device) = device {
                                        let w = w.clone();
                                        net.act(move || join(&device, &w, None));
                                    }
                                },
                            )
                        },
                    )
                    .fallback(|| {
                        text(tr!("Looking for networks…"))
                            .font_size(13.0)
                            .color(move || look().card_dim)
                    }),
                ),
            )
        }))
        .child(show(
            move || wg_list.with(|w| !w.is_empty()),
            move || {
                let net = net3.clone();
                col()
                    .gap(4.0)
                    .child(line())
                    .child(
                        text(tr!("WireGuard VPN"))
                            .font_size(12.0)
                            .color(move || look().card_dim)
                            .padding(Edges::from((2.0, 10.0))),
                    )
                    .child(for_each(
                        move || wg_list.get(),
                        |w| format!("{}:{}:{}:{}", w.settings, w.name, w.connected, w.connecting),
                        move |w| {
                            let net = net.clone();
                            let connected = w.connected;
                            let connecting = w.connecting;
                            let detail = if connected {
                                tr!("Connected").to_owned()
                            } else if connecting {
                                tr!("Connecting…").to_owned()
                            } else if !w.endpoint.is_empty() {
                                w.endpoint.clone()
                            } else {
                                tr!("Disconnected").to_owned()
                            };
                            let settings_path = w.settings.clone();
                            let active_path = w.active.clone();
                            choice(
                                if connected { SHIELD_CHECK } else { SHIELD },
                                w.name.clone(),
                                detail,
                                move || connected,
                                move || {
                                    if connected || connecting {
                                        if let Some(a) = active_path.clone() {
                                            net.act(move || wireguard_down(&a));
                                        }
                                    } else {
                                        let s = settings_path.clone();
                                        net.act(move || wireguard_up(&s));
                                    }
                                },
                            )
                        },
                    ))
            },
        ))
        .child(line())
        .child(to_settings(open, msg!("Network Settings…"), "network"))
}

fn bluetooth(page: Signal<Page>, open: Signal<bool>) -> El<kind::Div> {
    let blue = status().blue;
    let b = blue.shown;
    let on = move || b.with(|b| b.as_ref().is_some_and(|b| b.on()));
    let toggle = {
        let blue = blue.clone();
        move |v: bool| {
            let Some(a) = b.get_untracked().and_then(|b| b.adapter) else {
                return;
            };
            blue.act(move || set_powered(&a.path, v))
        }
    };
    let list = memo(move || b.with(|b| b.as_ref().map(|b| b.devices.clone()).unwrap_or_default()));
    col()
        .gap(6.0)
        .child(heading(
            page,
            msg!("Bluetooth"),
            Some(switch(on).on_change(toggle).el().any()),
        ))
        .child(show(on, move || {
            let blue = blue.clone();
            scroll().max_h(300.0).child(
                col().child(
                    for_each(
                        move || list.get(),
                        |d| format!("{}:{}:{:?}", d.path, d.connected, d.battery),
                        move |d| {
                            let blue = blue.clone();
                            let connected = d.connected;
                            let detail = match (connected, d.battery) {
                                (true, Some(level)) => format!("{} · {level}%", tr!("Connected")),
                                (true, None) => tr!("Connected").to_owned(),
                                _ => tr!("Not connected").to_owned(),
                            };
                            choice(
                                BLUETOOTH,
                                d.name.clone(),
                                detail,
                                move || connected,
                                move || {
                                    let path = d.path.clone();
                                    blue.act(move || connect(&path, !connected))
                                },
                            )
                        },
                    )
                    .fallback(|| {
                        text(tr!("No paired devices"))
                            .font_size(13.0)
                            .color(move || look().card_dim)
                    }),
                ),
            )
        }))
        .child(line())
        .child(to_settings(open, msg!("Bluetooth Settings…"), "bluetooth"))
}

fn sound(page: Signal<Page>, open: Signal<bool>) -> El<kind::Div> {
    let sound = status().sound;
    let so = sound.shown;
    let list = memo(move || so.with(|s| s.as_ref().map(|s| s.outputs.clone()).unwrap_or_default()));
    let muted = move || so.with(|s| s.as_ref().is_some_and(|s| s.muted));
    let mute = {
        let sound = sound.clone();
        move |v: bool| {
            if let Some(node) = so.with_untracked(|s| s.as_ref().and_then(|s| s.node.clone())) {
                sound.act(move || set_mute(Kind::Sink, &node, v))
            }
        }
    };
    col()
        .gap(6.0)
        .child(heading(page, msg!("Sound"), None))
        .child(
            row()
                .h(30.0)
                .padding(Edges::x(6.0))
                .items_center()
                .child(text(tr!("Mute")).font_size(13.0).grow())
                .child(switch(muted).on_change(mute)),
        )
        .child(line())
        .child(
            text(tr!("Output"))
                .font_size(11.0)
                .bold()
                .color(move || look().card_dim)
                .padding(Edges::x(6.0)),
        )
        .child(for_each(
            move || list.get(),
            // Made again when a jack is plugged in or out.
            |o| (o.id.clone(), o.headphones),
            move |o| {
                let sound = sound.clone();
                let id = o.id.clone();
                let on = move || so.with(|s| s.as_ref().is_some_and(|s| s.output == id));
                choice(
                    if o.headphones {
                        oriel_ui_lucide::HEADPHONES
                    } else {
                        oriel_ui_lucide::VOLUME_2
                    },
                    o.name.clone(),
                    "",
                    on,
                    move || {
                        let id = o.id.clone();
                        sound.act(move || set_default(Kind::Sink, &id))
                    },
                )
            },
        ))
        .child(line())
        .child(to_settings(open, msg!("Sound Settings…"), "sound"))
}
