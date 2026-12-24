//! Declarative tab-bar projection and action routing for dockspace tab groups.

use std::collections::{BTreeMap, HashMap};

use fret_base::RowKey;
use fret_core::UiValue;

use crate::dockspace::{
    CloseOutcome, ClosePolicy, DockError, Dockspace, NodeId, TabKey, TabMemberInfo,
};

/// The authored DockReorderEdge enum order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DockReorderEdge {
    /// Place the insertion marker before the tab.
    Before,
    /// Place the insertion marker after the tab.
    After,
}

/// Host-owned presentation data for one dock tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DockTabBarTab {
    id: RowKey,
    label: String,
    icon: Option<String>,
    dirty: bool,
    closable: bool,
    disabled: bool,
    close_label: Option<String>,
    reorder_target: Option<DockReorderEdge>,
}

impl DockTabBarTab {
    /// Uses a stable event key. Closing is allowed by default subject to dock policy.
    pub fn new(id: RowKey, label: impl Into<String>) -> Self {
        Self {
            id,
            label: label.into(),
            icon: None,
            dirty: false,
            closable: true,
            disabled: false,
            close_label: None,
            reorder_target: None,
        }
    }

    /// Set the NamedIcon key shared by the strip and its overflow list.
    #[must_use]
    pub fn with_icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Sets the dirty indicator.
    #[must_use]
    pub fn with_dirty(mut self, dirty: bool) -> Self {
        self.dirty = dirty;
        self
    }

    /// Sets whether the authored close affordance is available.
    #[must_use]
    pub fn with_closable(mut self, closable: bool) -> Self {
        self.closable = closable;
        self
    }

    /// Sets whether selection and close actions are disabled.
    #[must_use]
    pub fn with_disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Sets an accessible close label. None lets the authored component use its fallback.
    #[must_use]
    pub fn with_close_label(mut self, close_label: Option<String>) -> Self {
        self.close_label = close_label;
        self
    }

    /// Sets the optional insertion marker.
    #[must_use]
    pub fn with_reorder_target(mut self, target: Option<DockReorderEdge>) -> Self {
        self.reorder_target = target;
        self
    }
}

/// Result of applying a tab-bar event.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DockTabBarAction {
    /// The event was stale, empty or disallowed.
    Ignored,
    /// A change event activated the tab. The value reports whether layout changed.
    Changed(bool),
    /// A close event entered the dockspace close-policy machinery.
    Close(CloseOutcome),
    /// The host must save or discard dirty content before closing.
    DirtyCloseConfirmationRequired {
        /// Row whose pending close needs a decision.
        id: RowKey,
    },
}

/// Error raised while projecting a dock group.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DockTabBarProjectionError {
    /// The node is absent or is not a tabs group.
    #[error("unknown dock tabs node {0:?}")]
    UnknownTabsNode(NodeId),
    /// Two members mapped to the same authored row key.
    #[error("duplicate dock tab row key {0:?}")]
    DuplicateRowKey(RowKey),
}

#[derive(Clone, Debug, PartialEq)]
struct RoutedTab {
    key: TabKey,
    pinned: bool,
    dirty: bool,
    closable: bool,
    disabled: bool,
}

/// Exact-key state and event router for one authored DockTabBar.
#[derive(Clone, Debug, PartialEq)]
pub struct DockTabBarProjection {
    tabs_node: NodeId,
    geometry_version: u64,
    group_focused: bool,
    active: Option<RowKey>,
    tabs: UiValue,
    icon_names: UiValue,
    overflow: UiValue,
    routed_tabs: HashMap<RowKey, RoutedTab>,
    member_count: usize,
    visible_ordinals: Vec<usize>,
}

impl DockTabBarProjection {
    /// Pinned state at projection time, including scrolled-out members.
    pub fn is_tab_pinned(&self, id: &RowKey) -> Option<bool> {
        self.routed_tabs.get(id).map(|tab| tab.pinned)
    }

