//! oriel-portal-ask: what xdg-desktop-portal-oriel asks the user. The
//! daemon starts it for each question and gives it the question on its
//! input, one line of JSON (`kind`, and what that kind of question needs,
//! as the portal's `IPC.md` says); it shows the question and says the
//! user's answer on its output, one line of JSON (`allow`, and `choice`
//! where there was one), then ends. Ending without a word is no. When
//! its input closes, the daemon no longer wants the answer (the program
//! asking gave up), and it ends at once.
//!
//! While the session is locked nobody can see it, so it waits until the
//! session is opened. Then it covers the screen that has the focus,
//! darkened, with the question in the middle (a layer surface on the
//! overlay layer that takes the keyboard): Enter says yes, Escape no.
//!
//! It asks of a picture offered as the wallpaper and of control of the
//! desktop, yes or no ([`view`]), and which screens or windows a program
//! may see ([`chooser`]), with small pictures of the screens drawn before
//! it shows ([`shots`]). Where on the screen a picture or a colour is
//! taken is chosen on every screen at once, each shown still as it was
//! drawn before ([`pick`]).
//!
//! How it looks is oriel-desk's, as oriel-config says (`mode` and `font`
//! in `oriel.desk`), read with the desk's own `config`, `look` and `link`,
//! shared as files.

mod chooser;
mod lang;
mod pick;
mod shots;
mod view;

#[allow(dead_code)]
#[path = "../../../src/apps.rs"]
mod apps;
#[allow(dead_code)]
#[path = "../../../src/icons.rs"]
mod icons;

#[allow(dead_code)]
#[path = "../../../src/config.rs"]
mod config;
#[allow(dead_code)]
#[path = "../../../src/link.rs"]
mod link;
#[allow(dead_code)]
#[path = "../../../src/look.rs"]
mod look;

