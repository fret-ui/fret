//! A typed edit decision over the current port. The runtime owns the receipt,
//! so rebinding from a host sample also retires any draft it settled or rejected.

use crate::{BaseDelta, ControlId, ControlState, EditProposal, PortDelta, ValuePort};
use fret_core::{ChangeReason, EditPhase};
use fret_data::{DataStore, UiValue, WriterAuthority};

#[derive(Debug, PartialEq)]
pub(crate) enum ControlledChannel<T> {
    SelfBacked { value: T },
    Controlled { accepted: T, pending: Option<T> },
    ReadOnlyControlled { accepted: T },
}

impl<T: Copy + PartialEq> ControlledChannel<T> {
    pub(crate) fn bind(writer: WriterAuthority, accepted: T, draft: Option<T>) -> Self {
        match writer {
            WriterAuthority::ReadOnly => Self::ReadOnlyControlled { accepted },
            WriterAuthority::LocalSlot => Self::SelfBacked {
                value: draft.unwrap_or(accepted),
            },
            _ => Self::Controlled {
                accepted,
                pending: draft,
            },
        }
    }

    pub(crate) fn writable(&self) -> bool {
        !matches!(self, Self::ReadOnlyControlled { .. })
    }

    /// Emit only a changed proposal. A controlled edit keeps its accepted baseline
    /// even when the user returns to it while a different draft is active.
    pub(crate) fn propose(&mut self, next: T) -> Option<T> {
        match self {
            Self::SelfBacked { value } if *value != next => *value = next,
            Self::Controlled { accepted, pending } if pending.unwrap_or(*accepted) != next => {
                *pending = Some(next);
            }
            _ => return None,
        }
        Some(next)
    }
}

impl ControlState {
    pub(crate) fn propose_open(
        &self,
        store: &DataStore,
        baseline: Option<bool>,
        open: bool,
        reason: ChangeReason,
    ) -> Option<EditProposal> {
        if baseline == Some(open) || !self.can_write(store) {
            return None;
        }
        Some(EditProposal::absolute(
            UiValue::Bool(open),
            EditPhase::Commit,
            reason,
        ))
    }

    pub(crate) fn can_write(&self, store: &DataStore) -> bool {
        self.edit_channel(store, self.accepted_value(), None)
            .writable()
    }

    pub(crate) fn edit_channel<T: Copy + PartialEq>(
        &self,
        store: &DataStore,
        accepted: T,
        pending: Option<T>,
    ) -> ControlledChannel<T> {
        ControlledChannel::bind(self.writer_authority(store), accepted, pending)
    }

    /// Compare discrete proposals in the control's logical domain. A live edit
    /// still needs a Commit even when it confirms the current preview.
    pub(crate) fn admit_discrete<T: PartialEq>(
        &self,
        store: &DataStore,
        next: &UiValue,
        normalize: impl Fn(&UiValue) -> T,
    ) -> Option<()> {
        if self.draft_phase() == Some(crate::DraftPhase::Editing) {
            return self.can_write(store).then_some(());
        }
        let accepted = normalize(self.accepted_value());
        let pending = self.draft_value().map(&normalize);
        self.edit_channel(store, &accepted, pending.as_ref())
            .propose(&normalize(next))?;
        Some(())
    }

    // Local normalization also applies while interaction is disabled.
    pub(crate) fn self_backed(&self) -> bool {
        matches!(self.port(), ValuePort::Local(_))
    }

    pub(crate) fn logical_value(&self) -> &UiValue {
        self.draft_value().unwrap_or_else(|| self.accepted_value())
    }
}

impl BaseDelta {
    /// Replace an unpublished intermediate value, dropping a round trip.
    /// Disclosure changes may only merge with the immediately preceding event.
    pub(crate) fn normalize_value(
        &mut self,
        id: ControlId,
        accepted: &mut UiValue,
        canonical: &UiValue,
        adjacent: bool,
    ) -> Option<UiValue> {
        if accepted == canonical {
            return None;
        }
        let raw = std::mem::replace(accepted, canonical.clone());
        let limit = if adjacent { 1 } else { self.ports.len() };
        for (index, change) in self.ports.iter_mut().enumerate().rev().take(limit) {
            if let PortDelta::ValueChanged {
                control,
                previous,
                current,
                ..
            } = change
                && *control == id
                && *current == raw
            {
                current.clone_from(canonical);
                if previous == current {
                    self.ports.remove(index);
                }
                return None;
            }
        }
        Some(raw)
    }

