use std::sync::Arc;

use serde::{Deserialize, Serialize};
use strum::EnumIter;
use ustr::Ustr;

use crate::loader::Loader;

pub const MODRINTH_SEARCH_URL: &str = "https://api.modrinth.com/v2/search";

#[derive(Debug, Clone, Hash, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct ModrinthSearchRequest {
    pub query: Option<Arc<str>>,
    pub facets: Option<Arc<str>>,
    pub index: ModrinthSearchIndex,
    pub offset: usize,
    pub limit: usize,
}

#[derive(Debug, Clone, Hash, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct ModrinthProjectVersionsRequest {
    pub project_id: Arc<str>,
    pub game_versions: Option<Arc<[Arc<str>]>>,
    pub loaders: Option<Arc<[ModrinthLoader]>>,
}

#[derive(Debug, Clone, Hash, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct ModrinthChangelogRequest {
    pub version_id: Arc<str>,
}

#[derive(Default, Debug, Copy, Clone, Hash, PartialEq, Eq, PartialOrd, Ord, Serialize, EnumIter)]
#[serde(rename_all = "lowercase")]
pub enum ModrinthSearchIndex {
    #[default]
    Relevance,
    Downloads,
    Follows,
    Newest,
    Updated,
}

impl ModrinthSearchIndex {
    pub fn as_str(&self) -> &'static str {
        match self {
            ModrinthSearchIndex::Relevance => "relevance",
            ModrinthSearchIndex::Downloads => "downloads",
            ModrinthSearchIndex::Follows => "follows",
            ModrinthSearchIndex::Newest => "newest",
            ModrinthSearchIndex::Updated => "updated",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModrinthSearchResult {
    pub hits: Arc<[ModrinthHit]>,
    pub offset: usize,
    pub limit: usize,
    pub total_hits: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModrinthHit {
    // pub slug: Option<Arc<str>>,
    pub title: Option<Arc<str>>,
    pub description: Option<Arc<str>>,
    // pub categories: Option<Arc<[Arc<str>]>>,
    pub client_side: Option<ModrinthSideRequirement>,
    pub server_side: Option<ModrinthSideRequirement>,
    pub project_type: ModrinthProjectType,
    pub downloads: u64,
    pub icon_url: Option<Arc<str>>,
    // pub color: Option<u32>,
    // pub thread_id: Option<Arc<str>>,
    // pub monetization_status: Option<ModrinthMonetizationStatus>,
    pub project_id: Arc<str>,
    pub author: Arc<str>,
    pub display_categories: Option<Arc<[Ustr]>>,
    // pub versions: Arc<[Arc<str>]>,
    // pub follows: usize,
    // pub date_created: DateTime<Utc>,
    // pub date_modified: DateTime<Utc>,
    // pub latest_version: Option<Arc<str>>,
    // pub license: Arc<str>,
    // pub gallery: Option<Arc<[Arc<str>]>>,
    // pub featured_gallery: Option<Arc<str>>,
}

#[derive(PartialEq, Eq, Debug, Copy, Clone, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ModrinthSideRequirement {
    Required,
    Optional,
    Unsupported,
    #[serde(other)]
    Unknown,
}

#[derive(Default, Debug, Copy, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ModrinthProjectType {
    Mod,
    Modpack,
    Resourcepack,
    Shader,
    Server,
    Plugin,
    #[serde(other)]
    #[default]
    Other,
}

impl ModrinthProjectType {
    pub fn as_str(self) -> &'static str {
        match self {
            ModrinthProjectType::Mod => "mod",
            ModrinthProjectType::Modpack => "modpack",
            ModrinthProjectType::Resourcepack => "resourcepack",
            ModrinthProjectType::Shader => "shader",
            ModrinthProjectType::Server => "server",
            ModrinthProjectType::Plugin => "plugin",
            ModrinthProjectType::Other => "other",
        }
    }

