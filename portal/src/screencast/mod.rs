//! Screens shown to programs: the portal's `ScreenCast`, which is how
//! browsers share a screen in a call and OBS records one.
//!
//! A program makes a session, says what it would show (`SelectSources`:
//! screens, windows or either, one or more; the cursor left out, drawn on the picture, or told
//! of apart for the program to draw), and starts it. Starting
//! is when the user is asked, through `oriel-portal-ask` ([`crate::ask`]),
//! which screens or windows; when the user cannot be asked, or says no,
//! nothing is shown. Each one chosen is then shown by a process of its own,
//! `oriel-screencast`,
//! which has oriel draw it into PipeWire's buffers and says the node it
//! made; once each has, the program is told the nodes, and the portal
//! lets it reach those and nothing else in PipeWire.
//!
//! A session lasts until the program or the portal closes it, which ends
//! its processes. Should one of them end first (the screen went away, the
//! window closed, or something failed), the whole session is closed, and
//! the program told.
//!
//! What a process says is read here, without a task of its own: the
//! daemon waits on all of them at once ([`ScreenCasts::heard`]), along
//! with everything else it waits on.
//!
//! A session of the portal's `RemoteDesktop` is one of these too, made
//! through that, which the program may also have shown screens of: the
//! user is asked about both at once. What the program then does to the
//! desktop is [`remote`]'s.
//!
//! A session that started is told of on the daemon's socket (a
//! `session` event, and `session-gone` once it is over), for the interface
//! to show that the screen is seen or the desktop controlled, and to
//! stop it (`stop-session`).
//!
//! What is chosen may be kept for the next time, when the program asks
//! for that and the user lets it ([`grants`]): a session that brings back
//! a grant starts with what it chose, without asking, if all of that is
//! still there.

pub mod bus;
pub mod grants;
pub mod remote;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::process::Stdio;

use futures_util::future::select_all;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::oneshot;
use tokio::time::{Duration, Instant};
use zbus::Connection;
use zbus::zvariant::OwnedObjectPath;

use crate::ask::{Owner, Questions};
use crate::ipc::{Listeners, Refusal};
use crate::oriel::Oriel;

/// What the portal is told.
const CANCELLED: u32 = 1;
pub const FAILED: u32 = 2;

/// How long where a screen or a window is on the desktop is taken to be
/// where it was last asked, while a program puts the pointer on it.
const FRESH: Duration = Duration::from_millis(250);

/// What can be shown: screens and windows.
pub const MONITOR: u32 = 1;
pub const WINDOW: u32 = 2;
pub const SOURCE_TYPES: u32 = MONITOR | WINDOW;
/// How the cursor can be: left out, drawn on the picture, or told of
/// apart from it, for the program to draw.
pub const HIDDEN: u32 = 1;
pub const EMBEDDED: u32 = 2;
pub const METADATA: u32 = 4;
pub const CURSOR_MODES: u32 = HIDDEN | EMBEDDED | METADATA;

/// What is asked of this part from the bus.
pub enum Call {
    Create {
        session: OwnedObjectPath,
        app: String,
        /// Made through `RemoteDesktop`.
        remote: bool,
        done: oneshot::Sender<u32>,
    },
    Select {
        session: OwnedObjectPath,
        /// What may be shown, as `SOURCE_TYPES` says it.
        types: u32,
        multiple: bool,
        /// How the cursor is to be, as `CURSOR_MODES` says it.
        cursor: u32,
        keep: Keep,
        done: oneshot::Sender<u32>,
    },
    /// What a session of `RemoteDesktop` would do: the kinds of device,
    /// as `remote::DEVICE_TYPES` says it.
    SelectDevices {
        session: OwnedObjectPath,
        devices: u32,
        keep: Keep,
        done: oneshot::Sender<u32>,
    },
    /// Answered once the screens chosen are shown, or with why not.
    Start {
        request: OwnedObjectPath,
        session: OwnedObjectPath,
        done: oneshot::Sender<Result<Started, u32>>,
    },
    /// A socket of libei's for the program of a session of
    /// `RemoteDesktop` to send what it does over, from then on: the end
    /// to hand it.
    ConnectToEis {
        session: OwnedObjectPath,
        done: oneshot::Sender<Result<std::os::fd::OwnedFd, String>>,
    },
    /// What the program of a session of `RemoteDesktop` does.
    Notify {
        session: OwnedObjectPath,
        input: remote::Input,
    },
    /// The program no longer waits for `Start`.
    Cancel {
        request: OwnedObjectPath,
        done: oneshot::Sender<()>,
    },
    /// The session is over.
    Close {
        session: OwnedObjectPath,
        done: oneshot::Sender<()>,
    },
}

/// What a session that started has: the screens and windows shown, and
/// the kinds of device the program may use (none, unless it is one of
/// `RemoteDesktop`).
#[derive(Debug)]
pub struct Started {
    pub streams: Vec<Shown>,
    pub devices: u32,
    /// What was chosen is kept for the next time: for how long, as
    /// `persist_mode` says it, and the grant's name; or it is not.
    pub kept: Option<(u32, String)>,
}

