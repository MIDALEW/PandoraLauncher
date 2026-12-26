//! TLS over the holepunch transport, with the same certificate-fingerprint trust anchor as the
//! HTTP endpoint client.

use std::{
    io,
    sync::{Arc, Mutex as StdMutex},
};

use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::CryptoProvider,
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use sha2::{Digest, Sha256};

use crate::holepunch::transport::HolepunchStream;

pub type TlsTransport = StreamOwned<ClientConnection, HolepunchStream>;

#[derive(thiserror::Error, Debug)]
pub enum TlsError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("TLS error: {0}")]
    Rustls(#[from] rustls::Error),
    #[error("invalid server name")]
    InvalidServerName,
    #[error("the server's certificate is not trusted")]
    NeedsTrust {
        fingerprint: Arc<str>,
    },
}

#[derive(Debug)]
struct FingerprintVerifier {
    expected: Option<Arc<str>>,
    captured: Arc<StdMutex<Option<Arc<str>>>>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for FingerprintVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let mut hasher = Sha256::new();
        hasher.update(end_entity.as_ref());
        let fingerprint: Arc<str> = hex::encode(hasher.finalize()).into();
        *self.captured.lock().unwrap() = Some(fingerprint.clone());

        match &self.expected {
            Some(expected) if expected.as_ref() == fingerprint.as_ref() => Ok(ServerCertVerified::assertion()),
            Some(expected) => Err(rustls::Error::General(format!(
                "certificate fingerprint mismatch: expected {expected}, server presented {fingerprint}"
            ))),
            None => Err(rustls::Error::General(format!(
                "certificate fingerprint {fingerprint} has not been trusted yet"
            ))),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

fn client_config(expected: Option<Arc<str>>) -> (ClientConfig, Arc<StdMutex<Option<Arc<str>>>>) {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let captured = Arc::new(StdMutex::new(None));
    let verifier = Arc::new(FingerprintVerifier {
        expected,
        captured: captured.clone(),
        provider: provider.clone(),
    });

    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("default TLS protocol versions are supported")
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];

    (config, captured)
}

/// Completes a TLS handshake over the holepunch transport and switches the transport to raw.
///
/// The handshake itself runs in the encrypted transport era. Once it succeeds both peers
/// exchange a COMMIT and everything after that (the HTTP traffic) is the raw, camouflaged
/// stream.
pub fn open_tls(
    mut stream: HolepunchStream,
    expected: Option<Arc<str>>,
    server_name: &str,
) -> Result<TlsTransport, TlsError> {
    let (config, captured) = client_config(expected);
    let server_name = ServerName::try_from(server_name.to_owned()).map_err(|_| TlsError::InvalidServerName)?;
    let mut connection = ClientConnection::new(Arc::new(config), server_name)?;

    // Commit alongside the handshake: the server commits once its handshake succeeds, and any
    // bytes it writes after that are raw and camouflaged. Waiting for our handshake to return
    // before committing could let those bytes be decrypted as transport frames instead.
    stream.commit()?;

    while connection.is_handshaking() {
        if let Err(err) = connection.complete_io(&mut stream) {
            let captured = captured.lock().unwrap().clone();
            if let Some(fingerprint) = captured {
                return Err(TlsError::NeedsTrust { fingerprint });
            }
            return Err(TlsError::Io(err));
        }
    }

    stream.wait_for_raw()?;

    Ok(StreamOwned::new(connection, stream))
}
