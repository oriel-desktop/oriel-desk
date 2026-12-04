//! xdg-desktop-portal-oriel: the desktop's own part of the session bus. What
//! programs ask of D-Bus is answered here, and what only the compositor
//! can do is told to oriel over its own socket. It is meant to keep what
//! the desktop has promised other programs, so that the interface, which may
//! be reloaded at any time, only shows it.
//!
//! For now that is the keys programs ask to be told of whatever has the
//! keyboard ([`shortcuts`]), keeping the screen awake while players of
//! films ask, through the screensaver ([`inhibit`]), and the dark or light preference and the
//! accent colour programs read through the portal ([`settings`]), as
//! oriel-config has the desktop ([`config`]), and the pictures programs
//! offer through the portal for behind the desktop and the lock screen,
//! which the user is asked of ([`wallpaper`], [`ask`]),
//! and screens shown to programs once the user chose them
//! ([`screencast`]), and pictures of them, and colours on them
//! ([`screenshot`]), and what the portal has let programs have, as the
//! interface shows it and the user takes it back ([`permissions`]). What GTK's
//! backend answers as well (`Access`, `AppChooser`, the portal's
//! `Inhibit`) is left to it.
//! How it is put together is in [`daemon`].

mod ask;
mod config;
mod daemon;
mod inhibit;
mod ipc;
mod oriel;
mod permissions;
mod screencast;
mod screenshot;
mod settings;
mod shortcuts;
mod store;
mod wallpaper;

use std::process::ExitCode;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::mpsc;
use zbus::fdo::{DBusProxy, RequestNameFlags};

use config::Config;
use daemon::{Daemon, Input};
use oriel::Oriel;

/// The name the portal knows this backend by (`oriel.portal`).
const NAME: &str = "org.freedesktop.impl.portal.desktop.oriel";
/// The older name programs ask directly.
const SCREENSAVER: &str = "org.freedesktop.ScreenSaver";
/// Where the portal asks for what its backends do.
const DESKTOP: &str = "/org/freedesktop/portal/desktop";
/// How many calls may wait for the daemon at once; past that the bus
/// waits to pass on the next.
const WAITING: usize = 64;

fn main() -> ExitCode {
    // One thread. zbus connects to the bus on another, for work that
    // blocks: that one there may be, and it ends once it is done.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .max_blocking_threads(1)
        .thread_keep_alive(Duration::from_millis(100))
        .build();
    let result = match runtime {
        Ok(runtime) => runtime.block_on(run()),
        Err(err) => Err(format!("the runtime: {err}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("xdg-desktop-portal-oriel: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), String> {
    // Started by the bus in a session that is not oriel's, there is
    // nobody to tell: better nobody answers than this, uselessly. That is
    // no failure, to be started again for.
    let Some(path) = oriel::socket().filter(|path| path.exists()) else {
        eprintln!(
            "xdg-desktop-portal-oriel: oriel's socket is not there: this is not an oriel session"
        );
        return Ok(());
    };
    let socket = ipc::path().ok_or("there is no XDG_RUNTIME_DIR for the socket")?;
    let (inputs, received) = mpsc::channel(WAITING);
    let bus = zbus::connection::Builder::session()
        .and_then(|bus| bus.serve_at(DESKTOP, settings::bus::Settings(inputs.clone())))
        .and_then(|bus| bus.serve_at(DESKTOP, wallpaper::bus::Wallpaper(inputs.clone())))
        .and_then(|bus| bus.serve_at(DESKTOP, shortcuts::bus::GlobalShortcuts(inputs.clone())))
        .and_then(|bus| bus.serve_at(DESKTOP, screencast::bus::ScreenCast(inputs.clone())))
        .and_then(|bus| {
            let remote = screencast::remote::bus::RemoteDesktop(inputs.clone());
            bus.serve_at(DESKTOP, remote)
        })
        .and_then(|bus| bus.serve_at(DESKTOP, screenshot::bus::Screenshot(inputs.clone())))
        .and_then(|bus| {
            let screensaver = inhibit::bus::ScreenSaver(inputs.clone());
            bus.serve_at("/org/freedesktop/ScreenSaver", screensaver)
        })
        .and_then(|bus| bus.serve_at("/ScreenSaver", inhibit::bus::ScreenSaver(inputs.clone())))
        .map_err(|err| format!("the session bus: {err}"))?
        .build()
        .await
        .map_err(|err| format!("the session bus: {err}"))?;
    // The screensaver's name may be had by another; the portal's is ours.
    let flags = RequestNameFlags::DoNotQueue.into();
    if let Err(err) = bus.request_name_with_flags(SCREENSAVER, flags).await {
        eprintln!("{SCREENSAVER} is not answered here: {err}");
    }
    let dbus = DBusProxy::new(&bus).await.map_err(|err| err.to_string())?;
    let mut changes = dbus
        .receive_name_owner_changed()
        .await
        .map_err(|err| err.to_string())?;
    bus.request_name(NAME)
        .await
        .map_err(|err| format!("{NAME}: {err}"))?;

    // Only once the name is had: two daemons do not both get this far.
    let listener = oriel_ipc::server::listen(&socket, "xdg-desktop-portal-oriel")
        .await
        .map_err(|err| format!("{}: {err}", socket.display()))?;
    let limits = oriel_ipc::server::Limits::default();
    tokio::spawn(oriel_ipc::server::serve(
        listener,
        ipc::SERVICE,
        limits,
        inputs.clone(),
        Input::Ipc,
    ));

    // Who leaves the bus, for what they kept up to go with them.
    let told = inputs.clone();
    tokio::spawn(async move {
        while let Some(change) = changes.next().await {
            let Ok(args) = change.args() else { continue };
            if args.new_owner().is_none() {
                let _ = told.send(Input::Gone(args.name().to_string())).await;
            }
        }
    });
    if let Err(err) = permissions::bus::listen(&bus, inputs.clone()).await {
        eprintln!("the permission store is not listened to: {err}");
    }
    drop(inputs);
    // Where what the daemon keeps is, or, without a home, where it lasts
    // as long as the session.
    let data = store::data().unwrap_or_else(|| socket.with_file_name("xdg-desktop-portal-oriel"));
    // Screenshots for programs, beside the socket: they go with the
    // session.
    let screenshots = socket.with_file_name("screenshots");
    let config = config::socket().unwrap_or_else(|| socket.with_file_name("config.sock"));
    Daemon::new(Oriel::new(path), Config::new(config), bus, data, screenshots)
        .run(received)
        .await;
    Ok(())
}
