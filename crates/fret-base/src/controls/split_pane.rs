use super::reveal::{REVEAL, Reveal, motion_suppressed};
use std::{sync::Arc, time::Duration};

use fret_core::{
    CursorIcon, NodeId, NodeStyle, OccupantId, PseudoState as P, UiTree,
    layout::{AxisSizing, ContainerTopology, Display, Length},
    semantics::{Orientation, SemanticsNumeric, SemanticsRole as Role},
};
use fret_data::{
    SandboxTags, UiValue,
    schema::{PropSpec, PropType},
};
use smallvec::SmallVec;

use crate::{
    ControlKind, ControlPartSpec, ControlPortSpec, ControlSpec, PartBinding,
    PartCardinality as Count, PartId, PartPlacement, PortKind,
    controls::props::{LayoutOverride, TypedProps, pixel_property, scalar, value_props},
    logical_axis::{horizontal_reversed, is_rtl},
    registry::{HANDLE, PANEL, project, schema_parts, value_ports},
};

const FIRST: PartId = PartId("first");
const SECOND: PartId = PartId("second");
const MAX_PANELS: usize = 32;
const MAX_SIZE: f64 = f32::MAX as f64;
const PIXEL_STEP: f64 = 10.0;
const ORIENTATION: PropSpec = PropSpec::new(
    "orientation",
    PropType::Enum(fret_data::runtime::controller_keywords::ORIENTATION),
);
const STEP: PropSpec = PropSpec::new("step", PropType::Scalar);
const ATTRS: &[&str] = &[
    "data-orientation",
    "data-invalid",
    "data-disabled",
    "data-active",
];

const fn direct(part: PartId, cardinality: Count) -> ControlPartSpec {
    ControlPartSpec {
        placement: PartPlacement::DirectChild,
        ..ControlPartSpec::new(part.0, cardinality)
    }
}

const SPLIT_VALUE: ControlPortSpec = ControlPortSpec::value(PortKind::Number);
const SPLIT_PARTS: [ControlPartSpec; 3] = [
    direct(FIRST, Count::One),
    direct(HANDLE, Count::One),
    direct(SECOND, Count::One),
];
pub(crate) const SPLIT_PANE: ControlSpec = ControlSpec {
    tag: "split_pane",
    kind: ControlKind::SplitPane,
    sandbox_tag: SandboxTags::BOX,
    parts: &SPLIT_PARTS,
    ports: &value_ports(SPLIT_VALUE),
    focus_owner: Some(HANDLE),
    active_descendant_target: None,
    keyed_parts: &[],
    visual_outputs: ATTRS,
    parked_input_keepalive: false,
    metadata: crate::spec::TagMetadata {
        scalar_coercions: &[
            pixel_property("min-first"),
            pixel_property("max-first"),
            pixel_property("min-second"),
            pixel_property("max-second"),
            pixel_property("reset-size"),
        ],
        ..crate::spec::TagMetadata::EMPTY
    },
    schema_parts: &schema_parts(SPLIT_PARTS),
    properties: &[
        value_props(SPLIT_VALUE)[0],
        value_props(SPLIT_VALUE)[1],
        ORIENTATION,
        STEP,
        PropSpec::new("min-first", PropType::Scalar),
        PropSpec::new("min-second", PropType::Scalar),
        PropSpec::new("max-first", PropType::Scalar),
        PropSpec::new("max-second", PropType::Scalar),
        PropSpec::new("reset-ratio", PropType::Scalar),
        PropSpec::new("reset-size", PropType::Scalar),
        PropSpec::new(
            "value-unit",
            PropType::Enum(fret_data::runtime::controller_keywords::VALUE_UNIT),
        ),
        PropSpec::new("collapse-when-empty", PropType::Bool),
        REVEAL,
    ],
    projections: &[
        project(None, Role::Box, P::INVALID, ATTRS),
        project(Some(HANDLE), Role::Splitter, P::INVALID, ATTRS),
    ],
};

const GROUP_VALUE: ControlPortSpec = ControlPortSpec::value(PortKind::Value);
const GROUP_PARTS: [ControlPartSpec; 2] = [
    direct(PANEL, Count::OneOrMore),
    direct(HANDLE, Count::ZeroOrMore),
];
pub(crate) const RESIZABLE_PANEL_GROUP: ControlSpec = ControlSpec {
    metadata: crate::spec::TagMetadata::EMPTY,
    tag: "resizable_panel_group",
    kind: ControlKind::ResizablePanelGroup,
    parts: &GROUP_PARTS,
    ports: &value_ports(GROUP_VALUE),
    keyed_parts: &[PANEL, HANDLE],
    schema_parts: &[
        GROUP_PARTS[0].to_part_spec().with_max_count(MAX_PANELS),
        GROUP_PARTS[1].to_part_spec().with_max_count(MAX_PANELS - 1),
    ],
    properties: &[
        value_props(GROUP_VALUE)[0],
        value_props(GROUP_VALUE)[1],
        ORIENTATION,
        STEP,
        PropSpec {
            name: "panels",
            kind: PropType::Any,
            required: true,
        },
    ],
    ..SPLIT_PANE
};

