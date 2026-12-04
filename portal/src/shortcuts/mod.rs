//! The portal's `GlobalShortcuts`: a program names what it can be told to
//! do, in a session the portal makes for it, and is told when the key
//! for one goes down and comes up, whatever has the keyboard.
//!
//! oriel does that for whoever asks on its socket (`bind-shortcut`),
//! each shortcut by a name made of the program's and its own: the app id
//! the portal gives, which a program outside a sandbox has to tell it
//! first (`org.freedesktop.host.portal.Registry`), or it is not let ask.
//! It is on the key the program would rather have it on, if oriel knows
//! that key, and on none otherwise; the program is told which. Nobody is
//! asked first yet, so a program may take any key it likes, as long as
//! it is there; except the keys of the desktop's own ([`DESK`]),
//! which oriel would give whoever asked last, and so the program, after
//! the desktop.
//!
//! oriel tells of the keys on the connection that asked for them, and
//! forgets them once it is gone: when it is made again, every shortcut
//! is asked for anew.

pub mod bus;

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio::sync::oneshot;
use zbus::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use crate::DESKTOP;
use crate::oriel::Oriel;

const INTERFACE: &str = "org.freedesktop.impl.portal.GlobalShortcuts";

pub type Options = HashMap<String, OwnedValue>;

/// What is asked of this part, by the session the portal made.
pub enum Call {
    Create {
        session: OwnedObjectPath,
        app: String,
        done: oneshot::Sender<()>,
    },
    /// The shortcuts the session is to have from now on: what it is
    /// told of them, or nothing when they could not be had.
    Bind {
        session: OwnedObjectPath,
        shortcuts: Vec<Wanted>,
        done: oneshot::Sender<Option<Options>>,
    },
    List {
        session: OwnedObjectPath,
        done: oneshot::Sender<Option<Options>>,
    },
    Close {
        session: OwnedObjectPath,
        done: oneshot::Sender<()>,
    },
}

/// A shortcut as a program asks for it.
pub struct Wanted {
    pub id: String,
    pub description: String,
    /// The keys it would rather have, as oriel writes them.
    pub keys: Vec<String>,
}

/// A shortcut a program has.
struct Shortcut {
    id: String,
    description: String,
    /// Its keys, as oriel writes them.
    keys: Vec<String>,
}

/// A session the portal made for a program.
struct Session {
    /// The program, as the names of its shortcuts begin.
    app: String,
    shortcuts: Vec<Shortcut>,
    /// When it last asked for its shortcuts: of two sessions that have
    /// one of the same name, the later is told of it, as oriel tells the
    /// last that asked.
    asked: u64,
}

impl Session {
    fn has(&self, name: &str) -> bool {
        let named = |shortcut: &Shortcut| self::name(&self.app, &shortcut.id) == name;
        self.shortcuts.iter().any(named)
    }

    /// Its shortcuts as the portal is told of them.
    fn told(&self) -> Options {
        let shortcuts: Vec<(String, Options)> = self
            .shortcuts
            .iter()
            .map(|shortcut| {
                let mut about = Options::new();
                about.insert("description".into(), owned(shortcut.description.as_str()));
                about.insert(
                    "trigger_description".into(),
                    owned(shortcut.keys.join(", ").as_str()),
                );
                (shortcut.id.clone(), about)
            })
            .collect();
        Options::from([("shortcuts".to_string(), owned(shortcuts))])
    }
}

/// A key a program would rather have, as the portal writes it after the
/// XDG shortcuts specification (`LOGO+SHIFT+F9`), as oriel writes it
/// (`Super+SHIFT+F9`, which is the same to it). Num Lock held with it
/// (`NUM`) oriel does not tell from not held: such a key is none.
pub fn wanted(trigger: &str) -> Option<String> {
    let parts = trigger.split('+').map(|part| {
        let part = part.trim();
        match part.to_ascii_uppercase().as_str() {
            "LOGO" => Some("Super"),
            "NUM" | "" => None,
            _ => Some(part),
        }
    });
    let parts: Option<Vec<&str>> = parts.collect();
    parts.map(|parts| parts.join("+"))
}

