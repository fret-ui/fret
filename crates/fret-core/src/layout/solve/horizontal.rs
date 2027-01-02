//! Width changes of a retained single flex line.
use super::*;
use taffy::{AlignItems as Align, Baselines, FlexDirection, RequestedAxis};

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
    pub(super) hypothetical: f32,
    pub(super) rigid: bool,
}

const _: () = assert!(size_of::<Column>() <= 48);

#[derive(Clone, Copy, Debug)]
pub(super) struct NaturalBody {
    pub(super) index: u16,
    pub(super) height: f32,
    pub(super) fixed_header: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Prefix {
    pub(super) len: usize,
    pub(super) cursor: f32,
    pub(super) overflow: Edges<f32>,
}

#[derive(Default, Debug)]
pub(super) struct Placement {
    pub(super) first_flex: usize,
    pub(super) baseline: Option<f32>,
    pub(super) prefix: Option<Prefix>,
    pub(super) auto: bool,
    pub(super) body: Option<NaturalBody>,
}

#[derive(Default, Debug)]
pub(super) struct Plan {
    pub(super) columns: Vec<Column>,
    pub(super) placement: Placement,
    height: f32,
    occupied: f32,
    hypothetical: f32,
    grow: f32,
    prefix_sum: f32,
    fixed_height: f32,
    rigid: bool,
    // A size probe and its final placement share the same distribution.
    natural: Option<(f32, f32, f32)>,
}

fn stable(tree: &Solve<'_>, id: NodeId) -> bool {
    !tree.flags[id].auto_scroll_axes().contains(&true)
        && !tree.queries.is_host(id)
        && !tree.queries.has_value(id)
        && !tree.authored.sizing.virtual_offsets.contains_key(id)
        && !tree.scroll_content_extents.contains_key(id)
        && !tree.split.contains(id)
}

// The column has fixed header contributions followed by one stretched text
// leaf. Its natural height is independent of every supplied block constraint.
fn natural_column(tree: &Solve<'_>, id: NodeId) -> bool {
    let s = tree.outer_style(id);
    if !tree.native_text
        || tree.flags[id].scrolls()
        || !s.min_size.height.is_auto()
        || !s.max_size.height.is_auto()
        || !s.size.height.is_auto()
    {
        return false;
    }
    let children = tree.children(taffy_id(id));
    if children.is_empty() {
        return matches!(tree.kinds[id], NodeKind::Text(_));
    }
    s.display == TaffyDisplay::Flex
        && s.proofs.simple_container
        && s.flex_direction == FlexDirection::Column
        && !s.gap.height.uses_percentage()
        && children.iter().enumerate().all(|(index, &child)| {
            let item = tree.outer_style(child);
            stable(tree, child)
                && single_line::child_supported(tree, child)
                && !tree.flags[child].scrolls()
                && tree.nodes[child].parent == Some(id)
                && item.proofs.zero_margin
                && item.proofs.stable_band_insets
                && !item.proofs.dependencies.contains(LayoutFlags::BASELINE)
                && item.flex_basis.is_auto()
                && item.flex_grow == 0.
                && item.min_size.height.is_auto()
                && item.max_size.height.is_auto()
                && if index + 1 == children.len() {
                    matches!(tree.kinds[child], NodeKind::Text(_))
                        && tree.children(taffy_id(child)).is_empty()
                        && item.size.height.is_auto()
                        // Fret uses border boxes. With zero margins a full
                        // percentage and a stretched auto width have the same
                        // definite inline constraint, including in RTL.
                        && (item.size.width == Dimension::percent(1.).into()
                            || item.size.width.is_auto() && matches!(
                                item.align_self.unwrap_or(s.align_items),
                                Align::NORMAL | Align::STRETCH
                            ))
                        && item.min_size.width.is_auto()
                        && item.max_size.width.is_auto()
                } else {
                    item.size.height.into_option().is_some() && item.proofs.zero_insets
                }
        })
}

// An auto row of intrinsic text labels uses their MaxContent bases plus
// the fixed gap. No descendant can read the enclosing column's width.
fn fixed_header(tree: &Solve<'_>, column: TaffyId) -> bool {
    let &[head, _] = tree.children(column) else {
        return false;
    };
    let s = tree.outer_style(head);
    let labels = tree.children(taffy_id(head));
    s.display == TaffyDisplay::Flex
        && s.proofs.simple_container
        && s.flex_direction == FlexDirection::Row
        && !s.direction.is_rtl()
        && s.gap.width.into_option().is_some()
        && s.flex_shrink == 0.
        && s.overflow.x == Overflow::Visible
        && s.overflow.y == Overflow::Visible
        && !labels.is_empty()
        && labels.iter().all(|&label| {
            let item = tree.outer_style(label);
            matches!(tree.kinds[label], NodeKind::Text(_))
                && tree.children(taffy_id(label)).is_empty()
                && tree.nodes[label].parent == Some(head)
                && stable(tree, label)
                && single_line::child_supported(tree, label)
                && item.proofs.zero_insets
                && item.proofs.zero_margin
                && item.proofs.auto == [true; 2]
                && item.flex_basis.is_auto()
                && item.flex_grow == 0.
                && item.proofs.dependencies.is_empty()
                && item.min_size.width.is_auto()
                && item.max_size.width.is_auto()
                && item.overflow.x == Overflow::Visible
                && item.overflow.y == Overflow::Visible
        })
}

fn natural_height(tree: &mut Solve<'_>, i: &Column) -> Option<(f32, Option<f32>)> {
    let s = tree.outer_style(node_id(i.id));
    let children = tree.children(i.id);
    let (leaf, width, headers, gaps, padding) =
        if let Some((&body, headers)) = children.split_last() {
            let edges = tree.nodes[node_id(i.id)].measured;
            let inset = (edges.padding + edges.border).sum_axes();
            let sum = headers
                .iter()
                .map(|&id| tree.outer_style(id).size.height.into_option())
                .sum::<Option<f32>>()?;
            (
                taffy_id(body),
                (i.main - inset.width).max(0.),
                sum,
                s.gap.height.into_option()? * headers.len() as f32,
                inset.height,
            )
        } else {
            (i.id, i.main, 0., 0., 0.)
        };
    let mut input = LayoutInput {
        run_mode: RunMode::ComputeSize,
        sizing_mode: SizingMode::ContentSize,
        axis: RequestedAxis::Vertical,
        known_dimensions: Size {
            width: Some(width),
            height: None,
        },
        known_dimensions_are_definite: Size {
            width: true,
            height: true,
        },
        parent_size: Size {
            width: Some(width),
            height: None,
        },
        available_space: Size {
            width: AvailableSpace::Definite(width),
            height: AvailableSpace::MaxContent,
        },
        vertical_margins_are_collapsible: taffy::Line::FALSE,
    };
    let id = node_id(leaf);
    let mut height = if leaf != i.id && tree.outer_style(id).proofs.zero_insets {
        // Admission proved a native leaf with no clamps, ratio, gutters,
        // queries or split. Use the same measure callback and final layout
        // memo, without constructing a second solver cache entry. A later
        // content edit must not validate against only the remaining probes.
        sanitize_input(&mut input);
        tree.nodes[id].flags.insert(LayoutFlags::PROBES_DISCARDED);
        solver_length(tree.measure_leaf(id, input, 0).size.height, true)
    } else {
        tree.compute_child_layout(leaf, input).size.height
    };
    if leaf != i.id {
        let edges = tree.nodes[node_id(leaf)].measured;
        height = height.max(basis_insets(edges.padding, edges.border).height);
    }
    // Match the cold child output before the row distributes cross space.
    Some((
        solver_length(headers + height + gaps + padding, true),
        (leaf != i.id).then_some(height),
    ))
}

impl Plan {
    pub(super) fn record(
        tree: &mut Solve<'_>,
        node: NodeId,
        columns: impl Iterator<Item = Column> + Clone,
        size: Size<f32>,
        gaps: f32,
        hypothetical: f32,
        baselines: Baselines,
    ) {
        let row = tree.style(node);
        let auto = row.size.height.is_auto();
        let unsupported_height = if auto {
            !row.min_size.height.is_auto()
                || !row.max_size.height.is_auto()
                || tree.flags[node].scrolls()
        } else {
            row.size.height.into_option() != Some(size.height)
        };
        if unsupported_height
            || !row.proofs.stable_band_insets
            || row.gap.width.uses_percentage()
            || row.proofs.dependencies.contains(LayoutFlags::BASELINE)
            || tree.nodes.baseline_dependency(node)
            || !stable(tree, node)
        {
            return;
        }
        let mut baseline = baselines.first;
        let mut occupied = 0.;
        let mut grow = 0.;
        let mut first = 0;
        let mut prefix_sum = 0.;
        let mut rigid = true;
        let mut fixed_height = 0f32;
        let mut body = None;
        for (index, i) in columns.clone().enumerate() {
            let child = node_id(i.id);
            let style = tree.outer_style(child);
            let measured = tree.nodes[child].measured;
            if !style.stable_row_column()
                || tree.nodes[child].parent != Some(node)
                || !stable(tree, child)
                || measured.size.width != i.main
                || measured.size.height != i.cross
                || i.maximum.is_some_and(|max| i.basis >= max)
                || (i.grow == 0. && (i.main != i.basis || i.main != i.hypothetical))
                || (auto
                    && (tree.flags[child].scrolls()
                        || !flex_minimum_is_independent(style, row)
                        || if i.grow == 0. {
                            style.size.height.into_option().is_none()
                        } else {
                            !natural_column(tree, child)
                        }))
            {
                return;
            }
            if auto
                && i.grow > 0.
                && body.is_none()
                && tree.children(i.id).len() == 2
                && let Ok(index) = u16::try_from(index)
            {
                body = Some(NaturalBody {
                    index,
                    height: 0.,
                    fixed_header: fixed_header(tree, i.id),
                });
            }
            if auto && first == 0 && grow == 0. && i.grow == 0. && baseline.is_some() {
                // Keep the child-local baseline. Subtracting the old origin from
                // the row baseline could lose low bits before the next alignment.
                baseline = Some(first_item_baseline(
                    tree.caches
                        .entries
                        .first_baseline(tree.nodes[child].cache_id),
                    i.cross,
                    style.overflow.y,
                ));
            }
            if i.grow == 0. {
                fixed_height =
                    fixed_height.max(i.cross + (measured.margin.top + measured.margin.bottom));
                if grow == 0. {
                    first += 1;
                    prefix_sum += i.main + i.margin;
                }
            }
            rigid &= i.rigid;
            occupied += i.basis + i.margin;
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
        plan.height = size.height;
        plan.placement = Placement {
            first_flex: first,
            auto,
            baseline,
            prefix: None,
            body,
        };
        plan.occupied = gaps + occupied;
        plan.hypothetical = hypothetical;
        plan.grow = grow;
        plan.prefix_sum = prefix_sum;
        plan.fixed_height = fixed_height;
        plan.rigid = rigid;
        plan.natural = None;
    }

    pub(super) fn resize(
        &mut self,
        tree: &mut Solve<'_>,
        node: NodeId,
        input: LayoutInput,
        known: Size<Option<f32>>,
        inner: Size<Option<f32>>,
        inset: f32,
    ) -> Option<(Size<f32>, f32)> {
        let width = known.width?;
        let space = inner.width?;
        let children = tree.children(taffy_id(node));
        let probe = input.run_mode == RunMode::ComputeSize;
        if self.columns.is_empty()
            || self.columns.len() != children.len()
            || (probe && !self.placement.auto)
            || (!self.placement.auto && known.height != Some(self.height))
            || (!probe
                && !tree.caches.entries.row_final(
                    tree.nodes[node].cache_id,
                    tree.cache_key(node, input),
                    SupplyKey::new(tree.active_axes, tree.active_cell),
                    self.placement.auto,
                ))
            || (!tree.authored.sizing.virtual_offsets.is_empty()
                || !tree.scroll_content_extents.is_empty()
                || !tree.split.is_empty())
                && children.iter().any(|&id| !stable(tree, id))
        {
            return None;
        }
        self.distribute(tree, node, width, space, known.height, inset)
    }

    // A column asks for both intrinsic block contributions. At a definite
    // inline size this admitted line has one block extent, independent of
    // available height. Final placement still checks the supply and cache key.
    pub(super) fn probe_height(tree: &mut Solve<'_>, node: NodeId, width: f32) -> Option<f32> {
        let plan = tree.caches.rows.get(node)?;
        if !plan.placement.auto
            || plan.columns.is_empty()
            || !tree.native_text
            || !tree.authored.sizing.virtual_offsets.is_empty()
            || !tree.scroll_content_extents.is_empty()
            || !tree.split.is_empty()
            || tree.work.deferred.is_some()
            || width != solver_length(width, true)
        {
            return None;
        }
        let layout = tree.nodes[node].measured;
        let inset = (layout.padding + layout.border).sum_axes();
        if let Some((w, height, _)) = plan.natural
            && w == width
        {
            return Some(solver_length(
                (height + inset.height).max(inset.height),
                true,
            ));
        }
        let mut plan = std::mem::take(tree.caches.rows.get_mut(node)?);
        let result = plan.distribute(tree, node, width, width - inset.width, None, inset.height);
        tree.caches.rows.insert(node, plan);
        result.map(|(size, _)| solver_length(size.height, true))
    }

    fn distribute(
        &mut self,
        tree: &mut Solve<'_>,
        node: NodeId,
        width: f32,
        space: f32,
        specified: Option<f32>,
        inset: f32,
    ) -> Option<(Size<f32>, f32)> {
        // Keep the natural inner line independent of the parent's stretch target.
        let outer_height = |natural: f32| specified.unwrap_or(natural + inset).max(inset);
        if let Some((w, height, residual)) = self.natural
            && w == width
        {
            return Some((
                Size {
                    width,
                    height: outer_height(height),
                },
                residual,
            ));
        }
        self.natural = None;
        // The hypothetical sum includes the per-edge floor. Below it a nonzero
        // shrink weight is harmless only if its scaled basis is zero or pinned.
        let growing = space > self.hypothetical;
        let free = space - self.occupied;
        if (growing && (!free.is_normal() || free <= 0.))
            || (space < self.hypothetical && !self.rigid)
        {
            return None;
        }
        let mut used = self.prefix_sum;
        for i in &mut self.columns[self.placement.first_flex..] {
            if i.grow > 0. {
                i.main = if growing {
                    let value = i.basis + free * (i.grow / self.grow);
                    if !value.is_finite()
                        || value < i.minimum
                        || i.maximum.is_some_and(|max| value > max)
                    {
                        return None;
                    }
                    value
                } else {
                    i.hypothetical
                };
            }
            used += i.main + i.margin;
        }
        let gaps = tree.style(node).gap.width.into_option()? * (self.columns.len() - 1) as f32;
        let residual = space - (gaps + used);
        let height = if self.placement.auto {
            let mut height = self.fixed_height;
            for (index, i) in self
                .columns
                .iter_mut()
                .enumerate()
                .skip(self.placement.first_flex)
                .filter(|(_, i)| i.grow > 0.)
            {
                let (cross, body) = natural_height(tree, i)?;
                i.cross = cross;
                // At most one column uses the placement shortcut. Additional
                // growing columns still participate in the exact height sum.
                if let Some(proof) = &mut self.placement.body
                    && usize::from(proof.index) == index
                {
                    proof.height = body?;
                }
                let m = tree.nodes[node_id(i.id)].measured.margin;
                height = height.max(i.cross + (m.top + m.bottom));
            }
            if tree.work.deferred.is_some() {
                return None;
            }
            self.natural = Some((width, height, residual));
            outer_height(height)
        } else {
            self.height
        };
        Some((Size { width, height }, residual))
    }

    pub(super) fn line_height(&self, specified: Option<f32>, inset: f32) -> f32 {
        if let (None, Some((_, height, _))) = (specified, self.natural) {
            height
        } else {
            (specified.unwrap_or(self.height) - inset).max(0.)
        }
    }
}
