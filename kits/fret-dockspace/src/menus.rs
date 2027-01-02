//! Semantic dock context, panel-action, floating, and tab-list menus powered by `dockspace_host::menus`.

use std::collections::BTreeMap;

use dockspace::{
    CloseOutcome, DockError, Dockspace, DragSource, EdgeDockMode, FloatingId, LogicalRect,
    SurfaceId, TabKey,
};
use dockspace_host::actions::{DockAction, TabCloseCandidates};
pub use dockspace_host::menus::{
    DefaultMenuHostPolicy, DisabledPolicy, DrawerMenuStyle, MenuHostPolicy, MenuItem, MenuItemRole,
    MenuOptions, MenuSection, MenuTarget, build_menu, pop_out_leaves_open_item,
};
use fret_core::UiValue;

use crate::{DockChromeState, SolvedSurface};

/// Result of dispatching a [`DockAction`] through [`execute_dock_action`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct DockMenuDispatch {
    /// Whether the workspace layout or chrome changed and requires repainting.
    pub repaint: bool,
    /// Close outcomes produced by single or batch close actions (including pending confirmations).
    pub close_outcomes: Vec<CloseOutcome>,
    /// Native OS window pop-out requested by the user (host owns OS window creation).
    pub pop_out_requested: Option<DragSource>,
    /// Native OS pop-out window requested to dock back into the primary surface.
    pub dock_pop_out_back: Option<SurfaceId>,
}

/// Builds ordered, empty-pruned semantic menu sections for `target` against `surface`.
#[must_use]
pub fn build_context_menu(
    dock: &Dockspace,
    surface: &SolvedSurface,
    target: MenuTarget,
    options: MenuOptions,
    policy: &impl MenuHostPolicy,
) -> Vec<MenuSection> {
    build_menu(dock, surface.layout(), target, options, policy)
}

/// Default English display / accessible label for a semantic [`MenuItemRole`].
#[must_use]
pub fn default_menu_label(role: MenuItemRole) -> &'static str {
    match role {
        MenuItemRole::SelectTab { .. } => "Select Tab",
        MenuItemRole::PinTab => "Pin Tab",
        MenuItemRole::UnpinTab => "Unpin Tab",
        MenuItemRole::SplitRight => "Split Right",
        MenuItemRole::SplitDown => "Split Down",
        MenuItemRole::Zoom => "Maximize",
        MenuItemRole::Unzoom => "Restore",
        MenuItemRole::CollapseDrawer { .. } => "Collapse Drawer",
        MenuItemRole::SetDrawerMode {
            target_mode: EdgeDockMode::Island,
            ..
        } => "Switch to Island Mode",
        MenuItemRole::SetDrawerMode {
            target_mode: EdgeDockMode::Docked,
            ..
        } => "Switch to Docked Mode",
        MenuItemRole::Float => "Float",
        MenuItemRole::PopOut => "Move to New Window",
        MenuItemRole::DockFloatingBack | MenuItemRole::DockPopOutBack => "Dock Back",
        MenuItemRole::Close => "Close",
        MenuItemRole::CloseOtherTabs => "Close Others",
        MenuItemRole::CloseTabsToRight => "Close Tabs to Right",
        MenuItemRole::CloseAllTabs => "Close All",
    }
}

