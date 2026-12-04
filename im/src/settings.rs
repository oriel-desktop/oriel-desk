//! The settings, as oriel-config keeps them: asked for once at start,
//! then followed.
//!
//! oriel-config may not be there yet when the input method starts, and
//! may go away and come back; meanwhile everything stays as it was last
//! said, and a connection is tried again every few seconds. Once made,
//! `subscribe` has the service say all of `oriel.im` again and then each
//! change, so nothing said while it was away is missed.

use std::os::fd::{AsFd, OwnedFd};
use std::time::Duration;

use oriel_ipc::client::{Client, Incoming};
use rustix::event::{PollFd, PollFlags};
use serde_json::{Map, Value, json};

use crate::config::{Config, NAMESPACE};
use crate::{poll, set_timer, timer, timer_count};

/// The desk's settings, for whether the desktop is dark (`mode`).
const DESK: &str = "oriel.desk";

/// How long to wait for the service at start before going on without it.
const ASK: Duration = Duration::from_millis(500);
/// How often a connection is tried again while there is none.
const RETRY: Duration = Duration::from_secs(3);

pub struct Settings {
    client: Option<Client>,
    /// Goes off every so often while there is no connection, to try again.
    retry: OwnedFd,
    /// The keys of `oriel.im` as last said.
    values: Map<String, Value>,
    /// Appearance keys of `oriel.desk` as last said (`mode`, `accent`, `font`).
    mode: Option<Value>,
    accent: Option<Value>,
    font: Option<Value>,
}

impl Settings {
    /// Connects and asks for the keys as they are now, waiting a little
    /// for them; without the service there are none for now.
    pub fn new() -> Result<Settings, String> {
        let mut settings = Settings {
            client: None,
            retry: timer()?,
            values: Map::new(),
            mode: None,
            accent: None,
            font: None,
        };
        let Some(mut client) = connect() else {
            settings.lost();
            return Ok(settings);
        };
        let get = json!({"do": "get", "namespaces": [NAMESPACE, DESK]});
        if let Ok(Ok(all)) = client.call(get, ASK) {
            settings.values = namespace(&all);
            settings.mode = all[DESK].get("mode").cloned();
            settings.accent = all[DESK].get("accent").cloned();
            settings.font = all[DESK].get("font").cloned();
        }
        match subscribe(&mut client) {
            true => settings.client = Some(client),
            false => settings.lost(),
        }
        Ok(settings)
    }

    /// What the settings say now.
    pub fn config(&self) -> Config {
        // The desktop is dark, accented and set in the font as oriel-desk is.
        let dark = self.mode.as_ref().and_then(Value::as_str) == Some("dark");
        let accent = self.accent.as_ref().and_then(Value::as_str);
        let font = self.font.as_ref().and_then(Value::as_str);
        Config::from_settings(&self.values, dark, accent, font)
    }

    /// Waits until the settings say that there is to be an input method,
    /// or that there is not to be one; returns what they say then.
    pub fn wait_until(&mut self, enabled: bool) -> Result<Config, String> {
        let mut config = self.config();
        while config.enabled != enabled {
            poll(&mut [self.poll_fd()])?;
            if self.dispatch() {
                config = self.config();
            }
        }
        Ok(config)
    }

    /// What to wait on before [`Settings::dispatch`]: the service, or
    /// without a connection the timer that tries again.
    pub fn poll_fd(&self) -> PollFd<'_> {
        match &self.client {
            Some(client) if client.wants_write() => {
                PollFd::from_borrowed_fd(client.as_fd(), PollFlags::OUT)
            }
            Some(client) => PollFd::from_borrowed_fd(client.as_fd(), PollFlags::IN),
            None => PollFd::new(&self.retry, PollFlags::IN),
        }
    }

    /// There is no connection: one is tried again every so often.
    fn lost(&mut self) {
        self.client = None;
        set_timer(&self.retry, RETRY, RETRY);
    }

    /// Reads what the service said, or tries to connect again while there
    /// is no connection. Returns whether the keys changed; a connection
    /// that broke is let go of, to be tried again.
    pub fn dispatch(&mut self) -> bool {
        let Some(client) = &mut self.client else {
            // What the keys are comes after.
            if timer_count(&self.retry) > 0
                && let Some(mut client) = connect()
                && subscribe(&mut client)
            {
                self.client = Some(client);
                set_timer(&self.retry, Duration::ZERO, Duration::ZERO);
            }
            return false;
        };
        let incoming = match client.dispatch() {
            Ok(incoming) => incoming,
            Err(err) => {
                if err.kind() != std::io::ErrorKind::UnexpectedEof {
                    eprintln!("oriel-im: oriel-config: {err}");
                }
                self.lost();
                return false;
            }
        };
        let before = (
            self.values.clone(),
            self.mode.clone(),
            self.accent.clone(),
            self.font.clone(),
        );
        for each in incoming {
            let Incoming::Event(event) = each else {
                continue;
            };
            let said = namespace(&event["settings"]);
            let desk = &event["settings"][DESK];
            let mode = desk.get("mode").cloned();
            let accent = desk.get("accent").cloned();
            let font = desk.get("font").cloned();
            match event["event"].as_str() {
                Some("settings") => {
                    self.values = said;
                    self.mode = mode;
                    self.accent = accent;
                    self.font = font;
                }
                Some("changed") => {
                    // `null` when unset, which is as good as not there.
                    if let Some(mode) = mode {
                        self.mode = Some(mode).filter(|m| !m.is_null());
                    }
                    if let Some(accent) = accent {
                        self.accent = Some(accent).filter(|a| !a.is_null());
                    }
                    if let Some(font) = font {
                        self.font = Some(font).filter(|f| !f.is_null());
                    }
                    for (key, value) in said {
                        match value {
                            Value::Null => self.values.remove(&key),
                            value => self.values.insert(key, value),
                        };
                    }
                }
                _ => {}
            }
        }
        (
            self.values.clone(),
            self.mode.clone(),
            self.accent.clone(),
            self.font.clone(),
        ) != before
    }
}

fn connect() -> Option<Client> {
    let path = oriel_ipc::socket_path("config", "ORIEL_CONFIG_SOCKET")?;
    Client::connect(&path).ok()
}

fn subscribe(client: &mut Client) -> bool {
    let subscribe = json!({"do": "subscribe", "namespaces": [NAMESPACE, DESK]});
    client.send(subscribe).is_ok()
}

/// The keys of `oriel.im` in settings by namespace.
fn namespace(settings: &Value) -> Map<String, Value> {
    settings[NAMESPACE].as_object().cloned().unwrap_or_default()
}
