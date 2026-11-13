use std::{
    fs,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::{Serialize, de::DeserializeOwned};

use crate::error::ServerInstanceError;

/// A value backed by a JSON file on disk.
///
/// This mirrors `backend::persistent::Persistent`, including the lazy reload
/// when the value was modified externally. Writes go through a temporary file
/// so a crash cannot leave a truncated configuration behind.
#[derive(Debug)]
pub struct Persistent<T> {
    path: Arc<Path>,
    dirty: bool,
    data: T,
}

impl<T: Serialize + DeserializeOwned + Default> Persistent<T> {
    /// Loads a file, falling back to `T::default()` if it cannot be read.
    pub fn load(path: Arc<Path>) -> Self {
        let data = if path.exists() {
            match read_json(&path) {
                Ok(data) => data,
                Err(err) => {
                    log::error!("Error while loading {:?}: {err}", &*path);
                    T::default()
                },
            }
        } else {
            T::default()
        };

        Self {
            path,
            dirty: false,
            data,
        }
    }
}

impl<T: Serialize + DeserializeOwned> Persistent<T> {
    /// Wraps an already deserialized value that still needs to be saved.
    pub fn new(path: Arc<Path>, data: T) -> Self {
        Self {
            path,
            dirty: true,
            data,
        }
    }

    /// Loads a file, returning an error instead of falling back to a default.
    pub fn try_load(path: Arc<Path>) -> Result<Self, ServerInstanceError> {
        let data = read_json(&path)?;
        Ok(Self {
            path,
            dirty: false,
            data,
        })
    }

    /// Loads a file, using `default_value` if it cannot be read.
    pub fn load_or(path: Arc<Path>, default_value: T) -> Self {
        let data = read_json(&path).unwrap_or(default_value);
        Self {
            path,
            dirty: false,
            data,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the value, reloading it first if it was modified externally.
    pub fn get(&mut self) -> &T {
        if self.dirty {
            self.reload();
        }
        &self.data
    }

    /// Returns the value without checking the file on disk.
    pub fn peek(&self) -> &T {
        &self.data
    }

    /// Mutates and persists the value.
    pub fn modify(&mut self, func: impl FnOnce(&mut T)) -> Result<(), ServerInstanceError> {
        if self.dirty {
            self.reload();
        }

        (func)(&mut self.data);
        self.save()
    }

    /// Persists the current value, marking it clean.
    pub fn save(&mut self) -> Result<(), ServerInstanceError> {
        write_json(&self.path, &self.data)?;
        self.dirty = false;
        Ok(())
    }

    /// Marks the in-memory value as dirty so the next [`Self::get`] reloads it.
    pub fn mark_changed(&mut self) {
        self.dirty = true;
    }

    pub fn into_inner(self) -> T {
        self.data
    }

    fn reload(&mut self) {
        self.dirty = false;

        match read_json(&self.path) {
            Ok(data) => self.data = data,
            Err(err) => log::error!("Error while reloading {:?}: {err}", &*self.path),
        }
    }
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T, ServerInstanceError> {
    let bytes = fs::read(path).map_err(|source| ServerInstanceError::io(path, source))?;
    serde_json::from_slice(&bytes).map_err(|source| ServerInstanceError::serde(path, source))
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), ServerInstanceError> {
    let bytes = serde_json::to_vec(value).map_err(|source| ServerInstanceError::serde(path, source))?;
    write_atomic(path, &bytes).map_err(|source| ServerInstanceError::io(path, source))
}

/// Atomically replaces `path` with `bytes`.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned());
    let temp_path: PathBuf = path.with_file_name(format!("{file_name}.tmp"));

    fs::write(&temp_path, bytes)?;

    if let Err(err) = fs::rename(&temp_path, path) {
        // Windows does not replace an existing destination with rename.
        fs::copy(&temp_path, path)?;
        let _ = fs::remove_file(&temp_path);
        log::trace!("Used copy fallback for atomic write: {err}");
    }

    Ok(())
}
