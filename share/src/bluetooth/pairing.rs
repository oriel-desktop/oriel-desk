//! The pairing agent: what BlueZ asks when two devices are joined, either
//! because the person pressed one in the list or because another device
//! wants to pair with this one. It can show numbers and take them, which
//! lets BlueZ pick whatever is safest that the other device can do.
//!
//! Each thing asked becomes a [`Question`] for the interface. BlueZ also
//! comes here when a paired device that is not trusted wants to use
//! something, and the answer to that goes the same way.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::StreamExt;
use serde::Serialize;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;
use zbus::fdo::DBusProxy;
use zbus::zvariant::{ObjectPath, OwnedObjectPath};
use zbus::{Connection, DBusError, interface, proxy};

use super::{BLUEZ, DeviceProxy, Told};

const PATH: &str = "/moe/oriel/share/agent";
/// What this agent can do: show numbers and have them typed.
const CAPABILITY: &str = "KeyboardDisplay";
/// How long a person has to answer. BlueZ gives up by itself not long
/// after, and its `Cancel` then says so.
const ANSWER: Duration = Duration::from_secs(60);

#[proxy(
    interface = "org.bluez.AgentManager1",
    default_service = "org.bluez",
    default_path = "/org/bluez"
)]
trait AgentManager {
    fn register_agent(&self, agent: &ObjectPath<'_>, capability: &str) -> zbus::Result<()>;
    fn request_default_agent(&self, agent: &ObjectPath<'_>) -> zbus::Result<()>;
}

/// Something for a person to answer, or only to look at.
#[derive(Clone, Debug, Serialize)]
pub struct Question {
    pub id: u64,
    /// `pin` and `passkey` want something typed; `confirm` wants `value`
    /// compared with the other screen; `allow` wants a yes to pairing and
    /// `service` a yes to a paired device using something; `show-pin` and
    /// `show-passkey` are for `value` to be typed on the other device.
    pub kind: &'static str,
    pub device: String,
    pub name: String,
    pub value: Option<String>,
    /// For `service`, the UUID of what it wants.
    pub service: Option<String>,
}

/// BlueZ's ways of saying no.
#[derive(Debug, DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum Refused {
    #[zbus(error)]
    ZBus(zbus::Error),
    Rejected(String),
    Canceled(String),
}

fn rejected() -> Refused {
    Refused::Rejected("the person said no".to_owned())
}

/// A six-figure passkey as it should look, leading zeros included.
fn figures(passkey: u32) -> String {
    format!("{passkey:06}")
}

/// A passkey as typed, if it is one.
fn passkey(typed: &str) -> Option<u32> {
    typed.parse().ok().filter(|key| *key <= 999_999)
}

/// A PIN as typed, if BlueZ would take it.
fn is_pin(typed: &str) -> bool {
    (1..=16).contains(&typed.len())
}

struct Agent {
    bus: Connection,
    told: mpsc::UnboundedSender<Told>,
    next: AtomicU64,
}

impl Agent {
    async fn device(&self, path: &ObjectPath<'_>) -> zbus::Result<DeviceProxy<'static>> {
        DeviceProxy::builder(&self.bus)
            .path(path.to_owned())?
            .build()
            .await
    }

    async fn question(
        &self,
        device: &ObjectPath<'_>,
        kind: &'static str,
        value: Option<String>,
        service: Option<String>,
    ) -> zbus::Result<(Question, oneshot::Receiver<Option<String>>)> {
        let proxy = self.device(device).await?;
        let question = Question {
            id: self.next.fetch_add(1, Ordering::Relaxed),
            kind,
            device: proxy.address().await?,
            name: proxy.alias().await.unwrap_or_default(),
            value,
            service,
        };
        let (answer, answered) = oneshot::channel();
        // It is gone only if the service is going down.
        let _ = self.told.send(Told::Question(question.clone(), answer));
        Ok((question, answered))
    }

    /// Asks, and waits for the answer.
    async fn ask(
        &self,
        device: &ObjectPath<'_>,
        kind: &'static str,
        value: Option<String>,
        service: Option<String>,
    ) -> Result<String, Refused> {
        let (question, answered) = self.question(device, kind, value, service).await?;
        match timeout(ANSWER, answered).await {
            Ok(Ok(Some(answer))) => Ok(answer),
            Ok(Ok(None)) => Err(rejected()),
            Ok(Err(_)) => Err(Refused::Canceled("nobody can answer now".to_owned())),
            Err(_) => {
                let _ = self.told.send(Told::Settled(question.id));
                Err(Refused::Canceled("nobody answered".to_owned()))
            }
        }
    }

    /// Shows a number until the device is paired, the while runs out or
    /// the person gives up, which also stops the pairing.
    async fn show(&self, device: &ObjectPath<'_>, kind: &'static str, value: String) {
        let Ok((question, answered)) = self.question(device, kind, Some(value), None).await else {
            return;
        };
        let Ok(proxy) = self.device(device).await else {
            return;
        };
        let told = self.told.clone();
        tokio::spawn(async move {
            let mut changes = proxy.receive_paired_changed().await;
            let paired = async {
                while let Some(change) = changes.next().await {
                    if change.get().await.unwrap_or(false) {
                        break;
                    }
                }
            };
            tokio::select! {
                _ = timeout(ANSWER, paired) => {}
                Ok(_) = answered => {
                    let _ = proxy.cancel_pairing().await;
                }
            }
            let _ = told.send(Told::Settled(question.id));
        });
    }
}

#[interface(name = "org.bluez.Agent1")]
impl Agent {
    /// BlueZ has let go of this agent, which it may do when it stops.
    fn release(&self) {}

