#![deny(unused_must_use)]

use std::{ffi::OsStr, path::Path, sync::Arc};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

mod command;
mod exit_status;
mod path_cache;
mod process;
mod spawner;

pub use command::*;
pub use exit_status::*;
pub use process::*;
pub use spawner::SpawnContext;

#[cfg(unix)]
pub use unix::unix_helpers::{RawStringVec, cvt, cvt_r};

#[cfg(windows)]
pub use windows::windows_spawn::spawn_with_attributes;

pub fn is_command_available(command: &'static str) -> bool {
    path_cache::get_command_path_cached(OsStr::new(command)).is_some()
}

pub fn get_command_path(command: &'static str) -> Option<Arc<Path>> {
    path_cache::get_command_path(OsStr::new(command))
}