    pub fn mod_or_modpack(self) -> bool {
        match self {
            Self::Mod | Self::Modpack => true,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModrinthProjectVersionsResult(pub Arc<[ModrinthProjectVersion]>);

#[derive(Debug, Clone, Deserialize)]
pub struct ModrinthChangelogResult {
    pub changelog: Option<Arc<str>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModrinthProjectVersion {
    pub game_versions: Option<Arc<[Ustr]>>,
    pub loaders: Option<Arc<[ModrinthLoader]>>,
    pub id: Arc<str>,
    pub project_id: Arc<str>,
    pub name: Option<Arc<str>>,
    pub version_number: Option<Arc<str>>,
    pub date_published: Option<Arc<str>>,
    pub dependencies: Option<Vec<ModrinthDependency>>,
    pub version_type: Option<ModrinthVersionType>,
    pub status: Option<ModrinthVersionStatus>,
    pub files: Arc<[ModrinthFile]>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModrinthDependency {
    pub version_id: Option<Arc<str>>,
    pub project_id: Option<Arc<str>>,
    pub file_name: Option<Arc<str>>,
    pub dependency_type: ModrinthDependencyType,
}

#[derive(PartialEq, Eq, Debug, Copy, Clone, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ModrinthDependencyType {
    Required,
    Optional,
    Incompatible,
    Embedded,
}

#[derive(enumset::EnumSetType, Debug, Deserialize, Serialize, Hash, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum ModrinthLoader {
    // Mods
    Fabric,
    Forge,
    NeoForge,
    // Resourcepacks
    Minecraft,
    // Shaders
    Iris,
    Optifine,
    Canvas,
    // Other
    #[serde(other)]
    Unknown,
}

impl ModrinthLoader {
    pub fn install_directory(self) -> Option<&'static str> {
        match self {
            ModrinthLoader::Fabric | ModrinthLoader::Forge | ModrinthLoader::NeoForge => Some("mods"),
            ModrinthLoader::Minecraft => Some("resourcepacks"),
            ModrinthLoader::Iris | ModrinthLoader::Optifine => Some("shaderpacks"),
            ModrinthLoader::Canvas => Some("resourcepacks"),
            ModrinthLoader::Unknown => None,
        }
    }

    pub fn pretty_name(self) -> &'static str {
        match self {
            Self::Fabric => "Fabric",
            Self::Forge => "Forge",
            Self::NeoForge => "NeoForge",
            Self::Minecraft => "Minecraft",
            Self::Iris => "Iris",
            Self::Optifine => "Optifine",
            Self::Canvas => "Canvas",
            Self::Unknown => "Unknown",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Fabric => "fabric",
            Self::Forge => "forge",
            Self::NeoForge => "neoforge",
            Self::Minecraft => "minecraft",
            Self::Iris => "iris",
            Self::Optifine => "optifine",
            Self::Canvas => "canvas",
            Self::Unknown => "unknown",
        }
    }

    pub fn from_name(str: &str) -> Self {
        match str {
            "Fabric" | "fabric" => Self::Fabric,
            "Forge" | "forge" => Self::Forge,
            "NeoForge" | "neoforge" => Self::NeoForge,
            "Minecraft" | "minecraft" => Self::Minecraft,
            "Iris" | "iris" => Self::Iris,
            "Optifine" | "optifine" => Self::Optifine,
            "Canvas" | "canvas" => Self::Canvas,
            _ => Self::Unknown,
        }
    }

    pub fn as_pandora(self) -> Option<Loader> {
        match self {
            ModrinthLoader::Fabric => Some(Loader::Fabric),
            ModrinthLoader::Forge => Some(Loader::Forge),
            ModrinthLoader::NeoForge => Some(Loader::NeoForge),
            ModrinthLoader::Minecraft => None,
            ModrinthLoader::Iris => None,
            ModrinthLoader::Optifine => None,
            ModrinthLoader::Canvas => None,
            ModrinthLoader::Unknown => None,
        }
    }
}

#[derive(Debug, Copy, Clone, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum ModrinthVersionType {
    Release,
    Beta,
    Alpha,
    #[serde(other)]
    Other,
}

