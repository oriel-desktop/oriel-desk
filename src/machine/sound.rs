//! Sound, through PulseAudio's own protocol on its socket, which PipeWire
//! answers too (pipewire-pulse): the devices that play and record, the
//! programs playing and those listening to a microphone, which device is
//! the default of each kind, and how loud each is; changed as pactl
//! would, and followed by subscribing to what changes.
//!
//! One connection is kept for asking and telling (made again when it is
//! lost), and following has one of its own.

use std::ffi::{CStr, CString};
use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use pulseaudio::protocol::port_info::PortType;
use pulseaudio::protocol::{
    self, ChannelVolume, Command, CommandReply, Props, SetDeviceMuteParams, SetDeviceVolumeParams,
    SetStreamMuteParams, SetStreamVolumeParams, SinkInfo, SubscriptionMask, Volume,
};

/// Where the sound server listens: as `PULSE_SERVER` says, else where it
/// does by default.
fn socket() -> Option<PathBuf> {
    if let Ok(s) = std::env::var("PULSE_SERVER") {
        return s.strip_prefix("unix:").map(PathBuf::from);
    }
    let dir = std::env::var_os("PULSE_RUNTIME_PATH")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_RUNTIME_DIR").map(|d| PathBuf::from(d).join("pulse")))?;
    Some(dir.join("native"))
}

/// The cookie PulseAudio asks for (PipeWire asks for none).
fn cookie() -> Vec<u8> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    std::env::var_os("PULSE_COOKIE")
        .map(PathBuf::from)
        .into_iter()
        .chain([config.join("pulse/cookie"), home.join(".pulse-cookie")])
        .find_map(|p| std::fs::read(p).ok())
        .unwrap_or_default()
}

/// A connection to the sound server.
struct Pulse {
    socket: BufReader<UnixStream>,
    seq: u32,
    version: u16,
}

fn words(e: protocol::ProtocolError) -> String {
    format!("the sound server: {e}")
}

