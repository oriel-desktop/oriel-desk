//! Removable and external storage in the bar: a USB icon button while any
//! removable volume is attached (followed through UDisks2 on the system bus),
//! opening a panel listing each volume's name, live capacity, open-in-files
//! action (mounting first when unmounted) and safe eject.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::time::Duration;

use oriel_ui::*;
use oriel_ui_lucide::{DISC, EJECT, FOLDER_OPEN, HARD_DRIVE, Icon, MEMORY_STICK, USB, icon};
use serde_json::json;

use crate::apps;
use crate::lang::tr;
use crate::look::look;
use crate::machine::storage::{
    self, EjectOutcome, Kind, Storage, Volume, format_bytes, is_busy,
};
use crate::notify;
use crate::parts::{bar_button, label, panel_box};
use crate::status::state::{Follower, follow, on_bus};

/// How wide the storage popup panel is.
const WIDTH: f32 = 316.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Busy {
    Mounting,
    Ejecting,
}

#[derive(Clone)]
struct Removable {
    follower: Follower<Storage>,
    /// In-flight mount or eject operations, by block object path.
    busy: Signal<HashMap<String, Busy>>,
}

thread_local! {
    static REMOVABLE: OnceCell<Removable> = const { OnceCell::new() };
}

fn removable() -> Removable {
    REMOVABLE.with(|r| r.get().expect("storage::start was called").clone())
}

/// Starts following UDisks2 on the system bus. Called once at startup.
pub fn start() {
    let r = Removable {
        follower: follow(
            "storage",
            |changed| on_bus(&[storage::UDISKS2], changed),
            storage::read,
        ),
        busy: signal(HashMap::new()),
    };
    REMOVABLE.with(|c| {
        let _ = c.set(r);
    });
}

fn kind_icon(kind: Kind) -> Icon {
    match kind {
        Kind::Usb => USB,
        Kind::Drive => HARD_DRIVE,
        Kind::Card => MEMORY_STICK,
        Kind::Optical => DISC,
    }
}

/// The bar button, shown only while at least one removable volume is present.
pub fn view() -> Show {
    let shown = removable().follower.shown;
    let present = memo(move || {
        shown.with(|s| s.as_ref().is_some_and(|s| !s.volumes.is_empty()))
    });
    show(move || present.get(), button)
}

