//! oriel-screencast: one screen, shown to a program through PipeWire, for
//! as long as xdg-desktop-portal-oriel wants it. It is what the portal's ScreenCast
//! is answered with: the daemon asks the user which screen, starts this
//! for it, and hands the program the PipeWire node it says.
//!
//! `oriel-screencast (OUTPUT | --window IDENTIFIER) [--cursor | --cursor-apart]`:
//! the screen by the name oriel gives it, or the window by what
//! `ext-foreign-toplevel-list` calls it (its `identifier` on oriel's own
//! socket), with the cursor left out, drawn on it, or
//! told of apart for the program to draw ([`pointer`]). Once PipeWire knows
//! the node, it writes `{"node": N}` on a line of its own; it ends when
//! what it reads (standard input) is closed, when the screen goes, or
//! when something fails, saying why on standard error.
//!
//! It is a program of its own, rather than part of the daemon, because
//! PipeWire has a loop of its own, and so that a screen shown wrong takes
//! nothing else with it. That loop is the only one: what the compositor
//! says is read in it too, so all of it is on one thread.
//!
//! Pictures go from the compositor to the program without being copied
//! here. PipeWire lends the buffers ([`params`]), each made here on the
//! GPU or in shared memory and known to the compositor as well; a buffer
//! is lent to the compositor to draw the next frame in ([`screen`]), and
//! handed to PipeWire once it has. There is one frame at a time, asked
//! for no more often than the program wants pictures; the compositor
//! answers once the screen has changed. Each frame says which parts of
//! it changed ([`meta`]).

mod meta;
mod params;
mod pointer;
mod screen;

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::{Duration, Instant};

use pipewire as pw;
use protocols::wayland::client::WlBuffer;
use pw::loop_::TimerSource;
use pw::main_loop::MainLoopRc;
use pw::spa;
use pw::spa::pod::Pod;
use pw::spa::support::system::IoFlags;
use pw::spa::sys;
use pw::stream::{Stream, StreamFlags, StreamRc, StreamState};

use meta::Said;
use params::{Chosen, Modifiers, Way};
use screen::{Cursor, Source, Wayland};

/// The modifier that says nothing of how a buffer is laid out: the GPU
/// lays it out as it would without being told.
const INVALID: u64 = 0x00ff_ffff_ffff_ffff;

/// A buffer lent by PipeWire, as made here.
struct Slot {
    wayland: WlBuffer,
    size: (u32, u32),
    /// How long each of its parts is, with a picture in it.
    lengths: Vec<u32>,
    // What the buffer is goes after what knows it.
    _files: Vec<OwnedFd>,
    _gpu: Option<gbm::BufferObject<()>>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.wayland.destroy();
    }
}

/// Everything known, changed only on the loop's one thread.
struct Cast {
    wayland: Wayland,
    /// The GPU buffers are made on, by its render node.
    gpu: Option<(PathBuf, gbm::Device<File>)>,
    /// How pictures are passed on, once agreed with the program.
    way: Option<Way>,
    /// The size of the format agreed.
    size: (u32, u32),
    /// How long at least between one frame and the next.
    interval: Duration,
    /// When the next frame may be asked for.
    next: Instant,
    /// The buffers PipeWire lent, by where it keeps them.
    slots: HashMap<usize, Slot>,
    /// The program takes pictures now.
    streaming: bool,
    /// What is done with the pointer.
    cursor: Cursor,
    /// The last picture of the pointer the program was given.
    shown: u64,
    /// When the program may next be told the pointer moved, by itself.
    next_pointer: Instant,
    /// The node was told of.
    told: bool,
    sequence: u64,
    /// Why it ended, once it did.
    failed: Option<String>,
}

impl Cast {
    /// The GPU the compositor names, opened if it was not.
    fn gpu(&mut self) -> Result<&gbm::Device<File>, String> {
        let node = self.wayland.screen.constraints.device.clone();
        let node = node.ok_or("the compositor names no GPU to make buffers on")?;
        if self.gpu.as_ref().is_none_or(|(had, _)| *had != node) {
            let file = File::options().read(true).write(true).open(&node);
            let file = file.map_err(|error| format!("{}: {error}", node.display()))?;
            let device =
                gbm::Device::new(file).map_err(|error| format!("{}: {error}", node.display()))?;
            self.gpu = Some((node, device));
        }
        Ok(&self.gpu.as_ref().unwrap().1)
    }

