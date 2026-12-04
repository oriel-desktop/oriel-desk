//! The window: what is to be sent at the top — the files it was given,
//! or, while there are none, a place to drop them and a field to type
//! text or a link into — and under it the devices oriel-share finds, one
//! to a row. Choosing a row sends to that device, and the row then says
//! how it goes (the four digits both screens show, how far along it is)
//! with a button to give it up; files dropped anywhere on the window are
//! added to what is sent.

use std::path::{Path, PathBuf};

use oriel_ui::*;
use oriel_ui_lucide::{
    CAR, CHECK, FILE, FILES, FOLDER, HEADPHONES, LAPTOP, RADAR, SEND, SMARTPHONE, TABLET, UPLOAD,
    X, icon,
};
use oriel_ui_widgets::{button, progress, separator, text_field};
use serde_json::Value;

use crate::lang::{Msg, msg, tr};
use crate::share::{Share, What, over};

const MEDIUM: u16 = 500;
const SEMIBOLD: u16 = 600;

/// What the window is given to send, and the service.
#[derive(Clone, Copy)]
pub struct State {
    pub share: Share,
    pub files: Signal<Vec<PathBuf>>,
    pub typed: Signal<String>,
}

impl State {
    /// What would be sent now: the files, else what was typed.
    pub fn what(self) -> Option<What> {
        let files = self.files.get();
        if !files.is_empty() {
            return Some(What::Files(files));
        }
        let typed = self.typed.get();
        (!typed.trim().is_empty()).then_some(What::Text(typed))
    }

    /// Adds files, leaving out those already there.
    fn add(self, more: &[PathBuf]) {
        self.files.update(|files| {
            for f in more {
                if !files.contains(f) {
                    files.push(f.clone());
                }
            }
        });
    }
}

fn dim(words: impl IntoValue<String>) -> El<kind::Text> {
    text(words)
        .font_size(12.0)
        .color(from_theme(|t| t.text_dim))
}

fn part_title(words: Msg) -> El<kind::Text> {
    text(words.text())
        .font_size(12.0)
        .font_weight(SEMIBOLD)
        .color(from_theme(|t| t.text_dim))
}

/// A round tile with an icon in it, before a line.
fn tile(of: oriel_ui_lucide::Icon, size: f32) -> El<kind::Div> {
    div()
        .size(size, size)
        .no_shrink()
        .center()
        .radius(size / 2.0)
        .background(from_theme(|t| t.fill()))
        .child(icon(of).size(size * 0.5, size * 0.5).symbolic())
}

pub fn window_view(s: State) -> El<kind::Div> {
    let window = current_window();
    let dropping = signal(false);
    col()
        .size(part(1.0), part(1.0))
        .padding(Edges::all(20.0))
        .gap(16.0)
        .on_key(move |k| {
            if k.ctrl(Keysym::w) || k.is(Keysym::Escape) {
                if let Some(w) = window {
                    w.close();
                }
                return true;
            }
            false
        })
        .on_drop_files(move |paths, _| {
            dropping.set(false);
            s.add(paths);
        })
        .on_drag_enter(move |d| dropping.set(d.has(&Mime::URI_LIST)))
        .on_drag_leave(move || dropping.set(false))
        .border(2.0, move || {
            if dropping.get() {
                theme().with(|t| t.accent)
            } else {
                Color::TRANSPARENT
            }
        })
        .child(what_part(s))
        .child(separator())
        .child(devices_part(s))
}

// --- What is sent.

/// How what is sent is told: its icon, its name, and what else.
fn told(files: &[PathBuf]) -> (oriel_ui_lucide::Icon, String, String) {
    let name = |p: &Path| {
        p.file_name().map_or_else(
            || p.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        )
    };
    match files {
        [one] if one.is_dir() => (
            FOLDER,
            name(one),
            tr!("A folder, with all that is in it").to_owned(),
        ),
        [one] => (FILE, name(one), parent_of(one)),
        [one, rest @ ..] => (
            FILES,
            tr!("%1 and %2 more", name(one), rest.len()),
            tr!("%1 items", files.len()),
        ),
        [] => (FILE, String::new(), String::new()),
    }
}

