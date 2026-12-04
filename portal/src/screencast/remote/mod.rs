//! What a program does to the desktop through the portal's
//! `RemoteDesktop`: remote help and remote desktop programs, which press
//! keys and move the pointer as though the user did, and usually see the
//! screens too, through the same session (which is why this is a part of
//! `screencast`: the sessions are the same).
//!
//! Each thing the program does is one request on oriel's socket, the ones
//! tests and scripts use, which go the way the user's own keys and mouse
//! go. Where the pointer or a finger is put on a screen or a window
//! shown to the program, it is said from the corner of that, and put
//! where that is on the desktop now.
//!
//! A program may instead be handed a socket of libei's to send it all
//! over ([`eis`]); what comes over that is done the same way, with its
//! places on the desktop itself.
//!
//! What the program holds down is kept, so that when the session ends
//! nothing is left held: a key held by a program that went away would
//! go on typing.

pub mod bus;
pub mod eis;

use std::collections::BTreeSet;

use serde_json::{Value, json};

/// The kinds of device a program may be let have.
pub const KEYBOARD: u32 = 1;
pub const POINTER: u32 = 2;
pub const TOUCHSCREEN: u32 = 4;
pub const DEVICE_TYPES: u32 = KEYBOARD | POINTER | TOUCHSCREEN;

/// The names the interface is told the devices by.
pub fn device_names(devices: u32) -> Vec<&'static str> {
    let names = [
        (KEYBOARD, "keyboard"),
        (POINTER, "pointer"),
        (TOUCHSCREEN, "touchscreen"),
    ];
    let had = names
        .into_iter()
        .filter(|(device, _)| devices & device != 0);
    had.map(|(_, name)| name).collect()
}

/// What a program does, as the portal tells it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    /// The pointer moved by so much.
    Motion {
        dx: f64,
        dy: f64,
    },
    /// The pointer put at a place on what a stream shows, or on the
    /// desktop itself without one.
    MotionAbsolute {
        stream: Option<u32>,
        x: f64,
        y: f64,
    },
    /// A button, by its evdev code.
    Button {
        button: u32,
        pressed: bool,
    },
    /// Scrolled smoothly by so much; `finish` when it is over, as when
    /// fingers are lifted.
    Axis {
        dx: f64,
        dy: f64,
        finish: bool,
    },
    /// A wheel turned by so many 120ths of a step, sideways and down.
    Wheel {
        h: i32,
        v: i32,
    },
    /// A key, by its evdev code.
    Keycode {
        code: u32,
        pressed: bool,
    },
    /// The key that types a symbol, in the layout in use.
    Keysym {
        keysym: u32,
        pressed: bool,
    },
    /// A finger, by its slot, down at a place on what a stream shows, or
    /// on the desktop.
    TouchDown {
        stream: Option<u32>,
        slot: u32,
        x: f64,
        y: f64,
    },
    TouchMotion {
        stream: Option<u32>,
        slot: u32,
        x: f64,
        y: f64,
    },
    TouchUp {
        slot: u32,
    },
}

impl Input {
    /// Which kind of device it takes.
    pub fn device(&self) -> u32 {
        match self {
            Input::Keycode { .. } | Input::Keysym { .. } => KEYBOARD,
            Input::TouchDown { .. } | Input::TouchMotion { .. } | Input::TouchUp { .. } => {
                TOUCHSCREEN
            }
            _ => POINTER,
        }
    }

    /// The stream it is put on a place of, if it is.
    pub fn stream(&self) -> Option<u32> {
        match *self {
            Input::MotionAbsolute { stream, .. }
            | Input::TouchDown { stream, .. }
            | Input::TouchMotion { stream, .. } => stream,
            _ => None,
        }
    }

