//! The daemon itself: everything that is known, held by one task that
//! changes it one thing at a time. What the bus asks comes to it as an
//! [`Input`], what oriel says as it reads it; each is done to the end,
//! answers from oriel waited for on the way, before the next is begun.
//! Nothing else holds any of it, so nothing has to be locked.
//!
//! Each part of what the daemon does is a module of its own, with what
//! it knows and what it does when asked, and a `bus` beside it that only
//! passes calls on: `inhibit`, `shortcuts`, `settings`, `wallpaper`,
//! `screencast` (with `RemoteDesktop`, whose sessions are the same),
//! `screenshot`; and `permissions`, which asks the portal's
//! store rather than being asked.
//! What needs the user's answer is asked through [`crate::ask`], whose
//! answers the daemon hands back to the part that asked. The parts do not
//! spawn tasks or threads, and do not call each other. What is asked on
//! the daemon's own socket ([`crate::ipc`]) comes here as well, and is
//! answered here. The desktop's settings are oriel-config's, followed
//! over one connection ([`crate::config`]); what little is kept besides is
//! in files of the daemon's own ([`crate::store`]).
//!
//! The whole daemon is one thread: the runtime is tokio's own, on the
//! thread that starts it, and the bus runs on it too. What would wait on
//! another thread (processes, names to look up) is not done in it. Its
//! files it reads and writes on this thread, as they are small and seldom
//! written.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until};
use zbus::Connection;

use crate::DESKTOP;
use crate::ask::{Answer, Owner, Questions};
use crate::config::Config;
use crate::inhibit::{self, Inhibit};
use crate::ipc::{Asked, Listeners, Refusal, Request};
use crate::oriel::{Heard, Oriel};
use crate::permissions::{self, Permissions};
use crate::screencast::{self, ScreenCasts, grants};
use crate::screenshot::{self, Screenshots};
use crate::settings::{self, Settings};
use crate::shortcuts::{self, Shortcuts};
use crate::wallpaper::{self, Wallpapers};

/// How long after failing to reach oriel it is tried again, while
/// something is held over the connection.
const AGAIN: Duration = Duration::from_secs(1);

/// What the daemon is asked.
pub enum Input {
    Inhibit(inhibit::Call),
    Shortcuts(shortcuts::Call),
    Settings(settings::Call),
    Wallpaper(wallpaper::Call),
    ScreenCast(screencast::Call),
    Screenshot(screenshot::Call),
    /// The portal's permission store told of a change.
    Permission(permissions::Changed),
    /// Asked on the daemon's socket.
    Ipc(Asked),
    /// A name left the bus.
    Gone(String),
}

/// What a call is answered when the daemon is gone before it answered.
pub fn gone<E>(_: E) -> zbus::fdo::Error {
    zbus::fdo::Error::Failed("xdg-desktop-portal-oriel is going away".into())
}

pub struct Daemon {
    oriel: Oriel,
    bus: Connection,
    /// oriel-config.
    config: Config,
    inhibit: Inhibit,
    shortcuts: Shortcuts,
    settings: Settings,
    wallpapers: Wallpapers,
    screencasts: ScreenCasts,
    screenshots: Screenshots,
    permissions: Permissions,
    /// The connections on the socket that are told what happens.
    listeners: Listeners,
    /// What the user is asked.
    questions: Questions,
    /// The connection to oriel the parts last asked again over.
    restored: u64,
    /// When the connection to oriel is to be made again.
    again: Option<Instant>,
}

impl Daemon {
    /// For oriel, oriel-config, the bus, the folder for the files the
    /// daemon keeps, and the one for screenshots, which go with the
    /// session.
    pub fn new(
        oriel: Oriel,
        config: Config,
        bus: Connection,
        data: PathBuf,
        screenshots: PathBuf,
    ) -> Self {
        Self {
            oriel,
            bus,
            config,
            settings: Settings::default(),
            wallpapers: Wallpapers::new(data.join("wallpapers")),
            screencasts: ScreenCasts::load(Some(data.join("grants.json"))),
            inhibit: Inhibit::default(),
            shortcuts: Shortcuts::default(),
            screenshots: Screenshots::new(screenshots),
            permissions: Permissions::default(),
            listeners: Listeners::default(),
            questions: Questions::default(),
            restored: 0,
            again: None,
        }
    }

