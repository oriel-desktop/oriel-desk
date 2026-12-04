//! What the input method knows and does: the text field it is told of,
//! the keys, librime, and the panel.

use std::os::fd::{AsFd, OwnedFd};
use std::time::Duration;

use protocols::cursor_shape_v1::client::{WpCursorShapeDeviceV1, WpCursorShapeManagerV1};
use protocols::cursor_shape_v1::wp_cursor_shape_device_v1::Shape;
use protocols::input_method_v2::client::{
    ZwpInputMethodKeyboardGrabV2, ZwpInputMethodManagerV2, ZwpInputMethodV2, ZwpInputPopupSurfaceV2,
};
use protocols::text_input_v3::zwp_text_input_v3::ContentPurpose;
use protocols::virtual_keyboard_v1::client::{ZwpVirtualKeyboardManagerV1, ZwpVirtualKeyboardV1};
use protocols::wayland::client::{WlBuffer, WlCompositor, WlPointer, WlSeat, WlShm, WlSurface};
use protocols::wayland::wl_shm::Format;
use tiny_skia::Rect;

use crate::config::{Colors, Config, Inline, Layout};
use crate::keys::Keys;
use crate::panel::{Panel, Target, View};
use crate::rime::{Context, Rime, Status, mask};
use crate::{memfd, set_timer, timer_count};

/// How long the notice of a switch stays.
const NOTICE: Duration = Duration::from_millis(1200);
/// How far pages are counted for the vertical panel.
const COUNTED_PAGES: usize = 20;
/// How far the wheel turns to turn a page.
const SCROLL_STEP: f64 = 10.0;
const BUTTON_LEFT: u32 = 0x110;
const BUTTON_RIGHT: u32 = 0x111;
/// The keys that go through the words offered, as X names them.
mod keysym {
    pub const LEFT: u32 = 0xff51;
    pub const UP: u32 = 0xff52;
    pub const RIGHT: u32 = 0xff53;
    pub const DOWN: u32 = 0xff54;
    pub const DELETE: u32 = 0xffff;
}

/// The globals bound at start.
pub struct Wayland {
    pub compositor: WlCompositor,
    pub shm: WlShm,
    pub seat: WlSeat,
    pub methods: ZwpInputMethodManagerV2,
    pub keyboards: ZwpVirtualKeyboardManagerV1,
    pub shapes: Option<WpCursorShapeManagerV1>,
}

/// What the compositor says of the text field, in the order it says it:
/// it holds until `done`.
#[derive(Clone, Copy, Default)]
pub struct Field {
    pub active: bool,
    /// What the field is for; a password is never composed.
    pub purpose: Option<ContentPurpose>,
}

/// The key librime is handed again while it is held.
pub struct Repeat {
    pub timer: OwnedFd,
    /// Times a second, and how long it is held before it starts, in
    /// milliseconds.
    pub rate: i32,
    pub delay: i32,
    key: Option<u32>,
}

/// The pointer, while it is over the panel.
#[derive(Default)]
pub struct Pointer {
    pub object: Option<WlPointer>,
    shape: Option<WpCursorShapeDeviceV1>,
    /// Where it is on the surface, in logical pixels.
    at: Option<(f64, f64)>,
    /// How far the wheel turned that has not turned a page yet.
    scrolled: f64,
}

/// What the panel was last drawn of; it is drawn again only when that
/// changes.
#[derive(Clone, Default, PartialEq)]
struct Drawn {
    context: Context,
    status: Status,
    pages: Option<(usize, bool)>,
    hover: Option<Target>,
    notice: bool,
    scale: i32,
}

