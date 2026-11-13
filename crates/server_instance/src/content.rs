use ustr::Ustr;

/// The folder inside `server/` that a kind of content is installed into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ServerContentFolder {
    Mods,
    Plugins,
}

impl ServerContentFolder {
    /// The folder name inside the server directory.
    pub fn folder_name(self) -> &'static str {
        match self {
            ServerContentFolder::Mods => "mods",
            ServerContentFolder::Plugins => "plugins",
        }
    }

    /// The content folder supported by the given server type.
    pub fn for_type(server_type: crate::config::ServerType) -> Option<Self> {
        match server_type {
            crate::config::ServerType::Fabric | crate::config::ServerType::NeoForge => Some(ServerContentFolder::Mods),
            crate::config::ServerType::Paper => Some(ServerContentFolder::Plugins),
            crate::config::ServerType::Vanilla => None,
        }
    }
}

/// State of a content folder; used for efficient reloads.
#[derive(Debug, Default)]
pub struct ServerContentFolderState {
    /// The generation the summaries were computed at.
    pub generation: u64,
    /// Whether the folder needs to be rescanned.
    pub dirty: bool,
}

/// A single installed content file (mod or plugin).
#[derive(Debug, Clone)]
pub struct ServerContentSummary {
    /// File name of the content (including extension).
    pub filename: Ustr,
    /// Whether the content is enabled. Disabled files have a `.disabled` suffix.
    pub enabled: bool,
    /// Size of the file in bytes.
    pub size_bytes: u64,
}

impl ServerContentSummary {
    pub fn is_disabled(filename: &str) -> bool {
        filename.ends_with(".disabled")
    }
}
