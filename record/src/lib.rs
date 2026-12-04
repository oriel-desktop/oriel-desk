//! oriel-record: records a screen of the desktop, with its sound, into a
//! file, encoding on the GPU.
//!
//! [`service`] is the one task that holds it together, and [`ipc`] the
//! socket the interface reaches it on. A recording ([`record`]) runs
//! beside it: [`capture`] gets the picture from the compositor, [`encode`]
//! makes H.264 or H.265 of it, [`audio`] reads and mixes the sound and
//! makes AAC of it, and [`mux`] puts both into the file.

pub mod audio;
pub mod capture;
pub mod encode;
pub mod inhibit;
pub mod ipc;
pub mod mux;
pub mod record;
pub mod service;
pub mod settings;
