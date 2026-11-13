use std::{path::Path, sync::Arc};

use bridge::server::{ServerContentFolder, ServerContentSummary, ServerFileInfo, ServerInstanceSummary, ServerInstanceID, ServerStats, ServerStatus, ServerType, ServerWorldInfo};
use gpui::{prelude::*, *};
use indexmap::IndexMap;
use schema::loader::Loader;
use ustr::Ustr;


pub struct ServerInstances {
    pub entries: IndexMap<ServerInstanceID, Entity<ServerInstanceEntry>>,
}

impl ServerInstances {
    pub fn add(
        entity: &Entity<Self>,
        summary: ServerInstanceSummary,
        cx: &mut App,
    ) {
        entity.update(cx, |entries, cx| {
            let id = summary.id;
            if entries.entries.contains_key(&id) {
                return;
            }
            let entry = ServerInstanceEntry::new(summary, cx);
            entries.entries.insert_before(0, id, cx.new(|_| entry));
            cx.emit(ServerInstanceAddedEvent { id });
        });
    }

    pub fn modify(
        entity: &Entity<Self>,
        summary: ServerInstanceSummary,
        cx: &mut App,
    ) {
        entity.update(cx, |entries, cx| {
            let id = summary.id;
            if let Some(entry) = entries.entries.get(&id) {
                entry.update(cx, |entry, cx| {
                    entry.apply_summary(summary);
                    cx.notify();
                });
                cx.emit(ServerInstanceModifiedEvent { id });
            }
        });
    }

    pub fn remove(entity: &Entity<Self>, id: ServerInstanceID, cx: &mut App) {
        entity.update(cx, |entries, cx| {
            entries.entries.shift_remove(&id);
            cx.emit(ServerInstanceRemovedEvent { id });
        });
    }

    pub fn set_worlds(entity: &Entity<Self>, id: ServerInstanceID, worlds: Arc<[ServerWorldInfo]>, cx: &mut App) {
        entity.update(cx, |entries, cx| {
            if let Some(entry) = entries.entries.get_mut(&id) {
                entry.update(cx, |entry, cx| {
                    entry.worlds = Some(worlds);
                    cx.notify();
                });
            }
        });
    }

    pub fn set_content(
        entity: &Entity<Self>,
        id: ServerInstanceID,
        content_folder: ServerContentFolder,
        content: Arc<[ServerContentSummary]>,
        cx: &mut App,
    ) {
        entity.update(cx, |entries, cx| {
            if let Some(entry) = entries.entries.get_mut(&id) {
                entry.update(cx, |entry, cx| {
                    entry.content[content_folder].update(cx, |slot, _| {
                        *slot = content.to_vec();
                    });
                    cx.notify();
                });
            }
        });
    }

    pub fn set_stats(entity: &Entity<Self>, id: ServerInstanceID, stats: ServerStats, cx: &mut App) {
        entity.update(cx, |entries, cx| {
            if let Some(entry) = entries.entries.get_mut(&id) {
                entry.update(cx, |entry, cx| {
                    entry.stats = Some(stats);
                    cx.notify();
                });
            }
        });
    }

    pub fn find_name_by_id(entity: &Entity<Self>, id: ServerInstanceID, cx: &App) -> Option<SharedString> {
        entity.read(cx).entries.get(&id).map(|entry| entry.read(cx).name.clone())
    }

    pub fn find_id_by_name(entity: &Entity<Self>, name: &str, cx: &App) -> Option<ServerInstanceID> {
        for (id, entry) in &entity.read(cx).entries {
            if entry.read(cx).name.as_str() == name {
                return Some(*id);
            }
        }
        None
    }

    /// Build the summary list for display, ordered as stored.
    pub fn summaries(entity: &Entity<Self>, cx: &App) -> Vec<ServerInstanceSummary> {
        entity.read(cx).entries.values().map(|entry| entry.read(cx).summary()).collect()
    }
}

