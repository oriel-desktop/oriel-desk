//! UKEY2, the key exchange: three messages over P-256, at the end of
//! which both sides have the same keys and the same four digits to show
//! people. It only turns messages into messages; what carries them is
//! someone else's business.
//!
//! What goes on the wire is the serialized `Ukey2Message`, and the
//! derivation is over exactly those bytes as they were sent, so they are
//! kept as they are rather than serialized again.

use std::fmt;

use hkdf::Hkdf;
use p256::ecdh::diffie_hellman;
use p256::elliptic_curve::rand_core::OsRng;
use p256::elliptic_curve::sec1::{FromEncodedPoint, ToEncodedPoint};
use p256::{EncodedPoint, FieldBytes, PublicKey, SecretKey};
use prost::Message;
use rand::RngCore;
use sha2::{Digest, Sha256, Sha512};

use super::endpoint;
use super::proto::securegcm::{
    Ukey2Alert, Ukey2ClientFinished, Ukey2ClientInit, Ukey2HandshakeCipher, Ukey2Message,
    Ukey2ServerInit, ukey2_alert::AlertType, ukey2_client_init::CipherCommitment,
    ukey2_message::Type,
};
use super::proto::securemessage::{EcP256PublicKey, GenericPublicKey, PublicKeyType};

/// What is to be encrypted with afterwards, the only thing there is.
const NEXT_PROTOCOL: &str = "AES_256_CBC-HMAC_SHA256";
/// SHA256("D2D"), the salt of the keys for each direction.
const D2D_SALT: [u8; 32] = [
    0x82, 0xAA, 0x55, 0xA0, 0xD3, 0x97, 0xF8, 0x83, 0x46, 0xCA, 0x1C, 0xEE, 0x8D, 0x39, 0x09, 0xB9,
    0x5F, 0x13, 0xFA, 0x7D, 0xEB, 0x1D, 0x4A, 0xB3, 0x83, 0x76, 0xB8, 0x25, 0x6D, 0xA8, 0x55, 0x10,
];
/// SHA256("SecureMessage"), the salt of the keys made from those.
const MESSAGE_SALT: [u8; 32] = [
    0xBF, 0x9D, 0x2A, 0x53, 0xC6, 0x36, 0x16, 0xD7, 0x5D, 0xB0, 0xA7, 0x16, 0x5B, 0x91, 0xC1, 0xEF,
    0x73, 0xE5, 0x37, 0xF2, 0x42, 0x74, 0x05, 0xFA, 0x23, 0x61, 0x0A, 0x4B, 0xE6, 0x57, 0x64, 0x2E,
];

/// The exchange failed. `alert`, if there is one, is what the other side
/// is to be told: it should be sent before hanging up.
#[derive(Debug)]
pub struct Error {
    pub reason: &'static str,
    pub alert: Option<Vec<u8>>,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        write!(formatter, "key exchange: {}", self.reason)
    }
}

impl std::error::Error for Error {}

fn fail(kind: AlertType, reason: &'static str) -> Error {
    let alert = Ukey2Alert {
        r#type: Some(kind.into()),
        error_message: Some(reason.to_owned()),
    };
    Error {
        reason,
        alert: Some(wrap(Type::Alert, alert.encode_to_vec())),
    }
}

/// A failure of the other side's that it need not be told about.
fn silent(reason: &'static str) -> Error {
    Error {
        reason,
        alert: None,
    }
}

fn wrap(kind: Type, data: Vec<u8>) -> Vec<u8> {
    Ukey2Message {
        message_type: Some(kind.into()),
        message_data: Some(data),
    }
    .encode_to_vec()
}

fn unwrap(message: &[u8], kind: Type) -> Result<Vec<u8>, Error> {
    let message = Ukey2Message::decode(message)
        .map_err(|_| fail(AlertType::BadMessage, "cannot read the message"))?;
    if message.message_type() != kind {
        return Err(fail(AlertType::BadMessageType, "the wrong message"));
    }
    Ok(message.message_data.unwrap_or_default())
}

/// A coordinate as the protocol has it: a signed big number, so with a
/// zero in front if the top bit is set.
fn encode_coordinate(coordinate: &[u8]) -> Vec<u8> {
    let start = coordinate
        .iter()
        .position(|&byte| byte != 0)
        .unwrap_or(coordinate.len() - 1);
    let coordinate = &coordinate[start..];
    let mut encoded = Vec::with_capacity(33);
    if coordinate[0] & 0x80 != 0 {
        encoded.push(0);
    }
    encoded.extend_from_slice(coordinate);
    encoded
}

