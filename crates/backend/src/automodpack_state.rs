//! AutoModpack's own client state, written where the mod reads it.
//!
//! The launcher used to keep its sync bookkeeping in `.automodpack/launcher-state.json`. The
//! AutoModpack mod knows nothing about that file, so joining a server with the mod installed
//! always looked like a fresh install and re-downloaded the pack. This module mirrors the state
//! layout of AutoModpack 5 (`automodpack/client/` plus the shared data root) so an instance the
//! launcher synced is already "installed" from the mod's point of view.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use crate::automodpack_client::AutomodpackError;

pub(crate) const CLIENT_DIR: &str = "automodpack/client";
pub(crate) const CLIENT_ACTIVE_DIR: &str = "automodpack/client/active";
pub(crate) const CLIENT_HISTORY_DIR: &str = "automodpack/client/history";
pub(crate) const CLIENT_ACTIVE_STATE_FILE: &str = "automodpack/client/active-state.json";
pub(crate) const CLIENT_SELECTED_FILE: &str = "automodpack/client/selected.json";
pub(crate) const CLIENT_SELECTION_FILE: &str = "automodpack/client/selections.json";
pub(crate) const CLIENT_DATA_DIR: &str = "automodpack/client/data";
pub(crate) const DATA_ROOT_ENV: &str = "AUTOMODPACK_DATA_ROOT";

/// The platform-independent identity of one file in a pack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PackFile {
    pub sha1: String,
    pub size: u64,
    pub editable: bool,
}

/// A modpack id is exactly seven lowercase letters or digits.
pub(crate) fn is_valid_modpack_id(value: &str) -> bool {
    value.len() == 7 && value.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
}

