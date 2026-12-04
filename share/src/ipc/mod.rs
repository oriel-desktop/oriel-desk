//! The service's socket, at `$XDG_RUNTIME_DIR/oriel/share.sock`: what the
//! desktop's interface talks to. It speaks as the compositor's own socket
//! does: lines of JSON, a request `{"id": …, "do": "…", …}` answered by
//! one line with `ok` or with `err`, which has a `code` (`bad-request`,
//! `not-found` or `failed`) and a `message`; and after `subscribe` a
//! stream of events `{"event": "…", …}`, starting with how things are.
//! `id` can be anything and comes back as it was. A field that is not
//! known is an error, so that mistakes show.
//!
//! The requests are [`Request`], and the events are `status`, `device`,
//! `device-gone`, `transfer`, `pick`, `pairing` and `pairing-over`;
//! `IPC.md` says all of it.
//!
//! Whoever can connect can do anything here, including accept a transfer.
//! The socket is the user's own, as is the compositor's, and is only as
//! safe as that.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::OwnedWriteHalf;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot};

use crate::settings::Visibility;

/// The most one line may be.
const MAX_LINE: usize = 1024 * 1024;
/// How many lines a subscriber may fall behind before it is let go.
pub const BACKLOG: usize = 4096;

/// What can be asked. Fields that are left out are left as they are.
/// Those with nothing to say are written with braces all the same: serde
/// lets anything through alongside a bare name.
#[derive(Debug, Deserialize)]
#[serde(tag = "do", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Request {
    /// What this is.
    Hello {},
    /// From now on, say what happens, starting with how things are.
    Subscribe {},
    /// How things are.
    Status {},
    /// Changes settings, and keeps them.
    Set {
        visibility: Option<Visibility>,
        name: Option<String>,
        directory: Option<String>,
        port: Option<u16>,
        #[serde(rename = "auto-accept")]
        auto_accept: Option<bool>,
    },
    /// Starts or stops looking for devices. It stops by itself after a
    /// few minutes; ask again to go on.
    Discover {
        on: bool,
    },
    /// The devices found.
    Devices {},
    /// Offers files or text to a device, by `device` as found or directly
    /// by `address`, or files to a paired device by its `bluetooth`
    /// address, and answers the number of the transfer.
    Send {
        device: Option<String>,
        address: Option<String>,
        bluetooth: Option<String>,
        files: Option<Vec<PathBuf>>,
        text: Option<String>,
    },
    Accept {
        transfer: u64,
    },
    Reject {
        transfer: u64,
    },
    Cancel {
        transfer: u64,
    },
    /// Answers what Bluetooth asked in a `pairing` event, with `value`
    /// for what was typed.
    AnswerPairing {
        question: u64,
        accepted: bool,
        value: Option<String>,
    },
    /// Those under way and the last few that are over.
    Transfers {},
    /// Passes on a wish to send this, for the interface to ask to whom.
    Pick {
        files: Option<Vec<PathBuf>>,
        text: Option<String>,
    },
}

/// Why a request did not work.
#[derive(Debug, PartialEq, Eq)]
pub struct Refusal {
    pub code: &'static str,
    pub message: String,
}

impl Refusal {
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self {
            code: "bad-request",
            message: message.into(),
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            code: "not-found",
            message: message.into(),
        }
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self {
            code: "failed",
            message: message.into(),
        }
    }
}

/// A request on its way to the service, and where the answer goes.
pub struct Asked {
    pub request: Request,
    pub answer: oneshot::Sender<Result<Value, Refusal>>,
    /// Where events go, for `subscribe`.
    pub events: mpsc::Sender<String>,
}

/// Makes the socket, unless one is in use. A socket nothing answers on
/// is what a service that died left behind.
pub async fn listen(path: &Path) -> std::io::Result<UnixListener> {
    use std::os::unix::fs::PermissionsExt;

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if UnixStream::connect(path).await.is_ok() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AddrInUse,
            "another oriel-share is running",
        ));
    }
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Takes connections for as long as the service runs.
pub async fn serve(listener: UnixListener, asked: mpsc::UnboundedSender<Asked>) {
    while let Ok((stream, _)) = listener.accept().await {
        tokio::spawn(connection(stream, asked.clone()));
    }
}