/// A coordinate back into 32 bytes. It may have come with a zero too many
/// or, being a number, with fewer bytes than that.
fn decode_coordinate(coordinate: &[u8]) -> Option<FieldBytes> {
    let start = coordinate
        .iter()
        .position(|&byte| byte != 0)
        .unwrap_or(coordinate.len());
    let significant = &coordinate[start..];
    if significant.len() > 32 {
        return None;
    }
    let mut bytes = FieldBytes::default();
    bytes[32 - significant.len()..].copy_from_slice(significant);
    Some(bytes)
}

fn encode_key(key: &PublicKey) -> Vec<u8> {
    let point = key.to_encoded_point(false);
    GenericPublicKey {
        r#type: PublicKeyType::EcP256.into(),
        ec_p256_public_key: Some(EcP256PublicKey {
            x: encode_coordinate(point.x().expect("an uncompressed point has an x")),
            y: encode_coordinate(point.y().expect("an uncompressed point has a y")),
        }),
        ..Default::default()
    }
    .encode_to_vec()
}

fn decode_key(bytes: &[u8]) -> Result<PublicKey, Error> {
    let bad = || fail(AlertType::BadPublicKey, "the public key is not one");
    let key = GenericPublicKey::decode(bytes).map_err(|_| bad())?;
    let key = key.ec_p256_public_key.ok_or_else(bad)?;
    let x = decode_coordinate(&key.x).ok_or_else(bad)?;
    let y = decode_coordinate(&key.y).ok_or_else(bad)?;
    let point = EncodedPoint::from_affine_coordinates(&x, &y, false);
    // This is what refuses a point that is not on the curve.
    Option::from(PublicKey::from_encoded_point(&point)).ok_or_else(bad)
}

/// The keys of one connection, from the point of view of whoever holds
/// them, and the digits to show.
pub struct Keys {
    pub encrypt: [u8; 32],
    pub decrypt: [u8; 32],
    pub send_hmac: [u8; 32],
    pub receive_hmac: [u8; 32],
    pub pin: String,
}

fn hkdf(salt: &[u8], secret: &[u8], info: &[u8]) -> [u8; 32] {
    let mut key = [0; 32];
    Hkdf::<Sha256>::new(Some(salt), secret)
        .expand(info, &mut key)
        .expect("32 bytes is not too much to ask of HKDF");
    key
}

/// The end of the exchange, the same on both sides but for who gets
/// which keys.
fn derive(
    secret: &SecretKey,
    theirs: &PublicKey,
    client_init: &[u8],
    server_init: &[u8],
    is_client: bool,
) -> Keys {
    let shared = diffie_hellman(secret.to_nonzero_scalar(), theirs.as_affine());
    let shared = Sha256::digest(shared.raw_secret_bytes());
    let transcript = [client_init, server_init].concat();
    let auth = hkdf(b"UKEY2 v1 auth", &shared, &transcript);
    let next = hkdf(b"UKEY2 v1 next", &shared, &transcript);

    let client = hkdf(&D2D_SALT, &next, b"client");
    let server = hkdf(&D2D_SALT, &next, b"server");
    let (ours, peers) = if is_client {
        (client, server)
    } else {
        (server, client)
    };
    Keys {
        encrypt: hkdf(&MESSAGE_SALT, &ours, b"ENC:2"),
        decrypt: hkdf(&MESSAGE_SALT, &peers, b"ENC:2"),
        send_hmac: hkdf(&MESSAGE_SALT, &ours, b"SIG:1"),
        receive_hmac: hkdf(&MESSAGE_SALT, &peers, b"SIG:1"),
        pin: endpoint::pin(&auth),
    }
}

fn random() -> Vec<u8> {
    let mut bytes = vec![0; 32];
    rand::rng().fill_bytes(&mut bytes);
    bytes
}

/// The side that connected, which is the one sending.
pub struct Client {
    secret: SecretKey,
    init: Vec<u8>,
    finish: Vec<u8>,
}

