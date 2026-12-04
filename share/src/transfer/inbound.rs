//! Receiving: another device has connected to us.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use prost::Message;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{OwnedSemaphorePermit, mpsc};
use tokio::time::Instant;

use super::link::{self, DECISION, Link, SILENCE, Wake, cancel_frame, decode_sharing, is_accepted};
use super::store::{Store, has_room, safe_path};
use super::{Command, Failure, Reporter, State, Text};
use crate::protocol::endpoint::Info;
use crate::protocol::payload;
use crate::protocol::proto::connections::{OfflineFrame, v1_frame::FrameType};
use crate::protocol::proto::share::{
    self, connection_response_frame::Status, text_metadata, v1_frame::FrameType as ShareType,
};
use crate::protocol::ukey2::Server;

/// The most files one transfer may announce. A folder can hold many,
/// and every one of them is in each report of how far it has got.
const MAX_FILES: usize = 4096;
/// The most pieces of text.
const MAX_TEXTS: usize = 16;

/// What was announced, by the payloads it will come in.
#[derive(Default)]
struct Expected {
    /// Each as `(payload, where it goes, size)`.
    files: Vec<(i64, PathBuf, u64)>,
    /// Where each text goes in the transfer's list.
    texts: HashMap<i64, usize>,
}

/// Receives one connection into `directory`. The permit is what keeps
/// the number of unfinished handshakes down, and goes once this one is.
pub async fn receive<S: AsyncRead + AsyncWrite + Send + 'static>(
    stream: S,
    directory: PathBuf,
    mut report: Reporter,
    mut commands: mpsc::Receiver<Command>,
    permit: OwnedSemaphorePermit,
) {
    let mut link = Link::new(stream);
    let end = run(&mut link, &directory, &mut report, &mut commands, permit).await;
    if end == Err(Failure::Cancelled) {
        let _ = link.send_sharing(cancel_frame()).await;
    }
    link.close().await;
    report.finish(end);
}

fn peer_of(request: &[u8]) -> Result<Info, Failure> {
    let frame = OfflineFrame::decode(request)?;
    let v1 = frame
        .v1
        .ok_or_else(|| Failure::new("not a frame we know"))?;
    if v1.r#type() != FrameType::ConnectionRequest {
        return Err(Failure::new("the connection did not start with a request"));
    }
    let request = v1
        .connection_request
        .ok_or_else(|| Failure::new("an empty request"))?;
    Info::decode(request.endpoint_info())
        .ok_or_else(|| Failure::new("who is connecting is unreadable"))
}

async fn run<S: AsyncRead + AsyncWrite + Send + 'static>(
    link: &mut Link<S>,
    directory: &Path,
    report: &mut Reporter,
    commands: &mut mpsc::Receiver<Command>,
    permit: OwnedSemaphorePermit,
) -> Result<(), Failure> {
    let peer = peer_of(&link.receive_plain().await?)?;
    let client_init = link.receive_plain().await?;
    let (server, server_init) = match Server::answer(&client_init) {
        Ok(answer) => answer,
        Err(error) => return Err(link.refuse(error).await),
    };
    link.send_plain(&server_init).await?;
    let client_finish = link.receive_plain().await?;
    let keys = match server.finish(&client_finish) {
        Ok(keys) => keys,
        Err(error) => return Err(link.refuse(error).await),
    };
    let pin = keys.pin.clone();
    link.send_plain(&payload::connection_response().encode_to_vec())
        .await?;
    is_accepted(&link.receive_plain().await?)?;
    link.secure(keys);
    link.exchange_proofs(commands).await?;

    let introduction = loop {
        let frame = link
            .next_sharing(commands, Instant::now() + link::STEP)
            .await?;
        match frame.r#type() {
            ShareType::Introduction => {
                break frame
                    .introduction
                    .ok_or_else(|| Failure::new("an empty introduction"))?;
            }
            ShareType::Cancel => return Err(Failure::Rejected),
            _ => {}
        }
    };
    let expected = announce(report, peer, pin, &introduction)?;
    drop(permit);

    // Now someone decides, for as long as they take or the other side
    // keeps waiting.
    let deadline = Instant::now() + DECISION;
    loop {
        match link.next(commands, deadline).await? {
            Wake::Command(Command::Accept) => break,
            Wake::Command(Command::Reject | Command::Cancel) => {
                respond(link, Status::Reject).await?;
                return Err(Failure::Rejected);
            }
            Wake::Bytes(_, data) => {
                let cancelled =
                    decode_sharing(&data).is_some_and(|frame| frame.r#type() == ShareType::Cancel);
                if cancelled {
                    return Err(Failure::Rejected);
                }
            }
            Wake::Gone => return Err(Failure::new("the other device went away")),
            Wake::File { .. } => return Err(Failure::new("a file before it was accepted")),
        }
    }

    let mut waiting = expected.texts;
    tokio::fs::create_dir_all(directory).await?;
    if !has_room(directory, report.transfer.total)? {
        respond(link, Status::NotEnoughSpace).await?;
        return Err(Failure::new("not enough space"));
    }
    // Nothing is on disk until here.
    let mut store = Store::open(directory, &expected.files).await?;
    respond(link, Status::Accept).await?;
    report.change(|transfer| transfer.state = State::Transferring);

    while !(store.is_finished() && waiting.is_empty()) {
        match link.next(commands, Instant::now() + SILENCE).await? {
            Wake::File {
                id,
                offset,
                body,
                last,
            } => {
                let saved = store.write(id, offset, &body, last).await?;
                report.progress(body.len() as u64);
                if let Some(path) = saved {
                    report.change(|transfer| {
                        transfer.saved.push(path.to_string_lossy().into_owned());
                    });
                }
            }
            Wake::Bytes(id, data) => match waiting.remove(&id) {
                Some(place) => {
                    let content = read_text(&report.transfer.texts[place], data);
                    report.change(|transfer| {
                        transfer.done += content.len() as u64;
                        transfer.texts[place].content = Some(content);
                    });
                }
                None => {
                    let cancelled = decode_sharing(&data)
                        .is_some_and(|frame| frame.r#type() == ShareType::Cancel);
                    if cancelled {
                        return Err(Failure::Cancelled);
                    }
                }
            },
            Wake::Gone => return Err(Failure::new("the other device went away")),
            Wake::Command(Command::Accept) => {}
            Wake::Command(_) => return Err(Failure::Cancelled),
        }
    }
    Ok(())
}

async fn respond<S: AsyncRead + AsyncWrite + Send + 'static>(
    link: &mut Link<S>,
    status: Status,
) -> Result<(), Failure> {
    link.send_sharing(share::V1Frame {
        r#type: Some(ShareType::Response.into()),
        connection_response: Some(share::ConnectionResponseFrame {
            status: Some(status.into()),
            ..Default::default()
        }),
        ..Default::default()
    })
    .await
}

