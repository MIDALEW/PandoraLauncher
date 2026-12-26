use schema::instance::SandboxPermission;

/// Builds a permission from the three independent R/W/X toggles.
pub fn permission_from_flags(read: bool, write: bool, exec: bool) -> SandboxPermission {
    match (read, write, exec) {
        (true, true, true) => SandboxPermission::ReadWriteExec,
        (true, true, false) => SandboxPermission::ReadWrite,
        (true, false, true) => SandboxPermission::ReadExec,
        (true, false, false) => SandboxPermission::Read,
        (false, true, true) => SandboxPermission::WriteExec,
        (false, true, false) => SandboxPermission::Write,
        (false, false, true) => SandboxPermission::Exec,
        (false, false, false) => SandboxPermission::Read,
    }
}

/// Splits a stored permission back into its R/W/X toggles.
pub fn permission_flags(permission: SandboxPermission) -> (bool, bool, bool) {
    match permission {
        SandboxPermission::Read => (true, false, false),
        SandboxPermission::Write => (false, true, false),
        SandboxPermission::ReadWrite => (true, true, false),
        SandboxPermission::Exec => (false, false, true),
        SandboxPermission::ReadExec => (true, false, true),
        SandboxPermission::WriteExec => (false, true, true),
        SandboxPermission::ReadWriteExec => (true, true, true),
    }
}

/// Compact label shown in the allowed-path rows, e.g. `R`, `RW` or `RWX`.
pub fn permission_short_label(permission: SandboxPermission) -> &'static str {
    match permission {
        SandboxPermission::Read => "R",
        SandboxPermission::Write => "W",
        SandboxPermission::ReadWrite => "RW",
        SandboxPermission::Exec => "X",
        SandboxPermission::ReadExec => "RX",
        SandboxPermission::WriteExec => "WX",
        SandboxPermission::ReadWriteExec => "RWX",
    }
}

/// Full label used by tooltips and the add-path toggles.
pub fn permission_label(permission: SandboxPermission) -> &'static str {
    match permission {
        SandboxPermission::Read => "Read",
        SandboxPermission::Write => "Write",
        SandboxPermission::ReadWrite => "Read/Write",
        SandboxPermission::Exec => "Execute",
        SandboxPermission::ReadExec => "Read/Execute",
        SandboxPermission::WriteExec => "Write/Execute",
        SandboxPermission::ReadWriteExec => "Read/Write/Execute",
    }
}
