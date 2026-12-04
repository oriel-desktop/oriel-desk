//! What the bus sees of showing screens: each call passed on to the
//! daemon, and its answer awaited, which for `Start` takes as long as
//! the user does. A session is an object of its own on the bus, made
//! here as the portal asks for it; the daemon takes it away again. A
//! session of `RemoteDesktop` ([`super::remote::bus`]) is one of these
//! too.

use std::collections::HashMap;

use tokio::sync::{mpsc, oneshot};
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{ObjectServer, interface};

use super::{CURSOR_MODES, Call, FAILED, Keep, SOURCE_TYPES, Shown, Started};
use crate::daemon::{Input, gone};

type Results = HashMap<String, OwnedValue>;

/// `org.freedesktop.impl.portal.ScreenCast`.
pub struct ScreenCast(pub mpsc::Sender<Input>);

impl ScreenCast {
    async fn send<T>(&self, call: impl FnOnce(oneshot::Sender<T>) -> Call) -> zbus::fdo::Result<T> {
        let (done, answer) = oneshot::channel();
        let _ = self.0.send(Input::ScreenCast(call(done))).await;
        answer.await.map_err(gone)
    }
}

#[interface(name = "org.freedesktop.impl.portal.ScreenCast")]
impl ScreenCast {
    async fn create_session(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        _handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        app_id: String,
        _options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<(u32, Results)> {
        server.at(&session_handle, Session(self.0.clone())).await?;
        let session = session_handle.clone();
        let response = self
            .send(|done| Call::Create {
                session,
                app: app_id,
                remote: false,
                done,
            })
            .await?;
        Ok((response, Results::new()))
    }

    async fn select_sources(
        &self,
        _handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        _app_id: String,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<(u32, Results)> {
        let number = |key: &str| {
            options
                .get(key)
                .and_then(|value| value.downcast_ref::<u32>().ok())
        };
        let multiple = options.get("multiple");
        let multiple = multiple.and_then(|value| value.downcast_ref::<bool>().ok());
        let response = self
            .send(|done| Call::Select {
                session: session_handle,
                types: number("types").unwrap_or(super::MONITOR),
                multiple: multiple.unwrap_or(false),
                cursor: number("cursor_mode").unwrap_or(super::HIDDEN),
                keep: keep(&options),
                done,
            })
            .await?;
        Ok((response, Results::new()))
    }

    async fn start(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        _app_id: String,
        _parent_window: String,
        _options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<(u32, Results)> {
        // For the program to give up waiting.
        server.at(&handle, Request(self.0.clone())).await?;
        let request = handle.clone();
        let answer = self
            .send(|done| Call::Start {
                request,
                session: session_handle,
                done,
            })
            .await;
        // Its question is over, one way or another.
        let _ = server.remove::<Request, _>(&handle).await;
        let started = match answer? {
            Ok(started) => started,
            Err(response) => return Ok((response, Results::new())),
        };
        let mut results = kept(&started);
        match streams(started.streams) {
            Ok(streams) => {
                results.insert("streams".to_owned(), streams);
                Ok((0, results))
            }
            Err(err) => {
                eprintln!("the screens shown cannot be told of: {err}");
                Ok((FAILED, Results::new()))
            }
        }
    }

    #[zbus(property)]
    fn available_source_types(&self) -> u32 {
        SOURCE_TYPES
    }

    #[zbus(property)]
    fn available_cursor_modes(&self) -> u32 {
        CURSOR_MODES
    }

    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        5
    }
}

/// What is shown, as the portal hands it to the program: each its
/// PipeWire node, what it is, where it is on the desktop (a screen) and
/// how big.
pub(crate) fn streams(shown: Vec<Shown>) -> zbus::zvariant::Result<OwnedValue> {
    let streams: Vec<(u32, HashMap<&str, Value>)> = shown
        .into_iter()
        .map(|shown| {
            let mut about = HashMap::from([
                ("size", Value::from(shown.size)),
                ("source_type", Value::from(shown.kind)),
            ]);
            // Only a screen has a place on the desktop to say.
            if let Some(position) = shown.position {
                about.insert("position", Value::from(position));
            }
            (shown.node, about)
        })
        .collect();
    OwnedValue::try_from(Value::from(streams))
}

/// Who made what a grant is said as to the portal, and how it is said:
/// its name alone.
const VENDOR: &str = "oriel";
const VERSION: u32 = 1;

/// What a program says of keeping what is chosen: for how long, and the
/// grant it brought back, if it is one said here.
pub(crate) fn keep(options: &HashMap<String, OwnedValue>) -> Keep {
    let persist = options.get("persist_mode");
    let persist = persist.and_then(|value| value.downcast_ref::<u32>().ok());
    let restore = options.get("restore_data").and_then(|data| match &**data {
        Value::Structure(data) => match data.fields() {
            [Value::Str(vendor), Value::U32(VERSION), Value::Value(id)] if vendor.as_str() == VENDOR => {
                match &**id {
                    Value::Str(id) => Some(id.to_string()),
                    _ => None,
                }
            }
            _ => None,
        },
        _ => None,
    });
    Keep {
        persist: persist.unwrap_or(0),
        restore,
    }
}

/// What the portal is told of keeping what was chosen: for how long, and
/// the grant's name to hand back the next time; or that it is not.
pub(crate) fn kept(started: &Started) -> Results {
    let Some((mode, id)) = &started.kept else {
        return Results::from([("persist_mode".to_owned(), OwnedValue::from(0u32))]);
    };
    let data = Value::from((VENDOR, VERSION, Value::from(id.as_str())));
    match OwnedValue::try_from(data) {
        Ok(data) => Results::from([
            ("persist_mode".to_owned(), OwnedValue::from(*mode)),
            ("restore_data".to_owned(), data),
        ]),
        Err(err) => {
            eprintln!("the grant cannot be told of: {err}");
            Results::from([("persist_mode".to_owned(), OwnedValue::from(0u32))])
        }
    }
}

/// A session, as the portal closes it.
pub struct Session(pub(crate) mpsc::Sender<Input>);

#[interface(name = "org.freedesktop.impl.portal.Session")]
impl Session {
    async fn close(&self, #[zbus(header)] header: Header<'_>) -> zbus::fdo::Result<()> {
        let Some(path) = header.path() else {
            return Ok(());
        };
        let (done, answer) = oneshot::channel();
        let call = Call::Close {
            session: OwnedObjectPath::from(path.to_owned()),
            done,
        };
        let _ = self.0.send(Input::ScreenCast(call)).await;
        answer.await.map_err(gone)
    }

    /// Told when the session ends by itself.
    #[zbus(signal)]
    pub async fn closed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        1
    }
}

/// A `Start`, as the portal closes it.
pub(crate) struct Request(pub(crate) mpsc::Sender<Input>);

#[interface(name = "org.freedesktop.impl.portal.Request")]
impl Request {
    async fn close(&self, #[zbus(header)] header: Header<'_>) -> zbus::fdo::Result<()> {
        let Some(path) = header.path() else {
            return Ok(());
        };
        let (done, answer) = oneshot::channel();
        let call = Call::Cancel {
            request: OwnedObjectPath::from(path.to_owned()),
            done,
        };
        let _ = self.0.send(Input::ScreenCast(call)).await;
        answer.await.map_err(gone)
    }
}
