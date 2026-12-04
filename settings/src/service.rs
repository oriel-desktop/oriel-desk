//! The services the window shows what of, each over its socket:
//! oriel-config, which keeps every program's settings, the desk's
//! (`oriel.desk`) and the dock's (`oriel.dock`) among them;
//! xdg-desktop-portal-oriel, which keeps
//! what applications were let have; the compositor, which
//! keeps the screens, the keyboards' layouts and what the touchpads and
//! mice do; oriel-notify; and oriel-share. The window shows only what
//! they say, so that it, a second window and the command line never
//! disagree: a thread for each follows it and hands what it says to the
//! window, and a change is sent and shows once the service tells of it.

use std::time::Duration;

use oriel_ipc::client::{Client, Incoming};
use oriel_ui::{Remote, Signal, background, signal};
use serde_json::{Map, Value, json};

/// The desk's namespace in the settings, and the dock's.
pub const DESK: &str = "oriel.desk";
pub const DOCK: &str = "oriel.dock";
/// The input method's, oriel-im's.
pub const IM: &str = "oriel.im";

/// How often a connection is tried again while there is none.
const RETRY: Duration = Duration::from_secs(2);
/// How long a request may take to be answered.
const ANSWER: Duration = Duration::from_secs(3);

/// What the portal keeps that the window shows.
#[derive(Clone, Default, PartialEq)]
pub struct Portal {
    /// Each question, with each application's answer, by app id.
    pub permissions: Map<String, Value>,
}

/// What the compositor says of what can be set of it.
#[derive(Clone, Default, PartialEq)]
pub struct Compositor {
    /// `outputs`' answer: `outputs` and `trying`.
    pub outputs: Value,
    /// `keyboards`' answer: `all`, `own`, `current`, `devices`.
    pub keyboards: Value,
    /// `pointers`' answer: `touchpad`, `mouse`, `devices`.
    pub pointers: Value,
}

/// What oriel-notify says: how many it keeps, and whether it is quiet.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Notify {
    pub count: usize,
    pub quiet: bool,
}

/// What the services say, each `None` while it cannot be reached.
#[derive(Clone, Copy)]
pub struct Services {
    /// Every key of the three namespaces, by namespace.
    pub config: Signal<Option<Map<String, Value>>>,
    pub portal: Signal<Option<Portal>>,
    pub compositor: Signal<Option<Compositor>>,
    pub notify: Signal<Option<Notify>>,
    /// oriel-share's `status`.
    pub share: Signal<Option<Value>>,
    /// What went wrong with the last change, emptied when one goes well.
    pub error: Signal<Option<String>>,
    /// What the displays' pages have changed and not yet applied, by the
    /// outputs' names, kept while the window is open whichever of the two
    /// shows; and the output they are about.
    pub draft: Signal<Map<String, Value>>,
    pub screen: Signal<String>,
}

impl Services {
    pub fn start() -> Services {
        let s = Services {
            config: signal(None),
            portal: signal(None),
            compositor: signal(None),
            notify: signal(None),
            share: signal(None),
            error: signal(None),
            draft: signal(Map::new()),
            screen: signal(String::new()),
        };
        follow(
            Service::Config,
            json!({"do": "subscribe", "namespaces": [DESK, DOCK, IM]}),
            Map::new(),
            heard_config,
            s.config.remote(),
        );
        follow(
            Service::Portal,
            json!({"do": "subscribe"}),
            Portal::default(),
            heard_portal,
            s.portal.remote(),
        );
        follow(
            Service::Compositor,
            json!({"do": "subscribe"}),
            Compositor::default(),
            heard_compositor,
            s.compositor.remote(),
        );
        follow(
            Service::Notify,
            json!({"do": "subscribe"}),
            Notify::default(),
            heard_notify,
            s.notify.remote(),
        );
        follow(
            Service::Share,
            json!({"do": "subscribe"}),
            Value::Null,
            heard_share,
            s.share.remote(),
        );
        s
    }

