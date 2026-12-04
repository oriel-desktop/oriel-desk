//! The desktop's settings, which oriel-config keeps on its socket
//! (`$XDG_RUNTIME_DIR/oriel/config.sock`, or `ORIEL_CONFIG_SOCKET`) and
//! this follows, the desk's namespace (`oriel.desk`) alone: whether the
//! desktop is dark or light (`mode`), which programs are told through
//! `Settings`, and the pictures behind the desktop and the lock screen
//! (`wallpaper`, `lock-wallpaper`), which are set here when the user takes
//! one a program offers. Nothing of it is kept here: what the settings say
//! is what it is, whoever changed it.
//!
//! The socket speaks as oriel's does, so the connection is a
//! [`Oriel`] of its own: subscribed to, and made again every so often
//! while it is lost. What was last heard is kept meanwhile, so that
//! nothing changes because oriel-config restarted.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::time::{Instant, sleep, timeout};

use crate::oriel::{Heard, Oriel};

/// The desk's namespace.
pub const DESK: &str = "oriel.desk";

/// How long after the settings were not reached they are tried again.
const RETRY: Duration = Duration::from_secs(2);
/// How long the daemon waits for them when it starts, before it answers
/// programs without them.
const AT_FIRST: Duration = Duration::from_secs(1);

/// Where oriel-config's socket is.
pub fn socket() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("ORIEL_CONFIG_SOCKET") {
        return Some(path.into());
    }
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    Some(runtime.join("oriel").join("config.sock"))
}

pub struct Config {
    link: Oriel,
    /// The desk's keys as last heard; `None` until they have been.
    desk: Option<Map<String, Value>>,
    /// The connection that was subscribed over.
    subscribed: u64,
    /// When the connection is to be made again.
    again: Option<Instant>,
}

impl Config {
    pub fn new(path: PathBuf) -> Self {
        Self {
            link: Oriel::new(path),
            desk: None,
            subscribed: 0,
            again: None,
        }
    }

    /// The desk's keys, once heard.
    pub fn desk(&self) -> Option<&Map<String, Value>> {
        self.desk.as_ref()
    }

    /// Connects when the daemon starts, waiting a moment for the settings
    /// to be there, as they start with it; what they are then is what
    /// changed.
    pub async fn begin(&mut self) -> Map<String, Value> {
        let until = Instant::now() + AT_FIRST;
        while self.connect().await.is_err() && Instant::now() < until {
            sleep(Duration::from_millis(100)).await;
        }
        match timeout(AT_FIRST, self.link.heard()).await {
            Ok(heard) => self.heard(heard),
            Err(_) => Map::new(),
        }
    }

    /// Makes the connection and subscribes over it; tried again later
    /// when that fails.
    pub async fn connect(&mut self) -> Result<(), String> {
        self.again = None;
        let subscribed = async {
            self.link.connect().await.map_err(|err| err.to_string())?;
            self.subscribe().await
        };
        let result = subscribed.await;
        if result.is_err() {
            self.again = Some(Instant::now() + RETRY);
        }
        result
    }

    async fn subscribe(&mut self) -> Result<(), String> {
        let subscribe = json!({"do": "subscribe", "namespaces": [DESK]});
        self.link.ask(subscribe).await?;
        self.subscribed = self.link.made();
        Ok(())
    }

    /// When the connection is to be made again, while there is none
    /// subscribed over: at once, unless it failed a moment ago.
    pub fn due(&self) -> Option<Instant> {
        let following = self.link.is_connected() && self.link.made() == self.subscribed;
        (!following).then(|| self.again.unwrap_or_else(Instant::now))
    }

    /// What the settings say next; never, while there is no connection.
    /// It may be given up at any point without losing anything.
    pub async fn next(&mut self) -> Heard {
        self.link.heard().await
    }

    /// Takes in what the settings said: the desk's keys that changed,
    /// each `null` when it was unset.
    pub fn heard(&mut self, heard: Heard) -> Map<String, Value> {
        let event = match heard {
            Heard::Event(event) => event,
            Heard::Lost => {
                eprintln!("the connection to oriel-config was lost");
                self.again = Some(Instant::now() + RETRY);
                return Map::new();
            }
        };
        let said = event["settings"][DESK].as_object().cloned().unwrap_or_default();
        let desk = self.desk.get_or_insert_default();
        match event["event"].as_str() {
            // All there is: what is not there is unset.
            Some("settings") => {
                let mut changed: Map<String, Value> = desk
                    .keys()
                    .filter(|key| !said.contains_key(*key))
                    .map(|key| (key.clone(), Value::Null))
                    .collect();
                for (key, value) in &said {
                    if desk.get(key) != Some(value) {
                        changed.insert(key.clone(), value.clone());
                    }
                }
                *desk = said;
                changed
            }
            // Only what changed, `null` when unset.
            Some("changed") => {
                for (key, value) in &said {
                    match value {
                        Value::Null => desk.remove(key),
                        value => desk.insert(key.clone(), value.clone()),
                    };
                }
                said
            }
            _ => Map::new(),
        }
    }

    /// Sets keys of the desk's (`null` unsets one), all or none of them.
    /// What changed is heard as any change is, after.
    pub async fn set(&mut self, keys: Map<String, Value>) -> Result<(), String> {
        if !self.link.is_connected() {
            self.connect().await?;
        }
        let set = self.link.ask(json!({"do": "set", "settings": {DESK: keys}})).await;
        // A connection lost on the way and made again is subscribed over
        // once `due` says so; one that went wrong is not tried again at
        // once.
        if set.is_err() {
            self.again = Some(Instant::now() + RETRY);
        }
        set.map(drop)
            .map_err(|err| format!("oriel-config: {err}"))
    }
}
