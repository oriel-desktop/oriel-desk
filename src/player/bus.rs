//! The players on the session bus, on a thread of its own with tokio's
//! runtime on it (zbus): every name under `org.mpris.MediaPlayer2.`, its
//! properties read again whenever it says one changed or that it moved
//! on in the track (`Seeked`), and dropped when its name goes. What is
//! heard goes to the UI thread as `News`; what the user does comes back
//! as `Ask`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::mpsc;
use zbus::fdo::DBusProxy;
use zbus::message::Type as MessageType;
use zbus::names::BusName;
use zbus::zvariant::OwnedValue;
use zbus::{Connection, MatchRule, Message, MessageStream};

use super::Player;

const PREFIX: &str = "org.mpris.MediaPlayer2.";
const PATH: &str = "/org/mpris/MediaPlayer2";
const ROOT: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// How long a player is waited for; one that does not answer is left as
/// it was.
const WAIT: Duration = Duration::from_secs(3);

/// What the bus's thread tells.
pub enum News {
    Player(Player),
    Gone(String),
    /// How far along a player is, in seconds, as asked.
    Position(String, f64),
}

/// What the user does, for the bus's thread to pass on.
pub enum Ask {
    /// A method of the player's with nothing to send (`PlayPause`…).
    Call(String, &'static str),
    /// How far along it is, which players say only when asked.
    Position(String),
}

/// Starts the thread; `post` takes what it hears to the UI thread.
pub fn start(post: impl Fn(News) + Send + 'static) -> mpsc::UnboundedSender<Ask> {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("players".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime for the players");
            if let Err(e) = runtime.block_on(run(rx, &post)) {
                log::warn!("the players: {e}");
            }
        })
        .expect("a thread for the players");
    tx
}

struct Players<'a> {
    bus: Connection,
    dbus: DBusProxy<'a>,
    /// Each player's name, by who has it on the bus.
    owners: HashMap<String, String>,
    post: &'a dyn Fn(News),
}

async fn run(mut asks: mpsc::UnboundedReceiver<Ask>, post: &dyn Fn(News)) -> zbus::Result<()> {
    let bus = Connection::session().await?;
    let dbus = DBusProxy::new(&bus).await?;
    let mut owners = dbus.receive_name_owner_changed().await?;
    let signals = |interface: &'static str, member: &'static str| {
        MatchRule::builder()
            .msg_type(MessageType::Signal)
            .interface(interface)?
            .member(member)?
            .path(PATH)
            .map(|b| b.build())
    };
    let mut changes =
        MessageStream::for_match_rule(signals(PROPERTIES, "PropertiesChanged")?, &bus, None)
            .await?;
    let mut seeks = MessageStream::for_match_rule(signals(PLAYER, "Seeked")?, &bus, None).await?;
    let mut p = Players {
        bus,
        dbus,
        owners: HashMap::new(),
        post,
    };
    for name in p.dbus.list_names().await? {
        if wanted(name.as_str()) {
            p.add(name.as_str()).await;
        }
    }
    loop {
        tokio::select! {
            ask = asks.recv() => match ask {
                Some(ask) => p.ask(ask).await,
                None => return Ok(()),
            },
            Some(Ok(m)) = changes.next() => p.changed(&m).await,
            Some(Ok(m)) = seeks.next() => p.changed(&m).await,
            Some(change) = owners.next() => {
                let Ok(args) = change.args() else { continue };
                let name = args.name().to_string();
                if !wanted(&name) {
                    continue;
                }
                p.owners.retain(|_, n| *n != name);
                match args.new_owner().as_ref() {
                    Some(_) => p.add(&name).await,
                    None => (p.post)(News::Gone(name)),
                }
            }
        }
    }
}

/// A player's name; playerctld's is not one, being only another way to
/// the others.
fn wanted(name: &str) -> bool {
    name.starts_with(PREFIX) && name != "org.mpris.MediaPlayer2.playerctld"
}

