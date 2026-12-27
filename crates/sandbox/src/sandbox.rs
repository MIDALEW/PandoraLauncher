use std::{path::Path, sync::Arc};

#[cfg(windows)]
use std::ffi::OsStr;

#[cfg(windows)]
use command::PandoraArg;

use crate::path_rules::{PathPermission, PathRule, PathRules};

/// A path explicitly granted to a sandboxed instance outside the default allowance, with a
/// permission level.
#[derive(Debug, Clone)]
pub struct SandboxPathGrant {
    pub path: Arc<Path>,
    pub permission: PathPermission,
}

/// Configuration for a sandboxed process spawn.
///
/// This is the Pandora-native equivalent of modrinth-sandbox's `SandboxEnv`/`SandboxCommand`,
/// describing which paths an instance may read or write, whether it needs network access,
/// whether the built-in default path rules should apply, and whether the instance is restricted
/// to its own Minecraft folder plus explicitly-allowed paths.
#[derive(Debug, Clone)]
pub struct PandoraSandbox {
    /// Paths explicitly bind-mounted read-only into the sandbox.
    pub allow_read: Vec<Arc<Path>>,
    /// Paths explicitly bind-mounted read-write into the sandbox.
    pub allow_write: Vec<Arc<Path>>,
    /// Additional path rules (on top of the default set when `default_path_rules` is set).
    pub path_rules: Vec<PathRule>,
    /// Whether to apply the built-in default path rules (hard-blocking credentials, browsers,
    /// SSH keys, etc.) before the explicit allows.
    pub default_path_rules: bool,
    /// Whether the sandboxed process is restricted to its own Minecraft folder plus the
    /// explicitly `allowed_paths` (default-deny mode). Everything else is excluded.
    pub default_deny: bool,
    /// Whether to bind the default system paths the game and its launch wrappers need (system
    /// libraries, `$PATH` directories and `/etc`/`/sys` entries). Defaults to on so default-deny
    /// mode can still launch Minecraft; disabling it leaves only the explicit allows.
    pub include_system_paths: bool,
    /// Extra paths outside the default allowance the instance may access, each with a permission.
    pub allowed_paths: Vec<SandboxPathGrant>,
    /// Whether the sandboxed process is a JVM (enables JVM-specific temp/cache grants).
    pub is_jvm: bool,
    /// Whether the sandboxed process may create outbound network connections.
    pub grant_network_access: bool,

    #[cfg(target_os = "linux")]
    /// Directory used for per-instance sandboxed XDG cache/config/data binds.
    pub sandbox_dir: Arc<Path>,
    #[cfg(windows)]
    pub name: Arc<OsStr>,
    #[cfg(windows)]
    pub description: Arc<OsStr>,
    #[cfg(windows)]
    /// Argument passed when re-launching the launcher elevated to add traverse ACLs.
    pub self_elevate_for_acl_arg: Option<PandoraArg>,
    #[cfg(windows)]
    pub grant_winsta_writeattributes: bool,
}

impl PandoraSandbox {
    /// Resolves the effective [`PathRules`] for this sandbox, merging the built-in default rules
    /// (when enabled) with the instance-specific rules.
    pub fn path_rules(&self) -> PathRules {
        let mut rules: Vec<PathRule> = Vec::new();
        if self.default_path_rules {
            rules.extend(crate::default_path_rules());
        }
        rules.extend(self.path_rules.clone());
        PathRules::new(rules)
    }

    /// Applies the explicitly granted paths to the read/write bind lists, appending each granted
    /// path according to its permission.
    pub fn apply_grants(&self, allow_read: &mut Vec<Arc<Path>>, allow_write: &mut Vec<Arc<Path>>) {
        for grant in &self.allowed_paths {
            if grant.permission.allows_read() {
                allow_read.push(grant.path.clone());
            }
            if grant.permission.allows_write() {
                allow_write.push(grant.path.clone());
            }
        }
    }
}

impl Default for PandoraSandbox {
    fn default() -> Self {
        Self {
            allow_read: Vec::new(),
            allow_write: Vec::new(),
            path_rules: Vec::new(),
            default_path_rules: true,
            default_deny: false,
            include_system_paths: true,
            allowed_paths: Vec::new(),
            is_jvm: false,
            grant_network_access: false,
            #[cfg(target_os = "linux")]
            sandbox_dir: Arc::<Path>::from(Path::new("")),
            #[cfg(windows)]
            name: Arc::from(OsStr::new("")),
            #[cfg(windows)]
            description: Arc::from(OsStr::new("")),
            #[cfg(windows)]
            self_elevate_for_acl_arg: None,
            #[cfg(windows)]
            grant_winsta_writeattributes: false,
        }
    }
}
