//! The TLS-record camouflage used by AutoModpack's holepunch transport (5.0.0-rc.7 wire).
//!
//! Each TLS record is carried in a Minecraft-shaped VarInt frame whose five-byte record header
//! is XORed with an AES-ECB mask. The mask key is derived from the holepunch transport secret and
//! the direction, and the AES input is the last sixteen bytes of the record payload. TLS stays
//! the only confidentiality and authentication boundary; the mask only hides the protocol
//! transition from an observer of the framed stream.

use std::io;

use crate::holepunch::crypto::{aes_ecb_encrypt_block, hmac_sha256};

const TLS_HEADER_LENGTH: usize = 5;
const SAMPLE_LENGTH: usize = 16;
const MAX_RECORD_LENGTH: usize = 16 * 1024 + 2048;
const CLIENT_TO_SERVER: &[u8] = b"AUTOMODPACK-TLS-RECORD-KEY/CLIENT-TO-SERVER";
const SERVER_TO_CLIENT: &[u8] = b"AUTOMODPACK-TLS-RECORD-KEY/SERVER-TO-CLIENT";

pub struct RecordCamouflage {
    key: [u8; 32],
    buffer: Vec<u8>,
}

pub struct CamouflagePair {
    pub inbound: RecordCamouflage,
    pub outbound: RecordCamouflage,
}

impl CamouflagePair {
    pub fn new(transport_secret: &[u8; 16], client: bool) -> Result<Self, io::Error> {
        let (outbound_label, inbound_label) = if client {
            (CLIENT_TO_SERVER, SERVER_TO_CLIENT)
        } else {
            (SERVER_TO_CLIENT, CLIENT_TO_SERVER)
        };
        Ok(Self {
            inbound: RecordCamouflage::new(key(transport_secret, inbound_label)?),
            outbound: RecordCamouflage::new(key(transport_secret, outbound_label)?),
        })
    }
}

fn key(secret: &[u8; 16], direction: &[u8]) -> Result<[u8; 32], io::Error> {
    hmac_sha256(secret, direction).map_err(io::Error::other)
}

impl RecordCamouflage {
    fn new(key: [u8; 32]) -> Self {
        Self {
            key,
            buffer: Vec::new(),
        }
    }

    /// Wraps complete TLS records in masked frames, keeping partial records for the next call.
    pub fn encode(&mut self, input: &[u8]) -> Result<Vec<u8>, io::Error> {
        self.buffer.extend_from_slice(input);
        let mut output = Vec::new();

        loop {
            if self.buffer.len() < TLS_HEADER_LENGTH {
                break;
            }
            let mut header = [0u8; TLS_HEADER_LENGTH];
            header.copy_from_slice(&self.buffer[..TLS_HEADER_LENGTH]);
            validate_header(&header)?;

            let total = TLS_HEADER_LENGTH + record_length(&header);
            if self.buffer.len() < total {
                break;
            }

            let record: Vec<u8> = self.buffer.drain(..total).collect();
            write_varint(&mut output, record.len() as i32);

            let mask = mask(&self.key, &sample(&record))?;
            for index in 0..TLS_HEADER_LENGTH {
                output.push(record[index] ^ mask[index]);
            }
            output.extend_from_slice(&record[TLS_HEADER_LENGTH..]);
        }

        Ok(output)
    }

    /// Unwraps masked frames back into plaintext TLS records.
    #[allow(clippy::while_let_loop)]
    pub fn decode(&mut self, input: &[u8]) -> Result<Vec<u8>, io::Error> {
        self.buffer.extend_from_slice(input);
        let mut output = Vec::new();

        loop {
            let Some((frame_length, header_length)) = read_varint_prefix(&self.buffer)? else {
                break;
            };
            if frame_length < (TLS_HEADER_LENGTH + 1) as i32
                || frame_length > (TLS_HEADER_LENGTH + MAX_RECORD_LENGTH) as i32
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("TLS record frame is out of range: {frame_length}"),
                ));
            }

            let total = header_length + frame_length as usize;
            if self.buffer.len() < total {
                break;
            }

            let frame: Vec<u8> = self.buffer.drain(..total).collect();
            let mut record = frame[header_length..].to_vec();

            let mask = mask(&self.key, &sample(&record))?;
            for index in 0..TLS_HEADER_LENGTH {
                record[index] ^= mask[index];
            }

            validate_header(&record)?;
            let declared = record_length(&record);
            if declared != record.len() - TLS_HEADER_LENGTH {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "TLS record header does not match its frame: {declared} != {}",
                        record.len() - TLS_HEADER_LENGTH
                    ),
                ));
            }

            output.extend_from_slice(&record);
        }

        Ok(output)
    }
}

