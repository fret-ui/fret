use std::io::Write;
use std::sync::Mutex;
#[cfg(target_os = "macos")]
use std::sync::mpsc::RecvTimeoutError;
use std::sync::mpsc::Sender;
use std::thread;

use notify::EventKind;
use notify::event::{CreateKind, DataChange, ModifyKind, RenameMode};

use super::*;

impl FsAssetProvider {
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
        read: impl FnMut(&mut Snapshot) -> io::Result<AssetBytes>,
        read_directory: impl FnMut(&mut DirectorySnapshot) -> io::Result<Vec<String>>,
        windows: bool,
    ) -> AssetChanges {
        self.wake.begin_poll();
        let mut changes = AssetChanges::default();
        let now = now();
        let batch = self.plan_refresh(|| now, &mut changes.errors);
        let stopped = AtomicBool::new(false);
        self.apply_refresh(
            batch.load(now, read, read_directory, windows, &stopped),
            &mut changes,
        );
        self.changes.publish(changes);
        self.arm_retry();
        self.changes.poll(None)
    }

    fn discover_with(
        &mut self,
        directory: &AssetDirectory,
        read: impl FnOnce(&mut DirectorySnapshot) -> io::Result<Vec<String>>,
        now: Instant,
        windows: bool,
    ) -> AssetDiscovery {
        let mut job = self.prepare_directory(directory).unwrap();
        job.load(read, now, windows);
        self.store_directory(job)
    }
}

#[test]
fn rescan_flags_and_path_overflow_refresh_unreported_assets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("asset.fret");
    fs::write(&path, b"first").unwrap();
    let (mut assets, send) = injected(&root);
    ready(&mut assets, "asset.fret", b"first");

    let rescan = Event::new(EventKind::Any)
        .add_path(root.join("different.fret"))
        .set_flag(notify::event::Flag::Rescan);
    let overflow = (0..=MAX_WATCH_PATHS).fold(Event::new(EventKind::Any), |event, i| {
        event.add_path(root.join(format!("untracked-{i}")))
    });
    for (event, bytes) in [
        (rescan, b"second".as_slice()),
        (overflow, b"third".as_slice()),
    ] {
        fs::write(&path, bytes).unwrap();
        send.send(Ok(event)).unwrap();
        assert_eq!(
            wait_for_change(&mut assets, None, "asset.fret").changed,
            [AssetUri::new("asset.fret").unwrap()]
        );
        ready(&mut assets, "asset.fret", bytes);
        assert!(assets.watch_paths.len() <= MAX_WATCH_PATHS);
    }
}

#[test]
fn watcher_queue_overflow_reports_dropped_errors_and_rescans() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("asset.fret");
    fs::write(&path, b"before").unwrap();
    let mut assets = FsAssetProvider::with_watcher::<notify::NullWatcher>(&root, || {}).unwrap();
    ready(&mut assets, "asset.fret", b"before");
    fs::write(path, b"after").unwrap();

    let (send, receive) = mpsc::sync_channel(MAX_WATCH_PATHS);
    assets.events = receive;
    let wake = assets.wake.signal();
    let queue = |event| queue_watch_event(&send, &assets.watch_overflow, &wake, event);
    for _ in 0..MAX_WATCH_PATHS {
        queue(Ok(
            Event::new(EventKind::Any).add_path(root.join("unrelated"))
        ));
    }
    for _ in 0..2 {
        queue(Err(notify::Error::generic("lost watcher event")));
    }

    let changes = poll_until(
        || assets.poll_changes(),
        None,
        |changes| !changes.changed.is_empty(),
    );
    assert_eq!(changes.changed, [AssetUri::new("asset.fret").unwrap()]);
    assert_eq!(changes.errors.len(), 1);
    assert!(
        changes.errors[0]
            .to_string()
            .contains("watcher errors were dropped")
    );
    ready(&mut assets, "asset.fret", b"after");
    let next = assets.poll_changes();
    assert!(next.changed.is_empty() && next.errors.is_empty());
}

fn injected(root: &Path) -> (FsAssetProvider, Sender<notify::Result<Event>>) {
    injected_with_wake(root, || {})
}

fn injected_with_wake(
    root: &Path,
    wake: impl Fn() + Send + 'static,
) -> (FsAssetProvider, Sender<notify::Result<Event>>) {
    let mut assets = FsAssetProvider::with_watcher::<notify::NullWatcher>(root, wake).unwrap();
    let (send, receive) = mpsc::channel();
    assets.events = receive;
    (assets, send)
}

fn ready(assets: &mut FsAssetProvider, uri: &str, expected: &[u8]) -> u64 {
    let status = assets.fetch(uri);
    let AssetStatus::Ready { bytes, rev } = status else {
        panic!("{uri}: {status:?}");
    };
    assert_eq!(bytes.as_ref(), expected, "{uri}");
    rev
}

fn poll_until(
    mut poll: impl FnMut() -> AssetChanges,
    wake: Option<&Receiver<()>>,
    mut observed: impl FnMut(&AssetChanges) -> bool,
) -> AssetChanges {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut total = AssetChanges::default();
    loop {
        let changes = poll();
        total.changed.extend(changes.changed);
        total.directories.extend(changes.directories);
        total.errors.extend(changes.errors);
        if observed(&total) {
            total.changed.sort_unstable();
            total.directories.sort_unstable();
            return total;
        }
        assert!(Instant::now() < deadline, "timed out with {total:?}");
        if let Some(wake) = wake {
            wake.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("asset provider did not wake");
        } else {
            thread::yield_now();
        }
    }
}

#[test]
fn explicit_cursor_reclaims_changes_after_continuous_cache_eviction() {
    let root = tempfile::tempdir().unwrap();
    let (mut assets, events) = injected(root.path());
    let mut cursor = assets.subscribe();

    for index in 0..160 {
        let relative = format!("entries-{index}");
        let directory = AssetDirectory::new(assets.package_roots(), &relative).unwrap();
        let uri = AssetUri::new(&format!("{relative}/asset.fret")).unwrap();
        let path = root.path().join(uri.as_str());
        fs::create_dir(path.parent().unwrap()).unwrap();
        assert!(matches!(assets.fetch(uri.as_str()), AssetStatus::NotFound));
        assert_eq!(assets.discover(&directory), AssetDiscovery::Entries(vec![]));

        fs::write(&path, b"loaded").unwrap();
        events
            .send(Err(notify::Error::generic("injected watcher error")))
            .unwrap();
        let changes = poll_until(
            || assets.poll_changes_since(&mut cursor),
            None,
            |changes| changes.changed.contains(&uri) && changes.directories.contains(&directory),
        );
        assert_eq!(changes.changed, std::slice::from_ref(&uri));
        assert_eq!(changes.directories, [directory]);
        assert_eq!(changes.errors.len(), 1);
        assert!(
            changes.errors[0]
                .to_string()
                .contains("injected watcher error")
        );
        assert!(assets.evict(&uri));
        assets.retain_directories([]);
        assert_eq!(cursor.epoch(), assets.change_epoch());
        assert!(
            assets
                .changes
                .retained_counts()
                .into_iter()
                .all(|count| count <= 64)
        );
    }
}

