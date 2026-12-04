//! The network, as NetworkManager has it (`crate::machine::network`):
//! Wi-Fi on or off, what is connected, and the networks there are to
//! join, a password asked for in the row of one that wants it; the
//! page of what is connected, with what there is to know of it, how it
//! comes by its IPv4 addresses (from the network or as typed), and
//! forgetting it; and WireGuard VPN tunnels (toggling, details, and
//! importing `.conf` files). Asked again every two seconds while the
//! page shows, and the networks looked for again every fifteen.

use std::cell::RefCell;
use std::time::Duration;

use oriel_ui::*;
use oriel_ui_lucide::{
    ETHERNET_PORT, Icon, PLUS, SHIELD, SHIELD_CHECK, TRASH, WIFI, WIFI_HIGH, WIFI_LOW, WIFI_ZERO,
};
use oriel_ui_widgets::*;

use crate::kit::{
    self, by, card, confirm_button, crumbs, fact, form_crumbs, icon_button, line, section,
    segmented,
};
use crate::lang::{msg, tr};
use crate::machine::chooser;
use crate::machine::network::{
    self, Details, Link, Net, Wifi as Network, WireGuard, WireGuardDetails,
};
use crate::system::poll;

fn strength(signal: u32) -> Icon {
    match signal {
        75.. => WIFI,
        50.. => WIFI_HIGH,
        25.. => WIFI_LOW,
        _ => WIFI_ZERO,
    }
}

/// Which page shows: the list, a network's, its addresses, a WireGuard
/// tunnel's page, or importing a WireGuard config.
#[derive(Clone, PartialEq)]
enum Open {
    List,
    /// A Wi-Fi network by its name, or the wired one (`None`).
    One(Option<String>),
    Addresses(Option<String>),
    /// A WireGuard VPN tunnel, by its saved connection path.
    WireGuard(String),
    ImportWireGuard,
}

pub fn page() -> El {
    let (known, again) = poll(Duration::from_secs(2), network::read);
    let get = move || known.get().unwrap_or_default();
    // The networks are looked for again every so often while shown.
    spawn_local(async move {
        loop {
            if let Some(wifi) = known.with_untracked(|k| k.as_ref().and_then(|k| k.wifi.clone())) {
                let _ = unblock(move || network::rescan(&wifi.device)).await;
            }
            sleep(Duration::from_secs(15)).await;
        }
    });
    let open = signal(Open::List);
    // A network no longer connected, or a deleted tunnel, has no page to show.
    effect(move || {
        let n = get();
        let gone = match open.get() {
            Open::One(Some(s)) | Open::Addresses(Some(s)) => {
                !n.networks.iter().any(|w| w.ssid == s && w.connected)
            }
            Open::One(None) | Open::Addresses(None) => n.wired.is_none(),
            Open::WireGuard(path) => !n.wireguard.iter().any(|w| w.settings == path),
            Open::List | Open::ImportWireGuard => false,
        };
        if gone && known.with(Option::is_some) {
            open.set(Open::List);
        }
    });
    // What showed before, whose row in what shows now has the focus.
    let before = RefCell::new(Open::List);
    div()
        .child(dynamic(move || {
            match (open.get(), before.replace(open.get())) {
                (Open::List, was) => list(known, again, open, was).any(),
                (Open::One(which), was) => {
                    let back = matches!(was, Open::Addresses(_));
                    one(get, which, open, again, back).any()
                }
                (Open::Addresses(which), _) => addresses(get, which, open, again).any(),
                (Open::WireGuard(path), _) => wireguard_one(get, path, open, again).any(),
                (Open::ImportWireGuard, _) => import_wireguard(open, again).any(),
            }
        }))
        .any()
}

