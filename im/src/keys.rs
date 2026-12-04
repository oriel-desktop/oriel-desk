//! What the keys of the keyboard mean, read with the keymap the
//! compositor hands the grab.

use xkbcommon::xkb;

use crate::rime::mask;

pub struct Keys {
    /// The keymap as it was given, NUL included, to give the virtual
    /// keyboard the same one.
    pub raw: Vec<u8>,
    keymap: xkb::Keymap,
    state: xkb::State,
}

impl Keys {
    pub fn new(raw: Vec<u8>) -> Option<Keys> {
        let text = raw.split(|&byte| byte == 0).next().unwrap_or_default();
        let text = String::from_utf8(text.to_vec()).ok()?;
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_string(
            &context,
            text,
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )?;
        let state = xkb::State::new(&keymap);
        Some(Keys { raw, keymap, state })
    }

    /// The modifiers stand as the compositor says; it works them out from
    /// the keys, so they are never worked out here.
    pub fn set_modifiers(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        self.state
            .update_mask(depressed, latched, locked, 0, 0, group);
    }

    /// The keysym of a key, by its evdev code, with the modifiers as
    /// they stand.
    pub fn keysym(&self, key: u32) -> u32 {
        self.state.key_get_one_sym(xkb::Keycode::new(key + 8)).raw()
    }

    /// Whether a key held down types again and again.
    pub fn repeats(&self, key: u32) -> bool {
        self.keymap.key_repeats(xkb::Keycode::new(key + 8))
    }

    /// The modifiers held, as librime is told of them.
    pub fn mask(&self) -> u32 {
        let names = [
            (xkb::MOD_NAME_SHIFT, mask::SHIFT),
            (xkb::MOD_NAME_CAPS, mask::LOCK),
            (xkb::MOD_NAME_CTRL, mask::CONTROL),
            (xkb::MOD_NAME_ALT, mask::ALT),
            (xkb::MOD_NAME_LOGO, mask::SUPER),
        ];
        let active = |name| {
            self.state
                .mod_name_is_active(name, xkb::STATE_MODS_EFFECTIVE)
        };
        let held = names.into_iter().filter(|(name, _)| active(*name));
        held.fold(0, |mask, (_, bit)| mask | bit)
    }
}
