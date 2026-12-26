//! A launcher-side AutoModpack client.
//!
//! AutoModpack normally runs as a mod inside the game. This module implements the part of its
//! client that fetches a modpack instead, so an instance can be kept in sync without the mod
//! being installed. The wire contract is the one AutoModpack's HTTP hosting uses:
//!
//! * `GET /head` - the current generation's head document,
//! * `GET /journal` - the generation's journal, one JSON object per line,
//! * `GET /objects/<sha1>` - a content-addressed file.
//!
//! Files are addressed by SHA-1 and written into the instance's own `.minecraft` folder. The
//! server certificate is pinned by the SHA-256 fingerprint of its DER encoding, shown to the
//! user on first connect (and when it changes).

use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::Path,
    sync::{Arc, Mutex as StdMutex},
    time::Duration,
};

use bridge::{
    instance::InstanceID,
    message::{AutomodpackProbeResult, MessageToFrontend},
    modal_action::{ModalAction, ProgressTracker, ProgressTrackerFinishType},
    safe_path::SafePath,
};
use reqwest::{StatusCode, header};
use rustls::{
    DigitallySignedStruct, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::CryptoProvider,
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use schema::{
    instance::InstanceAutomodpackConfig,
    loader::Loader,
    modrinth::{ModrinthLoader, ModrinthProjectVersion, ModrinthProjectVersionsResult},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    BackendState,
    account::MinecraftLoginInfo,
    automodpack_state::{
        ActiveState, ConnectionInfo, NativeStorage, PackFile, Policy, Secret, SelectionIntent, format_address, is_sha1,
        is_valid_modpack_id, normalize_sha1, sha1_of,
    },
};

/// The launcher's record of which AutoModpack jar it installed. It lives beside AutoModpack's
/// own client state, not in a launcher-private directory the mod knows nothing about.
const MOD_STATE_FILE: &str = "launcher-mod.json";
const STAGING_DIR: &str = "staging";

const AUTOMODPACK_MODRINTH_ID: &str = "k68glP2e";

const HEAD: &str = "head";
const JOURNAL: &str = "journal";
const OBJECTS: &str = "objects";

/// How many times a sync asks the server for its certificate before giving up.
const TRUST_ATTEMPTS: usize = 2;

#[derive(thiserror::Error, Debug)]
pub enum AutomodpackError {
    #[error("Unable to reach the AutoModpack server: {0}")]
    Http(#[from] reqwest::Error),
    #[error("The AutoModpack server returned {0} for {1}")]
    Status(StatusCode, Arc<str>),
    #[error("TLS error: {0}")]
    Tls(String),
    #[error("The AutoModpack server's certificate was rejected")]
    Rejected,
    #[error("The AutoModpack server's certificate fingerprint changed")]
    FingerprintMismatch,
    #[error("Invalid AutoModpack address: {0}")]
    InvalidAddress(Arc<str>),
    #[error("Invalid AutoModpack fingerprint: {0}")]
    InvalidFingerprint(Arc<str>),
    #[error("The AutoModpack server sent an invalid {0} document: {1}")]
    InvalidDocument(&'static str, String),
    #[error("The downloaded object {0} did not match its hash")]
    WrongHash(Arc<str>),
    #[error("Object {0} is not hosted by the server and could not be found elsewhere")]
    MissingObject(Arc<str>),
    #[error("Invalid path in the modpack: {0}")]
    InvalidPath(Arc<str>),
    #[error("Another AutoModpack sync is already running for this instance")]
    AlreadySyncing,
    #[error("This instance has no AutoModpack server configured")]
    NotConfigured,
    #[error("Unknown instance")]
    UnknownInstance,
    #[error("The AutoModpack sync was cancelled")]
    Cancelled,
    #[error("The AutoModpack server's certificate is not trusted")]
    NeedsTrust {
        fingerprint: Arc<str>,
    },
    #[error("AutoModpack login failed: {0}")]
    Login(Arc<str>),
    #[error("The AutoModpack sync task failed: {0}")]
    Task(String),
    #[error("AutoModpack does not support the {0} mod loader")]
    UnsupportedModLoader(Arc<str>),
    #[error("No compatible AutoModpack version was found for {loader} on Minecraft {version}")]
    NoCompatibleModVersion {
        loader: Arc<str>,
        version: Arc<str>,
    },
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// A server address split into the part used for requests and an optional certificate pin.
#[derive(Clone, Debug)]
pub struct ServerEndpoint {
    /// The normalized address without the `#amp1=` pin, for display and storage.
    pub address: Arc<str>,
    /// The base URL requests are made against, without a trailing slash.
    pub base_url: Arc<str>,
    pub host: Arc<str>,
    pub port: u16,
    /// Whether the port came from the address rather than the HTTPS default.
    pub explicit_port: bool,
    pub pinned_fingerprint: Option<Arc<str>>,
}

/// Parses `host[:port][/path][#amp1=<fingerprint>]` into an endpoint.
///
/// The scheme is optional and always becomes HTTPS; a bare host uses port 443.
pub fn parse_server_address(input: &str) -> Result<ServerEndpoint, AutomodpackError> {
    let input = input.trim();
    if input.is_empty() {
        return Err(AutomodpackError::InvalidAddress("the address is empty".into()));
    }

    let mut parts = input.split('#');
    let raw_address = parts.next().unwrap_or_default().trim();
    let mut pinned_fingerprint = None;
    let mut remaining_metadata = Vec::new();
    for part in parts {
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        if key.eq_ignore_ascii_case("amp1") {
            pinned_fingerprint = Some(normalize_fingerprint(value)?);
        } else {
            remaining_metadata.push(part);
        }
    }

    let mut address = raw_address.to_owned();
    if !remaining_metadata.is_empty() {
        address.push('#');
        address.push_str(&remaining_metadata.join("#"));
    }

    let without_scheme = address
        .strip_prefix("https://")
        .or_else(|| address.strip_prefix("http://"))
        .unwrap_or(&address);
    let without_slash = without_scheme.trim_end_matches('/');

    let url = url::Url::parse(&format!("https://{without_slash}"))
        .map_err(|err| AutomodpackError::InvalidAddress(format!("{err}").into()))?;
    let Some(host) = url.host_str() else {
        return Err(AutomodpackError::InvalidAddress("the address has no host".into()));
    };
    let port = url.port_or_known_default().unwrap_or(443);

    let explicit_port = url.port().is_some();
    let host_for_display = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    // Keep the port out of the stored address when the user did not type one: HOLEPUNCH uses
    // Minecraft's 25565 in that case, while the HTTPS contract uses 443.
    let mut display = host_for_display.clone();
    if explicit_port {
        display.push_str(&format!(":{port}"));
    }
    let path = url.path().trim_end_matches('/');
    if !path.is_empty() && path != "/" {
        display.push_str(path);
    }

    Ok(ServerEndpoint {
        address: display.into(),
        base_url: format!("https://{host_for_display}:{port}{path}").into(),
        host: host.into(),
        port,
        explicit_port,
        pinned_fingerprint,
    })
}

/// Normalizes a certificate fingerprint to lowercase hex without separators.
pub fn normalize_fingerprint(value: &str) -> Result<Arc<str>, AutomodpackError> {
    let normalized = value.replace(':', "").trim().to_ascii_lowercase();
    if normalized.len() == 64 && normalized.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(normalized.into())
    } else {
        Err(AutomodpackError::InvalidFingerprint(
            "a fingerprint must be 64 hexadecimal characters".into(),
        ))
    }
}

/// Reads the pack metadata a server publishes, without needing an instance.
///
/// A server whose certificate isn't trusted yet answers with its fingerprint, which the caller
/// can show to the user and then pin by retrying `address#amp1=<fingerprint>`.
pub async fn probe_server(address: &str) -> AutomodpackProbeResult {
    let endpoint = match parse_server_address(address) {
        Ok(endpoint) => endpoint,
        Err(err) => return probe_error(err.to_string()),
    };

    let connection = match Connection::new(endpoint.pinned_fingerprint.clone()) {
        Ok(connection) => connection,
        Err(err) => return probe_error(err.to_string()),
    };

    match connection.get_document(&endpoint.base_url, HEAD).await {
        Ok(DocumentFetch::Modified { bytes }) => {
            let head: HeadDocument = match serde_json::from_slice(&bytes) {
                Ok(head) => head,
                Err(err) => return probe_error(format!("invalid head document: {err}")),
            };
            let policy = head.policy().unwrap_or_default();

            if policy.mc_version.is_empty() {
                return probe_error("the server did not report a Minecraft version");
            }
            if policy.loader.is_empty() {
                return probe_error("the server did not report a mod loader");
            }
            let loader = match Loader::from_name(&policy.loader) {
                Some(Loader::Fabric) => Loader::Fabric,
                Some(Loader::Forge) => Loader::Forge,
                Some(Loader::NeoForge) => Loader::NeoForge,
                Some(other) => {
                    return probe_error(format!(
                        "the server uses {}, which can't be used for a client instance",
                        other.pretty_name()
                    ));
                },
                None => return probe_error(format!("the server uses unknown mod loader {:?}", policy.loader)),
            };

            AutomodpackProbeResult::Ready {
                modpack_name: (!policy.modpack_name.is_empty()).then(|| policy.modpack_name.into()),
                minecraft_version: policy.mc_version.into(),
                loader,
                loader_version: (!policy.loader_version.is_empty()).then(|| policy.loader_version.into()),
            }
        },
        Ok(DocumentFetch::Unchanged) => probe_error("the server sent an unchanged head document"),
        Err(AutomodpackError::Http(err)) => match connection.unexpected_fingerprint() {
            Some(fingerprint) => AutomodpackProbeResult::NeedsTrust { fingerprint },
            None => {
                // A normal AutoModpack server shares the Minecraft port instead of exposing an
                // HTTPS endpoint. Its login handshake reports the pack's version and loaders
                // before any account or secret is involved.
                let port = if endpoint.explicit_port { endpoint.port } else { 25565 };
                match crate::automodpack_login::probe_pack_info(
                    &endpoint.host,
                    port,
                    crate::holepunch::DEFAULT_PROTOCOL_VERSION,
                )
                .await
                {
                    Ok(info) => {
                        let loader = info
                            .loaders
                            .iter()
                            .find_map(|loader| Loader::from_name(loader))
                            .filter(|loader| matches!(loader, Loader::Fabric | Loader::Forge | Loader::NeoForge));
                        match (info.minecraft_version, loader) {
                            (Some(version), Some(loader)) => AutomodpackProbeResult::Ready {
                                modpack_name: info.modpack_name,
                                minecraft_version: version,
                                loader,
                                loader_version: None,
                            },
                            (None, _) => probe_error("the server did not report a Minecraft version"),
                            (_, None) => probe_error("the server does not accept Fabric, Forge or NeoForge"),
                        }
                    },
                    Err(holepunch_err) => {
                        probe_error(format!("{err}. AutoModpack's HOLEPUNCH login also failed: {holepunch_err}"))
                    },
                }
            },
        },
        Err(err) => probe_error(err.to_string()),
    }
}

fn probe_error(message: impl Into<String>) -> AutomodpackProbeResult {
    AutomodpackProbeResult::Error {
        message: message.into().into(),
    }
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

struct Connection {
    client: reqwest::Client,
    captured: Arc<StdMutex<Option<Arc<str>>>>,
    expected: Option<Arc<str>>,
}

impl Connection {
    fn new(expected: Option<Arc<str>>) -> Result<Self, AutomodpackError> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let captured = Arc::new(StdMutex::new(None));
        let verifier = Arc::new(FingerprintVerifier {
            expected: expected.clone(),
            captured: captured.clone(),
            provider: provider.clone(),
        });

        let mut config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|err| AutomodpackError::Tls(format!("{err}")))?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];

        let client = reqwest::Client::builder()
            .use_preconfigured_tls(config)
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(60))
            .build()?;

        Ok(Self {
            client,
            captured,
            expected,
        })
    }

    fn captured_fingerprint(&self) -> Option<Arc<str>> {
        self.captured.lock().unwrap().clone()
    }

    fn unexpected_fingerprint(&self) -> Option<Arc<str>> {
        let captured = self.captured_fingerprint()?;
        (self.expected.as_deref() != Some(captured.as_ref())).then_some(captured)
    }

    async fn get_document(&self, base_url: &str, key: &str) -> Result<DocumentFetch, AutomodpackError> {
        let url = format!("{base_url}/{key}");
        let response = self.client.get(&url).send().await?;
        match response.status() {
            StatusCode::OK => {
                let bytes = response.bytes().await?.to_vec();
                Ok(DocumentFetch::Modified { bytes })
            },
            StatusCode::NOT_MODIFIED => Ok(DocumentFetch::Unchanged),
            status => Err(AutomodpackError::Status(status, url.into())),
        }
    }
}

