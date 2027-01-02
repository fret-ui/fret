//! Evaluates the cascade and publishes the resolved presentation in place.

use fret_core::{
    ModFrameUsage, NodeId, NodeKind, NodeStyle, PseudoState, Transform2d, UiTree,
    behaviors::MotionProperty,
    layout::{DisplayMode, LayoutDirection, Length},
};
use fret_loader::{OP_LOAD_PSEUDO_STATE, OP_LOAD_TOKEN, schema::BuiltinProp};

use crate::{UiValue, motion::Effects, patch::configuration::DragConfig};

use super::super::{
    Binding, BundleError, DataStore, FretBundle, LiveBinding, MountLimitResource, MountedBundle,
    Retained,
    dirty::{Features, Invalidation},
    inspection::{
        ControlProperty, PropertySample, PublishedReads, PublishedValue, ReadScratch, Samples,
        StyleOrigin,
    },
    material, motion, paint, rom, tree_error, typography, vm,
};
use super::{
    Cascade, Image, Inputs, LowerFaultKind, LowerFaults, PixelUnits, ProjectedBinding, Projection,
    PropKey, SkinCall, StagedEditorText, collect_skins,
    computed::{ComputedLengths, ComputedStyles},
    gates_pass, layout_direction,
    media::MediaProjection,
    owned, projected_pseudo, projected_pseudo_from,
    props::{
        authored_state, control_keyword_value, project_editor_config, property_key,
        property_matches, spacer_horizontal,
    },
    query_gates_pass, resolve_authored_pseudo,
    text_reveal::TextReveal,
    visual_state_bits,
};

// Keep explicit $env reads host-only, even inside the same Boolean expression.
struct ContrastInputs<'a, 'b> {
    inputs: &'a Inputs<'b>,
    contrast: bool,
}

impl vm::VmInputs for ContrastInputs<'_, '_> {
    fn keyed_entry(
        &self,
        table: crate::KeyedTableId,
        key: crate::store::keyed::KeyRef<'_>,
    ) -> Option<&UiValue> {
        self.inputs.keyed_entry(table, key)
    }

    fn watched_pseudo(&self, slot: u16, mask: u32, tree: &UiTree) -> Option<bool> {
        self.inputs.watched_pseudo(slot, mask, tree)
    }
    fn load(&self, source: vm::Source) -> Option<vm::InputValue<'_>> {
        if source.opcode == OP_LOAD_PSEUDO_STATE && source.a == 0 && source.b == 0 {
            return Some(vm::InputValue {
                ty: source.ty,
                value: vm::Input::Bits(self.contrast.into()),
            });
        }
        self.inputs.load(source)
    }

    fn source_fault(&self, source: vm::Source) -> Option<vm::VmFault> {
        self.inputs.source_fault(source)
    }
    fn record_field<'a>(&self, ty: u16, value: &'a UiValue, ordinal: usize) -> Option<&'a UiValue> {
        self.inputs.record_field(ty, value, ordinal)
    }
    fn viewport(&self) -> Option<fret_core::layout::ViewportMetrics> {
        self.inputs.viewport()
    }
    fn root_font_size(&self) -> Option<f32> {
        self.inputs.root_font_size()
    }
    fn density(&self) -> vm::UnitScale {
        self.inputs.density()
    }
    fn sandbox_limits(&self) -> Option<&crate::SandboxLimits> {
        self.inputs.sandbox_limits()
    }
    fn allow_mod_hdr_headroom(&self) -> bool {
        self.inputs.allow_mod_hdr_headroom()
    }
    fn localize(
        &self,
        request: vm::LocaleRequest<'_>,
        scratch: &mut vm::TextScratch<'_, '_>,
    ) -> Option<vm::Localized> {
        self.inputs.localize(request, scratch)
    }
}

// Deliberately exhaustive. Each new intrinsic must choose whether the App's
// value survives Mod overrides in a host or lexical high-contrast scope.
fn protected_in_high_contrast(prop: BuiltinProp) -> bool {
    use BuiltinProp::*;
    match prop {
        // Preserve the App foreground, backdrop, focus and validation cues as a unit.
        Bg | BgClip | BgImage | Outline | Opacity | Tint | Visible | Border | BorderStart
        | BorderEnd | BorderTop | BorderBottom | BorderWidth | BorderXWidth | BorderYWidth
        | BorderStartWidth | BorderEndWidth | BorderLeftWidth | BorderRightWidth
        | BorderTopWidth | BorderBottomWidth | BorderColor | BorderGradient | BorderStyle
        | BorderStartColor | BorderEndColor | BorderLeftColor | BorderRightColor
        | BorderTopColor | BorderBottomColor | Fill | StrokeWidth | FillRule | StrokeLinecap
        | StrokeLinejoin | FallbackColor => true,
        // Compositing can obscure the whole subtree, including inherited text.
        BackdropBlur | Mask | FilterBlur | DropShadow | BackdropSaturation | BoxShadow
        | ClipPath | BlendMode | Isolation | ColorMatrix | Filter => true,
        // Protect text ink, editor feedback and reveal limits, including pooled styles.
        Color
        | TextStyle
        | TextOutline
        | TextShadow
        | TextGradient
        | TextDecoration
        | TextDecorationStyle
        | TextDecorationColor
        | TextDecorationThickness
        | TextUnderlineOffset
        | TextRenderMode
        | TextBoxTrim
        | VisibleRatio
        | VisibleChars
        | VisibleCharsMode
        | TextEffect
        | CaretColor
        | SelectionColor
        | PlaceholderColor
        | MaxLines
        | Truncate => true,
        // Visibility and semantic state must remain under App control.
        Display | A11y | A11yLabel | A11yRole | A11yLive | A11yInvalid | A11yDescription
        | A11yKeyshortcuts | Role | HeadingLevel | TabIndex | LabelledBy | DescribedBy
        | Description | AriaLabel | AriaLabelledBy | AriaDescribedBy | AriaLabelledby
        | AriaDescribedby | AriaHidden | AriaInvalid | AriaBusy | AriaExpanded | AriaPressed
        | AriaRequired | AriaErrormessage | AriaKeyshortcuts | AriaValuetext | AriaValuenow
        | AriaValuemin | AriaValuemax | AriaLive | AriaOrientation | AriaSort | AriaCurrent
        | AriaRoledescription | Text | Value | Content | RichText | Rich | Label | Placeholder => {
            true
        }
        // Preserve readability, clipping and the geometry of protected text.
        HudScale | Overflow | OverflowX | OverflowY | Direction | Transform | X | Y | Rotate
        | RotateX | RotateY | SkewX | SkewY | Perspective | Scale | ScaleX | ScaleY | Pivot
        | OriginX | OriginY | MirrorRtl | FontFamily | FontSize | FontWeight | LineHeight
        | TextAlign | WritingMode | TextOrientation | FontStyle | FontNumeric | LetterSpacing
        | Lang | OverflowWrap | TypographyBoundary => true,
        // Layout, placement and scrolling retain their ordinary capability checks.
        W | H | Size | Min | Max | AspectRatio | ZIndex | SelfAlign | SelfAlignX | SelfAlignY
        | SelfCrossAlign | Anchor | OffsetX | OffsetY | GridCol | GridRow | ColSpan | RowSpan
        | Margin | MarginX | MarginY | MarginStart | MarginEnd | MarginTop | MarginBottom
        | Inset | InsetStart | InsetEnd | InsetTop | InsetBottom | Len | Overscroll
        | ScrollBounce | SplitScope | SafeArea | EnsureVisibleKey | Wrap | Align | AlignX
        | AlignY | Distribute | CrossStretch | Pad | PadX | PadY | PadStart | PadEnd | PadTop
        | PadBottom | Gap | GapX | GapY | RowGap | ColumnGap | Dir | Axis | Reverse | Cols
        | Rows | Dense | FitTolerance | MinLines => false,
        PixelSnap | Radius | CornerSmoothing | RadiusTopStart | RadiusTopEnd
        | RadiusBottomStart | RadiusBottomEnd | Fit | Sampling | Src | Image | Icon | Path
        | ViewBox | Texture | FallbackTexture | Uv | NineSlice | InsetScale | NineSliceX
        | NineSliceY | OmitCenter | RadialFill | RadialStartAngle | RadialClockwise
        | StretchShrink => false,
        // Controller, input and identity properties are governed by their own contracts.
        Skin
        | Focusable
        | FocusMode
        | Autofocus
        | StopPropagation
        | Disabled
        | ReadOnly
        | Readonly
        | Key
        | ItemKey
        | TestId
        | InspectorRow
        | Open
        | Selected
        | Checked
        | Closable
        | Dirty
        | Expanded
        | Layer
        | DismissOnEscape
        | DismissOnBackdrop
        | DismissOnBlur
        | DismissOnWheel
        | SafeCorridor
        | Draggable
        | DragKind
        | DragHandle
        | DragEffect
        | DragPreview
        | DropKinds
        | DropZones
        | DropAllowUiDescendant
        | Selectable
        | Interactive
        | Id
        | Hit
        | HitSlop
        | ForwardFocus
        | ClearText
        | TouchAction
        | Cursor => false,
    }
}

fn host_contrast(input: &Inputs<'_>, tree: &UiTree, node: NodeId) -> bool {
    tree.theme_high_contrast(node)
        || input
            .mount
            .host
            .environment
            .is_some_and(|env| env.high_contrast)
}

fn contrast_guard(
    input: &Inputs<'_>,
    dag: u32,
    node: NodeId,
    tree: &mut vm::Scratch<'_>,
) -> vm::VmResult<Option<bool>> {
    let inputs = ContrastInputs {
        inputs: input,
        contrast: tree.tree().theme_high_contrast(node),
    };
    vm::evaluate_in_with(input.image().0, dag, &inputs, tree, |result, _| {
        result.value().as_bool()
    })
}

impl Retained {
    // A deferred or hidden node has no first cascade to consume the seed.
    // Never clear real typography on a hidden survivor or a reset session.
    fn discard_spawn_seed(&mut self, tree: &mut UiTree) {
        self.features.take_seeded_style();
        if self.features.has(Features::SEEDED_FOREGROUND) {
            tree.project_node_typography(self.node, Default::default(), Default::default());
            self.features.set_published(0);
        }
    }

    pub(in crate::runtime::mount) fn has_lexical_style(&self) -> bool {
        self.theme_scope.is_some() || self.has_hud_scale()
    }
    pub(in crate::runtime::mount) fn has_hud_scale(&self) -> bool {
        self.features.has(Features::HUD_SCALE)
    }
}

