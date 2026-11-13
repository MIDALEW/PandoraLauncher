use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Instant, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use crate::{ServerInstanceID, config::ServerInstanceConfiguration, directories::ServerInstanceDirectories, error::{ServerInstanceError, io_error}, persistent::Persistent, stats::ServerInstanceStats};

/// A world folder discovered inside the server directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerWorld {
    /// The folder name of the world, e.g. `world`.
    pub name: String,
    /// Whether this is the currently active world.
    pub active: bool,
    /// Size of the world folder in bytes, if it could be computed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
}

/// Runtime state of a server instance.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ServerInstanceStatus {
    /// The server has never been started or the container does not exist.
    #[default]
    NotCreated,
    /// The container exists but the server is not running.
    Stopped,
    /// The server is starting up (container running, world not loaded yet).
    Starting,
    /// The server is running and responding on its port.
    Running,
    /// The container is running but crashed or is unresponsive.
    Error,
}

impl ServerInstanceStatus {
    pub fn is_running(self) -> bool {
        matches!(self, Self::Running | Self::Starting)
    }
}

pub struct ServerInstance {
    pub id: ServerInstanceID,
    pub root_path: Arc<Path>,
    pub server_path: Arc<Path>,
    pub directories: ServerInstanceDirectories,
    pub name: Arc<str>,
    pub configuration: Persistent<ServerInstanceConfiguration>,
    pub stats: Persistent<ServerInstanceStats>,
    /// Worlds discovered under `server/`. `None` means not loaded yet.
    pub worlds: Option<Arc<[ServerWorld]>>,
    pub worlds_dirty: bool,
    pub status: ServerInstanceStatus,
    /// Base status reported by docker; `None` when not yet queried.
    pub session_started_at: Option<Instant>,
    pub total_uptime_secs_at_start: u64,
}

impl ServerInstance {
    /// Load a server instance from disk, creating the layout if needed.
    pub fn load(path: PathBuf, id: ServerInstanceID) -> Result<Self, ServerInstanceError> {
        if !path.is_dir() {
            return Err(ServerInstanceError::NotADirectory(path));
        }

        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let root_path: Arc<Path> = path.clone().into();
        let directories = ServerInstanceDirectories::new(path);
        fs::create_dir_all(directories.server.as_ref()).map_err(io_error(directories.server.to_path_buf()))?;
        let configuration = Persistent::load(directories.info_path.clone());
        let stats = Persistent::load(directories.stats_path.clone());

        Ok(Self {
            id,
            root_path,
            server_path: directories.server.clone(),
            directories,
            name: name.into(),
            configuration,
            stats,
            worlds: None,
            worlds_dirty: true,
            status: ServerInstanceStatus::NotCreated,
            session_started_at: None,
            total_uptime_secs_at_start: 0,
        })
    }

    /// Discover worlds inside the `server/` directory.
    ///
    /// A world is any direct child directory of `server/` that contains a `level.dat`
    /// file. Folders like `logs`, `mods` and `plugins` are naturally excluded.
    pub fn discover_worlds(&self) -> Vec<ServerWorld> {
        let active_world = self.configuration.peek().server.active_world.clone();
        let Ok(entries) = fs::read_dir(&self.server_path) else {
            return Vec::new();
        };

        let mut worlds: Vec<ServerWorld> = entries
            .filter_map(|entry| entry.ok())
            .filter_map(|entry| {
                let path = entry.path();
                if !path.is_dir() || !path.join("level.dat").is_file() {
                    return None;
                }
                let name = path.file_name()?.to_string_lossy().into_owned();
                // Inter-dimensional siblings would show up as separate worlds
                if name.ends_with("_nether") || name.ends_with("_the_end") || name.ends_with("_resources") {
                    return None;
                }
                Some(ServerWorld {
                    active: name == active_world,
                    name,
                    size_bytes: None,
                })
            })
            .collect();

        worlds.sort_by(|a, b| a.name.cmp(&b.name));
        worlds
    }

    /// Rename a world folder, updating the active world if it was renamed.
    pub fn rename_world(&mut self, old_name: &str, new_name: &str) -> Result<(), ServerInstanceError> {
        validate_world_name(new_name)?;
        let from = self.server_path.join(old_name);
        let to = self.server_path.join(new_name);
        if !from.is_dir() || to.exists() {
            return Err(ServerInstanceError::InvalidName(new_name.to_string()));
        }
        fs::rename(&from, &to).map_err(io_error(&from))?;
        if self.configuration.peek().server.active_world == old_name {
            self.configuration.modify(|config| {
                config.server.active_world = new_name.to_string();
            })?;
        }
        Ok(())
    }

    /// Delete a world folder and its `_nether`/`_the_end` siblings.
    pub fn delete_world(&mut self, name: &str) -> Result<(), ServerInstanceError> {
        let world = self.server_path.join(name);
        if !world.is_dir() || !world.join("level.dat").is_file() {
            return Err(ServerInstanceError::InvalidName(name.to_string()));
        }
        if self.configuration.peek().server.active_world == name {
            return Err(ServerInstanceError::InvalidName(name.to_string()));
        }
        fs::remove_dir_all(&world).map_err(io_error(&world))?;
        for suffix in ["_nether", "_the_end", "_dimensions"] {
            let sibling = self.server_path.join(format!("{name}{suffix}"));
            if sibling.is_dir() {
                let _ = fs::remove_dir_all(&sibling);
            }
        }
        Ok(())
    }

    /// Compute the on-disk size of a world folder.
    pub fn world_size(&self, name: &str) -> u64 {
        let path = self.server_path.join(name);
        dir_size(&path).unwrap_or(0)
    }

    /// Mark the current session as started and record uptime.
    pub fn session_started(&mut self) {
        if self.session_started_at.is_some() {
            return;
        }
        self.session_started_at = Some(Instant::now());
        self.total_uptime_secs_at_start = self.stats.peek().total_uptime_secs;
        _ = self.stats.modify(|stats| {
            stats.session_count = stats.session_count.saturating_add(1);
            stats.last_started_unix_ms = unix_time_ms_now();
        });
    }

    /// Mark the current session as stopped, accumulating uptime.
    pub fn session_stopped(&mut self) {
        let Some(started_at) = self.session_started_at.take() else {
            return;
        };
        let elapsed = started_at.elapsed().as_secs();
        let total = self.total_uptime_secs_at_start.saturating_add(elapsed);
        _ = self.stats.modify(|stats| {
            stats.total_uptime_secs = total;
        });
    }

    pub fn uptime_seconds(&self) -> u64 {
        match self.session_started_at {
            Some(started_at) => self.total_uptime_secs_at_start.saturating_add(started_at.elapsed().as_secs()),
            None => self.stats.peek().total_uptime_secs,
        }
    }
}

fn unix_time_ms_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn dir_size(path: &Path) -> Option<u64> {
    let mut total = 0;
    for entry in walkdir::WalkDir::new(path) {
        let entry = entry.ok()?;
        if let Ok(metadata) = entry.metadata() {
            if metadata.is_file() {
                total += metadata.len();
            }
        }
    }
    Some(total)
}

fn validate_world_name(name: &str) -> Result<(), ServerInstanceError> {
    let invalid = name.is_empty()
        || name.len() > 64
        || name.chars().any(|c| matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        || name == "."
        || name == ".."
        || name.starts_with('.');
    if invalid {
        return Err(ServerInstanceError::InvalidName(name.to_string()));
    }
    Ok(())
}