    pub async fn run(mut self, mut inputs: mpsc::Receiver<Input>) {
        self.permissions.read(&self.bus).await;
        let changed = self.config.begin().await;
        self.desk_changed(changed).await;
        loop {
            let again = self.again;
            let config = self.config.due();
            tokio::select! {
                input = inputs.recv() => match input {
                    Some(input) => self.handle(input).await,
                    None => return,
                },
                said = self.screencasts.heard() => {
                    let (questions, listeners) = (&mut self.questions, &mut self.listeners);
                    let oriel = &mut self.oriel;
                    self.screencasts.said(said, oriel, questions, listeners, &self.bus).await;
                }
                heard = self.config.next() => {
                    let changed = self.config.heard(heard);
                    self.desk_changed(changed).await;
                }
                () = sleep_until(config.unwrap_or_else(Instant::now)), if config.is_some() => {
                    // Failing, it is tried again later.
                    let _ = self.config.connect().await;
                }
                heard = self.oriel.heard() => match heard {
                    Heard::Event(event) => self.shortcuts.told(&self.bus, &event).await,
                    Heard::Lost => eprintln!("the connection to oriel was lost"),
                },
                () = sleep_until(again.unwrap_or_else(Instant::now)), if again.is_some() => {
                    self.again = None;
                    self.reconnect().await;
                }
                said = self.questions.heard() => {
                    for answer in self.questions.answered(said) {
                        self.answered(answer).await;
                    }
                }
            }
            self.restore().await;
        }
    }

    async fn handle(&mut self, input: Input) {
        match input {
            Input::Inhibit(call) => self.inhibit.call(&mut self.oriel, call).await,
            Input::Shortcuts(call) => self.shortcuts.call(&mut self.oriel, call).await,
            Input::Settings(call) => self.settings.call(call),
            Input::Wallpaper(call) => self.wallpapers.call(call, &mut self.questions),
            Input::ScreenCast(call) => {
                let (questions, listeners) = (&mut self.questions, &mut self.listeners);
                self.screencasts
                    .call(call, &mut self.oriel, questions, listeners, &self.bus)
                    .await
            }
            Input::Screenshot(call) => {
                let questions = &mut self.questions;
                self.screenshots.call(call, &mut self.oriel, questions).await
            }
            Input::Permission(changed) => self.permissions.changed(changed, &mut self.listeners),
            Input::Ipc(asked) => self.asked(asked).await,
            Input::Gone(name) => self.inhibit.gone(&mut self.oriel, &name).await,
        }
    }

    /// Answers what was asked on the socket. The answer goes before the
    /// events a `subscribe` brings, and the daemon never waits for a
    /// connection to take it: one that cannot is let go.
    async fn asked(&mut self, asked: Asked) {
        let Asked { request, reply } = asked;
        let result = match request {
            Request::Subscribe {} => {
                if let Some(subscriber) = reply.subscribe(self.now()) {
                    self.listeners.add(subscriber, ());
                }
                return;
            }
            Request::Settings {} => Ok(self.settings.all()),
            Request::Permissions {} => {
                self.permissions.read(&self.bus).await;
                let mut all = self.permissions.all();
                for kind in grants::KINDS {
                    all[kind.name()] = self.screencasts.grants.apps(kind);
                }
                Ok(all)
            }
            Request::SetPermission { answer: None, .. } => Err(Refusal::bad_request(
                "missing field `answer`: it is `null` to forget it",
            )),
            Request::SetPermission {
                permission,
                app,
                answer: Some(answer),
            } if let Some(kind) = grants::Kind::named(&permission) => match answer {
                Some(_) => Err(Refusal::bad_request(format!(
                    "{permission} is only forgotten: its answer is `null`"
                ))),
                None => self
                    .screencasts
                    .grants
                    .forget_app(kind, &app, &mut self.listeners)
                    .map(|()| Value::Null)
                    .map_err(|err| Refusal::failed(format!("the grants are not written down: {err}"))),
            },
            Request::SetPermission {
                permission,
                app,
                answer: Some(answer),
            } => self
                .permissions
                .set(
                    &self.bus,
                    &permission,
                    &app,
                    answer.as_deref(),
                    &mut self.listeners,
                )
                .await
                .map(|()| Value::Null),
            Request::StopSession { session } => {
                let (questions, listeners) = (&mut self.questions, &mut self.listeners);
                let stopped = self
                    .screencasts
                    .stop(&session, &mut self.oriel, questions, listeners, &self.bus)
                    .await;
                match stopped {
                    true => Ok(Value::Null),
                    false => Err(Refusal::not_found(format!("there is no session {session}"))),
                }
            }
        };
        reply.answer(result);
    }