/// What a program says of keeping what is chosen, as the portal passes
/// it on: for how long it would (`persist_mode`: 0 not at all), and the
/// name of a grant it had before, which the portal hands back
/// (`restore_data`).
#[derive(Debug, Default)]
pub struct Keep {
    pub persist: u32,
    pub restore: Option<String>,
}

/// A screen or a window as the program is told of it: its PipeWire
/// node, what it is (`MONITOR` or `WINDOW`), where it is on the desktop
/// (screens only) and how big, in the desktop's coordinates.
#[derive(Debug)]
pub struct Shown {
    pub node: u32,
    pub kind: u32,
    pub position: Option<(i32, i32)>,
    pub size: (i32, i32),
}

/// A screen as oriel tells of it.
#[derive(Clone, Debug, Deserialize)]
struct Output {
    name: String,
    description: String,
    /// Where it is and how big: x, y, width, height.
    rect: [i32; 4],
}

/// A window as oriel tells of it.
#[derive(Clone, Debug, Deserialize)]
struct Window {
    /// What `ext-foreign-toplevel-list` calls it, by which it is shown.
    identifier: String,
    app: Option<String>,
    title: Option<String>,
    rect: [i32; 4],
}

/// What can be shown.
#[derive(Clone, Debug)]
enum Source {
    Output(Output),
    Window(Window),
}

impl Source {
    /// What it is called, to say what went wrong with it.
    fn name(&self) -> String {
        match self {
            Source::Output(output) => format!("the screen {}", output.name),
            Source::Window(window) => format!(
                "the window {}",
                window.title.as_deref().unwrap_or(&window.identifier)
            ),
        }
    }

    /// How the program is told of it, once shown at `node`.
    fn shown(&self, node: u32) -> Shown {
        match self {
            Source::Output(output) => {
                let [x, y, width, height] = output.rect;
                Shown {
                    node,
                    kind: MONITOR,
                    position: Some((x, y)),
                    size: (width, height),
                }
            }
            Source::Window(window) => {
                let [_, _, width, height] = window.rect;
                Shown {
                    node,
                    kind: WINDOW,
                    position: None,
                    size: (width, height),
                }
            }
        }
    }
}

/// What the user is offered.
#[derive(Default)]
struct Offered {
    outputs: Vec<Output>,
    windows: Vec<Window>,
}

/// Where a session is.
enum Phase {
    /// Made, and perhaps told what to show.
    Made,
    /// The user is asked which screens.
    Asking {
        request: OwnedObjectPath,
        question: u64,
        offered: Offered,
        done: oneshot::Sender<Result<Started, u32>>,
    },
    /// Its screens are being shown, and the program waits for their
    /// nodes.
    Starting {
        request: OwnedObjectPath,
        done: oneshot::Sender<Result<Started, u32>>,
    },
    /// The program has them.
    Shown,
}

struct Session {
    app: String,
    /// Whether screens or windows are to be shown: always, unless it is
    /// a session of `RemoteDesktop` whose program did not ask for them.
    sources: bool,
    /// What may be shown, as `SOURCE_TYPES` says it.
    types: u32,
    multiple: bool,
    /// How the cursor is to be: one of `CURSOR_MODES`.
    cursor: u32,
    phase: Phase,
    /// What it may do to the desktop, when it is one of `RemoteDesktop`.
    remote: Option<Remote>,
    /// For how long what is chosen may be kept, as the program asked:
    /// 0 not at all, 1 while it runs, 2 (`grants::PERSISTENT`) until the
    /// user takes it back.
    persist: u32,
    /// The program's grant it brought back, by its name, taken from
    /// those kept until it is kept again once the session started: the
    /// portal no longer has it, so it goes if the session ends before.
    restore: Option<(String, grants::Grant)>,
    /// What is to be kept once it started: by what name, for how long
    /// (0: it is not), and what was chosen.
    keeping: Option<(String, u32, grants::Chosen)>,
}

impl Session {
    fn kind(&self) -> grants::Kind {
        match self.remote {
            Some(_) => grants::Kind::RemoteDesktop,
            None => grants::Kind::ScreenCast,
        }
    }

    fn devices(&self) -> u32 {
        self.remote.as_ref().map_or(0, |remote| remote.devices)
    }

    /// What a grant would show now, if it let the devices asked for, and
    /// all it chose is there and is what this session may show; nothing,
    /// if the user is to be asked.
    fn restored(&self, grant: &grants::Grant, offered: &Offered) -> Option<Vec<Source>> {
        if self.devices() & !grant.chosen.devices != 0 {
            return None;
        }
        if !self.sources {
            return Some(Vec::new());
        }
        let sources = grant.chosen.found(&offered.outputs, &offered.windows)?;
        (sources.len() == 1 || self.multiple).then_some(sources)
    }

