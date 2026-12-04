//! libei's way of sending what a program does (`ConnectToEIS`): instead
//! of a call on the bus for each key, the program is handed one end of a
//! socket and speaks the EI protocol over it, as Deskflow and Input Leap
//! do. The daemon is the server end ("EIS"), here, on its own loop: what
//! comes over a socket is read as it comes ([`Eis::heard`]), and turned
//! into the same [`Input`]s the bus's calls are.
//!
//! A program is offered one seat, with what the user let it have, and
//! given devices for what it binds of that: a keyboard, a pointer that
//! moves by so much, one that is put at places on the desktop (whose
//! regions are the screens, in the desktop's coordinates, as they were
//! when it connected), and a touch screen. It only sends; one that would
//! receive (capture input) is turned away.

use std::collections::BTreeMap;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;

use futures_util::future::select_all;
use reis::PendingRequestResult;
use reis::eis::{self, button::ButtonState, device::DeviceType, keyboard::KeyState};
use reis::enumflags2::BitFlags;
use reis::handshake::EisHandshaker;
use reis::request::{Connection, Device, DeviceCapability, EisRequest, EisRequestConverter, Seat};
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use zbus::zvariant::OwnedObjectPath;

use super::{Input, KEYBOARD, POINTER, TOUCHSCREEN};

/// One program's socket.
struct Link {
    session: OwnedObjectPath,
    socket: AsyncFd<eis::Context>,
    /// The kinds of device it may have, as `remote::DEVICE_TYPES` says.
    devices: u32,
    /// The screens, `[x, y, width, height]` on the desktop.
    screens: Vec<[i32; 4]>,
    state: State,
}

enum State {
    /// Agreeing on what the protocol is.
    Greeting(EisHandshaker),
    Connected {
        converter: EisRequestConverter,
        seat: Option<Seat>,
        given: Vec<Device>,
    },
}

/// That a socket had something to read, and how reading it went.
pub struct Heard {
    link: u64,
    read: io::Result<usize>,
}

/// What came over a socket: the session it is of, what the program did,
/// and whether the socket is done with.
pub struct Done {
    pub session: OwnedObjectPath,
    pub inputs: Vec<Input>,
    pub over: bool,
}

#[derive(Default)]
pub struct Eis {
    links: BTreeMap<u64, Link>,
    last: u64,
}

impl Eis {
    /// Opens a socket for a session whose program may have `devices`, on
    /// the desktop of `screens`: the end to hand it.
    pub fn connect(
        &mut self,
        session: &OwnedObjectPath,
        devices: u32,
        screens: Vec<[i32; 4]>,
    ) -> io::Result<OwnedFd> {
        let (ours, theirs) = UnixStream::pair()?;
        let context = eis::Context::new(ours)?;
        let greeting = EisHandshaker::new(&context, 1);
        // SAFETY: the socket is the context's own, which this one of its
        // handles keeps open for as long as it is registered.
        let socket = unsafe { AsyncFd::register_with_interest(context, Interest::READABLE)? };
        self.last += 1;
        let link = Link {
            session: session.clone(),
            socket,
            devices,
            screens,
            state: State::Greeting(greeting),
        };
        self.links.insert(self.last, link);
        Ok(theirs.into())
    }

    /// Whether a session has a socket.
    pub fn has(&self, session: &OwnedObjectPath) -> bool {
        self.links.values().any(|link| link.session == *session)
    }

    /// Closes the sockets of a session, telling their programs.
    pub fn close(&mut self, session: &OwnedObjectPath) {
        self.links.retain(|_, link| {
            if link.session != *session {
                return true;
            }
            if let State::Connected { converter, .. } = &link.state {
                let connection = converter.handle();
                connection.disconnected(eis::connection::DisconnectReason::Disconnected, None);
                let _ = connection.flush();
            }
            false
        });
    }

    /// The next socket with something to read, once it is read; never,
    /// while there are none. It may be given up at any point without
    /// losing anything: what is read stays until [`Eis::read`] takes it.
    pub async fn heard(&self) -> Heard {
        if self.links.is_empty() {
            return std::future::pending().await;
        }
        let waiting = self.links.iter().map(|(&link, socket)| {
            Box::pin(async move {
                let read = match socket.socket.readable().await {
                    Ok(mut ready) => {
                        // Read until there is no more, so it is not ready
                        // again until more comes.
                        let read = ready.get_inner().read();
                        ready.clear_ready();
                        read
                    }
                    Err(err) => Err(err),
                };
                Heard { link, read }
            })
        });
        select_all(waiting).await.0
    }

