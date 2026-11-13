use std::{path::Path, sync::Arc};

pub use server_instance::ServerInstanceID;
use serde::{Deserialize, Serialize};
use strum::EnumIter;
use ustr::Ustr;

pub use server_instance::{ServerType, ServerWorld};

/// Lifecycle status of a server instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, EnumIter)]
#[serde(rename_all = "lowercase")]
pub enum ServerStatus {
    /// Container does not exist yet.
    #[default]
    NotCreated,
    /// Container exists but the server is not running.
    Stopped,
    /// Container is running but the server is still starting.
    Starting,
    /// Server is running and reachable.
    Running,
    /// Container exists but the server crashed or is unresponsive.
    Error,
}

impl ServerStatus {
    pub fn is_running(self) -> bool {
        matches!(self, ServerStatus::Running | ServerStatus::Starting)
    }
}

/// Summary of a server instance, sent to the frontend list.
#[derive(Debug, Clone)]
pub struct ServerInstanceSummary {
    pub id: ServerInstanceID,
    pub name: Arc<str>,
    pub server_type: ServerType,
    pub minecraft_version: Ustr,
    pub loader: schema::loader::Loader,
    pub status: ServerStatus,
    /// Total uptime in seconds.
    pub uptime_secs: u64,
    /// Number of players online on the server, if known.
    pub players_online: Option<i64>,
    /// The world the server is currently configured to load.
    pub active_world: Arc<str>,
    /// Full server configuration (needed by the settings tab).
    pub configuration: server_instance::ServerInstanceConfiguration,
    /// Path to the server instance root folder.
    pub root_path: Arc<Path>,
}

/// Detailed runtime stats of a server instance.
#[derive(Debug, Clone)]
pub struct ServerStats {
    pub status: ServerStatus,
    pub uptime_secs: u64,
    pub session_count: u64,
    pub cpu_percent: Option<f32>,
    pub memory_bytes: Option<u64>,
    pub players_online: Option<i64>,
    pub players_max: Option<i64>,
    pub load: ServerLoadStats,
}

/// TPS/MSPT sampled from RCON (Paper only; None on vanilla).
/// Reported as 1m/5m/15m windows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ServerLoadStats {
    pub tps_1m: Option<f32>,
    pub tps_5m: Option<f32>,
    pub tps_15m: Option<f32>,
    pub mspt_1m: Option<f32>,
    pub mspt_5m: Option<f32>,
    pub mspt_15m: Option<f32>,
}

/// One file or directory in the server's data folder.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerFileInfo {
    /// Path relative to the server root ('server/' folder), using '/' separators.
    pub path: Arc<str>,
    pub size_bytes: u64,
    pub is_dir: bool,
}

/// A world discovered by the backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerWorldInfo {
    pub name: Arc<str>,
    pub active: bool,
    pub size_bytes: Option<u64>,
}

impl From<&ServerWorld> for ServerWorldInfo {
    fn from(world: &ServerWorld) -> Self {
        Self {
            name: world.name.clone().into(),
            active: world.active,
            size_bytes: world.size_bytes,
        }
    }
}

/// Arguments for creating a new world.
#[derive(Debug, Clone)]
pub struct ServerWorldCreate {
    pub id: ServerInstanceID,
    pub name: String,
    /// Free-form seed; empty means random.
    pub seed: String,
    /// `survival`, `creative`, `adventure` or `spectator`; empty means survival.
    pub game_mode: String,
    /// `peaceful`, `easy`, `normal` or `hard`; empty means easy.
    pub difficulty: String,
    /// A vanilla level type, e.g. `minecraft:normal` or `minecraft:flat`.
    pub level_type: String,
    /// Whether structures are generated.
    pub generate_structures: bool,
    /// Extra `KEY=VALUE` lines appended to the container environment for world generation.
    pub extra_properties: String,
}

/// Ports to expose for a server instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerPortMapping {
    pub name: Option<Arc<str>>,
    pub host: u16,
    pub container: u16,
}

impl From<server_instance::ServerInstanceStatus> for ServerStatus {
    fn from(status: server_instance::ServerInstanceStatus) -> Self {
        match status {
            server_instance::ServerInstanceStatus::NotCreated => ServerStatus::NotCreated,
            server_instance::ServerInstanceStatus::Stopped => ServerStatus::Stopped,
            server_instance::ServerInstanceStatus::Starting => ServerStatus::Starting,
            server_instance::ServerInstanceStatus::Running => ServerStatus::Running,
            server_instance::ServerInstanceStatus::Error => ServerStatus::Error,
        }
    }
}

/// A single installed content file (mod or plugin) for a server instance.
#[derive(Debug, Clone)]
pub struct ServerContentSummary {
    pub filename: Arc<str>,
    pub enabled: bool,
    pub size_bytes: u64,
}

impl From<&server_instance::content::ServerContentSummary> for ServerContentSummary {
    fn from(summary: &server_instance::content::ServerContentSummary) -> Self {
        Self {
            filename: summary.filename.as_str().into(),
            enabled: summary.enabled,
            size_bytes: summary.size_bytes,
        }
    }
}

/// The content folder used by a server type.
#[derive(enum_map::Enum, Debug, strum::EnumIter, Clone, Copy, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub enum ServerContentFolder {
    Mods,
    Plugins,
}

impl ServerContentFolder {
    pub fn folder_name(self) -> &'static str {
        match self {
            ServerContentFolder::Mods => "mods",
            ServerContentFolder::Plugins => "plugins",
        }
    }

    pub fn for_type(server_type: ServerType) -> Option<Self> {
        match server_type {
            ServerType::Fabric | ServerType::NeoForge => Some(ServerContentFolder::Mods),
            ServerType::Paper => Some(ServerContentFolder::Plugins),
            ServerType::Vanilla => None,
        }
    }

    pub fn modrinth_project_type(self) -> schema::modrinth::ModrinthProjectType {
        match self {
            ServerContentFolder::Mods => schema::modrinth::ModrinthProjectType::Mod,
            ServerContentFolder::Plugins => schema::modrinth::ModrinthProjectType::Other,
        }
    }
}
