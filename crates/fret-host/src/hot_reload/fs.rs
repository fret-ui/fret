use crate::records;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::{self, Debug};
use std::fs::{self, File};
use std::io::{self, Read};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use fret_data::asset::{
    AssetBytes, AssetDirectory, AssetDiscovery, AssetProvider, AssetStatus, AssetUri,
    PackageRootError, PackageRoots,
};
use notify::{Config, Event, EventKindMask, RecommendedWatcher, RecursiveMode, Watcher};
use thiserror::Error;

#[cfg(target_os = "macos")]
#[path = "atomic_save.rs"]
mod atomic_save;

const MAX_ASSET_BYTES: u64 = 64 * 1024 * 1024;
const MAX_LINK_HOPS: usize = 40;
const RETRY_DELAYS_MS: [u64; 5] = [16, 32, 64, 128, 256];
const ERROR_SHARING_VIOLATION: i32 = 32;
const MAX_WATCH_PATHS: usize = 256;
const WATCH_OVERFLOW: u8 = 1;
const WATCH_ERROR_DROPPED: u8 = 2;

/// An error reported by the native filesystem watcher.
#[derive(Debug)]
pub struct WatchError(notify::Error);

impl fmt::Display for WatchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, formatter)
    }
}

impl std::error::Error for WatchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.source()
    }
}

#[doc(hidden)]
impl From<notify::Error> for WatchError {
    fn from(error: notify::Error) -> Self {
        Self(error)
    }
}