#[derive(Clone, Copy, Debug, PartialEq)]
struct Limits {
    min: f64,
    max: f64,
}

impl Limits {
    const ZERO: Self = Self { min: 0.0, max: 0.0 };

    fn new(min: f64, max: Option<f64>) -> Self {
        let min = min.clamp(0.0, MAX_SIZE);
        Self {
            min,
            max: max.unwrap_or(MAX_SIZE).clamp(min, MAX_SIZE),
        }
    }

    fn clamp(self, size: f64) -> f64 {
        size.clamp(self.min, self.max)
    }

    fn numeric(self, size: f64, step: f64) -> SemanticsNumeric {
        SemanticsNumeric::new(self.clamp(size), self.min, self.max, step)
    }

    fn feasible_first(self, second: Self, total: f64) -> Option<Self> {
        let min = self.min.max(total - second.max);
        let max = self.max.min(total - second.min);
        (min <= max).then_some(Self { min, max })
    }
}

// Preserve requested pixel sizes where possible. The trailing pane takes free
// space first, and any remaining change moves through earlier panes in order.
fn fit_sizes(sizes: &mut [f64], limits: &[Limits], extent: f64) {
    let minimum: f64 = limits.iter().map(|limits| limits.min).sum();
    if minimum > extent {
        for (size, limits) in sizes.iter_mut().zip(limits) {
            *size = extent * (limits.min / minimum);
        }
        return;
    }
    for (size, limits) in sizes.iter_mut().zip(limits) {
        *size = limits.clamp(*size);
    }
    let mut remaining = extent - sizes.iter().sum::<f64>();
    for (size, limits) in sizes.iter_mut().zip(limits).rev() {
        let next = limits.clamp(*size + remaining);
        remaining -= next - *size;
        *size = next;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unit {
    Ratio,
    Pixels,
}

#[derive(Debug, PartialEq)]
struct PairConfig {
    limits: [Limits; 2],
    unit: Unit,
    reset: f64,
    collapse_when_empty: bool,
    duration: Duration,
}

impl PairConfig {
    fn read(prop: &TypedProps<impl Fn(&str) -> UiValue>) -> Self {
        let unit = match prop.smol_str("value-unit").as_deref() {
            Some("pixels") => Unit::Pixels,
            _ => Unit::Ratio,
        };
        Self {
            limits: [("min-first", "max-first"), ("min-second", "max-second")].map(|(min, max)| {
                Limits::new(
                    prop.length_px_or_scalar(min).unwrap_or_default(),
                    prop.length_px_or_scalar(max),
                )
            }),
            unit,
            reset: match unit {
                Unit::Ratio => prop.f64("reset-ratio", 0.5).clamp(0.0, 1.0),
                Unit::Pixels => prop
                    .length_px_or_scalar("reset-size")
                    .unwrap_or(240.0)
                    .clamp(0.0, MAX_SIZE),
            },
            duration: prop.duration_ms("reveal-duration").unwrap_or_default(),
            collapse_when_empty: prop.bool("collapse-when-empty", false),
        }
    }

    fn default_size(&self) -> f64 {
        match self.unit {
            Unit::Ratio => 0.5,
            Unit::Pixels => self.reset,
        }
    }

    fn pixels(&self, value: f64, extent: f64) -> f64 {
        match self.unit {
            Unit::Ratio => value.clamp(0.0, 1.0) * extent,
            Unit::Pixels => value.clamp(0.0, MAX_SIZE),
        }
    }

    fn numeric(&self, extent: Option<f64>, value: f64, step: f64) -> SemanticsNumeric {
        let open = match self.unit {
            Unit::Ratio => Limits { min: 0.0, max: 1.0 },
            Unit::Pixels => self.limits[0],
        };
        let Some(extent) = extent else {
            return open.numeric(value, step);
        };
        let [first, second] = self.limits;
        let total = extent.min(first.max + second.max);
        let limits = first.feasible_first(second, total).unwrap_or_else(|| {
            let size = extent * (first.min / (first.min + second.min));
            Limits {
                min: size,
                max: size,
            }
        });
        let limits = match self.unit {
            Unit::Ratio if extent == 0.0 => Limits::ZERO,
            Unit::Ratio => Limits {
                min: limits.min / extent,
                max: limits.max / extent,
            },
            Unit::Pixels => limits,
        };
        limits.numeric(value, step)
    }
}

#[derive(Debug, PartialEq)]
struct PanelConfig {
    id: Arc<str>,
    limits: Limits,
    default_size: f64,
    collapsible: bool,
}

impl PanelConfig {
    fn read(value: &UiValue) -> Option<Self> {
        let object = value.as_object()?;
        let UiValue::Str(id) = object.get("id")? else {
            return None;
        };
        let max = match object.get("max_size") {
            Some(value) if *value != UiValue::Null => Some(scalar(value)?),
            _ => None,
        };
        Some(Self {
            id: Arc::clone(id),
            limits: Limits::new(scalar(object.get("min_size")?)?, max),
            default_size: scalar(object.get("default_size")?)?.clamp(0.0, MAX_SIZE),
            collapsible: object.get("collapsible")?.as_bool()?,
        })
    }
}

pub(crate) type Sizes = SmallVec<[f64; MAX_PANELS]>;

#[derive(Debug, Default, PartialEq)]
struct Group {
    panels: SmallVec<[PanelConfig; 2]>,
}

fn keyed_size(value: &UiValue) -> Option<(&str, f64)> {
    let object = value.as_object()?;
    let size = scalar(object.get("size")?)?;
    (size >= 0.0).then_some((object.get("id")?.as_str()?, size.min(MAX_SIZE)))
}

impl Group {
    fn read(value: &UiValue) -> Option<Self> {
        let values = value.as_list()?;
        if values.len() > MAX_PANELS {
            return None;
        }
        let mut panels = SmallVec::<[PanelConfig; 2]>::new();
        for value in values {
            let panel = PanelConfig::read(value)?;
            if panel.id.is_empty() || panels.iter().any(|old| old.id == panel.id) {
                return None;
            }
            panels.push(panel);
        }
        Some(Self { panels })
    }

    fn defaults(&self) -> Sizes {
        self.panels.iter().map(|panel| panel.default_size).collect()
    }

    fn encode(&self, sizes: &[f64]) -> UiValue {
        UiValue::List(
            self.panels
                .iter()
                .zip(sizes)
                .map(|(panel, &size)| {
                    UiValue::Object(Arc::new(
                        [
                            ("id".into(), UiValue::Str(Arc::clone(&panel.id))),
                            ("size".into(), UiValue::F64(size)),
                        ]
                        .into_iter()
                        .collect(),
                    ))
                })
                .collect(),
        )
    }

    fn accepts(&self, value: &UiValue) -> bool {
        let Some(items) = value.as_list() else {
            return false;
        };
        items.len() == self.panels.len()
            && self.panels.iter().all(|panel| {
                items
                    .iter()
                    .filter_map(keyed_size)
                    .filter(|(id, _)| *id == &*panel.id)
                    .count()
                    == 1
            })
    }

    fn sizes(&self, value: &UiValue, extent: Option<f64>) -> Sizes {
        let mut sizes = self.defaults();
        if let Some(items) = value.as_list().filter(|items| items.len() <= MAX_PANELS) {
            for (id, size) in items.iter().filter_map(keyed_size) {
                if let Some(index) = self.panels.iter().position(|panel| &*panel.id == id) {
                    sizes[index] = size;
                }
            }
        }
        let mut limits: SmallVec<[Limits; MAX_PANELS]> = self
            .panels
            .iter()
            .zip(&sizes)
            .map(|(panel, &size)| {
                if panel.collapsible && size == 0.0 {
                    Limits::ZERO
                } else {
                    panel.limits
                }
            })
            .collect();
        if limits.iter().all(|limits| limits.max == 0.0)
            && let Some(index) = self.panels.iter().position(|panel| panel.limits.max > 0.0)
        {
            limits[index] = self.panels[index].limits;
        }
        let extent = extent.unwrap_or_else(|| sizes.iter().sum());
        fit_sizes(&mut sizes, &limits, extent);
        sizes
    }

    fn divider_limits(&self, index: usize, total: f64) -> impl Iterator<Item = Limits> + '_ {
        let first = &self.panels[index - 1];
        let second = &self.panels[index];
        let left = [
            Some(first.limits),
            first.collapsible.then_some(Limits::ZERO),
        ];
        let right = [
            Some(second.limits),
            second.collapsible.then_some(Limits::ZERO),
        ];
        left.into_iter().flatten().flat_map(move |left| {
            right
                .into_iter()
                .flatten()
                .filter_map(move |right| left.feasible_first(right, total))
        })
    }

    fn numeric(&self, index: usize, sizes: &[f64], step: f64) -> SemanticsNumeric {
        let current = sizes[index - 1];
        let total = current + sizes[index];
        let limits = self.divider_limits(index, total).fold(
            Limits {
                min: current,
                max: current,
            },
            |range, limits| Limits {
                min: range.min.min(limits.min),
                max: range.max.max(limits.max),
            },
        );
        limits.numeric(current, step)
    }

    fn adjust(&self, index: usize, mut sizes: Sizes, size: f64, arrow: bool) -> Option<UiValue> {
        let current = sizes[index - 1];
        let total = current + sizes[index];
        let closest = self
            .divider_limits(index, total)
            .map(|limits| limits.clamp(size))
            .min_by(|a, b| (a - size).abs().total_cmp(&(b - size).abs()))?;
        let next = if arrow && closest == current && size != current {
            // Arrow keys and semantic steps can cross the gap between zero and minimum size.
            self.divider_limits(index, total)
                .map(|limits| limits.clamp(size))
                .filter(|candidate| (candidate - current).signum() == (size - current).signum())
                .filter(|candidate| *candidate != current)
                .min_by(|a, b| (a - size).abs().total_cmp(&(b - size).abs()))
                .unwrap_or(closest)
        } else {
            closest
        };
        sizes[index - 1] = next;
        sizes[index] = total - next;
        Some(self.encode(&sizes))
    }
}

#[derive(Debug)]
enum Config {
    Pair(PairConfig),
    Group(Group),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PaneBinding {
    node: OccupantId,
    handle_before: Option<OccupantId>,
}

#[derive(Debug)]
pub(crate) struct SplitPane {
    config: Config,
    bindings: SmallVec<[PaneBinding; 2]>,
    layout: SplitLayout,
    extent: Option<f64>,
    backwards: bool,
    revision: u32,
    observed: Option<(u32, f64)>,
    at_minimum: bool,
    last_expanded: Option<(u32, f64)>,
    first_target: Option<(f32, bool)>,
    pub(crate) env_high_contrast: bool,
    pub(crate) toggling: bool,
    reveal: Option<Reveal>,
}

impl SplitPane {
    pub(crate) fn new(kind: ControlKind) -> Self {
        let config = if kind == ControlKind::SplitPane {
            Config::Pair(PairConfig::read(&TypedProps::new(|_: &str| UiValue::Null)))
        } else {
            Config::Group(Group::default())
        };
        Self {
            config,
            bindings: SmallVec::new(),
            layout: SplitLayout::default(),
            extent: None,
            backwards: false,
            revision: 0,
            observed: None,
            at_minimum: false,
            last_expanded: None,
            first_target: None,
            env_high_contrast: false,
            toggling: false,
            reveal: None,
        }
    }

    pub(crate) fn configure(&mut self, prop: &TypedProps<impl Fn(&str) -> UiValue>) -> f64 {
        let default_step = match &mut self.config {
            Config::Pair(config) => {
                let next = PairConfig::read(prop);
                if next != *config {
                    if next.unit != config.unit {
                        self.last_expanded = None;
                        self.observed = None;
                        self.at_minimum = false;
                    }
                    *config = next;
                    self.revision = self.revision.wrapping_add(1);
                }
                match config.unit {
                    Unit::Ratio => 0.05,
                    Unit::Pixels => PIXEL_STEP,
                }
            }
            Config::Group(group) => {
                let next = Group::read(&prop.raw("panels")).unwrap_or_default();
                if next != *group {
                    *group = next;
                    self.revision = self.revision.wrapping_add(1);
                }
                PIXEL_STEP
            }
        };
        prop.positive("step").unwrap_or(default_step)
    }

    pub(crate) fn accepts(&self, value: &UiValue) -> bool {
        match &self.config {
            Config::Pair(_) => scalar(value).is_some(),
            Config::Group(group) => group.accepts(value),
        }
    }

    pub(crate) fn default_value(&self) -> UiValue {
        match &self.config {
            Config::Pair(config) => UiValue::F64(config.default_size()),
            Config::Group(group) => group.encode(&group.defaults()),
        }
    }

    pub(crate) fn bindings<'a>(
        &self,
        tree: &UiTree,
        root: NodeId,
        parts: &[PartBinding],
        key: impl Fn(NodeId) -> Option<&'a str>,
    ) -> SmallVec<[PaneBinding; 2]> {
        let find = |part, id: Option<&str>| {
            parts
                .iter()
                .find(|binding| {
                    binding.owner.part == part && id.is_none_or(|id| key(binding.node) == Some(id))
                })
                .and_then(|binding| tree.occupant_id(binding.node))
        };
        match &self.config {
            Config::Pair(_) => [FIRST, SECOND]
                .into_iter()
                .filter_map(|part| {
                    Some(PaneBinding {
                        node: find(part, None)?,
                        handle_before: (part == SECOND).then(|| find(HANDLE, None)).flatten(),
                    })
                })
                .collect(),
            Config::Group(group) => group
                .panels
                .iter()
                .enumerate()
                .map(|(index, panel)| {
                    let id = Some(&*panel.id);
                    Some(PaneBinding {
                        node: find(PANEL, id)?,
                        handle_before: if index == 0 {
                            None
                        } else {
                            Some(find(HANDLE, id)?)
                        },
                    })
                })
                .collect::<Option<SmallVec<[PaneBinding; 2]>>>()
                .filter(|bindings| {
                    // The layout order must match the direction in which handles transfer space.
                    let mut children = tree.children(root).iter();
                    bindings
                        .iter()
                        .flat_map(|binding| binding.handle_before.into_iter().chain([binding.node]))
                        .all(|occupant| children.any(|&child| child == occupant.node()))
                })
                .unwrap_or_default(),
        }
    }

    pub(crate) fn bind(&mut self, tree: &mut UiTree, bindings: SmallVec<[PaneBinding; 2]>) {
        if bindings != self.bindings {
            self.clear_layout(tree);
            self.bindings = bindings;
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub(crate) fn handles(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.bindings
            .iter()
            .filter_map(|pane| Some(pane.handle_before?.node()))
    }

    pub(crate) fn controlled_pane(&self, handle: NodeId) -> Option<NodeId> {
        Some(self.bindings[self.divider(handle)? - 1].node.node())
    }

    fn divider(&self, node: NodeId) -> Option<usize> {
        self.bindings
            .iter()
            .position(|binding| {
                binding
                    .handle_before
                    .is_some_and(|handle| handle.node() == node)
            })
            .filter(|&index| index > 0)
    }

    pub(crate) fn is_handle(&self, node: NodeId) -> bool {
        self.divider(node).is_some()
    }

    pub(crate) fn revision(&self) -> u32 {
        self.revision
    }

    pub(crate) fn valid_drag(&self, tree: &UiTree, handle: NodeId, revision: Option<u32>) -> bool {
        revision == Some(self.revision) && tree.is_available(handle)
    }

    pub(crate) fn extent(&self) -> Option<f64> {
        self.extent
    }

    pub(crate) fn backwards(&self) -> bool {
        self.backwards
    }

    pub(crate) fn drag_units(&self, extent: f64) -> f64 {
        match &self.config {
            Config::Pair(config) if config.unit == Unit::Ratio => extent,
            _ => 1.0,
        }
    }

    pub(crate) fn observe(&mut self, generation: u32, value: &UiValue, step: f64) {
        if let Config::Pair(config) = &self.config
            && let Some(value) = scalar(value)
            && self.observed != Some((generation, value))
        {
            if self.last_expanded.is_some_and(|(old, _)| old != generation) {
                self.last_expanded = None;
            }
            self.observed = Some((generation, value));
            self.at_minimum = value <= config.numeric(self.extent, value, step).min();
            if !self.at_minimum {
                self.last_expanded = Some((generation, value));
            }
        }
    }

    pub(crate) fn numeric(
        &self,
        node: NodeId,
        value: &UiValue,
        step: f64,
    ) -> Option<SemanticsNumeric> {
        let index = self.divider(node)?;
        Some(match &self.config {
            Config::Pair(config) => self.pair_numeric(config, value, step),
            Config::Group(group) => group.numeric(index, &group.sizes(value, self.extent), step),
        })
    }

    pub(crate) fn logical_values(&self, value: &UiValue, step: f64) -> Sizes {
        match &self.config {
            Config::Pair(config) => {
                SmallVec::from_slice(&[self.pair_numeric(config, value, step).value()])
            }
            Config::Group(group) => group.sizes(value, self.extent),
        }
    }

    pub(crate) fn adjust(
        &self,
        node: NodeId,
        previous: &UiValue,
        size: f64,
        step: f64,
        arrow: bool,
    ) -> Option<UiValue> {
        let index = self.divider(node)?;
        if size.is_nan() {
            return None;
        }
        match &self.config {
            Config::Pair(_) => {
                let numeric = self.numeric(node, previous, step)?;
                Some(UiValue::F64(size.clamp(numeric.min(), numeric.max())))
            }
            Config::Group(group) => group.adjust(
                index,
                group.sizes(previous, self.extent),
                size.clamp(-MAX_SIZE, MAX_SIZE),
                arrow,
            ),
        }
    }

    pub(crate) fn reset(&self, node: NodeId, previous: &UiValue, step: f64) -> Option<UiValue> {
        self.divider(node)?;
        match &self.config {
            Config::Pair(config) => self.adjust(node, previous, config.reset, step, false),
            Config::Group(group) => Some(group.encode(&group.defaults())),
        }
    }

    pub(crate) fn toggle(
        &self,
        node: NodeId,
        previous: &UiValue,
        numeric: SemanticsNumeric,
    ) -> Option<UiValue> {
        let index = self.divider(node)?;
        let value = match &self.config {
            Config::Pair(config) => {
                if numeric.value() > numeric.min() {
                    numeric.min()
                } else {
                    self.last_expanded
                        .map(|(_, size)| size)
                        .filter(|size| *size > numeric.min())
                        .or_else(|| (config.reset > numeric.min()).then_some(config.reset))
                        .unwrap_or(numeric.max())
                }
            }
            Config::Group(group) => {
                let panel = &group.panels[index - 1];
                if !panel.collapsible || numeric.min() != 0.0 {
                    return None;
                }
                if numeric.value() > 0.0 {
                    0.0
                } else {
                    let default = panel.default_size.max(panel.limits.min);
                    if default > 0.0 {
                        default
                    } else {
                        numeric.max()
                    }
                }
            }
        };
        self.adjust(node, previous, value, numeric.step(), true)
    }

    fn pair_numeric(&self, config: &PairConfig, value: &UiValue, step: f64) -> SemanticsNumeric {
        let size = scalar(value).unwrap_or_else(|| config.default_size());
        let mut numeric = config.numeric(self.extent, size, step);
        if self.at_minimum && self.observed.is_some_and(|(_, accepted)| accepted == size) {
            numeric = numeric.with_value(numeric.min());
        }
        numeric
    }

    fn hide_second(&self, tree: &UiTree) -> bool {
        matches!(&self.config, Config::Pair(config) if config.collapse_when_empty)
            && self
                .bindings
                .get(1)
                .is_some_and(|pane| tree.children(pane.node.node()).is_empty())
    }

    pub(crate) fn measure(&mut self, tree: &UiTree, root: NodeId, axis: Orientation) -> bool {
        let extent = tree
            .content_bounds(root)
            .filter(|_| !self.bindings.is_empty())
            .map(|rect| {
                let extent = match axis {
                    Orientation::Horizontal => rect.width,
                    Orientation::Vertical => rect.height,
                };
                let mut tracks = 0_usize;
                let mut handles = 0.0_f64;
                for binding in &self.bindings {
                    tracks += usize::from(generates_box(tree, binding.node.node()));
                    if let Some(handle) = binding
                        .handle_before
                        .filter(|handle| generates_box(tree, handle.node()))
                    {
                        tracks += 1;
                        if let Some(rect) = tree.bounds(handle.node()) {
                            handles += f64::from(match axis {
                                Orientation::Horizontal => rect.width,
                                Orientation::Vertical => rect.height,
                            });
                        }
                    }
                }
                let gap = tree
                    .style(root)
                    .and_then(|style| style.gap.resolve_px_or_percent(extent))
                    .unwrap_or(0.0);
                (f64::from(extent) - handles - f64::from(gap) * tracks.saturating_sub(1) as f64)
                    .max(0.0)
            });
        let backwards = horizontal_reversed(axis, is_rtl(tree, root));
        let changed =
            self.extent != extent || self.backwards != backwards || self.layout_stale(tree);
        self.extent = extent;
        self.backwards = backwards;
        changed
    }

    pub(crate) fn live_first_extent(&self) -> Option<f64> {
        self.reveal
            .as_ref()
            .filter(|r| r.moving())
            .map(|r| f64::from(r.position()))
    }

    pub(crate) fn moving(&self) -> bool {
        self.reveal.is_some()
    }

    pub(crate) fn advance(&mut self, elapsed: Duration) {
        if let (Some(reveal), Config::Pair(config)) = (&mut self.reveal, &self.config) {
            reveal.advance(elapsed, config.duration);
        }
    }

    fn clear_reveal(&mut self, tree: &mut UiTree) {
        self.first_target = None;
        if let Some(mut reveal) = self.reveal.take()
            && let Some(axis) = self.layout.axis
            && let Some(first) = self.bindings.first()
            && first.node.is_live_in(tree)
        {
            reveal.advance(Duration::MAX, Duration::ZERO);
            reveal.apply(tree, first.node.node(), axis, true);
        }
    }

    pub(crate) fn sync(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        axis: Orientation,
        value: &UiValue,
        step: f64,
        drag: Option<(f64, f64)>,
    ) {
        if self.layout.axis != Some(axis) {
            self.clear_reveal(tree);
            self.layout.clear_panes(tree);
            self.layout.axis = Some(axis);
            self.extent = None;
        }
        self.backwards = horizontal_reversed(axis, is_rtl(tree, root));
        let topology = match axis {
            Orientation::Horizontal => ContainerTopology::Row,
            Orientation::Vertical => ContainerTopology::Col,
        };
        LayoutOverride::apply(
            &mut self.layout.topology,
            tree,
            tree.occupant_id(root),
            |style| &mut style.topology,
            Some(topology),
        );

        let mut hidden = SmallVec::<[OccupantId; MAX_PANELS]>::new();
        let mut sizing = SmallVec::<[AxisSizing; MAX_PANELS]>::new();
        match &self.config {
            Config::Pair(config) => {
                if let Some(second) = self.bindings.get(1).filter(|_| self.hide_second(tree)) {
                    hidden.extend([second.node]);
                    hidden.extend(second.handle_before);
                }
                let second_visible = self.bindings.get(1).is_some_and(|pane| {
                    hidden.is_empty()
                        && tree.layout_display(pane.node.node()) != Some(Display::None)
                });
                let size = self.pair_numeric(config, value, step).value();
                if !second_visible {
                    sizing.extend([AxisSizing::Fr(1.0), fixed(0.0)]);
                } else if let Some(extent) = self.extent {
                    let first = config.pixels(size, extent);
                    let mut sizes = [first, extent - first];
                    fit_sizes(&mut sizes, &config.limits, extent);
                    sizing.extend(sizes.map(fixed));
                } else {
                    match config.unit {
                        Unit::Ratio => sizing.extend(
                            config
                                .limits
                                .into_iter()
                                .zip([size, 1.0 - size])
                                .map(|(limits, fraction)| fractional(limits, fraction)),
                        ),
                        Unit::Pixels => {
                            sizing.extend([fixed(size), fractional(config.limits[1], 1.0)])
                        }
                    }
                }
            }
            Config::Group(group) => {
                let sizes = group.sizes(value, self.extent);
                let total = sizes.iter().sum::<f64>().max(1.0);
                for ((pane, panel), size) in self.bindings.iter().zip(&group.panels).zip(sizes) {
                    if panel.collapsible && size == 0.0 {
                        hidden.push(pane.node);
                    }
                    let sizing_override = if self.extent.is_some() {
                        fixed(size)
                    } else {
                        fractional(panel.limits, size / total)
                    };
                    sizing.push(sizing_override);
                }
            }
        }
        // Only crossing the collapsed limit starts a reveal. Regular resize, initial
        // measurement and direct manipulation must follow the accepted size immediately.
        if let Config::Pair(config) = &self.config
            && !config.duration.is_zero()
            && drag.is_none()
            && !motion_suppressed(tree, root, self.env_high_contrast)
            && self.extent.is_some()
            && let Some(first) = self.bindings.first()
            && let [AxisSizing::Length(Length::Px(target)), _] = sizing.as_slice()
        {
            let target = *target;
            // A pinned rail can be narrower than the minimum expanded size.
            let pinned = config.limits[0].min == config.limits[0].max;
            if let Some((previous, was_pinned)) = self.first_target.replace((target, pinned))
                && previous != target
            {
                if let Some(reveal) = &mut self.reveal {
                    if pinned && target < reveal.natural_extent() {
                        reveal.close_to(target);
                    } else {
                        reveal.retarget(target);
                    }
                } else if was_pinned != pinned || self.toggling {
                    self.reveal = Some(Reveal::between(previous, target));
                }
            }
            if let Some(reveal) = &mut self.reveal {
                let natural = reveal.natural_extent();
                reveal.apply(tree, first.node.node(), axis, true);
                if reveal.moving() {
                    // Keep the first subtree at its natural size. Only its clip and the
                    // remaining space allocated to the second pane change each tick.
                    sizing[0] = fixed(natural.into());
                    sizing[1] = fractional(config.limits[1], 0.5);
                } else {
                    self.reveal = None;
                }
            }
        } else {
            self.clear_reveal(tree);
            // A grab early in expansion may still be below the expanded minimum.
            // Pin the divider to the pointer until it crosses that limit. Keep
            // the submitted value constrained and reveal the remainder on release.
            if let (Config::Pair(config), Some((base, sample)), Some(extent)) =
                (&self.config, drag, self.extent)
                && !config.duration.is_zero()
                && let [AxisSizing::Length(_), _] = sizing.as_slice()
            {
                let min = config.numeric(Some(extent), base, step).min();
                if base < min && sample < min {
                    let live = config.pixels(sample, extent);
                    sizing[0] = fixed(live);
                    sizing[1] = fractional(config.limits[1], 0.5);
                    self.first_target = Some((live as f32, true));
                }
            }
        }
        self.layout.set_hidden(tree, &hidden);
        self.layout.panes.resize_with(self.bindings.len(), || None);
        for ((pane, active), sizing) in self.bindings.iter().zip(&mut self.layout.panes).zip(sizing)
        {
            LayoutOverride::apply(
                active,
                tree,
                Some(pane.node),
                |style| axis_field(axis, style),
                Some(sizing),
            );
        }
    }

    pub(crate) fn clear_part_layout(&mut self, tree: &mut UiTree, part: PartId) {
        self.clear_reveal(tree);
        match part {
            HANDLE => self.clear_cursors(tree),
            FIRST | SECOND if let Some(axis) = self.layout.axis => {
                let index = usize::from(part == SECOND);
                if let Some(pane) = self.layout.panes.get_mut(index) {
                    LayoutOverride::clear(pane, tree, |style| axis_field(axis, style));
                }
            }
            PANEL => self.layout.clear_panes(tree),
            _ => {}
        }
    }

    pub(crate) fn clear_layout(&mut self, tree: &mut UiTree) {
        self.clear_reveal(tree);
        self.clear_cursors(tree);
        self.layout.clear_panes(tree);
        LayoutOverride::clear(&mut self.layout.topology, tree, |style| &mut style.topology);
        self.layout.set_hidden(tree, &[]);
        self.extent = None;
    }

    pub(crate) fn layout_stale(&self, tree: &UiTree) -> bool {
        self.layout.axis.is_some()
            && (!self.layout.is_current(tree)
                || matches!(&self.config, Config::Pair(_))
                    && self.hide_second(tree) == self.layout.hidden.is_empty())
    }

    fn clear_cursors(&self, tree: &mut UiTree) {
        for handle in self.bindings.iter().filter_map(|pane| pane.handle_before) {
            if handle.is_live_in(tree)
                && let Ok(mut node) = tree.node_mut(handle.node())
            {
                let _ = node.set_cursor(None);
            }
        }
    }
}

pub(crate) fn project_cursor(
    tree: &mut UiTree,
    handle: NodeId,
    axis: Orientation,
    adjustable: bool,
) {
    let authored = tree.style(handle).and_then(|style| style.cursor);
    let cursor = if !adjustable {
        authored.map(|_| CursorIcon::Default)
    } else if authored.is_some() {
        None
    } else {
        Some(match axis {
            Orientation::Horizontal => CursorIcon::EwResize,
            Orientation::Vertical => CursorIcon::NsResize,
        })
    };
    if let Ok(mut node) = tree.node_mut(handle) {
        let _ = node.set_cursor(cursor);
    }
}

fn fixed(size: f64) -> AxisSizing {
    AxisSizing::Length(Length::Px(size.min(MAX_SIZE) as f32))
}

fn fractional(limits: Limits, fraction: f64) -> AxisSizing {
    AxisSizing::ClampFr {
        min: Length::Px(limits.min as f32),
        fr: (2.0 * fraction) as f32,
        max: (limits.max < MAX_SIZE).then_some(Length::Px(limits.max as f32)),
    }
}

fn generates_box(tree: &UiTree, node: NodeId) -> bool {
    matches!(tree.effective_layout_display(node), Some(display) if !matches!(display, Display::None | Display::Contents))
}

#[derive(Debug, Default)]
struct SplitLayout {
    axis: Option<Orientation>,
    topology: Option<LayoutOverride<Option<ContainerTopology>>>,
    panes: SmallVec<[Option<LayoutOverride<Option<AxisSizing>>>; 2]>,
    hidden: SmallVec<[OccupantId; 2]>,
}

impl SplitLayout {
    fn is_current(&self, tree: &UiTree) -> bool {
        self.topology
            .as_ref()
            .is_some_and(|topology| topology.is_current(tree, |style| &mut style.topology))
            && self.axis.is_some_and(|axis| {
                self.panes
                    .iter()
                    .flatten()
                    .all(|pane| pane.is_current(tree, |style| axis_field(axis, style)))
            })
    }

    fn clear_panes(&mut self, tree: &mut UiTree) {
        if let Some(axis) = self.axis {
            for pane in &mut self.panes {
                LayoutOverride::clear(pane, tree, |style| axis_field(axis, style));
            }
        }
        self.panes.clear();
    }

    fn set_hidden(&mut self, tree: &mut UiTree, hidden: &[OccupantId]) {
        if self.hidden.as_slice() == hidden {
            return;
        }
        for pane in &self.hidden {
            if !hidden.contains(pane) && pane.is_live_in(tree) {
                tree.set_control_hidden(pane.node(), false);
            }
        }
        for pane in hidden {
            if !self.hidden.contains(pane) && pane.is_live_in(tree) {
                tree.set_control_hidden(pane.node(), true);
            }
        }
        self.hidden.clear();
        self.hidden.extend_from_slice(hidden);
    }
}

fn axis_field(axis: Orientation, style: &mut NodeStyle) -> &mut Option<AxisSizing> {
    match axis {
        Orientation::Horizontal => &mut style.w,
        Orientation::Vertical => &mut style.h,
    }
}
