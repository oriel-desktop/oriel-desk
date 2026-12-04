//! What the user chose for notifications: whether new ones pop up
//! (`quiet` is do-not-disturb) and whether they are heard. Kept in a
//! file of the service's own, so that they hold across sessions; the
//! service is the one place they are, so that every view agrees.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub quiet: bool,
    pub sound: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            quiet: false,
            sound: true,
        }
    }
}

/// Where they are kept unless said: `$XDG_STATE_HOME/oriel-notify/settings.json`.
pub fn default_path() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state")))?;
    Some(state.join("oriel-notify/settings.json"))
}

impl Settings {
    /// What the file says; the defaults where it is not there or cannot
    /// be read.
    pub fn read(path: &Path) -> Self {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                log::warn!("{}: {e}", path.display());
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    /// Writes them beside the file and puts that in its place, so that
    /// there is never half of one.
    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let new = path.with_extension("json.new");
        std::fs::write(&new, serde_json::to_vec_pretty(self).unwrap_or_default())?;
        std::fs::rename(new, path)
    }
}
