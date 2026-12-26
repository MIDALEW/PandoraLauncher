use std::{
    collections::HashSet,
    hash::{DefaultHasher, Hash, Hasher},
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::Context;
use base64::Engine;
use bridge::{
    instance::{
        ContentFolder, ContentSummary, ContentType, ContentUpdateContext, ContentUpdateStatus, InstanceContentID,
        InstanceContentSummary, InstanceID, InstancePlaytime, InstanceServerSummary, InstanceStatus,
        InstanceWorldSummary, ModpackFile, ModpackFilePath, ModpackFileSource,
    },
    keep_alive::KeepAliveHandle,
    message::{BridgeDataLoadState, MessageToFrontend},
    notify_signal::{KeepAliveNotifySignal, KeepAliveNotifySignalHandle},
    safe_path::SafePath,
};
use command::PandoraProcess;
use futures::FutureExt;
use rustc_hash::FxHashSet;
use schema::{
    auxiliary::AuxiliaryContentMeta, instance::InstanceConfiguration, loader::Loader, unique_bytes::UniqueBytes,
};
use serde::{Deserialize, Serialize};
use sha1::Digest;
use strum::IntoEnumIterator;
use thiserror::Error;

use ustr::Ustr;

use crate::{
    BackendState, BackendStateFileWatching, WatchTarget,
    fs::{FolderChanges, IoOrSerializationError},
    id_slab::{GetId, Id},
    launcher_import,
    mod_metadata::{ContentUpdateAction, ContentUpdateKey, ModMetadataManager},
    persistent::Persistent,
    server_list_pinger::{PingResult, ServerListPinger},
};

#[derive(Debug)]
pub struct Instance {
    pub id: InstanceID,
    pub root_path: Arc<Path>,
    pub dot_minecraft_path: Arc<Path>,
    pub server_dat_path: Arc<Path>,
    pub saves_path: Arc<Path>,
    pub name: Ustr,
    pub icon: Option<UniqueBytes>,
    pub configuration: Persistent<InstanceConfiguration>,
    pub stats: Persistent<InstanceStats>,

    pub launch_keepalive: Option<KeepAliveHandle>,
    pub processes: Vec<PandoraProcess>,
    pub closing_processes: Vec<(PandoraProcess, Instant)>,
    session_started_at: Option<Instant>,

    pub worlds_state: BridgeDataLoadState,
    dirty_worlds: FolderChanges,
    pending_worlds_load: Option<KeepAliveNotifySignalHandle>,
    worlds: Option<Arc<[InstanceWorldSummary]>>,

    pub servers_state: BridgeDataLoadState,
    dirty_servers: bool,
    pending_servers_load: Option<KeepAliveNotifySignalHandle>,
    servers: Option<Arc<[InstanceServerSummary]>>,

    content_generation: usize,

    pub content_state: enum_map::EnumMap<ContentFolder, ContentFolderState>,

    /// Set when the instance was renamed while running. `name` already has the new name, and the
    /// folder is renamed to match once it stops, since the game has its folder open by path.
    pub rename_folder_when_stopped: bool,
    /// Set when the instance was deleted while running. It's stopped, then deleted once it has.
    pub delete_when_stopped: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstanceStats {
    pub total_playtime_secs: u64,
    pub session_count: u64,
    #[serde(default)]
    pub last_played_unix_ms: Option<i64>,
}

#[derive(Debug)]
pub struct ContentFolderState {
    pub path: Arc<Path>,
    pub load_state: BridgeDataLoadState,
    dirty_paths: FolderChanges,
    generation: usize,
    pending_load: Option<KeepAliveNotifySignalHandle>,
    pub(crate) summaries: Option<Arc<[InstanceContentSummary]>>,
}

impl ContentFolderState {
    pub fn new(path: Arc<Path>) -> Self {
        Self {
            path,
            load_state: BridgeDataLoadState::default(),
            dirty_paths: FolderChanges::all_dirty(),
            generation: 0,
            pending_load: None,
            summaries: None,
        }
    }
}

impl Id for InstanceID {
    fn get_index(&self) -> usize {
        self.index
    }
}

impl GetId for Instance {
    type Id = InstanceID;

    fn get_id(&self) -> Self::Id {
        self.id
    }
}

#[derive(Error, Debug)]
pub enum InstanceLoadError {
    #[error("Not a directory")]
    NotADirectory,
    #[error("An I/O error occured while trying to read the instance")]
    IoError(#[from] std::io::Error),
    #[error("A serialization error occured while trying to read the instance")]
    SerdeError(#[from] serde_json::Error),
}

impl From<IoOrSerializationError> for InstanceLoadError {
    fn from(value: IoOrSerializationError) -> Self {
        match value {
            IoOrSerializationError::Io(error) => Self::IoError(error),
            IoOrSerializationError::Serialization(error) => Self::SerdeError(error),
        }
    }
}

impl Instance {
    pub fn should_send_notifications(&self) -> bool {
        return self.name != schema::quickplay::INSTANCE_NAME;
    }

    pub fn on_root_renamed(&mut self, backend: &Arc<BackendState>, path: &Path) {
        log::info!("Instance {:?} has been moved to {:?}", self.root_path, path);

        self.name = path.file_name().unwrap().to_string_lossy().into_owned().into();
        self.root_path = path.into();
        // Whatever moved it, the name now matches the folder again
        self.rename_folder_when_stopped = false;
        self.configuration = Persistent::load_or(path.join("info_v1.json").into(), self.configuration.get().clone());
        self.stats = Persistent::load_or(path.join("stats_v1.json").into(), self.stats.get().clone());

        let mut dot_minecraft_path = path.to_owned();
        dot_minecraft_path.push(".minecraft");

        let is_server = self.configuration.get().server.is_some();
        for content_folder in ContentFolder::iter() {
            self.content_state[content_folder].path =
                content_folder_path(&dot_minecraft_path, content_folder, is_server).into();
            self.mark_content_dirty(backend, content_folder, FolderChanges::all_dirty(), true);
        }

        self.server_dat_path = dot_minecraft_path.join("servers.dat").into();
        self.mark_servers_dirty(backend, true);

        self.saves_path = dot_minecraft_path.join("saves").into();
        self.mark_world_dirty(backend, FolderChanges::all_dirty(), true);

        self.dot_minecraft_path = dot_minecraft_path.into();
    }

    pub fn rewatch_directories(&mut self, file_watching: &mut BackendStateFileWatching) {
        let mut watch_dot_minecraft = false;

        if self.servers_state.is_not_unloaded() {
            watch_dot_minecraft = true;
        }

        if self.worlds_state.is_not_unloaded() {
            file_watching.watch_filesystem(self.saves_path.clone(), WatchTarget::InstanceSavesDir { id: self.id });
            watch_dot_minecraft = true;
        }

        for folder in ContentFolder::iter() {
            if self.content_state[folder].load_state.is_not_unloaded() {
                file_watching.watch_filesystem(
                    self.content_state[folder].path.clone(),
                    WatchTarget::InstanceContentDir { id: self.id, folder },
                );
                watch_dot_minecraft = true;
            }
        }

        if watch_dot_minecraft {
            file_watching.watch_filesystem(
                self.dot_minecraft_path.clone(),
                WatchTarget::InstanceDotMinecraftDir { id: self.id },
            );
        }
    }

    pub fn mark_all_dirty(&mut self, backend: &Arc<BackendState>, reload: bool) {
        for content_folder in ContentFolder::iter() {
            self.mark_content_dirty(backend, content_folder, FolderChanges::all_dirty(), reload);
        }
        self.mark_servers_dirty(backend, reload);
        self.mark_world_dirty(backend, FolderChanges::all_dirty(), reload);
    }

    pub fn try_get_content(&self, id: InstanceContentID) -> Option<(&InstanceContentSummary, ContentFolder)> {
        for (folder, state) in &self.content_state {
            if state.generation == id.generation {
                let summaries = state.summaries.as_ref()?;
                let content = summaries.get(id.index)?;
                return Some((content, folder));
            }
        }
        None
    }

    pub async fn load_worlds(backend: Arc<BackendState>, id: InstanceID) -> Option<Arc<[InstanceWorldSummary]>> {
        Self::load_worlds_inner(backend, id).await
    }

    fn load_worlds_inner(
        backend: Arc<BackendState>,
        id: InstanceID,
    ) -> futures::future::BoxFuture<'static, Option<Arc<[InstanceWorldSummary]>>> {
        async move {
            let mut await_pending: Option<KeepAliveNotifySignalHandle> = None;

            let (future, keep_alive) = loop {
                if let Some(pending) = await_pending {
                    pending.await_notification().await;
                }

                let mut guard = backend.instance_state.write();
                let this = guard.instances.get_mut(id)?;

                if let Some(pending) = &this.pending_worlds_load
                    && !pending.is_notified()
                {
                    await_pending = Some(pending.clone());
                    continue;
                }

                let mut file_watching = backend.file_watching.write();
                file_watching.watch_filesystem(
                    this.dot_minecraft_path.clone(),
                    WatchTarget::InstanceDotMinecraftDir { id: this.id },
                );
                file_watching.watch_filesystem(this.saves_path.clone(), WatchTarget::InstanceSavesDir { id: this.id });

                let (all_dirty, dirty_paths) = this.dirty_worlds.take();
                let future = if let Some(last) = &this.worlds
                    && !all_dirty
                {
                    if !dirty_paths.is_empty() {
                        let last = last.clone();
                        tokio::task::spawn_blocking(move || Self::load_worlds_dirty(dirty_paths, last))
                    } else {
                        return Some(last.clone());
                    }
                } else {
                    let saves_path = this.saves_path.clone();
                    tokio::task::spawn_blocking(move || Self::load_worlds_all(&saves_path))
                };

                let keep_alive = KeepAliveNotifySignal::new();
                this.pending_worlds_load = Some(keep_alive.create_handle());
                this.worlds_state.load_started();

                break (future, keep_alive);
            };

            let worlds = future.await.unwrap();

            let mut guard = backend.instance_state.write();
            let this = guard.instances.get_mut(id)?;

            this.worlds = Some(worlds.clone());
            this.worlds_state.load_finished();
            let should_load = this.worlds_state.should_load();
            drop(guard);

            backend.send.send(MessageToFrontend::InstanceWorldsUpdated {
                id,
                worlds: Arc::clone(&worlds),
            });

            let mut file_watching = backend.file_watching.write();
            for summary in worlds.iter() {
                file_watching.watch_filesystem(summary.level_path.clone(), WatchTarget::InstanceWorldDir { id });
            }
            drop(file_watching);

            keep_alive.notify();
            if should_load {
                tokio::task::spawn(Self::load_worlds_inner(backend.clone(), id));
            }
            Some(worlds)
        }
        .boxed()
    }

    fn load_worlds_all(saves_path: &Path) -> Arc<[InstanceWorldSummary]> {
        log::info!("Loading all worlds in {:?}", saves_path);

        let Ok(directory) = std::fs::read_dir(&saves_path) else {
            return [].into();
        };

        let mut count = 0;
        let mut summaries = Vec::with_capacity(64);

        for entry in directory {
            if count >= 64 {
                break;
            }

            let Ok(entry) = entry else {
                log::error!("Error reading directory in saves folder: {:?}", entry.unwrap_err());
                continue;
            };
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }

            count += 1;

            match load_world_summary(&path) {
                Ok(summary) => {
                    summaries.push(summary);
                },
                Err(err) => {
                    log::error!("Error loading world summary: {:?}", err);
                },
            }
        }

        summaries.sort_by_key(|s| -s.last_played);

        summaries.into()
    }

    fn load_worlds_dirty(
        dirty: FxHashSet<Arc<Path>>,
        last: Arc<[InstanceWorldSummary]>,
    ) -> Arc<[InstanceWorldSummary]> {
        log::debug!("Loading changed worlds");
        log::trace!("Changed worlds: {:?}", dirty);

        let mut summaries = Vec::with_capacity(64);

        let mut count = 0;

        for path in dirty.iter() {
            if count >= 64 {
                break;
            }

            if !path.is_dir() {
                continue;
            }

            count += 1;

            match load_world_summary(path) {
                Ok(summary) => {
                    summaries.push(summary);
                },
                Err(err) => {
                    log::error!("Error loading world summary: {:?}", err);
                },
            }
        }

        for old_summary in &*last {
            if !dirty.contains(&old_summary.level_path) && old_summary.level_path.exists() {
                summaries.push(old_summary.clone());
            }
        }

        summaries.sort_by_key(|s| -s.last_played);

        if summaries.len() > 64 {
            summaries.truncate(64);
        }

        summaries.into()
    }

    pub async fn load_servers(backend: Arc<BackendState>, id: InstanceID) -> Option<Arc<[InstanceServerSummary]>> {
        Self::load_servers_inner(backend, id).await
    }

    pub async fn reorder_servers(backend: Arc<BackendState>, id: InstanceID, from_index: usize, to_index: usize) {
        let server_dat_path = {
            let guard = backend.instance_state.read();
            let Some(instance) = guard.instances.get(id) else {
                return;
            };
            instance.server_dat_path.clone()
        };

        if !server_dat_path.is_file() {
            backend.send.send_error("server.dat is not a file");
            return;
        }

        let raw = match std::fs::read(&server_dat_path) {
            Ok(raw) => raw,
            Err(err) => {
                log::error!("Error while reading server.dat: {err:?}");
                backend.send.send_error("Error while reading server.dat: {err}");
                return;
            },
        };
        let mut nbt_data = raw.as_slice();
        let mut result = match nbt::decode::read_named(&mut nbt_data) {
            Ok(result) => result,
            Err(err) => {
                log::error!("Error while decoding server.dat: {err:?}");
                backend.send.send_error("Error while decoding server.dat: {err}");
                return;
            },
        };

        let Some(mut root) = result.as_compound_mut() else {
            backend.send.send_error("Unable to get root compound");
            return;
        };
        let Some(mut servers) = root.find_list_mut("servers", nbt::TAG_COMPOUND_ID) else {
            backend.send.send_error("Unable to get servers list");
            return;
        };

        if servers.move_index(from_index, to_index) {
            let bytes = nbt::encode::write_named(&result);
            if let Err(err) = crate::fs::write_safe(&server_dat_path, &bytes) {
                log::error!("Error while writing server.dat: {err:?}");
                backend.send.send_error("Error while writing server.dat: {err}");
                return;
            }
        }
    }

    fn load_servers_inner(
        backend: Arc<BackendState>,
        id: InstanceID,
    ) -> futures::future::BoxFuture<'static, Option<Arc<[InstanceServerSummary]>>> {
        async move {
            let mut await_pending: Option<KeepAliveNotifySignalHandle> = None;

            let (future, keep_alive) = loop {
                if let Some(pending) = await_pending {
                    pending.await_notification().await;
                }

                let mut guard = backend.instance_state.write();
                let this = guard.instances.get_mut(id)?;

                if let Some(pending) = &this.pending_servers_load
                    && !pending.is_notified()
                {
                    await_pending = Some(pending.clone());
                    continue;
                }

                let mut file_watching = backend.file_watching.write();
                file_watching.watch_filesystem(
                    this.dot_minecraft_path.clone(),
                    WatchTarget::InstanceDotMinecraftDir { id: this.id },
                );

                let future = if let Some(last) = &this.servers
                    && !this.dirty_servers
                {
                    return Some(last.clone());
                } else {
                    let server_dat_path = this.server_dat_path.clone();
                    let backend = backend.clone();
                    let instance_id = this.id;
                    let version = this.configuration.get().minecraft_version;
                    tokio::task::spawn_blocking(move || {
                        Self::load_servers_all(&server_dat_path, &backend, version, instance_id)
                    })
                };

                let keep_alive = KeepAliveNotifySignal::new();
                this.pending_servers_load = Some(keep_alive.create_handle());
                this.servers_state.load_started();

                this.dirty_servers = false;

                break (future, keep_alive);
            };

            let servers = future.await.unwrap();

            let mut guard = backend.instance_state.write();
            let this = guard.instances.get_mut(id)?;

            this.servers = Some(servers.clone());
            this.servers_state.load_finished();
            let should_load = this.servers_state.should_load();
            drop(guard);

            backend.send.send(MessageToFrontend::InstanceServersUpdated {
                id,
                servers: Arc::clone(&servers),
            });

            keep_alive.notify();
            if should_load {
                tokio::task::spawn(Self::load_servers_inner(backend, id));
            }
            Some(servers)
        }
        .boxed()
    }

    fn load_servers_all(
        server_dat_path: &Path,
        backend: &Arc<BackendState>,
        version: Ustr,
        instance: InstanceID,
    ) -> Arc<[InstanceServerSummary]> {
        log::info!("Loading servers from {:?}", server_dat_path);

        if !server_dat_path.is_file() {
            return Arc::from([]);
        }

        let result = match load_servers_summary(&server_dat_path, backend, version, instance) {
            Ok(summaries) => summaries.into(),
            Err(err) => {
                log::error!("Error loading servers: {:?}", err);
                Arc::from([])
            },
        };

        result
    }

    pub async fn load_content(
        backend: Arc<BackendState>,
        id: InstanceID,
        content_folder: ContentFolder,
    ) -> Option<Arc<[InstanceContentSummary]>> {
        Self::load_content_inner(backend, id, content_folder).await
    }

    fn load_content_inner(
        backend: Arc<BackendState>,
        id: InstanceID,
        content_folder: ContentFolder,
    ) -> futures::future::BoxFuture<'static, Option<Arc<[InstanceContentSummary]>>> {
        async move {
            let mut await_pending: Option<KeepAliveNotifySignalHandle> = None;

            let (future, keep_alive) = loop {
                if let Some(pending) = await_pending {
                    pending.await_notification().await;
                }

                let mut guard = backend.instance_state.write();
                let this = guard.instances.get_mut(id)?;
                let state = &mut this.content_state[content_folder];

                if let Some(pending) = &state.pending_load
                    && !pending.is_notified()
                {
                    await_pending = Some(pending.clone());
                    continue;
                }

                let mut file_watching = backend.file_watching.write();
                file_watching.watch_filesystem(
                    this.dot_minecraft_path.clone(),
                    WatchTarget::InstanceDotMinecraftDir { id: this.id },
                );
                file_watching.watch_filesystem(
                    state.path.clone(),
                    WatchTarget::InstanceContentDir {
                        id: this.id,
                        folder: content_folder,
                    },
                );

                let (all_dirty, dirty_paths) = state.dirty_paths.take();
                let future = if let Some(last) = &state.summaries
                    && !all_dirty
                {
                    if !dirty_paths.is_empty() {
                        let mod_metadata_manager = backend.mod_metadata_manager.clone();
                        let last = last.clone();
                        let config = this.configuration.get();
                        let for_loader = config.loader;
                        let for_version = config.minecraft_version;
                        let skip_paths: FxHashSet<PathBuf> = FxHashSet::default();
                        let skip_paths = skip_paths.clone();
                        tokio::task::spawn_blocking(move || {
                            Self::load_content_dirty(
                                dirty_paths,
                                mod_metadata_manager,
                                last,
                                for_loader,
                                for_version,
                                skip_paths,
                            )
                        })
                    } else {
                        return Some(last.clone());
                    }
                } else {
                    let path = state.path.clone();
                    let mod_metadata_manager = backend.mod_metadata_manager.clone();
                    let config = this.configuration.get();
                    let for_loader = config.loader;
                    let for_version = config.minecraft_version;
                    let skip_paths: FxHashSet<PathBuf> = FxHashSet::default();
                    let skip_paths = skip_paths.clone();
                    tokio::task::spawn_blocking(move || {
                        Self::load_content_all(&path, mod_metadata_manager, for_loader, for_version, skip_paths)
                    })
                };

                let keep_alive = KeepAliveNotifySignal::new();
                state.pending_load = Some(keep_alive.create_handle());
                state.load_state.load_started();

                break (future, keep_alive);
            };

            let mut result = future.await.unwrap();

            let mut guard = backend.instance_state.write();
            let this = guard.instances.get_mut(id)?;

            if content_folder == ContentFolder::Mods {
                let dot_minecraft = this.dot_minecraft_path.clone();
                let configuration = this.configuration.get_ref().clone();
                result.extend(Self::automodpack_modpack_summary(&dot_minecraft, &configuration, &result));
            }

            let state = &mut this.content_state[content_folder];

            this.content_generation = this.content_generation.wrapping_add(1);
            state.generation = this.content_generation;
            for (index, summary) in result.iter_mut().enumerate() {
                summary.id = InstanceContentID {
                    index,
                    generation: state.generation,
                };
            }

            if content_folder == ContentFolder::Shaders
                && !result.is_empty()
                && !this.configuration.get().show_shader_tab
            {
                this.configuration.modify(|config| {
                    config.show_shader_tab = true;
                });
            } else if content_folder == ContentFolder::Mods && !this.configuration.get().show_shader_tab {
                let mut has_shader_mod = false;
                'out: for summary in &result {
                    if let Some(id) = summary.content_summary.id.as_deref() {
                        if crate::KNOWN_SHADER_MODS.contains(&id) {
                            has_shader_mod = true;
                            break 'out;
                        }
                    }
                    if let Some(modpack_files) = summary.content_summary.extra.modpack_files() {
                        for modpack_file in modpack_files.iter() {
                            if let Some(summary) = &modpack_file.summary {
                                if let Some(id) = summary.id.as_deref() {
                                    if crate::KNOWN_SHADER_MODS.contains(&id) {
                                        has_shader_mod = true;
                                        break 'out;
                                    }
                                }
                            }
                        }
                    }
                }
                if has_shader_mod {
                    this.configuration.modify(|config| {
                        config.show_shader_tab = true;
                    });
                }
            }

            let result: Arc<[InstanceContentSummary]> = result.into();
            state.summaries = Some(result.clone());
            state.pending_load = None;
            state.load_state.load_finished();
            let should_load = state.load_state.should_load();
            drop(guard);

            backend.send.send(MessageToFrontend::InstanceContentUpdated {
                id,
                content_folder,
                content: Arc::clone(&result),
            });

            crate::content_links::after_content_loaded(&backend, id, content_folder, &result);

            keep_alive.notify();
            if should_load {
                tokio::task::spawn(Self::load_content_inner(backend, id, content_folder));
            }
            Some(result)
        }
        .boxed()
    }

    /// A virtual modpack row for the files AutoModpack synced into `mods/`, so they are grouped
    /// and act like any other installed modpack's children.
    fn automodpack_modpack_summary(
        dot_minecraft: &Path,
        configuration: &InstanceConfiguration,
        summaries: &[InstanceContentSummary],
    ) -> Vec<InstanceContentSummary> {
        if configuration.automodpack.is_none() {
            return Vec::new();
        }
        let Some(synced) = crate::automodpack_client::synced_modpack(dot_minecraft) else {
            return Vec::new();
        };

        let find_summary = |live_path: &Path| {
            summaries
                .iter()
                .find(|summary| {
                    if &*summary.path == live_path {
                        return true;
                    }
                    let Some(parent) = live_path.parent() else {
                        return false;
                    };
                    if summary.path.parent() != Some(parent) {
                        return false;
                    }
                    let Some(name) = live_path.file_name().and_then(|name| name.to_str()) else {
                        return false;
                    };
                    summary.filename.strip_suffix(".disabled") == Some(name)
                })
                .map(|summary| summary.content_summary.clone())
        };

        let mut used_slugs = FxHashSet::default();
        let mut result = Vec::new();

        for group in synced.groups {
            let mut files = Vec::new();
            for (path, hash, size) in group.files {
                let Some(safe_path) = SafePath::new(&path) else {
                    continue;
                };
                if !safe_path.as_str().starts_with("mods/") {
                    continue;
                }

                files.push(ModpackFile {
                    source: ModpackFileSource::DownloadUrl {
                        url: "automodpack".into(),
                        size: size.min(usize::MAX as u64) as usize,
                    },
                    path: ModpackFilePath::Path(safe_path.clone()),
                    hash,
                    summary: find_summary(&dot_minecraft.join(safe_path.as_str())),
                    default_disabled: false,
                    disabled_third_party_downloads: false,
                    project_id: None,
                });
            }

            if files.is_empty() {
                continue;
            }

            let mut slug = automodpack_slug(&group.name);
            let base = slug.clone();
            let mut counter = 2;
            while !used_slugs.insert(slug.clone()) {
                slug = format!("{base}-{counter}");
                counter += 1;
            }

            let path = dot_minecraft.join("mods").join(format!(".automodpack-{slug}.mrpack"));
            let filename: Arc<str> = format!(".automodpack-{slug}.mrpack").into();

            let mut hasher = DefaultHasher::new();
            filename.hash(&mut hasher);
            let filename_hash = hasher.finish();

            let mut content_hash = [0u8; 20];
            content_hash.copy_from_slice(&sha1::Sha1::digest(group.name.as_bytes()));

            let file_count = files.len();
            let content_summary = ContentSummary {
                id: Some(format!("automodpack-{slug}").into()),
                hash: content_hash,
                filesize: None,
                name: Some(group.name.clone()),
                version_str: format!("{file_count} mods").into(),
                rich_description: None,
                authors: "".into(),
                png_icon: None,
                extra: ContentType::ModrinthModpack {
                    files: files.into(),
                    dependencies: Default::default(),
                },
            };
            let aux = read_aux_for(&content_summary, &path).unwrap_or_default();

            let lowercase_search_keys: Vec<Arc<str>> = content_summary
                .id
                .clone()
                .into_iter()
                .chain(content_summary.name.clone())
                .chain(std::iter::once(filename.to_ascii_lowercase().into()))
                .collect();

            result.push(InstanceContentSummary {
                content_summary: content_summary.into(),
                id: InstanceContentID::dangling(),
                lowercase_search_keys: lowercase_search_keys.into(),
                filename,
                filename_hash,
                modified_unix_ms: 0,
                path: path.into(),
                can_toggle: false,
                enabled: true,
                content_source: schema::content::ContentSource::Manual,
                update: ContentUpdateContext::new(
                    ContentUpdateStatus::Unknown,
                    configuration.loader,
                    configuration.minecraft_version.as_str(),
                ),
                disabled_children: Arc::new(aux.disabled_children),
                label: aux.label,
                child_labels: Arc::new(aux.child_labels),
            });
        }

        let grouped_files: usize = result
            .iter()
            .map(|summary| summary.content_summary.extra.modpack_files().map(|files| files.len()).unwrap_or(0))
            .sum();
        log::debug!("AutoModpack: {} mod files in {} modpack groups", grouped_files, result.len());

        result
    }

    fn load_content_all(
        path: &Path,
        mod_metadata_manager: Arc<ModMetadataManager>,
        for_loader: Loader,
        for_version: Ustr,
        skip_paths: FxHashSet<PathBuf>,
    ) -> Vec<InstanceContentSummary> {
        log::info!("Loading all content from {:?}", path);

        let Ok(directory) = std::fs::read_dir(&path) else {
            return Vec::new();
        };

        let mut summaries = Vec::with_capacity(32);

        // todo: multithread?

        for entry in directory {
            let Ok(entry) = entry else {
                log::error!("Error reading file in content folder: {:?}", entry.unwrap_err());
                continue;
            };

            if skip_paths.contains(&entry.path()) {
                continue;
            }

            if let Some(summary) =
                create_instance_content_summary(&entry.path(), &mod_metadata_manager, for_loader, for_version)
            {
                summaries.push(summary);
            }
        }

        summaries.sort_by(|a, b| {
            a.content_summary
                .id
                .cmp(&b.content_summary.id)
                .then_with(|| lexical_sort::natural_lexical_cmp(&a.filename, &b.filename))
        });

        summaries
    }

    fn load_content_dirty(
        dirty: FxHashSet<Arc<Path>>,
        mod_metadata_manager: Arc<ModMetadataManager>,
        last: Arc<[InstanceContentSummary]>,
        for_loader: Loader,
        for_version: Ustr,
        skip_paths: FxHashSet<PathBuf>,
    ) -> Vec<InstanceContentSummary> {
        log::debug!("Loading changed content");
        log::trace!("Changed content: {:?}", dirty);

        let mut summaries = Vec::with_capacity(last.len() + 8);

        let mut alternative_dirty = HashSet::new();

        for path in dirty.iter() {
            if skip_paths.contains(&**path) {
                continue;
            }

            let mut alternate_path = path.to_path_buf();
            if let Some(extension) = path.extension()
                && extension == "disabled"
            {
                alternate_path.set_extension("");
            } else {
                alternate_path.add_extension("disabled");
            };

            let check_alternative = !dirty.contains(&*alternate_path);

            if let Some(summary) =
                create_instance_content_summary(&path, &mod_metadata_manager, for_loader, for_version)
            {
                summaries.push(summary);
            } else if check_alternative {
                if let Some(summary) =
                    create_instance_content_summary(&alternate_path, &mod_metadata_manager, for_loader, for_version)
                {
                    summaries.push(summary);
                }
            }

            alternative_dirty.insert(alternate_path);
        }

        for old_summary in &*last {
            if !dirty.contains(&old_summary.path) && !alternative_dirty.contains(&*old_summary.path) {
                if old_summary.path.exists() {
                    summaries.push(old_summary.clone());
                }
            }
        }

        summaries.sort_by(|a, b| {
            a.content_summary
                .id
                .cmp(&b.content_summary.id)
                .then_with(|| lexical_sort::natural_lexical_cmp(&a.filename, &b.filename))
        });

        summaries
    }

    pub fn load_from_folder(path: impl AsRef<Path>) -> Result<Self, InstanceLoadError> {
        let path = path.as_ref();
        log::info!("Loading instance from {:?}", path);

        if !path.is_dir() {
            return Err(InstanceLoadError::NotADirectory);
        }

        let info_path: Arc<Path> = path.join("info_v1.json").into();

        let mut instance_info = if !info_path.exists()
            && let Some(fallback) = launcher_import::try_load_from_other_launcher_formats(&path)
        {
            Persistent::load_or(info_path.clone(), fallback)
        } else {
            Persistent::try_load(info_path.clone())?
        };
        let stats = Persistent::load(path.join("stats_v1.json").into());

        let mut dot_minecraft_path = path.to_owned();
        dot_minecraft_path.push(".minecraft");

        let saves_path = dot_minecraft_path.join("saves");
        let server_dat_path = dot_minecraft_path.join("servers.dat");

        let is_server = instance_info.get().server.is_some();
        let content_state = enum_map::EnumMap::from_fn(|content_type: ContentFolder| {
            ContentFolderState::new(content_folder_path(&dot_minecraft_path, content_type, is_server).into())
        });

        let icon = read_icon(&path);

        Ok(Self {
            id: InstanceID::dangling(),
            root_path: path.into(),
            dot_minecraft_path: dot_minecraft_path.into(),
            server_dat_path: server_dat_path.into(),
            saves_path: saves_path.into(),
            name: path.file_name().unwrap().to_string_lossy().into_owned().into(),
            icon,
            configuration: instance_info,
            stats,

            launch_keepalive: None,
            processes: Vec::new(),
            closing_processes: Vec::new(),
            session_started_at: None,

            worlds_state: BridgeDataLoadState::default(),
            dirty_worlds: FolderChanges::all_dirty(),
            pending_worlds_load: None,
            worlds: None,

            servers_state: BridgeDataLoadState::default(),
            dirty_servers: true,
            pending_servers_load: None,
            servers: None,

            content_generation: 0,

            content_state,

            rename_folder_when_stopped: false,
            delete_when_stopped: false,
        })
    }

    pub fn mark_world_dirty(&mut self, backend: &Arc<BackendState>, changes: FolderChanges, reload: bool) {
        if changes.is_empty() {
            return;
        }

        changes.apply_to(&mut self.dirty_worlds);

        self.worlds_state.set_dirty();
        if reload && self.worlds_state.should_load() {
            tokio::task::spawn(Self::load_worlds_inner(backend.clone(), self.id));
        }
    }

    pub fn mark_servers_dirty(&mut self, backend: &Arc<BackendState>, reload: bool) {
        if self.dirty_servers {
            return;
        }
        self.dirty_servers = true;

        self.servers_state.set_dirty();
        if reload && self.servers_state.should_load() {
            tokio::task::spawn(Self::load_servers_inner(backend.clone(), self.id));
        }
    }

    pub fn mark_content_dirty(
        &mut self,
        backend: &Arc<BackendState>,
        content_folder: ContentFolder,
        mut changes: FolderChanges,
        reload: bool,
    ) {
        if changes.is_empty() {
            return;
        }
        let state = &mut self.content_state[content_folder];

        let (all_dirty, paths) = changes.take();

        if all_dirty {
            state.dirty_paths.dirty_all();
        } else {
            let mut total_aux_paths = 0;
            for path in &paths {
                if let Some(filename) = path.file_name() {
                    if filename.as_encoded_bytes().ends_with(b".aux.json") {
                        total_aux_paths += 1;
                        continue;
                    }
                }

                state.dirty_paths.dirty_path(path.clone());
            }

            if total_aux_paths > 0 {
                let mut used_aux_paths = FxHashSet::default();
                if let Some(summaries) = &state.summaries {
                    for summary in summaries.iter() {
                        let Some(aux_path) = crate::fs::pandora_aux_path_for_content(&summary) else {
                            continue;
                        };
                        if paths.contains(aux_path.as_path()) {
                            used_aux_paths.insert(aux_path);
                            state.dirty_paths.dirty_path(summary.path.clone());
                        }
                    }
                }
                if used_aux_paths.len() < total_aux_paths {
                    state.dirty_paths.dirty_all();
                }
            }
        }

        state.load_state.set_dirty();
        if reload && state.load_state.should_load() {
            tokio::task::spawn(Self::load_content_inner(backend.clone(), self.id, content_folder));
        }
    }

    pub fn copy_basic_attributes_from(&mut self, new: Self) {
        assert_eq!(new.id, InstanceID::dangling());

        self.root_path = new.root_path;
        self.name = new.name;
        self.configuration = new.configuration;
    }

    pub fn update_session(&mut self) {
        let running = !self.processes.is_empty();
        if running {
            if self.session_started_at.is_some() {
                return;
            }

            self.session_started_at = Some(Instant::now());
            let now = unix_time_ms_now();
            self.stats.modify(|stats| {
                stats.session_count = stats.session_count.saturating_add(1);
                stats.last_played_unix_ms = now;
            });
        } else {
            let Some(started_at) = self.session_started_at.take() else {
                return;
            };

            let elapsed = started_at.elapsed().as_secs();
            self.stats.modify(|stats| {
                stats.total_playtime_secs = stats.total_playtime_secs.saturating_add(elapsed);
            });
        }
    }

    pub fn playtime(&mut self) -> InstancePlaytime {
        let stats = self.stats.get().clone();
        let current_session_secs =
            self.session_started_at.map(|started_at| started_at.elapsed().as_secs()).unwrap_or(0);

        InstancePlaytime {
            total_secs: stats.total_playtime_secs.saturating_add(current_session_secs),
            current_session_secs,
            last_played_unix_ms: stats.last_played_unix_ms,
        }
    }

    pub fn has_active_session(&self) -> bool {
        self.session_started_at.is_some()
    }

    /// Whether nothing is running from the instance's folder, so it can be moved or swapped about.
    /// A launch in progress counts as running, since it's already working in the folder.
    pub fn is_stopped(&self) -> bool {
        self.processes.is_empty()
            && self.closing_processes.is_empty()
            && !self.launch_keepalive.as_ref().is_some_and(|keepalive| keepalive.is_alive())
    }

    /// The name of the instance's folder, which differs from `name` while a rename is waiting for
    /// the instance to stop.
    pub fn folder_name(&self) -> Option<&str> {
        self.root_path.file_name().and_then(|name| name.to_str())
    }

    pub fn status(&self) -> InstanceStatus {
        if !self.processes.is_empty() {
            InstanceStatus::Running
        } else if !self.closing_processes.is_empty() {
            InstanceStatus::Stopping
        } else if let Some(keepalive) = &self.launch_keepalive
            && keepalive.is_alive()
        {
            InstanceStatus::Launching
        } else {
            InstanceStatus::NotRunning
        }
    }

    pub fn create_modify_message(&mut self) -> MessageToFrontend {
        MessageToFrontend::InstanceModified {
            id: self.id,
            name: self.name,
            icon: self.icon.clone(),
            root_path: self.resolve_real_root_path(),
            dot_minecraft_folder: self.dot_minecraft_path.clone(),
            configuration: self.configuration.get().clone(),
            playtime: self.playtime(),
            status: self.status(),
        }
    }

    pub fn resolve_real_root_path(&self) -> Arc<Path> {
        #[cfg(windows)]
        if let Ok(target) = junction::get_target(&self.root_path) {
            return target.into();
        };

        if let Ok(target) = std::fs::read_link(&self.root_path) {
            target.into()
        } else {
            self.root_path.clone()
        }
    }
}

