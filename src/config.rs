//! The desk's settings, kept by oriel-config and followed, so that the
//! settings window (or `oriel-config set`) changing one is seen at once:
//! `oriel.desk` for how the desktop looks (`mode`, `font`,
//! `wallpaper-fit`) and its workspaces (`workspaces`), and `oriel.dock`
//! for what is kept in the dock (`pinned`). Each program keeps its own
//! defaults, so a key that is not set is simply not there, and what
//! reads it says what it then is.
//!
//! What was last heard is kept while the settings are away, so that the
//! desktop does not change because a service restarted.

use std::cell::OnceCell;
use std::path::PathBuf;

use oriel_ui::{Signal, signal};
use serde_json::{Map, Value, json};

use crate::link::{Link, Said};

/// How the desktop looks.
pub const DESK: &str = "oriel.desk";
/// What is kept in the dock.
pub const DOCK: &str = "oriel.dock";

thread_local! {
    /// Every key of both namespaces as last heard, by namespace; whether
    /// the settings have been heard at least once; and the link.
    static CONFIG: OnceCell<(Signal<Map<String, Value>>, Signal<bool>, Link)> =
        const { OnceCell::new() };
}

/// The settings' socket, which oriel-config keeps.
fn socket() -> Option<PathBuf> {
    std::env::var_os("ORIEL_CONFIG_SOCKET")
        .map(PathBuf::from)
        .or_else(|| crate::link::runtime("config.sock"))
}

/// Starts following them. Called once, before anything asks.
pub fn start() {
    let known = signal(Map::new());
    let ready = signal(false);
    let link = Link::open(
        "oriel-config",
        socket,
        vec![json!({"do": "subscribe", "namespaces": [DESK, DOCK]})],
        move |said| {
            let Said::Event(e) = said else { return };
            let Some(said) = e["settings"].as_object() else {
                return;
            };
            match e["event"].as_str() {
                // Everything there is: what is not there is unset.
                Some("settings") => {
                    known.set(said.clone());
                    ready.set(true);
                }
                // Only what changed; `null` when unset.
                Some("changed") => known.update(|known| merge(known, said)),
                _ => {}
            }
        },
    );
    CONFIG.with(|c| {
        let _ = c.set((known, ready, link));
    });
}

/// Puts what changed into what is known, taking out what was unset.
fn merge(known: &mut Map<String, Value>, changed: &Map<String, Value>) {
    for (ns, keys) in changed {
        let Some(keys) = keys.as_object() else {
            continue;
        };
        let ours = known
            .entry(ns.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(ours) = ours.as_object_mut() else {
            continue;
        };
        for (key, value) in keys {
            match value {
                Value::Null => ours.remove(key),
                value => ours.insert(key.clone(), value.clone()),
            };
        }
    }
}

fn known() -> (Signal<Map<String, Value>>, Signal<bool>, Link) {
    CONFIG.with(|c| c.get().expect("config::start was called").clone())
}

/// Whether the settings have been heard at least once, followed.
pub fn ready() -> bool {
    known().1.get()
}

/// A key's value, followed when read in a closure; `None` when unset.
pub fn get(ns: &str, key: &str) -> Option<Value> {
    known()
        .0
        .with(|k| k.get(ns).and_then(|keys| keys.get(key)).cloned())
}

/// A key's value as text, followed; `None` when unset or not text.
pub fn word(ns: &str, key: &str) -> Option<String> {
    get(ns, key).and_then(|v| v.as_str().map(str::to_owned))
}

/// Sets a key (`null` unsets it). It is taken as set at once, so that
/// what follows it does not wait for the service, which then says so too.
pub fn set(ns: &str, key: &str, value: Value) {
    let (known, _, link) = known();
    let change = Map::from_iter([(ns.to_owned(), json!({ key: value.clone() }))]);
    known.update(|known| merge(known, &change));
    link.tell(json!({"do": "set", "settings": change}));
}
