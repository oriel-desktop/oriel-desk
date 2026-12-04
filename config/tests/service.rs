//! The real binary, run as the service in a directory of its own, and
//! talked to as a settings program and an input method would.

use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use oriel_ipc::Code;
use oriel_ipc::client::{Client, Incoming};
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(5);

struct Running {
    child: Child,
    socket: PathBuf,
    directory: PathBuf,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(name: &str) -> Running {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    run_in(root)
}

/// Runs the service again on what an earlier one kept.
fn run_in(root: PathBuf) -> Running {
    let socket = root.join("config.sock");
    let directory = root.join("settings");
    let child = settings(&socket)
        .env("ORIEL_CONFIG_DIR", &directory)
        .arg("--service")
        .spawn()
        .unwrap();
    let running = Running {
        child,
        socket,
        directory,
    };
    let until = Instant::now() + WAIT;
    while Client::connect(&running.socket).is_err() {
        assert!(Instant::now() < until, "the service did not come up");
        std::thread::sleep(Duration::from_millis(10));
    }
    running
}

/// The binary, told where the socket is.
fn settings(socket: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_oriel-config"));
    command
        .env("ORIEL_CONFIG_SOCKET", socket)
        .env_remove("ORIEL_CONFIG_DIR");
    command
}

fn connect(path: &Path) -> Client {
    Client::connect(path).unwrap()
}

/// The events that come until nothing more does for a moment.
fn events(client: &mut Client) -> Vec<Value> {
    let mut events = Vec::new();
    loop {
        client.wait(Some(Duration::from_millis(200))).unwrap();
        let incoming = client.dispatch().unwrap();
        if incoming.is_empty() {
            return events;
        }
        events.extend(incoming.into_iter().filter_map(|incoming| match incoming {
            Incoming::Event(event) => Some(event),
            Incoming::Answer { .. } => None,
        }));
    }
}

/// What comes after it in the session waits for this, and connects once,
/// at once; one that finds another running has nothing to wait for either.
#[test]
fn systemd_hears_that_it_is_ready_once_it_can_be_connected_to() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("ready");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let systemd = UnixDatagram::bind(root.join("notify")).unwrap();
    systemd.set_read_timeout(Some(WAIT)).unwrap();
    let hears = || {
        let mut said = [0; 64];
        let length = systemd.recv(&mut said).unwrap();
        assert_eq!(&said[..length], b"READY=1");
    };
    let socket = root.join("config.sock");
    let start = || Running {
        child: settings(&socket)
            .env("ORIEL_CONFIG_DIR", root.join("settings"))
            .env("NOTIFY_SOCKET", root.join("notify"))
            .arg("--service")
            .spawn()
            .unwrap(),
        socket: socket.clone(),
        directory: root.join("settings"),
    };
    let _service = start();
    hears();
    connect(&socket);

    let mut another = start();
    hears();
    assert!(another.child.wait().unwrap().success());
}

#[test]
fn an_input_method_hears_what_the_settings_program_sets() {
    let service = start("im");
    let mut settings = connect(&service.socket);
    settings
        .call(
            json!({ "do": "set", "settings": { "oriel.im": { "skin": "dark" } } }),
            WAIT,
        )
        .unwrap()
        .unwrap();

    // It hears what is set when it starts following, then what changes.
    let mut im = connect(&service.socket);
    let subscribed = im.call(
        json!({ "do": "subscribe", "namespaces": ["oriel.im"] }),
        WAIT,
    );
    assert_eq!(subscribed.unwrap(), Ok(Value::Null));
    assert_eq!(
        events(&mut im),
        [json!({ "event": "settings", "settings": { "oriel.im": { "skin": "dark" } } })]
    );

    // A change to another namespace, or one that changes nothing, is not
    // told to it; one change of several keys is told as one event.
    for change in [
        json!({ "oriel.shell": { "bar": "top" } }),
        json!({ "oriel.im": { "skin": "dark" } }),
        json!({ "oriel.im": { "candidates": 7, "skin": null }, "oriel.shell": { "bar": "bottom" } }),
    ] {
        settings
            .call(json!({ "do": "set", "settings": change }), WAIT)
            .unwrap()
            .unwrap();
    }
    assert_eq!(
        events(&mut im),
        [
            json!({ "event": "changed", "settings": { "oriel.im": { "candidates": 7, "skin": null } } })
        ]
    );

    // And it is kept, a file for each namespace.
    let kept: Value =
        serde_json::from_slice(&std::fs::read(service.directory.join("oriel.im.json")).unwrap())
            .unwrap();
    assert_eq!(kept, json!({ "candidates": 7 }));
    assert!(service.directory.join("oriel.shell.json").exists());
}

#[test]
fn what_is_kept_is_there_after_a_restart() {
    let service = start("restart");
    let mut client = connect(&service.socket);
    client
        .call(
            json!({ "do": "set", "settings": { "a": { "n": [1, 2] } } }),
            WAIT,
        )
        .unwrap()
        .unwrap();
    let root = service.directory.parent().unwrap().to_path_buf();
    drop(client);
    drop(service);

    let again = run_in(root);
    let mut client = connect(&again.socket);
    let got = client
        .call(json!({ "do": "get", "namespaces": ["a"] }), WAIT)
        .unwrap();
    assert_eq!(got, Ok(json!({ "a": { "n": [1, 2] } })));
}

#[test]
fn mistakes_are_refused_and_change_nothing() {
    let service = start("wrong");
    let mut client = connect(&service.socket);
    for request in [
        json!({ "do": "set", "settings": { "ok": { "x": 1 }, "../x": { "x": 1 } } }),
        json!({ "do": "set", "settings": { "ok": 1 } }),
        json!({ "do": "get", "namespaces": ["a/b"] }),
        json!({ "do": "subscribe", "extra": true }),
        json!({ "do": "fly" }),
    ] {
        let refused = client.call(request.clone(), WAIT).unwrap();
        assert_eq!(refused.unwrap_err().code, Code::BadRequest, "{request}");
    }
    assert_eq!(
        client.call(json!({ "do": "get" }), WAIT).unwrap(),
        Ok(json!({}))
    );
    let hello = client
        .call(json!({ "do": "hello" }), WAIT)
        .unwrap()
        .unwrap();
    assert_eq!(hello["service"], "oriel-config");
}

#[test]
fn the_command_line_sets_and_gets() {
    let service = start("cli");
    let run = |arguments: &[&str]| {
        let output = settings(&service.socket).args(arguments).output().unwrap();
        assert!(
            output.status.success(),
            "{arguments:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    run(&["set", "oriel.im", "candidates", "9"]);
    run(&["set", "oriel.im", "skin", "dark"]);
    let got: Value = serde_json::from_str(&run(&["get", "oriel.im"])).unwrap();
    assert_eq!(
        got,
        json!({ "oriel.im": { "candidates": 9, "skin": "dark" } })
    );
    run(&["unset", "oriel.im", "skin"]);
    let got: Value = serde_json::from_str(&run(&["get"])).unwrap();
    assert_eq!(got, json!({ "oriel.im": { "candidates": 9 } }));
}

#[test]
fn one_runs() {
    let service = start("one");
    // A second one started as the service leaves it to the first.
    let second = settings(&service.socket).arg("--service").status().unwrap();
    assert!(second.success());
    let mut client = connect(&service.socket);
    let window = client.call(json!({ "do": "show" }), WAIT).unwrap();
    assert_eq!(window.unwrap_err().code, Code::BadRequest);
}
