//! The keys, and what pressing them sends: a keyboard of the American
//! layout, as a laptop's is laid out, whose every key is the evdev code
//! a real one would send, given to the compositor through
//! virtual-keyboard-v1 with a keymap of that layout. oriel hands each to
//! whatever window has the keyboard, past the input method (so nothing
//! here goes through oriel-im for now) and past its own shortcuts.
//!
//! The modifiers stay down once pressed, for the next key: pressed once
//! they hold for one key, pressed again they hold until pressed a third
//! time. Caps Lock is a key like any other, which the keymap locks; what
//! the keys say is worked out here from what was sent, since nobody
//! tells a virtual keyboard where its modifiers stand.

use std::cell::RefCell;
use std::io::Write;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::time::Instant;

use oriel_ui::wayland::protocols::virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use oriel_ui::wayland::protocols::wayland::client::{wl_keyboard::KeymapFormat, wl_seat::WlSeat};
use oriel_ui::wayland::{bind, listen};
use oriel_ui::{Scope, Signal, signal};
use oriel_ui_lucide::{
    ARROW_BIG_UP, ARROW_BIG_UP_DASH, ARROW_DOWN, ARROW_LEFT, ARROW_RIGHT, ARROW_UP,
    CORNER_DOWN_LEFT, DELETE, Icon,
};
use xkbcommon::xkb;

/// The modifiers that stay down for the next key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modifier {
    Shift,
    Ctrl,
    Alt,
    Super,
}

const MODIFIERS: [Modifier; 4] = [
    Modifier::Shift,
    Modifier::Ctrl,
    Modifier::Alt,
    Modifier::Super,
];

