//! A screen or a window, as the compositor draws it into buffers of ours
//! through `ext-image-copy-capture-v1`, one frame at a time. A window is
//! found by the name `ext-foreign-toplevel-list` gives it, which oriel's
//! own socket says too; when it changes size, the compositor says what
//! buffers it takes now, as it does for a screen, and when it closes,
//! the session stops.
//!
//! The compositor says what a buffer has to be (its size, the GPU to
//! make it on and how it may be laid out there, or whether shared memory
//! will do), and says it again whenever that changes. Each frame is
//! drawn into a buffer PipeWire lent us, which goes back to it once the
//! compositor is done: the picture is never copied here.
//!
//! The pointer is drawn on the picture, left out, or followed apart from
//! it ([`crate::pointer`]).

use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use protocols::ext_foreign_toplevel_list_v1::client::{
    Event as Listed, ExtForeignToplevelHandleV1, ExtForeignToplevelListV1,
    ext_foreign_toplevel_handle_v1 as handle, ext_foreign_toplevel_list_v1 as list,
};
use protocols::ext_image_capture_source_v1::client::{
    ExtForeignToplevelImageCaptureSourceManagerV1, ExtOutputImageCaptureSourceManagerV1,
};
use protocols::ext_image_copy_capture_v1::client::{
    Event as Captured, ExtImageCopyCaptureFrameV1, ExtImageCopyCaptureManagerV1,
    ExtImageCopyCaptureSessionV1, ext_image_copy_capture_frame_v1 as frame,
    ext_image_copy_capture_session_v1 as session,
};
use protocols::ext_image_copy_capture_v1::{
    ext_image_copy_capture_frame_v1::FailureReason, ext_image_copy_capture_manager_v1::Options,
};
use protocols::linux_dmabuf::client::ZwpLinuxDmabufV1;
use protocols::linux_dmabuf::zwp_linux_buffer_params_v1::Flags;
use protocols::wayland::client::{WlBuffer, WlOutput, WlSeat, WlShm, wl_output, wl_seat};
use protocols::wayland::{wl_seat::Capability, wl_shm::Format};
use wire::{Connection, ConnectionError, Globals, ProxyType, RawEvent};

/// `XR24`, the one format pictures are had in: what PipeWire calls
/// `BGRx`, which every program that shares a screen takes.
pub const XRGB: u32 = u32::from_le_bytes(*b"XR24");

use crate::pointer::Pointer;

/// What is shown: a screen by its name, or a window by its identifier.
#[derive(Clone, Debug)]
pub enum Source {
    Output(String),
    Window(String),
}

impl std::fmt::Display for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Source::Output(name) => write!(f, "{name}"),
            Source::Window(identifier) => write!(f, "window {identifier}"),
        }
    }
}

/// What is done with the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cursor {
    /// Left out.
    Hidden,
    /// Drawn on the picture.
    Drawn,
    /// Followed apart from the picture, for the program to draw.
    Apart,
}

fn say(what: &str, error: impl std::fmt::Display) -> String {
    format!("{what}: {error}")
}

/// What a buffer has to be, as the compositor last said.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Constraints {
    pub width: u32,
    pub height: u32,
    /// The render node of the GPU to make buffers on, if it can draw
    /// into them.
    pub device: Option<PathBuf>,
    /// How buffers of `XR24` may be laid out on it.
    pub modifiers: Vec<u64>,
    /// Whether shared memory will do.
    pub shm: bool,
}

/// A frame the compositor is done with, for the buffer it was drawn into
/// to go back to PipeWire.
pub struct Drawn {
    /// Which buffer, by what PipeWire knows it by.
    pub buffer: usize,
    /// Whether the picture is in it.
    pub ready: bool,
    /// When it was shown, in nanoseconds of `CLOCK_MONOTONIC`.
    pub at: Option<u64>,
    /// What changed since the frame before, as x, y, width and height
    /// in the buffer's pixels.
    pub damage: Vec<[i32; 4]>,
}

/// A frame being drawn.
struct Frame {
    proxy: ExtImageCopyCaptureFrameV1,
    buffer: usize,
    at: Option<u64>,
    damage: Vec<[i32; 4]>,
}

/// Everything the compositor tells of the screen.
pub struct Screen {
    session: ExtImageCopyCaptureSessionV1,
    dmabuf: ZwpLinuxDmabufV1,
    shm: WlShm,
    /// What holds now.
    pub constraints: Constraints,
    /// What is being told, until `done`.
    telling: Constraints,
    /// `done` came with something new since this was last looked at.
    pub changed: bool,
    frame: Option<Frame>,
    /// Frames finished since this was last looked at.
    pub drawn: Vec<Drawn>,
    /// Why it is over, once it is.
    pub ended: Option<String>,
    /// The pointer, when it is followed apart from the picture.
    pub pointer: Option<Pointer>,
    /// Whether the seat has a pointer to follow.
    has_pointer: bool,
}

