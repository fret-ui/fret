use std::{
    io,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::mpsc,
    thread,
    time::Instant,
};

pub(super) struct Relay {
    reader: Option<Child>,
    writer: Option<Child>,
    reap: mpsc::Sender<Vec<Child>>,
    done: mpsc::Receiver<()>,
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
    pub(super) fn start(
        stdin: Stdio,
        stdout: Stdio,
    ) -> io::Result<(Self, ChildStdout, ChildStdin)> {
        Self::start_with(stdin, stdout, |run| {
            thread::Builder::new()
                .name("fret-stdio-reaper".into())
                .spawn(run)
        })
    }

    fn start_with(
        stdin: Stdio,
        stdout: Stdio,
        spawn_reaper: impl FnOnce(Box<dyn FnOnce() + Send>) -> io::Result<thread::JoinHandle<()>>,
    ) -> io::Result<(Self, ChildStdout, ChildStdin)> {
        // Reserve the waiter before starting either child, including on partial startup.
        let (reap, children) = mpsc::channel::<Vec<Child>>();
        let (finished, done) = mpsc::channel();
        spawn_reaper(Box::new(move || {
            if let Ok(children) = children.recv() {
                for mut child in children {
                    let _ = child.wait();
                }
            }
            let _ = finished.send(());
        }))?;
        let mut relay = Self {
            reader: None,
            writer: None,
            reap,
            done,
        };
        let reader = relay
            .reader
            .insert(copy_stream().stdin(stdin).stdout(Stdio::piped()).spawn()?);
        let input = reader.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
        // Only the relay process can block on the peer's stdout. Killing it closes
        // the read end of our private pipe and interrupts a blocked frame write.
        let writer = relay
            .writer
            .insert(copy_stream().stdin(Stdio::piped()).stdout(stdout).spawn()?);
        let output = writer.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
        Ok((relay, input, output))
    }

    pub(super) fn drain(&mut self, deadline: Instant) {
        if let Some(writer) = &mut self.writer {
            while matches!(writer.try_wait(), Ok(None)) && Instant::now() < deadline {
                thread::park_timeout(super::POLL);
            }
        }
    }
}

#[test]
fn worker_reaper_spawn_failure_aborts_relay_startup() {
    let result = Relay::start_with(Stdio::null(), Stdio::null(), |_| {
        Err(io::ErrorKind::ResourceBusy.into())
    });
    assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::ResourceBusy));
}

impl Drop for Relay {
    fn drop(&mut self) {
        let mut children = Vec::new();
        for mut child in [self.reader.take(), self.writer.take()]
            .into_iter()
            .flatten()
        {
            let _ = child.kill();
            children.push(child);
        }
        if let Err(error) = self.reap.send(children) {
            for mut child in error.0 {
                let _ = child.wait();
            }
        } else {
            let _ = self.done.recv_timeout(crate::worker::SHUTDOWN_TIMEOUT);
        }
    }
}