fn write_varint(output: &mut Vec<u8>, mut value: i32) {
    loop {
        if value & !0x7f == 0 {
            output.push(value as u8);
            return;
        }
        output.push(((value & 0x7f) | 0x80) as u8);
        value = ((value as u32) >> 7) as i32;
    }
}

fn read_varint_prefix(input: &[u8]) -> Result<Option<(i32, usize)>, io::Error> {
    let mut value = 0i32;
    for (index, byte) in input.iter().copied().enumerate() {
        if index >= 5 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "VarInt is too long"));
        }
        value |= ((byte & 0x7f) as i32) << (index * 7);
        if byte & 0x80 == 0 {
            return Ok(Some((value, index + 1)));
        }
    }
    Ok(None)
}

fn sample(record: &[u8]) -> [u8; SAMPLE_LENGTH] {
    let mut sample = [0u8; SAMPLE_LENGTH];
    let tail = SAMPLE_LENGTH.min(record.len().saturating_sub(TLS_HEADER_LENGTH));
    sample[SAMPLE_LENGTH - tail..].copy_from_slice(&record[record.len() - tail..]);
    sample
}

fn mask(key: &[u8; 32], sample: &[u8; SAMPLE_LENGTH]) -> Result<[u8; 16], io::Error> {
    aes_ecb_encrypt_block(key, sample).map_err(io::Error::other)
}

fn validate_header(header: &[u8]) -> Result<(), io::Error> {
    let content_type = header[0];
    if !(20..=24).contains(&content_type) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid TLS record content type: {content_type}"),
        ));
    }
    let version = u16::from_be_bytes([header[1], header[2]]);
    if !(0x0300..=0x0304).contains(&version) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid TLS record version: {version:#06x}"),
        ));
    }
    if record_length(header) > MAX_RECORD_LENGTH {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "TLS record is too large"));
    }
    Ok(())
}

fn record_length(header: &[u8]) -> usize {
    u16::from_be_bytes([header[3], header[4]]) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_a_record() {
        let secret: [u8; 16] = std::array::from_fn(|index| index as u8);
        let sender = CamouflagePair::new(&secret, true).unwrap();
        let mut outbound = sender.outbound;
        let mut receiver = CamouflagePair::new(&secret, false).unwrap();

        let mut record = vec![0x17, 0x03, 0x03, 0x00, 0x10];
        record.extend((0x40..0x50).map(|byte| byte as u8));

        let encoded = outbound.encode(&record).unwrap();
        assert_eq!(hex::encode(&encoded), "153c7f314df4404142434445464748494a4b4c4d4e4f");
        let decoded = receiver.inbound.decode(&encoded).unwrap();
        assert_eq!(decoded, record);
    }

    #[test]
    fn decodes_the_java_server_stream() {
        let secret: [u8; 16] = std::array::from_fn(|index| index as u8);
        let pair = CamouflagePair::new(&secret, true).unwrap();
        let mut inbound = pair.inbound;

        let encoded = hex::decode("15c86a7da1cc404142434445464748494a4b4c4d4e4f").unwrap();
        let decoded = inbound.decode(&encoded).unwrap();
        assert_eq!(hex::encode(decoded), "1703030010404142434445464748494a4b4c4d4e4f");
    }

    #[test]
    fn keeps_partial_records_across_calls() {
        let secret: [u8; 16] = std::array::from_fn(|index| index as u8);
        let sender = CamouflagePair::new(&secret, true).unwrap();
        let mut outbound = sender.outbound;
        let mut receiver = CamouflagePair::new(&secret, false).unwrap();

        let mut record = vec![0x17, 0x03, 0x03, 0x00, 0x10];
        record.extend((0x40..0x50).map(|byte| byte as u8));

        let mut encoded = Vec::new();
        for chunk in record.chunks(3) {
            encoded.extend(outbound.encode(chunk).unwrap());
        }

        let mut decoded = Vec::new();
        for chunk in encoded.chunks(4) {
            decoded.extend(receiver.inbound.decode(chunk).unwrap());
        }
        assert_eq!(decoded, record);
    }
}
