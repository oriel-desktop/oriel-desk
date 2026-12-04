//! The tray on the session bus, on a thread of its own: the
//! StatusNotifierWatcher, when nobody else is; the host, which hears from
//! the watcher which items there are; each item's properties, read again
//! whenever it says one changed; and its menu over DBusMenu.
//!
//! Whoever is the watcher, this is a host of it: while another program
//! has the watcher's name, the items are asked of that one,
//! and when it goes this takes the name, and the items, which follow the
//! name, register again here. What is heard goes to the UI thread as
//! `News`; what the user does comes back as `Ask`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::mpsc;
use zbus::fdo::{DBusProxy, RequestNameFlags};
use zbus::message::{Header, Type as MessageType};
use zbus::names::BusName;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedValue, Value};
use zbus::{Connection, MatchRule, Message, MessageStream, interface};

use super::{Ask, Entry, Icon, Item, News};
use crate::parts::Mark;
use crate::systemd;

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const MENU: &str = "com.canonical.dbusmenu";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// How long an item is waited for; one that does not answer is left out.
const WAIT: Duration = Duration::from_secs(3);
/// The size of picture an item's pixels are chosen for (an icon of
/// twenty pixels at a scale of two).
const PIXELS: i32 = 40;

/// Starts the thread; `post` takes what it hears to the UI thread.
pub fn start(post: impl Fn(News) + Send + Sync + 'static) -> mpsc::UnboundedSender<Ask> {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("tray".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime for the tray");
            if let Err(e) = runtime.block_on(run(rx, Arc::new(post))) {
                log::warn!("the tray: {e}");
                // The desk is not to be waited for over a tray it has not.
                systemd::tell("READY=1");
            }
        })
        .expect("a thread for the tray");
    tx
}

/// The items registered, as the watcher keeps them: `service/path`.
#[derive(Clone, Default)]
struct Registered(Arc<Mutex<Vec<String>>>);

impl Registered {
    fn list(&self) -> Vec<String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// `org.kde.StatusNotifierWatcher`, served while this has its name.
struct Watcher(Registered);

#[interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    async fn register_status_notifier_item(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        service: String,
    ) {
        // An item gives its name, or only its path (as Ayatana's do),
        // and is then known by who sent it.
        let entry = if service.starts_with('/') {
            let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
            format!("{sender}{service}")
        } else {
            format!("{service}/StatusNotifierItem")
        };
        let new = {
            let mut items = self.0.0.lock().unwrap_or_else(|e| e.into_inner());
            let new = !items.contains(&entry);
            if new {
                items.push(entry.clone());
            }
            new
        };
        if new {
            let _ = Self::status_notifier_item_registered(&emitter, &entry).await;
            let _ = self
                .registered_status_notifier_items_changed(&emitter)
                .await;
        }
    }

    async fn register_status_notifier_host(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        _service: String,
    ) {
        let _ = Self::status_notifier_host_registered(&emitter).await;
    }

    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.0.list()
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }

    #[zbus(signal)]
    async fn status_notifier_item_registered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_item_unregistered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_registered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// An item as this host knows it.
struct Known {
    /// What it registered as (a name, unique or well-known).
    service: String,
    /// Who it is on the bus, which its signals come from.
    unique: String,
    path: String,
    menu: Option<String>,
}

/// `service/path` as the watcher says it, or a name alone.
fn split(entry: &str) -> (String, String) {
    match entry.find('/') {
        Some(at) => (entry[..at].to_owned(), entry[at..].to_owned()),
        None => (entry.to_owned(), "/StatusNotifierItem".to_owned()),
    }
}

type Post = Arc<dyn Fn(News) + Send + Sync>;

struct Host {
    bus: Connection,
    dbus: DBusProxy<'static>,
    name: String,
    registered: Registered,
    known: HashMap<String, Known>,
    post: Post,
}