records! {
    /// Failure to open or watch an asset directory.
    #[derive(Debug, Error)]
    #[non_exhaustive]
    pub enum FsAssetError {
        #[error("asset directory `{path}`: {source}")]
        Root { path: PathBuf, source: io::Error },
        #[error(transparent)]
        Package(#[from] PackageRootError),
        #[error("asset retry timer: {0}")]
        RetryTimer(io::Error),
        #[error(transparent)]
        Watch(#[from] WatchError),
    }

    /// Changes to fetched assets and any filesystem watcher errors seen during this poll.
    #[derive(Debug, Default)]
    #[non_exhaustive]
    pub struct AssetChanges {
        pub changed: Vec<AssetUri>,
        /// Queries whose direct child names or availability changed.
        pub directories: Vec<AssetDirectory>,
        pub errors: Vec<WatchError>,
    }
}

struct Wake {
    queued: AtomicBool,
    call: Mutex<Box<dyn Fn() + Send>>,
}

impl Wake {
    fn new(call: impl Fn() + Send + 'static) -> Self {
        Self {
            queued: AtomicBool::new(false),
            call: Mutex::new(Box::new(call)),
        }
    }

    fn request(&self) {
        if !self.queued.swap(true, Ordering::AcqRel) {
            let result = {
                let call = self.call.lock().unwrap_or_else(|error| error.into_inner());
                catch_unwind(AssertUnwindSafe(&*call))
            };
            if let Err(payload) = result {
                self.begin_poll();
                // A custom panic payload may also panic in its destructor.
                if let Err(payload) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
                    std::mem::forget(payload);
                }
            }
        }
    }

    fn begin_poll(&self) {
        self.queued.store(false, Ordering::Release);
    }
}

impl std::fmt::Debug for Wake {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Wake").finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug)]
struct Retry {
    deadline: Instant,
    attempts: usize,
}

impl Retry {
    fn next(previous: Option<Self>, now: Instant) -> Option<Self> {
        let attempts = previous.map_or(0, |retry| retry.attempts + 1);
        let delay = *RETRY_DELAYS_MS.get(attempts)?;
        Some(Self {
            deadline: now + Duration::from_millis(delay),
            attempts,
        })
    }
}

#[derive(Debug)]
struct RetryTimer {
    schedule: Option<Sender<Option<Instant>>>,
    armed: Option<Instant>,
    thread: Option<JoinHandle<()>>,
}

impl RetryTimer {
    fn new(wake: Arc<Wake>) -> io::Result<Self> {
        let (schedule, updates) = mpsc::channel::<Option<Instant>>();
        let thread = thread::Builder::new()
            .name("fret-asset-retry".into())
            .spawn(move || {
                let mut deadline: Option<Instant> = None;
                loop {
                    deadline = match deadline {
                        Some(at) => match updates
                            .recv_timeout(at.saturating_duration_since(Instant::now()))
                        {
                            Ok(next) => next,
                            Err(RecvTimeoutError::Timeout) => {
                                wake.request();
                                None
                            }
                            Err(RecvTimeoutError::Disconnected) => break,
                        },
                        None => match updates.recv() {
                            Ok(next) => next,
                            Err(_) => break,
                        },
                    };
                }
            })?;
        Ok(Self {
            schedule: Some(schedule),
            armed: None,
            thread: Some(thread),
        })
    }

    fn arm(&mut self, deadline: Option<Instant>) {
        if self.armed != deadline {
            self.armed = deadline;
            if let Some(schedule) = &self.schedule {
                let _ = schedule.send(deadline);
            }
        }
    }
}

impl Drop for RetryTimer {
    fn drop(&mut self) {
        drop(self.schedule.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Debug)]
struct Location {
    path: PathBuf,
    root: PathBuf,
}

impl Location {
    fn new(root: PathBuf, uri: &AssetUri) -> Self {
        Self {
            path: root.join(uri.rel_path()),
            root,
        }
    }
}

#[derive(Debug)]
struct DirectorySnapshot {
    location: Option<Location>,
    watch_paths: Vec<PathBuf>,
    listing: AssetDiscovery,
    retry: Option<Retry>,
}

impl DirectorySnapshot {
    fn read(&mut self) -> io::Result<Vec<String>> {
        self.watch_paths.clear();
        let Some(Location { root, path }) = &self.location else {
            return Err(io::ErrorKind::NotFound.into());
        };
        self.watch_paths.push(watch_key(path));
        track_links(root, path, &mut self.watch_paths);
        list_directory(root, path, &mut self.watch_paths)
    }

    fn refresh(&mut self, result: io::Result<Vec<String>>, now: Instant, windows: bool) -> bool {
        let listing = match result {
            Ok(children) => AssetDiscovery::Entries(children),
            Err(error) => {
                if let Some(retry) = retry_read(&error, self.retry, now, windows) {
                    self.retry = Some(retry);
                    return false;
                }
                match error.kind() {
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => {
                        AssetDiscovery::Absent
                    }
                    io::ErrorKind::PermissionDenied => {
                        AssetDiscovery::Denied(error.to_string().into())
                    }
                    _ => AssetDiscovery::Failed(error.to_string().into()),
                }
            }
        };
        self.retry = None;
        if self.listing == listing {
            return false;
        }
        self.listing = listing;
        true
    }
}

fn list_directory(
    root: &Path,
    path: &Path,
    watch_paths: &mut Vec<PathBuf>,
) -> io::Result<Vec<String>> {
    let canonical = within_root(root, path)?;
    if canonical != path {
        watch_paths.push(watch_key(&canonical));
    }
    let mut children = Vec::new();
    for entry in fs::read_dir(&canonical)? {
        let name = entry?.file_name().into_string().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "asset directory contains a non-UTF-8 name",
            )
        })?;
        if children.len() == AssetDiscovery::MAX_ENTRIES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "asset directory entry limit exceeded",
            ));
        }
        children.push(name);
    }
    if within_root(root, path)? != canonical || within_root(root, &canonical)? != canonical {
        return Err(changed_during_read());
    }
    children.sort_unstable();
    Ok(children)
}

fn within_root(root: &Path, path: &Path) -> io::Result<PathBuf> {
    let canonical = path.canonicalize()?;
    if !canonical.starts_with(root) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "asset resolves outside its asset directory",
        ));
    }
    Ok(canonical)
}

#[derive(Debug)]
struct Snapshot {
    location: Option<Location>,
    watch_paths: Vec<PathBuf>,
    rev: u64,
    status: AssetStatus,
}

impl Snapshot {
    fn read(&mut self) -> io::Result<AssetBytes> {
        self.watch_paths.clear();
        let Some(Location { root, path }) = &self.location else {
            return Err(io::ErrorKind::NotFound.into());
        };
        let resolved = within_root(root, path);
        self.watch_paths.push(watch_key(path));
        match &resolved {
            Ok(canonical) if canonical != path => {
                self.watch_paths.push(watch_key(canonical));
                track_links(root, path, &mut self.watch_paths);
            }
            Err(_) => {
                track_links(root, path, &mut self.watch_paths);
            }
            _ => {}
        }
        read_checked(path, &resolved?, root)
    }

    fn update(&mut self, next: AssetStatus) -> bool {
        let unchanged = match (&self.status, &next) {
            (AssetStatus::Ready { bytes: old, .. }, AssetStatus::Ready { bytes: new, .. }) => {
                old.as_ref() == new.as_ref()
            }
            (AssetStatus::Error(old), AssetStatus::Error(new)) => old == new,
            (AssetStatus::Pending, AssetStatus::Pending)
            | (AssetStatus::NotFound, AssetStatus::NotFound) => true,
            _ => false,
        };
        if unchanged {
            return false;
        }
        self.rev += 1;
        self.status = next;
        true
    }
}

