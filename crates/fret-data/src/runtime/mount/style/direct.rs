//! An inline declaration has the same ordinal in props and in the captured
//! samples when it has no competing layers, guards or duplicate targets.
use fret_core::{NodeKind, layout::Length, runtime::StrRef};
use fret_loader::schema::BuiltinProp;

use super::super::{Property, dirty::Features, paint, tree_error};
use super::*;
use crate::patch::TagSpec;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::runtime::mount) enum Capture {
    #[default]
    Plain,
    /// Inherited skin selector restricted to this part symbol.
    SkinPart {
        symbol: u32,
        host: usize,
    },
    Vec2,
    Degrees,
    Keyword,
}

impl Capture {
    pub(in crate::runtime::mount) fn link(
        spec: Option<&TagSpec>,
        tag: &str,
        bundle: &FretBundle,
        binding: Binding,
    ) -> Self {
        if matches!(
            binding.key,
            PropKey::Keyword(_) | PropKey::Builtin(BuiltinProp::Align)
        ) {
            return Self::Keyword;
        }
        if tag == "radial_menu" && binding.key == PropKey::StartAngle {
            return Self::Degrees;
        }
        if binding.key == PropKey::PlacementPoint
            || spec.is_some_and(|spec| {
                let Some(name) = bundle.string(binding.name) else {
                    return false;
                };
                let key = property_key(tag, name);
                spec.properties()
                    .find(|p| property_key(tag, p.name()) == key)
                    .is_some_and(|p| {
                        p.kind() == crate::schema::PropType::Value(crate::ValueKind::Vec2)
                    })
            })
        {
            Self::Vec2
        } else {
            Self::Plain
        }
    }
}

impl Retained {
    pub(in crate::runtime::mount) fn tag_spec<'a>(
        &self,
        mount: &'a MountedBundle,
    ) -> Option<&'a TagSpec> {
        mount
            .bundle
            .tags
            .entries
            .get(self.registered_tag?.get() as usize - 1)
    }

    pub(in crate::runtime::mount) fn plain_display(&self) -> bool {
        matches!(
            self.tag.as_str(),
            "row" | "col" | "text" | "frame" | "stack"
        ) && !self.host_container
            && self.wire == fret_loader::WireAttachment::ABSENT
            && self.wrapped_symbol.is_none()
            && self.part_name.is_none()
            && self.self_part.is_none()
            && self.parts.is_empty()
            && self.writebacks.is_empty()
            && self.gates.is_empty()
            && self.visual_sources.is_empty()
            && self.theme_scope.is_none()
            && !self.portal_host
            && !self.secret
            && self.defaults.editor.is_none()
            && !self.exiting
            && !self.material
            && !self.gradient
            && self.motion.is_none()
    }
}

/// A bit per dynamic declaration. Zero means a static template. Wider or
/// ambiguous templates use the normal cascade.
#[derive(Debug, Copy, Clone, PartialEq)]
pub(in crate::runtime::mount) struct DirectPlan(u32);

impl DirectPlan {
    pub(in crate::runtime::mount) const CASCADE: Self = Self(u32::MAX);
    pub(in crate::runtime::mount) const STATIC: Self = Self(0);

    pub(in crate::runtime::mount) fn link(bundle: &FretBundle, props: &[Property]) -> Self {
        use BuiltinProp::*;
        if props.len() > 32 {
            return Self::CASCADE;
        }
        let mut mask = 0;
        let mut text = false;
        for (slot, prop) in props.iter().enumerate() {
            let Some(key) = prop.binding.key.builtin() else {
                return Self::CASCADE;
            };
            if prop.directive.is_some()
                || !prop.guards.is_empty()
                || props[..slot]
                    .iter()
                    .any(|p| p.binding.key == prop.binding.key)
                || matches!(key, Text | Content) && std::mem::replace(&mut text, true)
            {
                return Self::CASCADE;
            }
            let Some(dag) = bundle.dag(prop.binding.dag) else {
                return Self::CASCADE;
            };
            if dag.sources().len() == 0 {
                if !matches!(
                    key,
                    Key | Text
                        | Content
                        | W
                        | H
                        | Bg
                        | Opacity
                        | Color
                        | Radius
                        | AlignX
                        | AlignY
                        | Wrap
                        | MaxLines
                        | Pad
                        | PadX
                        | PadY
                        | Gap
                        | Hit
                ) || !dag.ops.as_chunks::<8>().0.iter().all(|op| {
                    matches!(
                        op[0],
                        OP_CONST_SCALAR
                            | fret_loader::OP_CONST_COLOR
                            | fret_loader::OP_CONSTRUCT_SIZE
                    )
                }) {
                    return Self::CASCADE;
                }
            } else {
                if !matches!(key, Text | Content | W | H | Bg | Opacity)
                    // Pseudo reads have no source entry. Inputs::base also lacks
                    // the cascade's selector, theme and scroll samples.
                    || dag.ops.as_chunks::<8>().0.iter().any(|op| matches!(op[0],
                        OP_LOAD_PSEUDO_STATE | OP_LOAD_TOKEN | OP_LOAD_I18N | OP_LOAD_CONTAINER
                            | OP_LOAD_SCROLL_PROGRESS | OP_LOAD_SCROLL_CAN_SCROLL | OP_HAS_SLOT | OP_IS_PROVIDED
                    ))
                    || !dag.sources().all(|s| {
                        matches!(
                            s.opcode,
                            OP_LOAD_EXTERN | OP_LOAD_PARAM | OP_LOAD_STATE | OP_LOAD_CONTEXT
                        )
                    })
                {
                    return Self::CASCADE;
                }
                mask |= 1 << slot;
            }
        }
        Self(mask)
    }
}

