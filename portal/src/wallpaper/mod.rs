//! Pictures programs offer for behind the desktop and the lock screen.
//! Which pictures those are is oriel-config's (`wallpaper` and
//! `lock-wallpaper` in `oriel.desk`, `crate::config`), which the interface
//! draws and its settings window sets; none is the one the interface
//! draws of its own.
//!
//! Programs offer pictures through the portal's `Wallpaper`, as Loupe's
//! "Set as Wallpaper" does: for the desktop (`background`), the lock
//! screen (`lockscreen`) or `both`. The user is asked first, with the
//! picture to be seen, whatever the program says of showing it: a
//! program is not to change what the desktop looks like by itself. Only
//! a file is taken (`file://`); what it is is looked at, and only a PNG,
//! JPEG or WebP picture is. Once the user says yes it is copied into
//! `wallpapers/` among the daemon's files (`crate::store`), since what a
//! program hands over need not stay where it was, and set in the
//! settings; a copy the settings no longer name is deleted.

pub mod bus;

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use tokio::sync::oneshot;
use zbus::zvariant::OwnedObjectPath;

use crate::ask::{Owner, Questions};
use crate::config::Config;

/// What the portal is told: the picture is set, the user said no (or
/// did not say), or it could not be.
const DONE: u32 = 0;
const CANCELLED: u32 = 1;
const FAILED: u32 = 2;

/// Where a picture is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Desktop,
    Lock,
}

impl Place {
    const ALL: [Place; 2] = [Place::Desktop, Place::Lock];

    /// What the user is asked of it.
    fn name(self) -> &'static str {
        match self {
            Place::Desktop => "desktop",
            Place::Lock => "lock",
        }
    }

    /// Its key in the desk's settings.
    fn key(self) -> &'static str {
        match self {
            Place::Desktop => "wallpaper",
            Place::Lock => "lock-wallpaper",
        }
    }
}

/// What is asked of this part from the bus.
pub enum Call {
    /// The portal's `SetWallpaperURI`: answered once the user has.
    Offer {
        request: OwnedObjectPath,
        app: String,
        uri: String,
        /// `background`, `lockscreen` or `both`.
        on: String,
        done: oneshot::Sender<u32>,
    },
    /// The portal closed the request: the program no longer waits.
    Close {
        request: OwnedObjectPath,
        done: oneshot::Sender<()>,
    },
}

/// A picture a program offered, while the user is asked.
struct Offer {
    picture: PathBuf,
    places: Vec<Place>,
    question: u64,
    done: oneshot::Sender<u32>,
}

