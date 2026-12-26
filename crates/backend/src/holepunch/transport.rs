//! The mcholepunch transport: Minecraft's encrypted AES/CFB8 stream carrying typed frames,
//! which can be flipped to a raw pass-through stream once both peers have committed.

use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    net::TcpStream,
};

use crate::holepunch::{
    camouflage::{CamouflagePair, RecordCamouflage},
    crypto::Cfb8,
    wire::{read_varint, write_varint},
};

pub enum TransportFrame {
    Data(Vec<u8>),
    Commit,
}

/// Reassembles `[type][VarInt length][payload]` frames. The cipher is a stream, so the caller
/// must only decrypt the bytes this reader is ready for; decrypting past a COMMIT would eat the
/// raw stream that follows it.
pub struct TransportFrameReader {
    maximum: usize,
    stage: Stage,
    frame_type: Option<u8>,
    length: i32,
    length_bytes: usize,
    payload: Vec<u8>,
    payload_offset: usize,
}

#[derive(PartialEq, Eq)]
enum Stage {
    Type,
    Length,
    Payload,
}

impl TransportFrameReader {
    pub fn new(maximum: usize) -> Self {
        Self {
            maximum,
            stage: Stage::Type,
            frame_type: None,
            length: 0,
            length_bytes: 0,
            payload: Vec::new(),
            payload_offset: 0,
        }
    }

    pub fn maximum_input_bytes(&self, available: usize) -> usize {
        if available == 0 {
            return 0;
        }
        match self.stage {
            Stage::Payload => available.min(self.payload.len() - self.payload_offset),
            _ => 1,
        }
    }

    pub fn feed(&mut self, mut input: &[u8]) -> io::Result<Vec<TransportFrame>> {
        let mut frames = Vec::new();
        while let Some(&byte) = input.first() {
            input = &input[1..];
            match self.stage {
                Stage::Type => {
                    if byte > 1 {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("unknown transport frame type: {byte}"),
                        ));
                    }
                    self.frame_type = Some(byte);
                    self.length = 0;
                    self.length_bytes = 0;
                    self.stage = Stage::Length;
                },
                Stage::Length => {
                    self.length |= ((byte & 0x7f) as i32) << (self.length_bytes * 7);
                    self.length_bytes += 1;
                    if byte & 0x80 == 0 {
                        if self.length < 0 || self.length as usize > self.maximum {
                            return Err(io::Error::new(io::ErrorKind::InvalidData, "transport frame is too large"));
                        }
                        if self.frame_type != Some(0) && self.length != 0 {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "transport control frame has a payload",
                            ));
                        }
                        if self.length == 0 {
                            let frame_type = self.frame_type.take().unwrap_or(0);
                            self.reset();
                            if frame_type == 0 {
                                return Err(io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    "transport data frame is empty",
                                ));
                            }
                            frames.push(TransportFrame::Commit);
                        } else {
                            self.payload = vec![0; self.length as usize];
                            self.payload_offset = 0;
                            self.stage = Stage::Payload;
                        }
                    } else if self.length_bytes >= 5 {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "VarInt exceeds five bytes"));
                    }
                },
                Stage::Payload => {
                    self.payload[self.payload_offset] = byte;
                    self.payload_offset += 1;
                    if self.payload_offset == self.payload.len() {
                        frames.push(TransportFrame::Data(std::mem::take(&mut self.payload)));
                        self.reset();
                    }
                },
            }
        }
        Ok(frames)
    }

    fn reset(&mut self) {
        self.stage = Stage::Type;
        self.frame_type = None;
        self.length = 0;
        self.length_bytes = 0;
        self.payload_offset = 0;
    }
}

#[derive(Default)]
struct Handoff {
    local_commit_requested: bool,
    local_commit_sent: bool,
    peer_commit_received: bool,
    raw: bool,
}

impl Handoff {
    fn request_commit(&mut self) -> bool {
        if self.raw || self.local_commit_requested {
            return false;
        }
        self.local_commit_requested = true;
        true
    }