/// The connection to the compositor, and what it tells.
pub struct Wayland {
    connection: Connection,
    socket: UnixStream,
    pub screen: Screen,
}

impl Wayland {
    /// Starts copying a screen or a window, doing with the pointer what
    /// `cursor` says, and waits to be told what buffers it takes.
    pub fn new(what: &Source, cursor: Cursor) -> Result<Self, String> {
        let compositor = |error| say("the compositor", error);
        let socket = wire::connect().map_err(compositor)?;
        let connection = Connection::new();
        let globals = Globals::fetch(&connection, &socket).map_err(compositor)?;
        let lacks = |what: &str| format!("the compositor has no {what}");
        let copier: ExtImageCopyCaptureManagerV1 = globals
            .bind(1..=1)
            .ok_or_else(|| lacks("ext_image_copy_capture_manager_v1"))?;
        // From version 3 buffers can be said to have a modifier.
        let dmabuf: ZwpLinuxDmabufV1 = globals
            .bind(3..=4)
            .ok_or_else(|| lacks("zwp_linux_dmabuf_v1"))?;
        let shm: WlShm = globals.bind(1..=1).ok_or_else(|| lacks("wl_shm"))?;

        let source = match what {
            Source::Output(name) => {
                let sources: ExtOutputImageCaptureSourceManagerV1 = globals
                    .bind(1..=1)
                    .ok_or_else(|| lacks("ext_output_image_capture_source_manager_v1"))?;
                let output = find(&connection, &socket, &globals, name)?;
                sources.create_source(&output)
            }
            Source::Window(identifier) => {
                let sources: ExtForeignToplevelImageCaptureSourceManagerV1 = globals
                    .bind(1..=1)
                    .ok_or_else(|| lacks("ext_foreign_toplevel_image_capture_source_manager_v1"))?;
                let window = find_window(&connection, &socket, &globals, identifier)?;
                sources.create_source(&window)
            }
        };
        // Only to follow the pointer by.
        let seat: Option<WlSeat> = match cursor {
            Cursor::Apart => globals.bind(1..=7),
            _ => None,
        };
        let options = match cursor {
            Cursor::Drawn => Options::PAINT_CURSORS,
            _ => Options::default(),
        };
        let session = copier.create_session(&source, options);
        let mut screen = Screen {
            session,
            dmabuf,
            shm,
            constraints: Constraints::default(),
            telling: Constraints::default(),
            changed: false,
            frame: None,
            drawn: Vec::new(),
            ended: None,
            pointer: None,
            has_pointer: false,
        };
        while !screen.changed && screen.ended.is_none() {
            let heard = |raw: RawEvent| Ok(screen.heard(&raw)?);
            connection.roundtrip(&socket, heard).map_err(compositor)?;
        }
        if let Some(ended) = screen.ended.take() {
            return Err(ended);
        }
        // What the seat has is known by now, as it was bound before the
        // session was told of.
        if let Some(seat) = seat {
            match screen.has_pointer {
                true => {
                    let pointer = seat.get_pointer();
                    screen.pointer = Some(Pointer::new(&copier, &source, &pointer));
                }
                false => eprintln!("there is no pointer to follow"),
            }
        }
        // What the sessions were made of is not needed once they are.
        source.destroy();
        let mut wayland = Self {
            connection,
            socket,
            screen,
        };
        // What came after the last answer is gone through now, as the
        // socket may have nothing more to say until it is.
        wayland.pending()?;
        wayland.flush()?;
        Ok(wayland)
    }

    /// The socket, to wait on for what the compositor says.
    pub fn socket(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }

    /// Reads what the compositor said, if anything, and goes through it.
    pub fn dispatch(&mut self) -> Result<(), String> {
        let read = self.connection.read(&self.socket);
        read.map_err(|error| say("the compositor", error))?;
        self.pending()?;
        self.flush()
    }

    /// Goes through what has been read.
    fn pending(&mut self) -> Result<(), String> {
        let compositor = |error| say("the compositor", error);
        while let Some(raw) = self.connection.next_event().map_err(compositor)? {
            self.screen.heard(&raw).map_err(compositor)?;
        }
        Ok(())
    }

    /// Sends what was asked.
    pub fn flush(&self) -> Result<(), String> {
        let sent = self.connection.send_all(&self.socket);
        sent.map_err(|error| say("the compositor", error))
    }