/// Reads a line, however long it turns out to be, up to the limit.
async fn read_line(
    reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    line: &mut Vec<u8>,
) -> std::io::Result<bool> {
    line.clear();
    loop {
        let buffer = reader.fill_buf().await?;
        if buffer.is_empty() {
            return Ok(!line.is_empty());
        }
        let newline = buffer.iter().position(|&byte| byte == b'\n');
        let used = newline.map_or(buffer.len(), |at| at + 1);
        line.extend_from_slice(&buffer[..used]);
        reader.consume(used);
        if line.len() > MAX_LINE {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        if newline.is_some() {
            return Ok(true);
        }
    }
}

async fn connection(stream: UnixStream, asked: mpsc::UnboundedSender<Asked>) {
    let (reader, writer) = stream.into_split();
    let (lines, waiting) = mpsc::channel(BACKLOG);
    tokio::spawn(write_all(writer, waiting));

    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    while let Ok(true) = read_line(&mut reader, &mut line).await {
        let text = String::from_utf8_lossy(&line);
        if text.trim().is_empty() {
            continue;
        }
        let answer = answer(&text, &asked, &lines).await;
        if lines.send(answer).await.is_err() {
            return;
        }
    }
}

async fn write_all(mut writer: OwnedWriteHalf, mut lines: mpsc::Receiver<String>) {
    while let Some(line) = lines.recv().await {
        if writer.write_all(line.as_bytes()).await.is_err()
            || writer.write_all(b"\n").await.is_err()
        {
            return;
        }
    }
}

/// Parses a request. `id` is apart from the rest, and is there to be
/// handed back even when the rest makes no sense.
pub fn parse(line: &str) -> (Option<Value>, Result<Request, Refusal>) {
    let mut value: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(error) => return (None, Err(Refusal::bad_request(error.to_string()))),
    };
    let Some(object) = value.as_object_mut() else {
        return (None, Err(Refusal::bad_request("a request is an object")));
    };
    let id = object.remove("id");
    let request =
        serde_json::from_value(value).map_err(|error| Refusal::bad_request(error.to_string()));
    (id, request)
}

async fn answer(
    line: &str,
    asked: &mpsc::UnboundedSender<Asked>,
    events: &mpsc::Sender<String>,
) -> String {
    let (id, request) = parse(line);
    let result = match request {
        Err(refusal) => Err(refusal),
        Ok(request) => {
            let (answer, answered) = oneshot::channel();
            let events = events.clone();
            let _ = asked.send(Asked {
                request,
                answer,
                events,
            });
            answered
                .await
                .unwrap_or_else(|_| Err(Refusal::failed("the service is stopping")))
        }
    };
    let mut reply = match result {
        Ok(value) => json!({ "ok": value }),
        Err(Refusal { code, message }) => json!({ "err": { "code": code, "message": message } }),
    };
    if let Some(id) = id {
        reply["id"] = id;
    }
    reply.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_read_with_their_id_apart() {
        let (id, request) = parse(r#"{"id": 3, "do": "accept", "transfer": 9}"#);
        assert_eq!(id, Some(json!(3)));
        assert!(matches!(request, Ok(Request::Accept { transfer: 9 })));
    }

    #[test]
    fn a_pairing_is_answered_with_or_without_something_typed() {
        let (_, request) = parse(r#"{"do": "answer-pairing", "question": 2, "accepted": true}"#);
        assert!(matches!(
            request,
            Ok(Request::AnswerPairing {
                question: 2,
                accepted: true,
                value: None
            })
        ));
    }

    #[test]
    fn optional_fields_can_be_left_out() {
        let (_, request) = parse(r#"{"do": "set", "visibility": "temporary"}"#);
        assert!(matches!(
            request,
            Ok(Request::Set {
                visibility: Some(Visibility::Temporary),
                name: None,
                ..
            })
        ));
    }

    #[test]
    fn unknown_fields_and_requests_are_refused() {
        for line in [
            r#"{"do": "status", "extra": 1}"#,
            r#"{"do": "accept", "transfer": 1, "extra": 1}"#,
            r#"{"do": "nothing"}"#,
            r#"{"transfer": 1}"#,
            r#"{"do": "accept"}"#,
            "[1]",
            "not json",
        ] {
            let (_, request) = parse(line);
            assert_eq!(request.unwrap_err().code, "bad-request", "{line}");
        }
    }
}
