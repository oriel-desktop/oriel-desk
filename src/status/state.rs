//! How the machine is doing, followed for the status icons and the quick
//! settings: the network (NetworkManager), Bluetooth (BlueZ), sound
//! (PipeWire, through PulseAudio's protocol), the battery and the power
//! mode (UPower) and the keyboard's layout (the compositor); asked and
//! told through `crate::machine`. The desktop's own services are
//! `super::services`.
//!
//! Nothing is asked over and over: a thread for each waits for what the
//! service says when something changes (its signals on the system bus,
//! or the sound server's events) and reads it all again a moment after
//! anything is said, and once a minute besides, so that what changes
//! without saying (a battery running down slowly) is not left behind.
//! What the desk changes itself is read again at once when the change is
//! done (`Follower::again`). The backlight says nothing when it changes,
//! so it is read only while the panel shows.

use std::cell::OnceCell;
use std::sync::mpsc;
use std::time::Duration;

use futures_util::StreamExt;
use oriel_ui::*;
use serde_json::json;
use zbus::message::Type as MessageType;
use zbus::{MatchRule, MessageStream};

use crate::machine::{bluetooth, network, power, sound};

pub use crate::machine::bluetooth::Blue;
pub use crate::machine::network::Net;

/// What one thread follows, and the way to have it read again at once.
#[derive(Clone)]
pub struct Follower<T: 'static> {
    pub shown: Signal<Option<T>>,
    poke: mpsc::Sender<()>,
}

impl<T> Follower<T> {
    /// Reads it again now: after a change the desk made.
    pub fn again(&self) {
        let _ = self.poke.send(());
    }

    /// Does something off the UI thread, then reads this again.
    pub fn act(&self, work: impl FnOnce() -> Result<(), String> + Send + 'static) {
        let poke = self.poke.clone();
        std::thread::spawn(move || {
            if let Err(e) = work() {
                log::warn!("{e}");
            }
            let _ = poke.send(());
        });
    }
}

/// Follows what `read` finds: read at once, and again a moment after
/// `watch` says something changed, and once a minute. `watch` runs on a
/// thread of its own for as long as what it is given says to go on.
pub(crate) fn follow<T: Clone + Send + PartialEq + 'static>(
    name: &'static str,
    watch: fn(&dyn Fn() -> bool),
    read: fn() -> T,
) -> Follower<T> {
    let shown = signal(None);
    let remote = shown.remote();
    let (poke, poked) = mpsc::channel::<()>();
    let said = poke.clone();
    std::thread::Builder::new()
        .name(format!("watch-{name}"))
        .spawn(move || watch(&|| said.send(()).is_ok()))
        .expect("a thread to watch with");
    std::thread::Builder::new()
        .name(format!("read-{name}"))
        .spawn(move || {
            let mut last = None;
            loop {
                let now = Some(read());
                if last != now {
                    remote.set(now.clone());
                    last = now;
                }
                if matches!(
                    poked.recv_timeout(Duration::from_secs(60)),
                    Err(mpsc::RecvTimeoutError::Disconnected)
                ) {
                    return;
                }
                // What is said comes in bursts: wait for it to end.
                std::thread::sleep(Duration::from_millis(250));
                while poked.try_recv().is_ok() {}
            }
        })
        .expect("a thread to read with");
    Follower { shown, poke }
}

