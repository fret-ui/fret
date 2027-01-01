use crate::UiValue;
use fret_core::input::{DragEffect, DragKindId, DragPayload, DragPreview, DropTarget, DropZones};
use fret_core::{NodeId, OccupantId, SeatId, UiTree, behaviors::Interaction};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use smol_str::SmolStr;
use std::sync::Weak;

#[derive(Debug, Default, PartialEq)]
pub(crate) struct DragConfig {
    source: Option<DragPayload>,
    target: Option<DropTarget>,
    files: Option<FilePolicy>,
    preview: Option<NodeId>,
}

#[derive(Debug, PartialEq)]
struct FilePolicy {
    accept: SmolStr,
    multiple: bool,
    max_files: Option<SmolStr>,
    max_file_size: Option<SmolStr>,
}

impl DragConfig {
    pub(crate) fn from_properties(
        values: &[(SmolStr, UiValue)],
        resolve_preview: impl FnOnce(Option<&UiValue>) -> Option<NodeId>,
    ) -> Self {
        let value = |name: &str| {
            values
                .iter()
                .rfind(|(key, _)| key == name)
                .map(|(_, value)| value)
        };
        let source = (value("draggable").and_then(UiValue::as_bool) == Some(true))
            .then(|| {
                let kind = value("drag-kind").and_then(drag_kind)?;
                if kind == DragKindId::EXTERNAL_FILES {
                    return None;
                }
                let handles = match value("drag-handle") {
                    Some(value) if *value != UiValue::Null => match value.as_list() {
                        Some(handles) => handles.iter().map(unsigned).collect::<Option<_>>()?,
                        None => [unsigned(value)?].into_iter().collect(),
                    },
                    _ => Default::default(),
                };
                let effect = match value("drag-effect").and_then(UiValue::as_str) {
                    Some("copy") => DragEffect::Copy,
                    Some("link") => DragEffect::Link,
                    _ => DragEffect::Move,
                };
                Some(DragPayload {
                    kind,
                    handles,
                    effect,
                    text: None,
                })
            })
            .flatten();
        let mut files = None;
        let target = value("drop-kinds").and_then(|kinds| {
            let kinds = if let Some(policy) = kinds.as_object() {
                let kind = policy.get("kind")?;
                if drag_kind(kind)? != DragKindId::EXTERNAL_FILES {
                    return None;
                }
                files = Some(FilePolicy {
                    accept: policy.get("accept")?.as_str()?.into(),
                    multiple: policy.get("multiple")?.as_bool()?,
                    max_file_size: policy
                        .get("max_file_size")
                        .and_then(UiValue::as_i64)
                        .map(|n| smol_str::format_smolstr!("{}", n.max(0))),
                    max_files: policy
                        .get("max_files")
                        .and_then(UiValue::as_i64)
                        .map(|n| smol_str::format_smolstr!("{}", n.max(0))),
                });
                kind
            } else {
                kinds
            };
            let accepts = if let Some(kinds) = kinds.as_list() {
                kinds
                    .iter()
                    .map(drag_kind)
                    .collect::<Option<smallvec::SmallVec<_>>>()?
            } else if let Some(names) = kinds.as_str() {
                names
                    .split(',')
                    .map(str::trim)
                    .map(drag_kind_name)
                    .collect::<Option<_>>()?
            } else {
                [drag_kind(kinds)?].into_iter().collect()
            };
            let zones = match value("drop-zones").and_then(UiValue::as_str) {
                Some("horizontal") => DropZones::Horizontal,
                Some("vertical") => DropZones::Vertical,
                Some("vertical-split") => DropZones::VerticalSplit,
                Some("vertical-inset") => DropZones::VerticalInset,
                _ => DropZones::Inside,
            };
            let allow_ui_descendant = value("drop-allow-ui-descendant")
                .and_then(UiValue::as_bool)
                .unwrap_or_default();
            (!accepts.is_empty()).then_some(DropTarget {
                accepts,
                zones,
                allow_ui_descendant,
            })
        });
        let preview = source
            .as_ref()
            .and_then(|_| resolve_preview(value("drag-preview")));
        Self {
            source,
            target,
            files,
            preview,
        }
    }

    pub(crate) fn renew_source(&self, tree: &mut UiTree, id: NodeId, owner: Weak<()>) {
        if self.source.is_some() {
            tree.set_owned_drag_source(id, self.source.clone(), owner);
            let _ = tree.set_drag_preview(id, self.preview.map(DragPreview::subtree));
        }
    }

