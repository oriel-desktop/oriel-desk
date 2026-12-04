//! The daemon's socket, at `$XDG_RUNTIME_DIR/oriel/portal.sock` (or
//! `ORIEL_PORTAL_SOCKET`): what the desktop's interface talks to. It is
//! oriel-ipc's, as every service's of the desktop: lines of JSON, a
//! request `{"id": …, "do": "…", …}` answered by one line with `ok` or
//! with `err` (`bad-request`, `not-found` or `failed`), and after
//! `subscribe` a stream of events, starting with how things are; oriel-ipc
//! listens, reads and writes, answers `hello`, and hands the rest to the
//! daemon's one task as an [`Asked`]. A field that is not known is an
//! error, so that mistakes show.
//!
//! The requests are [`Request`]; `IPC.md` says all of it.
//!
//! Whoever can connect can change what programs were let have, but not
//! answer what the user is asked: only the program the daemon starts to
//! ask can ([`crate::ask`]). The socket is the user's own, as is the
//! compositor's, and is only as safe as that.

use std::path::PathBuf;

use serde::Deserialize;

pub use oriel_ipc::Refusal;

/// A request on its way to the daemon, and where its answer goes.
pub type Asked = oriel_ipc::server::Asked<Request>;
/// The connections that are told what happens, after `subscribe`.
pub type Listeners = oriel_ipc::server::Listeners;

/// What `hello` answers.
pub const SERVICE: oriel_ipc::server::Service = oriel_ipc::server::Service {
    name: "xdg-desktop-portal-oriel",
    protocol: 1,
    version: env!("CARGO_PKG_VERSION"),
};

/// What can be asked, past `hello`. Those with nothing to say are
/// written with braces all the same: serde lets anything through
/// alongside a bare name.
#[derive(Debug, Deserialize)]
#[serde(tag = "do", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Request {
    /// From now on, say what happens, starting with how things are.
    Subscribe {},
    /// The settings programs are told through the portal, by namespace
    /// and key: how the desktop looks, as oriel-config has it.
    Settings {},
    /// What the portal has let each program have, or not, by question.
    Permissions {},
    /// Sets a program's answer to one of the portal's questions; `null`
    /// forgets it, for the program's user to be asked again. It has to
    /// be said, `null` too: left out, nothing is forgotten by mistake.
    SetPermission {
        permission: String,
        app: String,
        #[serde(default, deserialize_with = "said")]
        answer: Option<Option<String>>,
    },
    /// Ends a session that shows screens to a program or lets it control
    /// the desktop (`session` events), by its path.
    StopSession { session: String },
}

/// A field that may be `null`, told apart from one left out (`None`).
fn said<'de, D, T>(field: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(field).map(Some)
}

/// Where the socket is.
pub fn path() -> Option<PathBuf> {
    oriel_ipc::socket_path("portal", "ORIEL_PORTAL_SOCKET")
}

#[cfg(test)]
mod tests {
    use super::*;
    use oriel_ipc::parse;
    use serde_json::json;

    #[test]
    fn requests_are_read_with_their_id_apart() {
        let (id, request) = parse::<Request>(r#"{"id": 3, "do": "stop-session", "session": "/a"}"#);
        assert_eq!(id, Some(json!(3)));
        assert!(matches!(request, Ok(Request::StopSession { .. })));
    }

    #[test]
    fn unknown_fields_and_requests_are_refused() {
        let (_, request) = parse::<Request>(r#"{"do": "subscribe", "who": "me"}"#);
        assert!(request.is_err());
        let (id, request) = parse::<Request>(r#"{"id": "a", "do": "fly"}"#);
        assert_eq!(id, Some(json!("a")));
        assert!(request.is_err());
    }

    #[test]
    fn a_null_answer_is_told_apart_from_none() {
        let line =
            r#"{"do": "set-permission", "permission": "camera", "app": "a", "answer": null}"#;
        let (_, request) = parse::<Request>(line);
        assert!(matches!(
            request,
            Ok(Request::SetPermission {
                answer: Some(None),
                ..
            })
        ));
        let (_, request) =
            parse::<Request>(r#"{"do": "set-permission", "permission": "camera", "app": "a"}"#);
        assert!(matches!(
            request,
            Ok(Request::SetPermission { answer: None, .. })
        ));
    }
}
