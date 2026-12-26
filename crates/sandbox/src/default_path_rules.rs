use crate::path_rules::PathRule;

/// Credential and browser directories that should never be accessible to a sandboxed instance.
const HARD_BLOCK_DIRS: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".gpg",
    ".aws",
    ".mozilla",
    ".config/google-chrome",
    ".config/chromium",
    ".config/BraveSoftware",
    ".config/microsoft-edge",
    ".config/opera",
    ".libreoffice",
    ".local/share/Trash",
];

/// Individual credential files that should never be accessible to a sandboxed instance.
const HARD_BLOCK_FILES: &[&str] = &[
    ".minecraft_launcher_credentials.json",
    ".minecraft_launcher_credentials.cid",
    ".netrc",
    ".pgpass",
    ".dockercfg",
    ".docker/config.json",
];

/// Built-in path rules applied to every sandboxed instance when `default_path_rules` is enabled.
///
/// These hard-block access to credential stores, browser profiles, and SSH/GPG keys so that a
/// compromised or malicious instance cannot read them. Explicit user allows are still overridden
/// by these hard blocks (`PathRules` gives hard blocks first-match priority).
pub fn default_path_rules() -> Vec<PathRule> {
    let Some(home) = std::env::home_dir() else {
        return Vec::new();
    };

    let mut rules: Vec<PathRule> = HARD_BLOCK_DIRS.iter().map(|dir| PathRule::HardBlock(home.join(dir))).collect();

    rules.extend(HARD_BLOCK_FILES.iter().map(|file| PathRule::HardBlock(home.join(file))));

    #[cfg(target_os = "linux")]
    {
        // XDG runtime dirs are sandboxed per-instance already; nothing extra to block here.
    }

    rules
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PathRules;

    #[test]
    fn default_rules_hard_block_ssh() {
        let rules = default_path_rules();
        let home = directories::BaseDirs::new().unwrap().home_dir().to_path_buf();
        let ssh = home.join(".ssh");
        assert!(rules.iter().any(|r| matches!(r, PathRule::HardBlock(p) if p == &ssh)));
    }

    #[test]
    fn path_rules_first_match_wins() {
        let home = directories::BaseDirs::new().unwrap().home_dir().to_path_buf();
        let rules = PathRules::new(vec![
            PathRule::HardBlock(home.join(".ssh")),
            PathRule::Unblock(home.join(".ssh").join("id_ed25519")),
        ]);
        // Hard block of the parent takes precedence over the explicit unblock of a child.
        assert!(!rules.permission(&home.join(".ssh").join("id_ed25519")).allows_read());
        assert!(!rules.permission(&home.join(".ssh").join("id_ed25519")).allows_write());
    }
}
