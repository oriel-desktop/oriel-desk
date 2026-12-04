//! One notification: what a program said with `Notify` (or the desktop
//! over the socket), read out of the specification's arguments and
//! hints, and how it is told to the views.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zbus::zvariant::{OwnedValue, Value as Variant};

/// How much it matters, as the hint `urgency` says (0, 1, 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Urgency {
    Low,
    #[default]
    Normal,
    Critical,
}

/// What a notification asks to be heard as, in place of the chime.
#[derive(Debug, Clone, PartialEq)]
pub enum Sound {
    /// A name in the freedesktop sound theme.
    Named(String),
    /// A file.
    File(PathBuf),
}

/// What a program said, as the specification has it.
#[derive(Debug, Default)]
pub struct Said {
    pub app: String,
    pub icon: String,
    pub summary: String,
    pub body: String,
    /// Each action's key and then its words, one after the other.
    pub actions: Vec<String>,
    pub hints: HashMap<String, OwnedValue>,
    /// Milliseconds; -1 leaves it to the server, 0 is never.
    pub timeout: i32,
}

#[derive(Debug, Clone)]
pub struct Notification {
    pub id: u32,
    pub app: String,
    /// The program's icon: a name in the icon theme or a path, or empty.
    pub icon: String,
    /// A picture of its own, as a file, written here if it came as pixels.
    pub image: Option<PathBuf>,
    /// Whether `image` was written here, and is to be removed with it.
    pub own_image: bool,
    pub summary: String,
    /// With the specification's markup in it, for the views to read.
    pub body: String,
    /// Each action's key and words; `default` is what clicking the
    /// notification itself does.
    pub actions: Vec<(String, String)>,
    pub urgency: Urgency,
    /// How long it shows when it comes, in milliseconds: `None` as long
    /// as the views think fit, `Some(0)` until it is dealt with.
    pub timeout: Option<u32>,
    /// When it came, in milliseconds since the epoch.
    pub time: u64,
    /// The desktop entry of the program that sent it, by its id.
    pub entry: String,
    pub category: String,
    /// It stays when one of its actions is invoked.
    pub resident: bool,
    /// It goes once it has shown, rather than being kept.
    pub transient: bool,
    /// The program asked for no sound.
    pub silent: bool,
    pub sound: Option<Sound>,
}