fn track_links(root: &Path, path: &Path, watch_paths: &mut Vec<PathBuf>) {
    let mut path = path.to_owned();
    for _ in 0..MAX_LINK_HOPS {
        let Some((link, destination)) = path
            .ancestors()
            .take_while(|ancestor| *ancestor != root)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .find_map(|prefix| prefix.read_link().ok().map(|dest| (prefix, dest)))
        else {
            break;
        };
        let Some(parent) = link.parent() else { break };
        let mut target = parent.join(destination);
        if let Ok(suffix) = path.strip_prefix(link)
            && !suffix.as_os_str().is_empty()
        {
            target.push(suffix);
        }
        let mut normalized = PathBuf::new();
        for component in target.components() {
            if component == Component::ParentDir {
                normalized.pop();
            } else {
                normalized.push(component);
            }
        }
        if !normalized.starts_with(root) || normalized == path {
            break;
        }
        let key = watch_key(&normalized);
        if !watch_paths.contains(&key) {
            watch_paths.push(key);
        }
        path = normalized;
    }
}

fn watch_key(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        path.to_str().map_or_else(
            || path.as_os_str().to_ascii_lowercase().into(),
            |path| path.to_lowercase().into(),
        )
    }
    #[cfg(not(windows))]
    path.to_owned()
}

fn changed_during_read() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "asset changed during read")
}

fn not_regular() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "expected a regular asset file")
}

fn bounded_bytes(mut reader: impl Read, len: u64, limit: u64) -> io::Result<Vec<u8>> {
    let too_large = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("asset exceeds the {limit}-byte limit"),
        )
    };
    if len > limit {
        return Err(too_large());
    }
    let mut bytes = vec![0; usize::try_from(len).map_err(|_| too_large())?];
    reader.read_exact(&mut bytes).map_err(|error| {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            changed_during_read()
        } else {
            error
        }
    })?;
    if reader.read(&mut [0])? != 0 {
        return Err(if len == limit {
            too_large()
        } else {
            changed_during_read()
        });
    }
    Ok(bytes)
}

struct OpenedAsset {
    file: File,
    #[cfg(windows)]
    _parents: Vec<File>,
}

impl OpenedAsset {
    #[cfg(windows)]
    fn open_pinned_path(root: &Path, path: &Path) -> io::Result<Self> {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

        const FILE_SHARE_READ: u32 = 0x1;
        const FILE_SHARE_WRITE: u32 = 0x2;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        const FILE_ATTRIBUTE_DEVICE: u32 = 0x40;

        let parent = path
            .parent()
            .filter(|parent| parent.starts_with(root))
            .ok_or_else(changed_during_read)?;
        let ancestors: Vec<_> = parent
            .ancestors()
            .take_while(|parent| parent.starts_with(root))
            .collect();
        let mut parents = Vec::with_capacity(ancestors.len());
        for parent in ancestors.into_iter().rev() {
            let directory = File::options()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(parent)?;
            let metadata = directory.metadata()?;
            if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            {
                return Err(changed_during_read());
            }
            parents.push(directory);
        }
        let file = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let attributes = file.metadata()?.file_attributes();
        if attributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE) != 0 {
            return Err(not_regular());
        }
        Ok(Self {
            file,
            _parents: parents,
        })
    }

    #[cfg(not(windows))]
    fn open(path: &Path) -> io::Result<Self> {
        let mut options = File::options();
        options.read(true);
        #[cfg(target_vendor = "apple")]
        {
            use std::os::unix::fs::OpenOptionsExt;
            const O_NOFOLLOW_ANY: i32 = 0x2000_0000;
            const O_NONBLOCK: i32 = 0x4;
            options.custom_flags(O_NOFOLLOW_ANY | O_NONBLOCK);
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            use std::os::unix::fs::OpenOptionsExt;
            const O_NONBLOCK: i32 = if cfg!(any(target_arch = "mips", target_arch = "mips64")) {
                0x80
            } else if cfg!(target_arch = "sparc64") {
                0x4000
            } else {
                0x800
            };
            options.custom_flags(O_NONBLOCK);
        }
        Ok(Self {
            file: options.open(path)?,
        })
    }
}

