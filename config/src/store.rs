//! Where the settings are kept: a directory with one JSON file for each
//! namespace, `<namespace>.json`, an object of its keys. Only what has
//! been set is there; what a program does when a key is missing is its
//! own default. A namespace with nothing left in it has no file.
//!
//! The files are read when the service starts and when it is told to
//! read them again (`reload`), and written as soon as something changes,
//! each into a file beside it first and then put in its place, so that
//! a file is never half written. A change to several namespaces at once
//! writes all their files before putting any in place.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use oriel_ipc::Refusal;
use serde_json::{Map, Value};

/// One namespace's settings, by key.
pub type Keys = BTreeMap<String, Value>;
/// All of them, by namespace.
pub type Settings = BTreeMap<String, Keys>;

/// The longest a namespace or key may be.
const LONGEST: usize = 128;

/// A namespace is a file's name too: letters, digits, `.`, `-` and `_`,
/// beginning with a letter or digit, `oriel.im` say.
pub fn valid_namespace(namespace: &str) -> bool {
    namespace.len() <= LONGEST
        && namespace
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphanumeric())
        && namespace
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// A key is any word that is not empty, without control characters.
fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= LONGEST && !key.chars().any(char::is_control)
}

pub struct Store {
    directory: PathBuf,
    settings: Settings,
}

impl Store {
    /// Reads what is kept in `directory`, which need not be there yet.
    pub fn open(directory: PathBuf) -> io::Result<Self> {
        let settings = read_all(&directory)?;
        Ok(Self {
            directory,
            settings,
        })
    }

    /// The settings of the namespaces asked for, or of all of them.
    pub fn get(&self, namespaces: Option<&[String]>) -> Settings {
        match namespaces {
            None => self.settings.clone(),
            Some(namespaces) => only(&self.settings, namespaces),
        }
    }

    /// Sets keys, by namespace; `null` unsets one. Either all of it is
    /// set or, when something is wrong, none. Gives what changed, with
    /// `null` for what was unset; when nothing did, nothing is written.
    pub fn set(&mut self, changes: &Map<String, Value>) -> Result<Settings, Refusal> {
        let mut changed = Settings::new();
        for (namespace, keys) in changes {
            if !valid_namespace(namespace) {
                return Err(Refusal::bad_request(format!(
                    "`{namespace}` is not a namespace: letters, digits, `.`, `-` and `_` only"
                )));
            }
            let Value::Object(keys) = keys else {
                return Err(Refusal::bad_request(format!(
                    "the settings of `{namespace}` are an object"
                )));
            };
            let now = self.settings.get(namespace);
            for (key, value) in keys {
                if !valid_key(key) {
                    return Err(Refusal::bad_request(format!(
                        "`{key}` in `{namespace}` is not a key"
                    )));
                }
                let was = now.and_then(|now| now.get(key)).unwrap_or(&Value::Null);
                if was != value {
                    changed
                        .entry(namespace.clone())
                        .or_default()
                        .insert(key.clone(), value.clone());
                }
            }
        }
        if changed.is_empty() {
            return Ok(changed);
        }
        let mut settings = self.settings.clone();
        for (namespace, keys) in &changed {
            let now = settings.entry(namespace.clone()).or_default();
            for (key, value) in keys {
                if value.is_null() {
                    now.remove(key);
                } else {
                    now.insert(key.clone(), value.clone());
                }
            }
        }
        self.write(&settings, changed.keys())
            .map_err(|error| Refusal::failed(format!("the settings could not be kept: {error}")))?;
        settings.retain(|_, keys| !keys.is_empty());
        self.settings = settings;
        Ok(changed)
    }

    /// Reads the files again, for when they were changed by hand, and
    /// gives what changed, as [`Store::set`] does.
    pub fn reload(&mut self) -> io::Result<Settings> {
        let settings = read_all(&self.directory)?;
        let changed = difference(&self.settings, &settings);
        self.settings = settings;
        Ok(changed)
    }