enum DocumentFetch {
    Modified { bytes: Vec<u8> },
    Unchanged,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HeadDocument {
    #[serde(default)]
    content_token: String,
    #[serde(default)]
    policy_sha1: String,
    #[serde(default)]
    journal_head: u64,
    /// The server's cumulative ownership ledger, carried into `active-state.json` unchanged.
    #[serde(default)]
    ownership_ledger: serde_json::Value,
    /// The full policy document. Kept as raw JSON so `active-state.json` can carry every
    /// field the mod validates, including ones this launcher does not interpret.
    #[serde(default)]
    policy: Option<serde_json::Value>,
}

impl HeadDocument {
    fn policy(&self) -> Option<Policy> {
        serde_json::from_value(self.policy.clone()?).ok()
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
struct JournalEntry {
    seq: u64,
    #[serde(default)]
    content_token: String,
    #[serde(default)]
    policy_sha1: String,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    changes: Vec<JournalChange>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
struct JournalChange {
    path: String,
    #[serde(default)]
    from_sha1: Option<String>,
    #[serde(default)]
    from_size: i64,
    #[serde(default)]
    to_sha1: Option<String>,
    #[serde(default)]
    to_size: i64,
}

#[derive(Default, Serialize, Deserialize)]
struct AutomodpackModState {
    #[serde(default)]
    loader: String,
    #[serde(default)]
    minecraft_version: String,
    #[serde(default)]
    version_number: String,
    #[serde(default)]
    filename: String,
    #[serde(default)]
    sha1: String,
}

impl BackendState {
    /// Syncs an AutoModpack instance, if it has a server configured.
    ///
    /// Returns an error when the pack could not be brought up to date. A launch calls this
    /// before starting the game and stops on an error, so the game never starts on a half-synced
    /// pack.
    pub async fn sync_automodpack_instance(
        self: &Arc<Self>,
        id: InstanceID,
        modal_action: Option<&ModalAction>,
        login_info: Option<&MinecraftLoginInfo>,
    ) -> Result<(), AutomodpackError> {
        let tracker = modal_action.map(|action| action.push_tracker("Syncing AutoModpack modpack".into()));
        let generation_before = self.state_generation(id);
        let result = self.sync_automodpack(id, modal_action, tracker.as_ref(), login_info).await;
        if result.is_ok() && self.state_generation(id) != generation_before {
            self.refresh_content_list(id);
        }
        if let Some(tracker) = &tracker {
            let finish = match &result {
                Ok(()) | Err(AutomodpackError::Cancelled) => ProgressTrackerFinishType::Normal,
                Err(_) => ProgressTrackerFinishType::Error,
            };
            tracker.set_finished(finish);
        }
        result
    }

    fn state_generation(&self, id: InstanceID) -> Option<u64> {
        let game_dir = self.instance_state.read().instances.get(id)?.dot_minecraft_path.clone();
        synced_modpack(&game_dir).map(|modpack| modpack.generation)
    }

    /// Rebuilds the Mods content list so the synthetic AutoModpack modpack row reflects what
    /// the sync just installed.
    fn refresh_content_list(self: &Arc<Self>, id: InstanceID) {
        let mut instance_state = self.instance_state.write();
        if let Some(instance) = instance_state.instances.get_mut(id) {
            instance.mark_content_dirty(
                self,
                bridge::instance::ContentFolder::Mods,
                crate::fs::FolderChanges::all_dirty(),
                true,
            );
        }
    }

    async fn sync_automodpack(
        self: &Arc<Self>,
        id: InstanceID,
        modal_action: Option<&ModalAction>,
        tracker: Option<&ProgressTracker>,
        login_info: Option<&MinecraftLoginInfo>,
    ) -> Result<(), AutomodpackError> {
        match self.sync_automodpack_via_http(id, modal_action, tracker).await {
            Ok(()) => Ok(()),
            Err(err @ (AutomodpackError::Http(_) | AutomodpackError::Tls(_))) => {
                log::info!("AutoModpack: HTTP endpoint failed ({err}); trying HOLEPUNCH");
                self.sync_automodpack_via_holepunch(id, modal_action, tracker, login_info).await
            },
            Err(err) => Err(err),
        }
    }

    async fn sync_automodpack_via_http(
        self: &Arc<Self>,
        id: InstanceID,
        modal_action: Option<&ModalAction>,
        tracker: Option<&ProgressTracker>,
    ) -> Result<(), AutomodpackError> {
        {
            if !self.automodpack_syncing.lock().insert(id) {
                return Err(AutomodpackError::AlreadySyncing);
            }
        }
        let _guard = scopeguard::guard((self.clone(), id), |(backend, id)| {
            backend.automodpack_syncing.lock().remove(&id);
        });

        let (game_dir, configuration) = {
            let instance_state = self.instance_state.read();
            let instance = instance_state.instances.get(id).ok_or(AutomodpackError::UnknownInstance)?;
            (instance.dot_minecraft_path.clone(), instance.configuration.get_ref().clone())
        };

        let Some(automodpack) = configuration.automodpack.clone() else {
            return Err(AutomodpackError::NotConfigured);
        };
        let Some(server_address) = automodpack.server_address.clone() else {
            return Err(AutomodpackError::NotConfigured);
        };

        let endpoint = parse_server_address(&server_address)?;
        let storage = NativeStorage::resolve(&game_dir)?;

        let mut expected = endpoint
            .pinned_fingerprint
            .clone()
            .or_else(|| automodpack.trusted.then(|| automodpack.server_fingerprint.clone()).flatten());
        let mut previous_fingerprint = automodpack.server_fingerprint.clone();

        for attempt in 0..TRUST_ATTEMPTS {
            check_cancelled(modal_action)?;

            let connection = Connection::new(expected.clone())?;
            match connection.get_document(&endpoint.base_url, HEAD).await {
                Ok(DocumentFetch::Modified { bytes }) => {
                    let applied = self
                        .apply_head(id, &endpoint, &storage, connection, &bytes, modal_action, tracker)
                        .await?;

                    self.ensure_automodpack_mod(
                        id,
                        modal_action,
                        applied.am_version.as_deref(),
                        applied.mc_version.as_deref(),
                    )
                    .await?;
                    self.update_automodpack_config(id, |config| {
                        config.server_fingerprint = expected.clone();
                        config.trusted = true;
                        config.last_sync_generation = applied.generation;
                    });
                    return Ok(());
                },
                Ok(DocumentFetch::Unchanged) => {
                    return Err(AutomodpackError::InvalidDocument(
                        HEAD,
                        "the server sent an unchanged head document to an unconditional request".into(),
                    ));
                },
                Err(AutomodpackError::Http(err)) => {
                    let Some(actual) = connection.unexpected_fingerprint() else {
                        return Err(AutomodpackError::Http(err));
                    };

                    if attempt + 1 >= TRUST_ATTEMPTS {
                        return Err(AutomodpackError::FingerprintMismatch);
                    }

                    let accepted = self
                        .automodpack_request_trust(
                            id,
                            endpoint.address.clone(),
                            actual.clone(),
                            previous_fingerprint.clone(),
                            modal_action,
                        )
                        .await;
                    if !accepted {
                        return Err(AutomodpackError::Rejected);
                    }

                    previous_fingerprint = expected.clone();
                    expected = Some(actual);
                },
                Err(err) => return Err(err),
            }
        }

        Err(AutomodpackError::FingerprintMismatch)
    }

    async fn sync_automodpack_via_holepunch(
        self: &Arc<Self>,
        id: InstanceID,
        modal_action: Option<&ModalAction>,
        tracker: Option<&ProgressTracker>,
        login_info: Option<&MinecraftLoginInfo>,
    ) -> Result<(), AutomodpackError> {
        {
            if !self.automodpack_syncing.lock().insert(id) {
                return Err(AutomodpackError::AlreadySyncing);
            }
        }
        let _guard = scopeguard::guard((self.clone(), id), |(backend, id)| {
            backend.automodpack_syncing.lock().remove(&id);
        });

        let (game_dir, configuration) = {
            let instance_state = self.instance_state.read();
            let instance = instance_state.instances.get(id).ok_or(AutomodpackError::UnknownInstance)?;
            (instance.dot_minecraft_path.clone(), instance.configuration.get_ref().clone())
        };

        let Some(automodpack) = configuration.automodpack.clone() else {
            return Err(AutomodpackError::NotConfigured);
        };
        let Some(server_address) = automodpack.server_address.clone() else {
            return Err(AutomodpackError::NotConfigured);
        };
        let endpoint = parse_server_address(&server_address)?;

        let host = endpoint.host.clone();
        let port = if endpoint.explicit_port { endpoint.port } else { 25565 };
        let platform_client = self.http_client_provider.redirecting();

        // The login handshake must carry the server's own protocol number, or the server
        // disconnects before AutoModpack ever sees the query. Its status reply names it, which
        // also works before the instance's Minecraft jar has been downloaded.
        let mut protocol_version = self.server_list_pinger.protocol_version(self, configuration.minecraft_version);
        if let Ok((status, _)) = self
            .server_list_pinger
            .request_status_as_string(&host, Some(port), protocol_version)
            .await
            && let Ok(status) = serde_json::from_str::<schema::server_status::ServerStatus>(&status)
            && let Some(version) = status.version
        {
            protocol_version = version.protocol;
        }

        let connection_info = crate::automodpack_login::fetch_connection_info(
            &host,
            port,
            protocol_version,
            login_info,
            &platform_client,
        )
        .await
        .map_err(|err| AutomodpackError::Login(err.to_string().into()))?;

        let secret = connection_info.secret.clone();
        let secret_timestamp = connection_info.secret_timestamp;
        let route_host = connection_info.endpoint_host.clone().unwrap_or(host.clone());
        let route_port = connection_info.endpoint_port.unwrap_or(port);
        let advertised_am_version = connection_info.am_version.clone();
        let advertised_mc_version = connection_info.mc_version.clone();
        let connection_mode = connection_info.connection_mode.clone().unwrap_or_else(|| Arc::from("HOLEPUNCH"));
        let address = endpoint.address.clone();
        let origin = format_address(&host, port);
        let route = format_address(&route_host, route_port);
        let storage = NativeStorage::resolve(&game_dir)?;

        let mut expected = endpoint
            .pinned_fingerprint
            .clone()
            .or_else(|| automodpack.trusted.then(|| automodpack.server_fingerprint.clone()).flatten());
        let mut previous_fingerprint = automodpack.server_fingerprint.clone();
        let runtime = tokio::runtime::Handle::current();

        for attempt in 0..TRUST_ATTEMPTS {
            check_cancelled(modal_action)?;

            let expected_now = expected.clone();
            let secret_for_task = secret.clone();
            let route_host = route_host.clone();
            let storage_for_task = storage.clone();
            let platform_client = platform_client.clone();
            let runtime = runtime.clone();
            let modal_action_owned = modal_action.cloned();
            let tracker_owned = tracker.cloned();

            let joined = tokio::task::spawn_blocking(move || -> Result<HolepunchOutcome, AutomodpackError> {
                let mut http =
                    match crate::holepunch::connect_http(&route_host, route_port, protocol_version, expected_now) {
                        Ok(http) => http,
                        Err(crate::holepunch::HolepunchError::NeedsTrust { fingerprint }) => {
                            return Err(AutomodpackError::NeedsTrust { fingerprint });
                        },
                        Err(err) => return Err(AutomodpackError::Login(err.to_string().into())),
                    };

                sync_holepunch_blocking(
                    &mut http,
                    secret_for_task.as_deref(),
                    &storage_for_task,
                    &platform_client,
                    &runtime,
                    modal_action_owned.as_ref(),
                    tracker_owned.as_ref(),
                )
            })
            .await
            .map_err(|err| AutomodpackError::Task(err.to_string()))?;

            match joined {
                Ok(outcome) => {
                    let am_version = outcome.am_version.clone().or(advertised_am_version);
                    let mc_version = outcome.mc_version.clone().or(advertised_mc_version);
                    self.ensure_automodpack_mod(id, modal_action, am_version.as_deref(), mc_version.as_deref())
                        .await?;
                    self.update_automodpack_config(id, |config| {
                        config.server_fingerprint = expected.clone();
                        config.trusted = true;
                        config.last_sync_generation = outcome.generation;
                    });
                    if let Some(fingerprint) = expected.as_ref() {
                        let reason = if endpoint.pinned_fingerprint.is_some() {
                            "ADDRESS_PIN"
                        } else {
                            "TOFU"
                        };
                        storage.trust_origin(&origin, fingerprint, reason)?;
                    }
                    write_connection(
                        &storage,
                        &outcome.modpack_id,
                        &origin,
                        &route,
                        &connection_mode,
                        secret.as_deref(),
                        secret_timestamp,
                    )?;
                    if let Some(loader_version) = outcome.loader_version {
                        let mut instance_state = self.instance_state.write();
                        if let Some(instance) = instance_state.instances.get_mut(id)
                            && instance.configuration.get_ref().preferred_loader_version.is_none()
                        {
                            instance.configuration.modify(|configuration| {
                                configuration.preferred_loader_version = Some(ustr::Ustr::from(&loader_version));
                            });
                            self.send.send(instance.create_modify_message());
                        }
                    }
                    return Ok(());
                },
                Err(AutomodpackError::NeedsTrust { fingerprint }) => {
                    if attempt + 1 >= TRUST_ATTEMPTS {
                        return Err(AutomodpackError::FingerprintMismatch);
                    }
                    let accepted = self
                        .automodpack_request_trust(
                            id,
                            address.clone(),
                            fingerprint.clone(),
                            previous_fingerprint.clone(),
                            modal_action,
                        )
                        .await;
                    if !accepted {
                        return Err(AutomodpackError::Rejected);
                    }
                    previous_fingerprint = expected.clone();
                    expected = Some(fingerprint);
                },
                Err(err) => return Err(err),
            }
        }

        Err(AutomodpackError::FingerprintMismatch)
    }

    /// Ensures the instance's `mods/` folder contains the same AutoModpack build the server
    /// runs (or, when the server never advertised one, a build matching loader and Minecraft
    /// version). Only the launcher installs this jar; pack sync never overwrites it.
    async fn ensure_automodpack_mod(
        &self,
        id: InstanceID,
        modal_action: Option<&ModalAction>,
        server_version: Option<&str>,
        server_mc_version: Option<&str>,
    ) -> Result<(), AutomodpackError> {
        let (game_dir, loader, minecraft_version) = {
            let instance_state = self.instance_state.read();
            let instance = instance_state.instances.get(id).ok_or(AutomodpackError::UnknownInstance)?;
            let configuration = instance.configuration.get_ref();
            (instance.dot_minecraft_path.clone(), configuration.loader, configuration.minecraft_version)
        };

        let loader_id = match loader {
            Loader::Fabric => "fabric",
            Loader::Forge => "forge",
            Loader::NeoForge => "neoforge",
            _ => return Err(AutomodpackError::UnsupportedModLoader(loader.pretty_name().into())),
        };

        let storage = NativeStorage::resolve(&game_dir)?;
        let mod_state_path = storage.client_dir.join(MOD_STATE_FILE);
        let mods_dir = game_dir.join("mods");
        let mod_state: AutomodpackModState = std::fs::read(&mod_state_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let server_version = server_version.map(str::trim).filter(|version| !version.is_empty());

        if mod_state.loader == loader_id
            && mod_state.minecraft_version == minecraft_version.as_str()
            && server_version.is_none_or(|version| mod_state.version_number == version)
            && !mod_state.filename.is_empty()
            && !mod_state.sha1.is_empty()
            && file_matches_sha1(&mods_dir.join(&mod_state.filename), &mod_state.sha1)?
        {
            remove_other_automodpack_jars(&mods_dir, &mod_state.filename);
            return Ok(());
        }

        check_cancelled(modal_action)?;

        let client = self.http_client_provider.redirecting();
        let url = format!("https://api.modrinth.com/v2/project/{AUTOMODPACK_MODRINTH_ID}/version");
        let loaders_query = serde_json::to_string(&[loader_id]).unwrap_or_else(|_| "[]".into());
        let versions_query = serde_json::to_string(&[minecraft_version.as_str()]).unwrap_or_else(|_| "[]".into());
        let mut query: Vec<(&str, &str)> = vec![("loaders", loaders_query.as_str()), ("include_changelog", "false")];
        // When the server names its exact build, the instance's Minecraft version must not
        // hide it: the pack's own version is the one that matters.
        if server_version.is_none() {
            query.push(("game_versions", versions_query.as_str()));
        }
        let response = client.get(&url).query(&query).send().await?;
        let status = response.status();
        if !status.is_success() {
            return Err(AutomodpackError::Status(status, url.into()));
        }
        let versions: ModrinthProjectVersionsResult = response
            .json()
            .await
            .map_err(|err| AutomodpackError::InvalidDocument("Modrinth versions", err.to_string()))?;
        let modrinth_loader = loader.as_modrinth_loader();
        let (version, file) = select_automodpack_version(
            &versions.0,
            modrinth_loader,
            minecraft_version.as_str(),
            server_version,
            server_mc_version,
        )
        .ok_or_else(|| AutomodpackError::NoCompatibleModVersion {
            loader: loader.pretty_name().into(),
            version: server_version.unwrap_or(minecraft_version.as_str()).into(),
        })?;

        let Some(filename) = Path::new(file.filename.as_ref()).file_name().and_then(|name| name.to_str()) else {
            return Err(AutomodpackError::InvalidPath(file.filename.clone()));
        };
        let lowercase = filename.to_ascii_lowercase();
        if !lowercase.starts_with("automodpack") || !lowercase.ends_with(".jar") {
            return Err(AutomodpackError::InvalidPath(file.filename.clone()));
        }
        let filename = filename.to_owned();
        let sha1 = file.hashes.sha1.to_ascii_lowercase();

        let staging_dir = storage.data_root.join(STAGING_DIR);
        let temp_path = staging_dir.join(format!("{sha1}.part"));
        let target_path = mods_dir.join(&filename);

        if !file_matches_sha1(&target_path, &sha1)? {
            std::fs::create_dir_all(&staging_dir)?;
            if !file_matches_sha1(&temp_path, &sha1)? {
                check_cancelled(modal_action)?;
                let response = client.get(file.url.as_ref()).send().await?;
                let status = response.status();
                if !status.is_success() {
                    return Err(AutomodpackError::Status(status, file.url.clone()));
                }
                let bytes = response.bytes().await?;
                std::fs::write(&temp_path, &bytes)?;
                if !file_matches_sha1(&temp_path, &sha1)? {
                    let _ = std::fs::remove_file(&temp_path);
                    return Err(AutomodpackError::WrongHash(sha1.into()));
                }
            }

            std::fs::create_dir_all(&mods_dir)?;
            if target_path.exists() {
                std::fs::remove_file(&target_path)?;
            }
            if std::fs::rename(&temp_path, &target_path).is_err() {
                std::fs::copy(&temp_path, &target_path)?;
                let _ = std::fs::remove_file(&temp_path);
            }
        }

        remove_other_automodpack_jars(&mods_dir, &filename);

        let new_state = AutomodpackModState {
            loader: loader_id.to_owned(),
            minecraft_version: minecraft_version.as_str().to_owned(),
            version_number: version.version_number.as_deref().unwrap_or_default().to_owned(),
            filename,
            sha1,
        };
        let bytes = serde_json::to_vec_pretty(&new_state)
            .map_err(|err| AutomodpackError::InvalidDocument(MOD_STATE_FILE, format!("{err}")))?;
        std::fs::create_dir_all(&storage.client_dir)?;
        crate::fs::write_safe(&mod_state_path, &bytes)?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn apply_head(
        self: &Arc<Self>,
        id: InstanceID,
        endpoint: &ServerEndpoint,
        storage: &NativeStorage,
        connection: Connection,
        head_bytes: &[u8],
        modal_action: Option<&ModalAction>,
        tracker: Option<&ProgressTracker>,
    ) -> Result<SyncApplied, AutomodpackError> {
        let head: HeadDocument = serde_json::from_slice(head_bytes)
            .map_err(|err| AutomodpackError::InvalidDocument(HEAD, format!("{err}")))?;
        let policy = head
            .policy()
            .ok_or_else(|| AutomodpackError::InvalidDocument(HEAD, "the head has no policy document".into()))?;
        let modpack_id = policy.modpack_id.clone();
        if !is_valid_modpack_id(&modpack_id) {
            return Err(AutomodpackError::InvalidDocument(HEAD, "the policy has an invalid modpack id".into()));
        }
        if !is_sha1(&head.content_token) || !is_sha1(&head.policy_sha1) {
            return Err(AutomodpackError::InvalidDocument(
                HEAD,
                "the head has an invalid content token or policy hash".into(),
            ));
        }
        warn_about_version_mismatch(self, id, &policy);
        let am_version: Option<Arc<str>> =
            (!policy.automodpack_version.trim().is_empty()).then(|| Arc::from(policy.automodpack_version.trim()));

        write_connection(
            storage,
            &modpack_id,
            &http_origin(endpoint),
            &format_address(&endpoint.host, endpoint.port),
            "HTTP",
            None,
            None,
        )?;

        // The HEAD request proved this certificate. Pin it in AutoModpack's own trust store
        // so the mod joins without asking the player a second time.
        if let Some(fingerprint) = connection.captured_fingerprint() {
            let reason = if endpoint.pinned_fingerprint.is_some() {
                "ADDRESS_PIN"
            } else {
                "TOFU"
            };
            storage.trust_origin(&http_origin(endpoint), &fingerprint, reason)?;
        }

        // Already installed, current and complete: no journal, no downloads, no rewrite.
        if current_native_target(storage, &head, &policy).is_some() {
            return Ok(SyncApplied {
                generation: head.journal_head,
                am_version,
                mc_version: (!policy.mc_version.is_empty()).then(|| Arc::from(policy.mc_version.as_str())),
            });
        }

        let journal_bytes = match connection.get_document(&endpoint.base_url, JOURNAL).await? {
            DocumentFetch::Modified { bytes } => bytes,
            DocumentFetch::Unchanged => {
                return Err(AutomodpackError::InvalidDocument(
                    JOURNAL,
                    "the server sent an unchanged journal for a changed head".into(),
                ));
            },
        };
        let journal = parse_journal(&journal_bytes)?;
        let _tree = build_tree(&journal, &head)?;

        let policy_bytes = fetch_policy_object(&connection, endpoint, storage, &head).await?;
        let manifest: serde_json::Value = serde_json::from_slice(&policy_bytes)
            .map_err(|err| AutomodpackError::InvalidDocument("policy", format!("{err}")))?;
        let policy_from_object: Policy = serde_json::from_value(manifest.clone())
            .map_err(|err| AutomodpackError::InvalidDocument("policy", format!("{err}")))?;

        let selection = storage.read_selection(&modpack_id).unwrap_or_else(|| policy_from_object.default_intent());
        let resolved = policy_from_object
            .resolve(&selection)
            .or_else(|_| policy_from_object.resolve(&policy_from_object.default_intent()))
            .map_err(|err| AutomodpackError::InvalidDocument("policy", err))?;
        let applied = policy_from_object.applied_intent(&selection, &resolved);
        let desired = resolved.files;

        if let Some(tracker) = tracker {
            tracker.set_total(desired.len());
            tracker.set_count(0);
            if !policy_from_object.modpack_name.is_empty() {
                tracker.set_title(format!("Syncing {}", policy_from_object.modpack_name).into());
            }
        }

        let platform_client = self.http_client_provider.redirecting();
        acquire_objects(
            &connection,
            &platform_client,
            endpoint,
            storage,
            &desired,
            &policy_from_object.curseforge_fingerprints(),
            modal_action,
            tracker,
        )
        .await?;

        commit_native_pack(
            storage,
            &head,
            head_bytes,
            &journal_bytes,
            manifest,
            &policy_from_object,
            &applied,
            &desired,
        )
    }

    async fn automodpack_request_trust(
        &self,
        id: InstanceID,
        server_address: Arc<str>,
        fingerprint: Arc<str>,
        previous_fingerprint: Option<Arc<str>>,
        modal_action: Option<&ModalAction>,
    ) -> bool {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.automodpack_pending_trust.lock().insert(id, sender);
        self.send.send(MessageToFrontend::AutomodpackFingerprintRequired {
            id,
            server_address,
            fingerprint,
            previous_fingerprint,
        });

        match modal_action {
            Some(action) => {
                tokio::select! {
                    result = receiver => result.unwrap_or(false),
                    _ = action.request_cancel.cancelled() => {
                        self.automodpack_pending_trust.lock().remove(&id);
                        false
                    },
                }
            },
            None => receiver.await.unwrap_or(false),
        }
    }

    pub(crate) fn resolve_automodpack_trust(&self, id: InstanceID, trusted: bool) {
        if let Some(sender) = self.automodpack_pending_trust.lock().remove(&id) {
            let _ = sender.send(trusted);
        }
    }

    fn update_automodpack_config(&self, id: InstanceID, update: impl FnOnce(&mut InstanceAutomodpackConfig)) {
        let mut instance_state = self.instance_state.write();
        if let Some(instance) = instance_state.instances.get_mut(id) {
            instance.configuration.modify(|configuration| {
                if let Some(automodpack) = &mut configuration.automodpack {
                    update(automodpack);
                }
            });
            self.send.send(instance.create_modify_message());
        }
    }
}

#[derive(Clone, Debug)]
struct SyncApplied {
    generation: u64,
    am_version: Option<Arc<str>>,
    mc_version: Option<Arc<str>>,
}

#[derive(Clone, Debug)]
struct HolepunchOutcome {
    modpack_id: String,
    generation: u64,
    loader_version: Option<Arc<str>>,
    am_version: Option<Arc<str>>,
    mc_version: Option<Arc<str>>,
}

#[allow(clippy::too_many_arguments)]
fn sync_holepunch_blocking(
    http: &mut crate::holepunch::http::HolepunchHttp,
    secret: Option<&str>,
    storage: &NativeStorage,
    platform_client: &reqwest::Client,
    runtime: &tokio::runtime::Handle,
    modal_action: Option<&ModalAction>,
    tracker: Option<&ProgressTracker>,
) -> Result<HolepunchOutcome, AutomodpackError> {
    let authorization = secret.map(|secret| format!("Bearer {secret}"));

    let mut headers: Vec<(&str, &str)> = Vec::new();
    if let Some(authorization) = authorization.as_deref() {
        headers.push(("Authorization", authorization));
    }

    let response = http.get("/head", &headers)?;
    if response.status != 200 {
        return Err(AutomodpackError::Status(
            StatusCode::from_u16(response.status).unwrap_or(StatusCode::BAD_GATEWAY),
            "/head".into(),
        ));
    }
    let head_bytes = response.body;
    let head: HeadDocument =
        serde_json::from_slice(&head_bytes).map_err(|err| AutomodpackError::InvalidDocument(HEAD, format!("{err}")))?;
    let policy = head
        .policy()
        .ok_or_else(|| AutomodpackError::InvalidDocument(HEAD, "the head has no policy document".into()))?;
    let modpack_id = policy.modpack_id.clone();
    if !is_valid_modpack_id(&modpack_id) {
        return Err(AutomodpackError::InvalidDocument(HEAD, "the policy has an invalid modpack id".into()));
    }
    if !is_sha1(&head.content_token) || !is_sha1(&head.policy_sha1) {
        return Err(AutomodpackError::InvalidDocument(
            HEAD,
            "the head has an invalid content token or policy hash".into(),
        ));
    }
    let am_version: Option<Arc<str>> =
        (!policy.automodpack_version.trim().is_empty()).then(|| Arc::from(policy.automodpack_version.trim()));

    if current_native_target(storage, &head, &policy).is_some() {
        return Ok(HolepunchOutcome {
            modpack_id,
            generation: head.journal_head,
            loader_version: (!policy.loader_version.is_empty()).then(|| Arc::from(policy.loader_version.as_str())),
            am_version,
            mc_version: (!policy.mc_version.is_empty()).then(|| Arc::from(policy.mc_version.as_str())),
        });
    }

    let mut headers: Vec<(&str, &str)> = Vec::new();
    if let Some(authorization) = authorization.as_deref() {
        headers.push(("Authorization", authorization));
    }
    let response = http.get("/journal", &headers)?;
    if response.status != 200 {
        return Err(AutomodpackError::Status(
            StatusCode::from_u16(response.status).unwrap_or(StatusCode::BAD_GATEWAY),
            "/journal".into(),
        ));
    }
    let journal_bytes = response.body;
    let journal = parse_journal(&journal_bytes)?;
    let _tree = build_tree(&journal, &head)?;

    let policy_bytes = fetch_policy_object_holepunch(http, authorization.as_deref(), storage, &head)?;
    let manifest: serde_json::Value = serde_json::from_slice(&policy_bytes)
        .map_err(|err| AutomodpackError::InvalidDocument("policy", format!("{err}")))?;
    let policy_from_object: Policy = serde_json::from_value(manifest.clone())
        .map_err(|err| AutomodpackError::InvalidDocument("policy", format!("{err}")))?;

    let selection = storage.read_selection(&modpack_id).unwrap_or_else(|| policy_from_object.default_intent());
    let resolved = policy_from_object
        .resolve(&selection)
        .or_else(|_| policy_from_object.resolve(&policy_from_object.default_intent()))
        .map_err(|err| AutomodpackError::InvalidDocument("policy", err))?;
    let applied = policy_from_object.applied_intent(&selection, &resolved);
    let desired = resolved.files;

    if let Some(tracker) = tracker {
        tracker.set_total(desired.len());
        tracker.set_count(0);
        if !policy_from_object.modpack_name.is_empty() {
            tracker.set_title(format!("Syncing {}", policy_from_object.modpack_name).into());
        }
    }

    let curseforge = policy_from_object.curseforge_fingerprints();
    let mut objects = BTreeSet::new();
    for file in desired.values() {
        objects.insert(file.sha1.clone());
    }
    for sha1 in &objects {
        check_cancelled(modal_action)?;
        acquire_object_holepunch(
            http,
            authorization.as_deref(),
            storage,
            sha1,
            platform_client,
            runtime,
            curseforge.get(sha1).copied(),
        )?;
        if let Some(tracker) = tracker {
            tracker.add_count(1);
        }
    }

    let applied_sync = commit_native_pack(
        storage,
        &head,
        &head_bytes,
        &journal_bytes,
        manifest,
        &policy_from_object,
        &applied,
        &desired,
    )?;

    Ok(HolepunchOutcome {
        modpack_id,
        generation: applied_sync.generation,
        loader_version: (!policy_from_object.loader_version.is_empty())
            .then(|| Arc::from(policy_from_object.loader_version.as_str())),
        am_version,
        mc_version: (!policy_from_object.mc_version.is_empty())
            .then(|| Arc::from(policy_from_object.mc_version.as_str())),
    })
}

/// Writes a fully acquired generation into AutoModpack's own state: live files, the active
/// projection, the head/journal mirrors, and finally the active-state pointer.
#[allow(clippy::too_many_arguments)]
fn commit_native_pack(
    storage: &NativeStorage,
    head: &HeadDocument,
    head_bytes: &[u8],
    journal_bytes: &[u8],
    manifest: serde_json::Value,
    policy: &Policy,
    applied: &SelectionIntent,
    desired: &BTreeMap<String, PackFile>,
) -> Result<SyncApplied, AutomodpackError> {
    let modpack_id = policy.modpack_id.clone();
    let previous = installed_files(storage);
    apply_tree(&storage.game_dir, storage, desired)?;
    remove_stale_files(&storage.game_dir, desired, &previous);

    storage.write_projection(desired)?;
    storage.write_mirrors(&modpack_id, head_bytes, journal_bytes)?;

    let ownership_ledger = if head.ownership_ledger.is_null() {
        crate::automodpack_state::empty_ownership_ledger(&modpack_id)
    } else {
        head.ownership_ledger.clone()
    };
    let state = ActiveState {
        modpack_id: modpack_id.clone(),
        content_token: normalize_sha1(&head.content_token),
        status: "ACTIVE".into(),
        ownership_ledger,
        manifest: Some(manifest),
        manifest_sha1: normalize_sha1(&head.policy_sha1),
        selected_groups: applied.requested_groups.iter().cloned().collect(),
        selected_categories: applied.requested_categories.iter().cloned().collect(),
        excluded_groups: applied.excluded_groups.iter().cloned().collect(),
        selected_platform: applied.platform.clone(),
        detached: false,
    };
    storage.write_selection(&modpack_id, applied)?;
    storage.write_selected(&modpack_id)?;
    storage.write_active_state(&state)?;

    Ok(SyncApplied {
        generation: head.journal_head,
        am_version: (!policy.automodpack_version.trim().is_empty())
            .then(|| Arc::from(policy.automodpack_version.trim())),
        mc_version: (!policy.mc_version.is_empty()).then(|| Arc::from(policy.mc_version.as_str())),
    })
}

fn fetch_policy_object_holepunch(
    http: &mut crate::holepunch::http::HolepunchHttp,
    authorization: Option<&str>,
    storage: &NativeStorage,
    head: &HeadDocument,
) -> Result<Vec<u8>, AutomodpackError> {
    let hash = normalize_sha1(&head.policy_sha1);
    if !is_sha1(&hash) {
        return Err(AutomodpackError::InvalidDocument(HEAD, "the policy hash is invalid".into()));
    }
    if storage.object_matches(&hash) {
        return Ok(std::fs::read(storage.object_path(&hash))?);
    }
    let url = format!("/{OBJECTS}/{hash}");
    let mut headers: Vec<(&str, &str)> = Vec::new();
    if let Some(authorization) = authorization {
        headers.push(("Authorization", authorization));
    }
    let response = http.get(&url, &headers)?;
    if response.status != 200 {
        return Err(AutomodpackError::Status(
            StatusCode::from_u16(response.status).unwrap_or(StatusCode::BAD_GATEWAY),
            url.into(),
        ));
    }
    storage.store_object(&hash, &response.body)?;
    Ok(response.body)
}

#[allow(clippy::too_many_arguments)]
fn acquire_object_holepunch(
    http: &mut crate::holepunch::http::HolepunchHttp,
    authorization: Option<&str>,
    storage: &NativeStorage,
    sha1: &str,
    platform_client: &reqwest::Client,
    runtime: &tokio::runtime::Handle,
    curseforge_fingerprint: Option<u32>,
) -> Result<(), AutomodpackError> {
    let hash = normalize_sha1(sha1);
    if storage.object_matches(&hash) {
        return Ok(());
    }

    let staging_dir = storage.data_root.join(STAGING_DIR);
    std::fs::create_dir_all(&staging_dir)?;
    let temp_path = staging_dir.join(format!("{hash}.part"));
    let url = format!("/{OBJECTS}/{hash}");
    let mut headers: Vec<(&str, &str)> = Vec::new();
    if let Some(authorization) = authorization {
        headers.push(("Authorization", authorization));
    }

    let response = http.get(&url, &headers)?;
    match response.status {
        200 => std::fs::write(&temp_path, &response.body)?,
        404 => {
            let downloaded = runtime.block_on(download_from_modrinth(platform_client, &hash, &temp_path))?
                || runtime.block_on(download_from_curseforge(platform_client, curseforge_fingerprint, &temp_path))?;
            if !downloaded {
                return Err(AutomodpackError::MissingObject(hash.as_str().into()));
            }
        },
        status => {
            return Err(AutomodpackError::Status(
                StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
                url.into(),
            ));
        },
    }

    let bytes = std::fs::read(&temp_path)?;
    if sha1_of(&bytes) != hash {
        let _ = std::fs::remove_file(&temp_path);
        return Err(AutomodpackError::WrongHash(hash.into()));
    }
    let final_path = storage.object_path(&hash);
    if let Some(parent) = final_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(&temp_path, &final_path)?;
    Ok(())
}

fn check_cancelled(modal_action: Option<&ModalAction>) -> Result<(), AutomodpackError> {
    match modal_action {
        Some(action) if action.has_requested_cancel() => Err(AutomodpackError::Cancelled),
        _ => Ok(()),
    }
}

/// The flat target of the installed generation, from the active pointer's own manifest and
/// selection. Empty when no native install exists.
fn installed_files(storage: &NativeStorage) -> BTreeMap<String, PackFile> {
    if let Some(files) = storage.read_active_state().and_then(|state| {
        let policy = state.manifest()?;
        policy.resolve(&state.selection()).ok().map(|resolved| resolved.files)
    }) {
        return files;
    }
    // One-time migration: the old launcher state is read (never written) so files it
    // installed that the native selection no longer wants can be cleaned up.
    legacy_launcher_files(&storage.game_dir).unwrap_or_default()
}

#[derive(Default, Deserialize)]
struct LegacyLauncherState {
    #[serde(default)]
    generation: u64,
    #[serde(default)]
    modpack_name: Option<String>,
    #[serde(default)]
    files: BTreeMap<String, LegacyLauncherFile>,
    #[serde(default)]
    groups: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
struct LegacyLauncherFile {
    sha1: String,
    #[serde(default)]
    size: u64,
}

fn legacy_launcher_files(game_dir: &Path) -> Option<BTreeMap<String, PackFile>> {
    let bytes = std::fs::read(game_dir.join(".automodpack").join("launcher-state.json")).ok()?;
    let state: LegacyLauncherState = serde_json::from_slice(&bytes).ok()?;
    Some(
        state
            .files
            .into_iter()
            .filter(|(path, file)| SafePath::new(path).is_some() && is_sha1(&file.sha1))
            .map(|(path, file)| {
                (
                    path,
                    PackFile {
                        sha1: normalize_sha1(&file.sha1),
                        size: file.size,
                        editable: false,
                    },
                )
            })
            .collect(),
    )
}

/// Whether the active pointer, its mirrors, the policy object and the projection all describe
/// this exact head. Returns the projected files when they do.
fn current_native_target(
    storage: &NativeStorage,
    head: &HeadDocument,
    policy: &Policy,
) -> Option<BTreeMap<String, PackFile>> {
    let active = storage.read_active_state()?;
    if active.modpack_id != policy.modpack_id
        || normalize_sha1(&active.content_token) != normalize_sha1(&head.content_token)
        || normalize_sha1(&active.manifest_sha1) != normalize_sha1(&head.policy_sha1)
    {
        return None;
    }
    let resolved = policy.resolve(&active.selection()).ok()?;
    if !storage.projection_matches(&resolved.files) {
        return None;
    }

    let head_mirror = storage.read_head_mirror(&policy.modpack_id)?;
    let mirrored: HeadDocument = serde_json::from_slice(&head_mirror).ok()?;
    if normalize_sha1(&mirrored.content_token) != normalize_sha1(&head.content_token)
        || normalize_sha1(&mirrored.policy_sha1) != normalize_sha1(&head.policy_sha1)
    {
        return None;
    }
    let journal = storage.read_journal_mirror(&policy.modpack_id)?;
    let entries = parse_journal(&journal).ok()?;
    if head.journal_head != 0 {
        let entry = entries.iter().find(|entry| entry.seq == head.journal_head)?;
        if normalize_sha1(&entry.content_token) != normalize_sha1(&head.content_token)
            || normalize_sha1(&entry.policy_sha1) != normalize_sha1(&head.policy_sha1)
        {
            return None;
        }
    }
    storage.object_matches(&head.policy_sha1).then_some(resolved.files)
}

/// One server-defined group of files the last sync installed.
pub(crate) struct SyncedGroup {
    pub name: Arc<str>,
    pub files: Vec<(Arc<str>, [u8; 20], u64)>,
}

/// What the last sync installed, for the content list to present as modpack rows.
pub(crate) struct SyncedModpack {
    pub generation: u64,
    pub groups: Vec<SyncedGroup>,
}

pub(crate) fn synced_modpack(game_dir: &Path) -> Option<SyncedModpack> {
    let storage = NativeStorage::client_paths(game_dir);
    native_synced_modpack(&storage).or_else(|| legacy_synced_modpack(game_dir))
}

fn native_synced_modpack(storage: &NativeStorage) -> Option<SyncedModpack> {
    let active = storage.read_active_state()?;
    let policy = active.manifest()?;
    let resolved = policy.resolve(&active.selection()).ok()?;

    let generation = storage
        .read_journal_mirror(&active.modpack_id)
        .and_then(|bytes| parse_journal(&bytes).ok())
        .and_then(|entries| entries.last().map(|entry| entry.seq))
        .or_else(|| {
            storage
                .read_head_mirror(&active.modpack_id)
                .and_then(|bytes| serde_json::from_slice::<HeadDocument>(&bytes).ok())
                .map(|head| head.journal_head)
        })
        .unwrap_or(0);

    let mut groups = Vec::new();
    for category_groups in policy.categories.values() {
        for (group_id, group) in category_groups {
            if !resolved.groups.contains(group_id) {
                continue;
            }
            let files: Vec<_> = group
                .files
                .iter()
                .filter_map(|(path, file)| {
                    resolved.files.get(path)?;
                    let mut hash = [0u8; 20];
                    hex::decode_to_slice(normalize_sha1(&file.sha1), &mut hash).ok()?;
                    Some((Arc::from(path.as_str()), hash, file.size.get()))
                })
                .collect();
            if files.is_empty() {
                continue;
            }
            let mode = if group.required {
                "required"
            } else if group.default_selected {
                "recommended"
            } else {
                "optional"
            };
            let display = if group.display_name.trim().is_empty() {
                group_id.clone()
            } else {
                group.display_name.trim().to_owned()
            };
            groups.push(SyncedGroup {
                name: format!("{display} ({mode})").into(),
                files,
            });
        }
    }

    if groups.is_empty() {
        let files: Vec<_> = resolved
            .files
            .iter()
            .filter_map(|(path, file)| {
                let mut hash = [0u8; 20];
                hex::decode_to_slice(&file.sha1, &mut hash).ok()?;
                Some((Arc::from(path.as_str()), hash, file.size))
            })
            .collect();
        if files.is_empty() {
            return None;
        }
        groups.push(SyncedGroup {
            name: if policy.modpack_name.is_empty() {
                "AutoModpack".into()
            } else {
                policy.modpack_name.as_str().into()
            },
            files,
        });
    }

    Some(SyncedModpack { generation, groups })
}

/// The pre-native launcher state, read only so an instance that has not synced since the
/// migration still shows its modpack row. Never written.
fn legacy_synced_modpack(game_dir: &Path) -> Option<SyncedModpack> {
    let bytes = std::fs::read(game_dir.join(".automodpack").join("launcher-state.json")).ok()?;
    let state: LegacyLauncherState = serde_json::from_slice(&bytes).ok()?;
    if state.files.is_empty() {
        return None;
    }

    let mut files: BTreeMap<String, (Arc<str>, [u8; 20], u64)> = BTreeMap::new();
    for (path, file) in state.files {
        let mut hash = [0u8; 20];
        if hex::decode_to_slice(&file.sha1, &mut hash).is_err() {
            continue;
        }
        files.insert(path.clone(), (Arc::from(path.as_str()), hash, file.size));
    }
    if files.is_empty() {
        return None;
    }

    let groups = if state.groups.is_empty() {
        vec![SyncedGroup {
            name: state.modpack_name.unwrap_or_else(|| "AutoModpack".to_owned()).into(),
            files: files.into_values().collect(),
        }]
    } else {
        let mut assigned = BTreeSet::new();
        let mut grouped = Vec::new();
        for (name, paths) in state.groups {
            let group_files: Vec<_> = paths
                .iter()
                .filter_map(|path| {
                    let file = files.get(path)?.clone();
                    assigned.insert(path.clone());
                    Some(file)
                })
                .collect();
            if !group_files.is_empty() {
                grouped.push(SyncedGroup {
                    name: name.into(),
                    files: group_files,
                });
            }
        }
        let ungrouped: Vec<_> = files
            .iter()
            .filter(|(path, _)| !assigned.contains(*path))
            .map(|(_, file)| file.clone())
            .collect();
        if !ungrouped.is_empty() {
            grouped.push(SyncedGroup {
                name: "other".into(),
                files: ungrouped,
            });
        }
        grouped
    };

    Some(SyncedModpack {
        generation: state.generation,
        groups,
    })
}

fn parse_journal(bytes: &[u8]) -> Result<Vec<JournalEntry>, AutomodpackError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|err| AutomodpackError::InvalidDocument(JOURNAL, format!("not UTF-8: {err}")))?;
    let mut entries = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let entry: JournalEntry = serde_json::from_str(line)
            .map_err(|err| AutomodpackError::InvalidDocument(JOURNAL, format!("line {}: {err}", index + 1)))?;
        entries.push(entry);
    }
    entries.sort_by_key(|entry| entry.seq);
    Ok(entries)
}

fn build_tree(journal: &[JournalEntry], head: &HeadDocument) -> Result<BTreeMap<String, PackFile>, AutomodpackError> {
    let mut tree = BTreeMap::new();
    if head.journal_head == 0 {
        return Ok(tree);
    }

    let mut found = None;
    for (expected_seq, entry) in (1u64..).zip(journal) {
        if entry.seq != expected_seq {
            return Err(AutomodpackError::InvalidDocument(
                JOURNAL,
                format!("expected entry {expected_seq}, found {}", entry.seq),
            ));
        }

        for change in &entry.changes {
            match &change.to_sha1 {
                Some(sha1) => {
                    let sha1 = sha1.to_ascii_lowercase();
                    if !is_sha1(&sha1) {
                        return Err(AutomodpackError::InvalidDocument(
                            JOURNAL,
                            format!("invalid object hash {sha1:?}"),
                        ));
                    }
                    tree.insert(
                        change.path.clone(),
                        PackFile {
                            sha1,
                            size: change.to_size.max(0) as u64,
                            editable: false,
                        },
                    );
                },
                None => {
                    tree.remove(&change.path);
                },
            }
        }
        if entry.seq == head.journal_head {
            found = Some(entry);
            break;
        }
    }

    let Some(entry) = found else {
        return Err(AutomodpackError::InvalidDocument(
            JOURNAL,
            format!("no entry for head generation {}", head.journal_head),
        ));
    };

    if !head.content_token.is_empty() && !entry.content_token.is_empty() && head.content_token != entry.content_token {
        return Err(AutomodpackError::InvalidDocument(
            JOURNAL,
            "the journal's content token does not match the head document".into(),
        ));
    }
    if !head.policy_sha1.is_empty() && !entry.policy_sha1.is_empty() && head.policy_sha1 != entry.policy_sha1 {
        return Err(AutomodpackError::InvalidDocument(
            JOURNAL,
            "the journal's policy hash does not match the head document".into(),
        ));
    }

    Ok(tree)
}

fn warn_about_version_mismatch(backend: &BackendState, id: InstanceID, policy: &Policy) {
    let (minecraft_version, loader) = {
        let instance_state = backend.instance_state.read();
        let Some(instance) = instance_state.instances.get(id) else {
            return;
        };
        let configuration = instance.configuration.get_ref();
        (configuration.minecraft_version, configuration.loader)
    };

    // A mismatch is often intentional (a pack can support several versions), so this warns
    // instead of blocking the launch.
    if !policy.mc_version.is_empty() && policy.mc_version != minecraft_version.as_str() {
        backend.send.send_warning(format!(
            "AutoModpack server targets Minecraft {}, but this instance is {minecraft_version}",
            policy.mc_version
        ));
    }
    if !policy.loader.is_empty() && !policy.loader.eq_ignore_ascii_case(loader.pretty_name()) {
        backend.send.send_warning(format!(
            "AutoModpack server targets {}, but this instance is {}",
            policy.loader,
            loader.pretty_name()
        ));
    }
}

/// Whether a path from the pack belongs in a game folder. AutoModpack's own files,
/// logs, saves and screenshots are never synced.
fn is_managed_path(path: &str) -> bool {
    let first = path.split('/').next().unwrap_or(path).to_ascii_lowercase();
    if matches!(first.as_str(), "automodpack" | ".automodpack" | "logs" | "saves" | "screenshots") {
        return false;
    }
    if path.eq_ignore_ascii_case("mods/automodpack-generated.jar") {
        return false;
    }
    if path.starts_with("mods/") {
        let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
        if name.starts_with("automodpack") && name.ends_with(".jar") {
            return false;
        }
    }
    true
}

fn is_valid_live_path(path: &str) -> bool {
    let first = path.split('/').next().unwrap_or(path).to_ascii_lowercase();
    if matches!(first.as_str(), "mods" | "config" | "shaderpacks" | "resourcepacks") {
        return path.contains('/');
    }
    true
}

fn select_automodpack_version<'a>(
    versions: &'a [ModrinthProjectVersion],
    loader: ModrinthLoader,
    minecraft_version: &str,
    server_version: Option<&str>,
    server_mc_version: Option<&str>,
) -> Option<(&'a ModrinthProjectVersion, &'a schema::modrinth::ModrinthFile)> {
    let mut versions: Vec<&ModrinthProjectVersion> = versions
        .iter()
        .filter(|version| {
            version.loaders.as_ref().is_some_and(|loaders| loaders.contains(&loader))
                && (server_version.is_some()
                    || version
                        .game_versions
                        .as_ref()
                        .is_some_and(|versions| versions.iter().any(|version| version.as_str() == minecraft_version)))
                && server_version.is_none_or(|server| version.version_number.as_deref() == Some(server))
        })
        .collect();
    versions.sort_by(|left, right| right.date_published.cmp(&left.date_published));
    if let Some(server_mc_version) = server_mc_version {
        versions.sort_by_key(|version| {
            !version
                .game_versions
                .as_ref()
                .is_some_and(|versions| versions.iter().any(|version| version.as_str() == server_mc_version))
        });
    }
    versions.into_iter().find_map(|version| {
        let file = version.files.iter().find(|file| file.primary).or_else(|| version.files.first())?;
        Some((version, file))
    })
}

fn remove_other_automodpack_jars(mods_dir: &Path, keep: &str) {
    let Ok(entries) = std::fs::read_dir(mods_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let lowercase = name.to_ascii_lowercase();
        if lowercase.eq_ignore_ascii_case(keep)
            || lowercase == "automodpack-generated.jar"
            || !lowercase.starts_with("automodpack-")
            || !lowercase.ends_with(".jar")
        {
            continue;
        }
        let _ = std::fs::remove_file(entry.path());
    }
}

#[allow(clippy::too_many_arguments)]
async fn acquire_objects(
    connection: &Connection,
    platform_client: &reqwest::Client,
    endpoint: &ServerEndpoint,
    storage: &NativeStorage,
    desired: &BTreeMap<String, PackFile>,
    curseforge_fingerprints: &BTreeMap<String, u32>,
    modal_action: Option<&ModalAction>,
    tracker: Option<&ProgressTracker>,
) -> Result<(), AutomodpackError> {
    let mut sizes: BTreeMap<&str, u64> = BTreeMap::new();
    for file in desired.values() {
        sizes.entry(file.sha1.as_str()).or_insert(file.size);
    }
    for (sha1, size) in sizes {
        check_cancelled(modal_action)?;
        acquire_object(
            connection,
            platform_client,
            endpoint,
            storage,
            sha1,
            size,
            curseforge_fingerprints.get(sha1).copied(),
        )
        .await?;
        if let Some(tracker) = tracker {
            tracker.add_count(1);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn acquire_object(
    connection: &Connection,
    platform_client: &reqwest::Client,
    endpoint: &ServerEndpoint,
    storage: &NativeStorage,
    sha1: &str,
    size: u64,
    curseforge_fingerprint: Option<u32>,
) -> Result<(), AutomodpackError> {
    let hash = normalize_sha1(sha1);
    if storage.object_matches(&hash) {
        return Ok(());
    }

    let staging_dir = storage.data_root.join(STAGING_DIR);
    std::fs::create_dir_all(&staging_dir)?;
    let temp_path = staging_dir.join(format!("{hash}.part"));
    let mut existing = std::fs::metadata(&temp_path).map(|meta| meta.len()).unwrap_or(0);
    if existing > size {
        let _ = std::fs::remove_file(&temp_path);
        existing = 0;
    }

    let url = format!("{}/{OBJECTS}/{hash}", endpoint.base_url);
    let mut request = connection.client.get(&url);
    if existing > 0 {
        request = request.header(header::RANGE, format!("bytes={existing}-"));
    }

    let response = request.send().await?;
    match response.status() {
        StatusCode::OK | StatusCode::PARTIAL_CONTENT => {
            let append = response.status() == StatusCode::PARTIAL_CONTENT && existing > 0;
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .append(append)
                .truncate(!append)
                .open(&temp_path)?;
            let mut response = response;
            while let Some(chunk) = response.chunk().await? {
                file.write_all(&chunk)?;
            }
            file.flush()?;
            file.sync_all()?;
        },
        StatusCode::RANGE_NOT_SATISFIABLE => {
            // The partial file may already be complete.
        },
        StatusCode::NOT_FOUND => {
            let downloaded = download_from_modrinth(platform_client, &hash, &temp_path).await?
                || download_from_curseforge(platform_client, curseforge_fingerprint, &temp_path).await?;
            if !downloaded {
                return Err(AutomodpackError::MissingObject(hash.as_str().into()));
            }
        },
        status => return Err(AutomodpackError::Status(status, url.into())),
    }

    let bytes = std::fs::read(&temp_path)?;
    if sha1_of(&bytes) != hash {
        let _ = std::fs::remove_file(&temp_path);
        return Err(AutomodpackError::WrongHash(hash.into()));
    }

    let final_path = storage.object_path(&hash);
    if let Some(parent) = final_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(&temp_path, &final_path)?;
    Ok(())
}

async fn fetch_policy_object(
    connection: &Connection,
    endpoint: &ServerEndpoint,
    storage: &NativeStorage,
    head: &HeadDocument,
) -> Result<Vec<u8>, AutomodpackError> {
    let hash = normalize_sha1(&head.policy_sha1);
    if !is_sha1(&hash) {
        return Err(AutomodpackError::InvalidDocument(HEAD, "the policy hash is invalid".into()));
    }
    if storage.object_matches(&hash) {
        return Ok(std::fs::read(storage.object_path(&hash))?);
    }
    let url = format!("{}/{OBJECTS}/{hash}", endpoint.base_url);
    let response = connection.client.get(&url).send().await?;
    let status = response.status();
    if !status.is_success() {
        return Err(AutomodpackError::Status(status, url.into()));
    }
    let bytes = response.bytes().await?.to_vec();
    storage.store_object(&hash, &bytes)?;
    Ok(bytes)
}

async fn download_from_modrinth(
    client: &reqwest::Client,
    sha1: &str,
    destination: &Path,
) -> Result<bool, AutomodpackError> {
    let url = format!("https://api.modrinth.com/v2/version_file/{sha1}?algorithm=sha1");
    let response = client.get(&url).send().await?;
    if !response.status().is_success() {
        return Ok(false);
    }

    let json: serde_json::Value = response.json().await?;
    let Some(files) = json.get("files").and_then(|files| files.as_array()) else {
        return Ok(false);
    };
    for file in files {
        if file.pointer("/hashes/sha1").and_then(|hash| hash.as_str()) != Some(sha1) {
            continue;
        }
        let Some(url) = file.get("url").and_then(|url| url.as_str()) else {
            continue;
        };
        let bytes = client.get(url).send().await?.bytes().await?;
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(destination, &bytes)?;
        return Ok(true);
    }

    Ok(false)
}

async fn download_from_curseforge(
    client: &reqwest::Client,
    fingerprint: Option<u32>,
    destination: &Path,
) -> Result<bool, AutomodpackError> {
    let Some(fingerprint) = fingerprint else {
        return Ok(false);
    };

    let response = client
        .post("https://api.curseforge.com/v1/fingerprint")
        .header("x-api-key", schema::curseforge::CURSEFORGE_API_KEY)
        .json(&serde_json::json!({ "fingerprints": [fingerprint] }))
        .send()
        .await?;
    if !response.status().is_success() {
        return Ok(false);
    }

    let json: serde_json::Value = response.json().await?;
    let Some(matches) = json.pointer("/data/exactMatches").and_then(|matches| matches.as_array()) else {
        return Ok(false);
    };

    for entry in matches {
        let file = &entry["file"];
        let url = file
            .get("downloadUrl")
            .and_then(|url| url.as_str())
            .map(|url| url.to_owned())
            .or_else(|| {
                let id = file.get("id")?.as_u64()?;
                let name = file.get("fileName")?.as_str()?;
                Some(format!("https://edge.forgecdn.net/files/{}/{}/{}", id / 1000, id % 1000, name))
            });
        let Some(url) = url else {
            continue;
        };

        let bytes = client.get(&url).send().await?.bytes().await?;
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(destination, &bytes)?;
        return Ok(true);
    }

    Ok(false)
}

fn apply_tree(
    game_dir: &Path,
    storage: &NativeStorage,
    desired: &BTreeMap<String, PackFile>,
) -> Result<(), AutomodpackError> {
    for (path, file) in desired {
        // The projection keeps every manifest file; the live game folder keeps only what the
        // mod itself would place there.
        if !is_managed_path(path) {
            continue;
        }
        if !is_valid_live_path(path) {
            log::warn!("AutoModpack: skipping invalid path {path:?}");
            continue;
        }
        if SafePath::new(path).is_none() {
            log::warn!("AutoModpack: skipping unsafe path {path:?}");
            continue;
        }

        let target = game_dir.join(path);
        if target.exists() {
            if std::fs::symlink_metadata(&target)
                .map(|meta| meta.file_type().is_symlink())
                .unwrap_or(false)
            {
                let _ = std::fs::remove_file(&target);
            } else if target.is_file() && file_matches_sha1(&target, &file.sha1)? {
                continue;
            } else if target.is_dir() {
                return Err(AutomodpackError::InvalidPath(path.as_str().into()));
            } else {
                let _ = std::fs::remove_file(&target);
            }
        }

        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let object = storage.object_path(&file.sha1);
        if !object.is_file() {
            return Err(AutomodpackError::MissingObject(file.sha1.as_str().into()));
        }
        if file.editable || std::fs::hard_link(&object, &target).is_err() {
            std::fs::copy(&object, &target)?;
        }
    }

    Ok(())
}

fn remove_stale_files(game_dir: &Path, desired: &BTreeMap<String, PackFile>, previous: &BTreeMap<String, PackFile>) {
    for (path, file) in previous {
        if desired.contains_key(path) {
            continue;
        }
        if !is_managed_path(path) {
            continue;
        }
        let target = game_dir.join(path);
        let Ok(metadata) = std::fs::symlink_metadata(&target) else {
            continue;
        };
        if !metadata.file_type().is_file() {
            continue;
        }
        if file_matches_sha1(&target, &file.sha1).unwrap_or(false) {
            let _ = std::fs::remove_file(&target);
            remove_empty_parents(&target, game_dir);
        }
    }
}

fn remove_empty_parents(file: &Path, stop_at: &Path) {
    let mut current = file.parent();
    while let Some(dir) = current {
        if dir == stop_at || !dir.starts_with(stop_at) {
            break;
        }
        match std::fs::remove_dir(dir) {
            Ok(()) => current = dir.parent(),
            Err(_) => break,
        }
    }
}

fn http_origin(endpoint: &ServerEndpoint) -> String {
    let port = if endpoint.explicit_port && endpoint.port != 443 {
        endpoint.port
    } else {
        25565
    };
    format_address(&endpoint.host, port)
}

fn write_connection(
    storage: &NativeStorage,
    modpack_id: &str,
    origin: &str,
    endpoint: &str,
    mode: &str,
    secret: Option<&str>,
    timestamp: Option<i64>,
) -> Result<(), AutomodpackError> {
    let mut record = storage.read_connection(modpack_id).unwrap_or_default();
    let mut approved_origins = record
        .connection
        .as_ref()
        .map(|connection| connection.approved_origins.clone())
        .unwrap_or_default();
    if !approved_origins.iter().any(|approved| approved == origin) {
        approved_origins.push(origin.to_owned());
    }
    record.connection = Some(ConnectionInfo {
        origin: origin.to_owned(),
        endpoint: endpoint.to_owned(),
        connection_mode: mode.to_owned(),
        approved_origins,
    });
    if let Some(secret) = secret {
        let timestamp = timestamp.unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_secs() as i64)
                .unwrap_or(0)
        });
        record.secrets.insert(
            origin.to_owned(),
            Secret {
                secret: secret.to_owned(),
                timestamp,
            },
        );
    }
    storage.write_connection(modpack_id, &record)
}

fn file_matches_sha1(path: &Path, expected: &str) -> Result<bool, AutomodpackError> {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => {
            let hash = crate::fs::get_sha1_hash(path)?;
            Ok(hex::encode(hash).eq_ignore_ascii_case(expected))
        },
        Ok(_) => Ok(false),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bare_host_with_default_port() {
        let endpoint = parse_server_address("example.com").unwrap();
        assert_eq!(&*endpoint.address, "example.com");
        assert_eq!(&*endpoint.base_url, "https://example.com:443");
        assert_eq!(endpoint.port, 443);
        assert!(!endpoint.explicit_port);
        assert!(endpoint.pinned_fingerprint.is_none());
    }

    #[test]
    fn parses_host_port_and_path() {
        let endpoint = parse_server_address("https://example.com:25565/pack/").unwrap();
        assert_eq!(&*endpoint.address, "example.com:25565/pack");
        assert_eq!(&*endpoint.base_url, "https://example.com:25565/pack");
    }

    #[test]
    fn parses_and_normalizes_pinned_fingerprint() {
        let pin = "AB:CD".to_owned() + &"0".repeat(60);
        let endpoint = parse_server_address(&format!("example.com:25565#amp1={pin}")).unwrap();
        assert_eq!(&*endpoint.address, "example.com:25565");
        assert_eq!(
            endpoint.pinned_fingerprint.as_deref(),
            Some("abcd000000000000000000000000000000000000000000000000000000000000")
        );
    }

    #[test]
    fn rejects_short_fingerprint() {
        assert!(parse_server_address("example.com#amp1=abcd").is_err());
    }

    #[test]
    fn replays_journal_up_to_head() {
        let aa = "a".repeat(40);
        let bb = "b".repeat(40);
        let cc = "c".repeat(40);
        let journal = parse_journal(
            format!(
                r#"{{"seq":1,"contentToken":"t1","changes":[{{"path":"mods/a.jar","fromSize":0,"toSha1":"{aa}","toSize":10}}]}}
{{"seq":2,"contentToken":"t2","changes":[{{"path":"mods/a.jar","fromSha1":"{aa}","fromSize":10,"toSha1":"{bb}","toSize":20}},{{"path":"config/x.json","fromSize":0,"toSha1":"{cc}","toSize":5}}]}}
{{"seq":3,"contentToken":"t3","changes":[{{"path":"config/x.json","fromSha1":"{cc}","fromSize":5}}]}}"#
            )
            .as_bytes(),
        )
        .unwrap();

        let head = HeadDocument {
            journal_head: 2,
            content_token: "t2".into(),
            ..Default::default()
        };
        let tree = build_tree(&journal, &head).unwrap();

        assert_eq!(tree.len(), 2);
        assert_eq!(tree["mods/a.jar"].sha1, bb);
        assert_eq!(tree["mods/a.jar"].size, 20);
        assert_eq!(tree["config/x.json"].sha1, cc);
    }

    #[test]
    fn rejects_journal_without_head_entry() {
        let journal = parse_journal(br#"{"seq":1,"changes":[]}"#).unwrap();
        let head = HeadDocument {
            journal_head: 2,
            ..Default::default()
        };
        assert!(build_tree(&journal, &head).is_err());
    }

    #[test]
    fn collects_curseforge_fingerprints_from_policy() {
        let policy: Policy = serde_json::from_str(
            r#"{"categories":{"mods":{"base":{"files":{"mods/a.jar":{"sha1":"AA","murmur":"-123"},"mods/b.jar":{"sha1":"bb"}}}}}}"#,
        )
        .unwrap();
        let fingerprints = policy.curseforge_fingerprints();
        assert_eq!(fingerprints.get("aa"), Some(&(-123i64 as u32)));
        assert!(!fingerprints.contains_key("bb"));
    }

    #[test]
    fn filters_reserved_and_self_paths() {
        assert!(!is_managed_path("automodpack/config.json"));
        assert!(!is_managed_path("logs/latest.log"));
        assert!(!is_managed_path("saves/world/level.dat"));
        assert!(!is_managed_path("screenshots/a.png"));
        assert!(!is_managed_path("mods/automodpack-generated.jar"));
        assert!(!is_managed_path("mods/automodpack-fabric-5.0.0.jar"));
        assert!(is_managed_path("mods/sodium.jar"));
        assert!(is_managed_path("config/foo.toml"));
    }

    fn modrinth_version(json: &str) -> ModrinthProjectVersion {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn selects_the_servers_exact_automodpack_build() {
        let versions = vec![
            modrinth_version(
                r#"{"id":"old","project_id":"p","game_versions":["1.21.1"],"loaders":["fabric","forge","neoforge"],"version_number":"5.0.0-rc.7","date_published":"2025-01-01","files":[{"hashes":{"sha1":"aa"},"url":"https://old","filename":"automodpack-5.0.0-rc.7.jar","primary":true,"size":1}]}"#,
            ),
            modrinth_version(
                r#"{"id":"new","project_id":"p","game_versions":["1.21.1"],"loaders":["fabric","forge","neoforge"],"version_number":"5.0.0-rc.10","date_published":"2026-01-01","files":[{"hashes":{"sha1":"bb"},"url":"https://new","filename":"automodpack-5.0.0-rc.10.jar","primary":true,"size":1}]}"#,
            ),
            modrinth_version(
                r#"{"id":"other-mc","project_id":"p","game_versions":["1.20.1"],"loaders":["fabric"],"version_number":"9.0.0","date_published":"2027-01-01","files":[{"hashes":{"sha1":"cc"},"url":"https://other","filename":"automodpack-9.jar","primary":true,"size":1}]}"#,
            ),
        ];
        // The exact build the server runs wins even though a newer one exists.
        let (version, file) =
            select_automodpack_version(&versions, ModrinthLoader::Fabric, "1.21.1", Some("5.0.0-rc.7"), None).unwrap();
        assert_eq!(version.version_number.as_deref(), Some("5.0.0-rc.7"));
        assert_eq!(file.filename.as_ref(), "automodpack-5.0.0-rc.7.jar");
        // Without an advertised version, the newest compatible build is the fallback.
        let (version, _) = select_automodpack_version(&versions, ModrinthLoader::Fabric, "1.21.1", None, None).unwrap();
        assert_eq!(version.version_number.as_deref(), Some("5.0.0-rc.10"));
        // A server version this loader/Minecraft combination never published is not silently replaced.
        assert!(select_automodpack_version(&versions, ModrinthLoader::Fabric, "1.21.1", Some("6.0.0"), None).is_none());
        assert!(select_automodpack_version(&versions, ModrinthLoader::Fabric, "1.20.2", None, None).is_none());
    }
}
