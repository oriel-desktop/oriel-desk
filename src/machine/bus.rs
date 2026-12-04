//! The system bus, as the other parts here use it: one connection, made
//! when first wanted and again after it is lost, calls that wait for
//! their answer, and an object's properties read all at once.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use zbus::blocking::Connection;
use zbus::zvariant::{DynamicType, OwnedValue, Type, Value};

const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// How long an answer is waited for. Pairing with a device waits for the
/// user to compare numbers on both, so this is long.
const TIMEOUT: Duration = Duration::from_secs(120);

static SYSTEM: Mutex<Option<Connection>> = Mutex::new(None);

fn system() -> Result<Connection, String> {
    let mut held = SYSTEM.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(c) = held.as_ref() {
        return Ok(c.clone());
    }
    let c = zbus::blocking::connection::Builder::system()
        .and_then(|b| b.method_timeout(TIMEOUT).build())
        .map_err(|e| format!("the system bus: {e}"))?;
    *held = Some(c.clone());
    Ok(c)
}

/// What went wrong, in the service's own words where it gave any; a
/// connection that broke is let go of, to be made again next time.
fn said(e: zbus::Error) -> String {
    match e {
        zbus::Error::MethodError(name, detail, _) => detail.unwrap_or_else(|| name.to_string()),
        zbus::Error::InputOutput(_) => {
            SYSTEM.lock().unwrap_or_else(|e| e.into_inner()).take();
            e.to_string()
        }
        e => e.to_string(),
    }
}

fn message<B>(
    dest: &str,
    path: &str,
    iface: &str,
    method: &str,
    body: &B,
) -> Result<zbus::Message, String>
where
    B: Serialize + DynamicType,
{
    system()?
        .call_method(Some(dest), path, Some(iface), method, body)
        .map_err(said)
}

/// Calls a method and gives its answer.
pub fn call<B, R>(dest: &str, path: &str, iface: &str, method: &str, body: &B) -> Result<R, String>
where
    B: Serialize + DynamicType,
    R: DeserializeOwned + Type,
{
    message(dest, path, iface, method, body)?
        .body()
        .deserialize::<R>()
        .map_err(said)
}

/// Calls a method whose answer says nothing but that it was done.
pub fn tell<B>(dest: &str, path: &str, iface: &str, method: &str, body: &B) -> Result<(), String>
where
    B: Serialize + DynamicType,
{
    message(dest, path, iface, method, body).map(drop)
}

/// The properties of one interface of an object, by name.
#[derive(Debug, Default)]
pub struct Props(pub HashMap<String, OwnedValue>);

impl Props {
    pub fn get<T: TryFrom<OwnedValue>>(&self, key: &str) -> Option<T> {
        T::try_from(self.0.get(key)?.try_clone().ok()?).ok()
    }

    pub fn string(&self, key: &str) -> String {
        self.get::<String>(key).unwrap_or_default()
    }

    pub fn flag(&self, key: &str) -> bool {
        self.get::<bool>(key).unwrap_or(false)
    }
}

/// Reads all the properties of an interface of an object.
pub fn properties(dest: &str, path: &str, iface: &str) -> Result<Props, String> {
    call(dest, path, PROPERTIES, "GetAll", &(iface,)).map(Props)
}

/// Sets a property.
pub fn set<'a>(
    dest: &str,
    path: &str,
    iface: &str,
    name: &str,
    value: impl Into<Value<'a>>,
) -> Result<(), String> {
    tell(dest, path, PROPERTIES, "Set", &(iface, name, value.into()))
}

/// A value to put in a dictionary of them, as settings are sent.
pub fn owned<'a>(value: impl Into<Value<'a>>) -> OwnedValue {
    OwnedValue::try_from(value.into()).expect("a value without files")
}