    /// Takes what the program said of keeping: a grant it brought back
    /// counts only if it is its own, for this.
    fn keep(
        &mut self,
        keep: Keep,
        grants: &mut grants::Grants,
        listeners: &mut Listeners,
    ) {
        self.persist = keep.persist.min(grants::PERSISTENT);
        self.restore = keep.restore.and_then(|id| {
            let grant = grants.take(&id, &self.app, self.kind(), listeners)?;
            Some((id, grant))
        });
    }
}

/// What a session of `RemoteDesktop` may do, and has done.
struct Remote {
    /// The kinds of device, as `remote::DEVICE_TYPES` says it: those
    /// asked for, which are those allowed once it is started.
    devices: u32,
    held: remote::Held,
}

/// A screen or a window being shown, by a process of its own.
struct Stream {
    session: OwnedObjectPath,
    source: Source,
    node: Option<u32>,
    /// When where it is on the desktop was last asked.
    placed: Option<Instant>,
    lines: Lines<BufReader<ChildStdout>>,
    /// Closed, it tells the process to end, which it does in its own
    /// time; the runtime waits for it then.
    _input: ChildStdin,
    _process: Child,
}

/// What a process said: a line, or nothing more.
pub enum Said {
    /// By the process of a stream: a line, or nothing more.
    Stream { stream: u64, line: Option<String> },
    /// Over a socket of libei's.
    Eis(remote::eis::Heard),
}

pub struct ScreenCasts {
    sessions: HashMap<OwnedObjectPath, Session>,
    streams: BTreeMap<u64, Stream>,
    last: u64,
    /// Where `oriel-screencast` is.
    program: PathBuf,
    /// The sockets of libei's that programs of sessions of
    /// `RemoteDesktop` were handed.
    eis: remote::eis::Eis,
    /// What programs may have again without the user being asked.
    pub grants: grants::Grants,
}

/// Where `oriel-screencast` is: `ORIEL_SCREENCAST`, or beside the daemon.
fn program() -> PathBuf {
    if let Some(path) = std::env::var_os("ORIEL_SCREENCAST") {
        return path.into();
    }
    let beside = std::env::current_exe().ok();
    let beside = beside.as_deref().and_then(|daemon| daemon.parent());
    beside.map_or_else(
        || "oriel-screencast".into(),
        |dir| dir.join("oriel-screencast"),
    )
}

impl ScreenCasts {
    /// With the grants kept in `grants` (none kept, without one).
    pub fn load(grants: Option<std::path::PathBuf>) -> Self {
        Self {
            sessions: HashMap::new(),
            streams: BTreeMap::new(),
            last: 0,
            program: program(),
            eis: remote::eis::Eis::default(),
            grants: grants::Grants::load(grants),
        }
    }

