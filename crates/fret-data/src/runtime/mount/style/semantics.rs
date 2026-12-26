//! Publishes fields owned by authored properties and releases them when they stop winning.

use fret_core::{
    NodeId, UiTree,
    behaviors::NavTarget,
    semantics::{
        AriaCurrent, LiveRegion, Orientation, SemanticsFlags, SemanticsNode, SemanticsNumeric,
        SemanticsRole, SortDirection,
    },
};
use smol_str::SmolStr;

use super::super::{BundleError, Retained, tree_error};

#[derive(Default)]
pub(super) struct Projection {
    pub(super) role: Option<Option<SemanticsRole>>,
    pub(super) label: Option<Option<SmolStr>>,
    pub(super) description: Option<Option<SmolStr>>,
    pub(super) placeholder: Option<Option<SmolStr>>,
    pub(super) test_id: Option<Option<SmolStr>>,
    pub(super) value: Option<Option<SmolStr>>,
    pub(super) range: [Option<Option<f64>>; 3],
    pub(super) labelled_by: Option<Option<NodeId>>,
    pub(super) described_by: Option<Option<NodeId>>,
    pub(super) forward_focus: Option<Option<NodeId>>,
    pub(super) clear_text: Option<Option<NodeId>>,
    pub(super) hidden: Option<Option<bool>>,
    pub(super) invalid: Option<Option<bool>>,
    pub(super) busy: Option<Option<bool>>,
    pub(super) live: Option<Option<Option<LiveRegion>>>,
    pub(super) keyshortcuts: Option<Option<SmolStr>>,
    pub(super) pressed: Option<Option<bool>>,
    pub(super) expanded: Option<Option<bool>>,
    pub(super) required: Option<Option<bool>>,
    pub(super) error_message: Option<Option<NodeId>>,
    pub(super) orientation: Option<Option<Orientation>>,
    pub(super) sort: Option<Option<SortDirection>>,
    pub(super) current: Option<Option<AriaCurrent>>,
    pub(super) role_description: Option<Option<SmolStr>>,
}

enum Field {
    Role,
    Label,
    Description,
    Placeholder,
    TestId,
    ValueText,
    Value,
    Min,
    Max,
    LabelledBy,
    DescribedBy,
    ForwardFocus,
    ClearText,
    Hidden,
    Invalid,
    Busy,
    Live,
    Keyshortcuts,
    Pressed,
    Expanded,
    Required,
    ErrorMessage,
    Orientation,
    Sort,
    Current,
    RoleDescription,
}

