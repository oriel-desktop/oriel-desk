//! What is kept from one run to the next, in
//! `$XDG_CONFIG_HOME/oriel-record/settings.json`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::audio::Sound;
use crate::encode::{Codec, Quality};
use crate::mux::Container;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, rename_all = "kebab-case")]
pub struct Settings {
    pub codec: Codec,
    pub quality: Quality,
    /// The most pictures a second; fewer come while little changes.
    pub fps: u32,
    pub sound: Sound,
    /// Whether the pointer is drawn into the picture.
    pub cursor: bool,
    pub container: Container,
    /// Where recordings go; empty for `Screencasts` in the user's videos.
    pub folder: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            codec: Codec::default(),
            quality: Quality::default(),
            fps: 60,
            sound: Sound::default(),
            cursor: true,
            container: Container::default(),
            folder: String::new(),
        }
    }
}

impl Settings {
    /// What is in the file, or the defaults if that cannot be read.
    pub fn load(path: &Path) -> Self {
        let text = std::fs::read_to_string(path);
        let settings = text.ok().and_then(|text| serde_json::from_str(&text).ok());
        settings.unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self).expect("settings are plain data");
        std::fs::write(path, text)
    }

    /// Where recordings go.
    pub fn folder(&self) -> PathBuf {
        match self.folder.is_empty() {
            true => videos().join("Screencasts"),
            false => PathBuf::from(&self.folder),
        }
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| "/".into(), PathBuf::from)
}

/// `~/.config`, or where `XDG_CONFIG_HOME` puts it.
pub fn config_directory() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|path| !path.is_empty())
        .map_or_else(|| home().join(".config"), PathBuf::from)
}

/// The user's videos, as `user-dirs.dirs` has it.
fn videos() -> PathBuf {
    let dirs = std::fs::read_to_string(config_directory().join("user-dirs.dirs"));
    dirs.ok()
        .and_then(|dirs| videos_in(&dirs, &home()))
        .unwrap_or_else(|| home().join("Videos"))
}

fn videos_in(dirs: &str, home: &Path) -> Option<PathBuf> {
    let line = dirs
        .lines()
        .find_map(|line| line.trim().strip_prefix("XDG_VIDEOS_DIR="))?;
    let path = line.trim().trim_matches('"');
    match path.strip_prefix("$HOME") {
        Some(rest) => Some(home.join(rest.trim_start_matches('/'))),
        None => Some(path.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_left_out_of_the_file_is_the_default() {
        let settings: Settings = serde_json::from_str(r#"{"codec": "hevc"}"#).unwrap();
        assert_eq!(settings.codec, Codec::Hevc);
        assert_eq!(settings.fps, Settings::default().fps);
    }

    #[test]
    fn videos_are_found_in_user_dirs() {
        let dirs = "# comment\nXDG_VIDEOS_DIR=\"$HOME/视频\"\n";
        assert_eq!(
            videos_in(dirs, Path::new("/home/a")).unwrap(),
            Path::new("/home/a/视频")
        );
        assert_eq!(videos_in("", Path::new("/home/a")), None);
    }
}
