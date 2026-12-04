//! Bluetooth, through BlueZ on the system bus. Android only shows itself
//! on the network when it hears that someone near by is looking, and
//! says it is looking the same way. So this listens for that, to say
//! again that we are here, and says it while we are the one looking.
//!
//! Both end with the connection to the bus: BlueZ stops scanning and
//! advertising for a client that has gone. Bluetooth being switched on
//! or off is the person's business and is left alone.

use std::collections::HashMap;

use futures_util::StreamExt;
use tokio::sync::mpsc;
use zbus::fdo::ObjectManagerProxy;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, interface, proxy};

use crate::protocol::endpoint::{BLE_SERVICE, ble_service_data};

const BLUEZ: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const ADVERTISEMENT_PATH: &str = "/moe/oriel/share/advertisement";

#[proxy(interface = "org.bluez.Adapter1", default_service = "org.bluez")]
trait Adapter {
    fn set_discovery_filter(&self, filter: HashMap<&str, Value<'_>>) -> zbus::Result<()>;
    fn start_discovery(&self) -> zbus::Result<()>;
}

#[proxy(
    interface = "org.bluez.LEAdvertisingManager1",
    default_service = "org.bluez"
)]
trait AdvertisingManager {
    fn register_advertisement(
        &self,
        path: &ObjectPath<'_>,
        options: HashMap<&str, Value<'_>>,
    ) -> zbus::Result<()>;
}

/// What is said over the air.
struct Advertisement {
    data: Vec<u8>,
}

#[interface(name = "org.bluez.LEAdvertisement1")]
impl Advertisement {
    #[zbus(property, name = "Type")]
    fn kind(&self) -> String {
        "broadcast".to_owned()
    }

    #[zbus(property)]
    fn service_data(&self) -> HashMap<String, OwnedValue> {
        // BlueZ will have a variant here and nothing else.
        let data = OwnedValue::try_from(Value::from(self.data.clone()))
            .expect("bytes have no file descriptors to fail on");
        HashMap::from([(BLE_SERVICE.to_owned(), data)])
    }

    /// BlueZ has stopped this of its own accord.
    fn release(&self) {}
}

/// The first adapter that is switched on.
async fn adapter(bus: &Connection) -> zbus::Result<Option<OwnedObjectPath>> {
    let manager = ObjectManagerProxy::new(bus, BLUEZ, "/").await?;
    for (path, interfaces) in manager.get_managed_objects().await? {
        if let Some(properties) = interfaces.get(ADAPTER)
            && properties.get("Powered").is_some_and(is_true)
        {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

fn is_true(value: &OwnedValue) -> bool {
    bool::try_from(value).unwrap_or(false)
}

/// Whether there is Bluetooth to use.
pub async fn available() -> bool {
    match Connection::system().await {
        Ok(bus) => matches!(adapter(&bus).await, Ok(Some(_))),
        Err(_) => false,
    }
}

/// Whether what changed on a device includes it being heard from.
fn says_sharing(changed: &HashMap<&str, Value<'_>>) -> bool {
    let Some(Value::Dict(data)) = changed.get("ServiceData") else {
        return false;
    };
    data.iter()
        .any(|(key, _)| matches!(key, Value::Str(uuid) if uuid.as_str() == BLE_SERVICE))
}

/// Tells of every device heard saying it is looking, until dropped or
/// until Bluetooth goes away.
pub async fn listen(heard: mpsc::UnboundedSender<()>) -> zbus::Result<()> {
    let bus = Connection::system().await?;
    let Some(path) = adapter(&bus).await? else {
        return Err(zbus::Error::Failure(
            "no Bluetooth adapter is on".to_owned(),
        ));
    };
    let adapter = AdapterProxy::builder(&bus).path(path)?.build().await?;
    adapter
        .set_discovery_filter(HashMap::from([
            ("UUIDs", Value::from(vec![BLE_SERVICE])),
            ("Transport", Value::from("le")),
            ("DuplicateData", Value::from(true)),
        ]))
        .await?;
    adapter.start_discovery().await?;

    // Every device is one object among many, so this listens to them all
    // at once rather than to each.
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(BLUEZ)?
        .interface("org.freedesktop.DBus.Properties")?
        .member("PropertiesChanged")?
        .arg(0, DEVICE)?
        .build();
    let mut signals = zbus::MessageStream::for_match_rule(rule, &bus, None).await?;
    while let Some(signal) = signals.next().await {
        let signal = signal?;
        let body = signal.body();
        let Ok((_, changed, _)) = body.deserialize::<(&str, HashMap<&str, Value<'_>>, Vec<&str>)>()
        else {
            continue;
        };
        if says_sharing(&changed) && heard.send(()).is_err() {
            break;
        }
    }
    Ok(())
}

/// Says we are looking, until dropped.
pub async fn advertise() -> zbus::Result<()> {
    let bus = Connection::system().await?;
    let Some(path) = adapter(&bus).await? else {
        return Err(zbus::Error::Failure(
            "no Bluetooth adapter is on".to_owned(),
        ));
    };
    let advertisement = Advertisement {
        data: ble_service_data(),
    };
    bus.object_server()
        .at(ADVERTISEMENT_PATH, advertisement)
        .await?;
    let manager = AdvertisingManagerProxy::builder(&bus)
        .path(path)?
        .build()
        .await?;
    manager
        .register_advertisement(
            &ObjectPath::try_from(ADVERTISEMENT_PATH).expect("the path is a path"),
            HashMap::new(),
        )
        .await?;
    std::future::pending::<()>().await;
    Ok(())
}