/// The folder a file is in, as `~/Pictures`.
fn parent_of(p: &Path) -> String {
    let parent = p.parent().unwrap_or(p).display().to_string();
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && parent.starts_with(&home) => {
            format!("~{}", &parent[home.len()..])
        }
        _ => parent,
    }
}

fn what_part(s: State) -> El<kind::Div> {
    col().gap(8.0).child(part_title(msg!("Send"))).child(choose(
        move || s.files.with(|f| !f.is_empty()),
        move |any| {
            if any {
                files_line(s).any()
            } else {
                nothing_yet(s).any()
            }
        },
    ))
}

/// The files given, as one line, with a button to send something else.
fn files_line(s: State) -> El<kind::Div> {
    let told = memo(move || s.files.with(|f| told(f)));
    row()
        .gap(12.0)
        .items_center()
        .child(dynamic(move || tile(told.with(|t| t.0), 40.0)))
        .child(
            col()
                .grow()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(move || told.with(|t| t.1.clone()))
                        .font_size(14.0)
                        .font_weight(MEDIUM)
                        .nowrap()
                        .ellipsis(Ellipsis::Middle),
                )
                .child(
                    dim(move || told.with(|t| t.2.clone()))
                        .nowrap()
                        .ellipsis(Ellipsis::End),
                ),
        )
        .child(
            button(tr!("Clear"))
                .small()
                .ghost()
                .on_click(move || s.files.set(Vec::new())),
        )
}

/// Where files are dropped, and text typed, while nothing is given.
fn nothing_yet(s: State) -> El<kind::Div> {
    col()
        .gap(10.0)
        .child(
            col()
                .h(96.0)
                .center()
                .gap(6.0)
                .radius(from_theme(|t| t.radius))
                .border(1.0, from_theme(|t| t.outline()))
                .background(from_theme(|t| t.fill()))
                .child(icon(UPLOAD).size(20.0, 20.0).symbolic())
                .child(dim(tr!("Drop files or folders here"))),
        )
        .child(
            text_field(s.typed)
                .placeholder(tr!("Or type text or a link to send"))
                .on_change(move |v| s.typed.set(v)),
        )
}

// --- Where to.

fn devices_part(s: State) -> El<kind::Div> {
    let share = s.share;
    let there = move || share.status.with(Option::is_some);
    let no_mdns = move || {
        share
            .status
            .with(|st| st.as_ref().is_some_and(|st| st["mdns"] == false))
    };
    col()
        .grow()
        .min_h(0.0)
        .gap(8.0)
        .child(part_title(msg!("To")))
        .child(choose(there, move |there| {
            if !there {
                return away().any();
            }
            col()
                .grow()
                .min_h(0.0)
                .gap(8.0)
                .child(show(no_mdns, || {
                    dim(tr!(
                        "This network cannot be searched, so other devices may not be found."
                    ))
                    .color(from_theme(|t| t.warning))
                }))
                .child(
                    scroll().grow().min_h(0.0).child(
                        col().gap(2.0).child(
                            for_each(
                                move || share.shown(),
                                |d: &Value| d["id"].to_string(),
                                move |d| device_row(s, d),
                            )
                            .fallback(looking),
                        ),
                    ),
                )
                .any()
        }))
}

/// While the service is not there.
fn away() -> El<kind::Div> {
    col()
        .grow()
        .center()
        .gap(6.0)
        .child(
            text(tr!("Nearby Share is not running"))
                .font_size(14.0)
                .font_weight(MEDIUM),
        )
        .child(
            dim(tr!(
                "Start the oriel-share service to send to devices nearby"
            ))
            .align(TextAlign::Center),
        )
}