#[test]
fn first_default_poll_observes_recent_changes_already_read_by_an_explicit_cursor() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let (mut assets, events) = injected(&root);
    let uri = AssetUri::new("asset.fret").unwrap();
    assert!(matches!(assets.fetch(uri.as_str()), AssetStatus::NotFound));
    let mut cursor = assets.subscribe();
    let path = root.join(uri.as_str());
    fs::write(&path, b"loaded").unwrap();
    events
        .send(Ok(Event::new(EventKind::Any).add_path(path)))
        .unwrap();

    let first = poll_until(
        || assets.poll_changes_since(&mut cursor),
        None,
        |changes| changes.changed.contains(&uri),
    );
    assert_eq!(first.changed, std::slice::from_ref(&uri));
    let default = assets.poll_changes();
    assert_eq!(default.changed, [uri]);
    assert!(default.errors.is_empty());
}

#[test]
fn only_the_unpolled_default_subscriber_can_lag_past_replay_history() {
    for poll_default_first in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let (mut assets, events) = injected(root.path());
        if poll_default_first {
            assert!(assets.poll_changes().errors.is_empty());
            assert_eq!(assets.change_epoch(), 0);
        }
        let mut cursor = assets.subscribe();
        for i in 0..80 {
            events
                .send(Err(notify::Error::generic(&format!("event {i}"))))
                .unwrap();
            let changes = assets.poll_changes_since(&mut cursor);
            assert_eq!(changes.errors.len(), 1);
            assert_eq!(changes.errors[0].to_string(), format!("event {i}"));
        }
        let replay = assets.poll_changes().errors;
        if poll_default_first {
            assert_eq!(replay.len(), 80);
            assert_eq!(replay[0].to_string(), "event 0");
        } else {
            assert_eq!(replay.len(), 65);
            assert_eq!(replay[0].to_string(), "event 16");
            assert!(
                replay[64]
                    .to_string()
                    .contains("lagged past retained change history")
            );
        }
        assert!(assets.poll_changes().errors.is_empty());
        assert_eq!(assets.changes.retained_counts(), [0; 3]);
    }
}

#[test]
fn unsubscribing_the_default_restores_bounded_change_replay() {
    let root = tempfile::tempdir().unwrap();
    let (mut assets, events) = injected(root.path());
    assert!(assets.poll_changes().errors.is_empty());
    let mut cursor = assets.subscribe();
    for i in 0..80 {
        events
            .send(Err(notify::Error::generic(&format!("event {i}"))))
            .unwrap();
        let changes = assets.poll_changes_since(&mut cursor);
        assert_eq!(changes.errors.len(), 1);
        assert_eq!(changes.errors[0].to_string(), format!("event {i}"));
    }
    assert_eq!(assets.changes.retained_counts(), [0, 0, 80]);
    assets.unsubscribe_default();
    assert_eq!(assets.changes.retained_counts(), [0, 0, 64]);

    events
        .send(Err(notify::Error::generic("event 80")))
        .unwrap();
    let changes = assets.poll_changes_since(&mut cursor);
    assert_eq!(changes.errors.len(), 1);
    assert_eq!(changes.errors[0].to_string(), "event 80");
    assert_eq!(assets.changes.retained_counts(), [0, 0, 64]);
    let replay = assets.poll_changes().errors;
    assert_eq!(replay.len(), 65);
    assert_eq!(replay[0].to_string(), "event 17");
    assert_eq!(replay[63].to_string(), "event 80");
    assert!(
        replay[64]
            .to_string()
            .contains("lagged past retained change history")
    );
}

#[test]
fn two_asset_cursors_each_observe_changes_after_the_default_subscriber_polls() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let uri = AssetUri::new("asset.fret").unwrap();
    let path = root.join(uri.as_str());
    fs::write(&path, b"initial").unwrap();
    let (wake_tx, wake) = mpsc::channel();
    let (mut assets, events) = injected_with_wake(&root, move || wake_tx.send(()).unwrap());
    ready(&mut assets, uri.as_str(), b"initial");
    let mut first = assets.subscribe();
    let mut second = assets.subscribe();
    let mut epoch = assets.change_epoch();

    for bytes in [b"first".as_slice(), b"second", b"third"] {
        fs::write(&path, bytes).unwrap();
        events
            .send(Ok(Event::new(EventKind::Any).add_path(path.clone())))
            .unwrap();
        assert_eq!(
            wait_for_change(&mut assets, Some(&wake), uri.as_str()).changed,
            std::slice::from_ref(&uri)
        );
        assert_eq!(
            assets.poll_changes_since(&mut first).changed,
            std::slice::from_ref(&uri)
        );
        assert!(assets.poll_changes_since(&mut first).changed.is_empty());
        assert_eq!(
            assets.poll_changes_since(&mut second).changed,
            std::slice::from_ref(&uri)
        );
        assert!(assets.poll_changes_since(&mut second).changed.is_empty());
        assert_eq!(first.epoch(), second.epoch());
        assert_eq!(second.epoch(), assets.change_epoch());
        assert!(second.epoch() > epoch);
        epoch = second.epoch();
        ready(&mut assets, uri.as_str(), bytes);
    }

    let sibling = AssetUri::new("sibling.fret").unwrap();
    assert!(matches!(
        assets.fetch(sibling.as_str()),
        AssetStatus::NotFound
    ));
    for changed in [&uri, &sibling] {
        let path = root.join(changed.as_str());
        fs::write(&path, b"updated").unwrap();
        events
            .send(Ok(Event::new(EventKind::Any).add_path(path)))
            .unwrap();
        assert_eq!(
            wait_for_change(&mut assets, Some(&wake), changed.as_str()).changed,
            std::slice::from_ref(changed)
        );
        assert_eq!(
            assets.poll_changes_since(&mut first).changed,
            std::slice::from_ref(changed)
        );
    }
    assert_eq!(
        assets.poll_changes_since(&mut second).changed,
        [uri, sibling]
    );
}

