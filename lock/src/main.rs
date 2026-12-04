//! oriel-desk-lock: the lock of the oriel desktop, drawn with oriel-ui,
//! a process of its own beside oriel-desk so that nothing the desk does
//! (the tray, notifications, what other programs send it) can keep the
//! session from being opened again. It runs for as long as the session,
//! with no window while the session is open.
//!
//! It decides when to lock (`when`: the key, logind, idling) and locks
//! through ext-session-lock (`oriel_ui::lock_session`), showing on every
//! screen what `face` makes, and checking the password with PAM (`pam`);
//! over it, what is playing (`playing`, the players oriel-desk's
//! `player` follows, whose keys on the keyboard work while it is locked).
//! What it hears of and tells the system is logind's and UPower's
//! (`logind`), and the user's picture is AccountsService's (oriel-desk's
//! `machine`). How it looks, and the lengths of time, are oriel-config's,
//! read as oriel-desk reads them (its `config`, `look` and `link`, shared
//! as files). Should the thread that draws stop, systemd's watchdog
//! ends it (`watchdog`), and it takes the lock back when started again.

mod face;
mod lang;
mod logind;
mod pam;
mod playing;
mod watchdog;
mod when;

#[allow(dead_code)]
#[path = "../../src/config.rs"]
mod config;
#[allow(dead_code)]
#[path = "../../src/link.rs"]
mod link;
#[allow(dead_code)]
#[path = "../../src/look.rs"]
mod look;
#[allow(dead_code)]
#[path = "../../src/player/mod.rs"]
mod player;
#[path = "../../src/systemd.rs"]
mod systemd;
/// The part of oriel-desk's `machine` the lock needs: the user's account,
/// only read here.
#[allow(dead_code)]
#[path = "../../src/machine"]
mod machine {
    pub mod accounts;
    pub mod bus;
}

/// Opens the session again: the password was right.
pub fn unlock() {
    log::info!("unlocking the session");
    oriel_ui_lock::unlock_session();
}

fn main() -> oriel_ui::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    config::start();
    look::follow();
    player::start();
    face::start();
    when::start();
    watchdog::start();
    oriel_ui::App::new().lasting().run()
}