    fn on_commit_sent(&mut self) -> bool {
        if self.raw {
            return false;
        }
        self.local_commit_sent = true;
        self.activate()
    }

    fn on_peer_commit_received(&mut self) -> bool {
        if self.raw {
            return false;
        }
        self.peer_commit_received = true;
        self.activate()
    }

    fn activate(&mut self) -> bool {
        if self.local_commit_sent && self.peer_commit_received {
            self.raw = true;
            return true;
        }
        false
    }
}

/// The connected transport. Reads yield the peer's application bytes (decrypted and deframed),
/// writes become encrypted DATA frames, and `commit` switches both directions to raw.
pub struct HolepunchStream {
    socket: TcpStream,
    decrypt: Cfb8,
    encrypt: Cfb8,
    transport_secret: [u8; 16],
    frame_reader: TransportFrameReader,
    incoming: VecDeque<u8>,
    initial_plaintext: VecDeque<u8>,
    read_buffer: VecDeque<u8>,
    raw_decoded: VecDeque<u8>,
    handoff: Handoff,
    inbound_camouflage: Option<RecordCamouflage>,
    outbound_camouflage: Option<RecordCamouflage>,
    maximum_write_frame: usize,
}

impl HolepunchStream {
    pub fn new(
        socket: TcpStream,
        decrypt: Cfb8,
        encrypt: Cfb8,
        transport_secret: [u8; 16],
        initial_plaintext: Vec<u8>,
    ) -> Self {
        Self {
            socket,
            decrypt,
            encrypt,
            transport_secret,
            frame_reader: TransportFrameReader::new(2 * 1024 * 1024),
            incoming: VecDeque::new(),
            initial_plaintext: initial_plaintext.into(),
            read_buffer: VecDeque::new(),
            raw_decoded: VecDeque::new(),
            handoff: Handoff::default(),
            inbound_camouflage: None,
            outbound_camouflage: None,
            maximum_write_frame: 128 * 1024,
        }
    }

    pub fn is_raw(&self) -> bool {
        self.handoff.raw
    }

    /// Sends this endpoint's COMMIT. The raw era begins once the peer's COMMIT arrives too.
    pub fn commit(&mut self) -> io::Result<()> {
        if self.handoff.raw || !self.handoff.request_commit() {
            return Ok(());
        }

        let frame = [1u8, 0u8];
        let encrypted = self.encrypt.update(&frame).map_err(io::Error::other)?;
        self.socket.write_all(&encrypted)?;
        self.socket.flush()?;

        if self.handoff.on_commit_sent() {
            self.activate_raw()?;
        }
        Ok(())
    }

    pub fn wait_for_raw(&mut self) -> io::Result<()> {
        while !self.handoff.raw {
            self.pump(true)?;
        }
        Ok(())
    }

    fn activate_raw(&mut self) -> io::Result<()> {
        if self.inbound_camouflage.is_none() {
            let pair = CamouflagePair::new(&self.transport_secret, true)?;
            self.inbound_camouflage = Some(pair.inbound);
            self.outbound_camouflage = Some(pair.outbound);
        }
        Ok(())
    }

    fn read_more(&mut self) -> io::Result<bool> {
        let mut buffer = [0u8; 16 * 1024];
        let count = self.socket.read(&mut buffer)?;
        if count == 0 {
            return Ok(false);
        }
        self.incoming.extend(&buffer[..count]);
        Ok(true)
    }

