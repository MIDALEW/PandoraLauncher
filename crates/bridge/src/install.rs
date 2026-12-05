use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use schema::{
    content::{ContentInstallReason, ContentSource},
    loader::Loader,
};
use ustr::Ustr;

use crate::{
    instance::{InstanceID, ModpackFilePath},
    safe_path::SafePath,
};

#[derive(Debug, Clone)]
pub enum InstallTarget {
    Instance(InstanceID),
    Library,
    NewInstance {
        name: Option<Arc<str>>,
    },
}

#[derive(Debug, Clone)]
pub struct InstallServer {
    pub name: Arc<str>,
    pub address: Arc<str>,
}

#[derive(Debug, Clone)]
pub struct ContentInstall {
    pub target: InstallTarget,
    pub loader: Loader,
    pub minecraft_version: Ustr,
    pub files: Arc<[ContentInstallFile]>,
    pub servers: Arc<[InstallServer]>,
}

#[derive(Debug, Clone)]
pub enum ContentInstallPath {
    Raw(Arc<Path>),
    Safe(SafePath),
    ModpackFilePath(ModpackFilePath),
    Automatic,
}

#[derive(Debug, Clone)]
pub struct ContentInstallFile {
    pub replace_old: Option<Arc<Path>>,
    pub path: ContentInstallPath,
    pub download: ContentDownload,
    pub content_source: ContentSource,
    pub reason: ContentInstallReason,
}

#[derive(Debug, Clone)]
pub enum ContentDownload {
    Modrinth {
        project_id: Arc<str>,
        version_id: Option<Arc<str>>,
        install_dependencies: bool,
        /// Only builds for these loaders, when a version is being picked. Set when the user chose a
        /// loader, so that, say, a datapack stays a datapack instead of the mod build the instance's
        /// own loader would have picked.
        only_loaders: Option<Arc<[schema::modrinth::ModrinthLoader]>>,
    },
    Curseforge {
        project_id: u32,
        install_dependencies: bool,
    },
    /// File must be obtained through CurseForge's official browser download page
    /// (author disabled third-party downloads). The backend starts the manual
    /// download session, waits for the verified file in the content library,
    /// then installs it into the target like any other download.
    ManualCurseforge {
        project_id: u32,
        file_id: u32,
        sha1: [u8; 20],
        size: u64,
        filename: Arc<str>,
        name: Arc<str>,
        page_url: Arc<str>,
    },
    Url {
        url: Arc<str>,
        sha1: [u8; 20],
        size: usize,
    },
    File {
        path: PathBuf,
    },
}
