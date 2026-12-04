//! The service: one task that keeps every notification, answers the
//! programs that send them (through [`bus`]) and the views that show
//! them (on the socket, `$XDG_RUNTIME_DIR/oriel/notify.sock`; `IPC.md`
//! says all of it), and plays the chime.
//!
//! It decides what the views cannot each decide alone, so that they
//! agree: which notifications there are, whether one that comes pops up
//! (not while `quiet`, not when it only replaces one), and whether it is
//! heard. How long one shows in the corner is the views' to say, since
//! the pointer resting on it keeps it there; one that is `transient`,
//! and so not kept, goes here when its time is up.

use std::path::PathBuf;
use std::time::Duration;

use oriel_ipc::server::{self, Asked, Limits, Listeners, Service};
use oriel_ipc::{Refusal, event};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::UnixListener;
use tokio::sync::mpsc;
use tokio::time::Instant;
use zbus::Connection;

use crate::bus::{self, Call, Reason};
use crate::chime::Chime;
use crate::notification::{Notification, Said, Urgency};
use crate::settings::Settings;

pub const SERVICE: Service = Service {
    name: "oriel-notify",
    protocol: 1,
    version: env!("CARGO_PKG_VERSION"),
};

/// How many are kept at most; the oldest goes for the next.
const KEPT: usize = 200;
/// How long a transient one with no time of its own lasts, as long as
/// the views show one in the corner.
const TRANSIENT: Duration = Duration::from_secs(6);

/// What can be asked on the socket; `hello` is answered by oriel-ipc.
#[derive(Debug, Deserialize)]
#[serde(tag = "do", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Request {
    /// From now on, say what happens, starting with what there is.
    Subscribe {},
    /// What there is, once.
    List {},
    /// The user is done with one.
    Dismiss { notification: u32 },
    /// The user is done with all of them.
    DismissAll {},
    /// The user chose one of a notification's actions (`default` for
    /// the notification itself).
    Invoke { notification: u32, action: String },
    /// Changes what the user chose; what is left out stays.
    Set {
        quiet: Option<bool>,
        sound: Option<bool>,
    },
    /// A notification of the desktop's own, as a program would send one;
    /// answered with its id.
    Notify {
        app: Option<String>,
        icon: Option<String>,
        summary: String,
        body: Option<String>,
        urgency: Option<Urgency>,
        actions: Option<Vec<Action>>,
        replaces: Option<u32>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    id: String,
    text: String,
}

/// What the task hears.
pub enum Input {
    Asked(Asked<Request>),
    Bus(Call),
}

pub struct Paths {
    /// Where pictures sent as pixels are written.
    pub pictures: PathBuf,
    /// The user's choices.
    pub settings: PathBuf,
}

struct State {
    /// Oldest first.
    kept: Vec<Notification>,
    last: u32,
    settings: Settings,
    paths: Paths,
    listeners: Listeners,
    chime: Chime,
    bus: Connection,
    /// When each transient one goes, by id.
    ends: Vec<(u32, Instant)>,
}

