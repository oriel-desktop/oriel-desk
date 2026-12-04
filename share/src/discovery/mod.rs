//! How devices find each other: mDNS on the network ([`mdns`]), and
//! Bluetooth to get them to look ([`ble`]).

pub mod ble;
pub mod mdns;

use serde::Serialize;

use crate::protocol::endpoint::Kind;

/// A device that can be sent to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Device {
    /// What it goes by, for as long as it runs.
    pub id: String,
    /// Empty if it hides its name.
    pub name: String,
    pub kind: Kind,
    /// Where to connect to.
    pub address: String,
}
