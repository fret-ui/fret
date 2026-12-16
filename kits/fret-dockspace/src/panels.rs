//! Durable panel instances. Keys identify instances, including multiple panels of one kind.
use dockspace::{
    DockDocument, DockError, DockPolicy, Dockspace, ExternalKey, ItemId, ItemKeyMap,
    persistence::{SavedNode, SavedTab},
};
use serde::{Serialize, Serializer};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

mod decode;

#[derive(Debug, thiserror::Error, PartialEq)]
#[non_exhaustive]
pub enum PanelArchiveError {
    #[error(transparent)]
    Dock(#[from] DockError),
    #[error("unsupported panel archive version {0}")]
    Version(u32),
    #[error("empty panel instance key")]
    EmptyId,
    #[error("empty panel kind")]
    EmptyKind,
    #[error("duplicate panel {0:?}")]
    Duplicate(ExternalKey),
    #[error("missing descriptor for {0:?}")]
    Missing(ExternalKey),
    #[error("orphan descriptor for {0:?}")]
    Orphan(ExternalKey),
    #[error("too many panels")]
    PanelCount,
    #[error("panel payload exceeds its byte limit")]
    Payload,
    #[error("aggregate panel payload exceeds its byte limit")]
    Total,
    #[error("malformed panel archive: {0}")]
    Decode(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PanelArchiveLimits {
    pub max_panels: usize,
    pub max_payload_bytes: usize,
    pub max_total_bytes: usize,
}
impl Default for PanelArchiveLimits {
    fn default() -> Self {
        Self {
            max_panels: 4096,
            max_payload_bytes: 16 << 20,
            max_total_bytes: 64 << 20,
        }
    }
}
impl PanelArchiveLimits {
    #[must_use]
    pub fn tighten(self, other: Self) -> Self {
        let Self {
            max_panels,
            max_payload_bytes,
            max_total_bytes,
        } = other;
        Self {
            max_panels: self.max_panels.min(max_panels),
            max_payload_bytes: self.max_payload_bytes.min(max_payload_bytes),
            max_total_bytes: self.max_total_bytes.min(max_total_bytes),
        }
    }
    fn admit(self, count: usize, used: usize, bytes: usize) -> Result<usize, PanelArchiveError> {
        if count > self.max_panels {
            return Err(PanelArchiveError::PanelCount);
        }
        if bytes > self.max_payload_bytes {
            return Err(PanelArchiveError::Payload);
        }
        used.checked_add(bytes)
            .filter(|&total| total <= self.max_total_bytes)
            .ok_or(PanelArchiveError::Total)
    }
}

/// The host owns encoding and migration. Snapshots share immutable payloads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelState {
    kind: String,
    state_version: u32,
    opaque_state: Arc<[u8]>,
}
impl PanelState {
    pub fn new(
        kind: impl Into<String>,
        version: u32,
        bytes: Vec<u8>,
    ) -> Result<Self, PanelArchiveError> {
        Self::with_limits(kind, version, bytes, PanelArchiveLimits::default())
    }
    pub fn with_limits(
        kind: impl Into<String>,
        state_version: u32,
        bytes: Vec<u8>,
        limits: PanelArchiveLimits,
    ) -> Result<Self, PanelArchiveError> {
        let kind = kind.into();
        if kind.trim().is_empty() {
            return Err(PanelArchiveError::EmptyKind);
        }
        limits.admit(1, 0, bytes.len())?;
        Ok(Self {
            kind,
            state_version,
            opaque_state: bytes.into(),
        })
    }
    pub fn kind(&self) -> &str {
        &self.kind
    }
    pub fn state_version(&self) -> u32 {
        self.state_version
    }
    pub fn opaque_state(&self) -> &[u8] {
        &self.opaque_state
    }
}
impl Serialize for PanelState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Self {
            kind,
            state_version,
            opaque_state,
        } = self;
        (kind, state_version, opaque_state.as_ref()).serialize(serializer)
    }
}

type Descriptors = BTreeMap<ExternalKey, PanelState>;

