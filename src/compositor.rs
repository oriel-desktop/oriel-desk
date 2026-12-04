//! What the compositor tells of its windows, followed over its own socket
//! (`ORIEL_SOCKET`), and what the desktop asks it to do to them.
//!
//! After `subscribe` oriel says every window there is as though it had
//! just come, then each change: `window` (it came, or something of it
//! changed, with all of it), `window-closed`, `focus` and `attention`. That
//! is all this keeps, with which workspace the primary screen shows
//! (`workspace`) and how many there are (`workspaces`); when the connection is lost there are no windows
//! until it is made again and they are told anew. The desk's keys are
//! asked for here too (`bind-shortcut`), and passed to `crate::keys`
//! when pressed and let go of, and Alt+Tab is had to open the
//! compositor's task switcher (`switcher`). The colours of what the
//! compositor draws itself are told here as well (`theme`), following
//! the desk's mode, and its words in the session's language (`words`,
//! `crate::words`), and how many workspaces the primary screen has is
//! kept at `workspaces` in `oriel.desk` (four while unset).

use std::cell::OnceCell;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use oriel_ui::{Signal, effect, memo, signal, untrack};
use serde_json::{Value, json};

use crate::config::{self, DESK};
use crate::link::{Link, Said};

/// A window as the compositor tells of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Win {
    pub id: u64,
    /// Its app id, which may be empty.
    pub app: String,
    pub title: String,
    pub minimized: bool,
    /// The icon it gave itself: a name in the icon theme, or the path of
    /// a picture.
    pub icon: Option<String>,
    /// What `ext-foreign-toplevel-list` calls it, by which its picture is
    /// captured.
    pub identifier: String,
    /// The screen it is on, and its workspace: none on a screen other
    /// than the primary one, which alone has workspaces.
    pub output: Option<String>,
    pub workspace: Option<usize>,
}

impl Win {
    /// Whether it shows on the screen of that name, minimized or not:
    /// it is there, and on the workspace there, if it has one.
    pub fn on(&self, output: &str, shown: Option<usize>) -> bool {
        self.output.as_deref() == Some(output)
            && (self.workspace.is_none() || self.workspace == shown)
    }
}

/// The windows, as signals the dock follows.
#[derive(Clone, Copy)]
pub struct Windows {
    /// In the order they came.
    pub all: Signal<Vec<Win>>,
    pub focused: Signal<Option<u64>>,
    /// The windows by when they last had the focus, the latest first;
    /// those that never had it are not there.
    pub recent: Signal<Vec<u64>>,
    /// Those that asked for the focus and were not given it, until they
    /// have it.
    pub calling: Signal<Vec<u64>>,
    /// The workspace the primary screen shows.
    pub workspace: Signal<Option<usize>>,
    /// How many workspaces there are.
    pub workspaces: Signal<usize>,
    /// The name of the primary screen, the one the compositor says shows
    /// a workspace: chosen in the settings, so not always the first.
    /// Kept while the connection is lost, and told anew on connecting.
    pub primary: Signal<Option<String>>,
}

thread_local! {
    static WINDOWS: OnceCell<(Windows, Link)> = const { OnceCell::new() };
}

/// The socket: `ORIEL_SOCKET`, as the session tells programs, or the one
/// beside the Wayland display.
pub fn socket() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("ORIEL_SOCKET") {
        return Some(path.into());
    }
    let display = std::env::var("WAYLAND_DISPLAY").ok()?;
    crate::link::runtime(&format!("{display}.sock"))
}

/// What the desk's shortcuts are called before their own names.
const SHORTCUTS: &str = "oriel-desk:";

/// How many workspaces the primary screen has while nothing is set, and
/// the bounds kept (for Super+1 to Super+9).
const DEFAULT_WORKSPACES: usize = 4;
const MIN_WORKSPACES: usize = 1;
const MAX_WORKSPACES: usize = 9;

/// Starts following the compositor. Called once, before anything asks.
pub fn start() {
    let w = Windows {
        all: signal(Vec::new()),
        focused: signal(None),
        recent: signal(Vec::new()),
        calling: signal(Vec::new()),
        workspace: signal(None),
        workspaces: signal(0),
        primary: signal(None),
    };
    let connected = signal(false);
    // Alt+Tab's switcher, which the compositor leaves to the programs
    // until the interface asks for it, and the desk's keys, asked for
    // again on every connection.
    let asked = [
        json!({"do": "subscribe"}),
        json!({"do": "switcher", "on": true}),
    ]
    .into_iter()
        .chain(crate::keys::all().map(|(name, keys)| {
            json!({"do": "bind-shortcut", "shortcut": format!("{SHORTCUTS}{name}"), "keys": keys})
        }))
        .collect();
    let link = Link::open("oriel", socket, asked, move |said| {
        heard(w, connected, said)
    });
    WINDOWS.with(|c| {
        let _ = c.set((w, link));
    });
    // The colours of what the compositor draws, told whenever the mode
    // changes; what is told while there is no connection is lost, and
    // told again on connecting (`Said::Up`).
    effect(|| tell(json!({"do": "theme", "theme": crate::look::compositor_theme()})));
    // How many workspaces the primary screen has, kept at `workspaces`
    // in `oriel.desk` once the settings have been heard and the
    // compositor is connected, and again whenever it changes.
    let workspaces_tx = start_workspace_sync();
    let wanted = memo(|| parse_workspaces(config::get(DESK, "workspaces").as_ref()));
    effect(move || {
        let target = wanted.get();
        if connected.get() && config::ready() {
            let _ = workspaces_tx.send(target);
        }
    });
}

