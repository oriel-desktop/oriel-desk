//! What the portal has let programs have, or not: the answers it keeps
//! in its permission store (`xdg-permission-store`, on the session bus),
//! by program, once the user said yes or no to it (see [`crate::access`]).
//! That store is the portal's, and stays where it is; this only reads it
//! and changes it for the user, so that the interface can show what was
//! allowed and take it back. Nothing of it is kept here.
//!
//! The store is a set of tables, each of entries, each of which says,
//! for each program by its app id, a few words. Only the entries of the
//! portal's own questions are looked at, each a [`Kind`] here under a
//! plain name: `camera`, `location`, `screenshot` (taken without the
//! user choosing it), `background`, `notifications` and `wallpaper`. Of
//! a program's words the first is its answer (`yes` or `no`, or for the
//! location how near: `EXACT` down to `NONE`, which is no); what comes
//! after is left as it was. A program outside a sandbox is told apart by
//! the portal only as well as it can be, and may well be the empty app
//! id; it is shown as it is.
//!
//! What is known is had once at the start, and kept as the store tells
//! of changes (`Changed`, passed on as [`Changed`] from where the daemon
//! is started). Changing an answer is asking the store to, and is told
//! at once to whoever listens; the store telling of it again changes
//! nothing more. Forgetting one has the portal ask the program's user
//! again, the next time it asks. None of it takes back what a program
//! already has: the portal looks only when it is asked.

pub mod bus;

use std::collections::{BTreeMap, HashMap};

use serde_json::{Map, Value, json};
use zbus::Connection;

use crate::ipc::{Listeners, Refusal};
use bus::store;

/// The answers in one entry, by program.
type Answers = BTreeMap<String, Vec<String>>;

/// One of the portal's questions: its name here, the table and entry
/// the portal keeps its answers in, the answers there can be, and what
/// follows a new program's answer.
pub struct Kind {
    pub name: &'static str,
    table: &'static str,
    id: &'static str,
    answers: &'static [&'static str],
    after: &'static [&'static str],
}

const YES_OR_NO: &[&str] = &["yes", "no"];

/// The questions there are, in the order they are told of.
pub const KINDS: &[Kind] = &[
    Kind {
        name: "camera",
        table: "devices",
        id: "camera",
        answers: YES_OR_NO,
        after: &[],
    },
    // How near the program may know where the user is; `NONE` is not at
    // all. After it the portal keeps when it last asked, and finds no
    // answer without it.
    Kind {
        name: "location",
        table: "location",
        id: "location",
        answers: &["EXACT", "STREET", "NEIGHBORHOOD", "CITY", "COUNTRY", "NONE"],
        after: &["0"],
    },
    Kind {
        name: "screenshot",
        table: "screenshot",
        id: "screenshot",
        answers: YES_OR_NO,
        after: &[],
    },
    Kind {
        name: "background",
        table: "background",
        id: "background",
        answers: YES_OR_NO,
        after: &[],
    },
    Kind {
        name: "notifications",
        table: "notifications",
        id: "notification",
        answers: YES_OR_NO,
        after: &[],
    },
    Kind {
        name: "wallpaper",
        table: "wallpaper",
        id: "wallpaper",
        answers: YES_OR_NO,
        after: &[],
    },
];

fn kind(name: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|kind| kind.name == name)
}

/// What the store tells of an entry that changed: all of it as it is
/// now, or that it is gone.
pub struct Changed {
    pub table: String,
    pub id: String,
    pub deleted: bool,
    pub permissions: HashMap<String, Vec<String>>,
}

/// What is known of the store's answers, by question.
#[derive(Default)]
pub struct Permissions {
    known: BTreeMap<&'static str, Answers>,
    /// Whether the store has been read: until it has, it is tried again
    /// whenever it is asked after.
    read: bool,
}

impl Permissions {
    /// Reads every question's entry from the store, unless that was
    /// done. An entry the store does not have is one nobody answered.
    pub async fn read(&mut self, bus: &Connection) {
        if self.read {
            return;
        }
        let store = match store(bus).await {
            Ok(store) => store,
            Err(err) => return eprintln!("the permission store is not reached: {err}"),
        };
        for kind in KINDS {
            let answers = match store.lookup(kind.table, kind.id).await {
                Ok((answers, _)) => answers.into_iter().collect(),
                Err(err) if not_found(&err) => Answers::new(),
                Err(err) => return eprintln!("the permission store is not read: {err}"),
            };
            self.known.insert(kind.name, answers);
        }
        self.read = true;
    }

    /// Every question, with each program's answer.
    pub fn all(&self) -> Value {
        let all = KINDS
            .iter()
            .map(|kind| (kind.name.to_owned(), self.apps(kind)));
        Value::Object(all.collect())
    }

