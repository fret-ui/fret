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
mod registry;
pub use registry::{PanelRegistry, PreparedPanel};

/// Failures validating a saved layout and its panel descriptors.
#[derive(Debug, thiserror::Error, PartialEq)]
#[non_exhaustive]
pub enum PanelArchiveError {
    /// The docking engine rejected the layout.
    #[error(transparent)]
    Dock(#[from] DockError),
    /// The archive format version is unsupported.
    #[error("unsupported panel archive version {0}")]
    Version(u32),
    /// A panel has no instance key.
    #[error("empty panel instance key")]
    EmptyId,
    /// A panel has no plugin kind.
    #[error("empty panel kind")]
    EmptyKind,
    /// Multiple descriptors share this key.
    #[error("duplicate panel {0:?}")]
    Duplicate(ExternalKey),
    /// A layout item lacks a descriptor.
    #[error("missing descriptor for {0:?}")]
    Missing(ExternalKey),
    /// A descriptor has no matching layout item.
    #[error("orphan descriptor for {0:?}")]
    Orphan(ExternalKey),
    /// The number of panels exceeds the configured limit.
    #[error("too many panels")]
    PanelCount,
    /// One panel exceeds the payload limit.
    #[error("panel payload exceeds its byte limit")]
    Payload,
    /// Combined panel data exceeds the total byte limit.
    #[error("aggregate panel payload exceeds its byte limit")]
    Total,
    /// The input cannot be decoded as a panel archive.
    #[error("malformed panel archive: {0}")]
    Decode(String),
}

/// Bounds on panel counts and opaque state sizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PanelArchiveLimits {
    /// Maximum number of panel instances.
    pub max_panels: usize,
    /// Maximum bytes in a single panel's state.
    pub max_payload_bytes: usize,
    /// Maximum combined bytes across all panel states.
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
    /// Takes the smaller limit for each independent budget.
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
    /// Validates a panel payload against the default limits.
    pub fn new(
        kind: impl Into<String>,
        version: u32,
        bytes: Vec<u8>,
    ) -> Result<Self, PanelArchiveError> {
        Self::with_limits(kind, version, bytes, PanelArchiveLimits::default())
    }
    /// Validates a panel payload against explicit limits.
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
    /// Plugin kind that owns this state.
    pub fn kind(&self) -> &str {
        &self.kind
    }
    /// Plugin-defined payload version.
    pub fn state_version(&self) -> u32 {
        self.state_version
    }
    /// Uninterpreted bytes retained for the owning plugin.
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
    /// Current archive format version.
    pub const VERSION: u32 = 1;
    /// Format version of this archive.
    pub fn version(&self) -> u32 {
        self.version
    }
    /// Saved layout using durable instance keys.
    pub fn layout(&self) -> &DockDocument {
        &self.layout
    }
    /// Checks panel descriptors against the layout and byte budgets.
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

/// Validated layout and panel state ready for restoration.
#[derive(Clone, Debug, PartialEq)]
pub struct PanelDocument {
    layout: DockDocument,
    panels: Descriptors,
    limits: PanelArchiveLimits,
}
impl PanelDocument {
    /// Converts this document to the current wire format.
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
    /// Imports an archive under its existing limits.
    pub fn from_archive(archive: PanelArchive) -> Result<Self, PanelArchiveError> {
        let limits = archive.limits;
        Self::import(archive, limits)
    }
    /// Revalidates an archive with additional local limits.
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
    /// Restores the layout, retaining placeholders for unavailable plugins.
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
    /// Creates a panel registry with explicit storage limits.
    pub fn with_limits(limits: PanelArchiveLimits) -> Self {
        Self {
            limits,
            ..Default::default()
        }
    }
    /// Sets the application version included in future snapshots.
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
    /// Looks up the runtime identity of a durable panel key.
    pub fn item(&self, key: &ExternalKey) -> Option<ItemId> {
        self.keys.id_of(key)
    }
    /// Returns the last retained payload, including for disabled panels.
    pub fn state(&self, item: ItemId) -> Option<&PanelState> {
        self.states.get(&item)
    }
    /// Marks a known panel unavailable without discarding its state.
    pub fn disable(&mut self, item: ItemId) -> bool {
        if !self.states.contains_key(&item) {
            return false;
        }
        self.pending.insert(item);
        self.inactive.insert(item)
    }
    /// Returns a fallback title for an unavailable panel.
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
    /// Captures the live layout and state of every registered layout item.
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
