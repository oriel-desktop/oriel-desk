//! Having the compositor draw a screen into buffers on the GPU of ours,
//! frame after frame, through `ext-image-copy-capture-v1`.
//!
//! Only the GPU will do: the encoder reads those buffers where they are,
//! and nothing is ever read back into memory. A compositor that cannot
//! draw into them, or a GPU that cannot make them, ends the recording.
//!
//! Each copy costs the compositor time on its one thread, so one is asked
//! for no more often than the most pictures a second wanted. And nothing
//! comes while nothing changes: the file then shows the last picture
//! until the next.

use std::fmt::Display;
use std::fs::File;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use protocols::ext_image_capture_source_v1::client::ExtOutputImageCaptureSourceManagerV1;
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
use protocols::wayland::client::{WlBuffer, WlOutput, wl_output};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use wire::{Connection, ConnectionError, Globals, ProxyType, RawEvent};

use super::{GpuBuffer, Latest, Picture};

/// A screen, as the desktop calls it.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct Output {
    pub name: String,
    pub description: String,
    pub width: i32,
    pub height: i32,
}

/// What a session waits for at most before looking whether to stop.
const LOOK_EVERY: Duration = Duration::from_millis(100);

fn say(what: &str, error: impl Display) -> String {
    format!("{what}: {error}")
}

/// What buffers on the GPU are made with. They are laid out plainly,
/// row after row, which everything that may have to read them can do.
const LINEAR: u64 = 0;
/// `XR24`, the format of the picture.
pub const XRGB: u32 = u32::from_le_bytes(*b"XR24");
/// How many there are, so that one is free while the encoder holds on to
/// the last and another is waiting for it.
const GPU_BUFFERS: u64 = 4;

/// Numbers buffers, for as long as this runs: one that is made anew must
/// not pass for the one before it.
static NEXT_BUFFER: AtomicU64 = AtomicU64::new(0);

/// Buffers on the GPU, each known to the compositor.
struct GpuPool {
    buffers: Vec<(Arc<GpuBuffer>, WlBuffer)>,
    // Last: what the buffers were made on goes after them.
    _objects: Vec<gbm::BufferObject<()>>,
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

impl GpuPool {
    fn new(
        node: &Path,
        dmabuf: &ZwpLinuxDmabufV1,
        (width, height): (u32, u32),
    ) -> Result<Self, String> {
        let file = File::options().read(true).write(true).open(node);
        let file = file.map_err(|error| say("opening the GPU", error))?;
        let device = gbm::Device::new(file).map_err(|error| say("opening the GPU", error))?;
        let (mut buffers, mut objects) = (Vec::new(), Vec::new());
        let usage = gbm::BufferObjectFlags::RENDERING | gbm::BufferObjectFlags::LINEAR;
        for _ in 0..GPU_BUFFERS {
            let object = device
                .create_buffer_object::<()>(width, height, gbm::Format::Xrgb8888, usage)
                .map_err(|error| say("making a buffer", error))?;
            let fd = object
                .fd()
                .map_err(|error| say("sharing a buffer", error))?;
            let (stride, offset) = (object.stride(), object.offset(0));
            let wayland = dmabuf.create_params();
            let high = (LINEAR >> 32) as u32;
            let low = LINEAR as u32;
            wayland.add(fd.as_fd(), 0, offset, stride, high, low);
            let (w, h) = (width as i32, height as i32);
            let buffer = wayland.create_immed(w, h, XRGB, Flags::default());
            wayland.destroy();
            let shared = GpuBuffer {
                id: NEXT_BUFFER.fetch_add(1, Ordering::Relaxed),
                fd,
                stride,
                offset,
                length: u64::from(stride) * u64::from(height),
                node: node.to_owned(),
            };
            buffers.push((Arc::new(shared), buffer));
            objects.push(object);
        }
        Ok(Self {
            buffers,
            _objects: objects,
        })
    }