    pub async fn call(
        &mut self,
        call: Call,
        oriel: &mut Oriel,
        questions: &mut Questions,
        listeners: &mut Listeners,
        bus: &Connection,
    ) {
        match call {
            Call::Create {
                session,
                app,
                remote,
                done,
            } => {
                let made = Session {
                    app,
                    sources: !remote,
                    types: MONITOR,
                    multiple: false,
                    cursor: HIDDEN,
                    phase: Phase::Made,
                    remote: remote.then(|| Remote {
                        devices: remote::DEVICE_TYPES,
                        held: remote::Held::default(),
                    }),
                    persist: 0,
                    restore: None,
                    keeping: None,
                };
                self.sessions.insert(session, made);
                let _ = done.send(0);
            }
            Call::Select {
                session,
                types,
                multiple,
                cursor,
                keep,
                done,
            } => {
                let Some(found) = self.sessions.get_mut(&session) else {
                    let _ = done.send(FAILED);
                    return;
                };
                if types & SOURCE_TYPES == 0 || !matches!(found.phase, Phase::Made) {
                    let _ = done.send(FAILED);
                    return;
                }
                found.sources = true;
                found.types = types & SOURCE_TYPES;
                found.multiple = multiple;
                // A mode not offered is taken for none.
                found.cursor = match cursor {
                    EMBEDDED | METADATA => cursor,
                    _ => HIDDEN,
                };
                // What is kept of a session of `RemoteDesktop` is said
                // with its devices (the portal lets nothing be said here).
                if found.remote.is_none() {
                    found.keep(keep, &mut self.grants, listeners);
                }
                let _ = done.send(0);
            }
            Call::SelectDevices {
                session,
                devices,
                keep,
                done,
            } => {
                let found = self.sessions.get_mut(&session);
                let found = found.filter(|found| matches!(found.phase, Phase::Made));
                match found {
                    Some(found) if devices & remote::DEVICE_TYPES != 0 && found.remote.is_some() => {
                        if let Some(remote) = found.remote.as_mut() {
                            remote.devices = devices & remote::DEVICE_TYPES;
                        }
                        found.keep(keep, &mut self.grants, listeners);
                        let _ = done.send(0);
                    }
                    _ => {
                        let _ = done.send(FAILED);
                    }
                }
            }
            Call::Notify { session, input } => self.notify(&session, input, oriel).await,
            Call::ConnectToEis { session, done } => {
                let _ = done.send(self.connect_to_eis(&session, oriel).await);
            }
            Call::Start {
                request,
                session,
                done,
            } => {
                let Some(found) = self.sessions.get_mut(&session) else {
                    let _ = done.send(Err(FAILED));
                    return;
                };
                if !matches!(found.phase, Phase::Made) {
                    let _ = done.send(Err(FAILED));
                    return;
                }
                // A program that only does what the user would asks for
                // no screens.
                let offered = match found.sources {
                    true => offered(oriel, found.types).await,
                    false => Ok(Offered::default()),
                };
                let offered = match offered {
                    Ok(offered)
                        if !found.sources
                            || !offered.outputs.is_empty()
                            || !offered.windows.is_empty() =>
                    {
                        offered
                    }
                    Ok(_) => {
                        eprintln!("{}: there is nothing to show", found.app);
                        let _ = done.send(Err(FAILED));
                        return;
                    }
                    Err(err) => {
                        eprintln!("{}: what there is to show is not known: {err}", found.app);
                        let _ = done.send(Err(FAILED));
                        return;
                    }
                };
                // What the program brought back, if it is all there.
                let grant = found.restore.as_ref().and_then(|(id, grant)| {
                    let sources = found.restored(grant, &offered)?;
                    Some((id.clone(), grant.mode, sources))
                });
                if let Some((id, mode, sources)) = grant {
                    let mode = mode.min(found.persist);
                    let chosen = grants::Chosen::of(&sources, found.devices());
                    found.keeping = Some((id, mode, chosen));
                    found.phase = Phase::Starting { request, done };
                    return self.begin(&session, sources, listeners);
                }
                let mut about = json!({
                    "kind": if found.remote.is_some() { "remote-desktop" } else { "screencast" },
                    "app": found.app,
                    "outputs": offered.outputs.iter().map(|output| json!({
                        "name": output.name,
                        "description": output.description,
                        "rect": output.rect,
                    })).collect::<Vec<_>>(),
                    "windows": offered.windows.iter().map(|window| json!({
                        "identifier": window.identifier,
                        "app": window.app,
                        "title": window.title,
                        "rect": window.rect,
                    })).collect::<Vec<_>>(),
                    "multiple": found.multiple,
                    "persist": found.persist,
                });
                if let Some(remote) = &found.remote {
                    about["devices"] = json!(remote::device_names(remote.devices));
                }
                let owner = Owner::ScreenCast(request.clone());
                let Some(question) = questions.ask(about, owner) else {
                    eprintln!("{}: the user cannot be asked what to show", found.app);
                    let _ = done.send(Err(FAILED));
                    return;
                };
                found.phase = Phase::Asking {
                    request,
                    question,
                    offered,
                    done,
                };
            }
            Call::Cancel { request, done } => {
                let found = self.sessions.iter_mut().find(|(_, session)| {
                    matches!(&session.phase,
                        Phase::Asking { request: asked, .. } | Phase::Starting { request: asked, .. }
                            if *asked == request)
                });
                if let Some((path, session)) = found {
                    match std::mem::replace(&mut session.phase, Phase::Made) {
                        Phase::Asking { question, done, .. } => {
                            questions.withdraw(question);
                            let _ = done.send(Err(CANCELLED));
                        }
                        Phase::Starting { done, .. } => {
                            let _ = done.send(Err(CANCELLED));
                        }
                        _ => {}
                    }
                    let path = path.clone();
                    self.streams.retain(|_, stream| stream.session != path);
                }
                let _ = done.send(());
            }
            Call::Close { session, done } => {
                let _ = done.send(());
                self.close(&session, false, oriel, questions, listeners, bus)
                    .await;
            }
        }
    }

    /// The user answered what to show, or did not in time.
    pub fn answered(
        &mut self,
        request: &OwnedObjectPath,
        allow: bool,
        choice: Option<&Value>,
        listeners: &mut Listeners,
    ) -> Result<(), Refusal> {
        let found = self.sessions.iter_mut().find(|(_, session)| {
            matches!(&session.phase, Phase::Asking { request: asked, .. } if asked == request)
        });
        let Some((path, session)) = found else {
            return Ok(());
        };
        let Phase::Asking { offered, done, .. } =
            std::mem::replace(&mut session.phase, Phase::Made)
        else {
            unreachable!("found asking");
        };
        if !allow {
            let _ = done.send(Err(CANCELLED));
            return Ok(());
        }
        let chosen = match session.sources {
            true => chosen(choice, &offered, session.multiple),
            // A program that only does what the user would asks for
            // no screens.
            false => Ok(Vec::new()),
        };
        let chosen = match chosen {
            Ok(chosen) => chosen,
            Err(refusal) => {
                let _ = done.send(Err(FAILED));
                return Err(refusal);
            }
        };
        // Kept, if the user let it be: under the name of the grant the
        // program brought back, if it did.
        let remember = choice.and_then(|choice| choice.get("remember"));
        let mode = match remember.and_then(Value::as_bool) {
            Some(true) => session.persist,
            _ => 0,
        };
        let id = session.restore.as_ref().map(|(id, _)| id.clone());
        let id = id.unwrap_or_else(grants::name);
        let kept = grants::Chosen::of(&chosen, session.devices());
        session.keeping = Some((id, mode, kept));
        session.phase = Phase::Starting {
            request: request.clone(),
            done,
        };
        let path = path.clone();
        self.begin(&path, chosen, listeners);
        Ok(())
    }