pub struct ServerLogs {
    pub logs: std::collections::HashMap<ServerInstanceID, Arc<str>>,
}

impl ServerLogs {
    pub fn new() -> Self {
        Self {
            logs: std::collections::HashMap::new(),
        }
    }
}

pub struct ServerFiles {
    pub files: std::collections::HashMap<ServerInstanceID, Arc<[ServerFileInfo]>>,
    /// The most recent file read request, keyed by path.
    pub content: Option<ServerFileRead>,
}

#[derive(Clone)]
pub struct ServerFileRead {
    pub path: Arc<str>,
    pub content: Option<Arc<str>>,
    pub error: Option<Arc<str>>,
}

impl ServerFiles {
    pub fn new() -> Self {
        Self {
            files: std::collections::HashMap::new(),
            content: None,
        }
    }
}

#[derive(Clone)]
pub struct ServerInstanceEntry {
    pub id: ServerInstanceID,
    pub name: SharedString,
    pub server_type: ServerType,
    pub minecraft_version: SharedString,
    pub loader: Loader,
    pub status: ServerStatus,
    pub uptime_secs: u64,
    pub players_online: Option<i64>,
    pub active_world: SharedString,
    pub root_path: Arc<Path>,
    pub configuration: server_instance::ServerInstanceConfiguration,
    pub worlds: Option<Arc<[ServerWorldInfo]>>,
    pub stats: Option<ServerStats>,
    pub content: enum_map::EnumMap<ServerContentFolder, Entity<Vec<ServerContentSummary>>>,
}

impl ServerInstanceEntry {
    fn new(summary: ServerInstanceSummary, cx: &mut Context<ServerInstances>) -> Self {
        Self {
            id: summary.id,
            name: SharedString::from(summary.name),
            server_type: summary.server_type,
            minecraft_version: SharedString::from(summary.minecraft_version.as_str()),
            loader: summary.loader,
            status: summary.status,
            uptime_secs: summary.uptime_secs,
            players_online: summary.players_online,
            active_world: SharedString::from(summary.active_world),
            root_path: summary.root_path,
            configuration: summary.configuration,
            worlds: None,
            stats: None,
            content: enum_map::EnumMap::from_fn(|_| cx.new(|_| Vec::new())),
        }
    }

    fn apply_summary(&mut self, summary: ServerInstanceSummary) {
        self.name = SharedString::from(summary.name);
        self.server_type = summary.server_type;
        self.minecraft_version = SharedString::from(summary.minecraft_version.as_str());
        self.loader = summary.loader;
        self.status = summary.status;
        self.uptime_secs = summary.uptime_secs;
        self.players_online = summary.players_online;
        self.active_world = SharedString::from(summary.active_world);
        self.configuration = summary.configuration;
        self.root_path = summary.root_path;
    }

    fn summary(&self) -> ServerInstanceSummary {
        ServerInstanceSummary {
            id: self.id,
            name: self.name.clone().into(),
            server_type: self.server_type,
            minecraft_version: Ustr::from(self.minecraft_version.as_str()),
            loader: self.loader,
            status: self.status,
            uptime_secs: self.uptime_secs,
            players_online: self.players_online,
            active_world: self.active_world.clone().into(),
            configuration: self.configuration.clone(),
            root_path: self.root_path.clone(),
        }
    }
}

impl EventEmitter<ServerInstanceAddedEvent> for ServerInstances {}
pub struct ServerInstanceAddedEvent {
    pub id: ServerInstanceID,
}
impl EventEmitter<ServerInstanceRemovedEvent> for ServerInstances {}
pub struct ServerInstanceRemovedEvent {
    pub id: ServerInstanceID,
}
impl EventEmitter<ServerInstanceModifiedEvent> for ServerInstances {}
pub struct ServerInstanceModifiedEvent {
    pub id: ServerInstanceID,
}
