//! What can be said from a command line to the one that runs: `get`,
//! `set`, `unset`, `watch` and `reload`.

use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use oriel_ipc::client::{Client, Incoming};
use serde_json::{Value, json};

/// The words that are commands rather than a page to show.
pub const COMMANDS: [&str; 5] = ["get", "set", "unset", "watch", "reload"];

pub const USAGE: &str = "\
usage: oriel-config --service          keeps the settings, for the whole session
       oriel-config get [NAMESPACE…]
       oriel-config set NAMESPACE KEY VALUE   (VALUE as JSON, else a string)
       oriel-config unset NAMESPACE KEY
       oriel-config watch [NAMESPACE…]
       oriel-config reload            after the files were changed by hand";

const WAIT: Duration = Duration::from_secs(5);

/// Runs a command (`args[0]` one of [`COMMANDS`]) against `socket`.
pub fn run(socket: &Path, args: &[String]) -> ExitCode {
    match ask(socket, args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("oriel-config: {error}");
            ExitCode::FAILURE
        }
    }
}

fn ask(socket: &Path, args: &[String]) -> Result<(), String> {
    let mut client =
        Client::connect(socket).map_err(|error| format!("{}: {error}", socket.display()))?;
    let mut call = |request: Value| -> Result<Value, String> {
        client
            .call(request, WAIT)
            .map_err(|error| error.to_string())?
            .map_err(|refusal| refusal.to_string())
    };
    let rest = &args[1..];
    let namespaces = (!rest.is_empty()).then_some(rest);
    match (args[0].as_str(), rest) {
        ("get", _) => {
            let settings = call(json!({ "do": "get", "namespaces": namespaces }))?;
            println!(
                "{}",
                serde_json::to_string_pretty(&settings).unwrap_or_default()
            );
        }
        ("set", [namespace, key, value]) => {
            let value = serde_json::from_str(value).unwrap_or(Value::String(value.clone()));
            call(json!({ "do": "set", "settings": { namespace: { key: value } } }))?;
        }
        ("unset", [namespace, key]) => {
            call(json!({ "do": "set", "settings": { namespace: { key: null } } }))?;
        }
        ("reload", []) => {
            call(json!({ "do": "reload" }))?;
        }
        ("watch", _) => {
            call(json!({ "do": "subscribe", "namespaces": namespaces }))?;
            return watch(client);
        }
        _ => return Err(USAGE.into()),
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