fn read_checked(logical: &Path, path: &Path, _root: &Path) -> io::Result<AssetBytes> {
    #[cfg(windows)]
    let opened = OpenedAsset::open_pinned_path(_root, path)?;
    let expected = fs::symlink_metadata(path)?;
    if !expected.is_file() {
        return Err(not_regular());
    }
    #[cfg(not(windows))]
    let opened = OpenedAsset::open(path)?;
    read_opened(logical, path, &expected, &opened.file)
}

fn read_opened(
    logical: &Path,
    path: &Path,
    expected: &fs::Metadata,
    file: &File,
) -> io::Result<AssetBytes> {
    let before = file.metadata()?;
    if !before.is_file() {
        return Err(not_regular());
    }
    verify_opened_path(logical, path, file, &before)?;
    if !same_file_version(expected, &before) {
        return Err(changed_during_read());
    }
    let bytes = bounded_bytes(file, before.len(), MAX_ASSET_BYTES)?;
    let after = file.metadata()?;
    verify_opened_path(logical, path, file, &after)?;
    if !same_file_version(&before, &after) {
        return Err(changed_during_read());
    }
    Ok(AssetBytes::Shared(bytes.into()))
}

fn verify_opened_path(
    logical: &Path,
    path: &Path,
    _file: &File,
    metadata: &fs::Metadata,
) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::os::fd::AsRawFd;
        let descriptor = Path::new("/proc/self/fd").join(_file.as_raw_fd().to_string());
        if descriptor.read_link()? != path {
            return Err(changed_during_read());
        }
    }
    if logical.canonicalize()? != path || !same_file_version(metadata, &fs::symlink_metadata(path)?)
    {
        return Err(changed_during_read());
    }
    Ok(())
}

fn same_file_version(expected: &fs::Metadata, actual: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let identity = |metadata: &fs::Metadata| {
            (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            )
        };
        if identity(expected) != identity(actual) {
            return false;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if expected.creation_time() != actual.creation_time() {
            return false;
        }
    }
    actual.is_file()
        && expected.len() == actual.len()
        && expected.modified().ok() == actual.modified().ok()
}

fn directory(path: &Path) -> Result<PathBuf, FsAssetError> {
    let canonical = path.canonicalize().map_err(|source| FsAssetError::Root {
        path: path.to_owned(),
        source,
    })?;
    if !canonical.is_dir() {
        return Err(FsAssetError::Root {
            path: canonical,
            source: io::ErrorKind::NotADirectory.into(),
        });
    }
    Ok(canonical)
}

fn retry_read(
    error: &io::Error,
    previous: Option<Retry>,
    now: Instant,
    windows: bool,
) -> Option<Retry> {
    if error.kind() == io::ErrorKind::Interrupted
        || windows && error.raw_os_error() == Some(ERROR_SHARING_VIOLATION)
    {
        return Retry::next(previous, now);
    }
    None
}

fn refresh_snapshot(
    asset: &mut Snapshot,
    result: io::Result<AssetBytes>,
    previous_retry: Option<Retry>,
    now: Instant,
    windows: bool,
) -> (bool, Option<Retry>) {
    let status = match result {
        Ok(bytes) => AssetStatus::Ready {
            bytes,
            rev: asset.rev + 1,
        },
        Err(error) => {
            if let Some(retry) = retry_read(&error, previous_retry, now, windows) {
                return (false, Some(retry));
            }
            if error.kind() == io::ErrorKind::NotFound {
                AssetStatus::NotFound
            } else {
                AssetStatus::Error(error.to_string().into())
            }
        }
    };
    (asset.update(status), None)
}

/// Filesystem lookup for package URIs without an explicit mount.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UnmappedPackagePolicy {
    /// Treat unmapped packages as absent from this provider.
    #[default]
    Reject,
    /// Look under the workspace root for packages in scopes with no registered mounts.
    WorkspaceFallback,
}