pub async fn run(listener: UnixListener, paths: Paths) -> Result<(), String> {
    let (inputs, mut heard) = mpsc::channel(64);
    let _ = std::fs::remove_dir_all(&paths.pictures);
    std::fs::create_dir_all(&paths.pictures)
        .map_err(|e| format!("{}: {e}", paths.pictures.display()))?;
    let bus = bus::connect(inputs.clone())
        .await
        .map_err(|e| format!("the session bus: {e}"))?;
    tokio::spawn(server::serve(
        listener,
        SERVICE,
        Limits::default(),
        inputs,
        Input::Asked,
    ));
    let mut state = State {
        kept: Vec::new(),
        last: 0,
        settings: Settings::read(&paths.settings),
        paths,
        listeners: Listeners::default(),
        chime: Chime::default(),
        bus,
        ends: Vec::new(),
    };
    loop {
        let next = state.ends.iter().map(|(_, at)| *at).min();
        tokio::select! {
            input = heard.recv() => match input {
                Some(Input::Asked(Asked { request, reply })) => {
                    let answer = state.asked(request, reply).await;
                    if let Some((reply, answer)) = answer {
                        reply.answer(answer);
                    }
                }
                Some(Input::Bus(call)) => state.called(call).await,
                None => return Ok(()),
            },
            () = sleep_until(next) => state.expire().await,
        }
    }
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

type Answer = Option<(server::Reply, Result<Value, Refusal>)>;

impl State {
    fn now(&self) -> Value {
        let all: Vec<Value> = self.kept.iter().rev().map(Notification::to_json).collect();
        json!({
            "notifications": all,
            "quiet": self.settings.quiet,
            "sound": self.settings.sound,
        })
    }

    async fn asked(&mut self, request: Request, reply: server::Reply) -> Answer {
        let answer = match request {
            Request::Subscribe {} => {
                if let Some(subscriber) = reply.subscribe([event("state", self.now())]) {
                    self.listeners.add(subscriber, ());
                }
                return None;
            }
            Request::List {} => Ok(self.now()),
            Request::Dismiss { notification: id } => {
                match self.close(id, Reason::Dismissed).await {
                    true => Ok(Value::Null),
                    false => Err(Refusal::not_found(format!("no notification {id}"))),
                }
            }
            Request::DismissAll {} => {
                let ids: Vec<u32> = self.kept.iter().map(|n| n.id).collect();
                for id in ids {
                    self.close(id, Reason::Dismissed).await;
                }
                Ok(Value::Null)
            }
            Request::Invoke {
                notification: id,
                action,
            } => self.invoke(id, &action).await,
            Request::Set { quiet, sound } => {
                let mut settings = self.settings;
                settings.quiet = quiet.unwrap_or(settings.quiet);
                settings.sound = sound.unwrap_or(settings.sound);
                self.set(settings)
            }
            Request::Notify {
                app,
                icon,
                summary,
                body,
                urgency,
                actions,
                replaces,
            } => {
                let urgency = match urgency.unwrap_or_default() {
                    Urgency::Low => 0u8,
                    Urgency::Normal => 1,
                    Urgency::Critical => 2,
                };
                let said = Said {
                    app: app.unwrap_or_else(|| "oriel".into()),
                    icon: icon.unwrap_or_default(),
                    summary,
                    body: body.unwrap_or_default(),
                    actions: actions
                        .into_iter()
                        .flatten()
                        .flat_map(|a| [a.id, a.text])
                        .collect(),
                    hints: [("urgency".to_owned(), urgency.into())].into(),
                    timeout: -1,
                };
                let id = self.notify(said, replaces.unwrap_or(0)).await;
                Ok(json!(id))
            }
        };
        Some((reply, answer))
    }

    async fn called(&mut self, call: Call) {
        match call {
            Call::Notify {
                said,
                replaces,
                reply,
            } => {
                let _ = reply.send(self.notify(said, replaces).await);
            }
            Call::Close(id) => {
                self.close(id, Reason::Closed).await;
            }
        }
    }

    /// Takes a notification in, in place of the one it `replaces` if that
    /// is still there, and tells the views.
    async fn notify(&mut self, said: Said, replaces: u32) -> u32 {
        let replaced = self
            .kept
            .iter()
            .position(|n| n.id == replaces && replaces != 0);
        let id = match replaced {
            Some(at) => self.kept[at].id,
            None => {
                // 0 is never an id.
                self.last = self.last.checked_add(1).unwrap_or(1);
                self.last
            }
        };
        // A new file each time, so that a view showing the old picture
        // sees that it changed.
        let picture = self.paths.pictures.join(format!("{id}-{}.png", now_ms()));
        let notification = Notification::read(id, said, &picture);

        self.ends.retain(|(other, _)| *other != id);
        if notification.transient && notification.urgency != Urgency::Critical {
            let lasts = match notification.timeout {
                Some(0) => None,
                Some(ms) => Some(Duration::from_millis(ms.into())),
                None => Some(TRANSIENT),
            };
            if let Some(lasts) = lasts {
                self.ends.push((id, Instant::now() + lasts));
            }
        }

        // One that only says anew what it said (progress, as a rule)
        // does not pop up again.
        let popup = replaced.is_none() && !self.settings.quiet;
        if popup && self.settings.sound && !notification.silent {
            self.chime
                .play(notification.urgency, notification.sound.as_ref());
        }
        self.listeners.tell(&event(
            "notified",
            json!({
                "notification": notification.to_json(),
                "popup": popup,
                "replaced": replaced.is_some(),
            }),
        ));
        match replaced {
            Some(at) => {
                self.kept[at].forget_image();
                self.kept[at] = notification;
            }
            None => {
                self.kept.push(notification);
                if self.kept.len() > KEPT {
                    let oldest = self.kept.remove(0);
                    oldest.forget_image();
                    self.gone(oldest.id, Reason::Undefined);
                    bus::closed(&self.bus, oldest.id, Reason::Undefined).await;
                }
            }
        }
        id
    }

    /// Takes one away; `false` if there was none.
    async fn close(&mut self, id: u32, reason: Reason) -> bool {
        let Some(at) = self.kept.iter().position(|n| n.id == id) else {
            return false;
        };
        let gone = self.kept.remove(at);
        gone.forget_image();
        self.ends.retain(|(other, _)| *other != id);
        self.gone(id, reason);
        bus::closed(&self.bus, id, reason).await;
        true
    }

    /// Tells the views that one went.
    fn gone(&mut self, id: u32, reason: Reason) {
        self.listeners.tell(&event(
            "closed",
            json!({ "id": id, "reason": reason.name() }),
        ));
    }

    async fn invoke(&mut self, id: u32, action: &str) -> Result<Value, Refusal> {
        let Some(n) = self.kept.iter().find(|n| n.id == id) else {
            return Err(Refusal::not_found(format!("no notification {id}")));
        };
        if !n.actions.iter().any(|(key, _)| key == action) {
            return Err(Refusal::not_found(format!("{id} has no action `{action}`")));
        }
        let resident = n.resident;
        bus::invoked(&self.bus, id, action).await;
        self.listeners
            .tell(&event("invoked", json!({ "id": id, "action": action })));
        if !resident {
            self.close(id, Reason::Dismissed).await;
        }
        Ok(Value::Null)
    }

    fn set(&mut self, settings: Settings) -> Result<Value, Refusal> {
        if settings == self.settings {
            return Ok(Value::Null);
        }
        if let Err(e) = settings.write(&self.paths.settings) {
            return Err(Refusal::failed(format!(
                "{}: {e}",
                self.paths.settings.display()
            )));
        }
        self.settings = settings;
        self.listeners.tell(&event(
            "settings",
            json!({ "quiet": settings.quiet, "sound": settings.sound }),
        ));
        Ok(Value::Null)
    }

    /// Takes away the transient ones whose time is up.
    async fn expire(&mut self) {
        let now = Instant::now();
        let due: Vec<u32> = self
            .ends
            .iter()
            .filter(|(_, at)| *at <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            self.close(id, Reason::Expired).await;
        }
    }
}

fn now_ms() -> u64 {
    crate::notification::now()
}
