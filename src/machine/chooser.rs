//! Files and folders the user chooses in the file chooser the desktop
//! has (`org.freedesktop.portal.FileChooser`, on the session bus, which
//! the GTK backend answers).

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use zbus::MatchRule;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type as MessageType;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

/// Has the user choose a file that is called as `pattern` says, which is
/// what `filter_name` is the name of. `None` if they choose none.
pub fn pick_file(title: &str, filter_name: &str, pattern: &str) -> Result<Option<PathBuf>, String> {
    let filters = vec![(filter_name, vec![(0u32, pattern)])];
    pick(title, HashMap::from([("filters", Value::from(filters))]))
}

/// Has the user choose a folder, starting from `now`. `None` if they
/// choose none.
pub fn pick_folder(title: &str, now: &Path) -> Result<Option<PathBuf>, String> {
    // The portal takes a path as its bytes, with a zero after them.
    let mut from = now.as_os_str().as_bytes().to_vec();
    from.push(0);
    let options = HashMap::from([
        ("directory", Value::from(true)),
        ("current_folder", Value::from(from)),
    ]);
    pick(title, options)
}

/// Asks the portal, and waits for what the user chose.
fn pick(title: &str, mut options: HashMap<&str, Value<'_>>) -> Result<Option<PathBuf>, String> {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let bus = Connection::session().map_err(|e| format!("session bus: {e}"))?;
    let unique = bus
        .unique_name()
        .ok_or("session bus has no unique name")?
        .as_str()
        .trim_start_matches(':')
        .replace('.', "_");
    let token = format!(
        "oriel_{}_{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let request_path = format!("/org/freedesktop/portal/desktop/request/{unique}/{token}");
    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface("org.freedesktop.portal.Request")
        .map_err(|e| e.to_string())?
        .member("Response")
        .map_err(|e| e.to_string())?
        .path(request_path.as_str())
        .map_err(|e| e.to_string())?
        .build();
    let mut signals = MessageIterator::for_match_rule(rule, &bus, Some(4))
        .map_err(|e| format!("portal signal: {e}"))?;

    options.insert("handle_token", Value::from(token.clone()));

    let _: OwnedObjectPath = bus
        .call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.FileChooser"),
            "OpenFile",
            &("", title, options),
        )
        .map_err(|e| format!("file chooser: {e}"))?
        .body()
        .deserialize()
        .map_err(|e| format!("file chooser: {e}"))?;

    let Some(msg) = signals.next() else {
        return Ok(None);
    };
    let msg = msg.map_err(|e| format!("portal response: {e}"))?;
    let (code, results): (u32, HashMap<String, OwnedValue>) = msg
        .body()
        .deserialize()
        .map_err(|e| format!("portal response: {e}"))?;
    if code != 0 {
        return Ok(None);
    }
    let uris = results
        .get("uris")
        .and_then(|v| v.try_clone().ok())
        .and_then(|v| Vec::<String>::try_from(v).ok())
        .unwrap_or_default();
    let Some(uri) = uris.into_iter().next() else {
        return Ok(None);
    };
    let path = decode_file_uri(&uri).ok_or_else(|| format!("unsupported file URI: {uri}"))?;
    Ok(Some(path))
}

/// The path a `file://` address is of.
fn decode_file_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let raw = rest.as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() {
            let hi = (raw[i + 1] as char).to_digit(16);
            let lo = (raw[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(raw[i]);
        i += 1;
    }
    Some(PathBuf::from(OsString::from_vec(out)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_read_as_paths() {
        assert_eq!(
            decode_file_uri("file:///home/a/%E8%A7%86%E9%A2%91/a%20b"),
            Some("/home/a/视频/a b".into())
        );
        assert_eq!(decode_file_uri("https://example.org/"), None);
    }
}