/// Milliseconds since the epoch.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl Notification {
    /// Reads what a program said. A picture sent as pixels is written as
    /// `picture` (a PNG file); what cannot be read of the hints is left
    /// out.
    pub fn read(id: u32, said: Said, picture: &Path) -> Self {
        let hints = &said.hints;
        let text = |name: &str| -> Option<String> {
            match hints.get(name).map(|v| &**v) {
                Some(Variant::Str(s)) => Some(s.to_string()),
                _ => None,
            }
        };
        let flag = |name: &str| match hints.get(name).map(|v| &**v) {
            Some(Variant::Bool(b)) => *b,
            // Some send it as a number.
            Some(Variant::U8(n)) => *n != 0,
            Some(Variant::I32(n)) => *n != 0,
            _ => false,
        };
        let urgency = match hints.get("urgency").map(|v| &**v) {
            Some(Variant::U8(0)) => Urgency::Low,
            Some(Variant::U8(2)) => Urgency::Critical,
            _ => Urgency::Normal,
        };

        // Of the picture's hints the first there wins, as the
        // specification ranks them: pixels, then a path or a name.
        let mut icon = said.icon;
        let mut image = None;
        let mut own_image = false;
        let pixels = ["image-data", "image_data", "icon_data"]
            .iter()
            .find_map(|name| hints.get(*name));
        if let Some(pixels) = pixels {
            match write_pixels(pixels, picture) {
                Ok(()) => {
                    image = Some(picture.to_owned());
                    own_image = true;
                }
                Err(e) => log::warn!("a picture of {}: {e}", said.app),
            }
        } else if let Some(path) = text("image-path").or_else(|| text("image_path")) {
            match as_path(&path) {
                Some(path) => image = Some(path),
                None if !path.is_empty() => icon = path,
                None => {}
            }
        }
        // An icon given as a URI is a path all the same.
        if let Some(path) = as_path(&icon) {
            icon = path.to_string_lossy().into_owned();
        }

        let sound = text("sound-file")
            .map(|f| Sound::File(as_path(&f).unwrap_or_else(|| f.into())))
            .or_else(|| text("sound-name").map(Sound::Named));

        let actions = said
            .actions
            .chunks(2)
            .filter_map(|pair| match pair {
                [key, words] => Some((key.clone(), words.clone())),
                _ => None,
            })
            .collect();

        Notification {
            id,
            app: said.app,
            icon,
            image,
            own_image,
            summary: said.summary,
            body: said.body,
            actions,
            urgency,
            timeout: u32::try_from(said.timeout).ok(),
            time: now(),
            entry: text("desktop-entry")
                .map(|e| e.trim_end_matches(".desktop").to_owned())
                .unwrap_or_default(),
            category: text("category").unwrap_or_default(),
            resident: flag("resident"),
            transient: flag("transient"),
            silent: flag("suppress-sound"),
            sound,
        }
    }

    /// What the views are told of it.
    pub fn to_json(&self) -> Value {
        let actions: Vec<Value> = self
            .actions
            .iter()
            .map(|(id, text)| json!({ "id": id, "text": text }))
            .collect();
        json!({
            "id": self.id,
            "app": self.app,
            "icon": self.icon,
            "image": self.image,
            "summary": self.summary,
            "body": self.body,
            "actions": actions,
            "urgency": self.urgency,
            "timeout": self.timeout,
            "time": self.time,
            "desktop-entry": self.entry,
            "category": self.category,
            "resident": self.resident,
            "transient": self.transient,
        })
    }

    /// The picture written for it is not needed any more.
    pub fn forget_image(&self) {
        if let (true, Some(path)) = (self.own_image, &self.image) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// A path given as itself or as a `file://` URI; `None` for anything else
/// (a name in the icon theme, as a rule).
fn as_path(given: &str) -> Option<PathBuf> {
    if let Some(rest) = given.strip_prefix("file://") {
        return Some(unescape(rest).into());
    }
    given.starts_with('/').then(|| given.into())
}

/// Undoes the `%xx` of a URI's path.
fn unescape(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Writes the specification's raw picture (`(iiibiiay)`: width, height,
/// bytes a row, alpha, bits a sample, channels, the bytes) as a PNG.
fn write_pixels(value: &OwnedValue, path: &Path) -> Result<(), String> {
    let Variant::Structure(s) = &**value else {
        return Err("not a structure".into());
    };
    let fields = s.fields();
    let int = |i: usize| match fields.get(i) {
        Some(Variant::I32(n)) => Ok(*n),
        _ => Err(format!("field {i} is not a number")),
    };
    let (width, height, stride) = (int(0)?, int(1)?, int(2)?);
    let (bits, channels) = (int(4)?, int(5)?);
    let data: Vec<u8> = match fields.get(6) {
        Some(v) => Vec::<u8>::try_from(v.try_clone().map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?,
        None => return Err("no bytes".into()),
    };
    if bits != 8 || !(channels == 3 || channels == 4) {
        return Err(format!("{channels} channels of {bits} bits are not read"));
    }
    if width <= 0 || height <= 0 || width > 4096 || height > 4096 {
        return Err(format!("{width}×{height} is not a picture to show"));
    }
    let (w, h, stride, channels) = (
        width as usize,
        height as usize,
        stride as usize,
        channels as usize,
    );
    if stride < w * channels || data.len() < stride * (h - 1) + w * channels {
        return Err("fewer bytes than the picture needs".into());
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    for row in data.chunks(stride).take(h) {
        for px in row[..w * channels].chunks(channels) {
            rgba.extend_from_slice(&px[..3]);
            rgba.push(if channels == 4 { px[3] } else { 255 });
        }
    }
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(&rgba).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_told_from_names() {
        assert_eq!(as_path("firefox"), None);
        assert_eq!(as_path("/a/b.png"), Some("/a/b.png".into()));
        assert_eq!(as_path("file:///a/b%20c.png"), Some("/a/b c.png".into()));
    }

    #[test]
    fn actions_come_in_pairs() {
        let said = Said {
            actions: vec!["default".into(), "".into(), "reply".into(), "Reply".into()],
            timeout: -1,
            ..Said::default()
        };
        let n = Notification::read(1, said, Path::new("/nonexistent"));
        assert_eq!(n.actions.len(), 2);
        assert_eq!(n.actions[1], ("reply".into(), "Reply".into()));
        assert_eq!(n.timeout, None);
    }
}