async fn run(mut asks: mpsc::UnboundedReceiver<Ask>, post: Post) -> zbus::Result<()> {
    let bus = Connection::session().await?;
    let registered = Registered::default();
    bus.object_server()
        .at(WATCHER_PATH, Watcher(registered.clone()))
        .await?;
    let name = format!("org.kde.StatusNotifierHost-{}-1", std::process::id());
    bus.request_name(name.as_str()).await?;
    let dbus = DBusProxy::new(&bus).await?;
    let mut owners = dbus.receive_name_owner_changed().await?;
    let signals = |interface: &'static str| {
        MatchRule::builder()
            .msg_type(MessageType::Signal)
            .interface(interface)
            .map(|b| b.build())
    };
    let mut of_items = MessageStream::for_match_rule(signals(ITEM)?, &bus, None).await?;
    let mut of_menus = MessageStream::for_match_rule(signals(MENU)?, &bus, None).await?;
    let mut of_watcher = MessageStream::for_match_rule(signals(WATCHER)?, &bus, None).await?;
    let mut host = Host {
        bus,
        dbus,
        name,
        registered,
        known: HashMap::new(),
        post,
    };
    host.take_watcher().await;
    // Whatever starts now finds a tray.
    systemd::tell("READY=1");
    host.join().await;
    loop {
        tokio::select! {
            ask = asks.recv() => match ask {
                Some(ask) => host.ask(ask),
                None => return Ok(()),
            },
            Some(Ok(m)) = of_items.next() => host.item_signal(&m).await,
            Some(Ok(m)) = of_menus.next() => host.menu_signal(&m),
            Some(Ok(m)) = of_watcher.next() => host.watcher_signal(&m).await,
            Some(change) = owners.next() => {
                let Ok(args) = change.args() else { continue };
                let name = args.name().to_string();
                let old = args.old_owner().as_ref().map(|o| o.to_string());
                let new = args.new_owner().as_ref().map(|o| o.to_string());
                host.owner_changed(&name, old, new).await;
            }
        }
    }
}

impl Host {
    /// Takes the watcher's name if nobody has it.
    async fn take_watcher(&self) {
        let flags = RequestNameFlags::DoNotQueue.into();
        match self.bus.request_name_with_flags(WATCHER, flags).await {
            Ok(zbus::fdo::RequestNameReply::PrimaryOwner) => log::info!("the tray: watching"),
            _ => log::info!("the tray: another is the watcher"),
        }
    }

    /// Registers as a host with whoever is the watcher, and takes the
    /// items it has.
    async fn join(&mut self) {
        let host = self.name.clone();
        let _ = self
            .call(
                WATCHER,
                WATCHER_PATH,
                WATCHER,
                "RegisterStatusNotifierHost",
                &(host,),
            )
            .await;
        let items = self
            .call(
                WATCHER,
                WATCHER_PATH,
                PROPERTIES,
                "Get",
                &(WATCHER, "RegisteredStatusNotifierItems"),
            )
            .await
            .and_then(|m| m.body().deserialize::<OwnedValue>().ok())
            .and_then(|v| Vec::<String>::try_from(v).ok())
            .unwrap_or_default();
        for entry in items {
            self.add(&entry).await;
        }
    }

    async fn call<B>(
        &self,
        to: &str,
        path: &str,
        interface: &str,
        method: &str,
        body: &B,
    ) -> Option<Message>
    where
        B: serde::ser::Serialize + zbus::zvariant::DynamicType,
    {
        let call = self
            .bus
            .call_method(Some(to), path, Some(interface), method, body);
        match tokio::time::timeout(WAIT, call).await {
            Ok(Ok(m)) => Some(m),
            Ok(Err(e)) => {
                log::debug!("the tray: {to}{path} {method}: {e}");
                None
            }
            Err(_) => {
                log::debug!("the tray: {to}{path} {method}: no answer");
                None
            }
        }
    }

    async fn add(&mut self, entry: &str) {
        let (service, path) = split(entry);
        let unique = if service.starts_with(':') {
            service.clone()
        } else {
            let Ok(name) = BusName::try_from(service.as_str()) else {
                return;
            };
            match self.dbus.get_name_owner(name).await {
                Ok(owner) => owner.to_string(),
                Err(_) => return,
            }
        };
        let key = format!("{unique}{path}");
        if self.known.contains_key(&key) {
            return;
        }
        self.known.insert(
            key.clone(),
            Known {
                service,
                unique,
                path,
                menu: None,
            },
        );
        if !self.refresh(&key).await {
            self.known.remove(&key);
        }
    }

    fn remove(&mut self, gone: impl Fn(&Known) -> bool) {
        let keys: Vec<String> = self
            .known
            .iter()
            .filter(|(_, k)| gone(k))
            .map(|(key, _)| key.clone())
            .collect();
        for key in keys {
            self.known.remove(&key);
            (self.post)(News::Gone(key));
        }
    }