impl Client {
    /// Starts an exchange; the bytes are the `ClientInit` to send.
    pub fn start() -> (Self, Vec<u8>) {
        let secret = SecretKey::random(&mut OsRng);
        // The last message is decided already: the first commits to it.
        let finished = Ukey2ClientFinished {
            public_key: Some(encode_key(&secret.public_key())),
        };
        let finish = wrap(Type::ClientFinish, finished.encode_to_vec());
        let init = Ukey2ClientInit {
            version: Some(1),
            random: Some(random()),
            cipher_commitments: vec![CipherCommitment {
                handshake_cipher: Some(Ukey2HandshakeCipher::P256Sha512.into()),
                commitment: Some(Sha512::digest(&finish).to_vec()),
            }],
            next_protocol: Some(NEXT_PROTOCOL.to_owned()),
        };
        let init = wrap(Type::ClientInit, init.encode_to_vec());
        (
            Self {
                secret,
                init: init.clone(),
                finish,
            },
            init,
        )
    }

    /// Takes the `ServerInit` as it was received, and gives the
    /// `ClientFinish` to send and the keys.
    pub fn finish(self, server_init: &[u8]) -> Result<(Vec<u8>, Keys), Error> {
        let answer = Ukey2ServerInit::decode(&*unwrap(server_init, Type::ServerInit)?)
            .map_err(|_| fail(AlertType::BadMessageData, "cannot read the server's init"))?;
        if answer.version() != 1 {
            return Err(fail(AlertType::BadVersion, "not version 1"));
        }
        if answer.random().len() != 32 {
            return Err(fail(AlertType::BadRandom, "random of the wrong length"));
        }
        if answer.handshake_cipher() != Ukey2HandshakeCipher::P256Sha512 {
            return Err(fail(AlertType::BadHandshakeCipher, "not P-256"));
        }
        let theirs = decode_key(answer.public_key())?;
        let keys = derive(&self.secret, &theirs, &self.init, server_init, true);
        Ok((self.finish, keys))
    }
}

/// The side that was connected to, which is the one receiving.
pub struct Server {
    secret: SecretKey,
    commitment: Vec<u8>,
    init: Vec<u8>,
    client_init: Vec<u8>,
}

impl Server {
    /// Takes the `ClientInit` as it was received, and gives the
    /// `ServerInit` to send.
    pub fn answer(client_init: &[u8]) -> Result<(Self, Vec<u8>), Error> {
        let asked = Ukey2ClientInit::decode(&*unwrap(client_init, Type::ClientInit)?)
            .map_err(|_| fail(AlertType::BadMessageData, "cannot read the client's init"))?;
        if asked.version() != 1 {
            return Err(fail(AlertType::BadVersion, "not version 1"));
        }
        if asked.random().len() != 32 {
            return Err(fail(AlertType::BadRandom, "random of the wrong length"));
        }
        if asked.next_protocol() != NEXT_PROTOCOL {
            return Err(fail(AlertType::BadNextProtocol, "an unknown next protocol"));
        }
        let commitment = asked
            .cipher_commitments
            .iter()
            .find(|each| each.handshake_cipher() == Ukey2HandshakeCipher::P256Sha512)
            .map(|each| each.commitment().to_vec())
            .ok_or_else(|| fail(AlertType::BadHandshakeCipher, "no P-256 on offer"))?;

        let secret = SecretKey::random(&mut OsRng);
        let answer = Ukey2ServerInit {
            version: Some(1),
            random: Some(random()),
            handshake_cipher: Some(Ukey2HandshakeCipher::P256Sha512.into()),
            public_key: Some(encode_key(&secret.public_key())),
        };
        let init = wrap(Type::ServerInit, answer.encode_to_vec());
        let server = Self {
            secret,
            commitment,
            init: init.clone(),
            client_init: client_init.to_vec(),
        };
        Ok((server, init))
    }

