//! The socket, `$XDG_RUNTIME_DIR/oriel/osk.sock`: one task, on a thread
//! of its own, that knows whether the keyboard shows and answers what is
//! asked there (`IPC.md` beside the crate says all of it). What it is
//! asked to show or hide it posts to the UI thread, which opens or closes
//! the window; what the UI thread does by itself (the keyboard's own
//! close button, its screen gone) it is told of in turn, so that whoever
//! follows it (oriel-desk's button on the bar) hears of that too.

use oriel_ipc::event;
use oriel_ipc::server::{self, Asked, Limits, Listeners, Service};
use oriel_ui::Remote;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::UnixListener;
use tokio::sync::mpsc;

pub const SERVICE: Service = Service {
    name: "oriel-osk",
    protocol: 1,
    version: env!("CARGO_PKG_VERSION"),
};

/// What can be asked; `hello` is answered by oriel-ipc. Those with
/// nothing to say are written with braces all the same: serde lets
/// anything through alongside a bare name.
#[derive(Debug, Deserialize)]
#[serde(tag = "do", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Request {
    /// From now on, say whether it shows, starting with whether it does.
    Subscribe {},
    /// Shows it, on the screen named (the first, if none is or there is
    /// no such screen); on another screen than it shows on, it goes there.
    Show {
        output: Option<String>,
    },
    Hide {},
    /// Hides it if it shows, else shows it as `show` does.
    Toggle {
        output: Option<String>,
    },
}

/// What the task hears: a request, or the window gone by itself.
pub enum Input {
    Asked(Asked<Request>),
    Closed,
}

/// What the UI thread is told to show: the screen, `Some("")` for
/// whichever is first, `None` for nothing.
pub type Wanted = Remote<Option<String>>;

pub async fn run(
    listener: UnixListener,
    wanted: Wanted,
    inputs: mpsc::Sender<Input>,
    mut heard: mpsc::Receiver<Input>,
) {
    tokio::spawn(server::serve(
        listener,
        SERVICE,
        Limits::default(),
        inputs,
        Input::Asked,
    ));
    let mut shown = false;
    let mut listeners = Listeners::<()>::default();
    while let Some(input) = heard.recv().await {
        let was = shown;
        match input {
            Input::Closed => shown = false,
            Input::Asked(Asked { request, reply }) => match request {
                Request::Subscribe {} => {
                    if let Some(s) = reply.subscribe([state(shown)]) {
                        listeners.add(s, ());
                    }
                    continue;
                }
                Request::Show { output } => {
                    wanted.set(Some(output.unwrap_or_default()));
                    shown = true;
                    reply.answer(Ok(json!({"shown": true})));
                }
                Request::Hide {} => {
                    wanted.set(None);
                    shown = false;
                    reply.answer(Ok(json!({"shown": false})));
                }
                Request::Toggle { output } => {
                    shown = !shown;
                    wanted.set(shown.then(|| output.unwrap_or_default()));
                    reply.answer(Ok(json!({"shown": shown})));
                }
            },
        }
        if shown != was {
            listeners.tell(&state(shown));
        }
    }
}

fn state(shown: bool) -> Value {
    event("state", json!({"shown": shown}))
}

/// Says a request to the keyboard that runs, for the command line, and
/// what it answered.
pub fn ask(request: Value) -> Result<Value, String> {
    let path =
        oriel_ipc::socket_path("osk", "ORIEL_OSK_SOCKET").ok_or("XDG_RUNTIME_DIR is not set")?;
    let mut client = oriel_ipc::client::Client::connect(&path)
        .map_err(|e| format!("oriel-osk is not running ({}): {e}", path.display()))?;
    match client.call(request, std::time::Duration::from_secs(3)) {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(refusal)) => Err(refusal.message),
        Err(e) => Err(e.to_string()),
    }
}