#[test]
fn wake_can_reenter_the_provider_and_request_another_wake() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("asset.fret"), b"loaded by the worker").unwrap();
    let provider = Arc::new(Mutex::new(None::<FsAssetProvider>));
    let weak = Arc::downgrade(&provider);
    let (finished, completion) = mpsc::channel();
    let first = std::cell::Cell::new(true);
    let (assets, _events) = injected_with_wake(dir.path(), move || {
        if let Some(provider) = weak.upgrade() {
            let mut locked = provider.lock().unwrap();
            if let Some(assets) = locked.as_mut() {
                assets.poll_changes();
                let loaded = assets.fetch("asset.fret");
                if first.replace(false) {
                    assets.wake.request();
                }
                finished.send(loaded).unwrap();
            }
        }
    });
    let wake = assets.wake.signal();
    *provider.lock().unwrap() = Some(assets);
    // Deliver the wake while the caller still holds its own provider lock.
    {
        let _locked = provider.lock().unwrap();
        wake.request();
    }
    for _ in 0..2 {
        let AssetStatus::Ready { bytes, .. } =
            completion.recv_timeout(Duration::from_secs(5)).unwrap()
        else {
            panic!("reentrant lookup did not load the asset");
        };
        assert_eq!(bytes.as_ref(), b"loaded by the worker");
    }
    let assets = provider.lock().unwrap().take();
    drop(assets);
}

#[test]
fn dropping_the_provider_joins_the_loader_and_wake_workers() {
    let dir = tempfile::tempdir().unwrap();
    let (callback, callback_lifetime) = mpsc::channel::<()>();
    let (assets, _) = injected_with_wake(dir.path(), move || callback.send(()).unwrap());
    let (started, running) = mpsc::channel();
    let completed = assets.loader.submit(false, move |stopped| {
        started.send(thread::current().id()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !stopped.load(Ordering::Acquire) && Instant::now() < deadline {
            thread::yield_now();
        }
        stopped.load(Ordering::Acquire)
    });
    assert_ne!(
        running.recv_timeout(Duration::from_secs(5)).unwrap(),
        thread::current().id()
    );
    drop(assets);
    assert_eq!(completed.try_recv(), Ok(true));
    assert_eq!(
        callback_lifetime.try_recv(),
        Err(mpsc::TryRecvError::Disconnected)
    );
}

#[test]
fn stop_wake_leaves_the_current_callback_running_and_discards_pending_wakes() {
    let root = tempfile::tempdir().unwrap();
    let (started, running) = mpsc::channel();
    let (resume, blocked) = mpsc::channel();
    let (mut assets, _) = injected_with_wake(root.path(), move || {
        started.send(()).unwrap();
        blocked.recv_timeout(Duration::from_secs(5)).unwrap();
    });
    assets.wake.request();
    running.recv_timeout(Duration::from_secs(5)).unwrap();
    assets.poll_changes();
    assets.wake.request();
    assets.stop_wake();
    assets.poll_changes();
    assets.wake.request();
    resume.send(()).unwrap();
    drop(assets);
    assert_eq!(running.try_recv(), Err(mpsc::TryRecvError::Disconnected));
}

#[test]
fn background_lookups_and_polling_return_while_io_is_queued() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("entries")).unwrap();
    fs::write(dir.path().join("entries/asset.fret"), b"loaded").unwrap();
    let (wake_tx, wake) = mpsc::channel();
    let (assets, _events) = injected_with_wake(dir.path(), move || wake_tx.send(()).unwrap());
    let mut assets = assets.with_background_loading();
    let (resume, paused) = mpsc::channel();
    let completed = assets
        .loader
        .submit(false, move |_| paused.recv_timeout(Duration::from_secs(5)));
    let directory = AssetDirectory::new(assets.package_roots(), "entries").unwrap();

    assert!(matches!(
        assets.fetch("entries/asset.fret"),
        AssetStatus::Pending
    ));
    assert_eq!(assets.discover(&directory), AssetDiscovery::Pending);
    let changes = assets.poll_changes();
    assert!(changes.changed.is_empty() && changes.directories.is_empty());
    resume.send(()).unwrap();
    assert_eq!(
        completed.recv_timeout(Duration::from_secs(5)).unwrap(),
        Ok(())
    );

    let uri = AssetUri::new("entries/asset.fret").unwrap();
    let published = poll_until(
        || assets.poll_changes(),
        Some(&wake),
        |changes| changes.changed.contains(&uri) && changes.directories.contains(&directory),
    );
    assert!(published.errors.is_empty());
    ready(&mut assets, "entries/asset.fret", b"loaded");
    assert_eq!(
        assets.discover(&directory),
        AssetDiscovery::Entries(vec!["asset.fret".into()])
    );
}

#[test]
fn atomic_replacement_refreshes_only_the_reported_asset() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let changed = root.join("atlas.json");
    let sibling = root.join("atlas.png");
    fs::write(&changed, b"old descriptor").unwrap();
    fs::write(&sibling, b"old image").unwrap();
    let (mut assets, send) = injected(&root);
    let revision = ready(&mut assets, "atlas.json", b"old descriptor");
    ready(&mut assets, "atlas.png", b"old image");
    assert!(matches!(
        assets.fetch("unrelated.fret"),
        AssetStatus::NotFound
    ));

    fs::write(&sibling, b"not reported by the watcher").unwrap();
    let mut staged = tempfile::NamedTempFile::new_in(&root).unwrap();
    staged.write_all(b"new descriptor").unwrap();
    let old_name = staged.path().to_owned();
    staged.persist(&changed).unwrap();
    send.send(Ok(Event::new(EventKind::Modify(ModifyKind::Name(
        RenameMode::Both,
    )))
    .add_path(old_name)
    .add_path(changed.clone())))
        .unwrap();
    send.send(Ok(
        Event::new(EventKind::Create(CreateKind::File)).add_path(changed.clone())
    ))
    .unwrap();
    let mut reads = Vec::new();
    let changes = assets.poll_with(
        Instant::now,
        |asset| {
            reads.push(asset.location.as_ref().unwrap().path.clone());
            asset.read()
        },
        false,
    );
    assert!(changes.errors.is_empty());
    assert_eq!(reads, [changed]);
    assert_eq!(changes.changed, [AssetUri::new("atlas.json").unwrap()]);
    assert_eq!(
        ready(&mut assets, "atlas.json", b"new descriptor"),
        revision + 1
    );
    ready(&mut assets, "atlas.png", b"old image");
}

