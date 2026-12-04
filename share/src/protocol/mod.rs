//! The Quick Share protocol itself, none of which touches a socket: what
//! the messages are ([`proto`]), how they are framed ([`frame`]), the key
//! exchange ([`ukey2`]), what is encrypted after it ([`secure`]), how
//! payloads are cut up and put together again ([`payload`]), and how a
//! device names itself to others ([`endpoint`]).

pub mod endpoint;
pub mod frame;
pub mod payload;
pub mod secure;
pub mod ukey2;

/// The messages, generated from `proto/` by `build.rs`. The modules are
/// nested as the packages are, because that is how the generated code
/// refers from one to another.
#[allow(clippy::all, clippy::pedantic)]
pub mod proto {
    pub mod location {
        pub mod nearby {
            pub mod connections {
                include!(concat!(env!("OUT_DIR"), "/location.nearby.connections.rs"));
            }
            pub mod proto {
                pub mod sharing {
                    include!(concat!(
                        env!("OUT_DIR"),
                        "/location.nearby.proto.sharing.rs"
                    ));
                }
            }
        }
    }
    pub mod securegcm {
        include!(concat!(env!("OUT_DIR"), "/securegcm.rs"));
    }
    pub mod securemessage {
        include!(concat!(env!("OUT_DIR"), "/securemessage.rs"));
    }
    pub mod sharing {
        pub mod nearby {
            include!(concat!(env!("OUT_DIR"), "/sharing.nearby.rs"));
        }
    }

    pub use location::nearby::connections;
    pub use sharing::nearby as share;
}

/// Whatever comes off the network may be anything. None of this is about
/// the answers, only that each reader says no rather than panics.
#[cfg(test)]
mod noise {
    use prost::Message;
    use rand::{Rng, RngCore, SeedableRng, rngs::StdRng};

    use super::endpoint::Info;
    use super::payload::Assembler;
    use super::proto::connections::OfflineFrame;
    use super::proto::share;
    use super::secure::Channel;
    use super::ukey2::{Client, Server};

    /// Noise, sometimes a real message with bits changed, which gets past
    /// the first checks.
    fn noise(rng: &mut StdRng, real: &[u8]) -> Vec<u8> {
        if rng.random_bool(0.5) {
            let mut bytes = vec![0; rng.random_range(0..200)];
            rng.fill_bytes(&mut bytes);
            return bytes;
        }
        let mut bytes = real.to_vec();
        for _ in 0..rng.random_range(1..8) {
            let at = rng.random_range(0..bytes.len());
            bytes[at] ^= 1 << rng.random_range(0..8);
        }
        bytes.truncate(rng.random_range(1..=bytes.len()));
        bytes
    }

    #[test]
    fn nothing_that_arrives_can_cause_a_panic() {
        let mut rng = StdRng::seed_from_u64(1);
        let (client, init) = Client::start();
        let (server, answer) = Server::answer(&init).unwrap();
        let (finish, keys) = client.finish(&answer).unwrap();
        let mut sealing = Channel::new(keys);
        let mut opening = Channel::new(server.finish(&finish).unwrap());
        let sealed = sealing.seal(vec![1; 40]);

        let frame = super::payload::bytes(1, vec![1; 40])[0].encode_to_vec();
        let (name, request) = (
            Info::encode("a"),
            super::payload::keep_alive(true).encode_to_vec(),
        );
        for _ in 0..20_000 {
            let _ = Server::answer(&noise(&mut rng, &init));
            let _ = Client::start().0.finish(&noise(&mut rng, &answer));
            if let Ok((server, _)) = Server::answer(&init) {
                let _ = server.finish(&noise(&mut rng, &finish));
            }
            let _ = opening.open(&noise(&mut rng, &sealed));
            let _ = Info::decode(&noise(&mut rng, &name));
            let _ = share::Frame::decode(&*noise(&mut rng, &request));
            if let Ok(decoded) = OfflineFrame::decode(&*noise(&mut rng, &frame))
                && let Some(transfer) = decoded.v1.and_then(|v1| v1.payload_transfer)
            {
                let _ = Assembler::default().take(transfer);
            }
        }
    }
}
