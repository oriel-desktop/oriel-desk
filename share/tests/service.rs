//! The real program: two services, each with a socket of its own, sending
//! to each other over a real connection on this machine.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// A service, and the directory it keeps things in.
struct Service {
    child: Child,
    directory: PathBuf,
    socket: PathBuf,
}

impl Service {
    fn start(name: &str) -> Self {
        let directory =
            std::env::temp_dir().join(format!("oriel-share-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let socket = directory.join("share.sock");
        let settings = directory.join("settings.json");
        std::fs::write(
            &settings,
            json!({ "name": name, "directory": directory.join("in") }).to_string(),
        )
        .unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_oriel-share"))
            .args(["--socket".as_ref(), socket.as_os_str()])
            .args(["--settings".as_ref(), settings.as_os_str()])
            // Tests leave the machine's own Bluetooth alone.
            .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nonexistent")
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while UnixStream::connect(&socket).is_err() {
            assert!(Instant::now() < deadline, "the service did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        Self {
            child,
            directory,
            socket,
        }
    }

    fn connect(&self) -> Client {
        let stream = UnixStream::connect(&self.socket).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        Client {
            reader: BufReader::new(stream.try_clone().unwrap()),
            writer: stream,
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

struct Client {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl Client {
    fn line(&mut self) -> Value {
        let mut line = String::new();
        self.reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("not a line of JSON: {line:?}"))
    }

    /// Asks, and gives what comes back, past any events.
    fn ask(&mut self, request: Value) -> Value {
        writeln!(self.writer, "{request}").unwrap();
        loop {
            let line = self.line();
            if line.get("event").is_none() {
                return line;
            }
        }
    }

    fn ok(&mut self, request: Value) -> Value {
        let answer = self.ask(request);
        assert!(answer.get("err").is_none(), "{answer}");
        answer["ok"].clone()
    }

    /// Waits for a transfer to be in a state.
    fn until(&mut self, state: &str) -> Value {
        loop {
            let line = self.line();
            if line["event"] == "transfer" {
                if line["state"] == state {
                    return line;
                }
                assert!(
                    !matches!(
                        line["state"].as_str(),
                        Some("failed" | "rejected" | "cancelled")
                    ),
                    "{line}"
                );
            }
        }
    }
}

fn address(status: &Value) -> String {
    format!("127.0.0.1:{}", status["port"])
}

#[test]
fn answers_as_the_compositor_does() {
    let service = Service::start("answers");
    let mut client = service.connect();
    let hello = client.ask(json!({ "id": "a", "do": "hello" }));
    assert_eq!(hello["id"], "a");
    assert_eq!(hello["ok"]["service"], "oriel-share");
    assert_eq!(
        client.ask(json!({ "do": "nope" }))["err"]["code"],
        "bad-request"
    );
    assert_eq!(
        client.ask(json!({ "do": "accept", "transfer": 5 }))["err"]["code"],
        "failed"
    );
    assert_eq!(
        client.ask(json!({ "do": "reject", "transfer": 5 }))["err"]["code"],
        "not-found"
    );
}

#[test]
fn starts_hidden_with_nothing_listening() {
    let service = Service::start("hidden");
    let status = service.connect().ok(json!({ "do": "status" }));
    assert_eq!(status["visibility"], "hidden");
    assert_eq!(status["port"], 0);
}

#[test]
fn the_socket_is_the_users_alone() {
    use std::os::unix::fs::PermissionsExt;
    let service = Service::start("private");
    let mode = std::fs::metadata(&service.socket)
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn a_second_service_will_not_start() {
    let service = Service::start("first");
    let status = Command::new(env!("CARGO_BIN_EXE_oriel-share"))
        .args(["--socket".as_ref(), service.socket.as_os_str()])
        .args([
            "--settings".as_ref(),
            service.directory.join("other").as_os_str(),
        ])
        .status()
        .unwrap();
    assert!(!status.success());
    assert!(service.connect().ok(json!({ "do": "hello" }))["version"].is_string());
}

#[test]
fn settings_are_kept() {
    let service = Service::start("kept");
    let status = service
        .connect()
        .ok(json!({ "do": "set", "name": "new name" }));
    assert_eq!(status["name"], "new name");
    let text = std::fs::read_to_string(service.directory.join("settings.json")).unwrap();
    assert!(text.contains("new name"));
}

#[test]
fn a_file_goes_from_one_to_the_other() {
    let receiver = Service::start("receiver");
    let sender = Service::start("sender");
    let mut receiving = receiver.connect();
    receiving.ok(json!({ "do": "subscribe" }));
    let status = receiving.ok(json!({ "do": "set", "visibility": "visible" }));
    assert_ne!(status["port"], 0);

    let path = sender.directory.join("hello.txt");
    let contents = vec![b'x'; 3_000_000];
    std::fs::write(&path, &contents).unwrap();

    let mut sending = sender.connect();
    sending.ok(json!({ "do": "subscribe" }));
    let id = sending.ok(json!({ "do": "send", "address": address(&status), "files": [path] }));
    assert!(id.is_u64());

    let offer = receiving.until("waiting");
    assert_eq!(offer["peer"], "sender");
    assert_eq!(offer["files"], json!(["hello.txt"]));
    assert_eq!(offer["pin"], sending.until("waiting")["pin"]);

    receiving.ok(json!({ "do": "accept", "transfer": offer["id"] }));
    let done = receiving.until("done");
    assert_eq!(done["done"], 3_000_000);
    sending.until("done");
    let saved = Path::new(done["saved"][0].as_str().unwrap());
    assert_eq!(std::fs::read(saved).unwrap(), contents);

    let transfers = receiving.ok(json!({ "do": "transfers" }));
    assert_eq!(transfers[0]["state"], "done");
}

#[test]
fn it_can_take_what_arrives_without_asking() {
    let receiver = Service::start("autorx");
    let sender = Service::start("autotx");
    let mut receiving = receiver.connect();
    receiving.ok(json!({ "do": "subscribe" }));
    let status = receiving.ok(json!({ "do": "set", "visibility": "visible", "auto-accept": true }));
    assert_eq!(status["auto-accept"], true);

    let path = sender.directory.join("auto.txt");
    std::fs::write(&path, b"hello").unwrap();
    let mut sending = sender.connect();
    sending.ok(json!({ "do": "send", "address": address(&status), "files": [path] }));
    let done = receiving.until("done");
    let saved = Path::new(done["saved"][0].as_str().unwrap());
    assert_eq!(std::fs::read(saved).unwrap(), b"hello");
}

#[test]
fn text_can_be_turned_down() {
    let receiver = Service::start("textrx");
    let sender = Service::start("texttx");
    let mut receiving = receiver.connect();
    receiving.ok(json!({ "do": "subscribe" }));
    let status = receiving.ok(json!({ "do": "set", "visibility": "visible" }));

    let mut sending = sender.connect();
    sending.ok(json!({ "do": "subscribe" }));
    sending.ok(json!({ "do": "send", "address": address(&status), "text": "hello" }));
    let offer = receiving.until("waiting");
    receiving.ok(json!({ "do": "reject", "transfer": offer["id"] }));
    assert_eq!(receiving.until("rejected")["state"], "rejected");
    assert_eq!(sending.until("rejected")["state"], "rejected");
}

#[test]
fn going_hidden_stops_listening() {
    let service = Service::start("gone");
    let mut client = service.connect();
    let status = client.ok(json!({ "do": "set", "visibility": "visible" }));
    assert!(std::net::TcpStream::connect(address(&status)).is_ok());
    client.ok(json!({ "do": "set", "visibility": "hidden" }));
    assert!(std::net::TcpStream::connect(address(&status)).is_err());
}

#[test]
fn someone_must_be_named_to_send_to() {
    let service = Service::start("nobody");
    let mut client = service.connect();
    let answer = client.ask(json!({ "do": "send", "device": "nope", "text": "hi" }));
    assert_eq!(answer["err"]["code"], "not-found");
    let answer = client.ask(json!({ "do": "send", "text": "hi" }));
    assert_eq!(answer["err"]["code"], "bad-request");
    let answer = client.ask(json!({ "do": "send", "device": "a", "text": "" }));
    assert_eq!(answer["err"]["code"], "bad-request");
}

#[test]
fn send_on_the_command_line_reaches_the_interface() {
    let service = Service::start("pick");
    let mut client = service.connect();
    client.ok(json!({ "do": "subscribe" }));
    let status = Command::new(env!("CARGO_BIN_EXE_oriel-share"))
        .args(["--socket".as_ref(), service.socket.as_os_str()])
        .args(["send", "--text", "hi"])
        .status()
        .unwrap();
    assert!(status.success());
    loop {
        let line = client.line();
        if line["event"] == "pick" {
            assert_eq!(line["text"], "hi");
            return;
        }
    }
}
