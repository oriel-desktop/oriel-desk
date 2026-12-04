//! What goes over a connection once the keys are there: each message is
//! numbered, encrypted with AES-256-CBC, signed with HMAC-SHA256, and
//! wrapped, as a `SecureMessage`.

use aes::Aes256;
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use hmac::{Hmac, Mac};
use prost::Message;
use rand::RngCore;
use sha2::Sha256;

use super::proto::securegcm::{DeviceToDeviceMessage, GcmMetadata, Type};
use super::proto::securemessage::{EncScheme, Header, HeaderAndBody, SecureMessage, SigScheme};
use super::ukey2::Keys;

/// A message that could not be taken as coming from the other side, on
/// which the connection is done for.
#[derive(Debug, PartialEq, Eq)]
pub struct Forged(pub &'static str);

impl std::fmt::Display for Forged {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(formatter, "a bad message: {}", self.0)
    }
}

impl std::error::Error for Forged {}

/// One connection's keys and how far it has got.
pub struct Channel {
    keys: Keys,
    sent: i32,
    received: i32,
}

impl Channel {
    pub fn new(keys: Keys) -> Self {
        Self {
            keys,
            sent: 0,
            received: 0,
        }
    }

    /// Makes a message into what is put on the wire.
    pub fn seal(&mut self, message: Vec<u8>) -> Vec<u8> {
        self.sent += 1;
        let plain = DeviceToDeviceMessage {
            message: Some(message),
            sequence_number: Some(self.sent),
        }
        .encode_to_vec();

        let mut iv = [0; 16];
        rand::rng().fill_bytes(&mut iv);
        let body = cbc::Encryptor::<Aes256>::new(&self.keys.encrypt.into(), &iv.into())
            .encrypt_padded_vec_mut::<Pkcs7>(&plain);
        let metadata = GcmMetadata {
            r#type: Type::DeviceToDeviceMessage.into(),
            version: Some(1),
        };
        let header_and_body = HeaderAndBody {
            header: Header {
                signature_scheme: SigScheme::HmacSha256.into(),
                encryption_scheme: EncScheme::Aes256Cbc.into(),
                iv: Some(iv.to_vec()),
                public_metadata: Some(metadata.encode_to_vec()),
                ..Default::default()
            },
            body,
        }
        .encode_to_vec();

        let mut mac = Hmac::<Sha256>::new_from_slice(&self.keys.send_hmac)
            .expect("HMAC takes a key of any length");
        mac.update(&header_and_body);
        SecureMessage {
            header_and_body,
            signature: mac.finalize().into_bytes().to_vec(),
        }
        .encode_to_vec()
    }

    /// Gets a message back from what came off the wire.
    pub fn open(&mut self, sealed: &[u8]) -> Result<Vec<u8>, Forged> {
        let sealed = SecureMessage::decode(sealed).map_err(|_| Forged("cannot be read"))?;
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.keys.receive_hmac)
            .expect("HMAC takes a key of any length");
        mac.update(&sealed.header_and_body);
        // Nothing of the message is looked at before this, and this
        // compares in constant time.
        mac.verify_slice(&sealed.signature)
            .map_err(|_| Forged("the signature does not match"))?;

        let inner = HeaderAndBody::decode(&*sealed.header_and_body)
            .map_err(|_| Forged("the inside cannot be read"))?;
        let iv: [u8; 16] = inner
            .header
            .iv()
            .try_into()
            .map_err(|_| Forged("an IV of the wrong length"))?;
        let plain = cbc::Decryptor::<Aes256>::new(&self.keys.decrypt.into(), &iv.into())
            .decrypt_padded_vec_mut::<Pkcs7>(&inner.body)
            .map_err(|_| Forged("the padding is wrong"))?;
        let message = DeviceToDeviceMessage::decode(&*plain)
            .map_err(|_| Forged("the message cannot be read"))?;

        self.received += 1;
        if message.sequence_number() != self.received {
            return Err(Forged("out of sequence"));
        }
        Ok(message.message.unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ukey2::{Client, Server};

    fn pair() -> (Channel, Channel) {
        let (client, init) = Client::start();
        let (server, answer) = Server::answer(&init).unwrap();
        let (finish, client_keys) = client.finish(&answer).unwrap();
        let server_keys = server.finish(&finish).unwrap();
        (Channel::new(client_keys), Channel::new(server_keys))
    }

    #[test]
    fn messages_get_through_both_ways() {
        let (mut client, mut server) = pair();
        for i in 0..3 {
            let there = client.seal(vec![i; 100]);
            assert_eq!(server.open(&there).unwrap(), vec![i; 100]);
            let back = server.seal(vec![i + 1; 15]);
            assert_eq!(client.open(&back).unwrap(), vec![i + 1; 15]);
        }
    }

    #[test]
    fn a_changed_message_is_refused() {
        let (mut client, mut server) = pair();
        let mut sealed = client.seal(vec![1; 40]);
        let middle = sealed.len() / 2;
        sealed[middle] ^= 1;
        assert!(server.open(&sealed).is_err());
    }

    #[test]
    fn a_message_for_the_other_direction_is_refused() {
        let (mut client, _) = pair();
        let sealed = client.seal(vec![1]);
        assert_eq!(
            client.open(&sealed),
            Err(Forged("the signature does not match"))
        );
    }

    #[test]
    fn a_message_seen_again_is_refused() {
        let (mut client, mut server) = pair();
        let sealed = client.seal(vec![1]);
        server.open(&sealed).unwrap();
        assert_eq!(server.open(&sealed), Err(Forged("out of sequence")));
    }

    #[test]
    fn a_skipped_message_is_refused() {
        let (mut client, mut server) = pair();
        client.seal(vec![1]);
        let second = client.seal(vec![2]);
        assert_eq!(server.open(&second), Err(Forged("out of sequence")));
    }

    #[test]
    fn nonsense_is_refused() {
        let (_, mut server) = pair();
        assert!(server.open(&[]).is_err());
        assert!(server.open(&[0xFF; 32]).is_err());
    }
}