/// Wire sequence [layout, descriptors, version]. Only an unversioned pair
/// with an explicitly empty descriptor map requests legacy layout migration.
#[derive(Clone, Debug, PartialEq)]
pub struct PanelArchive {
    layout: DockDocument,
    panels: Descriptors,
    version: u32,
    limits: PanelArchiveLimits,
}
impl Serialize for PanelArchive {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Self {
            layout,
            panels,
            version,
            limits: _,
        } = self;
        (layout, panels, version).serialize(serializer)
    }
}
impl PanelArchive {
    pub const VERSION: u32 = 1;
    pub fn version(&self) -> u32 {
        self.version
    }
    pub fn layout(&self) -> &DockDocument {
        &self.layout
    }
    pub fn new(
        layout: DockDocument,
        entries: impl IntoIterator<Item = (ExternalKey, PanelState)>,
        limits: PanelArchiveLimits,
    ) -> Result<Self, PanelArchiveError> {
        let mut panels = Descriptors::new();
        let mut used = 0;
        for (key, state) in entries {
            if panels.contains_key(&key) {
                return Err(PanelArchiveError::Duplicate(key));
            }
            used = limits.admit(panels.len() + 1, used, state.opaque_state.len())?;
            panels.insert(key, state);
        }
        Self::validate(layout, panels, Some(Self::VERSION), limits)
    }
    fn validate(
        layout: DockDocument,
        mut panels: Descriptors,
        version: Option<u32>,
        limits: PanelArchiveLimits,
    ) -> Result<Self, PanelArchiveError> {
        if let Some(v) = version
            && v != Self::VERSION
        {
            return Err(PanelArchiveError::Version(v));
        }
        let legacy = version.is_none() && panels.is_empty();
        let mut keys = BTreeSet::new();
        let mut add = |key: &ExternalKey| {
            if key.as_str().trim().is_empty() {
                return Err(PanelArchiveError::EmptyId);
            }
            if !keys.insert(key.clone()) {
                return Err(PanelArchiveError::Duplicate(key.clone()));
            }
            limits.admit(keys.len(), 0, 0)?;
            if legacy {
                panels.insert(
                    key.clone(),
                    PanelState::with_limits(key.as_str(), 0, Vec::new(), limits)?,
                );
            }
            Ok(())
        };
        for node in &layout.nodes {
            match node {
                SavedNode::Pane { item } => add(item)?,
                SavedNode::Tabs { tabs, .. } => {
                    for tab in tabs {
                        if let SavedTab::Item(key) = tab {
                            add(key)?;
                        }
                    }
                }
                SavedNode::Grid { .. } | SavedNode::Split { .. } => {}
            }
        }
        let mut used = 0;
        for (key, state) in &panels {
            if key.as_str().trim().is_empty() {
                return Err(PanelArchiveError::EmptyId);
            }
            if !keys.contains(key) {
                return Err(PanelArchiveError::Orphan(key.clone()));
            }
            used = limits.admit(panels.len(), used, state.opaque_state.len())?;
        }
        if let Some(key) = keys.iter().find(|key| !panels.contains_key(*key)) {
            return Err(PanelArchiveError::Missing(key.clone()));
        }
        Ok(Self {
            layout,
            panels,
            version: Self::VERSION,
            limits,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PanelDocument {
    layout: DockDocument,
    panels: Descriptors,
    limits: PanelArchiveLimits,
}
impl PanelDocument {
    pub fn into_archive(self) -> PanelArchive {
        let Self {
            layout,
            panels,
            limits,
        } = self;
        PanelArchive {
            layout,
            panels,
            version: PanelArchive::VERSION,
            limits,
        }
    }
    pub fn from_archive(archive: PanelArchive) -> Result<Self, PanelArchiveError> {
        let limits = archive.limits;
        Self::import(archive, limits)
    }
    pub fn import(
        archive: PanelArchive,
        limits: PanelArchiveLimits,
    ) -> Result<Self, PanelArchiveError> {
        let PanelArchive {
            layout,
            panels,
            version,
            limits: original,
        } = archive;
        let limits = original.tighten(limits);
        let checked = PanelArchive::validate(layout, panels, Some(version), limits)?;
        Ok(Self {
            layout: checked.layout,
            panels: checked.panels,
            limits,
        })
    }
    pub fn restore(
        self,
        policy: DockPolicy,
        enabled: impl FnMut(&str) -> bool,
    ) -> Result<(Dockspace, PanelSlots), PanelArchiveError> {
        self.restore_with_policy(|_| policy, enabled)
    }
    /// Bind per-item rules after resolving all durable keys, before opening plugins.
    pub fn restore_with_policy(
        self,
        policy: impl FnOnce(&ItemKeyMap) -> DockPolicy,
        mut enabled: impl FnMut(&str) -> bool,
    ) -> Result<(Dockspace, PanelSlots), PanelArchiveError> {
        let Self {
            layout,
            mut panels,
            limits,
        } = self;
        let mut slots = PanelSlots::with_limits(limits);
        slots.app_version = layout.app_version;
        let (layout, _) = layout.into_layout(&mut slots.keys, |_| true)?;
        let dock = Dockspace::from_layout(layout, policy(&slots.keys))?;
        for item in dock.all_items() {
            let key = slots.keys.key_of(item).ok_or(PanelArchiveError::EmptyId)?;
            let state = panels
                .remove(key)
                .ok_or_else(|| PanelArchiveError::Missing(key.clone()))?;
            if !enabled(state.kind()) {
                slots.inactive.insert(item);
            }
            slots.pending.insert(item);
            slots.bytes += state.opaque_state.len();
            slots.states.insert(item, state);
        }
        if let Some((key, _)) = panels.pop_first() {
            return Err(PanelArchiveError::Orphan(key));
        }
        Ok((dock, slots))
    }
}

/// Live state paired with a dock. An inactive tab can use the placeholder title as its label.
#[derive(Debug, Default)]
pub struct PanelSlots {
    limits: PanelArchiveLimits,
    app_version: Option<u32>,
    bytes: usize,
    keys: ItemKeyMap,
    states: BTreeMap<ItemId, PanelState>,
    inactive: BTreeSet<ItemId>,
    pending: BTreeSet<ItemId>,
}

impl PanelSlots {
    pub fn with_limits(limits: PanelArchiveLimits) -> Self {
        Self {
            limits,
            ..Default::default()
        }
    }
    pub fn set_app_version(&mut self, version: Option<u32>) {
        self.app_version = version;
    }
    /// Register a live panel or save its latest state before disabling it.
    pub fn register(
        &mut self,
        item: ItemId,
        key: impl Into<ExternalKey>,
        state: PanelState,
    ) -> Result<(), PanelArchiveError> {
        let key = key.into();
        if key.as_str().trim().is_empty() {
            return Err(PanelArchiveError::EmptyId);
        }
        let old = self.states.get(&item);
        let bytes = self.limits.admit(
            self.states.len() + usize::from(old.is_none()),
            self.bytes - old.map_or(0, |s| s.opaque_state.len()),
            state.opaque_state.len(),
        )?;
        self.keys.bind(item, key)?;
        self.bytes = bytes;
        self.states.insert(item, state);
        Ok(())
    }
    pub fn item(&self, key: &ExternalKey) -> Option<ItemId> {
        self.keys.id_of(key)
    }
    pub fn state(&self, item: ItemId) -> Option<&PanelState> {
        self.states.get(&item)
    }
    pub fn disable(&mut self, item: ItemId) -> bool {
        if !self.states.contains_key(&item) {
            return false;
        }
        self.pending.insert(item);
        self.inactive.insert(item)
    }
    pub fn placeholder_title(&self, item: ItemId) -> Option<String> {
        self.inactive
            .contains(&item)
            .then(|| format!("{} (Unavailable)", self.states[&item].kind()))
    }
    /// A matching plugin can take its restoration turn once, without moving the tab.
    /// The last payload remains available for saving until replaced by the host.
    pub fn reclaim(&mut self, item: ItemId, kind: &str) -> Option<&PanelState> {
        let state = self.states.get(&item)?;
        if state.kind() != kind || !self.pending.remove(&item) {
            return None;
        }
        self.inactive.remove(&item);
        Some(state)
    }
    /// Explicit close removes both the tab and its durable identity.
    pub fn discard(&mut self, dock: &mut Dockspace, item: ItemId) -> Result<bool, DockError> {
        let removed = dock.remove_item(item)?;
        self.keys.unbind_item(item);
        let old = self.states.remove(&item);
        self.bytes -= old.as_ref().map_or(0, |s| s.opaque_state.len());
        self.inactive.remove(&item);
        self.pending.remove(&item);
        Ok(removed || old.is_some())
    }
    pub fn snapshot(&self, dock: &Dockspace) -> Result<PanelDocument, PanelArchiveError> {
        let layout = DockDocument::from_layout(&dock.to_layout(), &self.keys, self.app_version)?;
        let mut panels = Descriptors::new();
        for item in dock.all_items() {
            let key = self.keys.key_of(item).ok_or(PanelArchiveError::EmptyId)?;
            let state = self
                .states
                .get(&item)
                .ok_or_else(|| PanelArchiveError::Missing(key.clone()))?;
            panels.insert(key.clone(), state.clone());
        }
        Ok(PanelDocument {
            layout,
            panels,
            limits: self.limits,
        })
    }
}
