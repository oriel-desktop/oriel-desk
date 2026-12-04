//! What the bus sees of keeping the screen awake: each call passed on to
//! the daemon, and its answer awaited.

use tokio::sync::{mpsc, oneshot};
use zbus::interface;
use zbus::message::Header;

use super::Call;
use crate::daemon::{Input, gone};

/// `org.freedesktop.ScreenSaver`, at both paths programs look for it.
pub struct ScreenSaver(pub mpsc::Sender<Input>);

#[interface(name = "org.freedesktop.ScreenSaver")]
impl ScreenSaver {
    async fn inhibit(
        &self,
        #[zbus(header)] header: Header<'_>,
        application_name: String,
        reason_for_inhibit: String,
    ) -> zbus::fdo::Result<u32> {
        let (cookie, answer) = oneshot::channel();
        let call = Call::Inhibit {
            sender: sender(&header),
            app: application_name,
            why: reason_for_inhibit,
            cookie,
        };
        let _ = self.0.send(Input::Inhibit(call)).await;
        answer.await.map_err(gone)
    }

    async fn un_inhibit(&self, #[zbus(header)] header: Header<'_>, cookie: u32) {
        let call = Call::UnInhibit {
            sender: sender(&header),
            cookie,
        };
        let _ = self.0.send(Input::Inhibit(call)).await;
    }
}

fn sender(header: &Header<'_>) -> String {
    header
        .sender()
        .map(|name| name.to_string())
        .unwrap_or_default()
}