pub(crate) fn is_sha1(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn normalize_sha1(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

pub(crate) fn sha1_of(bytes: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// The canonical logical path form: forward slashes, relative, no `.`/`..` components.
pub(crate) fn normalize_logical_path(path: &str) -> Option<String> {
    if path.contains('\0') {
        return None;
    }
    let replaced = path.replace('\\', "/");
    let trimmed = replaced.trim_start_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() >= 2 && trimmed.as_bytes()[1] == b':' && trimmed.as_bytes()[0].is_ascii_alphabetic() {
        return None;
    }
    let mut parts = Vec::new();
    for part in trimmed.split('/') {
        match part {
            "" | "." => {},
            ".." => return None,
            other => parts.push(other),
        }
    }
    if parts.is_empty() { None } else { Some(parts.join("/")) }
}

/// The platform id AutoModpack detects, or `None` on an unknown system.
pub(crate) fn current_platform() -> Option<&'static str> {
    if cfg!(target_os = "windows") {
        Some("windows")
    } else if cfg!(target_os = "macos") {
        Some("macos")
    } else if cfg!(target_os = "linux") {
        Some("linux")
    } else {
        None
    }
}

/// Resolves the shared data root exactly like `DataRootResolver`: an explicit override wins,
/// the platform root is used only when it can hard-link with the instance, otherwise the
/// instance keeps its own copy under `automodpack/client/data`.
#[derive(Clone)]
pub(crate) struct NativeStorage {
    pub game_dir: PathBuf,
    pub client_dir: PathBuf,
    pub data_root: PathBuf,
}

impl NativeStorage {
    /// Client-side paths only, without probing or creating a data root. Used by read-only views
    /// of the installed state.
    pub(crate) fn client_paths(game_dir: &Path) -> Self {
        Self {
            game_dir: game_dir.to_path_buf(),
            client_dir: game_dir.join(CLIENT_DIR),
            data_root: game_dir.join(CLIENT_DATA_DIR),
        }
    }

    pub(crate) fn resolve(game_dir: &Path) -> Result<Self, AutomodpackError> {
        std::fs::create_dir_all(game_dir)?;
        let game_dir = game_dir.canonicalize()?;
        let automodpack_dir = game_dir.join("automodpack");
        std::fs::create_dir_all(&automodpack_dir)?;
        let automodpack_meta = std::fs::symlink_metadata(&automodpack_dir)?;
        if automodpack_meta.file_type().is_symlink() || !automodpack_meta.is_dir() {
            return Err(AutomodpackError::Io(std::io::Error::other(
                "the automodpack directory is not a regular directory",
            )));
        }
        if automodpack_dir.canonicalize()?.parent() != Some(game_dir.as_path()) {
            return Err(AutomodpackError::Io(std::io::Error::other(
                "the automodpack directory resolves outside the game directory",
            )));
        }

        let data_root = match std::env::var_os(DATA_ROOT_ENV).filter(|value| !value.is_empty()) {
            Some(configured) => {
                let configured = PathBuf::from(configured);
                let configured = if configured.is_absolute() {
                    configured
                } else {
                    game_dir.join(configured)
                };
                normalize_path(&configured)
            },
            None => {
                let platform_root = platform_data_root();
                if can_hard_link(&platform_root, &automodpack_dir) {
                    platform_root
                } else {
                    game_dir.join(CLIENT_DATA_DIR)
                }
            },
        };
        probe_data_root(&data_root)?;

        Ok(Self {
            client_dir: game_dir.join(CLIENT_DIR),
            game_dir,
            data_root,
        })
    }

    pub(crate) fn objects_dir(&self) -> PathBuf {
        self.data_root.join("objects")
    }

    /// Git-style `objects/<aa>/<rest-of-sha1>`.
    pub(crate) fn object_path(&self, sha1: &str) -> PathBuf {
        let hash = normalize_sha1(sha1);
        self.objects_dir().join(&hash[..2]).join(&hash[2..])
    }

    pub(crate) fn packs_dir(&self) -> PathBuf {
        self.data_root.join("packs")
    }

    pub(crate) fn connection_file(&self, modpack_id: &str) -> PathBuf {
        self.packs_dir().join(modpack_id).join("connection.json")
    }

    /// AutoModpack's certificate trust store, shared by every instance using this data root.
    pub(crate) fn known_hosts_file(&self) -> PathBuf {
        self.data_root.join("known-hosts.json")
    }

    /// Records an exact certificate pin for `origin` (formatted `host:port`) under the
    /// AutoModpack reason vocabulary (`TOFU`, `ADDRESS_PIN`, `SEED`).
    ///
    /// The pin is mirrored into the instance-local data root because a sandboxed game sees a
    /// different platform data root and can fail to hard-link into it, in which case the mod
    /// falls back to the instance-local store. Writing both keeps the launcher's view and the
    /// game's view in agreement.
    pub(crate) fn trust_origin(&self, origin: &str, fingerprint: &str, reason: &str) -> Result<(), AutomodpackError> {
        let fingerprint = normalize_cert_fingerprint(fingerprint).ok_or_else(|| {
            AutomodpackError::InvalidFingerprint("a fingerprint must be 64 hexadecimal characters".into())
        })?;
        trust_origin_in_data_root(&self.data_root, origin, &fingerprint, reason)?;
        let local_root = NativeStorage::client_paths(&self.game_dir).data_root;
        if local_root != self.data_root {
            trust_origin_in_data_root(&local_root, origin, &fingerprint, reason)?;
        }
        Ok(())
    }

    pub(crate) fn trusted_origin(&self, origin: &str) -> Option<String> {
        trusted_origin_in_data_root(&self.data_root, origin).or_else(|| {
            let local_root = NativeStorage::client_paths(&self.game_dir).data_root;
            (local_root != self.data_root)
                .then(|| trusted_origin_in_data_root(&local_root, origin))
                .flatten()
        })
    }

    pub(crate) fn history_dir(&self, modpack_id: &str) -> PathBuf {
        self.game_dir.join(CLIENT_HISTORY_DIR).join(modpack_id)
    }

    pub(crate) fn head_mirror(&self, modpack_id: &str) -> PathBuf {
        self.history_dir(modpack_id).join("head.json")
    }

    pub(crate) fn journal_mirror(&self, modpack_id: &str) -> PathBuf {
        self.history_dir(modpack_id).join("journal.jsonl")
    }

    pub(crate) fn active_dir(&self) -> PathBuf {
        self.game_dir.join(CLIENT_ACTIVE_DIR)
    }

    pub(crate) fn active_state_file(&self) -> PathBuf {
        self.game_dir.join(CLIENT_ACTIVE_STATE_FILE)
    }

    pub(crate) fn selected_file(&self) -> PathBuf {
        self.game_dir.join(CLIENT_SELECTED_FILE)
    }

    pub(crate) fn selection_file(&self) -> PathBuf {
        self.game_dir.join(CLIENT_SELECTION_FILE)
    }

    /// Stores one verified content-addressed object.
    pub(crate) fn store_object(&self, sha1: &str, bytes: &[u8]) -> Result<(), AutomodpackError> {
        let hash = normalize_sha1(sha1);
        if !is_sha1(&hash) {
            return Err(AutomodpackError::InvalidPath(hash.into()));
        }
        if sha1_of(bytes) != hash {
            return Err(AutomodpackError::WrongHash(hash.into()));
        }
        let path = self.object_path(&hash);
        if let Ok(metadata) = std::fs::metadata(&path)
            && metadata.is_file()
            && metadata.len() == bytes.len() as u64
        {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temp = path.with_extension("part");
        std::fs::write(&temp, bytes)?;
        std::fs::rename(&temp, &path)?;
        Ok(())
    }

    pub(crate) fn object_matches(&self, sha1: &str) -> bool {
        let hash = normalize_sha1(sha1);
        if !is_sha1(&hash) {
            return false;
        }
        let path = self.object_path(&hash);
        match std::fs::read(&path) {
            Ok(bytes) => sha1_of(&bytes) == hash,
            Err(_) => false,
        }
    }

    pub(crate) fn read_active_state(&self) -> Option<ActiveState> {
        let bytes = std::fs::read(self.active_state_file()).ok()?;
        let state: ActiveState = serde_json::from_slice(&bytes).ok()?;
        state.validate().ok()?;
        Some(state)
    }

    pub(crate) fn write_active_state(&self, state: &ActiveState) -> Result<(), AutomodpackError> {
        state
            .validate()
            .map_err(|err| AutomodpackError::InvalidDocument("active-state.json", err))?;
        let bytes = serde_json::to_vec_pretty(state)
            .map_err(|err| AutomodpackError::InvalidDocument("active-state.json", err.to_string()))?;
        if let Some(parent) = self.active_state_file().parent() {
            std::fs::create_dir_all(parent)?;
        }
        crate::fs::write_safe(&self.active_state_file(), &bytes)?;
        Ok(())
    }

    pub(crate) fn write_selected(&self, modpack_id: &str) -> Result<(), AutomodpackError> {
        if !is_valid_modpack_id(modpack_id) {
            return Err(AutomodpackError::InvalidPath(modpack_id.into()));
        }
        let bytes = serde_json::to_vec_pretty(&SelectedModpack {
            modpack_id: modpack_id.to_owned(),
        })
        .map_err(|err| AutomodpackError::InvalidDocument("selected.json", err.to_string()))?;
        if let Some(parent) = self.selected_file().parent() {
            std::fs::create_dir_all(parent)?;
        }
        crate::fs::write_safe(&self.selected_file(), &bytes)?;
        Ok(())
    }

    pub(crate) fn read_selection(&self, modpack_id: &str) -> Option<SelectionIntent> {
        let bytes = std::fs::read(self.selection_file()).ok()?;
        let store: SelectionStore = serde_json::from_slice(&bytes).ok()?;
        if store.do_not_change_it != 1 {
            return None;
        }
        let selection = store.selections.get(modpack_id)?;
        Some(SelectionIntent {
            requested_groups: selection.requested_groups.clone(),
            requested_categories: selection.requested_categories.clone(),
            excluded_groups: selection.excluded_groups.clone(),
            platform: selection.platform.clone(),
        })
    }

    pub(crate) fn write_selection(&self, modpack_id: &str, intent: &SelectionIntent) -> Result<(), AutomodpackError> {
        if !is_valid_modpack_id(modpack_id) {
            return Err(AutomodpackError::InvalidPath(modpack_id.into()));
        }
        let mut store = std::fs::read(self.selection_file())
            .ok()
            .and_then(|bytes| serde_json::from_slice::<SelectionStore>(&bytes).ok())
            .filter(|store| store.do_not_change_it == 1)
            .unwrap_or_default();
        store.selections.insert(
            modpack_id.to_owned(),
            StoredSelection {
                requested_groups: intent.requested_groups.clone(),
                requested_categories: intent.requested_categories.clone(),
                excluded_groups: intent.excluded_groups.clone(),
                platform: intent.platform.clone(),
            },
        );
        let bytes = serde_json::to_vec_pretty(&store)
            .map_err(|err| AutomodpackError::InvalidDocument("selections.json", err.to_string()))?;
        if let Some(parent) = self.selection_file().parent() {
            std::fs::create_dir_all(parent)?;
        }
        crate::fs::write_safe(&self.selection_file(), &bytes)?;
        Ok(())
    }

    pub(crate) fn write_connection(&self, modpack_id: &str, record: &ConnectionRecord) -> Result<(), AutomodpackError> {
        if !is_valid_modpack_id(modpack_id) {
            return Err(AutomodpackError::InvalidPath(modpack_id.into()));
        }
        let path = self.connection_file(modpack_id);
        let bytes = serde_json::to_vec_pretty(record)
            .map_err(|err| AutomodpackError::InvalidDocument("connection.json", err.to_string()))?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        crate::fs::write_safe(&path, &bytes)?;
        Ok(())
    }

    pub(crate) fn read_connection(&self, modpack_id: &str) -> Option<ConnectionRecord> {
        let bytes = std::fs::read(self.connection_file(modpack_id)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// Writes the server's head and journal bytes unchanged into the per-pack mirrors.
    pub(crate) fn write_mirrors(&self, modpack_id: &str, head: &[u8], journal: &[u8]) -> Result<(), AutomodpackError> {
        let directory = self.history_dir(modpack_id);
        std::fs::create_dir_all(&directory)?;
        crate::fs::write_safe(&self.head_mirror(modpack_id), head)?;
        crate::fs::write_safe(&self.journal_mirror(modpack_id), journal)?;
        Ok(())
    }

    pub(crate) fn read_head_mirror(&self, modpack_id: &str) -> Option<Vec<u8>> {
        std::fs::read(self.head_mirror(modpack_id)).ok()
    }

    pub(crate) fn read_journal_mirror(&self, modpack_id: &str) -> Option<Vec<u8>> {
        std::fs::read(self.journal_mirror(modpack_id)).ok()
    }

    /// Whether `active/` holds exactly the manifest files, with native update-check semantics:
    /// an extra file is an update, editable files only need to be regular files, everything
    /// else must match size and SHA-1.
    pub(crate) fn projection_matches(&self, files: &BTreeMap<String, PackFile>) -> bool {
        let active = self.active_dir();
        if !active.is_dir() {
            return false;
        }
        let mut observed = BTreeSet::new();
        if !collect_projection_files(&active, &active, &mut observed) {
            return false;
        }
        if observed.len() != files.len() {
            return false;
        }
        for (path, file) in files {
            if !observed.contains(path) {
                return false;
            }
            let target = active.join(path);
            let Ok(metadata) = std::fs::metadata(&target) else {
                return false;
            };
            if !metadata.is_file() {
                return false;
            }
            if file.editable {
                continue;
            }
            if metadata.len() != file.size {
                return false;
            }
            match crate::fs::get_sha1_hash(&target) {
                Ok(hash) => {
                    if hex::encode(hash) != normalize_sha1(&file.sha1) {
                        return false;
                    }
                },
                Err(_) => return false,
            }
        }
        true
    }

    /// Replaces `active/` with a projection of the given manifest files, hard-linking from the
    /// object store where possible. The swap goes through a sibling directory so a crash leaves
    /// either the old or the new projection, never a half-written one.
    pub(crate) fn write_projection(&self, files: &BTreeMap<String, PackFile>) -> Result<(), AutomodpackError> {
        let active = self.active_dir();
        let parent = active.parent().ok_or_else(|| AutomodpackError::InvalidPath(CLIENT_ACTIVE_DIR.into()))?;
        std::fs::create_dir_all(parent)?;
        let staging = parent.join("active.staging");
        let backup = parent.join("active.backup");
        remove_dir_all_if_exists(&staging)?;
        remove_dir_all_if_exists(&backup)?;
        std::fs::create_dir_all(&staging)?;

        for (path, file) in files {
            let Some(relative) = normalize_logical_path(path) else {
                return Err(AutomodpackError::InvalidPath(path.as_str().into()));
            };
            let object = self.object_path(&file.sha1);
            if !object.is_file() {
                remove_dir_all_if_exists(&staging)?;
                return Err(AutomodpackError::MissingObject(file.sha1.as_str().into()));
            }
            let target = staging.join(&relative);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            if file.editable || std::fs::hard_link(&object, &target).is_err() {
                std::fs::copy(&object, &target)?;
            }
        }

        if active.exists() {
            std::fs::rename(&active, &backup)?;
        }
        match std::fs::rename(&staging, &active) {
            Ok(()) => {
                remove_dir_all_if_exists(&backup)?;
                Ok(())
            },
            Err(err) => {
                let _ = std::fs::rename(&backup, &active);
                let _ = remove_dir_all_if_exists(&staging);
                Err(err.into())
            },
        }
    }
}

fn known_hosts_path(data_root: &Path) -> PathBuf {
    data_root.join("known-hosts.json")
}

fn trust_origin_in_data_root(
    data_root: &Path,
    origin: &str,
    fingerprint: &str,
    reason: &str,
) -> Result<(), AutomodpackError> {
    if trusted_origin_in_data_root(data_root, origin).as_deref() == Some(fingerprint) {
        return Ok(());
    }
    let file = known_hosts_path(data_root);
    let mut known_hosts = std::fs::read(&file)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<KnownHosts>(&bytes).ok())
        .unwrap_or_default();
    known_hosts.hosts.insert(
        origin.to_owned(),
        TrustEntryValue::Object(TrustEntry {
            fingerprint: fingerprint.to_owned(),
            reason: reason.to_owned(),
        }),
    );
    let bytes = serde_json::to_vec_pretty(&known_hosts)
        .map_err(|err| AutomodpackError::InvalidDocument("known-hosts.json", err.to_string()))?;
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::fs::write_safe(&file, &bytes)?;
    Ok(())
}

fn trusted_origin_in_data_root(data_root: &Path, origin: &str) -> Option<String> {
    let known_hosts: KnownHosts =
        serde_json::from_slice(&std::fs::read(known_hosts_path(data_root)).ok()?).ok()?;
    known_hosts.hosts.get(origin).map(TrustEntryValue::fingerprint).map(str::to_owned)
}

fn collect_projection_files(root: &Path, current: &Path, files: &mut BTreeSet<String>) -> bool {
    let Ok(entries) = std::fs::read_dir(current) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            return false;
        };
        if metadata.file_type().is_symlink() {
            return false;
        }
        if metadata.is_dir() {
            if !collect_projection_files(root, &path, files) {
                return false;
            }
        } else if metadata.is_file() {
            let Ok(relative) = path.strip_prefix(root) else {
                return false;
            };
            let Some(relative) = normalize_logical_path(&relative.to_string_lossy()) else {
                return false;
            };
            files.insert(relative);
        } else {
            return false;
        }
    }
    true
}

fn remove_dir_all_if_exists(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {},
            std::path::Component::ParentDir => {
                normalized.pop();
            },
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn platform_data_root() -> PathBuf {
    if cfg!(target_os = "windows") {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(local).join("automodpack").join("data");
        }
    } else if cfg!(target_os = "macos") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("automodpack")
                .join("data");
        }
    } else if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(xdg).join("automodpack").join("data");
    } else if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".local").join("share").join("automodpack").join("data");
    }
    std::env::temp_dir().join("automodpack").join("data")
}