/// While no device is found.
fn looking() -> El<kind::Div> {
    col()
        .padding(Edges::xy(12.0, 24.0))
        .items_center()
        .gap(8.0)
        .child(icon(RADAR).size(28.0, 28.0).symbolic().opacity(0.6))
        .child(text(tr!("Looking for devices nearby…")).font_size(14.0))
        .child(
            dim(tr!("On the other device, open Quick Share and let everyone nearby see it. Both have to be on the same network."))
            .align(TextAlign::Center),
        )
}

/// What a device is, by its kind.
fn kind_icon(kind: &str) -> oriel_ui_lucide::Icon {
    match kind {
        "phone" | "foldable" => SMARTPHONE,
        "tablet" => TABLET,
        "laptop" => LAPTOP,
        "car" => CAR,
        "headset" => HEADPHONES,
        _ => SEND,
    }
}

fn kind_name(kind: &str) -> &'static str {
    match kind {
        "phone" => tr!("Phone"),
        "foldable" => tr!("Foldable phone"),
        "tablet" => tr!("Tablet"),
        "laptop" => tr!("Laptop"),
        "car" => tr!("Car"),
        "headset" => tr!("Headset"),
        _ => tr!("Device"),
    }
}

/// How sending to a device goes, in words, and whether it went wrong.
fn how_it_goes(sent: &crate::share::Sent, told: Option<&Value>) -> (String, bool) {
    if let Some(why) = &sent.refused {
        return (why.clone(), true);
    }
    let Some(t) = told else {
        return (tr!("Connecting…").to_owned(), false);
    };
    let pin = t["pin"].as_str().filter(|p| !p.is_empty());
    match t["state"].as_str() {
        Some("waiting") => match pin {
            Some(pin) => (tr!("Waiting for them to accept · PIN %1", pin), false),
            None => (tr!("Waiting for them to accept").to_owned(), false),
        },
        Some("transferring") => {
            let total = t["total"].as_f64().unwrap_or(0.0);
            let done = t["done"].as_f64().unwrap_or(0.0);
            let percent = if total > 0.0 {
                (done / total * 100.0) as u32
            } else {
                0
            };
            (tr!("Sending… %1%", percent), false)
        }
        Some("done") => (tr!("Sent").to_owned(), false),
        Some("rejected") => (tr!("sent" | "Declined").to_owned(), true),
        Some("cancelled") => (tr!("Cancelled").to_owned(), false),
        Some("failed") => match t["error"].as_str().filter(|e| !e.is_empty()) {
            Some(why) => (tr!("Failed: %1", why), true),
            None => (tr!("Failed").to_owned(), true),
        },
        _ => (tr!("Connecting…").to_owned(), false),
    }
}