    /// A key's value, followed; `None` when unset or the settings away.
    pub fn get(self, ns: &str, key: &str) -> Option<Value> {
        self.config.with(|c| {
            c.as_ref()
                .and_then(|c| c.get(ns))
                .and_then(|keys| keys.get(key))
                .cloned()
        })
    }

    /// A key's value as text, followed.
    pub fn word(self, ns: &str, key: &str) -> Option<String> {
        self.get(ns, key)
            .and_then(|v| v.as_str().map(str::to_owned))
    }

    /// Sets a key of the settings (`null` unsets it).
    pub fn set(self, ns: &str, key: &str, value: Value) {
        let request = json!({"do": "set", "settings": {ns: {key: value}}});
        self.tell(Service::Config, request);
    }

    /// Sends a request to a service, off the UI thread.
    pub fn tell(self, service: Service, request: Value) {
        call(service, request, self.error);
    }

    /// Sends requests to a service in order on one connection, off the UI
    /// thread, stopping at the first that fails.
    pub fn tell_all(self, service: Service, requests: Vec<Value>) {
        let error = self.error;
        background(
            move || -> Result<(), String> {
                if requests.is_empty() {
                    return Ok(());
                }
                let mut client = service.connect()?;
                for request in requests {
                    match client.call(request, ANSWER) {
                        Ok(Ok(_)) => {}
                        Ok(Err(refusal)) => return Err(refusal.message),
                        Err(err) => return Err(err.to_string()),
                    }
                }
                Ok(())
            },
            move |result: Result<(), String>| error.set(result.err()),
        );
    }

    /// Sends a request and hands its answer to `then`, on the UI thread.
    pub fn ask(
        self,
        service: Service,
        request: Value,
        then: impl FnOnce(Result<Value, String>) + 'static,
    ) {
        background(move || ask(service, request), then);
    }
}

#[derive(Clone, Copy)]
pub enum Service {
    Config,
    Portal,
    Compositor,
    Notify,
    Share,
}

impl Service {
    fn connect(self) -> Result<Client, String> {
        let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
        let (name, variable, missing) = match self {
            Service::Config => (
                "config",
                "ORIEL_CONFIG_SOCKET",
                "oriel-config is not running",
            ),
            Service::Portal => (
                "portal",
                "ORIEL_PORTAL_SOCKET",
                "xdg-desktop-portal-oriel is not running",
            ),
            Service::Compositor => (display.as_str(), "ORIEL_SOCKET", "oriel does not answer"),
            Service::Notify => (
                "notify",
                "ORIEL_NOTIFY_SOCKET",
                "oriel-notify is not running",
            ),
            Service::Share => ("share", "ORIEL_SHARE_SOCKET", "oriel-share is not running"),
        };
        oriel_ipc::socket_path(name, variable)
            .and_then(|p| Client::connect(&p).ok())
            .ok_or_else(|| missing.to_owned())
    }
}

