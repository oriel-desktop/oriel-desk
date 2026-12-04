//! What the user let a program be shown, or do, again without being
//! asked: a grant. A program asks for one by how long it would keep it
//! (`persist_mode`: for as long as it runs, or until the user takes it
//! back), and the user says yes or no to that with the screens or
//! windows they choose. The portal hands the program a token for it, and
//! when the program gives that token back in a later session, hands back
//! what this backend said of the grant (`restore_data`); the session
//! then starts with what was chosen, as long as it is all still there,
//! and asks the user as ever when it is not.
//!
//! What the portal is told of a grant is only its name. What it is, is
//! kept here: the portal stores what it was told again whenever a
//! session closes, so a grant the user took back on the interface's App
//! permissions page would come back if the portal kept it, and here it
//! stays gone. A grant until taken back is written down in a file of its
//! own (`grants.json`, `crate::store`), not in oriel-config with the
//! desktop's settings: those anyone may change, and a grant is what the
//! user allowed, not how they like the desktop. One for as long as the
//! program runs is only here, since the portal forgets those as soon as
//! the program is gone.
//!
//! What was chosen is kept as the user would know it again: a screen by
//! its name and what it is (its make and model, as oriel read them), a
//! window by its program and title. What oriel calls a window lasts only
//! as long as the window does.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Output, Source, Window};
use crate::ipc::Listeners;

/// How long a grant lasts, as `persist_mode` says it: while the program
/// runs (1), or until taken back.
pub const PERSISTENT: u32 = 2;

/// What a grant is for: showing screens, or controlling the desktop
/// (and perhaps seeing it too). Each is a permission of its own on the
/// socket, by the name of the portal's own table for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    ScreenCast,
    RemoteDesktop,
}

pub const KINDS: [Kind; 2] = [Kind::ScreenCast, Kind::RemoteDesktop];

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::ScreenCast => "screencast",
            Kind::RemoteDesktop => "remote-desktop",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        KINDS.into_iter().find(|kind| kind.name() == name)
    }
}

/// What was chosen, as it is kept: the screens and windows, and the
/// kinds of device, as `remote::DEVICE_TYPES` says it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Chosen {
    #[serde(default)]
    pub outputs: Vec<SeenOutput>,
    #[serde(default)]
    pub windows: Vec<SeenWindow>,
    #[serde(default)]
    pub devices: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeenOutput {
    pub name: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeenWindow {
    pub app: Option<String>,
    pub title: Option<String>,
}

impl Chosen {
    /// What is kept of what is shown, and of the devices allowed.
    pub(super) fn of(sources: &[Source], devices: u32) -> Self {
        let mut chosen = Chosen {
            devices,
            ..Chosen::default()
        };
        for source in sources {
            match source {
                Source::Output(output) => chosen.outputs.push(SeenOutput {
                    name: output.name.clone(),
                    description: output.description.clone(),
                }),
                Source::Window(window) => chosen.windows.push(SeenWindow {
                    app: window.app.clone(),
                    title: window.title.clone(),
                }),
            }
        }
        chosen
    }

    /// What it chose, as it is now among what is offered: nothing, when
    /// any of it is not there, or it chose nothing to show.
    pub(super) fn found(&self, outputs: &[Output], windows: &[Window]) -> Option<Vec<Source>> {
        let mut sources: Vec<Source> = Vec::new();
        for seen in &self.outputs {
            let output = seen.find(outputs)?;
            let had = |had: &Source| matches!(had, Source::Output(had) if had.name == output.name);
            if !sources.iter().any(had) {
                sources.push(Source::Output(output.clone()));
            }
        }
        for seen in &self.windows {
            let window = seen.find(windows)?;
            let had = |had: &Source| {
                matches!(had, Source::Window(had) if had.identifier == window.identifier)
            };
            if !sources.iter().any(had) {
                sources.push(Source::Window(window.clone()));
            }
        }
        (!sources.is_empty()).then_some(sources)
    }
}

impl SeenOutput {
    /// The screen it is now: the one of the same make by the same name,
    /// or else the only one of that make, wherever it was plugged in.
    fn find<'a>(&self, outputs: &'a [Output]) -> Option<&'a Output> {
        let same = || {
            outputs
                .iter()
                .filter(|output| output.description == self.description)
        };
        same()
            .find(|output| output.name == self.name)
            .or_else(|| only(same()))
    }
}