    /// Goes on with what a socket had: answers the protocol, and says
    /// what the program did.
    pub fn read(&mut self, heard: Heard) -> Option<Done> {
        let link = self.links.get_mut(&heard.link)?;
        let mut done = Done {
            session: link.session.clone(),
            inputs: Vec::new(),
            over: false,
        };
        done.over = match heard.read {
            Ok(_) => link.take(&mut done.inputs).is_err(),
            Err(err) => {
                if err.kind() != io::ErrorKind::UnexpectedEof {
                    eprintln!("an EI socket is not read: {err}");
                }
                true
            }
        };
        if done.over {
            self.links.remove(&heard.link);
        }
        Some(done)
    }
}

/// Why a socket is done with.
struct Over;

impl Link {
    /// Takes in what was read, putting what the program did in `inputs`.
    fn take(&mut self, inputs: &mut Vec<Input>) -> Result<(), Over> {
        let context = self.socket.get_ref().clone();
        while let Some(request) = context.pending_request() {
            let request = match request {
                PendingRequestResult::Request(request) => request,
                PendingRequestResult::ParseError(err) => {
                    eprintln!("an EI program said what is not understood: {err}");
                    return Err(Over);
                }
                PendingRequestResult::InvalidObject(id) => {
                    if let State::Connected { converter, .. } = &self.state {
                        let connection = converter.handle();
                        connection
                            .connection()
                            .invalid_object(connection.last_serial(), id);
                    }
                    continue;
                }
            };
            match &mut self.state {
                State::Greeting(greeting) => match greeting.handle_request(request) {
                    Ok(None) => {}
                    Ok(Some(agreed)) => {
                        let converter = EisRequestConverter::new(&context, agreed, 1);
                        let connection = converter.handle().clone();
                        let sends =
                            connection.context_type() == eis::handshake::ContextType::Sender;
                        if !sends
                            || !connection.has_interface("ei_seat")
                            || !connection.has_interface("ei_device")
                        {
                            let why = "only programs that send input, with seats and devices";
                            refuse(
                                &connection,
                                eis::connection::DisconnectReason::Protocol,
                                why,
                            );
                            return Err(Over);
                        }
                        let seat = connection.add_seat(Some("default"), offered(self.devices));
                        self.state = State::Connected {
                            converter,
                            seat: Some(seat),
                            given: Vec::new(),
                        };
                    }
                    Err(err) => {
                        eprintln!("an EI program did not agree on the protocol: {err}");
                        return Err(Over);
                    }
                },
                State::Connected {
                    converter,
                    seat,
                    given,
                } => {
                    let connection = converter.handle().clone();
                    if let Err(err) = converter.handle_request(request) {
                        let reason = match err {
                            reis::Error::Request(
                                reis::request::RequestError::InvalidCapabilities,
                            ) => eis::connection::DisconnectReason::Value,
                            _ => eis::connection::DisconnectReason::Protocol,
                        };
                        refuse(&connection, reason, &err.to_string());
                        return Err(Over);
                    }
                    while let Some(request) = converter.next_request() {
                        match request {
                            EisRequest::Disconnect => return Err(Over),
                            EisRequest::Bind(bind) if Some(&bind.seat) == seat.as_ref() => {
                                for device in given.drain(..) {
                                    device.remove();
                                }
                                *given = give(&bind.seat, bind.capabilities, &self.screens);
                            }
                            EisRequest::DeviceClosed(closed) => {
                                given.retain(|device| *device != closed.device);
                                closed.device.remove();
                            }
                            request => inputs.extend(input(request)),
                        }
                    }
                }
            }
        }
        let _ = context.flush();
        Ok(())
    }
}

/// Tells a program why it is turned away.
fn refuse(connection: &Connection, reason: eis::connection::DisconnectReason, why: &str) {
    connection.disconnected(reason, Some(why));
    let _ = connection.flush();
}