    /// A buffer on the GPU, plane by plane: each its file, offset and
    /// stride.
    pub fn dmabuf_buffer(
        &self,
        planes: &[(BorrowedFd, u32, u32)],
        modifier: u64,
        (width, height): (u32, u32),
    ) -> WlBuffer {
        let made = self.screen.dmabuf.create_params();
        for (plane, (fd, offset, stride)) in planes.iter().enumerate() {
            let (high, low) = ((modifier >> 32) as u32, modifier as u32);
            made.add(*fd, plane as u32, *offset, *stride, high, low);
        }
        let (w, h) = (width as i32, height as i32);
        let buffer = made.create_immed(w, h, XRGB, Flags::default());
        made.destroy();
        buffer
    }

    /// A buffer in shared memory, all of the file.
    pub fn shm_buffer(&self, fd: BorrowedFd, (width, height): (u32, u32), stride: u32) -> WlBuffer {
        let size = (stride * height) as i32;
        let pool = self.screen.shm.create_pool(fd, size);
        let (w, h) = (width as i32, height as i32);
        let buffer = pool.create_buffer(0, w, h, stride as i32, Format::Xrgb8888);
        // The buffer keeps what it needs of the pool.
        pool.destroy();
        buffer
    }

    pub fn drawing(&self) -> bool {
        self.screen.frame.is_some()
    }

    /// Has the next frame drawn into `buffer`, known to PipeWire as `key`.
    pub fn draw(&mut self, buffer: &WlBuffer, key: usize) {
        let proxy = self.screen.session.create_frame();
        proxy.attach_buffer(buffer);
        let Constraints { width, height, .. } = self.screen.constraints;
        // What was in the buffer before is not known here: all of it is
        // to be drawn anew.
        proxy.damage_buffer(0, 0, width as i32, height as i32);
        proxy.capture();
        self.screen.frame = Some(Frame {
            proxy,
            buffer: key,
            at: None,
            damage: Vec::new(),
        });
    }

    /// Gives up the frame being drawn into a buffer PipeWire takes back.
    pub fn forget(&mut self, key: usize) {
        if self
            .screen
            .frame
            .as_ref()
            .is_some_and(|frame| frame.buffer == key)
        {
            let frame = self.screen.frame.take().unwrap();
            frame.proxy.destroy();
        }
    }
}

/// The render node of the device with the number the compositor gives.
/// That may be the number of its render node, or of its primary node
/// (`card1` rather than `renderD128`): buffers are made on the render
/// node of the same device, which is found beside it in sysfs.
fn render_node(device: &[u8]) -> Option<PathBuf> {
    let wanted = u64::from_ne_bytes(device.try_into().ok()?);
    let (major, minor) = (rustix::fs::major(wanted), rustix::fs::minor(wanted));
    let drm = PathBuf::from(format!("/sys/dev/char/{major}:{minor}/device/drm"));
    let nodes = std::fs::read_dir(drm).ok()?;
    let node = nodes
        .filter_map(Result::ok)
        .map(|node| node.file_name().to_string_lossy().into_owned())
        .find(|name| name.starts_with("renderD"))?;
    Some(Path::new("/dev/dri").join(node))
}

impl Screen {
    /// Goes through one thing the compositor said: of the screen's
    /// session and frame, of the pointer's, or of the seat. The rest
    /// (the formats `wl_shm` and linux-dmabuf tell, buffers given back)
    /// is not needed.
    fn heard(&mut self, raw: &RawEvent) -> Result<(), ConnectionError> {
        if raw.proxy().interface().name == "wl_seat" {
            if let wl_seat::Event::Capabilities { capabilities } = wl_seat::decode(raw)? {
                self.has_pointer = capabilities.contains(Capability::POINTER);
            }
            return Ok(());
        }
        match Captured::decode(raw)? {
            Some(Captured::ExtImageCopyCaptureSessionV1(session, event)) => {
                if session == self.session {
                    self.told(event);
                } else if let Some(pointer) = &mut self.pointer {
                    pointer.told(event, &self.shm);
                }
            }
            Some(Captured::ExtImageCopyCaptureFrameV1(frame, event)) => {
                let ours = self.frame.as_ref().is_some_and(|ours| ours.proxy == frame);
                if ours {
                    self.drawn(event);
                } else if let Some(pointer) = &mut self.pointer {
                    pointer.drawn(event);
                }
            }
            Some(Captured::ExtImageCopyCaptureCursorSessionV1(_, event)) => {
                if let Some(pointer) = &mut self.pointer {
                    pointer.moved(event);
                }
            }
            None => {}
        }
        Ok(())
    }