#[derive(Default)]
struct DirectPatch {
    text: Option<(usize, StrRef)>,
    shared_text: Option<std::sync::Arc<str>>,
    width: Option<(usize, f32)>,
    height: Option<(usize, f32)>,
    background: Option<(usize, fret_render::Color)>,
    opacity: Option<(usize, f32, UiValue)>,
}

impl MountedBundle {
    pub(in crate::runtime::mount) fn display_plan(
        &self,
        index: usize,
        tree: &UiTree,
    ) -> DirectPlan {
        let node = &self.bundle.nodes[index];
        let tables = &self.bundle.lifecycle.tables;
        let id = node.node;
        if node.direct == DirectPlan::CASCADE
            || node.features.published() & Features::SPLIT != 0
            || node.authored_display.is_none()
            || !node.visible
            || !node.plain_display()
            || self.bundle.sandbox.is_some()
            || !self.host.mods.is_empty()
            || self.bundle.lifecycle.attachments.sites.contains_key(&index)
            || !self.bundle.choreography.is_empty()
            || self.bundle.lifecycle.queries.has_subscribers()
            || self
                .bundle
                .lifecycle
                .structure
                .caller_styles
                .contains_key(&index)
            || tables.inspected_node.is_some_and(|stamp| stamp.node() == id)
            || tables.pseudo_previews.contains_key(&id)
            || tables.transition_values.contains_key(&id)
            // A removed grid placement must also restore authored flow and clip.
            || !self.bundle.virtual_windows.is_empty()
            || self.scratch.updating_theme
            || self.scratch.updating_environment
            || tree.text_edit(id).is_some()
            || tree.animation_running(id)
            || node.effective_hud_scale != self.hud_factor(node.theme_parent)
        {
            DirectPlan::CASCADE
        } else {
            node.direct
        }
    }