/// The icon file names an instance folder may hold, in the order they win if
/// somehow both are present. A GIF is listed after PNG so an existing PNG keeps
/// being used until it is explicitly replaced.
pub const ICON_FILE_NAMES: &[&str] = &["icon.png", "icon.gif"];

/// The image formats an icon may be stored in.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum IconFormat {
    Png,
    Gif,
}

impl IconFormat {
    /// The file name this format is stored under, or `None` if the bytes are
    /// something we don't accept. Callers check this before writing anything, so
    /// an unsupported file is refused rather than saved as a broken icon.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        match image::guess_format(bytes).ok()? {
            image::ImageFormat::Png => Some(Self::Png),
            image::ImageFormat::Gif => Some(Self::Gif),
            _ => None,
        }
    }

    pub fn file_name(self) -> &'static str {
        match self {
            Self::Png => "icon.png",
            Self::Gif => "icon.gif",
        }
    }

    /// Removes whichever icon files are present except the one being written, so
    /// a folder never carries two icons that disagree.
    pub fn clear_others(self, root: &Path) {
        for name in ICON_FILE_NAMES {
            if *name != self.file_name() {
                let path = root.join(name);
                if path.exists() {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
    }
}

/// Reads an instance's icon, whichever format it was saved in.
pub fn read_icon(root: &Path) -> Option<UniqueBytes> {
    for name in ICON_FILE_NAMES {
        if let Ok(bytes) = std::fs::read(root.join(name)) {
            return Some(bytes.into());
        }
    }
    None
}

/// Removes every icon file from an instance folder.
pub fn clear_icon(root: &Path) {
    for name in ICON_FILE_NAMES {
        let path = root.join(name);
        if path.exists() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn unix_time_ms_now() -> Option<i64> {
    let duration = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    i64::try_from(duration.as_millis()).ok()
}

fn create_instance_content_summary(
    path: &Path,
    mod_metadata_manager: &Arc<ModMetadataManager>,
    for_loader: Loader,
    for_version: Ustr,
) -> Option<InstanceContentSummary> {
    if !path.is_file() {
        // Special case for loading a resourcepack folder
        if let Ok(pack_mcmeta_bytes) = std::fs::read(path.join("pack.mcmeta")) {
            let pack_png_bytes = std::fs::read(path.join("pack.png")).ok();
            return try_load_resourcepack_folder(&pack_mcmeta_bytes, pack_png_bytes.as_deref(), path);
        }

        return None;
    }
    let Some(filename) = path.file_name().and_then(|s| s.to_str()) else {
        return None;
    };
    if filename.starts_with(".pandora.") {
        return None;
    }
    let enabled = if filename.ends_with(".jar.disabled")
        || filename.ends_with(".mrpack.disabled")
        || filename.ends_with(".zip.disabled")
    {
        false
    } else if filename.ends_with(".jar") || filename.ends_with(".mrpack") || filename.ends_with(".zip") {
        true
    } else {
        log::trace!("Skipping content file {}, unknown extension", filename);
        return None;
    };
    let Ok(mut file) = std::fs::File::open(&path) else {
        return None;
    };

    let metadata = file.metadata().ok();
    let modified_unix_ms = if let Some(metadata) = &metadata {
        let mut time = SystemTime::UNIX_EPOCH;
        if let Ok(created) = metadata.created() {
            time = time.max(created);
        }
        if let Ok(modified) = metadata.modified() {
            time = time.max(modified);
        }
        time.duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(u64::MAX as u128) as u64
    } else {
        0
    };

    let summary = mod_metadata_manager.get_file(&mut file, metadata, path.extension());

    let filename_without_disabled = if !enabled {
        &filename[..filename.len() - ".disabled".len()]
    } else {
        filename
    };

    let filename: Arc<str> = filename.into();

    let mut hasher = DefaultHasher::new();
    filename_without_disabled.hash(&mut hasher);
    let filename_hash = hasher.finish();

    let content_source = mod_metadata_manager.read_content_sources().get(&summary.hash);
    let summary = mod_metadata_manager.with_remote_icon(summary, &content_source);

    let lowercase_search_keys = summary
        .id
        .as_ref()
        .map(lowercase_arc)
        .into_iter()
        .chain(summary.name.as_ref().map(lowercase_arc).into_iter())
        .chain(std::iter::once(lowercase_arc(&filename)))
        .collect();

    let aux = read_aux_for(&summary, path).unwrap_or_default();

    let update_status = mod_metadata_manager
        .updates
        .read()
        .get(&ContentUpdateKey {
            hash: summary.hash,
            loader: for_loader,
            version: for_version,
        })
        .map(ContentUpdateAction::to_status)
        .unwrap_or(ContentUpdateStatus::Unknown);

    Some(InstanceContentSummary {
        content_summary: summary,
        id: InstanceContentID::dangling(),
        lowercase_search_keys,
        filename,
        filename_hash,
        modified_unix_ms,
        path: path.into(),
        can_toggle: true,
        enabled,
        content_source,
        update: ContentUpdateContext::new(update_status, for_loader, for_version.as_str()),
        disabled_children: Arc::new(aux.disabled_children),
        label: aux.label,
        child_labels: Arc::new(aux.child_labels),
    })
}

/// Where a content folder is inside an instance's `.minecraft`. A server reads datapacks from its
/// world, which `level-name` in server.properties names; everything else is a folder of its own.
pub(crate) fn content_folder_path(dot_minecraft: &Path, folder: ContentFolder, is_server: bool) -> PathBuf {
    match folder {
        ContentFolder::Datapacks if is_server => dot_minecraft.join(server_level_name(dot_minecraft)).join("datapacks"),
        folder => dot_minecraft.join(folder.folder_name()),
    }
}

/// The folder a server keeps its world in. Anything but a plain folder name is ignored, since the
/// server itself would put the world somewhere the launcher shouldn't be writing.
pub(crate) fn server_level_name(dot_minecraft: &Path) -> String {
    let contents = std::fs::read_to_string(dot_minecraft.join("server.properties")).unwrap_or_default();
    let level_name = schema::server::parse_server_properties(&contents)
        .into_iter()
        .find(|property| &*property.key == "level-name")
        .map(|property| property.value.trim().to_string());
    match level_name {
        Some(name)
            if !name.is_empty()
                && name != "."
                && name != ".."
                && !name.contains(['/', '\\'])
                && !name.contains(':') =>
        {
            name
        },
        _ => "world".into(),
    }
}

fn lowercase_arc(s: &Arc<str>) -> Arc<str> {
    let lowercase = s.to_lowercase();
    if lowercase == &**s {
        return s.clone();
    } else {
        return lowercase.into();
    }
}

fn try_load_resourcepack_folder(
    pack_mcmeta_bytes: &[u8],
    pack_png_bytes: Option<&[u8]>,
    path: &Path,
) -> Option<InstanceContentSummary> {
    let Some(filename) = path.file_name().and_then(|s| s.to_str()) else {
        return None;
    };

    let summary = ModMetadataManager::create_resource_pack(
        pack_mcmeta_bytes,
        pack_png_bytes,
        path.join("assets").is_dir(),
        path.join("data").is_dir(),
    )?;
    let label = read_aux_for(&summary, path).map(|aux| aux.label).unwrap_or_default();

    let mut hasher = DefaultHasher::new();
    filename.hash(&mut hasher);
    let filename_hash = hasher.finish();

    let filename: Arc<str> = filename.into();

    let lowercase_search_keys = summary
        .id
        .as_ref()
        .map(lowercase_arc)
        .into_iter()
        .chain(summary.name.as_ref().map(lowercase_arc).into_iter())
        .chain(std::iter::once(lowercase_arc(&filename)))
        .collect();

    return Some(InstanceContentSummary {
        content_summary: summary,
        id: InstanceContentID::dangling(),
        lowercase_search_keys,
        filename,
        filename_hash,
        modified_unix_ms: 0,
        path: path.into(),
        can_toggle: false,
        enabled: true,
        content_source: schema::content::ContentSource::Manual,
        update: ContentUpdateContext::new(ContentUpdateStatus::ManualInstall, Loader::Vanilla, ""),
        disabled_children: Default::default(),
        label,
        child_labels: Default::default(),
    });
}

fn read_aux_for(summary: &ContentSummary, path: &Path) -> Option<AuxiliaryContentMeta> {
    let aux_path = crate::fs::pandora_aux_path(&summary.id, &summary.name, path)?;
    crate::fs::read_json(&aux_path).ok()
}

fn load_world_summary(path: &Path) -> anyhow::Result<InstanceWorldSummary> {
    let level_dat_path = path.join("level.dat");
    if !level_dat_path.is_file() {
        anyhow::bail!("level.dat doesn't exist");
    }

    let compressed = std::fs::read(&level_dat_path)?;

    let mut decoder = flate2::bufread::GzDecoder::new(compressed.as_slice());

    let mut decompressed = Vec::new();
    decoder.read_to_end(&mut decompressed)?;

    let mut nbt_data = decompressed.as_slice();
    let result = nbt::decode::read_named(&mut nbt_data)?;

    let root = result.as_compound().context("Unable to get root compound")?;
    let data = root.find_compound("Data").context("Unable to get Data")?;
    let last_played: i64 = data.find_numeric("LastPlayed").context("Unable to get LastPlayed")?;
    let level_name = data.find_string("LevelName").cloned().unwrap_or_default();

    let folder = path.file_name().context("Unable to get filename")?.to_string_lossy();

    let subtitle = if let Some(date_time) = chrono::DateTime::from_timestamp_millis(last_played)
        && last_played > 0
    {
        let date_time = date_time.with_timezone(&chrono::Local);
        format!("{} ({})", folder, date_time.format("%d/%m/%Y %H:%M")).into()
    } else {
        format!("{}", folder).into()
    };

    let title = if level_name.is_empty() {
        folder.into_owned().into()
    } else {
        level_name.into()
    };

    let icon_path = path.join("icon.png");
    let icon = if icon_path.is_file() {
        std::fs::read(icon_path).map(UniqueBytes::from).ok()
    } else {
        None
    };

    Ok(InstanceWorldSummary {
        title,
        subtitle,
        level_path: path.into(),
        last_played,
        png_icon: icon,
    })
}

pub(crate) fn add_servers_to_dat(
    server_dat_path: &Path,
    servers: &[bridge::install::InstallServer],
) -> anyhow::Result<()> {
    if servers.is_empty() {
        return Ok(());
    }

    let mut nbt = if server_dat_path.is_file() {
        let raw = std::fs::read(server_dat_path)?;
        let mut data = raw.as_slice();
        nbt::decode::read_named(&mut data)?
    } else {
        nbt::NBT::new()
    };

    let has_list = nbt
        .as_compound()
        .map(|compound| compound.find_list("servers", nbt::TAG_COMPOUND_ID).is_some())
        .unwrap_or(false);
    if !has_list {
        nbt.as_compound_mut()
            .context("Unable to get root compound")?
            .create_list("servers", nbt::TAG_COMPOUND_ID);
    }

    let existing: Vec<String> = if let Some(compound) = nbt.as_compound() {
        match compound.find_list("servers", nbt::TAG_COMPOUND_ID) {
            Some(list) => list
                .iter()
                .filter_map(|entry| entry.as_compound()?.find_string("ip").map(|ip| ip.as_str().to_string()))
                .collect(),
            None => Vec::new(),
        }
    } else {
        Vec::new()
    };

    let mut changed = false;
    for server in servers {
        if existing.iter().any(|ip| ip.as_str() == &*server.address) {
            continue;
        }

        let mut root = nbt.as_compound_mut().context("Unable to get root compound")?;
        let mut list = root
            .find_list_mut("servers", nbt::TAG_COMPOUND_ID)
            .context("Unable to get servers list")?;
        let mut entry = list.create_compound();
        entry.insert_string("name", server.name.to_string());
        entry.insert_string("ip", server.address.to_string());
        entry.insert_byte("acceptTextures", 1);
        changed = true;
    }

    if changed {
        let bytes = nbt::encode::write_named(&nbt);
        crate::fs::write_safe(server_dat_path, &bytes)?;
    }

    Ok(())
}

fn load_servers_summary(
    server_dat_path: &Path,
    backend: &Arc<BackendState>,
    version: Ustr,
    instance: InstanceID,
) -> anyhow::Result<Vec<InstanceServerSummary>> {
    let raw = std::fs::read(server_dat_path)?;

    let mut nbt_data = raw.as_slice();
    let result = nbt::decode::read_named(&mut nbt_data)?;

    let root = result.as_compound().context("Unable to get root compound")?;
    let servers = root.find_list("servers", nbt::TAG_COMPOUND_ID).context("Unable to get servers")?;

    let mut summaries = Vec::with_capacity(servers.len());

    for server in servers.iter() {
        let server = server.as_compound().unwrap();

        if let Some(hidden) = server.find_byte("hidden")
            && *hidden != 0
        {
            continue;
        }

        let Some(ip) = server.find_string("ip") else {
            continue;
        };

        let ip: Arc<str> = ip.as_str().into();
        let result = ServerListPinger::load_status(backend, ip.clone(), version, instance);
        let (pinging, status, ping) = match result {
            PingResult::Pinging => (true, None, None),
            PingResult::Loaded { status, ping } => (false, Some(status), ping),
            PingResult::Error => (false, None, None),
        };

        let name: Arc<str> = server
            .find_string("name")
            .map(|v| Arc::from(v.as_str()))
            .unwrap_or_else(|| Arc::from("<unnamed>"));

        let mut icon: Option<UniqueBytes> = if let Some(status) = &status
            && let Some(icon) = &status.favicon
            && let Some(base64) = icon.strip_prefix("data:image/png;base64,")
        {
            base64::engine::general_purpose::STANDARD
                .decode(base64.replace('\n', ""))
                .map(UniqueBytes::from)
                .ok()
        } else {
            None
        };

        if icon.is_none() {
            icon = server
                .find_string("icon")
                .and_then(|v| base64::engine::general_purpose::STANDARD.decode(v).map(UniqueBytes::from).ok());
        }

        summaries.push(InstanceServerSummary {
            name,
            ip,
            png_icon: icon,
            pinging,
            status,
            ping,
        });
    }

    Ok(summaries)
}

fn automodpack_slug(name: &str) -> String {
    let mut slug = String::new();
    for character in name.chars() {
        if character.is_ascii_alphanumeric() {
            slug.push(character.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() { "modpack".to_owned() } else { slug }
}

#[cfg(test)]
mod automodpack_grouping_tests {
    use super::*;
    use schema::content::ContentSource;

    fn child_summary(path: std::path::PathBuf) -> InstanceContentSummary {
        InstanceContentSummary {
            content_summary: Arc::new(ContentSummary {
                id: Some("testmod".into()),
                hash: [1; 20],
                filesize: Some(10),
                name: Some("Test Mod".into()),
                version_str: "1.0".into(),
                rich_description: None,
                authors: "".into(),
                png_icon: None,
                extra: ContentType::Fabric,
            }),
            id: InstanceContentID::dangling(),
            lowercase_search_keys: Default::default(),
            filename: "a.jar".into(),
            filename_hash: 0,
            modified_unix_ms: 0,
            path: path.into(),
            can_toggle: true,
            enabled: true,
            content_source: ContentSource::Manual,
            update: ContentUpdateContext::new(ContentUpdateStatus::Unknown, Loader::Fabric, "1.21.1"),
            disabled_children: Default::default(),
            label: Default::default(),
            child_labels: Default::default(),
        }
    }

    #[test]
    fn synced_mods_are_grouped_under_a_modpack() {
        let root = std::env::temp_dir().join(format!("pandora-automodpack-test-{}", uuid::Uuid::new_v4()));
        let mods = root.join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::write(mods.join("a.jar"), b"0123456789").unwrap();
        crate::automodpack_state::write_test_pack(
            &root,
            serde_json::json!({
                "modpackId": "abc1234",
                "modpackName": "Test Pack",
                "categories": {"base": {"required": {
                    "displayName": "Test Pack",
                    "required": true,
                    "files": {"mods/a.jar": {
                        "sha1": "a".repeat(40),
                        "size": "10",
                        "type": "mod"
                    }}
                }}}
            }),
            &["required"],
        );

        let mut configuration = InstanceConfiguration::new("1.21.1".into(), Loader::Fabric);
        configuration.automodpack = Some(schema::instance::InstanceAutomodpackConfig::default());
        let child = child_summary(mods.join("a.jar"));

        let summaries = Instance::automodpack_modpack_summary(&root, &configuration, &[child]);
        assert_eq!(summaries.len(), 1);
        let summary = &summaries[0];
        assert_eq!(summary.content_summary.name.as_deref(), Some("Test Pack (required)"));
        assert_eq!(&*summary.content_summary.version_str, "1 mods");
        let files = summary.content_summary.extra.modpack_files().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path.as_str(), "mods/a.jar");
        assert_eq!(files[0].summary.as_ref().unwrap().id.as_deref(), Some("testmod"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn server_groups_become_separate_modpack_rows() {
        let root = std::env::temp_dir().join(format!("pandora-automodpack-test-{}", uuid::Uuid::new_v4()));
        let mods = root.join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::write(mods.join("a.jar"), b"0123456789").unwrap();
        std::fs::write(mods.join("b.jar"), b"0123456789").unwrap();
        crate::automodpack_state::write_test_pack(
            &root,
            serde_json::json!({
                "modpackId": "abc1234",
                "modpackName": "Test Pack",
                "categories": {"base": {
                    "required": {
                        "displayName": "Required",
                        "required": true,
                        "files": {"mods/a.jar": {
                            "sha1": "a".repeat(40),
                            "size": "10",
                            "type": "mod"
                        }}
                    },
                    "optional": {
                        "displayName": "Optional",
                        "files": {"mods/b.jar": {
                            "sha1": "b".repeat(40),
                            "size": "10",
                            "type": "mod"
                        }}
                    }
                }}
            }),
            &["required", "optional"],
        );

        let mut configuration = InstanceConfiguration::new("1.21.1".into(), Loader::Fabric);
        configuration.automodpack = Some(schema::instance::InstanceAutomodpackConfig::default());
        let children = [child_summary(mods.join("a.jar")), child_summary(mods.join("b.jar"))];

        let summaries = Instance::automodpack_modpack_summary(&root, &configuration, &children);
        assert_eq!(summaries.len(), 2);
        let names: Vec<&str> = summaries.iter().filter_map(|summary| summary.content_summary.name.as_deref()).collect();
        assert!(names.contains(&"Required (required)"));
        assert!(names.contains(&"Optional (optional)"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn no_modpack_row_without_automodpack() {
        let root = std::env::temp_dir().join(format!("pandora-automodpack-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("mods")).unwrap();

        let configuration = InstanceConfiguration::new("1.21.1".into(), Loader::Fabric);
        assert!(Instance::automodpack_modpack_summary(&root, &configuration, &[]).is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }
}
