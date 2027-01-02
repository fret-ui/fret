use fret_core::{FocusMode, NodeId, OccupantId, UiTree, layout::Display};
use smallvec::SmallVec;

use crate::{BaseRuntime, ControlId};

/// Flow-control directive returned by [`find_in_subtree`] visitors.
pub(crate) enum SubtreeVisit<T> {
    Found(T),
    Descend,
    SkipChildren,
}

/// Returns whether `node` has `display: contents` layout semantics.
pub(crate) fn is_display_contents(tree: &UiTree, node: NodeId) -> bool {
    matches!(tree.effective_layout_display(node), Some(Display::Contents))
}

/// Advances a depth-first pre-order cursor inside `root`, descending into `current`'s children
/// when `descend` is `true` and stopping once traversal would leave `root`.
pub(crate) fn next_subtree_node(
    tree: &UiTree,
    root: NodeId,
    mut current: NodeId,
    descend: bool,
) -> Option<NodeId> {
    if descend && let Some(&first_child) = tree.children(current).first() {
        return Some(first_child);
    }
    loop {
        let parent = tree.parent(current)?;
        let siblings = tree.children(parent);
        if let Some(pos) = siblings.iter().position(|&node| node == current)
            && let Some(&next) = siblings.get(pos + 1)
        {
            return Some(next);
        }
        if parent == root {
            return None;
        }
        current = parent;
    }
}

/// Walks strict descendants of `root` in pre-order in O(N) time until `visit` returns
/// [`SubtreeVisit::Found`].
pub(crate) fn find_in_subtree<T>(
    tree: &UiTree,
    root: NodeId,
    mut visit: impl FnMut(NodeId) -> SubtreeVisit<T>,
) -> Option<T> {
    let mut stack: SmallVec<[(NodeId, usize); 16]> = SmallVec::new();
    if !tree.children(root).is_empty() {
        stack.push((root, 0));
    }
    while let Some((parent, index)) = stack.last_mut() {
        let children = tree.children(*parent);
        if *index >= children.len() {
            stack.pop();
            continue;
        }
        let current = children[*index];
        *index += 1;
        match visit(current) {
            SubtreeVisit::Found(value) => return Some(value),
            SubtreeVisit::Descend => {
                if !tree.children(current).is_empty() {
                    stack.push((current, 0));
                }
            }
            SubtreeVisit::SkipChildren => {}
        }
    }
    None
}

/// Walks strict descendants of `root` mutably in pre-order in O(N) time; returning `false`
/// skips a node's children.
pub(crate) fn visit_subtree_mut(
    tree: &mut UiTree,
    root: NodeId,
    mut visit: impl FnMut(&mut UiTree, NodeId) -> bool,
) {
    let mut stack: SmallVec<[(NodeId, usize); 16]> = SmallVec::new();
    if !tree.children(root).is_empty() {
        stack.push((root, 0));
    }
    while let Some((parent, index)) = stack.last_mut() {
        let children = tree.children(*parent);
        if *index >= children.len() {
            stack.pop();
            continue;
        }
        let current = children[*index];
        *index += 1;
        if visit(tree, current) && !tree.children(current).is_empty() {
            stack.push((current, 0));
        }
    }
}

/// Returns `true` if `pred` matches `start` or any ancestor strictly before `stop`.
pub(crate) fn any_ancestor_until(
    tree: &UiTree,
    start: NodeId,
    stop: NodeId,
    mut pred: impl FnMut(NodeId) -> bool,
) -> bool {
    std::iter::successors(Some(start), |&node| tree.parent(node))
        .take_while(|&node| node != stop)
        .any(&mut pred)
}

/// Resolves the first wrappable button trigger or standalone focusable descendant inside a
/// `display: contents` wrapper, stopping at layer roots and unavailable subtrees.
pub(crate) fn find_wrapped_focusable(
    runtime: &BaseRuntime,
    tree: &UiTree,
    wrapper: NodeId,
) -> Option<OccupantId> {
    if !is_display_contents(tree, wrapper) {
        return None;
    }
    find_in_subtree(tree, wrapper, |current| {
        if tree.layers().is_layer_root(current) || !tree.is_available(current) {
            return SubtreeVisit::SkipChildren;
        }
        if (runtime.is_wrappable_button_trigger(current)
            || (runtime.control(current).is_none()
                && runtime.part_owner(current).is_none()
                && tree
                    .style(current)
                    .is_some_and(|style| style.focus_mode != FocusMode::None)
                && tree.eligibility(current).is_focus_eligible()))
            && let Some(occupant) = tree.occupant_id(current)
        {
            return SubtreeVisit::Found(occupant);
        }
        SubtreeVisit::Descend
    })
}

/// Returns `true` when `stored` matches the exact sequence yielded by `iter`.
pub(crate) fn pairs_match_iter(
    stored: &[(NodeId, OccupantId)],
    mut iter: impl Iterator<Item = (NodeId, OccupantId)>,
) -> bool {
    stored
        .iter()
        .all(|expected| iter.next().as_ref() == Some(expected))
        && iter.next().is_none()
}

/// Reconciles a controller's `(wrapper, wrapped_occupant)` table without heap allocation on
/// unchanged steady-state frames, cancelling delegated gestures and invoking `on_retired` for
/// occupants that are no longer wrapped, then running `on_active` for each active pair.
#[allow(clippy::too_many_arguments)]
pub(crate) fn sync_wrapped_pairs(
    runtime: &mut BaseRuntime,
    tree: &mut UiTree,
    id: ControlId,
    mut pairs_equal: impl FnMut(&BaseRuntime, &UiTree) -> bool,
    mut collect_next: impl FnMut(&BaseRuntime, &UiTree) -> SmallVec<[(NodeId, OccupantId); 4]>,
    mut pairs_mut: impl FnMut(&mut BaseRuntime) -> Option<&mut SmallVec<[(NodeId, OccupantId); 4]>>,
    mut on_retired: impl FnMut(&mut BaseRuntime, &mut UiTree, OccupantId),
    mut on_active: impl FnMut(&mut BaseRuntime, &mut UiTree, NodeId, OccupantId),
) {
    if !pairs_equal(runtime, tree) {
        let next = collect_next(runtime, tree);
        let Some(stored) = pairs_mut(runtime) else {
            return;
        };
        let mut previous = std::mem::replace(stored, next);
        previous.retain(|&mut (_, old)| !stored.iter().any(|&(_, current)| current == old));
        for (old_wrapper, old) in previous {
            runtime.cancel_delegated_gestures_for_target(tree, id, old_wrapper, Some(old.node()));
            on_retired(runtime, tree, old);
        }
    }
    let Some(len) = pairs_mut(runtime).map(|stored| stored.len()) else {
        return;
    };
    for index in 0..len {
        let Some(&(wrapper, occupant)) = pairs_mut(runtime).and_then(|stored| stored.get(index))
        else {
            return;
        };
        on_active(runtime, tree, wrapper, occupant);
    }
}
