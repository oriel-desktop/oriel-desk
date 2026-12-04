//! Bluetooth, as BlueZ has it on the system bus: the first adapter, and
//! every device it knows of, paired or only near; turning it on and off,
//! making it found, looking for devices, and pairing, connecting and
//! forgetting them. Numbers to compare while pairing are asked by the
//! agent of oriel-share, not here.

use std::collections::HashMap;

use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue};

use super::bus::{self, Props};

pub const BLUEZ: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const BATTERY: &str = "org.bluez.Battery1";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";

#[derive(Clone, Debug, PartialEq)]
pub struct Adapter {
    pub path: String,
    pub on: bool,
    /// What other devices see it as.
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub path: String,
    pub name: String,
    /// What BlueZ says it is, as an icon's name (`audio-headset`…).
    pub icon: String,
    pub paired: bool,
    pub connected: bool,
    /// Whether it said its name, rather than being known by its address.
    pub named: bool,
    pub battery: Option<u8>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Blue {
    /// Whether BlueZ answered.
    pub there: bool,
    pub adapter: Option<Adapter>,
    /// The devices, those connected first, then by name.
    pub devices: Vec<Device>,
}

impl Blue {
    pub fn on(&self) -> bool {
        self.adapter.as_ref().is_some_and(|a| a.on)
    }

    pub fn joined(&self) -> impl Iterator<Item = &Device> {
        self.devices.iter().filter(|d| d.connected)
    }
}

type Objects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

pub fn read() -> Blue {
    let Ok(objects) = bus::call::<_, Objects>(BLUEZ, "/", OBJECT_MANAGER, "GetManagedObjects", &())
    else {
        return Blue::default();
    };
    // By path, so that the first adapter is the same one each time.
    let mut objects: Vec<_> = objects
        .into_iter()
        .map(|(p, ifaces)| (p.to_string(), ifaces))
        .collect();
    objects.sort_by(|a, b| a.0.cmp(&b.0));
    let mut b = Blue {
        there: true,
        ..Blue::default()
    };
    for (path, mut ifaces) in objects {
        if let Some(a) = ifaces.remove(ADAPTER)
            && b.adapter.is_none()
        {
            let a = Props(a);
            b.adapter = Some(Adapter {
                path: path.clone(),
                on: a.flag("Powered"),
                name: a.string("Alias"),
            });
        }
        let Some(d) = ifaces.remove(DEVICE) else {
            continue;
        };
        let d = Props(d);
        let address = d.string("Address");
        let name = d
            .get::<String>("Alias")
            .or_else(|| d.get("Name"))
            .unwrap_or_else(|| address.clone());
        b.devices.push(Device {
            path,
            // Without a name of its own, BlueZ calls it by its address.
            named: name.replace('-', ":") != address,
            name,
            icon: d.string("Icon"),
            paired: d.flag("Paired"),
            connected: d.flag("Connected"),
            battery: ifaces
                .remove(BATTERY)
                .and_then(|p| Props(p).get::<u8>("Percentage")),
        });
    }
    b.devices
        .sort_by_key(|d| (!d.connected, d.name.to_lowercase()));
    b
}

pub fn set_powered(adapter: &str, on: bool) -> Result<(), String> {
    bus::set(BLUEZ, adapter, ADAPTER, "Powered", on)
}

/// Lets devices nearby find this one, or no longer.
pub fn set_discoverable(adapter: &str, on: bool) -> Result<(), String> {
    bus::set(BLUEZ, adapter, ADAPTER, "Discoverable", on)
}

/// Looks for devices nearby, or stops. BlueZ stops by itself when the
/// process that asked is gone.
pub fn discover(adapter: &str, on: bool) -> Result<(), String> {
    let method = if on {
        "StartDiscovery"
    } else {
        "StopDiscovery"
    };
    bus::tell(BLUEZ, adapter, ADAPTER, method, &())
}

pub fn connect(device: &str, on: bool) -> Result<(), String> {
    let method = if on { "Connect" } else { "Disconnect" };
    bus::tell(BLUEZ, device, DEVICE, method, &())
}

/// Pairs with a device, trusting it so that it may connect again by
/// itself, and connects to it.
pub fn pair(device: &str) -> Result<(), String> {
    bus::set(BLUEZ, device, DEVICE, "Trusted", true)?;
    bus::tell(BLUEZ, device, DEVICE, "Pair", &())?;
    connect(device, true)
}

/// Forgets a device: unpaired, and no longer known.
pub fn forget(adapter: &str, device: &str) -> Result<(), String> {
    let device = ObjectPath::try_from(device).map_err(|e| e.to_string())?;
    bus::tell(BLUEZ, adapter, ADAPTER, "RemoveDevice", &(device,))
}