/// How many workspaces a setting value asks for, clamped to `1..=9`,
/// four while unset or not a number.
fn parse_workspaces(value: Option<&Value>) -> usize {
    value
        .and_then(|v| v.as_u64())
        .map_or(DEFAULT_WORKSPACES, |n| n as usize)
        .clamp(MIN_WORKSPACES, MAX_WORKSPACES)
}

/// A thread that brings the compositor's workspace count to the latest
/// number asked for, so that the UI thread never waits on it and rapid
/// changes do not step on each other.
fn start_workspace_sync() -> mpsc::Sender<usize> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("oriel-workspaces".into())
        .spawn(move || {
            while let Ok(mut target) = rx.recv() {
                while let Ok(newer) = rx.try_recv() {
                    target = newer;
                }
                if let Some(path) = socket() {
                    apply_workspaces(&path, target);
                }
            }
        })
        .expect("a thread for workspaces");
    tx
}

fn apply_workspaces(path: &std::path::Path, target: usize) {
    let Ok(mut client) = oriel_ipc::client::Client::connect(path) else {
        return;
    };
    let wait = Duration::from_secs(3);
    let Ok(Ok(Value::Array(list))) = client.call(json!({"do": "workspaces"}), wait) else {
        return;
    };
    let have = list.len();
    let (action, steps) = if target > have {
        ("add-workspace", target - have)
    } else {
        ("remove-workspace", have - target)
    };
    for _ in 0..steps {
        match client.call(json!({"do": action}), wait) {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                log::warn!("oriel: {action}: {e}");
                return;
            }
            Err(e) => {
                log::warn!("oriel: {action}: {e}");
                return;
            }
        }
    }
}

/// The primary screen among those there are: the one the compositor says
/// it is, or the first while it has said none that is there.
pub fn primary() -> Option<oriel_ui::Output> {
    let outputs = oriel_ui::outputs();
    let named = windows().primary.get();
    let found = outputs.iter().position(|o| Some(&o.name) == named.as_ref());
    outputs.into_iter().nth(found.unwrap_or(0))
}

pub fn windows() -> Windows {
    WINDOWS.with(|c| c.get().expect("compositor::start was called").0)
}

fn tell(request: Value) {
    WINDOWS.with(|c| {
        c.get()
            .expect("compositor::start was called")
            .1
            .tell(request)
    });
}