/// Synchronously serves assets from recursively watched directories.
///
/// Package URIs use explicit mounts by default. Polling publishes a revision only when a cached
/// asset's bytes or status change. Retriable reads preserve the last good snapshot until they
/// succeed or exhaust retries.
/// Fetching an evicted URI starts a newer revision so pinned source snapshots remain distinct.
/// Each file is limited to 64 MiB. Linux uses `/proc/self/fd` to verify the opened file path.
#[derive(Debug)]
pub struct FsAssetProvider {
    watcher: Box<dyn AssetWatcher>,
    root: PathBuf,
    package_roots: PackageRoots,
    packages: HashMap<String, PathBuf>,
    unmapped_packages: UnmappedPackagePolicy,
    #[cfg(target_os = "macos")]
    atomic_save: Option<atomic_save::AtomicSaveWatch>,
    events: Receiver<notify::Result<Event>>,
    watch_overflow: Arc<AtomicU8>,
    watch_paths: HashSet<PathBuf>,
    wake: Arc<Wake>,
    timer: RetryTimer,
    retries: HashMap<AssetUri, Retry>,
    assets: HashMap<AssetUri, Snapshot>,
    directories: HashMap<AssetDirectory, DirectorySnapshot>,
    changed_directories: BTreeSet<AssetDirectory>,
    // Seed new cache entries above every published revision, including evicted entries.
    revision_watermark: u64,
    changed: BTreeSet<AssetUri>,
    watch_errors: Vec<WatchError>,
}

trait AssetWatcher: Watcher + Send + Debug {}
impl<W: Watcher + Send + Debug> AssetWatcher for W {}

fn queue_watch_event(
    send: &mpsc::SyncSender<notify::Result<Event>>,
    overflow: &AtomicU8,
    wake: &Wake,
    result: notify::Result<Event>,
) {
    if result
        .as_ref()
        .is_ok_and(|event| event.paths.len() > MAX_WATCH_PATHS)
    {
        overflow.fetch_or(WATCH_OVERFLOW, Ordering::Release);
    } else {
        match send.try_send(result) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(event)) => {
                let flag = if event.is_err() {
                    WATCH_ERROR_DROPPED
                } else {
                    WATCH_OVERFLOW
                };
                overflow.fetch_or(flag, Ordering::Release);
            }
            Err(mpsc::TrySendError::Disconnected(_)) => return,
        }
    }
    wake.request();
}

impl FsAssetProvider {
    pub fn new(root: impl AsRef<Path>) -> Result<Self, FsAssetError> {
        Self::with_wakeup(root, || {})
    }

