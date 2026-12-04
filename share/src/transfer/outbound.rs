//! Sending: we connect to another device and offer it something.

use std::path::{Path, PathBuf};

use prost::Message;
use rand::Rng;
use tokio::fs::File;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::link::{DECISION, Link, STEP, Wake, cancel_frame, decode_sharing, is_accepted};
use super::{Command, Failure, Reporter, State};
use crate::protocol::endpoint::Info;
use crate::protocol::payload::{self, CHUNK};
use crate::protocol::proto::connections::payload_transfer_frame::payload_header::PayloadType;
use crate::protocol::proto::share::{
    self, connection_response_frame::Status, file_metadata, text_metadata,
    v1_frame::FrameType as ShareType,
};
use crate::protocol::ukey2::Client;

/// How long the other side has to hang up first when all has been sent:
/// it may still be writing the last of it out.
const FAREWELL: std::time::Duration = std::time::Duration::from_secs(10);
/// What the receiving device shows of a text, as a title.
const TITLE: usize = 40;
/// The most files one offer may hold, folders and all: what we take.
const MAX_FILES: usize = 4096;

/// Who is sending, as the other device will see it.
#[derive(Clone)]
pub struct Sender {
    pub id: [u8; 4],
    pub name: String,
}

/// What can be offered.
#[derive(Clone, Debug)]
pub enum Offer {
    Files(Vec<PathBuf>),
    Text(String),
}

/// A file ready to go. It is opened when its turn comes, so that a
/// folder of many files does not hold them all open.
struct Outgoing {
    path: PathBuf,
    id: i64,
    name: String,
    size: u64,
}

/// A file found in what was chosen: where it is, the folders it is in
/// from the one that was chosen (`a/b`, empty if it was chosen itself),
/// and its size.
struct Found {
    path: PathBuf,
    folder: String,
    size: u64,
}

/// The files of what was chosen: a file as it is, and a folder as the
/// files in it, in order of name. Inside a folder, links are not
/// followed, so that none leads round in a circle or out of it, and
/// what is not a file (a pipe, a device) is left out.
fn find(chosen: &[PathBuf]) -> Result<Vec<Found>, Failure> {
    let mut found = Vec::new();
    for path in chosen {
        let about = std::fs::metadata(path)
            .map_err(|error| Failure::Failed(format!("{}: {error}", path.display())))?;
        if about.is_file() {
            found.push(Found {
                path: path.clone(),
                folder: String::new(),
                size: about.len(),
            });
        } else if about.is_dir() {
            let before = found.len();
            walk(path, &file_name(path), &mut found)?;
            if found.len() == before {
                return Err(Failure::Failed(format!(
                    "{} has no files in it",
                    path.display()
                )));
            }
        } else {
            return Err(Failure::Failed(format!(
                "{} is not a file or a folder",
                path.display()
            )));
        }
        if found.len() > MAX_FILES {
            return Err(Failure::new("too many files at once"));
        }
    }
    Ok(found)
}

fn walk(directory: &Path, folder: &str, found: &mut Vec<Found>) -> Result<(), Failure> {
    let read = |error| Failure::Failed(format!("{}: {error}", directory.display()));
    let mut entries = std::fs::read_dir(directory)
        .map_err(read)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(read)?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let kind = entry.file_type().map_err(read)?;
        let path = entry.path();
        if kind.is_file() {
            let size = entry.metadata().map_err(read)?.len();
            found.push(Found {
                path,
                folder: folder.to_owned(),
                size,
            });
            if found.len() > MAX_FILES {
                return Err(Failure::new("too many files at once"));
            }
        } else if kind.is_dir() {
            walk(&path, &format!("{folder}/{}", file_name(&path)), found)?;
        }
    }
    Ok(())
}

/// Offers something over a connection already made.
pub async fn send<S: AsyncRead + AsyncWrite + Send + 'static>(
    stream: S,
    sender: Sender,
    offer: Offer,
    report: &mut Reporter,
    commands: &mut mpsc::Receiver<Command>,
) -> Result<(), Failure> {
    let mut link = Link::new(stream);
    let end = run(&mut link, sender, offer, report, commands).await;
    if end == Err(Failure::Cancelled) {
        let _ = link.send_sharing(cancel_frame()).await;
    }
    link.close().await;
    end
}

