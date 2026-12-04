//! The clipboard, as `ext-data-control-v1` has it on oriel-ui's
//! connection rather than `wl_data_device`, which only takes what is
//! copied right after the user pressed something in one of the program's
//! own surfaces (a shortcut is not that) and is told what is there only
//! while one has the keyboard. Bound once oriel-ui is connected, the first
//! time anything here is asked (the desktop's files ask as they are first
//! shown), so that what is on it is known whenever it is pasted.
//!
//! What is put on it is written to whoever pastes, from a thread of its
//! own, for as long as nothing else is put there (`cancelled`). What is on
//! it is the last offer the device said is the selection, with the types
//! it said it is offered as; it is read through a pipe on a thread of its
//! own. What other programs copy is also read at once and put back when
//! they go, so that it can still be pasted (`keep.rs`), and what is read
//! so, with what the desk copies itself, is kept as the clipboard's
//! history for a while (`history.rs`), which Super+V brings out
//! (`panel.rs`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use oriel_ui::wayland::protocols::ext_data_control_v1::client::{
    ext_data_control_device_v1::{self as device, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{self as offer, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self as source, ExtDataControlSourceV1},
};
use oriel_ui::wayland::protocols::wayland::client::wl_seat::WlSeat;
use oriel_ui::wayland::{Listener, bind, listen, listen_as};
use oriel_ui::{Scope, background, sleep, spawn_local};

mod history;
mod keep;
mod panel;

pub use panel::toggle as toggle_history;

/// An offer, with the types it said it is offered as so far.
struct Offered {
    offer: ExtDataControlOfferV1,
    types: Vec<String>,
    listener: Listener,
}

impl Offered {
    fn drop_it(self) {
        self.listener.stop();
        self.offer.destroy();
    }
}

#[derive(Default)]
struct Board {
    /// Whether binding it was tried.
    tried: bool,
    bound: Option<(ExtDataControlManagerV1, ExtDataControlDeviceV1)>,
    /// Offers told of and not yet said to be the selection, by id.
    coming: HashMap<u32, Offered>,
    /// What is on the clipboard.
    now: Option<Offered>,
    /// How many times the clipboard has changed, so that what is read of
    /// one is not taken for what came after.
    changes: u64,
    /// What the desk put on it that it has not yet been told is there.
    own: u32,
    /// What was read of what another program put on it, and at which
    /// change; to be put back once it empties right after.
    kept: Option<(u64, keep::Kept)>,
}

/// How long the clipboard has to stay empty before what was kept of it
/// is put back. Some programs take away what they copied before they put
/// the next copy there (kitty does), and that copy, coming right after,
/// must not be covered by the one before it.
const SETTLE: Duration = Duration::from_millis(300);

thread_local! {
    static BOARD: RefCell<Board> = RefCell::default();
}

/// Binds the clipboard and follows what is put on it, the first time it
/// is called; where the compositor has no `ext-data-control-v1`, nothing
/// is copied or pasted.
pub fn start() {
    if BOARD.with(|b| std::mem::replace(&mut b.borrow_mut().tried, true)) {
        return;
    }
    let Some(manager) = bind::<ExtDataControlManagerV1>(1) else {
        log::warn!("the compositor has no ext-data-control: nothing is copied or pasted");
        return;
    };
    // A seat of its own, whose events are nobody's: the library's seat
    // is its own.
    let Some(seat) = bind::<WlSeat>(1) else {
        return;
    };
    let device = manager.get_data_device(&seat);
    Scope::root().run(|| {
        listen(&seat, |_| {});
        listen_as(&device, device::decode, told);
    });
    BOARD.with(|b| b.borrow_mut().bound = Some((manager, device)));
}

fn told(event: device::Event) {
    match event {
        device::Event::DataOffer { id } => {
            let key = id.id();
            let listener = Scope::root().run(|| {
                listen_as(
                    &id,
                    offer::decode,
                    move |offer::Event::Offer { mime_type }| {
                        BOARD.with(|b| {
                            let mut b = b.borrow_mut();
                            if let Some(o) = b.coming.get_mut(&key) {
                                o.types.push(mime_type);
                            } else if let Some(o) = b.now.as_mut().filter(|o| o.offer.id() == key) {
                                o.types.push(mime_type);
                            }
                        })
                    },
                )
            });
            let o = Offered {
                offer: id,
                types: Vec::new(),
                listener,
            };
            BOARD.with(|b| b.borrow_mut().coming.insert(key, o));
        }
        device::Event::Selection { id } => {
            let back = BOARD.with(|b| {
                let mut b = b.borrow_mut();
                let new = id.and_then(|id| b.coming.remove(&id.id()));
                if let Some(old) = std::mem::replace(&mut b.now, new) {
                    old.drop_it();
                }
                b.changes += 1;
                let kept = b.kept.take();
                if b.now.is_none() {
                    let empty = b.changes;
                    return kept.filter(|(at, _)| *at == empty - 1).map(|(_, k)| (empty, k));
                }
                if b.own > 0 {
                    b.own -= 1;
                } else {
                    start_keeping(&b);
                }
                None
            });
            if let Some((empty, kept)) = back {
                put_back(empty, kept);
            }
        }
        // The primary selection (what is selected, for a middle click)
        // is not wanted here.
        device::Event::PrimarySelection { id } => BOARD.with(|b| {
            if let Some(o) = id.and_then(|id| b.borrow_mut().coming.remove(&id.id())) {
                o.drop_it();
            }
        }),
        device::Event::Finished => BOARD.with(|b| {
            let mut b = b.borrow_mut();
            if let Some(o) = b.now.take() {
                o.drop_it();
            }
            b.bound = None;
            b.kept = None;
        }),
    }
}