    /// Invokes `wake` when a poll is needed. The callback may run on a background thread.
    /// Call [`Self::poll_changes`] to consume the wake and rearm notifications.
    /// On macOS, failure to start the native event stream uses a polling watcher.
    pub fn with_wakeup(
        root: impl AsRef<Path>,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self, FsAssetError> {
        Self::with_wakeup_and_package_policy(root, UnmappedPackagePolicy::Reject, wake)
    }

    /// Watches a workspace with an early wake for atomic saves in its root directory.
    /// On macOS a directory notification can arrive before the recursive event stream.
    pub fn with_atomic_save_wakeup(
        root: impl AsRef<Path>,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self, FsAssetError> {
        let assets = Self::with_wakeup(root, wake)?;
        #[cfg(target_os = "macos")]
        let assets = {
            let mut assets = assets;
            assets.watch_atomic_saves()?;
            assets
        };
        Ok(assets)
    }

    #[cfg(target_os = "macos")]
    fn watch_atomic_saves(&mut self) -> Result<(), FsAssetError> {
        let wake = Arc::clone(&self.wake);
        self.atomic_save = Some(
            atomic_save::AtomicSaveWatch::new(&self.root, move || wake.request())
                .map_err(notify::Error::io)
                .map_err(WatchError::from)?,
        );
        Ok(())
    }

    /// Opens a watched workspace with an explicit policy for unmapped packages.
    pub fn with_wakeup_and_package_policy(
        root: impl AsRef<Path>,
        unmapped_packages: UnmappedPackagePolicy,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self, FsAssetError> {
        let root = root.as_ref();
        let wake = Arc::new(Wake::new(wake));
        #[cfg(target_os = "macos")]
        {
            match Self::with_watch_config::<RecommendedWatcher>(
                root,
                unmapped_packages,
                Arc::clone(&wake),
                Config::default(),
            ) {
                Err(FsAssetError::Watch(error))
                    if matches!(error.0.kind, notify::ErrorKind::WatchStartFailed) =>
                {
                    let config = Config::default()
                        .with_poll_interval(Duration::from_millis(500))
                        .with_compare_contents(true);
                    Self::with_watch_config::<notify::PollWatcher>(
                        root,
                        unmapped_packages,
                        wake,
                        config,
                    )
                }
                result => result,
            }
        }
        #[cfg(not(target_os = "macos"))]
        Self::with_watch_config::<RecommendedWatcher>(
            root,
            unmapped_packages,
            wake,
            Config::default(),
        )
    }

    #[cfg(test)]
    fn with_watcher<W: AssetWatcher + 'static>(
        root: &Path,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self, FsAssetError> {
        Self::with_watch_config::<W>(
            root,
            UnmappedPackagePolicy::Reject,
            Arc::new(Wake::new(wake)),
            Config::default(),
        )
    }

    fn with_watch_config<W: AssetWatcher + 'static>(
        root: &Path,
        unmapped_packages: UnmappedPackagePolicy,
        wake: Arc<Wake>,
        config: Config,
    ) -> Result<Self, FsAssetError> {
        let root = directory(root)?;
        let watcher_wake = Arc::clone(&wake);
        let (send, events) = mpsc::sync_channel(MAX_WATCH_PATHS);
        let watch_overflow = Arc::new(AtomicU8::new(0));
        let overflow = Arc::clone(&watch_overflow);
        let config = config
            .with_follow_symlinks(false)
            .with_event_kinds(EventKindMask::CORE | EventKindMask::ACCESS_CLOSE);
        let mut watcher = W::new(
            move |result: notify::Result<Event>| {
                queue_watch_event(&send, &overflow, &watcher_wake, result);
            },
            config,
        )
        .map_err(WatchError::from)?;
        watcher
            .watch(&root, RecursiveMode::Recursive)
            .map_err(WatchError::from)?;
        let timer = RetryTimer::new(Arc::clone(&wake)).map_err(FsAssetError::RetryTimer)?;
        Ok(Self {
            watcher: Box::new(watcher),
            root,
            package_roots: PackageRoots::new(),
            packages: HashMap::new(),
            unmapped_packages,
            #[cfg(target_os = "macos")]
            atomic_save: None,
            events,
            watch_overflow,
            watch_paths: HashSet::new(),
            wake,
            timer,
            retries: HashMap::new(),
            assets: HashMap::new(),
            directories: HashMap::new(),
            changed_directories: BTreeSet::new(),
            revision_watermark: 0,
            changed: BTreeSet::new(),
            watch_errors: Vec::new(),
        })
    }

    /// Maps `@org/pkg/...` to an existing directory and watches it if necessary.
    /// Previously fetched URIs in the package are refreshed and reported on the next poll.
    pub fn mount_package(
        &mut self,
        package: &str,
        path: impl AsRef<Path>,
    ) -> Result<(), FsAssetError> {
        let mut package_roots = self.package_roots.clone();
        package_roots.insert(package)?;
        let root = directory(path.as_ref())?;
        if self.packages.get(package) == Some(&root) {
            return Ok(());
        }
        if !root.starts_with(&self.root) && !self.packages.values().any(|path| *path == root) {
            self.watcher
                .watch(&root, RecursiveMode::Recursive)
                .map_err(WatchError::from)?;
        }
        if package_roots != self.package_roots {
            self.invalidate_changed_boundaries(&package_roots);
            self.package_roots = package_roots;
        }
        if let Some(old) = self.packages.insert(package.to_owned(), root.clone())
            && !old.starts_with(&self.root)
            && !self.packages.values().any(|path| *path == old)
            && let Err(error) = self.watcher.unwatch(&old)
        {
            self.watch_errors.push(error.into());
        }
        let now = Instant::now();
        for (uri, asset) in &mut self.assets {
            if uri.package_id() == Some(package) {
                asset.location = Some(Location::new(root.clone(), uri));
                self.retries.remove(uri);
                let result = asset.read();
                let (changed, retry) = refresh_snapshot(asset, result, None, now, cfg!(windows));
                if let Some(retry) = retry {
                    self.retries.insert(uri.clone(), retry);
                }
                if changed || (retry.is_some() && asset.update(AssetStatus::Pending)) {
                    self.revision_watermark = self.revision_watermark.max(asset.rev);
                    self.changed.insert(uri.clone());
                }
            }
        }
        self.directories.retain(|directory, _| {
            let affected = directory.package_id() == Some(package)
                || AssetDirectory::new(&self.package_roots, directory.as_str()).as_ref()
                    != Ok(directory);
            if affected {
                self.changed_directories.insert(directory.clone());
            }
            !affected
        });
        self.arm_timer();
        if !self.changed_directories.is_empty()
            || !self.changed.is_empty()
            || !self.watch_errors.is_empty()
        {
            self.wake.request();
        }
        Ok(())
    }

    fn invalidate_changed_boundaries(&mut self, roots: &PackageRoots) {
        // Registering a scoped package can invalidate unresolved package names.
        // Notify consumers of the old URI so they reload against the new boundary.
        self.assets.retain(|uri, _| {
            if roots
                .resolve(uri.as_str())
                .is_ok_and(|resolved| resolved == *uri)
            {
                return true;
            }
            self.retries.remove(uri);
            self.changed.insert(uri.clone());
            false
        });
    }

    /// Drops a cached snapshot and cancels any pending refresh for the URI.
    pub fn evict(&mut self, uri: &AssetUri) -> bool {
        self.changed.remove(uri);
        if self.retries.remove(uri).is_some() {
            self.arm_timer();
        }
        self.assets.remove(uri).is_some()
    }

    /// Keeps only cached snapshots referenced by the given active URIs.
    pub fn retain_active<'uri>(&mut self, active: impl IntoIterator<Item = &'uri AssetUri>) {
        let active: HashSet<&AssetUri> = active.into_iter().collect();
        self.assets.retain(|uri, _| active.contains(uri));
        self.changed.retain(|uri| active.contains(uri));
        self.retries.retain(|uri, _| active.contains(uri));
        self.arm_timer();
    }

    /// Keeps only directory listings observed by the given active consumers.
    pub fn retain_directories<'directory>(
        &mut self,
        active: impl IntoIterator<Item = &'directory AssetDirectory>,
    ) {
        let active: HashSet<_> = active.into_iter().collect();
        self.directories
            .retain(|directory, _| active.contains(directory));
        self.changed_directories
            .retain(|directory| active.contains(directory));
        self.arm_timer();
    }

