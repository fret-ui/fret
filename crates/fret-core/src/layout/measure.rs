//! Measure leaf content and solve roots under their intrinsic or surface constraints.

use super::solve::style::ContainerStyle;
use super::solve::{LayoutFlags, Solve, taffy_id};
use super::{
    AvailableSpace, DEFAULT_ROOT_FONT_SIZE, Direction, Display, Edges, LayoutScope, LayoutState,
    LeafMeasureInput, LeafMeasurement, LeafMeasurements, LeafProbe, Length, MeasuredTextEnvelope,
    RootSizing, TextEnvelopes, UnitFlags, ViewportMetrics, inset_rect, node, solve, space_key,
};
use crate::behaviors::PlacementMeasure;
use crate::semantics::{A11yChanges, ControlSemantics, SemanticsNode, SemanticsRole};
use crate::text::{
    ResolvedTextStyle, TextContent, TextDecorationOverride, TextEditState, TextLayoutCache,
    TextPresentation, TextStyle, TextVerticalAlign,
};
use crate::tree::text_scratch::resolve_text_decoration_in;
use crate::tree::theme_scope::ThemeScopes;
use crate::tree::{KindColumn, NodeId, NodeKind, NodeLinks, UiTree};
use fret_render::Rect;
use rustc_hash::FxHashMap;
use slotmap::{SlotMap, SparseSecondaryMap};
use taffy::geometry::Size as SolverSize;
use taffy::style::CalcHandle;
use taffy::{AvailableSpace as SolverSpace, CoreStyle, compute_leaf_layout, compute_root_layout};

impl UiTree {
    /// Use the live layout lists (which exclude detached layers and exit snapshots).
    /// The solver's flattened lists may still describe the last completed pass.
    pub(crate) fn is_optical_stack(&self, id: NodeId) -> bool {
        let display = |node| {
            self.styles.flags[node].display_for_query(self.layout.queries.value(node).display)
        };
        if display(id) != Display::Flex
            || !self
                .styles
                .flex_axis(id, self.layout.queries.value(id))
                .is_column()
        {
            return false;
        }
        let mut found = false;
        let mut path = smallvec::SmallVec::<[_; 8]>::new();
        path.push(solve::children_of(&self.layout.children, id).iter());
        while let Some(children) = path.last_mut() {
            let Some(&child) = children.next() else {
                path.pop();
                continue;
            };
            match display(child) {
                Display::None => continue,
                Display::Contents => {
                    path.push(solve::children_of(&self.layout.children, child).iter())
                }
                _ if self.styles.layout[child].position == super::Position::Absolute => continue,
                _ if found => return true,
                _ => found = true,
            }
        }
        false
    }

    // Queries settle during the solve, before display changes are published to the
    // tree. Drop stale probes now, without scheduling work for the next frame.
    fn reconcile_query_optics(&mut self, root: NodeId) -> bool {
        let mut retry = false;
        let mut refresh = |tree: &mut Self, node| {
            if tree.layout.root_of(node) != tree.layout.root_of(root)
                || !tree.update_optical_stack(node)
            {
                return;
            }
            tree.visit_inherited_labels(node, |tree, label| {
                if tree.layout.is_exiting(label)
                    || tree.layout.root_of(label) != tree.layout.root_of(root)
                {
                    return;
                }
                retry = true;
                if let Some(edit) = tree.text_edits.get_mut(label) {
                    edit.invalidate_geometry();
                }
                tree.mark_subtree_paint(label);
                let layout = &mut tree.layout;
                let mut next = Some(label);
                while let Some(id) = next {
                    layout.measured_text_envelopes.remove(&id);
                    layout.caches.clear(id, &mut layout.nodes[id]);
                    next = (id != root).then_some(layout.nodes[id].parent).flatten();
                }
            });
        };
        let pending = self.layout.queries.take_presentation();
        for &id in &pending {
            if let Some(parent) = self.layout_box_parent(id) {
                refresh(self, parent);
            }
        }
        self.layout.queries.return_presentation(pending);
        if self.layout.queries.has_scopes() {
            // An axis query can move children without resizing the flow itself.
            // Include nodes already queued by style sync before the first probe.
            for index in 0..self.layout.changed.len() {
                let id = self.layout.changed[index];
                for node in [Some(id), self.layout_box_parent(id)].into_iter().flatten() {
                    if self.styles.flags[node].topology == Some(super::ContainerTopology::Flow) {
                        refresh(self, node);
                    }
                }
            }
        }
        retry
    }
}

