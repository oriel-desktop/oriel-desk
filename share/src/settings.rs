//! What is kept between runs: `~/.config/oriel-share/settings.json`,
//! written here whenever it changes.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Who can see this device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    /// Nobody; nothing is listening. This is how it starts.
    #[default]
    Hidden,
    Visible,
    /// Everyone for a while, then nobody.
    Temporary,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// What others see this device as; the machine's name if empty.
    pub name: String,
    pub visibility: Visibility,
    /// Where files go; the user's downloads if empty.
    pub directory: String,
    /// The port to listen on; any that is free if 0.
    pub port: u16,
    /// Whether what arrives is taken without asking anyone.
    #[serde(rename = "auto-accept")]
    pub auto_accept: bool,
}

impl Settings {
    /// Reads what was kept. What cannot be read is said and forgotten,
    /// rather than keeping the service from starting.
    pub fn load(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let mut settings: Self = serde_json::from_str(&text).unwrap_or_else(|error| {
            eprintln!("oriel-share: {}: {error}", path.display());
            Self::default()
        });
        // A while is over by the time this runs again.
        if settings.visibility == Visibility::Temporary {
            settings.visibility = Visibility::Hidden;
        }
        settings
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self).expect("settings are plain data");
        std::fs::write(path, text)
    }

    /// The name to go by.
    pub fn device_name(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        rustix::system::uname()
            .nodename()
            .to_string_lossy()
            .into_owned()
    }

    /// The directory to put files in.
    pub fn download_directory(&self) -> PathBuf {
        if self.directory.is_empty() {
            downloads()
        } else {
            self.directory.clone().into()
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

/// The user's downloads, as `user-dirs.dirs` has it.
fn downloads() -> PathBuf {
    let dirs = std::fs::read_to_string(config_directory().join("user-dirs.dirs"));
    dirs.ok()
        .and_then(|dirs| downloads_in(&dirs, &home()))
        .unwrap_or_else(|| home().join("Downloads"))
}

fn downloads_in(dirs: &str, home: &Path) -> Option<PathBuf> {
    let line = dirs
        .lines()
        .find_map(|line| line.trim().strip_prefix("XDG_DOWNLOAD_DIR="))?;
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
    fn downloads_are_found_in_user_dirs() {
        let dirs =
            "# comment\nXDG_DESKTOP_DIR=\"$HOME/Desktop\"\nXDG_DOWNLOAD_DIR=\"$HOME/下载\"\n";
        assert_eq!(
            downloads_in(dirs, Path::new("/home/a")).unwrap(),
            Path::new("/home/a/下载")
        );
        assert_eq!(downloads_in("", Path::new("/home/a")), None);
        let dirs = "XDG_DOWNLOAD_DIR=\"/data/in\"";
        assert_eq!(
            downloads_in(dirs, Path::new("/home/a")).unwrap(),
            Path::new("/data/in")
        );
    }

    #[test]
    fn it_starts_hidden_and_a_while_does_not_last() {
        let path =
            std::env::temp_dir().join(format!("oriel-share-{}-settings", std::process::id()));
        assert_eq!(Settings::load(&path).visibility, Visibility::Hidden);
        let settings = Settings {
            visibility: Visibility::Temporary,
            port: 7,
            ..Default::default()
        };
        settings.save(&path).unwrap();
        let loaded = Settings::load(&path);
        assert_eq!((loaded.visibility, loaded.port), (Visibility::Hidden, 7));
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        std::fs::remove_file(path).unwrap();
    }
}
