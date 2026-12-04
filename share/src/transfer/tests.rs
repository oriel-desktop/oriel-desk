//! Both sides at once, over a pipe, with people played by channels.

use std::path::PathBuf;
use std::sync::Arc;

use tokio::io::{AsyncWriteExt, DuplexStream};
use tokio::sync::{Semaphore, mpsc};

use super::outbound::{self, Offer, Sender};
use super::*;
use crate::protocol::frame;

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "oriel-share-transfer-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(path.join("in")).unwrap();
        Self(path)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn received(&self) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(self.0.join("in"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Side {
    commands: mpsc::Sender<Command>,
    reports: mpsc::UnboundedReceiver<Report>,
}

impl Side {
    /// The next thing told of the transfer; `None` once it is over.
    async fn update(&mut self) -> Option<Transfer> {
        match self.reports.recv().await {
            Some(Report::Update(transfer)) => Some(transfer),
            _ => None,
        }
    }

    /// Waits until it is in this state.
    async fn until(&mut self, state: State) -> Transfer {
        loop {
            let transfer = self.update().await.expect("it ended before getting there");
            assert!(
                !(transfer.state.is_over() && transfer.state != state),
                "{transfer:?}"
            );
            if transfer.state == state {
                return transfer;
            }
        }
    }

    /// Waits for how it ended.
    async fn end(&mut self) -> Transfer {
        let mut last = None;
        while let Some(transfer) = self.update().await {
            last = Some(transfer);
        }
        last.expect("it should have been told of")
    }
}

fn start_receiving(stream: DuplexStream, directory: PathBuf) -> Side {
    let (commands, received) = mpsc::channel(4);
    let (told, reports) = mpsc::unbounded_channel();
    let report = Reporter::new(Transfer::new(1, Direction::In), told);
    let permit = Arc::new(Semaphore::new(1)).try_acquire_owned().unwrap();
    tokio::spawn(inbound::receive(
        stream, directory, report, received, permit,
    ));
    Side { commands, reports }
}

fn start_sending(stream: DuplexStream, offer: Offer) -> Side {
    let (commands, mut received) = mpsc::channel(4);
    let (told, reports) = mpsc::unbounded_channel();
    let mut report = Reporter::new(Transfer::new(2, Direction::Out), told);
    let sender = Sender {
        id: *b"test",
        name: "the sender".into(),
    };
    tokio::spawn(async move {
        let end = outbound::send(stream, sender, offer, &mut report, &mut received).await;
        report.finish(end);
    });
    Side { commands, reports }
}

fn pipe() -> (DuplexStream, DuplexStream) {
    tokio::io::duplex(1 << 16)
}

fn start(scratch: &Scratch, offer: Offer) -> (Side, Side) {
    let (near, far) = pipe();
    (
        start_sending(near, offer),
        start_receiving(far, scratch.0.join("in")),
    )
}

#[tokio::test]
async fn files_arrive_whole() {
    let scratch = Scratch::new("files");
    // More than a few chunks' worth, and one with nothing in it.
    let big: Vec<u8> = (0..2_000_000u32).map(|i| (i % 251) as u8).collect();
    let paths = vec![
        scratch.file("big.bin", &big),
        scratch.file("empty.txt", b""),
    ];
    let (mut sending, mut receiving) = start(&scratch, Offer::Files(paths));

    let waiting = receiving.until(State::Waiting).await;
    assert_eq!(waiting.peer, "the sender");
    assert_eq!(waiting.files, ["big.bin", "empty.txt"]);
    assert_eq!(waiting.total, big.len() as u64);
    assert!(
        scratch.received().is_empty(),
        "nothing is on disk before it is accepted"
    );
    let sender = sending.until(State::Waiting).await;
    assert_eq!(sender.pin, waiting.pin);
    assert_eq!(sender.pin.as_ref().unwrap().len(), 4);

    receiving.commands.send(Command::Accept).await.unwrap();
    let done = receiving.end().await;
    assert_eq!(done.state, State::Done, "{done:?}");
    assert_eq!(done.done, big.len() as u64);
    assert_eq!(done.saved.len(), 2);
    assert_eq!(sending.end().await.state, State::Done);
    assert_eq!(scratch.received(), ["big.bin", "empty.txt"]);
    assert_eq!(std::fs::read(scratch.0.join("in/big.bin")).unwrap(), big);
}

#[tokio::test]
async fn a_folder_arrives_as_it_was() {
    let scratch = Scratch::new("folder");
    let folder = scratch.0.join("test");
    std::fs::create_dir_all(folder.join("sub/deeper")).unwrap();
    std::fs::create_dir_all(folder.join("empty")).unwrap();
    std::fs::write(folder.join("b.jpg"), b"b").unwrap();
    std::fs::write(folder.join("sub/a.jpg"), b"a").unwrap();
    std::fs::write(folder.join("sub/deeper/c.txt"), b"c").unwrap();
    // A link inside is not followed: it would lead round in a circle.
    std::os::unix::fs::symlink(&folder, folder.join("sub/back")).unwrap();
    let alone = scratch.file("alone.txt", b"x");
    let (mut sending, mut receiving) = start(&scratch, Offer::Files(vec![folder, alone]));

    let waiting = receiving.until(State::Waiting).await;
    assert_eq!(
        waiting.files,
        [
            "test/b.jpg",
            "test/sub/a.jpg",
            "test/sub/deeper/c.txt",
            "alone.txt"
        ]
    );
    assert_eq!(sending.until(State::Waiting).await.files, waiting.files);
    receiving.commands.send(Command::Accept).await.unwrap();
    assert_eq!(receiving.end().await.state, State::Done);
    assert_eq!(sending.end().await.state, State::Done);
    assert_eq!(scratch.received(), ["alone.txt", "test"]);
    let read = |path: &str| std::fs::read(scratch.0.join("in").join(path)).unwrap();
    assert_eq!(read("test/sub/deeper/c.txt"), b"c");
    assert_eq!(read("test/sub/a.jpg"), b"a");
    assert!(!scratch.0.join("in/test/empty").exists());
}

#[tokio::test]
async fn a_folder_with_no_files_is_said_at_once() {
    let scratch = Scratch::new("nofiles");
    std::fs::create_dir_all(scratch.0.join("hollow/inner")).unwrap();
    let (near, _far) = pipe();
    let mut sending = start_sending(near, Offer::Files(vec![scratch.0.join("hollow")]));
    let end = sending.reports.recv().await;
    assert!(matches!(end, Some(Report::Over(_))));
}

#[tokio::test]
async fn text_arrives_after_it_is_accepted() {
    let scratch = Scratch::new("text");
    let (mut sending, mut receiving) = start(&scratch, Offer::Text("https://example.com/".into()));
    let waiting = receiving.until(State::Waiting).await;
    assert_eq!(waiting.texts[0].kind, "url");
    assert_eq!(waiting.texts[0].content, None);
    receiving.commands.send(Command::Accept).await.unwrap();
    let done = receiving.end().await;
    assert_eq!(done.state, State::Done);
    assert_eq!(
        done.texts[0].content.as_deref(),
        Some("https://example.com/")
    );
    assert_eq!(sending.end().await.state, State::Done);
}

#[tokio::test]
async fn text_with_every_byte_value_is_kept_whole() {
    let scratch = Scratch::new("bytes");
    let text = "a\u{10}b".to_owned();
    let (_sending, mut receiving) = start(&scratch, Offer::Text(text.clone()));
    receiving.until(State::Waiting).await;
    receiving.commands.send(Command::Accept).await.unwrap();
    assert_eq!(receiving.end().await.texts[0].content, Some(text));
}

#[tokio::test]
async fn saying_no_tells_the_other_side() {
    let scratch = Scratch::new("no");
    let path = scratch.file("a.txt", b"hello");
    let (mut sending, mut receiving) = start(&scratch, Offer::Files(vec![path]));
    receiving.until(State::Waiting).await;
    receiving.commands.send(Command::Reject).await.unwrap();
    assert_eq!(receiving.end().await.state, State::Rejected);
    assert_eq!(sending.end().await.state, State::Rejected);
    assert!(scratch.received().is_empty());
}

#[tokio::test]
async fn cancelling_halfway_leaves_nothing_behind() {
    let scratch = Scratch::new("cancel");
    let path = scratch.file("big.bin", &vec![7; 64_000_000]);
    let (mut sending, mut receiving) = start(&scratch, Offer::Files(vec![path]));
    receiving.until(State::Waiting).await;
    receiving.commands.send(Command::Accept).await.unwrap();
    receiving.until(State::Transferring).await;
    receiving.commands.send(Command::Cancel).await.unwrap();
    assert_eq!(receiving.end().await.state, State::Cancelled);
    assert!(sending.end().await.state.is_over());
    assert!(scratch.received().is_empty());
}

#[tokio::test]
async fn the_sender_can_cancel_too() {
    let scratch = Scratch::new("sender");
    let path = scratch.file("big.bin", &vec![7; 64_000_000]);
    let (mut sending, mut receiving) = start(&scratch, Offer::Files(vec![path]));
    receiving.until(State::Waiting).await;
    receiving.commands.send(Command::Accept).await.unwrap();
    sending.until(State::Transferring).await;
    sending.commands.send(Command::Cancel).await.unwrap();
    assert_eq!(sending.end().await.state, State::Cancelled);
    assert!(receiving.end().await.state.is_over());
    assert!(scratch.received().is_empty());
}

#[tokio::test]
async fn a_sender_that_vanishes_leaves_nothing_behind() {
    let scratch = Scratch::new("vanish");
    let path = scratch.file("big.bin", &vec![7; 64_000_000]);
    let (near, far) = pipe();
    let mut sending = start_sending(near, Offer::Files(vec![path]));
    let mut receiving = start_receiving(far, scratch.0.join("in"));
    receiving.until(State::Waiting).await;
    receiving.commands.send(Command::Accept).await.unwrap();
    sending.until(State::Transferring).await;
    // The person goes, and with them the channel.
    drop(sending.commands);
    assert!(sending.reports.recv().await.is_some());
    let end = receiving.end().await;
    assert!(
        matches!(end.state, State::Failed | State::Cancelled),
        "{end:?}"
    );
    assert!(scratch.received().is_empty());
}

#[tokio::test]
async fn a_name_full_of_dots_stays_in_the_directory() {
    let scratch = Scratch::new("dots");
    // What is announced is the file's name, so it takes a path that has
    // such a name to get one out of the sender here; the store's tests
    // cover what the wire could say.
    let path = scratch.file(".hidden", b"x");
    let (_sending, mut receiving) = start(&scratch, Offer::Files(vec![path]));
    receiving.until(State::Waiting).await;
    receiving.commands.send(Command::Accept).await.unwrap();
    assert_eq!(receiving.end().await.state, State::Done);
    assert_eq!(scratch.received(), ["hidden"]);
}

#[tokio::test]
async fn a_file_that_is_not_there_is_said_at_once() {
    let scratch = Scratch::new("missing");
    let (near, _far) = pipe();
    let mut sending = start_sending(near, Offer::Files(vec![scratch.0.join("nothing")]));
    let end = sending.reports.recv().await;
    assert!(matches!(end, Some(Report::Over(_))));
}

#[tokio::test]
async fn nonsense_is_never_shown_to_anyone() {
    let scratch = Scratch::new("nonsense");
    let (mut near, far) = pipe();
    let mut receiving = start_receiving(far, scratch.0.join("in"));
    frame::write(&mut near, b"\xff\xff\xffnot a request")
        .await
        .unwrap();
    assert!(matches!(
        receiving.reports.recv().await,
        Some(Report::Over(_))
    ));
}

#[tokio::test]
async fn a_stream_of_garbage_ends_quietly() {
    let scratch = Scratch::new("garbage");
    let (mut near, far) = pipe();
    let mut receiving = start_receiving(far, scratch.0.join("in"));
    near.write_all(&[0xFF; 64]).await.unwrap();
    assert!(matches!(
        receiving.reports.recv().await,
        Some(Report::Over(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn a_connection_that_says_nothing_is_let_go() {
    let scratch = Scratch::new("silent");
    let (_near, far) = pipe();
    let mut receiving = start_receiving(far, scratch.0.join("in"));
    assert!(matches!(
        receiving.reports.recv().await,
        Some(Report::Over(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn nobody_answering_ends_it() {
    let scratch = Scratch::new("nobody");
    let path = scratch.file("a.txt", b"hello");
    let (mut sending, mut receiving) = start(&scratch, Offer::Files(vec![path]));
    receiving.until(State::Waiting).await;
    let end = receiving.end().await;
    assert_eq!(end.state, State::Failed);
    assert!(sending.end().await.state.is_over());
    assert!(scratch.received().is_empty());
}