    /// Reads an item's properties again and tells of it; false if it did
    /// not answer.
    async fn refresh(&mut self, key: &str) -> bool {
        let Some(k) = self.known.get(key) else {
            return false;
        };
        let (unique, path) = (k.unique.clone(), k.path.clone());
        let Some(props) = self
            .call(&unique, &path, PROPERTIES, "GetAll", &(ITEM,))
            .await
            .and_then(|m| m.body().deserialize::<HashMap<String, OwnedValue>>().ok())
        else {
            return false;
        };
        let (item, menu) = item(key, &props);
        if let Some(k) = self.known.get_mut(key) {
            k.menu = menu;
        }
        (self.post)(News::Item(item));
        true
    }

    async fn item_signal(&mut self, m: &Message) {
        let header = m.header();
        let (Some(sender), Some(path)) = (header.sender(), header.path()) else {
            return;
        };
        let key = format!("{sender}{path}");
        if self.known.contains_key(&key) {
            self.refresh(&key).await;
        }
    }

    fn menu_signal(&self, m: &Message) {
        let header = m.header();
        let (Some(sender), Some(path)) = (header.sender(), header.path()) else {
            return;
        };
        let (sender, path) = (sender.as_str(), path.as_str());
        for (key, k) in &self.known {
            if k.unique == sender && k.menu.as_deref() == Some(path) {
                (self.post)(News::Menu(key.clone()));
            }
        }
    }

    async fn watcher_signal(&mut self, m: &Message) {
        let header = m.header();
        let Some(member) = header.member() else {
            return;
        };
        match member.as_str() {
            "StatusNotifierItemRegistered" => {
                if let Ok(entry) = m.body().deserialize::<String>() {
                    self.add(&entry).await;
                }
            }
            "StatusNotifierItemUnregistered" => {
                if let Ok(entry) = m.body().deserialize::<String>() {
                    let (service, path) = split(&entry);
                    self.remove(|k| {
                        (k.service == service || k.unique == service) && k.path == path
                    });
                }
            }
            _ => {}
        }
    }

    async fn owner_changed(&mut self, name: &str, old: Option<String>, new: Option<String>) {
        if new.is_none()
            && let Some(old) = &old
        {
            // An item's program went: its items go, and, if this is the
            // watcher, it says so.
            self.remove(|k| &k.unique == old || k.service == name);
            let gone: Vec<String> = {
                let mut items = self.registered.0.lock().unwrap_or_else(|e| e.into_inner());
                let (gone, kept) = items.drain(..).partition(|e| {
                    let (service, _) = split(e);
                    service == *old || service == name
                });
                *items = kept;
                gone
            };
            if !gone.is_empty()
                && let Ok(emitter) = SignalEmitter::new(&self.bus, WATCHER_PATH)
            {
                for entry in &gone {
                    let _ = Watcher::status_notifier_item_unregistered(&emitter, entry).await;
                }
            }
        }
        if name == WATCHER {
            match new {
                // The watcher went: this one takes its place.
                None => self.take_watcher().await,
                // Another (or this) is the watcher now: what it has.
                Some(_) => self.join().await,
            }
        }
    }