    /// What the screen's session says: what buffers it takes.
    fn told(&mut self, event: session::Event) {
        let telling = &mut self.telling;
        match event {
            session::Event::BufferSize { width, height } => {
                (telling.width, telling.height) = (width, height);
            }
            session::Event::ShmFormat {
                format: Format::Xrgb8888,
            } => telling.shm = true,
            session::Event::DmabufDevice { device } => telling.device = render_node(&device),
            session::Event::DmabufFormat { format, modifiers } if format == XRGB => {
                let each = modifiers.chunks_exact(8);
                telling.modifiers = each
                    .map(|bytes| u64::from_ne_bytes(bytes.try_into().unwrap()))
                    .collect();
            }
            session::Event::Done => {
                let told = std::mem::take(&mut self.telling);
                if told != self.constraints {
                    self.constraints = told;
                    self.changed = true;
                }
            }
            session::Event::Stopped => self.ended = Some("it is gone".to_owned()),
            _ => {}
        }
    }

    /// What the frame being drawn says, until it is done.
    fn drawn(&mut self, event: frame::Event) {
        let Some(frame) = &mut self.frame else {
            return;
        };
        let ready = match event {
            frame::Event::PresentationTime {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
            } => {
                let seconds = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
                frame.at = Some(seconds * 1_000_000_000 + u64::from(tv_nsec));
                return;
            }
            frame::Event::Damage {
                x,
                y,
                width,
                height,
            } => {
                frame.damage.push([x, y, width, height]);
                return;
            }
            frame::Event::Ready => true,
            frame::Event::Failed { reason } => {
                // Buffers that no longer fit are followed by new
                // constraints; a screen that is gone, by `stopped`.
                if reason == FailureReason::Unknown {
                    self.ended = Some("the compositor could not draw the screen".to_owned());
                }
                false
            }
            _ => return,
        };
        let frame = self.frame.take().unwrap();
        frame.proxy.destroy();
        self.drawn.push(Drawn {
            buffer: frame.buffer,
            ready,
            at: frame.at,
            damage: frame.damage,
        });
    }
}

/// The window called `identifier`, from a list of the windows bound for
/// that alone; the list and the other windows are let go.
fn find_window(
    connection: &Connection,
    socket: &UnixStream,
    globals: &Globals,
    identifier: &str,
) -> Result<ExtForeignToplevelHandleV1, String> {
    let list: ExtForeignToplevelListV1 = globals
        .bind(1..=1)
        .ok_or("the compositor has no ext_foreign_toplevel_list_v1")?;
    let mut windows: Vec<(ExtForeignToplevelHandleV1, Option<String>)> = Vec::new();
    // Nothing but the formats of shared memory and linux-dmabuf speaks
    // meanwhile, which are not needed.
    let heard = |raw: RawEvent| {
        match Listed::decode(&raw)? {
            Some(Listed::ExtForeignToplevelListV1(_, list::Event::Toplevel { toplevel })) => {
                windows.push((toplevel, None));
            }
            Some(Listed::ExtForeignToplevelHandleV1(
                this,
                handle::Event::Identifier { identifier },
            )) => {
                if let Some((_, named)) = windows.iter_mut().find(|(window, _)| *window == this) {
                    *named = Some(identifier);
                }
            }
            _ => {}
        }
        Ok(())
    };
    connection
        .roundtrip(socket, heard)
        .map_err(|error| say("asking for the windows", error))?;
    list.stop();
    list.destroy();
    let mut found = None;
    for (window, named) in windows {
        match named.as_deref() == Some(identifier) && found.is_none() {
            true => found = Some(window),
            false => window.destroy(),
        }
    }
    found.ok_or_else(|| format!("no window is called {identifier}"))
}

/// The screen called `name`; the others are let go.
fn find(
    connection: &Connection,
    socket: &UnixStream,
    globals: &Globals,
    name: &str,
) -> Result<WlOutput, String> {
    let outputs = globals.bind_all::<WlOutput>(4..=4);
    let mut names: Vec<Option<String>> = vec![None; outputs.len()];
    let heard = |raw: RawEvent| {
        let output = outputs
            .iter()
            .position(|(_, output)| output.proxy() == raw.proxy());
        if let Some(index) = output
            && let wl_output::Event::Name { name } = wl_output::decode(&raw)?
        {
            names[index] = Some(name);
        }
        Ok(())
    };
    connection
        .roundtrip(socket, heard)
        .map_err(|error| say("asking for the screens", error))?;
    let mut found = None;
    for ((_, output), named) in outputs.into_iter().zip(names) {
        match named.as_deref() == Some(name) && found.is_none() {
            true => found = Some(output),
            false => output.release(),
        }
    }
    found.ok_or_else(|| format!("no screen is called {name}"))
}
