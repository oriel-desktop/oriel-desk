//! The window's socket, `$XDG_RUNTIME_DIR/oriel/settings.sock`, for as long
//! as the window is open: `show` there brings it forward at a page, so
//! that `oriel-settings PAGE` started again finds the one that is open
//! rather than making another (`IPC.md` beside the crate). The settings
//! themselves are oriel-config's.

use oriel_ipc::Refusal;
use oriel_ipc::server::{self, Asked, Limits, Service};
use oriel_ui::UiDispatcher;
use serde::Deserialize;
use serde_json::Value;
use tokio::net::UnixListener;
use tokio::sync::mpsc;

pub const SERVICE: Service = Service {
    name: "oriel-settings",
    protocol: 1,
    version: env!("CARGO_PKG_VERSION"),
};

/// Only a command line or the desk asks, now and then.
const LIMITS: Limits = Limits {
    connections: 8,
    backlog: 16,
};

/// What can be asked; `hello` is answered by oriel-ipc.
#[derive(Debug, Deserialize)]
#[serde(tag = "do", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Request {
    /// Brings the window forward, at a page or tab if one is named.
    Show { page: Option<String> },
}

pub async fn run(listener: UnixListener, ui: UiDispatcher) {
    let (inputs, mut asked) = mpsc::channel(4);
    tokio::spawn(server::serve(
        listener,
        SERVICE,
        LIMITS,
        inputs,
        |asked: Asked<Request>| asked,
    ));
    while let Some(Asked { request, reply }) = asked.recv().await {
        let Request::Show { page } = request;
        if let Some(page) = page.as_deref().filter(|p| crate::named(p).is_none()) {
            reply.answer(Err(Refusal::bad_request(format!(
                "`{page}` is neither a page nor a tab"
            ))));
        } else {
            ui.post(move || crate::open(page.as_deref()));
            reply.answer(Ok(Value::Null));
        }
    }
}