    /// Projects visible members in model order, including scrolled-out headers.
    /// Refresh after layout changes or changes to host metadata such as dirty state.
    pub fn from_group(
        dock: &Dockspace,
        tabs_node: NodeId,
        group_focused: bool,
        mut project_tab: impl FnMut(&TabMemberInfo) -> DockTabBarTab,
    ) -> Result<Self, DockTabBarProjectionError> {
        let members = dock
            .tabs_members(tabs_node)
            .ok_or(DockTabBarProjectionError::UnknownTabsNode(tabs_node))?;
        let mut active = None;
        let mut first_enabled = None;
        let mut icon_names = Vec::with_capacity(members.len());
        let mut tabs = Vec::with_capacity(members.len());
        let mut routed_tabs = HashMap::with_capacity(members.len());

        let mut visible_ordinals = Vec::with_capacity(members.len());
        for (ordinal, member) in members
            .iter()
            .enumerate()
            .filter(|(_, member)| member.visible)
        {
            visible_ordinals.push(ordinal);
            let mut tab = project_tab(member);
            tab.closable &= dock.can_close_tab(tabs_node, member.key);
            icon_names.push(tab.icon.take().map_or(UiValue::Null, UiValue::from));
            let route = RoutedTab {
                key: member.key,
                pinned: member.pinned,
                dirty: tab.dirty,
                closable: tab.closable,
                disabled: tab.disabled,
            };
            if routed_tabs.insert(tab.id.clone(), route).is_some() {
                return Err(DockTabBarProjectionError::DuplicateRowKey(tab.id));
            }
            if !tab.disabled {
                first_enabled.get_or_insert_with(|| tab.id.clone());
                if member.selected {
                    active = Some(tab.id.clone());
                }
            }
            tabs.push(encode_tab(&tab));
        }
        if active.is_none() {
            active = first_enabled;
        }

        let active_value = active.as_ref().map_or(UiValue::Null, RowKey::to_value);
        let overflow = tabs
            .iter()
            .zip(&icon_names)
            .map(|(tab, icon)| {
                let UiValue::Object(fields) = tab else {
                    unreachable!()
                };
                let mut fields = (**fields).clone();
                let selected = fields["id"] == active_value;
                fields.insert("icon".into(), icon.clone());
                fields.insert("active".into(), UiValue::Bool(selected));
                UiValue::Object(fields.into())
            })
            .collect();
        Ok(Self {
            icon_names: UiValue::List(icon_names.into()),
            overflow: UiValue::List(overflow),
            tabs_node,
            geometry_version: dock.geometry_version(),
            group_focused,
            active,
            tabs: UiValue::List(tabs.into()),
            routed_tabs,
            member_count: members.len(),
            visible_ordinals,
        })
    }

    /// Full member ordinals corresponding to each projected visible row.
    pub fn visible_ordinals(&self) -> &[usize] {
        &self.visible_ordinals
    }

    /// Resolve mounted (member ordinal, midpoint) pairs in logical flow order.
    /// Negate X coordinates for RTL. Hidden members retain their indices.
    pub fn drop_gap(&self, mounted: &[(usize, f64)], position: f64) -> usize {
        dockspace::resolve_tab_gap_index(
            self.member_count,
            &self.visible_ordinals,
            mounted,
            position,
        )
    }

    /// Returns whether the owning group is focused.
    pub const fn group_focused(&self) -> bool {
        self.group_focused
    }

    /// Returns the active authored row key.
    pub fn active(&self) -> Option<&RowKey> {
        self.active.as_ref()
    }

    /// Returns the active key as a UiValue or Null.
    pub fn active_value(&self) -> UiValue {
        self.active.as_ref().map_or(UiValue::Null, RowKey::to_value)
    }

    /// Returns the authored `List<DockTab>` payload.
    pub const fn tabs(&self) -> &UiValue {
        &self.tabs
    }

    /// Project rows for a menu in strip order. Route each row's id through
    /// apply_change or apply_close. The original seven-field DockTab stays ABI stable.
    pub fn overflow_items(&self) -> UiValue {
        self.overflow.clone()
    }

    /// Returns the values bound by DockTabBar, including one icon slot per visible tab.
    pub fn to_ui_value(&self) -> UiValue {
        UiValue::Object(
            BTreeMap::from([
                ("active".into(), self.active_value()),
                ("group_focused".into(), UiValue::Bool(self.group_focused)),
                ("tabs".into(), self.tabs.clone()),
                ("icon_names".into(), self.icon_names.clone()),
            ])
            .into(),
        )
    }