    /// How things are, as a new listener is told, as though it had all
    /// just come.
    fn now(&self) -> Vec<Value> {
        let settings = self.settings.all();
        let all = settings.as_object().into_iter().flatten();
        let settings = all.flat_map(|(namespace, keys)| {
            let keys = keys.as_object().into_iter().flatten();
            keys.map(move |(key, value)| setting(namespace, key, value))
        });
        let mut now: Vec<Value> = settings.collect();
        now.extend(self.permissions.events());
        now.extend(self.screencasts.grants.events());
        now.extend(self.screencasts.events());
        now
    }

    /// Hands an answer of the user to whose question it was; what was
    /// chosen may be wrong, and then the program asking is answered that
    /// it failed.
    async fn answered(&mut self, answer: Answer) {
        let Answer {
            owner,
            allow,
            choice,
        } = answer;
        let choice = choice.as_ref();
        let done = match owner {
            Owner::Wallpaper(request) => {
                self.wallpapers
                    .answered(&request, allow, &mut self.config)
                    .await;
                Ok(())
            }
            Owner::ScreenCast(request) => {
                self.screencasts
                    .answered(&request, allow, choice, &mut self.listeners)
            }
            Owner::Screenshot(request) => self.screenshots.answered(&request, allow, choice),
        };
        if let Err(refused) = done {
            eprintln!("what the user chose is not taken: {}", refused.message);
        }
    }

    /// Goes on with what changed of the desk's settings: what programs
    /// are told of how it looks, and the copies of pictures it no longer
    /// shows. Heard at first, nothing set is something heard too.
    async fn desk_changed(&mut self, changed: Map<String, Value>) {
        for told in self.settings.follow(self.config.desk()) {
            self.setting_changed(told).await;
        }
        if let Some(desk) = self.config.desk() {
            self.wallpapers.changed(&changed, desk);
        }
    }

    /// Tells programs on the bus of a setting that changed, through the
    /// portal, and whoever listens on the socket.
    async fn setting_changed(&mut self, changed: settings::Changed) {
        let body = (changed.namespace, changed.key, &changed.variant);
        let interface = "org.freedesktop.impl.portal.Settings";
        let signal =
            self.bus
                .emit_signal(None::<&str>, DESKTOP, interface, "SettingChanged", &body);
        if let Err(err) = signal.await {
            eprintln!("SettingChanged is not told: {err}");
        }
        let event = setting(changed.namespace, changed.key, &changed.value);
        self.listeners.tell(&event);
    }

    fn holds(&self) -> bool {
        self.inhibit.holds() || self.shortcuts.holds()
    }

    /// Makes the connection to oriel again, unless oriel is gone; and
    /// tries later when that fails.
    async fn reconnect(&mut self) {
        if self.oriel.is_connected() || !self.holds() || !self.oriel.path().exists() {
            return;
        }
        if let Err(err) = self.oriel.connect().await {
            eprintln!("oriel is not reached again: {err}");
            self.again = Some(Instant::now() + AGAIN);
        }
    }

    /// Has every part ask again for what it holds over a connection made
    /// since it last did, and has a lost one made again at once.
    async fn restore(&mut self) {
        while self.oriel.made() != self.restored {
            self.restored = self.oriel.made();
            self.inhibit.restore(&mut self.oriel).await;
            self.shortcuts.restore(&mut self.oriel).await;
        }
        if !self.oriel.is_connected() && self.again.is_none() && self.holds() {
            self.again = Some(Instant::now());
        }
    }
}

/// A setting as it is told on the socket.
fn setting(namespace: &str, key: &str, value: &Value) -> Value {
    json!({"event": "setting", "namespace": namespace, "key": key, "value": value})
}
