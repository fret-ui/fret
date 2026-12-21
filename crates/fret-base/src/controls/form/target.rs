//! Resolve focus and value owners for nested controls and native editors.

use crate::registry::{INPUT, TRIGGER};
use crate::runtime::BaseRuntime;
use crate::{ControlId, ControlKind, ControlState, PartId};
use fret_core::{FocusMode, NodeId, OccupantId, PseudoState as P, UiTree, WriteBinding};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FieldControl {
    pub(super) id: ControlId,
    pub(super) root: NodeId,
    pub(super) generation: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FieldValueOwner {
    Control(FieldControl),
    NativeText(OccupantId, Option<WriteBinding>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FieldTarget {
    pub(super) owner: NodeId,
    pub(super) editor: Option<NodeId>,
    pub(super) control: Option<FieldControl>,
    pub(super) delegated: bool,
}

impl FieldTarget {
    pub(super) fn is_disabled(self, tree: &UiTree) -> bool {
        // Use interaction state so the Field's own ARIA projection cannot keep it disabled.
        tree.pseudo_state(self.owner).contains(P::DISABLED)
    }

    pub(super) fn binding(self) -> (Option<NodeId>, Option<FieldControl>) {
        (
            self.editor
                .or_else(|| self.control.is_none().then_some(self.owner)),
            self.control,
        )
    }
}

#[derive(Default)]
pub(super) struct FieldTargets {
    pub(super) resolved: FxHashMap<ControlId, Option<FieldTarget>>,
    pub(super) refresh: SmallVec<[ControlId; 4]>,
}

#[derive(Default)]
struct FieldPreference(Option<(FieldTarget, (bool, bool))>);

impl FieldPreference {
    fn consider(&mut self, tree: &UiTree, target: FieldTarget, preferred: bool) -> bool {
        let enabled = !target.is_disabled(tree);
        // Value endpoints outrank generic focus targets. Keep the first at each priority.
        let priority = (preferred, enabled);
        if self.0.is_none_or(|(_, previous)| priority > previous) {
            self.0 = Some((target, priority));
        }
        preferred && enabled
    }

    fn target(&self) -> Option<FieldTarget> {
        self.0.map(|(target, _)| target)
    }
}

pub(super) fn primary_part(tree: &UiTree, control: &ControlState, part: PartId) -> Option<NodeId> {
    let mut matches = control
        .parts
        .iter()
        .filter(|binding| binding.owner.part == part);
    let fallback = matches.next()?.node;
    if tree.parent(fallback) == Some(control.root) {
        return Some(fallback);
    }
    Some(
        matches
            .find(|binding| tree.parent(binding.node) == Some(control.root))
            .map_or(fallback, |binding| binding.node),
    )
}

fn text_editor(tree: &UiTree, node: NodeId) -> bool {
    tree.text_edit(node)
        .and_then(|edit| edit.config())
        .is_some()
}

pub(in crate::runtime) fn control_focus_owner(
    tree: &UiTree,
    control: &ControlState,
) -> Option<NodeId> {
    if control.spec.kind == ControlKind::Combobox
        && let Some(trigger) = control.part(TRIGGER)
        && !control
            .part(INPUT)
            .is_some_and(|input| crate::runtime::within(tree, input, trigger))
    {
        return Some(trigger);
    }
    let Some(part) = control.spec.focus_owner else {
        return (tree.focus_mode(control.root) != FocusMode::None).then_some(control.root);
    };
    let candidates = || {
        control
            .parts
            .iter()
            .filter(|binding| binding.owner.part == part)
            .map(|binding| binding.node)
            .filter(|&node| tree.focus_mode(node) == FocusMode::All && tree.is_available(node))
    };
    if matches!(
        control.spec.kind,
        ControlKind::RadioGroup | ControlKind::ToggleGroup
    ) && let Some(checked) =
        candidates().find(|&node| tree.pseudo_state(node).contains(P::CHECKED))
    {
        return Some(checked);
    }
    candidates().next().or_else(|| control.part(part))
}

impl BaseRuntime {
    pub(super) fn form_containers(&self, tree: &UiTree, root: NodeId) -> SmallVec<[ControlId; 2]> {
        let mut containers = SmallVec::new();
        for id in std::iter::successors(tree.parent(root), |&node| tree.parent(node))
            .filter_map(|node| self.control(node))
        {
            match self.controls[id].spec.kind {
                ControlKind::Fieldset => containers.push(id),
                ControlKind::Form => {
                    containers.push(id);
                    break;
                }
                _ => {}
            }
        }
        containers
    }

    fn field_candidate(
        &self,
        tree: &UiTree,
        node: NodeId,
        controller: Option<ControlId>,
    ) -> Option<(FieldTarget, bool)> {
        if let Some(id) = controller {
            let control = &self.controls[id];
            return Some((
                FieldTarget {
                    owner: control_focus_owner(tree, control)?,
                    editor: control.part(INPUT).filter(|&node| {
                        text_editor(tree, node) || control.spec.kind == ControlKind::DragNumber
                    }),
                    control: Some(FieldControl {
                        id,
                        root: node,
                        generation: control.generation,
                    }),
                    delegated: false,
                },
                control.spec.value_port().is_some(),
            ));
        }
        let editor = text_editor(tree, node);
        (editor || tree.focus_mode(node) != FocusMode::None).then_some((
            FieldTarget {
                owner: node,
                editor: editor.then_some(node),
                control: None,
                delegated: false,
            },
            editor,
        ))
    }

    fn field_candidates<'a>(
        &'a self,
        tree: &'a UiTree,
        id: ControlId,
    ) -> impl Iterator<Item = (NodeId, Option<ControlId>)> + 'a {
        let field = &self.controls[id];
        let input = primary_part(tree, field, INPUT).filter(|&node| node != field.root);
        let mut explicit = input
            .into_iter()
            .chain(field.parts.iter().filter_map(move |binding| {
                (binding.owner.part == INPUT && input.is_some_and(|node| node != binding.node))
                    .then_some(binding.node)
            }))
            .filter(|&node| !tree.layers().contains(node));
        let nested_field = |controller: Option<ControlId>| {
            controller.is_some_and(|id| self.controls[id].spec.kind == ControlKind::Field)
        };
        let mut wrappers = SmallVec::<[NodeId; 2]>::new();
        let mut next_wrapper = 0;
        let mut covered_parts = SmallVec::<[NodeId; 2]>::new();
        let mut pending = SmallVec::<[NodeId; 8]>::new();
        std::iter::from_fn(move || {
            // Explicit parts take precedence over descendants found inside wrappers.
            if let Some(node) = explicit.next() {
                let controller = self.control(node);
                if !nested_field(controller) {
                    wrappers.push(node);
                }
                return Some((node, controller));
            }
            loop {
                let Some(node) = pending.pop() else {
                    let wrapper = *wrappers.get(next_wrapper)?;
                    next_wrapper += 1;
                    if !covered_parts.contains(&wrapper) {
                        pending.extend(tree.children(wrapper).iter().rev().copied());
                    }
                    continue;
                };
                if tree.layers().contains(node) {
                    continue;
                }
                let controller = self.control(node);
                let explicit = self
                    .part_owner(node)
                    .is_some_and(|owner| owner.part == INPUT && owner.control == id);
                // A nested Field already resolved its own input parts.
                if !nested_field(controller) {
                    pending.extend(tree.children(node).iter().rev().copied());
                }
                if explicit {
                    covered_parts.push(node);
                } else {
                    return Some((node, controller));
                }
            }
        })
    }

    pub(super) fn field_target(&self, tree: &UiTree, id: ControlId) -> Option<FieldTarget> {
        self.resolve_field_target(tree, id, &mut FieldTargets::default())
    }

    pub(super) fn resolve_field_target(
        &self,
        tree: &UiTree,
        id: ControlId,
        targets: &mut FieldTargets,
    ) -> Option<FieldTarget> {
        if let Some(target) = targets.resolved.get(&id) {
            return *target;
        }

        let mut stack = SmallVec::<[_; 4]>::new();
        stack.push((
            id,
            self.field_candidates(tree, id),
            FieldPreference::default(),
        ));
        let mut returned = None;
        while let Some((field, candidates, best)) = stack.last_mut() {
            let mut complete = returned.take().is_some_and(|target: FieldTarget| {
                best.consider(
                    tree,
                    FieldTarget {
                        delegated: true,
                        ..target
                    },
                    true,
                )
            });
            if !complete {
                match candidates.next() {
                    Some((_, Some(child)))
                        if self.controls[child].spec.kind == ControlKind::Field =>
                    {
                        if let Some(target) = targets.resolved.get(&child) {
                            complete = target.is_some_and(|target| {
                                best.consider(
                                    tree,
                                    FieldTarget {
                                        delegated: true,
                                        ..target
                                    },
                                    true,
                                )
                            });
                        } else {
                            stack.push((
                                child,
                                self.field_candidates(tree, child),
                                FieldPreference::default(),
                            ));
                            continue;
                        }
                    }
                    Some((node, controller)) => {
                        complete = self.field_candidate(tree, node, controller).is_some_and(
                            |(target, preferred)| best.consider(tree, target, preferred),
                        );
                    }
                    None => complete = true,
                }
            }
            if complete {
                returned = best.target();
                targets.resolved.insert(*field, returned);
                stack.pop();
            }
        }
        returned
    }

    pub(in crate::runtime) fn field_at(&self, tree: &UiTree, node: NodeId) -> Option<ControlId> {
        self.enclosing_fields(tree, node).next()
    }

    pub(in crate::runtime) fn enclosing_fields(
        &self,
        tree: &UiTree,
        node: NodeId,
    ) -> impl Iterator<Item = ControlId> {
        std::iter::successors(Some(node), |&node| tree.parent(node))
            .filter_map(|node| self.part_owner(node))
            .filter(|owner| {
                owner.part == INPUT && self.controls[owner.control].spec.kind == ControlKind::Field
            })
            .map(|owner| owner.control)
    }

    pub(super) fn fields_at(&self, tree: &UiTree, node: NodeId) -> SmallVec<[ControlId; 2]> {
        let mut fields = SmallVec::new();
        for field in self.enclosing_fields(tree, node) {
            if !fields.contains(&field) {
                fields.push(field);
            }
        }
        fields
    }

    pub(super) fn edit_field(
        &self,
        tree: &UiTree,
        edit: ControlId,
        targets: &mut FieldTargets,
    ) -> Option<ControlId> {
        let control = &self.controls[edit];
        if control.spec.kind == ControlKind::Field {
            Some(edit)
        } else {
            self.field_at(tree, control.root).filter(|&field| {
                self.resolve_field_target(tree, field, targets)
                    .and_then(|target| target.control)
                    .is_some_and(|nested| nested.id == edit)
            })
        }
    }
}