/// The keys the desktop's own programs ask for: no program is given one
/// of them, which oriel would take from the desktop for it. It is kept
/// by hand, as oriel-desk and oriel-desk-lock ask for them.
const DESK: &[&str] = &[
    // oriel-desk-lock's `when.rs`
    "Super+l",
    // oriel-desk's `player`
    "XF86AudioPlay",
    "XF86AudioPause",
    "XF86AudioStop",
    "XF86AudioNext",
    "XF86AudioPrev",
];

/// A key as oriel reads it, whatever way it is written: the modifiers
/// in any order and any case, Control for Ctrl, and the key's name in
/// any case, which oriel looks up so.
fn chord(keys: &str) -> (Vec<String>, String) {
    let mut parts: Vec<String> = keys
        .split('+')
        .map(|part| match part.trim().to_ascii_lowercase().as_str() {
            "control" => "ctrl".to_owned(),
            part => part.to_owned(),
        })
        .collect();
    let key = parts.pop().unwrap_or_default();
    parts.sort();
    parts.dedup();
    (parts, key)
}

/// Whether a key is one of the desktop's.
fn desk_has(keys: &str) -> bool {
    let wanted = chord(keys);
    DESK.iter().any(|desk| chord(desk) == wanted)
}

/// What oriel calls a program's shortcut.
fn name(app: &str, id: &str) -> String {
    format!("{app}:{id}")
}

fn owned<'a>(value: impl Into<zbus::zvariant::Value<'a>>) -> OwnedValue {
    OwnedValue::try_from(value.into()).expect("no file descriptors in it")
}

#[derive(Default)]
pub struct Shortcuts {
    sessions: HashMap<OwnedObjectPath, Session>,
    asked: u64,
}

impl Shortcuts {
    pub async fn call(&mut self, oriel: &mut Oriel, call: Call) {
        match call {
            Call::Create { session, app, done } => {
                let new = Session {
                    app,
                    shortcuts: Vec::new(),
                    asked: 0,
                };
                self.sessions.insert(session, new);
                let _ = done.send(());
            }
            Call::Bind {
                session,
                shortcuts,
                done,
            } => {
                let _ = done.send(self.bind(oriel, session, shortcuts).await);
            }
            Call::List { session, done } => {
                let _ = done.send(self.sessions.get(&session).map(Session::told));
            }
            Call::Close { session, done } => {
                if let Some(closed) = self.sessions.remove(&session) {
                    for name in self.only_of(&session, &closed) {
                        unbind(oriel, &name).await;
                    }
                }
                let _ = done.send(());
            }
        }
    }

    async fn bind(
        &mut self,
        oriel: &mut Oriel,
        path: OwnedObjectPath,
        wanted: Vec<Wanted>,
    ) -> Option<Options> {
        let app = self.sessions.get(&path)?.app.clone();
        let mut bound = Vec::new();
        for Wanted {
            id,
            description,
            keys,
        } in wanted
        {
            match bind(oriel, &name(&app, &id), &keys).await {
                Ok(keys) => bound.push(Shortcut {
                    id,
                    description,
                    keys,
                }),
                Err(err) => {
                    eprintln!("{app}: {id} is not asked for: {err}");
                    return None;
                }
            }
        }
        self.asked += 1;
        let mut session = self.sessions.remove(&path)?;
        // What it had before and has no more, unless another has it.
        let old = std::mem::replace(&mut session.shortcuts, bound);
        let kept = |id: &String| session.shortcuts.iter().any(|shortcut| shortcut.id == *id);
        let gone = old.into_iter().filter(|shortcut| !kept(&shortcut.id));
        let gone = Session {
            app: session.app.clone(),
            shortcuts: gone.collect(),
            asked: self.asked,
        };
        let given_up = self.only_of(&path, &gone);
        session.asked = self.asked;
        let told = session.told();
        self.sessions.insert(path, session);
        for name in given_up {
            unbind(oriel, &name).await;
        }
        Some(told)
    }

