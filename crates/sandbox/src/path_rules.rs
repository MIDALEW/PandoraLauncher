use std::path::{Path, PathBuf};

/// The effective access rights a path may have inside a sandbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PathPermission {
    #[default]
    None,
    Read,
    Write,
    ReadWrite,
    Exec,
    ReadExec,
    WriteExec,
    ReadWriteExec,
}

impl PathPermission {
    pub fn allows_read(self) -> bool {
        matches!(self, Self::Read | Self::ReadWrite | Self::Exec | Self::ReadExec | Self::ReadWriteExec)
    }

    pub fn allows_write(self) -> bool {
        matches!(self, Self::Write | Self::ReadWrite | Self::WriteExec | Self::ReadWriteExec)
    }

    pub fn allows_exec(self) -> bool {
        matches!(
            self,
            Self::Exec | Self::ReadExec | Self::WriteExec | Self::ReadWriteExec | Self::ReadWrite | Self::Read
        )
    }
}

/// A single rule governing access to a path (or prefix of paths).
#[derive(Debug, Clone)]
pub enum PathRule {
    /// Path is never accessible, overriding any explicit allow.
    HardBlock(PathBuf),
    /// Path is read-only; writes are denied.
    HardBlockWrite(PathBuf),
    /// Path is inaccessible by default unless explicitly unblocked.
    SoftBlock(PathBuf),
    /// Path is read-only by default unless explicitly unblocked for write.
    SoftBlockWrite(PathBuf),
    /// Path is explicitly allowed for read and write.
    Unblock(PathBuf),
    /// Path is explicitly allowed for read only.
    UnblockRead(PathBuf),
}

impl PathRule {
    fn path(&self) -> &Path {
        match self {
            PathRule::HardBlock(p)
            | PathRule::HardBlockWrite(p)
            | PathRule::SoftBlock(p)
            | PathRule::SoftBlockWrite(p)
            | PathRule::Unblock(p)
            | PathRule::UnblockRead(p) => p,
        }
    }

    fn permission(&self) -> PathPermission {
        match self {
            PathRule::HardBlock(_) => PathPermission::None,
            PathRule::HardBlockWrite(_) => PathPermission::Read,
            PathRule::SoftBlock(_) => PathPermission::None,
            PathRule::SoftBlockWrite(_) => PathPermission::Read,
            PathRule::Unblock(_) => PathPermission::ReadWrite,
            PathRule::UnblockRead(_) => PathPermission::Read,
        }
    }
}

/// An ordered set of path rules. The first matching rule wins; the default is no access.
#[derive(Debug, Clone, Default)]
pub struct PathRules {
    rules: Vec<PathRule>,
}

impl PathRules {
    pub fn new(rules: Vec<PathRule>) -> Self {
        Self { rules }
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Effective permission for `path`. Returns `None` when no rule matches.
    pub fn permission(&self, path: &Path) -> PathPermission {
        for rule in &self.rules {
            if self.matches(rule, path) {
                return rule.permission();
            }
        }
        PathPermission::None
    }

    /// Whether any rule applies to `path`. When this is `false` the path has no opinion from the
    /// rule set and the caller's explicit allow/deny decision stands.
    pub fn has_match(&self, path: &Path) -> bool {
        self.rules.iter().any(|rule| self.matches(rule, path))
    }

    fn matches(&self, rule: &PathRule, path: &Path) -> bool {
        let rule_path = rule.path();
        path == rule_path || path.starts_with(rule_path) || rule_path.starts_with(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_match_only_when_a_rule_applies() {
        let rules = PathRules::new(vec![PathRule::HardBlock(PathBuf::from("/home/user/.ssh"))]);

        assert!(rules.has_match(Path::new("/home/user/.ssh/id_ed25519")));
        assert!(rules.has_match(Path::new("/home/user/.ssh")));
        // Unrelated paths have no rule, so callers keep their explicit allow.
        assert!(!rules.has_match(Path::new("/home/user/.local/share/game/libraries")));
    }
}
