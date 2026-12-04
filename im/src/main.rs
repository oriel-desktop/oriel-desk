//! oriel-im: an input method that composes Chinese with librime.
//!
//! It is a Wayland client that asks to be the input method
//! (`input-method-v2`). While the user is in a text field the compositor
//! says so, and the keyboard is grabbed: every key comes here first and
//! goes to librime. What librime has a use for is composed, shown in the
//! field as it is being typed and finished into it when chosen; the words
//! it offers are shown in a panel below the cursor, where they may also be
//! clicked. Any other key is pressed again on a virtual keyboard
//! (`virtual-keyboard-v1`), which reaches the application as if the user
//! had pressed it there.
//!
//! The compositor does not repeat the keys of a grab, so a key librime
//! takes is repeated here while it is held. A key that goes past is
//! repeated by the application, which sees it held down.
//!
//! What the user may change is kept by oriel-config and followed while
//! it runs (`settings.rs`). Turned off there (`enabled`), it lets go of
//! the compositor and of librime, so that another input method may have
//! the place, and waits to be turned on again.

mod app;
mod colr;
mod config;
mod keys;
mod panel;
mod rime;
mod settings;
mod wayland;

use std::fs::File;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;
use rustix::event::{PollFd, PollFlags};
use rustix::time::{Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec};
use wire::{Connection, Globals, ProxyType};

use app::App;
use config::Config;
use rime::Rime;
use settings::Settings;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("oriel-im: {err}");
            ExitCode::FAILURE
        }
    }
}

/// An input method for oriel that composes Chinese with librime.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// The schemas and dictionaries that come with librime.
    #[arg(long, value_name = "DIR", default_value = "/usr/share/rime-data")]
    shared_dir: PathBuf,
    /// The user's own, and what librime builds from both [default:
    /// $XDG_DATA_HOME/oriel-im/rime].
    #[arg(long, value_name = "DIR")]
    user_dir: Option<PathBuf>,
}

/// Where the user's own data is, made if it is not there.
fn user_dir(asked: Option<PathBuf>) -> Result<PathBuf, String> {
    let user = match asked {
        Some(user) => user,
        None => {
            let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
            let home =
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"));
            data.or(home)
                .ok_or("neither XDG_DATA_HOME nor HOME is set")?
                .join("oriel-im/rime")
        }
    };
    std::fs::create_dir_all(&user).map_err(|err| format!("{}: {err}", user.display()))?;
    Ok(user)
}

fn run() -> Result<(), String> {
    let args = Args::parse();
    let user = user_dir(args.user_dir)?;
    let mut settings = Settings::new()?;
    let mut rime = Rime::new(&args.shared_dir, &user)?;
    loop {
        let config = settings.wait_until(true)?;
        rime.start(config.page_size)?;
        serve(&mut settings, &mut rime, config)?;
        rime.stop();
        // Where there was another input method already, turning this one
        // off and on again has it try again.
        settings.wait_until(false)?;
    }
}

/// Is the input method until it is turned off, or the compositor says that
/// there is another. All it has of the compositor goes with the connection,
/// so that another may then have the place.
fn serve(settings: &mut Settings, rime: &mut Rime, config: Config) -> Result<(), String> {
    let socket = wire::connect().map_err(|err| format!("the compositor: {err}"))?;
    let connection = Connection::new();
    let globals =
        Globals::fetch(&connection, &socket).map_err(|err| format!("the compositor: {err}"))?;
    let compositor = need(&globals, 4..=6)?;
    let shm = need(&globals, 1..=1)?;
    let seat = need(&globals, 1..=5)?;
    let methods = need(&globals, 1..=1)?;
    let keyboards = need(&globals, 1..=1)?;
    // Without it the pointer over the panel looks as the compositor
    // leaves it.
    let shapes = globals.bind(1..=1);

    let wayland = app::Wayland {
        compositor,
        shm,
        seat,
        methods,
        keyboards,
        shapes,
    };
    let mut app = App::new(wayland, rime, config, timer()?, timer()?);
    event_loop(&connection, &socket, &mut app, settings)
}

