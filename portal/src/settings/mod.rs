//! The settings programs read through the portal (`Settings`), under
//! `org.freedesktop.appearance` as the portal's documentation of the
//! backend has them: whether the desktop is dark or light, and its accent
//! colour.
//!
//! Neither is kept here. They are how oriel-desk draws the desktop:
//! `mode` and `accent` in `oriel.desk` (oriel-config's, `crate::config`),
//! resolved through the shared `oriel-ui-palette` crate. Until oriel-config
//! has been heard from, neither is answered, and the portal asks the next
//! backend `oriel-portals.conf` names, the GTK one, which goes by GNOME's
//! settings; so does it for contrast and less motion, which the desktop
//! has no settings for.
//!
//! On the daemon's socket they are JSON: a number for `color-scheme`,
//! three numbers from 0 to 1 for the accent colour's red, green and blue.

pub mod bus;

use std::collections::{BTreeMap, HashMap};

use oriel_ui_palette::Palette;
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;
use zbus::zvariant::{self, OwnedValue};

const APPEARANCE: &str = "org.freedesktop.appearance";

/// What is asked of this part from the bus.
pub enum Call {
    ReadAll {
        namespaces: Vec<String>,
        done: oneshot::Sender<HashMap<String, HashMap<String, OwnedValue>>>,
    },
    Read {
        namespace: String,
        key: String,
        done: oneshot::Sender<Option<OwnedValue>>,
    },
}

/// A setting that changed: what it is now on the bus, and over the
/// socket.
pub struct Changed {
    pub namespace: &'static str,
    pub key: &'static str,
    pub variant: OwnedValue,
    pub value: Value,
}

/// Whether a namespace is among those asked for: all of them when none
/// or an empty one is, and those that begin so when one ends in `.*`.
fn asked_for(namespaces: &[String], namespace: &str) -> bool {
    namespaces.is_empty()
        || namespaces.iter().any(|asked| {
            asked.is_empty()
                || asked == namespace
                || asked
                    .strip_suffix('*')
                    .is_some_and(|start| start.ends_with('.') && namespace.starts_with(start))
        })
}

/// What a setting is on the bus: a number is `u`, the colour `(ddd)`.
fn variant(value: &Value) -> OwnedValue {
    let value: zvariant::Value = match value {
        Value::Array(parts) => {
            let part = |at: usize| parts.get(at).and_then(Value::as_f64).unwrap_or(-1.0);
            (part(0), part(1), part(2)).into()
        }
        value => (value.as_u64().unwrap_or_default() as u32).into(),
    };
    OwnedValue::try_from(value).expect("no file descriptors in it")
}

/// What programs are told, by key, as the desk's settings say; nothing
/// before they have been heard.
fn of(desk: Option<&Map<String, Value>>) -> BTreeMap<&'static str, Value> {
    let Some(desk) = desk else {
        return BTreeMap::new();
    };
    let mode = desk.get("mode").and_then(Value::as_str);
    let accent = desk.get("accent").and_then(Value::as_str);
    let palette = Palette::from_desk(mode, accent);
    // 1 dark, 2 light.
    let scheme = if palette.dark { 1 } else { 2 };
    BTreeMap::from([
        ("color-scheme", json!(scheme)),
        ("accent-color", json!(palette.accent.to_f64())),
    ])
}

/// What programs are told, by key.
#[derive(Default)]
pub struct Settings {
    told: BTreeMap<&'static str, Value>,
}

impl Settings {
    /// Follows the desk's settings: what programs are to be told anew.
    pub fn follow(&mut self, desk: Option<&Map<String, Value>>) -> Vec<Changed> {
        let now = of(desk);
        let changes = now
            .iter()
            .filter(|(key, value)| self.told.get(*key) != Some(*value))
            .map(|(key, value)| Changed {
                namespace: APPEARANCE,
                key,
                variant: variant(value),
                value: value.clone(),
            })
            .collect();
        self.told = now;
        changes
    }

    pub fn call(&self, call: Call) {
        match call {
            Call::ReadAll { namespaces, done } => {
                let mut all: HashMap<String, HashMap<String, OwnedValue>> = HashMap::new();
                if asked_for(&namespaces, APPEARANCE) && !self.told.is_empty() {
                    let told = self.told.iter();
                    let keys = told.map(|(key, value)| (key.to_string(), variant(value)));
                    all.insert(APPEARANCE.to_owned(), keys.collect());
                }
                let _ = done.send(all);
            }
            Call::Read {
                namespace,
                key,
                done,
            } => {
                let value = (namespace == APPEARANCE)
                    .then(|| self.told.get(key.as_str()))
                    .flatten();
                let _ = done.send(value.map(variant));
            }
        }
    }

    /// What programs are told, by namespace and key.
    pub fn all(&self) -> Value {
        if self.told.is_empty() {
            return json!({});
        }
        json!({APPEARANCE: self.told})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespaces_are_asked_for_whole_or_by_how_they_begin() {
        let asked = |list: &[&str]| list.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert!(asked_for(&[], APPEARANCE));
        assert!(asked_for(&asked(&[""]), APPEARANCE));
        assert!(asked_for(&asked(&["org.freedesktop.*"]), APPEARANCE));
        assert!(asked_for(&asked(&[APPEARANCE]), APPEARANCE));
        assert!(!asked_for(&asked(&["org.gnome.*"]), APPEARANCE));
        assert!(!asked_for(&asked(&["org.freedesktop.appear"]), APPEARANCE));
    }

    #[test]
    fn programs_are_told_how_the_desk_is_drawn_once_it_is_heard() {
        let mut settings = Settings::default();
        assert!(settings.follow(None).is_empty());
        assert_eq!(settings.all(), json!({}));
        // Unset, the desk is light with the cool grey-blue default accent (#3b6fd6).
        let changes = settings.follow(Some(&Map::new()));
        assert_eq!(changes.len(), 2);
        assert_eq!(settings.all()[APPEARANCE]["color-scheme"], 2);
        let light_accent: (f64, f64, f64) = variant(&settings.all()[APPEARANCE]["accent-color"])
            .try_into()
            .unwrap();
        assert!((light_accent.0 - 0x3b as f64 / 255.0).abs() < 1e-9);
        assert!((light_accent.2 - 0xd6 as f64 / 255.0).abs() < 1e-9);
        // Switching to dark updates both scheme and dark-mode accent (#4d7ad9).
        let dark = json!({"mode": "dark", "font": "Inter"});
        let changes = settings.follow(dark.as_object());
        let keys: Vec<_> = changes.iter().map(|changed| changed.key).collect();
        assert_eq!(keys, ["accent-color", "color-scheme"]);
        assert_eq!(u32::try_from(&changes[1].variant).unwrap(), 1);
        // Changing accent notifies accent-color alone.
        let teal = json!({"mode": "dark", "accent": "teal"});
        let changes = settings.follow(teal.as_object());
        let keys: Vec<_> = changes.iter().map(|changed| changed.key).collect();
        assert_eq!(keys, ["accent-color"]);
        // What has nothing to do with it changes nothing.
        let font = json!({"mode": "dark", "accent": "teal", "font": "Noto Sans"});
        assert!(settings.follow(font.as_object()).is_empty());
    }
}
