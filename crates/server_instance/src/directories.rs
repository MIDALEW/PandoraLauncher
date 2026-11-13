use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

/// Paths used by a server instance.
///
/// A server instance lives in `servers/<name>`:
///
/// ```text
/// servers/<name>/
///   info_v1.json        instance + server configuration
///   stats_v1.json       uptime statistics
///   icon.png            optional icon
///   server/             the itzg/minecraft-server data directory (bind-mounted to /data)
///     server.properties
///     mods/             (Fabric / NeoForge)
///     plugins/          (Paper)
///     logs/
///     world/            the active world (folder name is configurable via LEVEL)
/// ```
#[derive(Debug, Clone)]
pub struct ServerInstanceDirectories {
    pub root: Arc<Path>,
    pub info_path: Arc<Path>,
    pub stats_path: Arc<Path>,
    pub icon_path: Arc<Path>,
    /// The `server/` directory that is bind-mounted to `/data` in the container.
    pub server: Arc<Path>,
    pub logs: Arc<Path>,
    pub latest_log: Arc<Path>,
    pub properties: Arc<Path>,
}

impl ServerInstanceDirectories {
    pub fn new(root: PathBuf) -> Self {
        let server = root.join("server");
        let logs = server.join("logs");
        Self {
            root: root.clone().into(),
            info_path: root.join("info_v1.json").into(),
            stats_path: root.join("stats_v1.json").into(),
            icon_path: root.join("icon.png").into(),
            logs: logs.clone().into(),
            latest_log: logs.join("latest.log").into(),
            properties: server.join("server.properties").into(),
            server: server.into(),
        }
    }

    pub fn content_folder(&self, server_type: crate::config::ServerType) -> Option<PathBuf> {
        server_type.content_folder().map(|folder| self.server.join(folder))
    }
}
