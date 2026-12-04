//! oriel-notify: the desktop's notifications. Run as it is, it is the
//! service (`service`): the server of `org.freedesktop.Notifications` on
//! the session bus (`bus`), which keeps every notification until the
//! user is done with it and tells whoever shows them (oriel-desk) on
//! its socket. With a subcommand it talks to the one that
//! runs, from a command line.

mod bus;
mod chime;
mod notification;
mod service;
mod settings;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use oriel_ipc::client::{Client, Incoming};
use serde_json::{Value, json};

#[derive(Parser)]
#[command(version, about = "Notifications for the oriel desktop")]
struct Cli {
    /// The socket to listen on, or to connect to
    #[arg(long, env = "ORIEL_NOTIFY_SOCKET", global = true)]
    socket: Option<PathBuf>,
    /// The file the user's choices (do not disturb, sound) are kept in
    #[arg(long, env = "ORIEL_NOTIFY_SETTINGS")]
    settings: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Prints the notifications there are, the newest first
    List,
    /// Prints what happens, a line each time, starting with what there is
    Watch,
    /// Dismisses one notification
    Dismiss { id: u32 },
    /// Dismisses every notification
    Clear,
    /// Turns do-not-disturb on or off, or says whether it is on
    Quiet {
        #[arg(value_parser = ["on", "off"])]
        on: Option<String>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let Some(socket) = cli
        .socket
        .or_else(|| oriel_ipc::socket_path("notify", "ORIEL_NOTIFY_SOCKET"))
    else {
        eprintln!("oriel-notify: XDG_RUNTIME_DIR is not set, and no --socket was given");
        return ExitCode::FAILURE;
    };
    let result = match cli.command {
        None => serve(socket, cli.settings),
        Some(command) => ask(socket, command),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("oriel-notify: {error}");
            ExitCode::FAILURE
        }
    }
}

fn serve(socket: PathBuf, settings: Option<PathBuf>) -> Result<(), String> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let settings = settings
        .or_else(settings::default_path)
        .ok_or("neither XDG_STATE_HOME nor HOME is set, and no --settings was given")?;
    // Beside the socket: `…/oriel/notify/`.
    let pictures = socket.with_extension("");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    runtime.block_on(async {
        let listener = oriel_ipc::server::listen(&socket, "oriel-notify")
            .await
            .map_err(|error| format!("{}: {error}", socket.display()))?;
        let paths = service::Paths { pictures, settings };
        service::run(listener, paths).await
    })
}

const WAIT: Duration = Duration::from_secs(5);

fn ask(socket: PathBuf, command: Command) -> Result<(), String> {
    let mut client =
        Client::connect(&socket).map_err(|error| format!("{}: {error}", socket.display()))?;
    let mut call = |request: Value| -> Result<Value, String> {
        client
            .call(request, WAIT)
            .map_err(|error| error.to_string())?
            .map_err(|refusal| refusal.to_string())
    };
    match command {
        Command::List => {
            let all = call(json!({ "do": "list" }))?;
            let pretty = serde_json::to_string_pretty(&all["notifications"]);
            println!("{}", pretty.unwrap_or_default());
        }
        Command::Dismiss { id } => {
            call(json!({ "do": "dismiss", "notification": id }))?;
        }
        Command::Clear => {
            call(json!({ "do": "dismiss-all" }))?;
        }
        Command::Quiet { on: None } => {
            let all = call(json!({ "do": "list" }))?;
            let on = all["quiet"].as_bool().unwrap_or(false);
            println!("{}", if on { "on" } else { "off" });
        }
        Command::Quiet { on: Some(on) } => {
            call(json!({ "do": "set", "quiet": on == "on" }))?;
        }
        Command::Watch => {
            call(json!({ "do": "subscribe" }))?;
            watch(client)?;
        }
    }
    Ok(())
}

/// Prints events until the service goes away.
fn watch(mut client: Client) -> Result<(), String> {
    loop {
        match client.dispatch() {
            Ok(incoming) => {
                for each in incoming {
                    if let Incoming::Event(event) = each {
                        println!("{event}");
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Err("the service went away".into());
            }
            Err(error) => return Err(error.to_string()),
        }
        client.wait(None).map_err(|error| error.to_string())?;
    }
}
