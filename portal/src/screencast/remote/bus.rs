//! What the bus sees of remote control: each call passed on to the
//! daemon. A session is made as `ScreenCast` makes one, and is the same
//! object, which the portal shows screens of through `ScreenCast` too;
//! `Start` waits for the user. What the program does after that is only
//! passed on, without waiting for it to be done: it is done in the order
//! it came. Or the program asks for a socket of libei's instead
//! (`ConnectToEIS`), and sends it all over that.

use std::collections::HashMap;

use tokio::sync::{mpsc, oneshot};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
use zbus::{ObjectServer, interface};

use super::{DEVICE_TYPES, Input as Done};
use crate::daemon::{Input, gone};
use crate::screencast::bus::{Request, Session, keep, kept, streams};
use crate::screencast::{Call, FAILED};

type Results = HashMap<String, OwnedValue>;
type Options = HashMap<String, OwnedValue>;

/// `org.freedesktop.impl.portal.RemoteDesktop`.
pub struct RemoteDesktop(pub mpsc::Sender<Input>);

impl RemoteDesktop {
    async fn send<T>(&self, call: impl FnOnce(oneshot::Sender<T>) -> Call) -> zbus::fdo::Result<T> {
        let (done, answer) = oneshot::channel();
        let _ = self.0.send(Input::ScreenCast(call(done))).await;
        answer.await.map_err(gone)
    }

    async fn notify(&self, session: OwnedObjectPath, input: Done) {
        let call = Call::Notify { session, input };
        let _ = self.0.send(Input::ScreenCast(call)).await;
    }
}

/// Pressed or not, as the portal says it.
fn pressed(state: u32) -> bool {
    state != 0
}

#[interface(name = "org.freedesktop.impl.portal.RemoteDesktop")]
impl RemoteDesktop {
    async fn create_session(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        _handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        app_id: String,
        _options: Options,
    ) -> zbus::fdo::Result<(u32, Results)> {
        server.at(&session_handle, Session(self.0.clone())).await?;
        let session = session_handle.clone();
        let response = self
            .send(|done| Call::Create {
                session,
                app: app_id,
                remote: true,
                done,
            })
            .await?;
        Ok((response, Results::new()))
    }

    async fn select_devices(
        &self,
        _handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        _app_id: String,
        options: Options,
    ) -> zbus::fdo::Result<(u32, Results)> {
        let types = options.get("types");
        let types = types.and_then(|value| value.downcast_ref::<u32>().ok());
        let response = self
            .send(|done| Call::SelectDevices {
                session: session_handle,
                devices: types.unwrap_or(DEVICE_TYPES),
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
        _options: Options,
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
        let _ = server.remove::<Request, _>(&handle).await;
        let started = match answer? {
            Ok(started) => started,
            Err(response) => return Ok((response, Results::new())),
        };
        let mut results = kept(&started);
        results.insert("devices".to_owned(), started.devices.into());
        if !started.streams.is_empty() {
            match streams(started.streams) {
                Ok(streams) => {
                    results.insert("streams".to_owned(), streams);
                }
                Err(err) => {
                    eprintln!("the screens shown cannot be told of: {err}");
                    return Ok((FAILED, Results::new()));
                }
            }
        }
        Ok((0, results))
    }

    async fn notify_pointer_motion(
        &self,
        session_handle: OwnedObjectPath,
        _options: Options,
        dx: f64,
        dy: f64,
    ) {
        self.notify(session_handle, Done::Motion { dx, dy }).await;
    }

    async fn notify_pointer_motion_absolute(
        &self,
        session_handle: OwnedObjectPath,
        _options: Options,
        stream: u32,
        x: f64,
        y: f64,
    ) {
        let stream = Some(stream);
        let input = Done::MotionAbsolute { stream, x, y };
        self.notify(session_handle, input).await;
    }

    async fn notify_pointer_button(
        &self,
        session_handle: OwnedObjectPath,
        _options: Options,
        button: i32,
        state: u32,
    ) {
        let Ok(button) = u32::try_from(button) else {
            return;
        };
        let pressed = pressed(state);
        self.notify(session_handle, Done::Button { button, pressed })
            .await;
    }

    async fn notify_pointer_axis(
        &self,
        session_handle: OwnedObjectPath,
        options: Options,
        dx: f64,
        dy: f64,
    ) {
        let finish = options.get("finish");
        let finish = finish.and_then(|value| value.downcast_ref::<bool>().ok());
        let finish = finish.unwrap_or(false);
        self.notify(session_handle, Done::Axis { dx, dy, finish })
            .await;
    }

    async fn notify_pointer_axis_discrete(
        &self,
        session_handle: OwnedObjectPath,
        _options: Options,
        axis: u32,
        steps: i32,
    ) {
        let steps = steps.saturating_mul(120);
        let (h, v) = if axis == 1 { (steps, 0) } else { (0, steps) };
        self.notify(session_handle, Done::Wheel { h, v }).await;
    }

    async fn notify_keyboard_keycode(
        &self,
        session_handle: OwnedObjectPath,
        _options: Options,
        keycode: i32,
        state: u32,
    ) {
        let Ok(code) = u32::try_from(keycode) else {
            return;
        };
        let pressed = pressed(state);
        self.notify(session_handle, Done::Keycode { code, pressed })
            .await;
    }

    async fn notify_keyboard_keysym(
        &self,
        session_handle: OwnedObjectPath,
        _options: Options,
        keysym: i32,
        state: u32,
    ) {
        let Ok(keysym) = u32::try_from(keysym) else {
            return;
        };
        let pressed = pressed(state);
        self.notify(session_handle, Done::Keysym { keysym, pressed })
            .await;
    }

    async fn notify_touch_down(
        &self,
        session_handle: OwnedObjectPath,
        _options: Options,
        stream: u32,
        slot: u32,
        x: f64,
        y: f64,
    ) {
        let stream = Some(stream);
        let input = Done::TouchDown { stream, slot, x, y };
        self.notify(session_handle, input).await;
    }

    async fn notify_touch_motion(
        &self,
        session_handle: OwnedObjectPath,
        _options: Options,
        stream: u32,
        slot: u32,
        x: f64,
        y: f64,
    ) {
        let stream = Some(stream);
        let input = Done::TouchMotion { stream, slot, x, y };
        self.notify(session_handle, input).await;
    }

    async fn notify_touch_up(&self, session_handle: OwnedObjectPath, _options: Options, slot: u32) {
        self.notify(session_handle, Done::TouchUp { slot }).await;
    }

    #[zbus(name = "ConnectToEIS")]
    async fn connect_to_eis(
        &self,
        session_handle: OwnedObjectPath,
        _app_id: String,
        _options: Options,
    ) -> zbus::fdo::Result<zbus::zvariant::OwnedFd> {
        let (done, answer) = oneshot::channel();
        let call = Call::ConnectToEis {
            session: session_handle,
            done,
        };
        let _ = self.0.send(Input::ScreenCast(call)).await;
        match answer.await.map_err(gone)? {
            Ok(socket) => Ok(socket.into()),
            Err(why) => Err(zbus::fdo::Error::Failed(why)),
        }
    }

    #[zbus(property)]
    fn available_device_types(&self) -> u32 {
        DEVICE_TYPES
    }

    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        2
    }
}