impl SeenWindow {
    /// The window it is now: one of the same program with the same title,
    /// or else the only window of that program.
    fn find<'a>(&self, windows: &'a [Window]) -> Option<&'a Window> {
        let same = || windows.iter().filter(|window| window.app == self.app);
        let titled = same().find(|window| window.title == self.title);
        // A window of no program is known again by its title alone.
        titled.or_else(|| only(same().filter(|_| self.app.is_some())))
    }
}

/// The one thing there is, if there is exactly one.
fn only<T>(mut all: impl Iterator<Item = T>) -> Option<T> {
    let one = all.next()?;
    all.next().is_none().then_some(one)
}

/// A grant: whose it is, what for, how long it lasts and what it chose.
#[derive(Clone, Debug, PartialEq)]
pub struct Grant {
    pub app: String,
    pub kind: Kind,
    pub mode: u32,
    pub chosen: Chosen,
}

/// The grants there are, by name, and the file those until taken back
/// are written in.
#[derive(Default)]
pub struct Grants {
    kept: HashMap<String, Grant>,
    file: Option<PathBuf>,
}

/// A grant as the file has it, by its name.
#[derive(Serialize, Deserialize)]
struct Written {
    kind: String,
    app: String,
    chosen: Chosen,
}

impl Grants {
    /// Those in the file (none, when there is none); one that cannot be
    /// read is passed by. Without a file, they are kept until the daemon
    /// ends.
    pub fn load(file: Option<PathBuf>) -> Self {
        let mut grants = Self {
            kept: HashMap::new(),
            file,
        };
        let Some(file) = &grants.file else {
            return grants;
        };
        let written: BTreeMap<String, Value> = match std::fs::read(file) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|err| {
                eprintln!("{}: {err}", file.display());
                BTreeMap::new()
            }),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(err) => {
                eprintln!("what programs may have again is not read: {}: {err}", file.display());
                BTreeMap::new()
            }
        };
        for (id, written) in written {
            let written: Option<Written> = serde_json::from_value(written).ok();
            let Some((kind, written)) =
                written.and_then(|written| Some((Kind::named(&written.kind)?, written)))
            else {
                eprintln!("the grant {id} is not understood");
                continue;
            };
            let grant = Grant {
                app: written.app,
                kind,
                mode: PERSISTENT,
                chosen: written.chosen,
            };
            grants.kept.insert(id, grant);
        }
        grants
    }

    /// Writes down those until taken back, all of them in place of what
    /// the file had.
    fn write(&self) -> Result<(), String> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let written: BTreeMap<&str, Written> = self
            .kept
            .iter()
            .filter(|(_, grant)| grant.mode == PERSISTENT)
            .map(|(id, grant)| {
                let written = Written {
                    kind: grant.kind.name().to_owned(),
                    app: grant.app.clone(),
                    chosen: grant.chosen.clone(),
                };
                (id.as_str(), written)
            })
            .collect();
        crate::store::write(file, &json!(written))
    }

    /// Takes out the grant by that name, if it is the program's, for
    /// that: the portal handed it back, and no longer has it.
    pub fn take(
        &mut self,
        id: &str,
        app: &str,
        kind: Kind,
        listeners: &mut Listeners,
    ) -> Option<Grant> {
        let grant = self.kept.get(id)?;
        if grant.app != app || grant.kind != kind {
            return None;
        }
        let was = self.apps(kind);
        let grant = self.kept.remove(id)?;
        if grant.mode == PERSISTENT
            && let Err(err) = self.write()
        {
            eprintln!("the grant {id} is not crossed out: {err}");
        }
        self.tell(kind, was, listeners);
        Some(grant)
    }

    /// Keeps a grant by that name, in place of what it was; written down
    /// when it lasts until taken back, as one for as long as the program
    /// runs goes with the daemon.
    pub fn keep(&mut self, id: String, grant: Grant, listeners: &mut Listeners) {
        let kind = grant.kind;
        let was = self.apps(kind);
        let app = grant.app.clone();
        let written = grant.mode == PERSISTENT
            || self.kept.get(&id).is_some_and(|had| had.mode == PERSISTENT);
        self.kept.insert(id, grant);
        if written && let Err(err) = self.write() {
            eprintln!("{app}: the grant is not written down: {err}");
        }
        self.tell(kind, was, listeners);
    }

    /// Forgets every grant of a program for that, so that it is asked
    /// again the next time.
    pub fn forget_app(
        &mut self,
        kind: Kind,
        app: &str,
        listeners: &mut Listeners,
    ) -> Result<(), String> {
        let was = self.apps(kind);
        self.kept
            .retain(|_, grant| grant.kind != kind || grant.app != app);
        self.tell(kind, was, listeners);
        self.write()
    }

    /// The programs that have a grant for that until it is taken back,
    /// each said to be allowed, as the socket tells of permissions.
    /// Those for as long as they run go with them, and are not told of.
    pub fn apps(&self, kind: Kind) -> Value {
        let apps: BTreeMap<&str, &str> = self
            .kept
            .values()
            .filter(|grant| grant.kind == kind && grant.mode == PERSISTENT)
            .map(|grant| (grant.app.as_str(), "yes"))
            .collect();
        json!(apps)
    }

    /// What a listener is told of each kind, as though it had just
    /// changed.
    pub fn events(&self) -> impl Iterator<Item = Value> + '_ {
        KINDS.into_iter().map(|kind| self.event(kind))
    }

    fn event(&self, kind: Kind) -> Value {
        json!({"event": "permission", "permission": kind.name(), "apps": self.apps(kind)})
    }

    /// Tells of a kind whose programs changed.
    fn tell(&self, kind: Kind, was: Value, listeners: &mut Listeners) {
        if self.apps(kind) != was {
            listeners.tell(&self.event(kind));
        }
    }
}