impl Modifier {
    /// The code of the key on the left, which is the one sent for both.
    const fn code(self) -> u32 {
        match self {
            Modifier::Shift => 42,
            Modifier::Ctrl => 29,
            Modifier::Alt => 56,
            Modifier::Super => 125,
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// How far a modifier is down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Latch {
    #[default]
    Up,
    /// For the next key alone.
    Once,
    /// Until it is pressed again.
    Locked,
}

/// What a key shows.
#[derive(Clone, Copy)]
pub enum Face {
    /// What it types, and what it types with Shift.
    Char(&'static str, &'static str),
    /// A letter, which Caps Lock turns too.
    Letter(&'static str),
    Word(&'static str),
    Icon(Icon),
}

/// What a key does.
#[derive(Clone, Copy)]
pub enum Does {
    /// Sends its code while held.
    Send,
    /// Stays down for the next key.
    Hold(Modifier),
    /// Caps Lock: sent, and noted, so that the letters say so.
    Caps,
}

/// One key: its code (evdev's, as `linux/input-event-codes.h` has it),
/// what it shows and does, and how many widths of a letter it takes.
#[derive(Clone, Copy)]
pub struct Cap {
    pub code: u32,
    pub face: Face,
    pub does: Does,
    pub width: f32,
}

const fn send(code: u32, face: Face, width: f32) -> Cap {
    Cap {
        code,
        face,
        does: Does::Send,
        width,
    }
}

const fn ch(code: u32, plain: &'static str, shifted: &'static str) -> Cap {
    send(code, Face::Char(plain, shifted), 1.0)
}

const fn letter(code: u32, l: &'static str) -> Cap {
    send(code, Face::Letter(l), 1.0)
}

const fn word(code: u32, w: &'static str, width: f32) -> Cap {
    send(code, Face::Word(w), width)
}

const fn held(m: Modifier, face: Face, width: f32) -> Cap {
    Cap {
        code: m.code(),
        face,
        does: Does::Hold(m),
        width,
    }
}

/// How many widths of a letter each row takes, the gaps between keys
/// aside.
pub const ROW_WIDTH: f32 = 15.0;

/// The rows, top to bottom; each adds up to `ROW_WIDTH`.
pub const ROWS: [&[Cap]; 5] = [
    &[
        word(1, "Esc", 1.0),
        ch(2, "1", "!"),
        ch(3, "2", "@"),
        ch(4, "3", "#"),
        ch(5, "4", "$"),
        ch(6, "5", "%"),
        ch(7, "6", "^"),
        ch(8, "7", "&"),
        ch(9, "8", "*"),
        ch(10, "9", "("),
        ch(11, "0", ")"),
        ch(12, "-", "_"),
        ch(13, "=", "+"),
        send(14, Face::Icon(DELETE), 2.0),
    ],
    &[
        word(15, "Tab", 1.5),
        letter(16, "q"),
        letter(17, "w"),
        letter(18, "e"),
        letter(19, "r"),
        letter(20, "t"),
        letter(21, "y"),
        letter(22, "u"),
        letter(23, "i"),
        letter(24, "o"),
        letter(25, "p"),
        ch(26, "[", "{"),
        ch(27, "]", "}"),
        Cap {
            width: 1.5,
            ..ch(43, "\\", "|")
        },
    ],
    &[
        Cap {
            code: 58,
            face: Face::Word("Caps"),
            does: Does::Caps,
            width: 1.75,
        },
        letter(30, "a"),
        letter(31, "s"),
        letter(32, "d"),
        letter(33, "f"),
        letter(34, "g"),
        letter(35, "h"),
        letter(36, "j"),
        letter(37, "k"),
        letter(38, "l"),
        ch(39, ";", ":"),
        ch(40, "'", "\""),
        send(28, Face::Icon(CORNER_DOWN_LEFT), 2.25),
    ],
    &[
        held(Modifier::Shift, Face::Icon(ARROW_BIG_UP), 2.25),
        letter(44, "z"),
        letter(45, "x"),
        letter(46, "c"),
        letter(47, "v"),
        letter(48, "b"),
        letter(49, "n"),
        letter(50, "m"),
        ch(51, ",", "<"),
        ch(52, ".", ">"),
        ch(53, "/", "?"),
        held(Modifier::Shift, Face::Icon(ARROW_BIG_UP), 1.75),
        send(103, Face::Icon(ARROW_UP), 1.0),
    ],
    &[
        held(Modifier::Ctrl, Face::Word("Ctrl"), 1.25),
        held(Modifier::Super, Face::Word("Super"), 1.25),
        held(Modifier::Alt, Face::Word("Alt"), 1.25),
        word(57, "", 6.25),
        ch(41, "`", "~"),
        word(111, "Del", 1.0),
        send(105, Face::Icon(ARROW_LEFT), 1.0),
        send(108, Face::Icon(ARROW_DOWN), 1.0),
        send(106, Face::Icon(ARROW_RIGHT), 1.0),
    ],
];

/// Where the modifiers and Caps Lock stand, followed by what the keys show.
#[derive(Clone, Copy)]
pub struct Board {
    latches: Signal<[Latch; 4]>,
    caps: Signal<bool>,
}

/// The virtual keyboard, once made, and when it was: its keys are timed
/// from then.
struct Sender {
    keyboard: ZwpVirtualKeyboardV1,
    since: Instant,
}

thread_local! {
    /// `None` until the first key, and if the compositor cannot take one.
    static SENDER: RefCell<Option<Sender>> = const { RefCell::new(None) };
}

impl Board {
    pub fn new() -> Self {
        Board {
            latches: signal([Latch::Up; 4]),
            caps: signal(false),
        }
    }

    /// How far a modifier is down, followed.
    pub fn latch(self, m: Modifier) -> Latch {
        self.latches.with(|l| l[m.index()])
    }

    /// Whether a key shows what Shift makes of it, followed.
    pub fn shifted(self, face: Face) -> bool {
        let shift = self.latch(Modifier::Shift) != Latch::Up;
        match face {
            Face::Letter(_) => shift != self.caps.get(),
            _ => shift,
        }
    }

    pub fn caps(self) -> bool {
        self.caps.get()
    }

    /// A key that sends its code went down.
    pub fn press(self, cap: &Cap) {
        match cap.does {
            Does::Send => key(cap.code, true),
            Does::Caps => {
                key(cap.code, true);
                self.caps.update(|c| *c = !*c);
            }
            Does::Hold(m) => self.turn(m),
        }
    }

    /// A key that sends its code came up; the modifiers held for it alone
    /// come up after it.
    pub fn release(self, cap: &Cap) {
        if let Does::Hold(_) = cap.does {
            return;
        }
        key(cap.code, false);
        for m in MODIFIERS {
            if self.latch(m) == Latch::Once {
                key(m.code(), false);
                self.latches.update(|l| l[m.index()] = Latch::Up);
            }
        }
    }

    /// A modifier pressed: down for one key, then until pressed again,
    /// then up.
    fn turn(self, m: Modifier) {
        let next = match self.latch(m) {
            Latch::Up => {
                key(m.code(), true);
                Latch::Once
            }
            Latch::Once => Latch::Locked,
            Latch::Locked => {
                key(m.code(), false);
                Latch::Up
            }
        };
        self.latches.update(|l| l[m.index()] = next);
    }

    /// Lets go of every modifier still down, as the keyboard goes away,
    /// so that none stays held in the window that has the keys.
    pub fn let_go(self) {
        for m in MODIFIERS {
            if self.latch(m) != Latch::Up {
                key(m.code(), false);
            }
        }
        self.latches.set([Latch::Up; 4]);
    }
}

/// Which icon Shift shows: an arrow, filled in while it is locked.
pub fn shift_icon(latch: Latch) -> Icon {
    match latch {
        Latch::Locked => ARROW_BIG_UP_DASH,
        _ => ARROW_BIG_UP,
    }
}

/// Sends one key going down or up, making the virtual keyboard first if
/// there is none yet.
fn key(code: u32, down: bool) {
    SENDER.with(|s| {
        let mut s = s.borrow_mut();
        if s.is_none() {
            *s = make();
        }
        let Some(sender) = s.as_ref() else { return };
        let time = sender.since.elapsed().as_millis() as u32;
        sender.keyboard.key(time, code, u32::from(down));
    });
}

/// The virtual keyboard, on a seat of its own whose events are nobody's,
/// told its keymap; `None` where the compositor has no virtual-keyboard-v1.
fn make() -> Option<Sender> {
    let Some(manager) = bind::<ZwpVirtualKeyboardManagerV1>(1) else {
        log::warn!("the compositor has no virtual-keyboard-v1: no key can be sent");
        return None;
    };
    let seat = bind::<WlSeat>(1)?;
    Scope::root().run(|| listen(&seat, |_| {}));
    let keyboard = manager.create_virtual_keyboard(&seat);
    match keymap() {
        Ok((file, size)) => keyboard.keymap(KeymapFormat::XkbV1, file.as_fd(), size),
        Err(e) => {
            log::warn!("the keyboard's keymap: {e}");
            return None;
        }
    }
    Some(Sender {
        keyboard,
        since: Instant::now(),
    })
}

/// The American layout's keymap, as text in a file in memory, and its
/// size with the NUL that ends it.
fn keymap() -> std::io::Result<(OwnedFd, u32)> {
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let keymap = xkb::Keymap::new_from_names(
        &context,
        "",
        "",
        "us",
        "",
        None,
        xkb::KEYMAP_COMPILE_NO_FLAGS,
    )
    .ok_or_else(|| std::io::Error::other("xkbcommon could not make the American layout"))?;
    let mut text = keymap
        .get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1)
        .into_bytes();
    text.push(0);
    // SAFETY: memfd_create takes a NUL-ended name and returns a new fd or -1.
    let fd = unsafe { libc::memfd_create(c"oriel-osk-keymap".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the fd was just made and is nobody else's.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    std::fs::File::from(fd.try_clone()?).write_all(&text)?;
    Ok((fd, text.len() as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_as_wide_as_each_other() {
        for (i, row) in ROWS.iter().enumerate() {
            let width: f32 = row.iter().map(|c| c.width).sum();
            assert!((width - ROW_WIDTH).abs() < 1e-4, "row {i} is {width} wide");
        }
    }

    #[test]
    fn no_code_is_on_two_keys_but_shift() {
        let mut seen = std::collections::HashSet::new();
        for cap in ROWS.iter().flat_map(|r| r.iter()) {
            if matches!(cap.does, Does::Hold(Modifier::Shift)) {
                continue;
            }
            assert!(seen.insert(cap.code), "code {} twice", cap.code);
        }
    }

    #[test]
    fn the_keymap_is_written() {
        let (_, size) = keymap().expect("a keymap");
        assert!(size > 1000);
    }
}