fn probe_data_root(path: &Path) -> Result<(), AutomodpackError> {
    if let Ok(metadata) = std::fs::symlink_metadata(path)
        && metadata.file_type().is_symlink()
    {
        return Err(AutomodpackError::Io(std::io::Error::other(
            "the AutoModpack data root is a symbolic link",
        )));
    }
    std::fs::create_dir_all(path)?;
    if !std::fs::symlink_metadata(path)?.is_dir() {
        return Err(AutomodpackError::Io(std::io::Error::other(
            "the AutoModpack data root is not a directory",
        )));
    }
    let probe = path.join(".write-probe");
    std::fs::write(&probe, b"AutoModpack\n")?;
    std::fs::remove_file(&probe)?;
    Ok(())
}

fn can_hard_link(first: &Path, second: &Path) -> bool {
    if std::fs::create_dir_all(first).is_err() || std::fs::create_dir_all(second).is_err() {
        return false;
    }
    let source = first.join(format!(".hardlink-probe-{}", std::process::id()));
    let target = second.join(format!(".hardlink-probe-{}", std::process::id()));
    let _ = std::fs::remove_file(&source);
    let _ = std::fs::remove_file(&target);
    let result = std::fs::write(&source, b"probe").is_ok() && std::fs::hard_link(&source, &target).is_ok();
    let _ = std::fs::remove_file(&source);
    let _ = std::fs::remove_file(&target);
    result
}