    /// Starts showing what was chosen for a session that is starting:
    /// each by a process of its own, which says its node in its own time;
    /// with nothing to show, it has started.
    fn begin(
        &mut self,
        path: &OwnedObjectPath,
        chosen: Vec<Source>,
        listeners: &mut Listeners,
    ) {
        let Some(session) = self.sessions.get(path) else {
            return;
        };
        if chosen.is_empty() {
            return self.started(path, Vec::new(), listeners);
        }
        let (app, cursor) = (session.app.clone(), session.cursor);
        for source in chosen {
            match self.show(path, source, cursor) {
                Ok(stream) => {
                    self.last += 1;
                    self.streams.insert(self.last, stream);
                }
                Err(err) => {
                    eprintln!("{app}: {err}");
                    self.failed(path);
                    break;
                }
            }
        }
    }

    /// A session that was starting has started, showing those: its
    /// program is told, with the grant kept for the next time if it is
    /// to be, and so is whoever listens.
    fn started(
        &mut self,
        path: &OwnedObjectPath,
        streams: Vec<Shown>,
        listeners: &mut Listeners,
    ) {
        let Some(found) = self.sessions.get_mut(path) else {
            return;
        };
        let Phase::Starting { done, .. } = std::mem::replace(&mut found.phase, Phase::Shown) else {
            return;
        };
        let mut kept = None;
        if let Some((id, mode, chosen)) = found.keeping.take()
            && mode > 0
        {
            let grant = grants::Grant {
                app: found.app.clone(),
                kind: found.kind(),
                mode,
                chosen,
            };
            self.grants.keep(id.clone(), grant, listeners);
            kept = Some((mode, id));
        }
        found.restore = None;
        let started = Started {
            streams,
            devices: found.devices(),
            kept,
        };
        let _ = done.send(Ok(started));
        self.tell_started(path, listeners);
    }