/// Waits on the system bus for whatever the services `names` say, and
/// for each coming and going, calling `changed` each time; connecting
/// again a few seconds after the bus is lost.
pub(crate) fn on_bus(names: &[&'static str], changed: &dyn Fn() -> bool) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime for the system bus");
    runtime.block_on(async {
        loop {
            match listen(names, changed).await {
                Ok(()) => return,
                Err(e) => log::debug!("the system bus: {e}"),
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
}

async fn listen(names: &[&'static str], changed: &dyn Fn() -> bool) -> zbus::Result<()> {
    let bus = zbus::Connection::system().await?;
    let mut streams = Vec::new();
    for &name in names {
        let said = MatchRule::builder()
            .msg_type(MessageType::Signal)
            .sender(name)?
            .build();
        let owner = MatchRule::builder()
            .msg_type(MessageType::Signal)
            .sender("org.freedesktop.DBus")?
            .member("NameOwnerChanged")?
            .add_arg(name)?
            .build();
        streams.push(MessageStream::for_match_rule(said, &bus, Some(64)).await?);
        streams.push(MessageStream::for_match_rule(owner, &bus, Some(8)).await?);
    }
    let mut all = futures_util::stream::select_all(streams);
    while let Some(m) = all.next().await {
        m?;
        if !changed() {
            return Ok(());
        }
    }
    Ok(())
}

// --- Sound.

#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    pub id: String,
    pub name: String,
    pub headphones: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sound {
    pub there: bool,
    /// What plays: all there are, the one in use, how loud it is (0 to 1),
    /// whether it is muted and whether it is headphones.
    pub outputs: Vec<Output>,
    pub output: String,
    pub volume: f32,
    pub muted: bool,
    pub headphones: bool,
    /// The default output as the sound server has it, to tell it things.
    pub node: Option<sound::Node>,
    /// The default microphone, the same way.
    pub input: Option<sound::Node>,
    /// The programs that are listening to a microphone, by name.
    pub listening: Vec<String>,
}

fn sound() -> Sound {
    let Ok(m) = sound::read() else {
        return Sound::default();
    };
    let node = m.default_sink().cloned();
    Sound {
        there: true,
        outputs: m
            .sinks
            .iter()
            .map(|s| Output {
                id: s.id.clone(),
                name: s.name.clone(),
                headphones: s.headphones,
            })
            .collect(),
        volume: node.as_ref().map_or(0.0, |n| n.volume),
        muted: node.as_ref().is_some_and(|n| n.muted),
        headphones: node.as_ref().is_some_and(|n| n.headphones),
        input: m.sources.iter().find(|n| n.id == m.source).cloned(),
        output: m.sink,
        node,
        listening: m.listening,
    }
}

// --- The battery and the power mode.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Power {
    /// How full (0 to 1), whether it is plugged in, and the seconds until
    /// it is empty or full (0 when not known).
    pub battery: Option<(f64, bool, i64)>,
    /// The modes there are, from sparing to fast, and the one in use.
    pub profiles: Vec<String>,
    pub profile: String,
}

fn power() -> Power {
    let (profiles, profile) = power::profiles();
    Power {
        battery: power::battery(),
        profiles,
        profile,
    }
}

// --- The keyboard's layouts.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layouts {
    /// What xkb calls the layouts of the keyboard in use, and which it is
    /// turned to.
    pub names: Vec<String>,
    pub active: usize,
    /// What the compositor calls that one.
    pub title: String,
    /// Whether some keyboard has layouts of its own.
    pub own: bool,
}

fn layouts() -> Option<Layouts> {
    let path = crate::compositor::socket()?;
    let mut client = oriel_ipc::client::Client::connect(&path).ok()?;
    let told = client
        .call(json!({"do": "keyboards"}), Duration::from_secs(2))
        .ok()?
        .ok()?;
    let current = &told["current"];
    Some(Layouts {
        names: current["names"]["layout"]
            .as_str()
            .unwrap_or_default()
            .split(',')
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect(),
        active: current["layout_index"].as_u64().unwrap_or(0) as usize,
        title: current["layout"].as_str().unwrap_or_default().to_owned(),
        own: told["devices"]
            .as_array()
            .is_some_and(|d| d.iter().any(|d| d["own"] == true)),
    })
}

// --- All of it.

#[derive(Clone)]
pub struct Status {
    pub net: Follower<Net>,
    pub blue: Follower<Blue>,
    pub sound: Follower<Sound>,
    pub power: Follower<Power>,
    pub layouts: Signal<Option<Layouts>>,
}

thread_local! {
    static STATUS: OnceCell<Status> = const { OnceCell::new() };
}

pub fn status() -> Status {
    STATUS.with(|s| s.get().expect("status::start was called").clone())
}

/// Starts following all of it. Called once, after `compositor::start`.
pub fn start() {
    let s = Status {
        net: follow(
            "network",
            |changed| on_bus(&[network::NM], changed),
            network::read,
        ),
        blue: follow(
            "bluetooth",
            |changed| on_bus(&[bluetooth::BLUEZ], changed),
            // Those only near are for the settings to pair with.
            || {
                let mut b = bluetooth::read();
                b.devices.retain(|d| d.paired);
                b
            },
        ),
        sound: follow("sound", sound::follow, sound),
        power: follow(
            "power",
            |changed| on_bus(&[power::UPOWER, power::PROFILES], changed),
            power,
        ),
        layouts: signal(None),
    };
    STATUS.with(|c| {
        let _ = c.set(s);
    });
    keyboards_changed();
}

/// Asks the compositor again about the keyboards: when it is first there,
/// and when it says their layouts changed.
pub fn keyboards_changed() {
    let Some(s) = STATUS.with(|c| c.get().cloned()) else {
        return;
    };
    let shown = s.layouts;
    background(layouts, move |l| shown.set(l));
}