// ---------------------------------------------------------------------------------------------
// Policy document and group selection
// ---------------------------------------------------------------------------------------------

/// The server's policy document (head `policy` / the object at `policySha1`).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Policy {
    #[serde(default)]
    pub modpack_id: String,
    #[serde(default)]
    pub modpack_name: String,
    #[serde(default)]
    pub automodpack_version: String,
    #[serde(default)]
    pub loader: String,
    #[serde(default)]
    pub loader_version: String,
    #[serde(default)]
    pub mc_version: String,
    #[serde(default)]
    pub categories: BTreeMap<String, BTreeMap<String, PolicyGroup>>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct PolicyGroup {
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub default_selected: bool,
    #[serde(default)]
    pub breaks_with: BTreeSet<String>,
    #[serde(default)]
    pub requires: BTreeSet<String>,
    #[serde(default)]
    pub compatible_platforms: BTreeSet<String>,
    #[serde(default)]
    pub files: BTreeMap<String, PolicyFile>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct PolicyFile {
    #[serde(default)]
    pub size: SizeValue,
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub editable: bool,
    #[serde(default)]
    pub sha1: String,
    #[serde(default)]
    pub murmur: Option<String>,
}

/// Gson reads the manifest `size` as a string, but tolerate a plain number too.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(untagged)]
pub(crate) enum SizeValue {
    #[default]
    Missing,
    Text(String),
    Number(u64),
}

impl SizeValue {
    pub(crate) fn get(&self) -> u64 {
        match self {
            Self::Missing => 0,
            Self::Text(value) => value.parse().unwrap_or(0),
            Self::Number(value) => *value,
        }
    }
}

/// The player's declared group choice, mirroring `SelectionIntent`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SelectionIntent {
    pub requested_groups: BTreeSet<String>,
    pub requested_categories: BTreeSet<String>,
    pub excluded_groups: BTreeSet<String>,
    pub platform: Option<String>,
}

