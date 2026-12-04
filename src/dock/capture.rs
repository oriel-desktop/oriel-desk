//! A window's picture as it is now, for its card among the windows of an
//! application (`super::peek`): captured over `ext-image-copy-capture-v1`
//! on oriel-ui's own connection, the compositor drawing it straight into
//! one of two dmabufs made here, which an `ExternalTexture` shows in turn,
//! one written while the other shows. Nothing is copied on this side, and
//! nothing is asked for while the card cannot be seen.
//!
//! The protocol knows a window by its handle from
//! `ext-foreign-toplevel-list-v1`, which is followed from the first
//! capture on; the compositor's socket tells each window's `identifier`,
//! which is what the handle is found by.

use std::cell::{Cell, RefCell};
use std::os::fd::AsFd;
use std::rc::Rc;

use oriel_ui::wayland::protocols::ext_foreign_toplevel_list_v1::client::{
    ext_foreign_toplevel_handle_v1::{self as handle, ExtForeignToplevelHandleV1},
    ext_foreign_toplevel_list_v1::{self as list, ExtForeignToplevelListV1},
};
use oriel_ui::wayland::protocols::ext_image_capture_source_v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
};
use oriel_ui::wayland::protocols::ext_image_copy_capture_v1::client::{
    ext_image_copy_capture_frame_v1::{self as frame, ExtImageCopyCaptureFrameV1},
    ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1,
    ext_image_copy_capture_session_v1::{self as session, ExtImageCopyCaptureSessionV1},
};
use oriel_ui::wayland::protocols::ext_image_copy_capture_v1::{
    ext_image_copy_capture_frame_v1::FailureReason, ext_image_copy_capture_manager_v1::Options,
};
use oriel_ui::wayland::protocols::linux_dmabuf::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1;
use oriel_ui::wayland::protocols::linux_dmabuf::zwp_linux_buffer_params_v1::Flags;
use oriel_ui::wayland::protocols::wayland::client::wl_buffer::WlBuffer;
use oriel_ui::wayland::{Listener, bind, listen_as};
use oriel_ui::*;

/// What captures are made with, bound once for the thread.
struct Globals {
    sources: ExtForeignToplevelImageCaptureSourceManagerV1,
    capture: ExtImageCopyCaptureManagerV1,
    dmabuf: ZwpLinuxDmabufV1,
    /// The windows the list has told of, with what each is called.
    handles: Signal<Vec<(String, ExtForeignToplevelHandleV1)>>,
}

thread_local! {
    static GLOBALS: RefCell<Option<Rc<Globals>>> = const { RefCell::new(None) };
}

/// The globals, bound the first time they are wanted; `None`, said once
/// in the log, where the compositor lacks one.
fn globals() -> Option<Rc<Globals>> {
    thread_local! {
        static SAID: Cell<bool> = const { Cell::new(false) };
    }
    if let Some(g) = GLOBALS.with(|g| g.borrow().clone()) {
        return Some(g);
    }
    let made = Scope::root().run(make);
    if made.is_none() && !SAID.with(|s| s.replace(true)) {
        log::warn!("the compositor cannot capture windows: their cards have no picture");
    }
    let made = Rc::new(made?);
    GLOBALS.with(|g| *g.borrow_mut() = Some(made.clone()));
    Some(made)
}

fn make() -> Option<Globals> {
    let list: ExtForeignToplevelListV1 = bind(1)?;
    let g = Globals {
        sources: bind(1)?,
        capture: bind(1)?,
        dmabuf: bind(4)?,
        handles: signal(Vec::new()),
    };
    let handles = g.handles;
    listen_as(&list, list::decode, move |event| {
        if let list::Event::Toplevel { toplevel } = event {
            follow(toplevel, handles);
        }
    });
    Some(g)
}