impl Projection {
    pub(super) fn publish(
        self,
        tree: &mut UiTree,
        retained: &Retained,
    ) -> Result<u32, BundleError> {
        let node = retained.node;
        let mut mask = 0;
        // An absent declaration leaves unowned fields alone. A former winner or a
        // declared null releases its value to the primitive/descriptor default.
        macro_rules! sample {
            ($field:ident, $value:expr) => {{
                let bit = 1 << Field::$field as u32;
                let value = $value;
                if value.is_some() {
                    mask |= bit;
                    value
                } else {
                    (retained.authored_semantics_mask & bit != 0).then_some(None)
                }
            }};
        }

        if let Some(target) = sample!(ForwardFocus, self.forward_focus) {
            tree.set_forward_focus(node, target.map(NavTarget::Node));
        }
        if let Some(target) = sample!(ClearText, self.clear_text) {
            tree.set_text_clear_target(node, target);
        }
        if let Some(hidden) = sample!(Hidden, self.hidden) {
            tree.set_aria_hidden(node, hidden.unwrap_or_default());
        }

        let empty = SemanticsNode::default();
        let baseline = retained.defaults.semantics.as_ref().unwrap_or(&empty);
        let mut semantics = None;
        macro_rules! edit {
            () => {
                semantics.get_or_insert_with(|| {
                    tree.authored_semantics(node).cloned().unwrap_or_default()
                })
            };
        }
        macro_rules! assign {
            ($field:ident, $value:expr, $member:ident) => {
                if let Some(value) = sample!($field, $value) {
                    edit!().$member = value.or_else(|| baseline.$member.as_ref().cloned());
                }
            };
        }
        macro_rules! property {
            ($field:ident, $value:expr, $member:ident) => {
                if let Some(value) = sample!($field, $value) {
                    let next =
                        value.or_else(|| baseline.properties.as_ref()?.$member.as_ref().cloned());
                    let target = edit!();
                    if target
                        .properties
                        .as_ref()
                        .and_then(|props| props.$member.as_ref())
                        != next.as_ref()
                    {
                        target.properties_mut().$member = next;
                    }
                }
            };
        }

        if let Some(role) = sample!(Role, self.role) {
            edit!().role = role.unwrap_or(baseline.role);
        }
        assign!(Pressed, self.pressed, pressed);
        assign!(Label, self.label, label);
        assign!(Description, self.description, description);
        assign!(Placeholder, self.placeholder, placeholder);
        assign!(TestId, self.test_id, test_id);
        assign!(LabelledBy, self.labelled_by, labelled_by);
        assign!(DescribedBy, self.described_by, described_by);
        assign!(Orientation, self.orientation, orientation);
        property!(ValueText, self.value, valuetext);
        property!(Busy, self.busy, busy);
        property!(Keyshortcuts, self.keyshortcuts, keyshortcuts);
        property!(Required, self.required, required);
        property!(ErrorMessage, self.error_message, error_message);
        property!(Sort, self.sort, sort_direction);
        property!(Current, self.current, current);
        property!(RoleDescription, self.role_description, role_description);

        use SemanticsFlags as Flags;
        if let Some(invalid) = sample!(Invalid, self.invalid) {
            edit!().flags.set(
                Flags::INVALID,
                invalid.unwrap_or_else(|| baseline.flags.contains(Flags::INVALID)),
            );
        }
        if let Some(expanded) = sample!(Expanded, self.expanded) {
            let flags = &mut edit!().flags;
            for (flag, when) in [(Flags::EXPANDED, true), (Flags::COLLAPSED, false)] {
                flags.set(
                    flag,
                    expanded.map_or(baseline.flags.contains(flag), |v| v == when),
                );
            }
        }
        if let Some(live) = sample!(Live, self.live) {
            let next = edit!();
            next.live = live.unwrap_or(baseline.live);
            next.flags.set(
                Flags::LIVE_OFF,
                live.map_or(baseline.flags.contains(Flags::LIVE_OFF), |value| {
                    value.is_none()
                }),
            );
        }
        let [value, min, max] = self.range;
        let range = [sample!(Value, value), sample!(Min, min), sample!(Max, max)];
        if range.iter().any(Option::is_some) {
            let next = edit!();
            next.numeric = numeric(next.numeric, baseline.numeric, range);
        }

        if let Some(mut next) = semantics {
            if next
                .properties
                .as_deref()
                .is_some_and(|props| *props == Default::default())
            {
                next.properties = None;
            }
            let keep = next != empty || retained.defaults.semantics.is_some();
            tree.node_mut(node)
                .map_err(tree_error)?
                .set_semantics(keep.then_some(next))
                .map_err(tree_error)?;
        }
        Ok(mask)
    }
}

fn numeric(
    current: Option<SemanticsNumeric>,
    baseline: Option<SemanticsNumeric>,
    [value, min, max]: [Option<Option<f64>>; 3],
) -> Option<SemanticsNumeric> {
    let resolve = |sample: Option<Option<f64>>, field: fn(SemanticsNumeric) -> f64| match sample {
        Some(value) => value.or_else(|| baseline.map(field)),
        None => current.or(baseline).map(field),
    };
    let value = resolve(value, |range| range.value)?;
    let min = resolve(min, |range| range.min).unwrap_or(0.0);
    let max = resolve(max, |range| range.max).unwrap_or(100.0);
    (min <= max).then(|| SemanticsNumeric {
        value: value.clamp(min, max),
        min,
        max,
        step: current.or(baseline).map_or(0.0, |range| range.step),
    })
}