    /// Makes a buffer on the GPU of the screen's size with one of the
    /// modifiers, and says which. [`INVALID`] among them is whatever
    /// layout the GPU takes when it is not told, which is only taken when
    /// nothing else is there to take.
    fn gpu_buffer(&mut self, modifiers: &[u64]) -> Result<(gbm::BufferObject<()>, u64), String> {
        let (width, height) = self.size;
        let told: Vec<_> = modifiers
            .iter()
            .filter(|&&modifier| modifier != INVALID)
            .collect();
        let usage = gbm::BufferObjectFlags::RENDERING;
        let format = gbm::Format::Xrgb8888;
        let gpu = self.gpu()?;
        let made = match told.is_empty() {
            true => gpu.create_buffer_object(width, height, format, usage),
            false => {
                let told = told
                    .into_iter()
                    .map(|&modifier| gbm::Modifier::from(modifier));
                gpu.create_buffer_object_with_modifiers2(width, height, format, told, usage)
            }
        };
        let made = made.map_err(|error| format!("making a buffer on the GPU: {error}"))?;
        let modifier = match modifiers.iter().all(|&modifier| modifier == INVALID) {
            true => INVALID,
            false => u64::from(made.modifier()),
        };
        Ok((made, modifier))
    }

    /// The formats offered, as the compositor last said: on the GPU if it
    /// can draw there, and in shared memory if it can copy there.
    fn offers(&self) -> Vec<Vec<u8>> {
        let constraints = &self.wayland.screen.constraints;
        let size = (constraints.width, constraints.height);
        let mut offers = Vec::new();
        if constraints.device.is_some() && !constraints.modifiers.is_empty() {
            // The layout the GPU takes untold is the last to be taken.
            let mut modifiers = constraints.modifiers.clone();
            modifiers.sort_by_key(|&modifier| modifier == INVALID);
            offers.push(params::format(size, Modifiers::Offered(&modifiers)));
        }
        if constraints.shm {
            offers.push(params::format(size, Modifiers::None));
        }
        offers
    }

    /// What is to be said to PipeWire of the format it chose: the
    /// buffers, once nothing is left to choose, or else the modifier
    /// chosen here among those the program can read.
    fn chose(&mut self, format: &Pod) -> Result<Vec<Vec<u8>>, String> {
        let mut info = spa::param::video::VideoInfoRaw::new();
        info.parse(format)
            .map_err(|error| format!("PipeWire chose a format that cannot be read: {error}"))?;
        let size = info.size();
        self.size = (size.width, size.height);
        let most = info.max_framerate();
        let a_second = match most.num {
            0 => params::MOST_A_SECOND,
            num => num
                .div_ceil(most.denom.max(1))
                .clamp(1, params::MOST_A_SECOND),
        };
        self.interval = Duration::from_secs(1) / a_second;
        self.way = None;
        let way = match params::chosen_modifiers(format.as_bytes())? {
            Chosen::None => Way::Memory,
            Chosen::One(modifier) => match self.gpu_buffer(&[modifier]) {
                Ok((buffer, _)) => Way::Gpu {
                    modifier,
                    planes: buffer.plane_count(),
                },
                Err(error) => {
                    eprintln!("{error}; shared memory, then");
                    return Ok(vec![params::format(self.size, Modifiers::None)]);
                }
            },
            Chosen::Some(modifiers) => {
                // Which of them the GPU makes buffers with is for it to
                // say: it takes the best it can.
                let offers = self.offers();
                return match self.gpu_buffer(&modifiers) {
                    Ok((_, modifier)) => {
                        let mut formats =
                            vec![params::format(self.size, Modifiers::Fixed(modifier))];
                        formats.extend(offers);
                        Ok(formats)
                    }
                    Err(error) => {
                        eprintln!("{error}; shared memory, then");
                        Ok(vec![params::format(self.size, Modifiers::None)])
                    }
                };
            }
        };
        self.way = Some(way);
        Ok(params::buffers(
            self.size,
            way,
            self.cursor == Cursor::Apart,
        ))
    }