/// The groups a choice resolves to and the files they install.
#[derive(Clone, Debug, Default)]
pub(crate) struct ResolvedSelection {
    pub groups: BTreeSet<String>,
    pub files: BTreeMap<String, PackFile>,
}

impl Policy {
    /// Group id -> group, in the policy's category order.
    pub(crate) fn groups(&self) -> BTreeMap<String, &PolicyGroup> {
        let mut groups = BTreeMap::new();
        for category in self.categories.values() {
            for (id, group) in category {
                groups.insert(id.clone(), group);
            }
        }
        groups
    }

    pub(crate) fn group_category(&self) -> BTreeMap<String, String> {
        let mut categories = BTreeMap::new();
        for (category, groups) in &self.categories {
            for id in groups.keys() {
                categories.insert(id.clone(), category.clone());
            }
        }
        categories
    }

    /// Every file of the manifest, independent of the player's selection. AutoModpack's
    /// content token covers this whole tree.
    pub(crate) fn all_files(&self) -> BTreeMap<String, PackFile> {
        let mut files: BTreeMap<String, PackFile> = BTreeMap::new();
        for group in self.groups().values() {
            for (path, file) in &group.files {
                if let Some(relative) = normalize_logical_path(path) {
                    files.insert(
                        relative,
                        PackFile {
                            sha1: normalize_sha1(&file.sha1),
                            size: file.size.get(),
                            editable: file.editable,
                        },
                    );
                }
            }
        }
        files
    }

    /// AutoModpack's default intent: recommended groups arrive preselected; required ones are
    /// forced by resolution itself.
    pub(crate) fn default_intent(&self) -> SelectionIntent {
        let requested_groups = self
            .groups()
            .into_iter()
            .filter(|(_, group)| group.default_selected && !group.required)
            .map(|(id, _)| id)
            .collect();
        SelectionIntent {
            platform: current_platform().map(str::to_owned),
            ..Default::default()
        }
        .with_groups(requested_groups)
    }

    /// Resolves a choice the way `GroupSelectionResolver` does: required groups, explicit
    /// groups/categories, dependency closure, platform compatibility, exclusions, and finally
    /// conflict removal (preferring required groups and the first requested one).
    pub(crate) fn resolve(&self, intent: &SelectionIntent) -> Result<ResolvedSelection, String> {
        let groups = self.groups();
        let categories = self.group_category();
        let platform: Option<&str> = match intent.platform.as_deref().filter(|platform| !platform.is_empty()) {
            Some(platform) => Some(platform),
            None => current_platform(),
        };
        let supports = |group: &PolicyGroup| {
            group.compatible_platforms.is_empty()
                || platform.is_some_and(|platform| group.compatible_platforms.contains(platform))
        };

        let mut selected = BTreeSet::new();
        for (id, group) in &groups {
            if group.required && supports(group) {
                selected.insert(id.clone());
            }
        }
        for category in &intent.requested_categories {
            for (id, group) in &groups {
                if categories.get(id) == Some(category) && supports(group) && !group.required {
                    selected.insert(id.clone());
                }
            }
        }
        for id in &intent.requested_groups {
            if let Some(group) = groups.get(id)
                && supports(group)
                && !intent.excluded_groups.contains(id)
            {
                selected.insert(id.clone());
            }
        }
        selected.retain(|id| !intent.excluded_groups.contains(id));

        // Dependency closure: a selected group pulls in its `requires` when compatible.
        loop {
            let mut added = false;
            let current: Vec<String> = selected.iter().cloned().collect();
            for id in current {
                let Some(group) = groups.get(&id) else { continue };
                for dependency in &group.requires {
                    if intent.excluded_groups.contains(dependency) {
                        continue;
                    }
                    let Some(target) = groups.get(dependency) else { continue };
                    if supports(target) && selected.insert(dependency.clone()) {
                        added = true;
                    }
                }
            }
            if !added {
                break;
            }
        }

        // Conflicts: keep required groups; otherwise keep the earlier id and drop the later one.
        let mut removed = true;
        while removed {
            removed = false;
            let ids: Vec<String> = selected.iter().cloned().collect();
            'outer: for (index, first) in ids.iter().enumerate() {
                let Some(first_group) = groups.get(first) else { continue };
                for second in ids.iter().skip(index + 1) {
                    let Some(second_group) = groups.get(second) else {
                        continue;
                    };
                    let conflict = first_group.breaks_with.contains(second) || second_group.breaks_with.contains(first);
                    if !conflict {
                        continue;
                    }
                    let drop = if second_group.required && !first_group.required {
                        first
                    } else {
                        second
                    };
                    selected.remove(drop);
                    removed = true;
                    break 'outer;
                }
            }
        }

        let mut files: BTreeMap<String, PackFile> = BTreeMap::new();
        for id in &selected {
            let Some(group) = groups.get(id) else { continue };
            for (path, file) in &group.files {
                let Some(relative) = normalize_logical_path(path) else {
                    return Err(format!("invalid path in group {id}: {path}"));
                };
                let entry = PackFile {
                    sha1: normalize_sha1(&file.sha1),
                    size: file.size.get(),
                    editable: file.editable,
                };
                if !is_sha1(&entry.sha1) {
                    return Err(format!("invalid hash in group {id}: {path}"));
                }
                if let Some(previous) = files.get(&relative) {
                    if previous.sha1 != entry.sha1 || previous.size != entry.size || previous.editable != entry.editable
                    {
                        return Err(format!("selected groups produce conflicting path: {relative}"));
                    }
                } else {
                    files.insert(relative, entry);
                }
            }
        }

