//! Structure-of-Arrays retained [`UiTree`] with `O(dirty)` invalidation tracking.

use crate::tree::NodeCapabilities as Caps;
use std::{
    iter::successors,
    ops::{Index, IndexMut},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use bitflags::bitflags;
use fret_render::{
    Affine2d, Color, ColorMatrix, Corners, Icon, MaterialId, NineSliceInsets, NineSliceStyle, Rect,
    SpriteRadialFill, StrokeLineCap, StrokeLineJoin, TextureFit, TextureId, TexturePaint, UvRect,
    map_sprite_local_to_uv,
};
use rustc_hash::{FxHashMap, FxHashSet};
use slotmap::{Key, SecondaryMap, SlotMap, SparseSecondaryMap, new_key_type};
use smallvec::SmallVec;
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;

use crate::behaviors::{FocusState, LayerStack, MotionProperty, MotionState, ScopeTree};
use crate::input::{CursorIcon, InputState};
use crate::layout::{Direction, Display, LayoutDirection, LayoutState};
use crate::lifecycle::Transition;
use crate::observe::{InvalidationCause, Observation};
use crate::removals::Removals;
use crate::semantics::{A11yChange, A11yChanges, SemanticsNode, SemanticsRole};
use crate::state::{DiagnosticBuffer, OccupantTable};
pub use crate::state::{PseudoChange, PseudoState};
use crate::{
    spatial::{SpatialCache, multiply_matrices},
    text::{
        RichText, TextContent, TextEditState, TextPresentation, TextStyle, TextVerticalAlign,
        VisibleCharsMode,
    },
    value::{UiValue, update, update_str},
};

new_key_type! {
    /// Stable generational identifier for a retained UI node.
    pub struct NodeId;
}

/// Process-unique identity for the tree that owns a set of node IDs.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct TreeId(u64);

static NEXT_IDENTITY: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_identity() -> u64 {
    let mut id = NEXT_IDENTITY.load(Ordering::Relaxed);
    loop {
        assert!(id < u64::MAX, "identity space exhausted");
        let next = id + 1;
        match NEXT_IDENTITY.compare_exchange_weak(id, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return id,
            Err(current) => id = current,
        }
    }
}

bitflags! {
    /// Fine-grained invalidation bits per node.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct DirtyFlags: u8 {
        /// Authored or derived style needs recomputing.
        const STYLE  = 1 << 0;
        /// Geometry may have changed and requires layout.
        const LAYOUT = 1 << 1;
        /// Paint extraction must refresh the node's draw output.
        const PAINT  = 1 << 2;
        /// Hit testing must refresh its geometry or routing state.
        const HIT    = 1 << 3;
        /// Semantic consumers need to refresh the node's projection.
        const A11Y   = 1 << 4;
        /// All currently defined invalidations.
        const ALL    = Self::STYLE.bits() | Self::LAYOUT.bits() | Self::PAINT.bits() | Self::HIT.bits() | Self::A11Y.bits();
    }
}

use DirtyFlags as Dirty;

const STYLE_LAYOUT: Dirty = Dirty::ALL.difference(Dirty::A11Y);
const TOPOLOGY_DIRTY: Dirty = Dirty::ALL.difference(Dirty::STYLE);
const PAINT_HIT: Dirty = Dirty::PAINT.union(Dirty::HIT);
const PAINT_A11Y: Dirty = Dirty::PAINT.union(Dirty::A11Y);
const TEXT_LAYOUT: Dirty = Dirty::LAYOUT.union(Dirty::PAINT);

records! {
    #[derive(Clone, Copy, PartialEq, Eq, Default)]
    #[repr(u8)]
    /// Governs the routes that may move focus to a node.
    pub enum FocusMode {
        /// Excludes the node from focus.
        #[default]
        None,
        /// Admits pointer focus outside sequential navigation.
        Click,
        /// Admits pointer, keyboard, gamepad, and accessibility focus.
        All,
        /// Reserves focus for accessibility and explicit focus requests.
        Accessibility,
    }
    #[derive(Clone, Copy, PartialEq, Eq, Default)]
    /// Picking and propagation policy for pointer routes through a node.
    pub enum PointerFilter {
        /// Allows normal picking and propagation.
        #[default] Pass,
        /// Omits the node from picking while allowing its descendants to be picked.
        IgnoreSelf,
        /// Omits the node and its descendants from picking.
        IgnoreTree,
        /// Stops non-scroll pointer input from bubbling to outer nodes.
        Stop,
        /// Stops wheel and trackpad input from bubbling to outer nodes.
        StopScroll,
    }
    #[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
    #[repr(u8)]
    /// High-level pointer hit-testing policy for a retained node.
    ///
    /// [`Self::Solid`] preserves Freeze A's default [`PointerFilter`] picking. [`Self::Auto`]
    /// opts into ADR-0029 safe leaf defaults: decorative [`NodeKind::Icon`] and
    /// [`NodeKind::Sprite`] leaves without explicit pointer handlers or focusability resolve
    /// to [`Self::None`], while interactive icons/sprites and other primitives hit-test normally.
    pub enum HitMode {
        /// Hit-tests the node's rendered contour governed by [`PointerFilter`] (Freeze A default).
        #[default]
        Solid = 0,
        /// Hit-tests the node's full rectangular bounding box regardless of corner rounding.
        Bounds = 1,
        /// Resolves decorative icon/sprite leaves without pointer handlers or focus to [`Self::None`].
        Auto = 2,
        /// Excludes the node itself from pointer hit-testing while allowing descendants/siblings to hit.
        None = 3,
    }
    #[derive(Clone, PartialEq)]
    /// Compact node kind distinguishing rendering and interaction semantics.
    pub enum NodeKind {
        /// Layout and decoration primitive without an intrinsic payload.
        Box,
        /// Plain UTF-8 text.
        Text(SmolStr),
        /// Text with styling spans and optional in-flow inline boxes.
        RichText(Arc<RichText>),
        /// A monochrome vector icon fitted to the content box and painted with `color`.
        Icon(Icon),
        /// Texture image with optional nine-slice scaling.
        Sprite {
            /// Host-resolved texture handle.
            texture: TextureId,
            /// Subrectangle sampled from the texture.
            uv: UvRect,
            /// Slice boundaries used to preserve edges when the image is resized.
            nine_slice: Option<NineSliceInsets>,
        },
        /// Region for externally produced imagery and optional content-local input.
        Viewport {
            /// Current content texture, if one has been supplied.
            texture: Option<TextureId>,
            /// Subrectangle sampled from the assigned texture.
            uv: UvRect,
            /// Enables viewport hit reports for admitted pointer input.
            interactive: bool,
            /// Mapping of content into the viewport's box.
            fit: TextureFit,
        },
        /// An insertion point for caller-owned draws in the active render pass.
        RenderSlot {
            /// Numeric slot token interpreted by the presenter.
            id: u32,
        },
        /// Draw using a host-registered material.
        Custom {
            /// Material requested by this node.
            material: MaterialId,
            /// Number of vertices to draw. Zero skips extraction.
            vertex_count: u32,
        },
    }
}

impl From<bool> for FocusMode {
    fn from(focusable: bool) -> Self {
        if focusable { Self::All } else { Self::None }
    }
}

const _: () = assert!(std::mem::size_of::<NodeKind>() <= 48);

macro_rules! typed_value {
    ($value:expr, $kind:ident) => {
        match $value {
            UiValue::$kind(value) => Some(*value),
            _ => None,
        }
    };
}

impl NodeKind {
    /// Creates a custom material node with the instanced-quad vertex count.
    pub const fn custom(material: MaterialId) -> Self {
        Self::Custom {
            material,
            vertex_count: 4,
        }
    }

    /// Creates a viewport with aspect-preserving contain fit.
    pub const fn viewport(texture: Option<TextureId>, uv: UvRect, interactive: bool) -> Self {
        Self::Viewport {
            texture,
            uv,
            interactive,
            fit: TextureFit::Contain,
        }
    }

    accessors! {
        /// Applies a property to a compatible primitive.
        #[must_use]
        pub fn apply_property(&mut self, name: &str, value: &UiValue) -> bool = self.update_property(name, value).is_some();
        /// Borrows the payload of a plain or rich text primitive.
        pub fn text_content(&self) -> Option<TextContent<'_>> = match self {
            Self::Text(text) => Some(TextContent::Plain(text)),
            Self::RichText(text) => Some(TextContent::Rich(text)),
            _ => None,
        };
    }
    fn update_property(&mut self, name: &str, value: &UiValue) -> Option<bool> {
        use UiValue as V;
        Some(match (name, self) {
            ("value", Self::Text(text)) => match value {
                V::Str(value) => update_str(text, value),
                V::I64(value) => update(text, format_smolstr!("{value}")),
                V::U64(value) => update(text, format_smolstr!("{value}")),
                V::F64(value) => update(text, format_smolstr!("{value}")),
                V::Bool(value) => update(text, format_smolstr!("{value}")),
                _ => update(text, SmolStr::default()),
            },
            ("texture", Self::Sprite { texture, .. }) => update(
                texture,
                if *value == V::Null {
                    TextureId(0)
                } else {
                    typed_value!(value, Texture)?
                },
            ),
            ("texture", Self::Viewport { texture, .. }) => update(
                texture,
                if *value == V::Null {
                    None
                } else {
                    Some(typed_value!(value, Texture)?).filter(|id| id.0 != 0)
                },
            ),
            ("uv", Self::Sprite { uv, .. } | Self::Viewport { uv, .. }) => {
                if *value == V::Null {
                    return Some(update(uv, UvRect::FULL));
                }
                let [u0, v0, u1, v1] = typed_value!(value, Vec4)?;
                update(uv, UvRect { u0, v0, u1, v1 })
            }
            ("nine-slice", Self::Sprite { nine_slice, .. }) => {
                let widths = if *value == V::Null {
                    [0.0; 4]
                } else {
                    value.as_vec4()?
                };
                let mut insets = NineSliceInsets::from_array(widths);
                insets.inset_scale = nine_slice.unwrap_or_default().inset_scale;
                update(
                    nine_slice,
                    (insets != NineSliceInsets::default()).then_some(insets),
                )
            }
            ("inset-scale", Self::Sprite { nine_slice, .. }) => {
                let mut insets = nine_slice.unwrap_or_default();
                insets.inset_scale = if *value == V::Null {
                    NineSliceInsets::default().inset_scale
                } else {
                    let scale = value.pixel_scalar()?;
                    if scale <= 0.0 {
                        return None;
                    }
                    scale
                };
                update(
                    nine_slice,
                    (insets != NineSliceInsets::default()).then_some(insets),
                )
            }
            ("interactive", Self::Viewport { interactive, .. }) => update(
                interactive,
                if *value == V::Null {
                    false
                } else {
                    typed_value!(value, Bool)?
                },
            ),
            ("fit", Self::Viewport { fit, .. }) => {
                update(fit, texture_fit(value, TextureFit::Contain)?)
            }
            ("id", Self::RenderSlot { id }) => update(
                id,
                if *value == V::Null {
                    0
                } else {
                    u32::try_from(typed_value!(value, I64)?).ok()?
                },
            ),
            ("icon-path", Self::Icon(icon)) => match value {
                V::Null => icon.set_path_data(std::iter::empty()),
                V::Str(path) => icon.set_path_data(std::iter::once(path.as_ref())),
                V::List(paths) if paths.iter().all(|path| matches!(path, V::Str(_))) => {
                    icon.set_path_data(paths.iter().filter_map(V::as_str))
                }
                _ => return None,
            },
            ("view-box", Self::Icon(icon)) => icon.set_view_box(icon_view_box(value)?),
            ("stroke-width", Self::Icon(icon)) => {
                let width = if *value == V::Null {
                    0.0
                } else {
                    value.pixel_scalar()?
                };
                icon.set_logical_stroke_width(width)
            }
            ("stroke-linecap", Self::Icon(icon)) => {
                let cap = match (value, value.as_str()) {
                    (V::Null, _) | (_, Some("round")) => StrokeLineCap::Round,
                    (_, Some("butt")) => StrokeLineCap::Butt,
                    (_, Some("square")) => StrokeLineCap::Square,
                    _ => return None,
                };
                icon.set_stroke_line_cap(cap)
            }
            ("stroke-linejoin", Self::Icon(icon)) => {
                let join = match (value, value.as_str()) {
                    (V::Null, _) | (_, Some("round")) => StrokeLineJoin::Round,
                    (_, Some("bevel")) => StrokeLineJoin::Bevel,
                    (_, Some("miter")) => StrokeLineJoin::Miter,
                    _ => return None,
                };
                icon.set_stroke_line_join(join)
            }
            ("fill-rule", Self::Icon(icon)) => {
                let even_odd = match (value, value.as_str()) {
                    (V::Null, _) | (_, Some("nonzero")) => false,
                    (_, Some("evenodd")) => true,
                    _ => return None,
                };
                icon.set_even_odd_fill(even_odd)
            }
            ("material", kind) => {
                let material = MaterialId(if *value == V::Null {
                    if !matches!(kind, Self::Custom { .. }) {
                        return Some(false);
                    }
                    0
                } else {
                    typed_value!(value, I64)?.try_into().ok()?
                });
                match kind {
                    Self::Custom {
                        material: current, ..
                    } => update(current, material),
                    _ => update(kind, Self::custom(material)),
                }
            }
            ("vertex-count", Self::Custom { vertex_count, .. }) => update(
                vertex_count,
                if *value == V::Null {
                    4
                } else {
                    typed_value!(value, I64)?.try_into().ok()?
                },
            ),
            _ => return None,
        })
    }
}

fn icon_view_box(value: &UiValue) -> Option<Rect> {
    let [x, y, width, height] = match value {
        UiValue::Null => return Some(Icon::DEFAULT_VIEW_BOX),
        UiValue::Vec4(coords) => *coords,
        UiValue::Str(text) => {
            let mut coords = text
                .split(|c: char| c.is_ascii_whitespace() || c == ',')
                .filter(|c| !c.is_empty());
            let mut view_box = [0.0; 4];
            for component in &mut view_box {
                *component = coords.next()?.parse().ok()?;
            }
            if coords.next().is_some() {
                return None;
            }
            view_box
        }
        _ => return None,
    };
    (width > 0.0
        && height > 0.0
        && [x, y, x + width, y + height]
            .into_iter()
            .all(f32::is_finite))
    .then_some(Rect::new(x, y, width, height))
}

