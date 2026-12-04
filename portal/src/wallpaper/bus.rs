//! What the bus sees of the wallpaper: each call passed on to the daemon,
//! and its answer awaited, which takes as long as the user does.

use std::collections::HashMap;

use tokio::sync::{mpsc, oneshot};
use zbus::message::Header;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
use zbus::{ObjectServer, interface};

use super::Call;
use crate::daemon::{Input, gone};

/// `org.freedesktop.impl.portal.Wallpaper`.
pub struct Wallpaper(pub mpsc::Sender<Input>);

#[interface(name = "org.freedesktop.impl.portal.Wallpaper")]
impl Wallpaper {
    #[zbus(name = "SetWallpaperURI")]
    async fn set_wallpaper_uri(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        handle: OwnedObjectPath,
        app_id: String,
        _parent_window: String,
        uri: String,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<u32> {
        // For the program to give up waiting.
        server.at(&handle, Request(self.0.clone())).await?;
        let on = options.get("set-on");
        let on = on.and_then(|on| on.downcast_ref::<String>().ok());
        let (done, answer) = oneshot::channel();
        let call = Call::Offer {
            request: handle.clone(),
            app: app_id,
            uri,
            on: on.unwrap_or_default(),
            done,
        };
        let _ = self.0.send(Input::Wallpaper(call)).await;
        let response = answer.await.map_err(gone);
        // Its question is over, one way or another.
        let _ = server.remove::<Request, _>(&handle).await;
        response
    }
}

/// An offer of a picture, as the portal closes it.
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
        let _ = self.0.send(Input::Wallpaper(call)).await;
        answer.await.map_err(gone)
    }
}
