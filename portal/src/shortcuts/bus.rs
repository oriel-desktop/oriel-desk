//! What the bus sees of global shortcuts: each call passed on to the
//! daemon, and its answer awaited.

use tokio::sync::{mpsc, oneshot};
use zbus::message::Header;
use zbus::zvariant::OwnedObjectPath;
use zbus::{ObjectServer, interface};

use super::{Call, Options, Wanted, wanted};
use crate::daemon::{Input, gone};

/// What the portal is answered when what it asked for could not be done.
const FAILED: u32 = 2;

/// `org.freedesktop.impl.portal.GlobalShortcuts`.
pub struct GlobalShortcuts(pub mpsc::Sender<Input>);

impl GlobalShortcuts {
    async fn ask<T>(&self, call: impl FnOnce(oneshot::Sender<T>) -> Call) -> zbus::fdo::Result<T> {
        let (done, answer) = oneshot::channel();
        let _ = self.0.send(Input::Shortcuts(call(done))).await;
        answer.await.map_err(gone)
    }
}

#[interface(name = "org.freedesktop.impl.portal.GlobalShortcuts")]
impl GlobalShortcuts {
    async fn create_session(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        _handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        app_id: String,
        _options: Options,
    ) -> zbus::fdo::Result<(u32, Options)> {
        // The portal asks programs outside a sandbox to say who they are
        // before they have shortcuts, so this is not to be: oriel would
        // know such a shortcut by nothing that stays the same.
        if app_id.is_empty() {
            return Ok((FAILED, Options::new()));
        }
        server.at(&session_handle, Session(self.0.clone())).await?;
        // What oriel's names are made of.
        let app = app_id.replace([':', ' '], "-");
        let session = session_handle;
        self.ask(|done| Call::Create { session, app, done }).await?;
        Ok((0, Options::new()))
    }

    async fn bind_shortcuts(
        &self,
        _handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        shortcuts: Vec<(String, Options)>,
        _parent_window: String,
        _options: Options,
    ) -> zbus::fdo::Result<(u32, Options)> {
        let shortcuts = shortcuts.into_iter().map(|(id, options)| {
            let text = |key: &str| {
                let text = options.get(key);
                text.and_then(|text| text.downcast_ref::<String>().ok())
            };
            let trigger = text("preferred_trigger");
            Wanted {
                id,
                description: text("description").unwrap_or_default(),
                keys: trigger.as_deref().and_then(wanted).into_iter().collect(),
            }
        });
        let shortcuts = shortcuts.collect();
        let session = session_handle;
        let told = self.ask(|done| Call::Bind {
            session,
            shortcuts,
            done,
        });
        Ok(match told.await? {
            Some(told) => (0, told),
            None => (FAILED, Options::new()),
        })
    }

    async fn list_shortcuts(
        &self,
        _handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
    ) -> zbus::fdo::Result<(u32, Options)> {
        let session = session_handle;
        Ok(match self.ask(|done| Call::List { session, done }).await? {
            Some(told) => (0, told),
            None => (FAILED, Options::new()),
        })
    }

    #[zbus(property)]
    fn version(&self) -> u32 {
        1
    }
}

/// A session as the portal closes it, at the path it gave.
struct Session(mpsc::Sender<Input>);

#[interface(name = "org.freedesktop.impl.portal.Session")]
impl Session {
    async fn close(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        #[zbus(header)] header: Header<'_>,
    ) -> zbus::fdo::Result<()> {
        let Some(path) = header.path() else {
            return Ok(());
        };
        let session = OwnedObjectPath::from(path.to_owned());
        let (done, answer) = oneshot::channel();
        let call = Call::Close {
            session: session.clone(),
            done,
        };
        let _ = self.0.send(Input::Shortcuts(call)).await;
        answer.await.map_err(gone)?;
        server.remove::<Self, _>(&session).await?;
        Ok(())
    }

    #[zbus(property)]
    fn version(&self) -> u32 {
        1
    }
}