    /// Starts showing a screen or a window.
    fn show(
        &self,
        session: &OwnedObjectPath,
        source: Source,
        cursor: u32,
    ) -> Result<Stream, String> {
        let mut command = Command::new(&self.program);
        match &source {
            Source::Output(output) => command.arg(&output.name),
            Source::Window(window) => command.args(["--window", &window.identifier]),
        };
        match cursor {
            EMBEDDED => command.arg("--cursor"),
            METADATA => command.arg("--cursor-apart"),
            _ => &mut command,
        };
        let mut process = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|err| format!("{}: {err}", self.program.display()))?;
        let input = process.stdin.take().expect("it was piped");
        let output_lines = BufReader::new(process.stdout.take().expect("it was piped")).lines();
        Ok(Stream {
            session: session.clone(),
            source,
            node: None,
            placed: None,
            lines: output_lines,
            _input: input,
            _process: process,
        })
    }

    /// What one of the processes says next; never, while there are none.
    /// It may be given up at any point without losing anything.
    pub async fn heard(&mut self) -> Said {
        let (streams, eis) = (&mut self.streams, &self.eis);
        let from_streams = async {
            if streams.is_empty() {
                return std::future::pending().await;
            }
            let reading = streams.iter_mut().map(|(&number, stream)| {
                Box::pin(async move { (number, stream.lines.next_line().await) })
            });
            let ((stream, line), _, _) = select_all(reading).await;
            Said::Stream {
                stream,
                line: line.ok().flatten(),
            }
        };
        tokio::select! {
            said = from_streams => said,
            heard = eis.heard() => Said::Eis(heard),
        }
    }

    /// Goes on with what a process said.
    pub async fn said(
        &mut self,
        said: Said,
        oriel: &mut Oriel,
        questions: &mut Questions,
        listeners: &mut Listeners,
        bus: &Connection,
    ) {
        let (number, line) = match said {
            Said::Stream { stream, line } => (stream, line),
            Said::Eis(heard) => return self.eis_said(heard, oriel).await,
        };
        let Some(stream) = self.streams.get_mut(&number) else {
            return;
        };
        let session = stream.session.clone();
        let node = line.as_deref().and_then(|line| {
            let said: Value = serde_json::from_str(line).ok()?;
            u32::try_from(said["node"].as_u64()?).ok()
        });
        match (&line, node) {
            (Some(_), Some(node)) => stream.node = Some(node),
            // Nothing else is said; what is not understood is passed by.
            (Some(line), None) => {
                eprintln!("oriel-screencast said what is not understood: {line}");
                return;
            }
            (None, _) => {
                eprintln!("{} is no longer shown", stream.source.name());
                self.streams.remove(&number);
                return match self.sessions.get(&session).map(|found| &found.phase) {
                    Some(Phase::Starting { .. }) => self.failed(&session),
                    _ => {
                        self.close(&session, true, oriel, questions, listeners, bus)
                            .await
                    }
                };
            }
        }
        let Some(found) = self.sessions.get(&session) else {
            return;
        };
        let streams = self
            .streams
            .values()
            .filter(|stream| stream.session == session);
        let shown: Option<Vec<Shown>> = streams
            .map(|stream| Some(stream.source.shown(stream.node?)))
            .collect();
        if let Some(shown) = shown
            && let Phase::Starting { .. } = found.phase
        {
            self.started(&session, shown, listeners);
        }
    }

    /// Tells whoever listens that a session started.
    fn tell_started(&self, session: &OwnedObjectPath, listeners: &mut Listeners) {
        if let Some(event) = self.event(session) {
            listeners.tell(&event);
        }
    }

    /// A session that started, as it is told on the socket: its program,
    /// what it is shown and what it may use.
    fn event(&self, path: &OwnedObjectPath) -> Option<Value> {
        let session = self.sessions.get(path)?;
        if !matches!(session.phase, Phase::Shown) {
            return None;
        }
        let streams = self.streams.values();
        let shown = streams.filter(|stream| stream.session == *path);
        let (mut outputs, mut windows) = (Vec::new(), Vec::new());
        for stream in shown {
            match &stream.source {
                Source::Output(output) => outputs.push(json!(output.name)),
                Source::Window(window) => windows.push(json!({
                    "identifier": window.identifier,
                    "app": window.app,
                    "title": window.title,
                })),
            }
        }
        let devices = session.remote.as_ref().map_or(0, |remote| remote.devices);
        Some(json!({
            "event": "session",
            "session": path.as_str(),
            "app": session.app,
            "outputs": outputs,
            "windows": windows,
            "devices": remote::device_names(devices),
        }))
    }

    /// The sessions that started, as a new listener is told of them.
    pub fn events(&self) -> Vec<Value> {
        let paths = self.sessions.keys();
        paths.filter_map(|path| self.event(path)).collect()
    }

    /// Ends a session the user stopped, telling its program: whether
    /// there was one.
    pub async fn stop(
        &mut self,
        session: &str,
        oriel: &mut Oriel,
        questions: &mut Questions,
        listeners: &mut Listeners,
        bus: &Connection,
    ) -> bool {
        let found = self.sessions.keys().find(|path| path.as_str() == session);
        let Some(path) = found.cloned() else {
            return false;
        };
        self.close(&path, true, oriel, questions, listeners, bus)
            .await;
        true
    }

    /// Opens a socket of libei's for a session of `RemoteDesktop` that
    /// started, one at most, offering the screens as they are now.
    async fn connect_to_eis(
        &mut self,
        session: &OwnedObjectPath,
        oriel: &mut Oriel,
    ) -> Result<std::os::fd::OwnedFd, String> {
        let found = self
            .sessions
            .get(session)
            .ok_or("there is no such session")?;
        let devices = found.remote.as_ref().map_or(0, |remote| remote.devices);
        if !matches!(found.phase, Phase::Shown) || devices == 0 {
            return Err("the session is not one that started to control the desktop".into());
        }
        if self.eis.has(session) {
            return Err("the session has its socket already".into());
        }
        let screens = offered(oriel, MONITOR).await?.outputs;
        let screens = screens.into_iter().map(|output| output.rect).collect();
        let socket = self.eis.connect(session, devices, screens);
        socket.map_err(|err| format!("no socket is made: {err}"))
    }

    /// Goes on with what came over a socket of libei's: what the program
    /// did is done, and once the socket is done with, what it held is let
    /// go of.
    async fn eis_said(&mut self, heard: remote::eis::Heard, oriel: &mut Oriel) {
        let Some(done) = self.eis.read(heard) else {
            return;
        };
        for input in done.inputs {
            self.notify(&done.session, input, oriel).await;
        }
        if done.over {
            self.let_go(&done.session, oriel).await;
        }
    }

    /// Lets go of what the program of a session holds down.
    async fn let_go(&mut self, session: &OwnedObjectPath, oriel: &mut Oriel) {
        let Some(found) = self.sessions.get_mut(session) else {
            return;
        };
        let app = found.app.clone();
        let held = found.remote.as_mut().map(|remote| remote.held.release());
        for input in held.into_iter().flatten() {
            if let Err(err) = oriel.ask(input.request(None)).await {
                eprintln!("{app}: {input:?} is not let go of: {err}");
            }
        }
    }

    /// Does what the program of a session of `RemoteDesktop` did, if the
    /// session is started and it may.
    async fn notify(&mut self, session: &OwnedObjectPath, input: remote::Input, oriel: &mut Oriel) {
        let Some(found) = self.sessions.get(session) else {
            return;
        };
        let may = found.remote.as_ref().map_or(0, |remote| remote.devices);
        if !matches!(found.phase, Phase::Shown) || may & input.device() == 0 {
            return;
        }
        let app = found.app.clone();
        let rect = match input.stream() {
            Some(node) => match self.place(session, node, oriel).await {
                Some(rect) => Some(rect),
                // Not one of its own.
                None => return,
            },
            None => None,
        };
        match oriel.ask(input.request(rect)).await {
            Ok(_) => {
                let found = self.sessions.get_mut(session);
                if let Some(remote) = found.and_then(|found| found.remote.as_mut()) {
                    remote.held.note(&input);
                }
            }
            Err(err) => eprintln!("{app}: {input:?} is not done: {err}"),
        }
    }

    /// Where a screen or a window a session shows, by its node, is on
    /// the desktop, as oriel said it was a moment ago at most.
    async fn place(
        &mut self,
        session: &OwnedObjectPath,
        node: u32,
        oriel: &mut Oriel,
    ) -> Option<[i32; 4]> {
        let stream = self.streams.values_mut();
        let mut stream = stream.filter(|stream| stream.session == *session);
        let stream = stream.find(|stream| stream.node == Some(node))?;
        if stream.placed.is_none_or(|at| at.elapsed() > FRESH) {
            stream.placed = Some(Instant::now());
            match &mut stream.source {
                Source::Output(output) => {
                    let now = offered(oriel, MONITOR).await.ok()?.outputs;
                    let now = now.into_iter().find(|now| now.name == output.name);
                    output.rect = now?.rect;
                }
                Source::Window(window) => {
                    let now = offered(oriel, WINDOW).await.ok()?.windows;
                    let mut now = now.into_iter();
                    let now = now.find(|now| now.identifier == window.identifier);
                    window.rect = now?.rect;
                }
            }
        }
        Some(match &stream.source {
            Source::Output(output) => output.rect,
            Source::Window(window) => window.rect,
        })
    }

    /// A session could not be started: its program is told, and what was
    /// started of it ends.
    fn failed(&mut self, session: &OwnedObjectPath) {
        if let Some(found) = self.sessions.get_mut(session)
            && let Phase::Starting { done, .. } = std::mem::replace(&mut found.phase, Phase::Made)
        {
            let _ = done.send(Err(FAILED));
        }
        self.streams.retain(|_, stream| stream.session != *session);
    }

    /// Ends a session, its screens and its object on the bus, and lets
    /// go of what its program held down; and tells the program, when it
    /// was not the one to end it.
    async fn close(
        &mut self,
        session: &OwnedObjectPath,
        tell: bool,
        oriel: &mut Oriel,
        questions: &mut Questions,
        listeners: &mut Listeners,
        bus: &Connection,
    ) {
        self.streams.retain(|_, stream| stream.session != *session);
        self.let_go(session, oriel).await;
        self.eis.close(session);
        let Some(found) = self.sessions.remove(session) else {
            return;
        };
        match found.phase {
            Phase::Asking { question, done, .. } => {
                questions.withdraw(question);
                let _ = done.send(Err(CANCELLED));
            }
            Phase::Starting { done, .. } => {
                let _ = done.send(Err(CANCELLED));
            }
            Phase::Shown => {
                listeners.tell(&json!({"event": "session-gone", "session": session.as_str()}));
            }
            Phase::Made => {}
        }
        let server = bus.object_server();
        if tell
            && let Ok(emitter) = zbus::object_server::SignalEmitter::new(bus, session.as_ref())
            && let Err(err) = bus::Session::closed(&emitter).await
        {
            eprintln!("{} is not told it closed: {err}", found.app);
        }
        let _ = server.remove::<bus::Session, _>(session).await;
    }
}