    /// Writes the files of `namespaces` as `settings` has them.
    fn write<'a>(
        &self,
        settings: &Settings,
        namespaces: impl Iterator<Item = &'a String>,
    ) -> io::Result<()> {
        std::fs::create_dir_all(&self.directory)?;
        let mut written = Vec::new();
        let mut gone = Vec::new();
        for namespace in namespaces {
            let path = self.directory.join(format!("{namespace}.json"));
            match settings.get(namespace).filter(|keys| !keys.is_empty()) {
                None => gone.push(path),
                Some(keys) => {
                    let beside = self.directory.join(format!(".{namespace}.json.new"));
                    if let Err(error) = write_file(&beside, keys) {
                        let _ = std::fs::remove_file(&beside);
                        for (beside, _) in written {
                            let _ = std::fs::remove_file(beside);
                        }
                        return Err(error);
                    }
                    written.push((beside, path));
                }
            }
        }
        for (beside, path) in written {
            std::fs::rename(beside, path)?;
        }
        for path in gone {
            match std::fs::remove_file(path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        Ok(())
    }
}

fn write_file(path: &Path, keys: &Keys) -> io::Result<()> {
    let mut text = serde_json::to_string_pretty(keys)?;
    text.push('\n');
    let mut file = std::fs::File::create(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

/// Reads every namespace's file. One that cannot be read as settings is
/// put aside as `<namespace>.json.bad`, for the user to look at, and
/// the namespace starts again with nothing set.
fn read_all(directory: &Path) -> io::Result<Settings> {
    let mut settings = Settings::new();
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(settings),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(namespace) = name.strip_suffix(".json").filter(|n| valid_namespace(n)) else {
            continue;
        };
        let read = std::fs::read(&path).and_then(|bytes| {
            serde_json::from_slice::<Keys>(&bytes)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
        });
        match read {
            Ok(keys) => {
                let keys: Keys = keys
                    .into_iter()
                    .filter(|(key, value)| valid_key(key) && !value.is_null())
                    .collect();
                if !keys.is_empty() {
                    settings.insert(namespace.to_string(), keys);
                }
            }
            Err(error) => {
                let aside = path.with_extension("json.bad");
                log::warn!(
                    "{} cannot be read ({error}); it is put aside as {}",
                    path.display(),
                    aside.display()
                );
                std::fs::rename(&path, &aside)?;
            }
        }
    }
    Ok(settings)
}

/// What is set in some namespaces only.
pub fn only(settings: &Settings, namespaces: &[String]) -> Settings {
    settings
        .iter()
        .filter(|(namespace, _)| namespaces.contains(namespace))
        .map(|(namespace, keys)| (namespace.clone(), keys.clone()))
        .collect()
}

/// What changed from `was` to `now`, with `null` for what is no longer set.
fn difference(was: &Settings, now: &Settings) -> Settings {
    let empty = Keys::new();
    let mut changed = Settings::new();
    let namespaces = was.keys().chain(now.keys());
    for namespace in namespaces {
        let before = was.get(namespace).unwrap_or(&empty);
        let after = now.get(namespace).unwrap_or(&empty);
        for key in before.keys().chain(after.keys()) {
            let value = after.get(key).cloned().unwrap_or(Value::Null);
            if before.get(key).unwrap_or(&Value::Null) != &value {
                changed
                    .entry(namespace.clone())
                    .or_default()
                    .insert(key.clone(), value);
            }
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn directory(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("oriel-config-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        directory
    }

    fn changes(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn each_namespace_is_a_file_of_its_own() {
        let directory = directory("files");
        let mut store = Store::open(directory.clone()).unwrap();
        let changed = store
            .set(&changes(
                json!({ "oriel.im": { "candidates": 7 }, "oriel.shell": { "bar": "top" } }),
            ))
            .unwrap();
        assert_eq!(changed.len(), 2);
        let im: Value =
            serde_json::from_slice(&std::fs::read(directory.join("oriel.im.json")).unwrap())
                .unwrap();
        assert_eq!(im, json!({ "candidates": 7 }));

        // Read again, it is as it was; unset, its file goes.
        assert_eq!(
            Store::open(directory.clone()).unwrap().get(None),
            store.get(None)
        );
        store
            .set(&changes(json!({ "oriel.im": { "candidates": null } })))
            .unwrap();
        assert!(!directory.join("oriel.im.json").exists());
        assert!(directory.join("oriel.shell.json").exists());
        assert_eq!(store.get(None).len(), 1);
    }

    #[test]
    fn only_what_changes_is_told_and_written() {
        let directory = directory("changes");
        let mut store = Store::open(directory.clone()).unwrap();
        store
            .set(&changes(json!({ "a": { "x": 1, "y": 2 } })))
            .unwrap();
        let changed = store
            .set(&changes(json!({ "a": { "x": 1, "y": 3, "z": null } })))
            .unwrap();
        assert_eq!(
            changed,
            only(
                &serde_json::from_value(json!({ "a": { "y": 3 } })).unwrap(),
                &["a".into()]
            )
        );
        assert!(
            store
                .set(&changes(json!({ "a": { "x": 1 } })))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn something_wrong_sets_nothing() {
        let directory = directory("wrong");
        let mut store = Store::open(directory.clone()).unwrap();
        for wrong in [
            json!({ "good": { "x": 1 }, "../bad": { "x": 1 } }),
            json!({ "good": { "x": 1 }, ".hidden": { "x": 1 } }),
            json!({ "good": { "x": 1 }, "bad": 3 }),
            json!({ "good": { "x": 1, "": 2 } }),
        ] {
            assert!(store.set(&changes(wrong.clone())).is_err(), "{wrong}");
        }
        assert!(store.get(None).is_empty());
        assert!(!directory.exists());
    }

    #[test]
    fn a_file_that_cannot_be_read_is_put_aside() {
        let directory = directory("bad");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("broken.json"), "{ not json").unwrap();
        std::fs::write(directory.join("fine.json"), r#"{"k": true}"#).unwrap();
        std::fs::write(directory.join("notes.txt"), "left alone").unwrap();
        let store = Store::open(directory.clone()).unwrap();
        assert_eq!(store.get(None).keys().collect::<Vec<_>>(), ["fine"]);
        assert!(directory.join("broken.json.bad").exists());
        assert!(directory.join("notes.txt").exists());
    }

    #[test]
    fn reloading_tells_what_was_changed_by_hand() {
        let directory = directory("reload");
        let mut store = Store::open(directory.clone()).unwrap();
        store
            .set(&changes(json!({ "a": { "x": 1 }, "b": { "y": 1 } })))
            .unwrap();
        std::fs::write(directory.join("a.json"), r#"{"x": 2}"#).unwrap();
        std::fs::remove_file(directory.join("b.json")).unwrap();
        let changed = store.reload().unwrap();
        assert_eq!(
            serde_json::to_value(changed).unwrap(),
            json!({ "a": { "x": 2 }, "b": { "y": null } })
        );
    }
}
