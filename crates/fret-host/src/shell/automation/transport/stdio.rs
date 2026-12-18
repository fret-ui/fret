use std::{
    io,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub(super) struct Relay {
    reader: Child,
    writer: Option<Child>,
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
    pub(super) fn start() -> io::Result<(Self, ChildStdout, ChildStdin)> {
        let reader = copy_stream()
            .stdin(Stdio::inherit())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut relay = Self {
            reader,
            writer: None,
        };
        let input = relay
            .reader
            .stdout
            .take()
            .ok_or(io::ErrorKind::BrokenPipe)?;
        let writer = copy_stream()
            .stdin(Stdio::piped())
            .stdout(Stdio::inherit())
            .spawn()?;
        let output = relay
            .writer
            .insert(writer)
            .stdin
            .take()
            .ok_or(io::ErrorKind::BrokenPipe)?;
        Ok((relay, input, output))
    }

    pub(super) fn stop(&mut self, worker: &JoinHandle<()>) {
        let _ = self.reader.kill();
        let deadline = Instant::now() + Duration::from_millis(500);
        if let Some(writer) = &mut self.writer {
            while Instant::now() < deadline {
                if worker.is_finished() && matches!(writer.try_wait(), Ok(Some(_))) {
                    return;
                }
                thread::sleep(Duration::from_millis(5));
            }
            let _ = writer.kill();
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        for child in std::iter::once(&mut self.reader).chain(self.writer.iter_mut()) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
