//! Where the picture comes from: the compositor draws a screen into
//! buffers on the GPU that are ours ([`wayland`]), and the newest of them
//! waits in [`Latest`] for the encoder.

pub mod wayland;

use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// A buffer on the GPU that the compositor draws a screen into.
pub struct GpuBuffer {
    /// A number no other buffer had, for the encoder to tell one it has
    /// seen from one it has not.
    pub id: u64,
    pub fd: OwnedFd,
    pub stride: u32,
    pub offset: u32,
    pub length: u64,
    /// The render node it was made on, which is the one to encode on.
    pub node: PathBuf,
}

/// One picture of a screen, and when it came.
#[derive(Clone)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub buffer: Arc<GpuBuffer>,
    pub at: Instant,
}

/// Where the newest picture waits for the encoder. There is room for one:
/// an encoder that falls behind skips pictures rather than fall further.
#[derive(Default)]
pub struct Latest {
    slot: Mutex<Option<Picture>>,
    arrived: Condvar,
}

impl Latest {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    pub fn put(&self, picture: Picture) {
        let mut slot = self.slot.lock().expect("nothing panics holding it");
        *slot = Some(picture);
        self.arrived.notify_one();
    }

    /// The newest picture, waiting for one for at most `patience`.
    pub fn take(&self, patience: Duration) -> Option<Picture> {
        let slot = self.slot.lock().expect("nothing panics holding it");
        let (mut slot, _) = self
            .arrived
            .wait_timeout_while(slot, patience, |slot| slot.is_none())
            .expect("nothing panics holding it");
        slot.take()
    }
}
