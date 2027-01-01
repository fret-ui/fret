use fret_core::{NodeId, TreeId, UiTree};
use thiserror::Error;

use super::{DataStore, StagedWrites};
use crate::value::{PathId, PathOrigin, UiValue, ValueKind};

const PUBLIC_WRITE_RING: usize = 32;

/// Classification of an observed public store write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PublicWriteKind {
    /// A direct, host, local, or derived write to a public path.
    Store,
    /// A value applied from a [`SharedReadStore`](crate::SharedReadStore) fallback publication.
    SharedFallback,
}

/// One observed public path write in a [`DataStore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PublicWrite {
    /// Store-local path identifier.
    pub path: PathId,
    /// Origin classification of the write.
    pub kind: PublicWriteKind,
}

/// Lightweight cursor for incremental public write observation on a [`DataStore`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PublicWriteCursor {
    seq: u64,
}

#[derive(Clone, Copy)]
struct PublicWriteSlot {
    seq: u64,
    path: PathId,
    kind: PublicWriteKind,
}

pub(super) struct PublicWriteLog {
    next_seq: u64,
    last_fallback: Option<(u64, PathId)>,
    entries: [PublicWriteSlot; PUBLIC_WRITE_RING],
}

impl Default for PublicWriteLog {
    fn default() -> Self {
        Self {
            next_seq: 0,
            last_fallback: None,
            entries: [PublicWriteSlot {
                seq: 0,
                path: PathId::LOCALE_REV,
                kind: PublicWriteKind::Store,
            }; PUBLIC_WRITE_RING],
        }
    }
}

impl PublicWriteLog {
    pub(super) fn cursor(&self) -> PublicWriteCursor {
        PublicWriteCursor { seq: self.next_seq }
    }

    pub(super) fn record(&mut self, path: PathId, kind: PublicWriteKind) {
        let index = self.next_seq;
        let seq = index.wrapping_add(1);
        let slot = (index as usize) % PUBLIC_WRITE_RING;
        self.entries[slot] = PublicWriteSlot { seq, path, kind };
        if kind == PublicWriteKind::SharedFallback {
            self.last_fallback = Some((seq, path));
        }
        self.next_seq = seq;
    }
}

/// A diagnostic view of the last published value and direct graph edges of one store path.
#[derive(Debug, PartialEq)]
pub struct PathInspection<'a> {
    pub(crate) id: PathId,
    pub(crate) name: Option<&'a str>,
    pub(crate) origin: PathOrigin,
    pub(crate) kind: Option<ValueKind>,
    pub(crate) value: InspectedValue<'a>,
    pub(crate) dependencies: Vec<PathId>,
    pub(crate) dependents: Vec<PathId>,
    pub(crate) subscribers: Vec<BindingSubscriber<'a>>,
    pub(crate) revision: Option<u64>,
    pub(crate) writable: bool,
}

impl<'a> PathInspection<'a> {
    /// Describes a path before attaching graph edges, subscribers or write metadata.
    pub const fn new(
        id: PathId,
        name: Option<&'a str>,
        origin: PathOrigin,
        kind: Option<ValueKind>,
        value: InspectedValue<'a>,
    ) -> Self {
        Self {
            id,
            name,
            origin,
            kind,
            value,
            dependencies: Vec::new(),
            dependents: Vec::new(),
            subscribers: Vec::new(),
            revision: None,
            writable: false,
        }
    }

