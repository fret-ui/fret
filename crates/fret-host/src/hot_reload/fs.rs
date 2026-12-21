use crate::records;
use std::collections::{HashMap, HashSet};
use std::fmt::{self, Debug};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use fret_data::asset::{
    AssetBytes, AssetDirectory, AssetDiscovery, AssetProvider, AssetStatus, AssetUri,
    PackageRootError, PackageRoots,
};
use fret_data::liveops::{LiveOpsBudget, LiveOpsError, LiveOpsPatchManifest};
use notify::{Config, Event, EventKindMask, RecommendedWatcher, RecursiveMode, Watcher};
use thiserror::Error;

mod changes;
mod worker;

pub use changes::AssetCursor;
use changes::ChangeLog;
use worker::{Loader, Wake, WakeSignal};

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
#[derive(Clone, Debug)]
pub struct WatchError(Arc<notify::Error>);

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
        Self(Arc::new(error))
    }
}

records! {
    /// Failure to open, watch, or stage filesystem assets.
    #[derive(Debug, Error)]
    #[non_exhaustive]
    pub enum FsAssetError {
        #[error("asset directory `{path}`: {source}")]
        Root { path: PathBuf, source: io::Error },
        #[error(transparent)]
        Package(#[from] PackageRootError),
        #[error("asset retry timer: {0}")]
        RetryTimer(io::Error),
        #[error("asset worker: {0}")]
        Worker(io::Error),
        #[error(transparent)]
        Watch(#[from] WatchError),
        /// The declared patch exceeds its staging budget.
        #[error(transparent)]
        LiveOpsBudget(#[from] LiveOpsError),
        /// The payload could not be read from an admitted root within its size limit.
        #[error("staging LiveOps payload {uri}: {source}")]
        LiveOpsPayload {
            /// The requested asset URI.
            uri: AssetUri,
            /// The filesystem read or confinement error.
            source: io::Error,
        },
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

#[derive(Clone, Debug)]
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

#[derive(Clone, Debug)]
struct DirectorySnapshot {
    load_id: u64,
    needs_read: bool,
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

#[derive(Clone, Debug)]
struct Snapshot {
    load_id: u64,
    needs_read: bool,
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

fn read_checked(logical: &Path, path: &Path, root: &Path) -> io::Result<AssetBytes> {
    read_checked_with_limit(logical, path, root, MAX_ASSET_BYTES)
}

fn read_checked_with_limit(
    logical: &Path,
    path: &Path,
    _root: &Path,
    limit: u64,
) -> io::Result<AssetBytes> {
    #[cfg(windows)]
    let opened = OpenedAsset::open_pinned_path(_root, path)?;
    let expected = fs::symlink_metadata(path)?;
    if !expected.is_file() {
        return Err(not_regular());
    }
    #[cfg(not(windows))]
    let opened = OpenedAsset::open(path)?;
    read_opened_with_limit(logical, path, &expected, &opened.file, limit)
}

#[cfg(all(test, unix))]
fn read_opened(
    logical: &Path,
    path: &Path,
    expected: &fs::Metadata,
    file: &File,
) -> io::Result<AssetBytes> {
    read_opened_with_limit(logical, path, expected, file, MAX_ASSET_BYTES)
}

fn read_opened_with_limit(
    logical: &Path,
    path: &Path,
    expected: &fs::Metadata,
    file: &File,
    limit: u64,
) -> io::Result<AssetBytes> {
    let before = file.metadata()?;
    if !before.is_file() {
        return Err(not_regular());
    }
    verify_opened_path(logical, path, file, &before)?;
    if !same_file_version(expected, &before) {
        return Err(changed_during_read());
    }
    let bytes = bounded_bytes(file, before.len(), limit)?;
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

#[derive(Debug)]
struct FileRead {
    uri: AssetUri,
    snapshot: Snapshot,
    retry: Option<Retry>,
    changed: bool,
}

impl FileRead {
    fn new(uri: AssetUri, snapshot: Snapshot, retry: Option<Retry>) -> Self {
        Self {
            uri,
            snapshot,
            retry,
            changed: false,
        }
    }

    fn load(
        &mut self,
        read: impl FnOnce(&mut Snapshot) -> io::Result<AssetBytes>,
        now: Instant,
        windows: bool,
    ) {
        let result = read(&mut self.snapshot);
        (self.changed, self.retry) =
            refresh_snapshot(&mut self.snapshot, result, self.retry, now, windows);
        self.snapshot.needs_read = false;
    }
}

#[derive(Debug)]
struct DirectoryRead {
    directory: AssetDirectory,
    snapshot: DirectorySnapshot,
    changed: bool,
}

impl DirectoryRead {
    fn new(directory: AssetDirectory, snapshot: DirectorySnapshot) -> Self {
        Self {
            directory,
            snapshot,
            changed: false,
        }
    }

    fn load(
        &mut self,
        read: impl FnOnce(&mut DirectorySnapshot) -> io::Result<Vec<String>>,
        now: Instant,
        windows: bool,
    ) {
        let result = read(&mut self.snapshot);
        self.changed = self.snapshot.refresh(result, now, windows);
        self.snapshot.needs_read = false;
    }
}

#[derive(Debug, Default)]
struct RefreshBatch {
    files: Vec<FileRead>,
    directories: Vec<DirectoryRead>,
}

impl RefreshBatch {
    fn is_empty(&self) -> bool {
        self.files.is_empty() && self.directories.is_empty()
    }

    fn load(
        mut self,
        now: Instant,
        mut read: impl FnMut(&mut Snapshot) -> io::Result<AssetBytes>,
        mut read_directory: impl FnMut(&mut DirectorySnapshot) -> io::Result<Vec<String>>,
        windows: bool,
        stopped: &AtomicBool,
    ) -> Self {
        for file in &mut self.files {
            if stopped.load(Ordering::Relaxed) {
                return Self::default();
            }
            file.load(&mut read, now, windows);
        }
        for directory in &mut self.directories {
            if stopped.load(Ordering::Relaxed) {
                return Self::default();
            }
            directory.load(&mut read_directory, now, windows);
        }
        self
    }

    fn load_native(self, stopped: &AtomicBool) -> Self {
        self.load(
            Instant::now(),
            Snapshot::read,
            DirectorySnapshot::read,
            cfg!(windows),
            stopped,
        )
    }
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

/// Serves cached assets from recursively watched directories.
///
/// A worker reads files and enumerates directories. Polling publishes finished refreshes without
/// waiting for the worker. The default cold lookup waits for the first snapshot.
/// Use [`Self::with_background_loading`] for nonblocking lookups on an event loop.
///
/// Package URIs use explicit mounts by default. A revision changes only when a cached asset's
/// bytes or status change. Retriable refreshes keep the last good snapshot until they succeed or
/// exhaust retries.
/// Fetching an evicted URI starts a newer revision so pinned source snapshots remain distinct.
/// Each file is limited to 64 MiB. Linux uses `/proc/self/fd` to verify the opened file path.
///
/// Dropping signals cancellation and waits up to 500 ms per worker to join the loader
/// and wake threads. A worker that exceeds its budget is detached. A callback dropping
/// its own provider skips the self-join. Already admitted callbacks may outlive the
/// provider, so keep their resources alive until they return. See [`Self::with_wakeup`].
#[derive(Debug)]
pub struct FsAssetProvider {
    watcher: Option<Box<dyn AssetWatcher>>,
    root: PathBuf,
    package_roots: PackageRoots,
    packages: HashMap<String, PathBuf>,
    unmapped_packages: UnmappedPackagePolicy,
    #[cfg(target_os = "macos")]
    atomic_save: Option<atomic_save::AtomicSaveWatch>,
    events: Receiver<notify::Result<Event>>,
    watch_overflow: Arc<AtomicU8>,
    watch_paths: HashSet<PathBuf>,
    loader: Loader,
    wake: Wake,
    inflight: Option<Receiver<RefreshBatch>>,
    background_loading: bool,
    has_unread_snapshots: bool,
    next_load_id: u64,
    retries: HashMap<AssetUri, Retry>,
    assets: HashMap<AssetUri, Snapshot>,
    directories: HashMap<AssetDirectory, DirectorySnapshot>,
    // Seed new cache entries above every published revision, including evicted entries.
    revision_watermark: u64,
    changes: ChangeLog,
}

trait AssetWatcher: Watcher + Send + Debug {}
impl<W: Watcher + Send + Debug> AssetWatcher for W {}

fn queue_watch_event(
    send: &mpsc::SyncSender<notify::Result<Event>>,
    overflow: &AtomicU8,
    wake: &WakeSignal,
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

fn watch_root<W: AssetWatcher + 'static>(
    root: &Path,
    config: Config,
    deliver: impl FnMut(notify::Result<Event>) + Send + 'static,
) -> Result<Box<dyn AssetWatcher>, WatchError> {
    let config = config
        .with_follow_symlinks(false)
        .with_event_kinds(EventKindMask::CORE | EventKindMask::ACCESS_CLOSE);
    let mut watcher = W::new(deliver, config)?;
    watcher.watch(root, RecursiveMode::Recursive)?;
    Ok(Box::new(watcher))
}

impl FsAssetProvider {
    pub fn new(root: impl AsRef<Path>) -> Result<Self, FsAssetError> {
        Self::with_wakeup(root, || {})
    }

    /// Reads a manifest's payloads synchronously from the workspace and mounted packages.
    /// Each file must stay within its registered root and satisfy both the provider's
    /// file limit and the declared length as an upper bound. Pass the returned bytes
    /// to [LiveOpsOverlay::prepare](fret_data::LiveOpsOverlay::prepare) for exact length,
    /// digest, and generation checks.
    pub fn stage_liveops_payloads(
        &self,
        manifest: &LiveOpsPatchManifest,
        budget: &LiveOpsBudget,
    ) -> Result<HashMap<AssetUri, AssetBytes>, FsAssetError> {
        manifest.validate_budget(budget)?;
        let mut payloads = HashMap::with_capacity(manifest.entries().len());
        for entry in manifest.entries() {
            let uri = entry.uri();
            let read = || {
                if uri.scheme().is_some() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "expected a filesystem asset URI",
                    ));
                }
                let root = match uri.package_id() {
                    Some(package) => self.packages.get(package).ok_or(io::ErrorKind::NotFound)?,
                    None => &self.root,
                };
                let logical = root.join(uri.rel_path());
                let canonical = within_root(root, &logical)?;
                let limit = MAX_ASSET_BYTES.min(entry.byte_len() as u64);
                read_checked_with_limit(&logical, &canonical, root, limit)
            };
            let bytes = read().map_err(|source| FsAssetError::LiveOpsPayload {
                uri: uri.clone(),
                source,
            })?;
            payloads.insert(uri.clone(), bytes);
        }
        Ok(payloads)
    }

    /// Invokes `wake` on a background thread when a poll is needed. The callback may re-enter
    /// the provider. Drop signals cancellation and waits up to 500 ms for the wake
    /// thread unless called on that thread. An admitted callback may start or finish
    /// after drop returns. Have it own its resources or check their availability.
    /// If `wake` acquires a mutex that owns the provider, take the provider out of that mutex
    /// and release the guard before dropping it. See [`Self::stop_wake`].
    /// Poll changes to rearm notifications for subsequent work.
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
        let wake = self.wake.signal();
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
        Self::with_watch_config::<RecommendedWatcher>(
            root.as_ref(),
            unmapped_packages,
            wake,
            Config::default(),
        )
    }

    /// Makes cold file and directory lookups return `Pending` while the worker loads them.
    /// Poll changes after a wake to publish their results. Cached lookups stay immediate.
    pub fn with_background_loading(mut self) -> Self {
        self.background_loading = true;
        self
    }

    /// Signals the wake thread to stop and permanently closes callback admission.
    /// This returns immediately. Drop waits up to 500 ms for the wake thread unless
    /// dropping from the callback itself. An admitted callback may run past both
    /// calls and needs access to its resources until it returns. Release any mutex
    /// the callback acquires before dropping the provider.
    pub fn stop_wake(&self) {
        self.wake.stop();
    }

    /// Starts a new subscriber at the currently published epoch.
    pub fn subscribe(&mut self) -> AssetCursor {
        self.changes.subscribe()
    }

    /// The current epoch of the published filesystem snapshots and watcher errors.
    pub fn change_epoch(&self) -> u64 {
        self.changes.epoch()
    }

    #[cfg(test)]
    fn with_watcher<W: AssetWatcher + 'static>(
        root: &Path,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self, FsAssetError> {
        Self::with_watch_config::<W>(root, UnmappedPackagePolicy::Reject, wake, Config::default())
    }

    fn with_watch_config<W: AssetWatcher + 'static>(
        root: &Path,
        unmapped_packages: UnmappedPackagePolicy,
        wake: impl Fn() + Send + 'static,
        config: Config,
    ) -> Result<Self, FsAssetError> {
        let root = directory(root)?;
        let wake = Wake::new(wake).map_err(FsAssetError::Worker)?;
        let loader = Loader::new(wake.signal()).map_err(FsAssetError::Worker)?;
        let watcher_wake = wake.signal();
        let (send, events) = mpsc::sync_channel(MAX_WATCH_PATHS);
        let watch_overflow = Arc::new(AtomicU8::new(0));
        let overflow = Arc::clone(&watch_overflow);
        let watched = root.clone();
        let watcher = loader.load(move || {
            let deliver = move |result| {
                queue_watch_event(&send, &overflow, &watcher_wake, result);
            };
            #[cfg(not(target_os = "macos"))]
            let watcher = watch_root::<W>(&watched, config, deliver);
            #[cfg(target_os = "macos")]
            let watcher = match watch_root::<W>(&watched, config, deliver.clone()) {
                Err(error) if matches!(error.0.kind, notify::ErrorKind::WatchStartFailed) => {
                    let config = Config::default()
                        .with_poll_interval(Duration::from_millis(500))
                        .with_compare_contents(true);
                    watch_root::<notify::PollWatcher>(&watched, config, deliver)
                }
                result => result,
            };
            watcher
        })?;
        Ok(Self {
            watcher: Some(watcher),
            root,
            package_roots: PackageRoots::new(),
            packages: HashMap::new(),
            unmapped_packages,
            #[cfg(target_os = "macos")]
            atomic_save: None,
            events,
            watch_overflow,
            watch_paths: HashSet::new(),
            loader,
            wake,
            inflight: None,
            background_loading: false,
            has_unread_snapshots: false,
            next_load_id: 0,
            retries: HashMap::new(),
            assets: HashMap::new(),
            directories: HashMap::new(),
            revision_watermark: 0,
            changes: ChangeLog::default(),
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
        let path = path.as_ref().to_owned();
        let root = self.loader.load(move || directory(&path))?;
        if self.packages.get(package) == Some(&root) {
            return Ok(());
        }
        if !root.starts_with(&self.root) && !self.packages.values().any(|path| *path == root) {
            let root = root.clone();
            self.update_watcher(move |watcher| watcher.watch(&root, RecursiveMode::Recursive))?;
        }
        let mut changes = AssetChanges::default();
        if package_roots != self.package_roots {
            self.invalidate_changed_boundaries(&package_roots, &mut changes);
            self.package_roots = package_roots;
        }
        if let Some(old) = self.packages.insert(package.to_owned(), root.clone())
            && !old.starts_with(&self.root)
            && !self.packages.values().any(|path| *path == old)
            && let Err(error) = self.update_watcher(move |watcher| watcher.unwatch(&old))
        {
            changes.errors.push(error);
        }
        let mut batch = RefreshBatch::default();
        for (uri, asset) in &mut self.assets {
            if uri.package_id() == Some(package) {
                self.next_load_id += 1;
                asset.load_id = self.next_load_id;
                asset.location = Some(Location::new(root.clone(), uri));
                asset.watch_paths.clear();
                asset.needs_read = true;
                self.retries.remove(uri);
                if self.background_loading {
                    if asset.update(AssetStatus::Pending) {
                        self.revision_watermark = self.revision_watermark.max(asset.rev);
                        changes.changed.push(uri.clone());
                    }
                    self.has_unread_snapshots = true;
                } else {
                    batch
                        .files
                        .push(FileRead::new(uri.clone(), asset.clone(), None));
                }
            }
        }
        self.directories.retain(|directory, _| {
            let affected = directory.package_id() == Some(package)
                || AssetDirectory::new(&self.package_roots, directory.as_str()).as_ref()
                    != Ok(directory);
            if affected {
                changes.directories.push(directory.clone());
            }
            !affected
        });
        if !batch.is_empty() {
            let mut batch = self
                .loader
                .submit(false, |stop| batch.load_native(stop))
                .recv()
                .expect("asset loader stopped");
            for file in &mut batch.files {
                if file.retry.is_some() {
                    file.changed |= file.snapshot.update(AssetStatus::Pending);
                }
            }
            self.apply_refresh(batch, &mut changes);
        }
        let before = self.change_epoch();
        self.changes.publish(changes);
        self.arm_retry();
        if self.change_epoch() != before {
            self.wake.request();
        }
        if self.background_loading {
            self.schedule_refresh();
        }
        Ok(())
    }

    fn update_watcher(
        &mut self,
        update: impl FnOnce(&mut dyn AssetWatcher) -> notify::Result<()> + Send + 'static,
    ) -> Result<(), WatchError> {
        let mut watcher = self.watcher.take().expect("mounted asset watcher");
        let (watcher, result) = self.loader.load(move || {
            let result = update(watcher.as_mut());
            (watcher, result)
        });
        self.watcher = Some(watcher);
        result.map_err(WatchError::from)
    }

    fn invalidate_changed_boundaries(&mut self, roots: &PackageRoots, changes: &mut AssetChanges) {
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
            changes.changed.push(uri.clone());
            false
        });
    }

    /// Drops a cached snapshot and cancels any pending refresh for the URI.
    pub fn evict(&mut self, uri: &AssetUri) -> bool {
        if self.retries.remove(uri).is_some() {
            self.arm_retry();
        }
        self.assets.remove(uri).is_some()
    }

    /// Keeps only cached snapshots referenced by the given active URIs.
    pub fn retain_active<'uri>(&mut self, active: impl IntoIterator<Item = &'uri AssetUri>) {
        let active: HashSet<&AssetUri> = active.into_iter().collect();
        self.assets.retain(|uri, _| active.contains(uri));
        self.retries.retain(|uri, _| active.contains(uri));
        self.arm_retry();
    }

    /// Keeps only directory listings observed by the given active consumers.
    pub fn retain_directories<'directory>(
        &mut self,
        active: impl IntoIterator<Item = &'directory AssetDirectory>,
    ) {
        let active: HashSet<_> = active.into_iter().collect();
        self.directories
            .retain(|directory, _| active.contains(directory));
        self.arm_retry();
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

    fn arm_retry(&mut self) {
        self.loader.arm(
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

    /// Polls the default subscriber. Each URI or directory is reported once per poll.
    /// While it is inactive, explicit subscribers retain 64 already-observed epochs for
    /// replay. If older records were evicted, the next default poll reports a
    /// watcher error so the caller can refresh all tracked assets and directories.
    pub fn poll_changes(&mut self) -> AssetChanges {
        self.refresh_poll();
        self.changes.poll(None)
    }

    /// Retires the default subscriber and releases history it was retaining.
    /// Explicit cursors keep their positions. A later default poll starts with the
    /// retained replay history and reports if older changes were evicted.
    pub fn unsubscribe_default(&mut self) {
        self.changes.unsubscribe_default();
    }

    /// Polls an independent subscriber. Changes are coalesced per key since its last poll.
    ///
    /// # Panics
    /// Panics if `cursor` was created by another provider.
    pub fn poll_changes_since(&mut self, cursor: &mut AssetCursor) -> AssetChanges {
        self.refresh_poll();
        self.changes.poll(Some(cursor))
    }

    fn refresh_poll(&mut self) {
        self.wake.begin_poll();
        if let Some(receiver) = &self.inflight {
            match receiver.try_recv() {
                Ok(batch) => {
                    self.inflight = None;
                    let mut changes = AssetChanges::default();
                    self.apply_refresh(batch, &mut changes);
                    self.changes.publish(changes);
                    self.arm_retry();
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => panic!("asset loader stopped"),
            }
        }
        self.schedule_refresh();
    }

    fn schedule_refresh(&mut self) {
        if self.inflight.is_some() {
            return;
        }
        let mut changes = AssetChanges::default();
        let batch = self.plan_refresh(Instant::now, &mut changes.errors);
        self.changes.publish(changes);
        if !batch.is_empty() {
            self.inflight = Some(self.loader.submit(true, |stop| batch.load_native(stop)));
        }
    }

    fn collect_watch_paths(&mut self, errors: &mut Vec<WatchError>) -> bool {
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
        rescan
    }

    fn plan_refresh(
        &mut self,
        now: impl FnOnce() -> Instant,
        errors: &mut Vec<WatchError>,
    ) -> RefreshBatch {
        let rescan = self.collect_watch_paths(errors);
        let now = now();
        let mut batch = RefreshBatch::default();
        let paths = &self.watch_paths;
        if !rescan && paths.is_empty() && !self.has_unread_snapshots && !self.loader.retry_due(now)
        {
            return batch;
        }
        self.has_unread_snapshots = false;
        for (uri, snapshot) in &self.assets {
            let retry = self.retries.get(uri).copied();
            let affected = snapshot.needs_read
                || retry.map_or_else(
                    || {
                        rescan
                            || snapshot.watch_paths.iter().any(|path| {
                                path.ancestors().any(|ancestor| paths.contains(ancestor))
                            })
                    },
                    |retry| retry.deadline <= now,
                );
            if affected && (snapshot.needs_read || snapshot.location.is_some()) {
                batch
                    .files
                    .push(FileRead::new(uri.clone(), snapshot.clone(), retry));
            }
        }
        for (directory, snapshot) in &self.directories {
            let affected = snapshot.needs_read
                || snapshot.retry.map_or_else(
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
                batch
                    .directories
                    .push(DirectoryRead::new(directory.clone(), snapshot.clone()));
            }
        }
        batch
    }

    fn apply_refresh(&mut self, batch: RefreshBatch, changes: &mut AssetChanges) {
        // A mount change, eviction or refetch can supersede a job while it is reading.
        for file in batch.files {
            if self
                .assets
                .get(&file.uri)
                .is_some_and(|active| active.load_id == file.snapshot.load_id)
            {
                if file.changed {
                    changes.changed.push(file.uri.clone());
                }
                self.store_file(file);
            }
        }
        for directory in batch.directories {
            if let Some(active) = self.directories.get_mut(&directory.directory)
                && active.load_id == directory.snapshot.load_id
            {
                if directory.changed {
                    changes.directories.push(directory.directory);
                }
                *active = directory.snapshot;
            }
        }
    }

    fn store_file(&mut self, file: FileRead) {
        if let Some(retry) = file.retry {
            self.retries.insert(file.uri.clone(), retry);
        } else {
            self.retries.remove(&file.uri);
        }
        self.revision_watermark = self.revision_watermark.max(file.snapshot.rev);
        self.assets.insert(file.uri, file.snapshot);
    }

    fn prepare_directory(
        &mut self,
        directory: &AssetDirectory,
    ) -> Result<DirectoryRead, AssetDiscovery> {
        if directory.scheme().is_some() {
            return Err(AssetDiscovery::Denied(
                "unmapped asset directory scheme".into(),
            ));
        }
        if AssetDirectory::new(&self.package_roots, directory.as_str()).as_ref() != Ok(directory) {
            return Err(AssetDiscovery::Denied("unmapped asset directory".into()));
        }
        if let Some(snapshot) = self.directories.get(directory) {
            return Err(snapshot.listing.clone());
        }
        self.next_load_id += 1;
        let snapshot = DirectorySnapshot {
            load_id: self.next_load_id,
            needs_read: self.background_loading,
            location: self.location(directory.package_id(), directory.rel_path()),
            watch_paths: Vec::new(),
            listing: AssetDiscovery::Pending,
            retry: None,
        };
        Ok(DirectoryRead::new(directory.clone(), snapshot))
    }

    fn store_directory(&mut self, read: DirectoryRead) -> AssetDiscovery {
        let listing = read.snapshot.listing.clone();
        self.directories.insert(read.directory, read.snapshot);
        self.arm_retry();
        listing
    }
}

impl Drop for FsAssetProvider {
    fn drop(&mut self) {
        self.stop_wake();
    }
}

impl AssetProvider for FsAssetProvider {
    fn package_roots(&self) -> &PackageRoots {
        &self.package_roots
    }

    fn discover(&mut self, directory: &AssetDirectory) -> AssetDiscovery {
        let mut read = match self.prepare_directory(directory) {
            Ok(read) => read,
            Err(listing) => return listing,
        };
        if self.background_loading {
            self.store_directory(read);
            self.has_unread_snapshots = true;
            self.schedule_refresh();
            return AssetDiscovery::Pending;
        }
        read = self.loader.load(move || {
            read.load(DirectorySnapshot::read, Instant::now(), cfg!(windows));
            read
        });
        self.store_directory(read)
    }

    fn fetch(&mut self, uri: &str) -> AssetStatus {
        let uri = match self.package_roots.resolve(uri) {
            Ok(uri) => uri,
            Err(error) => return AssetStatus::Error(error.to_string().into()),
        };
        if let Some(asset) = self.assets.get(&uri) {
            return asset.status.clone();
        }
        self.next_load_id += 1;
        let asset = Snapshot {
            load_id: self.next_load_id,
            needs_read: self.background_loading,
            location: self.location(uri.package_id(), uri.rel_path()),
            watch_paths: Vec::new(),
            rev: self.revision_watermark,
            status: AssetStatus::Pending,
        };
        let mut read = FileRead::new(uri, asset, None);
        if self.background_loading {
            self.store_file(read);
            self.has_unread_snapshots = true;
            self.schedule_refresh();
            return AssetStatus::Pending;
        }
        read = self.loader.load(move || {
            read.load(Snapshot::read, Instant::now(), cfg!(windows));
            read
        });
        let status = read.snapshot.status.clone();
        self.store_file(read);
        self.arm_retry();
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