#[test]
fn native_watch_reloads_atomic_saves_with_more_than_300_cached_files() {
    #[cfg(target_os = "macos")]
    assert_eq!(RecommendedWatcher::kind(), notify::WatcherKind::Fsevent);

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    for index in 0..321 {
        fs::write(root.join(format!("asset-{index}.fret")), b"old").unwrap();
    }
    let (send, wake) = mpsc::channel();
    let mut assets = FsAssetProvider::with_wakeup(&root, move || {
        let _ = send.send(());
    })
    .unwrap();
    for index in 0..321 {
        ready(&mut assets, &format!("asset-{index}.fret"), b"old");
    }
    #[cfg(target_os = "macos")]
    assert_eq!(
        assets
            .watcher
            .as_mut()
            .unwrap()
            .watched_paths()
            .unwrap()
            .len(),
        1
    );

    let untouched = ready(&mut assets, "asset-0.fret", b"old");
    let baseline = ready(&mut assets, "asset-320.fret", b"old");
    for (bytes, increment) in [(b"new".as_slice(), 1), (b"last".as_slice(), 2)] {
        let mut staged = tempfile::NamedTempFile::new_in(&root).unwrap();
        staged.write_all(bytes).unwrap();
        staged.persist(root.join("asset-320.fret")).unwrap();
        wait_for_change(&mut assets, Some(&wake), "asset-320.fret");
        assert_eq!(
            ready(&mut assets, "asset-320.fret", bytes),
            baseline + increment
        );
    }
    assert_eq!(ready(&mut assets, "asset-0.fret", b"old"), untouched);
}

#[cfg(target_os = "macos")]
#[test]
fn directory_watch_publishes_consecutive_atomic_replacements() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("watched");
    fs::create_dir(&root).unwrap();
    let source = root.join("hud.fret");
    fs::write(&source, b"before").unwrap();

    let (send, wake) = mpsc::channel();
    let mut assets = FsAssetProvider::with_watcher::<notify::NullWatcher>(&root, move || {
        let _ = send.send(());
    })
    .unwrap();
    assets.watch_atomic_saves().unwrap();
    let revision = ready(&mut assets, "hud.fret", b"before");
    assert!(assets.poll_changes().changed.is_empty());

    for (bytes, change) in [(b"first".as_slice(), 1), (b"second".as_slice(), 2)] {
        let mut staged = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        staged.write_all(bytes).unwrap();
        staged.persist(&source).unwrap();
        let changes = wait_for_change(&mut assets, Some(&wake), "hud.fret");
        assert_eq!(changes.changed, [AssetUri::new("hud.fret").unwrap()]);
        assert_eq!(ready(&mut assets, "hud.fret", bytes), revision + change);
    }
    drop(assets);
    wake.try_iter().for_each(drop);
    assert_eq!(
        wake.recv_timeout(Duration::from_secs(5)),
        Err(RecvTimeoutError::Disconnected)
    );
}

fn wait_for_change(
    assets: &mut FsAssetProvider,
    wake: Option<&Receiver<()>>,
    uri: &str,
) -> AssetChanges {
    poll_until(
        || assets.poll_changes(),
        wake,
        |changes| {
            assert!(changes.errors.is_empty(), "{:?}", changes.errors);
            changes
                .changed
                .iter()
                .any(|changed| changed.as_str() == uri)
        },
    )
}

#[test]
fn watcher_survives_a_panicking_wake_callback() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("asset.fret");
    fs::write(&path, b"original").unwrap();
    let (first_call, panicked) = mpsc::channel();
    let (send, wake) = mpsc::channel();
    let first = std::cell::Cell::new(true);
    let mut assets = FsAssetProvider::with_wakeup(&root, move || {
        if first.replace(false) {
            first_call.send(()).unwrap();
            panic!("host wake callback failed");
        }
        let _ = send.send(());
    })
    .unwrap();
    let revision = ready(&mut assets, "asset.fret", b"original");

    let write_atomic = |bytes: &[u8]| {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut delay = Duration::from_millis(1);
        loop {
            let mut staged = tempfile::NamedTempFile::new_in(&root).unwrap();
            staged.write_all(bytes).unwrap();
            match staged.persist(&path) {
                Ok(_) => break,
                Err(error) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    assert!(
                        cfg!(windows)
                            && error.error.raw_os_error() == Some(ERROR_SHARING_VIOLATION)
                            && !remaining.is_zero(),
                        "failed to atomically replace asset revision: {}",
                        error.error
                    );
                    thread::park_timeout(delay.min(remaining));
                    delay = (delay * 2).min(Duration::from_millis(16));
                }
            }
        }
    };

    write_atomic(b"first");
    panicked.recv_timeout(Duration::from_secs(5)).unwrap();
    wait_for_change(&mut assets, Some(&wake), "asset.fret");
    assert_eq!(ready(&mut assets, "asset.fret", b"first"), revision + 1);

    write_atomic(b"second");
    wait_for_change(&mut assets, Some(&wake), "asset.fret");
    assert_eq!(ready(&mut assets, "asset.fret", b"second"), revision + 2);
}

#[test]
fn wake_requests_coalesce_and_rearm_on_poll() {
    let (send, receive) = mpsc::channel();
    let wake = Wake::new(move || send.send(()).unwrap()).unwrap();
    for _ in 0..321 {
        wake.request();
    }
    receive.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(receive.try_iter().count(), 0);
    wake.begin_poll();
    wake.request();
    wake.request();
    receive.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(receive.try_iter().count(), 0);
}

#[test]
fn events_arriving_during_a_refresh_schedule_another_poll() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let first = root.join("first.fret");
    let second = root.join("second.fret");
    fs::write(&first, b"before").unwrap();
    fs::write(&second, b"before").unwrap();
    let (wake_tx, wake_rx) = mpsc::channel();
    let (mut assets, send) = injected_with_wake(&root, move || wake_tx.send(()).unwrap());
    let wake = assets.wake.signal();
    ready(&mut assets, "first.fret", b"before");
    ready(&mut assets, "second.fret", b"before");
    fs::write(&first, b"after").unwrap();
    fs::write(&second, b"after").unwrap();

    let (resume, blocked) = mpsc::channel();
    let blocker = assets
        .loader
        .submit(false, move |_| blocked.recv_timeout(Duration::from_secs(5)));
    let enqueue = |path: &Path| {
        send.send(Ok(Event::new(EventKind::Any).add_path(path.to_owned())))
            .unwrap();
        wake.request();
    };
    enqueue(&first);
    wake_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(assets.poll_changes().changed.is_empty());
    enqueue(&second);
    wake_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(wake_rx.try_iter().count(), 0);
    resume.send(()).unwrap();
    assert_eq!(
        blocker.recv_timeout(Duration::from_secs(5)).unwrap(),
        Ok(())
    );
    assert_eq!(
        wait_for_change(&mut assets, Some(&wake_rx), "first.fret").changed,
        [AssetUri::new("first.fret").unwrap()]
    );
    assert_eq!(
        wait_for_change(&mut assets, Some(&wake_rx), "second.fret").changed,
        [AssetUri::new("second.fret").unwrap()]
    );
}