// Restrict the width shortcut to plain LTR runs without mandatory breaks,
// bidi controls, glyph displacement, truncation or negative spacing. The live
// source includes retained scratch strings even when the authored kind is stale.
fn single_line_candidate(text: Option<TextContent<'_>>, style: ResolvedTextStyle<'_>) -> bool {
    matches!(text, Some(TextContent::Plain(value)) if value.bytes().all(|c| (32..=126).contains(&c)))
        && style.direction == crate::text::TextDirection::Ltr
        && style.max_lines.is_none()
        && style.text_overflow == crate::text::TextOverflow::Clip
        && style.text_modifier_range.is_none()
        && style.shadow.is_none()
        && style.stroke.is_none()
        && style.letter_spacing >= 0.
        && style.word_spacing >= 0.
        && style.reveal == crate::text::RevealLimit::All
}

struct LeafSources<'a> {
    envelopes: &'a mut FxHashMap<NodeId, TextEnvelopes>,
    native_text: bool,
    kinds: &'a KindColumn,
    links: &'a SlotMap<NodeId, NodeLinks>,
    styles: &'a SparseSecondaryMap<NodeId, TextStyle>,
    decorations: &'a SparseSecondaryMap<NodeId, TextDecorationOverride>,
    theme: &'a ThemeScopes,
    alignment: &'a SparseSecondaryMap<NodeId, TextVerticalAlign>,
    edits: &'a SparseSecondaryMap<NodeId, TextEditState>,
    overlays: &'a SparseSecondaryMap<NodeId, crate::text::TextDecorationOverlay>,
    semantics: &'a SparseSecondaryMap<NodeId, SemanticsNode>,
    controls: &'a SparseSecondaryMap<NodeId, ControlSemantics>,
    has_secret_nodes: bool,
    locale: Option<&'a smol_str::SmolStr>,
    viewport: ViewportMetrics,
}

