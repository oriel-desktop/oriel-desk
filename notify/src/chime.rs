//! What a notification sounds like when it comes: a sound of the
//! freedesktop sound theme (or the one the notification names) played
//! by `pw-play`. One asked for while the
//! one before is still heard is left out, so that a burst of them is
//! heard once. To PipeWire it is a program like any other, known by the
//! name of its node.

use std::path::PathBuf;

use tokio::process::{Child, Command};

use crate::notification::{Sound, Urgency};

const THEME: &str = "/usr/share/sounds/freedesktop/stereo";

#[derive(Default)]
pub struct Chime {
    playing: Option<Child>,
}

impl Chime {
    pub fn play(&mut self, urgency: Urgency, sound: Option<&Sound>) {
        if let Some(child) = &mut self.playing
            && matches!(child.try_wait(), Ok(None))
        {
            return;
        }
        let named = |name: &str| PathBuf::from(format!("{THEME}/{name}.oga"));
        let file = match sound {
            Some(Sound::File(path)) => path.clone(),
            Some(Sound::Named(name)) if named(name).exists() => named(name),
            _ if urgency == Urgency::Critical => named("dialog-warning"),
            _ => named("message-new-instant"),
        };
        let child = Command::new("pw-play")
            .args(["--media-role", "Event"])
            .args(["--properties", "{ node.name = \"oriel-notify\" }"])
            .arg(file)
            .kill_on_drop(false)
            .spawn();
        match child {
            Ok(child) => self.playing = Some(child),
            Err(e) => log::debug!("pw-play: {e}"),
        }
    }
}