#[test]
fn sharing_violation_uses_bounded_backoff_without_publishing_an_intermediate_error() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("asset.fret");
    let uri = AssetUri::new("asset.fret").unwrap();
    fs::write(&path, b"old").unwrap();
    let (mut assets, send) = injected(&root);
    let rev = ready(&mut assets, uri.as_str(), b"old");
    let attempted = Instant::now();
    let fail = |_: &mut Snapshot| Err(io::Error::from_raw_os_error(ERROR_SHARING_VIOLATION));
    let notify = || {
        send.send(Ok(Event::new(EventKind::Modify(ModifyKind::Data(
            DataChange::Content,
        )))
        .add_path(path.clone())))
            .unwrap()
    };

    notify();
    assert!(
        assets
            .poll_with(|| attempted, fail, true)
            .changed
            .is_empty()
    );
    let first = assets.retries[&uri].deadline;
    assert_eq!(first - attempted, Duration::from_millis(RETRY_DELAYS_MS[0]));
    notify();
    assert!(
        assets
            .poll_with(
                || first - Duration::from_nanos(1),
                |_| panic!("early retry"),
                true
            )
            .changed
            .is_empty()
    );
    assert_eq!(ready(&mut assets, uri.as_str(), b"old"), rev);

    fs::write(&path, b"new").unwrap();
    assert_eq!(
        assets.poll_with(|| first, Snapshot::read, true).changed,
        std::slice::from_ref(&uri)
    );
    assert_eq!(ready(&mut assets, uri.as_str(), b"new"), rev + 1);
    assert!(assets.retries.is_empty());

    notify();
    assert!(assets.poll_with(|| first, fail, true).changed.is_empty());
    let mut previous = first;
    for (index, delay) in RETRY_DELAYS_MS.into_iter().enumerate() {
        let deadline = assets.retries[&uri].deadline;
        assert_eq!(deadline - previous, Duration::from_millis(delay));
        let changes = assets.poll_with(|| deadline, fail, true);
        if index + 1 == RETRY_DELAYS_MS.len() {
            assert_eq!(changes.changed, std::slice::from_ref(&uri));
        } else {
            assert!(changes.changed.is_empty());
            assert_eq!(ready(&mut assets, uri.as_str(), b"new"), rev + 1);
        }
        previous = deadline;
    }
    assert!(matches!(assets.fetch(uri.as_str()), AssetStatus::Error(_)));
    assert_eq!(assets.revision(uri.as_str()), Some(rev + 2));
    assert!(assets.retries.is_empty());
    assert!(
        assets
            .poll_with(
                || previous + Duration::from_secs(1),
                |_| panic!("exhausted retry"),
                true
            )
            .changed
            .is_empty()
    );
}

#[test]
fn retry_deadline_wakes_the_provider_without_another_fs_event() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("asset.fret");
    fs::write(&path, b"old").unwrap();
    let (wake_tx, wake) = mpsc::channel();
    let mut assets = FsAssetProvider::with_watcher::<notify::NullWatcher>(&root, move || {
        let _ = wake_tx.send(());
    })
    .unwrap();
    let (events_tx, events) = mpsc::channel();
    assets.events = events;
    ready(&mut assets, "asset.fret", b"old");
    fs::write(&path, b"new").unwrap();
    events_tx
        .send(Ok(Event::new(EventKind::Any).add_path(path)))
        .unwrap();
    assert!(
        assets
            .poll_with(
                Instant::now,
                |_| Err(io::Error::from_raw_os_error(ERROR_SHARING_VIOLATION)),
                true
            )
            .changed
            .is_empty()
    );
    wake.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(
        wait_for_change(&mut assets, Some(&wake), "asset.fret").changed,
        [AssetUri::new("asset.fret").unwrap()]
    );
    assert_eq!(ready(&mut assets, "asset.fret", b"new"), 2);
}

#[cfg(windows)]
#[test]
fn an_exclusive_windows_writer_leaves_the_first_fetch_pending() {
    use std::os::windows::fs::OpenOptionsExt;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("locked.fret");
    fs::write(&path, b"old").unwrap();
    let (mut assets, _send) = injected(&root);
    let writer = File::options()
        .write(true)
        .share_mode(0)
        .open(path)
        .unwrap();
    assert!(matches!(assets.fetch("locked.fret"), AssetStatus::Pending));
    assert_eq!(assets.revision("locked.fret"), Some(0));
    let uri = AssetUri::new("locked.fret").unwrap();
    let due = assets.retries[&uri].deadline;
    drop(writer);
    assert_eq!(
        assets.poll_with(|| due, Snapshot::read, true).changed,
        [uri]
    );
    assert_eq!(ready(&mut assets, "locked.fret", b"old"), 1);
}

#[test]
fn reads_reject_size_overflow_and_growth_after_metadata() {
    assert_eq!(bounded_bytes(&b"abcd"[..], 4, 4).unwrap(), b"abcd");
    assert_eq!(
        bounded_bytes(&b"abcde"[..], 4, 4).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        bounded_bytes(&b"abcde"[..], 5, 4).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        bounded_bytes(&b"abcd"[..], 3, 4).unwrap_err().kind(),
        io::ErrorKind::Interrupted
    );
    assert_eq!(
        bounded_bytes(&b"ab"[..], 3, 4).unwrap_err().kind(),
        io::ErrorKind::Interrupted
    );

    let dir = tempfile::tempdir().unwrap();
    let huge = dir.path().join("huge.bin");
    File::create(huge)
        .unwrap()
        .set_len(MAX_ASSET_BYTES + 1)
        .unwrap();
    let (mut assets, _) = injected(dir.path());
    let AssetStatus::Error(error) = assets.fetch("huge.bin") else {
        panic!("oversized input must not return bytes");
    };
    assert!(error.contains("limit"));
}

#[cfg(unix)]
#[test]
fn an_open_handle_cannot_publish_bytes_after_its_path_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("asset.fret");
    let other = root.join("replacement.fret");
    fs::write(&path, b"old").unwrap();
    fs::write(&other, b"new").unwrap();
    let expected = fs::symlink_metadata(&path).unwrap();
    let opened = File::open(&path).unwrap();
    fs::rename(&other, &path).unwrap();
    assert_eq!(
        read_opened(&path, &path, &expected, &opened)
            .unwrap_err()
            .kind(),
        io::ErrorKind::Interrupted
    );
    let replacement = File::open(&path).unwrap();
    assert_eq!(
        read_opened(&path, &path, &expected, &replacement)
            .unwrap_err()
            .kind(),
        io::ErrorKind::Interrupted
    );
    assert_eq!(read_checked(&path, &path, &root).unwrap().as_ref(), b"new");
}

