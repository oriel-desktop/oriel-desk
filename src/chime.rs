//! The sound loudness makes as it is changed, by its keys or the slider
//! of the quick settings: the freedesktop sound theme's
//! `audio-volume-change`, played by `pw-play` once the new loudness is
//! set, so that it is heard at that loudness. One asked for while the
//! one before is still heard is left out, so that a key held or a
//! slider dragged is not a crowd of them.

use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

const SOUND: &str = "/usr/share/sounds/freedesktop/stereo/audio-volume-change.oga";

static PLAYING: AtomicBool = AtomicBool::new(false);

/// Plays it and waits for it to end, so it is called off the UI thread
/// (from what `Follower::act` does there).
pub fn volume_changed() {
    if PLAYING.swap(true, Ordering::AcqRel) {
        return;
    }
    let played = Command::new("pw-play")
        .args(["--media-role", "Event"])
        .args(["--properties", "{ node.name = \"oriel-desk\" }"])
        .arg(SOUND)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if let Err(e) = played {
        log::debug!("pw-play: {e}");
    }
    PLAYING.store(false, Ordering::Release);
}
