use std::io;

use command::{PandoraChild, PandoraCommand};

use crate::PandoraSandbox;

/// Spawn `command` inside the sandbox described by `sandbox`.
///
/// Delegates the actual fork/exec (or CreateProcess on Windows) to
/// [`command::PandoraCommand::spawn`] / [`command::spawn_with_attributes`] after wrapping the
/// command with the platform sandbox backend (bwrap, Seatbelt, or AppContainer).
pub async fn spawn_sandboxed(command: PandoraCommand, sandbox: PandoraSandbox) -> io::Result<PandoraChild> {
    #[cfg(target_os = "linux")]
    return crate::unix::linux::bwrap::spawn(command, sandbox).await;

    #[cfg(target_os = "macos")]
    return crate::unix::macos::sandbox::spawn(command, sandbox).await;

    #[cfg(windows)]
    return crate::windows::appcontainer::spawn(command, sandbox).await;

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = (command, sandbox);
        Err(io::Error::new(io::ErrorKind::Unsupported, "sandboxing is not supported on this platform"))
    }
}