impl Pulse {
    fn connect(waits: Option<Duration>) -> Result<Pulse, String> {
        let path = socket().ok_or("no sound server")?;
        let stream = UnixStream::connect(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        stream.set_read_timeout(waits).map_err(|e| e.to_string())?;
        let mut p = Pulse {
            socket: BufReader::new(stream),
            seq: 0,
            version: protocol::MAX_VERSION,
        };
        let auth: protocol::AuthReply = p.ask(Command::Auth(protocol::AuthParams {
            version: protocol::MAX_VERSION,
            supports_shm: false,
            supports_memfd: false,
            cookie: cookie(),
        }))?;
        p.version = auth.version.min(protocol::MAX_VERSION);
        let mut props = Props::new();
        props.set(protocol::Prop::ApplicationName, c"oriel-desk");
        let _: protocol::SetClientNameReply = p.ask(Command::SetClientName(props))?;
        Ok(p)
    }

    fn send(&mut self, command: Command) -> Result<(), String> {
        self.seq += 1;
        protocol::write_command_message(self.socket.get_mut(), self.seq, &command, self.version)
            .map_err(words)
    }

    fn ask<R: CommandReply>(&mut self, command: Command) -> Result<R, String> {
        self.send(command)?;
        protocol::read_reply_message::<R>(&mut self.socket, self.version)
            .map(|(_, r)| r)
            .map_err(words)
    }

    fn tell(&mut self, command: Command) -> Result<(), String> {
        self.send(command)?;
        protocol::read_ack_message(&mut self.socket)
            .map(drop)
            .map_err(words)
    }
}

static HELD: Mutex<Option<Pulse>> = Mutex::new(None);

/// Does something over the connection kept for it, making it first if
/// need be; a connection that fails is let go of.
fn with<T>(work: impl FnOnce(&mut Pulse) -> Result<T, String>) -> Result<T, String> {
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    if held.is_none() {
        *held = Some(Pulse::connect(Some(Duration::from_secs(5)))?);
    }
    let done = work(held.as_mut().expect("just made"));
    if done.is_err() {
        *held = None;
    }
    done
}

/// One device or program: what it is known by when told something (a
/// device by its name, a program by its number), what it is called, how
/// loud (0 to 1, as the loudest of its channels), whether it is muted,
/// how many channels it has, and, for a device that plays, whether it
/// plays into someone's ears (headphones or a headset) rather than aloud.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: String,
    pub index: u32,
    pub name: String,
    pub volume: f32,
    pub muted: bool,
    pub channels: u8,
    pub headphones: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// What plays.
    Sink,
    /// What records.
    Source,
    /// A program playing.
    Stream,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mixer {
    pub sinks: Vec<Node>,
    /// What records, but for what records what a device plays.
    pub sources: Vec<Node>,
    pub streams: Vec<Node>,
    /// The defaults, by name.
    pub sink: String,
    pub source: String,
    /// The programs listening to a microphone, by name.
    pub listening: Vec<String>,
}

impl Mixer {
    pub fn default_sink(&self) -> Option<&Node> {
        self.sinks.iter().find(|n| n.id == self.sink)
    }
}

fn text(s: &CStr) -> String {
    s.to_string_lossy().into_owned()
}

/// A property, without the NUL it is sent with.
fn prop(p: &Props, key: &CStr) -> Option<String> {
    let bytes = p.get_bytes(key)?;
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    Some(String::from_utf8_lossy(bytes).into_owned())
}

fn loudness(v: &ChannelVolume) -> f32 {
    v.channels()
        .iter()
        .map(|c| c.as_u32() as f32 / Volume::NORM.as_u32() as f32)
        .fold(0.0, f32::max)
}

fn channels(v: &ChannelVolume) -> u8 {
    v.channels().len() as u8
}

/// Whether a device plays into someone's ears: as the type of the port
/// in use says (the jack a sound card plays through now), or, for one
/// without ports, as the device says it is shaped (Bluetooth's, USB's).
fn into_ears(s: &SinkInfo) -> bool {
    match s.ports.get(s.active_port).map(|p| p.port_type) {
        Some(PortType::Headphones | PortType::Headset | PortType::Earpiece) => true,
        Some(PortType::Unknown) | None => matches!(
            prop(&s.props, c"device.form_factor").as_deref(),
            Some("headphone" | "headset")
        ),
        Some(_) => false,
    }
}

pub fn read() -> Result<Mixer, String> {
    with(|p| {
        let server: protocol::ServerInfo = p.ask(Command::GetServerInfo)?;
        let sinks: protocol::SinkInfoList = p.ask(Command::GetSinkInfoList)?;
        let sources: protocol::SourceInfoList = p.ask(Command::GetSourceInfoList)?;
        let inputs: protocol::SinkInputInfoList = p.ask(Command::GetSinkInputInfoList)?;
        let outputs: protocol::SourceOutputInfoList = p.ask(Command::GetSourceOutputInfoList)?;
        let mut listening: Vec<String> = outputs
            .iter()
            // What records what plays is not a program listening.
            .filter(|o| prop(&o.props, c"stream.monitor").as_deref() != Some("true"))
            .filter_map(|o| {
                prop(&o.props, c"application.name").or_else(|| prop(&o.props, c"node.name"))
            })
            .collect();
        listening.dedup();
        Ok(Mixer {
            sinks: sinks
                .iter()
                .map(|s| Node {
                    id: text(&s.name),
                    index: s.index,
                    name: s.description.as_deref().map_or_else(|| text(&s.name), text),
                    volume: loudness(&s.cvolume),
                    muted: s.muted,
                    channels: channels(&s.cvolume),
                    headphones: into_ears(s),
                })
                .collect(),
            sources: sources
                .iter()
                .filter(|s| s.monitor_of_sink_index.is_none())
                .filter(|s| !s.name.to_bytes().ends_with(b".monitor"))
                .map(|s| Node {
                    id: text(&s.name),
                    index: s.index,
                    name: s.description.as_deref().map_or_else(|| text(&s.name), text),
                    volume: loudness(&s.cvolume),
                    muted: s.muted,
                    channels: channels(&s.cvolume),
                    headphones: false,
                })
                .collect(),
            streams: inputs
                .iter()
                .map(|s| Node {
                    id: s.index.to_string(),
                    index: s.index,
                    name: prop(&s.props, c"application.name")
                        .or_else(|| prop(&s.props, c"media.name"))
                        .or_else(|| prop(&s.props, c"node.name"))
                        .unwrap_or_else(|| text(&s.name)),
                    volume: loudness(&s.cvolume),
                    muted: s.muted,
                    channels: channels(&s.cvolume),
                    headphones: false,
                })
                .collect(),
            sink: server
                .default_sink_name
                .as_deref()
                .map(text)
                .unwrap_or_default(),
            source: server
                .default_source_name
                .as_deref()
                .map(text)
                .unwrap_or_default(),
            listening,
        })
    })
}

fn name(node: &Node) -> Result<CString, String> {
    CString::new(node.id.clone()).map_err(|e| e.to_string())
}

/// Mutes a node, or unmutes it.
pub fn set_mute(kind: Kind, node: &Node, mute: bool) -> Result<(), String> {
    let command = match kind {
        Kind::Stream => Command::SetSinkInputMute(SetStreamMuteParams {
            index: node.index,
            mute,
        }),
        _ => {
            let params = SetDeviceMuteParams {
                device_index: None,
                device_name: Some(name(node)?),
                mute,
            };
            if kind == Kind::Sink {
                Command::SetSinkMute(params)
            } else {
                Command::SetSourceMute(params)
            }
        }
    };
    with(|p| p.tell(command))
}

/// Sets how loud a node is (0 to 1, every channel alike), unmuting it.
pub fn set_volume(kind: Kind, node: &Node, level: f32) -> Result<(), String> {
    set_mute(kind, node, false)?;
    let raw = (level.max(0.0) * Volume::NORM.as_u32() as f32).round() as u32;
    let mut volume = ChannelVolume::empty();
    for _ in 0..node.channels.max(1) {
        volume.push(Volume::from_u32_clamped(raw));
    }
    let command = match kind {
        Kind::Stream => Command::SetSinkInputVolume(SetStreamVolumeParams {
            index: node.index,
            volume,
        }),
        _ => {
            let params = SetDeviceVolumeParams {
                device_index: None,
                device_name: Some(name(node)?),
                volume,
            };
            if kind == Kind::Sink {
                Command::SetSinkVolume(params)
            } else {
                Command::SetSourceVolume(params)
            }
        }
    };
    with(|p| p.tell(command))
}

/// Makes a device the default of its kind, by its name.
pub fn set_default(kind: Kind, id: &str) -> Result<(), String> {
    let name = CString::new(id).map_err(|e| e.to_string())?;
    with(|p| {
        p.tell(if kind == Kind::Source {
            Command::SetDefaultSource(name)
        } else {
            Command::SetDefaultSink(name)
        })
    })
}

/// Calls `changed` whenever the devices, the programs or the defaults
/// change, for as long as it says to go on; connecting again a few
/// seconds after the server is lost.
pub fn follow(changed: &dyn Fn() -> bool) {
    loop {
        match listen(changed) {
            Ok(()) => return,
            Err(e) => log::debug!("{e}"),
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

fn listen(changed: &dyn Fn() -> bool) -> Result<(), String> {
    let mut p = Pulse::connect(None)?;
    p.tell(Command::Subscribe(
        SubscriptionMask::SINK
            | SubscriptionMask::SOURCE
            | SubscriptionMask::SINK_INPUT
            | SubscriptionMask::SOURCE_OUTPUT
            | SubscriptionMask::SERVER,
    ))?;
    // Whatever it was, it is known again afresh.
    if !changed() {
        return Ok(());
    }
    loop {
        let (_, said) = protocol::read_command_message(&mut p.socket, p.version).map_err(words)?;
        if matches!(said, Command::SubscribeEvent(_)) && !changed() {
            return Ok(());
        }
    }
}