impl LeafSources<'_> {
    fn layout(
        &mut self,
        input: taffy::LayoutInput,
        probe: LeafProbe<'_>,
        style: &ContainerStyle<'_>,
        calc: &dyn Fn(CalcHandle, f32) -> f32,
        measures: &mut LeafMeasurements,
        measure: &mut impl FnMut(LeafMeasureInput<'_>) -> LeafMeasurement,
    ) -> taffy::LayoutOutput {
        let id = probe.id;
        let kind = &self.kinds[id];
        let edit = self.edits.get(id);
        let text = if matches!(kind, NodeKind::Text(_))
            && let Some(edit) = edit
        {
            Some(crate::text::TextContent::Plain(edit.draft()))
        } else {
            self.kinds.text_content(id)
        };
        let is_text = text.is_some();
        let (edit, semantic) = if is_text {
            (edit, self.semantics.get(id))
        } else {
            (None, None)
        };
        let mut first_line = None;
        let mut measured_ink = None;
        let intrinsic = |known: SolverSize<Option<f32>>, mut space: SolverSize<SolverSpace>| {
            let plain = self.native_text
                && matches!(kind, NodeKind::Text(_))
                && !self
                    .styles
                    .get(id)
                    .is_some_and(|s| s.writing_mode == crate::text::WritingMode::VerticalRl);
            if plain
                && !probe.flags.contains(LayoutFlags::PARENT_HEIGHT)
                && input.known_dimensions.height.is_none()
            {
                space.height = SolverSpace::MaxContent;
            }
            // Native text measures the available content width. Cache the natural
            // advance across equivalent probes and restore the known size below.
            let width_override = known.width.filter(|&w| {
                plain && known.height.is_none() && space.width == SolverSpace::Definite(w)
            });
            let mut known = known;
            if width_override.is_some() {
                known.width = None;
            }
            let bits = [known.width, known.height].map(|value| value.map(f32::to_bits));
            let key = (id, bits, [space.width, space.height].map(space_key));
            let ((mut size, line), margin) = *measures.entry(key).or_insert_with(|| {
                // Keep the unconstrained content measurement, never a stretched
                // border box. Taffy still computes padding and clamps each probe.
                let authored = TextStyle::defaulted(self.styles.get(id));
                let style = authored.resolve(
                    Direction::from_taffy(style.direction),
                    self.locale,
                    self.viewport.root_font_size,
                );
                let style = if is_text {
                    let style = self
                        .theme
                        .resolve_text_style(id, self.links, self.viewport, style);
                    let mut style = self.kinds.resolve_text_leaf(id, style);
                    style.decoration = resolve_text_decoration_in(
                        id,
                        style.decoration,
                        self.decorations,
                        self.theme,
                        self.links,
                    );
                    style
                } else {
                    style
                };
                let presentation = if is_text {
                    TextPresentation::resolve_with_secret(
                        id,
                        self.links,
                        (self.semantics, self.controls),
                        (semantic, edit),
                        self.has_secret_nodes,
                        || false,
                    )
                } else {
                    TextPresentation::default()
                };
                let safe = plain
                    && edit.is_none()
                    && known.height.is_none()
                    && presentation == TextPresentation::default()
                    && style.text_effect.is_none()
                    && style.decoration == Default::default()
                    && !self.kinds.has_leaf_ink_effects(id);
                let margin = safe
                    .then(|| {
                        // Match run paint. Even finite components can overflow in sum.
                        let shadow = style
                            .shadow
                            .filter(|s| s.offset.into_iter().all(f32::is_finite))
                            .map_or(0., |s| s.offset[1].abs());
                        let stroke = style
                            .stroke
                            .filter(|s| s.width.is_finite() && s.width > 0.)
                            .map_or(0., |s| s.width);
                        2. * style.font_size.max(DEFAULT_ROOT_FONT_SIZE) + shadow + stroke
                    })
                    .filter(|margin| margin.is_finite());
                let reusable = safe && !probe.validating && single_line_candidate(text, style);
                if reusable
                    && let SolverSpace::Definite(width) = space.width
                    && let Some(&(mut natural, line)) = probe.single_lines.get(id)
                    && width >= natural.width
                    && known.width.is_none_or(|w| w >= natural.width)
                {
                    natural.width = known.width.unwrap_or(natural.width);
                    return ((natural, line), margin);
                }
                let measured = measure(LeafMeasureInput {
                    id,
                    kind,
                    text,
                    style,
                    known,
                    available: space,
                    presentation,
                    placeholder: presentation.layout_placeholder(edit, semantic),
                    has_editor: edit.is_some(),
                    has_overlay: crate::text::TextDecorationOverlay::active_in(self.overlays, id),
                    single_lines: reusable.then_some(&mut *probe.single_lines),
                });
                (measured, margin)
            });
            if let Some(width) = width_override {
                size.width = width;
            }
            measured_ink = margin.map(|margin| (known.width, space.width, margin));
            first_line = line;
            size.map(|extent| node::solver_length(extent, true))
        };
        let mut output = compute_leaf_layout(input, style, calc, intrinsic);
        if input.run_mode == taffy::RunMode::PerformLayout {
            let Some(line) = first_line else {
                if matches!(kind, NodeKind::Text(_)) {
                    self.envelopes.remove(&id);
                }
                return output;
            };
            use taffy::ResolveOrZero;
            let edges = style
                .padding()
                .resolve_or_zero(input.parent_size.width, calc)
                + style
                    .border()
                    .resolve_or_zero(input.parent_size.width, calc);
            let content = inset_rect(
                Rect::new(0.0, 0.0, output.size.width, output.size.height),
                Edges::from_solver(edges),
            );
            if let Some((known, available, margin)) = measured_ink
                && (known == Some(content.width)
                    || available == SolverSpace::Definite(content.width)
                    || probe.single_lines.get(id).is_some_and(|(natural, _)| {
                        content.width >= natural.width
                            && known.is_none_or(|w| w >= natural.width)
                            && matches!(available, SolverSpace::Definite(w) if w >= natural.width)
                    }))
            {
                let next = MeasuredTextEnvelope {
                    content_width_bits: content.width.to_bits(),
                    block: line.block,
                    margin,
                };
                self.envelopes
                    .entry(id)
                    .or_insert(TextEnvelopes([next; 2]))
                    .0[probe.envelope_slot] = next;
            } else {
                self.envelopes.remove(&id);
            }
            let align = TextVerticalAlign::resolve(self.alignment.get(id), edit, || {
                SemanticsRole::effective(semantic, self.controls.get(id)).optical_scope()
                    == Some(true)
            });
            // Paint snaps the final origin after placement.
            let clamp_center =
                edit.is_some_and(|edit| edit.config().is_none_or(|config| config.multiline));
            output.baselines.first = Some(
                align.origin(content, [0.0; 2], None, line.block, clamp_center)[1] + line.baseline,
            );
        }
        output
    }
}