    fn location(&self, package: Option<&str>, relative: &str) -> Option<Location> {
        let root = match package {
            Some(package) => match self.packages.get(package) {
                Some(root) => root.clone(),
                None if self.unmapped_packages == UnmappedPackagePolicy::WorkspaceFallback => {
                    self.root.join(package)
                }
                None => return None,
            },
            None => self.root.clone(),
        };
        let path = root.join(relative);
        Some(Location { root, path })
    }

    fn arm_timer(&mut self) {
        self.timer.arm(
            self.retries
                .values()
                .copied()
                .chain(
                    self.directories
                        .values()
                        .filter_map(|snapshot| snapshot.retry),
                )
                .map(|retry| retry.deadline)
                .min(),
        );
    }

    /// Coalesces pending events, refreshing only affected snapshots and retries that are due.
    pub fn poll_changes(&mut self) -> AssetChanges {
        self.poll_with(Instant::now, Snapshot::read, cfg!(windows))
    }

    fn poll_with(
        &mut self,
        now: impl FnOnce() -> Instant,
        read: impl FnMut(&mut Snapshot) -> io::Result<AssetBytes>,
        windows: bool,
    ) -> AssetChanges {
        self.poll_with_directory(now, read, DirectorySnapshot::read, windows)
    }

    fn poll_with_directory(
        &mut self,
        now: impl FnOnce() -> Instant,
        mut read: impl FnMut(&mut Snapshot) -> io::Result<AssetBytes>,
        mut read_directory: impl FnMut(&mut DirectorySnapshot) -> io::Result<Vec<String>>,
        windows: bool,
    ) -> AssetChanges {
        self.wake.begin_poll();
        let mut errors = std::mem::take(&mut self.watch_errors);
        let paths = &mut self.watch_paths;
        paths.clear();
        let overflow = self.watch_overflow.swap(0, Ordering::AcqRel);
        let mut rescan = overflow != 0;
        if overflow & WATCH_ERROR_DROPPED != 0 {
            errors.push(
                notify::Error::generic(
                    "Asset watcher errors were dropped because the event queue was full",
                )
                .into(),
            );
        }
        #[cfg(target_os = "macos")]
        if let Some(watch) = &self.atomic_save
            && watch.take_changed()
        {
            paths.insert(watch_key(&self.root));
        }
        let mut drained = 0;
        for event in self.events.try_iter().take(MAX_WATCH_PATHS) {
            drained += 1;
            match event {
                Ok(event) => {
                    rescan |= event.need_rescan() || event.paths.is_empty();
                    if rescan {
                        continue;
                    }
                    for path in event.paths.iter().map(|path| watch_key(path)) {
                        if paths.len() == MAX_WATCH_PATHS && !paths.contains(&path) {
                            rescan = true;
                            break;
                        }
                        paths.insert(path);
                    }
                }
                Err(error) => {
                    rescan = true;
                    errors.push(error.into());
                }
            }
        }
        if drained == MAX_WATCH_PATHS {
            self.wake.request();
        }
        let now = now();
        if rescan || !paths.is_empty() || self.retries.values().any(|retry| retry.deadline <= now) {
            for (uri, asset) in &mut self.assets {
                let retry = self.retries.get(uri).copied();
                let affected = retry.map_or_else(
                    || {
                        rescan
                            || asset.watch_paths.iter().any(|path| {
                                path.ancestors().any(|ancestor| paths.contains(ancestor))
                            })
                    },
                    |retry| retry.deadline <= now,
                );
                if !affected || asset.location.is_none() {
                    continue;
                }
                let result = read(asset);
                let (changed, next) = refresh_snapshot(asset, result, retry, now, windows);
                if let Some(next) = next {
                    self.retries.insert(uri.clone(), next);
                } else if retry.is_some() {
                    self.retries.remove(uri);
                }
                if changed {
                    self.revision_watermark = self.revision_watermark.max(asset.rev);
                    self.changed.insert(uri.clone());
                }
            }
        }
        for (directory, snapshot) in &mut self.directories {
            let affected = snapshot.retry.map_or_else(
                || {
                    rescan
                        || snapshot.watch_paths.iter().any(|path| {
                            path.ancestors().any(|ancestor| paths.contains(ancestor))
                                || paths.iter().any(|changed| changed.parent() == Some(path))
                        })
                },
                |retry| retry.deadline <= now,
            );
            if affected {
                let result = read_directory(snapshot);
                if snapshot.refresh(result, now, windows) {
                    self.changed_directories.insert(directory.clone());
                }
            }
        }
        self.arm_timer();
        AssetChanges {
            changed: std::mem::take(&mut self.changed).into_iter().collect(),
            directories: std::mem::take(&mut self.changed_directories)
                .into_iter()
                .collect(),
            errors,
        }
    }