    /// Takes the `ClientFinish` as it was received, and gives the keys.
    pub fn finish(self, client_finish: &[u8]) -> Result<Keys, Error> {
        // This is the point of the commitment: the client chose its key
        // before it could see ours.
        if Sha512::digest(client_finish).as_slice() != self.commitment {
            return Err(silent("the client's last message is not what it promised"));
        }
        let finished = Ukey2ClientFinished::decode(&*unwrap(client_finish, Type::ClientFinish)?)
            .map_err(|_| fail(AlertType::BadMessageData, "cannot read the client's finish"))?;
        let theirs = decode_key(finished.public_key())?;
        Ok(derive(
            &self.secret,
            &theirs,
            &self.client_init,
            &self.init,
            false,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exchange() -> (Keys, Keys) {
        let (client, client_init) = Client::start();
        let (server, server_init) = Server::answer(&client_init).unwrap();
        let (finish, client_keys) = client.finish(&server_init).unwrap();
        (client_keys, server.finish(&finish).unwrap())
    }

    #[test]
    fn both_sides_end_up_with_the_same_keys() {
        let (client, server) = exchange();
        assert_eq!(client.pin, server.pin);
        assert_eq!(client.encrypt, server.decrypt);
        assert_eq!(client.decrypt, server.encrypt);
        assert_eq!(client.send_hmac, server.receive_hmac);
        assert_eq!(client.receive_hmac, server.send_hmac);
        assert_ne!(client.encrypt, client.decrypt);
    }

    #[test]
    fn the_salts_are_the_hashes_they_are_said_to_be() {
        assert_eq!(Sha256::digest(b"D2D").as_slice(), D2D_SALT);
        assert_eq!(Sha256::digest(b"SecureMessage").as_slice(), MESSAGE_SALT);
    }

    #[test]
    fn coordinates_take_a_zero_when_the_top_bit_is_set() {
        assert_eq!(encode_coordinate(&[0x80, 1]), [0, 0x80, 1]);
        assert_eq!(encode_coordinate(&[0x7F, 1]), [0x7F, 1]);
        assert_eq!(encode_coordinate(&[0, 0, 5]), [5]);
        assert_eq!(encode_coordinate(&[0, 0]), [0]);
    }

    #[test]
    fn coordinates_of_any_honest_length_come_back_as_32_bytes() {
        let mut expected = [0; 32];
        expected[31] = 7;
        assert_eq!(decode_coordinate(&[7]).unwrap().as_slice(), expected);
        assert_eq!(decode_coordinate(&[0, 0, 7]).unwrap().as_slice(), expected);
        assert_eq!(decode_coordinate(&[0; 40]).unwrap().as_slice(), [0; 32]);
        assert_eq!(decode_coordinate(&[1; 33]), None);
    }

    /// A public key with these coordinates, as a `ClientFinish`.
    fn finish_with(x: Vec<u8>, y: Vec<u8>) -> Vec<u8> {
        let key = GenericPublicKey {
            r#type: PublicKeyType::EcP256.into(),
            ec_p256_public_key: Some(EcP256PublicKey { x, y }),
            ..Default::default()
        };
        let finished = Ukey2ClientFinished {
            public_key: Some(key.encode_to_vec()),
        };
        wrap(Type::ClientFinish, finished.encode_to_vec())
    }

    #[test]
    fn a_point_off_the_curve_is_refused_not_a_panic() {
        let finish = finish_with(vec![1; 32], vec![2; 32]);
        let init = Ukey2ClientInit {
            version: Some(1),
            random: Some(random()),
            cipher_commitments: vec![CipherCommitment {
                handshake_cipher: Some(Ukey2HandshakeCipher::P256Sha512.into()),
                commitment: Some(Sha512::digest(&finish).to_vec()),
            }],
            next_protocol: Some(NEXT_PROTOCOL.to_owned()),
        };
        let init = wrap(Type::ClientInit, init.encode_to_vec());
        let (server, _) = Server::answer(&init).unwrap();
        let error = server.finish(&finish).err().unwrap();
        assert!(error.alert.is_some());
    }

    #[test]
    fn a_last_message_that_was_not_promised_is_refused() {
        let (_, init) = Client::start();
        let (server, _) = Server::answer(&init).unwrap();
        let (other, _) = Client::start();
        assert!(server.finish(&other.finish).is_err());
    }

    #[test]
    fn nonsense_is_refused_at_every_step() {
        assert!(Server::answer(&[]).is_err());
        assert!(Server::answer(b"\xff\xff\xff").is_err());
        let (client, init) = Client::start();
        assert!(Client::start().0.finish(&init).is_err());
        assert!(client.finish(&[0xFF; 9]).is_err());
    }

    #[test]
    fn another_protocol_is_refused() {
        let init = Ukey2ClientInit {
            version: Some(1),
            random: Some(random()),
            cipher_commitments: vec![],
            next_protocol: Some("something else".to_owned()),
        };
        let init = wrap(Type::ClientInit, init.encode_to_vec());
        let error = Server::answer(&init).err().unwrap();
        assert_eq!(error.reason, "an unknown next protocol");
    }
}