fn style_gates_pass(
    prop: &super::super::Property,
    input: Inputs<'_>,
    node: NodeId,
    tree: &mut vm::Scratch<'_>,
    matched: Option<bool>,
) -> vm::VmResult<bool> {
    let guards = &prop.guards;
    // Before scopes are installed a plain guard may precede the deferred
    // container predicate. Let the definition pass evaluate it once.
    if matched.is_none() && !guards.is_empty() && input.container.contains(&None) {
        let missing =
            u8::from(input.container[0].is_none()) | (u8::from(input.container[1].is_none()) << 1);
        if guards.iter().any(|gate| {
            super::super::queries::container_axes(input.image.bundle, gate.dag) & missing != 0
        }) {
            return Ok(false);
        }
    }
    if input
        .pseudo
        .state
        .contains(fret_core::PseudoState::DISABLED)
        && guards.iter().any(|g| g.auto_disabled_gate)
    {
        return Ok(false);
    }
    let contrast = &input.image.pools.contrast_guards;
    if guards.is_empty()
        || contrast.is_empty()
        || !guards.iter().any(|guard| contrast.contains(&guard.dag))
    {
        return query_gates_pass(guards, input, tree, matched);
    }
    if let Some(tree) = tree.live() {
        tree.watch_theme_contrast(node, super::pools::Pools::theme_geometry(prop.binding.key));
    }
    for guard in guards {
        let passed = if contrast.contains(&guard.dag) {
            let mut current = input;
            current.instance = Some(guard.instance);
            contrast_guard(&current, guard.dag, node, tree)? == Some(guard.sense)
        } else {
            query_gates_pass(std::slice::from_ref(guard), input, tree, matched)?
        };
        if !passed {
            return Ok(false);
        }
    }
    Ok(true)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Refresh<'a> {
    // Full publication can replace static declarations on retained nodes. Only
    // an incremental frame may patch the dynamic slots in isolation.
    Full,
    Stage,
    Frame,
    Bindings,
    Scroll,
    Streaming(&'a [Option<usize>]),
}

fn resolve_visual_source(
    instances: &super::super::Slots<super::super::Instance>,
    tree: &UiTree,
    reader: NodeId,
    source: &mut super::VisualSource,
) -> Option<NodeId> {
    let target = std::iter::successors(instances.get(source.instance), |frame| {
        instances.get(frame.lexical_parent?)
    })
    .find_map(|frame| frame.handles.get(&source.target).map(|&(_, node)| node))
    .filter(|&id| id != reader && tree.kind(id).is_some());
    source.editor = target
        .filter(|_| source.borrows_editor())
        .and_then(|id| unique_editor(tree, id));
    target
}

fn unique_editor(tree: &UiTree, target: NodeId) -> Option<NodeId> {
    if tree.text_edit(target).is_some() {
        return None;
    }
    let mut editor = None;
    let mut pending = smallvec::SmallVec::<[NodeId; 8]>::from_slice(tree.children(target));
    while let Some(child) = pending.pop() {
        if tree
            .text_edit(child)
            .is_some_and(|edit| edit.config().is_some())
        {
            if editor.replace(child).is_some() {
                return None;
            }
        } else {
            pending.extend_from_slice(tree.children(child));
        }
    }
    editor
}

impl MountedBundle {
    pub(in crate::runtime::mount) fn style_image(&self) -> Image<'_> {
        Image {
            bundle: &self.bundle.program,
            rom: &self.bundle.rom,
            pools: &self.bundle.pools,
        }
    }

    pub(in crate::runtime::mount) fn scoped_handle(
        &self,
        instance: usize,
        hash: u64,
    ) -> Option<NodeId> {
        std::iter::successors(self.bundle.instances.get(instance), |frame| {
            self.bundle.instances.get(frame.lexical_parent?)
        })
        .find_map(|frame| frame.handles.get(&hash).map(|&(_, node)| node))
    }

    pub(in crate::runtime::mount) fn refresh_globals(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        initial: bool,
    ) -> bool {
        let mut changed = false;
        let rom = std::sync::Arc::clone(&self.bundle.rom);
        for &id in &rom.globals {
            let owner = &rom.owners[&id];
            let declaration = &owner.records[0];
            if !matches!(declaration.tag, rom::STATE | rom::COMPUTED)
                || (!initial && declaration.tag == rom::STATE)
            {
                continue;
            }
            for binding in owner.refs(declaration) {
                if let Some(slot) = binding.slot
                    && (declaration.tag != rom::STATE || !self.bundle.globals.contains_key(&slot))
                {
                    if declaration.tag == rom::STATE {
                        let inputs = Inputs::app(self, store, None, None, Some(tree));
                        let value =
                            owned(&self.bundle.program, binding, &inputs, tree).unwrap_or_default();
                        self.bundle.globals.insert(slot, value);
                    } else {
                        changed |= self.global_sample(slot, binding.dag, tree, store);
                    }
                }
            }
        }
        changed
    }

    pub(in crate::runtime::mount) fn refresh(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<(), BundleError> {
        self.refresh_candidate(tree, store, false)
    }

    pub(in crate::runtime::mount) fn refresh_candidate(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        defer_display: bool,
    ) -> Result<(), BundleError> {
        let refresh = if defer_display {
            Refresh::Stage
        } else {
            Refresh::Full
        };
        let values_changed = self.refresh_values(tree, store)?;
        let lexical_changed = self.publish_projection(tree, store, None, refresh)?;
        self.refresh_event_inputs();
        // Before subscriptions exist, publication can feed lexical inputs back
        // into arguments, live bindings and direct style readers. A forward
        // selector can also observe a later sibling (including editor flags).
        if self.bundle.lifecycle.invalidation.is_some()
            || !self
                .bundle
                .instances
                .iter()
                .any(|frame| !frame.actuals.is_empty() || !frame.live_bindings.is_empty())
        {
            return Ok(());
        }
        if lexical_changed || self.has_pending_selector_changes(tree) {
            // Direct readers need the published inputs even when no slot changes.
            self.refresh_values(tree, store)?;
            self.publish_projection(tree, store, None, refresh)?;
            self.refresh_event_inputs();
        } else if values_changed && self.settle_values(tree, store)? {
            self.publish_projection(tree, store, None, refresh)?;
            self.refresh_event_inputs();
        }
        Ok(())
    }

    fn settle_values(&mut self, tree: &mut UiTree, store: &DataStore) -> Result<bool, BundleError> {
        if self.bundle.port_schedule.is_empty() {
            return self.refresh_values(tree, store);
        }
        // Replay linked arguments in dependency order, comparing slots in place,
        // including outputs that bypass ordinary actuals. Do not short-circuit
        // on the first change: later steps can depend on the new value.
        let mut changed = self.refresh_globals(tree, store, false);
        for step in self.value_steps() {
            if step.target.0.is_some() {
                changed |= step.refresh(self, store, tree);
            }
        }
        Ok(changed)
    }

    // A true result requests a settlement check during cold/staged publication.
    pub(in crate::runtime::mount) fn refresh_values(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<bool, BundleError> {
        let mut changed = self.refresh_globals(tree, store, false);
        if self.bundle.port_schedule.is_empty() {
            for index in 0..self.bundle.instances.len() {
                if self.bundle.instances.get(index).is_some()
                    && !self.bundle.parked_frames.contains(&index)
                {
                    changed |= self.refresh_instance(index, store, tree)?;
                }
            }
        } else {
            self.refresh_linked_outputs(tree, store);
            // The bulk port evaluator does not report individual changes.
            changed = true;
        }
        Ok(changed)
    }

    pub(in crate::runtime::mount) fn publish_nodes(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<(), BundleError> {
        self.publish_projection(tree, store, None, Refresh::Full)?;
        self.refresh_event_inputs();
        Ok(())
    }

    pub(in crate::runtime::mount) fn publish_streaming_nodes(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        previous: &[Option<usize>],
    ) -> Result<(), BundleError> {
        self.publish_projection(tree, store, None, Refresh::Streaming(previous))?;
        self.refresh_event_inputs();
        Ok(())
    }

    pub(in crate::runtime::mount) fn prepare_presentation_node(
        &self,
        index: usize,
        image: Image<'_>,
        tree: &UiTree,
        store: &DataStore,
        scratch: &mut fret_core::runtime::FrameScratchBytes,
    ) -> Result<PreparedNode, BundleError> {
        let node = &self.bundle.nodes[index];
        let mut reads = ReadScratch::default();
        let capture = self.host.inputs.capture_properties
            || self
                .bundle
                .lifecycle
                .tables
                .inspected_node
                .is_some_and(|id| id.node() == node.node && id.is_live_in(tree));
        let mut projection = Projection::new(
            node,
            self,
            tree,
            capture.then(Vec::new),
            None,
            &mut reads,
            Mode::Project(None),
        );
        projection.staged_text = Some(None);
        scratch.reset_frame();
        let mut staging = vm::Scratch::Detached(tree, scratch);
        let visible = self.project_node(
            index,
            store,
            &mut staging,
            &mut [],
            &mut projection,
            NodePass {
                present: true,
                preview: false,
                image,
                scroll_values: None,
            },
        )?;
        if visible != node.visible {
            return Err(rom::INVALID.into());
        }
        projection.complete_style(matches!(node.defaults.kind, NodeKind::Text(_)));
        let gradient = projection.complete_motion(node)?;
        Ok(PreparedNode {
            faults: projection.faults,
            index,
            style: projection.style,
            density: projection.units.density,
            computed: (!projection.computed.is_empty()).then(|| Box::new(projection.computed)),
            typography: projection.typography,
            app_foreground: projection.app_foreground,
            text: projection.staged_text.flatten(),
            properties: projection.properties.unwrap_or_default().into(),
            gradient,
            transform: projection.transform,
            motion: (!projection.motion.is_empty()).then(|| Box::new(projection.motion)),
            origin: projection.origin,
            max_lines: projection.max_lines,
            truncate: projection.truncate,
            text_reveal: projection.text_reveal,
            media: (!projection.media.is_empty()).then(|| Box::new(projection.media)),
            cursor_asset: projection.cursor_asset,
            split: projection.split,
            scroll_bounce: projection.scroll_bounce,
            typography_reset: projection.typography_reset,
        })
    }

    pub(in crate::runtime::mount) fn publish_presentation_nodes(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        nodes: Vec<PreparedNode>,
        preserve_entrances: bool,
    ) -> Result<(), BundleError> {
        use std::sync::Arc;
        let mut plans = rustc_hash::FxHashMap::default();
        self.scratch.last_flush_nodes = nodes.len();
        for PreparedNode {
            faults,
            index,
            style,
            density,
            computed,
            mut typography,
            app_foreground,
            text,
            properties,
            gradient,
            transform,
            motion,
            origin,
            max_lines,
            truncate,
            text_reveal,
            media,
            cursor_asset,
            split,
            scroll_bounce,
            typography_reset,
        } in nodes
        {
            let node = &self.bundle.nodes[index];
            if let Some(old) = &node.initial {
                // Pin the old allocation until all its occupants have been rebound.
                let (_, replacement) = plans.entry(Arc::as_ptr(old)).or_insert_with(|| {
                    let replacement = old.relink(self, &node.tag);
                    if let Some(plan) = &replacement {
                        plan.prepare(self, index, tree, store);
                    }
                    (Arc::clone(old), replacement)
                });
                let node = &mut self.bundle.nodes[index];
                if let Some(plan) = replacement {
                    node.initial = Some(Arc::clone(plan));
                } else {
                    node.detach_properties();
                }
            }
            let node = &mut self.bundle.nodes[index];
            let id = node.node;
            node.direct = super::DirectPlan::link(&self.bundle.program, node.props());
            self.host.lower_faults.append(faults);
            self.bundle
                .lifecycle
                .tables
                .publish_scroll_bounce(tree, id, scroll_bounce);
            let split_lead = style.w == Some(fret_core::layout::AxisSizing::SplitLead);
            let motion_active = motion.is_some() || node.motion.is_some();
            let motion = motion_active.then(|| motion.map(|boxed| *boxed).unwrap_or_default());
            if let Some(motion) = &motion {
                motion.publish_flip(tree, id, node.motion.as_deref());
                let empty = Effects::default();
                let old = node
                    .motion
                    .as_deref()
                    .map_or(&empty, |motion| &motion.effects);
                motion.effects.remove_replaced_animations(
                    tree,
                    id,
                    old,
                    origin,
                    preserve_entrances,
                );
                motion.effects.set_transitions(tree, id, old);
            }
            let computed = computed.map(|boxed| *boxed).unwrap_or_default();
            if node.host_slot.is_some() {
                let resolved =
                    computed.resolve_style(style, density, id, &mut self.host.lower_faults);
                if node.host_slot_style.as_deref() != Some(&resolved) {
                    tree.node_mut(id)
                        .map_err(tree_error)?
                        .set_style(resolved.clone())
                        .map_err(tree_error)?;
                    node.host_slot_style = Some(Box::new(resolved));
                }
                self.bundle.lifecycle.tables.computed_styles.remove(&id);
            } else {
                let authored_display = style.display_mode;
                computed.publish(
                    style,
                    density,
                    &mut tree.node_mut(id).map_err(tree_error)?,
                    &mut self.bundle.lifecycle.tables.computed_styles,
                    &mut self.host.lower_faults,
                )?;
                // Plain layout ancestors can gate a controller's exported descendants.
                if node
                    .authored_display
                    .is_some_and(|old| old != authored_display)
                {
                    self.bundle
                        .lifecycle
                        .control_changes
                        .pending()
                        .record_property_change(id);
                }
                node.authored_display = Some(authored_display);
            }
            if node.transform || transform.is_some() {
                tree.node_mut(id)
                    .map_err(tree_error)?
                    .set_transform(transform.unwrap_or_default())
                    .map_err(tree_error)?;
            }
            node.transform = transform.is_some();
            node.gradient = gradient;
            typography.publish_names(tree);
            node.features.set_published(published_features(
                split.is_some() || split_lead,
                &typography,
                typography_reset,
                max_lines.is_some() || truncate != fret_core::text::TextOverflow::Clip,
            ));
            tree.set_split_scope(id, split).map_err(tree_error)?;
            tree.set_split_lead(id, split_lead).map_err(tree_error)?;
            tree.set_node_typography_reset(id, typography_reset);
            tree.project_node_typography(id, typography.metrics, typography.overrides);
            tree.set_app_foreground_baseline(id, app_foreground);
            typography.publish_paints(tree, id);
            if let Some(text) = text {
                let value: &str = match &text {
                    StagedEditorText::Public(value) => value,
                    StagedEditorText::Secret(value) => value,
                };
                if let Some(origin) = store.mounted_text_origin(tree, id) {
                    tree.apply_bound_editor_text(id, value, origin);
                    node.projected_text_hash = None;
                } else if matches!(text, StagedEditorText::Secret(_))
                    || tree.text_edit(id).is_some()
                {
                    let (hash, changed) = paint::secret_editor_text_changed(
                        tree,
                        id,
                        value,
                        node.projected_text_hash,
                    );
                    if !changed || paint::set_secret_editor_text(tree, id, value)? {
                        node.projected_text_hash = Some(hash);
                    } else {
                        self.scratch.staged_text_hashes.push((id, hash));
                    }
                } else {
                    let reference = fret_core::runtime::StrRef::from_rom(0, value.len() as u32)
                        .ok_or(rom::INVALID)?;
                    tree.set_node_text_from_str_ref(id, value.as_bytes(), reference);
                    node.projected_text_hash =
                        (!node.is_display_site()).then(|| paint::text_content_hash(value));
                }
            }
            if max_lines.is_some() || truncate != fret_core::text::TextOverflow::Clip {
                tree.set_node_text_leaf_options(
                    id,
                    fret_core::runtime::TextLeafPayload::default().with(|payload| {
                        payload.max_lines = max_lines;
                        payload.truncate = truncate != fret_core::text::TextOverflow::Clip;
                        payload.text_overflow = truncate;
                    }),
                );
            } else {
                tree.clear_node_text_leaf_options(id);
            }
            node.text_reveal_mask = text_reveal.publish(tree, id, node.text_reveal_mask)?;
            let textures = media
                .as_ref()
                .map_or_else(Default::default, |media| media.texture_samples());
            let icon = media.as_ref().and_then(|media| media.icon_sample());
            node.media_mask = match media {
                Some(media) => media.publish(tree, id, node.media_mask)?,
                None if node.media_mask != 0 => {
                    MediaProjection::new(&NodeKind::Box).publish(tree, id, node.media_mask)?
                }
                None => 0,
            };
            if let Some(digest) = cursor_asset {
                self.bundle.lifecycle.tables.node_cursors.insert(id, digest);
            } else {
                self.bundle.lifecycle.tables.node_cursors.remove(&id);
            }
            if let Some(motion) = motion {
                let empty = Effects::default();
                let old = node
                    .motion
                    .as_deref()
                    .map_or(&empty, |motion| &motion.effects);
                motion.effects.apply_exit_animations(tree, id, old);
                let deferred = tree.layer_placement(id).is_none() && tree.portal_host(id).is_some();
                motion.effects.play_animations(
                    tree,
                    id,
                    Some(old),
                    deferred,
                    origin,
                    preserve_entrances,
                );
                settle_motion(
                    node,
                    &mut self.bundle.lifecycle.structure.may_have_motion,
                    motion,
                    &mut self.host.motion_faults,
                    &mut self.scratch.motion_scratch,
                );
            }
            if properties.len() != 0 || self.bundle.lifecycle.tables.properties.contains_key(&id) {
                let previous = self
                    .bundle
                    .lifecycle
                    .tables
                    .properties
                    .remove(&id)
                    .unwrap_or_default();
                if self.host.inputs.capture_properties && !previous.active_values_match(&properties)
                {
                    self.bundle
                        .lifecycle
                        .control_changes
                        .pending()
                        .record_property_change(id);
                }
                if properties.len() != 0 {
                    self.bundle
                        .lifecycle
                        .tables
                        .properties
                        .insert(id, properties);
                }
            }
            if !textures.is_empty() || !self.bundle.lifecycle.tables.published_textures.is_empty() {
                self.publish_texture_sample(index, tree, store, textures);
            }
            if icon.is_some() || !self.bundle.lifecycle.tables.published_icons.is_empty() {
                self.publish_icon_sample(index, tree, icon);
            }
        }
        Ok(())
    }

    pub(in crate::runtime::mount) fn recycled_editor_text(
        &self,
        index: usize,
        tree: &UiTree,
        store: &DataStore,
        scratch: &mut fret_core::runtime::FrameScratchBytes,
    ) -> Result<StagedEditorText, BundleError> {
        let node = &self.bundle.nodes[index];
        let mut reads = ReadScratch::default();
        let mut projection = Projection::new(
            node,
            self,
            tree,
            None,
            None,
            &mut reads,
            Mode::Project(None),
        );
        projection.staged_text = Some(None);
        scratch.reset_frame();
        self.project_node(
            index,
            store,
            &mut vm::Scratch::Detached(tree, scratch),
            &mut [],
            &mut projection,
            NodePass {
                present: node.visible,
                preview: false,
                image: self.style_image(),
                scroll_values: None,
            },
        )?;
        Ok(projection.staged_text.flatten().unwrap_or_default())
    }

    pub(in crate::runtime::mount) fn sync_visual_links(&mut self, tree: &mut UiTree) -> bool {
        let mut has_icons = false;
        // Resolve a single nested editor at structural binding time. A group keeps its
        // own focus-within state and only borrows the editor's visual field flags.
        let instances = &self.bundle.instances;
        for node in self.bundle.nodes.iter_mut() {
            if tree.kind(node.node).is_none() {
                continue;
            }
            has_icons |= node.tag == "icon";
            let mut target = None;
            let mut mask = 0u16;
            for source in &mut node.visual_sources {
                let Some(id) = resolve_visual_source(instances, tree, node.node, source) else {
                    continue;
                };
                match target {
                    None => {
                        target = Some(id);
                        mask |= source.mask;
                    }
                    Some(existing) if existing == id => mask |= source.mask,
                    Some(_) => {}
                }
            }
            let states = visual_state_bits(mask);
            if let Some(source) = target.filter(|_| !states.is_empty()) {
                tree.bind_visual_state(source, node.node, states);
            } else {
                tree.unbind_visual_state(node.node);
            }
        }
        has_icons
    }

    pub(in crate::runtime::mount) fn refresh_dirty(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), BundleError> {
        self.refresh_dirty_projection(tree, store, Refresh::Frame)
    }

    pub(in crate::runtime::mount) fn refresh_resumed_nodes(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), BundleError> {
        self.refresh_dirty_projection(tree, store, Refresh::Bindings)
    }

    pub(in crate::runtime::mount) fn refresh_transition_node(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        index: usize,
    ) -> Result<(), BundleError> {
        let mut usage = std::mem::take(&mut self.host.mod_frame_usage);
        let mut computed = std::mem::take(&mut self.bundle.lifecycle.tables.computed_styles);
        let mut reads = std::mem::take(&mut self.bundle.lifecycle.tables.read_scratch);
        let result = self.refresh_one_node(
            index,
            tree,
            store,
            (&mut usage, &mut computed, &mut reads),
            Refresh::Bindings,
        );
        self.host.mod_frame_usage = usage;
        self.bundle.lifecycle.tables.computed_styles = computed;
        self.bundle.lifecycle.tables.read_scratch = reads;
        result
    }

    fn refresh_dirty_projection(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        refresh: Refresh<'_>,
    ) -> Result<(), BundleError> {
        let Some(mut dirty) = self.bundle.lifecycle.invalidation.take() else {
            self.refresh_values(tree, store)?;
            self.publish_computed_readbacks(store, true);
            if refresh == Refresh::Frame {
                self.update_choreography(tree, store, None)?;
                self.publish_nodes(tree, store)?;
                self.sync_dynamic_textures(tree, store);
                return Ok(());
            }
            self.publish_projection(tree, store, None, refresh)?;
            self.sync_dynamic_textures(tree, store);
            self.refresh_event_inputs();
            return Ok(());
        };
        let nodes = &self.bundle.lifecycle.control_changes;
        self.bundle
            .lifecycle
            .tables
            .frozen_bindings
            .retain(|&node| {
                if tree.is_exiting_snapshot(node) {
                    true
                } else {
                    if let Some(index) = nodes.node_index(node) {
                        dirty.mark_node(index);
                    }
                    false
                }
            });
        if let Some(owner) = self.binding_owner()
            && let Some(changes) = store.mount_changes_mut(owner)
            && !changes.resumed_bindings.is_empty()
        {
            for node in std::mem::take(&mut changes.resumed_bindings) {
                let Some(index) = self.node_index(node) else {
                    continue;
                };
                dirty.mark_node(index);
                self.mark_descendants(tree, node, &mut dirty);
            }
        }
        // A constant override has no preference DAG of its own. Invalidate only
        // matched parts when host preferences change, even for such overrides.
        if !self.host.mods.is_empty() && dirty.environment_changed(self, tree, store) {
            for layer in self.host.mods.iter().filter(|layer| layer.active) {
                for &node in layer.node_usage.keys() {
                    if let Some(index) = self.node_index(node) {
                        dirty.mark_node(index);
                    }
                }
            }
        }
        dirty.relink_mods(self, tree, store);
        dirty.collect(self, store, tree);
        self.bundle
            .lifecycle
            .queries
            .collect_matches(tree, &mut dirty);
        dirty.update_values(self, store, tree);
        let result = (|| {
            if refresh == Refresh::Frame {
                self.update_choreography(tree, store, None)?;
            }
            dirty.collect_pseudo(self, tree);
            self.publish_projection(tree, store, Some(&mut dirty), refresh)?;
            self.sync_dynamic_textures(tree, store);
            if refresh == Refresh::Frame {
                dirty.collect_query_definitions(&mut self.bundle.lifecycle.queries);
                self.refresh_query_scopes(tree, store, Some(&mut dirty))?;
                self.sync_dynamic_textures(tree, store);
            }
            Ok(())
        })();
        if result.is_ok() {
            self.scratch.updating_environment = false;
        }
        self.bundle.lifecycle.invalidation = Some(dirty);
        if result.is_ok() {
            self.publish_computed_readbacks(store, false);
        }
        result
    }

    /// Publishes paint projections after the host settles scroll geometry.
    #[doc(hidden)]
    pub fn flush_scroll_progress(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<(), crate::BlueprintError> {
        if !self.bundle.lifecycle.scroll_queries.needs_sync(tree) {
            return Ok(());
        }
        self.check_owner_identity(tree, store)
            .map_err(|error| crate::BlueprintError::new(Default::default(), error.to_string()))?;
        self.publish_scroll_progress(tree, store)
            .map_err(|error| crate::BlueprintError::new(Default::default(), error.to_string()))
    }

    pub(in crate::runtime::mount) fn publish_scroll_progress(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<(), BundleError> {
        if !self.bundle.lifecycle.scroll_queries.needs_sync(tree) {
            return Ok(());
        }
        self.bundle.lifecycle.scroll_queries.collect(tree);
        let mut pending = std::mem::take(&mut self.bundle.lifecycle.scroll_queries.pending);
        if pending.is_empty() {
            self.bundle.lifecycle.scroll_queries.pending = pending;
            return Ok(());
        }
        let mut usage = std::mem::take(&mut self.host.mod_frame_usage);
        let mut computed = std::mem::take(&mut self.bundle.lifecycle.tables.computed_styles);
        let mut reads = std::mem::take(&mut self.bundle.lifecycle.tables.read_scratch);
        pending.sort_unstable();
        pending.dedup();
        let mut dirty = self.bundle.lifecycle.invalidation.take();
        let result = pending.iter().try_for_each(|&index| {
            self.scratch.last_flush_nodes += 1;
            // Cached samples contain values but no key dependencies. Re-read
            // all bindings on keyed nodes to replace the entire watch set.
            let capture = dirty.as_mut().and_then(|d| d.node_capture(self, index));
            self.refresh_one_node(
                index,
                tree,
                store,
                (&mut usage, &mut computed, &mut reads),
                if capture.is_some() {
                    Refresh::Bindings
                } else {
                    Refresh::Scroll
                },
            )
        });
        self.bundle.lifecycle.invalidation = dirty;
        if result.is_ok() {
            pending.clear();
        }
        self.bundle.lifecycle.scroll_queries.pending = pending;
        self.host.mod_frame_usage = usage;
        self.bundle.lifecycle.tables.computed_styles = computed;
        self.bundle.lifecycle.tables.read_scratch = reads;
        result
    }

    fn publish_projection(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        dirty: Option<&mut Invalidation>,
        refresh: Refresh<'_>,
    ) -> Result<bool, BundleError> {
        let mut usage = std::mem::take(&mut self.host.mod_frame_usage);
        let mut computed = std::mem::take(&mut self.bundle.lifecycle.tables.computed_styles);
        let mut reads = std::mem::take(&mut self.bundle.lifecycle.tables.read_scratch);
        let result = self.refresh_nodes(
            tree,
            store,
            (&mut usage, &mut computed, &mut reads),
            dirty,
            refresh,
        );
        self.scratch.closing_layers.clear();
        self.host.mod_frame_usage = usage;
        self.bundle.lifecycle.tables.computed_styles = computed;
        self.bundle.lifecycle.tables.read_scratch = reads;
        let changed = result?;
        self.refresh_scroll_reveals(tree, store);
        if !self.bundle.lifecycle.tables.pseudo_previews.is_empty() {
            self.refresh_pseudo_preview(tree, store)?;
        }
        Ok(changed)
    }

    fn mark_descendants(&self, tree: &UiTree, root: NodeId, dirty: &mut Invalidation) {
        let mut stack = smallvec::SmallVec::<[_; 16]>::new();
        stack.extend_from_slice(tree.children(root));
        while let Some(child) = stack.pop() {
            if let Some(index) = self.node_index(child) {
                dirty.mark_node(index);
                stack.extend_from_slice(tree.children(child));
            }
        }
    }

    fn refresh_nodes(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        (usage, computed, reads): (&mut [ModFrameUsage], &mut ComputedStyles, &mut ReadScratch),
        mut dirty: Option<&mut Invalidation>,
        refresh: Refresh<'_>,
    ) -> Result<bool, BundleError> {
        #[cfg(test)]
        if matches!(refresh, Refresh::Full | Refresh::Stage) {
            self.scratch.full_projections += 1;
        }
        self.prune_mod_usage(tree);
        let settling = dirty.is_none()
            && matches!(refresh, Refresh::Full | Refresh::Stage)
            && self.bundle.lifecycle.invalidation.is_none();
        let deferred = (refresh == Refresh::Stage).then(|| self.deferred_subtrees(tree));
        let mut editor_groups = smallvec::SmallVec::<[usize; 2]>::new();
        let mut projected_inputs = false;
        let mut next = 0;
        self.scratch.last_flush_nodes = 0;
        #[cfg(test)]
        {
            self.scratch.direct_nodes = 0;
        }
        self.host.motion_faults = [0; 2];
        while let Some(index) = match &mut dirty {
            Some(dirty) => dirty.next_node(next),
            None => (next..self.bundle.nodes.len())
                .find(|&index| self.bundle.nodes.get(index).is_some()),
        } {
            next = index + 1;
            let previous = &self.bundle.nodes[index];
            if !self.bundle.parked_frames.is_empty()
                && self.bundle.parked_frames.contains(&previous.instance)
            {
                self.bundle.nodes[index].discard_spawn_seed(tree);
                continue;
            }
            // The reverse walk predates parent publication. Recheck the skin
            // against inherited disabled/read-only state before skipping it.
            if deferred.as_ref().is_some_and(|nodes| nodes[index])
                && let Some(plan) = self
                    .initial_plan(index, tree)
                    .filter(|plan| plan.deferrable)
            {
                let id = previous.node;
                // Keep availability observable, leaving authored_display unset
                // for deferred property reads until the live pass.
                if plan.decorative {
                    tree.set_aria_hidden(id, true);
                }
                self.bundle.nodes[index].visible =
                    previous.parent.is_none_or(|p| self.bundle.nodes[p].visible);
                self.bundle.nodes[index].discard_spawn_seed(tree);
                self.record_control_node(id, index, true);
                continue;
            }
            self.scratch.last_flush_nodes += 1;
            let (visible, context) = (previous.visible, previous.theme_context);
            let previous_scale = previous.effective_hud_scale;
            let was_contents = previous.authored_display == Some(DisplayMode::Contents);
            let previous_direction = tree.authored_layout_direction(previous.node);
            let exiting =
                previous.features.has(Features::PORTAL) && tree.is_exiting_snapshot(previous.node);
            {
                let _capture = dirty.as_mut().and_then(|d| d.node_capture(self, index));
                self.refresh_one_node(index, tree, store, (usage, computed, reads), refresh)?;
            }
            if settling && !projected_inputs {
                let node = &self.bundle.nodes[index];
                projected_inputs = node.theme_context != context
                    || node.effective_hud_scale != previous_scale
                    || tree.authored_layout_direction(node.node) != previous_direction;
            }
            if let Some(dirty) = &mut dirty {
                let node = &self.bundle.nodes[index];
                dirty.mark_effects(node, index);
                if node.visible != visible || exiting && !tree.is_exiting_snapshot(node.node) {
                    self.mark_descendants(tree, node.node, dirty);
                }
                if node.exiting {
                    dirty.mark_node(index);
                }
                if node.effective_hud_scale != previous_scale {
                    dirty.scale_changed(index);
                }
                if node.theme_context != context {
                    dirty.theme_changed(index);
                }
                if tree.authored_layout_direction(node.node) != previous_direction {
                    dirty.direction_changed(tree, node.node);
                }
                let updated = node.node;
                dirty.spacer_parent_changed(
                    tree,
                    updated,
                    was_contents != (node.authored_display == Some(DisplayMode::Contents)),
                );
                dirty.collect_pseudo(self, tree);
                dirty.update_values(self, store, tree);
                for reader in dirty.take_editor_readers(updated, index) {
                    let capture = dirty.node_capture(self, reader);
                    let result = self.refresh_one_node(
                        reader,
                        tree,
                        store,
                        (usage, computed, reads),
                        refresh,
                    );
                    drop(capture);
                    result?;
                    self.scratch.last_flush_nodes += 1;
                    dirty.mark_effects(&self.bundle.nodes[reader], reader);
                }
            } else if self.bundle.nodes[index]
                .visual_sources
                .iter()
                .any(|source| source.borrows_editor())
            {
                editor_groups.push(index);
            }
        }
        // Cold and full projections precede invalidation binding. Wait for
        // later siblings to publish their editor configs before sampling them.
        for index in editor_groups {
            let mut changed = false;
            let node = &mut self.bundle.nodes[index];
            for source in &mut node.visual_sources {
                if source.borrows_editor() {
                    let old = source.editor;
                    resolve_visual_source(&self.bundle.instances, tree, node.node, source);
                    changed |= old != source.editor;
                }
            }
            if changed {
                self.refresh_one_node(
                    index,
                    tree,
                    store,
                    (usage, computed, reads),
                    Refresh::Bindings,
                )?;
                self.scratch.last_flush_nodes += 1;
            }
        }
        for layer in self.host.mods.iter_mut().filter(|layer| layer.active) {
            let sample = *layer.usage.get_or_insert_with(|| {
                let mut sample = ModFrameUsage::default();
                sample.resources.font_atlas_bytes = u64::from(layer.summary.font_atlas_bytes);
                sample.resources.texture_atlas_bytes = u64::from(layer.summary.texture_atlas_bytes);
                for &node in layer.node_usage.values() {
                    charge(&mut sample, node);
                }
                sample
            });
            tree.record_mod_runtime_usage(layer.id, sample);
        }
        Ok(projected_inputs)
    }

    fn prune_mod_usage(&mut self, tree: &UiTree) {
        if self.host.mods.is_empty() {
            self.host.mod_removals = None;
            return;
        }
        let cursor = self
            .host
            .mod_removals
            .get_or_insert_with(|| tree.removal_cursor());
        match tree.drain_removals(cursor) {
            Ok(removed) => {
                for node in removed {
                    for layer in &mut self.host.mods {
                        if layer.node_usage.remove(&node).is_some() {
                            layer.usage = None;
                        }
                    }
                }
            }
            Err(_) => {
                for layer in &mut self.host.mods {
                    layer
                        .node_usage
                        .retain(|&node, _| tree.kind(node).is_some());
                    layer.usage = None;
                }
            }
        }
    }

    fn publish_mod_node_usage(&mut self, node: NodeId, usage: &[ModFrameUsage]) {
        if self.host.mods.is_empty() {
            return;
        }
        let parts = self.node_index(node).map(|i| &self.bundle.nodes[i].parts);
        for (layer, &sample) in self.host.mods.iter_mut().zip(usage) {
            // Keep zero-cost matches in the sparse index for preference changes.
            let matched = layer.active
                && parts.is_some_and(|parts| {
                    layer
                        .overrides
                        .iter()
                        .any(|entry| parts.contains(&entry.part))
                });
            let changed = if !matched && sample == ModFrameUsage::default() {
                layer.node_usage.remove(&node).is_some()
            } else {
                layer.node_usage.insert(node, sample) != Some(sample)
            };
            if changed {
                layer.usage = None;
            }
        }
    }

    fn refresh_one_node(
        &mut self,
        index: usize,
        tree: &mut UiTree,
        store: &DataStore,
        (usage, computed, reads): (&mut [ModFrameUsage], &mut ComputedStyles, &mut ReadScratch),
        refresh: Refresh<'_>,
    ) -> Result<(), BundleError> {
        let retained = self.bundle.nodes.get_mut(index).ok_or(rom::INVALID)?;
        let node = retained.node;
        // Even early returns and failed projections consume the spawn proof.
        let seeded_style = retained.features.take_seeded_style();
        usage.fill(ModFrameUsage::default());
        if !self.bundle.parked_frames.is_empty()
            && self
                .bundle
                .parked_frames
                .contains(&self.bundle.nodes[index].instance)
        {
            self.bundle.nodes[index].discard_spawn_seed(tree);
            return Ok(());
        }
        if let Some(changes) = self
            .binding_owner()
            .and_then(|owner| store.mount_changes(owner))
            && changes.has_subtree_bindings()
            && std::iter::successors(Some(index), |&index| self.bundle.nodes[index].parent)
                .any(|index| changes.suspends_bindings(self.bundle.nodes[index].node))
        {
            self.bundle.nodes[index].discard_spawn_seed(tree);
            return Ok(());
        }
        if tree.kind(node).is_none() {
            self.publish_mod_node_usage(node, usage);
            if !self.bundle.lifecycle.tables.published_textures.is_empty() {
                self.publish_texture_sample(index, tree, store, Default::default());
            }
            if !self.bundle.lifecycle.tables.published_icons.is_empty() {
                self.publish_icon_sample(index, tree, None);
            }
            if !self.bundle.lifecycle.tables.node_cursors.is_empty() {
                self.bundle.lifecycle.tables.node_cursors.remove(&node);
            }
            self.record_control_node(node, index, false);
            return Ok(());
        }
        if matches!(
            refresh,
            Refresh::Full | Refresh::Stage | Refresh::Frame | Refresh::Streaming(_)
        ) && self.bundle.nodes[index].features.has(Features::PORTAL)
        {
            self.settle_portal_presence(index, tree, store)?;
        }
        if !self.bundle.nodes[index].exiting && tree.is_exiting_snapshot(node)
            || !self.scratch.closing_layers.is_empty()
                && crate::store::in_closing_layer(tree, node, &self.scratch.closing_layers)
            || (self.host.tree == tree.id()
                && !store.closing_layers().is_empty()
                && crate::store::in_closing_layer(tree, node, store.closing_layers()))
        {
            if !self.bundle.lifecycle.tables.node_cursors.is_empty() {
                self.bundle.lifecycle.tables.node_cursors.remove(&node);
            }
            self.bundle.nodes[index].discard_spawn_seed(tree);
            self.bundle.lifecycle.tables.frozen_bindings.insert(node);
            if std::iter::successors(self.bundle.nodes[index].parent, |&parent| {
                self.bundle.nodes[parent].parent
            })
            .any(|parent| self.bundle.nodes[parent].exiting)
            {
                self.record_control_node(node, index, false);
            }
            return Ok(());
        }
        let retained = &self.bundle.nodes[index];
        let hidden_by_parent = retained
            .parent
            .is_some_and(|parent| !self.bundle.nodes[parent].visible);
        if hidden_by_parent
            && (retained.exiting || !super::super::resources::is_texture_primitive(&retained.tag))
        {
            if !tree.is_exiting_snapshot(node) {
                self.publish_mod_node_usage(node, usage);
            }
            self.bundle.nodes[index].discard_spawn_seed(tree);
            self.bundle.nodes[index].visible = false;
            if !self.bundle.lifecycle.tables.node_cursors.is_empty() {
                self.bundle.lifecycle.tables.node_cursors.remove(&node);
            }
            self.record_control_node(node, index, true);
            return Ok(());
        }
        // Texture samples stay current in a hidden subtree. Run the same cascade
        // as for a visible texture node with its presentation suppressed.
        let present = !hidden_by_parent && gates_pass(self, &retained.gates, store, tree, index);
        let has_command_context = self.bundle.nodes[index]
            .features
            .has(Features::COMMAND_CONTEXT);
        if has_command_context && (!present || tree.is_exiting_snapshot(node)) {
            self.refresh_command_context(index, tree, store, present);
        }
        if self.bundle.nodes[index].exiting {
            if present {
                self.cancel_portal_exit(tree, node);
                self.bundle.nodes[index].visible = true;
            } else if tree.animation_running(node) {
                self.record_control_node(node, index, false);
                return Ok(());
            } else {
                tree.clear_completed_exit(node);
            }
            self.bundle.nodes[index].exiting = false;
        }
        let retained = &mut self.bundle.nodes[index];
        if tree.is_exiting_snapshot(node) {
            self.record_control_node(node, index, false);
            return Ok(());
        }
        if !present && retained.visible && tree.can_retain_exit(node) && tree.bounds(node).is_some()
        {
            retained.visible = false;
            if tree.start_branch_exit(node) {
                retained.exiting = true;
                if !self.bundle.lifecycle.tables.node_cursors.is_empty() {
                    self.bundle.lifecycle.tables.node_cursors.remove(&node);
                }
                self.record_control_node(node, index, false);
                return Ok(());
            }
            tree.clear_completed_exit(node);
        }
        self.record_control_node(node, index, true);
        if refresh == Refresh::Frame
            && present
            && (computed.is_empty() || !computed.contains_key(&node))
            && self.publish_direct(index, tree, store)?
        {
            if has_command_context {
                self.refresh_command_context(index, tree, store, true);
            }
            #[cfg(test)]
            {
                self.scratch.direct_nodes += 1;
            }
            return Ok(());
        }
        if self.bundle.nodes[index].theme_scope.is_some() {
            self.refresh_theme(index, store, tree)?;
        }
        self.refresh_hud_scale(index, store, tree);
        if has_command_context && present {
            self.refresh_command_context(index, tree, store, true);
        }
        let tracks_presence = self.bundle.nodes[index].registered_tag.is_some();
        let previous_presence = tracks_presence
            .then(|| self.published_presence(index))
            .flatten();
        let retained = &self.bundle.nodes[index];
        let mut controller_properties = retained.captures_control_properties().then(|| {
            std::mem::take(
                self.bundle
                    .lifecycle
                    .tables
                    .control_properties
                    .entry(node)
                    .or_default(),
            )
        });
        let capture = self.host.inputs.capture_properties
            || self
                .bundle
                .lifecycle
                .tables
                .inspected_node
                .is_some_and(|id| id.node() == node && id.is_live_in(tree));
        let samples = capture.then(|| std::mem::take(&mut self.scratch.property_scratch));
        let motion_scratch = std::mem::take(&mut self.scratch.motion_scratch);
        let result = self.refresh_node(
            index,
            store,
            tree,
            usage,
            NodePass {
                present,
                preview: false,
                image: self.style_image(),
                scroll_values: Some(refresh == Refresh::Scroll),
            },
            ProjectionOutput {
                seeded_style,
                motion_scratch,
                initial: present && (refresh == Refresh::Full || refresh == Refresh::Frame && retained.authored_display.is_none()),
                control: controller_properties.as_mut(),
                samples,
                reads,
                computed,
                preserve_entrances: matches!(refresh, Refresh::Streaming(previous) if previous[index].is_some()),
            },
        );
        if let Some(properties) = controller_properties {
            if properties.iter().any(|property| {
                property.previous.as_ref() != property.active.then_some(&property.published.value)
            }) {
                self.bundle
                    .lifecycle
                    .control_changes
                    .pending()
                    .record_property_change(node);
            }
            *self
                .bundle
                .lifecycle
                .tables
                .control_properties
                .get_mut(&node)
                .ok_or(rom::INVALID)? = properties;
        }
        let Published {
            published,
            faults,
            visible,
            ensure_visible,
            cursor_asset,
            transform,
            gradient,
            material,
            text_reveal_mask,
            media_mask,
            icon,
            textures,
            authored_pseudo_mask,
            authored_semantics_mask,
            authored_display,
            projected_text_hash,
            staged_text_hash,
            motion,
            drag,
            properties,
            host_slot_style,
            scroll_bounce,
        } = result?;
        self.host.lower_faults.append(faults);
        self.bundle
            .lifecycle
            .tables
            .publish_scroll_bounce(tree, node, scroll_bounce);
        self.publish_mod_node_usage(node, usage);
        if icon.is_some() || !self.bundle.lifecycle.tables.published_icons.is_empty() {
            self.publish_icon_sample(index, tree, icon);
        }
        if !textures.is_empty() || !self.bundle.lifecycle.tables.published_textures.is_empty() {
            self.publish_texture_sample(index, tree, store, textures);
        }
        if ensure_visible.is_some()
            || (!self.bundle.lifecycle.tables.scroll_reveals.is_empty()
                && self
                    .bundle
                    .lifecycle
                    .tables
                    .scroll_reveals
                    .contains_key(&node))
        {
            self.update_scroll_reveal(tree, node, ensure_visible);
        }
        if let Some(digest) = cursor_asset.filter(|_| visible) {
            self.bundle
                .lifecycle
                .tables
                .node_cursors
                .insert(node, digest);
        } else if !self.bundle.lifecycle.tables.node_cursors.is_empty() {
            self.bundle.lifecycle.tables.node_cursors.remove(&node);
        }
        if capture {
            let mut previous = self
                .bundle
                .lifecycle
                .tables
                .properties
                .insert(node, properties)
                .unwrap_or_default();
            // Read references use frame ordinals, which can change when keyed rows move.
            if self.host.inputs.capture_properties
                && !previous.active_values_match(&self.bundle.lifecycle.tables.properties[&node])
            {
                self.bundle
                    .lifecycle
                    .control_changes
                    .pending()
                    .record_property_change(node);
            }
            for sample in previous.values.drain(..) {
                reads.pool.recycle(sample.published.reads);
            }
            if previous.values.capacity() > self.scratch.property_scratch.capacity() {
                self.scratch.property_scratch = previous.values;
            }
        }
        if tracks_presence {
            let next_presence = self.published_presence(index);
            if previous_presence != next_presence {
                let closing = previous_presence == Some(true) && next_presence == Some(false);
                self.scratch.presence_changes.push(node);
                if closing {
                    self.freeze_closing_layers(tree, index);
                }
            }
        }
        if drag != DragConfig::default()
            || (!self.bundle.lifecycle.tables.drag.is_empty()
                && self.bundle.lifecycle.tables.drag.contains_key(&node))
        {
            let previous = self
                .bundle
                .lifecycle
                .tables
                .drag
                .remove(&node)
                .unwrap_or_default();
            drag.apply(
                tree,
                node,
                &previous,
                std::sync::Arc::downgrade(&self.host.lifetime),
            );
            if drag != DragConfig::default() {
                self.bundle.lifecycle.tables.drag.insert(node, drag);
            }
        }
        if self.bundle.nodes[index]
            .authored_display
            .is_some_and(|old| old != authored_display)
        {
            self.bundle
                .lifecycle
                .control_changes
                .pending()
                .record_property_change(node);
        }
        let node = &mut self.bundle.nodes[index];
        node.visible = visible;
        node.transform = transform;
        node.gradient = gradient;
        node.material = material;
        node.features.set_published(published);
        node.text_reveal_mask = text_reveal_mask;
        node.media_mask = media_mask;
        node.authored_pseudo_mask = authored_pseudo_mask;
        node.authored_semantics_mask = authored_semantics_mask;
        node.authored_display = Some(authored_display);
        node.projected_text_hash = projected_text_hash;
        if let Some(hash) = staged_text_hash {
            self.scratch.staged_text_hashes.push((node.node, hash));
        }
        if let Some(style) = host_slot_style {
            node.host_slot_style = Some(style);
        }
        settle_motion(
            node,
            &mut self.bundle.lifecycle.structure.may_have_motion,
            motion,
            &mut self.host.motion_faults,
            &mut self.scratch.motion_scratch,
        );
        Ok(())
    }

    fn refresh_instance(
        &mut self,
        index: usize,
        store: &DataStore,
        tree: &mut UiTree,
    ) -> Result<bool, BundleError> {
        let mut changed = false;
        let instance = self.bundle.instances.get(index).ok_or(rom::INVALID)?;
        // A replayed display callee has no outputs or local producers. Its
        // first argument samples cannot invalidate an earlier frame, so they
        // do not warrant a second settlement pass over the entire mount.
        let initializing = !instance.actuals.is_empty()
            && instance.parameters.is_empty()
            && instance.caller.is_some()
            && instance.actuals.iter().all(|arg| arg.source < index)
            && self.display_component(index);
        for ordinal in 0..instance.actuals.len() {
            let actual = *self
                .bundle
                .instances
                .get(index)
                .and_then(|i| i.actuals.get(ordinal))
                .ok_or(rom::INVALID)?;
            changed |=
                super::super::ports::ValueStep::argument(index, actual).refresh(self, store, tree);
        }
        let instance = self.bundle.instances.get(index).ok_or(rom::INVALID)?;
        for ordinal in 0..instance.live_bindings.len() {
            let live = *self
                .bundle
                .instances
                .get(index)
                .and_then(|i| i.live_bindings.get(ordinal))
                .ok_or(rom::INVALID)?;
            changed |= self.evaluate_live(index, live, store, tree);
        }
        Ok(changed && !initializing)
    }

    pub(in crate::runtime::mount) fn evaluate_live(
        &mut self,
        target: usize,
        live: LiveBinding,
        store: &DataStore,
        tree: &mut UiTree,
    ) -> bool {
        let Some((opcode, slot)) = live.target() else {
            return false;
        };
        let (source, theme_parent, binding) = live.input(Some(target));
        let inputs = Inputs::app(self, store, source, theme_parent, Some(tree))
            .with_default_root_font_size();
        let value = owned(&self.bundle.program, binding, &inputs, tree).unwrap_or_default();
        let instance = &mut self.bundle.instances[target];
        if opcode == fret_loader::OP_LOAD_CONTEXT {
            super::super::ports::replace_sample(&mut instance.contexts, slot, value)
        } else {
            super::super::ports::replace_sample(&mut instance.values, slot, value)
        }
    }

    // Establish density before evaluating siblings in the property list, so
    // declaration order cannot affect units. A scale reads its parent's density.
    pub(in crate::runtime::mount) fn refresh_hud_scale(
        &mut self,
        index: usize,
        store: &DataStore,
        tree: &mut UiTree,
    ) {
        let node = &self.bundle.nodes[index];
        let has_local = node.has_hud_scale();
        if has_local {
            self.bundle.lifecycle.structure.may_have_hud_scale = true;
        }
        let inherited = if self.bundle.lifecycle.structure.may_have_hud_scale {
            self.hud_factor(node.theme_parent)
        } else {
            self.bundle.root_style.scale.unwrap_or(1.0)
        };
        if !has_local && node.local_hud_scale == 1.0 && node.effective_hud_scale == inherited {
            return;
        }
        let mut local = 1.0;
        if has_local {
            for prop in node.props() {
                if prop.binding.key != PropKey::Builtin(BuiltinProp::HudScale) {
                    continue;
                }
                let mut input = Inputs::app(
                    self,
                    store,
                    Some(node.prop_instance(prop)),
                    Some(index),
                    Some(tree),
                );
                input.hud_factor = inherited;
                if !super::gates_pass_in(&prop.guards, input, &mut vm::Scratch::Live(tree)) {
                    continue;
                }
                local = vm::evaluate_with(
                    &self.bundle.program,
                    prop.binding.dag,
                    &input,
                    tree,
                    |value, _| super::props::number(value.value()),
                )
                .ok()
                .flatten()
                .filter(|x| x.is_finite() && *x > 0.0)
                .unwrap_or(1.0);
            }
        }
        let node = &mut self.bundle.nodes[index];
        node.local_hud_scale = local;
        let product = inherited * node.local_hud_scale;
        let next = if product.is_finite() && product > 0.0 {
            product
        } else {
            inherited
        };
        if node.effective_hud_scale != next {
            node.effective_hud_scale = next;
            self.refresh_event_theme(index);
        }
    }

    pub(in crate::runtime::mount) fn refresh_theme(
        &mut self,
        index: usize,
        store: &DataStore,
        tree: &mut UiTree,
    ) -> Result<(), BundleError> {
        let node = self.bundle.nodes.get(index).ok_or(rom::INVALID)?;
        if node.theme_scope.is_none() {
            return Ok(());
        }
        let mut themes = smallvec::SmallVec::new();
        for prop in node.props() {
            if prop.binding.key != PropKey::Theme {
                continue;
            }
            if !prop.guards.is_empty() {
                let mut guard_input = Inputs::app(self, store, None, Some(index), Some(tree));
                guard_input.hud_factor = self.hud_factor(node.theme_parent);
                if !super::gates_pass_in(&prop.guards, guard_input, &mut vm::Scratch::Live(tree)) {
                    continue;
                }
            }
            let input = Inputs::app(
                self,
                store,
                Some(node.prop_instance(prop)),
                node.theme_parent,
                Some(tree),
            );
            let result = vm::evaluate_with(
                &self.bundle.program,
                prop.binding.dag,
                &input,
                tree,
                |result, _| {
                    let value = result.value();
                    let mut next = smallvec::SmallVec::<[u64; 4]>::new();
                    if let Some(name) = value.as_u64() {
                        next.push(name);
                    }
                    if let Some(n) = value.len() {
                        MountLimitResource::Themes.check(n, 254)?;
                        next.extend((0..n).filter_map(|i| value.field(i)?.as_u64()));
                    }
                    Ok::<_, BundleError>(next)
                },
            );
            if let Some(result) = self.host.lower_faults.vm(node.node, "theme", result) {
                themes = result?;
            }
        }
        for id in self.bundle.lifecycle.attachments.patches(index) {
            let ctx = self
                .bundle
                .program
                .theme_patches()
                .get(id.patch_index().ok_or(rom::INVALID)?)
                .ok_or(rom::INVALID)?;
            themes.push(ctx.canonical_hash);
        }
        if themes == node.themes
            && node.theme_scope.is_some_and(|scope| {
                tree.theme_contrast_sources(scope) == self.bundle.pools.theme_contrast(&themes)
            })
        {
            return Ok(());
        }
        let previous_coverage = self.bundle.pools.theme_coverage(&node.themes);
        self.bundle.nodes[index].publish_theme_selection(
            themes,
            &self.bundle.pools,
            previous_coverage,
            tree,
        )?;
        self.bundle.motion_generation = self.bundle.motion_generation.wrapping_add(1);
        self.refresh_event_theme(index);
        Ok(())
    }

    // Publish primitive defaults without evaluating the retired or rejected item.
    pub(in crate::runtime::mount) fn reset_parked_projection(
        &mut self,
        index: usize,
        tree: &mut UiTree,
    ) -> Result<(), BundleError> {
        let node = &self.bundle.nodes[index];
        let mut reads = ReadScratch::default();
        let projection = Projection::new(
            node,
            self,
            tree,
            None,
            None,
            &mut reads,
            Mode::Project(None),
        );
        projection.publish(
            node,
            false,
            false,
            tree,
            &mut ComputedStyles::default(),
            false,
        )?;
        if matches!(tree.kind(node.node), Some(NodeKind::Text(_))) {
            tree.set_text_authoritative(node.node, "")
                .map_err(tree_error)?;
        } else if matches!(tree.kind(node.node), Some(NodeKind::RichText(_))) {
            tree.node_mut(node.node)
                .map_err(tree_error)?
                .set_kind(node.defaults.kind.clone())
                .map_err(tree_error)?;
        }
        self.bundle.nodes[index].features.set_published(0);
        self.bundle.nodes[index].restore_projection(tree, None, None, true, None);
        Ok(())
    }

    fn initial_patch(
        &self,
        index: usize,
        store: &DataStore,
        tree: &mut UiTree,
        plan: &super::InitialPlan,
        base: &super::display::Resting,
        samples: &mut Option<Vec<PropertySample>>,
    ) -> Result<Option<InitialPatch>, BundleError> {
        use super::display::InitialProjection;
        let mut patch = InitialPatch {
            text_hash: base.text.as_ref().map(|(_, hash)| *hash),
            ..Default::default()
        };
        let text = match base.projection {
            InitialProjection::Cascade => return Ok(None),
            InitialProjection::Static => return Ok(Some(patch)),
            InitialProjection::DynamicSlots { text, .. } => text,
        };
        let node = &self.bundle.nodes[index];
        let bundle = &self.bundle.program;
        let mut input = Inputs::base(self, store, Some(node.instance), Some(index), Some(tree));
        input.cascade = Cascade::Resting;
        // Validate numeric and paint slots before the only live write (text).
        // Keep captured winners in their original declaration order.
        if let Some(samples) = samples {
            samples.reserve_exact(base.dynamic.len());
        }
        let order = (0..base.dynamic.len())
            .filter(|&i| Some(i) != text)
            .chain(text);
        for position in order {
            let d = &plan.declarations[base.dynamic[position]];
            let key = d.binding.key.builtin().ok_or(rom::INVALID)?;
            let is_text = Some(position) == text;
            let evaluated = input.evaluate_display(d.binding.dag, d.local, tree, |value, tree| {
                let result = if is_text {
                    paint::set_display_text(
                        tree,
                        node,
                        bundle,
                        value.as_text()?,
                        None,
                        &mut patch.text_hash,
                    )
                } else {
                    patch.set(key, value)?;
                    Ok(())
                };
                if let Some(samples) = samples {
                    let value = super::super::events::controller_value(
                        value,
                        &self.bundle.record_fields,
                        tree,
                        bundle,
                        (None, None),
                        false,
                        false,
                    );
                    samples.insert(
                        if is_text { position } else { samples.len() },
                        PropertySample {
                            key: d.key.clone(),
                            name: d.name.clone(),
                            published: PublishedValue {
                                value,
                                origin: StyleOrigin::Inline,
                                known: true,
                                reads: PublishedReads::Frame(node.instance, d.binding.dag),
                            },
                        },
                    );
                }
                Some(result)
            });
            let Ok(Some(result)) = evaluated else {
                if let Some(samples) = samples {
                    samples.clear();
                }
                return Ok(None);
            };
            result?;
        }
        Ok(Some(patch))
    }

    fn refresh_node(
        &self,
        index: usize,
        store: &DataStore,
        tree: &mut UiTree,
        usage: &mut [ModFrameUsage],
        pass: NodePass<'_>,
        ProjectionOutput {
            seeded_style,
            motion_scratch,
            initial,
            control,
            samples,
            reads,
            computed,
            preserve_entrances,
        }: ProjectionOutput<'_>,
    ) -> Result<Published, BundleError> {
        let node = self.bundle.nodes.get(index).ok_or(rom::INVALID)?;
        let linked = initial.then(|| self.initial_plan(index, tree)).flatten();
        #[cfg(all(test, feature = "source"))]
        let linked = linked.filter(|_| !super::FORCE_CASCADE.get());
        #[cfg(all(test, feature = "source"))]
        super::TRACE_PROJECTIONS.with_borrow_mut(|trace| {
            if let Some(trace) = trace {
                trace.push((node.reload_identity(&self.bundle), linked.is_some()));
            }
        });
        let base = linked
            .and_then(super::InitialPlan::resting)
            .filter(|base| samples.is_none() || base.slots.is_some());
        let mut samples = samples;
        if let (Some(plan), Some(base)) = (linked, base)
            && seeded_style
            && node.authored_display.is_none()
            && node.host_slot.is_none()
            && control.is_none()
            && tree.portal_host(node.node).is_none()
            && (computed.is_empty() || !computed.contains_key(&node.node))
            && let Some(patch) = tree.try_with_frame_scratch(|tree| {
                self.initial_patch(index, store, tree, plan, base, &mut samples)
            })?
        {
            #[cfg(all(test, feature = "source"))]
            super::FUSED_PUBLICATIONS.update(|mut counts| {
                counts[usize::from(!base.dynamic.is_empty())] += 1;
                counts
            });
            return patch.publish(node, base, tree, samples, motion_scratch);
        }
        let mut projection = Projection::new(
            node,
            self,
            tree,
            samples,
            control,
            reads,
            Mode::Project(base),
        );
        projection.motion = motion_scratch;
        tree.prepare_style_projection(&mut projection.style);
        let visible = if let Some(plan) = linked {
            if let Some((NodeKind::Text(text), hash)) = base.and_then(|base| base.text.as_ref()) {
                // A previous binding may have populated the text leaf cache
                // without changing the authored kind of a surviving node.
                if !matches!(tree.kind(node.node), Some(NodeKind::Text(_)))
                    || !tree
                        .text_content(node.node)
                        .is_some_and(|current| current.as_str() == text.as_str())
                {
                    tree.node_mut(node.node)
                        .map_err(tree_error)?
                        .set_kind(NodeKind::Text(text.clone()))
                        .map_err(tree_error)?;
                }
                projection.projected_text_hash = Some(*hash);
            }
            let count = base.map_or(plan.declarations.len(), |b| b.dynamic.len());
            if count != 0 {
                let mut input =
                    Inputs::base(self, store, Some(node.instance), Some(index), Some(tree));
                input.cascade = Cascade::Resting;
                if let Some(samples) = &mut projection.properties {
                    samples.reserve_exact(count);
                }
                projection.property_reads.clear();
                if base.is_none()
                    && let Some((_, dag)) = plan.skin
                {
                    projection.property_origin = StyleOrigin::Skin;
                    projection.property_reads.push((input.instance, dag));
                }
                for i in 0..count {
                    let slot = base.map_or(i, |b| b.dynamic[i]);
                    let declaration = &plan.declarations[slot];
                    if slot == plan.inline_start {
                        projection.property_reads.clear();
                        projection.property_origin = StyleOrigin::Inline;
                    }
                    projection.bind(
                        &self.bundle.program,
                        (declaration.binding, declaration.capture, Some(declaration)),
                        &input,
                        node,
                        &mut vm::Scratch::Live(tree),
                    )?;
                }
            }
            let visible = !projection.hidden && projection.style.display_mode != DisplayMode::None;
            if !visible {
                projection.style.display_mode = DisplayMode::None;
            }
            visible
        } else {
            self.project_node(
                index,
                store,
                &mut vm::Scratch::Live(tree),
                usage,
                &mut projection,
                pass,
            )?
        };
        // Core masks secret editors at presentation time. Writing the mask into
        // their document would replace the draft and retire its IME and undo state.
        if node.secret
            && node.defaults.editor.is_none()
            && matches!(tree.kind(node.node), Some(NodeKind::Text(_)))
        {
            tree.node_mut(node.node)
                .map_err(tree_error)?
                .set_text("••••")
                .map_err(tree_error)?;
        }
        let deferred = tree.layer_placement(node.node).is_none()
            && (tree.portal_host(node.node).is_some() || node.features.has(Features::PORTAL));
        let capture = visible && projection.properties.is_some();
        let mut published =
            projection.publish(node, visible, deferred, tree, computed, preserve_entrances)?;
        if capture && let Some(base) = base {
            debug_assert_eq!(published.properties.values.len(), base.dynamic.len());
            published.properties.slots = base.slots.clone();
        }
        Ok(published)
    }

    fn project_node(
        &self,
        index: usize,
        store: &DataStore,
        tree: &mut vm::Scratch<'_>,
        usage: &mut [ModFrameUsage],
        projection: &mut Projection<'_>,
        NodePass {
            present,
            preview,
            image,
            scroll_values,
        }: NodePass<'_>,
    ) -> Result<bool, BundleError> {
        let node = &self.bundle.nodes[index];
        let mut scope = Inputs::base(self, store, None, Some(index), Some(tree.tree()));
        if let Some((sample, values)) = self
            .bundle
            .lifecycle
            .scroll_queries
            .inputs(index, tree.tree())
        {
            scope.scroll = sample;
            if let Some(reuse) = scroll_values {
                scope.scroll_values = Some((values, values.begin(reuse)));
                scope.reuse_scroll_values = reuse;
            }
        }
        let mut seeded_mask = PseudoState::empty();
        let mut seeded_bits = PseudoState::empty();
        let initial_local = resolve_authored_pseudo(tree.tree(), node, seeded_mask, seeded_bits);
        scope.pseudo = projected_pseudo_from(
            self,
            tree.tree(),
            node,
            preview,
            initial_local,
            LayoutDirection::Inherit,
        );
        scope.image = image;
        scope.probe = projection.probe;
        let bundle = image.bundle;
        if node
            .features
            .has(Features::DISABLED | Features::INVALID | Features::DIRECTION)
        {
            let mut direction = None;
            // Unguarded state is available to skin selectors regardless of where
            // the corresponding inline declarations appear in the node body, while
            // delegating inheritance, controller ownership, and `@visual_from`
            // resolution to `UiTree::resolve_pseudo_with_authored` + `projected_pseudo_from`.
            for property in node
                .props()
                .iter()
                .rev()
                .filter(|prop| prop.guards.is_empty())
            {
                if direction.is_none()
                    && property.binding.key == PropKey::Builtin(BuiltinProp::Direction)
                {
                    let mut input = scope;
                    input.instance = Some(node.prop_instance(property));
                    direction = vm::evaluate_in_with(
                        bundle,
                        property.binding.dag,
                        &input,
                        tree,
                        |result, _| super::props::writing_direction(result.value()),
                    )
                    .ok();
                    continue;
                }
                let Some(flag) = property
                    .binding
                    .key
                    .builtin()
                    .and_then(authored_state)
                    .filter(|&flag| !seeded_mask.contains(flag))
                else {
                    continue;
                };
                seeded_mask.insert(flag);
                let mut input = scope;
                input.instance = Some(node.prop_instance(property));
                let enabled = vm::evaluate_in_with(
                    bundle,
                    property.binding.dag,
                    &input,
                    tree,
                    |result, _| result.value().as_bool(),
                )
                .ok()
                .flatten();
                if let Some(enabled) = enabled {
                    seeded_bits.set(flag, enabled);
                } else {
                    seeded_mask.remove(flag);
                }
            }
            if let Some(direction) = direction {
                projection.style.direction = direction;
            }
            if !seeded_mask.is_empty() {
                let resolved = resolve_authored_pseudo(tree.tree(), node, seeded_mask, seeded_bits);
                scope.pseudo = projected_pseudo_from(
                    self,
                    tree.tree(),
                    node,
                    preview,
                    resolved,
                    LayoutDirection::Inherit,
                );
            }
        }
        projection.seeded_pseudo_mask = seeded_mask;
        projection.seeded_pseudo_bits = seeded_bits;
        projection.preview_pseudo = preview;
        let mut tiers = 0;
        let has_skin = node.features.has(Features::SKIN);
        for prop in node.props() {
            tiers |= 1 << property_tier(prop);
        }
        // Reuse both variable-length lists across projections. Nodes without
        // skins need neither storage nor a checkout.
        let mut lease =
            has_skin.then(|| super::super::LocalScratch::checkout(&self.scratch.skin_cascade));
        let mut empty = SkinCascade::default();
        let skins = lease.as_mut().map_or(&mut empty, |l| &mut l.value);
        skins.tiers = tiers;
        while skins.tiers != 0 {
            let tier = skins.tiers.trailing_zeros() as usize;
            scope.cascade = super::LAYERS[tier];
            self.project_style_layer(index, &scope, tree, projection, skins)?;
            skins.tiers &= !((2 << tier) - 1);
        }
        scope.cascade = Cascade::All;
        projection.capture_guards(&node.gates, &[]);
        projection.property_origin = StyleOrigin::Caller;
        if let Some(callers) = self.bundle.lifecycle.structure.caller_styles.get(&index) {
            for cascade in super::LAYERS {
                for caller in callers {
                    let owner = &image.rom.owners[&self.bundle.instances[caller.instance].owner];
                    let mut input = Inputs::base(
                        self,
                        store,
                        Some(caller.instance),
                        caller.theme_parent,
                        Some(tree.tree()),
                    );
                    input.image = image;
                    input.hud_factor = scope.hud_factor;
                    input.probe = projection.probe;
                    // The endpoint receives the write and supplies local pseudos.
                    // Remote reads belong to the call site's relocated watch table.
                    input.watch_owner = caller.watch_owner;
                    input.rtl = scope.rtl;
                    input.pseudo = scope.pseudo;
                    input.scroll = scope.scroll;
                    input.scroll_values = scope.scroll_values;
                    input.reuse_scroll_values = scope.reuse_scroll_values;
                    input.cascade = cascade;
                    projection.apply_body(owner, caller.record, &input, node, tree, 0)?;
                }
            }
        }
        let color_flag = fret_core::runtime::LayoutNodeFlags::OVERRIDE_COLOR;
        let app_color = if projection.typography.overrides.contains(color_flag) {
            fret_core::TextColorSpec::Explicit(projection.style.text_color)
        } else {
            fret_core::TextColorSpec::Inherit
        };
        let mut matched_mod = false;
        projection.property_origin = StyleOrigin::Mod;
        let present_for_mods =
            present && !projection.hidden && projection.style.display_mode != DisplayMode::None;
        if !node.parts.is_empty() && (present_for_mods || projection.inspect_only) {
            for (layer_index, layer) in self.host.mods.iter().enumerate() {
                if !layer.active
                    || tree.tree().mod_runtime_state(layer.id)
                        != Some(super::super::ModRuntimeState::Active)
                {
                    continue;
                }
                scope.instance = Some(node.instance);
                let mut inputs = scope.with_mod(layer);
                projection.mod_usage = ModFrameUsage::default();
                for cascade in super::LAYERS {
                    inputs.cascade = cascade;
                    for part in &node.parts {
                        for entry in layer.overrides.iter().filter(|entry| &entry.part == part) {
                            if !matched_mod
                                && !projection.inspect_only
                                && let Some(live) = tree.live()
                            {
                                // Register before projecting the first protected property.
                                live.watch_theme_contrast(node.node, true);
                            }
                            matched_mod = true;
                            inputs.override_guards = Some(&entry.guards);
                            projection.apply_body(&entry.owner, 0, &inputs, node, tree, 0)?;
                        }
                    }
                }
                projection.mod_usage.resources.total_anim_tracks =
                    projection.motion.take_mod_claims();
                if let Some(sample) = usage.get_mut(layer_index) {
                    charge(sample, projection.mod_usage);
                }
            }
        }
        if matched_mod && !projection.inspect_only {
            let inherits = !projection.typography.overrides.contains(color_flag);
            if inherits != app_color.is_inherit()
                || (!inherits && app_color.explicit_color() != Some(projection.style.text_color))
            {
                // An explicit slot keeps both sources addressable, including an
                // override that requests inheritance over an explicit App color.
                projection.typography.overrides.insert(color_flag);
                projection.app_foreground = Some((app_color, inherits));
            }
            let state = projection
                .projected_inputs(&scope, node, tree.tree())
                .pseudo
                .state;
            projection
                .enforce_mod_accessibility(state, host_contrast(&scope, tree.tree(), node.node));
        }
        if !projection.inspect_only
            && let Some(values) = self
                .bundle
                .lifecycle
                .tables
                .transition_values
                .get(&node.node)
        {
            for (prop, ty, value) in values {
                let builtin = BuiltinProp::from_name(prop.as_str()).ok_or(rom::INVALID)?;
                if let Some(result) = vm::with_ui_value(bundle, &scope, *ty, value, |value| {
                    projection.apply_builtin(builtin, None, &scope, node, value, tree)
                }) {
                    result?;
                }
            }
        }
        let visible =
            present && !projection.hidden && projection.style.display_mode != DisplayMode::None;
        if !visible {
            projection.style.display_mode = DisplayMode::None;
            projection.motion.hide();
            projection.material = None;
        }
        if let Some(placement) = self
            .bundle
            .lifecycle
            .tables
            .virtual_placements
            .get(&node.node)
        {
            placement.apply(&mut projection.style);
        }
        if self
            .bundle
            .lifecycle
            .tables
            .virtual_scrolls
            .contains_key(&node.node)
        {
            projection.style.overflow_anchor = fret_core::layout::OverflowAnchor::None;
        }
        Ok(visible)
    }

    fn project_style_layer(
        &self,
        index: usize,
        scope: &Inputs<'_>,
        tree: &mut vm::Scratch<'_>,
        projection: &mut Projection<'_>,
        skins: &mut SkinCascade,
    ) -> Result<(), BundleError> {
        let node = &self.bundle.nodes[index];
        let image = scope.image;
        let bundle = image.bundle;
        let selectors =
            |p: &Projection<'_>| (p.local_pseudo_mask, p.local_pseudo_bits, p.style.direction);
        let before = node
            .features
            .has(Features::SKIN)
            .then(|| selectors(projection));
        projection.property_origin = StyleOrigin::Skin;
        if node.features.has(Features::SKIN) {
            // Resolve each tuple at its declaration tier. Replay only the body
            // against the current pseudo state, preserving skin/inline order.
            for (property, prop) in node.props().iter().enumerate() {
                if prop.binding.key != PropKey::Builtin(BuiltinProp::Skin) {
                    continue;
                }
                let layer = property_tier(prop);
                let mut input = projection.projected_inputs(scope, node, tree.tree());
                input.inherited_tier = layer;
                if let super::Capture::SkinPart { symbol, host } = prop.capture {
                    input.skin_part = Some(symbol);
                    // The part is the write target. Both sources of state live on the host.
                    input.pseudo_subject = Some(host);
                    input.watch_owner = Some(super::super::attachments::WatchOwner {
                        node: host,
                        base: 0,
                    });
                    input = projection.projected_inputs(&input, node, tree.tree());
                }
                if scope.cascade.includes(layer) || layer < skins.rebuild_before {
                    let (_, matched) =
                        self.bundle
                            .lifecycle
                            .queries
                            .projection(index, property, tree.tree());
                    if !projection
                        .faults
                        .vm(
                            node.node,
                            "when",
                            style_gates_pass(prop, input, node.node, tree, matched),
                        )
                        .unwrap_or(false)
                    {
                        continue;
                    }
                    input.instance = Some(node.prop_instance(prop));
                    skins.pending.clear();
                    skins.args.clear();
                    let collected = input
                        .evaluate_style(bundle, prop.binding.dag, tree, |value, tree| {
                            collect_skins(value, &input, tree, &mut skins.pending, &mut skins.args)
                        })
                        .and_then(|result| result);
                    if let Some(result) = projection.faults.vm(node.node, "skin", collected) {
                        result?;
                        for (id, values) in skins.pending.drain(..) {
                            let call = projection.resolve_skin(
                                id,
                                &skins.args[values],
                                &mut skins.params,
                                &input,
                                node,
                                tree,
                            )?;
                            skins.tiers |= call.tiers;
                            skins.calls.push((property, call));
                        }
                    }
                }
                for (_, call) in skins
                    .calls
                    .iter()
                    .filter(|(p, call)| *p == property && call.applies(scope.cascade))
                {
                    input.instance = Some(node.prop_instance(prop));
                    projection.capture_guards(&node.gates, &prop.guards);
                    if projection.captures_values() {
                        projection
                            .property_reads
                            .push((input.instance, prop.binding.dag));
                    }
                    projection.apply_skin(call, &skins.params, &input, node, tree, 0)?;
                }
            }
        }
        skins.rebuild_before = 0;
        projection.property_origin = StyleOrigin::Inline;
        for (property, prop) in node.props().iter().enumerate() {
            if !scope.cascade.includes(property_tier(prop))
                || prop.binding.key == PropKey::Builtin(BuiltinProp::Skin)
            {
                continue;
            }
            let (native_layout, matched) =
                self.bundle
                    .lifecycle
                    .queries
                    .projection(index, property, tree.tree());
            let mut input = projection.projected_inputs(scope, node, tree.tree());
            if native_layout
                || !projection
                    .faults
                    .vm(
                        node.node,
                        "when",
                        style_gates_pass(prop, input, node.node, tree, matched),
                    )
                    .unwrap_or(false)
            {
                continue;
            }
            input.instance = Some(node.prop_instance(prop));
            if let Some(record) = prop.directive
                && matches!(
                    prop.binding.key,
                    PropKey::Transition | PropKey::Animation | PropKey::Flip | PropKey::Material
                )
            {
                let owner = self
                    .bundle
                    .instances
                    .get(node.prop_instance(prop))
                    .and_then(|instance| image.rom.owners.get(&instance.owner))
                    .ok_or(rom::INVALID)?;
                projection.directive(owner, record, &input, node, tree)?;
            } else {
                projection.capture_guards(&node.gates, &prop.guards);
                projection.bind(
                    bundle,
                    (prop.binding, prop.capture, None),
                    &input,
                    node,
                    tree,
                )?;
            }
        }
        if before.is_some_and(|before| before != selectors(projection)) {
            // A previously unmatched gate may now introduce an entirely new tier.
            // Resolve all earlier declarations again, applying only higher responses.
            let next = match scope.cascade {
                Cascade::Resting => 1,
                Cascade::Response(tier) => tier + 1,
                Cascade::All => 4,
            };
            if next < 4 {
                skins.calls.clear();
                skins.rebuild_before = next;
                skins.tiers |= 1 << next;
            }
        }
        Ok(())
    }

    pub(in crate::runtime::mount) fn capture_inspected_node(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        node: NodeId,
    ) -> Result<(), BundleError> {
        if let Some(index) = self.node_index(node) {
            let samples = self.sample_node(index, tree, store, false)?;
            self.bundle
                .lifecycle
                .tables
                .properties
                .insert(node, samples.into());
        }
        Ok(())
    }

    /// Evaluates a property against pending bindings before controller publication.
    pub fn projected_property(
        &self,
        tree: &UiTree,
        store: &DataStore,
        node: NodeId,
        name: &str,
    ) -> Option<UiValue> {
        if self.host.store != store.id() || self.host.tree != tree.id() {
            return None;
        }
        let index = self.live_node_index(node)?;
        if !self
            .bundle
            .lifecycle
            .invalidation
            .as_ref()
            .is_some_and(|dirty| dirty.has_pending_values(self, store))
        {
            return self.active_property(store, node, name).cloned();
        }
        let retained = &self.bundle.nodes[index];
        // A direct Boolean control input needs no speculative VM or cascade pass
        // when the node has no other source of declarations for that property.
        if retained.gates.is_empty()
            && self.host.mods.is_empty()
            && !self
                .bundle
                .lifecycle
                .structure
                .caller_styles
                .contains_key(&index)
            && retained.props().iter().all(|prop| {
                prop.guards.is_empty() && prop.binding.key != PropKey::Builtin(BuiltinProp::Skin)
            })
            && let Some(path) = self.public_binding_path(node, name)
            && !store.is_diagnostic_redacted(path)
            && let Some(UiValue::Bool(value)) = store.public_value(path)
        {
            return Some(UiValue::Bool(*value));
        }
        let mut dags = Vec::new();
        for property in retained.props() {
            dags.push((retained.prop_instance(property), property.binding.dag));
            dags.extend(
                property
                    .guards
                    .iter()
                    .map(|guard| (guard.instance, guard.dag)),
            );
        }
        dags.extend(
            retained
                .gates
                .iter()
                .map(|guard| (guard.instance, guard.dag)),
        );
        for caller in self
            .bundle
            .lifecycle
            .structure
            .caller_styles
            .get(&index)
            .into_iter()
            .flatten()
        {
            let owner = &self.bundle.rom.owners[&self.bundle.instances[caller.instance].owner];
            for record in &owner.records[caller.record..owner.records[caller.record].end] {
                dags.extend(
                    owner
                        .refs(record)
                        .map(|binding| (caller.instance, binding.dag)),
                );
                if record.tag == rom::WHEN
                    && let Some(&dag) = owner.payload(record).first()
                {
                    dags.push((caller.instance, dag));
                }
            }
        }
        let probe = super::super::ports::BranchProbe::new(self, &dags).ok()?;
        let mut bytes = fret_core::runtime::FrameScratchBytes::default();
        probe.with_values(
            self,
            store,
            &mut vm::Scratch::Detached(tree, &mut bytes),
            self.host.environment,
            |scratch, values| {
                let mut reads = ReadScratch::default();
                let mut projection = Projection::new(
                    retained,
                    self,
                    tree,
                    Some(Vec::new()),
                    None,
                    &mut reads,
                    Mode::Inspect,
                );
                projection.staged_text = Some(None);
                projection.probe = values;
                self.project_node(
                    index,
                    store,
                    scratch,
                    &mut [],
                    &mut projection,
                    NodePass {
                        present: retained.visible,
                        preview: false,
                        image: self.style_image(),
                        scroll_values: None,
                    },
                )
                .ok()?;
                let samples = projection.properties?;
                let sample = samples
                    .iter()
                    .find(|sample| property_matches(&retained.tag, name, &sample.key))?;
                self.public_property_sample(store, retained.instance, sample)
                    .cloned()
            },
        )
    }

    pub(in crate::runtime::mount) fn refresh_pseudo_preview(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<(), BundleError> {
        let mut samples = rustc_hash::FxHashMap::default();
        let mut paint = Vec::new();
        if !self.bundle.lifecycle.tables.pseudo_previews.is_empty() {
            for (index, node) in self.bundle.nodes.indexed() {
                if tree.kind(node.node).is_none() || tree.is_exiting_snapshot(node.node) {
                    continue;
                }
                if projected_pseudo(self, tree, node, true)
                    != projected_pseudo(self, tree, node, false)
                {
                    let preview = self.sample_node(index, tree, store, true)?;
                    let live = self.sample_node(index, tree, store, false)?;
                    for sample in &preview {
                        let Some(channel) =
                            MotionProperty::from_name(&sample.key).filter(|channel| {
                                matches!(
                                    channel,
                                    MotionProperty::Background
                                        | MotionProperty::BorderColor
                                        | MotionProperty::TextColor
                                        | MotionProperty::Tint
                                        | MotionProperty::Opacity
                                )
                            })
                        else {
                            continue;
                        };
                        if live
                            .iter()
                            .find(|live| live.key == sample.key)
                            .is_some_and(|live| live.published.value == sample.published.value)
                        {
                            continue;
                        }
                        if let Some(value) = self
                            .public_property_sample(store, node.instance, sample)
                            .and_then(|value| channel.encode_sample(value))
                        {
                            paint.push((node.node, channel, value));
                        }
                    }
                    samples.insert(node.node, preview.into());
                }
            }
        }
        self.release_preview_paint(tree);
        for (node, channel, value) in paint {
            // Preview shares the paint compositor with motion. Active live writers keep ownership.
            if let Some(lease) = tree.lease_motion_sample(node, channel) {
                if tree.write_leased_motion_sample(lease, Some(value)) {
                    self.scratch.preview_paint.push(lease);
                } else {
                    tree.release_motion_sample(lease);
                }
            }
        }
        self.bundle.lifecycle.tables.preview_properties = samples;
        Ok(())
    }

    pub(in crate::runtime::mount) fn release_preview_paint(&mut self, tree: &mut UiTree) {
        for lease in self.scratch.preview_paint.drain(..) {
            tree.release_motion_sample(lease);
        }
    }

    /// Controller preflight can inspect a display node. Resolve only the
    /// requested winner without mutating the staged tree or publishing style.
    pub(in crate::runtime::mount) fn deferred_sample(
        &self,
        tree: &UiTree,
        store: &DataStore,
        id: NodeId,
        name: &str,
    ) -> Option<PublishedValue> {
        let plan = self.deferred_display(id)?;
        let index = self.node_index(id)?;
        let node = &self.bundle.nodes[index];
        let (slot, decl) = plan
            .declarations
            .iter()
            .enumerate()
            .rev()
            .find(|(_, d)| property_matches(&node.tag, name, &d.key))?;
        let mut reads = ReadScratch::default();
        let mut projection = Projection::new(
            node,
            self,
            tree,
            Some(Vec::new()),
            None,
            &mut reads,
            Mode::Inspect,
        );
        let input = Inputs::base(self, store, Some(node.instance), Some(index), Some(tree));
        if slot < plan.inline_start {
            projection.property_origin = StyleOrigin::Skin;
            projection
                .property_reads
                .push((input.instance, plan.skin?.1));
        }
        let mut bytes = fret_core::runtime::FrameScratchBytes::default();
        projection
            .bind(
                &self.bundle.program,
                (decl.binding, decl.capture, Some(decl)),
                &input,
                node,
                &mut vm::Scratch::Detached(tree, &mut bytes),
            )
            .ok()?;
        Some(projection.properties?.pop()?.published)
    }

    fn sample_node(
        &self,
        index: usize,
        tree: &mut UiTree,
        store: &DataStore,
        preview: bool,
    ) -> Result<Vec<PropertySample>, BundleError> {
        let node = &self.bundle.nodes[index];
        let mut reads = ReadScratch::default();
        let mut projection = Projection::new(
            node,
            self,
            tree,
            Some(Vec::new()),
            None,
            &mut reads,
            Mode::Inspect,
        );
        self.project_node(
            index,
            store,
            &mut vm::Scratch::Live(tree),
            &mut [],
            &mut projection,
            NodePass {
                present: node.visible,
                preview,
                image: self.style_image(),
                scroll_values: None,
            },
        )?;
        Ok(projection.properties.unwrap_or_default())
    }
}

fn settle_motion(
    node: &mut Retained,
    may_have_motion: &mut bool,
    mut motion: motion::Projection,
    faults: &mut [usize; 2],
    scratch: &mut motion::Projection,
) {
    for fault in motion.delay_faults.drain(..) {
        let channel = usize::from(matches!(fault, motion::DelayFault::ZeroDivisor));
        faults[channel] += 1;
    }
    *may_have_motion |= !motion.is_empty();
    if motion.is_empty() {
        node.motion = None;
    } else if let Some(current) = &mut node.motion {
        std::mem::swap(&mut **current, &mut motion);
    } else {
        node.motion = Some(Box::new(motion));
        return;
    }
    motion.recycle();
    *scratch = motion;
}

pub(super) fn charge(target: &mut ModFrameUsage, sample: ModFrameUsage) {
    let old = &mut target.resources;
    let next = sample.resources;
    old.dynamic_ink_slots = old.dynamic_ink_slots.saturating_add(next.dynamic_ink_slots);
    old.dynamic_gradient_slots = old
        .dynamic_gradient_slots
        .saturating_add(next.dynamic_gradient_slots);
    old.dynamic_clamp_calc_slots = old
        .dynamic_clamp_calc_slots
        .saturating_add(next.dynamic_clamp_calc_slots);
    old.offscreen_layers = old.offscreen_layers.saturating_add(next.offscreen_layers);
    old.total_anim_tracks = old.total_anim_tracks.saturating_add(next.total_anim_tracks);
    target.blur_radius_dp = target.blur_radius_dp.max(sample.blur_radius_dp);
}

struct NodePass<'a> {
    present: bool,
    preview: bool,
    image: Image<'a>,
    scroll_values: Option<bool>,
}

struct ProjectionOutput<'a> {
    motion_scratch: motion::Projection,
    initial: bool,
    seeded_style: bool,
    control: Option<&'a mut Vec<ControlProperty>>,
    samples: Option<Vec<PropertySample>>,
    reads: &'a mut ReadScratch,
    computed: &'a mut ComputedStyles,
    preserve_entrances: bool,
}

pub(in crate::runtime::mount) struct PreparedNode {
    faults: LowerFaults,
    pub(in crate::runtime::mount) index: usize,
    style: NodeStyle,
    density: vm::UnitScale,
    computed: Option<Box<ComputedLengths>>,
    typography: typography::Typography,
    app_foreground: Option<(fret_core::TextColorSpec, bool)>,
    pub(in crate::runtime::mount) text: Option<StagedEditorText>,
    properties: Samples,
    gradient: bool,
    transform: Option<Transform2d>,
    motion: Option<Box<motion::Projection>>,
    origin: (fret_core::ChangeSource, fret_core::SeatId),
    max_lines: Option<std::num::NonZeroU16>,
    truncate: fret_core::text::TextOverflow,
    text_reveal: TextReveal,
    media: Option<Box<MediaProjection>>,
    cursor_asset: Option<[u8; 16]>,
    split: Option<fret_core::runtime::SplitScopeConfig>,
    scroll_bounce: Option<fret_core::behaviors::ScrollBounceConfig>,
    typography_reset: bool,
}

// Keep the previous projection's bits as well: removing a declaration must
// clear its retained state even if no current property mentions the subsystem.
fn published_features(
    split: bool,
    typography: &typography::Typography,
    reset: bool,
    leaf: bool,
) -> u16 {
    debug_assert!(typography.names_published());
    let mut mask = 0;
    if split {
        mask |= Features::SPLIT;
    }
    if reset
        || !typography.overrides.is_empty()
        || typography.stroke.is_some()
        || typography.shadow.is_some()
        || typography.gradient.is_some()
        || !typography.decoration.is_empty()
        || typography.render_mode.is_some()
    {
        mask |= Features::TYPOGRAPHY;
    }
    if leaf {
        mask |= Features::TEXT_LEAF;
    }
    mask
}

#[derive(Default)]
struct InitialPatch {
    text_hash: Option<u64>,
    width: Option<f32>,
    height: Option<f32>,
    background: Option<fret_render::Color>,
    foreground: Option<fret_render::Color>,
    opacity: Option<f32>,
}

impl InitialPatch {
    fn set(&mut self, key: BuiltinProp, value: vm::ValueRef<'_>) -> Option<()> {
        use BuiltinProp::*;
        match key {
            W | H => {
                let vm::SizeValue::Simple(vm::SizeAtom::Length(vm::LengthValue::Unit(
                    vm::LengthUnit::Px,
                    px,
                ))) = value.as_size()?
                else {
                    return None;
                };
                if !px.is_finite() || px < 0. {
                    return None;
                }
                if key == W {
                    self.width = Some(px);
                } else {
                    self.height = Some(px);
                }
            }
            Bg => self.background = Some(value.as_color()?),
            Color => self.foreground = Some(value.as_color()?),
            Opacity => self.opacity = Some(super::number(value)?.clamp(0., 1.)),
            _ => return None,
        }
        Some(())
    }

    fn publish(
        self,
        node: &Retained,
        base: &super::display::Resting,
        tree: &mut UiTree,
        samples: Option<Vec<PropertySample>>,
        motion: motion::Projection,
    ) -> Result<Published, BundleError> {
        let id = node.node;
        if self.width.is_some() || self.height.is_some() {
            tree.set_projected_px_size(id, self.width, self.height)
                .map_err(tree_error)?;
        }
        if let Some(color) = self.background {
            let mut node_mut = tree.node_mut(id).map_err(tree_error)?;
            let target = matches!(
                base.projection,
                super::display::InitialProjection::DynamicSlots {
                    implicit_bg_hit: true,
                    ..
                }
            )
            .then_some(if color.a > 0.0 {
                fret_core::PointerFilter::Pass
            } else {
                fret_core::PointerFilter::IgnoreSelf
            })
            .filter(|&target| base.style.pointer_filter != target);
            if let Some(target) = target {
                node_mut
                    .edit_style(|style| {
                        style.background = color;
                        style.pointer_filter = target;
                    })
                    .map_err(tree_error)?;
            } else {
                node_mut.set_background(color).map_err(tree_error)?;
            }
        }
        if let Some(opacity) = self.opacity {
            tree.node_mut(id)
                .map_err(tree_error)?
                .set_opacity(opacity)
                .map_err(tree_error)?;
        }
        let mut overrides = base.overrides;
        if let Some(color) = self.foreground {
            tree.node_mut(id)
                .map_err(tree_error)?
                .set_text_color(color)
                .map_err(tree_error)?;
            overrides.insert(fret_core::runtime::LayoutNodeFlags::OVERRIDE_COLOR);
        }
        let published = if overrides.is_empty() {
            0
        } else {
            Features::TYPOGRAPHY
        };
        if published != 0 || node.features.has(Features::SEEDED_FOREGROUND) {
            tree.project_node_typography(id, base.metrics, overrides);
        }
        if base.selectable {
            tree.set_text_selectable(id, true);
        }
        let authored_semantics_mask = if base.hidden.is_some() {
            super::semantics::Projection {
                hidden: base.hidden,
                ..Default::default()
            }
            .publish(tree, node)?
        } else {
            0
        };
        Ok(Published {
            published,
            visible: true,
            authored_semantics_mask,
            authored_display: base.style.display_mode,
            projected_text_hash: self.text_hash,
            motion,
            properties: samples.map_or_else(Samples::default, |values| Samples {
                slots: base.slots.clone(),
                values,
            }),
            ..Default::default()
        })
    }
}

#[derive(Default)]
struct Published {
    published: u16,
    faults: LowerFaults,
    visible: bool,
    ensure_visible: Option<smol_str::SmolStr>,
    cursor_asset: Option<[u8; 16]>,
    transform: bool,
    gradient: bool,
    material: bool,
    text_reveal_mask: u16,
    media_mask: u16,
    icon: Option<super::super::resources::IconSample>,
    textures: super::super::resources::NodeTextures,
    authored_pseudo_mask: PseudoState,
    authored_semantics_mask: u32,
    authored_display: DisplayMode,
    projected_text_hash: Option<u64>,
    staged_text_hash: Option<u64>,
    motion: motion::Projection,
    drag: DragConfig,
    properties: Samples,
    host_slot_style: Option<Box<NodeStyle>>,
    scroll_bounce: Option<fret_core::behaviors::ScrollBounceConfig>,
}

fn property_tier(prop: &super::super::Property) -> u16 {
    u16::from(
        prop.guards
            .iter()
            .map(|guard| guard.tier)
            .max()
            .unwrap_or(0),
    )
}

#[derive(Default)]
/// Reusable per-projection storage for ordered skin layers.
pub(in crate::runtime::mount) struct SkinCascade {
    tiers: u8,
    rebuild_before: u16,
    calls: Vec<(usize, ResolvedSkin)>,
    pending: Vec<SkinCall>,
    args: Vec<(usize, UiValue)>,
    params: Vec<(u16, UiValue)>,
}

impl super::super::ScratchBuffer for SkinCascade {
    // A nested spread borrows its parent's resolved slice throughout evaluation.
    const RETAINED: usize = 65;
    fn clear_on_return(&mut self) {
        self.rebuild_before = 0;
        self.calls.clear();
        self.pending.clear();
        self.args.clear();
        self.params.clear();
    }
}

struct ResolvedSkin {
    id: u32,
    params: std::ops::Range<usize>,
    tiers: u8,
}

impl ResolvedSkin {
    fn applies(&self, cascade: Cascade) -> bool {
        match cascade {
            Cascade::All => true,
            Cascade::Resting => self.tiers & 1 != 0,
            Cascade::Response(tier) => self.tiers & (1 << tier) != 0,
        }
    }
}

pub(super) enum Mode<'a> {
    Inspect,
    Project(Option<&'a super::display::Resting>),
}

impl<'a> Projection<'a> {
    pub(super) fn new(
        node: &Retained,
        mount: &MountedBundle,
        tree: &UiTree,
        properties: Option<Vec<PropertySample>>,
        mut control: Option<&'a mut Vec<ControlProperty>>,
        reads: &'a mut ReadScratch,
        mode: Mode<'_>,
    ) -> Self {
        reads.guards.clear();
        let inspect_only = matches!(mode, Mode::Inspect);
        let base = match mode {
            Mode::Project(base) => base,
            Mode::Inspect => None,
        };
        if let Some(properties) = &mut control {
            for property in properties.iter_mut() {
                // Rotate the two buffers: keep the last publication immutable
                // for change detection while the older one can be filled again.
                if property.active {
                    let spare = property.previous.take().flatten();
                    property.previous =
                        Some(std::mem::replace(&mut property.published.value, spare));
                } else {
                    property.previous = None;
                }
                property.active = false;
            }
        }
        use fret_core::{ChangeSource, SeatId, behaviors::FocusCause};
        let mut origin = tree.motion_origin();
        if origin == (ChangeSource::Programmatic, SeatId::PRIMARY) {
            let focused =
                tree.focused_seats()
                    .filter(|(_, target)| {
                        *target == node.node
                            || node.visual_sources.iter().any(|source| {
                                mount.bundle.instances.get(source.instance).is_some_and(
                                    |instance| {
                                        instance
                                            .handles
                                            .get(&source.target)
                                            .is_some_and(|&(_, id)| id == *target)
                                    },
                                )
                            })
                    })
                    .max_by_key(|(seat, _)| tree.focus_revision_for_seat(*seat));
            if let Some((seat, _)) = focused {
                let source = match tree.focus_cause_for_seat(seat) {
                    Some(FocusCause::Navigated | FocusCause::Pointer) => {
                        tree.active_input_device_for_seat(seat).source()
                    }
                    _ => ChangeSource::Programmatic,
                };
                origin = (source, seat);
            } else {
                origin.1 = node
                    .input_role
                    .as_ref()
                    .and_then(|role| {
                        mount
                            .host
                            .inputs
                            .input_roles
                            .iter()
                            .find_map(|(name, seat)| (name == role).then_some(*seat))
                    })
                    .unwrap_or(mount.host.inputs.presentation_seat);
            }
        }
        let mut style = base
            .map_or(&node.defaults.style, |base| &base.style)
            .clone();
        if node.tag == "spacer" {
            let horizontal = spacer_horizontal(node.node, tree);
            let zero = Some(fret_core::layout::AxisSizing::Length(Length::Px(0.0)));
            let fill = Some(fret_core::layout::AxisSizing::Fr(1.0));
            (style.w, style.h) = if horizontal {
                (fill, zero)
            } else {
                (zero, fill)
            };
        }
        let mut typography = typography::Typography::default();
        let mut semantics = super::semantics::Projection::default();
        if let Some(base) = base {
            typography.metrics = base.metrics;
            typography.overrides = base.overrides;
            semantics.hidden = base.hidden;
        }
        Self {
            style,
            faults: mount.host.lower_faults.pending(inspect_only),
            computed: ComputedLengths::default(),
            key: None,
            typography,
            app_foreground: None,
            staged_text: None,
            typography_reset: tree.portal_host(node.node).is_some(),
            units: PixelUnits {
                density: vm::UnitScale::new(mount.host.environment, node.effective_hud_scale),
                view: mount.host.environment.map_or_else(
                    || {
                        let size = tree
                            .local_bounds(tree.interaction_root(node.node))
                            .map_or([0.0; 2], |rect| [rect.width, rect.height]);
                        fret_core::layout::ViewportMetrics::new(size)
                    },
                    |env| env.viewport,
                ),
                basis: fret_core::layout::PercentBasis::MinEdge,
                bounds: tree
                    .local_bounds(node.node)
                    .map_or([0.; 2], |rect| [rect.width, rect.height]),
            },
            hidden: false,
            parent_rtl: tree
                .layout_box_parent(node.node)
                .is_some_and(|parent| layout_direction(tree, parent).is_rtl()),
            border_width_order: [0; 4],
            border_color_order: [0; 4],
            ensure_visible: None,
            cursor_asset: None,
            reduced_transparency: mount
                .host
                .environment
                .is_some_and(|env| env.reduced_transparency),
            split: None,
            scroll_bounce: None,
            editor: node.defaults.editor,
            max_lines: None,
            truncate: fret_core::text::TextOverflow::Clip,
            projected_text_hash: node.projected_text_hash,
            staged_text_hash: None,
            text_reveal: TextReveal::default(),
            selectable: base.is_some_and(|b| b.selectable),
            hit: base.and_then(|b| b.hit),
            media: MediaProjection::new(&node.defaults.kind),
            material: None,
            transform: None,
            semantics,
            seeded_pseudo_mask: PseudoState::empty(),
            seeded_pseudo_bits: PseudoState::empty(),
            preview_pseudo: false,
            local_pseudo_mask: PseudoState::empty(),
            local_pseudo_bits: PseudoState::empty(),
            drag_properties: Default::default(),
            drag_preview: None,
            properties,
            sparse_samples: base.is_some(),
            control_properties: control,
            inspect_only,
            property_origin: StyleOrigin::Inline,
            property_reads: &mut reads.guards,
            read_pool: &mut reads.pool,
            probe: None,
            motion_declared: false,
            motion: motion::Projection::default(),
            mod_usage: ModFrameUsage::default(),
            origin,
        }
    }

    pub(super) fn bind(
        &mut self,
        bundle: &FretBundle,
        (binding, capture, linked): (
            Binding,
            super::Capture,
            Option<&super::display::Declaration>,
        ),
        input: &Inputs<'_>,
        node: &Retained,
        tree: &mut vm::Scratch<'_>,
    ) -> Result<(), BundleError> {
        // Apply policy before any special bindings, pooled values, VM work or resource claims.
        if input.layer.is_some()
            && !self.inspect_only
            && let PropKey::Builtin(prop) = binding.key
            && ((protected_in_high_contrast(prop) && host_contrast(input, tree.tree(), node.node))
                || (prop == BuiltinProp::TextEffect
                    && (input.environment_reduces_motion() || tree.tree().reduced_motion()))
                || (prop == BuiltinProp::BackdropBlur && self.reduced_transparency))
        {
            return Ok(());
        }
        let name = binding.property_name(bundle).ok_or(rom::INVALID)?;
        if node.secret
            && matches!(
                binding.key,
                PropKey::Builtin(BuiltinProp::Text | BuiltinProp::Value)
            )
        {
            self.sample_property(name, binding, input, node, None, linked);
            if !self.inspect_only && node.defaults.editor.is_some() {
                let secret_input = Inputs {
                    allow_secret: input.layer.is_none(),
                    ..*input
                };
                if let Some(staged) = &mut self.staged_text {
                    match vm::evaluate_in_with(
                        bundle,
                        binding.dag,
                        &secret_input,
                        tree,
                        |result, tree| {
                            if let Some(resolved) = result
                                .value()
                                .as_text()
                                .and_then(|text| text.resolve(tree, bundle.text_bytes()))
                            {
                                *staged = Some(StagedEditorText::Secret(
                                    fret_core::runtime::SecretScratch::from_slice(resolved),
                                ));
                            } else {
                                *staged = Some(StagedEditorText::Secret(
                                    fret_core::runtime::SecretScratch::from_slice(""),
                                ));
                            }
                            Ok::<(), BundleError>(())
                        },
                    ) {
                        Ok(outcome) => outcome?,
                        Err(fault) => {
                            self.faults
                                .record(node.node, name, LowerFaultKind::Vm(fault.into()));
                            if fault != vm::VmFault::Budget {
                                *staged = Some(StagedEditorText::Secret(
                                    fret_core::runtime::SecretScratch::from_slice(""),
                                ));
                            }
                        }
                    }
                } else {
                    let mut next_hash = self.projected_text_hash;
                    let mut clear_stale = false;
                    match vm::evaluate_in_with(
                        bundle,
                        binding.dag,
                        &secret_input,
                        tree,
                        |result, tree| {
                            let Some(resolved) = result
                                .value()
                                .as_text()
                                .and_then(|text| text.resolve(tree, bundle.text_bytes()))
                            else {
                                clear_stale = true;
                                return Ok(());
                            };
                            if let Some(origin) =
                                input.store.mounted_text_origin(tree.tree(), node.node)
                            {
                                if tree.tree().accepted_text_revision(node.node)
                                    != Some(origin.revision())
                                {
                                    let owned = zeroize::Zeroizing::new(resolved.to_owned());
                                    tree.live()
                                        .ok_or(rom::INVALID)?
                                        .apply_bound_editor_text(node.node, &owned, origin);
                                }
                                next_hash = None;
                                return Ok(());
                            }
                            let (hash, changed) = paint::secret_editor_text_changed(
                                tree.tree(),
                                node.node,
                                resolved,
                                node.projected_text_hash,
                            );
                            if changed {
                                let owned = zeroize::Zeroizing::new(resolved.to_owned());
                                if paint::set_secret_editor_text(
                                    tree.live().ok_or(rom::INVALID)?,
                                    node.node,
                                    &owned,
                                )? {
                                    next_hash = Some(hash);
                                } else {
                                    self.staged_text_hash = Some(hash);
                                }
                            } else {
                                next_hash = Some(hash);
                            }
                            Ok::<(), BundleError>(())
                        },
                    ) {
                        Ok(outcome) => outcome?,
                        Err(fault) => {
                            self.faults
                                .record(node.node, name, LowerFaultKind::Vm(fault.into()));
                            if fault != vm::VmFault::Budget {
                                clear_stale = true;
                            }
                        }
                    }
                    if clear_stale {
                        if tree
                            .tree()
                            .text_edit(node.node)
                            .is_some_and(|edit| !edit.draft().is_empty())
                        {
                            let _ = paint::set_secret_editor_text(
                                tree.live().ok_or(rom::INVALID)?,
                                node.node,
                                "",
                            )?;
                        }
                        self.staged_text_hash = None;
                        next_hash = None;
                    }
                    self.projected_text_hash = next_hash;
                }
            }
            return Ok(());
        }
        if binding.key.is_directive() && binding.key != PropKey::SplitScope {
            return Ok(());
        }
        if !self.inspect_only
            && self
                .typography
                .pooled(bundle, binding, input, tree, self.units)
            && !self.captures_values()
        {
            return Ok(());
        }
        let text_binding = matches!(
            binding.key,
            PropKey::Builtin(
                BuiltinProp::Text
                    | BuiltinProp::Rich
                    | BuiltinProp::RichText
                    | BuiltinProp::Content
                    | BuiltinProp::Value
            )
        ) && !node.secret
            && tree.tree().text_content(node.node).is_some();
        let projected = ProjectedBinding {
            linked,
            capture,
            binding,
            name,
            text: text_binding,
        };
        if let Some(load) = linked.and_then(|d| d.local)
            && let Some(result) = input.local_value(load, |value| {
                self.apply_bound_value(bundle, projected, input, node, value, tree)
            })
        {
            return result;
        }
        let constant = linked.and_then(|d| d.constant.as_ref());
        if let Some(literal) = constant.and_then(|c| c.literal.get()?.as_ref()) {
            return self.apply_bound_value(
                bundle,
                projected,
                input,
                node,
                literal.bind(bundle, input),
                tree,
            );
        }
        let mod_read = std::cell::Cell::new(false);
        let mut metric_input;
        let input = if matches!(
            binding.key,
            PropKey::Builtin(BuiltinProp::LineHeight | BuiltinProp::TextStyle)
        ) && !input.mount.host.mods.is_empty()
        {
            metric_input = *input;
            metric_input.mod_token_read = Some(&mod_read);
            // A cached scalar has no token provenance. Re-evaluate the metric
            // when overlays can supply a value in the current lexical scope.
            metric_input.reuse_scroll_values = false;
            &metric_input
        } else {
            input
        };
        let evaluated = input.evaluate_style(bundle, binding.dag, tree, |value, tree| {
            if let Some(cache) = constant {
                cache.literal.get_or_init(|| value.literal());
            }
            self.apply_bound_value(bundle, projected, input, node, value, tree)
        });
        match evaluated {
            Ok(outcome) => outcome,
            Err(fault) => {
                self.faults
                    .record(node.node, name, LowerFaultKind::Vm(fault.into()));
                if fault == vm::VmFault::Budget {
                    return Ok(());
                }
                self.sample_property(name, binding, input, node, None, linked);
                if text_binding && let Some(staged) = &mut self.staged_text {
                    *staged = Some(StagedEditorText::default());
                } else if !self.inspect_only
                    && text_binding
                    && tree
                        .tree()
                        .text_content(node.node)
                        .is_some_and(|text| !text.as_str().is_empty())
                {
                    tree.live()
                        .ok_or(rom::INVALID)?
                        .node_mut(node.node)
                        .map_err(tree_error)?
                        .set_text("")
                        .map_err(tree_error)?;
                }
                Ok(())
            }
        }
    }

    #[inline(never)]
    fn apply_bound_value(
        &mut self,
        bundle: &FretBundle,
        ProjectedBinding {
            linked,
            capture,
            binding,
            name,
            text: text_binding,
        }: ProjectedBinding<'_>,
        input: &Inputs<'_>,
        node: &Retained,
        value: vm::ValueRef<'_>,
        tree: &mut vm::Scratch<'_>,
    ) -> Result<(), BundleError> {
        let value = if value.as_length().is_none()
            && matches!(
                bundle.string(binding.name),
                Some("pad" | "padding" | "margin" | "inset")
            )
            && bundle.string(binding.name) != Some(name)
        {
            use fret_loader::schema::insets_record;
            let slot = match name.rsplit('_').next() {
                Some("start") => insets_record::START,
                Some("end") => insets_record::END,
                Some("top") => insets_record::TOP,
                Some("bottom") => insets_record::BOTTOM,
                _ => return Err(rom::INVALID.into()),
            };
            value.field(slot).unwrap_or(value)
        } else {
            value
        };
        if linked.is_none()
            && let Some(prop) = binding.key.builtin()
        {
            let ops = bundle.dag(binding.dag).ok_or(rom::INVALID)?.ops;
            let accepted = prop.accepts_binding(
                &node.tag,
                input.mount.wrapped_controller(node.node),
                value.ty(),
                ops,
            ) || prop.accepts_forwarded_param(value.ty(), ops)
                && node.writebacks.iter().any(|(key, _)| key == name);
            if !accepted {
                return Err(rom::INVALID.into());
            }
        }
        self.capture_value(name, (binding, capture, linked), input, node, value, tree);
        if self.inspect_only {
            if let Some(flag) = binding.key.builtin().and_then(authored_state) {
                self.project_pseudo(flag, value.as_bool());
            }
            return Ok(());
        }
        if let Some(layer) = input.layer {
            if let Some(&resources) = layer.dynamic.get(&binding.dag) {
                charge(
                    &mut self.mod_usage,
                    ModFrameUsage::default().with(|options| options.resources = resources),
                );
            }
            if matches!(
                binding.key,
                PropKey::Builtin(BuiltinProp::BackdropBlur | BuiltinProp::FilterBlur)
            ) {
                let length = self.pixels(value);
                if let PropKey::Builtin(prop) = binding.key {
                    self.style.set_border_box_length(prop.as_str(), &[]);
                }
                let (radius_px, default) =
                    if binding.key == PropKey::Builtin(BuiltinProp::FilterBlur) {
                        (&mut self.style.filter_blur, node.defaults.style.filter_blur)
                    } else {
                        (
                            &mut self.style.backdrop_blur,
                            node.defaults.style.backdrop_blur,
                        )
                    };
                if let Some(radius) = length {
                    let density = self.units.density.surface_dp.max(f32::MIN_POSITIVE);
                    let radius_dp = (radius / density).clamp(0.0, layer.summary.max_blur_radius_dp);
                    *radius_px = radius_dp * density;
                    self.mod_usage.blur_radius_dp = self.mod_usage.blur_radius_dp.max(radius_dp);
                    self.mod_usage.resources.offscreen_layers += u32::from(radius_dp > 0.0);
                } else if value.is_null() == Ok(true) {
                    *radius_px = default;
                }
                return Ok(());
            }
        }
        if text_binding {
            if let Some(staged) = &mut self.staged_text {
                if let Some(text) = value
                    .as_text()
                    .and_then(|text| text.resolve(tree, bundle.text_bytes()))
                {
                    *staged = Some(StagedEditorText::Public(text.into()));
                } else if value.as_span().is_some() || value.span_count().is_some() {
                    return Err(rom::INVALID.into());
                }
                return Ok(());
            }
            let origin = input.store.mounted_text_origin(tree.tree(), node.node);
            return paint::set_text(
                tree.live().ok_or(rom::INVALID)?,
                node,
                bundle,
                value,
                (self.editor.is_some(), origin),
                (
                    node.projected_text_hash,
                    &mut self.projected_text_hash,
                    &mut self.staged_text_hash,
                ),
                self.units,
            );
        }
        if let Some(prop) = binding.key.builtin() {
            self.apply_builtin(prop, Some(binding), input, node, value, tree)?;
        } else if binding.key == PropKey::SplitScope {
            self.split = self.split_config(value);
        } else if let (PropKey::Editor(prop), Some(config)) = (binding.key, &mut self.editor)
            && (prop != super::props::EditorProp::Reveal || (node.secret && input.layer.is_none()))
        {
            project_editor_config(config, prop, value);
        }
        Ok(())
    }

    fn capture_value(
        &mut self,
        name: &str,
        (binding, capture, linked): (
            Binding,
            super::Capture,
            Option<&super::display::Declaration>,
        ),
        input: &Inputs<'_>,
        node: &Retained,
        value: vm::ValueRef<'_>,
        tree: &vm::Scratch<'_>,
    ) {
        if self.captures_values() && !binding.key.is_directive() {
            let (previous, spare) = self
                .control_properties
                .as_mut()
                .and_then(|properties| {
                    properties
                        .iter_mut()
                        .find(|property| property_matches(&node.tag, name, &property.key))
                })
                .map(|property| {
                    (
                        property.previous.as_ref().and_then(Option::as_ref),
                        property.published.value.take(),
                    )
                })
                .unwrap_or_default();
            let convert = || {
                (!node.secret)
                    .then(|| {
                        if self.reduced_transparency && binding.key == PropKey::ScrimBlur {
                            Some(UiValue::F64(0.0))
                        } else {
                            (capture == super::Capture::Keyword)
                                .then(|| control_keyword_value(binding.key, value))
                                .flatten()
                                .or_else(|| {
                                    super::super::events::controller_value(
                                        value,
                                        &input.mount.bundle.record_fields,
                                        tree,
                                        input.image().0,
                                        (previous, spare),
                                        capture == super::Capture::Vec2,
                                        capture == super::Capture::Degrees,
                                    )
                                })
                        }
                    })
                    .flatten()
            };
            let public_value = if let Some(cache) = linked.and_then(|d| d.constant.as_ref()) {
                cache.captured.get_or_init(convert).clone()
            } else {
                convert()
            };
            self.sample_property(name, binding, input, node, public_value, linked);
        }
    }

    fn captures_values(&self) -> bool {
        self.properties.is_some() || self.control_properties.is_some()
    }

    fn sample_property(
        &mut self,
        name: &str,
        binding: Binding,
        input: &Inputs<'_>,
        node: &Retained,
        value: Option<UiValue>,
        linked: Option<&super::display::Declaration>,
    ) {
        if !self.captures_values() {
            return;
        }
        let app_read = matches!(
            self.property_origin,
            StyleOrigin::Caller | StyleOrigin::Inline
        );
        let extra = app_read.then_some((input.instance, binding.dag));
        let reads = self.property_reads.iter().copied().chain(extra);
        let known = input.layer.is_none_or(|layer| {
            layer.bundle.dag(binding.dag).is_some_and(|dag| {
                dag.sources()
                    .all(|source| matches!(source.opcode, OP_LOAD_TOKEN | OP_LOAD_PSEUDO_STATE))
            })
        });
        if let Some(properties) = &mut self.properties {
            let sample = PropertySample {
                key: linked.map_or_else(|| property_key(&node.tag, name), |d| d.key.clone()),
                name: linked.map_or_else(|| smol_str::SmolStr::new(name), |d| d.name.clone()),
                published: PublishedValue {
                    origin: self.property_origin,
                    value: value.clone(),
                    reads: PublishedReads::from_iter_pooled(reads.clone(), self.read_pool),
                    known,
                },
            };
            let previous = match linked {
                Some(_) if self.sparse_samples => None,
                Some(decl) => (decl.slot < properties.len()).then_some(decl.slot),
                None => properties
                    .iter()
                    .position(|property| property.key == sample.key),
            };
            if let Some(index) = previous {
                let old = std::mem::replace(&mut properties[index], sample);
                self.read_pool.recycle(old.published.reads);
                // These two names write one semantic flag. Keep their relative order
                // when a later style layer overrides an earlier declaration.
                if matches!(
                    binding.key,
                    PropKey::Builtin(BuiltinProp::A11y | BuiltinProp::AriaHidden)
                ) {
                    properties[index..].rotate_left(1);
                }
            } else {
                properties.push(sample);
            }
        }
        if let Some(properties) = &mut self.control_properties {
            if let Some(property) = properties
                .iter_mut()
                .find(|property| property_matches(&node.tag, name, &property.key))
            {
                property.active = true;
                property.published.value = value;
                property.published.known = known;
                property.published.origin = self.property_origin;
                property.published.reads.update(reads);
            } else {
                properties.push(ControlProperty {
                    key: property_key(&node.tag, name),
                    active: true,
                    previous: None,
                    published: PublishedValue {
                        origin: self.property_origin,
                        value,
                        reads: reads.collect(),
                        known,
                    },
                });
            }
        }
    }

    fn capture_guards(&mut self, presence: &[super::super::Guard], guards: &[super::super::Guard]) {
        if self.captures_values() {
            self.property_reads.clear();
            self.property_reads.extend(
                presence
                    .iter()
                    .chain(guards)
                    .map(|guard| (Some(guard.instance), guard.dag)),
            );
        }
    }

    fn resolve_skin(
        &mut self,
        id: u32,
        values: &[(usize, UiValue)],
        params: &mut Vec<(u16, UiValue)>,
        input: &Inputs<'_>,
        node: &Retained,
        tree: &mut vm::Scratch<'_>,
    ) -> Result<ResolvedSkin, BundleError> {
        let bundle = input.image.bundle;
        let Some(skin) = input.image.rom.skins.get(&id) else {
            return Err(rom::INVALID.into());
        };
        let owner = input
            .image
            .rom
            .owners
            .get(&skin.owner)
            .ok_or(rom::INVALID)?;
        let start = params.len();
        for (index, parameter) in skin.parameters.iter().enumerate() {
            let slot = parameter.slot;
            let defaults = owner
                .records
                .iter()
                .filter(|record| record.tag == rom::SKIN_PARAM)
                .flat_map(|record| owner.refs(record));
            let value = if let Some((_, value)) = values.iter().find(|(i, _)| *i == index) {
                Some(value.clone())
            } else if let Some(default) =
                defaults.filter(|binding| binding.slot == Some(slot)).last()
            {
                let mut defaults = *input;
                defaults.skin_params = Some(&params[start..]);
                let result =
                    vm::evaluate_in_with(bundle, default.dag, &defaults, tree, |v, tree| {
                        v.value().to_owned_value(tree)
                    })
                    .and_then(|value| value);
                self.faults.vm(node.node, "skin", result)
            } else {
                None
            };
            if let Some(value) = value {
                params.push((slot, value));
            }
        }
        let mut tiers = 1 << input.inherited_tier;
        for record in &owner.records {
            match record.tag {
                rom::WHEN => {
                    tiers |= 1
                        << input
                            .inherited_tier
                            .max(record.flags & fret_loader::WHEN_TIER_MASK)
                }
                // A spread can contribute responses from a different owner.
                rom::SKIN_SPREAD => tiers |= (0b1111u8 << input.inherited_tier) & 0b1111,
                _ => {}
            }
        }
        Ok(ResolvedSkin {
            id,
            params: start..params.len(),
            tiers,
        })
    }

    fn apply_skin(
        &mut self,
        call: &ResolvedSkin,
        resolved: &[(u16, UiValue)],
        input: &Inputs<'_>,
        node: &Retained,
        tree: &mut vm::Scratch<'_>,
        depth: usize,
    ) -> Result<(), BundleError> {
        MountLimitResource::SkinDepth.check(depth + 1, 64)?;
        let skin = &input.image.rom.skins[&call.id];
        let owner = &input.image.rom.owners[&skin.owner];
        let params = &resolved[call.params.clone()];
        let mut scope = self.projected_inputs(input, node, tree.tree());
        scope.skin_params = Some(params);
        if skin.row(params, scope.pseudo).is_none() {
            return Ok(());
        }
        scope.skin = Some(skin);
        self.apply_body(owner, 0, &scope, node, tree, depth + 1)
    }

    fn directive(
        &mut self,
        owner: &rom::Owner,
        index: usize,
        input: &Inputs<'_>,
        node: &Retained,
        tree: &mut vm::Scratch<'_>,
    ) -> Result<(), BundleError> {
        if self.inspect_only {
            return Ok(());
        }
        let (bundle, _) = input.image();
        if input.layer.is_some() && host_contrast(input, tree.tree(), node.node) {
            return Ok(());
        }
        if bundle.string(owner.records[index].symbol) == Some("material") {
            if matches!(node.defaults.kind, NodeKind::Box) {
                let projected = material::project(
                    owner.directive_bindings(index),
                    input,
                    tree.live().ok_or(rom::INVALID)?,
                );
                if input.layer.is_none() || projected.is_some() {
                    self.material = projected;
                }
            }
            return Ok(());
        }
        // A later playhead must not overwrite protected App paint after publication.
        if input.layer.is_some()
            && (input.environment_reduces_motion() || tree.tree().reduced_motion())
        {
            return Ok(());
        }
        self.motion_declared = true;
        self.motion.collect(owner, index, input, node, tree)
    }

    fn apply_body(
        &mut self,
        owner: &rom::Owner,
        parent: usize,
        input: &Inputs<'_>,
        node: &Retained,
        tree: &mut vm::Scratch<'_>,
        depth: usize,
    ) -> Result<(), BundleError> {
        MountLimitResource::StyleDepth.check(depth + 1, 128)?;
        let (bundle, _) = input.image();
        let pools = input.layer.map_or(input.image.pools, |layer| &layer.pools);
        if let Some(&geometry) = pools.contrast_bodies.get(&(owner.id, parent))
            && let Some(tree) = tree.live()
        {
            tree.watch_theme_contrast(node.node, geometry);
        }
        for (index, record) in owner.children(parent) {
            match record.tag {
                fret_loader::RomRecordTag::PartSkin if input.skin_part == Some(record.symbol) => {
                    let local = Inputs {
                        skin_part: None,
                        ..*input
                    };
                    self.apply_body(owner, index, &local, node, tree, depth + 1)?;
                }
                // Root spreads may introduce a part. Other root declarations
                // never escape onto the descendant selected by that part.
                _ if input.skin_part.is_some()
                    && !matches!(
                        record.tag,
                        rom::SKIN_BODY | rom::SKIN_LEAF_BODY | rom::WHEN | rom::SKIN_SPREAD
                    ) =>
                {
                    continue;
                }
                rom::PROPERTY if input.cascade.includes(input.inherited_tier) => {
                    for binding in owner.refs(record) {
                        self.bind(
                            bundle,
                            (
                                binding,
                                super::Capture::link(
                                    node.tag_spec(input.mount),
                                    &node.tag,
                                    bundle,
                                    binding,
                                ),
                                None,
                            ),
                            &self.projected_inputs(input, node, tree.tree()),
                            node,
                            tree,
                        )?;
                    }
                }
                rom::DIRECTIVE if input.cascade.includes(input.inherited_tier) => {
                    for (index, record) in owner.children(index) {
                        if record.tag == rom::DIRECTIVE_ATTACHMENT {
                            self.directive(
                                owner,
                                index,
                                &self.projected_inputs(input, node, tree.tree()),
                                node,
                                tree,
                            )?;
                        }
                    }
                }
                rom::SKIN_BODY | rom::SKIN_LEAF_BODY => {
                    self.apply_body(owner, index, input, node, tree, depth + 1)?
                }
                rom::WHEN => {
                    let Some(&dag) = owner.payload(record).first() else {
                        continue;
                    };
                    let mut current = self.projected_inputs(input, node, tree.tree());
                    let contrast = pools.contrast_guards.contains(&dag);
                    if record.flags & fret_loader::WHEN_AUTO_DISABLED != 0
                        && current
                            .pseudo
                            .state
                            .contains(fret_core::PseudoState::DISABLED)
                    {
                        continue;
                    }
                    current.inherited_tier = current
                        .inherited_tier
                        .max(record.flags & fret_loader::WHEN_TIER_MASK);
                    if matches!(current.cascade, Cascade::Resting) && current.inherited_tier != 0
                        || matches!(current.cascade,Cascade::Response(t) if current.inherited_tier>t)
                    {
                        continue;
                    }
                    if current
                        .override_guards
                        .and_then(|guards| guards.get(&dag))
                        .is_some_and(|guard| !guard.matches(current.pseudo))
                    {
                        continue;
                    }
                    let skin_guard = current.skin.map(|skin| {
                        skin.row(current.skin_params.unwrap_or_default(), current.pseudo)
                            .and_then(|row| row.get(&dag).copied())
                    });
                    let selected = match skin_guard {
                        Some(None) => Ok(Some(false)),
                        Some(Some(false)) => Ok(Some(true)),
                        _ if contrast => contrast_guard(&current, dag, node.node, tree),
                        _ => current.evaluate_style(bundle, dag, tree, |value, _| value.as_bool()),
                    };
                    if self.faults.vm(node.node, "when", selected).flatten() == Some(true) {
                        let records_reads =
                            self.captures_values() && self.property_origin == StyleOrigin::Caller;
                        if records_reads {
                            self.property_reads.push((input.instance, dag));
                        }
                        let nested = Inputs {
                            inherited_tier: current.inherited_tier,
                            ..*input
                        };
                        let result = self.apply_body(owner, index, &nested, node, tree, depth + 1);
                        if records_reads {
                            self.property_reads.pop();
                        }
                        result?;
                    }
                }
                rom::SKIN_SPREAD if input.layer.is_none() => {
                    let &[id] = owner.payload(record) else {
                        return Err(rom::INVALID.into());
                    };
                    let mut scratch =
                        super::super::LocalScratch::checkout(&input.mount.scratch.skin_cascade);
                    let values = &mut scratch.value.args;
                    for binding in owner.children(index).flat_map(|(_, arg)| owner.refs(arg)) {
                        let Some(slot) = binding.slot else { continue };
                        let result = input
                            .evaluate_style(bundle, binding.dag, tree, |value, tree| {
                                value.to_owned_value(tree)
                            })
                            .and_then(|value| value);
                        // The same spread feeds every later response layer. Charge
                        // a failed argument only in the layer that declared it.
                        match result {
                            Ok(value) => values.push((usize::from(slot), value)),
                            Err(fault) if input.cascade.includes(input.inherited_tier) => {
                                self.faults.record(
                                    node.node,
                                    "skin",
                                    LowerFaultKind::Vm(fault.into()),
                                );
                            }
                            Err(_) => {}
                        }
                    }
                    let call = self.resolve_skin(
                        id,
                        values,
                        &mut scratch.value.params,
                        input,
                        node,
                        tree,
                    )?;
                    self.apply_skin(&call, &scratch.value.params, input, node, tree, depth + 1)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn projected_inputs<'b>(
        &self,
        input: &Inputs<'b>,
        node: &Retained,
        tree: &UiTree,
    ) -> Inputs<'b> {
        let mut input = *input;
        if let Some(host) = input.pseudo_subject {
            input.pseudo = projected_pseudo(
                input.mount,
                tree,
                &input.mount.bundle.nodes[host],
                self.preview_pseudo,
            );
            input.rtl = input.pseudo.packed & (1 << 6) != 0;
            return input;
        }
        if !self.local_pseudo_mask.is_empty()
            || !self.seeded_pseudo_mask.is_empty()
            || self.style.direction != LayoutDirection::Inherit
        {
            let mask = self.seeded_pseudo_mask | self.local_pseudo_mask;
            let bits = (self.seeded_pseudo_bits - self.local_pseudo_mask) | self.local_pseudo_bits;
            let local = resolve_authored_pseudo(tree, node, mask, bits);
            input.pseudo = projected_pseudo_from(
                input.mount,
                tree,
                node,
                self.preview_pseudo,
                local,
                self.style.direction,
            );
        }
        if self.style.direction != LayoutDirection::Inherit
            || node.visual_sources.iter().any(|s| s.mask & (1 << 6) != 0)
        {
            input.rtl = input.pseudo.packed & (1 << 6) != 0;
        }
        input
    }

    fn enforce_mod_accessibility(&mut self, state: PseudoState, contrast: bool) {
        if !contrast {
            return;
        }
        if !state.contains(PseudoState::FOCUS_VISIBLE) {
            return;
        }
        use fret_render::Color;
        let bg = self.style.background;
        let luminance = |c: Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
        let paint = self.style.decoration.get_or_insert_default();
        let uncertain = bg.a < 1.0 || paint.gradient.is_some() || self.media.has_background_image();
        let l = luminance(bg);
        let ring = luminance(paint.ring_color);
        if paint.ring_width >= self.units.density.surface_dp
            && paint.ring_color.a >= 0.95
            && (uncertain || (l.max(ring) + 0.05) >= 3.0 * (l.min(ring) + 0.05))
        {
            return;
        }
        paint.ring_width = 2.0 * self.units.density.surface_dp;
        paint.ring_color = if uncertain {
            // Linear 0.18 clears 4.5:1 against both white and black backdrops.
            Color::from_linear(0.18, 0.18, 0.18, 1.0)
        } else if l > 0.179 {
            Color::BLACK
        } else {
            Color::WHITE
        };
    }

    pub(super) fn complete_style(&mut self, is_text_leaf: bool) {
        use fret_core::PointerFilter;
        if is_text_leaf
            && (self.max_lines.is_some() || self.truncate != fret_core::text::TextOverflow::Clip)
            && self.style.w.is_none()
            && !self.computed.has_width()
        {
            self.style.w = Some(fret_core::layout::AxisSizing::ShrinkableFit {
                min: Length::Px(0.0),
            });
        }
        if let Some(hit) = self.hit {
            self.style.pointer_filter = hit;
        } else if self.style.pointer_filter == PointerFilter::IgnoreSelf
            && (self.selectable
                || self.material.is_some()
                || self.media.has_background_image()
                || self.style.background.a > 0.0
                || self
                    .style
                    .decoration
                    .as_ref()
                    .is_some_and(|paint| paint.gradient.is_some()))
        {
            self.style.pointer_filter = PointerFilter::Pass;
        }
        if self.selectable && self.style.focus_mode == fret_core::FocusMode::None {
            self.style.focus_mode = fret_core::FocusMode::Click;
        }
        if self.reduced_transparency {
            self.style.set_border_box_length("backdrop_blur", &[]);
            self.style.backdrop_blur = 0.0;
        }
    }

    fn complete_motion(&mut self, retained: &Retained) -> Result<bool, BundleError> {
        use fret_core::behaviors::{Curve, TransitionSpec};

        self.motion
            .complete(&self.style, self.transform.unwrap_or_default())?;
        let motion = &mut self.motion.effects;
        let gradient = self
            .style
            .decoration
            .as_ref()
            .is_some_and(|decoration| decoration.gradient.is_some());
        if retained.gradient || gradient {
            motion.transition(
                MotionProperty::Background,
                TransitionSpec::new(0.0, Curve::Linear),
            );
        }
        motion.finish();
        Ok(gradient)
    }

    fn publish(
        mut self,
        retained: &Retained,
        visible: bool,
        deferred: bool,
        tree: &mut UiTree,
        computed: &mut ComputedStyles,
        preserve_entrances: bool,
    ) -> Result<Published, BundleError> {
        self.complete_style(matches!(retained.defaults.kind, NodeKind::Text(_)));
        let material = self.material.is_some();
        if let Some(material) = self.material.take() {
            material.publish(tree, retained.node)?;
        } else if retained.material {
            material::clear(tree, retained.node, &retained.defaults.kind)?;
        }
        let has_motion = retained.motion.is_some()
            || retained.gradient
            || self
                .style
                .decoration
                .as_ref()
                .is_some_and(|d| d.gradient.is_some())
            || self.motion_declared;
        let gradient = has_motion && self.complete_motion(retained)?;
        let node = retained.node;
        if has_motion {
            self.motion
                .publish_flip(tree, node, retained.motion.as_deref());
        }
        let empty = Effects::default();
        let old = retained
            .motion
            .as_deref()
            .map_or(&empty, |motion| &motion.effects);
        let motion = &mut self.motion.effects;
        let origin = self.origin;
        if has_motion {
            motion.remove_replaced_animations(tree, node, old, origin, preserve_entrances);
            if retained.visible {
                motion.set_transitions(tree, node, old);
            } else {
                empty.set_transitions(tree, node, old);
            }
        }
        let split_lead = self.style.w == Some(fret_core::layout::AxisSizing::SplitLead);
        let authored_display = self.style.display_mode;
        let mut target = tree.node_mut(node).map_err(tree_error)?;
        let host_slot_style = if retained.host_slot.is_some() {
            let resolved =
                self.computed
                    .resolve_style(self.style, self.units.density, node, &mut self.faults);
            computed.remove(&node);
            if retained.host_slot_style.as_deref() == Some(&resolved) {
                target.recycle_style_projection(resolved);
                None
            } else {
                let snapshot = Box::new(resolved.clone());
                target.set_style(resolved).map_err(tree_error)?;
                Some(snapshot)
            }
        } else {
            self.computed.publish(
                self.style,
                self.units.density,
                &mut target,
                computed,
                &mut self.faults,
            )?;
            None
        };
        if let Some(key) = self.key {
            match key {
                Some(key) => target.set_key(key).map_err(tree_error)?,
                None => target.clear_key().map_err(tree_error)?,
            }
        }
        if retained.transform || self.transform.is_some() {
            target
                .set_transform(self.transform.unwrap_or_default())
                .map_err(tree_error)?;
        }
        let published = published_features(
            self.split.is_some() || split_lead,
            &self.typography,
            self.typography_reset,
            self.max_lines.is_some() || self.truncate != fret_core::text::TextOverflow::Clip,
        );
        let dirty = retained.features.published() | published;
        if dirty & Features::SPLIT != 0 {
            tree.set_split_scope(node, self.split).map_err(tree_error)?;
            tree.set_split_lead(node, split_lead).map_err(tree_error)?;
        }
        if dirty & Features::TYPOGRAPHY != 0 {
            tree.project_node_typography(node, self.typography.metrics, self.typography.overrides);
            tree.set_app_foreground_baseline(node, self.app_foreground);
            tree.set_node_typography_reset(node, self.typography_reset);
            self.typography.publish_paints(tree, node);
        }
        if let Some(config) = self.editor {
            tree.set_text_input(node, Some(config));
        }
        if tree.text_content(node).is_some() {
            tree.set_text_selectable(node, self.selectable);
        }
        let cleared_pseudo = retained.authored_pseudo_mask - self.local_pseudo_mask;
        for flag in [
            PseudoState::DISABLED,
            PseudoState::READ_ONLY,
            PseudoState::SELECTED,
            PseudoState::CHECKED,
            PseudoState::INVALID,
        ] {
            if self.local_pseudo_mask.contains(flag) {
                tree.set_pseudo_state(node, flag, self.local_pseudo_bits.contains(flag));
            } else if cleared_pseudo.contains(flag) {
                tree.set_pseudo_state(node, flag, false);
            }
        }
        let authored_semantics_mask = self.semantics.publish(tree, retained)?;
        if self.max_lines.is_some() || self.truncate != fret_core::text::TextOverflow::Clip {
            let text = fret_core::runtime::TextLeafPayload::default().with(|payload| {
                payload.max_lines = self.max_lines;
                payload.truncate = self.truncate != fret_core::text::TextOverflow::Clip;
                payload.text_overflow = self.truncate;
            });
            tree.set_node_text_leaf_options(node, text);
        } else if dirty & Features::TEXT_LEAF != 0 {
            tree.clear_node_text_leaf_options(node);
        }
        let text_reveal_mask = self
            .text_reveal
            .publish(tree, node, retained.text_reveal_mask)?;
        let icon = self.media.icon_sample();
        let textures = self.media.texture_samples();
        let media_mask = self.media.publish(tree, node, retained.media_mask)?;
        if has_motion {
            if !retained.visible {
                motion.set_transitions(tree, node, &empty);
            }
            motion.apply_exit_animations(tree, node, old);
            motion.play_animations(
                tree,
                node,
                retained.visible.then_some(old),
                deferred,
                origin,
                preserve_entrances,
            );
        }
        if !visible && let Some(properties) = self.control_properties {
            for property in properties.iter_mut() {
                property.active = false;
            }
        }
        Ok(Published {
            published,
            faults: self.faults,
            visible,
            ensure_visible: self.ensure_visible,
            cursor_asset: self.cursor_asset,
            transform: self.transform.is_some(),
            gradient,
            material,
            text_reveal_mask,
            media_mask,
            icon,
            textures,
            authored_pseudo_mask: self.local_pseudo_mask,
            authored_semantics_mask,
            authored_display,
            projected_text_hash: self.projected_text_hash,
            staged_text_hash: self.staged_text_hash,
            motion: self.motion,
            drag: if visible {
                DragConfig::from_properties(&self.drag_properties, |_| self.drag_preview)
            } else {
                DragConfig::default()
            },
            properties: if visible {
                self.properties.unwrap_or_default().into()
            } else {
                Samples::default()
            },
            host_slot_style,
            scroll_bounce: self.scroll_bounce,
        })
    }
}
