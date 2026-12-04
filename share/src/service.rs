//! The service itself: one task that holds everything that is known and
//! changes it, one thing at a time, as requests, sightings and transfers
//! come in. Everything else runs beside it and sends it messages.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until, timeout};

use crate::bluetooth::{self, Told, obex, pairing::Question};
use crate::discovery::mdns::{Mdns, Sighting};
use crate::discovery::{Device, ble};
use crate::ipc::{self, Asked, Refusal, Request};
use crate::protocol::endpoint::{self, Kind};
use crate::settings::{Settings, Visibility};
use crate::transfer::outbound::{self, Offer, Sender};
use crate::transfer::{Command, Direction, Failure, Report, Reporter, State, Transfer, inbound};

/// How long `temporary` lasts.
const TEMPORARY: Duration = Duration::from_secs(5 * 60);
/// How long looking for devices goes on unless asked again. It is hard on
/// the battery, and a window that went away cannot say so.
const DISCOVERY: Duration = Duration::from_secs(5 * 60);
/// How many connections may be in their handshake at once. Anyone on the
/// network can connect, and until the end of it nobody is asked.
const HANDSHAKES: usize = 8;
/// How many transfers are remembered once over.
const REMEMBERED: usize = 20;
/// How long after hearing a device nearby the next one counts.
const HEARD_EVERY: Duration = Duration::from_secs(30);

/// Where a service keeps what it needs.
pub struct Paths {
    pub socket: PathBuf,
    pub settings: PathBuf,
}

/// What Bluetooth is up to.
#[derive(Default)]
struct Radio {
    available: bool,
    listening: Option<JoinHandle<()>>,
    advertising: Option<JoinHandle<()>>,
}

fn stop(task: &mut Option<JoinHandle<()>>) {
    if let Some(task) = task.take() {
        task.abort();
    }
}

struct Service {
    paths: Paths,
    settings: Settings,
    id: [u8; 4],
    mdns: Option<Mdns>,
    radio: Radio,
    /// What is listening, and on which port.
    listener: Option<(JoinHandle<()>, u16)>,
    handshakes: Arc<Semaphore>,
    visible_until: Option<Instant>,
    discovering_until: Option<Instant>,
    heard: Option<Instant>,
    devices: HashMap<String, Device>,
    transfers: Vec<Transfer>,
    running: HashMap<u64, mpsc::Sender<Command>>,
    next_transfer: u64,
    subscribers: Vec<mpsc::Sender<String>>,
    /// What Bluetooth has asked and nobody has answered.
    questions: Vec<(Question, oneshot::Sender<Option<String>>)>,
    // What the tasks beside this one send to it.
    connections: mpsc::UnboundedSender<TcpStream>,
    reports: mpsc::UnboundedSender<Report>,
    sightings: mpsc::UnboundedSender<Sighting>,
    hearings: mpsc::UnboundedSender<()>,
    bluetooth: mpsc::UnboundedSender<bool>,
}

/// An event as a line.
fn event(name: &str, body: &impl Serialize) -> String {
    let mut value = serde_json::to_value(body).expect("what is told is plain data");
    if let Value::Object(object) = &mut value {
        object.insert("event".to_owned(), name.into());
    }
    value.to_string()
}

/// Sleeps until a moment, or for ever if there is none.
async fn until(moment: Option<Instant>) {
    match moment {
        Some(moment) => sleep_until(moment).await,
        None => std::future::pending().await,
    }
}

