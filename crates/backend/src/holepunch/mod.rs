//! A launcher-side mcholepunch client.
//!
//! AutoModpack's `HOLEPUNCH` connection mode rides the Minecraft server port: the client opens a
//! Minecraft-shaped login whose profile id carries a marker, the server claims it and performs
//! its own RSA/AES exchange, and the resulting encrypted transport is handed to the HTTP
//! contract (wrapped in TLS). No Mojang authentication is involved in this transport itself.

pub mod camouflage;
pub mod crypto;
pub mod http;
pub mod login;
pub mod marker;
pub mod tls;
pub mod transport;
pub mod wire;

use std::{io, sync::Arc};

pub const AUTOMODPACK_MARKER_LABEL: &str = "automodpack:holepunch-marker";
pub const DEFAULT_PROTOCOL_VERSION: i32 = 767;

#[derive(thiserror::Error, Debug)]
pub enum HolepunchError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("TLS error: {0}")]
    Tls(#[from] tls::TlsError),
    #[error("the server's certificate is not trusted")]
    NeedsTrust {
        fingerprint: Arc<str>,
    },
}

/// Opens the holepunch transport to `host:port`, runs TLS over it, and returns an HTTP client
/// for the AutoModpack contract.
pub fn connect_http(
    host: &str,
    port: u16,
    protocol_version: i32,
    expected_fingerprint: Option<Arc<str>>,
) -> Result<http::HolepunchHttp, HolepunchError> {
    // AutoModpack seals its own marker, but some deployments (including the one this was
    // tested against) claim the mcholepunch default instead. A rejected login costs one TCP
    // round trip and is detected by the claim proof, so try both.
    const MARKER_LABELS: [&str; 2] = [AUTOMODPACK_MARKER_LABEL, "mcholepunch:marker-hash"];

    let mut last_error = None;
    for label in MARKER_LABELS {
        let marker = marker::derive_marker(label);
        match login::connect(host, port, protocol_version, &marker) {
            Ok(stream) => return finish_tls(stream, expected_fingerprint, host),
            Err(err) if err.kind() == std::io::ErrorKind::ConnectionRefused => {
                last_error = Some(err);
            },
            Err(err) => return Err(HolepunchError::Io(err)),
        }
    }

    Err(HolepunchError::Io(
        last_error.unwrap_or_else(|| std::io::Error::other("the server did not accept a holepunch login")),
    ))
}

fn finish_tls(
    stream: transport::HolepunchStream,
    expected_fingerprint: Option<Arc<str>>,
    host: &str,
) -> Result<http::HolepunchHttp, HolepunchError> {
    let tls = match tls::open_tls(stream, expected_fingerprint, host) {
        Ok(tls) => tls,
        Err(tls::TlsError::NeedsTrust { fingerprint }) => return Err(HolepunchError::NeedsTrust { fingerprint }),
        Err(err) => return Err(HolepunchError::Tls(err)),
    };

    Ok(http::HolepunchHttp::new(tls, host.to_owned()))
}