#[derive(Debug, Copy, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ModrinthVersionStatus {
    Listed,
    Archived,
    Draft,
    Unlisted,
    Scheduled,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModrinthFile {
    pub hashes: ModrinthHashes,
    pub url: Arc<str>,
    pub filename: Arc<str>,
    pub primary: bool,
    pub size: usize,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ModrinthHashes {
    pub sha1: Arc<str>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha512: Option<Arc<str>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModrinthVersionFileUpdateResult(pub ModrinthProjectVersion);

#[derive(Debug, Clone, Hash, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct ModrinthVersionsFromHashesRequest {
    pub hashes: Arc<[Arc<str>]>,
    pub algorithm: Arc<str>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModrinthVersionsFromHashesResponse(pub std::collections::HashMap<Arc<str>, Option<ModrinthProjectVersion>>);

#[derive(Debug, Clone, Hash, PartialEq, Eq, Serialize)]
pub struct ModrinthProjectsRequest {
    pub ids: Arc<[Arc<str>]>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModrinthProjectsResponse(pub Arc<[ModrinthProjectResult]>);

pub const MODRINTH_PROJECT_URL: &str = "https://api.modrinth.com/v2/project";

#[derive(Debug, Clone, Hash, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct ModrinthProjectRequest {
    pub project_id: Arc<str>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModrinthProjectResult {
    pub id: Arc<str>,
    pub slug: Option<Arc<str>>,
    pub title: Option<Arc<str>>,
    pub description: Option<Arc<str>>,
    pub body: Option<Arc<str>>,
    pub project_type: ModrinthProjectType,
    pub downloads: u64,
    pub followers: usize,
    pub icon_url: Option<Arc<str>>,
    pub client_side: Option<ModrinthSideRequirement>,
    pub server_side: Option<ModrinthSideRequirement>,
    pub categories: Option<Arc<[ustr::Ustr]>>,
    pub additional_categories: Option<Arc<[ustr::Ustr]>>,
    pub game_versions: Option<Arc<[Arc<str>]>>,
    pub loaders: Option<Arc<[ModrinthLoader]>>,
    pub license: Option<ModrinthLicense>,
    pub source_url: Option<Arc<str>>,
    pub issues_url: Option<Arc<str>>,
    pub wiki_url: Option<Arc<str>>,
    pub discord_url: Option<Arc<str>>,
    pub gallery: Option<Arc<[ModrinthGalleryImage]>>,
    pub published: Option<Arc<str>>,
    pub updated: Option<Arc<str>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModrinthLicense {
    pub id: Arc<str>,
    pub name: Arc<str>,
    pub url: Option<Arc<str>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModrinthGalleryImage {
    pub url: Arc<str>,
    pub featured: bool,
    pub title: Option<Arc<str>>,
    pub description: Option<Arc<str>>,
}

pub const MODRINTH_SERVER_SEARCH_URL: &str = "https://api.modrinth.com/v3/search";

#[derive(Debug, Clone, Hash, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct ModrinthServerSearchRequest {
    pub query: Option<Arc<str>>,
    pub facets: Option<Arc<str>>,
    pub index: ModrinthSearchIndex,
    pub offset: usize,
    pub limit: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModrinthServerSearchResult {
    pub hits: Arc<[ModrinthServerHit]>,
    pub total_hits: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModrinthServerHit {
    pub project_id: Arc<str>,
    pub name: Option<Arc<str>>,
    pub summary: Option<Arc<str>>,
    pub icon_url: Option<Arc<str>>,
    pub author: Arc<str>,
    pub display_categories: Option<Arc<[Ustr]>>,
    pub downloads: u64,
    pub follows: u64,
    pub game_versions: Option<Arc<[Arc<str>]>>,
    pub minecraft_server: Option<ModrinthMinecraftServer>,
    pub minecraft_java_server: Option<ModrinthJavaServer>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModrinthMinecraftServer {
    pub max_players: Option<u32>,
    pub country: Option<Arc<str>>,
    pub region: Option<Arc<str>>,
    pub languages: Option<Arc<[Arc<str>]>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModrinthJavaServer {
    pub address: Arc<str>,
    pub content: ModrinthServerContent,
    pub ping: Option<ModrinthServerPing>,
    pub verified_plays_2w: Option<u64>,
    pub verified_plays_4w: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModrinthServerContent {
    Vanilla {
        #[serde(default)]
        supported_game_versions: Vec<Arc<str>>,
        recommended_game_version: Option<Arc<str>>,
    },
    Modpack {
        version_id: Arc<str>,
        project_id: Arc<str>,
        project_name: Arc<str>,
        project_icon: Option<Arc<str>>,
    },
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModrinthServerPing {
    pub data: Option<ModrinthServerPingData>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModrinthServerPingData {
    pub version_name: Option<Arc<str>>,
    pub players_online: i64,
    pub players_max: i64,
}
