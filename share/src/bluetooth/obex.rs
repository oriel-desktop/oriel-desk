//! Files over Bluetooth, the way every phone can: Object Push, spoken by
//! obexd, BlueZ's daemon for it on the session bus. Sending is asking it
//! to; receiving is being its agent, which it asks about each file.
//!
//! obexd writes only inside its own folder in the user's cache, so what
//! arrives goes there under a name of ours, and only moves to the
//! downloads, under the name the other device gave it, once it is whole.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::time::{sleep, timeout};
use zbus::fdo::DBusProxy;
use zbus::proxy::CacheProperties;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, DBusError, MessageStream, interface, proxy};

use super::Told;
use crate::protocol::endpoint::Kind;
use crate::transfer::{Command, Failure, Reporter, State, store};

const OBEX: &str = "org.bluez.obex";
const TRANSFER: &str = "org.bluez.obex.Transfer1";
const PATH: &str = "/moe/oriel/share/obex";
/// How long a person has to answer. obexd stops waiting at a minute.
const DECISION: Duration = Duration::from_secs(50);
/// How long a transfer may go without a word, which includes the person
/// at the other end making up their mind.
const SILENCE: Duration = Duration::from_secs(120);

#[proxy(
    interface = "org.bluez.obex.Client1",
    default_service = "org.bluez.obex",
    default_path = "/org/bluez/obex"
)]
trait Client {
    fn create_session(
        &self,
        destination: &str,
        args: HashMap<&str, Value<'_>>,
    ) -> zbus::Result<OwnedObjectPath>;
    fn remove_session(&self, session: &ObjectPath<'_>) -> zbus::Result<()>;
}

#[proxy(
    interface = "org.bluez.obex.ObjectPush1",
    default_service = "org.bluez.obex"
)]
trait ObjectPush {
    fn send_file(&self, file: &str)
    -> zbus::Result<(OwnedObjectPath, HashMap<String, OwnedValue>)>;
}

#[proxy(
    interface = "org.bluez.obex.Transfer1",
    default_service = "org.bluez.obex"
)]
trait Transfer {
    fn cancel(&self) -> zbus::Result<()>;
    #[zbus(property)]
    fn name(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn size(&self) -> zbus::Result<u64>;
    #[zbus(property)]
    fn session(&self) -> zbus::Result<OwnedObjectPath>;
}

#[proxy(
    interface = "org.bluez.obex.Session1",
    default_service = "org.bluez.obex"
)]
trait Session {
    #[zbus(property)]
    fn destination(&self) -> zbus::Result<String>;
}

