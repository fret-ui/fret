use std::{
    io,
    process::{Child, ChildStdout, Command, Stdio},
};

pub(super) struct Relay {
    reader: Child,
}

fn copy_stream() -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let system = std::env::var_os("SystemRoot").unwrap_or_default();
        let mut command = Command::new(
            std::path::PathBuf::from(system).join("System32/WindowsPowerShell/v1.0/powershell.exe"),
        );
        command.creation_flags(0x08000000).args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Console]::OpenStandardInput().CopyTo([Console]::OpenStandardOutput())",
        ]);
        command
    }
    #[cfg(not(windows))]
    Command::new("/bin/cat")
}

impl Relay {
    pub(super) fn start() -> io::Result<(Self, ChildStdout)> {
        let reader = copy_stream()
            .stdin(Stdio::inherit())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut relay = Self { reader };
        let input = relay
            .reader
            .stdout
            .take()
            .ok_or(io::ErrorKind::BrokenPipe)?;
        Ok((relay, input))
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.reader.kill();
        let _ = self.reader.wait();
    }
}
