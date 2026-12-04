//! The ways out of the session, a page of the quick settings behind its
//! power button: a round button each for putting the machine to sleep,
//! starting it anew, switching it off and logging out.
//!
//! Sleep is taken at once. The others are asked about once more, in a
//! card that says what becomes of the windows still open, with a button
//! to go back and one to go on; that one is faint and does nothing for a
//! moment after it shows, so a double click does not go through. Logging
//! out asks every window to close and leaves the compositor, which ends
//! the session, once none is left; a window may first ask whether to
//! keep what was not saved, and so stay. While it waits the card says so
//! and lists the windows left, a press on one bringing it forward to be
//! answered, with the way to leave at once and the way to stay; the
//! quick settings open on it again until it is over.

use std::cell::OnceCell;
use std::process::{Command, Stdio};
use std::time::Duration;

use oriel_ui::*;
use oriel_ui_lucide::{Icon, LOG_OUT, MOON, POWER, ROTATE_CW, icon};
use oriel_ui_widgets::button;

use crate::compositor::{self, Win, windows};
use crate::lang::{count, tr};
use crate::look::look;
use crate::{apps, icons};

/// A way out that is asked about before it is taken.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Way {
    Restart,
    ShutDown,
    LogOut,
}

impl Way {
    fn name(self) -> &'static str {
        match self {
            Way::Restart => tr!("Restart"),
            Way::ShutDown => tr!("Shut Down"),
            Way::LogOut => tr!("Log Out"),
        }
    }

    fn glyph(self) -> Icon {
        match self {
            Way::Restart => ROTATE_CW,
            Way::ShutDown => POWER,
            Way::LogOut => LOG_OUT,
        }
    }

    fn question(self) -> &'static str {
        match self {
            Way::Restart => tr!("Restart now?"),
            Way::ShutDown => tr!("Shut down now?"),
            Way::LogOut => tr!("Log out now?"),
        }
    }

    /// What becomes of the `n` windows open, said under the question.
    fn outcome(self, n: usize) -> String {
        match (self, n) {
            (Way::LogOut, 0) => tr!("The session will end.").to_owned(),
            (Way::LogOut, n) => count!(
                n,
                "%1 window still open will be asked to close first.",
                "%1 windows still open will be asked to close first."
            ),
            (Way::Restart, 0) => tr!("The computer will start again.").to_owned(),
            (Way::ShutDown, 0) => tr!("The computer will turn off.").to_owned(),
            (_, n) => count!(
                n,
                "%1 window still open will be closed, and what is not saved will be lost.",
                "%1 windows still open will be closed, and what is not saved will be lost."
            ),
        }
    }

    fn take(self) {
        match self {
            Way::Restart => systemctl("reboot"),
            Way::ShutDown => systemctl("poweroff"),
            Way::LogOut => log_out(),
        }
    }
}

/// How long the button that takes a way does nothing after it shows.
const ARMING: Duration = Duration::from_millis(500);

thread_local! {
    /// Whether the session is being left: every window was asked to
    /// close, and it ends once none is left.
    static LEAVING: OnceCell<Signal<bool>> = const { OnceCell::new() };
}

fn leaving() -> Signal<bool> {
    LEAVING.with(|c| *c.get().expect("power::start was called"))
}

/// Whether the session is being left now, for the quick settings to open
/// on this page.
pub fn is_leaving() -> bool {
    leaving().get_untracked()
}

/// Starts watching for the last window to close while the session is
/// being left. Called once, after `compositor::start`.
pub fn start() {
    let leaving = signal(false);
    LEAVING.with(|c| {
        let _ = c.set(leaving);
    });
    let w = windows();
    // Windows that come meanwhile, as the questions of those closing,
    // are waited for and not closed.
    effect(move || {
        if leaving.get() && w.all.with(Vec::is_empty) {
            leaving.set(false);
            compositor::quit();
        }
    });
}

/// Asks every window to close; the session ends when none is left.
/// Asked again while it waits, it asks those still there once more.
fn log_out() {
    for win in windows().all.get_untracked() {
        compositor::close(win.id);
    }
    leaving().set(true);
}

fn log_out_now() {
    leaving().set(false);
    compositor::quit();
}

/// Runs `systemctl <verb>` without waiting on it.
fn systemctl(verb: &'static str) {
    std::thread::spawn(move || {
        let status = Command::new("systemctl")
            .arg(verb)
            .stdin(Stdio::null())
            .status();
        if !status.as_ref().is_ok_and(|s| s.success()) {
            log::warn!("systemctl {verb} failed: {status:?}");
        }
    });
}

/// What the card says while it waits for `n` windows to close.
fn waiting(n: usize) -> String {
    count!(
        n,
        "Waiting for %1 window to close; it may ask to save first.",
        "Waiting for %1 windows to close; some may ask to save first."
    )
}

/// What the page shows: every way, one asked about, or the wait.
#[derive(Clone, Copy, PartialEq)]
enum Shown {
    All,
    Asking(Way),
    Waiting,
}

/// The ways out; `open` is the quick settings', closed by those taken.
pub fn ways(open: Signal<bool>) -> El<kind::Div> {
    let leaving = leaving();
    // The way being asked about, when one is.
    let asked = signal(None::<Way>);
    effect(move || {
        if leaving.get() {
            asked.set(None);
        }
    });
    col().child(choose(
        move || {
            if leaving.get() {
                Shown::Waiting
            } else {
                asked.get().map_or(Shown::All, Shown::Asking)
            }
        },
        move |shown| {
            arrives(match shown {
                Shown::All => all(open, asked),
                Shown::Asking(way) => asking(open, asked, way),
                Shown::Waiting => wait(open, leaving),
            })
        },
    ))
}

