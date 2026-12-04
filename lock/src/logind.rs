//! What the system bus says and is told, on a thread of its own with
//! tokio's runtime on it (zbus), posting to the UI thread.
//!
//! From logind: that the machine is about to sleep (`PrepareForSleep`),
//! which it is kept from doing until the session is locked by a delay
//! lock taken beforehand and let go of once the lock is up (`Ask::Ready`),
//! and taken again when it wakes; and that the session is to be locked
//! (`loginctl lock-session`). It is told whether the session is locked
//! (`SetLockedHint`), and asked to sleep, unless a program asked for the
//! machine not to be left idle (`BlockInhibited` has `idle`). From
//! UPower: whether the machine runs on its battery, which decides how
//! long it is left idle before it sleeps.
//!
//! Without the system bus none of this happens, and the lock still
//! comes by the key and by idling.

use std::cell::OnceCell;
use std::rc::Rc;
use std::sync::OnceLock;

use futures_util::StreamExt;
use oriel_ui::UiDispatcher;
use tokio::sync::mpsc;
use zbus::zvariant::{OwnedFd, OwnedObjectPath};
use zbus::{Connection, Proxy};

/// What the UI thread asks.
#[derive(Debug)]
pub enum Ask {
    /// The session is locked, or not.
    LockedHint(bool),
    /// The session is locked as the machine goes to sleep: it may.
    Ready,
    /// Sleep, being idle.
    Suspend,
}

/// What the UI thread is told.
pub enum Heard {
    /// The machine is about to sleep (true), or has woken.
    Sleeping(bool),
    /// The session is to be locked.
    Lock,
    /// It runs on its battery, or not.
    OnBattery(bool),
}

static ASKS: OnceLock<mpsc::UnboundedSender<Ask>> = OnceLock::new();

/// Starts the thread; `heard` is called on the UI thread with what comes.
pub fn start(heard: impl Fn(Heard) + 'static) {
    let (tx, rx) = mpsc::unbounded_channel();
    let _ = ASKS.set(tx);
    let ui = UiDispatcher::current();
    // The listener stays on the UI thread; what the thread posts finds it there.
    HEARD.with(|h| {
        let _ = h.set(Rc::new(heard));
    });
    std::thread::Builder::new()
        .name("logind".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime for the system bus");
            let post = move |h: Heard| {
                ui.post(move || {
                    if let Some(f) = HEARD.with(|f| f.get().cloned()) {
                        f(h);
                    }
                })
            };
            if let Err(e) = runtime.block_on(run(rx, post)) {
                log::warn!("the system bus: {e}");
            }
        })
        .expect("a thread for the system bus");
}

type Listener = Rc<dyn Fn(Heard)>;

thread_local! {
    static HEARD: OnceCell<Listener> = const { OnceCell::new() };
}

/// Asks the thread; nothing, if it is gone.
pub fn ask(a: Ask) {
    if let Some(tx) = ASKS.get() {
        let _ = tx.send(a);
    }
}

const LOGIN1: &str = "org.freedesktop.login1";

async fn run(mut asks: mpsc::UnboundedReceiver<Ask>, post: impl Fn(Heard)) -> zbus::Result<()> {
    let bus = Connection::system().await?;
    let manager = Proxy::new(
        &bus,
        LOGIN1,
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await?;
    let session = session(&manager).await;
    let mut sleeping = manager.receive_signal("PrepareForSleep").await?;
    let mut locks = match &session {
        Some(s) => Some(s.receive_signal("Lock").await?),
        None => None,
    };
    let upower = Proxy::new(
        &bus,
        "org.freedesktop.UPower",
        "/org/freedesktop/UPower",
        "org.freedesktop.UPower",
    )
    .await?;
    let mut battery = upower.receive_property_changed::<bool>("OnBattery").await;
    if let Ok(on) = upower.get_property::<bool>("OnBattery").await {
        post(Heard::OnBattery(on));
    }
    let mut held = delay(&manager).await;
    loop {
        tokio::select! {
            asked = asks.recv() => match asked {
                None => return Ok(()),
                // Let go of: the machine may sleep.
                Some(Ask::Ready) => drop(held.take()),
                Some(Ask::LockedHint(on)) => {
                    if let Some(s) = &session
                        && let Err(e) = s.call::<_, _, ()>("SetLockedHint", &(on,)).await
                    {
                        log::debug!("logind: SetLockedHint: {e}");
                    }
                }
                Some(Ask::Suspend) => suspend(&manager).await,
            },
            Some(m) = sleeping.next() => {
                let Ok(going) = m.body().deserialize::<bool>() else { continue };
                if !going {
                    held = delay(&manager).await;
                }
                post(Heard::Sleeping(going));
            }
            Some(_) = async { locks.as_mut()?.next().await } => post(Heard::Lock),
            Some(changed) = battery.next() => {
                if let Ok(on) = changed.get().await {
                    post(Heard::OnBattery(on));
                }
            }
        }
    }
}

/// This session on logind: the one `XDG_SESSION_ID` says (which the
/// session sets), else the one this process is of.
async fn session(manager: &Proxy<'_>) -> Option<Proxy<'static>> {
    let path: OwnedObjectPath = match std::env::var("XDG_SESSION_ID") {
        Ok(id) if !id.is_empty() => manager.call("GetSession", &(id,)).await,
        _ => {
            manager
                .call("GetSessionByPID", &(std::process::id(),))
                .await
        }
    }
    .map_err(|e| log::warn!("logind: which session this is: {e}"))
    .ok()?;
    Proxy::new_owned(
        manager.connection().clone(),
        LOGIN1,
        path,
        "org.freedesktop.login1.Session",
    )
    .await
    .ok()
}

/// Keeps the machine from sleeping until what this returns is dropped,
/// for as long as logind lets it (`InhibitDelayMaxSec`).
async fn delay(manager: &Proxy<'_>) -> Option<OwnedFd> {
    let words = (
        "sleep",
        "oriel-desk-lock",
        "Lock the screen before sleeping",
        "delay",
    );
    manager
        .call("Inhibit", &words)
        .await
        .map_err(|e| log::warn!("logind: a delay before sleeping: {e}"))
        .ok()
}

/// Puts the machine to sleep, unless something asked for it not to be
/// left idle (a disc being burnt, say).
async fn suspend(manager: &Proxy<'_>) {
    let blocked = manager
        .get_property::<String>("BlockInhibited")
        .await
        .unwrap_or_default();
    if blocked.split(':').any(|w| w == "idle") {
        log::info!("not sleeping: something keeps the machine from being left idle");
        return;
    }
    if let Err(e) = manager.call::<_, _, ()>("Suspend", &(false,)).await {
        log::warn!("logind: Suspend: {e}");
    }
}