/// The list, come to from the page `was`, whose row has the focus.
fn list(
    known: Signal<Option<Net>>,
    again: Signal<u32>,
    open: Signal<Open>,
    was: Open,
) -> El<kind::Div> {
    // Only as it is made: a row that comes later takes the focus from
    // nothing.
    let was = signal(Some(match was {
        Open::Addresses(which) => Open::One(which),
        other => other,
    }));
    let from = move |row: Open, l: kit::Line| match was.with_untracked(|w| *w == Some(row)) {
        true => l.autofocus(),
        false => l,
    };
    let get = move || known.get().unwrap_or_default();
    // The network asking for its password in its row, the one that would
    // not be joined, the one being joined, and whether all show.
    let asking = signal(None::<String>);
    let failed = signal(None::<String>);
    let joining = signal(None::<String>);
    let all = signal(false);
    const FEW: usize = 8;
    let join = move |w: Network, password: Option<String>| {
        let Some(wifi) = known.with_untracked(|k| k.as_ref().and_then(|k| k.wifi.clone())) else {
            return;
        };
        let ssid = w.ssid.clone();
        joining.set(Some(ssid.clone()));
        failed.set(None);
        background(
            move || network::join(&wifi.device, &w, password.as_deref()),
            move |r| {
                joining.set(None);
                match r {
                    Ok(_) => asking.set(None),
                    Err(_) => {
                        failed.set(Some(ssid.clone()));
                        asking.set(Some(ssid));
                    }
                }
                again.update(|n| *n += 1);
            },
        );
    };
    let detail = move |w: &Network| {
        if failed.get().as_deref() == Some(w.ssid.as_str()) {
            return tr!("Could not connect").to_owned();
        }
        if joining.get().as_deref() == Some(w.ssid.as_str()) {
            return tr!("Connecting…").to_owned();
        }
        let mut words = Vec::new();
        if w.connected {
            words.push(tr!("Connected"));
        } else if w.known() {
            words.push(tr!("Saved"));
        }
        words.push(if w.secured {
            tr!("Secured")
        } else {
            tr!("wifi" | "Open")
        });
        words.join(" · ")
    };
    let connected = move || get().networks.into_iter().find(|w| w.connected);
    let available = memo(move || {
        let mut n: Vec<Network> = get()
            .networks
            .into_iter()
            .filter(|w| !w.connected)
            .collect();
        if !all.get() {
            n.truncate(FEW);
        }
        n
    });
    let wg_list = memo(move || get().wireguard);
    let wg_busy = signal(None::<String>);
    let wg_failed = signal(None::<(String, String)>);

    let page = kit::page()
        .child(show(
            move || known.with(|k| k.as_ref().is_some_and(|k| !k.there)),
            || {
                kit::notice(
                    tr!("NetworkManager is not running"),
                    tr!("Networks can be neither seen nor joined without it"),
                )
            },
        ))
        .child(section("").child(card().child(choose(
            move || get().wifi.is_none(),
            move |none| {
                if none {
                    return line(tr!("Wi-Fi")).desc(tr!("No Wi-Fi adapter")).el();
                }
                line(tr!("Wi-Fi"))
                    .desc(move || {
                        let n = get();
                        if !n.wifi_on {
                            tr!("Off").to_owned()
                        } else if let Some(w) = n.networks.iter().find(|w| w.connected) {
                            tr!("Connected to %1", w.ssid)
                        } else {
                            tr!("On, not connected").to_owned()
                        }
                    })
                    .trailing(switch(move || get().wifi_on).on_change(move |on| {
                        background(
                            move || network::set_wifi(on),
                            move |_| again.update(|n| *n += 1),
                        )
                    }))
                    .el()
            },
        ))))
        .child(show(
            move || get().wired.is_some() || connected().is_some(),
            move || {
                section(tr!("Connected")).child(
                    card()
                        .child(show(
                            move || get().wired.is_some(),
                            move || {
                                let l = line(tr!("Wired network"))
                                    .icon(ETHERNET_PORT)
                                    .desc(move || {
                                        format!(
                                            "{} · {}",
                                            tr!("Connected"),
                                            get().wired.map(|l| l.interface).unwrap_or_default()
                                        )
                                    })
                                    .link("", move || open.set(Open::One(None)));
                                from(Open::One(None), l).el()
                            },
                        ))
                        .child(choose(
                            move || connected().map(|w| w.ssid),
                            move |ssid| {
                                ssid.and_then(|s| untrack(connected).filter(|w| w.ssid == s))
                                    .map(|w| {
                                        let ssid = w.ssid.clone();
                                        let w2 = w.clone();
                                        let row = Open::One(Some(ssid.clone()));
                                        let l = line(w.ssid.clone())
                                            .icon_by(move || {
                                                strength(connected().map_or(0, |w| w.signal))
                                            })
                                            .desc(move || detail(&w2))
                                            .link("", move || {
                                                open.set(Open::One(Some(ssid.clone())))
                                            });
                                        from(row, l).el()
                                    })
                            },
                        )),
                )
            },
        ))
        .child(show(
            move || get().wifi.is_some() && get().wifi_on,
            move || {
                section(tr!("Available networks")).child(
                    card()
                        .child(
                            for_each(
                                move || available.get(),
                                |w: &Network| w.ssid.clone(),
                                move |w| {
                                    let ssid = w.ssid.clone();
                                    // As it is now: the row stays, with
                                    // what is typed in it, while the
                                    // signal comes and goes.
                                    let now = memo(move || {
                                        available
                                            .with(|a| a.iter().find(|x| x.ssid == w.ssid).cloned())
                                            .unwrap_or_else(|| w.clone())
                                    });
                                    let is_open = {
                                        let s = ssid.clone();
                                        move || asking.get().as_deref() == Some(s.as_str())
                                    };
                                    let wrong = {
                                        let s = ssid.clone();
                                        move || failed.get().as_deref() == Some(s.as_str())
                                    };
                                    let press = {
                                        move || {
                                            let w = now.get_untracked();
                                            if w.secured
                                                && (!w.known()
                                                    || failed.get_untracked().as_deref()
                                                        == Some(w.ssid.as_str()))
                                            {
                                                let now = asking.get_untracked();
                                                asking.set(
                                                    if now.as_deref() == Some(w.ssid.as_str()) {
                                                        None
                                                    } else {
                                                        Some(w.ssid.clone())
                                                    },
                                                );
                                            } else {
                                                join(w.clone(), None);
                                            }
                                        }
                                    };
                                    let typed = signal(String::new());
                                    let send = move || {
                                        let p = typed.get_untracked();
                                        if !p.is_empty() {
                                            join(now.get_untracked(), Some(p))
                                        }
                                    };
                                    let wrong2 = wrong.clone();
                                    line(ssid)
                                        .icon_by(move || strength(now.with(|w| w.signal)))
                                        .desc_colored(
                                            move || now.with(detail),
                                            move || {
                                                if wrong() {
                                                    kit::look().danger
                                                } else {
                                                    kit::look().text2
                                                }
                                            },
                                        )
                                        .on_click(press)
                                        .below_when(is_open.clone(), move || {
                                            let wrong2 = wrong2.clone();
                                            col()
                                                .gap(6.0)
                                                .child(
                                                    row()
                                                        .gap(8.0)
                                                        .items_center()
                                                        .child(
                                                            text_field(typed)
                                                                .autofocus()
                                                                .password(true)
                                                                .placeholder(tr!("Password"))
                                                                .on_change(move |v| typed.set(v))
                                                                .on_submit(send)
                                                                .el()
                                                                .w(240.0),
                                                        )
                                                        .child(
                                                            button(move || {
                                                                if joining.get().is_some() {
                                                                    tr!("Connecting…")
                                                                } else {
                                                                    tr!("Connect")
                                                                }
                                                                .to_owned()
                                                            })
                                                            .primary()
                                                            .disabled(move || {
                                                                joining.get().is_some()
                                                                    || typed.with(String::is_empty)
                                                            })
                                                            .on_click(send),
                                                        ),
                                                )
                                                .child(show(wrong2, || {
                                                    text(tr!("Check the password and try again"))
                                                        .font_size(12.0)
                                                        .color(by(|l| l.danger))
                                                }))
                                                .any()
                                        })
                                        .on_close(move || asking.set(None))
                                        .trailing(show(
                                            move || now.with(Network::known),
                                            move || {
                                                icon_button(TRASH, msg!("Forget"), move || {
                                                    let Some(s) = now.get_untracked().saved else {
                                                        return;
                                                    };
                                                    background(
                                                        move || network::forget(&s),
                                                        move |_| again.update(|n| *n += 1),
                                                    )
                                                })
                                            },
                                        ))
                                        .el()
                                },
                            )
                            .fallback(|| line(tr!("Looking for networks…")).el()),
                        )
                        .child(show(
                            move || {
                                !all.get()
                                    && get().networks.iter().filter(|w| !w.connected).count() > FEW
                            },
                            move || {
                                line(move || {
                                    tr!(
                                        "Show all (%1)",
                                        get()
                                            .networks
                                            .iter()
                                            .filter(|w| !w.connected)
                                            .count()
                                            .to_string(),
                                    )
                                })
                                .on_click(move || all.set(true))
                                .el()
                            },
                        )),
                )
            },
        ))
        .child(show(
            move || get().there,
            move || {
                section(tr!("WireGuard VPN")).child(
                    card()
                        .child(for_each(
                            move || wg_list.get(),
                            |w: &WireGuard| w.settings.clone(),
                            move |w| {
                                let settings_path = w.settings.clone();
                                let settings_toggle = w.settings.clone();
                                let settings_desc = w.settings.clone();
                                let settings_err = w.settings.clone();
                                let settings_busy = w.settings.clone();
                                // As it is now.
                                let now = memo(move || {
                                    wg_list
                                        .with(|a| {
                                            a.iter().find(|x| x.settings == w.settings).cloned()
                                        })
                                        .unwrap_or_else(|| w.clone())
                                });
                                let is_connected = move || now.with(|w| w.connected);
                                let err_here = move || {
                                    wg_failed.with(|f| {
                                        f.as_ref()
                                            .filter(|(p, _)| p == &settings_err)
                                            .map(|(_, e)| e.clone())
                                    })
                                };
                                let err_here2 = err_here.clone();
                                let busy_here = move || {
                                    now.with(|w| w.connecting)
                                        || wg_busy
                                            .with(|b| b.as_deref() == Some(settings_busy.as_str()))
                                };
                                let row = Open::WireGuard(settings_path.clone());
                                let l = line(move || now.with(|w| w.name.clone()))
                                    .icon_by(
                                        move || {
                                            if is_connected() { SHIELD_CHECK } else { SHIELD }
                                        },
                                    )
                                    .desc_colored(
                                        move || {
                                            if let Some(e) = err_here() {
                                                return e;
                                            }
                                            if wg_busy.with(|b| {
                                                b.as_deref() == Some(settings_desc.as_str())
                                            }) {
                                                return if is_connected() {
                                                    tr!("Disconnecting…")
                                                } else {
                                                    tr!("Connecting…")
                                                }
                                                .to_owned();
                                            }
                                            let w = now.get();
                                            if w.connecting {
                                                return tr!("Connecting…").to_owned();
                                            }
                                            if w.connected {
                                                if w.interface.is_empty() {
                                                    tr!("Connected").to_owned()
                                                } else {
                                                    format!(
                                                        "{} · {}",
                                                        tr!("Connected"),
                                                        w.interface
                                                    )
                                                }
                                            } else if !w.endpoint.is_empty() {
                                                w.endpoint
                                            } else {
                                                tr!("Disconnected").to_owned()
                                            }
                                        },
                                        move || {
                                            if err_here2().is_some() {
                                                kit::look().danger
                                            } else {
                                                kit::look().text2
                                            }
                                        },
                                    )
                                    .trailing(switch(is_connected).disabled(busy_here).on_change(
                                        move |on| {
                                            let s = settings_toggle.clone();
                                            let active = now.get_untracked().active;
                                            wg_busy.set(Some(s.clone()));
                                            wg_failed.set(None);
                                            let s_err = s.clone();
                                            background(
                                                move || {
                                                    if on {
                                                        network::wireguard_up(&s)
                                                    } else if let Some(a) = active {
                                                        network::wireguard_down(&a)
                                                    } else {
                                                        Ok(())
                                                    }
                                                },
                                                move |r| {
                                                    wg_busy.set(None);
                                                    if let Err(e) = r {
                                                        wg_failed.set(Some((s_err, e)));
                                                    }
                                                    again.update(|n| *n += 1);
                                                },
                                            );
                                        },
                                    ))
                                    .link("", move || {
                                        open.set(Open::WireGuard(settings_path.clone()))
                                    });
                                from(row, l).el()
                            },
                        ))
                        .child(from(
                            Open::ImportWireGuard,
                            line(tr!("Import WireGuard config…"))
                                .icon(PLUS)
                                .link("", move || open.set(Open::ImportWireGuard)),
                        )),
                )
            },
        ));
    was.set(None);
    page
}