#[cfg(windows)]
#[test]
fn the_opened_windows_asset_pins_its_directory_and_file() {
    use std::os::windows::fs::OpenOptionsExt;

    let dir = tempfile::tempdir().unwrap();
    let ancestor = dir.path().canonicalize().unwrap();
    let root = ancestor.join("assets");
    let folder = root.join("folder");
    let path = folder.join("asset.fret");
    fs::create_dir_all(&folder).unwrap();
    fs::write(&path, b"inside").unwrap();

    const FILE_ADD_FILE: u32 = 0x2;
    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;
    const FILE_SHARE_DELETE: u32 = 0x4;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let _ancestor_writer = File::options()
        .access_mode(FILE_ADD_FILE)
        .share_mode(FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(&ancestor)
        .unwrap();
    let folder_writer = File::options()
        .access_mode(FILE_ADD_FILE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(&folder)
        .unwrap();

    let opened = OpenedAsset::open_pinned_path(&root, &path).unwrap();
    assert_eq!(opened._parents.len(), 2);
    drop(folder_writer);
    assert!(fs::rename(&path, folder.join("other.fret")).is_err());
    assert!(fs::rename(&folder, root.join("moved")).is_err());
    drop(opened);
    fs::rename(folder, root.join("moved")).unwrap();
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn replacing_a_resolved_ancestor_with_a_link_cannot_redirect_the_read() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let inside = root.join("inside");
    let outside = root.join("outside");
    fs::create_dir(&inside).unwrap();
    fs::create_dir(&outside).unwrap();
    let logical = inside.join("asset.fret");
    fs::write(&logical, b"inside").unwrap();
    fs::write(outside.join("asset.fret"), b"outside").unwrap();
    let resolved = logical.canonicalize().unwrap();
    fs::rename(&inside, root.join("original")).unwrap();
    symlink(outside, inside).unwrap();
    assert!(read_checked(&logical, &resolved, &root).is_err());
}

#[cfg(unix)]
#[test]
fn a_dangling_link_tracks_its_target_and_cannot_escape_its_root() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("assets");
    fs::create_dir_all(root.join("links")).unwrap();
    fs::create_dir(root.join("targets")).unwrap();
    let target = root.join("targets/asset.fret");
    symlink("../targets/asset.fret", root.join("links/alias.fret")).unwrap();
    let (mut assets, send) = injected(&root);
    let uri = AssetUri::new("links/alias.fret").unwrap();
    assert!(matches!(assets.fetch(uri.as_str()), AssetStatus::NotFound));

    fs::write(&target, b"inside").unwrap();
    let notify = || {
        send.send(Ok(Event::new(EventKind::Any).add_path(target.clone())))
            .unwrap()
    };
    notify();
    assert_eq!(
        wait_for_change(&mut assets, None, uri.as_str()).changed,
        std::slice::from_ref(&uri)
    );
    ready(&mut assets, uri.as_str(), b"inside");

    let outside = dir.path().join("outside.fret");
    fs::write(&outside, b"outside").unwrap();
    fs::remove_file(&target).unwrap();
    symlink(outside, &target).unwrap();
    notify();
    assert_eq!(
        wait_for_change(&mut assets, None, uri.as_str()).changed,
        std::slice::from_ref(&uri)
    );
    assert!(matches!(assets.fetch(uri.as_str()), AssetStatus::Error(_)));
    fs::remove_file(&target).unwrap();
    fs::write(&target, b"back inside").unwrap();
    notify();
    assert_eq!(
        wait_for_change(&mut assets, None, uri.as_str()).changed,
        std::slice::from_ref(&uri)
    );
    ready(&mut assets, uri.as_str(), b"back inside");
}

#[test]
fn package_mounts_remap_cached_uris_and_watch_external_roots() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("assets");
    let external = dir.path().join("external");
    let other = dir.path().join("other");
    for path in [&root, &external, &other] {
        fs::create_dir(path).unwrap();
    }
    let (send, wake) = mpsc::channel();
    let mut assets = FsAssetProvider::with_wakeup_and_package_policy(
        &root,
        UnmappedPackagePolicy::WorkspaceFallback,
        move || {
            let _ = send.send(());
        },
    )
    .unwrap();
    let uri = "@pkg/main/fragment.fret";
    assert!(matches!(assets.fetch(uri), AssetStatus::NotFound));
    let rev = assets.revision(uri).unwrap();
    fs::write(external.join("fragment.fret"), b"first").unwrap();
    fs::write(other.join("fragment.fret"), b"second").unwrap();
    assert!(assets.mount_package("@pkg/extra/deep", &external).is_err());
    assert!(assets.mount_package("pkg", &external).is_err());
    assets.mount_package("@pkg/main", &external).unwrap();
    assert!(assets.mount_package("@pkg/main/extra", &external).is_err());
    wait_for_change(&mut assets, Some(&wake), uri);
    assert_eq!(ready(&mut assets, uri, b"first"), rev + 1);
    assert!(matches!(
        assets.fetch("fragment.fret"),
        AssetStatus::NotFound
    ));

    assets.mount_package("@pkg/main", &other).unwrap();
    wait_for_change(&mut assets, Some(&wake), uri);
    assert_eq!(ready(&mut assets, uri, b"second"), rev + 2);
    assert!(
        assets
            .mount_package("@pkg/main", other.join("missing"))
            .is_err()
    );
    fs::write(other.join("fragment.fret"), b"changed").unwrap();
    wait_for_change(&mut assets, Some(&wake), uri);
    assert_eq!(ready(&mut assets, uri, b"changed"), rev + 3);
}

#[test]
fn background_package_remount_publishes_pending_and_replacement_revisions() {
    let root = tempfile::tempdir().unwrap();
    let canonical = root.path().canonicalize().unwrap();
    let original = canonical.join("original");
    let replacement = canonical.join("replacement");
    fs::create_dir(&original).unwrap();
    fs::create_dir(&replacement).unwrap();
    let old_path = original.join("asset.fret");
    fs::write(&old_path, b"original").unwrap();
    fs::write(replacement.join("asset.fret"), b"replacement").unwrap();
    let (mut assets, events) = injected(root.path());
    assets.mount_package("@pkg/main", &original).unwrap();
    let mut assets = assets.with_background_loading();
    let uri = assets
        .package_roots()
        .resolve("@pkg/main/asset.fret")
        .unwrap();
    let name = uri.as_str();
    let mut cursor = assets.subscribe();
    assert!(matches!(assets.fetch(name), AssetStatus::Pending));
    poll_until(
        || assets.poll_changes_since(&mut cursor),
        None,
        |changes| changes.changed.contains(&uri),
    );
    let original_revision = ready(&mut assets, name, b"original");
    let original_epoch = cursor.epoch();

    fs::write(&old_path, b"superseded").unwrap();
    events
        .send(Ok(Event::new(EventKind::Any).add_path(old_path)))
        .unwrap();
    assert!(assets.poll_changes_since(&mut cursor).changed.is_empty());
    // Hold the old result in flight without blocking the loader that resolves the new root.
    let (release, held) = mpsc::channel();
    let old_read = assets
        .inflight
        .replace(held)
        .expect("queued original refresh");
    assets.mount_package("@pkg/main", &replacement).unwrap();
    assert!(matches!(assets.fetch(name), AssetStatus::Pending));
    assert_eq!(assets.revision(name), Some(original_revision + 1));
    assert_eq!(assets.change_epoch(), original_epoch + 1);
    assert_eq!(
        assets.poll_changes_since(&mut cursor).changed,
        std::slice::from_ref(&uri)
    );
    assert_eq!(cursor.epoch(), original_epoch + 1);
    assert!(matches!(assets.fetch(name), AssetStatus::Pending));

    release
        .send(old_read.recv_timeout(Duration::from_secs(5)).unwrap())
        .unwrap();
    let changes = poll_until(
        || assets.poll_changes_since(&mut cursor),
        None,
        |changes| changes.changed.contains(&uri),
    );
    assert_eq!(changes.changed, std::slice::from_ref(&uri));
    assert!(changes.errors.is_empty());
    assert_eq!(cursor.epoch(), original_epoch + 2);
    assert_eq!(
        ready(&mut assets, name, b"replacement"),
        original_revision + 2
    );
    assert_eq!(assets.revision(name), Some(original_revision + 2));
}

