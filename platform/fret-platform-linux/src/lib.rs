//! Session semantics for the winit-owned Wayland and XIM transports.
#![forbid(unsafe_code)]

use std::fmt;

/// winit rejects 4000 bytes, including for the initial enable request.
pub const MAX_SURROUNDING: usize = 3999;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LinuxImeCapabilities {
    surrounding: bool,
}

impl LinuxImeCapabilities {
    pub fn negotiate(wayland: bool, protected: bool) -> Self {
        Self {
            surrounding: wayland && !protected,
        }
    }
    pub fn surrounding_text(self) -> bool {
        self.surrounding
    }
    pub fn delete_surrounding(self) -> bool {
        self.surrounding
    }
}

#[derive(PartialEq, Eq)]
pub enum LinuxImeEvent {
    Enabled,
    Preedit(String, Option<(usize, usize)>),
    Commit(String),
    DeleteSurrounding {
        before_bytes: usize,
        after_bytes: usize,
    },
    Disabled,
}

#[derive(PartialEq, Eq)]
pub enum LinuxImeCommand {
    Enabled,
    SetMarkedText {
        text: String,
        selection_utf16: Option<[usize; 2]>,
    },
    ClearMarkedText,
    Commit(String),
    DeleteSurrounding {
        before_bytes: usize,
        after_bytes: usize,
    },
    Disabled,
}

impl fmt::Debug for LinuxImeEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("LinuxImeEvent")
            .field(&std::mem::discriminant(self))
            .finish()
    }
}
impl fmt::Debug for LinuxImeCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("LinuxImeCommand")
            .field(&std::mem::discriminant(self))
            .finish()
    }
}

#[derive(Default, PartialEq, Eq)]
enum PreeditPhase {
    #[default]
    Idle,
    Marked,
    AwaitingCommit,
}