use std::io::{BufRead, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Duration;

use oriel_ipc::client::{Client, Incoming};
use oriel_ui::App;
use oriel_ui_layer::{KeyboardMode, Layer, LayerSurface};
use serde_json::{Value, json};

/// How long the compositor is waited for.
const WAIT: Duration = Duration::from_secs(5);

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let mut input = std::io::stdin().lock();
    let mut line = String::new();
    if input.read_line(&mut line).is_err() {
        return ExitCode::FAILURE;
    }
    let question: Value = match serde_json::from_str(&line) {
        Ok(question) => question,
        Err(err) => {
            eprintln!("oriel-portal-ask: the question cannot be read: {err}");
            return ExitCode::FAILURE;
        }
    };
    // The rest of the input is only how it ends: when the daemon closes
    // it, the question is withdrawn, and nothing more is shown.
    drop(input);
    std::thread::spawn(|| {
        let _ = std::io::stdin().lock().read_to_end(&mut Vec::new());
        std::process::exit(0);
    });

    if !view::asked(&question) {
        eprintln!(
            "oriel-portal-ask: {} questions are not asked yet",
            question["kind"]
        );
        return ExitCode::SUCCESS;
    }
    let mode = pick::Mode::of(&question);
    let app = match compositor().and_then(|mut oriel| {
        unlocked(&mut oriel)?;
        match mode {
            Some(mode) => picking(&mut oriel, mode, &question),
            None => asking(&mut oriel, &question),
        }
    }) {
        Ok(app) => app,
        Err(err) => {
            eprintln!("oriel-portal-ask: oriel: {err}");
            return ExitCode::FAILURE;
        }
    };
    let run = app.run();
    if let Err(err) = run {
        eprintln!("oriel-portal-ask: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// A question in the middle of the screen that has the focus, with the
/// screens a program may be shown drawn small before it covers one.
fn asking(oriel: &mut Client, question: &Value) -> Result<App, String> {
    let thumbs = match view::chooses(question) {
        true => shots::thumbs(oriel, question),
        false => Default::default(),
    };
    let mut surface = overlay(true);
    if let Some(output) = focused(oriel)? {
        surface = surface.output(output);
    }
    let question = question.clone();
    Ok(App::new().window(surface.window(), move || {
        begin();
        view::view(question, thumbs, say)
    }))
}

/// Every screen, still, to choose where on it: the one with the focus
/// takes the keyboard.
fn picking(oriel: &mut Client, mode: pick::Mode, question: &Value) -> Result<App, String> {
    let screens = shots::screens(oriel)?;
    if screens.is_empty() {
        return Err("no screen is drawn".to_owned());
    }
    let windows = match matches!(mode, pick::Mode::Window | pick::Mode::Any) {
        true => pick::windows(oriel)?,
        false => Vec::new(),
    };
    let windows = Rc::new(windows);
    let keyed = screens
        .iter()
        .position(|screen| screen.focused)
        .unwrap_or(0);
    let mut app = App::new();
    for (i, screen) in screens.into_iter().enumerate() {
        let surface = overlay(i == keyed).output(screen.name.clone());
        let (windows, question) = (windows.clone(), question.clone());
        let screen = Rc::new(screen);
        app = app.window(surface.window(), move || {
            begin();
            pick::view(screen, mode, windows, question, say)
        });
    }
    Ok(app)
}

/// A layer surface over the whole of a screen, over everything, taking
/// the keyboard if `keyed`.
fn overlay(keyed: bool) -> LayerSurface {
    let keyboard = if keyed {
        KeyboardMode::Exclusive
    } else {
        KeyboardMode::None
    };
    LayerSurface::new(Layer::Overlay, "oriel-portal-ask")
        .anchor(true, true, true, true)
        .exclusive_zone(-1)
        .keyboard(keyboard)
        .size(0.0, 0.0)
}

/// Follows the settings, the desktop entries and the icons, once however
/// many surfaces there are.
fn begin() {
    thread_local! {
        static BEGUN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if !BEGUN.with(|begun| begun.replace(true)) {
        config::start();
        look::follow();
        icons::start();
        apps::start();
        // Once: a question is not up for long.
        oriel_ui::background(|| apps::read_all(|_| ()), apps::set);
    }
}

/// Says the user's answer to the daemon, and ends.
fn say(answer: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{answer}");
    let _ = out.flush();
    oriel_ui::quit();
}

/// The compositor's own socket.
fn compositor() -> Result<Client, String> {
    let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
    let path: PathBuf =
        oriel_ipc::socket_path(&display, "ORIEL_SOCKET").ok_or("no XDG_RUNTIME_DIR")?;
    Client::connect(&path).map_err(|err| format!("{}: {err}", path.display()))
}

fn call(oriel: &mut Client, request: Value) -> Result<Value, String> {
    match oriel.call(request, WAIT) {
        Ok(Ok(answer)) => Ok(answer),
        Ok(Err(refused)) => Err(refused.message),
        Err(err) => Err(err.to_string()),
    }
}

/// Waits while the session is locked.
fn unlocked(oriel: &mut Client) -> Result<(), String> {
    // Subscribed before asking, so that being opened meanwhile is heard.
    call(oriel, json!({"do": "subscribe"}))?;
    if call(oriel, json!({"do": "lock"}))?["locked"] != true {
        return Ok(());
    }
    loop {
        oriel.wait(None).map_err(|err| err.to_string())?;
        for incoming in oriel.dispatch().map_err(|err| err.to_string())? {
            if let Incoming::Event(event) = incoming
                && event["event"] == "lock"
                && event["locked"] == false
            {
                return Ok(());
            }
        }
    }
}

/// The screen that has the focus, by name.
fn focused(oriel: &mut Client) -> Result<Option<String>, String> {
    let outputs = call(oriel, json!({"do": "outputs"}))?;
    let all = outputs["outputs"].as_array().into_iter().flatten();
    let focused = all.into_iter().find(|output| output["focused"] == true);
    Ok(focused.and_then(|output| output["name"].as_str().map(str::to_owned)))
}
