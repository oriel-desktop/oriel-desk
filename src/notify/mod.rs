//! Notifications, as oriel-notify keeps them: followed over its socket
//! (`$XDG_RUNTIME_DIR/oriel/notify.sock`, or `ORIEL_NOTIFY_SOCKET`), and
//! shown in two places: those that just came in the top right corner of
//! the primary screen for a while (`banners`), and all of them in the
//! notification center, which opens from the time at the end of the bar
//! (`center`, `crate::clock`). What the user does to them is told back
//! to the service, which tells every view; only which
//! of them still show in the corner is this program's own.

mod banners;
mod card;
mod center;
mod markup;

use std::cell::OnceCell;
use std::path::PathBuf;

use oriel_ui::{Signal, signal};
use serde_json::{Value, json};

use crate::link::{Link, Said};

pub use center::center;

/// One notification, as the service tells it (`IPC.md` there).
#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub id: u32,
    pub app: String,
    /// The program's icon: a name in the icon theme or a path.
    pub icon: String,
    /// A picture of its own, a file.
    pub image: Option<PathBuf>,
    pub summary: String,
    /// With the specification's markup in it (`markup`).
    pub body: String,
    /// Its buttons, each a key and words; `default` is what clicking the
    /// notification itself does, and is no button.
    pub actions: Vec<(String, String)>,
    pub critical: bool,
    /// How long it shows in the corner, in milliseconds: `None` as long
    /// as is usual here, `Some(0)` until it is dealt with.
    pub timeout: Option<u32>,
    /// The desktop entry of the program that sent it.
    pub entry: String,
}

impl Notice {
    fn read(v: &Value) -> Option<Notice> {
        let text = |name: &str| v[name].as_str().unwrap_or_default().to_owned();
        let actions = v["actions"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|a| {
                        let key = a["id"].as_str().unwrap_or_default().to_owned();
                        (key, a["text"].as_str().unwrap_or_default().to_owned())
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Notice {
            id: v["id"].as_u64()? as u32,
            app: text("app"),
            icon: text("icon"),
            image: v["image"].as_str().map(PathBuf::from),
            summary: text("summary"),
            body: text("body"),
            actions,
            critical: v["urgency"] == "critical",
            timeout: v["timeout"].as_u64().map(|t| t as u32),
            entry: text("desktop-entry"),
        })
    }

    /// What clicking the notification itself does, if it does anything.
    pub fn by_default(&self) -> bool {
        self.actions.iter().any(|(key, _)| key == "default")
    }
}

#[derive(Clone, Copy)]
struct Notifs {
    /// Every notification there is, the newest first.
    all: Signal<Vec<Notice>>,
    /// Those that show in the corner, the newest first.
    popups: Signal<Vec<u32>>,
    /// Do not disturb: none pop up.
    quiet: Signal<bool>,
    /// Whether the service is there.
    up: Signal<bool>,
}

thread_local! {
    static NOTIFS: OnceCell<(Notifs, Link)> = const { OnceCell::new() };
}

fn notifs() -> Notifs {
    NOTIFS.with(|n| n.get().expect("notify::start was called").0)
}

fn tell(request: Value) {
    let link = NOTIFS.with(|n| n.get().expect("notify::start was called").1.clone());
    link.tell(request);
}

fn socket() -> Option<PathBuf> {
    std::env::var_os("ORIEL_NOTIFY_SOCKET")
        .map(PathBuf::from)
        .or_else(|| crate::link::runtime("notify.sock"))
}

/// Starts following the service, and opens the corner on the primary screen.
pub fn start() {
    let n = Notifs {
        all: signal(Vec::new()),
        popups: signal(Vec::new()),
        quiet: signal(false),
        up: signal(false),
    };
    let link = Link::open(
        "oriel-notify",
        socket,
        vec![json!({ "do": "subscribe" })],
        move |said| heard(n, said),
    );
    NOTIFS.with(|c| {
        let _ = c.set((n, link));
    });
    banners::start();
}

fn heard(n: Notifs, said: Said) {
    let e = match said {
        Said::Event(e) => e,
        Said::Up => return,
        Said::Down => {
            n.up.set(false);
            n.all.set(Vec::new());
            n.popups.set(Vec::new());
            return;
        }
    };
    match e["event"].as_str() {
        // What there is when this connects: none of it pops up.
        Some("state") => {
            let all = e["notifications"].as_array().into_iter().flatten();
            n.all.set(all.filter_map(Notice::read).collect());
            n.popups.set(Vec::new());
            n.quiet.set(e["quiet"].as_bool().unwrap_or(false));
            n.up.set(true);
        }
        Some("notified") => {
            let Some(notice) = Notice::read(&e["notification"]) else {
                return;
            };
            let id = notice.id;
            n.all
                .update(|all| match all.iter_mut().find(|o| o.id == id) {
                    Some(old) => *old = notice,
                    None => all.insert(0, notice),
                });
            if e["popup"].as_bool() == Some(true) {
                n.popups.update(|p| {
                    p.retain(|o| *o != id);
                    p.insert(0, id);
                });
            }
        }
        Some("closed") => {
            let Some(id) = e["id"].as_u64().map(|i| i as u32) else {
                return;
            };
            n.all.update(|all| all.retain(|o| o.id != id));
            hide(id);
        }
        // The desk's own notifications' buttons are known by their keys,
        // and a click on one itself by its id.
        Some("invoked") => {
            match (e["action"].as_str(), e["id"].as_u64()) {
                (Some("default"), Some(id)) => crate::screenshot::clicked(id as u32),
                (Some(action), _) => {
                    let _ = crate::status::invoked(action) || crate::screenshot::invoked(action);
                }
                _ => {}
            }
        }
        Some("settings") => {
            let quiet = e["quiet"].as_bool().unwrap_or(false);
            n.quiet.set(quiet);
            if quiet {
                n.popups.set(Vec::new());
            }
        }
        _ => {}
    }
}

/// Every notification there is, the newest first.
pub fn all() -> Signal<Vec<Notice>> {
    notifs().all
}

/// Whether the service is there to show any.
pub fn up() -> Signal<bool> {
    notifs().up
}

pub fn quiet() -> Signal<bool> {
    notifs().quiet
}

/// The corner is done with it; it is kept all the same.
pub fn hide(id: u32) {
    notifs().popups.update(|p| p.retain(|o| *o != id));
}

/// None shows in the corner any more (the center shows them all).
pub fn hide_all() {
    notifs().popups.set(Vec::new());
}

pub fn dismiss(id: u32) {
    tell(json!({ "do": "dismiss", "notification": id }));
}

pub fn dismiss_all() {
    tell(json!({ "do": "dismiss-all" }));
}

/// Does one of its actions, as its program says what that is.
pub fn invoke(id: u32, action: &str) {
    tell(json!({ "do": "invoke", "notification": id, "action": action }));
}

/// Sends a notification of the desk's own: `notify` with what the
/// service's request takes, but `do`.
pub fn notify(mut request: Value) {
    request["do"] = json!("notify");
    tell(request);
}

pub fn set_quiet(on: bool) {
    tell(json!({ "do": "set", "quiet": on }));
}
