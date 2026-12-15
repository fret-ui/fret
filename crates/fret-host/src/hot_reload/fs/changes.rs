use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use super::{AssetChanges, AssetDirectory, AssetUri, WatchError};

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
    default_epoch: u64,
    subscribers: Vec<Weak<AtomicU64>>,
    // Consumers reload the newest snapshot for each key. Preserve errors individually.
    files: BTreeMap<AssetUri, u64>,
    directories: BTreeMap<AssetDirectory, u64>,
    errors: Vec<(u64, WatchError)>,
}

impl ChangeLog {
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
        let epoch = if let Some(cursor) = cursor {
            assert!(
                cursor.owner.ptr_eq(&Arc::downgrade(&self.owner)),
                "cursor belongs to another asset provider"
            );
            cursor.epoch.swap(self.current, Ordering::Relaxed)
        } else {
            std::mem::replace(&mut self.default_epoch, self.current)
        };
        if epoch == self.current {
            return AssetChanges::default();
        }
        let changes = AssetChanges {
            changed: changed_keys(&self.files, epoch),
            directories: changed_keys(&self.directories, epoch),
            errors: self
                .errors
                .iter()
                .filter(|(at, _)| *at > epoch)
                .map(|(_, error)| error.clone())
                .collect(),
        };
        let mut oldest = self.default_epoch;
        self.subscribers.retain(|cursor| {
            let Some(epoch) = cursor.upgrade() else {
                return false;
            };
            oldest = oldest.min(epoch.load(Ordering::Relaxed));
            true
        });
        self.files.retain(|_, at| *at > oldest);
        self.directories.retain(|_, at| *at > oldest);
        self.errors.retain(|(at, _)| *at > oldest);
        changes
    }
}

fn changed_keys<K: Clone>(keys: &BTreeMap<K, u64>, epoch: u64) -> Vec<K> {
    keys.iter()
        .filter(|&(_, at)| *at > epoch)
        .map(|(key, _)| key.clone())
        .collect()
}