    /// Writes where the pointer is into a buffer, when it is followed.
    ///
    /// # Safety
    ///
    /// `buffer` is one PipeWire lent the stream.
    unsafe fn tell_pointer(&mut self, buffer: *mut sys::spa_buffer) {
        if let Some(pointer) = &mut self.wayland.screen.pointer {
            self.shown = unsafe { meta::pointer(buffer, pointer, self.shown) };
            pointer.moved = false;
        }
    }

    /// Makes what PipeWire lends to be drawn into, the way agreed.
    ///
    /// # Safety
    ///
    /// `buffer` is one PipeWire just added to the stream.
    unsafe fn lent(&mut self, buffer: *mut pw::sys::pw_buffer) -> Result<(), String> {
        let way = self
            .way
            .ok_or("PipeWire lent a buffer before a format was agreed")?;
        let raw = unsafe { (*buffer).buffer };
        let datas =
            unsafe { std::slice::from_raw_parts_mut((*raw).datas, (*raw).n_datas as usize) };
        let size = self.size;
        let slot = match way {
            Way::Gpu { modifier, planes } => {
                let (object, _) = self.gpu_buffer(&[modifier])?;
                if object.plane_count() != planes || datas.len() != planes as usize {
                    return Err("buffers on the GPU are not made as before".to_owned());
                }
                let mut files = Vec::new();
                let mut planes = Vec::new();
                let mut lengths = Vec::new();
                for (plane, data) in datas.iter_mut().enumerate() {
                    let file = object
                        .fd_for_plane(plane as i32)
                        .map_err(|error| format!("sharing a buffer on the GPU: {error}"))?;
                    let (offset, stride) = (
                        object.offset(plane as i32),
                        object.stride_for_plane(plane as i32),
                    );
                    let end = rustix::fs::seek(&file, rustix::fs::SeekFrom::End(0)).unwrap_or(0);
                    fill(
                        data,
                        sys::SPA_DATA_DmaBuf,
                        &file,
                        offset,
                        stride,
                        end as u32 - offset,
                    );
                    planes.push((offset, stride));
                    lengths.push(end as u32 - offset);
                    files.push(file);
                }
                let fds: Vec<_> = files
                    .iter()
                    .zip(&planes)
                    .map(|(file, (offset, stride))| (file.as_fd(), *offset, *stride))
                    .collect();
                let wayland = self.wayland.dmabuf_buffer(&fds, modifier, size);
                Slot {
                    wayland,
                    size,
                    lengths,
                    _files: files,
                    _gpu: Some(object),
                }
            }
            Way::Memory => {
                let [data] = datas else {
                    return Err(
                        "PipeWire wants a buffer in shared memory in more than one part".to_owned(),
                    );
                };
                let stride = params::stride(size.0);
                let length = stride * size.1;
                let flags = rustix::fs::MemfdFlags::CLOEXEC;
                let file = rustix::fs::memfd_create("oriel-screencast", flags)
                    .and_then(|file| rustix::fs::ftruncate(&file, length.into()).map(|()| file))
                    .map_err(|error| format!("making a buffer in shared memory: {error}"))?;
                fill(data, sys::SPA_DATA_MemFd, &file, 0, stride, length);
                let wayland = self.wayland.shm_buffer(file.as_fd(), size, stride);
                Slot {
                    wayland,
                    size,
                    lengths: vec![length],
                    _files: vec![file],
                    _gpu: None,
                }
            }
        };
        self.slots.insert(buffer as usize, slot);
        self.wayland.flush()
    }
}

/// Says what a part of a buffer is: where in which file, and how long.
fn fill(data: &mut sys::spa_data, kind: u32, file: &OwnedFd, offset: u32, stride: u32, size: u32) {
    data.type_ = kind;
    data.flags = sys::SPA_DATA_FLAG_READABLE;
    data.fd = file.as_raw_fd().into();
    data.mapoffset = 0;
    data.maxsize = offset + size;
    data.data = std::ptr::null_mut();
    let chunk = unsafe { &mut *data.chunk };
    chunk.offset = offset;
    chunk.stride = stride as i32;
    chunk.size = size;
    chunk.flags = 0;
}