fn heard(w: Windows, connected: Signal<bool>, said: Said) {
    let event = match said {
        Said::Up => {
            connected.set(true);
            tell(json!({"do": "theme", "theme": untrack(crate::look::compositor_theme)}));
            tell(crate::words::request());
            crate::status::keyboards_changed();
            return;
        }
        Said::Down => {
            connected.set(false);
            w.all.set(Vec::new());
            w.focused.set(None);
            w.recent.set(Vec::new());
            w.calling.set(Vec::new());
            w.workspace.set(None);
            return;
        }
        Said::Event(e) => e,
    };
    let id_of = |v: &Value| v.as_u64();
    match event["event"].as_str() {
        Some("window") => {
            let v = &event["window"];
            let Some(id) = id_of(&v["id"]) else { return };
            let win = Win {
                id,
                app: v["app"].as_str().unwrap_or_default().to_owned(),
                title: v["title"].as_str().unwrap_or_default().to_owned(),
                minimized: v["minimized"].as_bool().unwrap_or(false),
                icon: v["icon"].as_str().map(str::to_owned),
                identifier: v["identifier"].as_str().unwrap_or_default().to_owned(),
                output: v["output"].as_str().map(str::to_owned),
                workspace: v["workspace"].as_u64().map(|n| n as usize),
            };
            w.all
                .update(|all| match all.iter_mut().find(|x| x.id == id) {
                    Some(old) => *old = win,
                    None => all.push(win),
                });
        }
        Some("window-closed") => {
            let Some(id) = id_of(&event["id"]) else {
                return;
            };
            w.all.update(|all| all.retain(|x| x.id != id));
            w.recent.update(|r| r.retain(|&x| x != id));
            w.calling.update(|c| c.retain(|&x| x != id));
        }
        Some("focus") => {
            let id = id_of(&event["window"]);
            w.focused.set(id);
            if let Some(id) = id {
                w.recent.update(|r| {
                    r.retain(|&x| x != id);
                    r.insert(0, id);
                });
                w.calling.update(|c| c.retain(|&x| x != id));
            }
        }
        // The primary screen shows a workspace; the others say none.
        Some("workspace") => {
            if let Some(n) = event["workspace"].as_u64() {
                w.workspace.set(Some(n as usize));
                if let Some(output) = event["output"].as_str()
                    && w.primary.with_untracked(|p| p.as_deref() != Some(output))
                {
                    w.primary.set(Some(output.to_owned()));
                }
            }
        }
        Some("workspaces") => {
            if let Some(n) = event["count"].as_u64() {
                w.workspaces.set(n as usize);
            }
        }
        Some("attention") => {
            let Some(id) = id_of(&event["window"]) else {
                return;
            };
            if w.focused.get_untracked() != Some(id)
                && !w.calling.with_untracked(|c| c.contains(&id))
            {
                w.calling.update(|c| c.push(id));
            }
        }
        Some("shortcut") => {
            if let Some(name) = event["shortcut"]
                .as_str()
                .and_then(|s| s.strip_prefix(SHORTCUTS))
            {
                crate::keys::shortcut(name, event["pressed"] == true);
            }
        }
        // The layout of the keyboard in use, or what is kept of them.
        Some("layout" | "keyboards") => crate::status::keyboards_changed(),
        _ => {}
    }
}

/// Turns the keyboard in use to its next layout.
pub fn next_layout() {
    tell(json!({"do": "switch-layout", "to": "next"}));
}

/// Brings a window forward with its workspace, out of being minimized.
pub fn focus(id: u64) {
    tell(json!({"do": "focus-window", "window": id}));
}

pub fn minimize(id: u64) {
    tell(json!({"do": "minimize", "window": id}));
}

/// Asks a window to close, as its own close button would.
pub fn close(id: u64) {
    tell(json!({"do": "close", "window": id}));
}

/// Opens the overview of the screen that has the focus.
pub fn overview() {
    tell(json!({"do": "overview", "on": true}));
}

/// Opens the overview of the screen that has the focus, or closes it.
pub fn toggle_overview() {
    tell(json!({"do": "overview"}));
}

/// Closes the overview, on whichever screen it is open: what the desk
/// starts or brings out (an application, a panel, the desktop) is to be
/// seen as it is, not behind the overview's cards.
pub fn close_overview() {
    tell(json!({"do": "overview", "on": false}));
}

/// Closes the overview whenever a panel opens.
pub fn close_overview_on(open: Signal<bool>) {
    effect(move || {
        if open.get() {
            close_overview();
        }
    });
}

/// Leaves the compositor, which ends the session.
pub fn quit() {
    tell(json!({"do": "quit"}));
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;

    use super::*;

    #[test]
    fn workspaces_setting_defaults_and_clamps() {
        assert_eq!(parse_workspaces(None), 4);
        assert_eq!(parse_workspaces(Some(&json!("four"))), 4);
        assert_eq!(parse_workspaces(Some(&json!(0))), 1);
        assert_eq!(parse_workspaces(Some(&json!(1))), 1);
        assert_eq!(parse_workspaces(Some(&json!(6))), 6);
        assert_eq!(parse_workspaces(Some(&json!(9))), 9);
        assert_eq!(parse_workspaces(Some(&json!(20))), 9);
    }

    #[test]
    fn workspaces_sync_adds_and_removes() {
        let dir = std::env::temp_dir().join(format!("oriel-ws-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("oriel.sock");
        let listener = UnixListener::bind(&sock).unwrap();

        let server = std::thread::spawn(move || {
            let mut count = 1usize;
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap() > 0 {
                    let req: Value = serde_json::from_str(&line).unwrap();
                    let id = req["id"].clone();
                    let ok = match req["do"].as_str() {
                        Some("workspaces") => Value::Array(vec![json!({}); count]),
                        Some("add-workspace") => {
                            count += 1;
                            Value::Null
                        }
                        Some("remove-workspace") => {
                            count -= 1;
                            Value::Null
                        }
                        other => panic!("unexpected request: {other:?}"),
                    };
                    let reply = json!({"id": id, "ok": ok});
                    writeln!(stream, "{reply}").unwrap();
                    line.clear();
                }
            }
            count
        });

        apply_workspaces(&sock, 4);
        apply_workspaces(&sock, 4);
        apply_workspaces(&sock, 2);
        assert_eq!(server.join().unwrap(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