/// Makes up what the other device is told of a file, and of the folders
/// it is in, as a phone sending a folder says them.
fn describe(path: &Path, folder: &str, id: i64, size: u64) -> share::FileMetadata {
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let kind = if path.extension().is_some_and(|extension| extension == "apk") {
        file_metadata::Type::AndroidApp
    } else {
        match mime.type_().as_str() {
            "image" => file_metadata::Type::Image,
            "video" => file_metadata::Type::Video,
            "audio" => file_metadata::Type::Audio,
            _ => file_metadata::Type::Unknown,
        }
    };
    share::FileMetadata {
        name: Some(file_name(path)),
        r#type: Some(kind.into()),
        payload_id: Some(id),
        size: Some(size as i64),
        mime_type: Some(mime.to_string()),
        id: Some(rand::rng().random_range(1..i64::MAX)),
        parent_folder: (!folder.is_empty()).then(|| folder.to_owned()),
        ..Default::default()
    }
}

/// A path's last part, which need not be UTF-8.
fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn describe_text(text: &str, id: i64) -> share::TextMetadata {
    let is_url = !text.contains(char::is_whitespace)
        && (text.starts_with("http://") || text.starts_with("https://"));
    share::TextMetadata {
        text_title: Some(text.chars().take(TITLE).collect()),
        r#type: Some(
            if is_url {
                text_metadata::Type::Url
            } else {
                text_metadata::Type::Text
            }
            .into(),
        ),
        payload_id: Some(id),
        size: Some(text.len() as i64),
        id: Some(rand::rng().random_range(1..i64::MAX)),
        ..Default::default()
    }
}

/// Opens what is offered before anything goes on the network, so that a
/// missing file is said at once and not to the other device.
async fn prepare(
    offer: &Offer,
    report: &mut Reporter,
) -> Result<
    (
        Vec<Outgoing>,
        Option<(i64, Vec<u8>)>,
        share::IntroductionFrame,
    ),
    Failure,
> {
    let mut introduction = share::IntroductionFrame::default();
    let mut outgoing = Vec::new();
    let mut text = None;
    match offer {
        Offer::Files(paths) => {
            let paths = paths.clone();
            let found = tokio::task::spawn_blocking(move || find(&paths))
                .await
                .map_err(|_| Failure::new("looking through the files failed"))??;
            for Found { path, folder, size } in found {
                let id = payload::new_id();
                let name = file_name(&path);
                introduction
                    .file_metadata
                    .push(describe(&path, &folder, id, size));
                report.transfer.files.push(match folder.as_str() {
                    "" => name.clone(),
                    _ => format!("{folder}/{name}"),
                });
                report.transfer.total += size;
                outgoing.push(Outgoing {
                    path,
                    id,
                    name,
                    size,
                });
            }
        }
        Offer::Text(content) => {
            if content.len() as i64 > payload::MAX_BYTES {
                return Err(Failure::new("the text is too long"));
            }
            let id = payload::new_id();
            introduction.text_metadata.push(describe_text(content, id));
            text = Some((id, content.clone().into_bytes()));
            report.transfer.total = content.len() as u64;
            report.transfer.texts.push(super::Text {
                kind: "text",
                title: content.chars().take(TITLE).collect(),
                content: Some(content.clone()),
            });
        }
    }
    Ok((outgoing, text, introduction))
}

