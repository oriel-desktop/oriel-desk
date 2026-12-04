//! How a device names itself to others: the name of its mDNS service, the
//! `n` record that goes with it (which is also what a connection opens
//! with), and what is sent over Bluetooth to wake devices near by.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng;
use rand::distr::{Alphanumeric, SampleString};

/// The type of service every device advertises, the start of
/// SHA256("NearbySharing"), as mDNS spells it.
pub const SERVICE_TYPE: &str = "_FC9F5ED42C8A._tcp.local.";
/// The Bluetooth service that is listened on and sent to.
pub const BLE_SERVICE: &str = "0000fe2c-0000-1000-8000-00805f9b34fb";

/// How long a name may be here. The protocol would take 255 bytes, but
/// the name also has to fit in a TXT record, encoded.
const MAX_NAME: usize = 100;

/// What sort of device it is; other devices pick an icon by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Unknown,
    Phone,
    Tablet,
    Laptop,
    Car,
    Foldable,
    Headset,
}

impl Kind {
    fn from_bits(bits: u8) -> Self {
        match bits {
            1 => Self::Phone,
            2 => Self::Tablet,
            3 => Self::Laptop,
            4 => Self::Car,
            5 => Self::Foldable,
            6 => Self::Headset,
            _ => Self::Unknown,
        }
    }
}

/// Four random letters and digits, which is what a device goes by for as
/// long as it runs.
pub fn new_id() -> [u8; 4] {
    let id = Alphanumeric.sample_string(&mut rand::rng(), 4);
    id.as_bytes()
        .try_into()
        .expect("four letters are four bytes")
}

/// The name of the mDNS service of the device with this id.
pub fn service_name(id: [u8; 4]) -> String {
    let mut name = vec![0x23];
    name.extend(id);
    name.extend([0xFC, 0x9F, 0x5E, 0, 0]);
    URL_SAFE_NO_PAD.encode(name)
}

/// The id in the name of an mDNS service, if it is one of ours. The name
/// is what comes before the service type.
pub fn id_of_service(name: &str) -> Option<String> {
    let bytes = URL_SAFE_NO_PAD.decode(name).ok()?;
    if bytes.len() != 10 || bytes[0] != 0x23 || bytes[5..8] != [0xFC, 0x9F, 0x5E] {
        return None;
    }
    String::from_utf8(bytes[1..5].to_vec()).ok()
}

/// Who a device says it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub kind: Kind,
    /// Nothing if it is hiding its name.
    pub name: Option<String>,
}

impl Info {
    /// This device as others should see it: a laptop, by the given name.
    pub fn encode(name: &str) -> Vec<u8> {
        let mut end = name.len().min(MAX_NAME);
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        let name = &name.as_bytes()[..end];
        // A version of 0, visible, of the kind Laptop.
        let mut info = vec![3 << 1];
        // Ties the device to a Google account for those who can read it;
        // to anyone else it is noise.
        info.extend(rand::rng().random::<[u8; 16]>());
        info.push(name.len() as u8);
        info.extend(name);
        info
    }

    /// Reads what another device says. It may come from anyone, so
    /// nothing in it is trusted to add up.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let first = *bytes.first()?;
        let kind = Kind::from_bits((first >> 1) & 0b111);
        if (first >> 4) & 1 == 1 {
            return (bytes.len() >= 17).then_some(Self { kind, name: None });
        }
        let length = *bytes.get(17)? as usize;
        let name = bytes.get(18..18 + length)?;
        Some(Self {
            kind,
            name: Some(String::from_utf8_lossy(name).into_owned()),
        })
    }

    /// The `n` record of the mDNS service.
    pub fn encode_record(name: &str) -> String {
        URL_SAFE_NO_PAD.encode(Self::encode(name))
    }

    pub fn decode_record(record: &str) -> Option<Self> {
        Self::decode(&URL_SAFE_NO_PAD.decode(record).ok()?)
    }
}

/// What is advertised over Bluetooth while looking for devices: a fixed
/// start, which Android looks for, and ten random bytes.
pub fn ble_service_data() -> Vec<u8> {
    let mut data = vec![0xFC, 0x12, 0x8E, 0x01, 0x42, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    data.extend(rand::rng().random::<[u8; 10]>());
    data
}

/// The four digits both people are shown, to compare, made from the
/// authentication string of the key exchange. The bytes count as signed.
pub fn pin(auth: &[u8]) -> String {
    const MODULUS: i32 = 9973;
    const BASE: i32 = 31;
    let (mut hash, mut multiplier) = (0, 1);
    for &byte in auth {
        hash = (hash + i32::from(byte as i8) * multiplier) % MODULUS;
        multiplier = (multiplier * BASE) % MODULUS;
    }
    format!("{:04}", hash.abs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_service_name_gives_back_its_id() {
        let name = service_name(*b"ab1Z");
        assert_eq!(id_of_service(&name).as_deref(), Some("ab1Z"));
        assert_eq!(URL_SAFE_NO_PAD.decode(&name).unwrap().len(), 10);
    }

    #[test]
    fn other_services_have_no_id() {
        assert_eq!(id_of_service("not base64!"), None);
        assert_eq!(id_of_service("aGVsbG8"), None);
    }

    #[test]
    fn info_goes_there_and_back() {
        let info = Info::decode_record(&Info::encode_record("my laptop")).unwrap();
        assert_eq!(info.kind, Kind::Laptop);
        assert_eq!(info.name.as_deref(), Some("my laptop"));
    }

    #[test]
    fn device_kinds_are_read_from_the_middle_of_the_byte() {
        // A version in the top bits, which must not leak into the kind.
        let mut bytes = vec![0b0010_0010];
        bytes.extend([0; 16]);
        bytes.push(0);
        assert_eq!(Info::decode(&bytes).unwrap().kind, Kind::Phone);
    }

    #[test]
    fn a_hidden_device_has_no_name() {
        let mut bytes = vec![0b0001_0100];
        bytes.extend([0; 16]);
        let info = Info::decode(&bytes).unwrap();
        assert_eq!((info.kind, info.name), (Kind::Tablet, None));
    }

    #[test]
    fn a_long_name_is_cut_between_characters() {
        let long = "你".repeat(100);
        let bytes = Info::encode(&long);
        let name = Info::decode(&bytes).unwrap().name.unwrap();
        assert!(name.len() <= MAX_NAME && name.chars().all(|c| c == '你'));
    }

    #[test]
    fn info_that_does_not_add_up_is_refused() {
        assert_eq!(Info::decode(&[]), None);
        assert_eq!(Info::decode(&[0; 17]), None);
        let mut bytes = vec![0; 18];
        bytes[17] = 200;
        assert_eq!(Info::decode(&bytes), None);
    }

    #[test]
    fn the_bluetooth_data_starts_as_android_expects() {
        let data = ble_service_data();
        assert_eq!(data.len(), 24);
        assert_eq!(data[..5], [0xFC, 0x12, 0x8E, 0x01, 0x42]);
    }

    #[test]
    fn pins_count_bytes_as_signed() {
        assert_eq!(pin(&[]), "0000");
        assert_eq!(pin(&[1]), "0001");
        // 0xFF is -1, and the sign goes.
        assert_eq!(pin(&[0xFF]), "0001");
        assert_eq!(pin(&[1, 1]), "0032");
    }
}