/// What the page of one network is about: its device, and the
/// connection it is on.
fn target(n: &Net, which: &Option<String>) -> Link {
    match which {
        Some(_) => n.wifi.clone(),
        None => n.wired.clone(),
    }
    .unwrap_or_default()
}

fn one(
    get: impl Fn() -> Net + Copy + 'static,
    which: Option<String>,
    open: Signal<Open>,
    again: Signal<u32>,
    back: bool,
) -> El<kind::Div> {
    let n = untrack(get);
    let link = target(&n, &which);
    let found = signal(Details::default());
    {
        let link = link.clone();
        background(move || network::details(&link), move |x| found.set(x));
    }
    let title = which
        .clone()
        .unwrap_or_else(|| tr!("Wired network").to_owned());
    let network = which
        .as_ref()
        .and_then(|s| n.networks.iter().find(|w| &w.ssid == s).cloned());
    let leaving = signal(false);
    let disconnect = {
        let device = link.device.clone();
        move || {
            leaving.set(true);
            let d = device.clone();
            background(
                move || network::disconnect(&d),
                move |_| again.update(|n| *n += 1),
            );
        }
    };
    let said = move |k: fn(&Details) -> &String| move || found.with(|d| k(d).clone());
    let mut p = kit::page()
        .child(crumbs(vec![
            (
                tr!("Network").to_owned(),
                Some(Box::new(move || open.set(Open::List))),
            ),
            (title.clone(), None),
        ]))
        .child(
            card().child(
                line(title.clone())
                    .icon(
                        network
                            .as_ref()
                            .map_or(ETHERNET_PORT, |w| strength(w.signal)),
                    )
                    .desc(move || {
                        if leaving.get() {
                            tr!("Disconnecting…")
                        } else {
                            tr!("Connected")
                        }
                        .to_owned()
                    })
                    .trailing(
                        button(tr!("Disconnect"))
                            .disabled(move || leaving.get())
                            .on_click(disconnect),
                    ),
            ),
        );
    if let Some(w) = &network {
        p = p.child(
            section(tr!("Connection")).child(
                card()
                    .child(fact(tr!("Signal strength"), format!("{}%", w.signal)))
                    .child(fact(
                        tr!("Security"),
                        if w.secured {
                            w.security.clone()
                        } else {
                            tr!("wifi" | "Open").to_owned()
                        },
                    )),
            ),
        );
    }
    let which2 = which.clone();
    p = p
        .child(
            section(tr!("Addresses")).child(
                card()
                    .child(fact(tr!("IPv4 address"), said(|d| &d.ipv4)))
                    .child(fact(tr!("Gateway"), said(|d| &d.gateway)))
                    .child(fact("DNS", said(|d| &d.dns)))
                    .child(fact(tr!("IPv6 address"), said(|d| &d.ipv6)))
                    .child({
                        let l = line(tr!("IP settings"))
                            .disabled(link.settings.is_empty())
                            .link(
                                move || {
                                    match found.with(|d| d.method.clone()).as_str() {
                                        "manual" => tr!("Manual"),
                                        "auto" => tr!("Automatic"),
                                        _ => "",
                                    }
                                    .to_owned()
                                },
                                move || open.set(Open::Addresses(which2.clone())),
                            );
                        if back { l.autofocus() } else { l }
                    }),
            ),
        )
        .child(
            section(tr!("Hardware")).child(
                card()
                    .child(fact(tr!("Adapter"), link.interface.clone()))
                    .child(fact(tr!("Hardware address"), said(|d| &d.hardware))),
            ),
        );
    if let Some(saved) = network.as_ref().and_then(|w| w.saved.clone()) {
        p = p.child(
            section("").child(
                card().child(
                    line(tr!("Forget this network"))
                        .desc(tr!("Its password is removed from this computer, and it is not joined by itself again"))
                        .trailing(confirm_button(msg!("Forget"), msg!("Joining it again asks for its password."), msg!("Forget"), true, {
                            let saved = signal(saved);
                            move || {
                                let s = saved.get_untracked();
                                background(
                                    move || network::forget(&s),
                                    move |_| {
                                        open.set(Open::List);
                                        again.update(|n| *n += 1)
                                    },
                                )
                            }
                        })),
                ),
            ),
        );
    }
    p
}