    /// The names of a session's shortcuts that no other session has.
    fn only_of(&self, path: &OwnedObjectPath, session: &Session) -> Vec<String> {
        let others = self.sessions.iter().filter(|(other, _)| *other != path);
        let others: Vec<&Session> = others.map(|(_, other)| other).collect();
        let mine = session
            .shortcuts
            .iter()
            .map(|shortcut| name(&session.app, &shortcut.id));
        mine.filter(|name| !others.iter().any(|other| other.has(name)))
            .collect()
    }

    pub fn holds(&self) -> bool {
        !self.sessions.is_empty()
    }

    /// Asks for every shortcut again, on the connection there is now.
    pub async fn restore(&mut self, oriel: &mut Oriel) {
        for session in self.sessions.values() {
            for shortcut in &session.shortcuts {
                let name = name(&session.app, &shortcut.id);
                let request =
                    json!({"do": "bind-shortcut", "shortcut": name, "keys": shortcut.keys});
                if let Err(err) = oriel.ask(request).await {
                    eprintln!("{name} is not asked for again: {err}");
                }
            }
        }
    }

    /// Tells the session that has a key of it going down or coming up.
    pub async fn told(&self, bus: &Connection, event: &Value) {
        if event["event"] != "shortcut" {
            return;
        }
        let name = event["shortcut"].as_str().unwrap_or_default();
        let having = self
            .sessions
            .iter()
            .filter(|(_, session)| session.has(name));
        let Some((path, session)) = having.max_by_key(|(_, session)| session.asked) else {
            return;
        };
        let id = &name[session.app.len() + 1..];
        let signal = match event["pressed"] == true {
            true => "Activated",
            false => "Deactivated",
        };
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let body = (path, id, time.as_millis() as u64, Options::new());
        if let Err(err) = bus
            .emit_signal(None::<&str>, DESKTOP, INTERFACE, signal, &body)
            .await
        {
            eprintln!("{signal} is not told: {err}");
        }
    }
}

/// Asks for a shortcut on its keys: those oriel took, as it writes
/// them. Keys oriel does not know are left out, with all the others, and
/// so are the desktop's.
async fn bind(oriel: &mut Oriel, name: &str, keys: &[String]) -> Result<Vec<String>, String> {
    let (desk, keys): (Vec<String>, Vec<String>) =
        keys.iter().cloned().partition(|keys| desk_has(keys));
    for keys in desk {
        eprintln!("{name} is not given {keys}: it is the desktop's");
    }
    let keys = keys.as_slice();
    let request = |keys: &[String]| json!({"do": "bind-shortcut", "shortcut": name, "keys": keys});
    let keys = match oriel.ask(request(keys)).await {
        Err(err) if !keys.is_empty() => {
            eprintln!("{name} is asked for without its keys: {err}");
            oriel.ask(request(&[])).await?
        }
        keys => keys?,
    };
    let keys = keys.as_array().into_iter().flatten();
    Ok(keys
        .filter_map(|keys| Some(keys.as_str()?.to_owned()))
        .collect())
}

async fn unbind(oriel: &mut Oriel, name: &str) {
    // An error is a connection lost since, with what it asked for.
    let _ = oriel
        .ask(json!({"do": "unbind-shortcut", "shortcut": name}))
        .await;
}

#[cfg(test)]
mod tests {
    use super::{desk_has, wanted};

    #[test]
    fn the_desktops_keys_are_known_however_they_are_written() {
        assert!(desk_has("SUPER+L"));
        assert!(desk_has("super+l"));
        assert!(desk_has(&wanted("LOGO+l").unwrap()));
        assert!(desk_has("xf86audioplay"));
        assert!(!desk_has("Super+Shift+l"));
        assert!(!desk_has("Ctrl+XF86AudioPlay"));
        assert!(!desk_has("Super"));
    }

    #[test]
    fn the_keys_a_program_would_rather_have_are_written_as_oriel_reads_them() {
        assert_eq!(wanted("LOGO+SHIFT+F9").as_deref(), Some("Super+SHIFT+F9"));
        assert_eq!(wanted("CTRL+ALT+a").as_deref(), Some("CTRL+ALT+a"));
        assert_eq!(wanted("Print").as_deref(), Some("Print"));
        // Num Lock oriel does not tell, and nothing is no key.
        assert_eq!(wanted("NUM+KP_1"), None);
        assert_eq!(wanted(""), None);
    }
}