/// One device: choosing it sends to it.
fn device_row(s: State, d: Value) -> El<kind::Div> {
    let share = s.share;
    let id = d["id"].clone();
    let kind = d["kind"].as_str().unwrap_or("unknown").to_owned();
    let name = d["name"]
        .as_str()
        .filter(|n| !n.is_empty())
        .map_or_else(|| tr!("A nearby device").to_owned(), str::to_owned);
    let gone = {
        let id = id.clone();
        memo(move || share.devices.with(|ds| !ds.iter().any(|x| x["id"] == id)))
    };
    let gone = move || gone.get();
    let going = {
        let id = id.clone();
        memo(move || share.transfer_to(&id))
    };
    // Whether something is on its way there now.
    let busy = move || {
        going.with(|g| match g {
            Some((sent, told)) => sent.refused.is_none() && !told.as_ref().is_some_and(over),
            None => false,
        })
    };
    let words = memo(move || {
        going.with(|g| match g {
            Some((sent, told)) => how_it_goes(sent, told.as_ref()),
            None => (kind_name(&kind).to_owned(), false),
        })
    });
    let words = move || words.get();
    let done = move || {
        going.with(|g| {
            g.as_ref()
                .and_then(|(_, t)| t.as_ref())
                .filter(|t| t["state"] == "transferring")
                .map(|t| {
                    let total = t["total"].as_f64().unwrap_or(0.0);
                    if total > 0.0 {
                        (t["done"].as_f64().unwrap_or(0.0) / total) as f32
                    } else {
                        0.0
                    }
                })
        })
    };
    let sent_well = move || {
        going.with(|g| {
            g.as_ref()
                .and_then(|(_, t)| t.as_ref())
                .is_some_and(|t| t["state"] == "done")
        })
    };
    let nothing = move || s.what().is_none();
    let choose_it = {
        let d = d.clone();
        move || {
            if busy() || gone() {
                return;
            }
            if let Some(what) = s.what() {
                share.send(d.clone(), &what);
            }
        }
    };
    let cancel = move || {
        if let Some(n) = going.with_untracked(|g| g.as_ref().and_then(|(sent, _)| sent.transfer)) {
            share.cancel(n);
        }
    };
    let i = Interaction::new();
    row()
        .min_h(56.0)
        .padding(Edges::xy(10.0, 8.0))
        .gap(12.0)
        .items_center()
        .radius(from_theme(|t| t.radius))
        .cursor(Cursor::Pointer)
        .interaction(i)
        .disabled(move || nothing() || (gone() && !busy()))
        .opacity(move || if nothing() || gone() { 0.5 } else { 1.0 })
        .background(move || {
            theme().with(|t| {
                if i.pressed() && !busy() {
                    t.pressed()
                } else if i.hovered() && !busy() {
                    t.hover()
                } else {
                    Color::TRANSPARENT
                }
            })
        })
        .shadow(move || {
            let c = if i.focus_visible() {
                theme().with(|t| t.accent.alpha(0.6))
            } else {
                Color::TRANSPARENT
            };
            Shadow::new(0.0, 0.0, 0.0, c).spread(2.0)
        })
        .on_click(move |_| choose_it())
        .child(tile(
            kind_icon(d["kind"].as_str().unwrap_or_default()),
            36.0,
        ))
        .child(
            col()
                .grow()
                .min_w(0.0)
                .gap(3.0)
                .child(
                    text(name)
                        .font_size(14.0)
                        .font_weight(MEDIUM)
                        .nowrap()
                        .ellipsis(Ellipsis::End),
                )
                .child(
                    dim(move || words().0)
                        .nowrap()
                        .ellipsis(Ellipsis::End)
                        .color(move || {
                            theme().with(|t| if words().1 { t.danger } else { t.text_dim })
                        }),
                )
                .child(show(
                    move || done().is_some(),
                    move || progress(move || done().unwrap_or(0.0)),
                )),
        )
        .child(show(busy, move || cancel_button(cancel)))
        .child(show(sent_well, || {
            icon(CHECK).size(18.0, 18.0).tint(from_theme(|t| t.accent))
        }))
}