/// `S` is the host's complete, opaque publication stamp. The adapter never
/// guesses a seat or compositor serial. Only acknowledged publications may delete.
pub struct LinuxImeAdapter<S> {
    stamp: Option<S>,
    caps: LinuxImeCapabilities,
    invalid_batch: bool,
    phase: PreeditPhase,
    committed_surrounding: Option<(String, [usize; 2])>,
}
impl<S> fmt::Debug for LinuxImeAdapter<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinuxImeAdapter")
            .field("caps", &self.caps)
            .field("invalid_batch", &self.invalid_batch)
            .finish_non_exhaustive()
    }
}
impl<S> Default for LinuxImeAdapter<S> {
    fn default() -> Self {
        Self {
            stamp: None,
            caps: LinuxImeCapabilities::default(),
            invalid_batch: false,
            phase: PreeditPhase::Idle,
            committed_surrounding: None,
        }
    }
}
impl<S: Copy + Eq> LinuxImeAdapter<S> {
    pub fn enable(&mut self, stamp: S, caps: LinuxImeCapabilities) {
        *self = Self {
            stamp: Some(stamp),
            caps,
            ..Self::default()
        };
    }
    pub fn retire(&mut self) {
        *self = Self::default();
    }
    pub fn stamp(&self) -> Option<S> {
        self.stamp
    }
    pub fn capabilities(&self) -> LinuxImeCapabilities {
        self.caps
    }
    /// Called after the owner accepts an edit or republishes a settled layout.
    pub fn advance(&mut self, expected: S, next: S) -> bool {
        if self.stamp != Some(expected) {
            return false;
        }
        if expected != next {
            if !self.composing() {
                self.committed_surrounding = None;
            }
            self.stamp = Some(next);
        }
        true
    }
    pub fn publish(&mut self, stamp: S, text: String, selection: [usize; 2]) -> bool {
        if self.stamp != Some(stamp) {
            return false;
        }
        self.committed_surrounding = None;
        if !self.caps.surrounding
            || text.len() > MAX_SURROUNDING
            || !selection.iter().all(|&i| text.is_char_boundary(i))
        {
            return false;
        }
        self.committed_surrounding = Some((text, selection));
        true
    }
    /// A rejected delete and the next commit in this Done turn are dependent.
    pub fn reject_delete(&mut self) {
        self.invalid_batch = true;
    }
    /// Peek the cleared publication. It still owns the target until cancellation succeeds.
    pub fn awaiting_commit(&self) -> Option<S> {
        self.stamp
            .filter(|_| self.phase == PreeditPhase::AwaitingCommit)
    }
    pub fn finish_batch(&mut self) -> Option<S> {
        self.invalid_batch = false;
        self.awaiting_commit()
    }
    /// Acknowledge cancellation only for the same cleared publication.
    pub fn confirm_batch_cancel(&mut self, expected: S, next: S) -> bool {
        if self.awaiting_commit() != Some(expected) {
            return false;
        }
        self.phase = PreeditPhase::Idle;
        self.committed_surrounding = None;
        self.stamp = Some(next);
        true
    }
    pub fn committed_surrounding(&self) -> Option<(&str, [usize; 2])> {
        self.committed_surrounding
            .as_ref()
            .map(|(text, sel)| (text.as_str(), *sel))
    }
    pub fn composing(&self) -> bool {
        self.phase != PreeditPhase::Idle
    }
    pub fn handle(&mut self, stamp: S, event: LinuxImeEvent) -> Option<LinuxImeCommand> {
        use LinuxImeCommand as C;
        use LinuxImeEvent as E;
        if self.stamp != Some(stamp) {
            return None;
        }
        Some(match event {
            E::Enabled => {
                self.invalid_batch = false;
                C::Enabled
            }
            E::Disabled => {
                self.phase = PreeditPhase::Idle;
                self.committed_surrounding = None;
                C::Disabled
            }
            E::Preedit(text, _) if text.is_empty() => {
                if self.phase != PreeditPhase::Marked {
                    return None;
                }
                self.phase = PreeditPhase::AwaitingCommit;
                C::ClearMarkedText
            }
            E::Preedit(text, range) => {
                let selection_utf16 = if let Some((a, b)) = range {
                    Some([
                        text.get(..a)?.encode_utf16().count(),
                        text.get(..b)?.encode_utf16().count(),
                    ])
                } else {
                    None
                };
                self.invalid_batch = false;
                self.phase = PreeditPhase::Marked;
                C::SetMarkedText {
                    text,
                    selection_utf16,
                }
            }
            E::Commit(text) => {
                if std::mem::take(&mut self.invalid_batch) {
                    return None;
                }
                self.phase = PreeditPhase::Idle;
                self.committed_surrounding = None;
                C::Commit(text)
            }
            E::DeleteSurrounding {
                before_bytes: 0,
                after_bytes: 0,
            } => return None,
            E::DeleteSurrounding {
                before_bytes,
                after_bytes,
            } => {
                self.reject_delete();
                if !self.caps.delete_surrounding() {
                    return None;
                }
                let (text, [a, b]) = self.committed_surrounding.as_ref()?;
                let start = (*a.min(b)).checked_sub(before_bytes)?;
                let end = (*a.max(b)).checked_add(after_bytes)?;
                text.get(start..end)?;
                self.invalid_batch = false;
                self.phase = PreeditPhase::Idle;
                self.committed_surrounding = None;
                C::DeleteSurrounding {
                    before_bytes,
                    after_bytes,
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{LinuxImeCommand as C, LinuxImeEvent as E, *};

    #[test]
    fn empty_delete_preserves_the_batch_without_a_publication() {
        for wayland in [false, true] {
            for rejected in [false, true] {
                let mut adapter = LinuxImeAdapter::default();
                adapter.enable(1, LinuxImeCapabilities::negotiate(wayland, false));
                adapter.handle(1, E::Enabled);
                let delete = |before_bytes| E::DeleteSurrounding {
                    before_bytes,
                    after_bytes: 0,
                };
                if rejected {
                    assert_eq!(adapter.handle(1, delete(4)), None);
                }
                assert_eq!(adapter.handle(1, delete(0)), None);
                assert_eq!(
                    adapter.handle(1, E::Commit("文".into())),
                    (!rejected).then(|| C::Commit("文".into()))
                );
            }
        }
    }

    #[test]
    fn empty_delete_preserves_mark_and_utf8_window() {
        let mut adapter = LinuxImeAdapter::default();
        adapter.enable(1, LinuxImeCapabilities::negotiate(true, false));
        adapter.handle(1, E::Enabled);
        assert!(adapter.publish(1, "😀文".into(), [4; 2]));
        adapter.handle(1, E::Preedit("ni".into(), None));
        let delete = |before_bytes, after_bytes| E::DeleteSurrounding {
            before_bytes,
            after_bytes,
        };
        assert_eq!(adapter.handle(1, delete(0, 0)), None);
        assert!(adapter.composing());
        assert_eq!(adapter.committed_surrounding(), Some(("😀文", [4; 2])));
        for invalid in [
            delete(1, 0),
            delete(0, 2),
            delete(5, 0),
            delete(0, usize::MAX),
        ] {
            assert_eq!(adapter.handle(1, invalid), None);
            assert_eq!(adapter.handle(1, delete(0, 0)), None);
            assert_eq!(adapter.handle(1, E::Commit("文".into())), None);
        }
        assert_eq!(
            adapter.handle(1, delete(4, 3)),
            Some(C::DeleteSurrounding {
                before_bytes: 4,
                after_bytes: 3
            })
        );
    }

    #[test]
    fn capabilities_and_directed_byte_window() {
        let mut a = LinuxImeAdapter::default();
        for (wayland, secret) in [(false, false), (true, true), (true, false)] {
            let caps = LinuxImeCapabilities::negotiate(wayland, secret);
            a.enable(1, caps);
            a.handle(1, E::Enabled);
            assert!(!a.publish(1, "x".repeat(4000), [0, 0]));
            assert_eq!(a.publish(1, "x".repeat(3999), [0, 0]), wayland && !secret);
            assert_eq!(
                a.publish(1, "😀ab".into(), [5, 4]),
                caps.delete_surrounding()
            );
            let delete = |before_bytes| E::DeleteSurrounding {
                before_bytes,
                after_bytes: 1,
            };
            for n in [1, 5, usize::MAX] {
                assert!(a.handle(1, delete(n)).is_none());
            }
            assert_eq!(a.handle(1, delete(4)).is_some(), wayland && !secret);
            assert!(a.handle(1, delete(4)).is_none());
        }
    }
    #[test]
    fn delete_then_commit_uses_the_acknowledged_revision() {
        let mut a = LinuxImeAdapter::default();
        let old = [3, 7, 42, 9];
        let new = [3, 7, 42, 10];
        a.enable(old, LinuxImeCapabilities::negotiate(true, false));
        a.handle(old, E::Enabled);
        assert!(a.publish(old, "a😀b".into(), [5, 5]));
        let delete = || E::DeleteSurrounding {
            before_bytes: 4,
            after_bytes: 0,
        };
        assert!(matches!(
            a.handle(old, delete()),
            Some(C::DeleteSurrounding { .. })
        ));
        assert!(a.advance(old, new));
        assert!(a.handle(new, delete()).is_none());
        assert!(a.handle(new, E::Commit("orphan".into())).is_none());
        assert!(a.handle(old, E::Commit("stale".into())).is_none());
        assert_eq!(
            a.handle(new, E::Commit("你".into())),
            Some(C::Commit("你".into()))
        );
        a.retire();
        assert!(a.handle(new, E::Commit("late".into())).is_none());
    }
    #[test]
    fn cleared_batch_waits_for_matching_cancel_acknowledgement() {
        let mut a = LinuxImeAdapter::default();
        a.enable(1, LinuxImeCapabilities::negotiate(true, false));
        assert!(a.publish(1, "abc".into(), [1; 2]));
        a.handle(1, E::Preedit("ni".into(), None));
        a.handle(1, E::Preedit(String::new(), None));
        assert_eq!(a.finish_batch(), Some(1));
        assert!(!a.confirm_batch_cancel(0, 2));
        assert_eq!(a.finish_batch(), Some(1));
        assert_eq!(a.committed_surrounding(), Some(("abc", [1; 2])));
        assert!(a.confirm_batch_cancel(1, 2));
        assert!(!a.composing());
        assert_eq!(a.stamp(), Some(2));
        assert!(a.committed_surrounding().is_none());
    }
    #[test]
    fn phases_and_stale_stamps() {
        let mut a = LinuxImeAdapter::default();
        a.enable(1, LinuxImeCapabilities::default());
        let commit = || E::Commit("文".into());
        assert_eq!(a.handle(1, commit()), Some(C::Commit("文".into())));
        a.handle(1, E::Enabled);
        assert!(a.handle(1, E::Preedit("😀".into(), Some((1, 2)))).is_none());
        assert!(matches!(
            a.handle(1, E::Preedit("😀".into(), Some((4, 4)))),
            Some(C::SetMarkedText {
                selection_utf16: Some([2, 2]),
                ..
            })
        ));
        let clear = || E::Preedit(String::new(), None);
        assert_eq!(a.handle(1, clear()), Some(C::ClearMarkedText));
        assert_eq!(a.handle(1, clear()), None);
        assert!(a.advance(1, 2));
        assert!(a.handle(1, commit()).is_none());
        assert_eq!(a.handle(2, commit()), Some(C::Commit("文".into())));
        a.handle(2, E::Disabled);
        assert_eq!(a.handle(2, commit()), Some(C::Commit("文".into())));
        assert!(matches!(
            a.handle(2, E::Preedit("😀x".into(), Some((5, 0)))),
            Some(C::SetMarkedText {
                selection_utf16: Some([3, 0]),
                ..
            })
        ));
        a.retire();
        assert!(a.handle(2, E::Enabled).is_none());
    }

    #[test]
    fn active_mark_keeps_the_committed_window_across_revisions() {
        for before_bytes in [1, 4] {
            let mut a = LinuxImeAdapter::default();
            a.enable(1, LinuxImeCapabilities::negotiate(true, false));
            assert!(a.publish(1, "😀ab".into(), [5, 4]));
            a.handle(1, E::Preedit("ni".into(), Some((2, 0))));
            assert!(a.advance(1, 2));
            let ok = before_bytes == 4;
            assert_eq!(
                a.handle(
                    2,
                    E::DeleteSurrounding {
                        before_bytes,
                        after_bytes: 1
                    }
                )
                .is_some(),
                ok
            );
            assert_eq!(a.handle(2, E::Commit("你".into())).is_some(), ok);
            assert_eq!(
                a.handle(2, E::Commit("next".into())),
                Some(C::Commit("next".into()))
            );
        }
    }
}
