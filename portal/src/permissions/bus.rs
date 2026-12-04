//! What the daemon asks of the portal's permission store, and where what
//! the store tells of changes is passed on to the daemon.

use std::collections::HashMap;

use futures_util::StreamExt;
use tokio::sync::mpsc;
use zbus::Connection;
use zbus::proxy::CacheProperties;
use zbus::zvariant::OwnedValue;

use crate::daemon::Input;

/// The portal's permission store, as far as it is used here.
#[zbus::proxy(
    interface = "org.freedesktop.impl.portal.PermissionStore",
    default_service = "org.freedesktop.impl.portal.PermissionStore",
    default_path = "/org/freedesktop/impl/portal/PermissionStore"
)]
pub trait Store {
    fn lookup(
        &self,
        table: &str,
        id: &str,
    ) -> zbus::Result<(HashMap<String, Vec<String>>, OwnedValue)>;

    fn set_permission(
        &self,
        table: &str,
        create: bool,
        id: &str,
        app: &str,
        permissions: &[&str],
    ) -> zbus::Result<()>;

    fn delete_permission(&self, table: &str, id: &str, app: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    fn changed(
        &self,
        table: String,
        id: String,
        deleted: bool,
        data: OwnedValue,
        permissions: HashMap<String, Vec<String>>,
    ) -> zbus::Result<()>;
}

/// The store as a proxy that keeps nothing of its own.
pub async fn store(bus: &Connection) -> zbus::Result<StoreProxy<'static>> {
    StoreProxy::builder(bus)
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

/// Passes on what the store tells of, for as long as the daemon runs. It
/// is listened to before the daemon reads the rest, so nothing is missed.
pub async fn listen(bus: &Connection, inputs: mpsc::Sender<Input>) -> zbus::Result<()> {
    let mut changes = store(bus).await?.receive_changed().await?;
    tokio::spawn(async move {
        while let Some(change) = changes.next().await {
            let Ok(args) = change.args() else { continue };
            let changed = super::Changed {
                table: args.table,
                id: args.id,
                deleted: args.deleted,
                permissions: args.permissions,
            };
            if inputs.send(Input::Permission(changed)).await.is_err() {
                return;
            }
        }
    });
    Ok(())
}