/// How a connection comes by its IPv4 addresses: from the network, with
/// what that gave shown, or as typed; applied all at once, and the
/// connection brought up again with it.
fn addresses(
    get: impl Fn() -> Net + Copy + 'static,
    which: Option<String>,
    open: Signal<Open>,
    again: Signal<u32>,
) -> El<kind::Div> {
    let n = untrack(get);
    let link = target(&n, &which);
    let title = which
        .clone()
        .unwrap_or_else(|| tr!("Wired network").to_owned());
    let method = signal(String::new());
    let address = signal(String::new());
    let gateway = signal(String::new());
    let dns = signal(String::new());
    let given = signal(Details::default());
    {
        let link = link.clone();
        background(
            move || network::details(&link),
            move |x: Details| {
                method.set(if x.method == "manual" {
                    "manual".into()
                } else {
                    "auto".into()
                });
                address.set(x.own_addresses.clone());
                gateway.set(x.own_gateway.clone());
                dns.set(x.own_dns.clone());
                given.set(x);
            },
        );
    }
    let busy = signal(false);
    let complaint = signal(None::<String>);
    let back = which.clone();
    let apply = move || {
        let manual = method.get_untracked() == "manual";
        let (a, g, d) = (
            address.get_untracked(),
            gateway.get_untracked(),
            dns.get_untracked(),
        );
        if manual && a.trim().is_empty() {
            complaint.set(Some(
                tr!("An address is needed, as 192.168.1.20/24").to_owned(),
            ));
            return;
        }
        busy.set(true);
        complaint.set(None);
        let link = link.clone();
        let back = back.clone();
        background(
            move || {
                let typed = (a.trim(), g.trim(), d.trim());
                network::set_ipv4(&link, manual.then_some(typed))
            },
            move |r| {
                busy.set(false);
                match r {
                    Ok(_) => open.set(Open::One(back)),
                    Err(e) => complaint.set(Some(e)),
                }
                again.update(|n| *n += 1);
            },
        )
    };
    let field = |name: &'static str, value: Signal<String>, hint: &'static str| {
        line(name).below(
            text_field(value)
                .placeholder(hint)
                .on_change(move |v| value.set(v))
                .el(),
        )
    };
    let back2 = which.clone();
    let back3 = which.clone();
    let manual = move || method.get() == "manual";
    kit::page()
        .child(form_crumbs(vec![
            (
                tr!("Network").to_owned(),
                Some(Box::new(move || open.set(Open::List))),
            ),
            (
                title,
                Some(Box::new(move || open.set(Open::One(back2.clone())))),
            ),
            (tr!("IP settings").to_owned(), None),
        ]))
        .child(
            section("IPv4").child(
                card()
                    .child(line(tr!("Configuration")).trailing(segmented(
                        vec![
                            ("auto".to_owned(), tr!("Automatic").to_owned()),
                            ("manual".to_owned(), tr!("Manual").to_owned()),
                        ],
                        move || method.get(),
                        move |v: String| method.set(v),
                    )))
                    .child(show(move || !manual(), move || card_facts(given)))
                    .child(show(manual, move || {
                        field(tr!("Address"), address, "192.168.1.20/24").el()
                    }))
                    .child(show(manual, move || {
                        field(tr!("Gateway"), gateway, "192.168.1.1").el()
                    }))
                    .child(show(manual, move || {
                        field("DNS", dns, "1.1.1.1 9.9.9.9").el()
                    })),
            ),
        )
        .child(
            card().child(
                line(move || {
                    complaint.get().unwrap_or_else(|| {
                        if busy.get() {
                            tr!("Applying…")
                        } else {
                            tr!("Applied when you press Apply")
                        }
                        .to_owned()
                    })
                })
                .trailing(
                    button(tr!("Cancel")).on_click(move || open.set(Open::One(back3.clone()))),
                )
                .trailing(
                    button(tr!("Apply"))
                        .primary()
                        .disabled(move || busy.get())
                        .on_click(apply),
                ),
            ),
        )
}

