//! Reads AutoModpack's login queries from a normal Minecraft login.
//!
//! AutoModpack sends the modpack route and the download secret as login queries. The first
//! (handshake) query carries the pack's Minecraft version and accepted loaders and needs no
//! account; the second (data) query carries the secret and arrives after the vanilla login's
//! encryption step, so an online-mode server needs the player's session.

use std::{io, sync::Arc};

use rand::Rng;
use serde::Deserialize;
use sha1::{Digest, Sha1};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use uuid::Uuid;

use crate::{
    account::MinecraftLoginInfo,
    holepunch::{
        crypto::{Cfb8, RsaPublicKey},
        wire::{read_byte_array, read_string, read_varint, write_byte_array, write_string, write_uuid, write_varint},
    },
};

const LOGIN_INTENTION: i32 = 2;
const MAX_PACKET: usize = 2 * 1024 * 1024;
const HANDSHAKE_CHANNEL: &str = "automodpack:handshake";
const DATA_CHANNEL: &str = "automodpack:data";

#[derive(thiserror::Error, Debug)]
pub enum LoginError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("cryptography error: {0}")]
    Crypto(#[from] crate::holepunch::crypto::CryptoError),
    #[error("the server disconnected: {0}")]
    Disconnected(String),
    #[error("the server sent an unexpected login packet: {0}")]
    UnexpectedPacket(i32),
    #[error("the server did not send AutoModpack connection details")]
    NoConnectionDetails,
    #[error("this server requires a Minecraft account to log in")]
    AccountRequired,
    #[error("the AutoModpack data was invalid: {0}")]
    InvalidData(String),
}

#[derive(Clone, Debug, Default)]
pub struct PackInfo {
    pub modpack_name: Option<Arc<str>>,
    pub minecraft_version: Option<Arc<str>>,
    pub loaders: Vec<Arc<str>>,
    pub am_version: Option<Arc<str>>,
}

#[derive(Clone, Debug)]
pub struct AutomodpackConnectionInfo {
    pub secret: Option<Arc<str>>,
    pub secret_timestamp: Option<i64>,
    pub endpoint_host: Option<Arc<str>>,
    pub endpoint_port: Option<u16>,
    pub connection_mode: Option<Arc<str>>,
    pub marker: Option<Arc<str>>,
    pub mc_version: Option<Arc<str>>,
    pub loader: Option<Arc<str>>,
    pub am_version: Option<Arc<str>>,
}

/// Opens a login just far enough to read the unauthenticated handshake query.
pub async fn probe_pack_info(host: &str, port: u16, protocol_version: i32) -> Result<PackInfo, LoginError> {
    let username = random_username();
    let uuid = Uuid::new_v4();
    let mut stream = PacketStream::connect(host, port).await?;
    stream.send_handshake(protocol_version, host, port).await?;
    stream.send_login_start(&username, uuid).await?;

    loop {
        let packet = stream.read_packet().await?;
        let mut input = packet.as_slice();
        let id = read_varint(&mut input)?;
        match id {
            0 => {
                let reason = read_string(&mut input).unwrap_or_default();
                return Err(LoginError::Disconnected(reason));
            },
            4 => {
                let _transaction = read_varint(&mut input)?;
                let channel = read_string(&mut input)?;
                let data = input.to_vec();
                if channel == HANDSHAKE_CHANNEL {
                    return parse_handshake(&data);
                }
            },
            _ => {},
        }
    }
}