        Ok(ResolvedSelection {
            groups: selected,
            files,
        })
    }

    /// SHA-1 -> CurseForge fingerprint, for finding a pack file the server does not host.
    pub(crate) fn curseforge_fingerprints(&self) -> BTreeMap<String, u32> {
        let mut fingerprints = BTreeMap::new();
        for group in self.groups().values() {
            for file in group.files.values() {
                let Some(murmur) = &file.murmur else { continue };
                if let Ok(fingerprint) = murmur.parse::<i64>() {
                    fingerprints.insert(normalize_sha1(&file.sha1), fingerprint as u32);
                }
            }
        }
        fingerprints
    }

    /// The intent to persist for a resolved selection: every selected group is an explicit
    /// request, which keeps a later strict resolution (what the mod performs on read) exact.
    pub(crate) fn applied_intent(&self, intent: &SelectionIntent, resolved: &ResolvedSelection) -> SelectionIntent {
        SelectionIntent {
            requested_groups: resolved.groups.clone(),
            requested_categories: BTreeSet::new(),
            excluded_groups: BTreeSet::new(),
            platform: intent.platform.clone().or_else(|| current_platform().map(str::to_owned)),
        }
    }
}

impl SelectionIntent {
    fn with_groups(mut self, groups: BTreeSet<String>) -> Self {
        self.requested_groups = groups;
        self
    }
}

// ---------------------------------------------------------------------------------------------
// Durable documents
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ActiveState {
    pub modpack_id: String,
    pub content_token: String,
    pub status: String,
    pub ownership_ledger: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest: Option<serde_json::Value>,
    #[serde(default)]
    pub manifest_sha1: String,
    #[serde(default)]
    pub selected_groups: Vec<String>,
    #[serde(default)]
    pub selected_categories: Vec<String>,
    #[serde(default)]
    pub excluded_groups: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_platform: Option<String>,
    #[serde(default)]
    pub detached: bool,
}

impl ActiveState {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if !is_valid_modpack_id(&self.modpack_id) {
            return Err("Client active state identity is invalid".into());
        }
        if !is_sha1(&self.content_token) || self.status != "ACTIVE" {
            return Err("Client active state identity is invalid".into());
        }
        let ledger_id = self.ownership_ledger.get("modpackId").and_then(|value| value.as_str());
        if ledger_id != Some(self.modpack_id.as_str()) {
            return Err("Client active state and its ledger belong to different modpacks".into());
        }
        if let Some(manifest) = &self.manifest {
            let policy: Policy = serde_json::from_value(manifest.clone()).map_err(|err| err.to_string())?;
            let token = content_token(&policy.all_files());
            if token != normalize_sha1(&self.content_token) {
                return Err("Client active state carries a manifest that is not its own generation".into());
            }
        }
        Ok(())
    }

    pub(crate) fn selection(&self) -> SelectionIntent {
        SelectionIntent {
            requested_groups: self.selected_groups.iter().cloned().collect(),
            requested_categories: self.selected_categories.iter().cloned().collect(),
            excluded_groups: self.excluded_groups.iter().cloned().collect(),
            platform: self.selected_platform.clone(),
        }
    }

    pub(crate) fn manifest(&self) -> Option<Policy> {
        self.manifest.as_ref().and_then(|value| serde_json::from_value(value.clone()).ok())
    }
}

/// AutoModpack's content token: SHA-1 over the canonical encoding of the selected file tree.
pub(crate) fn content_token(files: &BTreeMap<String, PackFile>) -> String {
    let mut encoder = CanonicalEncoder::new("automodpack-content-v1");
    encoder.integer(files.len() as i32);
    for (path, file) in files {
        encoder.string(path);
        encoder.string(&normalize_sha1(&file.sha1));
        encoder.long_value(file.size as i64);
    }
    hex::encode(encoder.finish())
}

/// An empty ownership ledger with the digest AutoModpack computes for it. Used only when a
/// server head omits the ledger entirely.
pub(crate) fn empty_ownership_ledger(modpack_id: &str) -> serde_json::Value {
    let mut encoder = CanonicalEncoder::new("automodpack-ownership-ledger-v1");
    encoder.string(modpack_id);
    encoder.integer(0);
    serde_json::json!({
        "modpackId": modpack_id,
        "entries": [],
        "digest": hex::encode(encoder.finish()),
    })
}

struct CanonicalEncoder {
    bytes: Vec<u8>,
}

impl CanonicalEncoder {
    fn new(domain: &str) -> Self {
        let mut encoder = Self { bytes: Vec::new() };
        encoder.string(domain);
        encoder
    }

    fn string(&mut self, value: &str) {
        self.bytes.push(1);
        self.integer(value.len() as i32);
        self.bytes.extend_from_slice(value.as_bytes());
    }

    fn integer(&mut self, value: i32) {
        self.bytes.extend_from_slice(&value.to_be_bytes());
    }

    fn long_value(&mut self, value: i64) {
        self.bytes.extend_from_slice(&value.to_be_bytes());
    }

    fn finish(self) -> Vec<u8> {
        let mut hasher = Sha1::new();
        hasher.update(&self.bytes);
        hasher.finalize().to_vec()
    }
}