#[test]
fn unmapped_packages_are_absent_unless_workspace_fallback_is_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let package = "@dev/widgets";
    let uri = "@dev/widgets/part.fret";
    let sibling = "@dev/other/part.fret";
    for (path, contents) in [(uri, b"workspace".as_slice()), (sibling, b"sibling")] {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }
    let mounted = root.join("mapped");
    fs::create_dir(&mounted).unwrap();
    fs::write(mounted.join("part.fret"), b"mounted").unwrap();

    let (mut mapped_only, _) = injected(root);
    assert!(matches!(mapped_only.fetch(uri), AssetStatus::NotFound));
    let blocked = mapped_only.package_roots().resolve(uri).unwrap();
    let rev = mapped_only.revision(uri).unwrap();
    assert!(mapped_only.assets[&blocked].watch_paths.is_empty());
    mapped_only.mount_package(package, &mounted).unwrap();
    assert_eq!(
        wait_for_change(&mut mapped_only, None, uri).changed,
        [blocked]
    );
    assert!(ready(&mut mapped_only, uri, b"mounted") > rev);
    assert!(matches!(mapped_only.fetch(sibling), AssetStatus::Error(_)));

    let mut dev = FsAssetProvider::with_wakeup_and_package_policy(
        root,
        UnmappedPackagePolicy::WorkspaceFallback,
        || {},
    )
    .unwrap();
    let rev = ready(&mut dev, uri, b"workspace");
    ready(&mut dev, sibling, b"sibling");
    dev.mount_package(package, &mounted).unwrap();
    assert!(ready(&mut dev, uri, b"mounted") > rev);
    assert!(matches!(dev.fetch(sibling), AssetStatus::Error(_)));
    assert_eq!(dev.revision(sibling), None);
}

#[test]
fn scoped_mount_refreshes_a_cached_package_uri() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("assets");
    let original = root.join("@org/pkg");
    let mounted = dir.path().join("mounted");
    fs::create_dir_all(&original).unwrap();
    fs::create_dir(&mounted).unwrap();
    fs::write(original.join("source.fret"), b"original").unwrap();
    fs::write(mounted.join("source.fret"), b"mounted").unwrap();
    let name = "@org/pkg/source.fret";
    let mut assets = FsAssetProvider::with_watch_config::<notify::NullWatcher>(
        &root,
        UnmappedPackagePolicy::WorkspaceFallback,
        || {},
        Config::default(),
    )
    .unwrap();
    let original_uri = assets.package_roots().resolve(name).unwrap();
    let previous = ready(&mut assets, name, b"original");

    assets.mount_package("@org/pkg", &mounted).unwrap();
    assert!(matches!(
        assets.mount_package("@org", &root),
        Err(FsAssetError::Package(PackageRootError::Invalid { .. }))
    ));
    let uri = assets.package_roots().resolve(name).unwrap();
    assert_eq!(uri.package_id(), Some("@org/pkg"));
    assert_eq!(uri.rel_path(), "source.fret");
    assert_eq!(
        wait_for_change(&mut assets, None, name).changed,
        [original_uri]
    );
    assert!(ready(&mut assets, name, b"mounted") > previous);
    assert!(assets.evict(&uri));
    assert_eq!(assets.revision(name), None);
}

#[test]
fn scoped_fs_overlay_reloads_a_sandboxed_import_with_injected_events() {
    use crate::hot_reload::{LiveBlueprint, ReloadOutcome};
    use fret_core::{NodeKind, NodeStyle, UiTree, text::TextContent};
    use fret_data::{
        BlueprintDraft, DataStore, MountId, SandboxPolicy,
        asset::{
            CompositeAssetProvider, LoadOutcome, MemoryAssetProvider, load_blueprint_with_policy,
        },
    };

    let dir = tempfile::tempdir().unwrap();
    let mounted = dir.path().canonicalize().unwrap().join("mounted");
    let entry = "@org/pkg/parts/panel.fret";
    let denied = "@org/pkg/secret.fret";
    let path = mounted.join("parts/panel.fret");
    let initial = br#"@fret(1)
export const title: String = "before""#;
    let replacement = br#"@fret(1)
export const title: String = "after""#;
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, initial).unwrap();
    fs::write(
        mounted.join("secret.fret"),
        b"@fret(1)\nexport const secret: String = \"hidden\"",
    )
    .unwrap();

    let (mut overlay, send) = injected(dir.path());
    overlay.mount_package("@org/pkg", &mounted).unwrap();
    let mut memory = MemoryAssetProvider::new(overlay.package_roots().clone());
    let root = overlay
        .package_roots()
        .resolve("@org/pkg/main.fret")
        .unwrap();
    memory
        .insert(
            root.as_str(),
            AssetBytes::Static(
                br#"@fret(1)
import { title } from "./parts/panel.fret"

export component Main() { text &label(title) }"#,
            ),
        )
        .unwrap();
    memory
        .insert(
            entry,
            AssetBytes::Static(
                br#"@fret(1)
export const title: String = "fallback""#,
            ),
        )
        .unwrap();
    let mut assets = CompositeAssetProvider::new(overlay, memory).unwrap();
    let namespace = MountId("mod.overlay".into());
    let mut policy = SandboxPolicy::for_mount(namespace.clone());
    policy.allow_asset(root.as_str()).allow_asset(entry);
    let LoadOutcome::Ready(blueprint) =
        load_blueprint_with_policy(&mut assets, &root, &policy).unwrap()
    else {
        panic!("expected the initial blueprint");
    };
    let mut live = LiveBlueprint::new(root, &blueprint);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = BlueprintDraft::new(blueprint)
        .mount(&mut tree, &mut store, "Main", Some(namespace), &policy)
        .unwrap();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.append_child(surface, mount.root()).unwrap();
    let label = mount.named_node("label").unwrap();
    assert_eq!(
        tree.text_content(label).map(TextContent::as_str),
        Some("before")
    );

    let report_save = || {
        send.send(Ok(Event::new(EventKind::Any).add_path(path.clone())))
            .unwrap();
    };
    fs::write(
        &path,
        br#"@fret(1)
import { secret } from "../secret.fret"

export const title: String = secret"#,
    )
    .unwrap();
    report_save();
    let changes = wait_for_change(assets.primary_mut(), None, entry);
    assert!(changes.errors.is_empty());
    assert_eq!(
        changes.changed,
        [assets.package_roots().resolve(entry).unwrap()]
    );
    assert!(live.watches(&changes.changed[0]));
    let error = live
        .reload(&mut assets, &mut tree, surface, &mut store, &mut mount)
        .unwrap_err();
    assert!(error.to_string().contains(denied));
    assert_eq!(assets.primary_mut().revision(denied), None);
    assert_eq!(
        tree.text_content(label).map(TextContent::as_str),
        Some("before")
    );

    fs::write(&path, replacement).unwrap();
    report_save();
    let changes = wait_for_change(assets.primary_mut(), None, entry);
    assert!(live.watches(&changes.changed[0]));
    assert_eq!(
        live.reload(&mut assets, &mut tree, surface, &mut store, &mut mount)
            .unwrap(),
        ReloadOutcome::Applied
    );
    assert_eq!(tree.children(mount.root()), [label]);
    assert_eq!(
        tree.text_content(label).map(TextContent::as_str),
        Some("after")
    );
}

