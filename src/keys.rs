//! The desk's keys, which it asks the compositor for as shortcuts
//! (`bind-shortcut`, by `crate::compositor` on every connection): Super
//! by itself for the overview, the keys for sound and the microphone,
//! for the backlight, Print Screen and Super+Shift+S for an area of the
//! screen (`crate::screenshot`), Super+V for what was copied lately
//! (`crate::clipboard`), and those for what is playing (`crate::player`).
//! What the sound and the backlight are turned to is shown for a moment
//! over the bar (`crate::osd`), and loudness changed is heard
//! (`crate::chime`).
//!
//! The compositor tells a key going down and coming up, not its repeats:
//! the keys for loudness and brightness are done again here while held,
//! as a keyboard repeats.

use std::cell::Cell;
use std::time::{Duration, Instant};

use oriel_ui::*;
use oriel_ui_lucide::{MIC, MIC_OFF, SUN, SUN_DIM, SUN_MEDIUM};

use crate::lang::tr;
use crate::machine::power::{backlight, set_brightness};
use crate::machine::sound::{Kind, set_mute, set_volume};
use crate::status::{status, volume_icon};

/// The desk's own shortcuts: each one's name and its keys.
const OWN: [(&str, &[&str]); 10] = [
    ("overview", &["Super"]),
    ("volume-up", &["XF86AudioRaiseVolume"]),
    ("volume-down", &["XF86AudioLowerVolume"]),
    ("mute", &["XF86AudioMute"]),
    ("mic-mute", &["XF86AudioMicMute"]),
    ("brightness-up", &["XF86MonBrightnessUp"]),
    ("brightness-down", &["XF86MonBrightnessDown"]),
    ("screenshot", &["Print"]),
    ("screenshot-area", &["Super+Shift+S"]),
    ("clipboard", &["Super+V"]),
];

/// All the shortcuts the desk asks for.
pub fn all() -> impl Iterator<Item = (&'static str, &'static [&'static str])> {
    OWN.into_iter().chain(crate::player::KEYS)
}

/// How much one press changes loudness or brightness: a twentieth.
const STEP: f32 = 0.05;
/// How long a key is held before it repeats, and how often then.
const DELAY: Duration = Duration::from_millis(400);
const RATE: Duration = Duration::from_millis(80);
/// How long what a key set is taken as what is so, before the service
/// has said it back.
const FRESH: Duration = Duration::from_millis(1500);

thread_local! {
    /// The key held that repeats, by a number of its own, so that the
    /// repeating stops when it comes up or another goes down.
    static HELD: Cell<u64> = const { Cell::new(0) };
    /// Loudness and brightness as last set by a key, and when.
    static VOLUME: Cell<Option<(f32, Instant)>> = const { Cell::new(None) };
    static LIGHT: Cell<Option<(f32, Instant)>> = const { Cell::new(None) };
}

/// A shortcut of the desk's went down (`pressed`) or came up.
pub fn shortcut(name: &str, pressed: bool) {
    let repeats = matches!(
        name,
        "volume-up" | "volume-down" | "brightness-up" | "brightness-down"
    );
    let held = HELD.with(|h| {
        h.set(h.get() + 1);
        h.get()
    });
    if !pressed {
        return;
    }
    let Some(act) = action(name) else {
        crate::player::key(name);
        return;
    };
    act();
    if repeats {
        spawn_local(async move {
            sleep(DELAY).await;
            while HELD.with(Cell::get) == held {
                act();
                sleep(RATE).await;
            }
        })
        .detach();
    }
}

fn action(name: &str) -> Option<fn()> {
    Some(match name {
        "overview" => crate::compositor::toggle_overview,
        "volume-up" => || volume(STEP),
        "volume-down" => || volume(-STEP),
        "mute" => mute,
        "mic-mute" => mic_mute,
        "brightness-up" => || brightness(STEP),
        "brightness-down" => || brightness(-STEP),
        "screenshot" => crate::screenshot::take,
        "screenshot-area" => crate::screenshot::choose,
        "clipboard" => crate::clipboard::toggle_history,
        _ => return None,
    })
}

/// What was last set, while it is fresh.
fn fresh(cell: &'static std::thread::LocalKey<Cell<Option<(f32, Instant)>>>) -> Option<f32> {
    cell.with(Cell::get)
        .filter(|(_, at)| at.elapsed() < FRESH)
        .map(|(v, _)| v)
}

/// A level moved by a step, onto the steps.
fn stepped(from: f32, by: f32) -> f32 {
    ((from / STEP).round() * STEP + by).clamp(0.0, 1.0)
}

fn volume(by: f32) {
    let sound = status().sound;
    let Some(s) = sound.shown.get_untracked().filter(|s| s.there) else {
        return;
    };
    let Some(node) = s.node.clone() else { return };
    let v = stepped(fresh(&VOLUME).unwrap_or(s.volume), by);
    VOLUME.with(|c| c.set(Some((v, Instant::now()))));
    sound.act(move || {
        set_volume(Kind::Sink, &node, v)?;
        crate::chime::volume_changed();
        Ok(())
    });
    let glyph = volume_icon(&crate::status::Sound {
        volume: v,
        muted: false,
        ..s
    });
    crate::osd::show(glyph, Some(v), None);
}

fn mute() {
    let sound = status().sound;
    let Some(s) = sound.shown.get_untracked().filter(|s| s.there) else {
        return;
    };
    let Some(node) = s.node.clone() else { return };
    let muted = !s.muted;
    sound.act(move || set_mute(Kind::Sink, &node, muted));
    show_volume(&crate::status::Sound { muted, ..s });
}

/// Shows over the bar how loud what plays is, as `s` has it.
pub fn show_volume(s: &crate::status::Sound) {
    let level = if s.muted { 0.0 } else { s.volume };
    crate::osd::show(volume_icon(s), Some(level), None);
}

fn mic_mute() {
    let sound = status().sound;
    let Some(node) = sound.shown.get_untracked().and_then(|s| s.input) else {
        return;
    };
    let muted = !node.muted;
    sound.act(move || set_mute(Kind::Source, &node, muted));
    let (glyph, words) = if muted {
        (MIC_OFF, tr!("Microphone off"))
    } else {
        (MIC, tr!("Microphone on"))
    };
    crate::osd::show(glyph, None, Some(words));
}

fn brightness(by: f32) {
    // The backlight is a file to read, and is set through logind: both
    // off this thread.
    background(backlight, move |light| {
        let Some((device, now, max)) = light else {
            return;
        };
        let from = fresh(&LIGHT).unwrap_or(now as f32 / max as f32);
        // Never all the way down: on some screens that is off.
        let v = stepped(from, by).max(0.01);
        LIGHT.with(|c| c.set(Some((v, Instant::now()))));
        let value = (v * max as f32).round() as u32;
        std::thread::spawn(move || {
            if let Err(e) = set_brightness(&device, value) {
                log::warn!("the backlight: {e}");
            }
        });
        let glyph = match v {
            v if v < 0.34 => SUN_DIM,
            v if v < 0.67 => SUN_MEDIUM,
            _ => SUN,
        };
        crate::osd::show(glyph, Some(v), None);
    });
}
