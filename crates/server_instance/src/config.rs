use std::sync::Arc;

use schema::instance::InstanceConfiguration;
use serde::{Deserialize, Serialize};

/// Difficulty of a world.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Difficulty {
    Peaceful,
    Easy,
    Normal,
    Hard,
}

/// Game mode for a world.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GameMode {
    Survival,
    Creative,
    Adventure,
    Spectator,
}

/// The type of server software to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerType {
    #[default]
    Vanilla,
    Fabric,
    NeoForge,
    Paper,
}

impl ServerType {
    /// The `TYPE` environment variable value used by `itzg/minecraft-server`.
    pub fn environment_variable(self) -> &'static str {
        match self {
            ServerType::Vanilla => "VANILLA",
            ServerType::Fabric => "FABRIC",
            ServerType::NeoForge => "NEOFORGE",
            ServerType::Paper => "PAPER",
        }
    }

    /// Whether this server has a `mods` folder that supports mods.
    pub fn supports_mods(self) -> bool {
        matches!(self, ServerType::Fabric | ServerType::NeoForge)
    }

    /// Whether this server has a `plugins` folder that supports plugins.
    pub fn supports_plugins(self) -> bool {
        matches!(self, ServerType::Paper)
    }

    /// The folder that content is installed into.
    pub fn content_folder(self) -> Option<&'static str> {
        if self.supports_mods() {
            Some("mods")
        } else if self.supports_plugins() {
            Some("plugins")
        } else {
            None
        }
    }
}

/// An additional port mapping for the server container (e.g. voice chat).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerPortMapping {
    /// Optional name used for display in the settings page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<Arc<str>>,
    /// Port exposed on the host.
    pub host: u16,
    /// Port inside the container.
    #[serde(default = "default_container_port")]
    pub container: u16,
}

fn default_container_port() -> u16 {
    25565
}

fn default_port() -> u16 {
    25565
}

fn default_world() -> String {
    "world".to_string()
}

/// Free-form text that gets passed through to the container as environment variables.
///
/// Each line should be a `KEY=VALUE` pair, exactly as you would write it in a
/// docker-compose `environment:` block. These are appended to the default
/// environment (which is always `EULA=TRUE` plus the launcher-derived values).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerExtraEnvironment(pub Vec<String>);

impl ServerExtraEnvironment {
    pub fn new(text: &str) -> Self {
        Self(text.lines().map(|line| line.trim().to_string()).filter(|line| !line.is_empty()).collect())
    }

    pub fn to_text(&self) -> String {
        self.0.join("\n")
    }

    /// Parse `KEY=VALUE` pairs into docker-style environment entries.
    pub fn entries(&self) -> Vec<(String, String)> {
        self.0
            .iter()
            .filter_map(|line| {
                let (key, value) = line.split_once('=')?;
                let key = key.trim();
                if key.is_empty() {
                    return None;
                }
                Some((key.to_string(), value.trim().to_string()))
            })
            .collect()
    }
}

/// Server-specific configuration; persisted alongside the regular instance configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerConfiguration {
    /// The type of server software to run.
    #[serde(default)]
    pub server_type: ServerType,

    /// Primary port (TCP, host and container). Defaults to 25565.
    #[serde(default = "default_port")]
    pub port: u16,

    /// Additional port mappings (e.g. voice chat).
    #[serde(default)]
    pub extra_ports: Vec<ServerPortMapping>,

    /// Message of the day. Optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motd: Option<String>,

    /// The user accepted the Minecraft EULA at creation time.
    #[serde(default)]
    pub eula_accepted: bool,

    /// RCON password used to issue console commands. Generated at creation.
    #[serde(default = "generate_rcon_password")]
    pub rcon_password: String,

    /// The world folder that is loaded when the server is started.
    #[serde(default = "default_world")]
    pub active_world: String,

    /// Free-form KEY=VALUE lines appended to the container environment.
    #[serde(default)]
    pub extra_env: ServerExtraEnvironment,
}

impl Default for ServerConfiguration {
    fn default() -> Self {
        Self {
            server_type: ServerType::default(),
            port: default_port(),
            extra_ports: Vec::new(),
            motd: None,
            eula_accepted: false,
            rcon_password: generate_rcon_password(),
            active_world: default_world(),
            extra_env: ServerExtraEnvironment::default(),
        }
    }
}

fn generate_rcon_password() -> String {
    use rand::Rng;
    const CHARSET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut rng = rand::thread_rng();
    (0..32).map(|_| CHARSET[rng.gen_range(0..CHARSET.len())] as char).collect()
}

/// Information persisted for a server instance (`info_v1.json`).
///
/// The base configuration is embedded so regular-instance options (memory, groups,
/// update channels, ...) keep working unchanged.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerInstanceConfiguration {
    #[serde(flatten)]
    pub base: InstanceConfiguration,

    #[serde(default)]
    pub server: ServerConfiguration,
}

impl Default for ServerInstanceConfiguration {
    fn default() -> Self {
        Self::new("1.21.1", ServerType::Vanilla, schema::loader::Loader::Vanilla)
    }
}

impl ServerInstanceConfiguration {
    pub fn new(minecraft_version: &str, server_type: ServerType, loader: schema::loader::Loader) -> Self {
        // Loader information is kept in the base configuration for consistency,
        // even though server software selection is driven by `server_type`.
        Self {
            base: InstanceConfiguration::new(minecraft_version.into(), loader),
            server: ServerConfiguration {
                server_type,
                ..Default::default()
            },
        }
    }

    /// The container name used for this server.
    pub fn container_name(&self, name: &str) -> String {
        let mut slug: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
            .collect();
        let mut compacted = String::with_capacity(slug.len());
        let mut last_underscore = false;
        for c in slug.chars() {
            if c == '_' {
                if last_underscore {
                    continue;
                }
                last_underscore = true;
            } else {
                last_underscore = false;
            }
            compacted.push(c);
        }
        slug.clear();
        slug.push_str(compacted.trim_end_matches('_').trim_start_matches('_'));
        if slug.is_empty() {
            slug = "server".into();
        }
        format!("pandora-mc-{}", slug)
    }
}