    /// Applies a change(key: RowKey?) event.
    pub fn apply_change(
        &self,
        dock: &mut Dockspace,
        id: Option<&RowKey>,
    ) -> Result<DockTabBarAction, DockError> {
        let Some(tab) = id.and_then(|id| self.enabled_tab(dock, id)) else {
            return Ok(DockTabBarAction::Ignored);
        };
        dock.select_tab(self.tabs_node, tab.key)
            .map(DockTabBarAction::Changed)
    }

    /// Applies a close(key: RowKey) event while honoring disabled and dirty tabs.
    pub fn apply_close(
        &self,
        dock: &mut Dockspace,
        id: &RowKey,
    ) -> Result<DockTabBarAction, DockError> {
        self.close(dock, id, false)
    }

    /// Applies a dirty close after the host confirms saving or discarding.
    pub fn apply_confirmed_close(
        &self,
        dock: &mut Dockspace,
        id: &RowKey,
    ) -> Result<DockTabBarAction, DockError> {
        self.close(dock, id, true)
    }

    fn close(
        &self,
        dock: &mut Dockspace,
        id: &RowKey,
        confirmed: bool,
    ) -> Result<DockTabBarAction, DockError> {
        let Some(tab) = self.enabled_tab(dock, id) else {
            return Ok(DockTabBarAction::Ignored);
        };
        if !tab.closable || !dock.can_close_tab(self.tabs_node, tab.key) {
            return Ok(DockTabBarAction::Ignored);
        }
        let scope = tab.key.close_scope();
        if tab.dirty && !confirmed && has_immediate_close(dock, tab.key) {
            return Ok(DockTabBarAction::DirtyCloseConfirmationRequired { id: id.clone() });
        }
        dock.request_interactive_close(scope)
            .map(|result| DockTabBarAction::Close(result.outcome))
    }

    fn enabled_tab(&self, dock: &Dockspace, id: &RowKey) -> Option<&RoutedTab> {
        let tab = self.routed_tabs.get(id)?;
        if tab.disabled || dock.geometry_version() != self.geometry_version {
            return None;
        }
        dock.tabs_members(self.tabs_node)?
            .iter()
            .any(|member| member.visible && member.key == tab.key)
            .then_some(tab)
    }
}

fn encode_tab(tab: &DockTabBarTab) -> UiValue {
    let fields = BTreeMap::from([
        ("id".into(), tab.id.to_value()),
        ("label".into(), UiValue::from(tab.label.as_str())),
        ("dirty".into(), UiValue::Bool(tab.dirty)),
        ("closable".into(), UiValue::Bool(tab.closable)),
        (
            "close_label".into(),
            tab.close_label
                .as_deref()
                .map_or(UiValue::Null, UiValue::from),
        ),
        ("disabled".into(), UiValue::Bool(tab.disabled)),
        (
            "reorder_target".into(),
            tab.reorder_target.map_or(UiValue::Null, |edge| {
                UiValue::U64(match edge {
                    DockReorderEdge::Before => 0,
                    DockReorderEdge::After => 1,
                })
            }),
        ),
    ]);
    UiValue::Object(fields.into())
}

