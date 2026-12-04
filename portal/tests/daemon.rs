//! The daemon as it runs: on a bus of its own (`dbus-daemon`), beside a
//! made-up oriel that answers what it is asked and remembers it, asked
//! what the portal and players ask.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::{Map, Value, json};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value as Variant};
use zbus::{Connection, MatchRule, MessageStream};

const NAME: &str = "org.freedesktop.impl.portal.desktop.oriel";
const DESKTOP: &str = "/org/freedesktop/portal/desktop";
const SHORTCUTS: &str = "org.freedesktop.impl.portal.GlobalShortcuts";

type Options = HashMap<String, OwnedValue>;

/// Ends what it started when the test does.
struct Ends(Vec<Child>);

impl Drop for Ends {
    fn drop(&mut self) {
        for child in &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// What the made-up oriel was asked: on which connection, what, and
/// what it answered.
type Asked = (usize, Value, Value);

/// An oriel that answers every request, and keeps what it was asked and
/// the connections themselves.
#[derive(Clone, Default)]
struct Fake {
    asked: Arc<Mutex<Vec<Asked>>>,
    connections: Arc<Mutex<Vec<UnixStream>>>,
}

impl Fake {
    fn listen(&self, path: &PathBuf) {
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path).unwrap();
        let fake = self.clone();
        std::thread::spawn(move || {
            let held = Arc::new(Mutex::new(0u64));
            for stream in listener.incoming() {
                let stream = stream.unwrap();
                let number = {
                    let mut connections = fake.connections.lock().unwrap();
                    connections.push(stream.try_clone().unwrap());
                    connections.len() - 1
                };
                let (fake, held) = (fake.clone(), held.clone());
                std::thread::spawn(move || fake.serve(number, stream, &held));
            }
        });
    }

    fn serve(&self, number: usize, stream: UnixStream, held: &Mutex<u64>) {
        let mut writer = stream.try_clone().unwrap();
        for line in BufReader::new(stream).lines() {
            let Ok(line) = line else { return };
            let request: Value = serde_json::from_str(&line).unwrap();
            let ok = match request["do"].as_str().unwrap() {
                "inhibit" => {
                    let mut held = held.lock().unwrap();
                    *held += 1;
                    json!(*held)
                }
                "bind-shortcut" => request["keys"].clone(),
                "windows" => json!([
                    {"id": 1, "identifier": "6aec3730-1", "app": "org.example.Notes", "title": "Notes", "rect": [10, 20, 300, 200], "focused": true, "minimized": false},
                    // As an older oriel tells of a window: with nothing
                    // to capture it by.
                    {"id": 2, "app": "org.example.Old", "title": "Old", "rect": [0, 0, 100, 100]},
                ]),
                // The second has two pixels to a logical one.
                "outputs" => json!({"outputs": [
                    {"name": "DP-1", "description": "A screen", "rect": [0, 0, 320, 200], "pixels": [320, 200]},
                    {"name": "HDMI-A-1", "description": "Another", "rect": [320, 0, 160, 120], "pixels": [320, 240]},
                ]}),
                "screenshot" => {
                    draw(&request);
                    Value::Null
                }
                _ => Value::Null,
            };
            let answer = json!({"id": request["id"], "ok": ok});
            self.asked.lock().unwrap().push((number, request, ok));
            if writeln!(writer, "{answer}").is_err() {
                return;
            }
        }
    }

    fn tell(&self, event: Value) {
        let connections = self.connections.lock().unwrap();
        let mut last = connections.last().unwrap();
        writeln!(last, "{event}").unwrap();
    }

    fn cut(&self) {
        let connections = self.connections.lock().unwrap();
        let _ = connections
            .last()
            .unwrap()
            .shutdown(std::net::Shutdown::Both);
    }

    fn connections(&self) -> usize {
        self.connections.lock().unwrap().len()
    }

    /// What it was asked to do like this, on a connection from `from` on,
    /// with what it answered.
    fn found(
        &self,
        from: usize,
        what: &str,
        about: impl Fn(&Value) -> bool,
    ) -> Vec<(Value, Value)> {
        let asked = self.asked.lock().unwrap();
        let like = asked.iter().filter(|(number, request, _)| {
            *number >= from && request["do"] == what && about(request)
        });
        like.map(|(_, request, answer)| (request.clone(), answer.clone()))
            .collect()
    }

    /// Waits until it was asked that `times` times.
    fn wait(
        &self,
        from: usize,
        times: usize,
        what: &str,
        about: impl Fn(&Value) -> bool,
    ) -> Vec<(Value, Value)> {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            let found = self.found(from, what, &about);
            if found.len() >= times {
                return found;
            }
            assert!(Instant::now() < until, "oriel was never asked to {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// A made-up oriel-config: the desk's keys, told to whoever subscribed
/// and changed by `set`, by the daemon or the test.
#[derive(Clone, Default)]
struct Settings {
    desk: Arc<Mutex<Map<String, Value>>>,
    subscribed: Arc<Mutex<Vec<UnixStream>>>,
    /// Every `set` is refused while this is so.
    refusing: Arc<AtomicBool>,
}

impl Settings {
    fn listen(&self, path: &PathBuf) {
        let listener = UnixListener::bind(path).unwrap();
        let settings = self.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let settings = settings.clone();
                std::thread::spawn(move || settings.serve(stream.unwrap()));
            }
        });
    }

    fn serve(&self, stream: UnixStream) {
        let mut writer = stream.try_clone().unwrap();
        for line in BufReader::new(stream).lines() {
            let Ok(line) = line else { return };
            let request: Value = serde_json::from_str(&line).unwrap();
            let id = &request["id"];
            match request["do"].as_str().unwrap() {
                "subscribe" => {
                    assert_eq!(request["namespaces"], json!(["oriel.desk"]));
                    let desk = self.desk.lock().unwrap().clone();
                    let _ = writeln!(writer, "{}", json!({"id": id, "ok": null}));
                    let all = json!({"event": "settings", "settings": {"oriel.desk": desk}});
                    let _ = writeln!(writer, "{all}");
                    self.subscribed.lock().unwrap().push(writer.try_clone().unwrap());
                }
                "set" if self.refusing.load(Ordering::SeqCst) => {
                    let refused = json!({"code": "failed", "message": "the disk is full"});
                    let _ = writeln!(writer, "{}", json!({"id": id, "err": refused}));
                }
                "set" => {
                    let _ = writeln!(writer, "{}", json!({"id": id, "ok": null}));
                    self.set(request["settings"]["oriel.desk"].clone());
                }
                other => panic!("oriel-config is not asked to {other}"),
            }
        }
    }

    /// Sets keys of the desk's as oriel-config does (`null` unsets one),
    /// and tells whoever subscribed.
    fn set(&self, keys: Value) {
        let mut desk = self.desk.lock().unwrap();
        for (key, value) in keys.as_object().unwrap() {
            match value {
                Value::Null => desk.remove(key),
                value => desk.insert(key.clone(), value.clone()),
            };
        }
        let changed = json!({"event": "changed", "settings": {"oriel.desk": keys}});
        let mut subscribed = self.subscribed.lock().unwrap();
        subscribed.retain_mut(|stream| writeln!(stream, "{changed}").is_ok());
    }

    fn get(&self, key: &str) -> Value {
        let desk = self.desk.lock().unwrap();
        desk.get(key).cloned().unwrap_or_default()
    }
}

/// Waits until something is so.
async fn until(what: &str, so: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
    while !so() {
        assert!(Instant::now() < until, "{what} never came to be");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Draws a screen as the made-up oriel has it into the file asked for:
/// each pixel says where it is, red the column, green the row, and blue
/// which screen.
fn draw(request: &Value) {
    let (which, width, height) = match request["output"].as_str() {
        Some("HDMI-A-1") => (2, 320, 240),
        _ => (1, 320, 200),
    };
    let mut file = format!("P6\n{width} {height}\n255\n").into_bytes();
    for row in 0..height {
        for column in 0..width {
            file.extend([column as u8, row as u8, which]);
        }
    }
    std::fs::write(request["path"].as_str().unwrap(), file).unwrap();
}

/// A bus of its own, and its address. What it starts as asked for (the
/// portal's permission store) has the test's directory as its data, not
/// the user's.
fn bus(ends: &mut Ends, dir: &std::path::Path) -> Option<String> {
    let mut daemon = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--print-address"])
        .env("XDG_DATA_HOME", dir)
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut address = String::new();
    BufReader::new(daemon.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    ends.0.push(daemon);
    Some(address.trim().to_owned())
}

async fn connect(address: &str) -> Connection {
    zbus::connection::Builder::address(address)
        .unwrap()
        .build()
        .await
        .unwrap()
}

async fn call<B, R>(bus: &Connection, path: &str, interface: &str, method: &str, body: &B) -> R
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
    R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
{
    let reply = bus
        .call_method(Some(NAME), path, Some(interface), method, body)
        .await
        .unwrap();
    reply.body().deserialize().unwrap()
}

/// A bus, a made-up oriel and the daemon beside them, in a directory of
/// the test's own, which is its home and runtime directory.
struct Session {
    ends: Ends,
    address: String,
    fake: Fake,
    settings: Settings,
    dir: PathBuf,
    bus: Connection,
    /// The daemon's process.
    pid: u32,
}

impl Session {
    async fn start(name: &str) -> Option<Self> {
        let mut ends = Ends(Vec::new());
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let Some(address) = bus(&mut ends, &dir) else {
            eprintln!("skipped: there is no dbus-daemon");
            return None;
        };
        let fake = Fake::default();
        fake.listen(&dir.join("oriel.sock"));
        let settings = Settings::default();
        settings.listen(&dir.join("config.sock"));
        let bus = connect(&address).await;
        let mut session = Self {
            ends,
            address,
            fake,
            settings,
            dir,
            bus,
            pid: 0,
        };
        session.daemon().await;
        Some(session)
    }

    /// Starts the daemon, or again, and waits until it has its name.
    async fn daemon(&mut self) {
        let daemon = Command::new(env!("CARGO_BIN_EXE_xdg-desktop-portal-oriel"))
            .env("DBUS_SESSION_BUS_ADDRESS", &self.address)
            // logind is asked of on the test's bus too (`Logind`).
            .env("DBUS_SYSTEM_BUS_ADDRESS", &self.address)
            .env("ORIEL_SOCKET", self.dir.join("oriel.sock"))
            .env("ORIEL_PORTAL_SOCKET", self.socket())
            .env("ORIEL_CONFIG_SOCKET", self.dir.join("config.sock"))
            .env("XDG_DATA_HOME", &self.dir)
            .env("ORIEL_SCREENCAST", self.dir.join("screencast"))
            .env("ORIEL_PORTAL_ASK", self.dir.join("ask"))
            .spawn()
            .unwrap();
        self.pid = daemon.id();
        self.ends.0.push(daemon);
        let dbus = zbus::fdo::DBusProxy::new(&self.bus).await.unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while !dbus.name_has_owner(NAME.try_into().unwrap()).await.unwrap() {
            assert!(Instant::now() < until, "the daemon never took its name");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn socket(&self) -> PathBuf {
        self.dir.join("portal.sock")
    }

    /// Puts a made-up `oriel-portal-ask` where the daemon looks for it
    /// (until then, the user cannot be asked), and hands back what the
    /// test answers its questions with.
    fn asker(&self) -> Asker {
        let dir = self.dir.join("asked");
        std::fs::create_dir_all(&dir).unwrap();
        let program = self.dir.join("ask");
        std::fs::write(&program, ASKS).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        Asker {
            dir,
            seen: Default::default(),
        }
    }

    /// Ends the daemon, and waits until its name is free.
    async fn stop(&mut self) {
        let mut daemon = self.ends.0.pop().unwrap();
        daemon.kill().unwrap();
        daemon.wait().unwrap();
        let dbus = zbus::fdo::DBusProxy::new(&self.bus).await.unwrap();
        while dbus.name_has_owner(NAME.try_into().unwrap()).await.unwrap() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

#[tokio::test]
async fn what_programs_ask_is_told_to_oriel_and_asked_again_when_it_is_lost() {
    let Some(session) = Session::start("asked").await else {
        return;
    };
    let (bus, fake, address, pid) = (&session.bus, &session.fake, &session.address, session.pid);

    // The screensaver, as players ask it.
    let saver = "/org/freedesktop/ScreenSaver";
    let saving = "org.freedesktop.ScreenSaver";
    let cookie: u32 = call(bus, saver, saving, "Inhibit", &("Player", "a film")).await;
    fake.wait(0, 1, "inhibit", |request| request["who"] == "Player");

    // A shortcut, on the key the program would rather have.
    let session = ObjectPath::try_from("/org/freedesktop/portal/desktop/session/1_1/keys").unwrap();
    let handle = ObjectPath::try_from("/org/freedesktop/portal/desktop/request/1_1/keys").unwrap();
    let none = HashMap::<&str, Variant>::new();
    let create = (&handle, &session, "org.example.App", &none);
    let (code, _): (u32, Options) = call(bus, DESKTOP, SHORTCUTS, "CreateSession", &create).await;
    assert_eq!(code, 0);
    let options = HashMap::from([
        ("description", Variant::from("Play")),
        ("preferred_trigger", Variant::from("LOGO+p")),
    ]);
    // The desktop's own key it is not given: oriel would take it from
    // the desktop for the program.
    let launch = HashMap::from([
        ("description", Variant::from("Launch")),
        ("preferred_trigger", Variant::from("LOGO+l")),
    ]);
    let wanted = vec![("play", options), ("launch", launch)];
    let bind = (&handle, &session, wanted, "", &none);
    let (code, results): (u32, Options) =
        call(bus, DESKTOP, SHORTCUTS, "BindShortcuts", &bind).await;
    assert_eq!(code, 0);
    let bound = fake.wait(0, 2, "bind-shortcut", |_| true);
    assert_eq!(bound[0].0["shortcut"], "org.example.App:play");
    assert_eq!(bound[0].0["keys"], json!(["Super+p"]));
    assert_eq!(bound[1].0["shortcut"], "org.example.App:launch");
    assert_eq!(bound[1].0["keys"], json!([]));
    let told: Vec<(String, Options)> = results["shortcuts"]
        .try_clone()
        .unwrap()
        .try_into()
        .unwrap();
    let keys = |id: &str| {
        let (_, about) = told.iter().find(|(told, _)| told == id).unwrap();
        String::try_from(about["trigger_description"].try_clone().unwrap()).unwrap()
    };
    assert_eq!(
        (keys("play").as_str(), keys("launch").as_str()),
        ("Super+p", "")
    );

    // Its key, told to the session that has it.
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(SHORTCUTS)
        .unwrap()
        .member("Activated")
        .unwrap()
        .build();
    let mut activated = MessageStream::for_match_rule(rule, bus, None)
        .await
        .unwrap();
    fake.tell(json!({"event": "shortcut", "shortcut": "org.example.App:play", "pressed": true}));
    let signal = tokio::time::timeout(Duration::from_secs(5), activated.next());
    let signal = signal.await.expect("no Activated").unwrap().unwrap();
    let (told, id, _, _): (OwnedObjectPath, String, u64, Options) =
        signal.body().deserialize().unwrap();
    assert_eq!(told.as_str(), session.as_str());
    assert_eq!(id, "play");

    // oriel forgets all of it with the connection: it is asked again.
    let before = fake.connections();
    fake.cut();
    let again = fake.wait(before, 1, "inhibit", |_| true);
    fake.wait(before, 1, "bind-shortcut", |request| {
        request["keys"] == json!(["Super+p"])
    });
    let film = again.iter().find(|(request, _)| request["who"] == "Player");
    let film = film.unwrap().1.clone();

    // And let go of there, by the number oriel gave it then.
    let (): () = call(bus, saver, saving, "UnInhibit", &cookie).await;
    fake.wait(before, 1, "uninhibit", |request| request["inhibit"] == film);
    let closing = "org.freedesktop.impl.portal.Session";
    let (): () = call(bus, session.as_str(), closing, "Close", &()).await;
    fake.wait(before, 1, "unbind-shortcut", |request| {
        request["shortcut"] == "org.example.App:play"
    });

    // What a program kept up goes with it when it leaves the bus.
    let player = connect(address).await;
    let _: u32 = call(&player, "/ScreenSaver", saving, "Inhibit", &("Leaving", "")).await;
    let left = fake.wait(before, 1, "inhibit", |request| request["who"] == "Leaving");
    player.close().await.unwrap();
    let left = left[0].1.clone();
    fake.wait(before, 1, "uninhibit", |request| request["inhibit"] == left);

    // All of that on one thread, beside the one zbus connected to the bus
    // on, which ends once it has nothing to do.
    let threads = || {
        let threads = std::fs::read_dir(format!("/proc/{pid}/task")).unwrap();
        let names =
            threads.map(|thread| std::fs::read_to_string(thread.unwrap().path().join("comm")));
        names
            .map(|name| name.unwrap().trim().to_owned())
            .collect::<Vec<_>>()
    };
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        let threads = threads();
        assert!(
            threads.len() <= 2,
            "the daemon has no more threads than that: {threads:?}"
        );
        if threads.len() == 1 {
            break;
        }
        assert!(
            Instant::now() < until,
            "the daemon is left with one thread: {threads:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The made-up `oriel-portal-ask`: it hands its question to the test as a
/// file in `asked/` beside it, and says what the test writes beside that
/// as the answer; withdrawn, its input closed, it leaves a file that says
/// so and ends without a word.
const ASKS: &str = r#"#!/bin/sh
IFS= read -r question || exit 0
dir="$(dirname "$0")/asked"
n=$$
printf '%s\n' "$question" > "$dir/$n.tmp" && mv "$dir/$n.tmp" "$dir/$n.question"
{ cat > /dev/null; : > "$dir/$n.gone"; } <&0 > /dev/null &
while [ ! -e "$dir/$n.answer" ]; do
    [ -e "$dir/$n.gone" ] && exit 0
    sleep 0.02
done
cat "$dir/$n.answer"
"#;

/// The questions the made-up `oriel-portal-ask` was given.
struct Asker {
    dir: PathBuf,
    seen: std::collections::HashSet<PathBuf>,
}

impl Asker {
    /// The next question the user is asked.
    async fn next(&mut self) -> Question {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            let asked = std::fs::read_dir(&self.dir).unwrap().flatten();
            let new = asked
                .map(|entry| entry.path())
                .find(|path| path.extension() == Some("question".as_ref()) && !self.seen.contains(path));
            if let Some(path) = new {
                self.seen.insert(path.clone());
                let about = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
                return Question { path, about };
            }
            assert!(Instant::now() < until, "nothing was asked");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// That nothing more is asked, for a while.
    async fn nothing(&mut self) {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let asked = std::fs::read_dir(&self.dir).unwrap().flatten();
        let new = asked
            .map(|entry| entry.path())
            .find(|path| path.extension() == Some("question".as_ref()) && !self.seen.contains(path));
        assert!(new.is_none(), "{new:?} was asked");
    }
}

/// A question put to the user, as `oriel-portal-ask` was given it.
struct Question {
    path: PathBuf,
    about: Value,
}

impl std::ops::Index<&str> for Question {
    type Output = Value;

    fn index(&self, key: &str) -> &Value {
        &self.about[key]
    }
}

impl Question {
    /// Answers it, as the user would through `oriel-portal-ask`.
    fn answer(&self, answer: Value) {
        let written = self.path.with_extension("tmp-answer");
        std::fs::write(&written, format!("{answer}\n")).unwrap();
        std::fs::rename(&written, self.path.with_extension("answer")).unwrap();
    }

    /// Waits until it is withdrawn.
    async fn gone(&self) {
        let gone = self.path.with_extension("gone");
        until("the question withdrawn", || gone.exists()).await;
    }
}

/// A connection to the daemon's socket.
struct Socket {
    lines: std::io::Lines<BufReader<UnixStream>>,
    stream: UnixStream,
    last: u64,
    /// Events that came while an answer was waited for.
    events: std::collections::VecDeque<Value>,
}

impl Socket {
    fn connect(path: &PathBuf) -> Self {
        let stream = UnixStream::connect(path).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let lines = BufReader::new(stream.try_clone().unwrap()).lines();
        Self {
            lines,
            stream,
            last: 0,
            events: Default::default(),
        }
    }

    fn read(&mut self) -> Value {
        serde_json::from_str(&self.lines.next().unwrap().unwrap()).unwrap()
    }

    /// The next event.
    fn next(&mut self) -> Value {
        match self.events.pop_front() {
            Some(event) => event,
            None => self.read(),
        }
    }

    /// The next event of a kind, past those of others.
    fn next_of(&mut self, kind: &str) -> Value {
        loop {
            let event = self.next();
            if event["event"] == kind {
                return event;
            }
        }
    }

    /// Asks, and hands back the answer whole.
    fn ask(&mut self, mut request: Value) -> Value {
        self.last += 1;
        request["id"] = self.last.into();
        writeln!(self.stream, "{request}").unwrap();
        loop {
            let said = self.read();
            if said.get("event").is_some() {
                self.events.push_back(said);
                continue;
            }
            assert_eq!(said["id"], self.last, "answers come in turn: {said}");
            return said;
        }
    }
}

#[tokio::test]
async fn programs_read_how_the_desk_looks_as_oriel_settings_has_it() {
    let Some(mut session) = Session::start("settings").await else {
        return;
    };
    let appearance = "org.freedesktop.appearance";
    let settings = "org.freedesktop.impl.portal.Settings";
    let read = |bus: Connection, key: &'static str| async move {
        let body = (appearance, key);
        let answer = bus
            .call_method(Some(NAME), DESKTOP, Some(settings), "Read", &body)
            .await;
        answer.map(|reply| reply.body().deserialize::<OwnedValue>().unwrap())
    };

    // Nothing set: light, as the desk is, and the cool grey-blue default accent (#3b6fd6).
    let all: HashMap<String, Options> =
        call(&session.bus, DESKTOP, settings, "ReadAll", &(vec![appearance],)).await;
    assert_eq!(u32::try_from(&all[appearance]["color-scheme"]).unwrap(), 2);
    let accent: (f64, f64, f64) = all[appearance]["accent-color"].try_clone().unwrap().try_into().unwrap();
    assert!((accent.1 - 0x6f as f64 / 255.0).abs() < 1e-9, "{accent:?}");
    // What the desktop has no setting for is the next backend's.
    let missing = read(session.bus.clone(), "contrast").await.unwrap_err();
    let zbus::Error::MethodError(name, _, _) = missing else {
        panic!("not an error of the portal's: {missing}");
    };
    assert_eq!(name.as_str(), "org.freedesktop.portal.Error.NotFound");

    let mut shell = Socket::connect(&session.socket());
    assert_eq!(
        shell.ask(json!({"do": "hello"}))["ok"]["service"],
        "xdg-desktop-portal-oriel"
    );
    assert_eq!(shell.ask(json!({"do": "subscribe"}))["ok"], Value::Null);
    assert_eq!(shell.next_of("setting")["key"], "accent-color");
    assert_eq!(shell.next_of("setting")["value"], 2);
    // The portal's own say is gone.
    let refused = shell.ask(json!({"do": "set-settings", "settings": {}}));
    assert_eq!(refused["err"]["code"], "bad-request", "{refused}");

    // Made dark in the settings: programs are told, and so is the socket.
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(settings)
        .unwrap()
        .member("SettingChanged")
        .unwrap()
        .build();
    let mut changed = MessageStream::for_match_rule(rule, &session.bus, None)
        .await
        .unwrap();
    session.settings.set(json!({"font": "Inter", "mode": "dark"}));
    // Both accent-color (light blue -> dark blue) and color-scheme (2 -> 1) update.
    let mut seen = HashMap::new();
    for _ in 0..2 {
        let signal = tokio::time::timeout(Duration::from_secs(5), changed.next());
        let signal = signal.await.expect("no SettingChanged").unwrap().unwrap();
        let (namespace, key, value): (String, String, OwnedValue) =
            signal.body().deserialize().unwrap();
        assert_eq!(namespace.as_str(), appearance);
        seen.insert(key, value);
    }
    assert_eq!(u32::try_from(&seen["color-scheme"]).unwrap(), 1);
    let dark_accent: (f64, f64, f64) = seen["accent-color"].try_clone().unwrap().try_into().unwrap();
    assert!((dark_accent.0 - 0x4d as f64 / 255.0).abs() < 1e-9, "{dark_accent:?}");
    assert_eq!(shell.next_of("setting")["key"], "accent-color");
    let event = shell.next_of("setting");
    assert_eq!((&event["key"], &event["value"]), (&json!("color-scheme"), &json!(1)));
    assert_eq!(shell.ask(json!({"do": "settings"}))["ok"][appearance]["color-scheme"], 1);

    // So it is when the daemon starts again.
    drop(shell);
    session.stop().await;
    session.daemon().await;
    let scheme = read(session.bus.clone(), "color-scheme").await.unwrap();
    assert_eq!(u32::try_from(&scheme).unwrap(), 1);

    // Without oriel-config nothing is known, and the portal asks the
    // next backend.
    session.stop().await;
    std::fs::remove_file(session.dir.join("config.sock")).unwrap();
    session.daemon().await;
    let missing = read(session.bus.clone(), "color-scheme").await.unwrap_err();
    assert!(matches!(missing, zbus::Error::MethodError(..)), "{missing}");
    let all: HashMap<String, Options> =
        call(&session.bus, DESKTOP, settings, "ReadAll", &(vec![""],)).await;
    assert!(all.is_empty(), "{all:?}");
}

/// Offers a picture through the portal, as a program would, at the
/// request's path `name`: what the portal is answered, once the user has.
fn offer(
    bus: &Connection,
    name: &str,
    picture: &std::path::Path,
    on: &str,
) -> tokio::task::JoinHandle<u32> {
    let bus = bus.clone();
    let request = format!("/org/freedesktop/portal/desktop/request/1_1/{name}");
    let uri = format!("file://{}", picture.display());
    let on = on.to_owned();
    tokio::spawn(async move {
        let handle = ObjectPath::try_from(request.as_str()).unwrap();
        let options = HashMap::from([("set-on", Variant::from(on.as_str()))]);
        let body = (handle, "org.example.Pictures", "", uri.as_str(), options);
        let wallpaper = "org.freedesktop.impl.portal.Wallpaper";
        call(&bus, DESKTOP, wallpaper, "SetWallpaperURI", &body).await
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_a_program_offers_is_the_wallpaper_once_the_user_says_so() {
    let Some(session) = Session::start("wallpaper").await else {
        return;
    };
    let settings = &session.settings;
    let picture = session.dir.join("a picture.png");
    std::fs::write(&picture, b"\x89PNG\r\n\x1a\n and the rest of it").unwrap();
    let text = session.dir.join("words.png");
    std::fs::write(&text, b"not a picture at all").unwrap();
    let kept = session.dir.join("xdg-desktop-portal-oriel/wallpapers");
    let copies = || std::fs::read_dir(&kept).map_or(0, |copies| copies.count());

    // No program to ask with, so it is not to be.
    assert_eq!(
        offer(&session.bus, "alone", &picture, "both")
            .await
            .unwrap(),
        2
    );

    let mut asker = session.asker();

    // Asked, with the picture to be seen, and said yes to: a copy is
    // what the settings show.
    let offered = offer(&session.bus, "yes", &picture, "both");
    let question = asker.next().await;
    assert_eq!(question["kind"], "wallpaper");
    assert_eq!(question["app"], "org.example.Pictures");
    assert_eq!(question["picture"], picture.to_str().unwrap());
    assert_eq!(question["on"], json!(["desktop", "lock"]));
    question.answer(json!({"allow": true}));
    assert_eq!(offered.await.unwrap(), 0);
    let copy = PathBuf::from(settings.get("wallpaper").as_str().unwrap());
    assert!(copy.starts_with(&kept), "{copy:?} is kept by the daemon");
    assert_eq!(
        std::fs::read(&copy).unwrap(),
        std::fs::read(&picture).unwrap()
    );
    assert_eq!(settings.get("lock-wallpaper"), settings.get("wallpaper"));

    // Said no to, nothing changes; and what is not an answer is no too.
    for no in [json!({"allow": false}), json!("yes"), json!({"choice": 1})] {
        let offered = offer(&session.bus, "no", &picture, "lockscreen");
        asker.next().await.answer(no);
        assert_eq!(offered.await.unwrap(), 1);
    }
    assert_eq!(settings.get("lock-wallpaper"), json!(copy.to_str()));

    // One question at a time: the next waits until the first is answered.
    let first = offer(&session.bus, "first", &picture, "lockscreen");
    let question = asker.next().await;
    let second = offer(&session.bus, "second", &picture, "lockscreen");
    asker.nothing().await;
    question.answer(json!({"allow": false}));
    assert_eq!(first.await.unwrap(), 1);
    asker.next().await.answer(json!({"allow": false}));
    assert_eq!(second.await.unwrap(), 1);

    // Given up on by the program, it is no longer asked.
    let offered = offer(&session.bus, "closed", &picture, "background");
    let question = asker.next().await;
    let request = "/org/freedesktop/portal/desktop/request/1_1/closed";
    let (): () = call(
        &session.bus,
        request,
        "org.freedesktop.impl.portal.Request",
        "Close",
        &(),
    )
    .await;
    assert_eq!(offered.await.unwrap(), 1);
    question.gone().await;

    // What is not a picture is not asked of.
    assert_eq!(
        offer(&session.bus, "words", &text, "both").await.unwrap(),
        2
    );

    // Taken, but not set: the copy goes again.
    settings.refusing.store(true, Ordering::SeqCst);
    let offered = offer(&session.bus, "refused", &picture, "background");
    let question = asker.next().await;
    question.answer(json!({"allow": true}));
    assert_eq!(offered.await.unwrap(), 2);
    assert_eq!(copies(), 1);
    settings.refusing.store(false, Ordering::SeqCst);

    // The settings window sets them as it likes; a copy nothing shows is
    // deleted.
    settings.set(json!({"wallpaper": null}));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(copy.exists(), "the lock screen still shows it");
    settings.set(json!({"lock-wallpaper": "/usr/share/backgrounds/a.jpg"}));
    until("the copy deleted", || !copy.exists()).await;
}

const SCREENCAST: &str = "org.freedesktop.impl.portal.ScreenCast";

/// What stands in for `oriel-screencast`: it writes down what it was
/// asked to show and its pid, says a node of its own for each screen,
/// and ends once told to, writing that down too.
const SHOWS: &str = r#"#!/bin/sh
dir=$(dirname "$0")
echo "$$ $*" >> "$dir/shown"
case "$1" in
    DP-1) echo '{"node": 41}' ;;
    --window) echo '{"node": 43}' ;;
    *) echo '{"node": 42}' ;;
esac
cat > /dev/null
echo "ended $1" >> "$dir/shown"
"#;

/// Makes a session at `name`, says what it is to show, and starts it,
/// as the portal would for a program: what `Start` is answered, once
/// the user has.
async fn cast(
    bus: &Connection,
    name: &str,
    multiple: bool,
    cursor: u32,
    types: u32,
) -> tokio::task::JoinHandle<(u32, Options)> {
    cast_keeping(bus, name, multiple, cursor, types, Vec::new()).await
}

/// As [`cast`], with what the program says of keeping what is chosen
/// (`persist_mode`, `restore_data`) said with what it would show.
async fn cast_keeping(
    bus: &Connection,
    name: &str,
    multiple: bool,
    cursor: u32,
    types: u32,
    keep: Vec<(&'static str, Variant<'static>)>,
) -> tokio::task::JoinHandle<(u32, Options)> {
    let session = format!("/org/freedesktop/portal/desktop/session/1_1/{name}");
    let request = |step: &str| format!("/org/freedesktop/portal/desktop/request/1_1/{name}{step}");
    let path = |path: &str| ObjectPath::try_from(path.to_owned()).unwrap();
    let app = "org.example.Meeting";
    let (made, _): (u32, Options) = call(
        bus,
        DESKTOP,
        SCREENCAST,
        "CreateSession",
        &(
            path(&request("made")),
            path(&session),
            app,
            HashMap::<&str, Variant>::new(),
        ),
    )
    .await;
    assert_eq!(made, 0);
    let mut options = HashMap::from([
        ("types", Variant::from(types)),
        ("multiple", Variant::from(multiple)),
        ("cursor_mode", Variant::from(cursor)),
    ]);
    options.extend(keep);
    let (selected, _): (u32, Options) = call(
        bus,
        DESKTOP,
        SCREENCAST,
        "SelectSources",
        &(path(&request("selected")), path(&session), app, options),
    )
    .await;
    assert_eq!(selected, 0);
    let bus = bus.clone();
    let started = request("started");
    tokio::spawn(async move {
        let body = (
            path(&started),
            path(&session),
            app,
            "",
            HashMap::<&str, Variant>::new(),
        );
        call(&bus, DESKTOP, SCREENCAST, "Start", &body).await
    })
}

/// What the stand-in wrote down, once it wrote `lines`.
fn shown(dir: &std::path::Path, lines: usize) -> Vec<String> {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let shown = std::fs::read_to_string(dir.join("shown")).unwrap_or_default();
        let shown: Vec<String> = shown.lines().map(str::to_owned).collect();
        if shown.len() >= lines {
            return shown;
        }
        assert!(Instant::now() < until, "only this was shown: {shown:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn screens_are_shown_to_a_program_once_the_user_chose_them() {
    let Some(session) = Session::start("screencast").await else {
        return;
    };
    let stand_in = session.dir.join("screencast");
    std::fs::write(&stand_in, SHOWS).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o755)).unwrap();

    // No program to ask with, so nothing is shown.
    assert_eq!(
        cast(&session.bus, "alone", false, 2, 1)
            .await
            .await
            .unwrap()
            .0,
        2
    );

    let mut asker = session.asker();

    // Asked which, and both shown.
    let started = cast(&session.bus, "both", true, 2, 1).await;
    let question = asker.next().await;
    assert_eq!(question["kind"], "screencast");
    assert_eq!(question["app"], "org.example.Meeting");
    assert_eq!(question["multiple"], true);
    let names: Vec<&Value> = question["outputs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|output| &output["name"])
        .collect();
    assert_eq!(names, ["DP-1", "HDMI-A-1"]);
    assert_eq!(question["outputs"][1]["rect"], json!([320, 0, 160, 120]));
    question.answer(json!({
        "allow": true,
        "choice": {"outputs": ["DP-1", "HDMI-A-1"]},
    }));
    let (response, results) = started.await.unwrap();
    assert_eq!(response, 0);
    let streams: Vec<(u32, Options)> = results["streams"].clone().try_into().unwrap();
    let nodes: Vec<u32> = streams.iter().map(|(node, _)| *node).collect();
    assert_eq!(nodes, [41, 42]);
    let about = &streams[1].1;
    assert_eq!(
        <(i32, i32)>::try_from(about["position"].clone()).unwrap(),
        (320, 0)
    );
    assert_eq!(
        <(i32, i32)>::try_from(about["size"].clone()).unwrap(),
        (160, 120)
    );
    assert_eq!(u32::try_from(about["source_type"].clone()).unwrap(), 1);
    // Each by a process of its own, in no order.
    let both = shown(&session.dir, 2);
    assert!(
        both.iter().any(|line| line.ends_with(" DP-1 --cursor")),
        "{both:?}"
    );
    assert!(
        both.iter().any(|line| line.ends_with(" HDMI-A-1 --cursor")),
        "{both:?}"
    );

    // Closed by the program, its screens are no longer shown.
    let closed = "/org/freedesktop/portal/desktop/session/1_1/both";
    let (): () = call(
        &session.bus,
        closed,
        "org.freedesktop.impl.portal.Session",
        "Close",
        &(),
    )
    .await;
    let ended = shown(&session.dir, 4);
    assert!(ended[2..].contains(&"ended DP-1".to_owned()), "{ended:?}");
    assert!(
        ended[2..].contains(&"ended HDMI-A-1".to_owned()),
        "{ended:?}"
    );

    // A window, when the program takes windows: told of by its size
    // alone, and shown by what oriel calls it.
    let started = cast(&session.bus, "window", false, 1, 3).await;
    let question = asker.next().await;
    assert_eq!(question["outputs"].as_array().unwrap().len(), 2);
    assert_eq!(question["windows"].as_array().unwrap().len(), 1);
    assert_eq!(question["windows"][0]["identifier"], "6aec3730-1");
    assert_eq!(question["windows"][0]["title"], "Notes");
    question.answer(json!({
        "allow": true,
        "choice": {"windows": ["6aec3730-1"]},
    }));
    let (response, results) = started.await.unwrap();
    assert_eq!(response, 0);
    let streams: Vec<(u32, Options)> = results["streams"].clone().try_into().unwrap();
    assert_eq!(streams[0].0, 43);
    let about = &streams[0].1;
    assert_eq!(u32::try_from(about["source_type"].clone()).unwrap(), 2);
    assert_eq!(
        <(i32, i32)>::try_from(about["size"].clone()).unwrap(),
        (300, 200)
    );
    assert!(!about.contains_key("position"), "{about:?}");
    let window = shown(&session.dir, 5);
    assert!(
        window
            .iter()
            .any(|line| line.ends_with(" --window 6aec3730-1")),
        "{window:?}"
    );
    let closed = "/org/freedesktop/portal/desktop/session/1_1/window";
    let (): () = call(
        &session.bus,
        closed,
        "org.freedesktop.impl.portal.Session",
        "Close",
        &(),
    )
    .await;
    shown(&session.dir, 6);

    // Only screens, when the program wants screens.
    let started = cast(&session.bus, "screens", false, 1, 1).await;
    let question = asker.next().await;
    assert_eq!(question["windows"], json!([]));
    question.answer(json!({"allow": false}));
    assert_eq!(started.await.unwrap().0, 1);

    // One screen, when the program wants one: more chosen, and it fails.
    let started = cast(&session.bus, "one", false, 2, 1).await;
    let question = asker.next().await;
    question.answer(json!({
        "allow": true,
        "choice": {"outputs": ["DP-1", "HDMI-A-1"]},
    }));
    assert_eq!(started.await.unwrap().0, 2);

    // Said no to, nothing is shown.
    let started = cast(&session.bus, "no", false, 2, 1).await;
    let question = asker.next().await;
    question.answer(json!({"allow": false}));
    assert_eq!(started.await.unwrap().0, 1);

    // Given up on by the program, it is no longer asked.
    let started = cast(&session.bus, "gaveup", false, 2, 1).await;
    let question = asker.next().await;
    let request = "/org/freedesktop/portal/desktop/request/1_1/gaveupstarted";
    let (): () = call(
        &session.bus,
        request,
        "org.freedesktop.impl.portal.Request",
        "Close",
        &(),
    )
    .await;
    assert_eq!(started.await.unwrap().0, 1);
    question.gone().await;

    // A screen that stops being shown by itself ends the session, and
    // the program is told.
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.freedesktop.impl.portal.Session")
        .unwrap()
        .member("Closed")
        .unwrap()
        .build();
    let mut closed = MessageStream::for_match_rule(rule, &session.bus, None)
        .await
        .unwrap();
    let started = cast(&session.bus, "gone", false, 4, 1).await;
    let question = asker.next().await;
    question.answer(json!({
        "allow": true,
        "choice": {"outputs": ["HDMI-A-1"]},
    }));
    assert_eq!(started.await.unwrap().0, 0);
    let last = shown(&session.dir, 7).pop().unwrap();
    // The cursor apart, for the program to draw.
    assert!(last.ends_with(" HDMI-A-1 --cursor-apart"), "{last}");
    let pid = last.split(' ').next().unwrap();
    Command::new("kill").arg(pid).status().unwrap();
    let signal = tokio::time::timeout(Duration::from_secs(5), closed.next());
    let signal = signal.await.expect("the program is told").unwrap().unwrap();
    assert_eq!(
        signal.header().path().unwrap().as_str(),
        "/org/freedesktop/portal/desktop/session/1_1/gone"
    );

    // What ended is waited for, and the daemon is one thread all along.
    let until = Instant::now() + Duration::from_secs(5);
    while std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok() {
        assert!(Instant::now() < until, "{pid} is left a zombie");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let names = || {
        let threads = std::fs::read_dir(format!("/proc/{}/task", session.pid)).unwrap();
        let names =
            threads.map(|thread| std::fs::read_to_string(thread.unwrap().path().join("comm")));
        names
            .map(|name| name.unwrap().trim().to_owned())
            .collect::<Vec<_>>()
    };
    let until = Instant::now() + Duration::from_secs(2);
    while names().len() > 1 {
        assert!(
            Instant::now() < until,
            "the daemon is left with one thread: {:?}",
            names()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

const SCREENSHOT: &str = "org.freedesktop.impl.portal.Screenshot";

/// Asks for a screenshot at the request's path `name`, as the portal
/// would for a program, or for a colour with `PickColor`: what the
/// portal is answered, once there is an answer.
fn shoot(
    bus: &Connection,
    name: &str,
    method: &'static str,
    options: Vec<(&'static str, Variant<'static>)>,
) -> tokio::task::JoinHandle<(u32, Options)> {
    let bus = bus.clone();
    let request = format!("/org/freedesktop/portal/desktop/request/1_1/{name}");
    tokio::spawn(async move {
        let handle = ObjectPath::try_from(request.as_str()).unwrap();
        let options: HashMap<_, _> = options.into_iter().collect();
        let body = (handle, "org.example.Shots", "", options);
        call(&bus, DESKTOP, SCREENSHOT, method, &body).await
    })
}

/// The picture a screenshot's URI names: its width, height and pixels as
/// red, green, blue and alpha.
fn picture(results: &Options) -> (u32, u32, Vec<u8>) {
    let uri = String::try_from(results["uri"].clone()).unwrap();
    let path = uri.strip_prefix("file://").unwrap();
    let decoder = png::Decoder::new(BufReader::new(std::fs::File::open(path).unwrap()));
    let mut reader = decoder.read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    assert_eq!(info.color_type, png::ColorType::Rgba);
    (info.width, info.height, pixels)
}

#[tokio::test(flavor = "multi_thread")]
async fn programs_have_pictures_of_the_screens_and_colours_on_them() {
    let Some(session) = Session::start("screenshot").await else {
        return;
    };
    let version: OwnedValue = session
        .bus
        .call_method(
            Some(NAME),
            DESKTOP,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(SCREENSHOT, "version"),
        )
        .await
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    assert_eq!(u32::try_from(version).unwrap(), 3);

    // Without asking, the whole desktop, at the scale of the sharper
    // screen, without the cursor.
    let (response, results) = shoot(&session.bus, "whole", "Screenshot", vec![])
        .await
        .unwrap();
    assert_eq!(response, 0);
    let uri = String::try_from(results["uri"].clone()).unwrap();
    let kept = session.dir.join("screenshots");
    assert!(
        uri.starts_with(&format!("file://{}/", kept.display())),
        "{uri}"
    );
    let (width, height, pixels) = picture(&results);
    assert_eq!((width, height), (960, 400));
    let at = |x: u32, y: u32| pixels[((y * width + x) * 4) as usize..][..4].to_vec();
    assert_eq!(at(0, 0), [0, 0, 1, 255]);
    assert_eq!(at(700, 100), [60, 100, 2, 255]);
    // Below the smaller screen there is none.
    assert_eq!(at(700, 300), [0, 0, 0, 0]);
    let drawn = session.fake.found(0, "screenshot", |_| true);
    assert_eq!(drawn.len(), 2);
    assert!(drawn.iter().all(|(request, _)| request["cursor"] == false));
    let left = std::fs::read_dir(&kept).unwrap().flatten();
    let left: Vec<_> = left.map(|file| file.file_name()).collect();
    assert_eq!(left.len(), 1, "what oriel drew is not left: {left:?}");

    // The window that has the focus, as much of it as is on a screen.
    let target = vec![("target", Variant::from(8u32))];
    let (response, results) = shoot(&session.bus, "active", "Screenshot", target)
        .await
        .unwrap();
    assert_eq!(response, 0);
    let (width, height, pixels) = picture(&results);
    assert_eq!((width, height), (300, 200));
    assert_eq!(pixels[..4], [10, 20, 1, 255]);

    // Chosen by the user, with no program to ask with: nothing.
    let interactive = || vec![("interactive", Variant::from(true))];
    let (response, _) = shoot(&session.bus, "alone", "Screenshot", interactive())
        .await
        .unwrap();
    assert_eq!(response, 2);

    let mut asker = session.asker();

    // A piece of the sharper screen, as it has it.
    let taken = shoot(&session.bus, "piece", "Screenshot", interactive());
    let question = asker.next().await;
    assert_eq!(question["kind"], "screenshot");
    assert_eq!(question["app"], "org.example.Shots");
    assert_eq!(question["choose"], "any");
    question.answer(json!({
        "allow": true,
        "choice": {"rect": [330, 10, 20, 10]},
    }));
    let (response, results) = taken.await.unwrap();
    assert_eq!(response, 0);
    let (width, height, pixels) = picture(&results);
    assert_eq!((width, height), (40, 20));
    assert_eq!(pixels[..4], [20, 20, 2, 255]);

    // A window, chosen by the user, who says no.
    let target = vec![("target", Variant::from(2u32))];
    let taken = shoot(&session.bus, "no", "Screenshot", target);
    let question = asker.next().await;
    assert_eq!(question["choose"], "window");
    question.answer(json!({"allow": false}));
    assert_eq!(taken.await.unwrap().0, 1);

    // Where there is no screen, there is no picture.
    let taken = shoot(&session.bus, "nowhere", "Screenshot", interactive());
    let question = asker.next().await;
    question.answer(json!({
        "allow": true,
        "choice": {"rect": [400, 150, 10, 10]},
    }));
    assert_eq!(taken.await.unwrap().0, 2);

    // A colour, of the screen as it was.
    let picked = shoot(&session.bus, "colour", "PickColor", vec![]);
    let question = asker.next().await;
    assert_eq!(question["kind"], "pick-color");
    question.answer(json!({
        "allow": true,
        "choice": {"point": [325.5, 3]},
    }));
    let (response, results) = picked.await.unwrap();
    assert_eq!(response, 0);
    let colour = <(f64, f64, f64)>::try_from(results["color"].clone()).unwrap();
    assert_eq!(colour, (11.0 / 255.0, 6.0 / 255.0, 2.0 / 255.0));

    // Given up on by the program, it is no longer asked.
    let picked = shoot(&session.bus, "closed", "PickColor", vec![]);
    let question = asker.next().await;
    let request = "/org/freedesktop/portal/desktop/request/1_1/closed";
    let (): () = call(
        &session.bus,
        request,
        "org.freedesktop.impl.portal.Request",
        "Close",
        &(),
    )
    .await;
    assert_eq!(picked.await.unwrap().0, 1);
    question.gone().await;
}

const STORE: &str = "org.freedesktop.impl.portal.PermissionStore";
const STORE_PATH: &str = "/org/freedesktop/impl/portal/PermissionStore";

/// Asks the portal's permission store, as the portal would.
async fn store<B, R>(bus: &Connection, method: &str, body: &B) -> R
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
    R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
{
    let reply = bus
        .call_method(Some(STORE), STORE_PATH, Some(STORE), method, body)
        .await
        .unwrap();
    reply.body().deserialize().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_portal_allowed_is_shown_and_taken_back() {
    let Some(mut session) = Session::start("allowed").await else {
        return;
    };
    let bus = session.bus.clone();
    // The store is started by the bus when asked for, as in a session;
    // without it there is nothing to see.
    let dbus = zbus::fdo::DBusProxy::new(&bus).await.unwrap();
    let activatable = dbus.list_activatable_names().await.unwrap();
    if !activatable.iter().any(|name| name.as_str() == STORE) {
        eprintln!("skipped: there is no xdg-permission-store");
        return;
    }

    // What the portal kept before the daemon was there.
    let (): () = store(
        &bus,
        "SetPermission",
        &("devices", true, "camera", "org.example.Call", vec!["yes"]),
    )
    .await;
    session.stop().await;
    session.daemon().await;
    let mut shell = Socket::connect(&session.socket());
    let all = shell.ask(json!({"do": "permissions"}))["ok"].clone();
    assert_eq!(all["camera"], json!({"org.example.Call": "yes"}), "{all}");
    assert_eq!(all["location"], json!({}));
    shell.ask(json!({"do": "subscribe"}));
    // Each question, as it is, to begin with.
    let begun: HashMap<String, Value> = (0..8)
        .map(|_| shell.next_of("permission"))
        .map(|event| {
            (
                event["permission"].as_str().unwrap().to_owned(),
                event["apps"].clone(),
            )
        })
        .collect();
    assert_eq!(begun.len(), 8, "{begun:?}");
    // What programs may be shown or do again without asking, kept here.
    assert_eq!(begun["screencast"], json!({}));
    assert_eq!(begun["remote-desktop"], json!({}));
    assert_eq!(begun["camera"], json!({"org.example.Call": "yes"}));

    // What the portal keeps as it goes is told.
    let when = "1700000000";
    let (): () = store(
        &bus,
        "SetPermission",
        &(
            "location",
            true,
            "location",
            "org.example.Map",
            vec!["EXACT", when],
        ),
    )
    .await;
    let location = shell.next_of("permission");
    assert_eq!(location["permission"], "location");
    assert_eq!(location["apps"], json!({"org.example.Map": "EXACT"}));

    // The user changes it: the store has it, with what came after kept,
    // and it is told once.
    let mut setter = Socket::connect(&session.socket());
    let set = json!({"do": "set-permission", "permission": "location", "app": "org.example.Map", "answer": "CITY"});
    assert_eq!(setter.ask(set)["ok"], Value::Null);
    let (kept, _): (HashMap<String, Vec<String>>, OwnedValue) =
        store(&bus, "Lookup", &("location", "location")).await;
    assert_eq!(kept["org.example.Map"], vec!["CITY", when]);
    assert_eq!(
        shell.next_of("permission")["apps"],
        json!({"org.example.Map": "CITY"})
    );

    // A question nobody answered yet makes its table.
    let set = json!({"do": "set-permission", "permission": "wallpaper", "app": "org.example.Paint", "answer": "no"});
    assert_eq!(setter.ask(set)["ok"], Value::Null);
    let (kept, _): (HashMap<String, Vec<String>>, OwnedValue) =
        store(&bus, "Lookup", &("wallpaper", "wallpaper")).await;
    assert_eq!(kept["org.example.Paint"], vec!["no"]);
    assert_eq!(shell.next_of("permission")["permission"], "wallpaper");

    // Forgotten, the program's user is asked again; forgetting what is
    // not there is no mistake.
    let forget = json!({"do": "set-permission", "permission": "camera", "app": "org.example.Call", "answer": null});
    assert_eq!(setter.ask(forget.clone())["ok"], Value::Null);
    let (kept, _): (HashMap<String, Vec<String>>, OwnedValue) =
        store(&bus, "Lookup", &("devices", "camera")).await;
    assert!(!kept.contains_key("org.example.Call"));
    let camera = shell.next_of("permission");
    assert_eq!(
        (camera["permission"].clone(), camera["apps"].clone()),
        (json!("camera"), json!({}))
    );
    assert_eq!(setter.ask(forget)["ok"], Value::Null);

    // What cannot be is refused.
    for wrong in [
        json!({"do": "set-permission", "permission": "microphone", "app": "a", "answer": "yes"}),
        json!({"do": "set-permission", "permission": "camera", "app": "a", "answer": "EXACT"}),
        json!({"do": "set-permission", "permission": "camera", "app": "a"}),
    ] {
        let answer = setter.ask(wrong);
        assert_eq!(answer["err"]["code"], "bad-request", "{answer}");
    }
    assert_eq!(
        setter.ask(json!({"do": "permissions"}))["ok"]["location"],
        json!({"org.example.Map": "CITY"})
    );
}

const REMOTE: &str = "org.freedesktop.impl.portal.RemoteDesktop";

/// Makes a session of `RemoteDesktop` at `name` for the keyboard and the
/// pointer, which is to show screens too when `screens`, and starts it:
/// what `Start` is answered, once the user has.
async fn remote(
    bus: &Connection,
    name: &str,
    screens: bool,
) -> tokio::task::JoinHandle<(u32, Options)> {
    remote_keeping(bus, name, screens, Vec::new()).await
}

/// As [`remote`], with what the program says of keeping what is chosen
/// said with its devices, as the portal has it be said.
async fn remote_keeping(
    bus: &Connection,
    name: &str,
    screens: bool,
    keep: Vec<(&'static str, Variant<'static>)>,
) -> tokio::task::JoinHandle<(u32, Options)> {
    let session = format!("/org/freedesktop/portal/desktop/session/1_1/{name}");
    let request = |step: &str| format!("/org/freedesktop/portal/desktop/request/1_1/{name}{step}");
    let path = |path: &str| ObjectPath::try_from(path.to_owned()).unwrap();
    let app = "org.example.Help";
    let none = HashMap::<&str, Variant>::new;
    let (made, _): (u32, Options) = call(
        bus,
        DESKTOP,
        REMOTE,
        "CreateSession",
        &(path(&request("made")), path(&session), app, none()),
    )
    .await;
    assert_eq!(made, 0);
    let mut devices = HashMap::from([("types", Variant::from(3u32))]);
    devices.extend(keep);
    let (selected, _): (u32, Options) = call(
        bus,
        DESKTOP,
        REMOTE,
        "SelectDevices",
        &(path(&request("devices")), path(&session), app, devices),
    )
    .await;
    assert_eq!(selected, 0);
    if screens {
        let options = HashMap::from([("types", Variant::from(1u32))]);
        let (selected, _): (u32, Options) = call(
            bus,
            DESKTOP,
            SCREENCAST,
            "SelectSources",
            &(path(&request("sources")), path(&session), app, options),
        )
        .await;
        assert_eq!(selected, 0);
    }
    let bus = bus.clone();
    let started = request("started");
    tokio::spawn(async move {
        let body = (path(&started), path(&session), app, "", none());
        call(&bus, DESKTOP, REMOTE, "Start", &body).await
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_does_what_the_user_would_once_the_user_lets_it() {
    let Some(session) = Session::start("remote").await else {
        return;
    };
    let stand_in = session.dir.join("screencast");
    std::fs::write(&stand_in, SHOWS).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut shell = Socket::connect(&session.socket());
    shell.ask(json!({"do": "subscribe"}));
    let mut asker = session.asker();
    let at = |name: &str| {
        let session = format!("/org/freedesktop/portal/desktop/session/1_1/{name}");
        ObjectPath::try_from(session).unwrap()
    };
    let none = HashMap::<&str, Variant>::new;

    // With a screen: asked of both at once.
    let started = remote(&session.bus, "seen", true).await;
    let question = asker.next().await;
    assert_eq!(question["kind"], "remote-desktop");
    assert_eq!(question["app"], "org.example.Help");
    assert_eq!(question["devices"], json!(["keyboard", "pointer"]));
    assert_eq!(question["outputs"].as_array().unwrap().len(), 2);
    // Nothing is done before the user says so.
    let key = |state: u32| (at("seen"), none(), 29i32, state);
    let (): () = call(
        &session.bus,
        DESKTOP,
        REMOTE,
        "NotifyKeyboardKeycode",
        &key(1),
    )
    .await;
    question.answer(json!({
        "allow": true,
        "choice": {"outputs": ["HDMI-A-1"]},
    }));
    let (response, results) = started.await.unwrap();
    assert_eq!(response, 0);
    assert_eq!(u32::try_from(results["devices"].clone()).unwrap(), 3);
    let streams: Vec<(u32, Options)> = results["streams"].clone().try_into().unwrap();
    assert_eq!(streams[0].0, 42);
    assert!(session.fake.found(0, "key", |_| true).is_empty());
    // The interface is told, to show it.
    let told = shell.next_of("session");
    assert_eq!(told["session"], at("seen").as_str());
    assert_eq!(told["app"], "org.example.Help");
    assert_eq!(told["outputs"], json!(["HDMI-A-1"]));
    assert_eq!(told["devices"], json!(["keyboard", "pointer"]));

    // The pointer is put where it is on the screen shown, which is
    // right of the other; a key is pressed by its code.
    let put = (at("seen"), none(), 42u32, 10.0f64, 20.5f64);
    let (): () = call(
        &session.bus,
        DESKTOP,
        REMOTE,
        "NotifyPointerMotionAbsolute",
        &put,
    )
    .await;
    let (): () = call(
        &session.bus,
        DESKTOP,
        REMOTE,
        "NotifyKeyboardKeycode",
        &key(1),
    )
    .await;
    let button = (at("seen"), none(), 0x113i32, 1u32);
    let (): () = call(
        &session.bus,
        DESKTOP,
        REMOTE,
        "NotifyPointerButton",
        &button,
    )
    .await;
    let moved = session.fake.wait(0, 1, "pointer-move", |_| true);
    assert_eq!(
        (&moved[0].0["x"], &moved[0].0["y"]),
        (&json!(330.0), &json!(20.5))
    );
    let pressed = session.fake.wait(0, 1, "key", |_| true);
    assert_eq!(
        (&pressed[0].0["key"], &pressed[0].0["pressed"]),
        (&json!(29), &json!(true))
    );
    session.fake.wait(0, 1, "pointer-button", |_| true);
    // Touch was not asked for, so it is not done; nor is a place on a
    // stream the session does not have.
    let touch = (at("seen"), none(), 42u32, 0u32, 1.0f64, 1.0f64);
    let (): () = call(&session.bus, DESKTOP, REMOTE, "NotifyTouchDown", &touch).await;
    let elsewhere = (at("seen"), none(), 41u32, 1.0f64, 1.0f64);
    let (): () = call(
        &session.bus,
        DESKTOP,
        REMOTE,
        "NotifyPointerMotionAbsolute",
        &elsewhere,
    )
    .await;

    // Closed, what it held down is let go of.
    let (): () = call(
        &session.bus,
        at("seen").as_str(),
        "org.freedesktop.impl.portal.Session",
        "Close",
        &(),
    )
    .await;
    let keys = session.fake.wait(0, 2, "key", |_| true);
    assert_eq!(
        (&keys[1].0["key"], &keys[1].0["pressed"]),
        (&json!(29), &json!(false))
    );
    assert_eq!(
        shell.next_of("session-gone")["session"],
        at("seen").as_str()
    );
    let buttons = session.fake.wait(0, 2, "pointer-button", |_| true);
    assert_eq!(buttons[1].0["pressed"], false);
    assert!(session.fake.found(0, "touch-down", |_| true).is_empty());
    assert_eq!(session.fake.found(0, "pointer-move", |_| true).len(), 1);

    // Without screens, only whether it may; a key by the symbol it
    // types.
    let started = remote(&session.bus, "blind", false).await;
    let question = asker.next().await;
    assert_eq!(question["outputs"], json!([]));
    assert_eq!(question["windows"], json!([]));
    question.answer(json!({"allow": true}));
    let (response, results) = started.await.unwrap();
    assert_eq!(response, 0);
    assert!(!results.contains_key("streams"), "{results:?}");
    let sym = (at("blind"), none(), 0x41i32, 1u32);
    let (): () = call(&session.bus, DESKTOP, REMOTE, "NotifyKeyboardKeysym", &sym).await;
    let typed = session
        .fake
        .wait(0, 1, "key", |request| request["keysym"].is_number());
    assert_eq!(typed[0].0["keysym"], 0x41);
    // Stopped by the user, the key is let go of, and the program told.
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .member("Closed")
        .unwrap()
        .build();
    let mut closed = MessageStream::for_match_rule(rule, &session.bus, None)
        .await
        .unwrap();
    shell.next_of("session");
    let stop = json!({"do": "stop-session", "session": at("blind").as_str()});
    assert_eq!(shell.ask(stop.clone())["ok"], Value::Null);
    assert_eq!(
        shell.next_of("session-gone")["session"],
        at("blind").as_str()
    );
    let signal = tokio::time::timeout(Duration::from_secs(5), closed.next());
    let signal = signal.await.expect("the program is told").unwrap().unwrap();
    assert_eq!(
        signal.header().path().unwrap().as_str(),
        at("blind").as_str()
    );
    let typed = session
        .fake
        .wait(0, 2, "key", |request| request["keysym"].is_number());
    assert_eq!(typed[1].0["pressed"], false);
    assert_eq!(shell.ask(stop)["err"]["code"], "not-found");

    // Said no to, it may do nothing.
    let started = remote(&session.bus, "no", false).await;
    let question = asker.next().await;
    question.answer(json!({"allow": false}));
    assert_eq!(started.await.unwrap().0, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_may_send_what_it_does_over_libei_instead() {
    use reis::ei;
    use reis::event::{DeviceCapability, EiEvent};

    let Some(session) = Session::start("eis").await else {
        return;
    };
    let mut shell = Socket::connect(&session.socket());
    shell.ask(json!({"do": "subscribe"}));
    let mut asker = session.asker();
    let path = ObjectPath::try_from("/org/freedesktop/portal/desktop/session/1_1/eis").unwrap();
    let none = HashMap::<&str, Variant>::new;
    let connect = || {
        let body = (path.clone(), "org.example.Help", none());
        let bus = session.bus.clone();
        async move {
            bus.call_method(Some(NAME), DESKTOP, Some(REMOTE), "ConnectToEIS", &body)
                .await
        }
    };

    // Not before the user said yes.
    let started = remote(&session.bus, "eis", false).await;
    let question = asker.next().await;
    assert!(connect().await.is_err());
    question.answer(json!({"allow": true}));
    assert_eq!(started.await.unwrap().0, 0);

    let reply = connect().await.unwrap();
    let socket: zbus::zvariant::OwnedFd = reply.body().deserialize().unwrap();
    let socket = UnixStream::from(std::os::fd::OwnedFd::from(socket));
    // One for each session.
    assert!(connect().await.is_err());

    // libei's objects keep the socket among themselves; it is shut down
    // here, as a program's would be when it ends.
    let end = socket.try_clone().unwrap();
    let context = ei::Context::new(socket).unwrap();
    let handshake = context.handshake_tokio("test", ei::handshake::ContextType::Sender);
    let (connection, mut events) = tokio::time::timeout(Duration::from_secs(5), handshake)
        .await
        .unwrap()
        .unwrap();
    // Only what the user let it have is offered: no touch screen.
    let mut devices = HashMap::new();
    let mut sequence = 0;
    while devices.len() < 3 {
        let event = tokio::time::timeout(Duration::from_secs(5), events.next()).await;
        match event.expect("devices are given").unwrap().unwrap() {
            EiEvent::SeatAdded(added) => {
                added.seat.bind_capabilities(
                    DeviceCapability::Keyboard
                        | DeviceCapability::Pointer
                        | DeviceCapability::PointerAbsolute
                        | DeviceCapability::Button
                        | DeviceCapability::Scroll
                        | DeviceCapability::Touch,
                );
                context.flush().unwrap();
            }
            EiEvent::DeviceResumed(resumed) => {
                sequence += 1;
                resumed
                    .device
                    .device()
                    .start_emulating(resumed.serial, sequence);
                let name = resumed.device.name().unwrap().to_owned();
                devices.insert(name, resumed.device);
            }
            _ => {}
        }
    }
    assert!(!devices.contains_key("touchscreen"), "{:?}", devices.keys());
    // The screens, where they are on the desktop.
    let regions: Vec<(u32, u32, u32, u32)> = devices["pointer-absolute"]
        .regions()
        .iter()
        .map(|region| (region.x, region.y, region.width, region.height))
        .collect();
    assert_eq!(regions, [(0, 0, 320, 200), (320, 0, 160, 120)]);

    let frame = |device: &reis::event::Device| {
        device.device().frame(connection.serial(), 1);
    };
    let keyboard = &devices["keyboard"];
    let key: ei::Keyboard = keyboard.interface().unwrap();
    key.key(29, ei::keyboard::KeyState::Press);
    frame(keyboard);
    let pointer = &devices["pointer"];
    let moves: ei::Pointer = pointer.interface().unwrap();
    moves.motion_relative(5.0, -3.0);
    frame(pointer);
    let button: ei::Button = pointer.interface().unwrap();
    button.button(0x110, ei::button::ButtonState::Press);
    frame(pointer);
    let placed = &devices["pointer-absolute"];
    let put: ei::PointerAbsolute = placed.interface().unwrap();
    put.motion_absolute(330.0, 20.0);
    frame(placed);
    context.flush().unwrap();

    let pressed = session.fake.wait(0, 1, "key", |_| true);
    assert_eq!(
        (&pressed[0].0["key"], &pressed[0].0["pressed"]),
        (&json!(29), &json!(true))
    );
    let moved = session.fake.wait(0, 1, "pointer-by", |_| true);
    assert_eq!(
        (&moved[0].0["dx"], &moved[0].0["dy"]),
        (&json!(5.0), &json!(-3.0))
    );
    session.fake.wait(0, 1, "pointer-button", |_| true);
    let moved = session.fake.wait(0, 1, "pointer-move", |_| true);
    assert_eq!(
        (&moved[0].0["x"], &moved[0].0["y"]),
        (&json!(330.0), &json!(20.0))
    );

    // The program gone from the socket, what it held is let go of.
    end.shutdown(std::net::Shutdown::Both).unwrap();
    let keys = session.fake.wait(0, 2, "key", |_| true);
    assert_eq!(keys[1].0["pressed"], false);
    let buttons = session.fake.wait(0, 2, "pointer-button", |_| true);
    assert_eq!(buttons[1].0["pressed"], false);

    // Another, once that one is gone; stopped by the user, it is told
    // so.
    let until = Instant::now() + Duration::from_secs(5);
    let reply = loop {
        match connect().await {
            Ok(reply) => break reply,
            Err(_) if Instant::now() < until => tokio::time::sleep(Duration::from_millis(20)).await,
            Err(err) => panic!("no second socket: {err}"),
        }
    };
    let socket: zbus::zvariant::OwnedFd = reply.body().deserialize().unwrap();
    let socket = UnixStream::from(std::os::fd::OwnedFd::from(socket));
    let context = ei::Context::new(socket).unwrap();
    let handshake = context.handshake_tokio("test", ei::handshake::ContextType::Sender);
    let (_connection, mut events) = tokio::time::timeout(Duration::from_secs(5), handshake)
        .await
        .unwrap()
        .unwrap();
    let stop = json!({"do": "stop-session", "session": path.as_str()});
    assert_eq!(shell.ask(stop)["ok"], Value::Null);
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), events.next()).await;
        match event.expect("the program is told") {
            Some(Ok(EiEvent::Disconnected(_))) | None | Some(Err(_)) => break,
            Some(Ok(_)) => {}
        }
    }
}

/// What a program is to bring back to have what was chosen again, from
/// what `Start` answered: `restore_data`, as the portal keeps it.
fn restore(results: &Options) -> Vec<(&'static str, Variant<'static>)> {
    let data = results["restore_data"].try_clone().unwrap();
    vec![
        ("persist_mode", Variant::from(2u32)),
        ("restore_data", Variant::from(data)),
    ]
}

/// Closes the session at `name`, as the portal does once the program is
/// done with it.
/// What the socket tells next of a grant of `permission` some program
/// has, past how each permission was when subscribing.
fn granted(shell: &mut Socket, permission: &str) -> Value {
    loop {
        let told = shell.next_of("permission");
        if told["permission"] == permission && told["apps"] != json!({}) {
            return told;
        }
    }
}

async fn close(bus: &Connection, name: &str) {
    let session = format!("/org/freedesktop/portal/desktop/session/1_1/{name}");
    let (): () = call(bus, &session, "org.freedesktop.impl.portal.Session", "Close", &()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_chosen_is_had_again_without_asking_once_the_user_lets_it() {
    let Some(mut session) = Session::start("kept").await else {
        return;
    };
    let stand_in = session.dir.join("screencast");
    std::fs::write(&stand_in, SHOWS).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut shell = Socket::connect(&session.socket());
    shell.ask(json!({"do": "subscribe"}));
    let mut asker = session.asker();
    let keep = |mode: u32| vec![("persist_mode", Variant::from(mode))];

    // The user is asked whether to keep it, and does not: nothing is.
    let started = cast_keeping(&session.bus, "once", false, 1, 3, keep(2)).await;
    let question = asker.next().await;
    assert_eq!(question["persist"], 2);
    question.answer(json!({
        "allow": true,
        "choice": {"outputs": ["HDMI-A-1"]},
    }));
    let (response, results) = started.await.unwrap();
    assert_eq!(response, 0);
    assert_eq!(u32::try_from(&results["persist_mode"]).unwrap(), 0);
    assert!(!results.contains_key("restore_data"), "{results:?}");
    close(&session.bus, "once").await;

    // And does: the program is told of a grant until it is taken back.
    let started = cast_keeping(&session.bus, "first", false, 1, 3, keep(2)).await;
    let question = asker.next().await;
    question.answer(json!({
        "allow": true,
        "choice": {"windows": ["6aec3730-1"], "remember": true},
    }));
    let (response, results) = started.await.unwrap();
    assert_eq!(response, 0);
    assert_eq!(u32::try_from(&results["persist_mode"]).unwrap(), 2);
    let data = &results["restore_data"];
    assert_eq!(data.value_signature().to_string(), "(suv)");
    let (vendor, version, _): (String, u32, OwnedValue) = data.try_clone().unwrap().try_into().unwrap();
    assert_eq!((vendor.as_str(), version), ("oriel", 1));
    let told = granted(&mut shell, "screencast");
    assert_eq!(told["apps"], json!({"org.example.Meeting": "yes"}));
    close(&session.bus, "first").await;

    // Brought back, the window is shown without asking, under the same
    // grant; and again once the daemon started anew.
    let mut again = restore(&results);
    for name in ["second", "third"] {
        let started = cast_keeping(&session.bus, name, false, 1, 3, again).await;
        let (response, results) = tokio::time::timeout(Duration::from_secs(5), started)
            .await
            .expect("started without asking")
            .unwrap();
        assert_eq!(response, 0);
        let streams: Vec<(u32, Options)> = results["streams"].clone().try_into().unwrap();
        assert_eq!(streams[0].0, 43);
        assert_eq!(results["restore_data"], *data);
        again = restore(&results);
        close(&session.bus, name).await;
        session.stop().await;
        session.daemon().await;
        shell = Socket::connect(&session.socket());
        shell.ask(json!({"do": "subscribe"}));
    }
    let all = shell.ask(json!({"do": "permissions"}))["ok"].clone();
    assert_eq!(all["screencast"], json!({"org.example.Meeting": "yes"}), "{all}");

    // Not when the program would only be shown screens now.
    let started = cast_keeping(&session.bus, "screens", false, 1, 1, restore(&results)).await;
    let question = asker.next().await;
    question.answer(json!({"allow": false}));
    assert_eq!(started.await.unwrap().0, 1);
    close(&session.bus, "screens").await;
    // That grant was handed back and not kept again, so it is gone.
    let all = shell.ask(json!({"do": "permissions"}))["ok"].clone();
    assert_eq!(all["screencast"], json!({}), "{all}");

    // Taken back by the user, the program is asked again.
    let started = cast_keeping(&session.bus, "fourth", false, 1, 3, keep(2)).await;
    let question = asker.next().await;
    question.answer(json!({
        "allow": true,
        "choice": {"outputs": ["DP-1"], "remember": true},
    }));
    let (_, results) = started.await.unwrap();
    close(&session.bus, "fourth").await;
    let mut setter = Socket::connect(&session.socket());
    let wrong = json!({"do": "set-permission", "permission": "screencast", "app": "org.example.Meeting", "answer": "yes"});
    assert_eq!(setter.ask(wrong)["err"]["code"], "bad-request");
    let forget = json!({"do": "set-permission", "permission": "screencast", "app": "org.example.Meeting", "answer": null});
    assert_eq!(setter.ask(forget)["ok"], Value::Null);
    let started = cast_keeping(&session.bus, "fifth", false, 1, 3, restore(&results)).await;
    let question = asker.next().await;
    assert_eq!(question["kind"], "screencast");
    question.answer(json!({"allow": false}));
    assert_eq!(started.await.unwrap().0, 1);
    close(&session.bus, "fifth").await;

    // For as long as the program runs: had again, but not shown as kept.
    let started = cast_keeping(&session.bus, "while", false, 1, 3, keep(1)).await;
    let question = asker.next().await;
    assert_eq!(question["persist"], 1);
    question.answer(json!({
        "allow": true,
        "choice": {"outputs": ["DP-1"], "remember": true},
    }));
    let (_, results) = started.await.unwrap();
    assert_eq!(u32::try_from(&results["persist_mode"]).unwrap(), 1);
    close(&session.bus, "while").await;
    let all = setter.ask(json!({"do": "permissions"}))["ok"].clone();
    assert_eq!(all["screencast"], json!({}), "{all}");
    let started = cast_keeping(&session.bus, "while2", false, 1, 3, restore(&results)).await;
    let (response, results) = tokio::time::timeout(Duration::from_secs(5), started)
        .await
        .expect("started without asking")
        .unwrap();
    assert_eq!(response, 0);
    // Asked for until taken back now, it stays for as long as it runs.
    assert_eq!(u32::try_from(&results["persist_mode"]).unwrap(), 1);
    close(&session.bus, "while2").await;

    // Control of the desktop, kept with its devices; a grant of another
    // program, or of showing screens, is not one for it.
    let started = remote_keeping(&session.bus, "control", false, keep(2)).await;
    let question = asker.next().await;
    assert_eq!(question["kind"], "remote-desktop");
    assert_eq!(question["persist"], 2);
    question.answer(json!({
        "allow": true,
        "choice": {"remember": true},
    }));
    let (response, controlled) = started.await.unwrap();
    assert_eq!(response, 0);
    assert_eq!(u32::try_from(&controlled["devices"]).unwrap(), 3);
    close(&session.bus, "control").await;
    let told = granted(&mut shell, "remote-desktop");
    assert_eq!(told["apps"], json!({"org.example.Help": "yes"}));
    let started = remote_keeping(&session.bus, "control2", false, restore(&controlled)).await;
    let (response, again) = tokio::time::timeout(Duration::from_secs(5), started)
        .await
        .expect("started without asking")
        .unwrap();
    assert_eq!(response, 0);
    assert_eq!(u32::try_from(&again["devices"]).unwrap(), 3);
    close(&session.bus, "control2").await;
    let started = cast_keeping(&session.bus, "stolen", false, 1, 3, restore(&again)).await;
    let question = asker.next().await;
    assert_eq!(question["kind"], "screencast");
    question.answer(json!({"allow": false}));
    assert_eq!(started.await.unwrap().0, 1);
    close(&session.bus, "stolen").await;
    // Someone else's grant is not forgotten for being tried.
    let all = setter.ask(json!({"do": "permissions"}))["ok"].clone();
    assert_eq!(all["remote-desktop"], json!({"org.example.Help": "yes"}), "{all}");
}