/// Now, as the compositor says when frames were shown.
fn monotonic() -> u64 {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
}

/// What the loop's callbacks share.
struct Shared {
    cast: RefCell<Cast>,
    main: &'static MainLoopRc,
    stream: OnceCell<StreamRc>,
    timer: OnceCell<TimerSource<'static>>,
}

impl Shared {
    /// Ends the loop, saying why when something failed.
    fn fail(&self, why: String) {
        self.cast.borrow_mut().failed.get_or_insert(why);
        self.main.quit();
    }

    /// Wakes the loop again after `wait`, to ask for the next frame.
    fn later(&self, wait: Duration) {
        if let Some(timer) = self.timer.get() {
            // Nothing at all would not wake it.
            let wait = wait.max(Duration::from_micros(100));
            timer.update_timer(Some(wait), None);
        }
    }

    /// Asks for the next frame, if one may be asked for now.
    fn step(&self, stream: &Stream) {
        let wait = {
            let cast = self.cast.borrow();
            let constraints = &cast.wayland.screen.constraints;
            let fits = cast.size == (constraints.width, constraints.height);
            if !cast.streaming || cast.way.is_none() || cast.wayland.drawing() || !fits {
                return;
            }
            cast.next.checked_duration_since(Instant::now())
        };
        if let Some(wait) = wait.filter(|wait| !wait.is_zero()) {
            return self.later(wait);
        }
        let buffer = unsafe { stream.dequeue_raw_buffer() };
        let mut cast = self.cast.borrow_mut();
        if buffer.is_null() {
            // The program has all of them still: one will come back.
            let interval = cast.interval;
            drop(cast);
            return self.later(interval);
        }
        let key = buffer as usize;
        let Some(slot) = cast.slots.get(&key) else {
            drop(cast);
            return self.fail("PipeWire lent a buffer it had not said of".to_owned());
        };
        if slot.size != cast.size {
            // Made for a size that is no more: a new format is coming.
            let said = Said {
                picture: Some(false),
                at: monotonic(),
                sequence: 0,
                damage: None,
                size: slot.size,
            };
            unsafe { meta::write((*buffer).buffer, &slot.lengths, &said) };
            drop(cast);
            unsafe { stream.queue_raw_buffer(buffer) };
            return;
        }
        let wayland = slot.wayland.clone();
        cast.wayland.draw(&wayland, key);
        cast.next = Instant::now() + cast.interval;
        if let Err(why) = cast.wayland.flush() {
            drop(cast);
            self.fail(why);
        }
    }

    /// Goes through what the compositor said: frames drawn go to the
    /// program, and new constraints to PipeWire.
    fn heard(&self) {
        let Some(stream) = self.stream.get() else {
            return;
        };
        let mut cast = self.cast.borrow_mut();
        if let Err(why) = cast.wayland.dispatch() {
            drop(cast);
            return self.fail(why);
        }
        if let Some(why) = cast.wayland.screen.ended.take() {
            drop(cast);
            return self.fail(why);
        }
        let drawn = std::mem::take(&mut cast.wayland.screen.drawn);
        let mut done = Vec::new();
        for drawn in drawn {
            let Some(slot) = cast.slots.get(&drawn.buffer) else {
                continue;
            };
            let buffer = drawn.buffer as *mut pw::sys::pw_buffer;
            let said = Said {
                picture: Some(drawn.ready),
                at: drawn.at.unwrap_or_else(monotonic),
                sequence: cast.sequence + 1,
                damage: Some(&drawn.damage),
                size: slot.size,
            };
            unsafe { meta::write((*buffer).buffer, &slot.lengths, &said) };
            cast.sequence += 1;
            // Where the pointer is goes with each picture.
            unsafe { cast.tell_pointer((*buffer).buffer) };
            done.push(buffer);
        }
        let changed = std::mem::take(&mut cast.wayland.screen.changed);
        let offers = changed.then(|| cast.offers());
        drop(cast);
        for buffer in done {
            unsafe { stream.queue_raw_buffer(buffer) };
        }
        if let Some(offers) = offers {
            update(stream, &offers);
        }
        self.step(stream);
        self.point(stream);
    }

