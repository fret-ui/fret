//! Native child process configuration.
use std::process::Command;

/// Prepare a console-free relay that copies standard input to standard output.
/// The caller supplies the pipes and controls the lifetime of the child.
pub fn stdio_relay() -> Command {
    use std::os::windows::process::CommandExt;
    let system = std::env::var_os("SystemRoot").unwrap_or_default();
    let mut command = Command::new(
        std::path::PathBuf::from(system).join("System32/WindowsPowerShell/v1.0/powershell.exe"),
    );
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    command.creation_flags(CREATE_NO_WINDOW).args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "[Console]::OpenStandardInput().CopyTo([Console]::OpenStandardOutput())",
    ]);
    command
}