    /// A buffer nobody else holds on to, and so that may be drawn into.
    fn free(&self) -> Option<&(Arc<GpuBuffer>, WlBuffer)> {
        let mut buffers = self.buffers.iter();
        buffers.find(|(shared, _)| Arc::strong_count(shared) == 1)
    }
}

impl Drop for GpuPool {
    fn drop(&mut self) {
        for (_, buffer) in &self.buffers {
            buffer.destroy();
        }
    }
}

/// Everything a session is told.
struct Capture {
    session: ExtImageCopyCaptureSessionV1,
    latest: Arc<Latest>,
    size: (u32, u32),
    /// `done` came, and buffers have to be made to fit.
    told: bool,
    dmabuf: ZwpLinuxDmabufV1,
    device: Option<PathBuf>,
    linear: bool,
    pool: Option<GpuPool>,
    /// The one being drawn into.
    drawn: Option<Arc<GpuBuffer>>,
    frame: Option<ExtImageCopyCaptureFrameV1>,
    /// Why it is over, once it is.
    ended: Option<String>,
}

impl Capture {
    /// Makes what is to be drawn into, as the compositor last said.
    fn prepare(&mut self) -> Result<(), String> {
        self.told = false;
        self.pool = None;
        let device = self
            .device
            .as_ref()
            .ok_or("the compositor names no GPU to make buffers on")?;
        if !self.linear {
            return Err("the compositor cannot draw into plain buffers on the GPU".to_owned());
        }
        self.pool = Some(GpuPool::new(device, &self.dmabuf, self.size)?);
        Ok(())
    }

    fn ask(&mut self) -> Result<(), String> {
        if self.told {
            self.prepare()?;
        }
        let Some(pool) = &self.pool else {
            return Ok(());
        };
        let Some((shared, buffer)) = pool.free() else {
            return Ok(());
        };
        self.drawn = Some(shared.clone());
        let frame = self.session.create_frame();
        frame.attach_buffer(buffer);
        let (width, height) = self.size;
        frame.damage_buffer(0, 0, width as i32, height as i32);
        frame.capture();
        self.frame = Some(frame);
        Ok(())
    }

    fn arrived(&mut self) {
        let Some(buffer) = self.drawn.take() else {
            return;
        };
        let (width, height) = self.size;
        self.latest.put(Picture {
            width,
            height,
            buffer,
            at: Instant::now(),
        });
    }

    /// Goes through one thing the compositor said: of the session or the
    /// frame. The rest (the formats linux-dmabuf tells, buffers given
    /// back) is not needed.
    fn heard(&mut self, raw: &RawEvent) -> Result<(), ConnectionError> {
        match Captured::decode(raw)? {
            Some(Captured::ExtImageCopyCaptureSessionV1(_, event)) => self.told(event),
            Some(Captured::ExtImageCopyCaptureFrameV1(this, event)) => self.drawn(&this, event),
            _ => {}
        }
        Ok(())
    }

    fn told(&mut self, event: session::Event) {
        match event {
            session::Event::BufferSize { width, height } => self.size = (width, height),
            session::Event::DmabufDevice { device } => self.device = render_node(&device),
            session::Event::DmabufFormat { format, modifiers } if format == XRGB => {
                let mut each = modifiers.chunks_exact(8);
                self.linear = each.any(|bytes| bytes == LINEAR.to_ne_bytes());
            }
            session::Event::Done => self.told = true,
            session::Event::Stopped => self.ended = Some("the screen is gone".to_owned()),
            _ => {}
        }
    }

