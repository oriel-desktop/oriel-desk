//! Runs the service, or with `send` asks it to offer something: which
//! device to is for the interface to ask.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use oriel_share::service::{self, Paths};
use oriel_share::settings::config_directory;
use serde_json::{Value, json};

#[derive(Parser)]
#[command(version, about = "Quick Share for the oriel desktop")]
struct Cli {
    /// The socket to listen or connect on
    #[arg(long, env = "ORIEL_SHARE_SOCKET", global = true)]
    socket: Option<PathBuf>,
    /// The file settings are kept in
    #[arg(long, global = true)]
    settings: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Offers files, folders or text; the interface asks which device to
    Send {
        /// Text to send, rather than files
        #[arg(long, conflicts_with = "files")]
        text: Option<String>,
        /// Files, or folders, which go with all the files in them
        files: Vec<PathBuf>,
    },
}

/// `$XDG_RUNTIME_DIR/oriel/share.sock`, beside the compositor's.
fn default_socket() -> Option<PathBuf> {
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    Some(runtime.join("oriel/share.sock"))
}

/// Asks the running service to pass this on to the interface.
fn pick(socket: &PathBuf, request: &Value) -> Result<(), String> {
    let describe = |error: std::io::Error| format!("{}: {error}", socket.display());
    let mut stream = UnixStream::connect(socket).map_err(describe)?;
    writeln!(stream, "{request}").map_err(describe)?;
    let mut answer = String::new();
    BufReader::new(stream)
        .read_line(&mut answer)
        .map_err(describe)?;
    let answer: Value = serde_json::from_str(&answer).map_err(|error| error.to_string())?;
    match answer.get("err") {
        Some(error) => Err(error["message"].as_str().unwrap_or("it failed").to_owned()),
        None => Ok(()),
    }
}

fn absolute(path: PathBuf) -> PathBuf {
    std::path::absolute(&path).unwrap_or(path)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let Some(socket) = cli.socket.or_else(default_socket) else {
        eprintln!("oriel-share: XDG_RUNTIME_DIR is not set");
        return ExitCode::FAILURE;
    };

    let end = match cli.command {
        Some(Command::Send { text, files }) => {
            if text.is_none() && files.is_empty() {
                Err("nothing to send".to_owned())
            } else {
                let request = match text {
                    Some(text) => json!({ "do": "pick", "text": text }),
                    None => {
                        let files: Vec<_> = files.into_iter().map(absolute).collect();
                        json!({ "do": "pick", "files": files })
                    }
                };
                pick(&socket, &request)
            }
        }
        None => {
            let settings = cli
                .settings
                .unwrap_or_else(|| config_directory().join("oriel-share/settings.json"));
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime should start");
            runtime
                .block_on(service::run(Paths { socket, settings }))
                .map_err(|error| error.to_string())
        }
    };
    match end {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("oriel-share: {error}");
            ExitCode::FAILURE
        }
    }
}