async fn run<S: AsyncRead + AsyncWrite + Send + 'static>(
    link: &mut Link<S>,
    sender: Sender,
    offer: Offer,
    report: &mut Reporter,
    commands: &mut mpsc::Receiver<Command>,
) -> Result<(), Failure> {
    let (mut files, text, introduction) = prepare(&offer, report).await?;
    report.announce();

    let info = Info::encode(&sender.name);
    let request = payload::connection_request(sender.id, info, &sender.name);
    link.send_plain(&request.encode_to_vec()).await?;
    let (client, init) = Client::start();
    link.send_plain(&init).await?;
    let server_init = link.receive_plain().await?;
    let (finish, keys) = match client.finish(&server_init) {
        Ok(done) => done,
        Err(error) => return Err(link.refuse(error).await),
    };
    link.send_plain(&finish).await?;
    let pin = keys.pin.clone();
    link.send_plain(&payload::connection_response().encode_to_vec())
        .await?;
    is_accepted(&link.receive_plain().await?)?;
    link.secure(keys);
    link.exchange_proofs(commands).await?;

    link.send_sharing(share::V1Frame {
        r#type: Some(ShareType::Introduction.into()),
        introduction: Some(introduction),
        ..Default::default()
    })
    .await?;
    report.change(|transfer| {
        transfer.pin = Some(pin);
        transfer.state = State::Waiting;
    });

    let deadline = Instant::now() + DECISION;
    loop {
        let frame = link.next_sharing(commands, deadline).await?;
        match frame.r#type() {
            ShareType::Response => {
                let response = frame
                    .connection_response
                    .ok_or_else(|| Failure::new("an empty response"))?;
                match response.status() {
                    Status::Accept => break,
                    Status::NotEnoughSpace => {
                        return Err(Failure::new("the other device has no room"));
                    }
                    Status::UnsupportedAttachmentType => {
                        return Err(Failure::new("the other device cannot take this"));
                    }
                    Status::TimedOut => return Err(Failure::new("nobody answered")),
                    _ => return Err(Failure::Rejected),
                }
            }
            ShareType::Cancel => return Err(Failure::Rejected),
            _ => {}
        }
    }
    report.change(|transfer| transfer.state = State::Transferring);

    if let Some((id, data)) = text {
        let length = data.len() as u64;
        for frame in payload::bytes(id, data) {
            link.send(frame).await?;
        }
        report.progress(length);
    }
    for file in &mut files {
        send_file(link, file, report, commands).await?;
    }

    // All of it has gone; the other side says when it has it all.
    let deadline = Instant::now() + FAREWELL;
    loop {
        match link.next(commands, deadline).await {
            Ok(Wake::Gone) | Err(Failure::Failed(_)) => return Ok(()),
            Ok(Wake::Command(Command::Cancel | Command::Reject)) => return Ok(()),
            Ok(_) => {}
            Err(failure) => return Err(failure),
        }
    }
}

async fn send_file<S: AsyncRead + AsyncWrite + Send + 'static>(
    link: &mut Link<S>,
    file: &mut Outgoing,
    report: &mut Reporter,
    commands: &mut mpsc::Receiver<Command>,
) -> Result<(), Failure> {
    let total = file.size as i64;
    let mut opened = File::open(&file.path)
        .await
        .map_err(|error| Failure::Failed(format!("{}: {error}", file.path.display())))?;
    let mut offset = 0;
    let mut buffer = vec![0; CHUNK];
    loop {
        match link.poll(commands).await? {
            Some(Wake::Command(Command::Cancel | Command::Reject)) => {
                return Err(Failure::Cancelled);
            }
            Some(Wake::Gone) => return Err(Failure::new("the other device went away")),
            Some(Wake::Bytes(_, data)) => {
                let cancelled =
                    decode_sharing(&data).is_some_and(|frame| frame.r#type() == ShareType::Cancel);
                if cancelled {
                    return Err(Failure::Rejected);
                }
            }
            _ => {}
        }
        // A file that grew since it was announced is sent as it was.
        let wanted = (total - offset).min(CHUNK as i64) as usize;
        if wanted == 0 {
            break;
        }
        let read = opened.read(&mut buffer[..wanted]).await?;
        if read == 0 {
            return Err(Failure::new("the file got shorter while it was being sent"));
        }
        let frame = payload::chunk(
            file.id,
            PayloadType::File,
            Some(&file.name),
            total,
            offset,
            buffer[..read].to_vec(),
            false,
        );
        link.send(frame).await?;
        offset += read as i64;
        report.progress(read as u64);
    }
    // The end of a file is an empty chunk, as with bytes.
    let last = payload::chunk(
        file.id,
        PayloadType::File,
        Some(&file.name),
        total,
        offset,
        Vec::new(),
        true,
    );
    link.send(last).await
}

/// How long a connection may take to be made.
pub const CONNECT: std::time::Duration = STEP;