/// Writes a minimal native install for tests: an active pointer carrying `manifest`, a
/// selection, and a one-entry journal mirror.
#[cfg(test)]
pub(crate) fn write_test_pack(game_dir: &Path, manifest: serde_json::Value, selected_groups: &[&str]) {
    let policy: Policy = serde_json::from_value(manifest.clone()).expect("test manifest");
    let modpack_id = policy.modpack_id.clone();
    let content_token = content_token(&policy.all_files());
    let manifest_sha1 = "e".repeat(40);
    let storage = NativeStorage::client_paths(game_dir);
    std::fs::create_dir_all(storage.history_dir(&modpack_id)).expect("history");
    std::fs::write(
        storage.journal_mirror(&modpack_id),
        format!(
            "{{\"seq\":5,\"contentToken\":\"{content_token}\",\"policySha1\":\"{manifest_sha1}\",\"changes\":[]}}\n"
        ),
    )
    .expect("journal mirror");
    std::fs::write(
        storage.head_mirror(&modpack_id),
        serde_json::to_vec(&serde_json::json!({
            "contentToken": content_token,
            "policySha1": manifest_sha1,
            "journalHead": 5,
        }))
        .expect("head mirror"),
    )
    .expect("head mirror");
    let state = serde_json::json!({
        "modpackId": modpack_id,
        "contentToken": content_token,
        "status": "ACTIVE",
        "ownershipLedger": empty_ownership_ledger(&policy.modpack_id),
        "manifest": manifest,
        "manifestSha1": manifest_sha1,
        "selectedGroups": selected_groups,
        "selectedCategories": [],
        "excludedGroups": [],
        "selectedPlatform": current_platform(),
    });
    std::fs::create_dir_all(storage.active_state_file().parent().unwrap()).expect("client dir");
    std::fs::write(storage.active_state_file(), serde_json::to_vec_pretty(&state).expect("active state"))
        .expect("active state");
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SelectedModpack {
    modpack_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SelectionStore {
    #[serde(rename = "DO_NOT_CHANGE_IT")]
    do_not_change_it: i32,
    selections: BTreeMap<String, StoredSelection>,
}

impl Default for SelectionStore {
    fn default() -> Self {
        Self {
            do_not_change_it: 1,
            selections: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredSelection {
    #[serde(default)]
    requested_groups: BTreeSet<String>,
    #[serde(default)]
    requested_categories: BTreeSet<String>,
    #[serde(default)]
    excluded_groups: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    platform: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct ConnectionRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<ConnectionInfo>,
    #[serde(default)]
    pub secrets: BTreeMap<String, Secret>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConnectionInfo {
    pub origin: String,
    pub endpoint: String,
    pub connection_mode: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approved_origins: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Secret {
    pub secret: String,
    pub timestamp: i64,
}

/// `ConnectionJsons.KnownHostsFields`: the exact certificate pins AutoModpack consults
/// before it lets its TLS client trust a server.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct KnownHosts {
    #[serde(default)]
    hosts: BTreeMap<String, TrustEntryValue>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
enum TrustEntryValue {
    Object(TrustEntry),
    Primitive(String),
}

impl TrustEntryValue {
    fn fingerprint(&self) -> &str {
        match self {
            Self::Object(entry) => &entry.fingerprint,
            Self::Primitive(fingerprint) => fingerprint,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct TrustEntry {
    fingerprint: String,
    #[serde(default = "default_trust_reason")]
    reason: String,
}

fn default_trust_reason() -> String {
    "TOFU".to_owned()
}

/// `NetUtils.normalizeFingerprint`: lowercase hex without separators.
pub(crate) fn normalize_cert_fingerprint(value: &str) -> Option<String> {
    let normalized = value.replace(':', "").trim().to_ascii_lowercase();
    (normalized.len() == 64 && normalized.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(normalized)
}

/// Formats `host:port` the way `AddressHelpers.formatAddress` does: normalized host,
/// IPv6 bracketed.
pub(crate) fn format_address(host: &str, port: u16) -> String {
    let host = host.trim().trim_end_matches('.');
    let host = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host)
        .to_ascii_lowercase();
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(json: &str) -> Policy {
        let value: serde_json::Value = serde_json::from_str(json).unwrap();
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn object_paths_are_sharded() {
        let storage = NativeStorage {
            game_dir: PathBuf::from("/game"),
            client_dir: PathBuf::from("/game/automodpack/client"),
            data_root: PathBuf::from("/data"),
        };
        let hash = "abcdef0123456789abcdef0123456789abcdef01";
        assert_eq!(
            storage.object_path(hash),
            PathBuf::from("/data/objects/ab/cdef0123456789abcdef0123456789abcdef01")
        );
    }

    #[test]
    fn validates_modpack_ids_and_paths() {
        assert!(is_valid_modpack_id("abc1234"));
        assert!(!is_valid_modpack_id("ABC1234"));
        assert!(!is_valid_modpack_id("abc123"));
        assert_eq!(normalize_logical_path("mods\\a.jar").as_deref(), Some("mods/a.jar"));
        assert_eq!(normalize_logical_path("./config//x.json").as_deref(), Some("config/x.json"));
        assert!(normalize_logical_path("../escape").is_none());
        assert!(normalize_logical_path("/absolute").as_deref() == Some("absolute"));
        assert!(normalize_logical_path("C:/windows").is_none());
    }

    #[test]
    fn default_selection_takes_required_and_recommended() {
        let policy = policy(
            r#"{"modpackId":"abc1234","modpackName":"Pack","categories":{"base":{"required":{"required":true,"files":{"mods/r.jar":{"sha1":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size":"1","type":"mod"}}},"recommended":{"defaultSelected":true,"files":{"mods/a.jar":{"sha1":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","size":"2","type":"mod"}}},"optional":{"files":{"mods/o.jar":{"sha1":"cccccccccccccccccccccccccccccccccccccccc","size":"3","type":"mod"}}}}}}"#,
        );
        let intent = policy.default_intent();
        let resolved = policy.resolve(&intent).unwrap();
        assert!(resolved.files.contains_key("mods/r.jar"));
        assert!(resolved.files.contains_key("mods/a.jar"));
        assert!(!resolved.files.contains_key("mods/o.jar"));
    }

    #[test]
    fn selection_pulls_dependencies_and_drops_conflicts() {
        let policy = policy(
            r#"{"modpackId":"abc1234","categories":{"base":{"a":{"defaultSelected":true,"requires":["dep"],"breaksWith":["b"],"files":{"mods/a.jar":{"sha1":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size":"1","type":"mod"}}},"b":{"defaultSelected":true,"files":{"mods/b.jar":{"sha1":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","size":"2","type":"mod"}}},"dep":{"files":{"mods/d.jar":{"sha1":"dddddddddddddddddddddddddddddddddddddddd","size":"4","type":"mod"}}}}}}"#,
        );
        let intent = policy.default_intent();
        let resolved = policy.resolve(&intent).unwrap();
        assert!(resolved.groups.contains("a"));
        assert!(resolved.groups.contains("dep"));
        assert!(!resolved.groups.contains("b"));
    }

    #[test]
    fn persisted_intent_resolves_to_the_same_tree() {
        let policy = policy(
            r#"{"modpackId":"abc1234","categories":{"base":{"a":{"required":true,"files":{"mods/a.jar":{"sha1":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size":"1","type":"mod"}}},"b":{"defaultSelected":true,"requires":["a"],"files":{"mods/b.jar":{"sha1":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","size":"2","type":"mod"}}}}}}"#,
        );
        let first = policy.resolve(&policy.default_intent()).unwrap();
        let applied = policy.applied_intent(&policy.default_intent(), &first);
        let second = policy.resolve(&applied).unwrap();
        assert_eq!(first.groups, second.groups);
        assert_eq!(first.files, second.files);
    }

    #[test]
    fn content_token_is_stable_and_order_independent() {
        let mut files = BTreeMap::new();
        files.insert(
            "mods/a.jar".to_owned(),
            PackFile {
                sha1: "a".repeat(40),
                size: 10,
                editable: false,
            },
        );
        files.insert(
            "config/x.json".to_owned(),
            PackFile {
                sha1: "b".repeat(40),
                size: 2,
                editable: true,
            },
        );
        let token = content_token(&files);
        assert_eq!(token.len(), 40);
        assert_eq!(token, content_token(&files.clone()));
    }

    #[test]
    fn formats_ipv6_origins() {
        assert_eq!(format_address("example.com", 25565), "example.com:25565");
        assert_eq!(format_address("::1", 25565), "[::1]:25565");
    }

    #[test]
    fn writes_and_reads_the_native_certificate_trust_store() {
        let root = std::env::temp_dir().join(format!("pandora-automodpack-trust-{}", uuid::Uuid::new_v4()));
        let storage = NativeStorage::client_paths(&root);
        let first = "AB:".to_owned() + &"0".repeat(62);
        storage.trust_origin("example.com:25565", &first, "TOFU").unwrap();
        assert_eq!(
            storage.trusted_origin("example.com:25565").as_deref(),
            Some("ab00000000000000000000000000000000000000000000000000000000000000")
        );

        // An existing primitive entry (the adapter's legacy shape) is preserved.
        let legacy = "c".repeat(64);
        std::fs::write(
            storage.known_hosts_file(),
            format!(r#"{{"hosts":{{"legacy.example:25565":"{legacy}"}}}}"#),
        )
        .unwrap();
        storage.trust_origin("other.example:25566", &"d".repeat(64), "ADDRESS_PIN").unwrap();
        assert_eq!(storage.trusted_origin("legacy.example:25565").as_deref(), Some(legacy.as_str()));
        assert_eq!(storage.trusted_origin("other.example:25566").as_deref(), Some("d".repeat(64).as_str()));

        assert!(normalize_cert_fingerprint("not-a-fingerprint").is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mirrors_trust_into_the_instance_local_store_for_sandboxed_games() {
        let root = std::env::temp_dir().join(format!("pandora-automodpack-mirror-{}", uuid::Uuid::new_v4()));
        let game_dir = root.join("instance");
        let shared_root = root.join("shared");
        let storage = NativeStorage {
            game_dir: game_dir.clone(),
            client_dir: game_dir.join(CLIENT_DIR),
            data_root: shared_root.clone(),
        };
        let fingerprint = "a".repeat(64);
        storage.trust_origin("example.com:25565", &fingerprint, "TOFU").unwrap();
        assert_eq!(storage.trusted_origin("example.com:25565").as_deref(), Some(fingerprint.as_str()));
        let local_file = NativeStorage::client_paths(&game_dir).known_hosts_file();
        assert!(local_file.is_file(), "the mod's instance-local trust store must be written");
        assert_eq!(
            trusted_origin_in_data_root(&NativeStorage::client_paths(&game_dir).data_root, "example.com:25565")
                .as_deref(),
            Some(fingerprint.as_str())
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn native_state_round_trips_and_checks_the_projection() {
        let root = std::env::temp_dir().join(format!("pandora-automodpack-state-{}", uuid::Uuid::new_v4()));
        let content = b"hello";
        let hash = sha1_of(content);
        let manifest = serde_json::json!({
            "modpackId": "abc1234",
            "modpackName": "Pack",
            "categories": {"base": {"required": {
                "displayName": "Base",
                "required": true,
                "files": {"mods/a.jar": {
                    "sha1": hash,
                    "size": content.len().to_string(),
                    "type": "mod"
                }}
            }}}
        });
        write_test_pack(&root, manifest, &["required"]);

        let storage = NativeStorage::client_paths(&root);
        let active = storage.read_active_state().expect("active state");
        let policy = active.manifest().expect("manifest");
        let resolved = policy.resolve(&active.selection()).expect("selection");
        assert!(resolved.files.contains_key("mods/a.jar"));

        storage.store_object(&hash, content).expect("store object");
        assert!(!storage.projection_matches(&resolved.files));
        storage.write_projection(&resolved.files).expect("projection");
        assert!(storage.projection_matches(&resolved.files));

        std::fs::write(storage.active_dir().join("mods/extra.jar"), b"extra").unwrap();
        assert!(!storage.projection_matches(&resolved.files));

        let _ = std::fs::remove_dir_all(&root);
    }
}
