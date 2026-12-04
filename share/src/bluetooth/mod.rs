//! Bluetooth for people rather than for finding phones: pairing
//! ([`pairing`]) and sending files to paired devices and taking them from
//! them ([`obex`]). Both BlueZ and obexd call back whoever acts for the
//! person, so there has to be a program with an object on the bus to be
//! called, and the interface, being QML, cannot be that one. This is it:
//! what they ask goes out as events on the socket and comes back as
//! requests, and with nobody listening the answer is no.

pub mod obex;
pub mod pairing;

use std::collections::HashMap;

use tokio::sync::{mpsc, oneshot};
use zbus::fdo::ObjectManagerProxy;
use zbus::zvariant::OwnedValue;
use zbus::{Connection, proxy};

use crate::protocol::endpoint::Kind;

const BLUEZ: &str = "org.bluez";
const DEVICE: &str = "org.bluez.Device1";

#[proxy(interface = "org.bluez.Device1", default_service = "org.bluez")]
trait Device {
    fn cancel_pairing(&self) -> zbus::Result<()>;
    #[zbus(property)]
    fn address(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn alias(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn paired(&self) -> zbus::Result<bool>;
}

/// What the tasks here tell the service.
pub enum Told {
    /// Someone has to answer this, or look at it; the answer is what was
    /// typed, empty for a yes, and `None` for a no.
    Question(pairing::Question, oneshot::Sender<Option<String>>),
    /// That question no longer stands.
    Settled(u64),
    /// BlueZ has given up on every question it asked.
    Cancelled,
    /// A file is being pushed to us.
    Push(obex::Push),
}

/// Starts acting for the person, for as long as the service runs. Neither
/// Bluetooth nor obexd has to be there, and they can come later.
pub fn start(told: mpsc::UnboundedSender<Told>) {
    let again = told.clone();
    tokio::spawn(async move {
        if let Err(error) = pairing::run(again).await {
            eprintln!("oriel-share: pairing: {error}");
        }
    });
    tokio::spawn(async move {
        if let Err(error) = obex::run(told).await {
            eprintln!("oriel-share: file transfer over Bluetooth: {error}");
        }
    });
}

/// What a device with this address is called and what sort it is, if
/// BlueZ has heard of it.
pub async fn peer(address: &str) -> (String, Kind) {
    let known = async {
        let bus = Connection::system().await?;
        let manager = ObjectManagerProxy::new(&bus, BLUEZ, "/").await?;
        zbus::Result::Ok(manager.get_managed_objects().await?)
    };
    let found = known.await.ok().and_then(|objects| {
        objects
            .values()
            .filter_map(|interfaces| interfaces.get(DEVICE))
            .find(|device| text(device, "Address").as_deref() == Some(address))
            .map(|device| {
                let kind = match text(device, "Icon").as_deref() {
                    Some("phone") => Kind::Phone,
                    Some("computer") => Kind::Laptop,
                    _ => Kind::Unknown,
                };
                (text(device, "Alias").unwrap_or_default(), kind)
            })
    });
    found.unwrap_or((String::new(), Kind::Unknown))
}

fn text(properties: &HashMap<String, OwnedValue>, name: &str) -> Option<String> {
    let value = properties.get(name)?;
    <&str>::try_from(value).ok().map(str::to_owned)
}
