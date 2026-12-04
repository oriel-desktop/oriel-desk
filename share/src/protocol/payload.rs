//! The layer that carries everything after the key exchange. Payloads,
//! bytes or files, go in chunks inside `OfflineFrame`s; the negotiation
//! is a `Frame` of Quick Share's own inside a bytes payload.

use std::collections::HashMap;

use prost::Message;
use rand::Rng;

use super::proto::connections::{
    self as nearby, ConnectionRequestFrame, DisconnectionFrame, KeepAliveFrame, OfflineFrame,
    OsInfo, PayloadTransferFrame, V1Frame,
    connection_request_frame::Medium,
    connection_response_frame::ResponseStatus,
    os_info::OsType,
    payload_transfer_frame::{
        PacketType, PayloadChunk, PayloadHeader, payload_header::PayloadType,
    },
    v1_frame::FrameType,
};
use super::proto::share;

/// How much of a file goes in one chunk.
pub const CHUNK: usize = 512 * 1024;
/// How long a bytes payload may be, as it is kept in memory.
pub const MAX_BYTES: i64 = super::frame::MAX as i64;

const LAST_CHUNK: i32 = 1;

/// A number for a new payload. Android's are positive.
pub fn new_id() -> i64 {
    rand::rng().random_range(1..i64::MAX)
}

fn frame(kind: FrameType, v1: V1Frame) -> OfflineFrame {
    OfflineFrame {
        version: Some(nearby::offline_frame::Version::V1.into()),
        v1: Some(V1Frame {
            r#type: Some(kind.into()),
            ..v1
        }),
    }
}

/// The first thing a connection says, in the open: who is connecting.
pub fn connection_request(id: [u8; 4], info: Vec<u8>, name: &str) -> OfflineFrame {
    frame(
        FrameType::ConnectionRequest,
        V1Frame {
            connection_request: Some(ConnectionRequestFrame {
                endpoint_id: Some(String::from_utf8_lossy(&id).into_owned()),
                endpoint_name: Some(name.as_bytes().to_vec()),
                endpoint_info: Some(info),
                mediums: vec![Medium::WifiLan.into()],
                ..Default::default()
            }),
            ..Default::default()
        },
    )
}

/// The last thing said in the open, by both: the connection is accepted.
pub fn connection_response() -> OfflineFrame {
    frame(
        FrameType::ConnectionResponse,
        V1Frame {
            connection_response: Some(nearby::ConnectionResponseFrame {
                response: Some(ResponseStatus::Accept.into()),
                os_info: Some(OsInfo {
                    r#type: Some(OsType::Linux.into()),
                }),
                ..Default::default()
            }),
            ..Default::default()
        },
    )
}

pub fn keep_alive(ack: bool) -> OfflineFrame {
    frame(
        FrameType::KeepAlive,
        V1Frame {
            keep_alive: Some(KeepAliveFrame {
                ack: Some(ack),
                ..Default::default()
            }),
            ..Default::default()
        },
    )
}

pub fn disconnection() -> OfflineFrame {
    frame(
        FrameType::Disconnection,
        V1Frame {
            disconnection: Some(DisconnectionFrame::default()),
            ..Default::default()
        },
    )
}

