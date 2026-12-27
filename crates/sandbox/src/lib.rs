#![deny(unused_must_use)]

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

mod default_path_rules;
mod handle;
mod path_rules;
mod sandbox;
mod spawner;

pub use crate::default_path_rules::default_path_rules;
pub use crate::handle::{ExposedPath, SandboxHandle};
pub use crate::path_rules::{PathPermission, PathRule, PathRules};
pub use crate::sandbox::PandoraSandbox;
pub use crate::sandbox::SandboxPathGrant;
pub use crate::spawner::spawn_sandboxed;

#[cfg(windows)]
pub use crate::windows::appcontainer::set_traverse_acls;
