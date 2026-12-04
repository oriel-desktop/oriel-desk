//! The machine's own services, asked and told directly, with no program
//! run in between: NetworkManager (`network`), BlueZ (`bluetooth`),
//! UPower, power-profiles-daemon and logind (`power`), AccountsService
//! (`accounts`), UDisks2 (`storage`) on the system bus through zbus (`bus`),
//! and the sound server through PulseAudio's own protocol, which PipeWire
//! speaks too (`sound`); and the portal's file chooser, on the session bus (`chooser`).
//!
//! Every call here waits for its answer, so none is made on the UI
//! thread. The desk and its settings window share these files (the
//! settings by `#[path]`), each using what it needs of them.

pub mod accounts;
pub mod bluetooth;
pub mod bus;
pub mod chooser;
pub mod network;
pub mod power;
pub mod sound;
pub mod storage;
