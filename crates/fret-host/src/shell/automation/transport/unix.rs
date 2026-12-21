use super::Worker;
use std::{
    fs, io,
    net::Shutdown,
    os::unix::{
        fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
        net::UnixListener,
    },
    path::{Path, PathBuf},
    time::Duration,
};

pub(super) struct Listener {
    socket: UnixListener,
    path: PathBuf,
    identity: (u64, u64),
}

impl Listener {
    pub(super) fn bind(path: &Path) -> io::Result<Self> {
        let path = std::path::absolute(path)?;
        if path.symlink_metadata().is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "socket path already exists",
            ));
        }
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let private = parent.join(format!(
            ".fret-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..10]
        ));
        fs::DirBuilder::new().mode(0o700).create(&private)?;
        let staging = private.join("s");
        let result = (|| {
            let socket = UnixListener::bind(&staging)?;
            socket.set_nonblocking(true)?;
            fs::set_permissions(&staging, fs::Permissions::from_mode(0o600))?;
            let metadata = staging.symlink_metadata()?;
            fs::hard_link(&staging, &path)?;
            Ok(Self {
                socket,
                path,
                identity: (metadata.dev(), metadata.ino()),
            })
        })();
        let _ = fs::remove_file(staging);
        let _ = fs::remove_dir(private);
        result
    }

    pub(super) fn accept(&self, worker: &Worker) -> io::Result<bool> {
        let (stream, _) = self.socket.accept()?;
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_millis(150)))?;
        let active = stream.try_clone()?;
        Ok(worker.client(
            &stream,
            |remaining| stream.set_write_timeout(Some(remaining)),
            move || {
                let _ = active.shutdown(Shutdown::Both);
            },
        ))
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if let Ok(metadata) = self.path.symlink_metadata()
            && metadata.file_type().is_socket()
            && (metadata.dev(), metadata.ino()) == self.identity
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}