    /// What the user did, sent on without waiting for it.
    fn ask(&self, ask: Ask) {
        let key = match &ask {
            Ask::Activate(k) | Ask::Secondary(k) | Ask::Context(k) => k,
            Ask::Scroll { key, .. } | Ask::Layout { key, .. } => key,
            Ask::Opened { key, .. } | Ask::Clicked { key, .. } => key,
        };
        let Some(k) = self.known.get(key) else { return };
        let (bus, unique, path, menu) = (
            self.bus.clone(),
            k.unique.clone(),
            k.path.clone(),
            k.menu.clone(),
        );
        let post = self.post.clone();
        let key = key.clone();
        tokio::spawn(async move {
            let item = |method: &'static str| {
                let (bus, unique, path) = (bus.clone(), unique.clone(), path.clone());
                async move {
                    let _ = bus
                        .call_method(
                            Some(unique.as_str()),
                            path.as_str(),
                            Some(ITEM),
                            method,
                            &(0i32, 0i32),
                        )
                        .await;
                }
            };
            let menu_call =
                |method: &'static str, body: (i32, &'static str, Value<'static>, u32)| {
                    let (bus, unique, menu) = (bus.clone(), unique.clone(), menu.clone());
                    async move {
                        let Some(menu) = menu else { return };
                        let _ = bus
                            .call_method(
                                Some(unique.as_str()),
                                menu.as_str(),
                                Some(MENU),
                                method,
                                &body,
                            )
                            .await;
                    }
                };
            match ask {
                Ask::Activate(_) => item("Activate").await,
                Ask::Secondary(_) => item("SecondaryActivate").await,
                Ask::Context(_) => item("ContextMenu").await,
                Ask::Scroll { delta, .. } => {
                    let _ = bus
                        .call_method(
                            Some(unique.as_str()),
                            path.as_str(),
                            Some(ITEM),
                            "Scroll",
                            &(delta, "vertical"),
                        )
                        .await;
                }
                Ask::Clicked { id, .. } => {
                    menu_call("Event", (id, "clicked", Value::from(0i32), 0)).await
                }
                Ask::Opened { id, .. } => {
                    let Some(menu) = &menu else { return };
                    let wants = bus
                        .call_method(
                            Some(unique.as_str()),
                            menu.as_str(),
                            Some(MENU),
                            "AboutToShow",
                            &(id,),
                        )
                        .await
                        .ok()
                        .and_then(|m| m.body().deserialize::<bool>().ok());
                    if wants == Some(true) {
                        post(News::Menu(key));
                    }
                }
                Ask::Layout { asked, .. } => {
                    let Some(menu) = &menu else {
                        post(News::Layout {
                            asked,
                            entries: Vec::new(),
                        });
                        return;
                    };
                    let (to, at) = (Some(unique.as_str()), menu.as_str());
                    // Some build the menu only when told it is to show.
                    let shown = bus.call_method(to, at, Some(MENU), "AboutToShow", &(0i32,));
                    let _ = tokio::time::timeout(WAIT, shown).await;
                    let whole = (0i32, -1i32, Vec::<&str>::new());
                    let layout = bus.call_method(to, at, Some(MENU), "GetLayout", &whole);
                    let entries = tokio::time::timeout(WAIT, layout)
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .and_then(|m| {
                            m.body()
                                .deserialize::<(u32, (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>))>()
                                .ok()
                        })
                        .map(|(_, (_, _, children))| children.iter().filter_map(|c| entry(c)).collect())
                        .unwrap_or_default();
                    post(News::Layout { asked, entries });
                }
            }
        });
    }
}

fn text_of(v: &Value) -> Option<String> {
    match unwrap(v) {
        Value::Str(s) => Some(s.to_string()),
        Value::ObjectPath(p) => Some(p.to_string()),
        _ => None,
    }
}

/// What a variant holds, however many times it is wrapped.
fn unwrap<'a>(mut v: &'a Value<'a>) -> &'a Value<'a> {
    while let Value::Value(inner) = v {
        v = inner;
    }
    v
}

/// An item's properties as the tray shows it, and the path of its menu.
fn item(key: &str, props: &HashMap<String, OwnedValue>) -> (Item, Option<String>) {
    let get = |name: &str| props.get(name).map(|v| &**v);
    let text = |name: &str| get(name).and_then(text_of).filter(|s| !s.is_empty());
    let status = text("Status").unwrap_or_default();
    let theme = text("IconThemePath");
    let named = |name: &str| {
        text(name).map(|name| Icon::Named {
            name,
            theme: theme.clone(),
        })
    };
    let pixels = |name: &str| get(name).and_then(pixmap);
    let calling = status == "NeedsAttention";
    let icon = calling
        .then(|| named("AttentionIconName").or_else(|| pixels("AttentionIconPixmap")))
        .flatten()
        .or_else(|| named("IconName"))
        .or_else(|| pixels("IconPixmap"))
        .unwrap_or(Icon::None);
    // The tool tip's title, else the item's own.
    let tip = get("ToolTip")
        .and_then(|v| match unwrap(v) {
            Value::Structure(s) => s.fields().get(2).and_then(text_of),
            _ => None,
        })
        .filter(|s| !s.is_empty())
        .or_else(|| text("Title"))
        .or_else(|| text("Id"))
        .unwrap_or_default();
    let menu = text("Menu").filter(|p| p != "/");
    let only_menu = matches!(get("ItemIsMenu").map(unwrap), Some(Value::Bool(true)));
    let item = Item {
        key: key.to_owned(),
        tip,
        passive: status == "Passive",
        icon,
        only_menu,
        menu: menu.is_some(),
    };
    (item, menu)
}