    fn direct_patch(
        &self,
        index: usize,
        store: &DataStore,
        tree: &mut UiTree,
        mut mask: u32,
    ) -> Option<DirectPatch> {
        let node = &self.bundle.nodes[index];
        let id = node.node;
        let bundle = &self.bundle.program;
        let samples = if self.host.inputs.capture_properties {
            let samples = self.bundle.lifecycle.tables.properties.get(&id)?;
            if samples.len() != node.props().len() {
                return None;
            }
            Some(samples)
        } else {
            None
        };
        let mut patch = DirectPatch::default();
        let mut input = Inputs::base(self, store, None, Some(index), Some(tree));
        // There is at most one text slot. Evaluate it last so a rejected
        // numeric or paint patch never consumes the frame's text arena.
        let mut deferred_text = None;
        while mask != 0 || deferred_text.is_some() {
            let slot = if mask == 0 {
                deferred_text.take()?
            } else {
                let slot = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                slot
            };
            let prop = &node.props()[slot];
            input.instance = Some(node.prop_instance(prop));
            let binding = prop.binding;
            let key = binding.key.builtin()?;
            if mask != 0 && matches!(key, BuiltinProp::Text | BuiltinProp::Content) {
                deferred_text = Some(slot);
                continue;
            }
            // DirectPlan excludes skins and duplicate properties, so inline
            // declarations and properties have identical ordinals.
            let local = node
                .initial
                .as_ref()
                .and_then(|plan| plan.declarations.get(slot)?.local);
            // Resolve the writable slot before any live mutation. A static
            // winner or a mismatched frame requires the ordinary cascade.
            let (slot, previous) = if let Some(samples) = samples {
                let slot = samples.dynamic_index(slot)?;
                let sample = samples.values.get(slot)?;
                if sample.published.reads
                    != super::super::inspection::PublishedReads::Frame(input.instance?, binding.dag)
                    || !sample.published.known
                {
                    return None;
                }
                (slot, sample.published.value.as_ref())
            } else {
                (slot, None)
            };
            input
                .evaluate_display(binding.dag, local, tree, |value, tree| {
                    if value.is_null() == Ok(true) {
                        return None;
                    }
                    match key {
                        BuiltinProp::Text | BuiltinProp::Content => {
                            let text = value.as_text()?;
                            if !matches!(tree.kind(id), Some(NodeKind::Text(_)))
                                || text.inline_slot().is_some()
                            {
                                return None;
                            }
                            let next = text.resolve(tree, bundle.text_bytes())?;
                            if tree.text_content(id)?.as_str() != next
                                || samples.is_some()
                                    && previous.and_then(UiValue::as_str) != Some(next)
                            {
                                let reference = match text {
                                    vm::Text::Ref(reference) => reference,
                                    vm::Text::Shared(s) => {
                                        if samples.is_some() {
                                            patch.shared_text = Some(s.clone());
                                        }
                                        tree.push_scratch_str(s)?
                                    }
                                    vm::Text::Borrowed(s) => tree.push_scratch_str(s)?,
                                    _ => return None,
                                };
                                patch.text = Some((slot, reference));
                            }
                        }
                        BuiltinProp::W | BuiltinProp::H => {
                            let vm::SizeValue::Simple(vm::SizeAtom::Length(vm::LengthValue::Unit(
                                vm::LengthUnit::Px,
                                px,
                            ))) = value.as_size()?
                            else {
                                return None;
                            };
                            if !px.is_finite() || px < 0.0 {
                                return None;
                            }
                            if previous != Some(&UiValue::Length(Length::Px(px))) {
                                if key == BuiltinProp::W {
                                    patch.width = Some((slot, px));
                                } else {
                                    patch.height = Some((slot, px));
                                }
                            }
                        }
                        BuiltinProp::Bg => {
                            let color = value.as_color()?;
                            if previous != Some(&UiValue::Color(color)) {
                                if node.defaults.style.pointer_filter
                                    == fret_core::PointerFilter::IgnoreSelf
                                {
                                    let prev_visible = match previous {
                                        Some(UiValue::Color(prev)) => prev.a > 0.0,
                                        _ => tree.style(id)?.background.a > 0.0,
                                    };
                                    let explicit_hit = node
                                        .props()
                                        .iter()
                                        .find(|p| {
                                            p.binding.key == PropKey::Builtin(BuiltinProp::Hit)
                                        })
                                        .and_then(|p| {
                                            super::super::rom::literal(bundle, p.binding.dag)
                                        })
                                        .is_some_and(|c| {
                                            matches!(
                                                c.value,
                                                crate::runtime::bundle::ConstantValue::Bits(bits)
                                                    if bits == blake3_64(b"opaque")
                                                        || bits == blake3_64(b"force")
                                                        || bits == blake3_64(b"passthrough")
                                                        || bits == blake3_64(b"none")
                                            )
                                        });
                                    if prev_visible != (color.a > 0.0) && !explicit_hit {
                                        return None;
                                    }
                                }
                                patch.background = Some((slot, color));
                            }
                        }
                        BuiltinProp::Opacity => {
                            let opacity = number(value)?.clamp(0., 1.);
                            let sample = value.to_owned_value(tree).ok()?;
                            if previous != Some(&sample) {
                                patch.opacity = Some((slot, opacity, sample));
                            }
                        }
                        _ => return None,
                    }
                    Some(())
                })
                .ok()??;
        }
        Some(patch)
    }

    pub(super) fn publish_direct(
        &mut self,
        index: usize,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<bool, BundleError> {
        let plan = self.display_plan(index, tree);
        if plan == DirectPlan::CASCADE || plan == DirectPlan::STATIC {
            return Ok(false);
        }
        let Some(patch) = self.direct_patch(index, store, tree, plan.0) else {
            return Ok(false);
        };
        let node = &mut self.bundle.nodes[index];
        let id = node.node;
        let mut samples = if self.host.inputs.capture_properties {
            self.bundle.lifecycle.tables.properties.get_mut(&id)
        } else {
            None
        };
        let mut changed = false;
        let mut record = |slot: usize, value: UiValue| {
            if let Some(samples) = samples.as_mut() {
                let previous = &mut samples.values[slot].published.value;
                if previous.as_ref() != Some(&value) {
                    *previous = Some(value);
                    changed = true;
                }
            }
        };
        if let Some((slot, text)) = patch.text {
            let rom = self.bundle.program.text_bytes();
            let resolved = tree.resolve_str(rom, text).ok_or(rom::INVALID)?;
            node.projected_text_hash =
                (!node.is_display_site()).then(|| paint::text_content_hash(resolved));
            if self.host.inputs.capture_properties {
                record(
                    slot,
                    patch
                        .shared_text
                        .map_or_else(|| resolved.into(), UiValue::Str),
                );
            }
            tree.set_node_text_from_str_ref(id, rom, text);
        }
        if patch.width.is_some() || patch.height.is_some() {
            let mut axis = |(slot, px)| {
                record(slot, UiValue::Length(Length::Px(px)));
                px
            };
            tree.set_projected_px_size(id, patch.width.map(&mut axis), patch.height.map(axis))
                .map_err(tree_error)?;
        }
        if let Some((slot, color)) = patch.background {
            tree.node_mut(id)
                .map_err(tree_error)?
                .set_background(color)
                .map_err(tree_error)?;
            record(slot, UiValue::Color(color));
        }
        if let Some((slot, opacity, sample)) = patch.opacity {
            tree.node_mut(id)
                .map_err(tree_error)?
                .set_opacity(opacity)
                .map_err(tree_error)?;
            record(slot, sample);
        }
        if changed {
            self.bundle
                .lifecycle
                .control_changes
                .pending()
                .changed_properties
                .insert(id);
        }
        Ok(true)
    }
}
