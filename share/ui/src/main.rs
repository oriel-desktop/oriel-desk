//! oriel-share-ui: the window that sends through Nearby Share. It is
//! given what to send on its command line — files and folders, by path or
//! as `file://` addresses, or `--text` — or has it dropped on it or typed
//! into it, and shows the devices oriel-share finds, sending to the one
//! chosen. It is a program of its own on oriel-ui, started by the desk
//! (its menu of the desktop's files, and whatever asks oriel-share to
//! `pick`, as `oriel-share send` does) or by a file manager through its
//! desktop entry, and ends when its window is closed, telling the
//! service to stop looking for devices.
//!
//! How it looks is oriel-desk's, as oriel-config says (`mode` and
//! `font` in `oriel.desk`), read with the desk's own `config`, `look` and
//! `link`, shared as files.

mod lang;
mod share;
mod view;

#[allow(dead_code)]
#[path = "../../../src/config.rs"]
mod config;
#[allow(dead_code)]
#[path = "../../../src/link.rs"]
mod link;
#[allow(dead_code)]
#[path = "../../../src/look.rs"]
mod look;

use std::path::PathBuf;
use std::process::ExitCode;

use oriel_ui::*;
use serde_json::json;

use lang::tr;
use share::Share;
use view::State;

/// What the command line gives: files, or text.
#[derive(Debug, Default, PartialEq)]
struct Given {
    files: Vec<PathBuf>,
    text: Option<String>,
}

const USAGE: &str = "usage: oriel-share-ui [--text TEXT] [FILE…]";

/// Reads the command line: `--text TEXT`, and paths or `file://`
/// addresses, which are made absolute.
fn given(args: impl IntoIterator<Item = String>) -> Result<Given, String> {
    let mut g = Given::default();
    let mut args = args.into_iter();
    let mut options = true;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--" if options => options = false,
            "--text" if options => {
                g.text = Some(args.next().ok_or("--text wants the text")?);
            }
            "-h" | "--help" if options => return Err(USAGE.to_owned()),
            a if options && a.starts_with('-') && a.len() > 1 => {
                return Err(format!("unknown option {a}\n{USAGE}"));
            }
            a if a.starts_with("file://") => g.files.extend(file_paths(a.as_bytes())),
            a => g
                .files
                .push(std::path::absolute(a).unwrap_or_else(|_| a.into())),
        }
    }
    Ok(g)
}

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let given = match given(std::env::args().skip(1)) {
        Ok(g) => g,
        Err(why) => {
            eprintln!("{why}");
            return ExitCode::FAILURE;
        }
    };
    let window = Window::new(tr!("Nearby Share"))
        .app_id("oriel-share-ui")
        .size(440.0, 560.0)
        .min_size(340.0, 420.0);
    let run = App::new()
        .window(window, move || {
            config::start();
            look::follow();
            let state = State {
                share: Share::start(),
                files: signal(given.files.clone()),
                typed: signal(given.text.clone().unwrap_or_default()),
            };
            view::window_view(state)
        })
        .run();
    // Nobody is looking at the devices any more.
    let _ = share::ask(json!({"do": "discover", "on": false}));
    if let Err(err) = run {
        eprintln!("oriel-share-ui: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn command_line() {
        let g = given(args(&["/tmp/a b.png", "file:///tmp/c%20d.txt"])).unwrap();
        assert_eq!(
            g.files,
            [PathBuf::from("/tmp/a b.png"), PathBuf::from("/tmp/c d.txt")]
        );
        assert_eq!(g.text, None);

        let g = given(args(&["--text", "https://example.org"])).unwrap();
        assert!(g.files.is_empty());
        assert_eq!(g.text.as_deref(), Some("https://example.org"));

        let g = given(args(&["--", "--text"])).unwrap();
        assert!(g.files[0].ends_with("--text") && g.files[0].is_absolute());

        assert!(given(args(&["--nope"])).is_err());
        assert!(given(args(&["--text"])).is_err());
    }
}