    /// Tells the program the pointer moved while the screen did not: in a
    /// buffer with no picture, at most as often as pictures come.
    fn point(&self, stream: &Stream) {
        let wait = {
            let cast = self.cast.borrow();
            let moved = cast
                .wayland
                .screen
                .pointer
                .as_ref()
                .is_some_and(|pointer| pointer.moved);
            if !moved || !cast.streaming || cast.way.is_none() {
                return;
            }
            cast.next_pointer.checked_duration_since(Instant::now())
        };
        if let Some(wait) = wait.filter(|wait| !wait.is_zero()) {
            return self.later(wait);
        }
        let buffer = unsafe { stream.dequeue_raw_buffer() };
        let mut cast = self.cast.borrow_mut();
        let interval = cast.interval;
        if buffer.is_null() {
            drop(cast);
            return self.later(interval);
        }
        let Some(slot) = cast.slots.get(&(buffer as usize)) else {
            drop(cast);
            return self.fail("PipeWire lent a buffer it had not said of".to_owned());
        };
        let said = Said {
            picture: None,
            at: monotonic(),
            sequence: cast.sequence + 1,
            damage: None,
            size: slot.size,
        };
        unsafe { meta::write((*buffer).buffer, &slot.lengths, &said) };
        cast.sequence += 1;
        cast.next_pointer = Instant::now() + interval;
        unsafe { cast.tell_pointer((*buffer).buffer) };
        drop(cast);
        unsafe { stream.queue_raw_buffer(buffer) };
    }
}

/// Tells PipeWire anew what it is to agree on.
fn update(stream: &Stream, params: &[Vec<u8>]) {
    let mut pods: Vec<&Pod> = params
        .iter()
        .map(|bytes| Pod::from_bytes(bytes).expect("written whole"))
        .collect();
    if let Err(error) = stream.update_params(&mut pods) {
        eprintln!("PipeWire is not told what changed: {error}");
    }
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (mut source, mut cursor, mut wrong) = (None, Cursor::Hidden, false);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--cursor" => cursor = Cursor::Drawn,
            "--cursor-apart" => cursor = Cursor::Apart,
            "--window" if source.is_none() => match args.next() {
                Some(identifier) => source = Some(Source::Window(identifier)),
                None => wrong = true,
            },
            _ if source.is_none() && !arg.starts_with('-') => source = Some(Source::Output(arg)),
            _ => wrong = true,
        }
    }
    let Some(source) = source.filter(|_| !wrong) else {
        eprintln!(
            "usage: oriel-screencast (OUTPUT | --window IDENTIFIER) [--cursor | --cursor-apart]"
        );
        return ExitCode::from(2);
    };
    match run(&source, cursor) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("oriel-screencast: {source}: {why}");
            ExitCode::FAILURE
        }
    }
}