impl Players<'_> {
    async fn call<B>(&self, to: &str, interface: &str, method: &str, body: &B) -> Option<Message>
    where
        B: serde::ser::Serialize + zbus::zvariant::DynamicType,
    {
        let call = self
            .bus
            .call_method(Some(to), PATH, Some(interface), method, body);
        match tokio::time::timeout(WAIT, call).await {
            Ok(Ok(m)) => Some(m),
            Ok(Err(e)) => {
                log::debug!("the players: {to} {method}: {e}");
                None
            }
            Err(_) => {
                log::debug!("the players: {to} {method}: no answer");
                None
            }
        }
    }

    async fn properties(&self, name: &str, interface: &str) -> HashMap<String, OwnedValue> {
        self.call(name, PROPERTIES, "GetAll", &(interface,))
            .await
            .and_then(|m| m.body().deserialize().ok())
            .unwrap_or_default()
    }

    /// Reads a player afresh and tells of it.
    async fn read(&self, name: &str) {
        let root = self.properties(name, ROOT).await;
        let player = self.properties(name, PLAYER).await;
        (self.post)(News::Player(player_of(name, &root, &player)));
    }

    async fn add(&mut self, name: &str) {
        let Ok(bus_name) = BusName::try_from(name) else {
            return;
        };
        let Ok(owner) = self.dbus.get_name_owner(bus_name).await else {
            return;
        };
        self.owners.insert(owner.to_string(), name.to_owned());
        self.read(name).await;
    }

    /// One of them said something changed.
    async fn changed(&self, m: &Message) {
        let header = m.header();
        let Some(sender) = header.sender() else {
            return;
        };
        if let Some(name) = self.owners.get(sender.as_str()) {
            self.read(name).await;
        }
    }

    async fn ask(&self, ask: Ask) {
        match ask {
            Ask::Call(name, method) => {
                let _ = self.call(&name, PLAYER, method, &()).await;
            }
            Ask::Position(name) => {
                let at = self
                    .call(&name, PROPERTIES, "Get", &(PLAYER, "Position"))
                    .await
                    .and_then(|m| m.body().deserialize::<OwnedValue>().ok())
                    .and_then(|v| i64::try_from(v).ok());
                if let Some(at) = at {
                    (self.post)(News::Position(name, at as f64 / 1e6));
                }
            }
        }
    }
}

fn get<T: TryFrom<OwnedValue>>(props: &HashMap<String, OwnedValue>, key: &str) -> Option<T> {
    T::try_from(props.get(key)?.try_clone().ok()?).ok()
}

fn player_of(
    name: &str,
    root: &HashMap<String, OwnedValue>,
    player: &HashMap<String, OwnedValue>,
) -> Player {
    let meta: HashMap<String, OwnedValue> = get(player, "Metadata").unwrap_or_default();
    let flag = |key: &str| get::<bool>(player, key).unwrap_or(false);
    // Microseconds, as a signed number or, from some, an unsigned one.
    let length = get::<i64>(&meta, "mpris:length")
        .or_else(|| get::<u64>(&meta, "mpris:length").map(|l| l as i64))
        .unwrap_or(0);
    Player {
        name: name.to_owned(),
        identity: get(root, "Identity")
            .unwrap_or_else(|| name.trim_start_matches(PREFIX).to_owned()),
        playing: get::<String>(player, "PlaybackStatus").as_deref() == Some("Playing"),
        title: get(&meta, "xesam:title").unwrap_or_default(),
        artist: get::<Vec<String>>(&meta, "xesam:artist")
            .unwrap_or_default()
            .join(", "),
        art: get::<String>(&meta, "mpris:artUrl").and_then(|u| local(&u)),
        length: length as f64 / 1e6,
        position: get::<i64>(player, "Position").unwrap_or(0) as f64 / 1e6,
        can_control: flag("CanControl"),
        can_play: flag("CanPlay"),
        can_pause: flag("CanPause"),
        can_next: flag("CanGoNext"),
        can_previous: flag("CanGoPrevious"),
    }
}

/// The file a `file://` address is of, its `%` escapes undone; an address
/// on the web is not fetched.
fn local(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(b) = rest
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(b);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    use std::os::unix::ffi::OsStringExt;
    Some(PathBuf::from(std::ffi::OsString::from_vec(out)))
}

#[cfg(test)]
mod tests {
    use super::local;
    use std::path::PathBuf;

    #[test]
    fn addresses() {
        assert_eq!(
            local("file:///tmp/a%20b/c%E4%B8%AD.png"),
            Some(PathBuf::from("/tmp/a b/c中.png"))
        );
        assert_eq!(local("https://example.com/a.png"), None);
    }
}