    /// Processes transport frames until raw (when `until_raw`) or until application bytes are
    /// available. Never decrypts past a COMMIT.
    fn pump(&mut self, until_raw: bool) -> io::Result<()> {
        loop {
            while !self.handoff.raw {
                let (take, already_plaintext) = if !self.initial_plaintext.is_empty() {
                    (self.frame_reader.maximum_input_bytes(self.initial_plaintext.len()), true)
                } else if !self.incoming.is_empty() {
                    (self.frame_reader.maximum_input_bytes(self.incoming.len()), false)
                } else {
                    break;
                };
                if take == 0 {
                    break;
                }

                let chunk: Vec<u8> = if already_plaintext {
                    self.initial_plaintext.drain(..take).collect()
                } else {
                    self.incoming.drain(..take).collect()
                };
                let plaintext = if already_plaintext {
                    chunk
                } else {
                    self.decrypt.update(&chunk).map_err(io::Error::other)?
                };

                for frame in self.frame_reader.feed(&plaintext)? {
                    match frame {
                        TransportFrame::Data(data) => self.read_buffer.extend(data),
                        TransportFrame::Commit => {
                            if self.handoff.on_peer_commit_received() {
                                self.activate_raw()?;
                            }
                        },
                    }
                }

                if !until_raw && (!self.read_buffer.is_empty() || self.handoff.raw) {
                    return Ok(());
                }
            }

            if self.handoff.raw {
                return Ok(());
            }
            if !until_raw && !self.read_buffer.is_empty() {
                return Ok(());
            }

            if !self.read_more()? {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "holepunch transport closed"));
            }
        }
    }
}

impl Read for HolepunchStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }

        loop {
            if !self.read_buffer.is_empty() {
                let count = buf.len().min(self.read_buffer.len());
                for slot in buf.iter_mut().take(count) {
                    *slot = self.read_buffer.pop_front().unwrap_or(0);
                }
                return Ok(count);
            }

            if self.handoff.raw {
                loop {
                    if self.raw_decoded.is_empty() {
                        if self.incoming.is_empty() && !self.read_more()? {
                            return Ok(0);
                        }
                        let input: Vec<u8> = self.incoming.drain(..).collect();
                        let decoded = self.inbound_camouflage.as_mut().unwrap().decode(&input)?;
                        self.raw_decoded.extend(decoded);
                    }
                    if !self.raw_decoded.is_empty() {
                        let count = buf.len().min(self.raw_decoded.len());
                        for slot in buf.iter_mut().take(count) {
                            *slot = self.raw_decoded.pop_front().unwrap_or(0);
                        }
                        return Ok(count);
                    }
                }
            }

            self.pump(false)?;
        }
    }
}

impl Write for HolepunchStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }

        if self.handoff.raw {
            let encoded = self.outbound_camouflage.as_mut().unwrap().encode(buf)?;
            self.socket.write_all(&encoded)?;
            self.socket.flush()?;
            return Ok(buf.len());
        }

        for chunk in buf.chunks(self.maximum_write_frame) {
            let mut frame = Vec::with_capacity(chunk.len() + 5);
            frame.push(0);
            write_varint(&mut frame, chunk.len() as i32);
            frame.extend_from_slice(chunk);
            let encrypted = self.encrypt.update(&frame).map_err(io::Error::other)?;
            self.socket.write_all(&encrypted)?;
        }
        self.socket.flush()?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

/// Reads one Minecraft frame from an encrypted login stream, keeping decrypted leftovers.
pub fn read_encrypted_frame(socket: &mut TcpStream, decrypt: &mut Cfb8, pending: &mut Vec<u8>) -> io::Result<Vec<u8>> {
    loop {
        let mut input = pending.as_slice();
        if let Ok(length) = read_varint(&mut input) {
            let header = pending.len() - input.len();
            if length < 0 || length as usize > 2 * 1024 * 1024 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid frame length"));
            }
            let total = header + length as usize;
            if pending.len() >= total {
                let frame = pending[header..total].to_vec();
                pending.drain(..total);
                return Ok(frame);
            }
        }

        let mut buffer = [0u8; 8192];
        let count = socket.read(&mut buffer)?;
        if count == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed"));
        }
        let plaintext = decrypt.update(&buffer[..count]).map_err(io::Error::other)?;
        pending.extend(plaintext);
    }
}