/// What oriel has to show of the kinds asked for.
async fn offered(oriel: &mut Oriel, types: u32) -> Result<Offered, String> {
    let mut offered = Offered::default();
    if types & MONITOR != 0 {
        let mut answer = oriel.ask(json!({"do": "outputs"})).await?;
        offered.outputs =
            serde_json::from_value(answer["outputs"].take()).map_err(|err| err.to_string())?;
    }
    if types & WINDOW != 0 {
        let answer = oriel.ask(json!({"do": "windows"})).await?;
        // An oriel older than the daemon does not say what windows are
        // called, and so has none to offer: the screens it still has.
        let windows: Vec<Value> = serde_json::from_value(answer).map_err(|err| err.to_string())?;
        let named = windows
            .into_iter()
            .filter(|window| window["identifier"].is_string());
        offered.windows = named
            .map(serde_json::from_value)
            .collect::<Result<_, _>>()
            .map_err(|err| err.to_string())?;
    }
    Ok(offered)
}

/// What the user chose among what was offered: `{"outputs": [name…],
/// "windows": [identifier…]}`, either of them left out when empty.
fn chosen(
    choice: Option<&Value>,
    offered: &Offered,
    multiple: bool,
) -> Result<Vec<Source>, Refusal> {
    let said = |key: &str| choice.and_then(|choice| choice.get(key));
    if choice.is_none_or(|choice| !choice.is_object())
        || (said("outputs").is_none() && said("windows").is_none())
    {
        return Err(Refusal::bad_request(
            "what to show is said as {\"outputs\": [name…], \"windows\": [identifier…]}",
        ));
    }
    let names = |key: &str| -> Result<Vec<String>, Refusal> {
        match said(key) {
            None => Ok(Vec::new()),
            Some(names) => serde_json::from_value(names.clone())
                .map_err(|_| Refusal::bad_request(format!("{key} is a list of names"))),
        }
    };
    let mut chosen: Vec<Source> = Vec::new();
    for name in names("outputs")? {
        let output = offered.outputs.iter().find(|output| output.name == name);
        let output =
            output.ok_or_else(|| Refusal::bad_request(format!("{name} was not offered")))?;
        let had = |source: &Source| matches!(source, Source::Output(had) if had.name == name);
        if !chosen.iter().any(had) {
            chosen.push(Source::Output(output.clone()));
        }
    }
    for identifier in names("windows")? {
        let window = offered
            .windows
            .iter()
            .find(|window| window.identifier == identifier);
        let window =
            window.ok_or_else(|| Refusal::bad_request(format!("{identifier} was not offered")))?;
        let had =
            |source: &Source| matches!(source, Source::Window(had) if had.identifier == identifier);
        if !chosen.iter().any(had) {
            chosen.push(Source::Window(window.clone()));
        }
    }
    match chosen.len() {
        0 => Err(Refusal::bad_request("nothing was chosen")),
        1 => Ok(chosen),
        _ if multiple => Ok(chosen),
        _ => Err(Refusal::bad_request("the program wants one thing shown")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offered() -> Offered {
        let output = |name: &str| Output {
            name: name.to_owned(),
            description: String::new(),
            rect: [0, 0, 100, 100],
        };
        Offered {
            outputs: vec![output("DP-1"), output("HDMI-A-1")],
            windows: vec![Window {
                identifier: "6aec3730-1".to_owned(),
                app: Some("org.example.Notes".to_owned()),
                title: None,
                rect: [10, 10, 300, 200],
            }],
        }
    }

    fn names(chosen: Vec<Source>) -> Vec<String> {
        let name = |source: Source| match source {
            Source::Output(output) => output.name,
            Source::Window(window) => window.identifier,
        };
        chosen.into_iter().map(name).collect()
    }

    #[test]
    fn only_what_was_offered_is_chosen_and_one_unless_more_are_wanted() {
        let offered = offered();
        let one = json!({"outputs": ["HDMI-A-1"]});
        assert_eq!(
            names(chosen(Some(&one), &offered, false).unwrap()),
            ["HDMI-A-1"]
        );
        let window = json!({"windows": ["6aec3730-1"]});
        assert_eq!(
            names(chosen(Some(&window), &offered, false).unwrap()),
            ["6aec3730-1"]
        );
        let both = json!({"outputs": ["DP-1", "HDMI-A-1", "DP-1"], "windows": ["6aec3730-1"]});
        assert_eq!(
            names(chosen(Some(&both), &offered, true).unwrap()),
            ["DP-1", "HDMI-A-1", "6aec3730-1"]
        );
        assert!(chosen(Some(&both), &offered, false).is_err());
        assert!(chosen(Some(&json!({"outputs": ["DP-2"]})), &offered, true).is_err());
        assert!(chosen(Some(&json!({"windows": ["6aec3730-2"]})), &offered, true).is_err());
        assert!(chosen(Some(&json!({"outputs": [], "windows": []})), &offered, true).is_err());
        assert!(chosen(Some(&json!({"outputs": "DP-1"})), &offered, true).is_err());
        assert!(chosen(Some(&json!({})), &offered, true).is_err());
        assert!(chosen(None, &offered, true).is_err());
    }

    #[test]
    fn a_window_is_told_of_by_its_size_alone() {
        let offered = offered();
        let shown = Source::Window(offered.windows[0].clone()).shown(7);
        assert_eq!(
            (shown.kind, shown.position, shown.size),
            (WINDOW, None, (300, 200))
        );
        let shown = Source::Output(offered.outputs[0].clone()).shown(8);
        assert_eq!((shown.kind, shown.position), (MONITOR, Some((0, 0))));
    }
}
