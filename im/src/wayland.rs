//! What the compositor says, handed to the [`App`].

use std::os::fd::AsFd;

use protocols::input_method_v2::client::{
    Event as Method, zwp_input_method_keyboard_grab_v2 as grab, zwp_input_method_v2 as method,
};
use protocols::wayland::client::{Event as Core, wl_pointer, wl_seat, wl_surface};
use protocols::wayland::wl_keyboard::{KeyState, KeymapFormat};
use protocols::wayland::wl_pointer::{Axis, ButtonState};
use protocols::wayland::wl_seat::Capability;
use wire::{ConnectionError, RawEvent};

use crate::app::{App, Field};
use crate::keys::Keys;
use crate::{memfd, read_keymap};

impl App<'_> {
    /// Goes through one thing the compositor said. What is not needed
    /// (the formats of `wl_shm`, where the panel is put) is let be.
    pub fn heard(&mut self, raw: &RawEvent) -> Result<(), ConnectionError> {
        if let Some(event) = Method::decode(raw)? {
            match event {
                Method::ZwpInputMethodV2(_, event) => self.method_said(event),
                Method::ZwpInputMethodKeyboardGrabV2(_, event) => self.grab_said(event),
                _ => {}
            }
        } else if let Some(event) = Core::decode(raw)? {
            match event {
                Core::WlSeat(_, wl_seat::Event::Capabilities { capabilities }) => {
                    self.set_pointer(capabilities.contains(Capability::POINTER));
                }
                Core::WlPointer(_, event) => self.pointer_said(event),
                Core::WlSurface(_, wl_surface::Event::PreferredBufferScale { factor }) => {
                    self.scale = factor.max(1);
                    self.draw();
                }
                // Each buffer is drawn once: let go of, it is done with.
                Core::WlBuffer(buffer, _release) => buffer.destroy(),
                _ => {}
            }
        }
        Ok(())
    }

    fn method_said(&mut self, event: method::Event) {
        use method::Event;
        match event {
            Event::Activate => {
                self.will = Field {
                    active: true,
                    purpose: None,
                }
            }
            Event::Deactivate => self.will.active = false,
            Event::ContentType { purpose, .. } => self.will.purpose = Some(purpose),
            Event::Done => self.done(),
            Event::Unavailable => self.unavailable = true,
            _ => {}
        }
    }

    fn grab_said(&mut self, event: grab::Event) {
        use grab::Event;
        match event {
            Event::Keymap { format, fd, size } => {
                if format != KeymapFormat::XkbV1 {
                    return;
                }
                let keys = read_keymap(fd, size).ok().and_then(Keys::new);
                let Some(keys) = keys else {
                    eprintln!("oriel-im: the compositor's keymap is of no use");
                    return;
                };
                // The keys that go past are read with the same keymap.
                match memfd(&keys.raw) {
                    Ok(file) => {
                        let size = keys.raw.len() as u32;
                        self.keyboard
                            .keymap(KeymapFormat::XkbV1, file.as_fd(), size);
                    }
                    Err(err) => eprintln!("oriel-im: no keymap for the virtual keyboard: {err}"),
                }
                self.keys = Some(keys);
            }
            Event::Key {
                time, key, state, ..
            } => self.key(time, key, state == KeyState::Pressed),
            Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(keys) = &mut self.keys {
                    keys.set_modifiers(mods_depressed, mods_latched, mods_locked, group);
                    self.keyboard
                        .modifiers(mods_depressed, mods_latched, mods_locked, group);
                }
            }
            Event::RepeatInfo { rate, delay } => {
                self.repeat.rate = rate;
                self.repeat.delay = delay;
            }
        }
    }

    fn pointer_said(&mut self, event: wl_pointer::Event) {
        use wl_pointer::Event;
        match event {
            Event::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
            } => self.pointer_entered(serial, &surface, (surface_x.to_f64(), surface_y.to_f64())),
            Event::Leave { .. } => self.pointer_moved(None),
            Event::Motion {
                surface_x,
                surface_y,
                ..
            } => self.pointer_moved(Some((surface_x.to_f64(), surface_y.to_f64()))),
            Event::Button {
                button,
                state: ButtonState::Pressed,
                ..
            } => self.clicked(button),
            Event::Axis {
                axis: Axis::VerticalScroll,
                value,
                ..
            } => self.scrolled(value.to_f64()),
            _ => {}
        }
    }
}
