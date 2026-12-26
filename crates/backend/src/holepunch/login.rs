//! The holepunch login: a Minecraft-shaped handshake whose profile id carries the marker.
//!
//! The server claims the login before vanilla ever sees it and performs its own RSA/AES
//! exchange. No Mojang authentication is involved, which is what lets the launcher establish
//! this transport without joining as the player.

use std::{
    io::{self, Write},
    net::TcpStream,
};

use rand::Rng;
use uuid::Uuid;

use crate::holepunch::{
    crypto::{Cfb8, RsaPublicKey},
    marker::{Marker, random_marker_uuid},
    transport::{HolepunchStream, read_encrypted_frame},
    wire::{
        FrameReader, read_bool, read_byte_array, read_string, read_varint, write_byte_array, write_string, write_uuid,
        write_varint,
    },
};

const LOGIN_INTENTION: i32 = 2;
const MAX_FRAME: usize = 2 * 1024 * 1024;

pub fn connect(host: &str, port: u16, protocol_version: i32, marker: &Marker) -> io::Result<HolepunchStream> {
    let mut socket = TcpStream::connect((host, port))?;
    socket.set_nodelay(true)?;
    socket.set_read_timeout(Some(std::time::Duration::from_secs(20)))?;
    socket.set_write_timeout(Some(std::time::Duration::from_secs(20)))?;

    let handshake = handshake(protocol_version, host, port);
    socket.write_all(&handshake)?;

    let marker_uuid = random_marker_uuid(marker);
    let login_start = login_start(&random_username(), marker_uuid);
    socket.write_all(&login_start)?;
    socket.flush()?;

    let mut frames = FrameReader::new(&mut socket, MAX_FRAME);
    let frame = frames.read_frame()?;
    drop(frames);

    let mut input = frame.as_slice();
    let packet_id = read_varint(&mut input)?;
    let encryption_request = match packet_id {
        0 => {
            let reason = read_string(&mut input).unwrap_or_default();
            return Err(io::Error::other(format!("server disconnected: {reason}")));
        },
        1 => parse_encryption_request(&mut input)?,
        other => {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionRefused,
                format!("the server did not claim the holepunch login (packet {other})"),
            ));
        },
    };

    let key = RsaPublicKey::from_der(&encryption_request.public_key).map_err(io::Error::other)?;
    let mut secret = [0u8; 16];
    rand::thread_rng().fill(&mut secret);
    let encrypted_secret = key.encrypt(&secret).map_err(io::Error::other)?;
    let encrypted_token = key.encrypt(&encryption_request.verify_token).map_err(io::Error::other)?;

    let mut response = Vec::new();
    write_varint(&mut response, 1);
    write_byte_array(&mut response, &encrypted_secret);
    write_byte_array(&mut response, &encrypted_token);
    socket.write_all(&crate::holepunch::wire::frame(&response))?;
    socket.flush()?;

    let mut decrypt = Cfb8::decrypt(&secret).map_err(io::Error::other)?;

    // Anything after the takeover query is already-decrypted transport data, coalesced into
    // the same TCP read by the server.
    let mut pending = Vec::new();
    loop {
        let frame = read_encrypted_frame(&mut socket, &mut decrypt, &mut pending)?;
        let mut input = frame.as_slice();
        let packet_id = read_varint(&mut input)?;
        match packet_id {
            0 => {
                let reason = read_string(&mut input).unwrap_or_default();
                return Err(io::Error::other(format!("server disconnected: {reason}")));
            },
            4 => {
                let _transaction_id = read_varint(&mut input)?;
                let identifier = read_string(&mut input)?;
                if identifier != "mcholepunch:takeover" || !input.is_empty() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unexpected custom query during holepunch takeover",
                    ));
                }
                break;
            },
            other => {
                log::debug!("holepunch: ignoring login packet {other} during takeover");
                continue;
            },
        }
    }

    let encrypt = Cfb8::encrypt(&secret).map_err(io::Error::other)?;
    socket.set_read_timeout(None)?;
    socket.set_write_timeout(None)?;
    Ok(HolepunchStream::new(socket, decrypt, encrypt, secret, pending))
}

fn handshake(protocol_version: i32, host: &str, port: u16) -> Vec<u8> {
    let mut packet = Vec::new();
    write_varint(&mut packet, 0);
    write_varint(&mut packet, protocol_version);
    let _ = write_string(&mut packet, host);
    packet.extend_from_slice(&port.to_be_bytes());
    write_varint(&mut packet, LOGIN_INTENTION);
    crate::holepunch::wire::frame(&packet)
}

fn login_start(username: &str, profile_id: Uuid) -> Vec<u8> {
    let mut packet = Vec::new();
    write_varint(&mut packet, 0);
    let _ = write_string(&mut packet, username);
    write_uuid(&mut packet, profile_id);
    crate::holepunch::wire::frame(&packet)
}

fn random_username() -> String {
    const CHARSET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::thread_rng();
    let suffix: String = (0..8).map(|_| CHARSET[rng.gen_range(0..CHARSET.len())] as char).collect();
    format!("pandora{suffix}")
}

struct EncryptionRequest {
    public_key: Vec<u8>,
    verify_token: Vec<u8>,
}

fn parse_encryption_request(input: &mut &[u8]) -> io::Result<EncryptionRequest> {
    let _server_id = read_string(input)?;
    let public_key = read_byte_array(input, MAX_FRAME)?;
    let verify_token = read_byte_array(input, 512)?;
    let _should_authenticate = read_bool(input);
    Ok(EncryptionRequest {
        public_key,
        verify_token,
    })
}
