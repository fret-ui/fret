use super::*;

/// One literal object key or zero-based list index below a store path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ValueStep<'a> {
    /// An existing literal object key.
    Field(&'a str),
    /// An existing zero-based list index.
    Index(usize),
}

impl ValueStep<'_> {
    pub(crate) fn get(self, parent: &UiValue) -> Option<&UiValue> {
        match self {
            Self::Field(name) => parent.as_object()?.get(name),
            Self::Index(index) => parent.as_list()?.get(index),
        }
    }

    pub(crate) fn get_mut(self, parent: &mut UiValue) -> Option<&mut UiValue> {
        match (self, parent) {
            (Self::Field(name), UiValue::Object(fields)) => Arc::make_mut(fields).get_mut(name),
            (Self::Index(index), UiValue::List(items)) => Arc::make_mut(items).get_mut(index),
            _ => None,
        }
    }
}

fn replace_leaf(root: &mut UiValue, steps: &[ValueStep<'_>], value: UiValue) -> Option<UiValue> {
    let leaf = steps
        .iter()
        .try_fold(root, |parent, step| step.get_mut(parent))?;
    Some(mem::replace(leaf, value))
}

impl DataStore {
    /// Replaces an existing object field. Keys containing dots are literal.
    #[must_use]
    pub fn set_object_field(&mut self, path: PathId, field: &str, value: UiValue) -> bool {
        self.update_in_place(path, &[ValueStep::Field(field)], value)
    }

    /// Replaces an existing item without resizing the list.
    #[must_use]
    pub fn set_list_item(&mut self, path: PathId, index: usize, value: UiValue) -> bool {
        self.update_in_place(path, &[ValueStep::Index(index)], value)
    }

    /// Replaces an existing nested value, using copy-on-write for shared containers.
    /// An empty path replaces the whole value. Missing, invalid and equal writes
    /// return false. Like [`Self::set`], an equal write claims an inherited source.
    #[must_use]
    pub fn update_in_place(
        &mut self,
        path: PathId,
        steps: &[ValueStep<'_>],
        value: UiValue,
    ) -> bool {
        if steps.is_empty() {
            return self.set(path, value);
        }
        self.reap_dropped_mounts();
        let Some(index) = self.state.interner.index(path) else {
            return false;
        };
        let slot = &self.state.paths[index];
        if path == PathId::LOCALE_REV
            || slot.computed.is_some()
            || slot.bundle_readback
            || !value_is_finite(&value)
            || !valid_host_value(&value)
        {
            return false;
        }
        let Some(root) = self.get(path) else {
            return false;
        };
        let Some(old) = steps.iter().try_fold(root, |parent, step| step.get(parent)) else {
            return false;
        };
        if values_equal(old, &value) {
            if self.state.values.shared(index).is_some() {
                self.touch(path);
                self.state.values.dynamic_mut(index);
                self.mark_fallback_shadowed(path);
            }
            return false;
        }
        if self.state.projection_parent(path).is_some() {
            let mut candidate = root.clone();
            return replace_leaf(&mut candidate, steps, value).is_some()
                && self.set(path, candidate);
        }

        let scalar_check = slot.extern_refs.as_ref().and_then(|(contract, _)| {
            contract
                .bundle_type
                .accepts_scalar_patch(steps, old, &value)
        });
        if scalar_check == Some(false) {
            return false;
        }
        let row_index = match steps[0] {
            ValueStep::Index(row) => Some(row),
            ValueStep::Field(_) => None,
        };
        let keys: SmallVec<[_; 2]> = self
            .row_key_fields(path)
            .map(|key| row_index.and_then(|row| row_key(&root.as_list()?[row], key)))
            .collect();
        let mut inherited = self
            .state
            .values
            .shared(index)
            .map(|value| value.as_ref().clone());
        self.touch(path);
        let slot = &mut self.state.paths[index];
        let root = match (&mut inherited, &mut slot.secret) {
            (Some(value), _) => Some(value),
            (_, Some(secret)) => secret.dynamic_mut(),
            _ => self.state.values.dynamic_mut(index),
        };
        let Some(root) = root else { return false };
        let Some(previous) = replace_leaf(root, steps, value) else {
            return false;
        };
        if !valid_host_value(root)
            || scalar_check.is_none()
                && slot
                    .extern_refs
                    .as_ref()
                    .is_some_and(|(contract, _)| !contract.accepts_value(root))
        {
            let _ = replace_leaf(root, steps, previous);
            return false;
        }
        let claimed = inherited.is_some();
        if let Some(candidate) = inherited {
            self.state.values.replace(index, candidate);
        }
        slot.initialized = true;
        slot.revision = slot.revision.wrapping_add(1);
        if slot.secret.is_some() {
            self.value_revision = self.value_revision.wrapping_add(1);
            self.mark_bundle_change(path);
            return true;
        }
        if claimed {
            self.mark_fallback_shadowed(path);
        }
        let stable_row = row_index.filter(|&row| {
            self.state
                .values
                .get(index)
                .and_then(UiValue::as_list)
                .is_some_and(|rows| {
                    self.row_key_fields(path)
                        .zip(keys)
                        .all(|(key, old)| row_key(&rows[row], key) == old)
                })
        });
        let cause = self.source_write_attribution(path, None);
        self.value_changed_from(path, None, stable_row, cause);
        true
    }
}