    /// What a listener is told of each question, as though it had just
    /// changed.
    pub fn events(&self) -> impl Iterator<Item = Value> + '_ {
        KINDS.iter().map(|kind| self.event(kind))
    }

    /// Sets a program's answer to one of those there are, or forgets it
    /// (`None`), through the store; and tells of it.
    pub async fn set(
        &mut self,
        bus: &Connection,
        name: &str,
        app: &str,
        answer: Option<&str>,
        listeners: &mut Listeners,
    ) -> Result<(), Refusal> {
        let Some(kind) = kind(name) else {
            return Err(Refusal::bad_request(format!(
                "there is no permission {name}"
            )));
        };
        if let Some(answer) = answer.filter(|answer| !kind.answers.contains(answer)) {
            return Err(Refusal::bad_request(format!(
                "{name} cannot be {answer}: it is one of {}",
                kind.answers.join(", ")
            )));
        }
        self.read(bus).await;
        let failed = |err: zbus::Error| Refusal::failed(format!("the permission store: {err}"));
        let store = store(bus).await.map_err(failed)?;
        let was = self
            .known
            .get(kind.name)
            .and_then(|answers| answers.get(app));
        let now = answer.map(|answer| kept(kind, answer, was));
        match &now {
            Some(words) => {
                let words: Vec<&str> = words.iter().map(String::as_str).collect();
                store
                    .set_permission(kind.table, true, kind.id, app, &words)
                    .await
            }
            None => match store.delete_permission(kind.table, kind.id, app).await {
                Err(err) if not_found(&err) => Ok(()),
                done => done,
            },
        }
        .map_err(failed)?;
        let answers = self.known.entry(kind.name).or_default();
        let changed = match now {
            Some(words) => answers.insert(app.to_owned(), words.clone()) != Some(words),
            None => answers.remove(app).is_some(),
        };
        if changed {
            listeners.tell(&self.event(kind));
        }
        Ok(())
    }

    /// Takes in what the store told of, and tells of it if it is one of
    /// the questions and is not already known so.
    pub fn changed(&mut self, changed: Changed, listeners: &mut Listeners) {
        let Some(kind) = KINDS
            .iter()
            .find(|kind| kind.table == changed.table && kind.id == changed.id)
        else {
            return;
        };
        let now: Answers = if changed.deleted {
            Answers::new()
        } else {
            changed.permissions.into_iter().collect()
        };
        if self.known.get(kind.name) != Some(&now) {
            self.known.insert(kind.name, now);
            listeners.tell(&self.event(kind));
        }
    }

    /// Each program's answer to one question: the first of its words.
    fn apps(&self, kind: &Kind) -> Value {
        let answers = self.known.get(kind.name).into_iter().flatten();
        let apps = answers.filter_map(|(app, words)| Some((app.clone(), json!(words.first()?))));
        Value::Object(apps.collect::<Map<_, _>>())
    }

    fn event(&self, kind: &Kind) -> Value {
        json!({"event": "permission", "permission": kind.name, "apps": self.apps(kind)})
    }
}

/// What a program's words are to be with a new answer: that first, and
/// the rest as they were, or, for a program that had none, what the
/// question has follow it.
fn kept(kind: &Kind, answer: &str, was: Option<&Vec<String>>) -> Vec<String> {
    let rest = match was {
        Some(was) if was.len() > 1 => was[1..].to_vec(),
        _ => kind.after.iter().map(|word| word.to_string()).collect(),
    };
    [vec![answer.to_owned()], rest].concat()
}

/// Whether the store says it has no such table, entry or program.
fn not_found(err: &zbus::Error) -> bool {
    matches!(err, zbus::Error::MethodError(name, _, _)
        if name.as_str() == "org.freedesktop.portal.Error.NotFound")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| word.to_string()).collect()
    }

    #[test]
    fn a_new_answer_keeps_what_came_after_the_old() {
        let (camera, location) = (kind("camera").unwrap(), kind("location").unwrap());
        assert_eq!(kept(camera, "no", None), words(&["no"]));
        assert_eq!(kept(camera, "no", Some(&words(&["yes"]))), words(&["no"]));
        let near = words(&["EXACT", "1700000000"]);
        let city = kept(location, "CITY", Some(&near));
        assert_eq!(city, words(&["CITY", "1700000000"]));
        // The portal finds no location answer without when it was asked.
        assert_eq!(kept(location, "CITY", None), words(&["CITY", "0"]));
    }

    #[test]
    fn what_the_store_tells_is_told_on_once() {
        let (lines, mut heard) = tokio::sync::mpsc::channel(8);
        let mut listeners = Listeners::default();
        listeners.add(oriel_ipc::server::Subscriber::new(lines), ());
        let mut permissions = Permissions::default();
        let camera = |deleted, apps: &[(&str, &str)]| Changed {
            table: "devices".into(),
            id: "camera".into(),
            deleted,
            permissions: apps
                .iter()
                .map(|(app, answer)| (app.to_string(), words(&[answer])))
                .collect(),
        };
        permissions.changed(
            camera(false, &[("org.example.Call", "yes")]),
            &mut listeners,
        );
        let told: Value = serde_json::from_str(&heard.try_recv().unwrap()).unwrap();
        assert_eq!(
            told,
            json!({"event": "permission", "permission": "camera", "apps": {"org.example.Call": "yes"}})
        );
        permissions.changed(
            camera(false, &[("org.example.Call", "yes")]),
            &mut listeners,
        );
        assert!(heard.try_recv().is_err());
        assert_eq!(
            permissions.all()["camera"],
            json!({"org.example.Call": "yes"})
        );
        assert_eq!(permissions.all()["wallpaper"], json!({}));

        permissions.changed(camera(true, &[]), &mut listeners);
        let told: Value = serde_json::from_str(&heard.try_recv().unwrap()).unwrap();
        assert_eq!(told["apps"], json!({}));

        // What is not one of the questions is not told of.
        let other = Changed {
            table: "gnome".into(),
            id: "shortcuts-inhibitor".into(),
            deleted: false,
            permissions: HashMap::new(),
        };
        permissions.changed(other, &mut listeners);
        assert!(heard.try_recv().is_err());
    }
}