/// What the network gave, while it gives the addresses.
fn card_facts(given: Signal<Details>) -> El<kind::Div> {
    col()
        .child(fact(tr!("Address"), move || given.with(|d| d.ipv4.clone())))
        .child(fact(tr!("Gateway"), move || {
            given.with(|d| d.gateway.clone())
        }))
}

/// The page of one WireGuard VPN tunnel: toggle, autoconnect, addresses,
/// peers, and deleting it.
fn wireguard_one(
    get: impl Fn() -> Net + Copy + 'static,
    settings: String,
    open: Signal<Open>,
    again: Signal<u32>,
) -> El<kind::Div> {
    let settings_sig = signal(settings);
    let current = memo(move || {
        let p = settings_sig.get();
        get().wireguard.into_iter().find(|w| w.settings == p)
    });
    let details = signal(WireGuardDetails::default());
    let loaded_active = signal(None::<Option<String>>);
    effect(move || {
        let Some(wg) = current.get() else {
            return;
        };
        if loaded_active.get_untracked().as_ref() == Some(&wg.active) {
            return;
        }
        loaded_active.set(Some(wg.active.clone()));
        background(
            move || network::wireguard_details(&wg),
            move |d| details.set(d),
        );
    });
    let busy = signal(false);
    let complaint = signal(None::<String>);
    let toggle = move || {
        let Some(wg) = current.get_untracked() else {
            return;
        };
        busy.set(true);
        complaint.set(None);
        background(
            move || {
                if wg.connected || wg.connecting {
                    if let Some(a) = wg.active {
                        network::wireguard_down(&a)
                    } else {
                        Ok(())
                    }
                } else {
                    network::wireguard_up(&wg.settings)
                }
            },
            move |r| {
                busy.set(false);
                if let Err(e) = r {
                    complaint.set(Some(e));
                }
                again.update(|n| *n += 1);
            },
        );
    };
    let set_auto = move |on: bool| {
        let s = settings_sig.get_untracked();
        details.update(|d| d.autoconnect = on);
        complaint.set(None);
        background(
            move || network::wireguard_autoconnect(&s, on),
            move |r| {
                if let Err(e) = r {
                    complaint.set(Some(e));
                    loaded_active.set(None);
                }
                again.update(|n| *n += 1);
            },
        );
    };
    let title = move || {
        current
            .get()
            .map(|w| w.name)
            .unwrap_or_else(|| "WireGuard".to_owned())
    };
    let is_connected = move || current.with(|w| w.as_ref().is_some_and(|w| w.connected));
    let is_connecting = move || current.with(|w| w.as_ref().is_some_and(|w| w.connecting));
    let said = move |k: fn(&WireGuardDetails) -> &String| move || details.with(|d| k(d).clone());

    kit::page()
        .child(crumbs(vec![
            (
                tr!("Network").to_owned(),
                Some(Box::new(move || open.set(Open::List))),
            ),
            (untrack(title), None),
        ]))
        .child(
            card().child(
                line(title)
                    .icon_by(move || if is_connected() { SHIELD_CHECK } else { SHIELD })
                    .desc_colored(
                        move || {
                            if let Some(e) = complaint.get() {
                                return e;
                            }
                            if busy.get() {
                                return if is_connected() {
                                    tr!("Disconnecting…")
                                } else {
                                    tr!("Connecting…")
                                }
                                .to_owned();
                            }
                            if is_connecting() {
                                tr!("Connecting…").to_owned()
                            } else if is_connected() {
                                tr!("Connected").to_owned()
                            } else {
                                tr!("Disconnected").to_owned()
                            }
                        },
                        move || {
                            if complaint.with(Option::is_some) {
                                kit::look().danger
                            } else {
                                kit::look().text2
                            }
                        },
                    )
                    .trailing(dynamic(move || {
                        let up = is_connected() || is_connecting();
                        let b = button(if up {
                            tr!("Disconnect")
                        } else {
                            tr!("Connect")
                        })
                        .disabled(move || busy.get())
                        .on_click(toggle);
                        if up { b.el() } else { b.primary().el() }
                    })),
            ),
        )
        .child(
            section(tr!("Connection")).child(
                card()
                    .child(
                        line(tr!("Connect automatically"))
                            .desc(tr!("Bring this tunnel up when the network is available"))
                            .trailing(
                                switch(move || details.with(|d| d.autoconnect)).on_change(set_auto),
                            ),
                    )
                    .child(show(
                        move || details.with(|d| !d.interface.is_empty()),
                        move || fact(tr!("Adapter"), said(|d| &d.interface)).el(),
                    ))
                    .child(show(
                        move || details.with(|d| d.listen_port > 0),
                        move || {
                            fact(tr!("Listen port"), move || {
                                details.with(|d| d.listen_port.to_string())
                            })
                            .el()
                        },
                    ))
                    .child(show(
                        move || details.with(|d| d.mtu > 0),
                        move || fact("MTU", move || details.with(|d| d.mtu.to_string())).el(),
                    )),
            ),
        )
        .child(show(
            move || details.with(|d| !d.ipv4.is_empty() || !d.ipv6.is_empty() || !d.dns.is_empty()),
            move || {
                section(tr!("Addresses")).child(
                    card()
                        .child(show(
                            move || details.with(|d| !d.ipv4.is_empty()),
                            move || fact(tr!("IPv4 address"), said(|d| &d.ipv4)).el(),
                        ))
                        .child(show(
                            move || details.with(|d| !d.ipv6.is_empty()),
                            move || fact(tr!("IPv6 address"), said(|d| &d.ipv6)).el(),
                        ))
                        .child(show(
                            move || details.with(|d| !d.dns.is_empty()),
                            move || fact("DNS", said(|d| &d.dns)).el(),
                        )),
                )
            },
        ))
        .child(show(
            move || details.with(|d| !d.peers.is_empty()),
            move || {
                section(tr!("Peers")).child(col().gap(12.0).child(for_each(
                    move || details.with(|d| d.peers.clone()),
                    |p| {
                        format!(
                            "{}:{}:{}:{}",
                            p.public_key, p.endpoint, p.allowed_ips, p.keepalive
                        )
                    },
                    move |p| {
                        let mut c = card();
                        if !p.endpoint.is_empty() {
                            c = c.child(fact(tr!("Endpoint"), p.endpoint.clone()));
                        }
                        if !p.allowed_ips.is_empty() {
                            c = c.child(fact(tr!("Allowed IPs"), p.allowed_ips.clone()));
                        }
                        c = c.child(fact(tr!("Public key"), p.public_key.clone()));
                        if p.keepalive > 0 {
                            c = c.child(fact(tr!("Keepalive"), tr!("%1 s", p.keepalive)));
                        }
                        c
                    },
                )))
            },
        ))
        .child(
            section("").child(
                card().child(
                    line(tr!("Delete this VPN"))
                        .desc(tr!(
                            "Its configuration and keys are removed from this computer"
                        ))
                        .trailing(confirm_button(
                            msg!("Delete"),
                            msg!("Remove this WireGuard configuration?"),
                            msg!("Delete"),
                            true,
                            move || {
                                let s = settings_sig.get_untracked();
                                background(
                                    move || network::forget(&s),
                                    move |_| {
                                        open.set(Open::List);
                                        again.update(|n| *n += 1);
                                    },
                                );
                            },
                        )),
                ),
            ),
        )
}