/// Performs the login far enough to receive the AutoModpack data query with its secret.
pub async fn fetch_connection_info(
    host: &str,
    port: u16,
    protocol_version: i32,
    login: Option<&MinecraftLoginInfo>,
    http: &reqwest::Client,
) -> Result<AutomodpackConnectionInfo, LoginError> {
    let (username, uuid, access_token) = match login {
        Some(login) => (
            login.username.to_string(),
            login.uuid,
            login.access_token.as_ref().map(|token| Arc::<str>::from(token.secret())),
        ),
        None => (random_username(), Uuid::new_v4(), None),
    };

    let mut stream = PacketStream::connect(host, port).await?;
    stream.send_handshake(protocol_version, host, port).await?;
    stream.send_login_start(&username, uuid).await?;

    let mut handshake_am_version: Option<Arc<str>> = None;
    let mut handshake_mc_version: Option<Arc<str>> = None;

    loop {
        let packet = stream.read_packet().await?;
        let mut input = packet.as_slice();
        let id = read_varint(&mut input)?;
        match id {
            0 => {
                let reason = read_string(&mut input).unwrap_or_default();
                return Err(LoginError::Disconnected(reason));
            },
            4 => {
                let transaction = read_varint(&mut input)?;
                let channel = read_string(&mut input)?;
                let data = input.to_vec();

                if channel == HANDSHAKE_CHANNEL {
                    let info = parse_handshake(&data)?;
                    handshake_am_version = info.am_version.clone();
                    handshake_mc_version = info.minecraft_version.clone();
                    // The server rejects any client whose AutoModpack version differs from
                    // its own, and the launcher installs exactly that version, so the
                    // server's advertised version is the one to answer with.
                    let response = serde_json::json!({
                        "loaders": info.loaders,
                        "amVersion": info.am_version.as_deref().unwrap_or(""),
                        "mcVersion": info.minecraft_version.as_deref().unwrap_or(""),
                    })
                    .to_string();
                    let mut payload = Vec::new();
                    write_string(&mut payload, &response)?;
                    stream.send_query_answer(2, transaction, &payload).await?;
                } else if channel == DATA_CHANNEL {
                    let mut info = parse_data(&data)?;
                    if info.am_version.is_none() {
                        info.am_version = handshake_am_version;
                    }
                    if info.mc_version.is_none() {
                        info.mc_version = handshake_mc_version;
                    }
                    return Ok(info);
                }
            },
            1 => {
                let server_id = read_string(&mut input)?;
                let public_key = read_byte_array(&mut input, MAX_PACKET)?;
                let verify_token = read_byte_array(&mut input, 512)?;
                let should_authenticate = input.first().copied().unwrap_or(0) != 0;

                let mut secret = [0u8; 16];
                rand::thread_rng().fill(&mut secret);
                let key = RsaPublicKey::from_der(&public_key)?;
                let encrypted_secret = key.encrypt(&secret)?;
                let encrypted_token = key.encrypt(&verify_token)?;

                if should_authenticate {
                    let Some(access_token) = &access_token else {
                        return Err(LoginError::AccountRequired);
                    };
                    join_session(http, access_token.as_ref(), uuid, &server_id, &secret, &public_key).await?;
                }

                let mut response = Vec::new();
                write_varint(&mut response, 1);
                write_byte_array(&mut response, &encrypted_secret);
                write_byte_array(&mut response, &encrypted_token);
                stream.send_packet(&response).await?;
                stream.enable_encryption(secret)?;
            },
            3 => {
                let threshold = read_varint(&mut input)?;
                stream.enable_compression(threshold.max(0) as usize);
            },
            other => return Err(LoginError::UnexpectedPacket(other)),
        }
    }
}

fn parse_handshake(data: &[u8]) -> Result<PackInfo, LoginError> {
    let mut input = data;
    let _length = read_varint(&mut input)?;
    let json: HandshakeJson = serde_json::from_slice(input).map_err(|err| LoginError::InvalidData(err.to_string()))?;
    Ok(PackInfo {
        modpack_name: None,
        minecraft_version: json.mc_version.map(Into::into),
        loaders: json.loaders.unwrap_or_default().into_iter().map(Into::into).collect(),
        am_version: json.am_version.map(Into::into),
    })
}