/// The picture of an item's pixels (`a(iiay)`, ARGB in network order) of
/// the size nearest above what is shown, as RGBA.
fn pixmap(v: &Value) -> Option<Icon> {
    let Value::Array(all) = unwrap(v) else {
        return None;
    };
    let mut sizes: Vec<(i32, i32, Vec<u8>)> = all
        .inner()
        .iter()
        .filter_map(|p| {
            let Value::Structure(s) = unwrap(p) else {
                return None;
            };
            let f = s.fields();
            let (Some(Value::I32(w)), Some(Value::I32(h)), Some(Value::Array(bytes))) =
                (f.first(), f.get(1), f.get(2))
            else {
                return None;
            };
            let bytes: Vec<u8> = bytes
                .inner()
                .iter()
                .filter_map(|b| match b {
                    Value::U8(b) => Some(*b),
                    _ => None,
                })
                .collect();
            (*w > 0 && *h > 0 && bytes.len() == (*w * *h * 4) as usize).then_some((*w, *h, bytes))
        })
        .collect();
    sizes.sort_by_key(|(w, h, _)| (*w).min(*h));
    let at = sizes
        .iter()
        .position(|(w, h, _)| (*w).min(*h) >= PIXELS)
        .unwrap_or(sizes.len().checked_sub(1)?);
    let (w, h, argb) = sizes.swap_remove(at);
    let rgba: Vec<u8> = argb
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|&[a, r, g, b]| [r, g, b, a])
        .collect();
    Some(Icon::Pixels {
        width: w as u32,
        height: h as u32,
        rgba: rgba.into(),
    })
}

/// A menu's line (`(ia{sv}av)`) and those inside it; none if it is not
/// to be shown.
fn entry(v: &Value) -> Option<Entry> {
    let Value::Structure(s) = unwrap(v) else {
        return None;
    };
    let f = s.fields();
    let Some(Value::I32(id)) = f.first() else {
        return None;
    };
    let mut props: HashMap<String, &Value> = HashMap::new();
    if let Some(Value::Dict(d)) = f.get(1) {
        for (k, v) in d.iter() {
            if let Value::Str(k) = k {
                props.insert(k.to_string(), unwrap(v));
            }
        }
    }
    let flag = |name: &str, or: bool| match props.get(name) {
        Some(Value::Bool(b)) => *b,
        _ => or,
    };
    let text = |name: &str| props.get(name).and_then(|v| text_of(v)).unwrap_or_default();
    if !flag("visible", true) {
        return None;
    }
    let on = matches!(props.get("toggle-state"), Some(Value::I32(1)));
    let mark = match text("toggle-type").as_str() {
        "checkmark" if on => Mark::Check,
        "radio" if on => Mark::Radio,
        _ => Mark::None,
    };
    let children: Vec<Entry> = match f.get(2) {
        Some(Value::Array(a)) => a.inner().iter().filter_map(entry).collect(),
        _ => Vec::new(),
    };
    Some(Entry {
        id: *id,
        label: mnemonic_gone(&text("label")),
        enabled: flag("enabled", true),
        separator: text("type") == "separator",
        mark,
        submenu: text("children-display") == "submenu" || !children.is_empty(),
        children,
    })
}

/// A label without the underscore before its access key (`_Quit`), two
/// underscores being one.
fn mnemonic_gone(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    let mut chars = label.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '_' {
            if chars.peek() == Some(&'_') {
                out.push('_');
                chars.next();
            }
            continue;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_split() {
        assert_eq!(
            split(":1.5/org/ayatana/x"),
            (":1.5".into(), "/org/ayatana/x".into())
        );
        assert_eq!(
            split("org.kde.foo"),
            ("org.kde.foo".into(), "/StatusNotifierItem".into())
        );
    }

    #[test]
    fn mnemonics() {
        assert_eq!(mnemonic_gone("_Quit"), "Quit");
        assert_eq!(mnemonic_gone("a__b"), "a_b");
    }
}
