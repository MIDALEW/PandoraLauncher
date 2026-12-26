//! Minecraft's length-prefixed packet framing and the primitive field codecs the login and
//! transport layers share.

use std::io::{self, Read};

use uuid::Uuid;

pub const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;

pub fn write_varint(out: &mut Vec<u8>, mut value: i32) {
    loop {
        let byte = (value as u8) & 0x7f;
        value = ((value as u32) >> 7) as i32;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

pub fn read_varint(input: &mut &[u8]) -> io::Result<i32> {
    let mut value = 0i32;
    for index in 0..5 {
        let Some((&byte, rest)) = input.split_first() else {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "incomplete VarInt"));
        };
        *input = rest;
        value |= ((byte & 0x7f) as i32) << (index * 7);
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(io::Error::new(io::ErrorKind::InvalidData, "VarInt exceeds five bytes"))
}

pub fn varint_len(value: i32) -> usize {
    let mut value = value as u32;
    let mut length = 1;
    while value >> 7 != 0 {
        value >>= 7;
        length += 1;
    }
    length
}

pub fn write_string(out: &mut Vec<u8>, value: &str) -> io::Result<()> {
    let bytes = value.as_bytes();
    if bytes.len() > 32767 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "string is too long"));
    }
    write_varint(out, bytes.len() as i32);
    out.extend_from_slice(bytes);
    Ok(())
}

pub fn read_string(input: &mut &[u8]) -> io::Result<String> {
    let length = read_varint(input)?;
    if length < 0 || length as usize > input.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid string length"));
    }
    let (bytes, rest) = input.split_at(length as usize);
    *input = rest;
    String::from_utf8(bytes.to_vec()).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid UTF-8"))
}

pub fn write_byte_array(out: &mut Vec<u8>, value: &[u8]) {
    write_varint(out, value.len() as i32);
    out.extend_from_slice(value);
}

pub fn read_byte_array(input: &mut &[u8], maximum: usize) -> io::Result<Vec<u8>> {
    let length = read_varint(input)?;
    if length < 0 || length as usize > maximum || length as usize > input.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid byte array length"));
    }
    let (bytes, rest) = input.split_at(length as usize);
    *input = rest;
    Ok(bytes.to_vec())
}

pub fn write_uuid(out: &mut Vec<u8>, uuid: Uuid) {
    out.extend_from_slice(uuid.as_bytes());
}

pub fn read_bool(input: &mut &[u8]) -> io::Result<bool> {
    let Some((&value, rest)) = input.split_first() else {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "missing boolean"));
    };
    *input = rest;
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(io::Error::new(io::ErrorKind::InvalidData, "invalid boolean")),
    }
}

pub fn frame(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 5);
    write_varint(&mut out, payload.len() as i32);
    out.extend_from_slice(payload);
    out
}

/// A blocking reader of Minecraft frames that keeps whatever followed the last complete frame,
/// so bytes coalesced with the takeover query can be handed to the transport reader instead of
/// being decrypted twice.
pub struct FrameReader<R> {
    reader: R,
    pending: Vec<u8>,
    maximum: usize,
}

impl<R: Read> FrameReader<R> {
    pub fn new(reader: R, maximum: usize) -> Self {
        Self {
            reader,
            pending: Vec::new(),
            maximum,
        }
    }

    pub fn read_frame(&mut self) -> io::Result<Vec<u8>> {
        loop {
            let mut input = self.pending.as_slice();
            if let Ok(length) = read_varint(&mut input) {
                let header = self.pending.len() - input.len();
                if length < 0 || length as usize > self.maximum {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid frame length"));
                }
                let total = header + length as usize;
                if self.pending.len() >= total {
                    let frame = self.pending[header..total].to_vec();
                    self.pending.drain(..total);
                    return Ok(frame);
                }
            } else if self.pending.len() >= 5 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid frame header"));
            }

            let mut chunk = [0u8; 8192];
            let count = self.reader.read(&mut chunk)?;
            if count == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed"));
            }
            self.pending.extend_from_slice(&chunk[..count]);
        }
    }

    /// Bytes already read past the last frame.
    pub fn take_pending(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pending)
    }

    pub fn into_inner(self) -> R {
        self.reader
    }
}