    async fn request_pin_code(&self, device: OwnedObjectPath) -> Result<String, Refused> {
        let typed = self.ask(&device, "pin", None, None).await?;
        is_pin(&typed).then_some(typed).ok_or_else(rejected)
    }

    async fn display_pin_code(&self, device: OwnedObjectPath, pin: String) {
        self.show(&device, "show-pin", pin).await;
    }

    async fn request_passkey(&self, device: OwnedObjectPath) -> Result<u32, Refused> {
        let typed = self.ask(&device, "passkey", None, None).await?;
        passkey(&typed).ok_or_else(rejected)
    }

    /// Comes again with every key pressed on the other device; the first
    /// time is the one to show.
    async fn display_passkey(&self, device: OwnedObjectPath, passkey: u32, entered: u16) {
        if entered == 0 {
            self.show(&device, "show-passkey", figures(passkey)).await;
        }
    }

    async fn request_confirmation(
        &self,
        device: OwnedObjectPath,
        passkey: u32,
    ) -> Result<(), Refused> {
        let value = Some(figures(passkey));
        self.ask(&device, "confirm", value, None).await.map(drop)
    }

    async fn request_authorization(&self, device: OwnedObjectPath) -> Result<(), Refused> {
        self.ask(&device, "allow", None, None).await.map(drop)
    }

    async fn authorize_service(
        &self,
        device: OwnedObjectPath,
        uuid: String,
    ) -> Result<(), Refused> {
        self.ask(&device, "service", None, Some(uuid))
            .await
            .map(drop)
    }

    fn cancel(&self) {
        let _ = self.told.send(Told::Cancelled);
    }
}

async fn register(bus: &Connection) -> zbus::Result<()> {
    let path = ObjectPath::try_from(PATH).expect("the path is a path");
    let manager = AgentManagerProxy::new(bus).await?;
    manager.register_agent(&path, CAPABILITY).await?;
    manager.request_default_agent(&path).await
}

/// Puts the agent on the bus, and tells BlueZ of it every time BlueZ
/// starts. BlueZ forgets it along with this connection.
pub async fn run(told: mpsc::UnboundedSender<Told>) -> zbus::Result<()> {
    let bus = Connection::system().await?;
    let agent = Agent {
        bus: bus.clone(),
        told,
        next: AtomicU64::new(1),
    };
    bus.object_server().at(PATH, agent).await?;

    let names = DBusProxy::new(&bus).await?;
    let mut owners = names
        .receive_name_owner_changed_with_args(&[(0, BLUEZ)])
        .await?;
    loop {
        if let Err(error) = register(&bus).await {
            eprintln!("oriel-share: registering to pair: {error}");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passkeys_keep_their_leading_zeros() {
        assert_eq!(figures(42), "000042");
        assert_eq!(figures(999_999), "999999");
    }

    #[test]
    fn only_six_figures_are_a_passkey() {
        assert_eq!(passkey("000042"), Some(42));
        assert_eq!(passkey("1000000"), None);
        assert_eq!(passkey("12a"), None);
        assert_eq!(passkey(""), None);
    }

    #[test]
    fn a_pin_is_one_to_sixteen_bytes() {
        assert!(is_pin("0000"));
        assert!(!is_pin(""));
        assert!(!is_pin("12345678901234567"));
    }
}