fn run(source: &Source, cursor: Cursor) -> Result<(), String> {
    let wayland = Wayland::new(source, cursor)?;
    let wayland_fd =
        rustix::io::dup(wayland.socket()).map_err(|error| format!("the compositor: {error}"))?;

    pw::init();
    let failed = |error: pw::Error| format!("PipeWire: {error}");
    // The loop lasts as long as the program, and what is added to it
    // with it.
    let main: &'static MainLoopRc = Box::leak(Box::new(MainLoopRc::new(None).map_err(failed)?));
    let context = pw::context::ContextRc::new(main, None).map_err(failed)?;
    let core = context.connect_rc(None).map_err(failed)?;

    let shared = Rc::new(Shared {
        cast: RefCell::new(Cast {
            wayland,
            gpu: None,
            way: None,
            size: (0, 0),
            interval: Duration::from_secs(1) / params::MOST_A_SECOND,
            next: Instant::now(),
            slots: HashMap::new(),
            streaming: false,
            cursor,
            shown: 0,
            next_pointer: Instant::now(),
            told: false,
            sequence: 0,
            failed: None,
        }),
        main,
        stream: OnceCell::new(),
        timer: OnceCell::new(),
    });

    let on_error = shared.clone();
    let _core_listener = core
        .add_listener_local()
        .error(move |id, _, _, message| {
            if id == pw::core::PW_ID_CORE {
                on_error.fail(format!("PipeWire: {message}"));
            }
        })
        .register();

    let properties = pw::properties::properties! {
        *pw::keys::MEDIA_CLASS => "Video/Source",
        *pw::keys::NODE_NAME => "oriel-screencast",
        *pw::keys::NODE_DESCRIPTION => format!("oriel: {source}"),
    };
    let stream = StreamRc::new(core, "oriel-screencast", properties).map_err(failed)?;

    let (on_state, on_param, on_add, on_remove) = (
        shared.clone(),
        shared.clone(),
        shared.clone(),
        shared.clone(),
    );
    let _listener = stream
        .add_local_listener::<()>()
        .state_changed(move |stream, _, _, state| {
            let mut cast = on_state.cast.borrow_mut();
            cast.streaming = matches!(state, StreamState::Streaming);
            match state {
                StreamState::Paused if !cast.told => {
                    cast.told = true;
                    let mut out = std::io::stdout();
                    let line = serde_json::json!({"node": stream.node_id()});
                    if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
                        drop(cast);
                        on_state.main.quit();
                    }
                }
                StreamState::Streaming => {
                    drop(cast);
                    on_state.step(stream);
                }
                StreamState::Error(why) => {
                    drop(cast);
                    on_state.fail(format!("PipeWire: {why}"));
                }
                _ => {}
            }
        })
        .param_changed(move |stream, _, id, format| {
            if id != spa::param::ParamType::Format.as_raw() {
                return;
            }
            let Some(format) = format else {
                on_param.cast.borrow_mut().way = None;
                return;
            };
            let answer = on_param.cast.borrow_mut().chose(format);
            match answer {
                Ok(params) => update(stream, &params),
                Err(why) => eprintln!("{why}"),
            }
        })
        .add_buffer(move |_, _, buffer| {
            let lent = unsafe { on_add.cast.borrow_mut().lent(buffer) };
            if let Err(why) = lent {
                on_add.fail(why);
            }
        })
        .remove_buffer(move |_, _, buffer| {
            let mut cast = on_remove.cast.borrow_mut();
            cast.wayland.forget(buffer as usize);
            cast.slots.remove(&(buffer as usize));
        })
        .register()
        .map_err(failed)?;

    let offers = shared.cast.borrow().offers();
    if offers.is_empty() {
        return Err("the compositor can draw the screen into nothing PipeWire takes".to_owned());
    }
    let mut pods: Vec<&Pod> = offers
        .iter()
        .map(|bytes| Pod::from_bytes(bytes).expect("written whole"))
        .collect();
    stream
        .connect(
            spa::utils::Direction::Output,
            None,
            StreamFlags::DRIVER | StreamFlags::ALLOC_BUFFERS,
            &mut pods,
        )
        .map_err(failed)?;
    let _ = shared.stream.set(stream);

    let on_timer = shared.clone();
    let timer = main.loop_().add_timer(move |_| {
        if let Some(stream) = on_timer.stream.get() {
            on_timer.step(stream);
            on_timer.point(stream);
        }
    });
    let _ = shared.timer.set(timer);
    let on_wayland = shared.clone();
    let _wayland = main
        .loop_()
        .add_io(wayland_fd, IoFlags::IN, move |_| on_wayland.heard());
    // Standard input closed is the daemon saying it is over.
    let on_input = shared.clone();
    let _input = main
        .loop_()
        .add_io(std::io::stdin(), IoFlags::IN, move |input| {
            let mut bytes = [0u8; 64];
            if !matches!(rustix::io::read(input.as_fd(), &mut bytes), Ok(n) if n > 0) {
                on_input.main.quit();
            }
        });

    main.run();
    let failed = shared.cast.borrow_mut().failed.take();
    match failed {
        Some(why) => Err(why),
        None => Ok(()),
    }
}