pub struct App<'a> {
    wayland: Wayland,
    rime: &'a mut Rime,
    panel: Panel,
    config: Config,
    /// The colours of the panel, chosen anew in each field.
    colors: Colors,
    method: ZwpInputMethodV2,
    pub keyboard: ZwpVirtualKeyboardV1,
    /// The surface the panel is shown in.
    surface: WlSurface,
    _popup: ZwpInputPopupSurfaceV2,
    /// What the surface is drawn at, as the compositor would have it.
    pub scale: i32,
    /// How many times the compositor said what it knows is complete;
    /// what is asked of it names the count.
    dones: u32,
    /// What is being said of the field, and what was said up to the last
    /// `done`: `None` while the user is in no text field.
    pub will: Field,
    field: Option<Field>,
    grab: Option<ZwpInputMethodKeyboardGrabV2>,
    /// What the keys mean, once the grab has said.
    pub keys: Option<Keys>,
    /// The keys held down that librime took, whose letting go it takes
    /// too. Any other key let go of goes on to the application.
    taken: Vec<u32>,
    pub repeat: Repeat,
    pub pointer: Pointer,
    /// What is being composed, which way librime is, and how many pages
    /// there are.
    context: Context,
    status: Status,
    /// With whether there are more than that.
    pages: Option<(usize, bool)>,
    /// What the field shows of what is being composed.
    inline: String,
    /// How many words a full page has, as last seen.
    page_size: usize,
    /// Which way librime switched to, shown until the timer goes off.
    notice: Option<Status>,
    pub notice_timer: OwnedFd,
    drawn: Drawn,
    /// What may be clicked on the panel as it was last drawn.
    targets: Vec<(Rect, Target)>,
    pub unavailable: bool,
}

