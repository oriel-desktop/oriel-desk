//! What both sides of a connection have in common: reading on one side
//! of it while the other goes on, the handshake's plain messages, then
//! everything sealed, the keep-alives that have to go on all the while,
//! and the negotiation before anything is sent.

use std::time::Duration;

use prost::Message;
use rand::Rng;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until, timeout_at};

use super::{Command, Failure};
use crate::protocol::payload::{self, Assembler, Received};
use crate::protocol::proto::connections::{
    OfflineFrame, connection_response_frame::ResponseStatus, v1_frame::FrameType,
};
use crate::protocol::proto::share;
use crate::protocol::proto::share::v1_frame::FrameType as ShareType;
use crate::protocol::secure::Channel;
use crate::protocol::ukey2::Keys;
use crate::protocol::{frame, ukey2};

/// How long each step of the handshake may take.
pub const STEP: Duration = Duration::from_secs(15);
/// How long someone has to make up their mind.
pub const DECISION: Duration = Duration::from_secs(120);
/// How long a transfer under way may be silent. Keep-alives go every ten
/// seconds, so this means the other side is gone.
pub const SILENCE: Duration = Duration::from_secs(35);
/// How often the other side has to hear from us.
const KEEP_ALIVE: Duration = Duration::from_secs(10);
/// How many messages may wait to be looked at.
const BACKLOG: usize = 8;

/// What happened while waiting.
#[derive(Debug)]
pub enum Wake {
    /// A bytes payload arrived.
    Bytes(i64, Vec<u8>),
    /// A chunk of a file arrived.
    File {
        id: i64,
        offset: i64,
        body: Vec<u8>,
        last: bool,
    },
    /// The other side said it is leaving, or just left.
    Gone,
    Command(Command),
}

/// One connection. Reading is a task of its own, since a read cut off
/// halfway through a message would lose its place.
pub struct Link<S> {
    writer: WriteHalf<S>,
    messages: mpsc::Receiver<std::io::Result<Vec<u8>>>,
    reader: JoinHandle<()>,
    channel: Option<Channel>,
    assembler: Assembler,
    spoken: Instant,
}