/// The global of `T`'s interface, at one of `versions`.
fn need<T: ProxyType>(
    globals: &Globals,
    versions: std::ops::RangeInclusive<u32>,
) -> Result<T, String> {
    let name = T::interface().name;
    let at_least = versions.start();
    let none = || format!("the compositor has no {name} of version {at_least} or later");
    globals.bind(versions.clone()).ok_or_else(none)
}

/// Waits on the connection, on oriel-config and on the timers, and does
/// what comes from each, until it is turned off, the compositor says there
/// is another input method, or the compositor goes away, which is an error.
fn event_loop(
    connection: &Connection,
    socket: &UnixStream,
    app: &mut App,
    settings: &mut Settings,
) -> Result<(), String> {
    let error = |err: &dyn std::fmt::Display| err.to_string();
    loop {
        while let Some(raw) = connection.next_event().map_err(|err| error(&err))? {
            app.heard(&raw).map_err(|err| error(&err))?;
        }
        if app.unavailable {
            eprintln!("oriel-im: there is another input method already");
            return Ok(());
        }
        connection.send_all(socket).map_err(|err| error(&err))?;
        let ready = {
            let mut fds = [
                PollFd::new(socket, PollFlags::IN),
                PollFd::new(&app.repeat.timer, PollFlags::IN),
                PollFd::new(&app.notice_timer, PollFlags::IN),
                settings.poll_fd(),
            ];
            poll(&mut fds)?;
            fds.map(|fd| !fd.revents().is_empty())
        };
        if ready[0] {
            connection.read(socket).map_err(|err| error(&err))?;
        }
        if ready[1] {
            app.repeat_key();
        }
        if ready[2] {
            app.end_notice();
        }
        if ready[3] && settings.dispatch() {
            let config = settings.config();
            if !config.enabled {
                return Ok(());
            }
            app.configure(config)?;
        }
    }
}

/// Waits until there is something on one of `fds`, or a signal came, with
/// nothing on any.
fn poll(fds: &mut [PollFd]) -> Result<(), String> {
    match rustix::event::poll(fds, None) {
        Ok(_) | Err(rustix::io::Errno::INTR) => Ok(()),
        Err(err) => Err(err.to_string()),
    }
}

/// A timer, not going yet.
fn timer() -> Result<OwnedFd, String> {
    let flags = TimerfdFlags::CLOEXEC | TimerfdFlags::NONBLOCK;
    rustix::time::timerfd_create(TimerfdClockId::Monotonic, flags)
        .map_err(|err| format!("a timer: {err}"))
}

/// A file in memory holding `bytes`, to hand the compositor.
fn memfd(bytes: &[u8]) -> std::io::Result<File> {
    let fd = rustix::fs::memfd_create("oriel-im", rustix::fs::MemfdFlags::CLOEXEC)?;
    let file = File::from(fd);
    file.write_all_at(bytes, 0)?;
    Ok(file)
}

/// Sets a timer to go off after `delay` and every `interval` from then;
/// a delay of zero stops it.
fn set_timer(timer: &OwnedFd, delay: Duration, interval: Duration) {
    let spec = |duration: Duration| Timespec {
        tv_sec: duration.as_secs() as _,
        tv_nsec: duration.subsec_nanos() as _,
    };
    let value = Itimerspec {
        it_interval: spec(interval),
        it_value: spec(delay),
    };
    let flags = TimerfdTimerFlags::empty();
    if let Err(err) = rustix::time::timerfd_settime(timer, flags, &value) {
        eprintln!("oriel-im: a timer: {err}");
    }
}

/// How many times a timer went off since it was last asked; 0 when it
/// had not.
fn timer_count(timer: &OwnedFd) -> u64 {
    let mut count = [0u8; 8];
    match rustix::io::read(timer, &mut count) {
        Ok(8) => u64::from_ne_bytes(count),
        _ => 0,
    }
}

/// The keymap of the grab, read from where the compositor keeps it. The
/// file is shared with every client the compositor handed it to, so it
/// is read at an offset rather than from where a read would start.
fn read_keymap(fd: OwnedFd, size: u32) -> std::io::Result<Vec<u8>> {
    let mut bytes = vec![0; size as usize];
    File::from(fd).read_exact_at(&mut bytes, 0)?;
    Ok(bytes)
}
