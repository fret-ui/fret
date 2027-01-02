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
    pub(super) level: Option<Option<usize>>,
    pub(super) label: Option<Option<SmolStr>>,
    pub(super) description: Option<Option<SmolStr>>,
    pub(super) placeholder: Option<Option<SmolStr>>,
    pub(super) test_id: Option<Option<SmolStr>>,
    pub(super) value: Option<Option<SmolStr>>,
    pub(super) range: [Option<Option<f64>>; 3],
    pub(super) labelled_by: Option<Option<smallvec::SmallVec<[NodeId; 2]>>>,
    pub(super) described_by: Option<Option<smallvec::SmallVec<[NodeId; 2]>>>,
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
    Level,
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
        let role = sample!(Role, self.role);
        let level = sample!(Level, self.level);
        let pressed = sample!(Pressed, self.pressed);
        let label = sample!(Label, self.label);
        let description = sample!(Description, self.description);
        let placeholder = sample!(Placeholder, self.placeholder);
        let test_id = sample!(TestId, self.test_id);
        let labelled_by = sample!(LabelledBy, self.labelled_by);
        let described_by = sample!(DescribedBy, self.described_by);
        let orientation = sample!(Orientation, self.orientation);
        let value = sample!(ValueText, self.value);
        let busy = sample!(Busy, self.busy);
        let keyshortcuts = sample!(Keyshortcuts, self.keyshortcuts);
        let required = sample!(Required, self.required);
        let error_message = sample!(ErrorMessage, self.error_message);
        let sort = sample!(Sort, self.sort);
        let current = sample!(Current, self.current);
        let role_description = sample!(RoleDescription, self.role_description);
        let invalid = sample!(Invalid, self.invalid);
        let expanded = sample!(Expanded, self.expanded);
        let live = sample!(Live, self.live);
        let [range_value, range_min, range_max] = self.range;
        let range = [
            sample!(Value, range_value),
            sample!(Min, range_min),
            sample!(Max, range_max),
        ];
        let any_field = role.is_some()
            || level.is_some()
            || pressed.is_some()
            || label.is_some()
            || description.is_some()
            || placeholder.is_some()
            || test_id.is_some()
            || labelled_by.is_some()
            || described_by.is_some()
            || orientation.is_some()
            || value.is_some()
            || busy.is_some()
            || keyshortcuts.is_some()
            || required.is_some()
            || error_message.is_some()
            || sort.is_some()
            || current.is_some()
            || role_description.is_some()
            || invalid.is_some()
            || expanded.is_some()
            || live.is_some()
            || range.iter().any(Option::is_some);

        if any_field {
            let keep_default = retained.defaults.semantics.is_some();
            tree.node_mut(node)
                .map_err(tree_error)?
                .edit_semantics(|slot| {
                    let had_slot = slot.is_some();
                    let mut changed = false;
                    let target = slot.get_or_insert_with(SemanticsNode::default);
                    macro_rules! assign {
                        ($value:expr, $member:ident) => {
                            if let Some(value) = $value {
                                let next = value.or_else(|| baseline.$member.as_ref().cloned());
                                if target.$member != next {
                                    target.$member = next;
                                    changed = true;
                                }
                            }
                        };
                    }
                    macro_rules! property {
                        ($value:expr, $member:ident) => {
                            if let Some(value) = $value {
                                let next = value.or_else(|| {
                                    baseline.properties.as_ref()?.$member.as_ref().cloned()
                                });
                                if target
                                    .properties
                                    .as_ref()
                                    .and_then(|props| props.$member.as_ref())
                                    != next.as_ref()
                                {
                                    target.properties_mut().$member = next;
                                    changed = true;
                                }
                            }
                        };
                    }

                    if let Some(role) = role {
                        let next = role.unwrap_or(baseline.role);
                        if target.role != next {
                            target.role = next;
                            changed = true;
                        }
                    }
                    assign!(level, level);
                    assign!(pressed, pressed);
                    assign!(label, label);
                    assign!(description, description);
                    assign!(placeholder, placeholder);
                    assign!(test_id, test_id);
                    if let Some(targets) = labelled_by {
                        let updated = match targets {
                            Some(list) => target.set_labelled_by_targets(list),
                            None => target.set_labelled_by_targets(baseline.labelled_by_targets()),
                        };
                        changed |= updated;
                    }
                    if let Some(targets) = described_by {
                        let updated = match targets {
                            Some(list) => target.set_described_by_targets(list),
                            None => {
                                target.set_described_by_targets(baseline.described_by_targets())
                            }
                        };
                        changed |= updated;
                    }
                    assign!(orientation, orientation);
                    property!(value, valuetext);
                    property!(busy, busy);
                    property!(keyshortcuts, keyshortcuts);
                    property!(required, required);
                    property!(error_message, error_message);
                    property!(sort, sort_direction);
                    property!(current, current);
                    property!(role_description, role_description);

                    use SemanticsFlags as Flags;
                    if let Some(invalid) = invalid {
                        let next =
                            invalid.unwrap_or_else(|| baseline.flags.contains(Flags::INVALID));
                        if target.flags.contains(Flags::INVALID) != next {
                            target.flags.set(Flags::INVALID, next);
                            changed = true;
                        }
                    }
                    if let Some(expanded) = expanded {
                        for (flag, when) in [(Flags::EXPANDED, true), (Flags::COLLAPSED, false)] {
                            let next =
                                expanded.map_or(baseline.flags.contains(flag), |v| v == when);
                            if target.flags.contains(flag) != next {
                                target.flags.set(flag, next);
                                changed = true;
                            }
                        }
                    }
                    if let Some(live) = live {
                        let next_live = live.unwrap_or(baseline.live);
                        if target.live != next_live {
                            target.live = next_live;
                            changed = true;
                        }
                        let next_off = live
                            .map_or(baseline.flags.contains(Flags::LIVE_OFF), |value| {
                                value.is_none()
                            });
                        if target.flags.contains(Flags::LIVE_OFF) != next_off {
                            target.flags.set(Flags::LIVE_OFF, next_off);
                            changed = true;
                        }
                    }
                    if range.iter().any(Option::is_some) {
                        let next_numeric = numeric(target.numeric, baseline.numeric, range);
                        if target.numeric != next_numeric {
                            target.numeric = next_numeric;
                            changed = true;
                        }
                    }

                    if target
                        .properties
                        .as_deref()
                        .is_some_and(|props| *props == Default::default())
                    {
                        target.properties = None;
                        changed = true;
                    }
                    let keep = *target != empty || keep_default;
                    if !keep {
                        *slot = None;
                        return had_slot;
                    }
                    changed || !had_slot
                })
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
    let value = resolve(value, |range| range.value())?;
    let min = resolve(min, |range| range.min()).unwrap_or(0.0);
    let max = resolve(max, |range| range.max()).unwrap_or(100.0);
    (min <= max).then(|| {
        SemanticsNumeric::new(
            value.clamp(min, max),
            min,
            max,
            current.or(baseline).map_or(0.0, |range| range.step()),
        )
    })
}
