//! What the bus sees of the settings: each call passed on to the daemon,
//! and its answer awaited. The portal hears of changes by
//! `SettingChanged`, which the daemon sends when the desk's settings
//! change them.

use std::collections::HashMap;

use tokio::sync::{mpsc, oneshot};
use zbus::interface;
use zbus::zvariant::OwnedValue;

use super::Call;
use crate::daemon::{Input, gone};

/// What the portal is told when a setting is not here: it then asks the
/// next backend.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.portal.Error")]
pub enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    NotFound(String),
}

/// `org.freedesktop.impl.portal.Settings`.
pub struct Settings(pub mpsc::Sender<Input>);

#[interface(name = "org.freedesktop.impl.portal.Settings")]
impl Settings {
    async fn read_all(
        &self,
        namespaces: Vec<String>,
    ) -> zbus::fdo::Result<HashMap<String, HashMap<String, OwnedValue>>> {
        let (done, answer) = oneshot::channel();
        let call = Call::ReadAll { namespaces, done };
        let _ = self.0.send(Input::Settings(call)).await;
        answer.await.map_err(gone)
    }

    async fn read(&self, namespace: String, key: String) -> Result<OwnedValue, Error> {
        let (done, answer) = oneshot::channel();
        let call = Call::Read {
            namespace,
            key,
            done,
        };
        let _ = self.0.send(Input::Settings(call)).await;
        let value = answer.await.map_err(|err| Error::ZBus(gone(err).into()))?;
        value.ok_or_else(|| Error::NotFound("Requested setting not found".into()))
    }

    #[zbus(property)]
    fn version(&self) -> u32 {
        1
    }
}
