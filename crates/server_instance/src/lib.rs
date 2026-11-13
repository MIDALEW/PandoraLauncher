//! Hierarchical management of dedicated Minecraft server instances.
//!
//! This crate is the server-side counterpart of the launcher's regular instance
//! management. It deliberately mirrors that layering:
//!
//! * [`ServerInstanceConfiguration`] is persisted exactly like
//!   `schema::instance::InstanceConfiguration` (`info_v1.json`), and embeds it
//!   so that JVM, memory, loader and grouping settings stay shared.
//! * [`ServerInstance`] mirrors `backend::instance::Instance`: a root folder,
//!   a working directory (the server equivalent of `.minecraft`), content
//!   folders, stats and a runtime status.
//! * [`ServerInstanceManager`] mirrors the backend's instance slab and exposes
//!   the same logical grouping used by regular instances.
//!
//! The crate is intentionally independent from `backend` and `bridge` so that
//! server management can be wired in later without pulling in the launcher's
//! UI or process management.
//!
//! # Layout
//!
//! A server instance lives in `servers/<name>` and mirrors the regular
//! instance layout:
//!
//! ```text
//! servers/<name>/
//!   info_v1.json        instance + server configuration
//!   stats_v1.json       session/uptime statistics
//!   icon.png            optional icon
//!   server/             working directory (equivalent of .minecraft)
//!     server.properties
//!     mods/
//!     plugins/
//!     logs/
//!     world/
//!       datapacks/
//! ```

#![deny(unused_must_use)]

pub mod config;
pub mod content;
pub mod directories;
pub mod error;
pub mod id;
pub mod instance;
pub mod manager;
pub mod persistent;
pub mod stats;

pub use config::{Difficulty, GameMode, ServerInstanceConfiguration, ServerPortMapping, ServerType};
pub use content::{ServerContentFolder, ServerContentFolderState, ServerContentSummary};
pub use directories::ServerInstanceDirectories;
pub use error::ServerInstanceError;
pub use id::{ServerContentID, ServerInstanceID};
pub use instance::{ServerInstance, ServerInstanceStatus, ServerWorld};
pub use manager::ServerInstanceManager;
pub use persistent::Persistent;
pub use stats::{ServerInstanceStats, ServerInstanceUptime};
