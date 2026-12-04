//! The real binary on a bus of its own (`dbus-daemon`), sent
//! notifications as programs send them and shown them as a view would,
//! over its socket. Skipped where there is no `dbus-daemon`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use oriel_ipc::client::{Client, Incoming};
use serde_json::{Value, json};
use zbus::Connection;
use zbus::zvariant::{StructureBuilder, Value as Variant};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const WAIT: Duration = Duration::from_secs(5);

struct Session {
    children: Vec<Child>,
    root: PathBuf,
    address: String,
    bus: Connection,
}

impl Drop for Session {
    fn drop(&mut self) {
        for child in self.children.iter_mut().rev() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Session {
    /// A bus and the service on it, in a directory of the test's own,
    /// heard in silence.
    async fn start(name: &str) -> Option<Session> {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("settings.json"), r#"{"sound": false}"#).unwrap();
        let Ok(mut daemon) = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .spawn()
        else {
            eprintln!("skipped: there is no dbus-daemon");
            return None;
        };
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let address = address.trim().to_owned();
        let bus = zbus::connection::Builder::address(address.as_str())
            .unwrap()
            .build()
            .await
            .unwrap();
        let mut session = Session {
            children: vec![daemon],
            root,
            address,
            bus,
        };
        session.service();
        Some(session)
    }

    /// Starts the service (again), and waits for its socket and name.
    fn service(&mut self) {
        let socket = self.socket();
        let _ = std::fs::remove_file(&socket);
        let child = Command::new(env!("CARGO_BIN_EXE_oriel-notify"))
            .arg("--socket")
            .arg(&socket)
            .arg("--settings")
            .arg(self.root.join("settings.json"))
            .env("DBUS_SESSION_BUS_ADDRESS", &self.address)
            .spawn()
            .unwrap();
        self.children.push(child);
        let until = Instant::now() + WAIT;
        while Client::connect(&socket).is_err() {
            assert!(Instant::now() < until, "the service did not come up");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn stop_service(&mut self) {
        let mut child = self.children.pop().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }

    fn socket(&self) -> PathBuf {
        self.root.join("notify.sock")
    }

    fn view(&self) -> View {
        let mut client = Client::connect(&self.socket()).unwrap();
        client.send(json!({ "do": "subscribe" })).unwrap();
        View(client)
    }

    async fn notify(
        &self,
        replaces: u32,
        summary: &str,
        actions: &[&str],
        hints: HashMap<&str, Variant<'_>>,
        timeout: i32,
    ) -> u32 {
        let body = (
            "test",
            replaces,
            "dialog-information",
            summary,
            "body",
            actions,
            hints,
            timeout,
        );
        let reply = self
            .bus
            .call_method(Some(NAME), PATH, Some(NAME), "Notify", &body)
            .await
            .unwrap();
        reply.body().deserialize().unwrap()
    }
}

/// A view of the notifications, connected and subscribed.
struct View(Client);

impl View {
    /// The events that come until nothing more does for a moment.
    fn events(&mut self) -> Vec<Value> {
        let mut events = Vec::new();
        loop {
            self.0.wait(Some(Duration::from_millis(300))).unwrap();
            let incoming = self.0.dispatch().unwrap();
            if incoming.is_empty() {
                return events;
            }
            events.extend(incoming.into_iter().filter_map(|i| match i {
                Incoming::Event(e) => Some(e),
                Incoming::Answer { result: Err(e), .. } => panic!("refused: {e}"),
                Incoming::Answer { .. } => None,
            }));
        }
    }

    fn call(&mut self, request: Value) -> Value {
        self.0.call(request, WAIT).unwrap().unwrap()
    }
}

fn named<'a>(events: &'a [Value], name: &str) -> Vec<&'a Value> {
    events.iter().filter(|e| e["event"] == name).collect()
}

/// The signals of the service, as a program listening would have them.
async fn signals(bus: &Connection) -> zbus::MessageStream {
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(NAME)
        .unwrap()
        .build();
    zbus::MessageStream::for_match_rule(rule, bus, None)
        .await
        .unwrap()
}

async fn next_signal(stream: &mut zbus::MessageStream) -> (String, (u32, Value)) {
    let message = tokio::time::timeout(WAIT, stream.next())
        .await
        .expect("a signal")
        .unwrap()
        .unwrap();
    let member = message.header().member().unwrap().to_string();
    let body = message.body();
    let (id, second): (u32, Value) = match member.as_str() {
        "NotificationClosed" => {
            let (id, reason): (u32, u32) = body.deserialize().unwrap();
            (id, json!(reason))
        }
        _ => {
            let (id, key): (u32, String) = body.deserialize().unwrap();
            (id, json!(key))
        }
    };
    (member, (id, second))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_notification_is_shown_and_its_action_told_back() {
    let Some(session) = Session::start("action").await else {
        return;
    };
    let mut view = session.view();
    let state = view.events();
    assert_eq!(named(&state, "state")[0]["notifications"], json!([]));

    let mut signals = signals(&session.bus).await;
    let hints = HashMap::from([("urgency", Variant::U8(2))]);
    let id = session
        .notify(0, "Hello", &["default", "", "reply", "Reply"], hints, -1)
        .await;
    let events = view.events();
    let notified = named(&events, "notified")[0];
    assert_eq!(notified["popup"], true);
    let n = &notified["notification"];
    assert_eq!(n["id"], id);
    assert_eq!(n["summary"], "Hello");
    assert_eq!(n["urgency"], "critical");
    assert_eq!(n["icon"], "dialog-information");
    assert_eq!(n["actions"][1], json!({ "id": "reply", "text": "Reply" }));

    view.call(json!({ "do": "invoke", "notification": id, "action": "reply" }));
    assert_eq!(
        next_signal(&mut signals).await,
        ("ActionInvoked".into(), (id, json!("reply")))
    );
    // Not resident, so it goes with that, as dismissed.
    assert_eq!(
        next_signal(&mut signals).await,
        ("NotificationClosed".into(), (id, json!(2)))
    );
    let events = view.events();
    assert_eq!(named(&events, "invoked")[0]["action"], "reply");
    assert_eq!(named(&events, "closed")[0]["reason"], "dismissed");
    assert_eq!(
        view.call(json!({ "do": "list" }))["notifications"],
        json!([])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn one_replaced_keeps_its_id_and_does_not_pop_up_again() {
    let Some(session) = Session::start("replace").await else {
        return;
    };
    let mut view = session.view();
    view.events();
    let mut signals = signals(&session.bus).await;
    let id = session.notify(0, "1%", &[], HashMap::new(), -1).await;
    let again = session.notify(id, "50%", &[], HashMap::new(), -1).await;
    assert_eq!(id, again);
    let events = view.events();
    let notified = named(&events, "notified");
    assert_eq!(notified[1]["replaced"], true);
    assert_eq!(notified[1]["popup"], false);
    let all = view.call(json!({ "do": "list" }));
    assert_eq!(all["notifications"].as_array().unwrap().len(), 1);
    assert_eq!(all["notifications"][0]["summary"], "50%");

    // Closed by the program that sent it.
    session
        .bus
        .call_method(Some(NAME), PATH, Some(NAME), "CloseNotification", &(id,))
        .await
        .unwrap();
    assert_eq!(
        next_signal(&mut signals).await,
        ("NotificationClosed".into(), (id, json!(3)))
    );
    assert_eq!(named(&view.events(), "closed")[0]["reason"], "closed");
}

#[tokio::test(flavor = "multi_thread")]
async fn pixels_are_written_as_a_picture_and_removed_with_it() {
    let Some(session) = Session::start("pixels").await else {
        return;
    };
    let mut view = session.view();
    view.events();
    // Two by one, red and half-clear blue, each row padded to 12 bytes.
    let pixels = StructureBuilder::new()
        .add_field(2i32)
        .add_field(1i32)
        .add_field(12i32)
        .add_field(true)
        .add_field(8i32)
        .add_field(4i32)
        .add_field(vec![255u8, 0, 0, 255, 0, 0, 255, 128, 9, 9, 9, 9])
        .build()
        .unwrap();
    let hints = HashMap::from([("image-data", Variant::Structure(pixels))]);
    let id = session.notify(0, "Picture", &[], hints, -1).await;
    let events = view.events();
    let image = named(&events, "notified")[0]["notification"]["image"]
        .as_str()
        .expect("a picture")
        .to_owned();
    assert!(Path::new(&image).starts_with(session.root.join("notify")));
    let decoder = png::Decoder::new(BufReader::new(std::fs::File::open(&image).unwrap()));
    let mut reader = decoder.read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    reader.next_frame(&mut pixels).unwrap();
    assert_eq!(pixels, [255, 0, 0, 255, 0, 0, 255, 128]);

    view.call(json!({ "do": "dismiss", "notification": id }));
    assert!(!Path::new(&image).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn quiet_holds_back_pop_ups_and_is_kept() {
    let Some(mut session) = Session::start("quiet").await else {
        return;
    };
    let mut view = session.view();
    view.events();
    view.call(json!({ "do": "set", "quiet": true }));
    let events = view.events();
    assert_eq!(
        named(&events, "settings")[0],
        &json!({ "event": "settings", "quiet": true, "sound": false })
    );
    session.notify(0, "Shh", &[], HashMap::new(), -1).await;
    assert_eq!(named(&view.events(), "notified")[0]["popup"], false);

    session.stop_service();
    session.service();
    let mut view = session.view();
    let state = view.events();
    assert_eq!(named(&state, "state")[0]["quiet"], true);
    // What there was is not kept across a restart.
    assert_eq!(named(&state, "state")[0]["notifications"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transient_one_goes_when_its_time_is_up() {
    let Some(session) = Session::start("transient").await else {
        return;
    };
    let mut view = session.view();
    view.events();
    let hints = HashMap::from([("transient", Variant::Bool(true))]);
    let id = session.notify(0, "Brief", &[], hints, 100).await;
    let until = Instant::now() + WAIT;
    loop {
        let events = view.events();
        if let Some(closed) = named(&events, "closed").first() {
            assert_eq!(closed["id"], id);
            assert_eq!(closed["reason"], "expired");
            break;
        }
        assert!(Instant::now() < until, "it did not go");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_desktop_sends_its_own_and_hears_its_buttons() {
    let Some(session) = Session::start("own").await else {
        return;
    };
    let mut view = session.view();
    view.events();
    let mut shell = Client::connect(&session.socket()).unwrap();
    let id = shell
        .call(
            json!({
                "do": "notify",
                "app": "oriel-desk",
                "summary": "Received",
                "actions": [{ "id": "oriel-open", "text": "Open" }],
            }),
            WAIT,
        )
        .unwrap()
        .unwrap();
    let events = view.events();
    let n = &named(&events, "notified")[0]["notification"];
    assert_eq!(n["id"], id);
    assert_eq!(n["app"], "oriel-desk");
    assert_eq!(n["urgency"], "normal");
    view.call(json!({ "do": "invoke", "notification": id, "action": "oriel-open" }));
    let events = view.events();
    assert_eq!(
        named(&events, "invoked")[0],
        &json!({ "event": "invoked", "id": id, "action": "oriel-open" })
    );
    // An action it does not have is not invoked.
    let refused = view
        .0
        .call(
            json!({ "do": "invoke", "notification": 999, "action": "x" }),
            WAIT,
        )
        .unwrap();
    assert!(refused.is_err());

    let caps: Vec<String> = session
        .bus
        .call_method(Some(NAME), PATH, Some(NAME), "GetCapabilities", &())
        .await
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    assert!(caps.iter().any(|c| c == "actions"));
}
