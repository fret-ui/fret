//! Reuse a settled row only in the unclamped growth region of one flex line.
use super::*;
use taffy::Baselines;

#[derive(Clone, Copy, Debug)]
pub(super) struct Column {
    pub(super) id: TaffyId,
    pub(super) main: f32,
    pub(super) cross: f32,
    pub(super) margin: f32,
    pub(super) definite_height: bool,
    pub(super) basis: f32,
    pub(super) grow: f32,
    pub(super) minimum: f32,
    pub(super) maximum: Option<f32>,
}

#[derive(Default, Debug)]
pub(super) struct Plan {
    pub(super) columns: Vec<Column>,
    pub(super) baseline: Option<f32>,
    size: Size<f32>,
    occupied: f32,
    hypothetical: f32,
    grow: f32,
}

impl Plan {
    pub(super) fn record(
        tree: &mut Solve<'_>,
        node: NodeId,
        columns: impl Iterator<Item = Column> + Clone,
        size: Size<f32>,
        gaps: f32,
        baselines: Baselines,
    ) {
        let row = tree.style(node);
        if row.size.height.into_option() != Some(size.height)
            || !row.proofs.stable_band_insets
            || row.gap.width.uses_percentage()
            || row.proofs.dependencies.contains(LayoutFlags::BASELINE)
            || tree.nodes.baseline_dependency(node)
            || tree.flags[node].auto_scroll_axes().contains(&true)
            || tree.queries.is_host(node)
            || tree.queries.has_value(node)
        {
            return;
        }
        let mut occupied = 0.;
        let mut hypothetical = 0.;
        let mut grow = 0.;
        for i in columns.clone() {
            let child = node_id(i.id);
            let style = tree.outer_style(child);
            let measured = tree.nodes[child].measured;
            if !style.stable_row_column()
                || !i.definite_height
                || tree.nodes[child].parent != Some(node)
                || tree.flags[child].auto_scroll_axes().contains(&true)
                || tree.queries.is_host(child)
                || tree.queries.has_value(child)
                || tree.authored.sizing.virtual_offsets.contains_key(child)
                || tree.scroll_content_extents.contains_key(child)
                || measured.size.width != i.main
                || measured.size.height != i.cross
                || i.maximum.is_some_and(|max| i.basis >= max || i.main >= max)
                || (i.grow == 0. && (i.main != i.basis || i.main < i.minimum))
                || (i.grow > 0. && (i.main <= i.minimum || i.main <= i.basis))
            {
                return;
            }
            occupied += i.basis;
            hypothetical += i.basis.max(i.minimum);
            grow += i.grow;
        }
        if !grow.is_finite() || grow < 1. {
            return;
        }
        let Some(slot) = tree.caches.rows.entry(node) else {
            return;
        };
        let plan = slot.or_default();
        plan.columns.clear();
        plan.columns.extend(columns);
        plan.size = size;
        plan.baseline = baselines.first;
        plan.occupied = gaps + occupied;
        plan.hypothetical = gaps + hypothetical;
        plan.grow = grow;
    }

    pub(super) fn resize(
        &mut self,
        tree: &Solve<'_>,
        node: NodeId,
        input: LayoutInput,
        known: Size<Option<f32>>,
        inner: Size<Option<f32>>,
    ) -> Option<(Size<f32>, f32)> {
        let width = known.width?;
        let space = inner.width?;
        let children = tree.children(taffy_id(node));
        if self.columns.len() != children.len()
            || width == self.size.width
            || known.height != Some(self.size.height)
            || space <= self.hypothetical
            || !tree.caches.entries.row_final(
                tree.nodes[node].cache_id,
                tree.cache_key(node, input),
                SupplyKey::new(tree.active_axes, tree.active_cell),
            )
        {
            return None;
        }
        // Match distribute's additions, division and final residual in solver order.
        let free = space - self.occupied;
        if !free.is_normal() || free <= 0. {
            return None;
        }
        let mut used = 0.;
        for (i, &child) in self.columns.iter_mut().zip(children) {
            if node_id(i.id) != child
                || tree.authored.sizing.virtual_offsets.contains_key(child)
                || tree.scroll_content_extents.contains_key(child)
            {
                return None;
            }
            if i.grow > 0. {
                i.main = i.basis + free * (i.grow / self.grow);
                if !i.main.is_finite()
                    || i.main <= i.minimum
                    || i.main <= i.basis
                    || i.maximum.is_some_and(|max| i.main >= max)
                {
                    return None;
                }
            }
            used += i.main;
        }
        self.size.width = width;
        let gaps = tree.style(node).gap.width.into_option()? * (children.len() - 1) as f32;
        Some((self.size, space - (gaps + used)))
    }
}
