//! Keeping what is copied once the program it was copied in has gone.
//!
//! What is on the clipboard is only ever in the program that put it
//! there: pasting asks that program to write it into a pipe, so once it
//! ends there is nothing left to paste. To keep it, what is copied is read
//! at once, as the types worth keeping, and only when the clipboard then
//! empties, and stays empty for a moment, is what was read put back as
//! the desk's own (some programs empty it before each new copy). Until
//! then the program holds it as before: pasting still asks it, as
//! whatever type is wanted, and it is not told it lost the clipboard
//! (which some take as a sign to stop showing what was selected).
//!
//! An empty clipboard cannot be told apart from one its holder emptied
//! on purpose (`wl-copy --clear`), so that is put back too; what the desk
//! empties itself, a cut once pasted, is not.
//!
//! What is worth keeping: every type of text and the like, which is
//! small, and of the pictures only one, PNG if it is offered, since a
//! program offers one picture as the many formats it can make of it,
//! making each only when asked. Nothing is kept of what says it is a
//! secret (a password manager's `x-kde-passwordManagerHint`), nor more
//! than [`AT_MOST`] bytes in all, a type that would go over it being left
//! out; nor what the holder has not finished writing within [`WAIT`].

use std::fs::File;
use std::io::{ErrorKind, Read};
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How much is kept of one copy, in all.
const AT_MOST: usize = 16 << 20;

/// How long the holder has to write all of it.
const WAIT: Duration = Duration::from_secs(5);

/// The type that marks what is copied as a secret.
const SECRET: &str = "x-kde-passwordManagerHint";

/// The names X11 programs give text, which come through as types too.
const X11_TEXT: [&str; 4] = ["UTF8_STRING", "STRING", "TEXT", "COMPOUND_TEXT"];

/// What was read of one copy: each type with its bytes, in the order
/// they were offered.
pub type Kept = Vec<(String, Arc<Vec<u8>>)>;

/// Which of the types something is offered as are to be read and kept:
/// text first, the one picture last, so that a picture too big is what
/// is left out.
pub fn worth(types: &[String]) -> Vec<String> {
    if types.iter().any(|t| t == SECRET) {
        return Vec::new();
    }
    let picture = |t: &str| t.starts_with("image/") || t == "application/x-qt-image";
    let mut kept: Vec<String> = types
        .iter()
        .filter(|t| !picture(t) && (t.contains('/') || X11_TEXT.contains(&t.as_str())))
        .cloned()
        .collect();
    let png = types.iter().find(|t| *t == "image/png");
    kept.extend(png.or_else(|| types.iter().find(|t| t.starts_with("image/"))).cloned());
    kept
}

/// Reads each pipe to its end, in turn, leaving out any that is empty,
/// would go over what is kept in all, or is not done in time. Blocks,
/// so it is for a thread of its own.
pub fn read_all(pipes: Vec<(String, OwnedFd)>) -> Kept {
    let until = Instant::now() + WAIT;
    let mut kept = Kept::new();
    let mut room = AT_MOST;
    for (mime, fd) in pipes {
        if let Some(data) = read_one(File::from(fd), until, room).filter(|d| !d.is_empty()) {
            room -= data.len();
            kept.push((mime, Arc::new(data)));
        }
    }
    kept
}

/// One pipe to its end, if that is no more than `room` bytes and comes
/// before `until`.
fn read_one(mut file: File, until: Instant, room: usize) -> Option<Vec<u8>> {
    let mut data = Vec::new();
    let mut chunk = vec![0; 1 << 16];
    loop {
        let left = until.checked_duration_since(Instant::now())?;
        let mut ready = libc::pollfd {
            fd: file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ms = left.as_millis().clamp(1, i32::MAX as u128) as i32;
        // SAFETY: one pollfd, of a descriptor this owns, for the call.
        match unsafe { libc::poll(&mut ready, 1, ms) } {
            0 => return None,
            n if n < 0 && std::io::Error::last_os_error().kind() == ErrorKind::Interrupted => continue,
            n if n < 0 => return None,
            _ => {}
        }
        match file.read(&mut chunk) {
            Ok(0) => return Some(data),
            Ok(n) if data.len() + n > room => return None,
            Ok(n) => data.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn types(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn text_and_one_picture() {
        let offered = types(&[
            "image/bmp",
            "text/html",
            "TIMESTAMP",
            "image/png",
            "UTF8_STRING",
            "image/jpeg",
            "application/x-qt-image",
        ]);
        assert_eq!(worth(&offered), types(&["text/html", "UTF8_STRING", "image/png"]));
        assert_eq!(worth(&types(&["image/tiff", "image/bmp"])), types(&["image/tiff"]));
    }

    #[test]
    fn no_secrets() {
        assert!(worth(&types(&["text/plain", SECRET])).is_empty());
    }

    fn pipe_with(bytes: &[u8]) -> OwnedFd {
        let (read, write) = super::super::pipe().unwrap();
        File::from(write).write_all(bytes).unwrap();
        read
    }

    #[test]
    fn too_big_or_empty_is_left_out() {
        let kept = read_all(vec![
            ("text/plain".into(), pipe_with(b"hello")),
            ("text/html".into(), pipe_with(b"")),
        ]);
        assert_eq!(kept.len(), 1);
        assert_eq!(*kept[0].1, b"hello");

        let file = File::from(pipe_with(b"too long"));
        assert!(read_one(file, Instant::now() + WAIT, 4).is_none());
    }

    #[test]
    fn a_writer_that_never_ends_is_waited_for_no_longer() {
        let (read, write) = super::super::pipe().unwrap();
        let file = File::from(read);
        assert!(read_one(file, Instant::now() + Duration::from_millis(50), AT_MOST).is_none());
        drop(write);
    }
}
