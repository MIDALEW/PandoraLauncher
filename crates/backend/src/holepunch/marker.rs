//! The marker UUID a holepunch login hides in its profile id.
//!
//! Only the encoding side is needed by the launcher: it seals a random nonce under the server's
//! marker, and the server recognizes the login by decoding it again.

use rand::Rng;
use sha2::{Digest, Sha256};
use uuid::Uuid;

const MASK_DOMAIN: &[u8] = b"mcholepunch:uuid-mask";
const PROTOCOL_VERSION: u32 = 1;

pub type Marker = [u8; 10];

pub fn derive_marker(label: &str) -> Marker {
    let hash = Sha256::digest(label.as_bytes());
    let mut marker = [0u8; 10];
    marker.copy_from_slice(&hash[..10]);
    marker
}

pub fn random_marker_uuid(marker: &Marker) -> Uuid {
    let nonce = rand::thread_rng().gen_range(0..(1 << 26));
    create_marker_uuid(marker, nonce)
}

fn create_marker_uuid(marker: &Marker, nonce: u32) -> Uuid {
    let mask = nonce_mask(nonce);
    let positions = payload_bit_positions();

    let mut most = 0u64;
    let mut least = 0u64;
    for (index, bit) in positions.iter().copied().enumerate() {
        if !payload_bit(marker, nonce, &mask, index) {
            continue;
        }
        if bit >= 64 {
            most |= 1u64 << (bit - 64);
        } else {
            least |= 1u64 << bit;
        }
    }

    most = (most & !(0xfu64 << 12)) | (4u64 << 12);
    least = (least & !(0x3u64 << 62)) | (0x2u64 << 62);

    Uuid::from_u64_pair(most, least)
}

fn payload_bit(marker: &Marker, nonce: u32, mask: &[u8; 32], index: usize) -> bool {
    let value = if index < 80 {
        bit(marker, index)
    } else if index < 88 {
        ((PROTOCOL_VERSION >> (87 - index)) & 1) != 0
    } else if index < 96 {
        false
    } else {
        return ((nonce >> (121 - index)) & 1) != 0;
    };
    value ^ bit(mask, index)
}

fn bit(bytes: &[u8], index: usize) -> bool {
    ((bytes[index / 8] >> (7 - index % 8)) & 1) != 0
}

fn payload_bit_positions() -> Vec<usize> {
    let mut positions = Vec::with_capacity(122);
    for bit in (0..128).rev() {
        if matches!(bit, 76 | 77 | 78 | 79 | 62 | 63) {
            continue;
        }
        positions.push(bit);
    }
    positions
}

fn nonce_mask(nonce: u32) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(MASK_DOMAIN);
    hasher.update(nonce.to_be_bytes());
    hasher.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_uuid_has_version_and_variant_bits() {
        let marker = derive_marker("automodpack:holepunch-marker");
        for nonce in [0, 1, 12345, (1 << 26) - 1] {
            let uuid = create_marker_uuid(&marker, nonce);
            assert_eq!(uuid.get_version_num(), 4);
            assert_eq!(uuid.get_variant(), uuid::Variant::RFC4122);
        }
    }

    #[test]
    fn matches_the_java_encoder() {
        // Golden values from mcholepunch's HolepunchMarker.create for
        // Marker.derive("automodpack:holepunch-marker").
        let marker = derive_marker("automodpack:holepunch-marker");
        assert_eq!(hex::encode(marker), "3bffee6de5610acd1036");
        assert_eq!(create_marker_uuid(&marker, 0).to_string(), "58c2f9fc-5996-4ec2-89a1-4018d8000000");
        assert_eq!(create_marker_uuid(&marker, 1).to_string(), "e217a088-4f92-4a97-bc63-58fb48000001");
        assert_eq!(create_marker_uuid(&marker, 12345).to_string(), "5d5db125-dcb5-4e67-b920-b92f4c003039");
        assert_eq!(
            create_marker_uuid(&marker, (1 << 26) - 1).to_string(),
            "c890e626-9902-4c6e-9560-fb5247ffffff"
        );
    }

    #[test]
    fn same_marker_and_nonce_are_stable() {
        let marker = derive_marker("automodpack:holepunch-marker");
        assert_eq!(create_marker_uuid(&marker, 42), create_marker_uuid(&marker, 42));
        assert_ne!(create_marker_uuid(&marker, 42), create_marker_uuid(&marker, 43));
    }
}