fn button() -> El<kind::Div> {
    let r = removable();
    let shown = r.follower.shown;
    let open = signal(false);
    let hovered = signal(false);
    let name_open = signal(false);
    effect(move || name_open.set(hovered.get() && !open.get()));
    // Refresh live `statvfs` space whenever the panel is opened.
    {
        let follower = r.follower.clone();
        effect(move || {
            if open.get() {
                follower.again();
            }
        });
    }
    crate::compositor::close_overview_on(open);
    let count = memo(move || shown.with(|s| s.as_ref().map_or(0, |s| s.volumes.len())));
    let tooltip = move || {
        shown.with(|s| {
            let Some(s) = s else {
                return tr!("Removable Devices").to_owned();
            };
            s.volumes
                .iter()
                .map(|v| {
                    if let Some(space) = v.space {
                        format!(
                            "{} · {}",
                            v.name,
                            tr!("%1 / %2", format_bytes(space.used), format_bytes(space.total))
                        )
                    } else if v.mounted() {
                        v.name.clone()
                    } else {
                        format!("{} · {}", v.name, tr!("Not mounted"))
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
    };
    bar_button(move || open.get())
        .on_hover(move |over| hovered.set(over))
        .on_click(move |_| open.update(|o| *o = !*o))
        .popup(label(name_open, tooltip))
        .popup(Popup::menu(open, move || panel_box(panel(open))).placement(Placement::AboveCentered))
        .child(icon(USB).size(16.0, 16.0).symbolic())
        .child(show(
            move || count.get() > 1,
            move || text(move || count.get().to_string()).font_size(12.0).bold(),
        ))
}

fn panel(open: Signal<bool>) -> El<kind::Div> {
    let r = removable();
    let shown = r.follower.shown;
    // Keep live capacity fresh while the panel is open (e.g. during file copies).
    {
        let follower = r.follower.clone();
        spawn_local(async move {
            let mut tick = interval(Duration::from_secs(3));
            loop {
                tick.tick().await;
                follower.again();
            }
        });
    }
    let volumes = memo(move || {
        shown.with(|s| s.as_ref().map(|s| s.volumes.clone()).unwrap_or_default())
    });
    col()
        .w(WIDTH)
        .padding(12.0)
        .gap(8.0)
        .color(move || look().menu_text)
        .child(
            row()
                .h(26.0)
                .padding(Edges::x(4.0))
                .items_center()
                .child(text(tr!("Removable Devices")).font_size(14.0).bold().grow()),
        )
        .child(
            scroll().max_h(360.0).child(
                col().gap(8.0).child(
                    for_each(
                        move || volumes.get(),
                        |v| v.path.clone(),
                        move |v| volume_card(v.path, volumes, open),
                    )
                    .fallback(|| {
                        text(tr!("No removable devices"))
                            .font_size(13.0)
                            .color(move || look().card_dim)
                            .padding(Edges::xy(4.0, 6.0))
                    }),
                ),
            ),
        )
}

fn volume_card(path: String, volumes: Memo<Vec<Volume>>, open: Signal<bool>) -> El<kind::Div> {
    let r = removable();
    let busy = r.busy;
    let vol = {
        let path = path.clone();
        memo(move || volumes.with(|all| all.iter().find(|v| v.path == path).cloned()))
    };
    let state = {
        let path = path.clone();
        memo(move || busy.with(|m| m.get(&path).copied()))
    };
    let is_working = move || state.get().is_some();
    let mounted = memo(move || vol.with(|v| v.as_ref().is_some_and(Volume::mounted)));
    let kind = memo(move || vol.with(|v| v.as_ref().map_or(Kind::Usb, |v| v.kind)));
    let can_eject = memo(move || {
        vol.with(|v| {
            v.as_ref()
                .is_some_and(|v| v.mounted() || v.ejectable || v.can_power_off)
        })
    });

    let open_volume = {
        let r = r.clone();
        move || {
            if state.get_untracked().is_some() {
                return;
            }
            let Some(v) = vol.get_untracked() else {
                return;
            };
            if let Some(mount) = v.mount {
                open.set(false);
                apps::open(&mount);
                return;
            }
            mount_and_open(r.clone(), v, open);
        }
    };
    let open_from_button = open_volume.clone();
    let eject_volume = {
        let r = r.clone();
        move || {
            if state.get_untracked().is_some() {
                return;
            }
            let Some(v) = vol.get_untracked() else {
                return;
            };
            eject(r.clone(), v);
        }
    };

    let subtitle = move || {
        match state.get() {
            Some(Busy::Mounting) => return tr!("Mounting…").to_owned(),
            Some(Busy::Ejecting) => return tr!("Ejecting…").to_owned(),
            None => {}
        }
        vol.with(|v| {
            let Some(v) = v else {
                return String::new();
            };
            let mut parts = Vec::new();
            if !v.mounted() {
                if v.size > 0 {
                    parts.push(format_bytes(v.size));
                }
                parts.push(tr!("Not mounted").to_owned());
            } else {
                if !v.model.is_empty() {
                    parts.push(v.model.clone());
                }
                if !v.fs.is_empty() {
                    parts.push(v.fs.to_uppercase());
                }
                if parts.is_empty()
                    && let Some(m) = &v.mount
                {
                    parts.push(m.clone());
                }
            }
            parts.join(" · ")
        })
    };

    col()
        .padding(Edges::xy(10.0, 9.0))
        .gap(7.0)
        .radius(10.0)
        .background(move || look().button)
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(
                    row()
                        .grow()
                        .min_w(0.0)
                        .gap(10.0)
                        .items_center()
                        .padding(Edges::xy(2.0, 2.0))
                        .radius(8.0)
                        .hover(|l| l.background(look().button_hover))
                        .disabled(is_working)
                        .on_click(move |_| open_volume())
                        .child(
                            div()
                                .size(30.0, 30.0)
                                .no_shrink()
                                .radius(15.0)
                                .center()
                                .background(move || {
                                    if mounted.get() {
                                        look().selected
                                    } else {
                                        look().button
                                    }
                                })
                                .color(move || {
                                    if mounted.get() {
                                        look().selected_text
                                    } else {
                                        look().menu_text
                                    }
                                })
                                .child(dynamic(move || {
                                    icon(kind_icon(kind.get())).size(16.0, 16.0).symbolic()
                                })),
                        )
                        .child(
                            col()
                                .grow()
                                .min_w(0.0)
                                .child(
                                    text(move || {
                                        vol.with(|v| {
                                            v.as_ref().map(|v| v.name.clone()).unwrap_or_default()
                                        })
                                    })
                                    .font_size(13.0)
                                    .bold()
                                    .nowrap()
                                    .ellipsis(Ellipsis::End),
                                )
                                .child(
                                    text(subtitle)
                                        .font_size(11.0)
                                        .color(move || look().card_dim)
                                        .nowrap()
                                        .ellipsis(Ellipsis::End),
                                ),
                        ),
                )
                .child(
                    row()
                        .gap(2.0)
                        .items_center()
                        .no_shrink()
                        .child(action_button(FOLDER_OPEN, is_working, open_from_button))
                        .child(show(
                            move || can_eject.get(),
                            move || {
                                let eject_volume = eject_volume.clone();
                                action_button(EJECT, is_working, eject_volume)
                            },
                        )),
                ),
        )
        .child(show(
            move || vol.with(|v| v.as_ref().is_some_and(|v| v.space.is_some())),
            move || {
                let ratio = move || {
                    vol.with(|v| {
                        v.as_ref()
                            .and_then(|v| v.space)
                            .map_or(0.0, |s| s.ratio())
                    })
                };
                col()
                    .gap(4.0)
                    .padding(Edges::x(2.0))
                    .child(
                        div()
                            .h(4.0)
                            .w_full()
                            .radius(2.0)
                            .background(move || look().hover)
                            .child(
                                div()
                                    .h(4.0)
                                    .radius(2.0)
                                    .w(part(ratio))
                                    .background(move || {
                                        if ratio() >= 0.9 {
                                            look().danger
                                        } else {
                                            look().accent
                                        }
                                    }),
                            ),
                    )
                    .child(
                        row()
                            .w_full()
                            .items_center()
                            .child(
                                text(move || {
                                    vol.with(|v| {
                                        v.as_ref()
                                            .and_then(|v| v.space)
                                            .map(|s| {
                                                tr!("%1 / %2", format_bytes(s.used), format_bytes(s.total))
                                            })
                                            .unwrap_or_default()
                                    })
                                })
                                .font_size(11.0)
                                .color(move || look().card_dim)
                                .grow(),
                            )
                            .child(
                                text(move || {
                                    vol.with(|v| {
                                        v.as_ref()
                                            .and_then(|v| v.space)
                                            .map(|s| {
                                                tr!("%1 free", format_bytes(s.free))
                                            })
                                            .unwrap_or_default()
                                    })
                                })
                                .font_size(11.0)
                                .color(move || look().card_dim),
                            ),
                    )
            },
        ))
}

fn action_button(
    glyph: Icon,
    disabled: impl Fn() -> bool + Copy + 'static,
    press: impl Fn() + 'static,
) -> El<kind::Div> {
    div()
        .size(28.0, 28.0)
        .center()
        .radius(14.0)
        .color(move || {
            if disabled() {
                look().menu_dim
            } else {
                look().menu_text
            }
        })
        .hover(move |l| {
            if disabled() {
                l
            } else {
                l.background(look().button_hover)
            }
        })
        .disabled(disabled)
        .on_click(move |_| press())
        .child(icon(glyph).size(15.0, 15.0).symbolic())
}

fn mount_and_open(r: Removable, v: Volume, open: Signal<bool>) {
    let path = v.path.clone();
    let name = v.name.clone();
    r.busy.update(|m| {
        m.insert(path.clone(), Busy::Mounting);
    });
    let busy = r.busy;
    let follower = r.follower.clone();
    background(
        move || storage::mount(&path),
        move |res| {
            busy.update(|m| {
                m.remove(&v.path);
            });
            follower.again();
            match res {
                Ok(mount_point) => {
                    open.set(false);
                    apps::open(&mount_point);
                }
                Err(err) => {
                    log::warn!("mount {}: {err}", v.path);
                    notify::notify(json!({
                        "app": tr!("Removable Devices"),
                        "icon": "drive-removable-media",
                        "summary": tr!("Could not mount %1", name),
                        "body": err,
                    }));
                }
            }
        },
    );
}

fn eject(r: Removable, v: Volume) {
    let path = v.path.clone();
    let name = v.name.clone();
    r.busy.update(|m| {
        m.insert(path.clone(), Busy::Ejecting);
    });
    let busy = r.busy;
    let follower = r.follower.clone();
    let v_work = v.clone();
    background(
        move || storage::eject(&v_work),
        move |res| {
            busy.update(|m| {
                m.remove(&v.path);
            });
            follower.again();
            match res {
                Ok(EjectOutcome::SafeToRemove) => {
                    notify::notify(json!({
                        "app": tr!("Removable Devices"),
                        "icon": "media-eject",
                        "summary": tr!("Safe to remove"),
                        "body": tr!("%1 can now be safely unplugged.", name),
                    }));
                }
                Ok(EjectOutcome::UnmountedOnly) => {
                    notify::notify(json!({
                        "app": tr!("Removable Devices"),
                        "icon": "media-eject",
                        "summary": tr!("Unmounted %1", name),
                        "body": tr!("Other partitions on this device are still mounted."),
                    }));
                }
                Err(err) => {
                    log::warn!("eject {}: {err}", v.path);
                    let body = if is_busy(&err) {
                        tr!("The device is in use. Close files or programs using it and try again.")
                            .to_owned()
                    } else {
                        err
                    };
                    notify::notify(json!({
                        "app": tr!("Removable Devices"),
                        "icon": "drive-removable-media",
                        "summary": tr!("Could not eject %1", name),
                        "body": body,
                    }));
                }
            }
        },
    );
}