fn parse_data(data: &[u8]) -> Result<AutomodpackConnectionInfo, LoginError> {
    let mut input = data;
    let _length = read_varint(&mut input)?;
    let json: DataJson = serde_json::from_slice(input).map_err(|err| LoginError::InvalidData(err.to_string()))?;
    let secret = json.secret.as_ref().and_then(|secret| secret.secret.clone()).map(Into::into);
    let secret_timestamp = json.secret.as_ref().and_then(|secret| secret.timestamp);
    if secret.is_none() {
        return Err(LoginError::NoConnectionDetails);
    }
    Ok(AutomodpackConnectionInfo {
        secret,
        secret_timestamp,
        endpoint_host: json.endpoint_host.filter(|host| !host.is_empty()).map(Into::into),
        endpoint_port: json.endpoint_port.and_then(|port| u16::try_from(port).ok()).filter(|port| *port > 0),
        connection_mode: json.connection_mode.map(Into::into),
        marker: json.marker.map(Into::into),
        mc_version: json.mc_version.map(Into::into),
        loader: json.loader.map(Into::into),
        am_version: None,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HandshakeJson {
    #[serde(default)]
    loaders: Option<Vec<String>>,
    #[serde(default)]
    mc_version: Option<String>,
    #[serde(default)]
    am_version: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DataJson {
    #[serde(default)]
    endpoint_host: Option<String>,
    #[serde(default)]
    endpoint_port: Option<i32>,
    #[serde(default)]
    secret: Option<SecretJson>,
    #[serde(default)]
    connection_mode: Option<String>,
    #[serde(default)]
    marker: Option<String>,
    #[serde(default)]
    mc_version: Option<String>,
    #[serde(default)]
    loader: Option<String>,
}

#[derive(Deserialize)]
struct SecretJson {
    #[serde(default)]
    secret: Option<String>,
    #[serde(default)]
    timestamp: Option<i64>,
}

async fn join_session(
    http: &reqwest::Client,
    access_token: &str,
    uuid: Uuid,
    server_id: &str,
    secret: &[u8; 16],
    public_key: &[u8],
) -> Result<(), LoginError> {
    let hash = minecraft_server_hash(server_id, secret, public_key);
    let profile = uuid.simple().to_string();
    let response = http
        .post("https://sessionserver.mojang.com/session/minecraft/join")
        .json(&serde_json::json!({
            "accessToken": access_token,
            "selectedProfile": profile,
            "serverId": hash,
        }))
        .send()
        .await?;
    if !response.status().is_success() {
        return Err(LoginError::Disconnected(format!(
            "the session server refused the login: {}",
            response.status()
        )));
    }
    Ok(())
}

/// Java's `new BigInteger(digest).toString(16)`.
fn minecraft_server_hash(server_id: &str, secret: &[u8], public_key: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(server_id.as_bytes());
    hasher.update(secret);
    hasher.update(public_key);
    let digest = hasher.finalize();

    let negative = digest[0] & 0x80 != 0;
    let magnitude: Vec<u8> = if negative {
        let mut bytes: Vec<u8> = digest.iter().map(|byte| !byte).collect();
        for byte in bytes.iter_mut().rev() {
            let (value, carry) = byte.overflowing_add(1);
            *byte = value;
            if !carry {
                break;
            }
        }
        bytes
    } else {
        digest.to_vec()
    };

    let hex = hex::encode(magnitude);
    let trimmed = hex.trim_start_matches('0');
    let trimmed = if trimmed.is_empty() { "0" } else { trimmed };
    if negative {
        format!("-{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

struct PacketStream {
    stream: TcpStream,
    decrypt: Option<Cfb8>,
    buffer: Vec<u8>,
    compression: Option<usize>,
}

impl PacketStream {
    async fn connect(host: &str, port: u16) -> io::Result<Self> {
        let stream = TcpStream::connect((host, port)).await?;
        stream.set_nodelay(true)?;
        Ok(Self {
            stream,
            decrypt: None,
            buffer: Vec::new(),
            compression: None,
        })
    }

    fn enable_encryption(&mut self, secret: [u8; 16]) -> Result<(), LoginError> {
        self.decrypt = Some(Cfb8::decrypt(&secret)?);
        Ok(())
    }

    fn enable_compression(&mut self, threshold: usize) {
        self.compression = Some(threshold);
    }

    async fn send_handshake(&mut self, protocol_version: i32, host: &str, port: u16) -> io::Result<()> {
        let mut packet = Vec::new();
        write_varint(&mut packet, 0);
        write_varint(&mut packet, protocol_version);
        write_string(&mut packet, host)?;
        packet.extend_from_slice(&port.to_be_bytes());
        write_varint(&mut packet, LOGIN_INTENTION);
        self.send_packet(&packet).await
    }

    async fn send_login_start(&mut self, username: &str, uuid: Uuid) -> io::Result<()> {
        let mut packet = Vec::new();
        write_varint(&mut packet, 0);
        write_string(&mut packet, username)?;
        write_uuid(&mut packet, uuid);
        self.send_packet(&packet).await
    }

    async fn send_query_answer(&mut self, packet_id: i32, transaction_id: i32, payload: &[u8]) -> io::Result<()> {
        let mut packet = Vec::new();
        write_varint(&mut packet, packet_id);
        write_varint(&mut packet, transaction_id);
        packet.push(1); // payload present
        packet.extend_from_slice(payload);
        self.send_packet(&packet).await
    }

    async fn send_packet(&mut self, packet: &[u8]) -> io::Result<()> {
        let mut framed = Vec::new();
        write_varint(&mut framed, packet.len() as i32);
        framed.extend_from_slice(packet);
        self.stream.write_all(&framed).await?;
        self.stream.flush().await
    }

    async fn read_packet(&mut self) -> io::Result<Vec<u8>> {
        loop {
            if let Some((packet, consumed)) = self.try_parse_packet()? {
                self.buffer.drain(..consumed);
                return Ok(packet);
            }

            let mut chunk = [0u8; 8192];
            let count = self.stream.read(&mut chunk).await?;
            if count == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed"));
            }
            match &mut self.decrypt {
                Some(cipher) => self.buffer.extend(cipher.update(&chunk[..count]).map_err(io::Error::other)?),
                None => self.buffer.extend_from_slice(&chunk[..count]),
            }
        }
    }

    fn try_parse_packet(&self) -> io::Result<Option<(Vec<u8>, usize)>> {
        let mut input = self.buffer.as_slice();
        let Ok(length) = read_varint(&mut input) else {
            return Ok(None);
        };
        if length < 0 || length as usize > MAX_PACKET {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid packet length"));
        }
        let header = self.buffer.len() - input.len();
        if self.buffer.len() < header + length as usize {
            return Ok(None);
        }

        let body = &self.buffer[header..header + length as usize];
        let consumed = header + length as usize;

        if let Some(_threshold) = self.compression {
            let mut body_input = body;
            let data_length = read_varint(&mut body_input)?;
            if data_length == 0 {
                return Ok(Some((body_input.to_vec(), consumed)));
            }
            let mut decoder = flate2::read::ZlibDecoder::new(body_input);
            let mut decompressed = Vec::new();
            io::Read::read_to_end(&mut decoder, &mut decompressed)?;
            if decompressed.len() != data_length as usize {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "decompressed packet length mismatch"));
            }
            return Ok(Some((decompressed, consumed)));
        }

        Ok(Some((body.to_vec(), consumed)))
    }
}

fn random_username() -> String {
    const CHARSET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::thread_rng();
    let suffix: String = (0..8).map(|_| CHARSET[rng.gen_range(0..CHARSET.len())] as char).collect();
    format!("pandora{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_hash_matches_java_big_integer() {
        let secret: [u8; 16] = std::array::from_fn(|index| index as u8);
        let key = [1u8, 2, 3, 4, 5];
        assert_eq!(minecraft_server_hash("abc", &secret, &key), "268cb925f87aa78d12fa7aab71c2593430ab570");
        assert_eq!(minecraft_server_hash("", &secret, &key), "64baa0806933d1e3d9ea19b23af6affb736b9b8b");
        assert_eq!(
            minecraft_server_hash("notch", &[0], &[0xff, 0x80]),
            "72afd059b58a31c18e9441b7b39b8728e537808b"
        );
    }

    fn framed(json: &str) -> Vec<u8> {
        let mut data = Vec::new();
        write_varint(&mut data, json.len() as i32);
        data.extend_from_slice(json.as_bytes());
        data
    }

    #[test]
    fn parses_the_servers_automodpack_version() {
        let info = parse_handshake(&framed(
            r#"{"loaders":["fabric","neoforge"],"mcVersion":"1.21.1","amVersion":"5.0.0-rc.7"}"#,
        ))
        .unwrap();
        assert_eq!(info.minecraft_version.as_deref(), Some("1.21.1"));
        assert_eq!(info.am_version.as_deref(), Some("5.0.0-rc.7"));
        assert_eq!(info.loaders.len(), 2);
    }

    #[test]
    fn parses_the_secret_timestamp() {
        let info = parse_data(&framed(
            r#"{"endpointHost":"example.com","endpointPort":25565,"secret":{"secret":"abc","timestamp":1700000000},"connectionMode":"HOLEPUNCH"}"#,
        ))
        .unwrap();
        assert_eq!(info.secret.as_deref(), Some("abc"));
        assert_eq!(info.secret_timestamp, Some(1700000000));
        assert_eq!(info.endpoint_port, Some(25565));
    }
}
