//! What the bus sees of screenshots: each call passed on to the daemon,
//! and its answer awaited, which takes as long as the user does when
//! they choose where.

use std::collections::HashMap;

use tokio::sync::{mpsc, oneshot};
use zbus::message::Header;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{ObjectServer, interface};

use super::{Call, TARGETS};
use crate::daemon::{Input, gone};

type Results = HashMap<String, OwnedValue>;

/// `org.freedesktop.impl.portal.Screenshot`.
pub struct Screenshot(pub mpsc::Sender<Input>);

impl Screenshot {
    /// Passes a call on, with the request there for the program to give
    /// up waiting while it is answered.
    async fn send<T>(
        &self,
        server: &ObjectServer,
        handle: &OwnedObjectPath,
        call: impl FnOnce(oneshot::Sender<T>) -> Call,
    ) -> zbus::fdo::Result<T> {
        server.at(handle, Request(self.0.clone())).await?;
        let (done, answer) = oneshot::channel();
        let _ = self.0.send(Input::Screenshot(call(done))).await;
        let answer = answer.await.map_err(gone);
        let _ = server.remove::<Request, _>(handle).await;
        answer
    }
}

#[interface(name = "org.freedesktop.impl.portal.Screenshot")]
impl Screenshot {
    async fn screenshot(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        handle: OwnedObjectPath,
        app_id: String,
        _parent_window: String,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<(u32, Results)> {
        let interactive = options.get("interactive");
        let interactive = interactive.and_then(|value| value.downcast_ref::<bool>().ok());
        let target = options.get("target");
        let target = target.and_then(|value| value.downcast_ref::<u32>().ok());
        let request = handle.clone();
        let answer = self
            .send(server, &handle, |done| Call::Take {
                request,
                app: app_id,
                interactive: interactive.unwrap_or(false),
                target,
                done,
            })
            .await?;
        Ok(match answer {
            Ok(uri) => (0, results("uri", Value::from(uri))?),
            Err(response) => (response, Results::new()),
        })
    }

    async fn pick_color(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        handle: OwnedObjectPath,
        app_id: String,
        _parent_window: String,
        _options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<(u32, Results)> {
        let request = handle.clone();
        let answer = self
            .send(server, &handle, |done| Call::Pick {
                request,
                app: app_id,
                done,
            })
            .await?;
        Ok(match answer {
            Ok([red, green, blue]) => (0, results("color", Value::from((red, green, blue)))?),
            Err(response) => (response, Results::new()),
        })
    }

    #[zbus(property)]
    fn available_targets(&self) -> u32 {
        TARGETS
    }

    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        3
    }
}

fn results(key: &str, value: Value<'_>) -> zbus::fdo::Result<Results> {
    let value =
        OwnedValue::try_from(value).map_err(|err| zbus::fdo::Error::Failed(err.to_string()))?;
    Ok(Results::from([(key.to_owned(), value)]))
}

/// A screenshot or a colour, as the portal closes it.
struct Request(mpsc::Sender<Input>);

#[interface(name = "org.freedesktop.impl.portal.Request")]
impl Request {
    async fn close(&self, #[zbus(header)] header: Header<'_>) -> zbus::fdo::Result<()> {
        let Some(path) = header.path() else {
            return Ok(());
        };
        let (done, answer) = oneshot::channel();
        let call = Call::Close {
            request: OwnedObjectPath::from(path.to_owned()),
            done,
        };
        let _ = self.0.send(Input::Screenshot(call)).await;
        answer.await.map_err(gone)
    }
}