    fn drawn(&mut self, this: &ExtImageCopyCaptureFrameV1, event: frame::Event) {
        match event {
            frame::Event::Ready => {
                self.arrived();
                self.frame = None;
                this.destroy();
            }
            frame::Event::Failed { reason } => {
                self.frame = None;
                this.destroy();
                self.drawn = None;
                self.ended = match reason {
                    // Buffers that no longer fit are followed by new sizes.
                    FailureReason::BufferConstraints => return,
                    FailureReason::Stopped => Some("the screen is gone".to_owned()),
                    FailureReason::Unknown => {
                        Some("the compositor could not draw into buffers on the GPU".to_owned())
                    }
                };
            }
            _ => {}
        }
    }
}

/// Connects to the compositor and asks what it offers.
fn connect() -> Result<(Connection, UnixStream, Globals), String> {
    let compositor = |error| say("the compositor", error);
    let socket = wire::connect().map_err(compositor)?;
    let connection = Connection::new();
    let globals = Globals::fetch(&connection, &socket).map_err(compositor)?;
    Ok((connection, socket, globals))
}

/// The screens there are, with what each is called and how big it is.
fn list(
    connection: &Connection,
    socket: &UnixStream,
    globals: &Globals,
) -> Result<Vec<(WlOutput, Output)>, String> {
    let bound = globals.bind_all::<WlOutput>(1..=4);
    let mut outputs: Vec<_> = bound
        .into_iter()
        .map(|(_, output)| (output, Output::default()))
        .collect();
    // Nothing but the formats of linux-dmabuf speaks meanwhile, which
    // are not needed.
    let heard = |raw: RawEvent| {
        let of = |(output, _): &&mut (WlOutput, Output)| output.proxy() == raw.proxy();
        let Some((_, output)) = outputs.iter_mut().find(of) else {
            return Ok(());
        };
        match wl_output::decode(&raw)? {
            wl_output::Event::Name { name } => output.name = name,
            wl_output::Event::Description { description } => output.description = description,
            wl_output::Event::Mode {
                flags,
                width,
                height,
                ..
            } if flags.contains(wl_output::Mode::CURRENT) => {
                output.width = width;
                output.height = height;
            }
            _ => {}
        }
        Ok(())
    };
    connection
        .roundtrip(socket, heard)
        .map_err(|error| say("asking for the screens", error))?;
    Ok(outputs)
}

/// Asks the compositor which screens it has.
pub fn outputs() -> Result<Vec<Output>, String> {
    let (connection, socket, globals) = connect()?;
    let outputs = list(&connection, &socket, &globals)?;
    Ok(outputs.into_iter().map(|(_, output)| output).collect())
}

/// Has a screen drawn into `latest` at most every `interval`, with the
/// cursor or without, until told to `stop`, the screen goes, or something
/// fails: then it says why.
pub fn run(
    name: &str,
    interval: Duration,
    cursor: bool,
    latest: Arc<Latest>,
    stop: &AtomicBool,
) -> Result<(), String> {
    let (connection, socket, globals) = connect()?;
    let lacks = |what: &str| format!("the compositor has no {what}");
    let sources: ExtOutputImageCaptureSourceManagerV1 = globals
        .bind(1..=1)
        .ok_or_else(|| lacks("ext_output_image_capture_source_manager_v1"))?;
    let copier: ExtImageCopyCaptureManagerV1 = globals
        .bind(1..=1)
        .ok_or_else(|| lacks("ext_image_copy_capture_manager_v1"))?;
    // From version 3 buffers can be said to have a modifier.
    let dmabuf: ZwpLinuxDmabufV1 = globals
        .bind(3..=4)
        .ok_or_else(|| lacks("zwp_linux_dmabuf_v1"))?;

    let outputs = list(&connection, &socket, &globals)?;
    let (output, _) = outputs
        .iter()
        .find(|(_, output)| output.name == name)
        .ok_or_else(|| format!("no screen is called {name}"))?;
    let source = sources.create_source(output);
    let options = match cursor {
        true => Options::PAINT_CURSORS,
        false => Options::default(),
    };
    let session = copier.create_session(&source, options);

    let mut state = Capture {
        session,
        latest,
        size: (0, 0),
        told: false,
        dmabuf,
        device: None,
        linear: false,
        pool: None,
        drawn: None,
        frame: None,
        ended: None,
    };
    let failed = |error: std::io::Error| say("the compositor", error);
    let mut next = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let lost = |error: ConnectionError| say("the compositor", error);
        while let Some(raw) = connection.next_event().map_err(lost)? {
            state.heard(&raw).map_err(lost)?;
        }
        if let Some(ended) = state.ended.take() {
            return Err(ended);
        }
        let now = Instant::now();
        if state.frame.is_none() && now >= next && (state.told || state.pool.is_some()) {
            state.ask()?;
            next = now + interval;
        }
        connection.send_all(&socket).map_err(failed)?;

        let wait = match state.frame {
            Some(_) => LOOK_EVERY,
            None => next
                .saturating_duration_since(Instant::now())
                .min(LOOK_EVERY),
        };
        let timeout = Timespec::try_from(wait).expect("it is short");
        let mut fds = [PollFd::new(&socket, PollFlags::IN)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => {}
            Ok(_) => connection.read(&socket).map_err(failed)?,
            Err(error) => return Err(say("waiting", error)),
        }
    }
    Ok(())
}
