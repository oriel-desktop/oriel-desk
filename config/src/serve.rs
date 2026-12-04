//! The socket, `$XDG_RUNTIME_DIR/oriel/config.sock`: one task that holds
//! the [`Store`] and answers what is asked there (`IPC.md` beside the
//! crate says all of it). Every program of the desktop follows its
//! settings here.
//!
//! Whoever can connect can change any program's settings. The socket is
//! the user's own, as is the compositor's, and is only as safe as that.

use oriel_ipc::server::{self, Asked, Limits, Listeners, Service};
use oriel_ipc::{Refusal, event};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::net::UnixListener;
use tokio::sync::mpsc;

use crate::store::{Settings, Store, only, valid_namespace};

pub const SERVICE: Service = Service {
    name: "oriel-config",
    protocol: 1,
    version: env!("CARGO_PKG_VERSION"),
};

/// Every program that follows its settings stays connected, so there is
/// room for more than a service with one interface needs.
const LIMITS: Limits = Limits {
    connections: 64,
    backlog: 256,
};

/// What can be asked; `hello` is answered by oriel-ipc. Those with
/// nothing to say are written with braces all the same: serde lets
/// anything through alongside a bare name.
#[derive(Debug, Deserialize)]
#[serde(tag = "do", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Request {
    /// What is set, in the namespaces named or in all of them.
    Get { namespaces: Option<Vec<String>> },
    /// Sets keys, by namespace; `null` unsets one. All of it or nothing.
    Set { settings: Map<String, Value> },
    /// From now on, say what changes in the namespaces named, or in all
    /// of them, starting with what is set.
    Subscribe { namespaces: Option<Vec<String>> },
    /// Reads the files again, for when they were changed by hand.
    Reload {},
}

/// Which namespaces a connection asked about; `None` is all of them.
type Wants = Option<Vec<String>>;

pub async fn run(mut store: Store, listener: UnixListener) {
    let (inputs, mut asked) = mpsc::channel(16);
    tokio::spawn(server::serve(
        listener,
        SERVICE,
        LIMITS,
        inputs,
        |asked: Asked<Request>| asked,
    ));
    let mut listeners = Listeners::<Wants>::default();
    while let Some(Asked { request, reply }) = asked.recv().await {
        match request {
            Request::Get { namespaces } => {
                let answer =
                    named(&namespaces).map(|()| settings(store.get(namespaces.as_deref())));
                reply.answer(answer);
            }
            Request::Set { settings } => match store.set(&settings) {
                Ok(changed) => {
                    reply.answer(Ok(Value::Null));
                    tell(&mut listeners, &changed);
                }
                Err(refusal) => reply.answer(Err(refusal)),
            },
            Request::Subscribe { namespaces } => {
                if let Err(refusal) = named(&namespaces) {
                    reply.answer(Err(refusal));
                    continue;
                }
                let now = event(
                    "settings",
                    json!({ "settings": settings(store.get(namespaces.as_deref())) }),
                );
                if let Some(subscriber) = reply.subscribe([now]) {
                    listeners.add(subscriber, namespaces);
                }
            }
            Request::Reload {} => match store.reload() {
                Ok(changed) => {
                    reply.answer(Ok(Value::Null));
                    tell(&mut listeners, &changed);
                }
                Err(error) => reply.answer(Err(Refusal::failed(format!(
                    "the settings could not be read: {error}"
                )))),
            },
        }
    }
}

/// Asking about a namespace that cannot be is a mistake that should show.
fn named(namespaces: &Wants) -> Result<(), Refusal> {
    match namespaces.iter().flatten().find(|n| !valid_namespace(n)) {
        Some(wrong) => Err(Refusal::bad_request(format!(
            "`{wrong}` is not a namespace"
        ))),
        None => Ok(()),
    }
}

/// Tells each listener what changed in the namespaces it follows, one
/// event for one change however many keys it was, and nothing to those
/// it does not concern.
fn tell(listeners: &mut Listeners<Wants>, changed: &Settings) {
    if changed.is_empty() {
        return;
    }
    listeners.tell_each(|wants| {
        let theirs = match wants {
            None => changed.clone(),
            Some(namespaces) => only(changed, namespaces),
        };
        (!theirs.is_empty()).then(|| event("changed", json!({ "settings": settings(theirs) })))
    });
}

fn settings(settings: Settings) -> Value {
    serde_json::to_value(settings).unwrap_or_default()
}
