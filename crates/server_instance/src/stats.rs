
use serde::{Deserialize, Serialize};

/// Persistent statistics for a server instance.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServerInstanceStats {
    /// Number of times the server was started.
    #[serde(default)]
    pub session_count: u64,
    /// Last time the server was started, as milliseconds since the unix epoch.
    #[serde(default)]
    pub last_started_unix_ms: u64,
    /// Total uptime across all sessions in seconds.
    #[serde(default)]
    pub total_uptime_secs: u64,
}

/// Uptime information for the current session, computed at runtime.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServerInstanceUptime {
    pub current_session_secs: u64,
    pub total_uptime_secs: u64,
    pub session_count: u64,
}
