//! The desktop's services that the quick settings have pages for, each
//! followed over its socket as the compositor's is (`crate::link`):
//! oriel-share (Nearby Share), oriel-airplay (casting the screen) and
//! oriel-record (recording it). Each says, after `subscribe`, its
//! `status`, the devices it found (`device`, `device-gone`) and what it is
//! doing — a transfer, a cast, a recording — each told again whenever it
//! changes; that is all that is kept here, by number, the latest first,
//! and none of it while the service is not there.
//!
//! What oriel-share is asked to send by someone who does not say to
//! which device (`pick`, as `oriel-share send` asks) opens the window
//! that asks, `oriel-share-ui`.
//!
//! What comes in through Nearby Share waits for the user, who may not
//! have the panel open: a transfer waiting to be accepted, and what
//! Bluetooth asks when pairing, are also put to them as notifications of
//! the desk's own (oriel-notify's `notify`), whose buttons say which
//! transfer or question they answer, and which are taken away again
//! once it is answered, wherever that was.

use std::cell::{OnceCell, RefCell};
use std::collections::HashSet;
use std::path::PathBuf;

use oriel_ui::*;
use serde_json::{Value, json};

use crate::lang::tr;
use crate::link::{Link, Said};

/// How many finished transfers, casts or recordings are kept.
const KEPT: usize = 12;

#[derive(Clone)]
pub struct Service {
    /// Its `status`, while it is there.
    pub status: Signal<Option<Value>>,
    /// What it found, in the order found.
    pub devices: Signal<Vec<Value>>,
    /// What it is doing and did, the latest first.
    pub jobs: Signal<Vec<Value>>,
    /// Bluetooth's questions, for Nearby Share.
    pub questions: Signal<Vec<Value>>,
    link: Link,
}