/// Puts what the settings' socket tells into what is known: everything at
/// `settings`, what changed (`null` when unset) at `changed`.
fn heard_config(known: &mut Map<String, Value>, event: &Value, _: &mut Client) -> bool {
    let Some(said) = event["settings"].as_object() else {
        return false;
    };
    match event["event"].as_str() {
        Some("settings") => *known = said.clone(),
        Some("changed") => {
            for (ns, keys) in said {
                let ours = known
                    .entry(ns.clone())
                    .or_insert_with(|| Value::Object(Map::new()));
                let (Some(ours), Some(keys)) = (ours.as_object_mut(), keys.as_object()) else {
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
        _ => return false,
    }
    true
}

/// Keeps the answers from what the portal tells.
fn heard_portal(known: &mut Portal, event: &Value, _: &mut Client) -> bool {
    match event["event"].as_str() {
        Some("permission") => {
            let Some(name) = event["permission"].as_str() else {
                return false;
            };
            known
                .permissions
                .insert(name.to_owned(), event["apps"].clone());
        }
        _ => return false,
    }
    true
}

/// Asks the compositor again about what an event says changed; at first
/// (`null`), about all of it.
fn heard_compositor(known: &mut Compositor, event: &Value, client: &mut Client) -> bool {
    let name = event["event"].as_str();
    let first = event.is_null();
    let mut ask = |what: &str| match client.call(json!({"do": what}), ANSWER) {
        Ok(Ok(answer)) => answer,
        _ => Value::Null,
    };
    let mut changed = false;
    if first || matches!(name, Some("output" | "output-removed" | "output-settings")) {
        known.outputs = ask("outputs");
        changed = true;
    }
    if first || matches!(name, Some("layout" | "keyboards")) {
        known.keyboards = ask("keyboards");
        changed = true;
    }
    if first || name == Some("pointers") {
        known.pointers = ask("pointers");
        changed = true;
    }
    changed
}

fn heard_notify(known: &mut Notify, event: &Value, _: &mut Client) -> bool {
    match event["event"].as_str() {
        Some("state") => {
            known.count = event["notifications"].as_array().map_or(0, Vec::len);
            known.quiet = event["quiet"].as_bool().unwrap_or(false);
        }
        Some("notified") if event["replaced"] != true => known.count += 1,
        Some("closed") => known.count = known.count.saturating_sub(1),
        Some("settings") => known.quiet = event["quiet"].as_bool().unwrap_or(false),
        _ => return false,
    }
    true
}

fn heard_share(known: &mut Value, event: &Value, _: &mut Client) -> bool {
    if event["event"] != "status" {
        return false;
    }
    *known = event.clone();
    true
}

/// Follows a service on a thread of its own: subscribes, keeps what it
/// tells by `heard` (first told `null`, once subscribed), and sets
/// `shown` to that after each read (`None` while there is no connection),
/// trying again while there is none.
fn follow<S: Clone + Send + 'static>(
    service: Service,
    subscribe: Value,
    empty: S,
    heard: fn(&mut S, &Value, &mut Client) -> bool,
    shown: Remote<Option<S>>,
) {
    std::thread::spawn(move || {
        loop {
            if let Ok(mut client) = service.connect()
                && matches!(client.call(subscribe.clone(), ANSWER), Ok(Ok(_)))
            {
                let mut known = empty.clone();
                heard(&mut known, &Value::Null, &mut client);
                shown.set(Some(known.clone()));
                'connected: loop {
                    let Ok(incoming) = client.dispatch() else {
                        break 'connected;
                    };
                    // What `heard` asked meanwhile may have kept events
                    // back, which the next `dispatch` gives at once.
                    let idle = incoming.is_empty();
                    let mut changed = false;
                    for each in incoming {
                        if let Incoming::Event(event) = each {
                            changed |= heard(&mut known, &event, &mut client);
                        }
                    }
                    if changed {
                        shown.set(Some(known.clone()));
                    }
                    if idle && client.wait(None).is_err() {
                        break 'connected;
                    }
                }
            }
            shown.set(None);
            std::thread::sleep(RETRY);
        }
    });
}

/// Has the compositor bring this process's window forward (out of being
/// minimized, onto the workspace that shows), off the UI thread.
pub fn bring_forward() {
    std::thread::spawn(|| {
        let Ok(Value::Array(windows)) = ask(Service::Compositor, json!({"do": "windows"})) else {
            return;
        };
        let ours = windows
            .iter()
            .find(|w| w["pid"] == std::process::id() && w["app"] == "oriel-settings");
        if let Some(id) = ours.and_then(|w| w["id"].as_u64()) {
            let _ = ask(
                Service::Compositor,
                json!({"do": "focus-window", "window": id}),
            );
        }
    });
}

/// One request on a connection of its own.
fn ask(service: Service, request: Value) -> Result<Value, String> {
    let mut client = service.connect()?;
    match client.call(request, ANSWER) {
        Ok(Ok(answer)) => Ok(answer),
        Ok(Err(refusal)) => Err(refusal.message),
        Err(err) => Err(err.to_string()),
    }
}

/// Sends one request off the UI thread; what went wrong is put in
/// `error`, which is emptied when it goes well.
fn call(service: Service, request: Value, error: Signal<Option<String>>) {
    background(
        move || ask(service, request).map(drop),
        move |result: Result<(), String>| error.set(result.err()),
    );
}
