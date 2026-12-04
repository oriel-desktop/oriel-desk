//! Runs the service, or with a subcommand does part of its work by itself,
//! which is how the parts are tried out: `record` records a screen into a
//! file with no service around.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use oriel_record::audio::Sound;
use oriel_record::capture::wayland;
use oriel_record::encode::{self, Codec, Quality};
use oriel_record::mux::Container;
use oriel_record::record::{self, Plan, State};
use oriel_record::service::{self, Paths};
use oriel_record::settings::{Settings, config_directory};

#[derive(Parser)]
#[command(version, about = "Screen recording for the oriel desktop")]
struct Cli {
    /// The socket to listen on
    #[arg(long, env = "ORIEL_RECORD_SOCKET", global = true)]
    socket: Option<PathBuf>,
    /// The file settings are kept in
    #[arg(long, global = true)]
    settings: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Records a screen into a file, with the settings kept unless told otherwise
    Record {
        /// The screen, as `wl_output` names it
        #[arg(long)]
        output: String,
        /// How many seconds to go on for
        #[arg(long, default_value_t = 5)]
        seconds: u64,
        /// h264 or hevc
        #[arg(long, value_parser = word::<Codec>)]
        codec: Option<Codec>,
        /// none, system, microphone or both
        #[arg(long, value_parser = word::<Sound>)]
        sound: Option<Sound>,
        /// low, medium or high
        #[arg(long, value_parser = word::<Quality>)]
        quality: Option<Quality>,
        /// The file; it is MP4 unless it ends in .mkv
        file: PathBuf,
    },
    /// Lists the screens there are
    Outputs,
    /// Says what the GPU can encode in
    Codecs,
}

/// Reads a word as the settings file has it.
fn word<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, String> {
    serde_json::from_value(serde_json::Value::String(text.to_owned()))
        .map_err(|_| format!("not one of the words it can be: {text}"))
}

/// `$XDG_RUNTIME_DIR/oriel/record.sock`, beside the compositor's.
fn default_socket() -> Option<PathBuf> {
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    Some(runtime.join("oriel/record.sock"))
}

fn record_for(plan: Plan, seconds: u64) -> Result<(), String> {
    let (reports, mut reported) = tokio::sync::mpsc::unbounded_channel();
    let path = plan.path.clone();
    let handle = record::start(plan, reports);
    let end = Instant::now() + Duration::from_secs(seconds);
    let mut began = None;
    loop {
        let report = match reported.try_recv() {
            Ok(report) => report,
            Err(_) => {
                if began.is_some_and(|_| Instant::now() >= end) {
                    handle.stop();
                }
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
        };
        match report.state {
            State::Recording => {
                let (width, height) = report.size.unwrap_or_default();
                println!("recording {width} × {height}");
                began = Some(Instant::now());
            }
            State::Stopped => {
                println!("{}", path.display());
                return Ok(());
            }
            State::Failed => return Err(report.error.unwrap_or_default()),
            State::Starting => {}
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let settings = cli
        .settings
        .unwrap_or_else(|| config_directory().join("oriel-record/settings.json"));
    let end = match cli.command {
        Some(Command::Record {
            output,
            seconds,
            codec,
            sound,
            quality,
            file,
        }) => {
            let kept = Settings::load(&settings);
            let container = match file.extension().is_some_and(|extension| extension == "mkv") {
                true => Container::Mkv,
                false => Container::Mp4,
            };
            let plan = Plan {
                id: 1,
                output,
                path: file,
                codec: codec.unwrap_or(kept.codec),
                quality: quality.unwrap_or(kept.quality),
                fps: kept.fps,
                cursor: kept.cursor,
                sound: sound.unwrap_or(kept.sound),
                container,
            };
            record_for(plan, seconds)
        }
        Some(Command::Outputs) => wayland::outputs().map(|outputs| {
            for output in outputs {
                println!(
                    "{}\t{} × {}\t{}",
                    output.name, output.width, output.height, output.description
                );
            }
        }),
        Some(Command::Codecs) => encode::codecs().map(|codecs| {
            for codec in codecs {
                println!("{}", codec.name());
            }
        }),
        None => match cli.socket.or_else(default_socket) {
            Some(socket) => tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime should start")
                .block_on(service::run(Paths { socket, settings }))
                .map_err(|error| error.to_string()),
            None => Err("XDG_RUNTIME_DIR is not set".to_owned()),
        },
    };
    match end {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("oriel-record: {error}");
            ExitCode::FAILURE
        }
    }
}
