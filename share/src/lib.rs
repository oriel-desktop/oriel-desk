//! oriel-share: Quick Share for the oriel desktop, a service that sends
//! to and receives from Android devices on the same network. See
//! [`protocol`] for what is spoken to them, [`transfer`] for how a
//! transfer goes, [`discovery`] for how they are found, [`service`] for
//! what holds it together and [`ipc`] for how the desktop talks to it.
//! It also acts for the person towards Bluetooth: [`bluetooth`] is pairing,
//! and files to and from paired devices.
//! The binary is a library as well so that tests can reach all of it.

pub mod bluetooth;
pub mod discovery;
pub mod ipc;
pub mod protocol;
pub mod service;
pub mod settings;
pub mod transfer;