/// The file a URI names, if it names one: `file://` and a path, with
/// what is written as `%xx` read as the byte it is.
fn file(uri: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;

    let path = uri.strip_prefix("file://")?;
    // A host, if any, has to be this one.
    let path = &path[path.find('/')?..];
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        if byte == b'%' {
            let hex = std::str::from_utf8(after.get(..2)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            rest = &after[2..];
        } else {
            bytes.push(byte);
            rest = after;
        }
    }
    Some(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
}

/// Whether a file is a picture the interface can show, by how it begins.
fn is_picture(path: &Path) -> bool {
    let mut start = [0u8; 12];
    let read = std::fs::File::open(path).and_then(|mut file| file.read_exact(&mut start));
    read.is_ok()
        && (start.starts_with(b"\x89PNG\r\n\x1a\n")
            || start.starts_with(b"\xff\xd8\xff")
            || (start.starts_with(b"RIFF") && &start[8..12] == b"WEBP"))
}

#[derive(Default)]
pub struct Wallpapers {
    /// The pictures offered, by the portal's request.
    offers: HashMap<OwnedObjectPath, Offer>,
    /// Where pictures programs offered are kept, once taken.
    kept: PathBuf,
}

impl Wallpapers {
    pub fn new(kept: PathBuf) -> Self {
        Self {
            offers: HashMap::new(),
            kept,
        }
    }

    pub fn call(&mut self, call: Call, questions: &mut Questions) {
        match call {
            Call::Offer {
                request,
                app,
                uri,
                on,
                done,
            } => {
                let places = match on.as_str() {
                    "lockscreen" => vec![Place::Lock],
                    "both" => vec![Place::Desktop, Place::Lock],
                    _ => vec![Place::Desktop],
                };
                let Some(picture) = file(&uri).filter(|path| is_picture(path)) else {
                    eprintln!("{app}: {uri} is not a picture that can be shown");
                    let _ = done.send(FAILED);
                    return;
                };
                let about = json!({
                    "kind": "wallpaper",
                    "app": app,
                    "picture": picture.to_string_lossy(),
                    "on": places.iter().map(|place| place.name()).collect::<Vec<_>>(),
                });
                let owner = Owner::Wallpaper(request.clone());
                let Some(question) = questions.ask(about, owner) else {
                    eprintln!("{app}: the user cannot be asked whether {uri} is to be the wallpaper");
                    let _ = done.send(FAILED);
                    return;
                };
                let offer = Offer {
                    picture,
                    places,
                    question,
                    done,
                };
                self.offers.insert(request, offer);
            }
            Call::Close { request, done } => {
                if let Some(offer) = self.offers.remove(&request) {
                    questions.withdraw(offer.question);
                    let _ = offer.done.send(CANCELLED);
                }
                let _ = done.send(());
            }
        }
    }

    /// The user answered of a picture offered, or did not in time.
    pub async fn answered(&mut self, request: &OwnedObjectPath, allow: bool, config: &mut Config) {
        let Some(offer) = self.offers.remove(request) else {
            return;
        };
        if !allow {
            let _ = offer.done.send(CANCELLED);
            return;
        }
        let set = match self.take(&offer.picture) {
            Ok(copy) => {
                let path = Value::from(copy.to_string_lossy());
                let keys = offer.places.iter().map(|place| (place.key().to_owned(), path.clone()));
                let set = config.set(keys.collect()).await;
                if set.is_err() {
                    let _ = std::fs::remove_file(&copy);
                }
                set
            }
            Err(err) => Err(err),
        };
        let _ = offer.done.send(match set {
            Ok(()) => DONE,
            Err(err) => {
                eprintln!("{} is not the wallpaper: {err}", offer.picture.display());
                FAILED
            }
        });
    }

    /// Copies a picture a program offered to where it stays.
    fn take(&self, picture: &Path) -> Result<PathBuf, String> {
        std::fs::create_dir_all(&self.kept)
            .map_err(|err| format!("{}: {err}", self.kept.display()))?;
        let name = picture
            .file_name()
            .map(|name| name.to_string_lossy())
            .unwrap_or_default();
        let copy = self.kept.join(format!("{}-{name}", crate::store::now()));
        std::fs::copy(picture, &copy).map_err(|err| format!("{}: {err}", copy.display()))?;
        Ok(copy)
    }

    /// Deletes the copies of pictures the desk's settings no longer
    /// name, once they changed which they name.
    pub fn changed(&self, changed: &Map<String, Value>, desk: &Map<String, Value>) {
        if !Place::ALL.iter().any(|place| changed.contains_key(place.key())) {
            return;
        }
        let Ok(copies) = std::fs::read_dir(&self.kept) else {
            return;
        };
        let named = |path: &Path| {
            let shown = |place: &Place| desk.get(place.key()).and_then(Value::as_str);
            Place::ALL.iter().filter_map(shown).any(|shown| Path::new(shown) == path)
        };
        for copy in copies.flatten() {
            let path = copy.path();
            if !named(&path) {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_are_files_by_their_paths() {
        assert_eq!(
            file("file:///home/a/My%20Picture.png"),
            Some("/home/a/My Picture.png".into())
        );
        assert_eq!(
            file("file://localhost/tmp/a.jpg"),
            Some("/tmp/a.jpg".into())
        );
        assert_eq!(file("https://example.org/a.png"), None);
        assert_eq!(file("file:///tmp/%zz"), None);
    }
}
