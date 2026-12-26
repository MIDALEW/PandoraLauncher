use std::path::PathBuf;

/// How an exposed path is made available to a running sandboxed instance.
///
/// - `Direct`: the path is bind-mounted straight into the sandbox.
/// - `Proxied`: the path is shared out-of-band (e.g. over FUSE); the sandbox receives a
///   proxy path that forwards to the real location.
///
/// `Proxied` is a follow-up; the initial implementation only uses `Direct`.
#[derive(Debug, Clone)]
pub enum ExposedPath {
    Direct(PathBuf),
    #[allow(dead_code)]
    Proxied {
        proxy_path: PathBuf,
        real_path: PathBuf,
    },
}

/// Handle to a running sandboxed instance, allowing files and folders to be exposed to it
/// at runtime (equivalent to modrinth-sandbox's `SandboxHandle::expose_path`).
#[derive(Debug)]
pub struct SandboxHandle {
    /// Paths exposed directly (bind-mounted) into the running instance.
    exposed: Vec<ExposedPath>,
}

impl SandboxHandle {
    pub fn new() -> Self {
        Self { exposed: Vec::new() }
    }

    pub fn exposed_paths(&self) -> &[ExposedPath] {
        &self.exposed
    }

    pub(crate) fn add_exposed(&mut self, path: ExposedPath) {
        self.exposed.push(path);
    }
}

impl Default for SandboxHandle {
    fn default() -> Self {
        Self::new()
    }
}