/// Tells what is on offer, and what to wait for if it is taken.
fn announce(
    report: &mut Reporter,
    peer: Info,
    pin: String,
    introduction: &share::IntroductionFrame,
) -> Result<Expected, Failure> {
    let (files, texts, wifi) = (
        &introduction.file_metadata,
        &introduction.text_metadata,
        &introduction.wifi_credentials_metadata,
    );
    if files.len() > MAX_FILES || texts.len() + wifi.len() > MAX_TEXTS {
        return Err(Failure::new("too much at once"));
    }
    if files.is_empty() && texts.is_empty() && wifi.is_empty() {
        return Err(Failure::new("nothing we can receive"));
    }

    let mut expected = Expected::default();
    let mut total: u64 = 0;
    for file in files {
        let size =
            u64::try_from(file.size()).map_err(|_| Failure::new("a file of negative size"))?;
        total = total
            .checked_add(size)
            .ok_or_else(|| Failure::new("files too large to add up"))?;
        expected.files.push((
            file.payload_id(),
            safe_path(file.parent_folder(), file.name()),
            size,
        ));
    }
    let mut shown = Vec::new();
    for text in texts {
        expected.texts.insert(text.payload_id(), shown.len());
        shown.push(Text {
            kind: match text.r#type() {
                text_metadata::Type::Url => "url",
                text_metadata::Type::Address => "address",
                text_metadata::Type::PhoneNumber => "phone",
                _ => "text",
            },
            title: text.text_title().to_owned(),
            content: None,
        });
    }
    for network in wifi {
        expected.texts.insert(network.payload_id(), shown.len());
        shown.push(Text {
            kind: "wifi",
            title: network.ssid().to_owned(),
            content: None,
        });
    }

    report.transfer.peer = peer.name.unwrap_or_default();
    report.transfer.kind = peer.kind;
    report.transfer.pin = Some(pin);
    report.transfer.files = expected
        .files
        .iter()
        .map(|file| file.1.to_string_lossy().into_owned())
        .collect();
    report.transfer.texts = shown;
    report.transfer.total = total;
    report.transfer.state = State::Waiting;
    report.announce();
    Ok(expected)
}

/// What a text payload says: Wi-Fi passwords come wrapped in a message
/// of their own, the rest as they are.
fn read_text(text: &Text, data: Vec<u8>) -> String {
    if text.kind == "wifi"
        && let Ok(credentials) = share::WifiCredentials::decode(&*data)
    {
        return credentials.password().to_owned();
    }
    String::from_utf8_lossy(&data).into_owned()
}