pub(super) fn text_leaf_measure<'a>(
    text: &'a mut TextLayoutCache,
    tree_id: crate::TreeId,
    scale: f32,
    mut measure: impl FnMut(
        NodeId,
        &NodeKind,
        ResolvedTextStyle<'_>,
        SolverSize<Option<f32>>,
        SolverSize<SolverSpace>,
    ) -> SolverSize<f32>
    + 'a,
) -> impl FnMut(LeafMeasureInput<'_>) -> LeafMeasurement + 'a {
    move |LeafMeasureInput {
              id,
              kind,
              text: content,
              style,
              known,
              available,
              presentation,
              placeholder,
              has_editor,
              has_overlay,
              single_lines,
          }| {
        if let (Some(width), Some(height)) = (known.width, known.height) {
            return (SolverSize { width, height }, None);
        }
        let (measured, first_line) = if let Some(content) = content {
            // Taffy derives this content width from the known border box and its insets.
            let width = if style.writing_mode == crate::text::WritingMode::VerticalRl
                && !presentation.editable
            {
                known.height.map_or_else(
                    || AvailableSpace::from_solver(available.height),
                    AvailableSpace::Definite,
                )
            } else {
                AvailableSpace::from_solver(available.width)
            };
            let mut probe = |width| {
                let ((width, height), first_line) = text.measure_leaf(
                    (tree_id, id),
                    content,
                    style,
                    (width, scale),
                    (presentation, placeholder, has_editor, has_overlay),
                );
                (SolverSize { width, height }, first_line)
            };
            // BreakUnits-eligible paragraphs above MEASURE_SCRATCH_BUDGET / 256 bypass
            // ShortLayouts shape admission and go straight to BreakUnits on Definite probes;
            // skip the wasted MaxContent pre-probe that would otherwise shape them twice.
            let skip_speculative_max_content = matches!(width, AvailableSpace::Definite(_))
                && TextLayoutCache::prefers_direct_definite_measure(content.as_str(), style);
            if let Some(lines) = single_lines
                && !lines.contains_key(id)
                && width != AvailableSpace::MinContent
                && !skip_speculative_max_content
            {
                let natural = probe(AvailableSpace::MaxContent);
                // Printable ASCII without forced breaks has one line at MaxContent.
                // Reject empty, degenerate or inconsistent metrics.
                let valid = natural.0.width.is_finite()
                    && natural.0.width > 0.
                    && natural.0.height.is_finite()
                    && natural.0.height > 0.
                    && natural.0.height <= 2. * style.font_size
                    && natural
                        .1
                        .is_some_and(|line| line.block.height == natural.0.height);
                if valid {
                    lines.insert(id, natural);
                }
                if width != AvailableSpace::MaxContent
                    && (!valid
                        || matches!(width, AvailableSpace::Definite(w) if w < natural.0.width)
                        || known.width.is_some_and(|w| w < natural.0.width))
                {
                    probe(width)
                } else {
                    natural
                }
            } else {
                probe(width)
            }
        } else {
            (measure(id, kind, style, known, available), None)
        };
        (
            SolverSize {
                width: known.width.unwrap_or(measured.width),
                height: known.height.unwrap_or(measured.height),
            },
            first_line,
        )
    }
}

pub(super) fn text_relative_units(
    id: NodeId,
    authored: &SparseSecondaryMap<NodeId, TextStyle>,
    theme: &ThemeScopes,
    links: &SlotMap<NodeId, NodeLinks>,
) -> UnitFlags {
    let [rem, viewport] = theme.text_relative_lengths(id, links);
    let mut units = UnitFlags::empty();
    units.set(
        UnitFlags::TEXT_REM,
        rem || authored
            .get(id)
            .is_some_and(|style| matches!(style.font_size, Length::Rem(_))),
    );
    units.set(UnitFlags::TEXT_VIEWPORT, viewport);
    units
}

pub(super) fn check_leaf_measurements(
    tree: &mut UiTree,
    scope: &LayoutScope,
    metrics: ViewportMetrics,
    measure: &mut impl FnMut(LeafMeasureInput<'_>) -> LeafMeasurement,
) {
    let has_secret_nodes = tree.has_secret_nodes();
    let layout = &mut tree.layout;
    let resolved = &layout.styles;
    let mut leaves = LeafSources {
        native_text: layout.surface(scope.surface).text_input.is_some(),
        envelopes: &mut layout.measured_text_envelopes,
        kinds: &tree.kinds,
        links: &tree.links,
        styles: &tree.text_styles,
        decorations: &tree.text_decoration_overrides,
        theme: &tree.theme_scopes,
        alignment: &tree.text_alignments,
        edits: &tree.text_edits,
        overlays: &tree.text_decorations,
        semantics: &tree.semantics,
        controls: &tree.control_semantics,
        has_secret_nodes,
        locale: tree.root_locale.as_ref(),
        viewport: metrics,
    };
    for (&id, work) in &mut layout.pending {
        if work.style || !scope.includes(&layout.nodes, &tree.layers, id) {
            continue;
        }
        let node = &layout.nodes[id];
        if !node.flags.contains(LayoutFlags::LEAF_PROBES)
            || node.contents
            || layout.split.scope(id).is_some()
            || tree.styles.flags[id].display() == Display::None
            || layout.children.contains_key(id)
            || tree.styles.reveal(id) != [None; 2]
            || resolved.popup_style(id).is_some()
        {
            continue;
        }
        let style = resolved
            .split_lead_style(id)
            .unwrap_or_else(|| resolved.style(node.style));
        let calc = |handle, basis| resolved.calc(&tree.styles.calcs, handle, basis);
        // A content edit may preserve the old probes while changing natural width.
        if !layout.caches.single_lines.is_empty() {
            layout.caches.single_lines.remove(id);
        }
        leaves.envelopes.remove(&id);
        // Validation replays finals in cache order without touching the clock.
        let mut final_slot = 0;
        work.stable_measure = layout.caches.measures_as_before(id, node, |input| {
            let envelope_slot = final_slot;
            final_slot += usize::from(input.run_mode == taffy::RunMode::PerformLayout);
            leaves.layout(
                input,
                LeafProbe {
                    id,
                    validating: true,
                    envelope_slot,
                    flags: node.flags,
                    single_lines: &mut Default::default(),
                },
                &layout.queries.container_style(id, style),
                &calc,
                &mut layout.measures,
                measure,
            )
        });
    }
}

struct RootConstraints {
    available: SolverSize<SolverSpace>,
    has_parent: bool,
    fixed_overlay: bool,
}

fn prepare_root_constraints(
    tree: &mut UiTree,
    root: NodeId,
    placement: Option<PlacementMeasure>,
    metrics: ViewportMetrics,
) -> Option<RootConstraints> {
    let [width, height] = metrics.size;
    let viewport = SolverSize { width, height };
    let layout = &mut tree.layout;
    if layout.nodes.get(root).is_none() || layout.is_exiting(root) {
        return None;
    }
    if let Some(counts) = &mut layout.solve_counts {
        *counts.entry(root).or_default() += 1;
    }
    let LayoutState {
        nodes,
        root_sizing,
        styles: resolved,
        caches,
        ..
    } = layout;
    let parent = std::iter::successors(nodes[root].parent, |&id| nodes[id].parent)
        .find(|&id| !nodes[id].contents);
    let sizing = root_sizing.get(root).copied().unwrap_or_default();
    let fit = placement.map(|placement| placement.constraints);
    let mut capped = fit.map(|constraints| {
        let [width, height] = constraints.max;
        SolverSize { width, height }
    });
    if let RootSizing::Intrinsic { max } = sizing {
        let intrinsic = intrinsic_caps(max);
        let caps = capped.unwrap_or(SolverSize::NONE);
        let tighter = |intrinsic: Option<f32>, placement: Option<f32>| {
            intrinsic.map_or(placement, |cap| {
                Some(placement.map_or(cap, |other| cap.min(other)))
            })
        };
        capped = Some(SolverSize {
            width: tighter(intrinsic.width, caps.width),
            height: tighter(intrinsic.height, caps.height),
        });
    }
    let overlay_size = placement
        .and_then(|placement| placement.overlay_size)
        .map(|[width, height]| SolverSize { width, height });
    let (mut available, capped) = match (sizing, capped) {
        (_, Some(caps)) => (intrinsic_space(caps), Some(caps)),
        (RootSizing::Intrinsic { .. }, None) => (intrinsic_space(SolverSize::NONE), None),
        (RootSizing::IntrinsicCrossFill { axis }, None) => {
            let [[authored_width, ..], [authored_height, ..]] = tree.styles.rust_axis_lengths(root);
            let available = if axis.is_row() {
                SolverSize {
                    width: (!matches!(authored_width, Length::Auto)).then_some(width),
                    height: Some(height),
                }
            } else {
                SolverSize {
                    width: Some(width),
                    height: (!matches!(authored_height, Length::Auto)).then_some(height),
                }
            };
            (intrinsic_space(available), None)
        }
        (RootSizing::Pane, None) => {
            let pane = parent.map_or(viewport, |id| nodes[id].measured.content_box_size());
            (
                pane.map(|extent| SolverSpace::Definite(extent.max(0.0))),
                None,
            )
        }
        (RootSizing::Surface, None) => (viewport.map(SolverSpace::Definite), None),
    };
    if let Some(inner) = overlay_size {
        available = inner.map(|value| SolverSpace::Definite(node::solver_length(value, true)));
    }
    if parent.is_none() && resolved.set_split_width(root, nodes[root].style, None) {
        layout.measured_text_envelopes.remove(&root);
        caches.clear(root, &mut nodes[root]);
    }
    if resolved.prepare_popup(
        root,
        nodes[root].style,
        capped,
        fit.and_then(|fit| fit.width).map(|width| {
            capped
                .and_then(|cap| cap.width)
                .map_or(width, |cap| width.min(cap))
        }),
        &tree.styles.calcs,
    ) {
        layout.measured_text_envelopes.remove(&root);
        caches.clear(root, &mut nodes[root]);
    }
    let available = available.map(|axis| match axis {
        SolverSpace::Definite(value) => SolverSpace::Definite(node::solver_length(value, true)),
        axis => axis,
    });
    Some(RootConstraints {
        available,
        has_parent: parent.is_some(),
        fixed_overlay: overlay_size.is_some(),
    })
}

pub(super) fn solve_layout_root(
    tree: &mut UiTree,
    target: (NodeId, Option<PlacementMeasure>),
    metrics: ViewportMetrics,
    measure: &mut impl FnMut(LeafMeasureInput<'_>) -> LeafMeasurement,
    mut scratch_changes: Option<&mut A11yChanges>,
) -> bool {
    let affected = solve_root_once(
        tree,
        target,
        metrics,
        measure,
        scratch_changes.as_deref_mut(),
    );
    if tree.reconcile_query_optics(target.0) {
        tree.layout.measures.clear();
        return solve_root_once(tree, target, metrics, measure, scratch_changes) || affected;
    }
    affected
}

fn solve_root_once(
    tree: &mut UiTree,
    (root, placement): (NodeId, Option<PlacementMeasure>),
    metrics: ViewportMetrics,
    measure: &mut impl FnMut(LeafMeasureInput<'_>) -> LeafMeasurement,
    scratch_changes: Option<&mut A11yChanges>,
) -> bool {
    let Some(RootConstraints {
        available,
        has_parent,
        fixed_overlay,
    }) = prepare_root_constraints(tree, root, placement, metrics)
    else {
        return false;
    };
    let scale_factor = tree.scroll_overflow_scale(root);
    let native_text = tree.text_raster_scale(root).is_some();
    let has_secret_nodes = tree.has_secret_nodes();
    let layout = &mut tree.layout;
    let overlay = placement.is_some() && scratch_changes.is_none();
    let a11y_changes = scratch_changes.unwrap_or(&mut tree.a11y_changes);
    let LayoutState {
        nodes,
        children,
        flattened,
        caches,
        styles: resolved,
        split,
        queries,
        query_boxes,
        relative,
        changed,
        root_sizing,
        measures,
        reveal_natural_boxes,
        gutter_changes,
        overlay_scroll_geometry,
        ..
    } = layout;
    let mut leaves = LeafSources {
        envelopes: &mut layout.measured_text_envelopes,
        native_text,
        kinds: &tree.kinds,
        links: &tree.links,
        styles: &tree.text_styles,
        decorations: &tree.text_decoration_overrides,
        theme: &tree.theme_scopes,
        alignment: &tree.text_alignments,
        edits: &tree.text_edits,
        overlays: &tree.text_decorations,
        semantics: &tree.semantics,
        controls: &tree.control_semantics,
        has_secret_nodes,
        locale: tree.root_locale.as_ref(),
        viewport: metrics,
    };
    let contained = caches.contained.get(root).copied();
    gutter_changes.clear();
    let mut parent_affected = false;
    // The correction can reflow content across the threshold again. Publish that correction
    // without applying another visibility change during this solve.
    for probe in [true, false] {
        let mut leaf = |input,
                        probe: LeafProbe<'_>,
                        style: &ContainerStyle<'_>,
                        calc: &dyn Fn(CalcHandle, f32) -> f32| {
            leaves.layout(input, probe, style, calc, measures, measure)
        };
        query_boxes.clear();
        let mut solve = Solve {
            native_text,
            nodes,
            children,
            flattened,
            styles: resolved,
            root,
            split,
            queries,
            relative,
            viewport: metrics,
            scale_factor,
            root_sizing,
            active_split_frame: None,
            kinds: &tree.kinds,
            flags: &tree.styles.flags,
            authored: &tree.styles,
            active_axes: [true; 2],
            active_cell: None,
            active_grid_auto_fit: false,
            grid_repeat_budgets: Default::default(),
            layout_calcs: &tree.styles.calcs,
            natural_node: None,
            natural_boxes: reveal_natural_boxes,
            query_boxes,
            caches,
            changed,
            scroll_modes: &tree.styles.scroll_modes,
            scroll_content_extents: &tree.scroll_content_extents,
            gutter_changes: (probe && !fixed_overlay).then_some(&mut *gutter_changes),
            measure: &mut leaf,
            a11y_changes,
            overlay_scroll_geometry: overlay.then_some(&mut *overlay_scroll_geometry),
            work: solve::LayoutWork::default(),
        };
        if let Some(input) = contained.filter(|_| has_parent) {
            parent_affected |= solve.compute_contained(root, input);
        } else {
            compute_root_layout(&mut solve, taffy_id(root), available);
        }
        query_boxes.clear();
        if gutter_changes.is_empty() {
            break;
        }
        for (id, gutters) in gutter_changes.drain() {
            let style = nodes[id].style;
            nodes[id].style = resolved.update_overflow(id, style, |style| {
                (style.overflow, style.scrollbar_width) = tree.styles.solver_overflow(id, gutters);
            });
            let mut next = Some(id);
            while let Some(id) = next {
                leaves.envelopes.remove(&id);
                caches.clear(id, &mut nodes[id]);
                next = (id != root).then_some(nodes[id].parent).flatten();
            }
        }
    }
    parent_affected
}

pub(super) fn intrinsic_caps(max: Option<[f32; 2]>) -> SolverSize<Option<f32>> {
    let cap = |value: f32| value.is_finite().then_some(value.max(0.0));
    max.map_or(SolverSize::NONE, |[width, height]| SolverSize {
        width: cap(width),
        height: cap(height),
    })
}

fn intrinsic_space(caps: SolverSize<Option<f32>>) -> SolverSize<SolverSpace> {
    caps.map(|cap| cap.map_or(SolverSpace::MaxContent, SolverSpace::Definite))
}
