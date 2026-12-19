use super::{
    BTreeMap, DockError, Dockspace, ExternalKey, ItemId, PanelArchiveError, PanelSlots, PanelState,
};

/// Hosts supply the runtime binding and its factory. The registry retains the
/// durable state independently, including bytes from newer or absent plugins.
#[derive(Debug)]
pub struct PanelRegistry<B> {
    slots: PanelSlots,
    versions: BTreeMap<String, u32>,
    installed: BTreeMap<ItemId, Option<B>>,
    revision: u64,
}

/// A factory result reserved for one slot. Dropping it cancels installation.
/// The exclusive borrow prevents a stale install after retirement or key reuse.
#[must_use]
#[derive(Debug)]
pub struct PreparedPanel<'a, B> {
    registry: &'a mut PanelRegistry<B>,
    item: ItemId,
    binding: Option<B>,
}

impl<B> Default for PanelRegistry<B> {
    fn default() -> Self {
        Self::new(PanelSlots::default())
    }
}

impl<B> PanelRegistry<B> {
    /// Start with fresh slots or those returned by `PanelDocument::restore`.
    pub fn new(slots: PanelSlots) -> Self {
        Self {
            slots,
            versions: BTreeMap::new(),
            installed: BTreeMap::new(),
            revision: 0,
        }
    }

    /// The current archive descriptors and stable keys, including placeholders.
    pub fn slots(&self) -> &PanelSlots {
        &self.slots
    }

    /// Monotonic installation and archive change counter for this workspace.
    pub fn archive_revision(&self) -> u64 {
        self.revision
    }

    fn changed(&mut self) {
        self.revision = self.revision.saturating_add(1);
    }

    /// Register a factory's supported format or raise its version ceiling.
    /// Multiple instance keys may share one kind.
    pub fn register_kind(&mut self, kind: &str, version: u32) -> Result<bool, PanelArchiveError> {
        if kind.trim().is_empty() {
            return Err(PanelArchiveError::EmptyKind);
        }
        if self
            .versions
            .get(kind)
            .is_some_and(|&current| current >= version)
        {
            return Ok(false);
        }
        self.versions.insert(kind.to_owned(), version);
        Ok(true)
    }

    /// Reserve a new instance. Existing descriptors can only be changed by
    /// saving an installed binding or retiring the item.
    pub fn register(
        &mut self,
        item: ItemId,
        key: impl Into<ExternalKey>,
        state: PanelState,
    ) -> Result<(), PanelArchiveError> {
        let key = key.into();
        if self.slots.state(item).is_some() || self.slots.item(&key).is_some() {
            return Err(PanelArchiveError::Duplicate(key));
        }
        self.slots.register(item, key, state)?;
        self.changed();
        Ok(())
    }

    /// Returns a live binding. Uninstalled and unavailable items have none.
    pub fn binding(&self, item: ItemId) -> Option<&B> {
        self.installed.get(&item)?.as_ref()
    }

    /// Borrow an installed binding for application updates. Persist edits with [Self::save].
    pub fn binding_mut(&mut self, item: ItemId) -> Option<&mut B> {
        self.installed.get_mut(&item)?.as_mut()
    }

    /// Whether the installed item is waiting for a compatible factory.
    pub fn is_placeholder(&self, item: ItemId) -> bool {
        matches!(self.installed.get(&item), Some(None))
    }

    fn supported(&self, state: &PanelState) -> bool {
        self.versions
            .get(state.kind())
            .is_some_and(|&version| version >= state.state_version())
    }

    /// Prepare an uninstalled descriptor. Missing and already installed items
    /// return None. A failed factory leaves the descriptor available for retry.
    pub fn prepare<E>(
        &mut self,
        item: ItemId,
        build: impl FnOnce(&ExternalKey, &PanelState) -> Result<B, E>,
    ) -> Result<Option<PreparedPanel<'_, B>>, E> {
        let (Some(state), Some(key)) = (self.slots.state(item), self.slots.keys.key_of(item))
        else {
            return Ok(None);
        };
        if self.installed.contains_key(&item) {
            return Ok(None);
        }
        let binding = if self.supported(state) {
            Some(build(key, state)?)
        } else {
            None
        };
        Ok(Some(PreparedPanel {
            registry: self,
            item,
            binding,
        }))
    }

    /// Upgrade a placeholder in place. A mismatched or unavailable factory
    /// leaves its original payload and layout untouched.
    pub fn claim<E>(
        &mut self,
        item: ItemId,
        kind: &str,
        build: impl FnOnce(&ExternalKey, &PanelState) -> Result<B, E>,
    ) -> Result<bool, E> {
        let (Some(state), Some(key)) = (self.slots.state(item), self.slots.keys.key_of(item))
        else {
            return Ok(false);
        };
        if !self.is_placeholder(item) || state.kind() != kind || !self.supported(state) {
            return Ok(false);
        }
        let binding = build(key, state)?;
        PreparedPanel {
            registry: self,
            item,
            binding: Some(binding),
        }
        .install();
        Ok(true)
    }

    /// Save changed state for the same live kind within the original archive budgets.
    pub fn save(&mut self, item: ItemId, state: PanelState) -> Result<bool, PanelArchiveError> {
        let Some(old) = self.slots.state(item) else {
            return Ok(false);
        };
        if self.binding(item).is_none()
            || old == &state
            || old.kind() != state.kind()
            || !self.supported(&state)
        {
            return Ok(false);
        }
        let key = self
            .slots
            .keys
            .key_of(item)
            .ok_or(PanelArchiveError::EmptyId)?
            .clone();
        self.slots.register(item, key, state)?;
        self.changed();
        Ok(true)
    }

    /// Release the binding and key after a successful close, including when
    /// the dock already removed the tab.
    pub fn retire(&mut self, dock: &mut Dockspace, item: ItemId) -> Result<bool, DockError> {
        if self.slots.state(item).is_none() {
            return Ok(false);
        }
        self.slots.discard(dock, item)?;
        self.installed.remove(&item);
        self.changed();
        Ok(true)
    }
}

impl<B> PreparedPanel<'_, B> {
    /// Whether installation will show a placeholder.
    pub fn is_placeholder(&self) -> bool {
        self.binding.is_none()
    }

    /// Commit the prepared binding or reserve its unavailable slot.
    pub fn install(self) {
        let Self {
            registry,
            item,
            binding,
        } = self;
        if binding.is_some() {
            registry.slots.pending.remove(&item);
            registry.slots.inactive.remove(&item);
        } else {
            registry.slots.disable(item);
        }
        registry.installed.insert(item, binding);
        registry.changed();
    }
}
