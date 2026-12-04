//! oriel-config: where every program of the desktop keeps its settings,
//! for the whole session (`oriel-config.service` starts it as
//! `--service`). They are kept by namespace, one JSON file each (`store`),
//! and told over a socket to whoever follows them (`serve`); its command
//! line says to the one that runs what a person would (`command`).
//!
//! It is a process of its own, apart from the settings window, so that
//! what every program follows does not go away when something goes wrong
//! with what is drawn, and so that the window need not be kept for the
//! whole session to keep them.

mod command;
mod serve;
mod store;
#[path = "../../src/systemd.rs"]
mod systemd;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use oriel_ipc::client::Client;

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(socket) = oriel_ipc::socket_path("config", "ORIEL_CONFIG_SOCKET") else {
        eprintln!("oriel-config: XDG_RUNTIME_DIR is not set");
        return ExitCode::FAILURE;
    };
    match args.first().map(String::as_str) {
        Some(word) if command::COMMANDS.contains(&word) => command::run(&socket, &args),
        Some("--service") if args.len() == 1 => keep(&socket),
        _ => {
            eprintln!("{}", command::USAGE);
            ExitCode::FAILURE
        }
    }
}

/// Keeps the settings until the session ends, unless one runs already.
fn keep(socket: &Path) -> ExitCode {
    if Client::connect(socket).is_ok() {
        log::info!("another is running; it keeps the settings");
        systemd::tell("READY=1");
        return ExitCode::SUCCESS;
    }
    let Some(directory) = std::env::var_os("ORIEL_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            let config = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?;
            Some(config.join("oriel-config"))
        })
    else {
        log::error!("neither XDG_CONFIG_HOME nor HOME is set");
        return ExitCode::FAILURE;
    };
    let store = match store::Store::open(directory.clone()) {
        Ok(store) => store,
        Err(error) => {
            log::error!("{}: {error}", directory.display());
            return ExitCode::FAILURE;
        }
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime for the socket");
    runtime.block_on(async {
        match oriel_ipc::server::listen(socket, "oriel-config").await {
            Ok(listener) => {
                // Whoever starts now can connect.
                systemd::tell("READY=1");
                serve::run(store, listener).await
            }
            Err(error) => log::error!("{}: {error}", socket.display()),
        }
    });
    ExitCode::FAILURE
}
