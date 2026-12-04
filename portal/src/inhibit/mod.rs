//! Keeping the screen from locking and going dark, which players of
//! films ask for while they play. Through Wayland they would ask oriel
//! itself (`idle-inhibit`), but GTK and others ask D-Bus instead, as
//! `org.freedesktop.ScreenSaver`, which answers a number to be handed
//! back with `UnInhibit`. What a program kept up is let go of when it
//! leaves the bus as well.
//!
//! The portal's `Inhibit` is not answered here but by GTK's backend,
//! which, with no GNOME session to ask, asks this in turn: so it comes
//! here too, as GTK's backend kept it up.
//!
//! Each becomes an `inhibit` request to oriel, let go of with
//! `uninhibit`; and all of it at once when this ends, since oriel lets go
//! of what a connection held when it is gone. When the connection to
//! oriel was lost, what is still wanted is asked for again on the next.

pub mod bus;

use std::collections::HashMap;

use serde_json::json;
use tokio::sync::oneshot;

use crate::oriel::Oriel;

/// What is asked of this part.
pub enum Call {
    /// `org.freedesktop.ScreenSaver.Inhibit`, by who asked on the bus.
    Inhibit {
        sender: String,
        app: String,
        why: String,
        cookie: oneshot::Sender<u32>,
    },
    UnInhibit {
        sender: String,
        cookie: u32,
    },
}

/// One thing kept up: how oriel holds it, by which connection and the
/// number it gave, and nothing when oriel could not be told.
struct Hold {
    who: String,
    why: String,
    held: Option<(u64, u64)>,
}

impl Hold {
    async fn new(oriel: &mut Oriel, who: String, why: String) -> Self {
        let who = if who.is_empty() {
            "a program".into()
        } else {
            who
        };
        let mut hold = Self {
            who,
            why,
            held: None,
        };
        hold.ask(oriel).await;
        hold
    }

    async fn ask(&mut self, oriel: &mut Oriel) {
        let request = json!({"do": "inhibit", "who": self.who, "why": self.why});
        self.held = match oriel.ask(request).await {
            Ok(id) => id.as_u64().map(|id| (oriel.made(), id)),
            Err(err) => {
                eprintln!("{} is not kept awake: {err}", self.who);
                None
            }
        };
    }

    /// Whether oriel is to be asked for it over the connection there is
    /// now.
    fn wanted(&self, oriel: &Oriel) -> bool {
        self.held.is_none_or(|(made, _)| made != oriel.made())
    }

    async fn let_go(self, oriel: &mut Oriel) {
        // What another connection held went with it.
        if let Some((_, id)) = self.held.filter(|(made, _)| *made == oriel.made()) {
            // An error is a connection lost since, with what it held.
            let _ = oriel.ask(json!({"do": "uninhibit", "inhibit": id})).await;
        }
    }
}

#[derive(Default)]
pub struct Inhibit {
    /// By the number the screensaver answered, with who asked.
    cookies: HashMap<u32, (String, Hold)>,
    last: u32,
}

impl Inhibit {
    pub async fn call(&mut self, oriel: &mut Oriel, call: Call) {
        match call {
            Call::Inhibit {
                sender,
                app,
                why,
                cookie,
            } => {
                let hold = Hold::new(oriel, app, why).await;
                self.last = self.last.wrapping_add(1).max(1);
                self.cookies.insert(self.last, (sender, hold));
                let _ = cookie.send(self.last);
            }
            Call::UnInhibit { sender, cookie } => {
                // Only who asked lets go of it.
                let theirs = self
                    .cookies
                    .get(&cookie)
                    .is_some_and(|(who, _)| *who == sender);
                if let Some((_, hold)) = theirs.then(|| self.cookies.remove(&cookie)).flatten() {
                    hold.let_go(oriel).await;
                }
            }
        }
    }

    /// What a program kept up through the screensaver goes with it.
    pub async fn gone(&mut self, oriel: &mut Oriel, name: &str) {
        let cookies: Vec<u32> = self
            .cookies
            .iter()
            .filter(|(_, (who, _))| who == name)
            .map(|(cookie, _)| *cookie)
            .collect();
        for cookie in cookies {
            if let Some((_, hold)) = self.cookies.remove(&cookie) {
                hold.let_go(oriel).await;
            }
        }
    }

    /// Whether anything is held over the connection to oriel.
    pub fn holds(&self) -> bool {
        !self.cookies.is_empty()
    }

    /// Asks again for what is not held over the connection there is now.
    pub async fn restore(&mut self, oriel: &mut Oriel) {
        for (_, hold) in self.cookies.values_mut() {
            if hold.wanted(oriel) {
                hold.ask(oriel).await;
            }
        }
    }
}