/// One chunk of a payload. Those of a file also say its name.
pub fn chunk(
    id: i64,
    kind: PayloadType,
    name: Option<&str>,
    total: i64,
    offset: i64,
    body: Vec<u8>,
    last: bool,
) -> OfflineFrame {
    frame(
        FrameType::PayloadTransfer,
        V1Frame {
            payload_transfer: Some(PayloadTransferFrame {
                packet_type: Some(PacketType::Data.into()),
                payload_header: Some(PayloadHeader {
                    id: Some(id),
                    r#type: Some(kind.into()),
                    total_size: Some(total),
                    is_sensitive: Some(false),
                    file_name: name.map(str::to_owned),
                    ..Default::default()
                }),
                payload_chunk: Some(PayloadChunk {
                    flags: Some(if last { LAST_CHUNK } else { 0 }),
                    offset: Some(offset),
                    body: Some(body),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        },
    )
}

/// A bytes payload, as Android sends one: all of it in a chunk, then an
/// empty chunk to say that was the last.
pub fn bytes(id: i64, data: Vec<u8>) -> [OfflineFrame; 2] {
    let total = data.len() as i64;
    [
        chunk(id, PayloadType::Bytes, None, total, 0, data, false),
        chunk(id, PayloadType::Bytes, None, total, total, Vec::new(), true),
    ]
}

/// A piece of Quick Share's negotiation, as a payload of its own.
pub fn sharing(frame: share::V1Frame) -> [OfflineFrame; 2] {
    let frame = share::Frame {
        version: Some(share::frame::Version::V1.into()),
        v1: Some(frame),
    };
    bytes(new_id(), frame.encode_to_vec())
}

/// What a chunk came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Received {
    /// A bytes payload is complete.
    Bytes(i64, Vec<u8>),
    /// A chunk of a file, to be written where it says.
    File {
        id: i64,
        offset: i64,
        body: Vec<u8>,
        last: bool,
    },
    /// Part of a bytes payload, kept for later, or nothing of interest.
    Nothing,
}

/// Bytes payloads in the making.
#[derive(Default)]
pub struct Assembler {
    partial: HashMap<i64, Vec<u8>>,
}

impl Assembler {
    /// Takes a payload frame. Anything that does not add up is an error
    /// that ends the connection.
    pub fn take(&mut self, frame: PayloadTransferFrame) -> Result<Received, &'static str> {
        if frame.packet_type() != PacketType::Data {
            return Ok(Received::Nothing);
        }
        let header = frame.payload_header.ok_or("a payload without a header")?;
        let chunk = frame.payload_chunk.ok_or("a payload without a chunk")?;
        let last = chunk.flags() & LAST_CHUNK != 0;
        let id = header.id();
        match header.r#type() {
            PayloadType::Bytes => {
                if !(0..=MAX_BYTES).contains(&header.total_size()) {
                    return Err("a bytes payload of an impossible size");
                }
                if !self.partial.contains_key(&id) && self.partial.len() >= 8 {
                    return Err("too many payloads at once");
                }
                let buffer = self.partial.entry(id).or_default();
                let body = chunk.body.unwrap_or_default();
                if chunk.offset.unwrap_or(0) != buffer.len() as i64 {
                    return Err("a chunk out of place");
                }
                if (buffer.len() + body.len()) as i64 > header.total_size() {
                    return Err("more bytes than the payload said");
                }
                buffer.extend(body);
                if !last {
                    return Ok(Received::Nothing);
                }
                let data = self.partial.remove(&id).unwrap_or_default();
                Ok(Received::Bytes(id, data))
            }
            PayloadType::File => Ok(Received::File {
                id,
                offset: chunk.offset.unwrap_or(0),
                body: chunk.body.unwrap_or_default(),
                last,
            }),
            _ => Err("a payload of a kind we do not take"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transfer(frame: OfflineFrame) -> PayloadTransferFrame {
        frame.v1.unwrap().payload_transfer.unwrap()
    }

    #[test]
    fn a_bytes_payload_comes_back_whole() {
        let mut assembler = Assembler::default();
        let [first, last] = bytes(7, vec![1, 2, 3]);
        assert_eq!(assembler.take(transfer(first)), Ok(Received::Nothing));
        assert_eq!(
            assembler.take(transfer(last)),
            Ok(Received::Bytes(7, vec![1, 2, 3]))
        );
    }

    #[test]
    fn chunks_in_the_wrong_place_are_refused() {
        let mut assembler = Assembler::default();
        let frame = chunk(1, PayloadType::Bytes, None, 10, 4, vec![0; 4], false);
        assert_eq!(assembler.take(transfer(frame)), Err("a chunk out of place"));
    }

    #[test]
    fn more_than_was_promised_is_refused() {
        let mut assembler = Assembler::default();
        let frame = chunk(1, PayloadType::Bytes, None, 2, 0, vec![0; 4], true);
        assert_eq!(
            assembler.take(transfer(frame)),
            Err("more bytes than the payload said")
        );
    }

    #[test]
    fn an_impossible_size_is_refused() {
        let mut assembler = Assembler::default();
        let frame = chunk(1, PayloadType::Bytes, None, MAX_BYTES + 1, 0, vec![], false);
        assert!(assembler.take(transfer(frame)).is_err());
        let frame = chunk(1, PayloadType::Bytes, None, -1, 0, vec![], false);
        assert!(assembler.take(transfer(frame)).is_err());
    }

    #[test]
    fn no_more_than_a_few_payloads_are_kept_at_once() {
        let mut assembler = Assembler::default();
        for id in 0..8 {
            let frame = chunk(id, PayloadType::Bytes, None, 9, 0, vec![0], false);
            assert_eq!(assembler.take(transfer(frame)), Ok(Received::Nothing));
        }
        let frame = chunk(9, PayloadType::Bytes, None, 9, 0, vec![0], false);
        assert_eq!(
            assembler.take(transfer(frame)),
            Err("too many payloads at once")
        );
    }

    #[test]
    fn file_chunks_are_handed_on() {
        let mut assembler = Assembler::default();
        let frame = chunk(5, PayloadType::File, Some("a"), 8, 4, vec![1; 4], true);
        assert_eq!(
            assembler.take(transfer(frame)),
            Ok(Received::File {
                id: 5,
                offset: 4,
                body: vec![1; 4],
                last: true
            })
        );
    }
}
