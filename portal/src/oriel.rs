//! The one connection to oriel's socket that everything here shares;
//! and, since it speaks as oriel's does, the one to oriel-config's
//! (`crate::config`).
//!
//! oriel answers each request in turn, and tells of keys between its
//! answers on the connection that asked for them. What it reads is read
//! by a task of the connection's own and passed on in the order it came:
//! answers to whoever is waiting for one, the rest kept until the daemon
//! comes to it.
//!
//! oriel forgets what a connection held once it is gone. So the
//! connection counts how many times it was made, and what holds
//! something over it remembers on which: when it is made again, the
//! daemon asks each part to ask for what it had once more.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::OwnedWriteHalf;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

/// How long oriel is waited for.
const PATIENCE: Duration = Duration::from_secs(5);

/// Where oriel's socket is: `ORIEL_SOCKET`, or where oriel puts it for
/// the display in `WAYLAND_DISPLAY`.
pub fn socket() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("ORIEL_SOCKET") {
        return Some(path.into());
    }
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    let display = std::env::var("WAYLAND_DISPLAY").ok()?;
    Some(runtime.join("oriel").join(format!("{display}.sock")))
}

/// What oriel said that nobody was waiting for.
pub enum Heard {
    /// Something that happened (`event`).
    Event(Value),
    /// The connection is gone, with what was held over it.
    Lost,
}

struct Connection {
    write: OwnedWriteHalf,
    /// Every line oriel said, in order.
    said: mpsc::UnboundedReceiver<Value>,
    reader: JoinHandle<()>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

pub struct Oriel {
    path: PathBuf,
    connection: Option<Connection>,
    /// Events read while an answer was waited for.
    kept: VecDeque<Value>,
    /// How many times the connection was made.
    made: u64,
    /// The last request's `id`.
    last: u64,
}

impl Oriel {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            connection: None,
            kept: VecDeque::new(),
            made: 0,
            last: 0,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Which connection this is, counted from 1; what was held over
    /// another is not held any more.
    pub fn made(&self) -> u64 {
        self.made
    }

    pub fn is_connected(&self) -> bool {
        self.connection.is_some()
    }

    pub async fn connect(&mut self) -> std::io::Result<()> {
        self.connection = None;
        let (read, write) = UnixStream::connect(&self.path).await?.into_split();
        let (tell, said) = mpsc::unbounded_channel();
        let reader = tokio::spawn(async move {
            let mut lines = BufReader::new(read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                // What is not JSON is nothing anybody waits for.
                let Ok(said) = serde_json::from_str(&line) else {
                    continue;
                };
                if tell.send(said).is_err() {
                    return;
                }
            }
        });
        self.connection = Some(Connection {
            write,
            said,
            reader,
        });
        self.made += 1;
        Ok(())
    }

    /// Asks oriel, connecting first if need be: what it answers under
    /// `ok`, or what went wrong. A connection found lost on the way is
    /// made again once.
    pub async fn ask(&mut self, request: Value) -> Result<Value, String> {
        let was_there = self.connection.is_some();
        let mut answer = self.try_ask(&request).await;
        if was_there && answer.is_err() && self.connection.is_none() {
            answer = self.try_ask(&request).await;
        }
        let mut answer = answer.map_err(|err| format!("{}: {err}", self.path.display()))?;
        match answer.get("err") {
            Some(err) => Err(err["message"].as_str().unwrap_or_default().to_owned()),
            None => Ok(answer["ok"].take()),
        }
    }

    async fn try_ask(&mut self, request: &Value) -> std::io::Result<Value> {
        if self.connection.is_none() {
            self.connect().await?;
        }
        self.last += 1;
        let id = self.last;
        let mut request = request.clone();
        request["id"] = id.into();
        let mut line = request.to_string();
        line.push('\n');
        let (connection, kept) = (self.connection.as_mut().unwrap(), &mut self.kept);
        let answer = async {
            connection.write.write_all(line.as_bytes()).await?;
            loop {
                let Some(said) = connection.said.recv().await else {
                    return Err(std::io::ErrorKind::UnexpectedEof.into());
                };
                if said.get("event").is_some() {
                    kept.push_back(said);
                } else if said["id"] == id {
                    return Ok(said);
                }
            }
        };
        let answer = match timeout(PATIENCE, answer).await {
            Ok(answer) => answer,
            Err(_) => Err(std::io::ErrorKind::TimedOut.into()),
        };
        // Nothing is known of a connection that went wrong: what it
        // held is let go of with it.
        if answer.is_err() {
            self.connection = None;
        }
        answer
    }

    /// What oriel says next that nobody waits for; never, while there is
    /// no connection. It may be given up at any point without losing
    /// anything.
    pub async fn heard(&mut self) -> Heard {
        if let Some(event) = self.kept.pop_front() {
            return Heard::Event(event);
        }
        let Some(connection) = &mut self.connection else {
            return std::future::pending().await;
        };
        loop {
            match connection.said.recv().await {
                Some(said) if said.get("event").is_some() => return Heard::Event(said),
                // An answer that came after it was given up on.
                Some(_) => continue,
                None => break,
            }
        }
        self.connection = None;
        Heard::Lost
    }
}