/// Reads what another program has just put on the clipboard, as the
/// types worth keeping, and keeps it while nothing else is put there; or
/// puts it back at once if the clipboard emptied while it was read.
fn start_keeping(b: &Board) {
    let Some(o) = &b.now else {
        return;
    };
    let pipes: Vec<_> = keep::worth(&o.types)
        .into_iter()
        .filter_map(|mime| {
            let (read, write) = pipe()?;
            o.offer.receive(&mime, write.as_fd());
            Some((mime, read))
        })
        .collect();
    if pipes.is_empty() {
        return;
    }
    let at = b.changes;
    background(
        move || keep::read_all(pipes),
        move |kept| {
            if kept.is_empty() {
                return;
            }
            history::remember(&kept);
            let gone = BOARD.with(|b| {
                let mut b = b.borrow_mut();
                if b.changes == at {
                    b.kept = Some((at, kept));
                    None
                } else {
                    (b.changes == at + 1 && b.now.is_none()).then_some(kept)
                }
            });
            if let Some(kept) = gone {
                put_back(at + 1, kept);
            }
        },
    );
}

/// Puts back what was kept once the clipboard has been empty for
/// [`SETTLE`] since change `empty`, and not if anything came meanwhile.
fn put_back(empty: u64, kept: keep::Kept) {
    Scope::root().run(|| {
        spawn_local(async move {
            sleep(SETTLE).await;
            let still = BOARD.with(|b| {
                let b = b.borrow();
                b.changes == empty && b.now.is_none() && b.bound.is_some()
            });
            if still {
                copy(kept);
            }
        })
        .detach();
    });
}

/// The types what is on the clipboard is offered as.
pub fn types() -> Vec<String> {
    start();
    BOARD.with(|b| {
        b.borrow()
            .now
            .as_ref()
            .map(|o| o.types.clone())
            .unwrap_or_default()
    })
}

/// Reads what is on the clipboard as `mime`, and gives it to `then` on
/// the UI thread: `None` if it is not offered so or could not be read.
pub fn read(mime: &str, then: impl FnOnce(Option<Vec<u8>>) + 'static) {
    start();
    let reading = BOARD.with(|b| {
        let b = b.borrow();
        let o = b
            .now
            .as_ref()
            .filter(|o| o.types.iter().any(|t| t == mime))?;
        let (read, write) = pipe()?;
        o.offer.receive(mime, write.as_fd());
        Some(read)
    });
    let Some(read) = reading else {
        then(None);
        return;
    };
    background(
        move || {
            let mut data = Vec::new();
            std::fs::File::from(read).read_to_end(&mut data).ok()?;
            Some(data)
        },
        then,
    );
}

/// A pipe's two ends, closed on exec.
fn pipe() -> Option<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    // SAFETY: two descriptors written into an array of two, owned after.
    unsafe {
        if libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) != 0 {
            return None;
        }
        Some((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])))
    }
}

/// Puts something on the clipboard, in place of what was there, as each
/// of the types given with its bytes.
pub fn copy(offered: Vec<(String, Arc<Vec<u8>>)>) {
    put(offered, false);
}

/// Puts something on the clipboard and as what is selected too (the
/// primary selection), so that whichever of them a program pastes from,
/// it pastes this: Shift+Insert is the clipboard in most programs but
/// what is selected in most terminals.
pub fn copy_everywhere(offered: Vec<(String, Arc<Vec<u8>>)>) {
    put(offered, true);
}

fn put(offered: Vec<(String, Arc<Vec<u8>>)>, selected_too: bool) {
    start();
    let Some((manager, device)) = BOARD.with(|b| b.borrow().bound.clone()) else {
        log::warn!("there is no clipboard: nothing is copied");
        return;
    };
    history::remember(&offered);
    let offered = Arc::new(offered);
    if selected_too {
        device.set_primary_selection(Some(&source(&manager, offered.clone())));
    }
    BOARD.with(|b| b.borrow_mut().own += 1);
    device.set_selection(Some(&source(&manager, offered)));
}

/// A source that offers `offered` and writes it to whoever pastes, from
/// a thread of its own, until something else takes its place.
fn source(
    manager: &ExtDataControlManagerV1,
    offered: Arc<Vec<(String, Arc<Vec<u8>>)>>,
) -> ExtDataControlSourceV1 {
    let new = manager.create_data_source();
    for (mime, _) in offered.iter() {
        new.offer(mime);
    }
    let this = new.clone();
    let listener: Rc<Cell<Option<Listener>>> = Rc::default();
    let stop = listener.clone();
    let l = Scope::root().run(|| {
        listen_as(&new, source::decode, move |event| match event {
            source::Event::Send { mime_type, fd } => {
                let Some((_, bytes)) = offered.iter().find(|(m, _)| *m == mime_type) else {
                    return;
                };
                let bytes = bytes.clone();
                std::thread::spawn(move || {
                    let _ = std::fs::File::from(fd).write_all(&bytes);
                });
            }
            source::Event::Cancelled => {
                if let Some(l) = stop.take() {
                    l.stop();
                }
                this.destroy();
            }
        })
    });
    listener.set(Some(l));
    new
}

/// Empties the clipboard, as a file manager does once what was cut is
/// pasted.
pub fn clear() {
    // Counted as a change of its own, so that what was kept of the cut
    // is not put back.
    let bound = BOARD.with(|b| {
        let mut b = b.borrow_mut();
        b.changes += 1;
        b.kept = None;
        b.bound.clone()
    });
    if let Some((_, device)) = bound {
        device.set_selection(None);
    }
}
