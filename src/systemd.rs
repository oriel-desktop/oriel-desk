//! Telling systemd how this program is, where it started it as a service
//! that listens for that: a line to the socket it names
//! (`NOTIFY_SOCKET`). Elsewhere there is no one to tell. The lock's and
//! oriel-config's too (`#[path]`).

use std::os::linux::net::SocketAddrExt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};

/// Tells it `what`, as `sd_notify(3)` has it: `READY=1`, `WATCHDOG=1`.
pub fn tell(what: &str) {
    let Some(path) = std::env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    // One that begins with `@` is in the abstract namespace.
    let addr = match path.as_bytes().strip_prefix(b"@") {
        Some(name) => SocketAddr::from_abstract_name(name),
        None => SocketAddr::from_pathname(&path),
    };
    let told = addr.and_then(|a| UnixDatagram::unbound()?.send_to_addr(what.as_bytes(), &a));
    if let Err(e) = told {
        log::warn!("could not tell systemd {what}: {e}");
    }
}