impl<S> Drop for Link<S> {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

async fn read_all<S: AsyncRead>(
    mut stream: ReadHalf<S>,
    messages: mpsc::Sender<std::io::Result<Vec<u8>>>,
) {
    loop {
        let message = match frame::read(&mut stream).await {
            Ok(Some(message)) => Ok(message),
            Ok(None) => return,
            Err(error) => Err(error),
        };
        let bad = message.is_err();
        if messages.send(message).await.is_err() || bad {
            return;
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Send + 'static> Link<S> {
    pub fn new(stream: S) -> Self {
        let (reader, writer) = tokio::io::split(stream);
        let (sender, messages) = mpsc::channel(BACKLOG);
        Self {
            writer,
            messages,
            reader: tokio::spawn(read_all(reader, sender)),
            channel: None,
            assembler: Assembler::default(),
            spoken: Instant::now(),
        }
    }

    /// Sends a message of the handshake.
    pub async fn send_plain(&mut self, message: &[u8]) -> Result<(), Failure> {
        frame::write(&mut self.writer, message).await?;
        Ok(())
    }

    /// Waits for a message of the handshake.
    pub async fn receive_plain(&mut self) -> Result<Vec<u8>, Failure> {
        match timeout_at(Instant::now() + STEP, self.messages.recv()).await {
            Ok(Some(message)) => Ok(message?),
            Ok(None) => Err(Failure::new("the connection closed")),
            Err(_) => Err(Failure::new("timed out during the handshake")),
        }
    }

    /// Tells the other side why the handshake is over, and says so.
    pub async fn refuse(&mut self, error: ukey2::Error) -> Failure {
        if let Some(alert) = &error.alert {
            let _ = self.send_plain(alert).await;
        }
        Failure::new(error.to_string())
    }

    /// From here on everything is encrypted.
    pub fn secure(&mut self, keys: Keys) {
        self.channel = Some(Channel::new(keys));
    }

    /// Sends a frame, sealed.
    pub async fn send(&mut self, frame: OfflineFrame) -> Result<(), Failure> {
        let channel = self
            .channel
            .as_mut()
            .ok_or_else(|| Failure::new("not secure yet"))?;
        let sealed = channel.seal(frame.encode_to_vec());
        // A side that has stopped reading would otherwise hold this here
        // for ever, once what it can take is full.
        timeout_at(
            Instant::now() + SILENCE,
            frame::write(&mut self.writer, &sealed),
        )
        .await
        .map_err(|_| Failure::new("the other device stopped reading"))??;
        self.spoken = Instant::now();
        Ok(())
    }

    /// Sends a piece of the negotiation.
    pub async fn send_sharing(&mut self, frame: share::V1Frame) -> Result<(), Failure> {
        for each in payload::sharing(frame) {
            self.send(each).await?;
        }
        Ok(())
    }

    /// Makes sense of a message, which may be nothing to anyone but here.
    async fn digest(&mut self, sealed: &[u8]) -> Result<Option<Wake>, Failure> {
        let channel = self
            .channel
            .as_mut()
            .ok_or_else(|| Failure::new("not secure yet"))?;
        let opened = channel.open(sealed)?;
        let frame = OfflineFrame::decode(&*opened)?;
        let Some(v1) = frame.v1 else {
            return Ok(None);
        };
        match v1.r#type() {
            FrameType::PayloadTransfer => {
                let transfer = v1
                    .payload_transfer
                    .ok_or_else(|| Failure::new("a payload frame without a payload"))?;
                Ok(match self.assembler.take(transfer).map_err(Failure::new)? {
                    Received::Bytes(id, data) => Some(Wake::Bytes(id, data)),
                    Received::File {
                        id,
                        offset,
                        body,
                        last,
                    } => Some(Wake::File {
                        id,
                        offset,
                        body,
                        last,
                    }),
                    Received::Nothing => None,
                })
            }
            FrameType::KeepAlive => {
                if !v1.keep_alive.and_then(|each| each.ack).unwrap_or(false) {
                    self.send(payload::keep_alive(true)).await?;
                }
                Ok(None)
            }
            FrameType::Disconnection => Ok(Some(Wake::Gone)),
            // Newer devices have more to say than this needs to hear.
            other => {
                eprintln!("oriel-share: ignoring a frame of type {other:?}");
                Ok(None)
            }
        }
    }

    /// Waits for what happens next, keeping the connection alive, until
    /// `deadline`. A person who has gone counts as cancelling.
    pub async fn next(
        &mut self,
        commands: &mut mpsc::Receiver<Command>,
        deadline: Instant,
    ) -> Result<Wake, Failure> {
        loop {
            tokio::select! {
                message = self.messages.recv() => {
                    let Some(message) = message else {
                        return Ok(Wake::Gone);
                    };
                    if let Some(wake) = self.digest(&message?).await? {
                        return Ok(wake);
                    }
                }
                command = commands.recv() => {
                    return Ok(Wake::Command(command.unwrap_or(Command::Cancel)));
                }
                () = sleep_until(self.spoken + KEEP_ALIVE) => {
                    self.send(payload::keep_alive(false)).await?;
                }
                () = sleep_until(deadline) => {
                    return Err(Failure::new("timed out"));
                }
            }
        }
    }

    /// What has happened already, without waiting, for a side that is
    /// busy sending.
    pub async fn poll(
        &mut self,
        commands: &mut mpsc::Receiver<Command>,
    ) -> Result<Option<Wake>, Failure> {
        match commands.try_recv() {
            Ok(command) => return Ok(Some(Wake::Command(command))),
            Err(mpsc::error::TryRecvError::Disconnected) => {
                return Ok(Some(Wake::Command(Command::Cancel)));
            }
            Err(mpsc::error::TryRecvError::Empty) => {}
        }
        while let Ok(message) = self.messages.try_recv() {
            if let Some(wake) = self.digest(&message?).await? {
                return Ok(Some(wake));
            }
        }
        Ok(None)
    }

    /// Both sides' first step once encrypted, which is the same: each
    /// shows a proof of who it is and says how the other's went. Those
    /// mean something only with a Google account, so ours are noise and
    /// the answer is that it could not be checked.
    pub async fn exchange_proofs(
        &mut self,
        commands: &mut mpsc::Receiver<Command>,
    ) -> Result<(), Failure> {
        let (mut secret, mut signed) = (vec![0; 6], vec![0; 72]);
        rand::rng().fill(&mut secret[..]);
        rand::rng().fill(&mut signed[..]);
        self.send_sharing(share::V1Frame {
            r#type: Some(ShareType::PairedKeyEncryption.into()),
            paired_key_encryption: Some(share::PairedKeyEncryptionFrame {
                secret_id_hash: Some(secret),
                signed_data: Some(signed),
                ..Default::default()
            }),
            ..Default::default()
        })
        .await?;

        let mut answered = false;
        loop {
            match self.next_sharing(commands, Instant::now() + STEP).await? {
                frame if frame.r#type() == ShareType::PairedKeyEncryption && !answered => {
                    answered = true;
                    self.send_sharing(share::V1Frame {
                        r#type: Some(ShareType::PairedKeyResult.into()),
                        paired_key_result: Some(share::PairedKeyResultFrame {
                            status: Some(share::paired_key_result_frame::Status::Unable.into()),
                            ..Default::default()
                        }),
                        ..Default::default()
                    })
                    .await?;
                }
                frame if frame.r#type() == ShareType::PairedKeyResult && answered => return Ok(()),
                _ => {}
            }
        }
    }

    /// Waits for the next piece of the negotiation.
    pub async fn next_sharing(
        &mut self,
        commands: &mut mpsc::Receiver<Command>,
        deadline: Instant,
    ) -> Result<share::V1Frame, Failure> {
        loop {
            match self.next(commands, deadline).await? {
                Wake::Bytes(_, data) => {
                    if let Some(frame) = decode_sharing(&data) {
                        return Ok(frame);
                    }
                }
                Wake::Gone => return Err(Failure::new("the other device went away")),
                Wake::Command(Command::Accept) => {}
                Wake::Command(Command::Reject | Command::Cancel) => return Err(Failure::Cancelled),
                Wake::File { .. } => return Err(Failure::new("a file before it was accepted")),
            }
        }
    }

    /// Says goodbye. Whether that is heard no longer matters.
    pub async fn close(mut self) {
        if self.channel.is_some() {
            let _ = self.send(payload::disconnection()).await;
        }
        let _ = self.writer.shutdown().await;
    }
}

/// Both sides say in the open that the connection stands. Android may
/// leave the newer field out and give only the old status, 0 for yes.
pub fn is_accepted(frame: &[u8]) -> Result<(), Failure> {
    let frame = OfflineFrame::decode(frame)?;
    let response = frame
        .v1
        .filter(|v1| v1.r#type() == FrameType::ConnectionResponse)
        .and_then(|v1| v1.connection_response)
        .ok_or_else(|| Failure::new("expected a connection response"))?;
    #[allow(deprecated)]
    let old_yes = response.status == Some(0);
    if response.response != Some(ResponseStatus::Accept.into()) && !old_yes {
        return Err(Failure::new("the other device turned the connection down"));
    }
    Ok(())
}

/// Reads a piece of the negotiation.
pub fn decode_sharing(data: &[u8]) -> Option<share::V1Frame> {
    share::Frame::decode(data).ok()?.v1
}

/// Tells the other side a transfer is off.
pub fn cancel_frame() -> share::V1Frame {
    share::V1Frame {
        r#type: Some(ShareType::Cancel.into()),
        ..Default::default()
    }
}
