//! oriel-osk: the oriel desktop's on-screen keyboard. It runs for the
//! whole session as a user service (`oriel-osk.service`), showing nothing
//! until asked on its socket (`serve`): then a keyboard floats over
//! everything (`view`), whose keys (`keys`) go to the window that has the
//! keyboard through virtual-keyboard-v1. oriel-desk asks from its button
//! on the bar, which shows while `virtual-keyboard` in `oriel.desk` is on
//! (the Keyboard page of the settings); `oriel-osk show`, `hide` and
//! `toggle` ask from a command line.
//!
//! How it looks is oriel-desk's, as oriel-config says (`mode` and
//! `font` in `oriel.desk`), read with the desk's own `config`, `look` and
//! `link`, shared as files.

mod keys;
mod serve;
mod view;

#[allow(dead_code)]
#[path = "../../src/config.rs"]
mod config;
#[allow(dead_code)]
#[path = "../../src/link.rs"]
mod link;
#[allow(dead_code)]
#[path = "../../src/look.rs"]
mod look;

use std::cell::{OnceCell, RefCell};
use std::process::ExitCode;
use std::rc::Rc;

use oriel_ui::*;
use serde_json::json;
use tokio::sync::mpsc;

use keys::Board;
use serve::Input;

const USAGE: &str = "\
usage: oriel-osk                    run the keyboard (the session's service does)
       oriel-osk show [SCREEN]      show it, on that screen or the first
       oriel-osk hide
       oriel-osk toggle [SCREEN]";

thread_local! {
    /// What tells the socket's task that the window went by itself.
    static TELL: OnceCell<mpsc::Sender<Input>> = const { OnceCell::new() };
}

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let request = match words.as_slice() {
        [] => return run(),
        ["-h" | "--help"] => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        ["hide"] => json!({"do": "hide"}),
        [what @ ("show" | "toggle")] => json!({"do": what}),
        [what @ ("show" | "toggle"), screen] => json!({"do": what, "output": screen}),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match serve::ask(request) {
        Ok(_) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("oriel-osk: {why}");
            ExitCode::FAILURE
        }
    }
}

/// The service: the socket on a thread of its own, the window on this one.
fn run() -> ExitCode {
    let Some(socket) = oriel_ipc::socket_path("osk", "ORIEL_OSK_SOCKET") else {
        log::error!("XDG_RUNTIME_DIR is not set");
        return ExitCode::FAILURE;
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime for the socket");
    let listener = match runtime.block_on(oriel_ipc::server::listen(&socket, "oriel-osk")) {
        Ok(listener) => listener,
        Err(error) => {
            log::error!("{}: {error}", socket.display());
            return ExitCode::FAILURE;
        }
    };
    config::start();
    look::follow();
    let wanted = signal(None::<String>);
    let (inputs, heard) = mpsc::channel(16);
    TELL.with(|t| {
        let _ = t.set(inputs.clone());
    });
    let remote = wanted.remote();
    std::thread::spawn(move || runtime.block_on(serve::run(listener, remote, inputs, heard)));
    follow(wanted);
    match App::new().lasting().run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            log::error!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// Opens the window while it is wanted, on the screen asked for, or the
/// first while there is no such screen (and there again, where it was
/// left, when its screen goes); closes it when it is not.
fn follow(wanted: Signal<Option<String>>) {
    let place: view::Place = signal(None);
    let board = Board::new();
    let open: Rc<RefCell<Option<(String, WindowRef)>>> = Rc::default();
    let put_away = move || {
        wanted.set(None);
        TELL.with(|t| {
            if let Some(t) = t.get() {
                let _ = t.try_send(Input::Closed);
            }
        });
    };
    effect(move || {
        let want = wanted.get();
        let screens = outputs();
        let mut now = open.borrow_mut();
        if now.as_ref().is_some_and(|(_, w)| !w.is_open()) {
            *now = None;
        }
        let Some(name) = want else {
            if let Some((_, w)) = now.take() {
                w.close();
                untrack(|| board.let_go());
            }
            return;
        };
        let Some(screen) = screens.iter().find(|o| o.name == name).or(screens.first()) else {
            return;
        };
        if now.as_ref().is_some_and(|(n, _)| *n == screen.name) {
            return;
        }
        if let Some((_, w)) = now.take() {
            w.close();
        }
        let w = untrack(|| view::open(screen, place, board, put_away));
        *now = Some((screen.name.clone(), w));
    });
}
