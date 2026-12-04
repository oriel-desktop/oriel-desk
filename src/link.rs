//! A connection to one of the desktop's sockets (the compositor's own,
//! oriel-config's), kept on a thread of its own so that the UI thread
//! never waits on it.
//!
//! The thread connects, says what is to be said first (`subscribe`, as a
//! rule), and from then on tells the UI thread what comes, by posting:
//! `Said::Up`, each event, and `Said::Down` when the connection is lost.
//! It then tries again every few seconds, saying the first things again,
//! so that a service that restarts is followed as though nothing had
//! happened; what it said before is told anew after `subscribe`. What the
//! UI thread asks for while there is no connection is dropped: a service
//! that is not there should keep nothing from working.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use oriel_ipc::client::{Client, Incoming};
use oriel_ui::UiDispatcher;
use serde_json::Value;

/// How long to wait before connecting again.
const RETRY: Duration = Duration::from_secs(2);

/// What the UI thread is told of a connection.
pub enum Said {
    /// Connected, and the first things said.
    Up,
    /// An event, the whole line.
    Event(Value),
    /// The connection is lost; what was told by it may be gone too.
    Down,
}

/// The UI thread's end: requests to send.
#[derive(Clone)]
pub struct Link {
    tx: mpsc::Sender<Value>,
    /// One byte written here wakes the thread to send what waits.
    wake: Arc<UnixStream>,
}

type Heard = Box<dyn FnMut(Said)>;

thread_local! {
    /// What each link's events go to, on the UI thread, by its number.
    static HEARD: RefCell<HashMap<u64, Heard>> = RefCell::default();
    static NEXT: Cell<u64> = const { Cell::new(0) };
}

impl Link {
    /// Starts the thread that keeps a connection to the socket `path`
    /// says (asked again before each try, since it may not be known
    /// until the service is there), saying `first` on each connection.
    /// `heard` is called on the UI thread with what comes.
    pub fn open(
        name: &'static str,
        path: impl Fn() -> Option<PathBuf> + Send + 'static,
        first: Vec<Value>,
        heard: impl FnMut(Said) + 'static,
    ) -> Link {
        let id = NEXT.with(|n| {
            n.set(n.get() + 1);
            n.get()
        });
        HEARD.with(|h| h.borrow_mut().insert(id, Box::new(heard)));
        let (tx, rx) = mpsc::channel();
        let (wake, woken) = UnixStream::pair().expect("a socket pair for waking");
        woken
            .set_nonblocking(true)
            .expect("a socket that does not block");
        let ui = UiDispatcher::current();
        std::thread::Builder::new()
            .name(format!("link-{name}"))
            .spawn(move || run(name, path, first, rx, woken, ui, id))
            .expect("a thread for the connection");
        Link {
            tx,
            wake: Arc::new(wake),
        }
    }

    /// Sends a request. Its answer is only logged if it is refused.
    pub fn tell(&self, request: Value) {
        if self.tx.send(request).is_ok() {
            let _ = (&*self.wake).write(&[1]);
        }
    }
}

/// Calls the link's listener with what its thread said.
fn deliver(id: u64, said: Said) {
    // Taken out while it runs, so that it may open links of its own.
    let Some(mut heard) = HEARD.with(|h| h.borrow_mut().remove(&id)) else {
        return;
    };
    heard(said);
    HEARD.with(|h| h.borrow_mut().insert(id, heard));
}

fn run(
    name: &'static str,
    path: impl Fn() -> Option<PathBuf>,
    first: Vec<Value>,
    rx: mpsc::Receiver<Value>,
    mut woken: UnixStream,
    ui: UiDispatcher,
    id: u64,
) {
    let post = |said: Said| ui.post(move || deliver(id, said));
    loop {
        let client = path().and_then(|p| match Client::connect(&p) {
            Ok(c) => Some(c),
            Err(e) => {
                log::debug!("{name}: cannot connect to {}: {e}", p.display());
                None
            }
        });
        // What was asked while there was no connection is not for this one.
        while rx.try_recv().is_ok() {}
        if let Some(mut client) = client {
            log::info!("{name}: connected");
            let sent = first.iter().all(|r| client.send(r.clone()).is_ok());
            if sent {
                post(Said::Up);
                serve(name, &mut client, &rx, &mut woken, &post);
            }
            post(Said::Down);
            log::info!("{name}: connection lost");
        }
        std::thread::sleep(RETRY);
    }
}

/// Passes on what comes and what is to be sent, until the connection is
/// lost.
fn serve(
    name: &str,
    client: &mut Client,
    rx: &mpsc::Receiver<Value>,
    woken: &mut UnixStream,
    post: &impl Fn(Said),
) {
    loop {
        let out = if client.wants_write() {
            libc::POLLOUT
        } else {
            0
        };
        let mut fds = [
            libc::pollfd {
                fd: client.as_fd().as_raw_fd(),
                events: libc::POLLIN | out,
                revents: 0,
            },
            libc::pollfd {
                fd: woken.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: both fds stay open while it waits.
        let n = unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
        if n < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return;
        }
        if fds[1].revents != 0 {
            let mut buf = [0; 64];
            while matches!(woken.read(&mut buf), Ok(n) if n > 0) {}
            while let Ok(request) = rx.try_recv() {
                if client.send(request).is_err() {
                    return;
                }
            }
        }
        match client.dispatch() {
            Ok(incoming) => {
                for each in incoming {
                    match each {
                        Incoming::Event(v) => post(Said::Event(v)),
                        Incoming::Answer { result: Err(e), .. } => {
                            log::warn!("{name}: refused: {}", e.message)
                        }
                        Incoming::Answer { .. } => {}
                    }
                }
            }
            Err(e) => {
                log::debug!("{name}: {e}");
                return;
            }
        }
    }
}

/// `$XDG_RUNTIME_DIR/oriel/<name>`, where the desktop's sockets are.
pub fn runtime(name: &str) -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(PathBuf::from(dir).join("oriel").join(name))
}
