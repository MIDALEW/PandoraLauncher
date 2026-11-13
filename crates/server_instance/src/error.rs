use std::{io, path::{Path, PathBuf}};

use thiserror::Error;

use crate::id::ServerInstanceID;

/// Errors produced while loading or managing server instances.
#[derive(Debug, Error)]
pub enum ServerInstanceError {
    #[error("{0:?} is not a directory")]
    NotADirectory(PathBuf),

    #[error("an I/O error occurred at {path:?}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("a serialization error occurred at {path:?}")]
    Serde {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("invalid server instance name: {0:?}")]
    InvalidName(String),

    #[error("a server instance already exists at {0:?}")]
    AlreadyExists(PathBuf),

    #[error("server instance {0:?} is not loaded")]
    NotFound(ServerInstanceID),
}

impl ServerInstanceError {
    pub fn io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }

    pub fn serde(path: impl Into<PathBuf>, source: serde_json::Error) -> Self {
        Self::Serde {
            path: path.into(),
            source,
        }
    }

    /// Returns the path the error refers to, when there is one.
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::NotADirectory(path) | Self::AlreadyExists(path) => Some(path),
            Self::Io { path, .. } | Self::Serde { path, .. } => Some(path),
            Self::InvalidName(_) | Self::NotFound(_) => None,
        }
    }
}

pub(crate) fn io_error(path: impl Into<PathBuf>) -> impl FnOnce(io::Error) -> ServerInstanceError {
    let path = path.into();
    move |source| ServerInstanceError::io(path, source)
}
