//! When the session is locked, and what goes with that.
//!
//! It is locked by the key the compositor tells of (`Super+L`, asked for
//! with `bind-shortcut` on its own socket), by `loginctl lock-session`,
//! before the machine sleeps, and when nothing was done for long enough
//! (ext-idle-notify, which the compositor holds back while a program asks
//! it to keep the screen awake). A few seconds before that every screen
//! darkens (`dim`), so that whoever is still there sees it coming and
//! keeps it away by doing anything at all. Longer still, and the machine
//! sleeps, after as long as it is to plugged in or on its battery.
//!
//! How long each is, is oriel-config's (`lock-after`, `suspend-after`,
//! `suspend-on-battery-after` and `screen-off-after`, in seconds, in
//! `oriel.desk`; zero for never), with defaults of their own while one is
//! unset. The last is the compositor's to keep (`idle`): when the
//! screen goes dark by itself.
//!
//! Should the compositor say on connecting that the session is locked
//! while this program holds no lock, this program went and was started
//! again behind the lock: it takes the lock again, which the compositor
//! gives to the next to ask, so that the session can be opened.

use std::cell::{OnceCell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use oriel_ui::wayland::protocols::ext_idle_notify_v1::client::{
    ext_idle_notification_v1, ext_idle_notifier_v1::ExtIdleNotifierV1,
};
use oriel_ui::wayland::protocols::wayland::client::wl_seat::WlSeat;
use oriel_ui::wayland::{bind, globals, listen_as};
use oriel_ui::*;
use oriel_ui_layer::{KeyboardMode, Layer, LayerSurface};
use oriel_ui_lock::{SessionLock, lock_session, session_lock};
use serde_json::{Value, json};

use crate::config::{self, DESK};
use crate::face::face;
use crate::link::{Link, Said};
use crate::logind::{self, Ask, Heard};

/// How long before locking by itself the screens darken.
const WARNING: u64 = 5;

/// The shortcut's name, as the compositor knows it.
const SHORTCUT: &str = "oriel-desk-lock:lock";

/// What the keys for what is playing are called before their own names.
/// They are asked for while the session is locked, when only this program
/// is told of shortcuts, and let go of when it opens, for oriel-desk's to
/// be the ones again.
const PLAYING: &str = "oriel-desk-lock:";

thread_local! {
    static ORIEL: OnceCell<Link> = const { OnceCell::new() };
}

/// The compositor's own socket: `ORIEL_SOCKET`, as the session tells
/// programs, or the one beside the Wayland display.
fn socket() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("ORIEL_SOCKET") {
        return Some(path.into());
    }
    let display = std::env::var("WAYLAND_DISPLAY").ok()?;
    crate::link::runtime(&format!("{display}.sock"))
}

/// A length of time in seconds: oriel-config's, else `default`.
/// Followed when read in a closure.
fn seconds(key: &str, default: u64) -> u64 {
    config::get(DESK, key)
        .and_then(|v| v.as_u64())
        .unwrap_or(default)
}

/// Locks the session, unless this program holds the lock or asked for it.
pub fn lock() {
    if matches!(
        untrack(session_lock),
        SessionLock::Asked | SessionLock::Locked
    ) {
        return;
    }
    log::info!("locking the session");
    crate::face::reset();
    lock_session(crate::face::view);
}

/// Starts all that decides when to lock. Called once, after `face::start`.
pub fn start() {
    let sleeping = signal(false);
    let on_battery = signal(false);
    let dimming = signal(false);

    let screen_off = memo(|| seconds("screen-off-after", 600));
    let link = Link::open(
        "oriel",
        socket,
        vec![
            json!({"do": "subscribe"}),
            json!({"do": "bind-shortcut", "shortcut": SHORTCUT, "keys": ["Super+l"]}),
        ],
        move |said| match said {
            Said::Up => {
                tell_screen_off(screen_off.get_untracked());
                if matches!(
                    session_lock_untracked(),
                    SessionLock::Asked | SessionLock::Locked
                ) {
                    playing_keys(true);
                }
            }
            Said::Event(e) => heard(&e),
            Said::Down => {}
        },
    );
    ORIEL.with(|c| {
        let _ = c.set(link);
    });
    effect(move || tell_screen_off(screen_off.get()));
    effect(move || {
        let locked = matches!(session_lock(), SessionLock::Asked | SessionLock::Locked);
        untrack(|| playing_keys(locked));
    });

    logind::start(move |h| match h {
        Heard::Sleeping(going) => {
            sleeping.set(going);
            if going {
                lock();
            }
        }
        Heard::Lock => lock(),
        Heard::OnBattery(on) => on_battery.set(on),
    });

    // What the session is, told to logind; and the machine let sleep
    // once it is locked, or will not be by this program.
    effect(move || {
        let now = session_lock();
        match now {
            SessionLock::Locked => logind::ask(Ask::LockedHint(true)),
            SessionLock::Off => logind::ask(Ask::LockedHint(false)),
            _ => {}
        }
        if sleeping.get() && matches!(now, SessionLock::Locked | SessionLock::Refused) {
            logind::ask(Ask::Ready);
        }
    });

    idle(on_battery, dimming);
    dim(dimming);
}

