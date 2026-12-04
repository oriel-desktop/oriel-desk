//! `org.freedesktop.Notifications` on the session bus, as the
//! specification (1.2) has it. It only passes what programs ask on to
//! the service's one task and gives back what that answers; the signals
//! are the task's to send ([`closed`], [`invoked`]).

use std::collections::HashMap;

use tokio::sync::{mpsc, oneshot};
use zbus::object_server::SignalEmitter;
use zbus::zvariant::OwnedValue;
use zbus::{Connection, interface};

use crate::notification::Said;
use crate::service::Input;

pub const NAME: &str = "org.freedesktop.Notifications";
pub const PATH: &str = "/org/freedesktop/Notifications";

/// What a program asked on the bus.
pub enum Call {
    Notify {
        said: Said,
        replaces: u32,
        reply: oneshot::Sender<u32>,
    },
    Close(u32),
}

/// Why a notification went, as the specification numbers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Expired = 1,
    Dismissed = 2,
    Closed = 3,
    Undefined = 4,
}

impl Reason {
    pub fn name(self) -> &'static str {
        match self {
            Reason::Expired => "expired",
            Reason::Dismissed => "dismissed",
            Reason::Closed => "closed",
            Reason::Undefined => "undefined",
        }
    }
}

struct Notifications {
    inputs: mpsc::Sender<Input>,
}

#[interface(name = "org.freedesktop.Notifications")]
impl Notifications {
    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> zbus::fdo::Result<u32> {
        let (reply, answer) = oneshot::channel();
        let said = Said {
            app: app_name,
            icon: app_icon,
            summary,
            body,
            actions,
            hints,
            timeout: expire_timeout,
        };
        let call = Call::Notify {
            said,
            replaces: replaces_id,
            reply,
        };
        let gone = || zbus::fdo::Error::Failed("the service is stopping".into());
        self.inputs
            .send(Input::Bus(call))
            .await
            .map_err(|_| gone())?;
        answer.await.map_err(|_| gone())
    }

    async fn close_notification(&self, id: u32) {
        let _ = self.inputs.send(Input::Bus(Call::Close(id))).await;
    }

    fn get_capabilities(&self) -> Vec<&'static str> {
        vec![
            "actions",
            "body",
            "body-hyperlinks",
            "body-markup",
            "icon-static",
            "persistence",
            "sound",
        ]
    }

    fn get_server_information(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        ("oriel-notify", "oriel", env!("CARGO_PKG_VERSION"), "1.2")
    }

    #[zbus(signal)]
    async fn notification_closed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;
}

/// Connects to the session bus, puts the interface there and asks for
/// the name, taking it from whoever lets it go and else waiting in line
/// for it.
pub async fn connect(inputs: mpsc::Sender<Input>) -> zbus::Result<Connection> {
    let connection = zbus::connection::Builder::session()?
        .serve_at(PATH, Notifications { inputs })?
        .build()
        .await?;
    let flags = zbus::fdo::RequestNameFlags::ReplaceExisting.into();
    match connection.request_name_with_flags(NAME, flags).await? {
        zbus::fdo::RequestNameReply::InQueue => {
            log::warn!("another program has {NAME}; waiting for it to let it go")
        }
        _ => log::info!("{NAME} is ours"),
    }
    Ok(connection)
}

fn emitter(connection: &Connection) -> zbus::Result<SignalEmitter<'_>> {
    SignalEmitter::new(connection, PATH)
}

/// Tells programs that a notification went.
pub async fn closed(connection: &Connection, id: u32, reason: Reason) {
    let sent = match emitter(connection) {
        Ok(e) => Notifications::notification_closed(&e, id, reason as u32).await,
        Err(e) => Err(e),
    };
    if let Err(e) = sent {
        log::warn!("NotificationClosed: {e}");
    }
}

/// Tells programs that one of a notification's actions was chosen.
pub async fn invoked(connection: &Connection, id: u32, action: &str) {
    let sent = match emitter(connection) {
        Ok(e) => Notifications::action_invoked(&e, id, action).await,
        Err(e) => Err(e),
    };
    if let Err(e) = sent {
        log::warn!("ActionInvoked: {e}");
    }
}