/// Executes a semantic [`DockAction`] against `dock` and `chrome`.
///
/// Native window actions (`PopOut`, `DockPopOutBack`) are returned on [`DockMenuDispatch`] so the
/// host can manage OS windows cleanly without coupling `fret-dockspace` to a windowing toolkit.
pub fn execute_dock_action(
    dock: &mut Dockspace,
    chrome: &mut DockChromeState,
    surface: &SolvedSurface,
    action: DockAction,
) -> Result<DockMenuDispatch, DockError> {
    let layout = surface.layout();
    let mut dispatch = DockMenuDispatch::default();
    if !action.eligible(dock, Some(layout)) {
        return Ok(dispatch);
    }
    match action {
        DockAction::SelectTab(tabs, key) => {
            dispatch.repaint |= dock.select_tab(tabs, key)?;
            if let Some(strip) = surface.strip(tabs) {
                chrome.ensure_tab_visible(tabs, key, strip);
            }
        }
        DockAction::PinTab(tabs, key) => {
            dock.pin_tab(tabs, key)?;
            dispatch.repaint = true;
        }
        DockAction::UnpinTab(tabs, key) => {
            dock.unpin_tab(tabs, key)?;
            dispatch.repaint = true;
        }
        DockAction::CloseTab(_tabs, key) => {
            let result = dock.request_interactive_close(key.close_scope())?;
            dispatch.repaint = true;
            dispatch.close_outcomes.push(result.outcome);
        }
        DockAction::CloseTabs(tabs, selection) => {
            let candidates = TabCloseCandidates::capture(dock, tabs, selection, layout.direction);
            for key in candidates.keys {
                if dock.can_close_tab(tabs, key) {
                    let result = dock.request_interactive_close(key.close_scope())?;
                    dispatch.repaint = true;
                    dispatch.close_outcomes.push(result.outcome);
                }
            }
        }
        DockAction::Close(scope) => {
            let result = dock.request_interactive_close(scope)?;
            dispatch.repaint = true;
            dispatch.close_outcomes.push(result.outcome);
        }
        DockAction::Float(source) => {
            let bounds = default_float_bounds(layout.bounds);
            let _ = dock.float_source(source, layout.surface, bounds, None)?;
            dispatch.repaint = true;
        }
        DockAction::PopOut(source) => {
            dispatch.pop_out_requested = Some(source);
        }
        DockAction::DockPopOutBack(sid) => {
            dispatch.dock_pop_out_back = Some(sid);
        }
        DockAction::DockFloatingBack(sid, floating) => {
            dock.dock_floating_back(sid, floating, None)?;
            dispatch.repaint = true;
        }
        DockAction::Zoom(sid, target) => {
            dock.zoom(sid, target)?;
            dispatch.repaint = true;
        }
        DockAction::ZoomTab(sid, tabs, key) => {
            dock.zoom_tab(sid, tabs, key)?;
            dispatch.repaint = true;
        }
        DockAction::Unzoom(sid) => {
            dispatch.repaint |= dock.unzoom(sid)?;
        }
        DockAction::Split(tabs, key, zone) => {
            if zone == dockspace::DropZone::Center {
                return Ok(dispatch);
            }
            dock.split_tab(tabs, key, zone)?;
            dispatch.repaint = true;
        }
        DockAction::ToggleEdgeDock(sid, side) => {
            dispatch.repaint |= dock.toggle_edge_dock(sid, side)?;
        }
        DockAction::SetEdgeDockMode(sid, side, mode) => {
            dispatch.repaint |= dock.set_edge_dock_mode(sid, side, mode)?;
        }
    }
    Ok(dispatch)
}

fn default_float_bounds(work: LogicalRect) -> LogicalRect {
    let w = (work.width() * 0.55).clamp(220.0, 560.0).min(work.width());
    let h = (work.height() * 0.55)
        .clamp(160.0, 420.0)
        .min(work.height());
    let x = work.x() + (work.width() - w) * 0.5;
    let y = work.y() + (work.height() - h) * 0.5;
    LogicalRect::new(x, y, w.max(1.0), h.max(1.0)).unwrap_or(work)
}

/// Projects [`MenuSection`]s into a flat list of `UiValue` menu entries (with `separator` markers)
/// suitable for binding to declarative `.fret` context menus.
#[must_use]
pub fn menu_sections_to_ui_value(
    sections: &[MenuSection],
    mut resolve_tab_label: impl FnMut(TabKey) -> String,
) -> UiValue {
    let mut rows = Vec::new();
    for (section_idx, section) in sections.iter().enumerate() {
        let items: &[MenuItem] = match section {
            MenuSection::TabList(items)
            | MenuSection::Layout(items)
            | MenuSection::Window(items)
            | MenuSection::Close(items) => items.as_slice(),
            MenuSection::PanelCustom(_) => continue,
        };
        if items.is_empty() {
            continue;
        }
        if section_idx > 0 && !rows.is_empty() {
            rows.push(UiValue::Object(
                BTreeMap::from([("separator".into(), UiValue::Bool(true))]).into(),
            ));
        }
        for (item_idx, item) in items.iter().enumerate() {
            let label = match item.role {
                MenuItemRole::SelectTab { key, .. } => resolve_tab_label(key),
                other => default_menu_label(other).to_owned(),
            };
            let danger = matches!(
                item.role,
                MenuItemRole::Close
                    | MenuItemRole::CloseOtherTabs
                    | MenuItemRole::CloseTabsToRight
                    | MenuItemRole::CloseAllTabs
            );
            rows.push(UiValue::Object(
                BTreeMap::from([
                    (
                        "id".into(),
                        UiValue::U64(((section_idx as u64) << 16) | item_idx as u64),
                    ),
                    ("label".into(), UiValue::from(label.as_str())),
                    ("enabled".into(), UiValue::Bool(item.enabled)),
                    ("danger".into(), UiValue::Bool(danger)),
                    ("separator".into(), UiValue::Bool(false)),
                ])
                .into(),
            ));
        }
    }
    UiValue::List(rows.into())
}

