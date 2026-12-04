//! One transfer, in either direction, from the first byte to the last:
//! what is known of it ([`Transfer`]), how it is told about ([`Reporter`])
//! and told what to do ([`Command`]), what a connection has in common
//! ([`link`]), and the two sides ([`inbound`], [`outbound`]), with
//! [`store`] for what ends up on disk.
//!
//! Each runs as a task of its own and knows nothing of the rest of the
//! service: it is handed a stream, and goes on until it is over.

pub mod inbound;
pub mod link;
pub mod outbound;
pub mod store;
#[cfg(test)]
mod tests;

use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::mpsc;

use crate::protocol::endpoint::Kind;

/// How often progress is told, at most.
const PROGRESS_EVERY: Duration = Duration::from_millis(250);

/// Which way a transfer goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    In,
    Out,
}

/// How far a transfer has got, as people care about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Connecting,
    /// Someone has to say yes: here if it is coming in, on the other
    /// device if it is going out.
    Waiting,
    Transferring,
    Done,
    Rejected,
    Cancelled,
    Failed,
}

impl State {
    pub fn is_over(self) -> bool {
        matches!(
            self,
            Self::Done | Self::Rejected | Self::Cancelled | Self::Failed
        )
    }
}

/// Something short sent rather than a file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Text {
    /// `text`, `url`, `address`, `phone` or `wifi`.
    pub kind: &'static str,
    /// What it is called, and for `wifi` the name of the network.
    pub title: String,
    /// What it says, and for `wifi` the password. Nothing until it has
    /// arrived, which is after it is accepted.
    pub content: Option<String>,
}

/// All that is known of a transfer, which is what gets told each time.
#[derive(Clone, Debug, Serialize)]
pub struct Transfer {
    pub id: u64,
    pub direction: Direction,
    pub state: State,
    /// Who is on the other end, and what sort of device it is.
    pub peer: String,
    pub kind: Kind,
    /// The digits both people should see.
    pub pin: Option<String>,
    /// The names of the files.
    pub files: Vec<String>,
    /// Where the files ended up, as each is finished.
    pub saved: Vec<String>,
    pub texts: Vec<Text>,
    pub total: u64,
    pub done: u64,
    pub error: Option<String>,
    /// Whether it goes over Bluetooth rather than the network.
    pub bluetooth: bool,
}

impl Transfer {
    pub fn new(id: u64, direction: Direction) -> Self {
        Self {
            id,
            direction,
            state: State::Connecting,
            peer: String::new(),
            kind: Kind::Unknown,
            pin: None,
            files: Vec::new(),
            saved: Vec::new(),
            texts: Vec::new(),
            total: 0,
            done: 0,
            error: None,
            bluetooth: false,
        }
    }
}

/// What a person decided about a transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Accept,
    Reject,
    Cancel,
}

/// What comes out of a running transfer.
#[derive(Debug)]
pub enum Report {
    Update(Transfer),
    /// It is over, and nothing more will be heard of it.
    Over(u64),
}

/// A transfer's account of itself. Nothing is told until `announce`:
/// connections that come to nothing are nobody's concern.
pub struct Reporter {
    pub transfer: Transfer,
    reports: mpsc::UnboundedSender<Report>,
    announced: bool,
    told: Instant,
}

impl Reporter {
    pub fn new(transfer: Transfer, reports: mpsc::UnboundedSender<Report>) -> Self {
        Self {
            transfer,
            reports,
            announced: false,
            told: Instant::now(),
        }
    }

    fn tell(&mut self) {
        if self.announced {
            self.told = Instant::now();
            // It is gone only if the service is going down.
            let _ = self.reports.send(Report::Update(self.transfer.clone()));
        }
    }

    /// From now on, people are to know of this.
    pub fn announce(&mut self) {
        self.announced = true;
        self.tell();
    }

    pub fn change(&mut self, change: impl FnOnce(&mut Transfer)) {
        change(&mut self.transfer);
        self.tell();
    }

    /// More has gone by. This may come very often, and is told seldom.
    pub fn progress(&mut self, bytes: u64) {
        self.transfer.done += bytes;
        if self.told.elapsed() >= PROGRESS_EVERY {
            self.tell();
        }
    }

    /// How it ended, once.
    pub fn finish(mut self, end: Result<(), Failure>) {
        let (state, error) = match end {
            Ok(()) => (State::Done, None),
            Err(Failure::Rejected) => (State::Rejected, None),
            Err(Failure::Cancelled) => (State::Cancelled, None),
            Err(Failure::Failed(error)) => (State::Failed, Some(error)),
        };
        self.transfer.state = state;
        self.transfer.error = error;
        self.tell();
        let _ = self.reports.send(Report::Over(self.transfer.id));
    }
}

/// Why a transfer ended before it was done.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Rejected,
    Cancelled,
    Failed(String),
}

impl Failure {
    pub fn new(reason: impl Into<String>) -> Self {
        Self::Failed(reason.into())
    }
}

impl<E: std::error::Error> From<E> for Failure {
    fn from(error: E) -> Self {
        Self::Failed(error.to_string())
    }
}
