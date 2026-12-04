//! What the daemon keeps from one session to the next, which is little:
//! the desktop's settings, the wallpapers among them, are oriel-config's
//! (`crate::config`), and what the portal's own questions were answered
//! is in its permission store. What is left is in
//! `$XDG_DATA_HOME/xdg-desktop-portal-oriel/` (or under `~/.local/share`):
//! `grants.json`, what programs may be shown or do again without asking
//! (`screencast::grants`), and `wallpapers/`, the pictures programs
//! offered that the user took (`wallpaper`).
//!
//! A file is written whole, into one beside it first and then put in its
//! place, so that it is never half written. It is written on the daemon's
//! one thread, as the rest is done: it is small and seldom written.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

/// Now, in milliseconds since 1970: what names the copies of pictures.
pub fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.unwrap_or_default().as_millis() as i64
}

/// Where the daemon keeps files.
pub fn data() -> Option<PathBuf> {
    let data = match std::env::var_os("XDG_DATA_HOME") {
        Some(data) if !data.is_empty() => PathBuf::from(data),
        _ => PathBuf::from(std::env::var_os("HOME")?).join(".local/share"),
    };
    Some(data.join("xdg-desktop-portal-oriel"))
}

/// Writes JSON to a file, in place of what it had.
pub fn write(path: &Path, value: &Value) -> Result<(), String> {
    let failed = |err: std::io::Error| format!("{}: {err}", path.display());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(failed)?;
    }
    let mut beside = path.as_os_str().to_owned();
    beside.push(".new");
    let beside = PathBuf::from(beside);
    let written = std::fs::File::create(&beside).and_then(|mut file| {
        file.write_all(serde_json::to_string_pretty(value).unwrap_or_default().as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()
    });
    written
        .and_then(|()| std::fs::rename(&beside, path))
        .map_err(|err| {
            let _ = std::fs::remove_file(&beside);
            failed(err)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_written_whole_in_place_of_what_it_had() {
        let dir = std::env::temp_dir().join(format!("xdg-desktop-portal-oriel-store-{}", std::process::id()));
        let path = dir.join("a/b.json");
        let _ = std::fs::remove_dir_all(&dir);
        write(&path, &serde_json::json!({"a": 1})).unwrap();
        write(&path, &serde_json::json!({"b": 2})).unwrap();
        let read: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(read, serde_json::json!({"b": 2}));
        assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