/// Keeps a window's handle among `handles` from when it has said what it
/// is called until it is closed.
fn follow(
    toplevel: ExtForeignToplevelHandleV1,
    handles: Signal<Vec<(String, ExtForeignToplevelHandleV1)>>,
) {
    let me = toplevel.clone();
    let mut identifier = String::new();
    let listener: Rc<Cell<Option<Listener>>> = Rc::default();
    let stop = listener.clone();
    let l = Scope::root().run(|| {
        listen_as(&toplevel, handle::decode, move |event| match event {
            handle::Event::Identifier { identifier: id } => identifier = id,
            handle::Event::Done => {
                if !identifier.is_empty()
                    && !handles.with_untracked(|h| h.iter().any(|(_, t)| *t == me))
                {
                    handles.update(|h| h.push((identifier.clone(), me.clone())));
                }
            }
            handle::Event::Closed => {
                handles.update(|h| h.retain(|(_, t)| *t != me));
                if let Some(l) = stop.take() {
                    l.stop();
                }
                me.destroy();
            }
            _ => {}
        })
    });
    listener.set(Some(l));
}

/// The picture of the window `identifier` names, kept as it is now while
/// `wanted` says so (its card can be seen), for as long as the current
/// scope is there. It has nothing until the first comes, and nothing at
/// all where the compositor or the GPU lack what capturing needs.
pub fn live(identifier: String, wanted: impl Fn() -> bool + 'static) -> ExternalTexture {
    let tex = ExternalTexture::new();
    let scope = Scope::current();
    let said = Said {
        constraints: signal(None),
        stopped: signal(false),
        frame: signal(Told::Nothing),
    };
    spawn_local(async move {
        if let Some(g) = globals() {
            run(&g, identifier, tex, Rc::new(wanted), scope, said).await;
        }
    })
    .detach();
    tex
}

/// What a session says the buffers it copies into are to be.
#[derive(Debug, Clone, Default, PartialEq)]
struct Constraints {
    size: (u32, u32),
    formats: Vec<DmabufFormat>,
}

/// How the frame asked for went.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Told {
    Nothing,
    Ready,
    Failed(FailureReason),
}

/// What the compositor said, as signals the capture waits on.
#[derive(Clone, Copy)]
struct Said {
    /// What the buffers are to be, as last said in full.
    constraints: Signal<Option<Constraints>>,
    /// The window is gone, or cannot be captured any more.
    stopped: Signal<bool>,
    frame: Signal<Told>,
}

/// Destroys what it holds when the capture ends, however it ends.
struct Ending {
    listener: Listener,
    session: ExtImageCopyCaptureSessionV1,
    source: ExtImageCaptureSourceV1,
}

impl Drop for Ending {
    fn drop(&mut self) {
        self.listener.stop();
        self.session.destroy();
        self.source.destroy();
    }
}

struct FrameEnding(Listener, ExtImageCopyCaptureFrameV1);

impl Drop for FrameEnding {
    fn drop(&mut self) {
        self.0.stop();
        self.1.destroy();
    }
}

