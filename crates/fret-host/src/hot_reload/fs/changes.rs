use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use super::{AssetChanges, AssetDirectory, AssetUri, WatchError};

const DEFAULT_REPLAY_EPOCHS: u64 = 64;

/// One subscriber's position in a filesystem provider's change stream.
#[derive(Debug)]
#[non_exhaustive]
pub struct AssetCursor {
    owner: Weak<()>,
    epoch: Arc<AtomicU64>,
}

impl AssetCursor {
    /// The last change epoch observed by this subscriber.
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Relaxed)
    }
}

#[derive(Debug, Default)]
pub(super) struct ChangeLog {
    owner: Arc<()>,
    current: u64,
    default_epoch: Option<u64>,
    default_history_lagged: bool,
    retained_after: u64,
    subscribers: Vec<Weak<AtomicU64>>,
    // Consumers reload the newest snapshot for each key. Preserve errors individually.
    files: BTreeMap<AssetUri, u64>,
    directories: BTreeMap<AssetDirectory, u64>,
    errors: Vec<(u64, WatchError)>,
}

impl ChangeLog {
    pub(super) fn retained_counts(&self) -> [usize; 3] {
        [self.files.len(), self.directories.len(), self.errors.len()]
    }

    pub(super) fn epoch(&self) -> u64 {
        self.current
    }

    pub(super) fn subscribe(&mut self) -> AssetCursor {
        self.subscribers.retain(|cursor| cursor.strong_count() != 0);
        let epoch = Arc::new(AtomicU64::new(self.current));
        self.subscribers.push(Arc::downgrade(&epoch));
        AssetCursor {
            owner: Arc::downgrade(&self.owner),
            epoch,
        }
    }

    pub(super) fn publish(&mut self, changes: AssetChanges) {
        let AssetChanges {
            changed,
            directories,
            errors,
        } = changes;
        if changed.is_empty() && directories.is_empty() && errors.is_empty() {
            return;
        }
        self.current = self
            .current
            .checked_add(1)
            .expect("asset change epoch exhausted");
        self.files
            .extend(changed.into_iter().map(|uri| (uri, self.current)));
        self.directories
            .extend(directories.into_iter().map(|dir| (dir, self.current)));
        self.errors
            .extend(errors.into_iter().map(|error| (self.current, error)));
    }

    pub(super) fn poll(&mut self, cursor: Option<&mut AssetCursor>) -> AssetChanges {
        let default = cursor.is_none();
        let epoch = if let Some(cursor) = cursor {
            assert!(
                cursor.owner.ptr_eq(&Arc::downgrade(&self.owner)),
                "cursor belongs to another asset provider"
            );
            cursor.epoch.swap(self.current, Ordering::Relaxed)
        } else {
            self.default_epoch.replace(self.current).unwrap_or(0)
        };
        let mut changes = AssetChanges::default();
        if epoch != self.current {
            changes = AssetChanges {
                changed: changed_keys(&self.files, epoch),
                directories: changed_keys(&self.directories, epoch),
                errors: self
                    .errors
                    .iter()
                    .filter(|(at, _)| *at > epoch)
                    .map(|(_, error)| error.clone())
                    .collect(),
            };
        }
        if default && std::mem::take(&mut self.default_history_lagged) {
            changes.errors.push(notify::Error::generic(
                "Default asset subscriber lagged past retained change history. Refresh tracked assets and directories",
            ).into());
        }

        self.prune();
        changes
    }

    pub(super) fn unsubscribe_default(&mut self) {
        self.default_epoch = None;
        self.prune();
    }

    fn prune(&mut self) {
        let mut oldest = self.default_epoch.unwrap_or(self.current);
        self.subscribers.retain(|cursor| {
            let Some(epoch) = cursor.upgrade() else {
                return false;
            };
            oldest = oldest.min(epoch.load(Ordering::Relaxed));
            true
        });
        if self.default_epoch.is_none() {
            // Keep recent changes available for a caller that starts using the default later.
            oldest = oldest.saturating_sub(DEFAULT_REPLAY_EPOCHS);
        }
        if oldest > self.retained_after {
            let before = self.retained_counts();
            self.files.retain(|_, at| *at > oldest);
            self.directories.retain(|_, at| *at > oldest);
            self.errors.retain(|(at, _)| *at > oldest);
            self.default_history_lagged |=
                self.default_epoch.is_none() && self.retained_counts() != before;
            self.retained_after = oldest;
        }
    }
}

fn changed_keys<K: Clone>(keys: &BTreeMap<K, u64>, epoch: u64) -> Vec<K> {
    keys.iter()
        .filter(|&(_, at)| *at > epoch)
        .map(|(key, _)| key.clone())
        .collect()
}