    /// What oriel is asked to do it, with where the stream it is on is
    /// on the desktop (`[x, y, width, height]`), if it is on one: a
    /// place off it is taken to its edge. A place on no stream is one on
    /// the desktop, which oriel keeps on a screen itself.
    pub fn request(&self, rect: Option<[i32; 4]>) -> Value {
        let place = |x: f64, y: f64| {
            let Some([left, top, width, height]) = rect else {
                return (x, y);
            };
            let x = x.clamp(0.0, f64::from(width.max(1)) - 0.01);
            let y = y.clamp(0.0, f64::from(height.max(1)) - 0.01);
            (f64::from(left) + x, f64::from(top) + y)
        };
        match *self {
            Input::Motion { dx, dy } => json!({"do": "pointer-by", "dx": dx, "dy": dy}),
            Input::MotionAbsolute { x, y, .. } => {
                let (x, y) = place(x, y);
                json!({"do": "pointer-move", "x": x, "y": y})
            }
            Input::Button { button, pressed } => {
                json!({"do": "pointer-button", "button": button, "pressed": pressed})
            }
            Input::Axis { dx, dy, finish } => json!({
                "do": "scroll", "dx": dx, "dy": dy, "source": "finger", "stop": finish,
            }),
            Input::Wheel { h, v } => json!({"do": "scroll", "source": "wheel", "steps": [h, v]}),
            Input::Keycode { code, pressed } => {
                json!({"do": "key", "key": code, "pressed": pressed})
            }
            Input::Keysym { keysym, pressed } => {
                json!({"do": "key", "keysym": keysym, "pressed": pressed})
            }
            Input::TouchDown { slot, x, y, .. } => {
                let (x, y) = place(x, y);
                json!({"do": "touch-down", "finger": slot, "x": x, "y": y})
            }
            Input::TouchMotion { slot, x, y, .. } => {
                let (x, y) = place(x, y);
                json!({"do": "touch-motion", "finger": slot, "x": x, "y": y})
            }
            Input::TouchUp { slot } => json!({"do": "touch-up", "finger": slot}),
        }
    }
}

/// What a program holds down.
#[derive(Debug, Default)]
pub struct Held {
    codes: BTreeSet<u32>,
    keysyms: BTreeSet<u32>,
    buttons: BTreeSet<u32>,
    fingers: BTreeSet<u32>,
}

impl Held {
    /// Keeps what was done, once oriel did it.
    pub fn note(&mut self, input: &Input) {
        let keep = |set: &mut BTreeSet<u32>, what, held| {
            if held {
                set.insert(what);
            } else {
                set.remove(&what);
            }
        };
        match *input {
            Input::Keycode { code, pressed } => keep(&mut self.codes, code, pressed),
            Input::Keysym { keysym, pressed } => keep(&mut self.keysyms, keysym, pressed),
            Input::Button { button, pressed } => keep(&mut self.buttons, button, pressed),
            Input::TouchDown { slot, .. } => keep(&mut self.fingers, slot, true),
            Input::TouchUp { slot } => keep(&mut self.fingers, slot, false),
            _ => {}
        }
    }

    /// What lets go of all of it, which is then held no more.
    pub fn release(&mut self) -> Vec<Input> {
        let codes = std::mem::take(&mut self.codes).into_iter();
        let keysyms = std::mem::take(&mut self.keysyms).into_iter();
        let buttons = std::mem::take(&mut self.buttons).into_iter();
        let fingers = std::mem::take(&mut self.fingers).into_iter();
        let codes = codes.map(|code| Input::Keycode {
            code,
            pressed: false,
        });
        let keysyms = keysyms.map(|keysym| Input::Keysym {
            keysym,
            pressed: false,
        });
        let buttons = buttons.map(|button| Input::Button {
            button,
            pressed: false,
        });
        let fingers = fingers.map(|slot| Input::TouchUp { slot });
        codes.chain(keysyms).chain(buttons).chain(fingers).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_on_a_stream_is_one_on_the_desktop_and_on_it() {
        let rect = Some([320, 0, 160, 120]);
        let put = Input::MotionAbsolute {
            stream: Some(42),
            x: 10.0,
            y: 20.5,
        };
        assert_eq!(
            put.request(rect),
            json!({"do": "pointer-move", "x": 330.0, "y": 20.5})
        );
        let off = Input::TouchDown {
            stream: Some(42),
            slot: 1,
            x: -5.0,
            y: 500.0,
        };
        assert_eq!(
            off.request(rect),
            json!({"do": "touch-down", "finger": 1, "x": 320.0, "y": 119.99})
        );
        // On no stream, a place on the desktop as it is.
        let put = Input::MotionAbsolute {
            stream: None,
            x: -3.0,
            y: 20.5,
        };
        assert_eq!(
            put.request(None),
            json!({"do": "pointer-move", "x": -3.0, "y": 20.5})
        );
    }

    #[test]
    fn what_is_held_is_let_go_of_once() {
        let mut held = Held::default();
        held.note(&Input::Keycode {
            code: 29,
            pressed: true,
        });
        held.note(&Input::Keycode {
            code: 30,
            pressed: true,
        });
        held.note(&Input::Keycode {
            code: 30,
            pressed: false,
        });
        held.note(&Input::Button {
            button: 272,
            pressed: true,
        });
        held.note(&Input::TouchDown {
            stream: None,
            slot: 0,
            x: 0.0,
            y: 0.0,
        });
        assert_eq!(
            held.release(),
            [
                Input::Keycode {
                    code: 29,
                    pressed: false
                },
                Input::Button {
                    button: 272,
                    pressed: false
                },
                Input::TouchUp { slot: 0 },
            ]
        );
        assert_eq!(held.release(), []);
    }
}