async fn run(
    g: &Globals,
    identifier: String,
    tex: ExternalTexture,
    wanted: Rc<dyn Fn() -> bool>,
    scope: Scope,
    said: Said,
) {
    // The window's handle, which the list may tell of only after the
    // compositor's socket did.
    let handles = g.handles;
    let find = Rc::new(move || {
        handles.with(|h| {
            h.iter()
                .find(|(i, _)| *i == identifier)
                .map(|(_, t)| t.clone())
        })
    });
    let looking = find.clone();
    until(move || looking().is_some()).await;
    let Some(handle) = find() else { return };

    let source = g.sources.create_source(&handle);
    let session = g.capture.create_session(&source, Options(0));
    let mut pending = Constraints::default();
    let listener = scope.run(|| {
        listen_as(&session, session::decode, move |event| match event {
            session::Event::BufferSize { width, height } => pending.size = (width, height),
            session::Event::DmabufFormat { format, modifiers } => {
                let modifiers: Vec<u64> = modifiers
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|m| u64::from_ne_bytes(*m))
                    .collect();
                pending.formats.push(DmabufFormat::new(format, modifiers));
            }
            session::Event::Done => said.constraints.set(Some(std::mem::take(&mut pending))),
            session::Event::Stopped => said.stopped.set(true),
            _ => {}
        })
    });
    let _ending = Ending {
        listener,
        session: session.clone(),
        source,
    };

    // The buffers it copies into now, and what they were made for.
    let mut made: Option<(Scope, Constraints)> = None;
    loop {
        let now = made.as_ref().map(|(_, c)| c.clone());
        until(move || said.stopped.get() || said.constraints.with(|c| c.is_some() && *c != now))
            .await;
        if said.stopped.get_untracked() {
            return;
        }
        let Some(constraints) = said.constraints.get_untracked() else {
            return;
        };
        if let Some((old, _)) = made.take() {
            old.dispose();
        }
        let buffers = scope.run(Scope::new);
        let Some(pair) = buffers.run(|| two(g, &constraints)) else {
            buffers.dispose();
            return;
        };
        made = Some((buffers, constraints.clone()));

        let mut turn = 0;
        loop {
            let (image, buffer) = &pair[turn];
            let idle = image.idle();
            let wanted = wanted.clone();
            let same = constraints.clone();
            until(move || {
                said.stopped.get()
                    || said.constraints.with(|c| c.as_ref() != Some(&same))
                    || (idle.get() && wanted())
            })
            .await;
            if said.stopped.get_untracked()
                || said
                    .constraints
                    .with_untracked(|c| c.as_ref() != Some(&constraints))
            {
                break;
            }
            said.frame.set(Told::Nothing);
            let f = session.create_frame();
            let listener = scope.run(|| {
                listen_as(&f, frame::decode, move |event| match event {
                    frame::Event::Ready => said.frame.set(Told::Ready),
                    frame::Event::Failed { reason } => said.frame.set(Told::Failed(reason)),
                    _ => {}
                })
            });
            let _frame = FrameEnding(listener, f.clone());
            let (w, h) = constraints.size;
            f.attach_buffer(buffer);
            f.damage_buffer(0, 0, w as i32, h as i32);
            f.capture();
            until(move || said.stopped.get() || said.frame.get() != Told::Nothing).await;
            match said.frame.get_untracked() {
                Told::Ready => {
                    tex.show(image);
                    turn = 1 - turn;
                }
                // Others come, and buffers are made for them.
                Told::Failed(FailureReason::BufferConstraints) => break,
                Told::Failed(reason) => {
                    if reason != FailureReason::Stopped {
                        log::debug!("a window's picture could not be captured");
                    }
                    return;
                }
                Told::Nothing => return,
            }
        }
    }
}

/// Two buffers as `c` says, each a dmabuf of the GPU oriel-ui draws with
/// and a `wl_buffer` of it, destroyed with the current scope.
fn two(g: &Globals, c: &Constraints) -> Option<[(DmabufImage, WlBuffer); 2]> {
    let one = || {
        let image = alloc_dmabuf(c.size, &c.formats)
            .map_err(|e| log::warn!("no buffer for a window's picture: {e}"))
            .ok()?;
        let buf = image
            .dmabuf()
            .map_err(|e| log::warn!("no buffer for a window's picture: {e}"))
            .ok()?;
        let params = g.dmabuf.create_params();
        for (i, plane) in buf.planes.iter().enumerate() {
            params.add(
                plane.fd.as_fd(),
                i as u32,
                plane.offset,
                plane.stride,
                (buf.modifier >> 32) as u32,
                buf.modifier as u32,
            );
        }
        let buffer =
            params.create_immed(buf.size.0 as i32, buf.size.1 as i32, buf.fourcc, Flags(0));
        params.destroy();
        let gone = buffer.clone();
        on_cleanup(move || gone.destroy());
        Some((image, buffer))
    };
    Some([one()?, one()?])
}