/// Imports a WireGuard `.conf` file (chosen via portal or pasted as text).
fn import_wireguard(open: Signal<Open>, again: Signal<u32>) -> El<kind::Div> {
    let name = signal(String::new());
    let conf = signal(String::new());
    let busy = signal(false);
    let picking = signal(false);
    let complaint = signal(None::<String>);

    let choose_file = move || {
        picking.set(true);
        complaint.set(None);
        let title = tr!("Choose WireGuard configuration").to_owned();
        let filter = tr!("WireGuard configuration").to_owned();
        background(
            move || -> Result<Option<(String, String)>, String> {
                let Some(path) = chooser::pick_file(&title, &filter, "*.conf")? else {
                    return Ok(None);
                };
                let text = std::fs::read_to_string(&path)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_owned();
                Ok(Some((stem, text)))
            },
            move |r| {
                picking.set(false);
                match r {
                    Ok(Some((stem, text))) => {
                        if name.with_untracked(|n| n.trim().is_empty()) && !stem.is_empty() {
                            name.set(stem);
                        }
                        conf.set(text);
                    }
                    Ok(None) => {}
                    Err(e) => complaint.set(Some(e)),
                }
            },
        );
    };

    let submit = move || {
        let n = name.get_untracked();
        let c = conf.get_untracked();
        if n.trim().is_empty() {
            complaint.set(Some(tr!("A name is needed").to_owned()));
            return;
        }
        if c.trim().is_empty() {
            complaint.set(Some(tr!("Paste or choose a .conf file").to_owned()));
            return;
        }
        busy.set(true);
        complaint.set(None);
        background(
            move || network::import_wireguard(&n, &c),
            move |r| {
                busy.set(false);
                match r {
                    Ok(_) => {
                        again.update(|v| *v += 1);
                        open.set(Open::List);
                    }
                    Err(e) => complaint.set(Some(e)),
                }
            },
        );
    };

    kit::page()
        .child(form_crumbs(vec![
            (
                tr!("Network").to_owned(),
                Some(Box::new(move || open.set(Open::List))),
            ),
            (tr!("Import WireGuard config").to_owned(), None),
        ]))
        .child(
            card()
                .child(
                    line(tr!("Name"))
                        .desc(tr!("Shown in the network list and quick settings"))
                        .below(
                            text_field(name)
                                .autofocus()
                                .placeholder("wg0")
                                .on_change(move |v| name.set(v))
                                .el(),
                        ),
                )
                .child(
                    line(tr!("Configuration file"))
                        .desc(tr!("Choose a .conf file or paste its contents below"))
                        .trailing(
                            button(tr!("Choose file…"))
                                .disabled(move || picking.get() || busy.get())
                                .on_click(choose_file),
                        )
                        .below(
                            textarea(conf)
                                .rows(10.0)
                                .placeholder(
                                    "[Interface]\nPrivateKey = …\nAddress = 10.0.0.2/24\n\n[Peer]\nPublicKey = …\nEndpoint = vpn.example.com:51820\nAllowedIPs = 0.0.0.0/0",
                                )
                                .on_change(move |v| conf.set(v))
                                .on_submit(submit)
                                .el(),
                        ),
                ),
        )
        .child(
            card().child(
                line(move || {
                    complaint.get().unwrap_or_else(|| {
                        if busy.get() {
                            tr!("Importing…")
                        } else {
                            tr!("Saved to NetworkManager without connecting immediately")
                        }
                        .to_owned()
                    })
                })
                .trailing(button(tr!("Cancel")).on_click(move || open.set(Open::List)))
                .trailing(
                    button(tr!("Import"))
                        .primary()
                        .disabled(move || busy.get())
                        .on_click(submit),
                ),
            ),
        )
}