/// Runs the service until told to stop.
pub async fn run(paths: Paths) -> std::io::Result<()> {
    let listener = ipc::listen(&paths.socket).await?;
    let (asked, mut requests) = mpsc::unbounded_channel();
    tokio::spawn(ipc::serve(listener, asked));

    let (connections, mut connected) = mpsc::unbounded_channel();
    let (reports, mut reported) = mpsc::unbounded_channel();
    let (sightings, mut seen) = mpsc::unbounded_channel();
    let (hearings, mut heard) = mpsc::unbounded_channel();
    let (bluetooth, mut radio) = mpsc::unbounded_channel();
    let (asking, mut asked) = mpsc::unbounded_channel();
    bluetooth::start(asking);

    let id = endpoint::new_id();
    let mdns = Mdns::new(id)
        .map_err(|error| eprintln!("oriel-share: mDNS: {error}"))
        .ok();
    let settings = Settings::load(&paths.settings);
    let mut service = Service {
        paths,
        settings,
        id,
        mdns,
        radio: Radio {
            available: ble::available().await,
            ..Default::default()
        },
        listener: None,
        handshakes: Arc::new(Semaphore::new(HANDSHAKES)),
        visible_until: None,
        discovering_until: None,
        heard: None,
        devices: HashMap::new(),
        transfers: Vec::new(),
        running: HashMap::new(),
        next_transfer: 1,
        subscribers: Vec::new(),
        questions: Vec::new(),
        connections,
        reports,
        sightings,
        hearings,
        bluetooth,
    };
    service.apply_visibility().await;

    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    loop {
        tokio::select! {
            Some(asked) = requests.recv() => service.answer(asked).await,
            Some(stream) = connected.recv() => service.receive(stream),
            Some(report) = reported.recv() => service.reported(report),
            Some(sighting) = seen.recv() => service.sighted(sighting),
            Some(()) = heard.recv() => service.heard(),
            Some(available) = radio.recv() => service.radio_is(available),
            Some(told) = asked.recv() => service.bluetooth_told(told),
            () = until(service.visible_until) => {
                service.settings.visibility = Visibility::Hidden;
                service.apply_visibility().await;
                service.tell_status();
            }
            () = until(service.discovering_until) => {
                service.discover(false);
                service.tell_status();
            }
            _ = tokio::signal::ctrl_c() => break,
            _ = terminate.recv() => break,
        }
    }
    if let Some(mdns) = &mut service.mdns {
        mdns.withdraw();
        // Long enough for the goodbye to go out on mdns-sd's thread.
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let _ = std::fs::remove_file(&service.paths.socket);
    Ok(())
}

impl Service {
    fn status(&self) -> Value {
        let left = self
            .visible_until
            .map(|moment| moment.saturating_duration_since(Instant::now()).as_secs());
        json!({
            "visibility": self.settings.visibility,
            "visible-for": left,
            "name": self.settings.device_name(),
            "directory": self.settings.download_directory(),
            "port": self.listener.as_ref().map_or(self.settings.port, |listener| listener.1),
            "auto-accept": self.settings.auto_accept,
            "discovering": self.discovering_until.is_some(),
            "mdns": self.mdns.is_some(),
            "bluetooth": self.radio.available,
        })
    }

    fn tell(&mut self, line: String) {
        // Someone too far behind is told no more, and can come back.
        self.subscribers
            .retain(|subscriber| subscriber.try_send(line.clone()).is_ok());
    }

    fn tell_status(&mut self) {
        let line = event("status", &self.status());
        self.tell(line);
    }

    fn save(&self) {
        if let Err(error) = self.settings.save(&self.paths.settings) {
            eprintln!("oriel-share: keeping settings: {error}");
        }
    }

    /// Makes what runs match the setting: being visible means listening,
    /// being advertised, and hearing who looks.
    async fn apply_visibility(&mut self) {
        if self.settings.visibility == Visibility::Hidden {
            self.visible_until = None;
            if let Some((task, _)) = self.listener.take() {
                task.abort();
            }
            if let Some(mdns) = &mut self.mdns {
                mdns.withdraw();
            }
            stop(&mut self.radio.listening);
            return;
        }
        self.visible_until =
            (self.settings.visibility == Visibility::Temporary).then(|| Instant::now() + TEMPORARY);

        if let Some((task, port)) = &self.listener
            && (self.settings.port != 0 && self.settings.port != *port)
        {
            task.abort();
            self.listener = None;
        }
        if self.listener.is_none() {
            match TcpListener::bind(("0.0.0.0", self.settings.port)).await {
                Ok(listener) => {
                    let port = listener.local_addr().map_or(0, |address| address.port());
                    let connections = self.connections.clone();
                    let task = tokio::spawn(async move {
                        while let Ok((stream, _)) = listener.accept().await {
                            if connections.send(stream).is_err() {
                                return;
                            }
                        }
                    });
                    self.listener = Some((task, port));
                }
                Err(error) => {
                    eprintln!("oriel-share: listening on {}: {error}", self.settings.port);
                    return;
                }
            }
        }
        let port = self.listener.as_ref().map_or(0, |listener| listener.1);
        let name = self.settings.device_name();
        if let Some(mdns) = &mut self.mdns
            && let Err(error) = mdns.advertise(port, &name)
        {
            eprintln!("oriel-share: advertising: {error}");
        }
        if self.radio.listening.is_none() {
            let (hearings, status) = (self.hearings.clone(), self.bluetooth.clone());
            self.radio.listening = Some(tokio::spawn(async move {
                if let Err(error) = ble::listen(hearings).await {
                    eprintln!("oriel-share: listening over Bluetooth: {error}");
                    let _ = status.send(false);
                }
            }));
        }
    }

    /// Starts or stops looking for devices.
    fn discover(&mut self, on: bool) {
        if !on {
            self.discovering_until = None;
            stop(&mut self.radio.advertising);
            if let Some(mdns) = &self.mdns {
                mdns.stop_browsing();
            }
            self.devices.clear();
            return;
        }
        let already = self.discovering_until.is_some();
        self.discovering_until = Some(Instant::now() + DISCOVERY);
        if already {
            return;
        }
        if let Some(mdns) = &self.mdns
            && let Err(error) = mdns.browse(self.sightings.clone())
        {
            eprintln!("oriel-share: looking: {error}");
        }
        let status = self.bluetooth.clone();
        self.radio.advertising = Some(tokio::spawn(async move {
            if let Err(error) = ble::advertise().await {
                eprintln!("oriel-share: advertising over Bluetooth: {error}");
                let _ = status.send(false);
            }
        }));
    }

    fn sighted(&mut self, sighting: Sighting) {
        match sighting {
            Sighting::Seen(device) => {
                if self.discovering_until.is_some() && self.devices.get(&device.id) != Some(&device)
                {
                    let line = event("device", &device);
                    self.devices.insert(device.id.clone(), device);
                    self.tell(line);
                }
            }
            Sighting::Lost(id) => {
                if self.devices.remove(&id).is_some() {
                    self.tell(event("device-gone", &json!({ "id": id })));
                }
            }
        }
    }

    /// Someone near by is looking: say again that we are here.
    fn heard(&mut self) {
        let due = self.heard.is_none_or(|last| last.elapsed() >= HEARD_EVERY);
        if due && let Some(mdns) = &self.mdns {
            self.heard = Some(Instant::now());
            mdns.announce();
        }
    }

    fn radio_is(&mut self, available: bool) {
        if self.radio.available != available {
            self.radio.available = available;
            self.tell_status();
        }
    }

    fn new_transfer(&mut self, direction: Direction) -> (Reporter, mpsc::Receiver<Command>) {
        let id = self.next_transfer;
        self.next_transfer += 1;
        let (commands, received) = mpsc::channel(4);
        self.running.insert(id, commands);
        (
            Reporter::new(Transfer::new(id, direction), self.reports.clone()),
            received,
        )
    }

    fn settle(&mut self, id: u64) -> Option<oneshot::Sender<Option<String>>> {
        let at = self.questions.iter().position(|each| each.0.id == id)?;
        let (_, answer) = self.questions.remove(at);
        self.tell(event("pairing-over", &json!({ "id": id })));
        Some(answer)
    }

    /// Bluetooth wants a person. Without anyone to ask, the answer is no;
    /// files are taken all the same if they are taken without asking.
    fn bluetooth_told(&mut self, told: Told) {
        match told {
            Told::Question(question, answer) => {
                if self.subscribers.is_empty() {
                    let _ = answer.send(None);
                    return;
                }
                self.tell(event("pairing", &question));
                self.questions.push((question, answer));
            }
            Told::Settled(id) => {
                self.settle(id);
            }
            Told::Cancelled => {
                let ids: Vec<_> = self.questions.iter().map(|each| each.0.id).collect();
                for id in ids {
                    self.settle(id);
                }
            }
            Told::Push(push) => {
                if self.subscribers.is_empty() && !self.settings.auto_accept {
                    push.refuse();
                    return;
                }
                let directory = self.settings.download_directory();
                let (reporter, commands) = self.new_transfer(Direction::In);
                tokio::spawn(obex::receive(push, directory, reporter, commands));
            }
        }
    }

    /// Someone has connected.
    fn receive(&mut self, stream: TcpStream) {
        // Too many unfinished at once: this one is dropped.
        let Ok(permit) = self.handshakes.clone().try_acquire_owned() else {
            return;
        };
        let directory = self.settings.download_directory();
        let (reporter, commands) = self.new_transfer(Direction::In);
        tokio::spawn(inbound::receive(
            stream, directory, reporter, commands, permit,
        ));
    }

    fn reported(&mut self, report: Report) {
        match report {
            Report::Update(transfer) => {
                let line = event("transfer", &transfer);
                // Taken without asking: it is answered as soon as it asks.
                let answering = self.settings.auto_accept
                    && transfer.direction == Direction::In
                    && transfer.state == State::Waiting
                    && self
                        .transfers
                        .iter()
                        .all(|each| each.id != transfer.id || each.state != State::Waiting);
                if answering && let Some(commands) = self.running.get(&transfer.id) {
                    let _ = commands.try_send(Command::Accept);
                }
                match self
                    .transfers
                    .iter_mut()
                    .find(|each| each.id == transfer.id)
                {
                    Some(known) => *known = transfer,
                    None => self.transfers.push(transfer),
                }
                self.tell(line);
            }
            Report::Over(id) => {
                self.running.remove(&id);
                let over = self
                    .transfers
                    .iter()
                    .filter(|each| each.state.is_over())
                    .count();
                if over > REMEMBERED
                    && let Some(oldest) =
                        self.transfers.iter().position(|each| each.state.is_over())
                {
                    self.transfers.remove(oldest);
                }
            }
        }
    }

    /// Starts offering something, and answers what it will be known by.
    fn send(&mut self, peer: Device, offer: Offer) -> u64 {
        let sender = Sender {
            id: self.id,
            name: self.settings.device_name(),
        };
        let (mut reporter, mut commands) = self.new_transfer(Direction::Out);
        let id = reporter.transfer.id;
        reporter.transfer.peer = peer.name;
        reporter.transfer.kind = peer.kind;
        tokio::spawn(async move {
            reporter.announce();
            let end = match timeout(outbound::CONNECT, TcpStream::connect(&peer.address)).await {
                Ok(Ok(stream)) => {
                    outbound::send(stream, sender, offer, &mut reporter, &mut commands).await
                }
                Ok(Err(error)) => Err(Failure::from(error)),
                Err(_) => Err(Failure::new("the device did not answer")),
            };
            reporter.finish(end);
        });
        id
    }

    async fn command(&self, transfer: u64, command: Command) -> Result<Value, Refusal> {
        let commands = self
            .running
            .get(&transfer)
            .ok_or_else(|| Refusal::not_found(format!("there is no transfer {transfer}")))?;
        commands
            .send(command)
            .await
            .map_err(|_| Refusal::failed("that transfer is over"))?;
        Ok(Value::Null)
    }

    fn peer(&self, device: Option<String>, address: Option<String>) -> Result<Device, Refusal> {
        match (device, address) {
            (Some(device), None) => self
                .devices
                .get(&device)
                .cloned()
                .ok_or_else(|| Refusal::not_found(format!("there is no device {device}"))),
            (None, Some(address)) => Ok(Device {
                id: String::new(),
                name: address.clone(),
                kind: Kind::Unknown,
                address,
            }),
            _ => Err(Refusal::bad_request("say either device or address")),
        }
    }

    async fn set(
        &mut self,
        visibility: Option<Visibility>,
        name: Option<String>,
        directory: Option<String>,
        port: Option<u16>,
        auto_accept: Option<bool>,
    ) {
        let before = self.settings.clone();
        if let Some(visibility) = visibility {
            self.settings.visibility = visibility;
        }
        if let Some(name) = name {
            self.settings.name = name;
        }
        if let Some(directory) = directory {
            self.settings.directory = directory;
        }
        if let Some(port) = port {
            self.settings.port = port;
        }
        if let Some(auto_accept) = auto_accept {
            self.settings.auto_accept = auto_accept;
        }
        let changed = before.visibility != self.settings.visibility
            || before.name != self.settings.name
            || before.port != self.settings.port;
        // Asking for `temporary` again starts the while again.
        if changed || self.settings.visibility == Visibility::Temporary {
            self.apply_visibility().await;
        }
        self.save();
        self.tell_status();
    }

    async fn result(
        &mut self,
        request: Request,
        events: mpsc::Sender<String>,
    ) -> Result<Value, Refusal> {
        match request {
            Request::Hello {} => Ok(
                json!({ "service": "oriel-share", "protocol": 1, "version": env!("CARGO_PKG_VERSION") }),
            ),
            Request::Status {} => Ok(self.status()),
            Request::Subscribe {} => {
                let _ = events.try_send(event("status", &self.status()));
                for device in self.devices.values() {
                    let _ = events.try_send(event("device", device));
                }
                for transfer in &self.transfers {
                    let _ = events.try_send(event("transfer", transfer));
                }
                for (question, _) in &self.questions {
                    let _ = events.try_send(event("pairing", question));
                }
                self.subscribers.push(events);
                Ok(Value::Null)
            }
            Request::Set {
                visibility,
                name,
                directory,
                port,
                auto_accept,
            } => {
                self.set(visibility, name, directory, port, auto_accept)
                    .await;
                Ok(self.status())
            }
            Request::Discover { on } => {
                self.discover(on);
                self.tell_status();
                Ok(Value::Null)
            }
            Request::Devices {} => {
                let mut devices: Vec<_> = self.devices.values().collect();
                devices.sort_by_key(|device| (&device.name, &device.id));
                Ok(json!(devices))
            }
            Request::Send {
                device,
                address,
                bluetooth: Some(bluetooth),
                files: Some(files),
                text: None,
            } if device.is_none() && address.is_none() && !files.is_empty() => {
                let (reporter, commands) = self.new_transfer(Direction::Out);
                let id = reporter.transfer.id;
                tokio::spawn(obex::send(bluetooth, files, reporter, commands));
                Ok(json!(id))
            }
            Request::Send {
                bluetooth: Some(_), ..
            } => Err(Refusal::bad_request(
                "over Bluetooth, say the address and files and nothing else",
            )),
            Request::Send {
                device,
                address,
                files,
                text,
                ..
            } => {
                let offer = match (files, text) {
                    (Some(files), None) if !files.is_empty() => Offer::Files(files),
                    (None, Some(text)) if !text.is_empty() => Offer::Text(text),
                    _ => return Err(Refusal::bad_request("say either files or text")),
                };
                let peer = self.peer(device, address)?;
                Ok(json!(self.send(peer, offer)))
            }
            Request::Accept { transfer } => {
                let waiting = self
                    .transfers
                    .iter()
                    .any(|each| each.id == transfer && each.state == State::Waiting);
                if !waiting {
                    return Err(Refusal::failed(
                        "that transfer is not waiting for an answer",
                    ));
                }
                self.command(transfer, Command::Accept).await
            }
            Request::Reject { transfer } => self.command(transfer, Command::Reject).await,
            Request::Cancel { transfer } => self.command(transfer, Command::Cancel).await,
            Request::AnswerPairing {
                question,
                accepted,
                value,
            } => {
                let answer = self.settle(question).ok_or_else(|| {
                    Refusal::not_found(format!("there is no question {question}"))
                })?;
                let _ = answer.send(accepted.then(|| value.unwrap_or_default()));
                Ok(Value::Null)
            }
            Request::Transfers {} => Ok(json!(self.transfers)),
            Request::Pick { files, text } => {
                self.tell(event("pick", &json!({ "files": files, "text": text })));
                Ok(Value::Null)
            }
        }
    }

    async fn answer(&mut self, asked: Asked) {
        let result = self.result(asked.request, asked.events).await;
        let _ = asked.answer.send(result);
    }
}