/// Resolves a floating-frame menu target for `floating`.
#[must_use]
pub const fn floating_menu_target(floating: FloatingId) -> MenuTarget {
    MenuTarget::Floating { id: floating }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DockChromeState, StaticMetrics, TabLabelMeasurer, TabTextNodes};
    use dockspace::{
        DockLayout, DockNode, DockPolicy, DockRoot, DockSurface, ItemId, LayoutDirection, RootId,
    };
    use fret_core::layout::Direction;
    use fret_core::text::{TextLayoutCache, TextStyle};

    #[test]
    fn context_menu_builds_and_executes_pin_split_zoom_and_close() {
        let surface = SurfaceId::const_new::<1>();
        let a = ItemId::const_new::<1>();
        let b = ItemId::const_new::<2>();
        let c = ItemId::const_new::<3>();
        let layout = DockLayout::new([DockSurface::new(
            surface,
            DockRoot::new(RootId::const_new::<1>(), DockNode::central_tabs([a, b, c])),
        )])
        .unwrap();
        let policy = DockPolicy {
            allow_contained_floating: true,
            ..DockPolicy::default()
        };
        let mut dock = Dockspace::from_layout(layout, policy).unwrap();
        let mut chrome = DockChromeState::new();
        let mut text = TextLayoutCache::new();
        let mut nodes = TabTextNodes::new();
        let base_style = TextStyle::default();
        let style = base_style.resolve(Direction::Ltr, None, 13.0);
        let bounds = LogicalRect::new(0.0, 0.0, 800.0, 600.0).unwrap();
        let tabs_node = dock.item_location(a).unwrap().node;

        let solved = chrome
            .solve_frame(
                &mut dock,
                surface,
                bounds,
                LayoutDirection::Ltr,
                &StaticMetrics::default(),
                &mut TabLabelMeasurer::new(&mut text, &mut nodes, style, 1.0),
            )
            .unwrap();
        let sections = build_context_menu(
            &dock,
            &solved,
            MenuTarget::TabContext {
                tabs: tabs_node,
                key: TabKey::Item(b),
            },
            MenuOptions::default(),
            &DefaultMenuHostPolicy,
        );
        assert!(!sections.is_empty());
        let ui_val = menu_sections_to_ui_value(&sections, |_| "Tab".to_owned());
        let UiValue::List(rows) = ui_val else {
            panic!("expected list");
        };
        assert!(rows.len() >= 4);

        let pin = sections
            .iter()
            .find_map(|s| match s {
                MenuSection::Layout(items) => items
                    .iter()
                    .find(|i| i.role == MenuItemRole::PinTab && i.enabled),
                _ => None,
            })
            .expect("pin item");
        let res = execute_dock_action(&mut dock, &mut chrome, &solved, pin.action).unwrap();
        assert!(res.repaint);
        assert!(dock.is_tab_pinned(tabs_node, TabKey::Item(b)));

        let split = sections
            .iter()
            .find_map(|s| match s {
                MenuSection::Layout(items) => items
                    .iter()
                    .find(|i| i.role == MenuItemRole::SplitRight && i.enabled),
                _ => None,
            })
            .expect("split right item");
        let res = execute_dock_action(&mut dock, &mut chrome, &solved, split.action).unwrap();
        assert!(res.repaint);
        assert_ne!(
            dock.item_location(b).unwrap().node,
            dock.item_location(a).unwrap().node
        );
    }
}