/// The round button that gives up a transfer.
fn cancel_button(cancel: impl Fn() + 'static) -> El<kind::Div> {
    let i = Interaction::new();
    div()
        .size(28.0, 28.0)
        .no_shrink()
        .center()
        .radius(14.0)
        .cursor(Cursor::Pointer)
        .interaction(i)
        .background(move || {
            theme().with(|t| {
                if i.pressed() {
                    t.pressed()
                } else if i.hovered() {
                    t.hover()
                } else {
                    Color::TRANSPARENT
                }
            })
        })
        .tooltip(tr!("Cancel"))
        .on_click(move |_| cancel())
        .child(icon(X).size(16.0, 16.0).symbolic())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::share::Sent;

    /// A service that is there, with what it told, and no socket.
    fn made_up() -> Share {
        Share {
            status: signal(Some(
                json!({"event": "status", "discovering": true, "mdns": true}),
            )),
            devices: signal(vec![
                json!({"id": "a", "name": "Pixel 9", "kind": "phone", "address": "10.0.0.2:4000"}),
                json!({"id": "b", "name": "Galaxy Tab", "kind": "tablet", "address": "10.0.0.3:4000"}),
                json!({"id": "c", "name": "", "kind": "unknown", "address": "10.0.0.4:4000"}),
            ]),
            transfers: signal(vec![
                json!({"id": 1, "direction": "out", "state": "transferring", "total": 100, "done": 40, "pin": "1234"}),
                json!({"id": 2, "direction": "out", "state": "failed", "error": "connection reset"}),
            ]),
            sent: signal(vec![
                Sent {
                    device: json!({"id": "a"}),
                    transfer: Some(1),
                    refused: None,
                },
                Sent {
                    device: json!({"id": "b"}),
                    transfer: Some(2),
                    refused: None,
                },
            ]),
        }
    }

    #[test]
    fn what_is_told() {
        let (_, name, more) = told(&[PathBuf::from("/x/a.png"), PathBuf::from("/x/b.png")]);
        assert_eq!(name, tr!("%1 and %2 more", "a.png", 1));
        assert_eq!(more, tr!("%1 items", "2"));
        let sent = Sent {
            device: json!({}),
            transfer: Some(1),
            refused: None,
        };
        let waiting = json!({"state": "waiting", "pin": "0420"});
        assert_eq!(
            how_it_goes(&sent, Some(&waiting)),
            (tr!("Waiting for them to accept · PIN %1", "0420"), false)
        );
        let refused = Sent {
            refused: Some("no such device".into()),
            ..sent
        };
        assert_eq!(
            how_it_goes(&refused, None),
            ("no such device".to_owned(), true)
        );
    }

    #[test]
    fn dropped_files_are_added_once() {
        let state = signal(None::<State>);
        let _session = Session::new(Shot::new(440.0, 560.0), move || {
            let s = State {
                share: made_up(),
                files: signal(Vec::new()),
                typed: signal(String::new()),
            };
            state.set(Some(s));
            window_view(s)
        })
        .unwrap();
        let s = state.get().unwrap();
        assert_eq!(s.what(), None);
        s.typed.set("https://example.org".into());
        assert_eq!(s.what(), Some(What::Text("https://example.org".into())));
        s.add(&[PathBuf::from("/x/a"), PathBuf::from("/x/b")]);
        s.add(&[PathBuf::from("/x/a")]);
        assert_eq!(
            s.what(),
            Some(What::Files(vec![
                PathBuf::from("/x/a"),
                PathBuf::from("/x/b")
            ]))
        );
    }

    /// Pictures of the window, for looking at, when
    /// `ORIEL_SHARE_UI_SNAPSHOT_DIR` says where.
    #[test]
    fn pictures() {
        let Ok(dir) = std::env::var("ORIEL_SHARE_UI_SNAPSHOT_DIR") else {
            return;
        };
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let Ok(mut off) = Offscreen::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        let state = signal(None::<State>);
        let mut session = off.session(Shot::new(440.0, 560.0), move || {
            let s = State {
                share: made_up(),
                files: signal(vec![
                    PathBuf::from("/home/me/Pictures/beach.jpg"),
                    PathBuf::from("/home/me/b.pdf"),
                ]),
                typed: signal(String::new()),
            };
            state.set(Some(s));
            window_view(s)
        });
        let s = state.get().unwrap();
        session.settle();
        session
            .picture()
            .unwrap()
            .save(dir.join("sending.png"))
            .unwrap();

        s.files.set(Vec::new());
        s.share.devices.set(Vec::new());
        s.share.sent.set(Vec::new());
        session.advance(Duration::from_millis(16));
        session.settle();
        session
            .picture()
            .unwrap()
            .save(dir.join("empty.png"))
            .unwrap();

        s.share.status.set(None);
        session.advance(Duration::from_millis(16));
        session.settle();
        session
            .picture()
            .unwrap()
            .save(dir.join("away.png"))
            .unwrap();
    }
}