impl<'a> App<'a> {
    pub fn new(
        wayland: Wayland,
        rime: &'a mut Rime,
        config: Config,
        repeat: OwnedFd,
        notice: OwnedFd,
    ) -> App<'a> {
        let method = wayland.methods.get_input_method(&wayland.seat);
        let keyboard = wayland.keyboards.create_virtual_keyboard(&wayland.seat);
        let surface = wayland.compositor.create_surface();
        let popup = method.get_input_popup_surface(&surface);
        let status = rime.status();
        App {
            panel: Panel::new(config.layout, config.skin.clone()),
            colors: config.colors().clone(),
            config,
            wayland,
            rime,
            method,
            keyboard,
            surface,
            _popup: popup,
            scale: 1,
            dones: 0,
            will: Field::default(),
            field: None,
            grab: None,
            keys: None,
            taken: Vec::new(),
            repeat: Repeat {
                timer: repeat,
                rate: 25,
                delay: 600,
                key: None,
            },
            pointer: Pointer::default(),
            context: Context::default(),
            status,
            pages: None,
            inline: String::new(),
            page_size: 0,
            notice: None,
            notice_timer: notice,
            drawn: Drawn::default(),
            targets: Vec::new(),
            unavailable: false,
        }
    }

    /// Takes settings that changed: the page size has librime started
    /// again, and the rest is drawn with from now on.
    pub fn configure(&mut self, config: Config) -> Result<(), String> {
        if config == self.config {
            return Ok(());
        }
        if config.page_size != self.config.page_size {
            self.rime.set_page_size(config.page_size)?;
            self.status = self.rime.status();
        }
        self.panel.restyle(config.layout, config.skin.clone());
        self.colors = config.colors().clone();
        self.config = config;
        self.drawn = Drawn::default();
        self.show();
        Ok(())
    }

    /// Whether what is typed is composed, rather than going straight on.
    fn composing(&self) -> bool {
        let secret = [ContentPurpose::Password, ContentPurpose::Pin];
        let secret = |field: Field| field.purpose.is_some_and(|p| secret.contains(&p));
        self.field.is_some_and(|field| !secret(field))
    }

    /// The compositor has said all there is of the field.
    pub fn done(&mut self) {
        self.dones = self.dones.wrapping_add(1);
        let field = self.will.active.then_some(self.will);
        let entered = field.is_some() && self.field.is_none();
        let left = field.is_none() && self.field.is_some();
        self.field = field;
        if entered {
            // A field newly entered starts with nothing composed, in the
            // colours of the desktop as it is now.
            self.rime.clear();
            self.colors = self.config.colors().clone();
            self.grab = Some(self.method.grab_keyboard());
        }
        if left {
            if let Some(grab) = self.grab.take() {
                grab.release();
            }
            self.keys = None;
            self.taken.clear();
            self.stop_repeat();
            self.end_notice();
        }
        if !self.composing() {
            self.rime.clear();
        }
        self.show();
    }

    pub fn key(&mut self, time: u32, key: u32, pressed: bool) {
        let Some(keys) = &self.keys else {
            return;
        };
        let (keysym, held) = (keys.keysym(key), keys.mask());
        if !pressed {
            if self.repeat.key == Some(key) {
                self.stop_repeat();
            }
            // librime is told of every key let go of: Shift on its own
            // switches it between Chinese and letters, which it sees only
            // when Shift is let go.
            if self.composing() {
                self.rime.process_key(keysym, held | mask::RELEASE);
            }
            match self.taken.iter().position(|&taken| taken == key) {
                Some(index) => {
                    self.taken.swap_remove(index);
                }
                // Also a key that was held before the grab, which the
                // application saw pressed and has to see let go.
                None => self.keyboard.key(time, key, 0),
            }
        } else if self.composing() && self.press(keysym, held, false) {
            self.taken.push(key);
            self.start_repeat(key);
        } else {
            self.stop_repeat();
            self.keyboard.key(time, key, 1);
        }
        self.show();
    }

    /// A key pressed while composing, or held and pressed `again`: the
    /// arrows and Shift+Delete are taken here while there are words
    /// offered, everything else goes to librime. Returns whether it had
    /// a use.
    ///
    /// The arrows along the panel move from word to word, on to the page
    /// after or before at its ends, and the arrows across it turn the
    /// page; Shift+Delete forgets what was learned of the word marked,
    /// but not again while it is held, which would forget the next.
    fn press(&mut self, keysym: u32, held: u32, again: bool) -> bool {
        let context = self.rime.context();
        let held = held & !mask::LOCK;
        let offered = !context.candidates.is_empty();
        let (back, forth, before, after) = match self.config.layout {
            Layout::Horizontal => (keysym::LEFT, keysym::RIGHT, keysym::UP, keysym::DOWN),
            Layout::Vertical => (keysym::UP, keysym::DOWN, keysym::LEFT, keysym::RIGHT),
        };
        match keysym {
            _ if !offered => return self.rime.process_key(keysym, held),
            keysym::DELETE if held == mask::SHIFT => {
                if !again {
                    self.rime.forget(context.highlighted);
                }
            }
            _ if held != 0 => return self.rime.process_key(keysym, held),
            key if key == back => self.step(&context, true),
            key if key == forth => self.step(&context, false),
            key if key == before => self.rime.turn_page(true),
            key if key == after => self.rime.turn_page(false),
            _ => return self.rime.process_key(keysym, held),
        }
        true
    }

    /// Marks the word before or after the one marked, turning the page
    /// at either end of it; at the very ends nothing moves.
    fn step(&mut self, context: &Context, back: bool) {
        let marked = context.highlighted;
        if back && marked > 0 {
            self.rime.highlight(marked - 1);
        } else if back && context.page > 0 {
            self.rime.turn_page(true);
            let words = self.rime.context().candidates.len();
            self.rime.highlight(words.saturating_sub(1));
        } else if !back && marked + 1 < context.candidates.len() {
            self.rime.highlight(marked + 1);
        } else if !back && !context.last_page {
            self.rime.turn_page(false);
            self.rime.highlight(0);
        }
    }

    /// Takes what librime finished or is composing, and shows it in the
    /// field and in the panel; and, when librime switched, says so.
    fn show(&mut self) {
        let commit = self.rime.take_commit();
        let context = match self.composing() {
            true => self.rime.context(),
            false => Context::default(),
        };
        let (inline, cursor) = match self.config.inline {
            Inline::Candidate if !context.preview.is_empty() => {
                (context.preview.clone(), context.preview.len())
            }
            _ => (context.preedit.clone(), context.cursor),
        };
        if self.field.is_some() && (commit.is_some() || inline != self.inline) {
            if let Some(text) = commit {
                self.method.commit_string(&text);
            }
            let cursor = cursor as i32;
            self.method.set_preedit_string(&inline, cursor, cursor);
            self.method.commit(self.dones);
        }
        self.inline = inline;

        let status = self.rime.status();
        if status != self.status && self.field.is_some() && self.config.notice {
            self.notice = Some(status.clone());
            set_timer(&self.notice_timer, NOTICE, Duration::ZERO);
        }
        self.status = status;
        if context != self.context {
            self.pages = self.count_pages(&context);
        }
        self.context = context;
        if !self.context.candidates.is_empty() {
            self.notice = None;
        }
        self.draw();
    }

    /// How many pages there are, which only the vertical panel says.
    fn count_pages(&mut self, context: &Context) -> Option<(usize, bool)> {
        if self.config.layout != Layout::Vertical || context.candidates.is_empty() {
            return None;
        }
        // Only a page with one after it is surely full.
        if !context.last_page {
            self.page_size = context.candidates.len();
        }
        if context.page == 0 && context.last_page {
            return Some((1, false));
        }
        let size = self.page_size.max(1);
        let most = size * COUNTED_PAGES + 1;
        let count = self.rime.count_candidates(most);
        Some((count.min(most - 1).div_ceil(size), count >= most))
    }

    /// The notice of a switch has been shown long enough.
    pub fn end_notice(&mut self) {
        timer_count(&self.notice_timer);
        set_timer(&self.notice_timer, Duration::ZERO, Duration::ZERO);
        if self.notice.take().is_some() {
            self.draw();
        }
    }

    /// Draws the panel as things are, if that is not what it shows, or
    /// takes it away when it has nothing to show.
    pub fn draw(&mut self) {
        let hover = self.hover();
        let drawn = Drawn {
            context: self.context.clone(),
            status: self.status.clone(),
            pages: self.pages,
            hover,
            notice: self.notice.is_some(),
            scale: self.scale,
        };
        if drawn == self.drawn {
            return;
        }
        let view = match &self.notice {
            Some(status) => View::Notice(status),
            None => View::Menu {
                context: &self.context,
                status: &self.status,
                pages: self.pages,
                hover,
            },
        };
        let panel = self.panel.draw(&view, &self.colors, self.scale as u32);
        self.drawn = drawn;
        // Each buffer is drawn once, and destroyed when the compositor
        // lets it go; what is drawn next is a new one.
        let Some(panel) = panel else {
            self.targets.clear();
            self.surface.attach(None, 0, 0);
            self.surface.commit();
            return;
        };
        let buffer = match self.buffer(&panel.pixmap) {
            Ok(buffer) => buffer,
            Err(err) => return eprintln!("oriel-im: no buffer for the panel: {err}"),
        };
        // The shadow is not clicked through to the panel.
        let region = self.wayland.compositor.create_region();
        let rect = panel.panel;
        let (x, y) = (rect.x() as i32, rect.y() as i32);
        region.add(
            x,
            y,
            rect.width().ceil() as i32,
            rect.height().ceil() as i32,
        );
        self.surface.set_input_region(Some(&region));
        region.destroy();
        self.surface.attach(Some(&buffer), 0, 0);
        self.surface.set_buffer_scale(self.scale);
        self.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        self.surface.commit();
        self.targets = panel.targets;
    }

    /// A buffer of shared memory holding a picture. The picture is
    /// premultiplied RGBA, and the buffer is ARGB in the byte order of
    /// the machine, so blue and red change places.
    fn buffer(&self, pixmap: &tiny_skia::Pixmap) -> std::io::Result<WlBuffer> {
        let mut bytes = pixmap.data().to_vec();
        for pixel in bytes.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        let file = memfd(&bytes)?;
        let (width, height) = (pixmap.width() as i32, pixmap.height() as i32);
        let pool = self
            .wayland
            .shm
            .create_pool(file.as_fd(), bytes.len() as i32);
        let format = Format::Argb8888;
        let buffer = pool.create_buffer(0, width, height, width * 4, format);
        pool.destroy();
        Ok(buffer)
    }

    fn start_repeat(&mut self, key: u32) {
        let repeats = self.keys.as_ref().is_some_and(|keys| keys.repeats(key));
        if !repeats || self.repeat.rate <= 0 {
            self.stop_repeat();
            return;
        }
        self.repeat.key = Some(key);
        let interval = Duration::from_secs(1) / self.repeat.rate as u32;
        let delay = Duration::from_millis(self.repeat.delay.max(1) as u64);
        set_timer(&self.repeat.timer, delay, interval);
    }

    fn stop_repeat(&mut self) {
        self.repeat.key = None;
        set_timer(&self.repeat.timer, Duration::ZERO, Duration::ZERO);
    }

    /// The timer went off: librime is handed the key held again, once
    /// for each time it went off.
    pub fn repeat_key(&mut self) {
        let count = timer_count(&self.repeat.timer);
        let (Some(key), Some(keys)) = (self.repeat.key, &self.keys) else {
            return;
        };
        let (keysym, held) = (keys.keysym(key), keys.mask());
        // Far behind, as after the machine slept, it is not caught up.
        for _ in 0..count.min(4) {
            self.press(keysym, held, true);
        }
        self.show();
    }

    /// The seat has a pointer, or has none any more.
    pub fn set_pointer(&mut self, has: bool) {
        if has && self.pointer.object.is_none() {
            let pointer = self.wayland.seat.get_pointer();
            let shapes = self.wayland.shapes.as_ref();
            self.pointer.shape = shapes.map(|shapes| shapes.get_pointer(&pointer));
            self.pointer.object = Some(pointer);
        } else if !has && let Some(pointer) = self.pointer.object.take() {
            if let Some(shape) = self.pointer.shape.take() {
                shape.destroy();
            }
            pointer.release();
            self.pointer_moved(None);
        }
    }

    /// What the pointer is over.
    fn hover(&self) -> Option<Target> {
        let (x, y) = self.pointer.at?;
        let (x, y) = (x as f32, y as f32);
        let over = |rect: &Rect| {
            x >= rect.left() && x < rect.right() && y >= rect.top() && y < rect.bottom()
        };
        self.targets
            .iter()
            .find(|(rect, _)| over(rect))
            .map(|(_, target)| *target)
    }

    pub fn pointer_entered(&mut self, serial: u32, surface: &WlSurface, at: (f64, f64)) {
        if *surface != self.surface {
            return;
        }
        if let Some(shape) = &self.pointer.shape {
            shape.set_shape(serial, Shape::Default);
        }
        self.pointer_moved(Some(at));
    }

    /// The pointer moved over the panel, or left it.
    pub fn pointer_moved(&mut self, at: Option<(f64, f64)>) {
        self.pointer.at = at;
        self.pointer.scrolled = 0.0;
        self.draw();
    }

    /// A button was pressed over the panel: the left one takes what is
    /// under it, the right one forgets what was learned of a word.
    pub fn clicked(&mut self, button: u32) {
        match (button, self.hover()) {
            (BUTTON_LEFT, Some(Target::Candidate(index))) => self.rime.choose(index),
            (BUTTON_RIGHT, Some(Target::Candidate(index))) => self.rime.forget(index),
            (BUTTON_LEFT, Some(Target::Previous)) => self.rime.turn_page(true),
            (BUTTON_LEFT, Some(Target::Next)) => self.rime.turn_page(false),
            _ => return,
        }
        self.show();
    }

    /// The wheel turned over the panel: downward turns to the page after.
    pub fn scrolled(&mut self, by: f64) {
        if self.pointer.at.is_none() || self.context.candidates.is_empty() {
            return;
        }
        self.pointer.scrolled += by;
        if self.pointer.scrolled.abs() < SCROLL_STEP {
            return;
        }
        self.rime.turn_page(self.pointer.scrolled < 0.0);
        self.pointer.scrolled = 0.0;
        self.show();
    }
}
