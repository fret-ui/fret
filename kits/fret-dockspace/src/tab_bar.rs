//! Declarative tab-bar projection, `DataStore` mount, and action routing for dockspace tab groups.

use std::collections::{BTreeMap, HashMap};

use fret_base::RowKey;
use fret_core::UiValue;
use fret_data::{DataStore, PathId};

use crate::chrome::TabMeta;
use crate::dockspace::{
    CloseOutcome, ClosePolicy, DockError, Dockspace, NodeId, TabKey, TabMemberInfo,
};

/// The authored `DockReorderEdge` enum order.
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
    badge: String,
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
            badge: String::new(),
            dirty: false,
            closable: true,
            disabled: false,
            close_label: None,
            reorder_target: None,
        }
    }

    /// Set the `NamedIcon` key shared by the strip and its overflow list.
    #[must_use]
    pub fn with_icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Sets an optional compact badge label (used by `@fret_ui/app::TabBar` `WorkspaceTab` projections).
    #[must_use]
    pub fn with_badge(mut self, badge: impl Into<String>) -> Self {
        self.badge = badge.into();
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

    /// Sets an accessible close label. `None` lets the authored component use its fallback.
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
    /// The event was stale, empty, or disallowed.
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
    /// A pin/unpin toggle succeeded. The value reports the new pinned state.
    Pinned(bool),
    /// A tab reorder succeeded. The value reports whether the order changed.
    Reordered(bool),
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

/// Exact-key state and event router for one authored `DockTabBar` or `@fret_ui/app::TabBar`.
#[derive(Clone, Debug, PartialEq)]
pub struct DockTabBarProjection {
    tabs_node: NodeId,
    geometry_version: u64,
    group_focused: bool,
    active: Option<RowKey>,
    tabs: UiValue,
    icon_names: UiValue,
    pinned: UiValue,
    workspace_tabs: UiValue,
    overflow: UiValue,
    routed_tabs: HashMap<RowKey, RoutedTab>,
    member_count: usize,
    visible_ordinals: Vec<usize>,
}

impl DockTabBarProjection {
    /// Pinned state at projection time, including scrolled-out members.
    #[must_use]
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
        let mut pinned = Vec::with_capacity(members.len());
        let mut tabs = Vec::with_capacity(members.len());
        let mut workspace_tabs = Vec::with_capacity(members.len());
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
            pinned.push(UiValue::Bool(member.pinned));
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
            workspace_tabs.push(encode_workspace_tab(&tab, member.pinned));
            tabs.push(encode_tab(&tab));
        }
        if active.is_none() {
            active = first_enabled;
        }

        let active_value = active.as_ref().map_or(UiValue::Null, RowKey::to_value);
        let overflow = tabs
            .iter()
            .zip(&icon_names)
            .zip(&pinned)
            .map(|((tab, icon), is_pinned)| {
                let UiValue::Object(fields) = tab else {
                    unreachable!()
                };
                let mut fields = (**fields).clone();
                let selected = fields["id"] == active_value;
                fields.insert("icon".into(), icon.clone());
                fields.insert("active".into(), UiValue::Bool(selected));
                fields.insert("pinned".into(), is_pinned.clone());
                UiValue::Object(fields.into())
            })
            .collect();
        Ok(Self {
            icon_names: UiValue::List(icon_names.into()),
            pinned: UiValue::List(pinned.into()),
            workspace_tabs: UiValue::List(workspace_tabs.into()),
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

    /// Projects visible members from unified [`TabMeta`] records using a host key mapping.
    pub fn from_group_meta<'a>(
        dock: &Dockspace,
        tabs_node: NodeId,
        group_focused: bool,
        mut resolve_meta: impl FnMut(&TabMemberInfo) -> (RowKey, &'a TabMeta),
    ) -> Result<Self, DockTabBarProjectionError> {
        Self::from_group(dock, tabs_node, group_focused, |member| {
            let (key, meta) = resolve_meta(member);
            meta.to_tab_bar_tab(key)
        })
    }

    /// Owning tabs container node ID.
    #[must_use]
    pub const fn tabs_node(&self) -> NodeId {
        self.tabs_node
    }

    /// Full member ordinals corresponding to each projected visible row.
    #[must_use]
    pub fn visible_ordinals(&self) -> &[usize] {
        &self.visible_ordinals
    }

    /// Resolve mounted `(member ordinal, midpoint)` pairs in logical flow order.
    /// Negate X coordinates for RTL. Hidden members retain their indices.
    #[must_use]
    pub fn drop_gap(&self, mounted: &[(usize, f64)], position: f64) -> usize {
        dockspace::resolve_tab_gap_index(
            self.member_count,
            &self.visible_ordinals,
            mounted,
            position,
        )
    }

    /// Returns whether the owning group is focused.
    #[must_use]
    pub const fn group_focused(&self) -> bool {
        self.group_focused
    }

    /// Returns the active authored row key.
    #[must_use]
    pub fn active(&self) -> Option<&RowKey> {
        self.active.as_ref()
    }

    /// Returns the active key as a `UiValue` or `Null`.
    #[must_use]
    pub fn active_value(&self) -> UiValue {
        self.active.as_ref().map_or(UiValue::Null, RowKey::to_value)
    }

    /// Returns the authored `List<DockTab>` payload (7-field ABI-stable struct for `@fret_ui/studio::DockTabBar`).
    #[must_use]
    pub const fn tabs(&self) -> &UiValue {
        &self.tabs
    }

    /// Returns the parallel `List<String?>` icon names for `@fret_ui/studio::DockTabBar`.
    #[must_use]
    pub const fn icon_names(&self) -> &UiValue {
        &self.icon_names
    }

    /// Returns the parallel `List<Bool>` pinned flags for `@fret_ui/studio::DockTabBar`.
    #[must_use]
    pub const fn pinned(&self) -> &UiValue {
        &self.pinned
    }

    /// Returns the authored `List<WorkspaceTab>` payload for `@fret_ui/app::TabBar` / `TabPanel`.
    #[must_use]
    pub const fn workspace_tabs(&self) -> &UiValue {
        &self.workspace_tabs
    }

    /// Project rows for a menu in strip order. Route each row's `id` through
    /// `apply_change` or `apply_close`. The original seven-field `DockTab` stays ABI stable.
    #[must_use]
    pub fn overflow_items(&self) -> UiValue {
        self.overflow.clone()
    }

    /// Returns the values bound by `@fret_ui/studio::DockTabBar`, including parallel `icon_names`
    /// and `pinned` lists.
    #[must_use]
    pub fn to_ui_value(&self) -> UiValue {
        UiValue::Object(
            BTreeMap::from([
                ("active".into(), self.active_value()),
                ("group_focused".into(), UiValue::Bool(self.group_focused)),
                ("tabs".into(), self.tabs.clone()),
                ("icon_names".into(), self.icon_names.clone()),
                ("pinned".into(), self.pinned.clone()),
            ])
            .into(),
        )
    }

    /// Returns the values bound by `@fret_ui/app::TabBar` / `TabPanel` (`active`, `focused`, `tabs`).
    #[must_use]
    pub fn to_app_tab_bar_value(&self) -> UiValue {
        UiValue::Object(
            BTreeMap::from([
                ("active".into(), self.active_value()),
                ("focused".into(), UiValue::Bool(self.group_focused)),
                ("tabs".into(), self.workspace_tabs.clone()),
            ])
            .into(),
        )
    }

    /// Applies a `change(key: RowKey?)` event.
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

    /// Applies a `close(key: RowKey)` event while honoring disabled and dirty tabs.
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

    /// Toggles pinned state for the tab identified by `id`.
    pub fn apply_toggle_pin(
        &self,
        dock: &mut Dockspace,
        id: &RowKey,
    ) -> Result<DockTabBarAction, DockError> {
        let Some(tab) = self.enabled_tab(dock, id) else {
            return Ok(DockTabBarAction::Ignored);
        };
        let target_pinned = !tab.pinned;
        let allowed = if target_pinned {
            dock.can_pin_tab(self.tabs_node, tab.key)
        } else {
            dock.can_unpin_tab(self.tabs_node, tab.key)
        };
        if !allowed {
            return Ok(DockTabBarAction::Ignored);
        }
        dock.set_tab_pinned(self.tabs_node, tab.key, target_pinned)?;
        Ok(DockTabBarAction::Pinned(target_pinned))
    }

    /// Reorders the tab identified by `id` to `to_index` within the same tab group.
    pub fn apply_reorder(
        &self,
        dock: &mut Dockspace,
        id: &RowKey,
        to_index: usize,
    ) -> Result<DockTabBarAction, DockError> {
        let Some(tab) = self.enabled_tab(dock, id) else {
            return Ok(DockTabBarAction::Ignored);
        };
        let from_index = dock
            .tabs_members(self.tabs_node)
            .and_then(|members| members.iter().position(|m| m.key == tab.key));
        let Some(from_index) = from_index else {
            return Ok(DockTabBarAction::Ignored);
        };
        if from_index == to_index {
            return Ok(DockTabBarAction::Reordered(false));
        }
        dock.reorder_tab(self.tabs_node, tab.key, to_index)?;
        Ok(DockTabBarAction::Reordered(true))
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

/// Target declarative `.fret` tab-bar component schema for [`DockTabBarMount`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum DockTabBarSchema {
    /// `@fret_ui/studio::DockTabBar` (`active`, `group_focused`, `tabs`, `icon_names`, `pinned`, `overflow`).
    #[default]
    StudioDockTabBar,
    /// `@fret_ui/app::TabBar` / `TabPanel` (`active`, `focused`, `tabs`, `overflow`).
    AppWorkspaceTabBar,
}

#[derive(Clone, Copy, Debug)]
struct MountPaths {
    active: PathId,
    focused: PathId,
    tabs: PathId,
    icon_names: Option<PathId>,
    pinned: Option<PathId>,
    overflow: PathId,
}

/// Stateful bridge synchronizing one `Dockspace` tab group into a `fret_data::DataStore`
/// and routing declarative tab-bar events back into `Dockspace`.
#[derive(Clone, Debug)]
pub struct DockTabBarMount {
    tabs_node: NodeId,
    schema: DockTabBarSchema,
    paths: MountPaths,
    projection: Option<DockTabBarProjection>,
}

impl DockTabBarMount {
    /// Interns reactive store paths under `prefix` (e.g. `"dock.main_tabs"`) for `schema`.
    pub fn new(
        store: &mut DataStore,
        prefix: &str,
        tabs_node: NodeId,
        schema: DockTabBarSchema,
    ) -> Self {
        let key = |field: &str| {
            if prefix.is_empty() {
                field.to_owned()
            } else {
                format!("{prefix}.{field}")
            }
        };
        let paths = match schema {
            DockTabBarSchema::StudioDockTabBar => MountPaths {
                active: store.path(&key("active")),
                focused: store.path(&key("group_focused")),
                tabs: store.path(&key("tabs")),
                icon_names: Some(store.path(&key("icon_names"))),
                pinned: Some(store.path(&key("pinned"))),
                overflow: store.path(&key("overflow")),
            },
            DockTabBarSchema::AppWorkspaceTabBar => MountPaths {
                active: store.path(&key("active")),
                focused: store.path(&key("focused")),
                tabs: store.path(&key("tabs")),
                icon_names: None,
                pinned: None,
                overflow: store.path(&key("overflow")),
            },
        };
        Self {
            tabs_node,
            schema,
            paths,
            projection: None,
        }
    }

    /// Retargets this mount to another `Tabs` node ID (e.g. after layout reload).
    pub fn set_tabs_node(&mut self, tabs_node: NodeId) {
        if self.tabs_node != tabs_node {
            self.tabs_node = tabs_node;
            self.projection = None;
        }
    }

    /// Returns the active schema.
    #[must_use]
    pub const fn schema(&self) -> DockTabBarSchema {
        self.schema
    }

    /// Returns the most recently synced projection, if any.
    #[must_use]
    pub fn projection(&self) -> Option<&DockTabBarProjection> {
        self.projection.as_ref()
    }

    /// Projects `self.tabs_node` and writes any changed fields into `store`.
    pub fn sync(
        &mut self,
        dock: &Dockspace,
        store: &mut DataStore,
        group_focused: bool,
        project_tab: impl FnMut(&TabMemberInfo) -> DockTabBarTab,
    ) -> Result<&DockTabBarProjection, DockTabBarProjectionError> {
        let next =
            DockTabBarProjection::from_group(dock, self.tabs_node, group_focused, project_tab)?;
        self.write_projection(store, next);
        Ok(self.projection.as_ref().expect("projection stored"))
    }

    /// Projects `self.tabs_node` from unified [`TabMeta`] records and writes any changed fields into `store`.
    pub fn sync_meta<'a>(
        &mut self,
        dock: &Dockspace,
        store: &mut DataStore,
        group_focused: bool,
        resolve_meta: impl FnMut(&TabMemberInfo) -> (RowKey, &'a TabMeta),
    ) -> Result<&DockTabBarProjection, DockTabBarProjectionError> {
        let next = DockTabBarProjection::from_group_meta(
            dock,
            self.tabs_node,
            group_focused,
            resolve_meta,
        )?;
        self.write_projection(store, next);
        Ok(self.projection.as_ref().expect("projection stored"))
    }

    fn write_projection(&mut self, store: &mut DataStore, next: DockTabBarProjection) {
        let prev = self.projection.as_ref();
        let active_val = next.active_value();
        if prev.is_none_or(|p| p.active_value() != active_val) {
            let _ = store.set(self.paths.active, active_val);
        }
        if prev.is_none_or(|p| p.group_focused() != next.group_focused()) {
            let _ = store.set(self.paths.focused, UiValue::Bool(next.group_focused()));
        }
        match self.schema {
            DockTabBarSchema::StudioDockTabBar => {
                if prev.is_none_or(|p| p.tabs() != next.tabs()) {
                    let _ = store.set(self.paths.tabs, next.tabs().clone());
                }
                if let Some(path) = self.paths.icon_names
                    && prev.is_none_or(|p| p.icon_names() != next.icon_names())
                {
                    let _ = store.set(path, next.icon_names().clone());
                }
                if let Some(path) = self.paths.pinned
                    && prev.is_none_or(|p| p.pinned() != next.pinned())
                {
                    let _ = store.set(path, next.pinned().clone());
                }
            }
            DockTabBarSchema::AppWorkspaceTabBar => {
                if prev.is_none_or(|p| p.workspace_tabs() != next.workspace_tabs()) {
                    let _ = store.set(self.paths.tabs, next.workspace_tabs().clone());
                }
            }
        }
        if prev.is_none_or(|p| p.overflow != next.overflow) {
            let _ = store.set(self.paths.overflow, next.overflow_items());
        }
        self.projection = Some(next);
    }

    /// Routes a declarative `change(key)` event through the latest projection.
    pub fn apply_change(
        &self,
        dock: &mut Dockspace,
        id: Option<&RowKey>,
    ) -> Result<DockTabBarAction, DockError> {
        let Some(projection) = &self.projection else {
            return Ok(DockTabBarAction::Ignored);
        };
        projection.apply_change(dock, id)
    }

    /// Routes a declarative `close(key)` event through the latest projection.
    pub fn apply_close(
        &self,
        dock: &mut Dockspace,
        id: &RowKey,
    ) -> Result<DockTabBarAction, DockError> {
        let Some(projection) = &self.projection else {
            return Ok(DockTabBarAction::Ignored);
        };
        projection.apply_close(dock, id)
    }

    /// Routes a confirmed dirty close through the latest projection.
    pub fn apply_confirmed_close(
        &self,
        dock: &mut Dockspace,
        id: &RowKey,
    ) -> Result<DockTabBarAction, DockError> {
        let Some(projection) = &self.projection else {
            return Ok(DockTabBarAction::Ignored);
        };
        projection.apply_confirmed_close(dock, id)
    }

    /// Routes a pin toggle through the latest projection.
    pub fn apply_toggle_pin(
        &self,
        dock: &mut Dockspace,
        id: &RowKey,
    ) -> Result<DockTabBarAction, DockError> {
        let Some(projection) = &self.projection else {
            return Ok(DockTabBarAction::Ignored);
        };
        projection.apply_toggle_pin(dock, id)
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

fn encode_workspace_tab(tab: &DockTabBarTab, pinned: bool) -> UiValue {
    let fields = BTreeMap::from([
        ("id".into(), tab.id.to_value()),
        ("label".into(), UiValue::from(tab.label.as_str())),
        ("icon".into(), UiValue::Null),
        ("badge".into(), UiValue::from(tab.badge.as_str())),
        ("pinned".into(), UiValue::Bool(pinned)),
        ("dirty".into(), UiValue::Bool(tab.dirty)),
        ("closable".into(), UiValue::Bool(tab.closable)),
        ("disabled".into(), UiValue::Bool(tab.disabled)),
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
    fn overflow_keeps_named_icons_pinned_and_close_policy_on_the_original_key() {
        let (mut dock, node, first, second) = dock();
        dock.set_tab_pinned(node, TabKey::Item(first), true)
            .unwrap();
        let projection = DockTabBarProjection::from_group(&dock, node, true, |member| {
            let item = member.item.unwrap();
            DockTabBarTab::new(item.get().into(), "Duplicate")
                .with_icon(if item == first { "folder" } else { "file" })
                .with_badge(if item == second { "3" } else { "" })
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
        let UiValue::List(pinned_list) = field(&view, "pinned") else {
            panic!()
        };
        assert_eq!(&**pinned_list, &[UiValue::Bool(true), UiValue::Bool(false)]);
        let UiValue::List(tabs) = projection.tabs() else {
            panic!()
        };
        assert!(
            tabs.iter()
                .all(|tab| matches!(tab, UiValue::Object(fields) if fields.len() == 7))
        );
        let UiValue::List(ws_tabs) = projection.workspace_tabs() else {
            panic!()
        };
        assert_eq!(ws_tabs.len(), 2);
        assert_eq!(field(&ws_tabs[0], "pinned"), &UiValue::Bool(true));
        assert_eq!(field(&ws_tabs[1], "badge"), &UiValue::from("3"));
        assert_eq!(field(&rows[0], "active"), &UiValue::Bool(true));
        assert_eq!(field(&rows[0], "pinned"), &UiValue::Bool(true));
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
    fn mount_syncs_studio_and_app_schemas_and_routes_pin_and_selection() {
        let (mut dock, node, first, second) = dock();
        let meta_first = TabMeta::new("Scene")
            .with_icon_name(Some("box"))
            .with_dirty(true)
            .with_badge(Some("2"));
        let meta_second = TabMeta::new("Inspector").with_icon_name(Some("sliders"));

        let mut store = DataStore::new();
        let mut studio_mount = DockTabBarMount::new(
            &mut store,
            "studio",
            node,
            DockTabBarSchema::StudioDockTabBar,
        );
        let mut app_mount = DockTabBarMount::new(
            &mut store,
            "app",
            node,
            DockTabBarSchema::AppWorkspaceTabBar,
        );

        let lookup = |m: &TabMemberInfo| {
            let item = m.item.unwrap();
            if item == first {
                (RowKey::from(item.get()), &meta_first)
            } else {
                (RowKey::from(item.get()), &meta_second)
            }
        };
        studio_mount
            .sync_meta(&dock, &mut store, true, lookup)
            .unwrap();
        app_mount
            .sync_meta(&dock, &mut store, true, lookup)
            .unwrap();

        let studio_pinned = store.path("studio.pinned");
        assert_eq!(
            store.get(studio_pinned),
            Some(&UiValue::List(
                vec![UiValue::Bool(false), UiValue::Bool(false)].into()
            ))
        );

        let second_key = RowKey::from(second.get());
        assert_eq!(
            studio_mount
                .apply_change(&mut dock, Some(&second_key))
                .unwrap(),
            DockTabBarAction::Changed(true)
        );
        studio_mount
            .sync_meta(&dock, &mut store, true, lookup)
            .unwrap();
        let studio_active = store.path("studio.active");
        assert_eq!(store.get(studio_active), Some(&UiValue::U64(second.get())));

        assert_eq!(
            studio_mount
                .apply_toggle_pin(&mut dock, &second_key)
                .unwrap(),
            DockTabBarAction::Pinned(true)
        );
        studio_mount
            .sync_meta(&dock, &mut store, true, lookup)
            .unwrap();
        app_mount
            .sync_meta(&dock, &mut store, true, lookup)
            .unwrap();
        assert_eq!(
            store.get(studio_pinned),
            Some(&UiValue::List(
                vec![UiValue::Bool(true), UiValue::Bool(false)].into()
            ))
        );
        let app_tabs = store.path("app.tabs");
        let UiValue::List(rows) = store.get(app_tabs).unwrap() else {
            panic!("expected workspace tabs list");
        };
        assert_eq!(field(&rows[0], "id"), &UiValue::U64(second.get()));
        assert_eq!(field(&rows[0], "pinned"), &UiValue::Bool(true));
        assert_eq!(field(&rows[1], "badge"), &UiValue::from("2"));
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
