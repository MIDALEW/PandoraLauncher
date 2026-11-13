use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use slab::Slab;

use crate::{ServerInstanceID, error::ServerInstanceError, instance::{ServerInstance, ServerWorld}};

/// The slab that owns all loaded server instances; mirrors the regular instance system.
#[derive(Default)]
pub struct ServerInstanceManager {
    instances: Slab<ServerInstance>,
    generation: usize,
}

impl ServerInstanceManager {
    pub fn new() -> Self {
        Self {
            instances: Slab::new(),
            generation: 0,
        }
    }

    /// Insert an instance, assigning it a fresh ID.
    pub fn insert(&mut self, f: impl FnOnce(ServerInstanceID) -> ServerInstance) -> ServerInstanceID {
        let generation = self.generation;
        self.generation = self.generation.wrapping_add(1);

        let vacant = self.instances.vacant_entry();
        let id = ServerInstanceID {
            index: vacant.key(),
            generation,
        };
        let instance = (f)(id);
        assert_eq!(instance.id.index, vacant.key());
        vacant.insert(instance);
        id
    }

    /// Load a server instance from disk. If the instance is already loaded,
    /// returns the existing ID instead of loading a second copy.
    pub fn load(&mut self, path: PathBuf) -> Result<ServerInstanceID, ServerInstanceError> {
        if !path.is_dir() {
            return Err(ServerInstanceError::NotADirectory(path));
        }

        if let Some((_, existing)) = self.instances.iter().find(|(_, instance)| instance.root_path.as_ref() == path.as_path()) {
            return Ok(existing.id);
        }

        let mut instance = ServerInstance::load(path, ServerInstanceID::dangling())?;
        Ok(self.insert(|id| {
            instance.id = id;
            instance
        }))
    }

    /// Load all server instances from the servers directory.
    pub fn load_all(&mut self, servers_dir: &Path) -> Vec<ServerInstanceID> {
        let Ok(entries) = std::fs::read_dir(servers_dir) else {
            return Vec::new();
        };

        let mut loaded = Vec::new();
        for entry in entries.filter_map(|entry| entry.ok()) {
            let path = entry.path();
            if !path.is_dir() || !path.join("info_v1.json").is_file() {
                continue;
            }
            match self.load(path) {
                Ok(id) => loaded.push(id),
                Err(err) => log::error!("Failed to load server instance at {:?}: {err}", err.path()),
            }
        }
        loaded
    }

    pub fn get(&self, id: ServerInstanceID) -> Option<&ServerInstance> {
        self.instances.get(id.index).filter(|instance| instance.id == id)
    }

    pub fn get_mut(&mut self, id: ServerInstanceID) -> Option<&mut ServerInstance> {
        self.instances.get_mut(id.index).filter(|instance| instance.id == id)
    }

    pub fn remove(&mut self, id: ServerInstanceID) -> Option<ServerInstance> {
        if self.get(id).is_none() {
            return None;
        }
        self.instances.try_remove(id.index)
    }

    pub fn iter(&self) -> impl Iterator<Item = &ServerInstance> {
        self.instances.iter().map(|(_, instance)| instance)
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut ServerInstance> {
        self.instances.iter_mut().map(|(_, instance)| instance)
    }

    pub fn len(&self) -> usize {
        self.instances.len()
    }

    pub fn is_empty(&self) -> bool {
        self.instances.is_empty()
    }

    /// Replace the discovered world list of an instance.
    pub fn set_worlds(&mut self, id: ServerInstanceID, worlds: Arc<[ServerWorld]>) {
        if let Some(instance) = self.get_mut(id) {
            instance.worlds = Some(worlds);
            instance.worlds_dirty = false;
        }
    }

    pub fn mark_worlds_dirty(&mut self, id: ServerInstanceID) {
        if let Some(instance) = self.get_mut(id) {
            instance.worlds = None;
            instance.worlds_dirty = true;
        }
    }
}
