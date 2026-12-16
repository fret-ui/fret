//! Durable panel instances. Slot keys identify instances, including multiple panels of one kind.
use dockspace::{DockDocument, DockError, DockPolicy, Dockspace, ExternalKey, ItemId, ItemKeyMap};
use std::collections::{BTreeMap, BTreeSet};

/// The host owns encoding and migration. The docking layer never parses the payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelState {
    kind: String,
    state_version: u32,
    opaque_state: Vec<u8>,
}

impl PanelState {
    pub fn new(kind: impl Into<String>, state_version: u32, opaque_state: Vec<u8>) -> Self {
        Self {
            kind: kind.into(),
            state_version,
            opaque_state,
        }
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

/// Codec-independent wire data. The host can serialize this tuple directly using
/// the same serializer as DockDocument. Panel values are (kind, version, bytes).
pub type PanelArchive = (DockDocument, BTreeMap<ExternalKey, (String, u32, Vec<u8>)>);

/// Layout plus durable plugin data, keyed by instance instead of plugin kind.
#[derive(Clone, Debug, PartialEq)]
pub struct PanelDocument {
    layout: DockDocument,
    panels: BTreeMap<ExternalKey, PanelState>,
}

impl PanelDocument {
    /// Move all bytes into a serializable representation without cloning payloads.
    pub fn into_archive(self) -> PanelArchive {
        (
            self.layout,
            self.panels
                .into_iter()
                .map(|(key, panel)| {
                    let PanelState {
                        kind,
                        state_version,
                        opaque_state,
                    } = panel;
                    (key, (kind, state_version, opaque_state))
                })
                .collect(),
        )
    }

    /// Also accepts legacy layouts with an empty panel map.
    pub fn from_archive((layout, panels): PanelArchive) -> Self {
        Self {
            layout,
            panels: panels
                .into_iter()
                .map(|(key, (kind, version, bytes))| (key, PanelState::new(kind, version, bytes)))
                .collect(),
        }
    }

    /// Restore all slots before opening any plugin. Unknown kinds remain visible.
    /// The callback only tests availability and never performs migration.
    pub fn restore(
        self,
        policy: DockPolicy,
        mut enabled: impl FnMut(&str) -> bool,
    ) -> Result<(Dockspace, PanelSlots), DockError> {
        let mut slots = PanelSlots::default();
        let mut states = self.panels;
        let (layout, _) = self.layout.into_layout(&mut slots.keys, |_| true)?;
        let dock = Dockspace::from_layout(layout, policy)?;
        for item in dock.all_items() {
            if let Some(key) = slots.keys.key_of(item) {
                let state = states
                    .remove(key)
                    .unwrap_or_else(|| PanelState::new(key.as_str(), 0, Vec::new()));
                if !enabled(state.kind()) {
                    slots.inactive.insert(item);
                }
                slots.pending.insert(item);
                slots.states.insert(item, state);
            }
        }
        Ok((dock, slots))
    }
}

/// Live state paired with a dock. An inactive tab can use the placeholder title as its label.
#[derive(Debug, Default)]
pub struct PanelSlots {
    keys: ItemKeyMap,
    states: BTreeMap<ItemId, PanelState>,
    inactive: BTreeSet<ItemId>,
    pending: BTreeSet<ItemId>,
}

impl PanelSlots {
    /// Register a live panel or save its latest state before disabling it.
    pub fn register(
        &mut self,
        item: ItemId,
        key: impl Into<ExternalKey>,
        state: PanelState,
    ) -> Result<(), DockError> {
        self.keys.bind(item, key)?;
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
        if !dock.remove_item(item)? {
            return Ok(false);
        }
        self.keys.unbind_item(item);
        self.states.remove(&item);
        self.inactive.remove(&item);
        self.pending.remove(&item);
        Ok(true)
    }
    pub fn snapshot(&self, dock: &Dockspace) -> Result<PanelDocument, DockError> {
        let layout = DockDocument::from_layout(&dock.to_layout(), &self.keys, None)?;
        let panels = dock
            .all_items()
            .into_iter()
            .filter_map(|item| {
                Some((
                    self.keys.key_of(item)?.clone(),
                    self.states.get(&item)?.clone(),
                ))
            })
            .collect();
        Ok(PanelDocument { layout, panels })
    }
}
