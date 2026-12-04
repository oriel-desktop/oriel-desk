//! Telling systemd that the lock still answers: `WATCHDOG=1` to the
//! socket it names (`NOTIFY_SOCKET`), twice as often as the unit's
//! `WatchdogSec` asks, from a task on the UI thread, so that a thread
//! that is stuck says nothing and is ended and started again. A lock
//! that does not answer cannot be opened; one started again takes the
//! lock back and can. Without systemd, or without a watchdog, nothing.

use std::time::Duration;

use oriel_ui::{interval, spawn_local};

use crate::systemd;

/// Starts telling, if systemd watches.
pub fn start() {
    let Some(every) = std::env::var("WATCHDOG_USEC")
        .ok()
        .and_then(|u| u.parse::<u64>().ok())
        .filter(|&u| u > 0)
        .map(|u| Duration::from_micros(u / 2))
    else {
        return;
    };
    spawn_local(async move {
        let mut tick = interval(every);
        loop {
            tick.tick().await;
            systemd::tell("WATCHDOG=1");
        }
    })
    .detach();
}