/// What comes in its place fades in, rising a little.
fn arrives(el: El<kind::Div>) -> El<kind::Div> {
    let there = signal(0.0);
    let t = animate(move || there.get(), Curve::ms(180));
    there.set(1.0);
    el.opacity(move || t.get())
        .offset_y(move || (1.0 - t.get()) * 6.0)
}

/// Every way, side by side, each a round button over its name.
fn all(open: Signal<bool>, asked: Signal<Option<Way>>) -> El<kind::Div> {
    let ask = move |way: Way| round(way.glyph(), way.name(), move || asked.set(Some(way)));
    grid()
        .columns([
            Track::fr(1.0),
            Track::fr(1.0),
            Track::fr(1.0),
            Track::fr(1.0),
        ])
        .gap(6.0)
        .child(round(MOON, tr!("Sleep"), move || {
            open.set(false);
            systemctl("suspend");
        }))
        .child(ask(Way::Restart))
        .child(ask(Way::ShutDown))
        .child(ask(Way::LogOut))
}

fn round(glyph: Icon, name: &'static str, press: impl Fn() + 'static) -> El<kind::Div> {
    col()
        .padding(Edges::new(10.0, 2.0, 8.0, 2.0))
        .gap(7.0)
        .items_center()
        .radius(10.0)
        .hover(|l| l.background(look().hover))
        .on_click(move |_| press())
        .child(
            div()
                .size(44.0, 44.0)
                .radius(22.0)
                .center()
                .background(move || look().button)
                .child(icon(glyph).size(20.0, 20.0).symbolic()),
        )
        .child(text(name).font_size(12.0).nowrap().ellipsis(Ellipsis::End))
}

/// A way asked about: what it does, and the two buttons.
fn asking(open: Signal<bool>, asked: Signal<Option<Way>>, way: Way) -> El<kind::Div> {
    let left = memo(move || windows().all.with(Vec::len));
    let armed = signal(false);
    spawn_local(async move {
        sleep(ARMING).await;
        armed.set(true);
    })
    .detach();
    let go = button(way.name())
        .disabled(move || !armed.get())
        .on_click(move || {
            open.set(false);
            way.take();
        });
    // Only logging out lets the windows say whether to keep their work.
    let undoable = way == Way::LogOut;
    let go = if undoable { go.primary() } else { go.danger() };
    card(
        way.glyph(),
        !undoable,
        way.question(),
        move || way.outcome(left.get()),
        None,
        button(tr!("Cancel")).on_click(move || asked.set(None)),
        go,
    )
}

/// The wait for the windows to close as the session is left.
fn wait(open: Signal<bool>, leaving: Signal<bool>) -> El<kind::Div> {
    let all = windows().all;
    let list = scroll().max_h(160.0).child(col().child(for_each(
        move || all.get(),
        |w| (w.id, w.title.clone()),
        move |w| window_line(open, w),
    )));
    card(
        LOG_OUT,
        false,
        tr!("Logging out…"),
        move || waiting(all.with(Vec::len)),
        Some(list),
        button(tr!("Cancel")).on_click(move || leaving.set(false)),
        button(tr!("Log Out Now")).danger().on_click(move || {
            open.set(false);
            log_out_now();
        }),
    )
}

/// The card a way is asked about in: its icon in a round of the accent,
/// or of the danger colour for one that closes what is open unasked, as
/// its button is; the question with what it means under it, then `more`, then the way
/// back and the way on, as wide as each other.
fn card(
    glyph: Icon,
    danger: bool,
    title: &'static str,
    detail: impl IntoValue<String>,
    more: Option<El<kind::Scroll>>,
    back: impl View,
    on: impl View,
) -> El<kind::Div> {
    col()
        .gap(14.0)
        .padding(Edges::new(4.0, 2.0, 0.0, 2.0))
        .child(
            row()
                .gap(12.0)
                .items_center()
                .child(
                    div()
                        .size(40.0, 40.0)
                        .no_shrink()
                        .radius(20.0)
                        .center()
                        .background(move || if danger { look().danger } else { look().accent })
                        .color(move || look().selected_text)
                        .child(icon(glyph).size(18.0, 18.0).symbolic()),
                )
                .child(
                    col()
                        .grow()
                        .min_w(0.0)
                        .gap(3.0)
                        .child(text(title).font_size(14.0).bold())
                        .child(text(detail).font_size(12.0).color(move || look().card_dim)),
                ),
        )
        .children(more)
        .child(
            grid()
                .columns([Track::fr(1.0), Track::fr(1.0)])
                .gap(8.0)
                .child(back)
                .child(on),
        )
}

/// A window still open as the session is left: its program's icon and
/// its title, brought forward when pressed, to answer what it asks.
fn window_line(open: Signal<bool>, w: Win) -> El<kind::Div> {
    let (id, app) = (w.id, w.app.clone());
    let named = w.icon.clone();
    let picture = image(move || {
        named
            .clone()
            .or_else(|| apps::entries().with(|e| apps::find(e, &app).and_then(|e| e.icon.clone())))
            .and_then(|n| icons::path(&n))
            .or_else(|| icons::path("application-x-executable"))
            .map_or_else(|| Image::rgba(0, 0, Vec::<u8>::new()), Image::from)
    })
    .size(18.0, 18.0)
    .no_shrink()
    .contain();
    let name = if w.title.is_empty() { w.app } else { w.title };
    row()
        .h(30.0)
        .padding(Edges::x(8.0))
        .gap(10.0)
        .items_center()
        .radius(6.0)
        .hover(|l| l.background(look().hover))
        .on_click(move |_| {
            open.set(false);
            compositor::focus(id);
        })
        .child(picture)
        .child(
            text(name)
                .font_size(13.0)
                .nowrap()
                .ellipsis(Ellipsis::End)
                .grow()
                .min_w(0.0),
        )
}
