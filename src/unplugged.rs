//! The players paused when the headphones they played into are taken out,
//! as a phone does, so that what was meant for one pair of ears does not
//! go on aloud. PipeWire moves the sound to what is left by itself; that
//! it should stop is the desktop's to say (`pause-unplugged` in
//! `oriel.desk`, on while unset).
//!
//! Taken out is: what plays was headphones, now plays aloud, and those
//! headphones are no longer there as headphones (Bluetooth's or USB's
//! gone, or the card's jack pulled so that it is back on its speakers).
//! Choosing the speakers oneself leaves the headphones there, and a
//! headset that changes how it is joined is headphones still, so neither
//! pauses anything.
//!
//! Whenever what plays changes otherwise — another device, or the card's
//! jack going between headphones and speakers — how loud the new one is
//! is shown over the bar, as the loudness keys show it.

use oriel_ui::*;

use crate::config::{self, DESK};
use crate::player::{self, players};
use crate::status::{Sound, status};

fn on() -> bool {
    config::get(DESK, "pause-unplugged")
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

/// Starts watching. Called once, after `status::start` and `player::start`.
pub fn start() {
    let sound = status().sound.shown;
    // The headphones that were playing, by name.
    let mut was: Option<String> = None;
    // What played and whether it was headphones, to tell it changed; at
    // first nothing, so that the desk starting shows nothing.
    let mut playing: Option<(String, bool)> = None;
    effect(move || {
        // Nothing is known while the sound server is away, so nothing is
        // taken to have been taken out.
        let Some(s) = sound.get().filter(|s| s.there) else {
            return;
        };
        let now = (s.output.clone(), s.headphones);
        let before = playing.replace(now.clone());
        if before.is_some_and(|b| b != now) && s.node.is_some() {
            crate::keys::show_volume(&s);
        }
        let before = std::mem::replace(&mut was, s.headphones.then(|| s.output.clone()));
        if before.is_some_and(|b| taken_out(&b, &s)) && on() {
            for p in players().all.get_untracked() {
                player::pause(&p);
            }
        }
    });
}

/// Whether the headphones `was` names, which were playing, have been taken
/// out, as `now` has it.
fn taken_out(was: &str, now: &Sound) -> bool {
    !now.headphones && !now.outputs.iter().any(|o| o.id == was && o.headphones)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::state::Output;

    fn sound(output: &str, outputs: &[(&str, bool)]) -> Sound {
        let outputs: Vec<Output> = outputs
            .iter()
            .map(|&(id, headphones)| Output {
                id: id.into(),
                name: id.into(),
                headphones,
            })
            .collect();
        Sound {
            there: true,
            headphones: outputs.iter().any(|o| o.id == output && o.headphones),
            output: output.into(),
            outputs,
            ..Default::default()
        }
    }

    #[test]
    fn the_jack_pulled() {
        assert!(taken_out("card", &sound("card", &[("card", false)])));
    }

    #[test]
    fn bluetooth_gone() {
        assert!(taken_out("bt", &sound("card", &[("card", false)])));
        assert!(taken_out("bt", &sound("", &[])));
    }

    #[test]
    fn the_speakers_chosen() {
        assert!(!taken_out(
            "bt",
            &sound("card", &[("card", false), ("bt", true)])
        ));
    }

    #[test]
    fn other_headphones() {
        assert!(!taken_out("bt", &sound("card", &[("card", true)])));
        assert!(!taken_out(
            "bt",
            &sound("bt-headset", &[("bt-headset", true)])
        ));
    }
}