fn has_immediate_close(dock: &Dockspace, key: TabKey) -> bool {
    dock.any_in_scope(key.close_scope(), |item| {
        dock.policy().effective_close(item) == ClosePolicy::Immediate
    })
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dockspace::{
        DockLayout, DockNode, DockPolicy, DockRoot, DockSurface, ItemId, RootId, SurfaceId,
    };

    const SURFACE: SurfaceId = SurfaceId::const_new::<1>();

    fn dock() -> (Dockspace, NodeId, ItemId, ItemId) {
        let first = ItemId::const_new::<1>();
        let second = ItemId::const_new::<2>();
        let layout = DockLayout::new([DockSurface::new(
            SURFACE,
            DockRoot::new(
                RootId::const_new::<1>(),
                DockNode::central_tabs([first, second]),
            ),
        )])
        .unwrap();
        let dock = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
        let group = dock.item_location(first).unwrap().node;
        (dock, group, first, second)
    }

    fn field<'a>(value: &'a UiValue, name: &str) -> &'a UiValue {
        let UiValue::Object(fields) = value else {
            panic!("expected object");
        };
        fields.get(name).unwrap_or_else(|| panic!("missing {name}"))
    }

    #[test]
    fn overflow_keeps_named_icons_and_close_policy_on_the_original_key() {
        let (mut dock, node, first, second) = dock();
        let projection = DockTabBarProjection::from_group(&dock, node, true, |member| {
            let item = member.item.unwrap();
            DockTabBarTab::new(item.get().into(), "Duplicate")
                .with_icon(if item == first { "folder" } else { "file" })
                .with_dirty(item == second)
                .with_closable(item == second)
        })
        .unwrap();
        let UiValue::List(rows) = projection.overflow_items() else {
            panic!()
        };
        let UiValue::List(again) = projection.overflow_items() else {
            panic!()
        };
        assert!(std::ptr::eq(&rows[0], &again[0]));
        let view = projection.to_ui_value();
        let UiValue::List(icons) = field(&view, "icon_names") else {
            panic!()
        };
        assert_eq!(&**icons, &[UiValue::from("folder"), UiValue::from("file")]);
        let UiValue::List(tabs) = projection.tabs() else {
            panic!()
        };
        assert!(
            tabs.iter()
                .all(|tab| matches!(tab, UiValue::Object(fields) if fields.len()==7))
        );
        assert_eq!(field(&rows[0], "active"), &UiValue::Bool(true));
        assert_eq!(field(&rows[0], "closable"), &UiValue::Bool(false));
        assert_eq!(field(&rows[1], "active"), &UiValue::Bool(false));
        assert_eq!(field(&rows[1], "icon"), &UiValue::from("file"));
        assert_eq!(field(&rows[1], "dirty"), &UiValue::Bool(true));
        let key = second.get().into();
        assert!(matches!(
            projection.apply_close(&mut dock, &key).unwrap(),
            DockTabBarAction::DirtyCloseConfirmationRequired { .. }
        ));
        projection.apply_confirmed_close(&mut dock, &key).unwrap();
        assert!(dock.item_location(second).is_none());
        assert!(dock.item_location(first).is_some());
    }

    #[test]
    fn projection_uses_exact_dock_tab_keys_and_enum_ordinals() {
        let (dock, tabs_node, first, second) = dock();
        let projection = DockTabBarProjection::from_group(&dock, tabs_node, true, |member| {
            let item = member.item.unwrap();
            DockTabBarTab::new(item.get().into(), "tab")
                .with_dirty(item == first)
                .with_closable(item != second)
                .with_close_label((item == first).then(|| "Close first".to_owned()))
                .with_disabled(item == second)
                .with_reorder_target((item == first).then_some(DockReorderEdge::After))
        })
        .unwrap();

        assert_eq!(projection.active_value(), UiValue::U64(first.get()));
        assert_eq!(
            field(&projection.to_ui_value(), "group_focused"),
            &UiValue::Bool(true)
        );
        let UiValue::List(tabs) = projection.tabs() else {
            panic!("expected tabs list");
        };
        assert_eq!(tabs.len(), 2);
        for tab in tabs.iter() {
            let UiValue::Object(fields) = tab else {
                panic!("expected object")
            };
            assert_eq!(fields.len(), 7);
            assert_eq!(fields["label"], UiValue::from("tab"));
        }
        assert_eq!(field(&tabs[0], "id"), &UiValue::U64(first.get()));
        assert_eq!(field(&tabs[0], "dirty"), &UiValue::Bool(true));
        assert_eq!(field(&tabs[0], "closable"), &UiValue::Bool(true));
        assert_eq!(
            field(&tabs[0], "close_label"),
            &UiValue::from("Close first")
        );
        assert_eq!(field(&tabs[0], "disabled"), &UiValue::Bool(false));
        assert_eq!(field(&tabs[0], "reorder_target"), &UiValue::U64(1));
        assert_eq!(field(&tabs[1], "closable"), &UiValue::Bool(false));
        assert_eq!(field(&tabs[1], "disabled"), &UiValue::Bool(true));
        assert_eq!(field(&tabs[1], "close_label"), &UiValue::Null);
        assert_eq!(field(&tabs[1], "reorder_target"), &UiValue::Null);
    }

    #[test]
    fn change_routes_to_activation_and_disabled_tabs_are_ignored() {
        let (mut dock, tabs_node, first, second) = dock();
        let projection = DockTabBarProjection::from_group(&dock, tabs_node, true, |member| {
            let item = member.item.unwrap();
            DockTabBarTab::new(item.get().into(), "tab").with_disabled(item == second)
        })
        .unwrap();
        assert_eq!(
            projection.apply_change(&mut dock, Some(&RowKey::from(first.get()))),
            Ok(DockTabBarAction::Changed(false))
        );
        assert_eq!(
            projection.apply_change(&mut dock, Some(&RowKey::from(second.get()))),
            Ok(DockTabBarAction::Ignored)
        );
    }

    #[test]
    fn nested_layout_selection_preserves_the_child_and_rejects_stale_events() {
        let first = ItemId::const_new::<1>();
        let second = ItemId::const_new::<2>();
        let third = ItemId::const_new::<3>();
        let nested = DockNode::tabs([second, third])
            .with_selected(1)
            .named_tab("Layout");
        let root = DockNode::central_composed_tabs([first.into(), nested]);
        let layout = DockLayout::new([DockSurface::new(
            SURFACE,
            DockRoot::new(RootId::const_new::<1>(), root),
        )])
        .unwrap();
        let mut dock = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
        let group = dock.item_location(first).unwrap().node;
        let bar =
            DockTabBarProjection::from_group(&dock, group, false, |member| match member.key {
                TabKey::Item(_) => DockTabBarTab::new(1_u64.into(), "First"),
                TabKey::Layout(_) => DockTabBarTab::new("1".into(), "Layout")
                    .with_reorder_target(Some(DockReorderEdge::Before)),
            })
            .unwrap();
        let UiValue::List(tabs) = bar.tabs() else {
            panic!("expected list")
        };
        assert_eq!(field(&tabs[1], "reorder_target"), &UiValue::U64(0));
        assert_eq!(
            bar.apply_change(&mut dock, None).unwrap(),
            DockTabBarAction::Ignored
        );
        assert_eq!(
            bar.apply_change(&mut dock, Some(&"1".into())).unwrap(),
            DockTabBarAction::Changed(true)
        );
        assert!(dock.item_location(third).unwrap().active);
        assert_eq!(
            bar.apply_close(&mut dock, &"1".into()).unwrap(),
            DockTabBarAction::Ignored
        );
    }

    #[test]
    fn hidden_members_and_duplicate_keys_cannot_be_routed() {
        let (mut dock, group, first, second) = dock();
        let project = |dock: &Dockspace| {
            DockTabBarProjection::from_group(dock, group, false, |_| {
                DockTabBarTab::new("same".into(), "Tab")
            })
        };
        assert!(matches!(
            project(&dock),
            Err(DockTabBarProjectionError::DuplicateRowKey(_))
        ));
        dock.set_item_visibility(second, false).unwrap();
        let bar = project(&dock).unwrap();
        assert_eq!(bar.active_value(), UiValue::from("same"));
        assert_eq!(bar.drop_gap(&[(0, 20.)], 19.), 0);
        assert_eq!(bar.drop_gap(&[(0, 20.)], 20.), 2);
        assert_eq!(bar.visible_ordinals(), &[0]);
        dock.set_item_visibility(first, false).unwrap();
        let empty = project(&dock).unwrap();
        assert_eq!(empty.active_value(), UiValue::Null);
        assert_eq!(empty.tabs(), &UiValue::List([].into()));
    }

    #[test]
    fn close_respects_disabled_tabs_host_veto_and_dock_policy() {
        let (mut dock, group, first, second) = dock();
        let bar = DockTabBarProjection::from_group(&dock, group, false, |member| {
            let item = member.item.unwrap();
            DockTabBarTab::new(item.get().into(), "Tab")
                .with_disabled(item == first)
                .with_closable(item == first)
        })
        .unwrap();
        for item in [first, second] {
            assert_eq!(
                bar.apply_close(&mut dock, &item.get().into()).unwrap(),
                DockTabBarAction::Ignored
            );
        }
        let project = |dock: &Dockspace| {
            DockTabBarProjection::from_group(dock, group, true, |member| {
                DockTabBarTab::new(member.item.unwrap().get().into(), "Tab").with_dirty(true)
            })
            .unwrap()
        };
        dock.policy_mut().close = ClosePolicy::Disabled;
        let bar = project(&dock);
        let UiValue::List(tabs) = bar.tabs() else {
            panic!("expected list")
        };
        assert_eq!(field(&tabs[0], "closable"), &UiValue::Bool(false));
        let key = first.get().into();
        assert_eq!(
            bar.apply_close(&mut dock, &key).unwrap(),
            DockTabBarAction::Ignored
        );
        dock.policy_mut().close = ClosePolicy::Confirm;
        let bar = project(&dock);
        assert!(matches!(
            bar.apply_close(&mut dock, &key).unwrap(),
            DockTabBarAction::Close(CloseOutcome::Pending(_))
        ));
        assert!(dock.has_pending_closes());
        assert!(dock.is_item_open(first));
    }

    #[test]
    fn dirty_close_defers_without_mutating_the_workspace() {
        let (mut dock, tabs_node, first, _) = dock();
        let projection = DockTabBarProjection::from_group(&dock, tabs_node, true, |member| {
            DockTabBarTab::new(member.item.unwrap().get().into(), "dirty").with_dirty(true)
        })
        .unwrap();
        let first_key = RowKey::from(first.get());
        assert!(matches!(
            projection.apply_close(&mut dock, &first_key),
            Ok(DockTabBarAction::DirtyCloseConfirmationRequired { .. })
        ));
        assert!(dock.all_items().contains(&first));
        assert!(matches!(
            projection.apply_confirmed_close(&mut dock, &first_key),
            Ok(DockTabBarAction::Close(CloseOutcome::Closed { .. }))
        ));
        assert!(!dock.all_items().contains(&first));
    }

    #[test]
    fn disabled_selected_tab_falls_back_and_save_refresh_confirm_closes() {
        let (mut dock, tabs_node, first, _second) = dock();
        assert!(dock.tabs_members(tabs_node).unwrap()[0].selected);

        let first_key = RowKey::from(10u64);
        let second_key = RowKey::from(20u64);
        let projection = DockTabBarProjection::from_group(&dock, tabs_node, true, |member| {
            let id = if member.key == TabKey::Item(first) {
                first_key.clone()
            } else {
                second_key.clone()
            };
            DockTabBarTab::new(id, "Tab")
                .with_closable(true)
                .with_disabled(member.key == TabKey::Item(first))
        })
        .unwrap();
        assert_eq!(projection.active(), Some(&second_key));

        let all_disabled = DockTabBarProjection::from_group(&dock, tabs_node, true, |member| {
            let id = if member.key == TabKey::Item(first) {
                first_key.clone()
            } else {
                second_key.clone()
            };
            DockTabBarTab::new(id, "Tab").with_disabled(true)
        })
        .unwrap();
        assert_eq!(all_disabled.active(), None);

        // Save-and-refresh clears dirty before calling apply_confirmed_close.
        let dirty_proj = DockTabBarProjection::from_group(&dock, tabs_node, true, |member| {
            let id = if member.key == TabKey::Item(first) {
                first_key.clone()
            } else {
                second_key.clone()
            };
            DockTabBarTab::new(id, "Tab")
                .with_closable(true)
                .with_dirty(member.key == TabKey::Item(first))
        })
        .unwrap();
        assert!(matches!(
            dirty_proj.apply_close(&mut dock, &first_key),
            Ok(DockTabBarAction::DirtyCloseConfirmationRequired { .. })
        ));
        let clean_proj = DockTabBarProjection::from_group(&dock, tabs_node, true, |member| {
            let id = if member.key == TabKey::Item(first) {
                first_key.clone()
            } else {
                second_key.clone()
            };
            DockTabBarTab::new(id, "Tab")
                .with_closable(true)
                .with_dirty(false)
        })
        .unwrap();
        assert!(matches!(
            clean_proj.apply_confirmed_close(&mut dock, &first_key),
            Ok(DockTabBarAction::Close(CloseOutcome::Closed { .. }))
        ));
        assert!(!dock.all_items().contains(&first));
    }
}