    fn discover_with(
        &mut self,
        directory: &AssetDirectory,
        read: impl FnOnce(&mut DirectorySnapshot) -> io::Result<Vec<String>>,
        now: Instant,
        windows: bool,
    ) -> AssetDiscovery {
        if directory.scheme().is_some() {
            return AssetDiscovery::Denied("unmapped asset directory scheme".into());
        }
        if AssetDirectory::new(&self.package_roots, directory.as_str()).as_ref() != Ok(directory) {
            return AssetDiscovery::Denied("unmapped asset directory".into());
        }
        if let Some(snapshot) = self.directories.get(directory) {
            return snapshot.listing.clone();
        }
        let mut snapshot = DirectorySnapshot {
            location: self.location(directory.package_id(), directory.rel_path()),
            watch_paths: Vec::new(),
            listing: AssetDiscovery::Pending,
            retry: None,
        };
        let result = read(&mut snapshot);
        snapshot.refresh(result, now, windows);
        let listing = snapshot.listing.clone();
        self.directories.insert(directory.clone(), snapshot);
        self.arm_timer();
        listing
    }
}

impl AssetProvider for FsAssetProvider {
    fn package_roots(&self) -> &PackageRoots {
        &self.package_roots
    }

    fn discover(&mut self, directory: &AssetDirectory) -> AssetDiscovery {
        self.discover_with(
            directory,
            DirectorySnapshot::read,
            Instant::now(),
            cfg!(windows),
        )
    }

    fn fetch(&mut self, uri: &str) -> AssetStatus {
        let uri = match self.package_roots.resolve(uri) {
            Ok(uri) => uri,
            Err(error) => return AssetStatus::Error(error.to_string().into()),
        };
        if let Some(asset) = self.assets.get(&uri) {
            return asset.status.clone();
        }
        let mut asset = Snapshot {
            location: self.location(uri.package_id(), uri.rel_path()),
            watch_paths: Vec::new(),
            rev: self.revision_watermark,
            status: AssetStatus::Pending,
        };
        let result = asset.read();
        let (_, retry) = refresh_snapshot(&mut asset, result, None, Instant::now(), cfg!(windows));
        if let Some(retry) = retry {
            self.retries.insert(uri.clone(), retry);
            self.arm_timer();
        }
        let status = asset.status.clone();
        self.revision_watermark = self.revision_watermark.max(asset.rev);
        self.assets.insert(uri, asset);
        status
    }

    fn revision(&self, uri: &str) -> Option<u64> {
        self.assets
            .get(&self.package_roots.resolve(uri).ok()?)
            .map(|asset| asset.rev)
    }

    fn release(&mut self, uri: &AssetUri) {
        self.evict(uri);
    }
}

#[cfg(test)]
#[path = "test_support/reload_fs.rs"]
mod tests;