#[proxy(
    interface = "org.bluez.obex.AgentManager1",
    default_service = "org.bluez.obex",
    default_path = "/org/bluez/obex"
)]
trait AgentManager {
    fn register_agent(&self, agent: &ObjectPath<'_>) -> zbus::Result<()>;
}

/// How obexd is told no.
#[derive(Debug, DBusError)]
#[zbus(prefix = "org.bluez.obex.Error")]
pub enum Refused {
    #[zbus(error)]
    ZBus(zbus::Error),
    Rejected(String),
    Canceled(String),
}

/// A file someone is pushing here, which waits for an answer.
pub struct Push {
    bus: Connection,
    transfer: OwnedObjectPath,
    name: String,
    size: u64,
    peer: String,
    kind: Kind,
    /// Whether it comes with another that was accepted already: a phone
    /// sends several files one by one, and one yes is for them all.
    accepted: bool,
    /// Where it is to be written, or why not.
    answer: oneshot::Sender<Result<String, Refused>>,
    /// obexd has stopped waiting.
    gone: Arc<Notify>,
}

impl Push {
    /// Turns it down without asking anyone.
    pub fn refuse(self) {
        let _ = self
            .answer
            .send(Err(Refused::Rejected("nobody is there to ask".to_owned())));
    }
}

/// obexd's folder, which is the only place it will write.
fn folder() -> Option<PathBuf> {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache")))?;
    Some(cache.join("obexd"))
}

/// What changed about a transfer, from a signal, if it was about this one.
struct Change {
    status: Option<String>,
    transferred: Option<u64>,
}

fn change(message: &zbus::Message, path: &ObjectPath<'_>) -> Option<Change> {
    if message.header().path() != Some(path) {
        return None;
    }
    let body = message.body();
    let (_, changed, _) = body
        .deserialize::<(&str, HashMap<&str, Value<'_>>, Vec<&str>)>()
        .ok()?;
    Some(Change {
        status: match changed.get("Status") {
            Some(Value::Str(status)) => Some(status.to_string()),
            _ => None,
        },
        transferred: match changed.get("Transferred") {
            Some(Value::U64(transferred)) => Some(*transferred),
            _ => None,
        },
    })
}

/// Every change to any transfer. This has to be open before a transfer
/// starts, for a small file can be over before anyone could start looking.
async fn changes(bus: &Connection) -> zbus::Result<MessageStream> {
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(OBEX)?
        .interface("org.freedesktop.DBus.Properties")?
        .member("PropertiesChanged")?
        .arg(0, TRANSFER)?
        .build();
    MessageStream::for_match_rule(rule, bus, None).await
}

/// Follows one file from start to end.
async fn follow(
    bus: &Connection,
    path: &ObjectPath<'_>,
    size: u64,
    stream: &mut MessageStream,
    report: &mut Reporter,
    commands: &mut mpsc::Receiver<Command>,
) -> Result<(), Failure> {
    let mut seen = 0;
    loop {
        tokio::select! {
            message = stream.next() => {
                let message = message.ok_or_else(|| Failure::new("obexd has gone"))??;
                let Some(change) = change(&message, path) else {
                    continue;
                };
                if let Some(transferred) = change.transferred {
                    report.progress(transferred.saturating_sub(seen));
                    seen = seen.max(transferred);
                }
                match change.status.as_deref() {
                    Some("active") if report.transfer.state != State::Transferring => {
                        report.change(|transfer| transfer.state = State::Transferring);
                    }
                    Some("complete") => {
                        report.progress(size.saturating_sub(seen));
                        return Ok(());
                    }
                    Some("error") => {
                        return Err(Failure::new("the other device did not take it"));
                    }
                    _ => {}
                }
            }
            command = commands.recv() => match command {
                Some(Command::Accept) => {}
                _ => {
                    if let Ok(builder) = TransferProxy::builder(bus).path(path.to_owned())
                        && let Ok(transfer) = builder.build().await {
                            let _ = transfer.cancel().await;
                        }
                    return Err(Failure::Cancelled);
                }
            },
            () = sleep(SILENCE) => return Err(Failure::new("the other device stopped answering")),
        }
    }
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

async fn push_all(
    bus: &Connection,
    session: &ObjectPath<'_>,
    files: &[(PathBuf, u64)],
    report: &mut Reporter,
    commands: &mut mpsc::Receiver<Command>,
) -> Result<(), Failure> {
    let push = ObjectPushProxy::builder(bus)
        .path(session.to_owned())?
        .build()
        .await?;
    let mut stream = changes(bus).await?;
    for (file, size) in files {
        let path = file
            .to_str()
            .ok_or_else(|| Failure::new("a file name that is not text"))?;
        let (transfer, _) = push.send_file(path).await?;
        follow(
            bus,
            &transfer.as_ref(),
            *size,
            &mut stream,
            report,
            commands,
        )
        .await?;
        let name = name_of(file);
        report.change(|transfer| transfer.saved.push(name));
    }
    Ok(())
}

async fn offer(
    address: &str,
    files: &[PathBuf],
    report: &mut Reporter,
    commands: &mut mpsc::Receiver<Command>,
) -> Result<(), Failure> {
    let mut sized = Vec::new();
    for file in files {
        let about = tokio::fs::metadata(file).await?;
        if about.is_dir() {
            return Err(Failure::new(format!(
                "{} is a folder, which cannot be sent over Bluetooth",
                file.display()
            )));
        }
        if !about.is_file() {
            return Err(Failure::new(format!("{} is not a file", file.display())));
        }
        sized.push((file.clone(), about.len()));
    }
    report.change(|transfer| {
        transfer.total = sized.iter().map(|(_, size)| size).sum();
        transfer.files = files.iter().map(|file| name_of(file)).collect();
    });

    let bus = Connection::session().await?;
    let client = ClientProxy::new(&bus).await?;
    let args = HashMap::from([("Target", Value::from("opp"))]);
    let session = tokio::select! {
        session = client.create_session(address, args) => session?,
        // A session that is being made cannot be called back.
        _ = commands.recv() => return Err(Failure::Cancelled),
    };
    report.change(|transfer| transfer.state = State::Waiting);
    let end = push_all(&bus, &session.as_ref(), &sized, report, commands).await;
    let _ = client.remove_session(&session.as_ref()).await;
    end
}

/// Sends files to a paired device, one after the other.
pub async fn send(
    address: String,
    files: Vec<PathBuf>,
    mut report: Reporter,
    mut commands: mpsc::Receiver<Command>,
) {
    let (peer, kind) = super::peer(&address).await;
    report.transfer.peer = peer;
    report.transfer.kind = kind;
    report.transfer.bluetooth = true;
    report.announce();
    let end = offer(&address, &files, &mut report, &mut commands).await;
    report.finish(end);
}

async fn take(
    push: Push,
    directory: &Path,
    place: u64,
    report: &mut Reporter,
    commands: &mut mpsc::Receiver<Command>,
) -> Result<(), Failure> {
    let Push {
        bus,
        transfer,
        name,
        size,
        accepted,
        answer,
        gone,
        ..
    } = push;

    if !accepted {
        let decided = async {
            tokio::select! {
                command = commands.recv() => command,
                () = gone.notified() => None,
            }
        };
        match timeout(DECISION, decided).await {
            Ok(Some(Command::Accept)) => {}
            Ok(Some(_)) => {
                let _ = answer.send(Err(Refused::Rejected("the person said no".to_owned())));
                return Err(Failure::Rejected);
            }
            Ok(None) => return Err(Failure::new("the other device gave up")),
            Err(_) => {
                let _ = answer.send(Err(Refused::Canceled("nobody answered".to_owned())));
                return Err(Failure::new("nobody answered"));
            }
        }
    }

    let refuse = |answer: oneshot::Sender<Result<String, Refused>>, why: &str| {
        let _ = answer.send(Err(Refused::Rejected(why.to_owned())));
        Failure::new(why)
    };
    let Some(folder) = folder() else {
        return Err(refuse(answer, "there is nowhere to put it"));
    };
    let ready = async {
        tokio::fs::create_dir_all(&folder).await?;
        tokio::fs::create_dir_all(directory).await?;
        store::has_room(directory, size)
    };
    match ready.await {
        Ok(true) => {}
        Ok(false) => return Err(refuse(answer, "there is no room for it")),
        Err(_) => return Err(refuse(answer, "there is nowhere to put it")),
    }
    let mut stream = changes(&bus).await?;
    let arriving = folder.join(format!("oriel-share-{}-{place}", std::process::id()));
    let Some(written) = arriving.to_str().map(str::to_owned) else {
        return Err(refuse(answer, "there is nowhere to put it"));
    };
    if answer.send(Ok(written)).is_err() {
        return Err(Failure::new("the other device gave up"));
    }
    report.change(|transfer| transfer.state = State::Transferring);

    let end = follow(
        &bus,
        &transfer.as_ref(),
        size,
        &mut stream,
        report,
        commands,
    )
    .await;
    if let Err(failure) = end {
        let _ = tokio::fs::remove_file(&arriving).await;
        return Err(failure);
    }
    let saved = store::claim(&arriving, directory, &name).await?;
    report.change(|transfer| transfer.saved.push(saved.display().to_string()));
    Ok(())
}

/// Takes a file, once someone has said so.
pub async fn receive(
    push: Push,
    directory: PathBuf,
    mut report: Reporter,
    mut commands: mpsc::Receiver<Command>,
) {
    report.transfer.peer = push.peer.clone();
    report.transfer.kind = push.kind;
    report.transfer.bluetooth = true;
    report.transfer.total = push.size;
    report.transfer.files = vec![store::safe_name(&push.name)];
    report.transfer.state = if push.accepted {
        State::Transferring
    } else {
        State::Waiting
    };
    report.announce();
    let place = report.transfer.id;
    let end = take(push, &directory, place, &mut report, &mut commands).await;
    report.finish(end);
}

struct Agent {
    bus: Connection,
    told: mpsc::UnboundedSender<Told>,
    /// The connection of the last file that was accepted.
    accepted: Arc<Mutex<Option<OwnedObjectPath>>>,
    gone: Arc<Notify>,
}

impl Agent {
    async fn push(
        &self,
        path: OwnedObjectPath,
    ) -> zbus::Result<(
        Push,
        oneshot::Receiver<Result<String, Refused>>,
        OwnedObjectPath,
    )> {
        let transfer = TransferProxy::builder(&self.bus)
            .path(path.clone())?
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        let session = transfer.session().await?;
        let address = SessionProxy::builder(&self.bus)
            .path(session.clone())?
            .cache_properties(CacheProperties::No)
            .build()
            .await?
            .destination()
            .await?;
        let (peer, kind) = super::peer(&address).await;
        let accepted = self
            .accepted
            .lock()
            .expect("nothing panics holding this")
            .as_ref()
            == Some(&session);
        let (answer, answered) = oneshot::channel();
        let push = Push {
            bus: self.bus.clone(),
            transfer: path,
            name: transfer.name().await.unwrap_or_default(),
            size: transfer.size().await.unwrap_or(0),
            peer,
            kind,
            accepted,
            answer,
            gone: self.gone.clone(),
        };
        Ok((push, answered, session))
    }
}

#[interface(name = "org.bluez.obex.Agent1")]
impl Agent {
    /// obexd has let go of this agent, which it may do when it stops.
    fn release(&self) {}

    async fn authorize_push(&self, transfer: OwnedObjectPath) -> Result<String, Refused> {
        let (push, answered, session) = self.push(transfer).await?;
        let _ = self.told.send(Told::Push(push));
        match answered.await {
            Ok(Ok(place)) => {
                *self.accepted.lock().expect("nothing panics holding this") = Some(session);
                Ok(place)
            }
            Ok(Err(refused)) => Err(refused),
            Err(_) => Err(Refused::Canceled("nobody can answer now".to_owned())),
        }
    }

    fn cancel(&self) {
        self.gone.notify_waiters();
    }
}

/// Puts the agent on the bus, and tells obexd of it every time it starts.
/// Asking starts obexd if it can be started, which is what makes this
/// device offer to take files at all.
pub async fn run(told: mpsc::UnboundedSender<Told>) -> zbus::Result<()> {
    let bus = Connection::session().await?;
    let agent = Agent {
        bus: bus.clone(),
        told,
        accepted: Arc::default(),
        gone: Arc::default(),
    };
    bus.object_server().at(PATH, agent).await?;

    let names = DBusProxy::new(&bus).await?;
    let mut owners = names
        .receive_name_owner_changed_with_args(&[(0, OBEX)])
        .await?;
    let path = ObjectPath::try_from(PATH).expect("the path is a path");
    loop {
        let manager = AgentManagerProxy::new(&bus).await?;
        // Asking may be what started it, and its coming up then brings
        // this here a second time.
        if let Err(error) = manager.register_agent(&path).await
            && !error.to_string().contains("AlreadyExists")
        {
            eprintln!("oriel-share: taking files over Bluetooth: {error}");
        }
        loop {
            let Some(change) = owners.next().await else {
                return Ok(());
            };
            if change.args()?.new_owner().is_some() {
                break;
            }
        }
    }
}