/// What the compositor said.
fn heard(e: &Value) {
    match e["event"].as_str() {
        Some("shortcut") if e["shortcut"] == SHORTCUT && e["pressed"] == true => lock(),
        Some("shortcut") if e["pressed"] == true => {
            if let Some(name) = e["shortcut"].as_str().and_then(|s| s.strip_prefix(PLAYING)) {
                crate::player::key(name);
            }
        }
        Some("caps-lock") => face().caps.set(e["on"] == true),
        // The primary screen shows a workspace; the others say none.
        Some("workspace") if !e["workspace"].is_null() => {
            let output = e["output"].as_str().map(str::to_owned);
            face().primary.set_if_changed(output);
        }
        // Locked by this program before it went, or by another.
        Some("lock") if e["locked"] == true => lock(),
        _ => {}
    }
}

fn session_lock_untracked() -> SessionLock {
    untrack(session_lock)
}

/// Asks for the keys for what is playing, or lets them go.
fn playing_keys(on: bool) {
    ORIEL.with(|c| {
        let Some(link) = c.get() else { return };
        for (name, keys) in crate::player::KEYS {
            let shortcut = format!("{PLAYING}{name}");
            link.tell(if on {
                json!({"do": "bind-shortcut", "shortcut": shortcut, "keys": keys})
            } else {
                json!({"do": "unbind-shortcut", "shortcut": shortcut})
            });
        }
    });
}

/// Tells the compositor after how long without input the screen goes dark.
fn tell_screen_off(after: u64) {
    ORIEL.with(|c| {
        if let Some(link) = c.get() {
            link.tell(json!({"do": "idle", "seconds": after}));
        }
    });
}

/// Watches for nothing being done, made anew whenever how long changes.
fn idle(on_battery: Signal<bool>, dimming: Signal<bool>) {
    let offered = memo(|| {
        globals()
            .iter()
            .any(|g| g.interface == "ext_idle_notifier_v1")
    });
    effect(move || {
        if !offered.get() {
            return;
        }
        let lock_after = seconds("lock-after", 300);
        let sleep_after = if on_battery.get() {
            seconds("suspend-on-battery-after", 900)
        } else {
            seconds("suspend-after", 0)
        };
        let (Some(notifier), Some(seat)) = (bind::<ExtIdleNotifierV1>(1), bind::<WlSeat>(5)) else {
            return;
        };
        let mut made = Vec::new();
        let mut watch = |after: u64, f: Box<dyn Fn(bool)>| {
            let ms = Duration::from_secs(after).as_millis().min(u32::MAX as u128) as u32;
            let n = notifier.get_idle_notification(ms, &seat);
            listen_as(&n, ext_idle_notification_v1::decode, move |e| {
                f(matches!(e, ext_idle_notification_v1::Event::Idled))
            });
            made.push(n);
        };
        if lock_after > 0 {
            watch(
                lock_after,
                Box::new(|idle| {
                    if idle {
                        lock()
                    }
                }),
            );
        }
        if lock_after > WARNING {
            watch(
                lock_after - WARNING,
                Box::new(move |idle| dimming.set(idle)),
            );
        }
        if sleep_after > 0 {
            watch(
                sleep_after,
                Box::new(|idle| {
                    if idle {
                        lock();
                        logind::ask(Ask::Suspend);
                    }
                }),
            );
        }
        on_cleanup(move || {
            for n in made {
                n.destroy();
            }
            notifier.destroy();
            if seat.version() >= 5 {
                seat.release();
            }
            dimming.set(false);
        });
    });
}

/// Every screen darkened, while `dimming` and the session is not locked:
/// a layer surface over everything that takes no keys, so that what is
/// typed still goes where it went, but takes a press, so that one made to
/// stop it presses nothing that cannot be seen.
fn dim(dimming: Signal<bool>) {
    let open: Rc<RefCell<Vec<WindowRef>>> = Rc::default();
    effect(move || {
        let locked = matches!(session_lock(), SessionLock::Asked | SessionLock::Locked);
        let screens = if dimming.get() && !locked {
            outputs()
        } else {
            Vec::new()
        };
        for w in open.borrow_mut().drain(..) {
            w.close();
        }
        for o in screens {
            let window = LayerSurface::new(Layer::Overlay, "oriel-lock-dimming")
                .output(o.name)
                .anchor(true, true, true, true)
                .size(0.0, 0.0)
                .exclusive_zone(-1)
                .keyboard(KeyboardMode::None)
                .window();
            open.borrow_mut().push(open_window(window, veil));
        }
    });
}

/// A dark veil that goes from nothing to half in two seconds.
fn veil() -> El<kind::Div> {
    let on = signal(false);
    spawn_local(async move {
        next_frame().await;
        on.set(true);
    })
    .detach();
    let dark = animate(
        move || if on.get() { 0.5 } else { 0.0 },
        Curve::EaseOut(Duration::from_secs(2)),
    );
    div()
        .size(part(1.0), part(1.0))
        .background(move || Color::BLACK.alpha(dark.get()))
        .cursor(Cursor::Default)
        .on_click(|_| {})
}
