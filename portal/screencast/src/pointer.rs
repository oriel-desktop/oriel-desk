//! The pointer apart from the picture, for programs that draw it
//! themselves (the portal's "metadata" cursor mode, which OBS prefers):
//! where it is over the screen, and what it looks like.
//!
//! Both come from a cursor session of `ext-image-copy-capture-v1` over
//! the same screen. Where it is comes as events; what it looks like is a
//! capture session of its own, whose frames are drawn into one buffer in
//! shared memory and read from there, as they are small and the program
//! is handed them inside PipeWire's metadata, not as buffers of its own.
//! A frame is asked for again as soon as one comes, and the compositor
//! answers once the pointer looks different.

use std::os::fd::{AsFd, OwnedFd};

use protocols::ext_image_capture_source_v1::client::ExtImageCaptureSourceV1;
use protocols::ext_image_copy_capture_v1::client::{
    ExtImageCopyCaptureCursorSessionV1, ExtImageCopyCaptureFrameV1, ExtImageCopyCaptureManagerV1,
    ExtImageCopyCaptureSessionV1, ext_image_copy_capture_cursor_session_v1 as cursor,
    ext_image_copy_capture_frame_v1 as frame, ext_image_copy_capture_session_v1 as session,
};
use protocols::wayland::client::{WlBuffer, WlPointer, WlShm};
use protocols::wayland::wl_shm::Format;

/// What the pointer looks like: `ARGB8888` (PipeWire's `BGRA`), row
/// after row.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// The buffer the pointer's picture is drawn into, and where it is in
/// memory here to be read.
struct Mapped {
    wayland: WlBuffer,
    width: u32,
    height: u32,
    memory: *mut std::ffi::c_void,
    length: usize,
    _file: OwnedFd,
}

impl Mapped {
    fn new(shm: &WlShm, (width, height): (u32, u32)) -> Result<Self, String> {
        let length = (width * height * 4) as usize;
        let flags = rustix::fs::MemfdFlags::CLOEXEC;
        let file = rustix::fs::memfd_create("oriel-screencast-pointer", flags)
            .and_then(|file| rustix::fs::ftruncate(&file, length as u64).map(|()| file))
            .map_err(|error| format!("a buffer for the pointer: {error}"))?;
        let memory = unsafe {
            rustix::mm::mmap(
                std::ptr::null_mut(),
                length,
                rustix::mm::ProtFlags::READ,
                rustix::mm::MapFlags::SHARED,
                &file,
                0,
            )
        }
        .map_err(|error| format!("a buffer for the pointer: {error}"))?;
        let pool = shm.create_pool(file.as_fd(), length as i32);
        let (w, h) = (width as i32, height as i32);
        let wayland = pool.create_buffer(0, w, h, w * 4, Format::Argb8888);
        pool.destroy();
        Ok(Self {
            wayland,
            width,
            height,
            memory,
            length,
            _file: file,
        })
    }

    fn read(&self) -> Vec<u8> {
        let memory = unsafe { std::slice::from_raw_parts(self.memory.cast::<u8>(), self.length) };
        memory.to_vec()
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        self.wayland.destroy();
        let _ = unsafe { rustix::mm::munmap(self.memory, self.length) };
    }
}

pub struct Pointer {
    session: ExtImageCopyCaptureCursorSessionV1,
    /// The capture session of its picture, apart from the screen's.
    look: ExtImageCopyCaptureSessionV1,
    /// The size its picture is told to be, until `done`; and whether it
    /// can be had in `ARGB8888`.
    telling: (u32, u32),
    argb: bool,
    buffer: Option<Mapped>,
    frame: Option<ExtImageCopyCaptureFrameV1>,
    /// Whether it is over the screen.
    pub over: bool,
    /// Where its hotspot is, in the screen's pixels.
    pub position: (i32, i32),
    /// Where the hotspot is in its picture.
    pub hotspot: (i32, i32),
    pub picture: Option<Picture>,
    /// Counts the pictures it had, for a program to be given each once.
    pub pictures: u64,
    /// Something changed since the program was last told.
    pub moved: bool,
}

