//! Directories watched for changes of what is in them, with inotify: by
//! a thread that has nothing else to wait for.

use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::{Duration, Instant};

/// How many times the quiet asked for is waited at most, while changes
/// keep coming.
const MOST: u32 = 10;

pub struct Watch(OwnedFd);

impl Watch {
    /// Watches nothing until a directory is added.
    pub fn new() -> Option<Watch> {
        // SAFETY: a new descriptor, nobody else's, taken if there is one.
        unsafe {
            let fd = libc::inotify_init1(libc::IN_CLOEXEC);
            (fd >= 0).then(|| Watch(OwnedFd::from_raw_fd(fd)))
        }
    }

    /// Watches a directory too, but not those in it; false for one that
    /// is not there or cannot be watched.
    pub fn add(&self, dir: &Path) -> bool {
        let Ok(path) = CString::new(dir.as_os_str().as_bytes()) else {
            return false;
        };
        let mask = libc::IN_CREATE
            | libc::IN_DELETE
            | libc::IN_MOVED_FROM
            | libc::IN_MOVED_TO
            | libc::IN_CLOSE_WRITE
            | libc::IN_ATTRIB
            | libc::IN_DELETE_SELF
            | libc::IN_MOVE_SELF
            | libc::IN_ONLYDIR;
        // SAFETY: our descriptor, and a path that ends in NUL.
        unsafe { libc::inotify_add_watch(self.0.as_raw_fd(), path.as_ptr(), mask) >= 0 }
    }

    /// Waits for a change, and then until there has been none for `quiet`,
    /// so that many at once are read once; not for ever, if they do not
    /// stop. What changed is not told: whoever waits reads it all again.
    pub fn wait(&self, quiet: Duration) {
        let fd = self.0.as_raw_fd();
        let mut buf = [0u8; 4096];
        let mut until: Option<Instant> = None;
        loop {
            let timeout = until.map_or(-1, |until| {
                let left = until.saturating_duration_since(Instant::now());
                quiet.min(left).as_millis() as libc::c_int
            });
            let mut fds = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one pollfd, and a buffer of ours as long as said.
            let n = unsafe { libc::poll(&mut fds, 1, timeout) };
            if n == 0 {
                return;
            }
            if n < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return;
            }
            let read = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
            if read <= 0 {
                return;
            }
            let until = *until.get_or_insert_with(|| Instant::now() + quiet * MOST);
            if Instant::now() >= until {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_a_change_and_not_for_ever() {
        let dir = std::env::temp_dir().join(format!("oriel-desk-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let quiet = Duration::from_millis(50);
        let watch = Watch::new().unwrap();
        assert!(!watch.add(&dir.join("missing")));
        assert!(watch.add(&dir));

        // One change made before waiting is not missed.
        std::fs::write(dir.join("a"), "").unwrap();
        watch.wait(quiet);

        // Changes that go on are waited out, up to a limit.
        let file = dir.join("b");
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        let writer = std::thread::spawn(move || {
            while stopped.recv_timeout(Duration::from_millis(5)).is_err() {
                std::fs::write(&file, "").unwrap();
            }
        });
        let start = Instant::now();
        watch.wait(quiet);
        assert!(start.elapsed() >= quiet * (MOST - 1));
        stop.send(()).unwrap();
        writer.join().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