    pub(crate) fn retract_close(
        &mut self,
        id: ControlId,
        revision: u64,
        accepted: &mut UiValue,
        guarded_revision: &mut Option<u64>,
    ) {
        if *accepted != UiValue::Bool(false) {
            return;
        }
        *guarded_revision = Some(revision);
        *accepted = UiValue::Bool(true);
        self.ports.retain(|change| {
            !matches!(change, PortDelta::ValueChanged {
                control, current: UiValue::Bool(false), revision: changed_revision, ..
            } if *control == id && *changed_revision == revision)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BaseDelta, ChangeReason, ControlId, ControlledChannel as Channel, PortDelta, UiValue,
        WriterAuthority::*,
    };

    #[test]
    fn retract_close_only_removes_the_stale_control_revision() {
        let mut controls = slotmap::SlotMap::<ControlId, ()>::with_key();
        let target = controls.insert(());
        let other = controls.insert(());
        let change = |control, revision, open: bool| PortDelta::ValueChanged {
            control,
            port: "open",
            previous: UiValue::Bool(!open),
            current: UiValue::Bool(open),
            revision,
            source: fret_core::ChangeSource::Programmatic,
            reason: ChangeReason::External,
        };
        let mut delta = BaseDelta::default();
        delta.ports.extend([
            change(target, 1, false),
            change(other, 2, false),
            change(target, 2, true),
            change(target, 2, false),
        ]);
        let mut accepted = UiValue::Bool(false);
        let mut guard = None;
        delta.retract_close(target, 2, &mut accepted, &mut guard);
        assert_eq!(accepted, UiValue::Bool(true));
        assert_eq!(guard, Some(2));
        assert_eq!(
            delta.ports,
            [
                change(target, 1, false),
                change(other, 2, false),
                change(target, 2, true)
            ]
        );
    }

    #[test]
    fn self_backed_edits_and_mode_switch() {
        let mut channel = Channel::bind(LocalSlot, 1, None);
        assert_eq!(channel.propose(2), Some(2));
        assert_eq!(channel, Channel::SelfBacked { value: 2 });
        assert_eq!(channel.propose(2), None);
        channel = Channel::bind(ControlledRequest, 3, None);
        assert_eq!(channel.propose(4), Some(4));
        assert_eq!(
            channel,
            Channel::Controlled {
                accepted: 3,
                pending: Some(4)
            }
        );
        channel = Channel::bind(LocalSlot, 3, None);
        assert_eq!(channel.propose(4), Some(4));
        assert_eq!(channel, Channel::SelfBacked { value: 4 });
    }

    #[test]
    fn read_only_rejects_edits_and_projects_host_overrides() {
        let mut channel = Channel::bind(ReadOnly, false, Some(true));
        assert!(!channel.writable());
        assert_eq!(channel.propose(true), None);
        assert_eq!(channel, Channel::ReadOnlyControlled { accepted: false });
        channel = Channel::bind(ReadOnly, true, None);
        assert_eq!(channel, Channel::ReadOnlyControlled { accepted: true });
    }

    #[test]
    fn pending_duplicate_elision_echo_and_rollback() {
        let mut channel = Channel::bind(ControlledRequest, 1, None);
        assert_eq!(channel.propose(1), None);
        assert_eq!(channel.propose(2), Some(2));
        assert_eq!(channel.propose(2), None);
        assert_eq!(channel.propose(1), Some(1));
        for host in [1, 2, 3] {
            channel = Channel::bind(ControlledRequest, 1, Some(2));
            assert_eq!(channel.propose(2), None);
            channel = Channel::bind(ControlledRequest, host, None);
            assert_eq!(channel.propose(host), None);
            assert_eq!(channel.propose(4), Some(4));
            assert_eq!(
                channel,
                Channel::Controlled {
                    accepted: host,
                    pending: Some(4)
                }
            );
        }
    }
}