impl Service {
    fn open(name: &'static str, env: &'static str, file: &'static str, job: &'static str) -> Self {
        let status = signal(None::<Value>);
        let devices = signal(Vec::<Value>::new());
        let jobs = signal(Vec::<Value>::new());
        let questions = signal(Vec::<Value>::new());
        let path = move || {
            std::env::var_os(env)
                .map(PathBuf::from)
                .or_else(|| crate::link::runtime(file))
        };
        let link = Link::open(
            name,
            path,
            vec![json!({"do": "subscribe"})],
            move |said| match said {
                Said::Up => {}
                Said::Down => {
                    status.set(None);
                    devices.set(Vec::new());
                    jobs.set(Vec::new());
                    questions.set(Vec::new());
                }
                Said::Event(e) => match e["event"].as_str() {
                    Some("status") => status.set(Some(e)),
                    Some("device") => devices.update(|d| put(d, e, false)),
                    Some("device-gone") => devices.update(|d| d.retain(|x| x["id"] != e["id"])),
                    Some("pairing") => questions.update(|q| put(q, e, false)),
                    Some("pairing-over") => questions.update(|q| q.retain(|x| x["id"] != e["id"])),
                    // Something to send, whose device is for the user to choose.
                    Some("pick") => send(
                        e["files"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .map(PathBuf::from)
                            .collect(),
                        e["text"].as_str(),
                    ),
                    Some(event) if event == job => {
                        jobs.update(|j| {
                            put(j, e, true);
                            let mut finished = 0;
                            j.retain(|x| {
                                !over(x) || {
                                    finished += 1;
                                    finished <= KEPT
                                }
                            });
                        });
                    }
                    _ => {}
                },
            },
        );
        Service {
            status,
            devices,
            jobs,
            questions,
            link,
        }
    }

    pub fn tell(&self, request: Value) {
        self.link.tell(request);
    }

    /// The way to tell it things from another thread.
    pub fn link(&self) -> Link {
        self.link.clone()
    }
}

/// Puts what was told in a list in place of what had its number, or as
/// new: first if `first`, else last.
fn put(list: &mut Vec<Value>, e: Value, first: bool) {
    match list.iter_mut().find(|x| x["id"] == e["id"]) {
        Some(old) => *old = e,
        None if first => list.insert(0, e),
        None => list.push(e),
    }
}

/// Whether a transfer, cast or recording is over.
pub fn over(job: &Value) -> bool {
    matches!(
        job["state"].as_str(),
        Some("done" | "rejected" | "cancelled" | "failed" | "stopped")
    )
}

pub struct Services {
    pub share: Service,
    pub cast: Service,
    pub record: Service,
}

thread_local! {
    static SERVICES: OnceCell<Services> = const { OnceCell::new() };
    /// What has been put to the user as a notification, by what its
    /// buttons say.
    static ASKED: RefCell<HashSet<String>> = RefCell::default();
}

/// Starts following them. Called once, after `notify::start`.
pub fn start() {
    let s = Services {
        share: Service::open(
            "oriel-share",
            "ORIEL_SHARE_SOCKET",
            "share.sock",
            "transfer",
        ),
        cast: Service::open(
            "oriel-airplay",
            "ORIEL_AIRPLAY_SOCKET",
            "airplay.sock",
            "cast",
        ),
        record: Service::open(
            "oriel-record",
            "ORIEL_RECORD_SOCKET",
            "record.sock",
            "recording",
        ),
    };
    let (jobs, questions) = (s.share.jobs, s.share.questions);
    SERVICES.with(|c| {
        let _ = c.set(s);
    });
    effect(move || {
        let waiting: Vec<Value> = jobs.with(|j| {
            j.iter()
                .filter(|t| t["direction"] == "in" && t["state"] == "waiting")
                .cloned()
                .collect()
        });
        let asked: Vec<Value> = questions.get();
        untrack(|| ask(&waiting, &asked));
    });
}

pub fn share() -> Service {
    SERVICES.with(|c| c.get().expect("services::start was called").share.clone())
}

pub fn cast() -> Service {
    SERVICES.with(|c| c.get().expect("services::start was called").cast.clone())
}

pub fn record() -> Service {
    SERVICES.with(|c| c.get().expect("services::start was called").record.clone())
}

/// Opens the window that sends through Nearby Share
/// (`oriel-share-ui`), which asks which device to send `files`, or else
/// `text`, to.
pub fn send(files: Vec<PathBuf>, text: Option<&str>) {
    let mut command = vec!["oriel-share-ui".to_owned()];
    match text {
        Some(text) if files.is_empty() => command.extend(["--text".to_owned(), text.to_owned()]),
        _ => {
            command.push("--".to_owned());
            command.extend(files.iter().map(|f| f.to_string_lossy().into_owned()));
        }
    }
    crate::apps::run_as("oriel-share-ui", None, command);
}

/// Who a transfer is with, in words.
pub fn peer(t: &Value) -> String {
    match t["peer"].as_str() {
        Some(p) if !p.is_empty() => p.to_owned(),
        _ => tr!("A nearby device").to_owned(),
    }
}

/// What a transfer brings, in words: the first file's name and how many
/// more, or the first text.
pub fn what(t: &Value) -> String {
    let files: Vec<&str> = t["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    match files.as_slice() {
        [] => t["texts"][0]["title"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(tr!("Text"))
            .to_owned(),
        [one] => one.rsplit('/').next().unwrap_or(one).to_owned(),
        [one, rest @ ..] => tr!(
            "%1 and %2 more",
            one.rsplit('/').next().unwrap_or(one),
            rest.len()
        ),
    }
}

/// Puts what waits to the user as notifications, once each, and takes
/// away those that no longer wait.
fn ask(waiting: &[Value], questions: &[Value]) {
    let mut wanted = Vec::new();
    for t in waiting {
        let Some(id) = t["id"].as_u64() else { continue };
        let body = match t["pin"].as_str() {
            Some(pin) if !pin.is_empty() => format!("{}\n{} {pin}", what(t), tr!("PIN")),
            _ => what(t),
        };
        wanted.push((
            format!("share-accept:{id}"),
            tr!("%1 wants to send you something", peer(t)),
            body,
            [
                (format!("share-accept:{id}"), tr!("Accept")),
                (format!("share-reject:{id}"), tr!("Decline")),
            ],
        ));
    }
    for q in questions {
        let Some(id) = q["id"].as_u64() else { continue };
        let name = q["name"].as_str().unwrap_or_default();
        let value = q["value"].as_str().unwrap_or_default();
        let (summary, body, yes) = match q["kind"].as_str() {
            Some("confirm") => (
                tr!("Pair with %1?", name),
                tr!("Make sure %1 shows this number: %2", name, value),
                tr!("Pair"),
            ),
            Some("allow") => (tr!("Pair with %1?", name), String::new(), tr!("Pair")),
            Some("service") => (tr!("Let %1 connect?", name), String::new(), tr!("Allow")),
            Some("show-pin" | "show-passkey") => (
                tr!("Pairing with %1", name),
                tr!("Type %1 on that device", value),
                "",
            ),
            // A number to type in is asked for in the panel.
            _ => continue,
        };
        let mut actions = [
            (format!("pair-no:{id}"), tr!("Cancel")),
            (String::new(), ""),
        ];
        if !yes.is_empty() {
            actions = [
                (format!("pair-yes:{id}"), yes),
                (format!("pair-no:{id}"), tr!("Decline")),
            ];
        }
        wanted.push((format!("pair-no:{id}"), summary, body, actions));
    }
    let keys: HashSet<String> = wanted.iter().map(|w| w.0.clone()).collect();
    // Those answered, or gone: their notifications go too.
    let gone: Vec<String> = ASKED.with(|a| a.borrow().difference(&keys).cloned().collect());
    for key in gone {
        ASKED.with(|a| a.borrow_mut().remove(&key));
        let shown = crate::notify::all().with_untracked(|all| {
            all.iter()
                .find(|n| n.actions.iter().any(|(k, _)| *k == key))
                .map(|n| n.id)
        });
        if let Some(id) = shown {
            crate::notify::dismiss(id);
        }
    }
    for (key, summary, body, actions) in wanted {
        if !ASKED.with(|a| a.borrow_mut().insert(key)) {
            continue;
        }
        let actions: Vec<Value> = actions
            .iter()
            .filter(|(k, _)| !k.is_empty())
            .map(|(k, text)| json!({"id": k, "text": text}))
            .collect();
        crate::notify::notify(json!({
            "app": tr!("Nearby Share"),
            "icon": "document-send",
            "summary": summary,
            "body": body,
            "urgency": "critical",
            "actions": actions,
        }));
    }
}

/// A button of one of those notifications was pressed: whether it was
/// one of them.
pub fn invoked(action: &str) -> bool {
    let Some((what, id)) = action.split_once(':') else {
        return false;
    };
    let Ok(id) = id.parse::<u64>() else {
        return false;
    };
    let share = share();
    match what {
        "share-accept" => share.tell(json!({"do": "accept", "transfer": id})),
        "share-reject" => share.tell(json!({"do": "reject", "transfer": id})),
        "pair-yes" => share.tell(json!({"do": "answer-pairing", "question": id, "accepted": true})),
        "pair-no" => share.tell(json!({"do": "answer-pairing", "question": id, "accepted": false})),
        _ => return false,
    }
    true
}