/// What the seat offers, of the kinds of device the user allowed.
fn offered(devices: u32) -> BitFlags<DeviceCapability> {
    let mut offered = BitFlags::empty();
    if devices & KEYBOARD != 0 {
        offered |= DeviceCapability::Keyboard;
    }
    if devices & POINTER != 0 {
        offered |= DeviceCapability::Pointer
            | DeviceCapability::PointerAbsolute
            | DeviceCapability::Button
            | DeviceCapability::Scroll;
    }
    if devices & TOUCHSCREEN != 0 {
        offered |= DeviceCapability::Touch;
    }
    offered
}

/// The devices for what a program binds: those the seat does not offer
/// are left out by the seat itself.
fn give(seat: &Seat, wanted: BitFlags<DeviceCapability>, screens: &[[i32; 4]]) -> Vec<Device> {
    let buttons = wanted & (DeviceCapability::Button | DeviceCapability::Scroll);
    let regions = |device: &Device| {
        for &[x, y, width, height] in screens {
            let [x, y, width, height] = [x, y, width, height].map(|n| n.max(0) as u32);
            device.device().region(x, y, width, height, 1.0);
        }
    };
    let mut given = Vec::new();
    let mut add = |name, capabilities: BitFlags<DeviceCapability>, placed: bool| {
        let device = seat.add_device(Some(name), DeviceType::Virtual, capabilities, |device| {
            if placed {
                regions(device);
            }
        });
        device.resumed();
        given.push(device);
    };
    if wanted.contains(DeviceCapability::Keyboard) {
        add("keyboard", DeviceCapability::Keyboard.into(), false);
    }
    if wanted.contains(DeviceCapability::Pointer) || !buttons.is_empty() {
        let moves = wanted & DeviceCapability::Pointer;
        add("pointer", moves | buttons, false);
    }
    if wanted.contains(DeviceCapability::PointerAbsolute) {
        add(
            "pointer-absolute",
            buttons | DeviceCapability::PointerAbsolute,
            true,
        );
    }
    if wanted.contains(DeviceCapability::Touch) {
        add("touchscreen", DeviceCapability::Touch.into(), true);
    }
    given
}

/// What a request of a device comes to, where places are on the desktop.
fn input(request: EisRequest) -> Option<Input> {
    Some(match request {
        EisRequest::PointerMotion(moved) => Input::Motion {
            dx: moved.dx.into(),
            dy: moved.dy.into(),
        },
        EisRequest::PointerMotionAbsolute(put) => Input::MotionAbsolute {
            stream: None,
            x: put.dx_absolute.into(),
            y: put.dy_absolute.into(),
        },
        EisRequest::Button(button) => Input::Button {
            button: button.button,
            pressed: button.state == ButtonState::Press,
        },
        EisRequest::ScrollDelta(scroll) => Input::Axis {
            dx: scroll.dx.into(),
            dy: scroll.dy.into(),
            finish: false,
        },
        EisRequest::ScrollStop(_) | EisRequest::ScrollCancel(_) => Input::Axis {
            dx: 0.0,
            dy: 0.0,
            finish: true,
        },
        EisRequest::ScrollDiscrete(wheel) => Input::Wheel {
            h: wheel.discrete_dx,
            v: wheel.discrete_dy,
        },
        EisRequest::KeyboardKey(key) => Input::Keycode {
            code: key.key,
            pressed: key.state == KeyState::Press,
        },
        EisRequest::TextKeysym(key) => Input::Keysym {
            keysym: key.keysym,
            pressed: key.state == KeyState::Press,
        },
        EisRequest::TouchDown(touch) => Input::TouchDown {
            stream: None,
            slot: touch.touch_id,
            x: touch.x.into(),
            y: touch.y.into(),
        },
        EisRequest::TouchMotion(touch) => Input::TouchMotion {
            stream: None,
            slot: touch.touch_id,
            x: touch.x.into(),
            y: touch.y.into(),
        },
        EisRequest::TouchUp(touch) => Input::TouchUp {
            slot: touch.touch_id,
        },
        EisRequest::TouchCancel(touch) => Input::TouchUp {
            slot: touch.touch_id,
        },
        _ => return None,
    })
}
