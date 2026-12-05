use std::sync::Arc;

use schema::{
    curseforge::{
        CurseforgeChangelogRequest, CurseforgeChangelogResult, CurseforgeDescriptionRequest,
        CurseforgeDescriptionResult, CurseforgeGetModFilesRequest, CurseforgeGetModFilesResult, CurseforgeProject,
        CurseforgeProjectRequest, CurseforgeSearchRequest, CurseforgeSearchResult,
    },
    fabric_loader_manifest::FabricLoaderManifest,
    forge::{ForgeMavenManifest, NeoforgeMavenManifest},
    modrinth::{
        ModrinthChangelogRequest, ModrinthChangelogResult, ModrinthProjectRequest, ModrinthProjectResult,
        ModrinthProjectVersionsRequest, ModrinthProjectVersionsResult, ModrinthSearchRequest, ModrinthSearchResult,
        ModrinthServerSearchRequest, ModrinthServerSearchResult,
    },
    version_manifest::MinecraftVersionManifest,
};

#[derive(Debug, Clone, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub enum MetadataRequest {
    MinecraftVersionManifest,
    FabricLoaderManifest,
    ForgeMavenManifest,
    NeoforgeMavenManifest,
    ModrinthSearch(ModrinthSearchRequest),
    ModrinthServerSearch(ModrinthServerSearchRequest),
    ModrinthProjectVersions(ModrinthProjectVersionsRequest),
    ModrinthProject(ModrinthProjectRequest),
    ModrinthChangelog(ModrinthChangelogRequest),
    CurseforgeSearch(CurseforgeSearchRequest),
    CurseforgeGetModFiles(CurseforgeGetModFilesRequest),
    CurseforgeChangelog(CurseforgeChangelogRequest),
    CurseforgeProject(CurseforgeProjectRequest),
    CurseforgeDescription(CurseforgeDescriptionRequest),
    ModrinthDisclosures(schema::modrinth::ModrinthDisclosuresRequest),
    CurseforgeMod(schema::curseforge::CurseforgeModRequest),
}

#[derive(Debug)]
pub enum MetadataResult {
    MinecraftVersionManifest(Arc<MinecraftVersionManifest>),
    FabricLoaderManifest(Arc<FabricLoaderManifest>),
    ForgeMavenManifest(Arc<ForgeMavenManifest>),
    NeoforgeMavenManifest(Arc<NeoforgeMavenManifest>),
    ModrinthSearchResult(Arc<ModrinthSearchResult>),
    ModrinthServerSearchResult(Arc<ModrinthServerSearchResult>),
    ModrinthProjectVersionsResult(Arc<ModrinthProjectVersionsResult>),
    ModrinthProjectResult(Arc<ModrinthProjectResult>),
    ModrinthChangelogResult(Arc<ModrinthChangelogResult>),
    CurseforgeSearchResult(Arc<CurseforgeSearchResult>),
    CurseforgeGetModFilesResult(Arc<CurseforgeGetModFilesResult>),
    CurseforgeChangelogResult(Arc<CurseforgeChangelogResult>),
    CurseforgeProject(Arc<CurseforgeProject>),
    CurseforgeDescription(Arc<CurseforgeDescriptionResult>),
    ModrinthDisclosuresResult(Arc<schema::modrinth::ModrinthDisclosuresResult>),
    CurseforgeModResult(Arc<schema::curseforge::CurseforgeModResult>),
}