    pub(crate) fn apply(&self, tree: &mut UiTree, id: NodeId, previous: &Self, owner: Weak<()>) {
        if self.source != previous.source {
            tree.set_owned_drag_source(id, self.source.clone(), owner.clone());
        }
        if self.source.is_some() && self.preview != previous.preview {
            let _ = tree.set_drag_preview(id, self.preview.map(DragPreview::subtree));
        }
        if self.files != previous.files {
            let channel = tree.intern_state_attr_channel("external-file-policy");
            let files = self.files.as_ref();
            tree.set_state_attr(
                id,
                channel,
                "data-accept",
                files.map(|rules| rules.accept.as_str()),
            );
            tree.set_state_attr(
                id,
                channel,
                "data-multiple",
                files.map(|rules| if rules.multiple { "true" } else { "false" }),
            );
            tree.set_state_attr(
                id,
                channel,
                "data-max-file-size",
                files.and_then(|rules| rules.max_file_size.as_deref()),
            );
            tree.set_state_attr(
                id,
                channel,
                "data-max-files",
                files.and_then(|rules| rules.max_files.as_deref()),
            );
        }
        if self.target != previous.target {
            tree.set_owned_drop_target(id, self.target.clone(), owner);
        }
    }
}

fn unsigned(value: &UiValue) -> Option<u64> {
    if let UiValue::U64(value) = value {
        return Some(*value);
    }
    value
        .as_i64()
        .and_then(|number| number.try_into().ok())
        .or_else(|| value.as_str()?.parse().ok())
}

fn drag_kind(value: &UiValue) -> Option<DragKindId> {
    if let Some(name) = value.as_str() {
        return drag_kind_name(name);
    }
    let kind = DragKindId(unsigned(value)?.try_into().ok()?);
    (kind != DragKindId::DOCK).then_some(kind)
}

fn drag_kind_name(name: &str) -> Option<DragKindId> {
    if name == "external-files" {
        return Some(DragKindId::EXTERNAL_FILES);
    }
    let kind = DragKindId(name.parse().ok()?);
    (kind != DragKindId::DOCK).then_some(kind)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FocusRequest {
    pub(crate) surface: OccupantId,
    target: OccupantId,
    seat: SeatId,
    seat_generation: u64,
}

impl FocusRequest {
    pub(crate) fn capture(tree: &UiTree, id: NodeId, seat: SeatId) -> Option<Self> {
        Some(Self {
            surface: tree.occupant_id(tree.interaction_root(id))?,
            target: tree.occupant_id(id)?,
            seat,
            seat_generation: tree.input_seat_generation(seat),
        })
    }

    pub(crate) fn is_live(self, tree: &UiTree) -> bool {
        self.seat_generation == tree.input_seat_generation(self.seat)
            && self.surface.is_live_in(tree)
            && self.target.is_live_in(tree)
            && tree.interaction_root(self.target.node()) == self.surface.node()
    }
}

pub(crate) fn settle_focus(
    tree: &mut UiTree,
    requests: impl IntoIterator<Item = FocusRequest>,
) -> bool {
    let mut candidates: SmallVec<[_; 4]> = requests
        .into_iter()
        .filter(|request| {
            let id = request.target.node();
            request.is_live(tree)
                && !tree.is_exiting_subtree(id)
                && tree.focus_mode(id) != fret_core::FocusMode::None
                && tree.can_interact_for_seat(
                    request.surface.node(),
                    request.seat,
                    id,
                    Interaction::Focus,
                )
        })
        .collect();
    if candidates.len() > 1 {
        // Index only the sibling lists on paths to the requesting nodes.
        let mut ordinals = FxHashMap::default();
        let mut indexed = FxHashSet::default();
        candidates.sort_by_cached_key(|request| {
            let mut path = SmallVec::<[usize; 8]>::new();
            let mut child = request.target.node();
            while let Some(parent) = tree.parent(child) {
                if indexed.insert(parent) {
                    ordinals.extend(tree.children(parent).iter().copied().zip(0..));
                }
                path.push(ordinals[&child]);
                child = parent;
            }
            path.reverse();
            (child, path)
        });
    }
    let mut focused = SmallVec::<[SeatId; 2]>::new();
    for FocusRequest {
        seat,
        target,
        surface,
        ..
    } in candidates.into_iter().rev()
    {
        if focused.contains(&seat) {
            continue;
        }
        let surface = surface.node();
        let previous = tree.focused_for_seat(seat);
        if tree.set_focus_for_seat(surface, seat, target.node()) {
            focused.push(seat);
            if let Some(id) = tree
                .focused_for_seat(seat)
                .filter(|id| previous == Some(*id))
            {
                let _ = tree.scroll_into_view(surface, id);
            }
        }
    }
    !focused.is_empty()
}