impl Pointer {
    pub fn new(
        copier: &ExtImageCopyCaptureManagerV1,
        source: &ExtImageCaptureSourceV1,
        pointer: &WlPointer,
    ) -> Self {
        let session = copier.create_pointer_cursor_session(source, pointer);
        let look = session.get_capture_session();
        Self {
            session,
            look,
            telling: (0, 0),
            argb: false,
            buffer: None,
            frame: None,
            over: false,
            position: (0, 0),
            hotspot: (0, 0),
            picture: None,
            pictures: 0,
            moved: false,
        }
    }

    /// Asks for the next picture of the pointer, if there is a buffer for
    /// it and none is being drawn.
    fn ask(&mut self) {
        let Some(buffer) = &self.buffer else {
            return;
        };
        if self.frame.is_some() {
            return;
        }
        let frame = self.look.create_frame();
        frame.attach_buffer(&buffer.wayland);
        frame.damage_buffer(0, 0, buffer.width as i32, buffer.height as i32);
        frame.capture();
        self.frame = Some(frame);
    }

    /// Where it is, and whether it is over the screen at all.
    pub(crate) fn moved(&mut self, event: cursor::Event) {
        match event {
            cursor::Event::Enter => self.over = true,
            cursor::Event::Leave => self.over = false,
            cursor::Event::Position { x, y } => self.position = (x, y),
            cursor::Event::Hotspot { x, y } => self.hotspot = (x, y),
        }
        self.moved = true;
    }

    /// What its session says: what buffer its picture takes, a buffer in
    /// shared memory made on `shm` when it no longer fits.
    pub(crate) fn told(&mut self, event: session::Event, shm: &WlShm) {
        match event {
            session::Event::BufferSize { width, height } => self.telling = (width, height),
            session::Event::ShmFormat {
                format: Format::Argb8888,
            } => self.argb = true,
            session::Event::Done => {
                let size = self.telling;
                let fits = self
                    .buffer
                    .as_ref()
                    .is_some_and(|buffer| (buffer.width, buffer.height) == size);
                if !self.argb || size.0 == 0 || size.1 == 0 {
                    return;
                }
                if !fits {
                    if let Some(frame) = self.frame.take() {
                        frame.destroy();
                    }
                    self.buffer = match Mapped::new(shm, size) {
                        Ok(buffer) => Some(buffer),
                        Err(why) => {
                            eprintln!("{why}: the pointer is not shown apart");
                            None
                        }
                    };
                }
                // Also after a frame failed for a buffer that turned out
                // to fit after all.
                self.ask();
            }
            // The pointer's picture is not had any more; where it is
            // still is.
            session::Event::Stopped => self.buffer = None,
            _ => {}
        }
    }

    /// What the frame of its picture says.
    pub(crate) fn drawn(&mut self, event: frame::Event) {
        match event {
            frame::Event::Ready => {
                if let Some(frame) = self.frame.take() {
                    frame.destroy();
                }
                if let Some(buffer) = &self.buffer {
                    self.picture = Some(Picture {
                        width: buffer.width,
                        height: buffer.height,
                        pixels: buffer.read(),
                    });
                    self.pictures += 1;
                    self.moved = true;
                }
                self.ask();
            }
            // A buffer that no longer fits is followed by the size that
            // does, and a frame is asked for then.
            frame::Event::Failed { .. } => {
                if let Some(frame) = self.frame.take() {
                    frame.destroy();
                }
            }
            _ => {}
        }
    }
}

impl Drop for Pointer {
    fn drop(&mut self) {
        if let Some(frame) = self.frame.take() {
            frame.destroy();
        }
        self.buffer = None;
        self.look.destroy();
        self.session.destroy();
    }
}
