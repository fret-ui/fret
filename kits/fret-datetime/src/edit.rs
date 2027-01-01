use fret_base::WriteOutcome;
use fret_core::{ChangeSource, ControlledValue, EditPhase, EditSession, TransactionId};

/// Identifies an edit from a particular binding of a mounted picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PickerEditKey {
    pub(crate) binding: TransactionId,
    tx: TransactionId,
}

/// A typed edit intent. Persist committed values through the host's model and Undo system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PickerEdit<T> {
    pub(crate) tx: TransactionId,
    pub(crate) key: Option<PickerEditKey>,
    pub(crate) phase: EditPhase,
    pub(crate) baseline: T,
    pub(crate) value: T,
}

impl<T> PickerEdit<T> {
    /// Pairs a transaction phase with its original and proposed values.
    pub const fn new(
        tx: TransactionId,
        key: Option<PickerEditKey>,
        phase: EditPhase,
        baseline: T,
        value: T,
    ) -> Self {
        Self {
            tx,
            key,
            phase,
            baseline,
            value,
        }
    }

    /// Transaction identifier shared by phases of the same edit.
    pub const fn tx(&self) -> TransactionId {
        self.tx
    }

    /// Use this key to settle a host-controlled commit through `DateTimeMount`.
    pub const fn key(&self) -> Option<PickerEditKey> {
        self.key
    }

    /// Stage of the edit to publish to the host.
    pub const fn phase(&self) -> EditPhase {
        self.phase
    }

    /// Value at the start of the transaction.
    pub fn baseline(&self) -> T
    where
        T: Copy,
    {
        self.baseline
    }

    /// Borrows the value at the start of the transaction.
    pub const fn baseline_ref(&self) -> &T {
        &self.baseline
    }

    /// Value proposed for this phase.
    pub fn value(&self) -> T
    where
        T: Copy,
    {
        self.value
    }

    /// Borrows the value proposed for this phase.
    pub const fn value_ref(&self) -> &T {
        &self.value
    }

    /// Consumes the edit and returns its `(baseline, value)` pair.
    pub fn into_parts(self) -> (T, T) {
        (self.baseline, self.value)
    }
}

/// An input can start an edit and publish one subsequent phase in the same call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PickerUpdate<T> {
    /// Whether the picker consumed the input, even without a value change.
    pub handled: bool,
    begin: Option<PickerEdit<T>>,
    change: Option<PickerEdit<T>>,
}

impl<T: Copy> PickerUpdate<T> {
    /// Yields the begin notification before any subsequent phase from this input.
    pub fn edits(&self) -> impl Iterator<Item = PickerEdit<T>> {
        [self.begin, self.change].into_iter().flatten()
    }

    pub(crate) fn handled() -> Self {
        Self {
            handled: true,
            ..Self::ignored()
        }
    }

    pub(crate) fn ignored() -> Self {
        Self {
            handled: false,
            begin: None,
            change: None,
        }
    }
}

#[derive(Debug)]
pub(crate) struct PickerSession<T> {
    session: EditSession<T, T>,
    value: ControlledValue<T>,
    binding: Option<TransactionId>,
    pending: Vec<TransactionId>,
    displayed_commit: Option<TransactionId>,
    embedded: bool,
}

impl<T: Copy + PartialEq> PickerSession<T> {
    pub(crate) fn new(value: T) -> Self {
        Self {
            session: EditSession::default(),
            value: ControlledValue::new(value, ChangeSource::Programmatic),
            binding: None,
            pending: Vec::new(),
            displayed_commit: None,
            embedded: false,
        }
    }

    /// A composite owns the transaction while its children keep only their local draft.
    pub(crate) fn embed(&mut self) {
        self.embedded = true;
    }

    pub(crate) fn is_embedded(&self) -> bool {
        self.embedded
    }

    pub(crate) fn session(&self) -> &EditSession<T, T> {
        &self.session
    }

    pub(crate) fn accepted(&self) -> T {
        self.value.accepted
    }

    pub(crate) fn displayed(&self) -> T {
        self.session
            .draft()
            .copied()
            .unwrap_or(*self.value.displayed())
    }

    pub(crate) fn revision(&self) -> u64 {
        self.value.revision
    }

    pub(crate) fn binding(&self) -> Option<TransactionId> {
        self.binding
    }

    pub(crate) fn observe(&mut self, value: T, revision: u64) -> bool {
        self.value
            .observe_external(value, revision, ChangeSource::Programmatic)
    }

    pub(crate) fn replace(&mut self, value: T, update: &mut PickerUpdate<T>) {
        self.cancel(update);
        self.pending.clear();
        self.clear_commit_preview();
        self.observe(value, self.revision());
    }

