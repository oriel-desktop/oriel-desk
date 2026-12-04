//! What is playing: the players that say so over MPRIS, followed on the
//! session bus (`bus`) and kept here as signals, with the one that is
//! meant — the one turned to, else the one that plays, else the first —
//! and what can be done to it; `view` is what both show of it.
//! oriel-desk's bar and oriel-desk-lock's face share these files (the
//! lock by `#[path]`), each following the players for itself.

mod bus;
pub mod view;

use std::cell::OnceCell;
use std::path::PathBuf;

use oriel_ui::*;
use tokio::sync::mpsc::UnboundedSender;

use bus::{Ask, News};

/// A player as it says it is.
#[derive(Debug, Clone, PartialEq)]
pub struct Player {
    /// Its name on the bus, by which it is told things.
    pub name: String,
    /// What it calls itself (`Firefox`).
    pub identity: String,
    pub playing: bool,
    pub title: String,
    pub artist: String,
    /// The track's picture, when it is a file here.
    pub art: Option<PathBuf>,
    /// How long the track is and how far along, in seconds; the length is
    /// 0 when not known.
    pub length: f64,
    pub position: f64,
    pub can_control: bool,
    pub can_play: bool,
    pub can_pause: bool,
    pub can_next: bool,
    pub can_previous: bool,
}

impl Player {
    /// Whether it may be played on, or stopped, as it is now.
    pub fn can_toggle(&self) -> bool {
        self.can_control
            && if self.playing {
                self.can_pause
            } else {
                self.can_play
            }
    }

    /// Its title on one line, or what it calls itself.
    pub fn heading(&self) -> String {
        let one: Vec<&str> = self.title.split_whitespace().collect();
        if one.is_empty() {
            self.identity.clone()
        } else {
            one.join(" ")
        }
    }
}

#[derive(Clone, Copy)]
pub struct Players {
    /// In the order they came.
    pub all: Signal<Vec<Player>>,
    /// The one turned to, while it is there.
    chosen: Signal<Option<String>>,
    /// The one meant.
    pub meant: Memo<Option<Player>>,
}

thread_local! {
    static PLAYERS: OnceCell<(Players, UnboundedSender<Ask>)> = const { OnceCell::new() };
}

/// Starts following the players. Called once, before anything asks.
pub fn start() {
    let all = signal(Vec::<Player>::new());
    let chosen = signal(None::<String>);
    let meant = memo(move || {
        all.with(|all| {
            let chosen = chosen.get();
            all.iter()
                .find(|p| Some(&p.name) == chosen.as_ref())
                .or_else(|| all.iter().find(|p| p.playing))
                .or_else(|| all.first())
                .cloned()
        })
    });
    let ui = UiDispatcher::current();
    let asks = bus::start(move |news| ui.post(move || heard(news)));
    PLAYERS.with(|c| {
        let _ = c.set((Players { all, chosen, meant }, asks));
    });
}

pub fn players() -> Players {
    PLAYERS.with(|c| c.get().expect("player::start was called").0)
}

fn ask(a: Ask) {
    PLAYERS.with(|c| {
        if let Some((_, asks)) = c.get() {
            let _ = asks.send(a);
        }
    });
}

fn heard(news: News) {
    let p = players();
    match news {
        News::Player(player) => {
            p.all
                .update(|all| match all.iter_mut().find(|x| x.name == player.name) {
                    Some(old) if *old != player => *old = player,
                    Some(_) => {}
                    None => all.push(player),
                })
        }
        News::Gone(name) => p.all.update(|all| all.retain(|x| x.name != name)),
        News::Position(name, at) => p.all.update(|all| {
            if let Some(x) = all.iter_mut().find(|x| x.name == name) {
                x.position = at;
            }
        }),
    }
}

impl Players {
    /// Turns to the next player, or the one before.
    pub fn turn(&self, by: i32) {
        let all = self.all.get_untracked();
        if all.is_empty() {
            return;
        }
        let at = self
            .meant
            .get_untracked()
            .and_then(|m| all.iter().position(|p| p.name == m.name))
            .unwrap_or(0) as i32;
        let n = all.len() as i32;
        let to = (at + by).rem_euclid(n) as usize;
        self.chosen.set(Some(all[to].name.clone()));
    }
}

pub fn play_pause(p: &Player) {
    if p.can_toggle() {
        ask(Ask::Call(p.name.clone(), "PlayPause"));
    }
}

/// Pauses it, if it is playing and can be.
pub fn pause(p: &Player) {
    if p.playing && p.can_control && p.can_pause {
        ask(Ask::Call(p.name.clone(), "Pause"));
    }
}

pub fn next(p: &Player) {
    if p.can_control && p.can_next {
        ask(Ask::Call(p.name.clone(), "Next"));
    }
}

pub fn previous(p: &Player) {
    if p.can_control && p.can_previous {
        ask(Ask::Call(p.name.clone(), "Previous"));
    }
}

pub fn stop(p: &Player) {
    if p.can_control {
        ask(Ask::Call(p.name.clone(), "Stop"));
    }
}

/// Asks how far along it is, which comes back as its `position`.
pub fn ask_position(p: &Player) {
    ask(Ask::Position(p.name.clone()));
}

/// The keyboard's keys for these, as the compositor's shortcuts: each
/// one's name and its keys.
pub const KEYS: [(&str, &[&str]); 4] = [
    ("play-pause", &["XF86AudioPlay", "XF86AudioPause"]),
    ("stop", &["XF86AudioStop"]),
    ("next", &["XF86AudioNext"]),
    ("previous", &["XF86AudioPrev"]),
];

/// Does what a key of `KEYS` is for to the player meant.
pub fn key(name: &str) {
    let Some(p) = players().meant.get_untracked() else {
        return;
    };
    match name {
        "play-pause" => play_pause(&p),
        "stop" => stop(&p),
        "next" => next(&p),
        "previous" => previous(&p),
        _ => {}
    }
}