/// A name for a new grant, which nobody can guess.
pub fn name() -> String {
    let mut bytes = [0u8; 16];
    let read = std::fs::File::open("/dev/urandom").and_then(|mut random| random.read_exact(&mut bytes));
    if let Err(err) = read {
        // Not to be guessed, but at least not made twice.
        eprintln!("/dev/urandom: {err}");
        let now = crate::store::now().to_le_bytes();
        bytes[..8].copy_from_slice(&now);
        bytes[8..12].copy_from_slice(&std::process::id().to_le_bytes());
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(name: &str, description: &str) -> Output {
        Output {
            name: name.to_owned(),
            description: description.to_owned(),
            rect: [0, 0, 100, 100],
        }
    }

    fn window(identifier: &str, app: Option<&str>, title: &str) -> Window {
        Window {
            identifier: identifier.to_owned(),
            app: app.map(str::to_owned),
            title: Some(title.to_owned()),
            rect: [0, 0, 100, 100],
        }
    }

    fn names(sources: Option<Vec<Source>>) -> Option<Vec<String>> {
        let name = |source: Source| match source {
            Source::Output(output) => output.name,
            Source::Window(window) => window.identifier,
        };
        Some(sources?.into_iter().map(name).collect())
    }

    #[test]
    fn a_screen_is_found_by_its_make_where_it_is_now() {
        let dell = output("DP-1", "Dell U2720Q 1234");
        let chosen = Chosen::of(&[Source::Output(dell.clone())], 0);
        // Where it was.
        let now = [output("HDMI-A-1", "LG 27UL"), dell.clone()];
        assert_eq!(names(chosen.found(&now, &[])), Some(vec!["DP-1".into()]));
        // Plugged in elsewhere.
        let moved = [output("DP-2", "Dell U2720Q 1234")];
        assert_eq!(names(chosen.found(&moved, &[])), Some(vec!["DP-2".into()]));
        // Gone, or another in its place.
        let other = [output("DP-1", "LG 27UL")];
        assert_eq!(names(chosen.found(&other, &[])), None);
        // Two of the same make, neither where it was: not guessed.
        let two = [output("DP-2", "oriel output"), output("DP-3", "oriel output")];
        let same = Chosen::of(&[Source::Output(output("DP-1", "oriel output"))], 0);
        assert_eq!(names(same.found(&two, &[])), None);
    }

    #[test]
    fn a_window_is_found_by_its_program_and_title() {
        let notes = window("a-1", Some("org.example.Notes"), "Notes");
        let chosen = Chosen::of(&[Source::Window(notes)], 0);
        // Made again, by another name.
        let again = [window("b-1", Some("org.example.Notes"), "Notes")];
        assert_eq!(names(chosen.found(&[], &again)), Some(vec!["b-1".into()]));
        // Its title changed, but it is the program's only window.
        let renamed = [window("b-1", Some("org.example.Notes"), "Shopping")];
        assert_eq!(names(chosen.found(&[], &renamed)), Some(vec!["b-1".into()]));
        // Two, neither by that title: the user is asked.
        let two = [
            window("b-1", Some("org.example.Notes"), "Shopping"),
            window("b-2", Some("org.example.Notes"), "Work"),
        ];
        assert_eq!(names(chosen.found(&[], &two)), None);
        // Of another program, it is not that window.
        let other = [window("b-1", Some("org.example.Paint"), "Notes")];
        assert_eq!(names(chosen.found(&[], &other)), None);
        // Nothing chosen is nothing found.
        assert_eq!(names(Chosen::default().found(&[], &again)), None);
    }

    #[test]
    fn grants_until_taken_back_are_written_down_and_told_of() {
        let dir = std::env::temp_dir().join(format!("xdg-desktop-portal-oriel-grants-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("grants.json");
        let loaded = || Grants::load(Some(file.clone())).kept;
        let (lines, mut heard) = tokio::sync::mpsc::channel(8);
        let mut listeners = Listeners::default();
        listeners.add(oriel_ipc::server::Subscriber::new(lines), ());
        let mut grants = Grants::load(Some(file.clone()));
        let grant = |app: &str, mode| Grant {
            app: app.to_owned(),
            kind: Kind::ScreenCast,
            mode,
            chosen: Chosen::of(&[Source::Output(output("DP-1", "Dell"))], 0),
        };

        // For as long as it runs: not written, not told.
        grants.keep("a".into(), grant("org.example.Call", 1), &mut listeners);
        assert!(heard.try_recv().is_err());
        assert!(loaded().is_empty());
        // Only the program's own, for that, is taken out.
        let mut take = |app, kind| grants.take("a", app, kind, &mut listeners);
        assert!(take("org.example.Other", Kind::ScreenCast).is_none());
        assert!(take("org.example.Call", Kind::RemoteDesktop).is_none());
        assert!(take("org.example.Call", Kind::ScreenCast).is_some());
        assert!(take("org.example.Call", Kind::ScreenCast).is_none());

        // Until taken back: written, and told.
        grants.keep("b".into(), grant("org.example.Call", PERSISTENT), &mut listeners);
        let told: Value = serde_json::from_str(&heard.try_recv().unwrap()).unwrap();
        assert_eq!(told["permission"], "screencast");
        assert_eq!(told["apps"], json!({"org.example.Call": "yes"}));
        assert_eq!(loaded()["b"], grant("org.example.Call", PERSISTENT));

        // Taken back, all of the program's go.
        grants
            .forget_app(Kind::ScreenCast, "org.example.Call", &mut listeners)
            .unwrap();
        let told: Value = serde_json::from_str(&heard.try_recv().unwrap()).unwrap();
        assert_eq!(told["apps"], json!({}));
        assert!(grants.kept.is_empty());
        assert!(loaded().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