    pub(crate) fn bind(&mut self, binding: TransactionId, update: &mut PickerUpdate<T>) -> bool {
        if self.binding == Some(binding) {
            return false;
        }
        self.replace(self.accepted(), update);
        self.binding = Some(binding);
        self.value.revision = 0;
        true
    }

    pub(crate) fn awaits_receipt(&self, key: PickerEditKey) -> bool {
        self.binding == Some(key.binding) && self.pending.contains(&key.tx)
    }

    pub(crate) fn settle(&mut self, key: PickerEditKey, outcome: WriteOutcome<T>) -> bool {
        if self.binding != Some(key.binding) {
            return false;
        }
        let Some(index) = self.pending.iter().position(|&tx| tx == key.tx) else {
            return false;
        };
        self.pending.swap_remove(index);
        if self.displayed_commit == Some(key.tx) {
            self.clear_commit_preview();
        }
        if let WriteOutcome::Accepted {
            canonical,
            revision,
        }
        | WriteOutcome::Conflict {
            current: canonical,
            revision,
        } = outcome
        {
            self.observe(canonical, revision);
        }
        true
    }

    pub(crate) fn begin(&mut self, update: &mut PickerUpdate<T>) {
        if self.embedded || self.session.is_active() {
            return;
        }
        let tx = TransactionId::allocate();
        let baseline = self.accepted();
        let displayed = self.displayed();
        if self.session.begin(tx, baseline, displayed) {
            self.clear_commit_preview();
            update.begin = Some(self.edit(tx, EditPhase::Begin, baseline, baseline));
        }
    }

    pub(crate) fn live(&mut self, value: T, update: &mut PickerUpdate<T>) {
        if self.embedded {
            self.value.stage_draft(value);
            return;
        }
        if let (Some(tx), Some(&baseline)) = (self.session.active_tx(), self.session.baseline())
            && self.session.draft() != Some(&value)
            && self.session.update_live(tx, value)
        {
            update.change = Some(self.edit(tx, EditPhase::Live, baseline, value));
        }
    }

    pub(crate) fn commit(&mut self, value: T, update: &mut PickerUpdate<T>) {
        if self.embedded {
            self.value.stage_draft(value);
            return;
        }
        let Some(tx) = self.session.active_tx() else {
            return;
        };
        self.session.update_live(tx, value);
        if let Some((baseline, value)) = self.session.commit(tx) {
            update.change = Some(self.edit(tx, EditPhase::Commit, baseline, value));
            if self.binding.is_some() {
                self.pending.push(tx);
                self.displayed_commit = Some(tx);
                self.value.stage_draft(value);
            } else {
                self.observe(value, self.revision());
            }
        }
    }

    pub(crate) fn cancel(&mut self, update: &mut PickerUpdate<T>) -> bool {
        if let Some(tx) = self.session.active_tx()
            && let Some(baseline) = self.session.cancel(tx)
        {
            update.change = Some(self.edit(tx, EditPhase::Cancel, baseline, baseline));
            return true;
        }
        false
    }

    fn clear_commit_preview(&mut self) {
        self.displayed_commit = None;
        self.value.cancel_draft();
    }

    fn edit(&self, tx: TransactionId, phase: EditPhase, baseline: T, value: T) -> PickerEdit<T> {
        PickerEdit {
            tx,
            key: self.binding.map(|binding| PickerEditKey { binding, tx }),
            phase,
            baseline,
            value,
        }
    }
}

pub(crate) fn key_digit(key: &fret_core::input::KeyCode) -> Option<u8> {
    use fret_core::input::KeyCode::*;
    match key {
        Character(text) => match text.as_bytes() {
            [digit @ b'0'..=b'9'] => Some(digit - b'0'),
            _ => None,
        },
        Numpad0 => Some(0),
        Numpad1 => Some(1),
        Numpad2 => Some(2),
        Numpad3 => Some(3),
        Numpad4 => Some(4),
        Numpad5 => Some(5),
        Numpad6 => Some(6),
        Numpad7 => Some(7),
        Numpad8 => Some(8),
        Numpad9 => Some(9),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_edit_exposes_non_copy_values() {
        let edit = PickerEdit::new(
            TransactionId::allocate(),
            None,
            EditPhase::Commit,
            String::from("2026-01-01"),
            String::from("2026-01-02"),
        );
        assert_eq!(edit.baseline_ref(), "2026-01-01");
        assert_eq!(edit.value_ref(), "2026-01-02");
        assert_eq!(
            edit.into_parts(),
            (String::from("2026-01-01"), String::from("2026-01-02"))
        );
    }
}