macro_rules! fields_with_defaults {
    ($(#[$meta:meta])* $name:ident { $($(#[$doc:meta])* $field:ident: $ty:ty = $default:expr,)+ }) => {
        $(#[$meta])* pub struct $name { $($(#[$doc])* pub $field: $ty,)+ }
        impl Default for $name {
            fn default() -> Self { Self { $($field: $default,)+ } }
        }
    };
}

macro_rules! parse_enum {
    ($value:ident, $ty:ident, $($name:pat => $variant:ident),+ $(,)?) => {
        match $value.as_str()? { $($name => $ty::$variant,)+ _ => return None }
    };
}

pub(crate) use parse_enum;

mod bulk;
#[doc(hidden)]
pub use bulk::SubtreeBatch;
pub(crate) mod exit;
pub use exit::{PanelExit, PanelPresence};
mod item_group;
mod mod_runtime;
mod node;
mod paint_slots;
pub(crate) mod text_scratch;
pub(crate) mod theme_scope;
pub use mod_runtime::{ModFrameDiagnostic, ModFrameUsage, ModRuntimeId};
pub use paint_slots::ThemedBackground;
pub use theme_scope::{TextColorSpec, ThemeLayoutProperty, ThemeMetricValue, ThemeScopeDiff};
pub(crate) mod style;
pub use node::NodeMut;
use style::StyleColumns;
pub use style::{ClipPath, CornerRadiusMode, NodeStyle};

bitflags! {
    /// Monotone over one slot generation. Only spawning a new node clears bits.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(crate) struct NodeCapabilities: u32 {
        const MOUNT = 1 << 0;
        const VISUAL_LINKS = 1 << 1;
        const ACTIVE_DESCENDANT = 1 << 2;
        const DESCRIPTIONS = 1 << 3;
        const ANNOUNCEMENTS = 1 << 4;
        const WAKE = 1 << 5;
        const INPUT = 1 << 6;
        const FOCUS = 1 << 7;
        const MOTION = 1 << 8;
        const EXIT = 1 << 9;
        const PARKED_PANEL = 1 << 10;
        const ITEM_GROUP = 1 << 11;
        const THEME = 1 << 12;
        const SCROLL_MOTION = 1 << 13;
        const KEYED = 1 << 14;
        const OCCUPANT = 1 << 15;
        const CHILDREN = 1 << 16;
        const TEXT = 1 << 17;
        const STATE = 1 << 18;
        const SEMANTICS = 1 << 19;
        const PAINT = 1 << 20;
        const SCROLL = 1 << 21;
        const SURFACE = 1 << 22;
        const LAID_OUT = 1 << 23;
        const TYPOGRAPHY = 1 << 24;
    }
}

const SECRET_NODE_BIT: u32 = 1 << 30;
const OPTICAL_STACK_BIT: u32 = 1 << 31;
const NODE_LINKS_FLAG_BITS: u32 = OPTICAL_STACK_BIT | SECRET_NODE_BIT;

#[derive(Debug, Default)]
pub(crate) struct NodeLinks {
    pub(crate) parent: Option<NodeId>,
    // Scoped wake leases and accessibility subscriptions register through &UiTree.
    // Publication uses their own locks. Retirement has exclusive tree access.
    // High bits cache mutable per-node booleans at 0 B/node:
    // - `OPTICAL_STACK_BIT`: multi-child vertical column stack stopping optical cap-height trim
    // - `SECRET_NODE_BIT`: authored `SemanticsFlags::SECRET` on this node
    capabilities: std::sync::atomic::AtomicU32,
}

impl NodeLinks {
    pub(crate) fn capabilities(&self) -> Caps {
        Caps::from_bits_retain(self.capabilities.load(Ordering::Relaxed) & !NODE_LINKS_FLAG_BITS)
    }

    pub(crate) fn is_optical_stack(&self) -> bool {
        (self.capabilities.load(Ordering::Relaxed) & OPTICAL_STACK_BIT) != 0
    }

    pub(crate) fn set_optical_stack(&mut self, stacked: bool) -> bool {
        let bits = self.capabilities.get_mut();
        let old = (*bits & OPTICAL_STACK_BIT) != 0;
        if old == stacked {
            return false;
        }
        if stacked {
            *bits |= OPTICAL_STACK_BIT;
        } else {
            *bits &= !OPTICAL_STACK_BIT;
        }
        true
    }

    pub(crate) fn is_secret(&self) -> bool {
        (self.capabilities.load(Ordering::Relaxed) & SECRET_NODE_BIT) != 0
    }

    pub(crate) fn set_secret(&mut self, secret: bool) -> bool {
        let bits = self.capabilities.get_mut();
        let old = (*bits & SECRET_NODE_BIT) != 0;
        if old == secret {
            return false;
        }
        if secret {
            *bits |= SECRET_NODE_BIT;
        } else {
            *bits &= !SECRET_NODE_BIT;
        }
        true
    }

    pub(crate) fn note(&self, cap: Caps) {
        if !self.capabilities().contains(cap) {
            self.capabilities.fetch_or(cap.bits(), Ordering::Relaxed);
        }
    }
}

impl UiTree {
    pub(crate) fn note(&self, id: NodeId, cap: Caps) {
        if let Some(link) = self.links.get(id) {
            link.note(cap);
        }
    }
}

records! {
    #[derive(Clone, Copy)]
    #[derive(PartialEq)]
    pub(crate) struct MaterialParameters { pub bytes: [u8; 64], pub len: u8 }
    #[derive(Error, PartialEq, Eq)]
    #[non_exhaustive]
    /// Errors produced by tree mutations.
    pub enum TreeError {
        /// A layer could not resolve its anchor, parent, or presenting surface.
        #[error("invalid layer anchor, parent, or surface")] InvalidLayer,
        /// A container query registration violates its bounds or layout scope.
        #[error("invalid container query registration")] InvalidContainerQuery,
        /// The mount reached the supplied maximum number of overlays.
        #[error("mount overlay limit of {0} exceeded")] MountOverlayLimit(usize),
        /// The mount reached the supplied maximum number of timers.
        #[error("mount timer limit of {0} exceeded")] MountTimerLimit(usize),
        /// The mount's interaction scope no longer admits new work.
        #[error("mount interaction scope has retired")] MountRetired,
        /// An operation received a registry associated with another tree.
        #[error("widget registry belongs to a different tree")] ForeignTree,
        /// A supplied node ID does not identify a live retained node.
        #[error("node does not exist")] MissingNode,
        /// Reparenting would create a cycle.
        #[error("cannot reparent a node beneath itself or its descendant")] CycleDetected,
        /// Reparenting would combine subtrees owned by different Mod mounts.
        #[error("cannot reparent across Mod ownership")] ModOwnershipConflict,
        /// The proposed ordering does not contain exactly the current children.
        #[error("children must be a permutation of the existing child list")] InvalidChildOrder,
        /// A material parameter block exceeds the inline payload capacity.
        #[error("material parameters exceed 64 bytes")] MaterialParametersTooLarge,
        /// The requested operation requires a custom material primitive.
        #[error("node does not use a custom material")] NotCustomMaterial,
        /// The requested operation requires a sprite primitive.
        #[error("node is not a sprite")] NotSprite,
        /// A packed atlas region failed validation.
        #[error("invalid packed atlas region")] InvalidAtlasRegion,
        /// The requested operation requires a viewport primitive.
        #[error("node is not a viewport")] NotViewport,
        /// The supplied color matrix contains a non-finite coefficient.
        #[error("color matrix coefficients must be finite")] InvalidColorMatrix,
        /// Coordinates were non-finite or the viewport's content extent was non-positive.
        #[error("node geometry must be finite and viewport extents must be positive")] InvalidGeometry,
        /// The operation requires the editor to settle or cancel its IME composition first.
        #[error("text is composing")] TextComposing,
    }
}

type NodeMap<T> = SecondaryMap<NodeId, T>;

/// A dense column written on each insertion into `links`. Callers validate generations
/// against the owning slot map before looking up an ID received from outside the tree.
#[derive(Debug)]
pub(crate) struct DenseColumn<T>(Vec<T>);

impl<T> Default for DenseColumn<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> DenseColumn<T> {
    fn reserve_slots(&mut self, slots: usize) {
        if self.0.is_empty() {
            self.0.reserve_exact(slots);
            return;
        }
        let capacity = self.0.capacity();
        if slots > capacity {
            let grown = capacity.saturating_add((capacity / 4).max(8)).max(slots);
            let next = if std::alloc::Layout::array::<T>(grown).is_ok() {
                grown
            } else {
                slots
            };
            self.0.reserve_exact(next - self.0.len());
        }
    }

    pub(crate) fn get(&self, id: NodeId) -> Option<&T> {
        self.0.get(slot_index(id))
    }

    pub(crate) fn get_mut(&mut self, id: NodeId) -> Option<&mut T> {
        self.0.get_mut(slot_index(id))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn iter(&self) -> impl Iterator<Item = &T> {
        self.0.iter()
    }

    pub(crate) fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.0.iter_mut()
    }
}

impl<T: Copy> DenseColumn<T> {
    pub(crate) fn insert(&mut self, id: NodeId, value: T) {
        self.insert_with_fill(id, value, value);
    }

    pub(crate) fn insert_with_fill(&mut self, id: NodeId, value: T, fill: T) {
        let index = slot_index(id);
        if index >= self.0.len() {
            let capacity = self.0.capacity();
            if index >= capacity {
                let next = (capacity + (capacity / 4).max(8)).max(index + 1);
                self.0.reserve_exact(next - self.0.len());
            }
            self.0.resize(index + 1, fill);
        }
        self.0[index] = value;
    }
}

impl<T> Index<NodeId> for DenseColumn<T> {
    type Output = T;

    fn index(&self, id: NodeId) -> &T {
        &self.0[slot_index(id)]
    }
}

impl<T> IndexMut<NodeId> for DenseColumn<T> {
    fn index_mut(&mut self, id: NodeId) -> &mut T {
        &mut self.0[slot_index(id)]
    }
}

fn slot_index(id: NodeId) -> usize {
    id.data().as_ffi() as u32 as usize
}

/// Boxes have no payload. Other kinds are packed by row, with a slot-indexed
/// lookup that is allocated only when the tree first stores a payload.
#[derive(Debug, Default)]
pub(crate) struct KindColumn {
    indices: DenseColumn<u32>,
    payloads: Vec<(NodeId, NodeKind)>,
    text_leaves: SparseSecondaryMap<NodeId, text_scratch::TextLeaf>,
}

impl KindColumn {
    fn row(&self, id: NodeId) -> Option<usize> {
        let row = *self.indices.get(id)? as usize;
        let (owner, _) = self.payloads.get(row)?;
        (*owner == id).then_some(row)
    }

    pub(crate) fn get(&self, id: NodeId) -> Option<&NodeKind> {
        Some(&self.payloads[self.row(id)?].1)
    }

    pub(crate) fn get_mut(&mut self, id: NodeId) -> Option<&mut NodeKind> {
        let row = self.row(id)?;
        Some(&mut self.payloads[row].1)
    }

    fn insert_payload(&mut self, id: NodeId, kind: NodeKind) {
        debug_assert!(!matches!(kind, NodeKind::Box));
        assert!(
            self.payloads.len() < u32::MAX as usize,
            "node kind column exhausted"
        );
        let row = self.payloads.len() as u32;
        self.indices.insert_with_fill(id, row, u32::MAX);
        self.payloads.push((id, kind));
    }

    fn remove(&mut self, id: NodeId) {
        if let Some(row) = self.row(id) {
            if !self.text_leaves.is_empty() {
                self.text_leaves.remove(id);
            }
            self.indices[id] = u32::MAX;
            self.payloads.swap_remove(row);
            if let Some((moved, _)) = self.payloads.get(row) {
                self.indices[*moved] = row as u32;
            }
        }
        debug_assert!(!self.text_leaves.contains_key(id));
    }

    fn edit<R>(&mut self, id: NodeId, edit: impl FnOnce(&mut NodeKind) -> R) -> R {
        if let Some(kind) = self.get_mut(id) {
            let result = edit(kind);
            if matches!(kind, NodeKind::Box) {
                self.remove(id);
            }
            return result;
        }
        let mut kind = NodeKind::Box;
        let result = edit(&mut kind);
        if !matches!(kind, NodeKind::Box) {
            self.insert_payload(id, kind);
        }
        result
    }

    fn iter(&self) -> impl Iterator<Item = (NodeId, &NodeKind)> {
        self.payloads.iter().map(|(id, kind)| (*id, kind))
    }
}

impl Index<NodeId> for KindColumn {
    type Output = NodeKind;

    fn index(&self, id: NodeId) -> &NodeKind {
        self.get(id).unwrap_or(&NodeKind::Box)
    }
}

pub(crate) fn release_column<T>(
    record: &mut dyn FnMut(&'static str, &mut dyn FnMut()),
    name: &'static str,
    column: T,
) {
    let mut column = Some(column);
    record(name, &mut || drop(column.take()));
}

macro_rules! accessors {
    ($($(#[$doc:meta])* $vis:vis fn $name:ident$(<$generic:ident>)?($($args:tt)*) -> $out:ty = $body:expr;)*) => {
        $($(#[$doc])* $vis fn $name$(<$generic>)?($($args)*) -> $out { $body })*
    };
}
pub(crate) use accessors;

macro_rules! records {
    ($(#[derive($($derive:ident),*)] $(#[$doc:meta])* $vis:vis $kind:ident $name:ident $body:tt $(;)?)*) => {
        $(records!(@item #[derive(Debug, $($derive),*)] $(#[$doc])* $vis $kind $name $body);)*
    };
    (@item $(#[$meta:meta])* $vis:vis struct $name:ident ($($field:tt)*)) => {
        $(#[$meta])* $vis struct $name($($field)*);
    };
    (@item $(#[$meta:meta])* $vis:vis $kind:ident $name:ident {$($fields:tt)*}) => {
        $(#[$meta])* $vis $kind $name { $($fields)* }
    };
}
pub(crate) use records;

#[derive(Debug)]
struct KeyEntry {
    name: SmolStr,
    slot: usize,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct SurfacePaint {
    pub content: u64,
    pub ink: u64,
    pub ink_extent: u64,
}

const SURFACE_PAINT_CONTENT: u8 = 1 << 0;
const SURFACE_PAINT_INK: u8 = 1 << 1;
const SURFACE_PAINT_INK_EXTENT: u8 = 1 << 2;
const SURFACE_PAINT_ALL: u8 = SURFACE_PAINT_CONTENT | SURFACE_PAINT_INK | SURFACE_PAINT_INK_EXTENT;

// Declare node columns and subtree cleanup together.
macro_rules! tree_columns {
    (
        maps { $($map_vis:vis $map:ident [$map_cap:ident]: $value:ty
            $(=> $doc:literal $get:ident -> $out:ty $([$($method:ident),+])?)?,)* }
        sets { $($set_vis:vis $set:ident [$set_cap:ident],)* }
        fields { $($field_vis:vis $field:ident: $ty:ty,)* }
        groups { $($group_vis:vis $group:ident: $group_ty:ty,)* }
    ) => {
        /// Retained nodes and interaction state for one hostless UI tree.
        ///
        /// Use [`NodeMut`] to edit live nodes and [`UiTree::dispatch`] to route input on
        /// a presenting root. The caller supplies layout constraints, assets, and time.
        #[derive(Debug)]
        pub struct UiTree {
            id: TreeId,
            $($map_vis $map: $value,)*
            $($set_vis $set: FxHashSet<NodeId>,)*
            $($field_vis $field: $ty,)*
            $($group_vis $group: $group_ty,)*
        }
        impl Default for UiTree {
            fn default() -> Self {
                Self {
                    id: TreeId(next_identity()),
                    $($map: Default::default(),)*
                    $($set: Default::default(),)*
                    $($field: Default::default(),)*
                    $($group: Default::default(),)*
                }
            }
        }
        impl UiTree {
            $($(#[doc = $doc] pub fn $get(&self, id: NodeId) -> $out { self.$map.get(id)$($(.$method())+)? })?)*
            fn clear_columns(&mut self, id: NodeId, caps: Caps) {
                if caps.contains(Caps::SEMANTICS) && self.links[id].set_secret(false) {
                    self.secret_node_count -= 1;
                }
                if caps.contains(Caps::PAINT) && !self.styles.sizing.virtual_offsets.is_empty() {
                    self.styles.sizing.virtual_offsets.remove(id);
                }
                self.styles.remove(id);
                self.kinds.remove(id);
                if caps.contains(Caps::KEYED) { self.remove_key_index(id); }
                debug_assert!(!self.keys.contains_key(id));
                debug_assert!(!self.child_lists.contains_key(id));
                $(
                    if caps.contains(Caps::$map_cap) && !self.$map.is_empty() {
                        self.$map.remove(id);
                    }
                    debug_assert!(!self.$map.contains_key(id), "unmarked {}", stringify!($map));
                )*
                $(
                    if caps.contains(Caps::$set_cap) && !self.$set.is_empty() {
                        self.$set.remove(&id);
                    }
                    debug_assert!(!self.$set.contains(&id), "unmarked {}", stringify!($set));
                )*
            }

            /// Drains an owned tree one column at a time for allocator diagnostics. Call `release`
            /// inside the allocation sample for each column. Shared allocations are charged when
            /// the final retained owner is released.
            #[doc(hidden)]
            pub fn release_heap_columns(self, mut record: impl FnMut(&'static str, &mut dyn FnMut())) {
                $(release_column(&mut record, stringify!($map), self.$map);)*
                $(release_column(&mut record, stringify!($set), self.$set);)*
                $(release_column(&mut record, stringify!($field), self.$field);)*
                $(self.$group.release_heap_columns(&mut record);)*
            }
        }
    };
}

tree_columns! {
    maps {
        pub(crate) text_styles [TEXT]: SparseSecondaryMap<NodeId, TextStyle>
            => "Borrows the node's explicit text style, when one is set." text_style -> Option<&TextStyle>,
        pub(crate) text_glyph_modifiers [TEXT]: SparseSecondaryMap<NodeId, crate::text::TextGlyphModifier>
            => "Borrows the node's paint-only glyph callback." text_glyph_modifier -> Option<&crate::text::TextGlyphModifier>,
        pub(crate) text_alignments [TEXT]: SparseSecondaryMap<NodeId, TextVerticalAlign>,
        pub(crate) material_parameters [PAINT]: SparseSecondaryMap<NodeId, MaterialParameters>,
        pub(crate) material_paint_leases [PAINT]: SparseSecondaryMap<NodeId, crate::MaterialPaintLease>,
        pub(crate) pseudo [STATE]: NodeMap<PseudoState>
            => "Returns the node's effective pseudo state, including inherited state." pseudo_state -> PseudoState [copied, unwrap_or_default],
        pub(crate) local_pseudo [STATE]: SparseSecondaryMap<NodeId, PseudoState>,
        pub(crate) pseudo_watches [STATE]: SparseSecondaryMap<NodeId, crate::state::PseudoWatch>,
        pub(crate) state_attrs [STATE]: SparseSecondaryMap<NodeId, crate::state::StateAttrs>,
        pub(crate) state_attr_watches [STATE]: SparseSecondaryMap<NodeId, crate::state::StateAttrWatch>,
        pub(crate) focus_within [STATE]: SparseSecondaryMap<NodeId, crate::state::FocusWithin>,
        pub(crate) transforms [PAINT]: SparseSecondaryMap<NodeId, Transform2d>
            => "Returns the current retained visual transform, when present." transform -> Option<Transform2d> [copied],
        transform_origin_sources [PAINT]: SparseSecondaryMap<NodeId, TransformOriginSources>,
        pub(crate) layer_projections [PAINT]: SparseSecondaryMap<NodeId, LayerProjection>,
        nonzero_z_children [CHILDREN]: SparseSecondaryMap<NodeId, usize>,
        pub(crate) scroll_offsets [SCROLL]: SparseSecondaryMap<NodeId, [f64; 2]>
            => "Returns the horizontal and vertical logical scroll offsets at full precision." scroll_offset_f64 -> [f64; 2] [copied, unwrap_or_default],
        pub(crate) scroll_scene_origins [SCROLL]: SparseSecondaryMap<NodeId, [f64; 2]>,
        pub(crate) scroll_content_extents [SCROLL]: SparseSecondaryMap<NodeId, [f32; 2]>,
        pub(crate) scroll_progress_limits [SCROLL]: SparseSecondaryMap<NodeId, [f32; 2]>,
        viewport_contents [SCROLL]: SparseSecondaryMap<NodeId, [f32; 2]>,
        surface_paint [SURFACE]: SparseSecondaryMap<NodeId, SurfacePaint>,
        viewport_shrink [SCROLL]: SparseSecondaryMap<NodeId, f32>,
        sprite_fits [PAINT]: SparseSecondaryMap<NodeId, TextureFit>
            => "Returns the sprite fit, or the default fit when no override is stored." sprite_fit -> TextureFit [copied, unwrap_or_default],
        nine_slice_styles [PAINT]: SparseSecondaryMap<NodeId, NineSliceStyle>
            => "Returns the sprite's nine-slice painting policy or its default." nine_slice_style -> NineSliceStyle [copied, unwrap_or_default],
        sprite_radial_fills [PAINT]: SparseSecondaryMap<NodeId, SpriteRadialFill>
            => "Returns the optional radial mask used to paint the sprite." sprite_radial_fill -> Option<SpriteRadialFill> [copied],
        pub(crate) color_matrices [PAINT]: SparseSecondaryMap<NodeId, ColorMatrix>
            => "Borrows the node's explicit color filter, when one is installed." color_matrix -> Option<&ColorMatrix>,
        backdrop_saturations [PAINT]: SparseSecondaryMap<NodeId, f32>,
        pub(crate) texture_resources [PAINT]: SparseSecondaryMap<NodeId, crate::TextureResource>,
        pub(crate) atlas_regions [PAINT]: SparseSecondaryMap<NodeId, crate::resource::SpriteAtlasBinding>,
        pub(crate) semantics [SEMANTICS]: SparseSecondaryMap<NodeId, SemanticsNode>,
        pub(crate) debug_origins [SEMANTICS]: SparseSecondaryMap<NodeId, crate::debug_origin::Binding>,
        pub(crate) inline_text_alt [TEXT]: SparseSecondaryMap<NodeId, crate::text::RichInlineAlt>,
        pub(crate) control_semantics [SEMANTICS]: SparseSecondaryMap<NodeId, crate::semantics::ControlSemantics>,
        pub(crate) control_semantic_feedback [SEMANTICS]: SparseSecondaryMap<NodeId, crate::semantics::SemanticFeedback>,
        pub(crate) parked_panels [PARKED_PANEL]: SparseSecondaryMap<NodeId, crate::OccupantEpoch>,
        pub(crate) text_edits [TEXT]: SparseSecondaryMap<NodeId, TextEditState>,
        pub(crate) text_decorations [TEXT]: SparseSecondaryMap<NodeId, crate::text::TextDecorationOverlay>,
        pub(crate) text_decoration_overrides [TEXT]: SparseSecondaryMap<NodeId, crate::text::TextDecorationOverride>,
        themed_backgrounds [PAINT]: SparseSecondaryMap<NodeId, ThemedBackground>,
        pub(crate) frozen_corners [PAINT]: SparseSecondaryMap<NodeId, Corners>,
        pub(crate) frozen_corner_smoothing [PAINT]: SparseSecondaryMap<NodeId, f32>,
        frozen_backgrounds [PAINT]: SparseSecondaryMap<NodeId, paint_slots::FrozenBackground>,
        flow_indices [ITEM_GROUP]: SparseSecondaryMap<NodeId, item_group::FlowIndex>,
        flow_slots [ITEM_GROUP]: SparseSecondaryMap<NodeId, usize>,
        pub(crate) item_groups [ITEM_GROUP]: SparseSecondaryMap<NodeId, item_group::ItemGroupBounds>,
    }
    sets { pub(crate) pseudo_dirty [STATE], pub(crate) state_attr_dirty [STATE], pub(crate) finished_editing [TEXT], pub(crate) text_effect_nodes [TEXT], pub(crate) text_selection_scopes [TEXT], pub(crate) control_suppress_default_click [SEMANTICS], pub(crate) control_debug_overlay [SEMANTICS], anim_frame_requests [STATE], }
    fields {
        pub(crate) kinds: KindColumn,
        keys: SparseSecondaryMap<NodeId, KeyEntry>,
        pub(crate) child_lists: SparseSecondaryMap<NodeId, SmallVec<[NodeId; 4]>>,
        pub(crate) editor_readbacks: crate::text::EditorReadbacks,
        pub(crate) source_revision: u64,
        pub(crate) document_selections: Vec<crate::text::ActiveDocument>,
        pub(crate) scroll_changes: crate::layout::scroll::ScrollChanges,
        pub(crate) links: SlotMap<NodeId, NodeLinks>,
        keyed_nodes: FxHashMap<SmolStr, SmallVec<[NodeId; 1]>>,
        child_order_scratch: FxHashSet<NodeId>,
        frame_scratch: crate::runtime::FrameScratchBytes,
        frame_generation: u64,
        prepared_frame_epoch: Option<u64>,
        active_frame_epoch: Option<u64>,
        pub(crate) theme_scopes: theme_scope::ThemeScopes,
        exit_snapshots: exit::ExitSnapshots,
        dirty: DenseColumn<(Dirty, u32)>,
        dirty_queue: Vec<NodeId>,
        subtree_paint_rev: DenseColumn<u64>,
        paint_mutation_rev: u64,
        paint_rev_observed: std::sync::atomic::AtomicBool,
        surface_paint_observed: std::sync::atomic::AtomicU8,
        global_paint_rev: u64,
        global_ink_rev: u64,
        pub(crate) state_attr_names: crate::state::StateAttrNames,
        pub(crate) visual_links: crate::state::VisualLinks,
        paint_order_revision: u64,
        pub(crate) root_direction: Direction,
        pub(crate) root_locale: Option<SmolStr>,
        pub(crate) focus: FocusState,
        pub(crate) scope_tree: ScopeTree,
        pub(crate) input: InputState,
        pub(crate) motion: MotionState,
        pub(crate) wake_registry: crate::WakeRegistry,
        pub(crate) frame_monotonic_ns: Option<u64>,
        pub(crate) scroll_motion: crate::layout::scroll::ScrollMotion,
        pub(crate) tooltips: crate::behaviors::tooltip::TooltipState,
        pub(crate) observation: Option<Observation>,
        pub(crate) observer_deferrals: usize,
        pub(crate) diagnostics: Option<DiagnosticBuffer>,
        pub(crate) removals: Removals,
        pub(crate) a11y_changes: A11yChanges,
        pub(crate) occupants: OccupantTable,
        pub(crate) dirty_visuals: bool,
        pub(crate) secret_node_count: usize,
        mod_runtime: mod_runtime::ModRuntime,
        paint_slots: paint_slots::PaintSlots,
    }
    groups {
        pub(crate) layers: LayerStack,
        pub(crate) styles: StyleColumns,
        pub(crate) layout: LayoutState,
        pub(crate) spatial: SpatialCache,
    }
}

pub(crate) fn update_sparse<T: PartialEq>(
    column: &mut SparseSecondaryMap<NodeId, T>,
    id: NodeId,
    value: Option<T>,
) -> bool {
    let Some(value) = value else {
        return column.remove(id).is_some();
    };
    if let Some(slot) = column.get_mut(id) {
        return update(slot, value);
    }
    column.insert(id, value);
    true
}

impl UiTree {
    pub(crate) fn text_placeholder_dirty(
        &self,
        id: NodeId,
        old: Option<&SemanticsNode>,
        new: Option<&SemanticsNode>,
    ) -> DirtyFlags {
        let edit = self.text_edit(id);
        if edit.is_none() || self.text_content(id).is_none() {
            return DirtyFlags::empty();
        }
        let presentation = self.text_presentation(id);
        if presentation.layout_placeholder(edit, old) != presentation.layout_placeholder(edit, new)
        {
            TEXT_LAYOUT
        } else {
            DirtyFlags::empty()
        }
    }

    fn inherited_optical_scope(&self, start: Option<NodeId>) -> bool {
        TextPresentation::optical_ancestor(
            start,
            &self.links,
            &self.semantics,
            &self.control_semantics,
        )
    }

    fn refresh_optical_stack(&mut self, id: NodeId) {
        if self.update_optical_stack(id) {
            self.invalidate_inherited_optics(id);
        }
    }

    /// Returns whether the change affects labels inheriting from this container.
    pub(crate) fn update_optical_stack(&mut self, id: NodeId) -> bool {
        let stacked = self.is_optical_stack(id);
        self.links[id].set_optical_stack(stacked)
            && SemanticsRole::effective(self.authored_semantics(id), self.control_semantics.get(id))
                .optical_scope()
                .unwrap_or_else(|| self.inherited_optical_scope(self.parent(id)))
    }

    fn refresh_optical_parent(&mut self, id: NodeId) {
        if let Some(parent) = self.layout_box_parent(id) {
            self.refresh_optical_stack(parent);
        }
    }

    fn refresh_optical_parent_on_spawn(&mut self, id: NodeId) {
        if let Some(parent) = self.layout_box_parent(id)
            && !self.links[parent].is_optical_stack()
        {
            self.refresh_optical_stack(parent);
        }
    }

    pub(crate) fn has_secret_nodes(&self) -> bool {
        self.secret_node_count != 0
    }

    pub(crate) fn sync_secret_node(&mut self, id: NodeId) {
        let is_secret = !self.semantics.is_empty()
            && self.semantics.get(id).is_some_and(|node| {
                node.flags
                    .contains(crate::semantics::SemanticsFlags::SECRET)
            });
        if self.links[id].set_secret(is_secret) {
            if is_secret {
                self.secret_node_count += 1;
            } else {
                self.secret_node_count -= 1;
            }
        }
    }

    pub(crate) fn is_fresh_unlaid_layout_node(&self, id: NodeId) -> bool {
        self.dirty[id].0.contains(Dirty::LAYOUT)
            && !self.links[id].capabilities().contains(Caps::LAID_OUT)
            && self.layout.is_fresh_pending(id)
    }

    fn surface_paint_needs_bump(&self, id: NodeId, flags: DirtyFlags, color_only: bool) -> bool {
        let observed = self.surface_paint_observed.load(Ordering::Relaxed);
        if observed == 0 || !flags.intersects(Dirty::STYLE | TEXT_LAYOUT) {
            return false;
        }
        let mut needed = SURFACE_PAINT_CONTENT;
        if flags.contains(Dirty::LAYOUT) && self.kinds[id].text_content().is_some() {
            needed |= SURFACE_PAINT_INK_EXTENT;
        }
        if !color_only && (flags.intersects(Dirty::LAYOUT | Dirty::HIT) || !self.stable_box_ink(id))
        {
            needed |= SURFACE_PAINT_INK;
        }
        (observed & needed) != 0
    }

    fn is_fresh_unlaid_invalidation(
        &self,
        id: NodeId,
        flags: DirtyFlags,
        color_only: bool,
    ) -> bool {
        self.dirty[id].0 == Dirty::ALL
            && !self.links[id].capabilities().contains(Caps::LAID_OUT)
            && self.dirty_visuals
            && self.paint_mutation_rev != 0
            && self.subtree_paint_rev[id] == self.paint_mutation_rev
            && !self.paint_rev_observed.load(Ordering::Relaxed)
            && self.layout.all_surfaces_dirty_single()
            && self.layout.is_fresh_pending(id)
            && !self.surface_paint_needs_bump(id, flags, color_only)
    }

    fn invalidate_optical_leaf(&mut self, id: NodeId) {
        if self.frozen_text_optical_control(id).is_some()
            || self.frozen_text_vertical_align(id).is_some()
        {
            return;
        }
        if let Some(edit) = self.text_edits.get_mut(id) {
            edit.invalidate_geometry();
        }
        self.mark_dirty(id, TEXT_LAYOUT);
    }

    pub(crate) fn invalidate_optical_role(
        &mut self,
        id: NodeId,
        old: SemanticsRole,
        new: SemanticsRole,
    ) {
        if old == new {
            return;
        }
        let inherited = self.inherited_optical_scope(self.parent(id));
        if self.kinds[id].text_content().is_some() && !self.has_layout_children(id) {
            let edit = self.text_edit(id);
            let geometry = |role: SemanticsRole| {
                let optical = edit
                    .and_then(TextEditState::config)
                    .is_some_and(|config| !config.multiline)
                    || role.optical_leaf().unwrap_or(inherited);
                let align = TextVerticalAlign::resolve(self.text_alignments.get(id), edit, || {
                    role.optical_scope() == Some(true)
                });
                (optical, align)
            };
            if geometry(old) != geometry(new) {
                self.invalidate_optical_leaf(id);
            }
        }
        if !self.links[id].is_optical_stack()
            && old.optical_scope().unwrap_or(inherited) != new.optical_scope().unwrap_or(inherited)
        {
            self.invalidate_inherited_optics(id);
        }
    }

    fn visit_inheriting_node(
        &mut self,
        id: NodeId,
        visit: &mut impl FnMut(&mut Self, NodeId),
    ) -> bool {
        let role =
            SemanticsRole::effective(self.authored_semantics(id), self.control_semantics.get(id));
        if role.optical_leaf().is_none()
            && self.kinds[id].text_content().is_some()
            && !self.has_layout_children(id)
            && self
                .text_edit(id)
                .and_then(TextEditState::config)
                .is_none_or(|config| config.multiline)
        {
            visit(self, id);
        }
        role.optical_scope().is_none() && !self.links[id].is_optical_stack()
    }

    fn invalidate_inherited_optics(&mut self, root: NodeId) {
        self.visit_inherited_labels(root, Self::invalidate_optical_leaf);
    }

    // Keep one cursor per level, regardless of how many siblings share the scope.
    pub(crate) fn visit_inherited_labels(
        &mut self,
        root: NodeId,
        mut visit: impl FnMut(&mut Self, NodeId),
    ) {
        let mut path = SmallVec::<[(NodeId, usize); 16]>::new();
        path.push((root, 0));
        while let Some((parent, index)) = path.last_mut() {
            if let Some(&child) = self.children(*parent).get(*index) {
                *index += 1;
                if self.visit_inheriting_node(child, &mut visit) {
                    path.push((child, 0));
                }
            } else {
                path.pop();
            }
        }
    }

    /// Schedules a paint-only redraw for a live node on the next frame.
    /// Requests coalesce across nodes and survive layout, motion ticks, and `clear_dirty`.
    /// This does not dirty the current frame; use `mark_dirty(id, DirtyFlags::PAINT)` for that.
    pub fn request_anim_frame(&mut self, id: NodeId) {
        if self.links.contains_key(id) {
            self.note(id, Caps::STATE);
            self.anim_frame_requests.insert(id);
        }
    }

    #[doc(hidden)]
    pub fn has_anim_frame_request_for(&self, id: NodeId) -> bool {
        self.anim_frame_requests.contains(&id)
    }

    #[doc(hidden)]
    pub fn retire_anim_frame_request(&mut self, id: NodeId) {
        self.anim_frame_requests.remove(&id);
    }

    /// Reports pending external frame work separately from retained animations.
    pub fn has_anim_frame_request(&self) -> bool {
        !self.anim_frame_requests.is_empty()
    }

    pub(crate) fn anim_frame_requests_on(&self, root: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.anim_frame_requests
            .iter()
            .copied()
            .filter(move |&node| self.is_presented_on(root, node))
    }

    /// Consumes this surface's pending redraw requests at frame admission.
    /// Requests produced later in the frame remain queued for the next admission.
    pub fn admit_anim_frame_requests(&mut self, surface_root: NodeId) -> bool {
        self.consume_anim_frame_requests(|tree, node| tree.is_presented_on(surface_root, node))
    }

    /// Consumes pending requests and dirties their nodes for the next extraction.
    /// Call after presenting the current frame, and schedule one redraw if this returns `true`.
    /// Continuous external animation must request again each frame.
    #[must_use]
    pub fn take_anim_frame_request(&mut self) -> bool {
        self.consume_anim_frame_requests(|_, _| true)
    }

    fn consume_anim_frame_requests(&mut self, matches: impl Fn(&Self, NodeId) -> bool) -> bool {
        if !self.has_anim_frame_request() {
            return false;
        }
        let mut requests = std::mem::take(&mut self.anim_frame_requests);
        let old_len = requests.len();
        requests.retain(|&node| {
            if matches(self, node) {
                self.mark_dirty(node, DirtyFlags::PAINT);
                false
            } else {
                true
            }
        });
        let consumed = requests.len() != old_len;
        self.anim_frame_requests = requests;
        consumed
    }

    accessors! {
        /// Creates an empty retained tree with a fresh identity.
        pub fn new() -> Self = Self::default();
        /// Returns the identity used to qualify this tree's node IDs.
        pub fn id(&self) -> TreeId = self.id;
        /// Borrows the logical tree of input, focus, and overlay scopes.
        pub fn scope_tree(&self) -> &ScopeTree = &self.scope_tree;
        /// Counts all live nodes, including detached roots and parked rows.
        pub fn len(&self) -> usize = self.links.len();
        /// Reports whether the tree contains any live nodes.
        pub fn is_empty(&self) -> bool = self.links.is_empty();
        /// Enumerates retained nodes, including detached roots and parked rows.
        pub fn node_ids(&self) -> impl Iterator<Item = NodeId> + '_ = self.links.keys();
        /// Borrows the logical children in sibling order. A missing node yields an empty slice.
        pub fn children(&self, id: NodeId) -> &[NodeId] = self.child_lists.get(id).map_or(&[], SmallVec::as_slice);
        /// Returns a live node's logical parent, if any.
        pub fn parent(&self, id: NodeId) -> Option<NodeId> = self.links.get(id).and_then(|l| l.parent);
        /// Returns the node's parent for layout. Placed layers solve as independent roots.
        pub fn layout_parent(&self, id: NodeId) -> Option<NodeId> = self.layout.parent(id);
        /// Returns the parent that lays out this node's box, skipping contents wrappers.
        pub fn layout_box_parent(&self, id: NodeId) -> Option<NodeId> = {
            std::iter::successors(self.layout_parent(id), |&node| self.layout_parent(node))
                .find(|&node| self.styles.flags[node].display() != Display::Contents)
        };
        /// Enumerates nodes solved independently of their logical parents.
        pub fn layout_roots(&self) -> impl Iterator<Item = NodeId> + '_ = self.layout.root_ids();
        /// Returns the authored layout direction before inheritance.
        pub fn authored_layout_direction(&self, id: NodeId) -> Option<LayoutDirection> =
            self.links.contains_key(id).then(|| self.styles.layout[id].direction);
        /// Returns the authored main axis of a row, column, or wrapping flow.
        pub fn authored_flow_axis(&self, id: NodeId) -> Option<crate::layout::LayoutAxis> =
            match self.styles.flags.get(id)?.topology? {
                crate::layout::ContainerTopology::Row => Some(crate::layout::LayoutAxis::X),
                crate::layout::ContainerTopology::Col => Some(crate::layout::LayoutAxis::Y),
                crate::layout::ContainerTopology::Flow => Some(self.styles.layout[id].flow_axis),
                _ => None,
            };
        /// Returns authored display before runtime visibility and query overrides.
        pub fn layout_display(&self, id: NodeId) -> Option<Display> =
            self.styles.flags.get(id).map(|flags| flags.display);
        /// Returns the display mode used by layout, including controller visibility.
        pub fn effective_layout_display(&self, id: NodeId) -> Option<Display> =
            self.styles.flags.get(id).map(|flags| flags.display());
        /// Borrows the key stored on this node, if a key was assigned.
        pub fn key(&self, id: NodeId) -> Option<&str> = self.keys.get(id).map(|key| key.name.as_str());
        /// Copies an authored style value from the retained columns.
        pub fn style(&self, id: NodeId) -> Option<NodeStyle> = self.styles.snapshot(id);
        /// Returns the default layout direction inherited by presenting roots.
        pub fn root_direction(&self) -> Direction = self.root_direction;
        /// Returns the default locale used to resolve inherited text language.
        pub fn root_locale(&self) -> Option<&str> = self.root_locale.as_deref();
        /// Borrows the nodes with pending invalidation since the last [`Self::clear_dirty`].
        pub fn dirty_nodes(&self) -> &[NodeId] = &self.dirty_queue;
        /// Returns pending invalidation bits. A missing node yields empty flags.
        pub fn dirty_flags(&self, id: NodeId) -> DirtyFlags =
            if self.links.contains_key(id) { self.dirty[id].0 } else { DirtyFlags::default() };
        /// Reports whether the draw list needs rebuilding since the last `clear_dirty`.
        pub fn has_dirty_visuals(&self) -> bool = self.dirty_visuals || !self.state_attr_dirty.is_empty();
        pub(crate) fn mark_semantics(&mut self, id: NodeId) -> () =
            self.a11y_changes.record(id, A11yChange::Full);
        pub(crate) fn mark_semantic_geometry(&mut self, id: NodeId) -> () =
            self.a11y_changes.record(id, A11yChange::Transform);
        /// Borrows the retained editor state associated with the node, when present.
        pub fn text_edit(&self, id: NodeId) -> Option<&TextEditState> = self.text_edits.get(id);
        /// Reports whether the current occupant has an active edit.
        pub fn is_text_editing(&self, id: NodeId) -> bool = self.current_text_edit(id).is_some_and(TextEditState::is_editing);
        /// Drains the matching nodes with pending pseudo-state changes.
        pub fn drain_pseudo_dirty(&mut self, matches: impl FnMut(&NodeId) -> bool) -> impl Iterator<Item = NodeId> =
            self.drain_pseudo_changes(matches).map(|(id, _)| id);
        /// Reports whether the supplied owner has pending pseudo or attribute matches.
        #[doc(hidden)]
        pub fn has_pending_selector_changes(&self, matches: impl FnMut(&NodeId) -> bool) -> bool =
            self.pseudo_dirty.iter().chain(self.state_attr_dirty.iter()).any(matches);
        /// Drains dirty nodes and their watched state changes in order within each node.
        pub fn drain_pseudo_changes(&mut self, matches: impl FnMut(&NodeId) -> bool) -> impl Iterator<Item = (NodeId, SmallVec<[PseudoChange; 2]>)> = {
            let watches = &mut self.pseudo_watches;
            self.pseudo_dirty.extract_if(matches).map(move |id| {
                let pending = watches.get_mut(id).map_or_else(SmallVec::new, |watch| std::mem::take(&mut watch.pending));
                (id, pending)
            })
        };
        /// Drains nodes whose value bindings may resume after an edit.
        pub fn drain_finished_text_edits(&mut self, matches: impl FnMut(&NodeId) -> bool) -> impl Iterator<Item = NodeId> =
            self.finished_editing.extract_if(matches);
        pub(crate) fn reset_scroll(&mut self, id: NodeId) -> () = {
            self.stop_scroll_motion(id);
            let offset_changed = self.scroll_offsets.remove(id).is_some();
            if offset_changed { self.scroll_changes.record(id); }
            let scrolled = offset_changed | self.scroll_scene_origins.remove(id).is_some();
            self.scroll_geometry_changed(id, scrolled);
        };
        /// Invalidates text measurements when the caller changes the font database.
        pub fn invalidate_text_measurements(&mut self) -> () = {
            let nodes: SmallVec<[_; 16]> = self.kinds.iter()
                .filter_map(|(id, kind)| kind.text_content().is_some().then_some(id)).collect();
            for id in nodes {
                if let Some(edit) = self.text_edits.get_mut(id) { edit.invalidate_geometry(); }
                self.mark_dirty(id, TEXT_LAYOUT | Dirty::A11Y);
            }
        };
        pub(crate) fn invalidate_secret_presentation(&mut self, root: NodeId) -> () = {
            self.sync_secret_node(root);
            self.clear_document_selections_in(root);
            let mut pending: SmallVec<[NodeId; 16]> = smallvec::smallvec![root];
            while let Some(id) = pending.pop() {
                if self.kinds[id].text_content().is_some() {
                    let secret = self.text_presentation(id).is_masked();
                    let has_edit = self.text_edits.contains_key(id);
                    self.transition_text_privacy(id, secret);
                    if let Some(edit) = self.text_edits.get_mut(id) {
                        edit.invalidate_geometry();
                    }
                    if has_edit {
                        if secret {
                            self.kinds.clear_cached_text(id);
                            if let Some(NodeKind::Text(text)) = self.kinds.get_mut(id)
                                && !text.is_empty()
                            {
                                *text = SmolStr::default();
                            }
                        } else {
                            let draft = self.text_edits[id].draft();
                            if let Some(NodeKind::Text(text)) = self.kinds.get_mut(id)
                                && text.as_str() != draft
                            {
                                *text = SmolStr::new(draft);
                            }
                        }
                    }
                    self.mark_dirty(id, TEXT_LAYOUT);
                }
                pending.extend_from_slice(self.children(id));
            }
        };
        /// Adds invalidation for a live node and updates the affected retained caches.
        pub fn mark_dirty(&mut self, id: NodeId, flags: DirtyFlags) -> () = self.invalidate(id, flags, InvalidationCause::Mutation);
        pub(crate) fn set_text(&mut self, id: NodeId, text: impl Into<SmolStr>) -> Result<(), TreeError> = self.set_text_authoritative(id, text);
        /// Replaces a node's text and retires its current composition and undo branch,
        /// including when the draft already has the supplied bytes.
        pub fn set_text_authoritative(&mut self, id: NodeId, text: impl Into<SmolStr>) -> Result<(), TreeError> =
            self.update_display_text(id, text.into(), false);
        pub(crate) fn has_visual_transforms(&self) -> bool = !self.transforms.is_empty() || !self.scroll_offsets.is_empty() || !self.scroll_scene_origins.is_empty() || !self.layer_projections.is_empty() || self.has_sticky_nodes() || self.scroll_motion.has_overshoot() || self.motion.flips.running() || self.has_frozen_exit_transforms();
        pub(crate) fn paint_order_revision(&self) -> u64 = self.paint_order_revision;
        pub(crate) fn invalidate_paint_order(&mut self) -> () = {
            // Layer and exit changes can affect presentation outside the lexical branch.
            self.paint_band_revisions().clear();
            self.bump_paint_order();
        };
        pub(crate) fn invalidate_branch_order(&mut self, id: NodeId) -> () = {
            self.invalidate_paint_band_path(id);
            self.bump_paint_order();
        };
        fn bump_paint_order(&mut self) -> () = {
            self.dirty_visuals = true;
            self.layout.dirty_all_surfaces();
            self.paint_order_revision = self.paint_order_revision.wrapping_add(1);
        };
        /// Overrides the default shaping properties for a text node.
        pub(crate) fn set_text_style(&mut self, id: NodeId, style: Option<TextStyle>) -> Result<(), TreeError> = {
            self.kind(id).ok_or(TreeError::MissingNode)?;
            let needs_layout = !TextStyle::defaulted(self.text_styles.get(id))
                .layout_equivalent(TextStyle::defaulted(style.as_ref()));
            let has_effect = style.as_ref().is_some_and(|style| style.text_effect.is_some());
            self.note(id, Caps::TEXT);
            if update_sparse(&mut self.text_styles, id, style) {
                self.layout.invalidate_text_envelope(id);
                self.track_text_effect(id, has_effect);
                self.ink_extent_changed(id);
                if needs_layout && let Some(edit) = self.text_edits.get_mut(id) { edit.invalidate_geometry(); }
                self.mark_dirty(id, if needs_layout { TEXT_LAYOUT | Dirty::A11Y } else { Dirty::PAINT });
            }
            Ok(())
        };
        /// Updates the inline payload used when extracting a custom material.
        pub(crate) fn set_material_parameters(&mut self, id: NodeId, payload: Option<&[u8]>) -> Result<(), TreeError> = {
            if !matches!(self.kind(id).ok_or(TreeError::MissingNode)?, NodeKind::Custom { .. }) {
                return Err(TreeError::NotCustomMaterial);
            }
            let parameters = if let Some(payload) = payload {
                let mut bytes = [0; 64];
                bytes.get_mut(..payload.len()).ok_or(TreeError::MaterialParametersTooLarge)?.copy_from_slice(payload);
                Some(MaterialParameters { bytes, len: payload.len() as u8 })
            } else { None };
            if self.update_animated_material_payload(id, parameters) {
                return Ok(());
            }
            self.note(id, Caps::PAINT);
            if update_sparse(&mut self.material_parameters, id, parameters) { self.mark_dirty(id, Dirty::PAINT); }
            Ok(())
        };
        /// Sets the number of vertices emitted by a custom material. Zero skips the draw.
        pub(crate) fn set_custom_vertex_count(&mut self, id: NodeId, count: u32) -> Result<(), TreeError> = {
            self.links.get(id).ok_or(TreeError::MissingNode)?;
            let Some(NodeKind::Custom { vertex_count, .. }) = self.kinds.get_mut(id) else {
                return Err(TreeError::NotCustomMaterial);
            };
            if update(vertex_count, count) { self.mark_dirty(id, Dirty::PAINT); }
            Ok(())
        };
        /// Applies a style edit with the same invalidation as [`Self::set_style`].
        pub(crate) fn style_mut(&mut self, id: NodeId, edit: impl FnOnce(&mut NodeStyle)) -> Result<(), TreeError> = {
            let mut style = self.styles.style_for_edit(id).ok_or(TreeError::MissingNode)?;
            let authored_focus = style.focus_mode;
            let previous_focus = self.focus_mode(id);
            style.focus_mode = previous_focus;
            edit(&mut style);
            if style.focus_mode == previous_focus {
                style.focus_mode = authored_focus;
            } else {
                self.input.control_focus_modes.remove(id);
            }
            self.write_style(id, style, false, previous_focus)
        };
        /// Updates the fill color with paint-only invalidation.
        pub(crate) fn set_background(&mut self, id: NodeId, background: Color) -> Result<(), TreeError> =
            self.set_paint_property(id, "background", UiValue::Color(background));
        pub(crate) fn set_text_color(&mut self, id: NodeId, color: Color) -> Result<(), TreeError> = {
            self.set_paint_property(id, "color", UiValue::Color(color))?;
            self.ensure_projected_foreground_color(id);
            Ok(())
        };
        pub(crate) fn set_opacity(&mut self, id: NodeId, opacity: f32) -> Result<(), TreeError> =
            self.set_paint_property(id, "opacity", UiValue::F64(0.0_f32.max(opacity).min(1.0) as f64));
        pub(crate) fn set_border(&mut self, id: NodeId, width: f32, color: Color) -> Result<(), TreeError> = {
            self.links.get(id).ok_or(TreeError::MissingNode)?;
            let visual = &mut self.styles.visual[id];
            if update(&mut visual.border_width, width.max(0.0)) {
                self.ink_extent_changed(id);
                self.invalidate(id, STYLE_LAYOUT, InvalidationCause::Property);
                self.invalidate_pointer_geometry();
            }
            self.set_paint_property(id, "border-color", UiValue::Color(color))
        };
        pub(crate) fn set_corners(&mut self, id: NodeId, corners: Corners) -> Result<(), TreeError> = {
            self.links.get(id).ok_or(TreeError::MissingNode)?;
            let previous = self.resolved_corners(id);
            if self.styles.set_corners(id, corners) {
                if self.resolved_corners(id) != previous {
                    self.request_placement_refresh(id);
                }
                self.style_changed(id, PAINT_HIT, false, true);
            }
            Ok(())
        };
        /// Returns the node's paint-domain corner radius derivation policy.
        pub fn corner_radius_mode(&self, id: NodeId) -> CornerRadiusMode =
            self.styles.corner_radius_mode(id).copied().unwrap_or_default();
        /// Updates the node's paint-domain corner radius derivation policy (`Explicit`, `Concentric`, `ParentRadius`).
        pub fn set_corner_radius_mode(&mut self, id: NodeId, mode: CornerRadiusMode) -> Result<(), TreeError> = {
            self.links.get(id).ok_or(TreeError::MissingNode)?;
            let previous = self.resolved_corners(id);
            if self.styles.set_corner_radius_mode(id, mode) {
                if self.resolved_corners(id) != previous {
                    self.request_placement_refresh(id);
                }
                self.style_changed(id, PAINT_HIT, false, true);
            }
            Ok(())
        };
        /// Returns the node's authored high-level pointer hit-testing policy.
        pub fn hit_mode(&self, id: NodeId) -> HitMode =
            self.styles.hit_mode(id).copied().unwrap_or_default();
        /// Updates the node's high-level pointer hit-testing policy (`Solid`, `Bounds`, `Auto`, `None`).
        pub fn set_hit_mode(&mut self, id: NodeId, mode: HitMode) -> Result<(), TreeError> = {
            self.links.get(id).ok_or(TreeError::MissingNode)?;
            if self.styles.set_hit_mode(id, mode) {
                self.style_changed(id, PAINT_HIT.union(Dirty::A11Y), false, true);
            }
            Ok(())
        };
        /// Resolves the effective [`HitMode`] for `id`, applying ADR-0029 safe leaf defaults
        /// when `hit_mode == HitMode::Auto`: decorative [`NodeKind::Icon`] and
        /// [`NodeKind::Sprite`] leaves without explicit pointer handlers or focusability
        /// resolve to [`HitMode::None`].
        pub fn resolve_effective_hit_mode(&self, id: NodeId) -> HitMode = {
            let Some(kind) = self.kind(id) else {
                return HitMode::None;
            };
            match self.hit_mode(id) {
                HitMode::Solid => HitMode::Solid,
                HitMode::Bounds => HitMode::Bounds,
                HitMode::None => HitMode::None,
                HitMode::Auto => {
                    if matches!(kind, NodeKind::Icon(_) | NodeKind::Sprite { .. })
                        && self.focus_mode(id) == FocusMode::None
                        && !self.has_pointer_event_handler(id)
                    {
                        HitMode::None
                    } else {
                        HitMode::Solid
                    }
                }
            }
        };
        /// Resolves the node's effective physical corner radii, honoring `Direction` and any
        /// paint-domain [`CornerRadiusMode`] (`.concentric` / `.parent_radius`).
        pub fn resolved_corners(&self, id: NodeId) -> Corners = {
            if !self.links.contains_key(id) {
                return Corners::default();
            }
            use crate::paint::ConcentricFrame;
            // Walk outward once. Each corner stops at its nearest explicit
            // override, accumulating deductions only below that override.
            let mut deductions = [0.0; 4];
            let mut resolved = [None;4];
            let mut node = id;
            let base = loop {
                let mode = self.corner_radius_mode(node);
                if let Some(&corners) = self.frozen_corners.get(node) { break corners; }
                if mode == CornerRadiusMode::Explicit {
                    break self.styles.resolved_corners(node, self.layout.direction(node));
                }
                if let Some(logical) = self.derived_corner_overrides(node) {
                    for ((out,radius),deduction) in resolved.iter_mut().zip(logical).zip(deductions) {
                        if out.is_none() { *out=radius.map(|v| (v-deduction).max(0.0)); }
                    }
                }
                let Some(parent) = self.concentric_parent(node) else { break Corners::default() };
                if mode == CornerRadiusMode::Concentric {
                    for (sum, amount) in deductions.iter_mut().zip(self.corner_deductions(parent)) { *sum += amount; }
                }
                node = parent;
            };
            if node==id && self.corner_radius_mode(id)==CornerRadiusMode::Explicit {return base;}
            let mut corners=ConcentricFrame::from_corners(base).deduct(deductions);
            for (corner, value) in [&mut corners.top_left,&mut corners.top_right,&mut corners.bottom_right,&mut corners.bottom_left].into_iter().zip(resolved) {
                if let Some(v)=value { *corner=v; }
            }
            corners
        };
        /// Resolves the node's effective continuous corner curvature (`0.0..=1.0`),
        /// inheriting along the `concentric_parent` chain when `corner_radius_mode` is
        /// `.concentric` or `.parent_radius` and the node did not author an explicit
        /// `corner_smoothing` override (including `Some(0.0)` to opt out).
        pub fn resolved_corner_smoothing(&self, id: NodeId) -> f32 = {
            if !self.links.contains_key(id) {
                return 0.0;
            }
            let mut node = id;
            loop {
                if let Some(&smoothing) = self.frozen_corner_smoothing.get(node) {
                    return smoothing;
                }
                if let Some(&smoothing) = self.styles.corner_smoothing(node) {
                    return smoothing;
                }
                if self.corner_radius_mode(node) == CornerRadiusMode::Explicit {
                    return 0.0;
                }
                let Some(parent) = self.concentric_parent(node) else {
                    return 0.0;
                };
                node = parent;
            }
        };
        pub(crate) fn derived_corner_overrides(&self,id:NodeId)->Option<[Option<f32>;4]> = {
            let &[ts,te,be,bs]=self.styles.logical_corners(id)?;
            Some(if self.layout.direction(id).is_rtl() {[te,ts,bs,be]} else {[ts,te,be,bs]})
        };
        // Every open layer begins an independent paint stack, even without placement.
        pub(crate) fn concentric_parent(&self, id: NodeId) -> Option<NodeId> = {
            if self.layers.contains(id) { return None; }
            self.layout_box_parent(id)
        };
        pub(crate) fn corner_deductions(&self, id: NodeId) -> [f32; 4] = {
            let border = self.styles.painted_border(id, self.layout.direction(id));
            crate::paint::ConcentricFrame::deductions(border, self.resolved_padding_insets(id))
        };
        pub(crate) fn set_bounds(&mut self, id: NodeId, rect: Rect) -> () = {
            self.set_local_bounds(id, self.relative_bounds_preserving_round_trip(id, rect));
        };
        pub(crate) fn set_local_bounds(&mut self, id: NodeId, local: Rect) -> () = {
            if self.write_local_bounds(id, local) {
                self.layout.invalidate_text_envelope(id);
                self.publish_manual_geometry(id);
                if self.node_scrolls(id) || self.scroll_progress_limits.contains_key(id) {
                    self.publish_scroll_limit(id);
                }
                self.request_placement_refresh(id);
                self.dirty_visuals = true;
                self.layout.dirty_surface(id, &self.layers);
                self.invalidate_pointer_geometry();
                self.invalidate_affines();
            }
        };
        /// Clears dirty flags without freeing capacity. Pending layout solves are retained.
        pub fn clear_dirty(&mut self) -> () = {
            self.dirty_visuals = false;
            for id in self.dirty_queue.drain(..) { self.dirty[id].0 = Dirty::empty(); }
        };
    }
    /// Inserts a node without a logical parent, eligible to be laid out as a root.
    pub fn spawn(&mut self, kind: NodeKind, style: NodeStyle) -> NodeId {
        self.insert_node(None, kind, style)
    }

    /// Borrows the primitive payload of a live node. A stale ID yields `None`.
    pub fn kind(&self, id: NodeId) -> Option<&NodeKind> {
        self.links.get(id)?;
        Some(&self.kinds[id])
    }

    fn allocate_node(
        &mut self,
        parent: Option<NodeId>,
        kind: NodeKind,
        style: NodeStyle,
    ) -> NodeId {
        let id = self.links.insert(NodeLinks {
            parent,
            ..Default::default()
        });
        self.dirty.insert(id, (DirtyFlags::empty(), 0));
        self.subtree_paint_rev.insert(id, 0);
        if !matches!(kind, NodeKind::Box) {
            self.kinds.insert_payload(id, kind);
        }
        self.styles.insert(id, style);
        self.spatial.insert(id);
        self.layout.spawn(id, parent);
        // Bulk insertion also comes through here, before lexical children are published.
        if parent.is_some() {
            self.refresh_optical_parent_on_spawn(id);
        }
        if parent.is_none() {
            self.note(id, Caps::SURFACE);
            self.surface_paint.insert(id, SurfacePaint::default());
        }
        id
    }

    fn insert_node(&mut self, parent: Option<NodeId>, kind: NodeKind, style: NodeStyle) -> NodeId {
        let id = self.allocate_node(parent, kind, style);
        if self.styles.visual[id].text_color != Color::BLACK {
            self.ensure_projected_foreground_color(id);
        }
        self.refresh_typography_node(id, true);
        if self.styles.layout[id].position == crate::layout::Position::Sticky {
            self.sync_sticky_node(id);
        }
        if self.styles.flags[id].focus_mode() == FocusMode::All || self.styles.flags[id].autofocus()
        {
            self.update_focus_candidate(id);
        }
        self.track_observation(|stats| stats.spawned += 1);
        self.invalidate(id, DirtyFlags::ALL, InvalidationCause::Topology);
        if let Some(parent) = parent {
            self.push_child(parent, id);
            if self
                .pseudo_state(parent)
                .intersects(PseudoState::DISABLED | PseudoState::READ_ONLY)
            {
                self.refresh_pseudo_sources(id);
            }
            self.on_item_group_child_appended(parent, id);
            self.children_changed([parent]);
        }
        id
    }

    /// Inserts a new child of a live node.
    pub fn spawn_child(
        &mut self,
        parent: NodeId,
        kind: NodeKind,
        style: NodeStyle,
    ) -> Result<NodeId, TreeError> {
        self.kind(parent).ok_or(TreeError::MissingNode)?;
        Ok(self.insert_node(Some(parent), kind, style))
    }

    /// Reserves first-use state for a virtual window's physical nodes and row roots.
    #[doc(hidden)]
    pub fn reserve_virtual_recycling(&mut self, nodes: usize, roots: usize, has_keys: bool) {
        self.reserve_command_scopes(roots);
        self.occupants.reserve_recycling(nodes);
        if has_keys {
            // Row keys are already indexed. Leave room to rehash in place as
            // replacing them accumulates tombstones at a constant live count.
            self.keyed_nodes.reserve(self.keyed_nodes.len());
        }
    }

    /// Resolves a key only when exactly one live node in this lexical subtree matches.
    pub fn find_unique_by_key(&self, root: NodeId, key: &str) -> Option<NodeId> {
        let mut matches = self
            .keyed_nodes
            .get(key)?
            .iter()
            .copied()
            .filter(|&id| self.is_lexically_within(id, root) && !self.is_exiting_subtree(id));
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }

    /// Finds the first keyed node in subtree order starting at `root`.
    pub fn find_by_key(&self, root: NodeId, key: &str) -> Option<NodeId> {
        if self.key(root) == Some(key) {
            return Some(root);
        }
        let candidates = self.keyed_nodes.get(key)?;
        if candidates.len() <= 8 {
            let mut within = candidates
                .iter()
                .copied()
                .filter(|&id| self.is_lexically_within(id, root));
            let first = within.next()?;
            if within.next().is_none() {
                return Some(first);
            }
        }
        let mut pending: SmallVec<[_; 16]> = smallvec::smallvec![self.children(root).iter()];
        while let Some(children) = pending.last_mut() {
            if let Some(&id) = children.next() {
                if self.key(id) == Some(key) {
                    return Some(id);
                }
                if !self.children(id).is_empty() {
                    pending.push(self.children(id).iter());
                }
            } else {
                pending.pop();
            }
        }
        None
    }
    pub(crate) fn set_key(&mut self, id: NodeId, key: impl Into<SmolStr>) -> Result<(), TreeError> {
        self.kind(id).ok_or(TreeError::MissingNode)?;
        let key = key.into();
        if self.key(id) != Some(key.as_str()) {
            self.remove_key_index(id);
            let nodes = self.keyed_nodes.entry(key.clone()).or_default();
            let slot = nodes.len();
            nodes.push(id);
            self.note(id, Caps::KEYED);
            self.keys.insert(id, KeyEntry { name: key, slot });
            self.mark_semantics(id);
        }
        Ok(())
    }
    pub(crate) fn clear_key(&mut self, id: NodeId) -> Result<(), TreeError> {
        self.kind(id).ok_or(TreeError::MissingNode)?;
        if self.remove_key_index(id) {
            self.mark_semantics(id);
        }
        Ok(())
    }

    fn remove_key_index(&mut self, id: NodeId) -> bool {
        let Some(KeyEntry { name, slot }) = self.keys.remove(id) else {
            return false;
        };
        if let std::collections::hash_map::Entry::Occupied(mut bucket) =
            self.keyed_nodes.entry(name)
        {
            let nodes = bucket.get_mut();
            debug_assert_eq!(nodes[slot], id);
            nodes.swap_remove(slot);
            if let Some(&moved) = nodes.get(slot) {
                self.keys[moved].slot = slot;
            }
            if nodes.is_empty() {
                bucket.remove();
            }
        }
        true
    }
    /// Reparents a live node to the end of `parent`'s child list, rejecting cycles.
    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), TreeError> {
        self.links.get(parent).ok_or(TreeError::MissingNode)?;
        let old = self.links.get(child).ok_or(TreeError::MissingNode)?.parent;
        if old == Some(parent) {
            return Ok(());
        }
        if successors(Some(parent), |&id| self.parent(id)).any(|id| id == child)
            || self.surface_ancestors(parent).any(|id| id == child)
        {
            return Err(TreeError::CycleDetected);
        }
        self.check_mod_reparent(child, parent)?;
        self.reparent(child, old, Some(parent));
        Ok(())
    }

    /// Checks the parent-before-child edits of a mount reconciliation. A missing
    /// live node denotes a fresh candidate node. Parent ordinals refer to earlier
    /// candidate nodes, or to `root` when absent.
    #[doc(hidden)]
    pub fn check_mount_reparenting(
        &self,
        root: NodeId,
        replacements: &[(Option<NodeId>, Option<usize>)],
        unregisters_layer: impl Fn(NodeId) -> bool,
    ) -> Result<(), TreeError> {
        #[derive(Clone, Copy, PartialEq, Eq, Hash)]
        enum Node {
            Live(NodeId),
            New(usize),
        }

        self.kind(root).ok_or(TreeError::MissingNode)?;
        let mut edited = rustc_hash::FxHashMap::default();
        let mut seen = FxHashSet::default();
        for (index, &(live, parent)) in replacements.iter().enumerate() {
            let child = live.map_or(Node::New(index), Node::Live);
            if let Some(live) = live {
                self.kind(live).ok_or(TreeError::MissingNode)?;
                if live == root || !seen.insert(live) {
                    return Err(TreeError::CycleDetected);
                }
            }
            let parent = if let Some(parent) = parent {
                if parent >= index {
                    return Err(TreeError::CycleDetected);
                }
                replacements[parent].0.map_or(Node::New(parent), Node::Live)
            } else {
                Node::Live(root)
            };
            let lexical = |node| {
                edited.get(&node).copied().or_else(|| match node {
                    Node::Live(id) => self.parent(id).map(Node::Live),
                    Node::New(_) => None,
                })
            };
            if lexical(child) == Some(parent) {
                continue;
            }
            let within =
                |node, root| successors(Some(node), |&id| lexical(id)).any(|id| id == root);
            let state_parent = |node| match node {
                Node::Live(id) if self.layers.is_layer_root(id) && !unregisters_layer(id) => {
                    self.state_parent(id).map(Node::Live)
                }
                _ => lexical(node),
            };
            if within(parent, child)
                || successors(Some(parent), |&id| state_parent(id)).any(|id| id == child)
            {
                return Err(TreeError::CycleDetected);
            }
            mod_runtime::check_mod_reparent(
                self.mod_roots().map(Node::Live),
                child,
                parent,
                within,
            )?;
            edited.insert(child, parent);
        }
        Ok(())
    }
    accessors! {
        /// Makes the subtree a layout root and preserves its node IDs and content.
        pub fn detach_subtree(&mut self, id: NodeId) -> Result<(), TreeError> = {
            if let Some(parent) = self.links.get(id).ok_or(TreeError::MissingNode)?.parent {
                self.reparent(id, Some(parent), None);
            }
            Ok(())
        };
        fn reparent(&mut self, child: NodeId, old: Option<NodeId>, parent: Option<NodeId>) -> () = {
            self.on_lifecycle_transition(Transition::NodeReparented {
                root: child, old_parent: old, new_parent: parent,
            });
        };
    }

    pub(crate) fn apply_reparent(
        &mut self,
        child: NodeId,
        old: Option<NodeId>,
        parent: Option<NodeId>,
    ) {
        self.clear_document_selections_in(child);
        let state_parent = self.state_parent(child);
        let old_surface = self.layout_surface_root(child);
        let reparenting_flip = self.capture_reparenting_flip(child);
        let bounds = self.bounds(child).unwrap_or_default();
        let old_optical = self.inherited_optical_scope(old);
        let inherited_direction_changed = self.styles.layout[child].direction
            == LayoutDirection::Inherit
            && self.lexical_layout_direction(old) != self.lexical_layout_direction(parent);
        self.unlink(child, old);
        self.links[child].parent = parent;
        if let Some(parent) = parent {
            self.push_child(parent, child);
        }
        if !self.layers.separates_layout(child) {
            self.layout.reparent(child, parent);
        }
        self.spatial
            .write(child, self.relative_bounds(child, bounds));
        self.invalidate_affines();
        self.finish_reparenting_flip(child, old_surface, reparenting_flip);
        self.state_parent_changed(child, state_parent);
        if self.layout_surface_root(child) == old_surface {
            self.sync_shared_element_visibility_in(child);
        } else {
            self.refresh_shared_element_painted_in(child);
        }
        self.on_item_group_child_reparented(child, old, parent);
        self.children_changed(old.into_iter().chain(parent));
        self.refresh_theme_subtree_if_used(child);
        self.mark_dirty(child, Dirty::ALL);
        if inherited_direction_changed {
            self.invalidate_inheriting_direction_descendants(child);
        }
        let masked = |id| self.text_presentation(id).is_masked();
        if self.has_secret_nodes() && old.is_some_and(masked) != parent.is_some_and(masked) {
            self.invalidate_secret_presentation(child);
        } else if old_optical != self.inherited_optical_scope(parent)
            && self.visit_inheriting_node(child, &mut Self::invalidate_optical_leaf)
        {
            self.invalidate_inherited_optics(child);
        }
    }

    #[must_use]
    /// Retires a node and its descendants, invalidating their IDs and recording removals.
    /// Returns `false` when `id` is no longer live.
    pub fn remove_subtree(&mut self, id: NodeId) -> bool {
        if !self.links.contains_key(id) {
            return false;
        }
        self.on_lifecycle_transition(Transition::NodeRemoved(id));
        let parent = self.parent(id);
        self.unlink(id, parent);
        if let Some(parent) = parent {
            self.on_item_group_child_removed(parent, id);
        }
        self.remove_detached_subtrees(smallvec::smallvec![id], None);
        self.children_changed(parent);
        true
    }

    /// Removes distinct direct children and their subtrees in one lifecycle transition.
    /// Invalid roots leave the tree unchanged. Surviving children keep their order.
    pub fn remove_child_subtrees(
        &mut self,
        parent: NodeId,
        roots: &[NodeId],
    ) -> Result<(), TreeError> {
        self.links.get(parent).ok_or(TreeError::MissingNode)?;
        if roots.is_empty() {
            return Ok(());
        }
        // An ordered run proves both membership and uniqueness without hashing.
        let run = self
            .children(parent)
            .iter()
            .position(|id| *id == roots[0])
            .filter(|&start| self.children(parent)[start..].starts_with(roots));
        if run.is_none() {
            self.child_order_scratch.clear();
            let bound = roots.len().min(self.children(parent).len());
            self.child_order_scratch.reserve(bound);
            for &root in roots {
                let links = self.links.get(root).ok_or(TreeError::MissingNode)?;
                if links.parent != Some(parent) || !self.child_order_scratch.insert(root) {
                    return Err(TreeError::InvalidChildOrder);
                }
            }
        }
        self.on_lifecycle_transition(Transition::NodesRemoved(roots));
        let children = &mut self.child_lists[parent];
        if let Some(start) = run.filter(|&start| {
            children
                .get(start..)
                .is_some_and(|tail| tail.starts_with(roots))
        }) {
            children.drain(start..start + roots.len());
        } else {
            if run.is_some() {
                // Lifecycle hooks can remove other siblings (e.g. drag previews).
                self.child_order_scratch.clear();
                self.child_order_scratch.extend(roots.iter().copied());
            }
            children.retain(|id| !self.child_order_scratch.contains(id));
        }
        if children.is_empty() {
            self.child_lists.remove(parent);
        }
        for &root in roots {
            if self.styles.flags[root].z_index != 0 {
                self.update_child_z(parent, false);
            }
            self.on_item_group_child_removed(parent, root);
        }
        // Layout removal detaches each root from its parent's list. Keep that
        // list absent during retirement, then rebuild it once from survivors.
        self.layout.reorder_children(parent, []);
        self.remove_detached_subtrees(SmallVec::from_slice(roots), Some(parent));
        self.sync_layout_child_order(parent);
        self.children_changed([parent]);
        Ok(())
    }

    /// Removes every child subtree, returning the number of direct children removed.
    pub fn remove_children(&mut self, parent: NodeId) -> Result<usize, TreeError> {
        self.links.get(parent).ok_or(TreeError::MissingNode)?;
        let Some(children) = self.child_lists.get(parent).cloned() else {
            return Ok(0);
        };
        self.clear_document_selections_in(parent);
        self.on_lifecycle_transition(Transition::NodesRemoved(&children));
        let remaining = self.child_lists.remove(parent).unwrap_or_default();
        self.nonzero_z_children.remove(parent);
        let removed = remaining.len();
        let mut stack = SmallVec::with_capacity(removed);
        stack.extend(remaining);
        self.layout.reorder_children(parent, []);
        self.on_item_group_children_cleared(parent);
        self.children_changed([parent]);
        self.remove_detached_subtrees(stack, Some(parent));
        Ok(removed)
    }

    #[cfg(debug_assertions)]
    fn assert_retired(&self, id: NodeId) {
        assert!(self.links.get(id).is_none_or(|link| !link.is_secret()));
        assert!(self.visual_links_retired(id));
        assert!(self.a11y_changes.retired(id));
        assert!(self.wake_registry.retired(id));
        assert!(self.input_retired(id));
        assert!(self.focus.retired(id));
        assert!(self.scope_tree.retired(id));
        assert!(self.layer_registrations_retired(id));
        assert!(self.motion.retired(id));
        assert!(self.exit_retired(id));
        assert!(self.theme_scopes.retired(id));
        assert!(self.scroll_motion.retired(id));
        assert!(self.occupants.retired(id));
        assert!(!self.styles.sizing.virtual_offsets.contains_key(id));
    }

    fn remove_detached_subtrees(
        &mut self,
        mut stack: SmallVec<[NodeId; 16]>,
        detached_layout_parent: Option<NodeId>,
    ) {
        let record_removals = self.removals.begin();
        let record_a11y = self.a11y_changes.begin_removals();
        let pending_chords = self.has_pending_chords();
        let observed = self.observer().is_some();
        let mut removed = 0;
        while let Some(curr) = stack.pop() {
            let caps = self.links[curr].capabilities();
            // The proof belongs to this generation. A host may have decorated
            // any member of an otherwise inert display row after publication.
            let passive = caps
                .difference(
                    Caps::CHILDREN
                        | Caps::LAID_OUT
                        | Caps::TYPOGRAPHY
                        | Caps::TEXT
                        | Caps::SEMANTICS
                        | Caps::PAINT
                        | Caps::STATE
                        | Caps::SCROLL,
                )
                .is_empty()
                && !pending_chords;
            if !passive {
                self.retire_relationships(curr, caps, record_a11y);
            } else {
                if record_a11y {
                    self.a11y_changes.remove_node(curr, false, true);
                }
                if caps.contains(Caps::TYPOGRAPHY) {
                    self.remove_node_typography_only(curr);
                }
            }
            self.layout.remove_detached(curr, detached_layout_parent);
            self.spatial.remove(curr);
            if caps.contains(Caps::CHILDREN) {
                stack.extend(self.child_lists.remove(curr).into_iter().flatten());
            }
            if observed && let Some(owner) = self.occupant_id(curr) {
                self.observe_occupant_retired(owner);
            }
            if caps.contains(Caps::OCCUPANT) {
                self.occupants.remove(curr);
            }
            // Retiring relationships can publish pseudo state or other sparse columns.
            self.clear_columns(
                curr,
                if passive {
                    caps
                } else {
                    self.links[curr].capabilities()
                },
            );
            #[cfg(debug_assertions)]
            self.assert_retired(curr);
            if record_removals {
                self.removals.push(curr);
            }
            removed += 1;
            self.links.remove(curr);
            let (flags, index) = self.dirty[curr];
            if !flags.is_empty() {
                self.dirty_queue.swap_remove(index as usize);
                if let Some(&moved) = self.dirty_queue.get(index as usize) {
                    self.dirty[moved].1 = index;
                }
            }
        }
        self.track_observation(|stats| stats.removed += removed);
        self.invalidate_affines();
    }

    fn retire_relationships(&mut self, curr: NodeId, caps: Caps, record_a11y: bool) {
        if caps.contains(Caps::MOUNT) {
            self.forget_mount_interaction_scope(curr);
        }
        if caps.contains(Caps::VISUAL_LINKS) {
            self.remove_visual_links(curr);
        }
        if caps.contains(Caps::ACTIVE_DESCENDANT) {
            self.retire_active_descendant(curr);
        }
        if caps.contains(Caps::DESCRIPTIONS) {
            self.retire_control_descriptions(curr);
        }
        // Even a plain node must publish removal to structural subscribers.
        let announcements = caps.contains(Caps::ANNOUNCEMENTS);
        if record_a11y || announcements {
            self.a11y_changes
                .remove_node(curr, announcements, record_a11y);
        }
        if caps.contains(Caps::WAKE) {
            self.wake_registry.retire_owner(curr);
            self.wake_registry.retire_surface(curr);
        }
        // Pending chords also reference unregistered ancestors along the route.
        if caps.contains(Caps::INPUT) || self.has_pending_chords() {
            self.remove_input_node(curr);
        }
        if caps.contains(Caps::FOCUS) {
            self.remove_focus_node(curr);
        }
        if caps.contains(Caps::MOTION) {
            self.motion.remove(curr);
        }
        if caps.contains(Caps::EXIT) {
            self.invalidate_exit(curr);
            self.forget_exit_presentation(curr);
        }
        if caps.contains(Caps::THEME) {
            self.remove_node_theme(curr);
        } else if caps.contains(Caps::TYPOGRAPHY) {
            self.remove_node_typography_only(curr);
        }
        if caps.contains(Caps::SCROLL_MOTION) {
            self.retire_scroll_motion(curr);
        }
    }

    pub(crate) fn reparent_layer_layout(&mut self, id: NodeId, parent: Option<NodeId>) {
        let Some(bounds) = self.bounds(id) else {
            return;
        };
        // Presentation can move independently of lexical ownership.
        self.layout.reparent(id, parent);
        self.spatial.write(id, self.relative_bounds(id, bounds));
        self.invalidate_affines();
        if let Some(owner) = self.parent(id) {
            self.sync_layout_child_order(owner);
            self.sync_item_group_for_child(id);
            self.children_changed([owner]);
        }
        self.mark_dirty(id, Dirty::ALL);
    }

    pub(crate) fn sync_layout_child_order(&mut self, parent: NodeId) {
        self.layout.reorder_children(
            parent,
            self.child_lists
                .get(parent)
                .into_iter()
                .flatten()
                .copied()
                .filter(|&id| !self.layers.separates_layout(id)),
        );
    }

    fn push_child(&mut self, parent: NodeId, child: NodeId) {
        self.note(parent, Caps::CHILDREN);
        let Some(entry) = self.child_lists.entry(parent) else {
            return;
        };
        entry.or_default().push(child);
        if self.styles.flags[child].z_index != 0 {
            self.update_child_z(parent, true);
        }
    }

    fn unlink(&mut self, child: NodeId, parent: Option<NodeId>) {
        if let Some(parent) = parent
            && let Some(children) = self.child_lists.get_mut(parent)
        {
            children.retain(|id| *id != child);
            if children.is_empty() {
                self.child_lists.remove(parent);
            }
            if self.styles.flags[child].z_index != 0 {
                self.update_child_z(parent, false);
            }
        }
    }
    fn update_child_z(&mut self, parent: NodeId, increment: bool) {
        if increment {
            self.note(parent, Caps::CHILDREN);
            if let Some(entry) = self.nonzero_z_children.entry(parent) {
                *entry.or_default() += 1;
            }
        } else if let Some(value) = self.nonzero_z_children.get_mut(parent) {
            *value -= 1;
            if *value == 0 {
                self.nonzero_z_children.remove(parent);
            }
        }
    }

    pub(crate) fn has_non_zero_z(&self, parent: NodeId) -> bool {
        self.nonzero_z_children.contains_key(parent)
    }
    fn children_changed(&mut self, parents: impl IntoIterator<Item = NodeId>) {
        self.scroll_changes.topology_changed();
        self.bump_paint_order();
        for parent in parents {
            self.refresh_document_spans_in(parent);
            self.invalidate(parent, TOPOLOGY_DIRTY, InvalidationCause::Topology);
        }
    }

    /// Sets the sibling order while keeping all nodes attached to their current parent.
    pub fn reorder_children(&mut self, parent: NodeId, order: &[NodeId]) -> Result<(), TreeError> {
        self.links.get(parent).ok_or(TreeError::MissingNode)?;
        let children = self.children(parent);
        if children == order {
            return Ok(());
        }
        if children.len() != order.len() {
            return Err(TreeError::InvalidChildOrder);
        }
        let is_child = |id| {
            self.links
                .get(id)
                .is_some_and(|links| links.parent == Some(parent))
        };
        let valid = if order.len() <= 16 {
            order
                .iter()
                .enumerate()
                .all(|(index, &id)| is_child(id) && !order[..index].contains(&id))
        } else {
            self.child_order_scratch.clear();
            order
                .iter()
                .all(|&id| is_child(id) && self.child_order_scratch.insert(id))
        };
        if !valid {
            return Err(TreeError::InvalidChildOrder);
        }
        self.child_lists[parent].copy_from_slice(order);
        self.layout.reorder_children(
            parent,
            order
                .iter()
                .copied()
                .filter(|&id| !self.layers.separates_layout(id)),
        );
        self.on_item_group_reordered(parent);
        self.children_changed([parent]);
        Ok(())
    }
    /// Replaces plain, single-line decorative text in an independently sized clipped box.
    /// Every other text node follows the ordinary authoritative update and layout path.
    pub fn set_text_decorative_fixed(
        &mut self,
        id: NodeId,
        text: impl Into<SmolStr>,
    ) -> Result<(), TreeError> {
        self.update_display_text(id, text.into(), true)
    }

    fn text_change_preserves_layout(&self, id: NodeId, next: &str, decorative: bool) -> bool {
        #[cfg(test)]
        TEXT_LAYOUT_PROOFS.set(TEXT_LAYOUT_PROOFS.get() + 1);
        use crate::layout::{AlignItems, AxisSizing, Length, Overflow};
        use crate::text::WhiteSpace;

        use crate::text::TextContent;
        if self.kind(id).is_none() {
            return false;
        }
        let flags = &self.styles.flags[id];
        let style = TextStyle::defaulted(self.text_styles.get(id));
        let capped_to_one_line = self.node_text_leaf_options(id).map_or_else(
            || style.max_lines.is_some_and(|lines| lines.get() == 1),
            |leaf| leaf.max_lines.is_some_and(|lines| lines.get() == 1),
        );
        let fixed_len =
            |length| matches!(length, Length::Px(value) if value.is_finite() && value >= 0.0);
        let fixed_axis = |sizing: Option<AxisSizing>, legacy: Length| match sizing {
            Some(AxisSizing::Length(length)) => fixed_len(length),
            Some(AxisSizing::Clamp { min, value, max }) => {
                fixed_len(value)
                    && (min == Length::Auto || fixed_len(min))
                    && max.is_none_or(fixed_len)
            }
            Some(_) => false,
            None => fixed_len(legacy),
        };
        let [w, h] = self.styles.sizing.get(id);
        let [[width, ..], [height, ..]] = self.styles.rust_axis_lengths(id);
        let single_line = |value: &str| {
            !value.contains([
                '\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}',
            ])
        };
        // An ancestor can forward its first child's baseline into a baseline-aligned row.
        let baseline = successors(Some(id), |&node| self.layout_parent(node)).any(|node| {
            let align = self.styles.layout[node].align_self.or_else(|| {
                self.layout_parent(node)
                    .map(|parent| self.styles.layout[parent].align_items)
            });
            align == Some(AlignItems::BASELINE)
        });
        let hides_axis = |axis| {
            matches!(axis, Overflow::Hidden | Overflow::Clip)
                || (axis == Overflow::Visible && flags.clip_children())
        };
        matches!(self.text_content(id), Some(TextContent::Plain(old)) if single_line(old))
            && single_line(next)
            && fixed_axis(w, width)
            && fixed_axis(h, height)
            && hides_axis(flags.overflow_x)
            && hides_axis(flags.overflow_y)
            && self.layout.fixed_text_minimum_is_independent(id)
            && (decorative && capped_to_one_line
                || !style.wrap
                || matches!(style.white_space, WhiteSpace::NoWrap | WhiteSpace::Pre))
            && !baseline
            && !self.layout.text_baseline_dependency(id)
            && !self.text_edits.contains_key(id)
            && self.children(id).is_empty()
            && flags.display() != Display::Contents
    }

    fn update_display_text(
        &mut self,
        id: NodeId,
        text: SmolStr,
        decorative: bool,
    ) -> Result<(), TreeError> {
        if decorative
            && !self.kinds.has_cached_text(id)
            && !self.text_edits.contains_key(id)
            && matches!(self.text_content(id), Some(TextContent::Plain(old)) if old == text.as_str())
        {
            return Ok(());
        }
        if !self.text_change_preserves_layout(id, &text, decorative) {
            return self.set_kind(id, NodeKind::Text(text));
        }
        if !decorative
            && matches!(self.text_content(id), Some(TextContent::Plain(old)) if old == text.as_str())
        {
            return Ok(());
        }
        self.kinds.clear_cached_text(id);
        let Some(NodeKind::Text(current)) = self.kinds.get_mut(id) else {
            unreachable!()
        };
        *current = text;

        self.invalidate_fixed_text(id);
        Ok(())
    }

    fn invalidate_fixed_text(&mut self, id: NodeId) {
        if !self.document_selections.is_empty() {
            self.clear_document_selections_in(id);
        }
        self.layout.invalidate_fixed_text(id);
        if self.text_may_restore_trimmed_ink(id) {
            self.ink_extent_changed(id);
        }
        self.mark_dirty(id, PAINT_A11Y);
    }

    pub(crate) fn set_kind(&mut self, id: NodeId, kind: NodeKind) -> Result<(), TreeError> {
        self.refresh_text_occupant(id);
        if let NodeKind::Text(text) = &kind {
            if self.stage_authoritative_text(id, text) {
                return Ok(());
            }
            if self.text_edits.contains_key(id) && self.secret_text(id) {
                self.kinds.clear_cached_text(id);
                if let Some(NodeKind::Text(current)) = self.kinds.get_mut(id)
                    && !current.is_empty()
                {
                    *current = SmolStr::default();
                }
                if let Some(edit) = self.text_edits.get_mut(id) {
                    edit.sync_external_authoritative_str(text.as_str());
                }
                self.sync_text_draft(id);
                return Ok(());
            }
            if !self.kinds.has_cached_text(id) && self.kind(id) == Some(&kind) {
                self.clear_document_owner(id);
                if let Some(edit) = self.text_edits.get_mut(id) {
                    edit.sync_external_authoritative(text.clone());
                    self.sync_text_draft(id);
                }
                return Ok(());
            }
        } else if self
            .current_text_edit(id)
            .is_some_and(TextEditState::composing)
        {
            return Err(TreeError::TextComposing);
        }
        // Slot geometry can change without replacing the inline content.
        if self.inline_text_alt.contains_key(id)
            && !matches!((self.kind(id), &kind),
            (Some(NodeKind::RichText(old)), NodeKind::RichText(new))
                if old.text == new.text && old.inline_boxes.iter().map(|b| (b.id, b.index))
                    .eq(new.inline_boxes.iter().map(|b| (b.id, b.index))))
        {
            self.inline_text_alt.remove(id);
        }
        self.edit_kind(id, |current| {
            let same_icon_mask = matches!((&*current, &kind),
                (NodeKind::Icon(old), NodeKind::Icon(new)) if old.id() == new.id());
            Some(update(current, kind) && !same_icon_mask)
        })
        .map(|_| ())
    }
    fn edit_kind(
        &mut self,
        id: NodeId,
        edit: impl FnOnce(&mut NodeKind) -> Option<bool>,
    ) -> Result<Option<bool>, TreeError> {
        self.links.get(id).ok_or(TreeError::MissingNode)?;
        let (was_text, was_sprite, was_viewport, mut changed, icon_metadata_changed) =
            self.kinds.edit(id, |kind| {
                let was_text = kind.text_content().is_some();
                let was_sprite = matches!(kind, NodeKind::Sprite { .. });
                let was_viewport = matches!(kind, NodeKind::Viewport { .. });
                let previous_icon = match kind {
                    NodeKind::Icon(icon) => Some(icon.clone()),
                    _ => None,
                };
                let changed = edit(kind);
                let icon_metadata_changed = changed == Some(false)
                    && matches!((previous_icon, kind), (Some(previous), NodeKind::Icon(current)) if previous != *current);
                (was_text, was_sprite, was_viewport, changed, icon_metadata_changed)
            });
        if changed.is_some() && self.kinds.clear_cached_text(id) {
            changed = Some(true);
        }
        if changed == Some(true) {
            if was_text {
                self.clear_document_selections_in(id);
            }
            let kind = &self.kinds[id];
            let is_text = kind.text_content().is_some();
            let is_sprite = matches!(kind, NodeKind::Sprite { .. });
            let is_viewport = matches!(kind, NodeKind::Viewport { .. });
            if was_sprite && !is_sprite {
                self.sprite_fits.remove(id);
                self.nine_slice_styles.remove(id);
                self.sprite_radial_fills.remove(id);
                self.atlas_regions.remove(id);
            }
            if was_sprite != is_sprite || was_viewport != is_viewport {
                self.texture_resources.remove(id);
            }
            if was_viewport && !is_viewport {
                self.viewport_contents.remove(id);
                self.viewport_shrink.remove(id);
            }
            if let Some(state) = self.text_edits.get_mut(id) {
                match kind {
                    NodeKind::Text(text) => {
                        state.sync_external_authoritative(text.clone());
                    }
                    NodeKind::RichText(rich) if state.selectable() => {
                        if state.draft() == rich.text.as_str() {
                            state.invalidate_geometry();
                        } else {
                            state.sync_external_authoritative(rich.text.clone());
                        }
                    }
                    _ => {
                        self.text_edits.remove(id);
                        self.note(id, Caps::TEXT);
                        self.finished_editing.insert(id);
                        self.refresh_text_pseudo(id);
                    }
                }
            }
            if was_text != is_text
                || matches!(self.kinds[id], NodeKind::Icon(_) | NodeKind::RichText(_))
            {
                self.band_geometry_changed(id);
            }
            if was_text != is_text {
                self.refresh_typography_node(id, true);
            }
            if was_text && !is_text {
                self.kinds.text_leaves.remove(id);
            }
            let mut flags = PAINT_A11Y;
            flags.set(Dirty::LAYOUT, was_text || is_text);
            flags.set(
                Dirty::HIT,
                was_viewport || is_viewport || was_sprite || is_sprite,
            );
            self.mark_dirty(id, flags);
        } else if icon_metadata_changed {
            self.ink_extent_changed(id);
            // Draw lists retain the complete icon, including paint properties unused by its mask.
            self.mark_subtree_paint(id);
        }
        Ok(changed)
    }
    /// Sets the shared inherited layout direction and default text locale.
    pub fn set_root_language(&mut self, direction: Direction, locale: Option<SmolStr>) {
        let mut dirty = SmallVec::<[_; 4]>::new();
        let direction_changed = update(&mut self.root_direction, direction);
        let locale_changed = update(&mut self.root_locale, locale);
        if direction_changed || locale_changed {
            self.invalidate_global_paint();
        }
        if direction_changed {
            self.sync_root_direction(direction);
            dirty.extend(self.layout.root_ids().filter_map(|id| {
                (self.styles.layout[id].direction == LayoutDirection::Inherit)
                    .then_some((id, TEXT_LAYOUT | Dirty::HIT))
            }));
        }
        if locale_changed {
            dirty.extend(self.kinds.iter().filter_map(|(id, kind)| {
                let inherits = self
                    .text_style(id)
                    .is_none_or(|style| style.locale.is_none());
                (kind.text_content().is_some() && inherits).then_some((id, TEXT_LAYOUT))
            }));
        }
        for (id, flags) in dirty {
            self.mark_dirty(id, flags);
        }
    }

    /// Compares the retained style to determine which subsystems need an update.
    pub(crate) fn set_style(&mut self, id: NodeId, style: NodeStyle) -> Result<(), TreeError> {
        self.write_style(id, style, true, self.focus_mode(id))
    }

    fn write_style(
        &mut self,
        id: NodeId,
        mut style: NodeStyle,
        replace: bool,
        previous_focus: FocusMode,
    ) -> Result<(), TreeError> {
        self.kind(id).ok_or(TreeError::MissingNode)?;
        let old_effective = self.styles.flags[id].display();
        let new_effective = self.styles.flags[id].display_with_style(&style);
        let starting = self.pseudo_state(id).contains(PseudoState::STARTING);
        let mut snap = self.transition_snap_for(id);
        if new_effective == Display::None {
            snap = crate::behaviors::TransitionSnap::All;
        } else if old_effective == Display::None && !starting {
            snap = crate::behaviors::TransitionSnap::All;
            self.note_subtree_reveal_snap(id);
        }
        self.motion
            .retarget_style(id, &mut self.styles, &mut style, replace, snap, starting);
        let clip_changed = self.styles.clip_path(id) != style.clip_path.as_ref();
        let old = self.styles.keys(id, self.layout.direction(id));
        let old_outset = self.band_ink_key(id);
        let flags = self.styles.replace(id, style);
        if self.band_ink_key(id) != old_outset {
            self.ink_extent_changed(id);
        }
        if clip_changed {
            self.request_placement_refresh(id);
        }
        self.finish_style_change(id, old, flags);
        self.effective_focus_policy_changed(id, previous_focus);
        Ok(())
    }

    /// Suspends a controller-owned subtree while retaining its authored display and retained state.
    pub fn set_control_hidden(&mut self, id: NodeId, hidden: bool) {
        self.set_runtime_hidden(id, style::NodeBits::CONTROL_HIDDEN, hidden);
    }

    /// Suspends a parked virtual-window spare slot independently of controller and layer visibility.
    pub fn set_slot_hidden(&mut self, id: NodeId, hidden: bool) {
        self.set_runtime_hidden(id, style::NodeBits::SLOT_HIDDEN, hidden);
    }

    pub(crate) fn set_layer_hidden(&mut self, id: NodeId, hidden: bool) {
        self.set_runtime_hidden(id, style::NodeBits::LAYER_HIDDEN, hidden);
    }

    fn set_runtime_hidden(&mut self, id: NodeId, reason: style::NodeBits, hidden: bool) {
        let Some(mut next) = self.styles.flags.get(id).copied() else {
            return;
        };
        next.set_hidden(reason, hidden);
        if next.display() == self.styles.flags[id].display() {
            self.styles.flags[id] = next;
            return;
        }
        let old = self.styles.keys(id, self.layout.direction(id));
        self.styles.flags[id] = next;
        self.finish_display_change(id, old, Dirty::ALL);
    }

    /// Updates projected pixel `w` and/or `h` in place for non-animated nodes without rebuilding a full [`NodeStyle`].
    #[doc(hidden)]
    pub fn set_projected_px_size(
        &mut self,
        id: NodeId,
        width: Option<f32>,
        height: Option<f32>,
    ) -> Result<bool, TreeError> {
        self.kind(id).ok_or(TreeError::MissingNode)?;
        let changed = self.styles.set_projected_px_size(id, width, height);
        if changed {
            self.style_changed(id, STYLE_LAYOUT, false, false);
        }
        Ok(changed)
    }

    /// Projects a controller-owned fraction of the available width onto a live part.
    /// Finite fractions are clamped to `0..=1`. `None` restores authored sizing.
    pub fn set_control_width_fraction(&mut self, id: NodeId, fraction: Option<f32>) {
        let width = fraction
            .filter(|fraction| fraction.is_finite())
            .map(|fraction| fraction.clamp(0.0, 1.0) * 100.0);
        if self.links.contains_key(id) && update_sparse(&mut self.styles.control_widths, id, width)
        {
            self.invalidate(id, STYLE_LAYOUT, InvalidationCause::Property);
        }
    }

    fn set_paint_property(
        &mut self,
        id: NodeId,
        name: &str,
        value: UiValue,
    ) -> Result<(), TreeError> {
        self.kind(id).ok_or(TreeError::MissingNode)?;
        let Some(property) = MotionProperty::from_name(name) else {
            return Ok(());
        };
        if !self.update_animation_base(id, property, &value)
            && !self.animate_property(id, property, &value)
            && let Some(flags) = self.styles.apply_property(id, name, &value)
        {
            if !flags.is_empty() && property == MotionProperty::Opacity {
                self.ink_extent_changed(id);
            }
            if !flags.is_empty() && property == MotionProperty::TextColor {
                self.invalidate_projected_foreground(id);
            }
            if matches!(
                property,
                MotionProperty::Background
                    | MotionProperty::TextColor
                    | MotionProperty::BorderColor
            ) && flags == Dirty::PAINT
            {
                self.invalidate_with_ink_hint(id, flags, InvalidationCause::Property, true);
            } else {
                self.style_changed(id, flags, false, false);
            }
        }
        Ok(())
    }

    pub(crate) fn publish_query_display(
        &mut self,
        id: NodeId,
        display: Option<crate::runtime::DisplayMode>,
    ) {
        if self.kind(id).is_none() || self.is_exiting_snapshot(id) {
            return;
        }
        let old = self.styles.keys(id, self.layout.direction(id));
        if self.styles.set_query_display(id, display) {
            self.finish_display_change(id, old, PAINT_A11Y | DirtyFlags::HIT);
        }
    }

    fn finish_display_change(
        &mut self,
        id: NodeId,
        old: style::StyleKeys,
        flags: DirtyFlags,
    ) -> bool {
        let new = self.styles.flags[id].display();
        if old.order.0 == Display::None
            && new != Display::None
            && !self.pseudo_state(id).contains(PseudoState::STARTING)
        {
            self.note_subtree_reveal_snap(id);
        } else if old.order.0 != Display::None && new == Display::None {
            self.settle_node_transitions(id);
        }
        self.finish_style_change(id, old, flags)
    }

    fn finish_style_change(
        &mut self,
        id: NodeId,
        old: style::StyleKeys,
        flags: DirtyFlags,
    ) -> bool {
        if flags.is_empty() {
            return false;
        }
        let new = self.styles.keys(id, self.layout.direction(id));
        if old.scroll_axes != new.scroll_axes || old.order.0 != new.order.0 {
            self.scroll_changes.topology_changed();
            self.publish_scroll_limit(id);
        }
        if old.foreground != new.foreground {
            self.ensure_projected_foreground_color(id);
            self.invalidate_projected_foreground(id);
        }
        if (old.order.1 == 0) != (new.order.1 == 0)
            && let Some(parent) = self.parent(id)
        {
            self.update_child_z(parent, new.order.1 != 0);
        }
        if old.hit.3 != new.hit.3
            || old.position != new.position
            || old.scroll_axes != new.scroll_axes
        {
            self.band_geometry_changed(id);
        }
        if old.hit.4 != new.hit.4 {
            self.invalidate_hit_band_path(id);
            self.dirty_hit_branch(id);
        }
        if old.hit.2 != new.hit.2 {
            self.request_placement_refresh(id);
        }
        let changed = self.style_changed(id, flags, old.order != new.order, old.hit != new.hit);
        if old.order.0 != new.order.0 || old.position != new.position {
            self.refresh_optical_parent(id);
            self.sync_item_group_for_child(id);
        }
        if (old.order.0 == Display::None) != (new.order.0 == Display::None) {
            self.refresh_motion_visibility(id);
            if new.order.0 != Display::None {
                self.sync_shared_element_visibility_in(id);
            }
        }
        if old.order.0 != Display::None && new.order.0 == Display::None {
            self.on_lifecycle_transition(Transition::NodeHidden(id));
        } else if old.order.0 != Display::Contents && new.order.0 == Display::Contents {
            self.recover_focus_where(id, |_, focused| focused == id);
        }
        changed
    }

    fn apply_live_text_value(&mut self, id: NodeId, value: &UiValue) -> bool {
        if let UiValue::Str(text) = value {
            return self.set_secret_editor_text(id, text).unwrap_or(false);
        }
        let mut next = NodeKind::Text(SmolStr::default());
        let _ = next.update_property("value", value);
        let NodeKind::Text(next) = next else {
            return false;
        };
        self.set_secret_editor_text(id, &next).unwrap_or(false)
    }

    /// Applies a declarative property with exact invalidation and respects deferred text edits.
    #[must_use]
    pub(crate) fn apply_property(&mut self, id: NodeId, prop: &str, value: &UiValue) -> bool {
        if prop == "stretch-shrink" {
            let factor = if *value == UiValue::Null {
                Some(1.0)
            } else {
                value.pixel_scalar()
            };
            return factor.is_some_and(|factor| {
                self.set_viewport_stretch_shrink(id, factor)
                    .unwrap_or(false)
            });
        }
        if let Some(changed) = self.apply_material_property(id, prop, value) {
            return changed;
        }
        if prop == "fit" && matches!(self.kind(id), Some(NodeKind::Sprite { .. })) {
            return texture_fit(value, TextureFit::Fill)
                .is_some_and(|fit| self.set_sprite_fit(id, fit));
        }
        if prop == "value" {
            self.refresh_text_occupant(id);
            if self.text_edits.contains_key(id)
                && (self.is_text_editing(id)
                    || self.secret_text(id)
                    || self.pending_text_edits(id).len() != 0)
            {
                return self.apply_live_text_value(id, value);
            }
        }
        if prop == "material"
            && self
                .current_text_edit(id)
                .is_some_and(TextEditState::composing)
        {
            return false;
        }
        match self.edit_kind(id, |kind| kind.update_property(prop, value)) {
            Ok(Some(changed)) => {
                let removed = prop == "stroke-width"
                    && self
                        .styles
                        .calcs
                        .get_mut(id)
                        .is_some_and(|table| table.clear_overridden(prop));
                return changed || removed;
            }
            Ok(None) => {}
            Err(_) => return false,
        }
        let flag = match prop {
            "disabled" => PseudoState::DISABLED,
            "selected" => PseudoState::SELECTED,
            "checked" => PseudoState::CHECKED,
            "read-only" => PseudoState::READ_ONLY,
            _ => PseudoState::empty(),
        };
        if !flag.is_empty() {
            return self.set_local_pseudo(id, flag, *value == UiValue::Bool(true));
        }
        if matches!(prop, "color" | "text-color") {
            match value.as_str() {
                Some("inherit") => {
                    return self
                        .set_node_text_color_spec(id, TextColorSpec::Inherit)
                        .unwrap_or(false);
                }
                Some("transparent") => {
                    return self
                        .set_node_text_color_spec(id, TextColorSpec::Transparent)
                        .unwrap_or(false);
                }
                _ => {}
            }
        }
        if prop == "box-shadow" && self.motion.has_node(id) {
            let mut changed = false;
            let _ = self.node_mut(id).and_then(|mut node| {
                node.edit_style(|style| {
                    changed = style.apply_property(prop, value);
                })
            });
            return changed;
        }
        if let Some(property) = MotionProperty::from_name(prop) {
            let removed = matches!(
                property,
                MotionProperty::TranslateX | MotionProperty::TranslateY
            ) && (*value == UiValue::Null || value.pixel_scalar().is_some())
                && self
                    .styles
                    .calcs
                    .get_mut(id)
                    .is_some_and(|table| table.clear_overridden(prop));
            if self.update_animation_base(id, property, value) {
                return removed;
            }
            let changed = self.animate_property(id, property, value) || removed;
            if property.spatial() || changed {
                return changed;
            }
        }
        let old = self.styles.keys(id, self.layout.direction(id));
        let previous_focus = self.focus_mode(id);
        let old_outset = self.band_ink_key(id);
        let authored_display = self.styles.flags[id].display;
        if let Some(flags) = self.styles.apply_property(id, prop, value) {
            if self.band_ink_key(id) != old_outset {
                self.ink_extent_changed(id);
            }
            if prop == "clip-path" && !flags.is_empty() {
                self.request_placement_refresh(id);
            }
            let changed = self.finish_display_change(id, old, flags);
            self.effective_focus_policy_changed(id, previous_focus);
            return changed || authored_display != self.styles.flags[id].display;
        }
        if self.kinds[id].text_content().is_none() {
            return false;
        }
        match prop {
            "vertical-align" => {
                let align = match (value, value.as_str()) {
                    (UiValue::Null, _) => None,
                    (_, Some("top")) => Some(TextVerticalAlign::Top),
                    (_, Some("center")) => Some(TextVerticalAlign::Center),
                    (_, Some("bottom")) => Some(TextVerticalAlign::Bottom),
                    _ => return false,
                };
                return self.set_text_vertical_align(id, align);
            }
            "placeholder" => {
                let hint = match value {
                    UiValue::Str(s) if !s.is_empty() => Some(SmolStr::from(s.clone())),
                    UiValue::Null | UiValue::Str(_) => None,
                    _ => return false,
                };
                return self.set_text_placeholder(id, hint);
            }
            _ => {}
        }
        self.update_text_property(id, prop, |style| {
            style.update_property(prop, value) == Some(true)
        })
    }

    fn update_text_property(
        &mut self,
        id: NodeId,
        prop: &str,
        update: impl FnOnce(&mut TextStyle) -> bool,
    ) -> bool {
        let mut default = None;
        let stored = self.text_styles.get_mut(id);
        let style = stored.unwrap_or_else(|| default.insert(TextStyle::default()));
        let shapes_reveal = |style: &TextStyle| {
            style.visible_chars_mode == VisibleCharsMode::BeforeShaping
                && style.reveal != crate::text::RevealLimit::All
        };
        let old_reveal_shapes = shapes_reveal(style);
        if !update(style) {
            return false;
        }
        let flags = match prop {
            "caret-color" | "selection-color" | "placeholder-color" | "text-effect"
            | "text-render-mode" => Dirty::PAINT,
            "visible-chars" | "visible-ratio" | "visible-chars-mode"
                if !old_reveal_shapes && !shapes_reveal(style) =>
            {
                Dirty::PAINT
            }
            "visible-chars" | "visible-ratio" | "visible-chars-mode" => TEXT_LAYOUT | Dirty::A11Y,
            _ => TEXT_LAYOUT,
        };
        let has_effect = style.text_effect.is_some();
        if let Some(style) = default {
            self.note(id, Caps::TEXT);
            self.text_styles.insert(id, style);
        }
        if prop == "text-effect" {
            self.layout.invalidate_text_envelope(id);
            self.track_text_effect(id, has_effect);
            self.ink_extent_changed(id);
        }
        if flags.contains(TEXT_LAYOUT)
            && let Some(edit) = self.text_edits.get_mut(id)
        {
            edit.invalidate_geometry();
        }
        self.mark_dirty(id, flags);
        true
    }

    pub(crate) fn track_text_effect(&mut self, id: NodeId, has_effect: bool) {
        if has_effect
            || self
                .text_glyph_modifier(id)
                .is_some_and(|m| m.is_animated())
        {
            self.note(id, Caps::TEXT);
            self.text_effect_nodes.insert(id);
        } else if !self.text_effect_nodes.is_empty() {
            self.text_effect_nodes.remove(&id);
        }
    }

    fn style_changed(
        &mut self,
        id: NodeId,
        flags: DirtyFlags,
        order_changed: bool,
        hit_shape_changed: bool,
    ) -> bool {
        if flags.contains(DirtyFlags::LAYOUT)
            && self.links[id].capabilities().contains(Caps::LAID_OUT)
        {
            self.dirty_hit_branch(id);
        }
        if order_changed {
            self.invalidate_branch_order(id);
        }
        if flags.contains(DirtyFlags::A11Y) {
            self.update_focus_candidate(id);
        }
        if self.styles.sizing.virtual_offsets.contains_key(id) && !self.virtual_slot_eligible(id) {
            self.retire_virtual_offset(id);
        }
        if flags.contains(DirtyFlags::LAYOUT) {
            self.sync_sticky_node(id);
        }
        self.invalidate(id, flags, InvalidationCause::Property);
        if (order_changed || hit_shape_changed) && !self.layers.is_closed(id) {
            self.invalidate_pointer_geometry();
        }
        !flags.is_empty()
    }
    pub(crate) fn invalidate(&mut self, id: NodeId, flags: DirtyFlags, cause: InvalidationCause) {
        self.invalidate_with_ink_hint(id, flags, cause, false);
    }

    pub(super) fn invalidate_with_ink_hint(
        &mut self,
        id: NodeId,
        flags: DirtyFlags,
        cause: InvalidationCause,
        color_only: bool,
    ) {
        if !flags.is_empty() && self.links.contains_key(id) {
            if cause == InvalidationCause::Semantics {
                self.sync_secret_node(id);
            }
            if !matches!(
                cause,
                InvalidationCause::Semantics
                    | InvalidationCause::Transform
                    | InvalidationCause::Topology
            ) && self.is_fresh_unlaid_invalidation(id, flags, color_only)
            {
                #[cfg(debug_assertions)]
                debug_assert!(self.layout.is_pending_full(id));
                if flags.contains(DirtyFlags::A11Y)
                    || flags.contains(TEXT_LAYOUT) && self.kinds[id].text_content().is_some()
                {
                    self.mark_semantics(id);
                }
                if flags.contains(Dirty::STYLE | Dirty::LAYOUT) {
                    self.invalidate_authored_direction(id);
                }
                if flags.contains(Dirty::LAYOUT)
                    && self.links[id].capabilities().contains(Caps::CHILDREN)
                {
                    self.refresh_optical_stack(id);
                    if self.styles.flags[id].display() == Display::Contents {
                        self.refresh_optical_parent(id);
                    }
                }
                if flags.contains(DirtyFlags::HIT) {
                    self.invalidate_pointer_geometry();
                }
                if self.observation.is_some() {
                    self.observe_invalidation(id, flags, cause);
                }
                return;
            }
            let (entry, index) = &mut self.dirty[id];
            if entry.is_empty() {
                *index = self.dirty_queue.len() as u32;
                self.dirty_queue.push(id);
            }
            entry.insert(flags);
            if flags.intersects(Dirty::STYLE | TEXT_LAYOUT) {
                // An ordinary scroll moves the clip over unchanged local ink. Transform
                // admission is checked separately when reading the scroll range index.
                if !matches!(
                    cause,
                    InvalidationCause::Transform | InvalidationCause::Topology
                ) {
                    let surface = self.layout_surface_root(id);
                    let ink = !color_only
                        && (flags.intersects(Dirty::LAYOUT | Dirty::HIT)
                            || !self.stable_box_ink(id));
                    let ink_extent =
                        flags.contains(Dirty::LAYOUT) && self.kinds[id].text_content().is_some();
                    self.note(surface, Caps::SURFACE);
                    if let Some(entry) = self.surface_paint.entry(surface) {
                        let revision = entry.or_default();
                        revision.content = revision.content.wrapping_add(1);
                        if ink_extent {
                            revision.ink_extent = revision.ink_extent.wrapping_add(1);
                        }
                        if ink {
                            revision.ink = revision.ink.wrapping_add(1);
                        }
                    }
                    if self.surface_paint.len() <= 1 && self.layout.surface_count() <= 1 {
                        let mut cleared = SURFACE_PAINT_CONTENT;
                        if ink_extent {
                            cleared |= SURFACE_PAINT_INK_EXTENT;
                        }
                        if ink {
                            cleared |= SURFACE_PAINT_INK;
                        }
                        *self.surface_paint_observed.get_mut() &= !cleared;
                    }
                }
                if cause == InvalidationCause::Topology {
                    self.invalidate_hit_band_path(id);
                }
                if color_only {
                    self.advance_paint_revision(id);
                } else {
                    self.mark_subtree_paint(id);
                }
            }
            if flags.intersects(TEXT_LAYOUT) {
                self.dirty_visuals = true;
                self.layout.dirty_surface(id, &self.layers);
            }
            if flags.contains(DirtyFlags::A11Y)
                || flags.contains(TEXT_LAYOUT) && self.kinds[id].text_content().is_some()
            {
                self.mark_semantics(id);
            }
            if flags.contains(Dirty::STYLE | Dirty::LAYOUT) {
                self.invalidate_authored_direction(id);
            }
            // Includes structural edits, axis changes and layout-only detach/restore
            // of frozen exit snapshots. Only a threshold crossing dirties labels.
            if flags.contains(Dirty::LAYOUT)
                && self.links[id].capabilities().contains(Caps::CHILDREN)
            {
                self.refresh_optical_stack(id);
                if self.styles.flags[id].display() == Display::Contents {
                    self.refresh_optical_parent(id);
                }
            }
            self.layout.invalidate(id, flags);
            if flags.contains(DirtyFlags::HIT) {
                self.invalidate_pointer_geometry();
            }
            self.observe_invalidation(id, flags, cause);
            if cause == InvalidationCause::Semantics
                && (flags.contains(DirtyFlags::HIT) || self.styles.flags[id].aria_hidden())
            {
                self.sync_shared_element_visibility_in(id);
            }
        }
    }

    pub(crate) fn ink_extent_changed(&mut self, id: NodeId) {
        self.invalidate_paint_band_path(id);
        let surface = self.layout_surface_root(id);
        self.note(surface, Caps::SURFACE);
        if let Some(entry) = self.surface_paint.entry(surface) {
            let revision = entry.or_default();
            revision.ink_extent = revision.ink_extent.wrapping_add(1);
        }
    }

    pub(crate) fn surface_paint_revision(&self, id: NodeId) -> SurfacePaint {
        self.paint_rev_observed.store(true, Ordering::Relaxed);
        self.surface_paint_observed
            .store(SURFACE_PAINT_ALL, Ordering::Relaxed);
        self.surface_paint
            .get(self.layout_surface_root(id))
            .copied()
            .unwrap_or_default()
    }

    pub(crate) fn subtree_paint_revision(&self, id: NodeId) -> u64 {
        self.paint_rev_observed.store(true, Ordering::Relaxed);
        self.subtree_paint_rev[id]
    }

    pub(crate) fn paint_mutation_revision(&self) -> u64 {
        self.paint_rev_observed.store(true, Ordering::Relaxed);
        self.paint_mutation_rev
    }

    pub(crate) fn global_paint_revision(&self) -> u64 {
        self.global_paint_rev
    }

    /// Shared inputs such as lexical theme tables can affect disjoint paint branches.
    pub(crate) fn invalidate_global_paint(&mut self) {
        self.invalidate_paint_content();
        self.global_ink_rev = self.global_paint_rev;
    }

    /// Invalidate shared command inputs when ink is unchanged or all affected
    /// geometry readers have already invalidated their own paths.
    fn invalidate_paint_content(&mut self) {
        self.global_paint_rev = next_identity();
    }

    pub(crate) fn global_ink_revision(&self) -> u64 {
        self.global_ink_rev
    }

    /// Retained paint stamps advance independently of the transient dirty queue.
    pub(crate) fn mark_subtree_paint(&mut self, id: NodeId) {
        self.invalidate_paint_band_path(id);
        self.advance_paint_revision(id);
    }

    pub(crate) fn mark_layout_paint(
        &mut self,
        id: NodeId,
        old: Rect,
        new: Rect,
        invalidated: &mut Option<(NodeId, u64)>,
    ) {
        self.advance_paint_revision(id);
        let Some(parent) = self.parent(id) else {
            return;
        };
        let stable_units = self.stable_band_units(id);
        if !stable_units
            || old.y != new.y
            || old.height != new.height
            || !self.stable_horizontal_band(id, old.width != new.width)
        {
            let previous = invalidated.replace((parent, self.paint_mutation_rev));
            let stop = previous
                .filter(|&(_, rev)| rev == self.paint_mutation_rev)
                .map(|(node, _)| node);
            self.invalidate_layout_bands(parent, (!stable_units).then_some(id), stop);
        }
    }

    fn advance_paint_revision(&mut self, id: NodeId) {
        // Keep frozen spatial bounds, but release placement before restoring live layout.
        if self.styles.sizing.virtual_offsets.contains_key(id) && self.is_exiting_snapshot(id) {
            self.retire_virtual_offset(id);
        }
        if self.paint_mutation_rev == 0 || *self.paint_rev_observed.get_mut() {
            if self.paint_mutation_rev == u64::MAX {
                self.subtree_paint_rev.iter_mut().for_each(|rev| *rev = 0);
                self.paint_mutation_rev = 0;
                self.invalidate_global_paint();
            }
            self.paint_mutation_rev += 1;
            *self.paint_rev_observed.get_mut() = false;
        }
        let revision = self.paint_mutation_rev;
        let mut current = Some(id);
        while let Some(node) = current {
            let Some(links) = self.links.get(node) else {
                break;
            };
            let stamp = &mut self.subtree_paint_rev[node];
            if *stamp == revision {
                break;
            }
            *stamp = revision;
            current = links.parent;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LayerProjection {
    pub(crate) rotation: f32,
    pub(crate) offset: [f32; 2],
    pub(crate) origin: [f32; 2],
}

bitflags! {
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    struct TransformOriginSources: u8 {
        const EXPLICIT = 1 << 0;
        const TRANSFORM = 1 << 1;
    }
}

fields_with_defaults! {
    /// A visual transform around a normalized origin within the node's layout rectangle.
    /// Paint and hit geometry follow the transform without reflowing the layout.
    #[derive(Debug, Clone, Copy, PartialEq)]
    Transform2d {
        /// Displacement on the x and y axes in logical pixels.
        translate: [f32; 2] = [0.0; 2],
        /// Horizontal and vertical scale factors about the origin.
        scale: [f32; 2] = [1.0; 2],
        /// Clockwise radians in the logical Y-down plane.
        rotation: f32 = 0.0,
        /// X and Y shear angles in radians.
        skew: [f32; 2] = [0.0; 2],
        /// Rotation around the X axis, in radians.
        rotate_x: f32 = 0.0,
        /// Rotation around the Y axis, in radians.
        rotate_y: f32 = 0.0,
        /// Translation toward the camera in logical pixels.
        translate_z: f32 = 0.0,
        /// Camera distance in logical pixels. A non-positive value disables perspective.
        perspective: f32 = 0.0,
        /// Pivot expressed as fractions of the box width and height.
        origin: [f32; 2] = [0.5; 2],
    }
}

impl Transform2d {
    fn is_finite(self) -> bool {
        [
            self.rotation,
            self.rotate_x,
            self.rotate_y,
            self.translate_z,
            self.perspective,
        ]
        .into_iter()
        .all(f32::is_finite)
            && [self.translate, self.scale, self.skew, self.origin]
                .into_iter()
                .flatten()
                .all(f32::is_finite)
            && (self.perspective <= 0.0 || self.perspective.recip().is_finite())
    }

    /// True when the transform leaves depth and homogeneous W unchanged.
    pub fn is_affine(self) -> bool {
        self.rotate_x == 0.0
            && self.rotate_y == 0.0
            && self.translate_z == 0.0
            && self.perspective <= 0.0
    }

    fn pivot(self, bounds: Rect) -> [f32; 2] {
        [
            bounds.x + bounds.width * self.origin[0],
            bounds.y + bounds.height * self.origin[1],
        ]
    }

    fn axes(self) -> [[f32; 2]; 2] {
        let (sin, cos) = self.rotation.sin_cos();
        let [scale_x, scale_y] = self.scale;
        if self.skew == [0.0; 2] {
            return [
                [cos * scale_x, sin * scale_x],
                [-sin * scale_y, cos * scale_y],
            ];
        }
        let [skew_x, skew_y] = self.skew.map(f32::tan);
        [
            [
                (cos - sin * skew_y) * scale_x,
                (sin + cos * skew_y) * scale_x,
            ],
            [
                (cos * skew_x - sin) * scale_y,
                (sin * skew_x + cos) * scale_y,
            ],
        ]
    }

    pub(crate) fn affine(self, bounds: Rect) -> Affine2d {
        let [tx, ty] = self.translate;
        let pivot = self.pivot(bounds);
        let [x_axis, y_axis] = self.axes();
        let linear = Affine2d::from_cols(x_axis, y_axis, [0.0; 2]);
        let [x, y] = linear.point(pivot);
        Affine2d::from_cols(x_axis, y_axis, [pivot[0] - x + tx, pivot[1] - y + ty])
    }

    /// Maps draw coordinates around the node's pivot, in column-major order.
    /// Positive Z approaches the camera and perspective sets `w = 1 - z / distance`.
    pub fn matrix4(self, bounds: Rect) -> [[f32; 4]; 4] {
        if self.is_affine() {
            return self.affine(bounds).matrix();
        }
        let pivot = self.pivot(bounds);
        let [x_axis, y_axis] = self.axes();
        let linear = Affine2d::from_cols(x_axis, y_axis, [0.0; 2]).matrix();
        let (sin_x, cos_x) = self.rotate_x.sin_cos();
        let (sin_y, cos_y) = self.rotate_y.sin_cos();
        let rotate_x = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, cos_x, sin_x, 0.0],
            [0.0, -sin_x, cos_x, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let rotate_y = [
            [cos_y, 0.0, -sin_y, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [sin_y, 0.0, cos_y, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let mut translate = Affine2d::translation(self.translate).matrix();
        translate[3][2] = self.translate_z;
        let mut perspective = Affine2d::IDENTITY.matrix();
        if self.perspective > 0.0 {
            perspective[2][3] = -self.perspective.recip();
        }
        [
            linear,
            rotate_y,
            rotate_x,
            translate,
            perspective,
            Affine2d::translation(pivot).matrix(),
        ]
        .into_iter()
        .fold(
            Affine2d::translation(pivot.map(|coord| -coord)).matrix(),
            |product, transform| multiply_matrices(transform, product),
        )
    }
}

fn texture_fit(value: &UiValue, default: TextureFit) -> Option<TextureFit> {
    Some(match (value, value.as_str()) {
        (UiValue::Null, _) => default,
        (_, Some("fill")) => TextureFit::Fill,
        (_, Some("contain")) => TextureFit::Contain,
        (_, Some("cover")) => TextureFit::Cover,
        (_, Some("scale-down" | "scale_down")) => TextureFit::ScaleDown,
        _ => return None,
    })
}

impl UiTree {
    /// Selects the node's existing normalized `origin-x` and `origin-y` channels over an
    /// automatic popup pivot. Use this for authored origins including an explicit center.
    /// Clearing this flag restores automatic placement unless `NodeMut::set_transform`
    /// provides a non-default origin. Automatic mode applies the channels' displacement
    /// from the default center to the placement pivot.
    pub fn set_transform_origin_explicit(
        &mut self,
        id: NodeId,
        explicit: bool,
    ) -> Result<bool, TreeError> {
        self.kind(id).ok_or(TreeError::MissingNode)?;
        Ok(self.set_transform_origin_source(id, TransformOriginSources::EXPLICIT, explicit))
    }

    fn set_transform_origin_source(
        &mut self,
        id: NodeId,
        source: TransformOriginSources,
        enabled: bool,
    ) -> bool {
        let previous = self
            .transform_origin_sources
            .get(id)
            .copied()
            .unwrap_or_default();
        let mut next = previous;
        next.set(source, enabled);
        self.note(id, Caps::PAINT);
        let changed = update_sparse(
            &mut self.transform_origin_sources,
            id,
            (!next.is_empty()).then_some(next),
        );
        if previous.is_empty() != next.is_empty()
            && self
                .layer_projections
                .get(id)
                .is_some_and(|projection| projection.origin != Transform2d::default().origin)
            && let Some(transform) = self.transform(id)
        {
            self.transform_geometry_changed(id, true, !transform.is_affine());
        }
        changed
    }

    pub(crate) fn presentation_transform(
        &self,
        id: NodeId,
        projection: Option<&LayerProjection>,
    ) -> Option<Transform2d> {
        let rotation = projection.map_or(0.0, |projection| projection.rotation);
        let mut transform = match self.transform(id) {
            Some(transform) => transform,
            None if rotation != 0.0 => Transform2d::default(),
            None => return None,
        };
        transform.rotation += rotation;
        if let Some(projection) = projection
            && !self.transform_origin_sources.contains_key(id)
        {
            let center = Transform2d::default().origin;
            transform.origin = std::array::from_fn(|axis| {
                projection.origin[axis] + (transform.origin[axis] - center[axis])
            });
        }
        Some(transform)
    }

    pub(crate) fn set_layer_projection(&mut self, id: NodeId, projection: Option<LayerProjection>) {
        let projection = projection.filter(|projection| {
            projection.rotation != 0.0
                || projection.offset != [0.0; 2]
                || projection.origin != Transform2d::default().origin
        });
        self.note(id, Caps::PAINT);
        if update_sparse(&mut self.layer_projections, id, projection) {
            self.band_geometry_changed(id);
            self.publish_spatial_change(id);
        }
    }

    fn transform_geometry_changed(&mut self, id: NodeId, changed: bool, projective: bool) -> bool {
        let updated = self.spatial_changed(id, changed);
        if updated {
            self.refresh_transform_sticky_offsets(id);
            if projective {
                let mut stack: SmallVec<[NodeId; 16]> = self.children(id).iter().copied().collect();
                while let Some(child) = stack.pop() {
                    self.mark_semantic_geometry(child);
                    stack.extend(self.children(child).iter().copied());
                }
            }
        }
        updated
    }

    accessors! {
        pub(crate) fn write_transform(&mut self, id: NodeId, transform: Transform2d) -> bool = {
            if !transform.is_finite() { return false; }
            let was_transformed = self.transforms.contains_key(id);
            let was_projective = self.transform(id).is_some_and(|old| !old.is_affine());
            let changed = if transform == Transform2d::default() {
                self.clear_affine(id);
                self.transforms.remove(id).is_some()
            } else { self.note(id, Caps::PAINT); self.transforms.insert(id, transform) != Some(transform) };
            if changed && was_transformed != self.transforms.contains_key(id) {
                self.band_geometry_changed(id);
            }
            self.transform_geometry_changed(id, changed, was_projective || !transform.is_affine())
        };
        pub(crate) fn set_transform(&mut self, id: NodeId, mut transform: Transform2d) -> Result<bool, TreeError> = {
            self.kind(id).ok_or(TreeError::MissingNode)?;
            if !transform.is_finite() { return Err(TreeError::InvalidGeometry); }
            let origin_changed = self.set_transform_origin_source(
                id, TransformOriginSources::TRANSFORM, transform.origin != Transform2d::default().origin,
            );
            let old = self.transform(id).unwrap_or_default();
            if self.interrupts_translation(id, transform.translate.map(Some)) {
                self.retain_glide_start(id);
            } else if self.translation_motion_endpoints(id).is_none() && !self.motion.flips.contains(id) {
                self.motion.glide_starts.remove(&id);
            }
            let snap = self.transition_snap_for(id);
            let starting = self.pseudo_state(id).contains(PseudoState::STARTING);
            self.motion
                .retarget_transform(id, old, &mut transform, snap, starting);
            Ok(self.write_transform(id, transform) || origin_changed)
        };
        pub(crate) fn center(&self, id: NodeId) -> [f32; 2] = {
            let r = self.visual_bounds(id).unwrap_or_default();
            [r.x + r.width * 0.5, r.y + r.height * 0.5]
        };
        /// Returns the full fitted image in layout coordinates, before cropping Cover at the border box.
        pub fn viewport_content_rect(&self, id: NodeId) -> Option<Rect> =
            self.viewport_fit_rect(id, self.bounds(id)?);
        pub(crate) fn set_scroll_content_extent(&mut self, id: NodeId, extent: [f32; 2]) -> Result<(), TreeError> = {
            if extent.into_iter().any(|size| !size.is_finite() || size < 0.0) {
                return Err(TreeError::InvalidGeometry);
            }
            let previous = self.scroll_content_extents.get(id).copied().unwrap_or_default();
            self.note(id, Caps::SCROLL);
            if update_sparse(&mut self.scroll_content_extents, id, (extent != [0.0; 2]).then_some(extent)) {
                if let Some(origin) = self.scroll_scene_origins.get(id).copied() {
                    let next = std::array::from_fn(|axis| {
                        if previous[axis] > 0.0 && extent[axis] == 0.0 { 0.0 } else { origin[axis] }
                    });
                    self.set_scroll_scene_origin(id, next);
                }
                self.mark_dirty(id, Dirty::LAYOUT | PAINT_HIT);
            }
            Ok(())
        };

        /// Uses this aspect ratio to fit both the viewport image and its interactive region.
        pub(crate) fn set_viewport_content_size(&mut self, id: NodeId, size: Option<[f32; 2]>) -> Result<(), TreeError> = {
            if !matches!(self.kind(id).ok_or(TreeError::MissingNode)?, NodeKind::Viewport { .. }) {
                return Err(TreeError::NotViewport);
            }
            if size.is_some_and(|size| size.into_iter().any(|extent| !extent.is_finite() || extent <= 0.0)) {
                return Err(TreeError::InvalidGeometry);
            }
            self.note(id, Caps::SCROLL);
            if update_sparse(&mut self.viewport_contents, id, size) { self.mark_dirty(id, PAINT_HIT); }
            Ok(())
        };
    }

    /// Changes how the viewport image fits its box. Returns whether its fit changed.
    pub fn set_viewport_fit(&mut self, id: NodeId, fit: TextureFit) -> Result<bool, TreeError> {
        self.links.get(id).ok_or(TreeError::MissingNode)?;
        let Some(NodeKind::Viewport { fit: current, .. }) = self.kinds.get_mut(id) else {
            return Err(TreeError::NotViewport);
        };
        let changed = update(current, fit);
        if changed {
            self.mark_dirty(id, PAINT_HIT);
        }
        Ok(changed)
    }

    /// Sets the divisor of a viewport's logical target size. Invalid factors reset it to one.
    pub fn set_viewport_stretch_shrink(
        &mut self,
        id: NodeId,
        factor: f32,
    ) -> Result<bool, TreeError> {
        if !matches!(
            self.kind(id).ok_or(TreeError::MissingNode)?,
            NodeKind::Viewport { .. }
        ) {
            return Err(TreeError::NotViewport);
        }
        let factor = if factor.is_finite() && factor > 0.0 {
            factor
        } else {
            1.0
        };
        self.note(id, Caps::SCROLL);
        let changed = update_sparse(
            &mut self.viewport_shrink,
            id,
            (factor != 1.0).then_some(factor),
        );
        if changed {
            self.mark_dirty(id, DirtyFlags::PAINT);
        }
        Ok(changed)
    }

    /// Reports a viewport's logical render target size before surface scaling and pixel rounding.
    pub fn viewport_target_size(&self, id: NodeId) -> Option<[f32; 2]> {
        let fitted = self.viewport_content_rect(id)?;
        let shrink = self.viewport_shrink.get(id).copied().unwrap_or(1.0);
        Some([fitted.width, fitted.height].map(|extent| (extent / shrink).min(f32::MAX)))
    }

    pub(crate) fn viewport_fit_rect(&self, id: NodeId, bounds: Rect) -> Option<Rect> {
        let NodeKind::Viewport { fit, .. } = self.kind(id)? else {
            return None;
        };
        Some(
            self.viewport_contents
                .get(id)
                .map_or(bounds, |&size| fit.fit_rect(bounds, size)),
        )
    }

    pub(crate) fn viewport_paint_rect(&self, id: NodeId, bounds: Rect) -> Option<Rect> {
        self.viewport_fit_rect(id, bounds)?.intersection(bounds)
    }

    /// Maps a node-local point (as supplied by `HitFilter`) to the viewport's texture UV.
    /// Returns `None` in letterbox bars and outside the visible viewport.
    pub fn viewport_point_to_uv(&self, id: NodeId, point: [f32; 2]) -> Option<[f32; 2]> {
        let NodeKind::Viewport { uv, .. } = self.kind(id)? else {
            return None;
        };
        let bounds = self.local_bounds(id)?;
        let bounds = Rect::new(0.0, 0.0, bounds.width, bounds.height);
        let (visible, uv) = self.viewport_paint_geometry(id, bounds, *uv)?;
        let visible = self.texture_hit_rect(id, visible);
        visible
            .contains(point[0], point[1])
            .then(|| viewport_uv(visible, uv, point))
    }

    pub(crate) fn viewport_paint_geometry(
        &self,
        id: NodeId,
        bounds: Rect,
        uv: UvRect,
    ) -> Option<(Rect, UvRect)> {
        let fitted = self.viewport_fit_rect(id, bounds)?;
        let visible = bounds.intersection(fitted)?;
        if visible == fitted {
            return Some((visible, uv));
        }
        let [u0, v0] = viewport_uv(fitted, uv, [visible.x, visible.y]);
        let [u1, v1] = viewport_uv(
            fitted,
            uv,
            [visible.x + visible.width, visible.y + visible.height],
        );
        Some((visible, UvRect { u0, v0, u1, v1 }))
    }

    /// Maps node-local hit coordinates to the sprite atlas UV using the painted fit and RTL direction.
    /// A nine-slice override supplies unrotated insets and their scale instead of the painted caps.
    pub fn sprite_point_to_uv(
        &self,
        id: NodeId,
        point: [f32; 2],
        texture_size: [f32; 2],
        nine_slice: Option<(NineSliceInsets, f32)>,
    ) -> Option<[f32; 2]> {
        let NodeKind::Sprite {
            texture,
            uv,
            nine_slice: retained,
        } = self.kind(id)?
        else {
            return None;
        };
        self.texture_for_paint(id, Some(*texture))?;
        let bounds = self.local_bounds(id)?;
        let bounds = Rect::new(0.0, 0.0, bounds.width, bounds.height);
        let fit = self.sprite_fit(id);
        let mirrored = crate::paint::mirror_rtl(self, id);
        let paint = TexturePaint::default().with(|paint| {
            paint.nine_slice = nine_slice
                .map(|(insets, inset_scale)| NineSliceInsets {
                    inset_scale,
                    ..insets
                })
                .or(*retained);
            paint.nine_slice_style = self.nine_slice_style(id);
            paint.radial_fill = self.sprite_radial_fill(id);
        });
        if let Some(mut region) = self.resolved_atlas_region(id) {
            if nine_slice.is_some() {
                region.nine_slice = None;
            }
            let paint = paint.with(|options| {
                options.corners = self.resolved_corners(id);
                options.corner_smoothing = self.resolved_corner_smoothing(id);
            });
            return crate::paint::AtlasSpritePaint::new(region, bounds, fit, mirrored, paint)?
                .point_to_uv(self, id, point, texture_size);
        }
        map_sprite_local_to_uv(
            point,
            self.texture_hit_rect(id, bounds),
            *uv,
            fit,
            texture_size,
            paint,
            mirrored,
        )
    }

    fn texture_hit_rect(&self, id: NodeId, bounds: Rect) -> Rect {
        self.world_space(id)
            .and_then(|world| self.space_snap(id, world))
            .map_or(bounds, |snap| snap.rect(bounds))
    }

    pub(crate) fn texture_for_paint(
        &self,
        id: NodeId,
        direct: Option<TextureId>,
    ) -> Option<TextureId> {
        match self.texture_resource(id) {
            Some(resource) => resource.effective_texture(direct),
            None => direct.filter(|texture| texture.0 != 0),
        }
    }

    /// Changes a sprite's fit mode. Returns whether its paint changed.
    #[must_use]
    pub fn set_sprite_fit(&mut self, id: NodeId, fit: TextureFit) -> bool {
        if !matches!(self.kind(id), Some(NodeKind::Sprite { .. })) {
            return false;
        }
        self.note(id, Caps::PAINT);
        let changed = update_sparse(
            &mut self.sprite_fits,
            id,
            (fit != TextureFit::Fill).then_some(fit),
        );
        if changed {
            self.mark_dirty(id, PAINT_HIT);
        }
        changed
    }

    /// Sets the middle-slice sampling modes without changing the authored insets.
    pub fn set_nine_slice_style(
        &mut self,
        id: NodeId,
        style: NineSliceStyle,
    ) -> Result<(), TreeError> {
        if !matches!(
            self.kind(id).ok_or(TreeError::MissingNode)?,
            NodeKind::Sprite { .. }
        ) {
            return Err(TreeError::NotSprite);
        }
        self.note(id, Caps::PAINT);
        if update_sparse(
            &mut self.nine_slice_styles,
            id,
            (style != NineSliceStyle::default()).then_some(style),
        ) {
            self.mark_dirty(id, PAINT_HIT);
        }
        Ok(())
    }

    /// Sets the visible sweep for sprite painting and alpha hit testing.
    pub fn set_sprite_radial_fill(
        &mut self,
        id: NodeId,
        fill: Option<SpriteRadialFill>,
    ) -> Result<(), TreeError> {
        if !matches!(
            self.kind(id).ok_or(TreeError::MissingNode)?,
            NodeKind::Sprite { .. }
        ) {
            return Err(TreeError::NotSprite);
        }
        let fill = fill
            .map(SpriteRadialFill::sanitized)
            .filter(|fill| fill.amount() < 1.0);
        self.note(id, Caps::PAINT);
        if update_sparse(&mut self.sprite_radial_fills, id, fill) {
            self.mark_dirty(id, PAINT_HIT);
        }
        Ok(())
    }

    /// Returns the effective filters for an isolated subtree, omitting identity effects.
    pub fn layer_effect(&self, id: NodeId) -> Option<fret_render::LayerEffect> {
        self.kind(id)?;
        let mut effect = fret_render::LayerEffect::default();
        effect.color_matrix = self.color_matrix(id).copied();
        effect.blur = self.styles.filter_blur(id).copied().unwrap_or_default();
        effect.drop_shadow = self.styles.drop_shadow(id).copied().flatten();
        let effect = effect.sanitized();
        (!effect.is_identity()).then_some(effect)
    }

    pub(crate) fn layer_blend_mode(&self, id: NodeId) -> fret_render::BlendMode {
        self.styles
            .mask(id)
            .copied()
            .flatten()
            .unwrap_or(self.styles.flags[id].blend_mode)
    }

    /// Filters the node's composited subtree in linear RGBA. Identity needs no isolated layer.
    pub fn set_color_matrix(
        &mut self,
        id: NodeId,
        matrix: Option<ColorMatrix>,
    ) -> Result<(), TreeError> {
        self.kind(id).ok_or(TreeError::MissingNode)?;
        if matrix.is_some_and(|matrix| !matrix.rows.iter().flatten().all(|value| value.is_finite()))
        {
            return Err(TreeError::InvalidColorMatrix);
        }
        let matrix = matrix.filter(|matrix| *matrix != ColorMatrix::IDENTITY);
        self.note(id, Caps::PAINT);
        if update_sparse(&mut self.color_matrices, id, matrix) {
            self.ink_extent_changed(id);
            self.mark_dirty(id, Dirty::PAINT);
        }
        Ok(())
    }

    /// Saturation of the blurred backdrop. One leaves its color unchanged.
    pub fn backdrop_saturation(&self, id: NodeId) -> f32 {
        self.backdrop_saturations.get(id).copied().unwrap_or(1.0)
    }

    /// Sets the saturation to apply to this node's backdrop blur.
    pub fn set_backdrop_saturation(
        &mut self,
        id: NodeId,
        saturation: f32,
    ) -> Result<(), TreeError> {
        self.kind(id).ok_or(TreeError::MissingNode)?;
        let saturation = if saturation.is_finite() {
            saturation.max(0.0)
        } else {
            1.0
        };
        self.note(id, Caps::PAINT);
        if update_sparse(
            &mut self.backdrop_saturations,
            id,
            (saturation != 1.0).then_some(saturation),
        ) {
            self.mark_dirty(id, Dirty::PAINT);
        }
        Ok(())
    }

    pub(crate) fn spatial_changed(&mut self, id: NodeId, changed: bool) -> bool {
        if changed {
            self.request_placement_refresh(id);
            self.publish_spatial_change(id);
        }
        changed
    }

    pub(crate) fn publish_spatial_change(&mut self, id: NodeId) {
        self.invalidate_affine_branch(id);
        self.mark_semantic_geometry(id);
        self.invalidate(id, PAINT_HIT, InvalidationCause::Transform);
    }
}

fn viewport_uv(bounds: Rect, uv: UvRect, [x, y]: [f32; 2]) -> [f32; 2] {
    [
        uv.u0 + (uv.u1 - uv.u0) * ((x - bounds.x) / bounds.width),
        uv.v0 + (uv.v1 - uv.v0) * ((y - bounds.y) / bounds.height),
    ]
}

#[cfg(test)]
#[test]
fn small_child_reorders_leave_large_validation_scratch_untouched() -> Result<(), TreeError> {
    let mut tree = UiTree::new();
    let large = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut reversed: Vec<_> = (0..512)
        .map(|_| tree.spawn_child(large, NodeKind::Box, NodeStyle::default()))
        .collect::<Result<_, _>>()?;
    reversed.reverse();
    tree.reorder_children(large, &reversed)?;
    assert_eq!(tree.child_order_scratch.len(), reversed.len());

    let small = tree.spawn(NodeKind::Box, NodeStyle::default());
    let first = tree.spawn_child(small, NodeKind::Box, NodeStyle::default())?;
    let second = tree.spawn_child(small, NodeKind::Box, NodeStyle::default())?;
    tree.reorder_children(small, &[second, first])?;
    assert_eq!(tree.children(small), [second, first]);
    for invalid in [[second, second], [first, reversed[0]]] {
        assert!(matches!(
            tree.reorder_children(small, &invalid),
            Err(TreeError::InvalidChildOrder)
        ));
        assert_eq!(tree.children(small), [second, first]);
    }
    assert_eq!(tree.child_order_scratch.len(), reversed.len());
    assert!(
        reversed
            .iter()
            .all(|child| tree.child_order_scratch.contains(child))
    );
    Ok(())
}

#[test]
fn removing_child_subtrees_validates_the_whole_batch_and_keeps_sibling_order()
-> Result<(), TreeError> {
    let mut tree = UiTree::new();
    let parent = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut child = |parent| tree.spawn_child(parent, NodeKind::Box, NodeStyle::default());
    let [a, b, c, d] = [
        child(parent)?,
        child(parent)?,
        child(parent)?,
        child(parent)?,
    ];
    let nested = child(b)?;
    for invalid in [[a, a], [d, nested]] {
        assert!(tree.remove_child_subtrees(parent, &invalid).is_err());
        assert_eq!(tree.children(parent), [a, b, c, d]);
    }
    tree.remove_child_subtrees(parent, &[d, b])?;
    assert_eq!(tree.children(parent), [a, c]);
    assert!(tree.kind(nested).is_none());
    assert!(tree.remove_child_subtrees(parent, &[a, b]).is_err());
    assert_eq!(tree.children(parent), [a, c]);
    tree.remove_child_subtrees(parent, &[c, a])?;
    assert!(tree.children(parent).is_empty());
    Ok(())
}

#[test]
fn removing_child_subtrees_bounds_scratch_and_preserves_error_priority() -> Result<(), TreeError> {
    let mut tree = UiTree::new();
    let empty_parent = tree.spawn(NodeKind::Box, NodeStyle::default());
    let parent = tree.spawn(NodeKind::Box, NodeStyle::default());
    let a = tree.spawn_child(parent, NodeKind::Box, NodeStyle::default())?;
    let b = tree.spawn_child(parent, NodeKind::Box, NodeStyle::default())?;
    let stale = tree.spawn_child(parent, NodeKind::Box, NodeStyle::default())?;
    assert!(tree.remove_subtree(stale));

    // Empty parent rejects non-children and stale IDs without allocating scratch.
    assert_eq!(
        tree.remove_child_subtrees(empty_parent, &[a, a, a, a]),
        Err(TreeError::InvalidChildOrder)
    );
    assert_eq!(tree.child_order_scratch.capacity(), 0);
    assert_eq!(
        tree.remove_child_subtrees(empty_parent, &[stale, a]),
        Err(TreeError::MissingNode)
    );
    assert_eq!(tree.child_order_scratch.capacity(), 0);

    // Huge duplicate slices stay bounded by the parent's direct child count.
    let duplicates = vec![a; 100_000];
    assert_eq!(
        tree.remove_child_subtrees(parent, &duplicates),
        Err(TreeError::InvalidChildOrder)
    );
    assert!(
        tree.child_order_scratch.capacity() <= 16,
        "scratch inflated to {}",
        tree.child_order_scratch.capacity()
    );
    assert_eq!(tree.children(parent), [a, b]);

    // MissingNode vs InvalidChildOrder priority is preserved in slice order.
    assert_eq!(
        tree.remove_child_subtrees(parent, &[a, b, stale]),
        Err(TreeError::MissingNode)
    );
    assert_eq!(
        tree.remove_child_subtrees(parent, &[a, a, stale]),
        Err(TreeError::InvalidChildOrder)
    );
    assert_eq!(tree.children(parent), [a, b]);
    Ok(())
}

#[cfg(test)]
std::thread_local! {static TEXT_LAYOUT_PROOFS:std::cell::Cell<usize>=const {std::cell::Cell::new(0)};}

#[test]
fn decorative_update_materializes_equal_scratch_text_on_intrinsic_nodes() -> Result<(), TreeError> {
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Text("old".into()), NodeStyle::default());
    let next = tree.push_scratch_str("fresh").unwrap();
    assert!(tree.set_node_text_from_scratch(id, next));
    tree.set_text_decorative_fixed(id, "fresh")?;
    assert_eq!(tree.kind(id), Some(&NodeKind::Text("fresh".into())));
    assert!(matches!(
        tree.text_content(id),
        Some(TextContent::Plain("fresh"))
    ));
    assert!(!tree.kinds.has_cached_text(id));
    Ok(())
}

#[test]
fn unchanged_decorative_text_skips_layout_proof() -> Result<(), TreeError> {
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Text("42".into()), NodeStyle::default());
    tree.clear_dirty();
    TEXT_LAYOUT_PROOFS.set(0);
    for _ in 0..127 {
        tree.set_text_decorative_fixed(id, "42")?;
    }
    assert!(tree.dirty_nodes().is_empty());
    assert!(tree.dirty_flags(id).is_empty());
    assert_eq!(TEXT_LAYOUT_PROOFS.get(), 0);
    tree.set_text_decorative_fixed(id, "43")?;
    assert_eq!(TEXT_LAYOUT_PROOFS.get(), 1);
    Ok(())
}

#[test]
fn retirement_capabilities_cover_dynamic_relations_and_reset_on_slot_reuse() {
    use crate::layout::{LayoutPass, Length, Overflow, ViewportMetrics};
    use crate::{
        ClockDomain, WakeDemand, WakeReason, runtime::ThemeContextId, semantics::ControlSemantics,
    };
    assert_eq!(
        size_of::<NodeLinks>(),
        size_of::<Option<NodeId>>() + size_of::<u32>()
    );
    assert_eq!(align_of::<NodeLinks>(), align_of::<NodeId>());
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    for kind in [NodeKind::Box, NodeKind::Text("plain".into())] {
        let id = tree.spawn_child(root, kind, NodeStyle::default()).unwrap();
        assert!(tree.links[id].capabilities().is_empty());
    }
    assert_eq!(tree.remove_children(root).unwrap(), 2);
    let group = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let id = tree
        .spawn_child(group, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let target = tree
        .spawn_child(group, NodeKind::Text("value".into()), NodeStyle::default())
        .unwrap();
    let panel = tree
        .spawn_child(group, NodeKind::Box, NodeStyle::default())
        .unwrap();
    assert!(tree.links[id].capabilities().is_empty());
    tree.node_mut(id)
        .unwrap()
        .edit_style(|s| {
            s.width = Length::Px(60.);
            s.height = Length::Px(30.);
            s.flex_direction = crate::layout::FlexDirection::Column;
            s.flex_shrink = 0.;
            s.overflow_y = Overflow::Scroll;
        })
        .unwrap();
    tree.spawn_child(
        id,
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(60.);
            s.height = Length::Px(120.);
            s.flex_shrink = 0.;
        }),
    )
    .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([320., 200.])));
    assert!(
        tree.set_scroll_offset(id, [0., 5.]),
        "{:?}",
        tree.scroll_limit(id)
    );
    tree.acquire_scroll_write_lease(root, id, 1).unwrap();
    tree.set_key(id, "retired").unwrap();
    tree.set_control_focus_mode(id, Some(FocusMode::All));
    tree.set_motion_clock_domain(id, ClockDomain::Sim);
    tree.set_backdrop_saturation(id, 0.5).unwrap();
    tree.set_item_group(group, true);
    tree.set_text_style(target, Some(TextStyle::default()))
        .unwrap();
    tree.watch_pseudo(id, PseudoState::HOVERED);
    tree.bind_visual_state(id, target, PseudoState::HOVERED);
    tree.rotate_semantic_ids(group);
    tree.set_control_semantics(
        root,
        Some(ControlSemantics {
            active_descendant: Some(target),
            ..Default::default()
        }),
    );
    tree.set_control_semantics(
        id,
        Some(ControlSemantics {
            active_descendant: Some(target),
            ..Default::default()
        }),
    );
    tree.set_control_description_anchor(target, Some(root));
    let lifetime = Arc::new(());
    tree.set_mount_interaction_limits(group, Arc::downgrade(&lifetime), 4, 4)
        .unwrap();
    tree.mount_theme_scope(group, ThemeContextId(1), [0; 4])
        .unwrap();
    assert!(tree.set_node_typography_reset(target, true));
    tree.set_panel_presence(
        tree.occupant_id(panel).unwrap(),
        PanelPresence::Park {
            reserve_layout: true,
        },
    );
    tree.set_pseudo_state(target, PseudoState::EXITING, true);
    let _reader = tree.subscribe_a11y_announcements(id);
    let lease = tree.acquire_wake_lease(
        root,
        tree.occupant_id(id),
        WakeReason::Animation,
        WakeDemand::ContinuousFrame,
    );
    let scoped = tree
        .register_scoped_wake(
            id,
            tree.occupant_id(root).unwrap(),
            WakeReason::Scroll,
            WakeDemand::ContinuousFrame,
            None,
        )
        .unwrap();
    let present = [group, id, target, panel]
        .into_iter()
        .fold(Caps::empty(), |seen, node| {
            seen | tree.links[node].capabilities()
        });
    assert_eq!(Caps::all() - present - Caps::SURFACE, Caps::empty());
    assert!(tree.links[root].capabilities().contains(Caps::SURFACE));
    assert!(tree.remove_subtree(group));
    assert!(!tree.release_wake_lease(lease));
    assert!(!scoped.update(WakeDemand::ContinuousFrame, None));
    assert_eq!(
        tree.control_semantics(root).unwrap().active_descendant,
        None
    );
    assert_eq!(tree.find_by_key(root, "retired"), None);
    for node in [group, id, target, panel] {
        assert!(tree.kind(node).is_none());
        #[cfg(debug_assertions)]
        tree.assert_retired(node);
    }
    for _ in 0..5 {
        let fresh = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        assert!(tree.links[fresh].capabilities().is_empty());
    }
}

#[test]
fn mixed_static_and_virtual_keys_recycle_in_lexical_order_without_allocations() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let window = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let slots: [_; 64] = std::array::from_fn(|i| {
        let id = tree
            .spawn_child(window, NodeKind::Box, NodeStyle::default())
            .unwrap();
        tree.set_key(id, format_smolstr!("row-{i}")).unwrap();
        id
    });
    for i in 0..2048 {
        let id = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        tree.set_key(id, format_smolstr!("static-{i}")).unwrap();
    }
    let named = tree.find_unique_by_key(root, "static-0").unwrap();
    tree.reserve_virtual_recycling(slots.len(), slots.len(), true);
    let capacity = tree.keyed_nodes.capacity();
    let mut recycle = |page: usize| {
        for (i, &id) in slots.iter().enumerate() {
            let prior = format_smolstr!("row-{}", (page - 1) * slots.len() + i);
            let key = format_smolstr!("row-{}", page * slots.len() + i);
            tree.set_key(id, key.clone()).unwrap();
            assert_eq!(tree.find_unique_by_key(root, &key), Some(id));
            assert_eq!(tree.find_by_key(root, &prior), None);
        }
        let first = slots[0];
        tree.set_key(first, "static-0").unwrap();
        assert_eq!(tree.find_unique_by_key(root, "static-0"), None);
        assert_eq!(tree.find_unique_by_key(window, "static-0"), Some(first));
        assert_eq!(tree.find_by_key(root, "static-0"), Some(first));
        tree.set_key(first, format_smolstr!("row-{}", page * slots.len()))
            .unwrap();
        assert_eq!(tree.find_unique_by_key(root, "static-0"), Some(named));
        assert!(tree.keyed_nodes.capacity() <= capacity);
    };
    recycle(1);
    let counts = allocation_counter::measure(|| {
        for page in 2..=512 {
            recycle(page);
        }
    });
    assert_eq!((counts.count_total, counts.bytes_total), (0, 0));
}

#[cfg(test)]
mod bulk_teardown_tests {
    use super::*;
    use crate::{
        layout::{LayoutPass, Length, ViewportMetrics},
        observe::SnapshotMode,
        paint::{PaintCache, extract_draw_list},
        runtime::{
            InkSlotId, LayoutNodeFlags, MetricField, TextMetrics, ThemeContextId, TokenSchemaId,
            TokenSlotId,
        },
        semantics::{SemanticsFlags, SemanticsNode, SemanticsRole},
        text::TextLayoutCache,
    };
    use fret_render::DrawList;

    #[test]
    fn detached_subtree_teardown_retires_plain_typography_and_full_theme_scopes_cleanly() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let list = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();

        let schema = TokenSchemaId(2);
        let slot = TokenSlotId(0);
        let mask = [1 << schema.0, 0, 0, 0];
        let ctx = ThemeContextId(1);
        assert!(tree.set_theme_metric_token(
            ctx,
            schema,
            slot,
            ThemeMetricValue::Length(Length::Px(18.0)),
        ));

        // 1. Plain typography leaves (only Caps::TYPOGRAPHY, never Caps::THEME).
        let styled = NodeStyle::default().with(|s| {
            s.text_color = Color::from_srgb8(40, 110, 210, 255);
            s.width = Length::Px(120.0);
            s.height = Length::Px(24.0);
        });
        let text_kind = NodeKind::Text("row".into());
        let mut batch = tree.begin_subtree_batch(list, 2).unwrap();
        let row = batch.spawn_child(None, &NodeKind::Box, &styled).unwrap();
        batch.spawn_child(Some(row), &text_kind, &styled).unwrap();
        let plain_ids = batch.commit_repeated(16).unwrap();

        for &id in &plain_ids {
            assert!(
                tree.links[id].capabilities().contains(Caps::TYPOGRAPHY),
                "plain foreground node must carry Caps::TYPOGRAPHY"
            );
            assert!(
                !tree.links[id].capabilities().contains(Caps::THEME),
                "plain foreground node must stay off heavy Caps::THEME teardown"
            );
        }

        // 2. Full theme scope subtree (anchors, layout token, contrast reader, metric reader).
        let themed_root = tree
            .spawn_child(list, NodeKind::Box, NodeStyle::default())
            .unwrap();
        assert!(tree.mount_theme_scope(themed_root, ctx, mask).is_some());
        let themed_leaf = tree
            .spawn_child(
                themed_root,
                NodeKind::Text("themed".into()),
                NodeStyle::default(),
            )
            .unwrap();
        assert!(tree.set_node_typography(
            themed_leaf,
            TextMetrics {
                font_size: MetricField::Token(schema, slot),
                ..TextMetrics::default()
            },
            InkSlotId::default(),
            LayoutNodeFlags::OVERRIDE_FONT_SIZE,
        ));
        assert!(tree.bind_node_layout_token(
            themed_root,
            ThemeLayoutProperty::Width,
            Some((schema, slot)),
        ));
        tree.watch_theme_contrast(themed_leaf, true);
        assert!(tree.links[themed_root].capabilities().contains(Caps::THEME));
        assert!(tree.links[themed_leaf].capabilities().contains(Caps::THEME));

        // Lay out once so layout caches, styles, and child lists are populated.
        let mut text_cache = TextLayoutCache::new();
        text_cache.register_font_bytes(font_test_data::AHEM);
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([400.0, 400.0])).with_text(&mut text_cache, 1.0),
        );

        let all_retired: Vec<_> = plain_ids
            .iter()
            .copied()
            .chain([themed_root, themed_leaf])
            .collect();
        assert_eq!(tree.remove_children(list).unwrap(), 17);
        assert_eq!(tree.len(), 2);
        assert!(tree.children(list).is_empty());

        for id in all_retired {
            assert!(tree.kind(id).is_none());
            #[cfg(debug_assertions)]
            tree.assert_retired(id);
            #[cfg(debug_assertions)]
            assert!(tree.theme_scopes.retired(id));
        }
    }

    #[test]
    fn secret_node_count_tracks_lifecycle_and_matches_ancestor_presentation() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let container = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let child = tree
            .spawn_child(container, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let leaf = tree
            .spawn_child(child, NodeKind::Text("token".into()), NodeStyle::default())
            .unwrap();

        assert!(!tree.has_secret_nodes());
        assert_eq!(tree.secret_node_count, 0);
        assert!(!tree.display_presentation(leaf).is_masked());

        // Non-secret semantics must not bump secret_node_count.
        let button_sem = SemanticsNode::new(SemanticsRole::Button);
        tree.node_mut(container)
            .unwrap()
            .set_semantics(Some(button_sem.clone()))
            .unwrap();
        assert!(!tree.has_secret_nodes());
        assert_eq!(tree.secret_node_count, 0);
        assert!(!tree.display_presentation(leaf).is_masked());

        // Setting SECRET on ancestor increments count and masks descendants.
        let mut secret_sem = button_sem.clone();
        secret_sem.flags.insert(SemanticsFlags::SECRET);
        tree.node_mut(container)
            .unwrap()
            .set_semantics(Some(secret_sem.clone()))
            .unwrap();
        assert!(tree.has_secret_nodes());
        assert_eq!(tree.secret_node_count, 1);
        assert!(tree.display_presentation(leaf).is_masked());

        // Setting SECRET on a second node increments to 2; re-setting is idempotent.
        tree.node_mut(leaf)
            .unwrap()
            .set_semantics(Some(secret_sem.clone()))
            .unwrap();
        tree.node_mut(leaf)
            .unwrap()
            .set_semantics(Some(secret_sem))
            .unwrap();
        assert_eq!(tree.secret_node_count, 2);

        // Reparenting leaf under non-secret root preserves count (2), keeps leaf masked.
        let sibling = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let plain_under_sibling = tree
            .spawn_child(sibling, NodeKind::Text("open".into()), NodeStyle::default())
            .unwrap();
        tree.append_child(sibling, leaf).unwrap();
        assert_eq!(tree.secret_node_count, 2);
        assert!(tree.display_presentation(leaf).is_masked());
        assert!(!tree.display_presentation(plain_under_sibling).is_masked());

        // Clearing SECRET on leaf decrements count to 1 and unmasks leaf.
        tree.node_mut(leaf).unwrap().set_semantics(None).unwrap();
        assert_eq!(tree.secret_node_count, 1);
        assert!(!tree.display_presentation(leaf).is_masked());

        // Reparenting leaf back under secret container masks it again without changing count.
        tree.append_child(child, leaf).unwrap();
        assert_eq!(tree.secret_node_count, 1);
        assert!(tree.display_presentation(leaf).is_masked());

        // Retiring the secret container decrements count back to 0 cleanly.
        assert!(tree.remove_subtree(container));
        assert!(!tree.has_secret_nodes());
        assert_eq!(tree.secret_node_count, 0);
        #[cfg(debug_assertions)]
        tree.assert_retired(container);

        // Re-spawning reuses slots with clean secret state.
        let respawned = tree
            .spawn_child(root, NodeKind::Text("fresh".into()), NodeStyle::default())
            .unwrap();
        assert!(!tree.has_secret_nodes());
        assert_eq!(tree.secret_node_count, 0);
        assert!(!tree.display_presentation(respawned).is_masked());
    }

    #[test]
    fn fresh_node_initial_writes_match_post_layout_state_and_preserve_global_paint_rev() {
        let build_and_render = |mutate_before_layout: bool| {
            let mut tree = UiTree::new();
            let root = tree.spawn(NodeKind::Box, NodeStyle::default());
            let mut text_cache = TextLayoutCache::new();
            text_cache.register_font_bytes(font_test_data::AHEM);
            let viewport = ViewportMetrics::new([320.0, 200.0]);
            let a11y_cursor = tree.subscribe_a11y();

            let default_style = NodeStyle::default();
            let empty_text = NodeKind::Text("".into());
            let mut batch = tree.begin_subtree_batch(root, 2).unwrap();
            let card = batch
                .spawn_child(None, &NodeKind::Box, &default_style)
                .unwrap();
            batch
                .spawn_child(Some(card), &empty_text, &default_style)
                .unwrap();
            let ids = batch.commit().unwrap();
            let [card_id, label_id] = [ids[0], ids[1]];

            if !mutate_before_layout {
                tree.layout(LayoutPass::new(viewport).with_text(&mut text_cache, 1.0));
                tree.clear_dirty();
            }

            let rev_before = tree.global_paint_rev;
            let text_ref = tree.push_scratch_str("Projected").unwrap();
            assert!(tree.set_node_text_from_str_ref(label_id, &[], text_ref));
            assert!(
                tree.set_projected_px_size(card_id, Some(140.0), Some(44.0))
                    .unwrap()
            );
            tree.node_mut(card_id)
                .unwrap()
                .set_background(Color::from_srgb8(30, 60, 90, 255))
                .unwrap();
            assert!(tree.project_node_typography(
                label_id,
                TextMetrics {
                    font_size: MetricField::Literal(Length::Px(18.0)),
                    ..TextMetrics::default()
                },
                LayoutNodeFlags::OVERRIDE_FONT_SIZE,
            ));

            // Childless leaf typography must never nuke global_paint_rev.
            assert_eq!(tree.global_paint_rev, rev_before);
            assert!(tree.has_dirty_visuals());
            assert!(a11y_cursor.has_pending(&tree));
            assert!(
                tree.dirty_flags(label_id)
                    .contains(DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y)
            );
            assert!(
                tree.dirty_flags(card_id)
                    .contains(DirtyFlags::STYLE | DirtyFlags::LAYOUT | DirtyFlags::PAINT)
            );

            tree.layout(LayoutPass::new(viewport).with_text(&mut text_cache, 1.0));
            let mut draw = DrawList::new();
            extract_draw_list(
                &tree,
                root,
                &mut text_cache,
                &mut PaintCache::new(),
                1.0,
                &mut draw,
            );
            (
                tree.bounds(card_id),
                tree.bounds(label_id),
                tree.snapshot(SnapshotMode::Public).fingerprint(),
                draw.commands().to_vec(),
                draw.glyphs().to_vec(),
            )
        };

        let before = build_and_render(true);
        let after = build_and_render(false);
        assert_eq!(before.0, after.0);
        assert_eq!(before.1, after.1);
        assert_eq!(before.2, after.2);
        assert_eq!(before.3, after.3);
        assert_eq!(before.4, after.4);
    }

    #[test]
    fn commit_repeated_inherits_parent_literal_and_token_typography_identically() {
        let schema = TokenSchemaId(2);
        let slot = TokenSlotId(0);
        let mask = [1 << schema.0, 0, 0, 0];
        let [light, dark] = [ThemeContextId(1), ThemeContextId(2)];

        let setup = |use_batch: bool| {
            let mut tree = UiTree::new();
            assert!(tree.set_theme_metric_token(
                light,
                schema,
                slot,
                ThemeMetricValue::Length(Length::Px(14.0)),
            ));
            assert!(tree.set_theme_metric_token(
                dark,
                schema,
                slot,
                ThemeMetricValue::Length(Length::Px(22.0)),
            ));
            let root = tree.spawn(NodeKind::Box, NodeStyle::default());
            let scope = tree.mount_theme_scope(root, light, mask).unwrap();
            assert!(tree.set_node_typography(
                root,
                TextMetrics {
                    font_size: MetricField::Token(schema, slot),
                    ..TextMetrics::default()
                },
                InkSlotId::default(),
                LayoutNodeFlags::OVERRIDE_FONT_SIZE,
            ));

            let row_style = NodeStyle::default().with(|s| {
                s.text_color = Color::from_srgb8(10, 80, 160, 255);
            });
            let leaf_style = NodeStyle::default().with(|s| {
                s.text_color = Color::from_srgb8(200, 40, 40, 255);
            });
            let text_kind = NodeKind::Text("cell".into());

            let ids = if use_batch {
                let mut batch = tree.begin_subtree_batch(root, 2).unwrap();
                let r = batch.spawn_child(None, &NodeKind::Box, &row_style).unwrap();
                batch.spawn_child(Some(r), &text_kind, &leaf_style).unwrap();
                batch.commit_repeated(4).unwrap()
            } else {
                let mut out = Vec::new();
                for _ in 0..4 {
                    let r = tree
                        .spawn_child(root, NodeKind::Box, row_style.clone())
                        .unwrap();
                    let l = tree
                        .spawn_child(r, text_kind.clone(), leaf_style.clone())
                        .unwrap();
                    out.extend([r, l]);
                }
                out
            };

            let mut cache = TextLayoutCache::new();
            cache.register_font_bytes(font_test_data::AHEM);
            let vp = ViewportMetrics::new([300.0, 200.0]);
            tree.layout(LayoutPass::new(vp).with_text(&mut cache, 1.0));
            let before_sizes: Vec<_> = ids.iter().map(|&id| tree.bounds(id)).collect();

            // Switching the theme scope's metric token must invalidate batch-spawned text too.
            let mut diff = ThemeScopeDiff::default();
            diff.metrics[0] |= 1 << schema.0;
            assert!(tree.switch_theme_scope(scope, dark, diff));
            tree.layout(LayoutPass::new(vp).with_text(&mut cache, 1.0));
            let after_sizes: Vec<_> = ids.iter().map(|&id| tree.bounds(id)).collect();
            let slots: Vec<_> = ids
                .iter()
                .map(|&id| (tree.node_typography_slots(id), tree.node_foreground(id)))
                .collect();
            (before_sizes, after_sizes, slots)
        };

        let batched = setup(true);
        let individual = setup(false);
        assert_eq!(batched.0, individual.0);
        assert_eq!(batched.1, individual.1);
        assert_ne!(batched.0[1], batched.1[1]);
        assert_eq!(batched.2, individual.2);
    }

    #[test]
    fn fresh_node_mutation_advances_branch_and_surface_paint_after_unrelated_mutation() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let branch_a = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let branch_b = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let default_style = NodeStyle::default();
        let text_kind = NodeKind::Text("initial".into());
        let mut batch = tree.begin_subtree_batch(branch_b, 1).unwrap();
        batch.spawn_child(None, &text_kind, &default_style).unwrap();
        let fresh = batch.commit().unwrap()[0];

        // Observe branch_b's subtree paint rev and root's surface paint rev.
        let branch_b_rev_before = tree.subtree_paint_revision(branch_b);
        let surface_rev_before = tree.surface_paint_revision(root);

        // Mutate unrelated branch_a (resets global paint_rev_observed to false).
        tree.node_mut(branch_a)
            .unwrap()
            .set_background(Color::from_srgb8(10, 20, 30, 255))
            .unwrap();
        let surface_rev_after_a = tree.surface_paint_revision(root);
        assert_ne!(surface_rev_after_a.content, surface_rev_before.content);
        // Trigger one more mutation on branch_a so paint_rev_observed is false again.
        tree.node_mut(branch_a)
            .unwrap()
            .set_background(Color::from_srgb8(15, 25, 35, 255))
            .unwrap();
        let surface_rev_before_fresh = tree.surface_paint.get(root).copied().unwrap_or_default();

        // Now mutate fresh unlaid node under branch_b.
        let updated = tree.push_scratch_str("updated").unwrap();
        assert!(tree.set_node_text_from_str_ref(fresh, &[], updated));
        assert_ne!(
            tree.subtree_paint_revision(branch_b),
            branch_b_rev_before,
            "fresh node mutation must advance its own branch subtree paint revision"
        );
        let surface_rev_after_fresh = tree.surface_paint_revision(root);
        assert_ne!(
            surface_rev_after_fresh.content, surface_rev_before_fresh.content,
            "fresh node mutation must advance surface paint content revision"
        );
        assert_ne!(
            surface_rev_after_fresh.ink_extent, surface_rev_before_fresh.ink_extent,
            "fresh text layout mutation must advance surface ink_extent revision"
        );
    }

    #[test]
    fn multi_surface_clear_surface_visuals_is_re_dirtied_by_fresh_unlaid_node_mutation() {
        let mut tree = UiTree::new();
        let surface_a = tree.spawn(NodeKind::Box, NodeStyle::default());
        let surface_b = tree.spawn(NodeKind::Box, NodeStyle::default());
        let viewport = ViewportMetrics::new([320.0, 200.0]);
        let mut text_cache = TextLayoutCache::new();
        text_cache.register_font_bytes(font_test_data::AHEM);

        // Register both surfaces in LayoutState.
        for surface in [surface_a, surface_b] {
            tree.layout(
                LayoutPass::new(viewport)
                    .for_root(surface, crate::layout::RootSizing::default())
                    .with_text(&mut text_cache, 1.0),
            );
        }
        assert_eq!(tree.layout.surface_count(), 2);

        // Spawn a fresh unlaid node on surface_b, then clear surface_b's visuals while
        // keeping tree.dirty_visuals true (via a dirty node on surface_a).
        let _ = tree
            .spawn_child(surface_a, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let fresh_unlaid_b = tree
            .spawn_child(surface_b, NodeKind::Box, NodeStyle::default())
            .unwrap();
        tree.clear_surface_visuals(surface_b);
        assert!(tree.dirty_visuals);
        assert!(!tree.has_dirty_surface_visuals(surface_b));

        tree.node_mut(fresh_unlaid_b)
            .unwrap()
            .set_background(Color::from_srgb8(90, 120, 150, 255))
            .unwrap();
        assert!(
            tree.has_dirty_surface_visuals(surface_b),
            "mutating a fresh unlaid node on surface_b must mark surface_b dirty again"
        );
    }

    #[test]
    fn edit_semantics_panic_unwind_keeps_secret_node_count_in_sync() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let leaf = tree
            .spawn_child(root, NodeKind::Text("secret".into()), NodeStyle::default())
            .unwrap();

        // Seed non-secret semantics so edit_semantics takes the in-place RestoreGuard path.
        tree.node_mut(leaf)
            .unwrap()
            .set_semantics(Some(SemanticsNode::new(SemanticsRole::Button)))
            .unwrap();
        assert!(!tree.has_secret_nodes());
        assert_eq!(tree.secret_node_count, 0);

        // Mutate flags to insert SECRET and panic inside the closure.
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            tree.edit_semantics(leaf, |slot| {
                slot.as_mut()
                    .expect("existing semantics")
                    .flags
                    .insert(SemanticsFlags::SECRET);
                panic!("simulated panic after setting SECRET");
            });
        }));
        assert!(panicked.is_err());
        assert!(tree.has_secret_nodes());
        assert_eq!(tree.secret_node_count, 1);
        assert!(tree.display_presentation(leaf).is_masked());

        // Retiring the node must cleanly decrement secret_node_count back to 0 without underflow.
        assert!(tree.remove_subtree(leaf));
        assert!(!tree.has_secret_nodes());
        assert_eq!(tree.secret_node_count, 0);
        #[cfg(debug_assertions)]
        tree.assert_retired(leaf);
    }
}