    crate::macros::accessors! {
        /// Interned path in the inspected store.
        pub [const] fn id(&self) -> PathId = self.id;
        /// Synthetic row and vector projections have an ID and no name.
        pub [const] fn name(&self) -> Option<&'a str> = self.name;
        /// Origin of the retained path.
        pub [const] fn origin(&self) -> PathOrigin = self.origin;
        /// The declared kind, or the current non-null kind of a public untyped path.
        pub [const] fn kind(&self) -> Option<ValueKind> = self.kind;
        /// Current value or its observation status.
        pub [const] fn value(&self) -> InspectedValue<'a> = self.value;
        /// Paths read by this computed value.
        pub [const] fn dependencies(&self) -> &[PathId] = self.dependencies.as_slice();
        /// Computed paths that read this value.
        pub [const] fn dependents(&self) -> &[PathId] = self.dependents.as_slice();
        /// Live node properties subscribed to the value.
        pub [const] fn subscribers(&self) -> &[BindingSubscriber<'a>] = self.subscribers.as_slice();
        /// Omitted for redacted and uninitialized values.
        pub [const] fn revision(&self) -> Option<u64> = self.revision;
        /// Whether an inspector may propose a direct write.
        pub [const] fn writable(&self) -> bool = self.writable;
    }

    crate::macros::refinements! {
        fn with_dependencies(dependencies: Vec<PathId>);
        fn with_dependents(dependents: Vec<PathId>);
        fn with_subscribers(subscribers: Vec<BindingSubscriber<'a>>);
        [const] fn with_revision(revision: Option<u64>);
        [const] fn with_writable(writable: bool);
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
/// Value exposed by a store inspection.
pub enum InspectedValue<'a> {
    /// Readable value at the path.
    Public(&'a UiValue),
    /// Value withheld by the path's privacy policy.
    Redacted,
    /// The path has no initialized value.
    Uninitialized,
}

/// A retained node property that reads this path, including selector-bucket subscriptions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct BindingSubscriber<'a> {
    pub(crate) tree: TreeId,
    pub(crate) node: NodeId,
    pub(crate) property: &'a str,
}

impl<'a> BindingSubscriber<'a> {
    /// Identifies the retained property subscribed to a store path.
    pub const fn new(tree: TreeId, node: NodeId, property: &'a str) -> Self {
        Self {
            tree,
            node,
            property,
        }
    }

    crate::macros::accessors! {
        /// Tree owning the binding target.
        pub [const] fn tree(&self) -> TreeId = self.tree;
        /// Node receiving the bound value.
        pub [const] fn node(&self) -> NodeId = self.node;
        /// Property on the receiving node.
        pub [const] fn property(&self) -> &'a str = self.property;
    }

    crate::macros::refinements! {
        [const] fn with_property(property: &'a str);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[non_exhaustive]
/// A direct store inspection write failed validation.
pub enum InspectionWriteError {
    #[error("this path no longer exists")]
    /// The requested path is unknown to the store.
    UnknownPath,
    #[error("this path is private")]
    /// The path's privacy policy excludes inspection writes.
    Redacted,
    #[error("this path is read-only")]
    /// The path's authority excludes direct inspection writes.
    ReadOnly,
    #[error("an active edit owns this path")]
    /// The field is being edited by another active session.
    ActiveEdit,
    #[error("the path changed after the draft was opened")]
    /// The current value revision differs from the edit's baseline.
    RevisionConflict,
    #[error("expected {expected:?}, received {actual:?}")]
    /// The proposed value does not satisfy the declared kind.
    TypeMismatch {
        /// Kind required by the destination.
        expected: ValueKind,
        /// Kind of the proposed value.
        actual: ValueKind,
    },
    #[error("this path requires finite numeric values")]
    /// The proposed numeric value is not finite.
    NonFinite,
    #[error("the backing value rejected this projected edit")]
    /// The requested projection does not address an editable channel.
    InvalidProjection,
}

impl InspectionWriteError {
    /// A stable identifier for a controller's write rejection.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::UnknownPath => "unknown-path",
            Self::Redacted => "redacted",
            Self::ReadOnly => "read-only",
            Self::ActiveEdit => "active-edit",
            Self::RevisionConflict => "revision-conflict",
            Self::TypeMismatch { .. } => "type-mismatch",
            Self::NonFinite => "non-finite",
            Self::InvalidProjection => "invalid-projection",
        }
    }
}

impl DataStore {
    /// Returns the current incremental public-write cursor in O(1) time without scanning the store.
    pub fn public_write_cursor(&self) -> PublicWriteCursor {
        self.public_writes.cursor()
    }

    /// Visits unredacted named public writes recorded since `cursor` and advances `cursor` to
    /// the current write sequence without scanning unchanged paths or allocating in steady state.
    pub fn visit_public_writes(
        &self,
        cursor: &mut PublicWriteCursor,
        mut visit: impl FnMut(PublicWrite),
    ) {
        let end = self.public_writes.next_seq;
        if cursor.seq >= end {
            cursor.seq = end;
            return;
        }
        let oldest = end.saturating_sub(PUBLIC_WRITE_RING as u64);
        let start = cursor.seq.max(oldest);
        if cursor.seq < oldest
            && let Some((fb_seq, fb_path)) = self.public_writes.last_fallback
            && fb_seq > cursor.seq
            && fb_seq <= oldest
            && !self.is_diagnostic_redacted(fb_path)
        {
            visit(PublicWrite {
                path: fb_path,
                kind: PublicWriteKind::SharedFallback,
            });
        }
        for index in start..end {
            let expected_seq = index + 1;
            let slot = self.public_writes.entries[(index as usize) % PUBLIC_WRITE_RING];
            if slot.seq == expected_seq && !self.is_diagnostic_redacted(slot.path) {
                visit(PublicWrite {
                    path: slot.path,
                    kind: slot.kind,
                });
            }
        }
        cursor.seq = end;
    }

    /// Walks up to `limit` named live paths in slot order. Redacted values are `None`.
    /// Use [`Self::inspect_path`] to distinguish uninitialized paths from published nulls.
    pub fn inspect_paths(
        &self,
        limit: usize,
    ) -> impl Iterator<Item = (PathId, &str, Option<&UiValue>)> {
        self.state
            .interner
            .entries()
            .take(limit)
            .map(move |(index, id, name)| {
                (
                    id,
                    name,
                    if self.is_diagnostic_redacted(id) {
                        None
                    } else {
                        self.state.values.get(index)
                    },
                )
            })
    }

    /// Inspects a named path or anonymous projection in the current reactive graph.
    /// Use [`Self::inspect_path_with_tree`] to account for direct tree removals since the last flush.
    pub fn inspect_path(&self, path: PathId) -> Option<PathInspection<'_>> {
        self.inspect_path_filtering_tree(path, None)
    }

    /// Inspects a path and checks subscribers in `tree` against its current live nodes.
    /// Subscribers in other trees follow the store's most recently observed state.
    pub fn inspect_path_with_tree(
        &self,
        path: PathId,
        tree: &UiTree,
    ) -> Option<PathInspection<'_>> {
        self.inspect_path_filtering_tree(path, Some(tree))
    }

    fn inspect_path_filtering_tree(
        &self,
        path: PathId,
        live_tree: Option<&UiTree>,
    ) -> Option<PathInspection<'_>> {
        let index = self.state.interner.index(path)?;
        let slot = &self.state.paths[index];
        let redacted = self.is_diagnostic_redacted(path);
        let value = if redacted {
            InspectedValue::Redacted
        } else if slot.initialized {
            InspectedValue::Public(self.state.values.get(index)?)
        } else {
            InspectedValue::Uninitialized
        };
        let kind = if self.vector_projection(path).is_some() {
            Some(ValueKind::F64)
        } else if let InspectedValue::Public(value) = value {
            (value != &UiValue::Null).then(|| crate::expr::value_kind(value))
        } else {
            None
        };
        let mut dependencies: Vec<_> = self.diagnostic_dependencies(path).collect();
        let mut dependents: Vec<_> = self.path_dependents(path).collect();
        dependencies.sort_unstable();
        dependencies.dedup();
        dependents.sort_unstable();
        dependents.dedup();
        let dropped = self.dropped_mounts.pending_tokens();
        let mut subscribers = Vec::new();
        for &tree in self.binding_trees.get(&path).into_iter().flatten() {
            let partition = &self.trees[&tree];
            if !partition.removed.is_live() {
                continue;
            }
            if let Some(readers) = partition.subs.paths.get(&path) {
                subscribers.extend(readers.iter().filter_map(|&(id, _)| {
                    let binding = &partition.subs.bindings[id];
                    if dropped.contains(&binding.owner)
                        || live_tree.is_some_and(|live| {
                            live.id() == tree && live.kind(binding.node).is_none()
                        })
                    {
                        return None;
                    }
                    Some(BindingSubscriber {
                        tree,
                        node: binding.node,
                        property: binding.prop.as_str(),
                    })
                }));
            }
        }
        subscribers.sort_unstable();
        subscribers.dedup();
        Some(PathInspection {
            id: path,
            name: self.resolve_path(path),
            origin: self.origin(path)?,
            kind,
            value,
            dependencies,
            dependents,
            subscribers,
            revision: matches!(value, InspectedValue::Public(_)).then_some(slot.revision),
            writable: !redacted && self.check_inspection_write_route(path).is_ok(),
        })
    }

    /// Treats secret inputs, projections of secret sources, and transitive computed reads as
    /// private. Unknown or retired IDs are also redacted so delayed event payloads fail closed.
    pub fn is_diagnostic_redacted(&self, path: PathId) -> bool {
        self.state.is_redacted(path)
    }

    /// Applies a direct diagnostic write using the store's local/host source contracts.
    /// An untyped source with a current non-null value keeps its storage kind. Returns
    /// `Ok(false)` for an accepted write that leaves the published value unchanged.
    pub fn edit_inspected_path(
        &mut self,
        path: PathId,
        value: UiValue,
    ) -> Result<bool, InspectionWriteError> {
        self.edit_inspected_path_at_revision(path, None, value)
    }

    /// Applies an inspection write if the value revision still matches the draft's baseline.
    /// A stale revision rejects an edit even if the proposed value equals the current value.
    pub fn edit_inspected_path_if_revision(
        &mut self,
        path: PathId,
        expected_revision: u64,
        value: UiValue,
    ) -> Result<bool, InspectionWriteError> {
        self.edit_inspected_path_at_revision(path, Some(expected_revision), value)
    }

    fn edit_inspected_path_at_revision(
        &mut self,
        path: PathId,
        expected_revision: Option<u64>,
        value: UiValue,
    ) -> Result<bool, InspectionWriteError> {
        self.reap_dropped_mounts();
        let slot = self.slot(path).ok_or(InspectionWriteError::UnknownPath)?;
        if self.is_diagnostic_redacted(path) {
            return Err(InspectionWriteError::Redacted);
        }
        if expected_revision.is_some_and(|revision| revision != slot.revision) {
            return Err(InspectionWriteError::RevisionConflict);
        }
        self.check_inspection_write_route(path)?;
        let inferred_kind = if slot.extern_refs.is_some() {
            None
        } else if self.vector_projection(path).is_some() {
            Some(ValueKind::F64)
        } else {
            self.path_kind(path)
        };
        let mut staged = StagedWrites::default();
        self.stage_value(&mut staged, path, value, inferred_kind)?;
        Ok(self.publish_staged_writes(staged))
    }

    fn check_inspection_write_route(&self, path: PathId) -> Result<(), InspectionWriteError> {
        if !self.is_writable(path) || self.privacy(path) == Some(crate::PathPrivacy::Secret) {
            return Err(InspectionWriteError::ReadOnly);
        }
        let source = self.row_source_path(path);
        if self
            .local_edits
            .keys()
            .any(|&(active, _)| self.row_source_path(active) == source)
        {
            return Err(InspectionWriteError::ActiveEdit);
        }
        Ok(())
    }

    pub(crate) fn diagnostic_dependencies(
        &self,
        path: PathId,
    ) -> impl Iterator<Item = PathId> + '_ {
        self.state.privacy_dependencies(path)
    }
}