#[test]
fn eviction_and_retention_cancel_queued_reads() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (mut assets, send) = injected(&root);
    let stale = AssetUri::new("stale.fret").unwrap();
    let evicted = AssetUri::new("evicted.fret").unwrap();
    let active = AssetUri::new("active.fret").unwrap();
    let [stale_revision, _, active_revision] = [&stale, &evicted, &active].map(|uri| {
        fs::write(root.join(uri.as_str()), b"old").unwrap();
        ready(&mut assets, uri.as_str(), b"old")
    });
    send.send(Ok(Event::new(EventKind::Any)
        .add_path(root.join(stale.as_str()))
        .add_path(root.join(evicted.as_str()))))
        .unwrap();
    let now = Instant::now();
    assets.poll_with(
        || now,
        |_| Err(io::Error::from_raw_os_error(ERROR_SHARING_VIOLATION)),
        true,
    );
    assert_eq!(assets.retries.len(), 2);
    assert!(assets.evict(&evicted));
    assert!(!assets.evict(&evicted));
    assets.retain_active([&active]);
    assert_eq!(assets.revision(evicted.as_str()), None);
    assert_eq!(assets.revision(stale.as_str()), None);
    assert!(assets.retries.is_empty());
    assert!(
        assets
            .poll_with(
                || now + Duration::from_secs(1),
                |_| panic!("evicted retry"),
                true
            )
            .changed
            .is_empty()
    );
    assert_eq!(ready(&mut assets, active.as_str(), b"old"), active_revision);
    assert!(ready(&mut assets, stale.as_str(), b"old") > stale_revision);
}

#[test]
fn discovery_rechecks_a_cached_directory_after_mounting_a_sibling_package() {
    let root = tempfile::tempdir().unwrap();
    let sibling = root.path().join("@dev/other");
    fs::create_dir_all(&sibling).unwrap();
    fs::write(sibling.join("present.fret"), "present").unwrap();
    let (mut assets, _) = injected(root.path());
    assets.unmapped_packages = UnmappedPackagePolicy::WorkspaceFallback;
    let directory = AssetDirectory::new(assets.package_roots(), "@dev/other").unwrap();
    assert_eq!(
        assets.discover(&directory),
        AssetDiscovery::Entries(vec!["present.fret".into()])
    );
    assets.mount_package("@dev/widgets", root.path()).unwrap();
    assert!(matches!(
        assets.discover(&directory),
        AssetDiscovery::Denied(_)
    ));
    assert!(matches!(
        assets.fetch("@dev/other/present.fret"),
        AssetStatus::Error(_)
    ));
}

#[test]
fn directory_enumeration_retries_without_another_watch_event() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().canonicalize().unwrap().join("entries");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("first.fret"), "first").unwrap();
    let (mut assets, send) = injected(root.path());
    let directory = AssetDirectory::new(assets.package_roots(), "entries").unwrap();
    let now = Instant::now();
    assert_eq!(
        assets.discover_with(
            &directory,
            |_| Err(io::ErrorKind::Interrupted.into()),
            now,
            false
        ),
        AssetDiscovery::Pending
    );
    assert_eq!(assets.discover(&directory), AssetDiscovery::Pending);
    let first = assets.directories[&directory].retry.unwrap().deadline;
    assert_eq!(first - now, Duration::from_millis(RETRY_DELAYS_MS[0]));
    let changes =
        assets.poll_with_directory(|| first, Snapshot::read, DirectorySnapshot::read, false);
    assert_eq!(changes.directories, std::slice::from_ref(&directory));
    let previous = AssetDiscovery::Entries(vec!["first.fret".into()]);
    assert_eq!(assets.discover(&directory), previous);

    let sharing_violation =
        |_: &mut DirectorySnapshot| Err(io::Error::from_raw_os_error(ERROR_SHARING_VIOLATION));
    send.send(Ok(Event::new(EventKind::Any).add_path(dir)))
        .unwrap();
    assert!(
        assets
            .poll_with_directory(|| first, Snapshot::read, sharing_violation, true)
            .directories
            .is_empty()
    );
    for index in 0..RETRY_DELAYS_MS.len() {
        assert_eq!(assets.discover(&directory), previous);
        let retry = assets.directories[&directory].retry.unwrap();
        assert_eq!(retry.attempts, index);
        let changes =
            assets.poll_with_directory(|| retry.deadline, Snapshot::read, sharing_violation, true);
        if index + 1 == RETRY_DELAYS_MS.len() {
            assert_eq!(changes.directories, std::slice::from_ref(&directory));
        } else {
            assert!(changes.directories.is_empty());
        }
    }
    assert!(matches!(
        assets.discover(&directory),
        AssetDiscovery::Failed(_)
    ));
    assert!(assets.directories[&directory].retry.is_none());
}
