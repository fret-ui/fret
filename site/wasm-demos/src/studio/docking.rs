use std::time::Duration;

use fret_core::{KeyCode, KeyStroke, Modifiers, NavDirection, PointerButton, SeatId};
use fret_dockspace::{
    DefaultMenuHostPolicy, DockAction, DockChromeState, DockInputController, DockPress,
    DragPillOptions, MenuItemRole, MenuOptions, MenuSection, PointerClearance, PointerRoute,
    SolvedSurface, StaticMetrics, TabStripMeasurer, WorkspaceManager, build_context_menu,
    default_menu_label,
    dockspace::{
        Axis, ChromeInsets, ClosePolicy, DockLayout, DockNode, DockPolicy, DockRoot, DockSide,
        DockSurface, Dockspace, DragModifiers, DragSource, DropZone, ItemId, LayoutConfig,
        LayoutDirection, LogicalPoint, LogicalRect, LogicalSize, RootId, SplitterAdjustment,
        SplitterId, SurfaceId, TabKey, TabMemberInfo,
    },
    dockspace_host::drag::DragHintKind,
    execute_dock_action,
};
use serde::Serialize;
use wasm_bindgen::prelude::JsError;

use super::gpu_canvas::error;

const SURFACE: SurfaceId = SurfaceId::const_new::<1>();
const ROOT: RootId = RootId::const_new::<1>();
const SCENE: ItemId = ItemId::const_new::<1>();
const CONSOLE: ItemId = ItemId::const_new::<2>();
const PREVIEW: ItemId = ItemId::const_new::<3>();
const DIRECTION: LayoutDirection = LayoutDirection::Ltr;

fn item_title(item: ItemId) -> &'static str {
    match item.get() {
        1 => "Scene",
        2 => "Console",
        3 => "Preview",
        _ => "Panel",
    }
}

fn item_from_u32(id: u32) -> Option<ItemId> {
    match id {
        1 => Some(SCENE),
        2 => Some(CONSOLE),
        3 => Some(PREVIEW),
        _ => None,
    }
}

#[derive(Serialize)]
pub(super) struct Placement {
    pub(crate) id: u32,
    pub(crate) bounds: [f64; 4],
    pub(crate) layer: usize,
}

#[derive(Serialize)]
struct TabEntry {
    id: u32,
    bounds: [f64; 4],
    title: &'static str,
    selected: bool,
    pinned: bool,
    dirty: bool,
    closable: bool,
}

#[derive(Serialize)]
struct TabBar {
    bounds: [f64; 4],
    layer: usize,
    tabs: Vec<TabEntry>,
    overflow: Option<[f64; 4]>,
}

#[derive(Serialize)]
struct FloatingChrome {
    id: u32,
    bounds: [f64; 4],
    title_bounds: [f64; 4],
    title: &'static str,
    layer: usize,
    frontmost: bool,
}

#[derive(Serialize)]
struct Splitter {
    bounds: [f64; 4],
    vertical: bool,
}

#[derive(Serialize)]
struct GuideButton {
    zone: &'static str,
    bounds: [f64; 4],
    active: bool,
    enabled: bool,
}

#[derive(Serialize)]
struct DragPill {
    label: String,
    hint: &'static str,
    rejected: bool,
    x: f64,
    y: f64,
}

#[derive(Serialize)]
struct DragOverlay {
    preview: Option<[f64; 4]>,
    floating_preview: Option<[f64; 4]>,
    tab_gap: Option<[f64; 4]>,
    guides: Vec<GuideButton>,
    pill: Option<DragPill>,
}

#[derive(Serialize)]
struct PopupRow {
    id: u32,
    bounds: [f64; 4],
    title: &'static str,
    selected: bool,
    pinned: bool,
    dirty: bool,
    closable: bool,
}

#[derive(Serialize)]
struct OpenPopup {
    bounds: [f64; 4],
    rows: Vec<PopupRow>,
}

#[derive(Serialize)]
pub(super) struct ContextMenuRow {
    index: usize,
    label: String,
    enabled: bool,
    danger: bool,
    separator: bool,
}

#[derive(Serialize)]
pub(super) struct ContextMenuPayload {
    x: f64,
    y: f64,
    items: Vec<ContextMenuRow>,
}

#[derive(Serialize)]
pub(super) struct PointerEventResult {
    route: &'static str,
    repaint: bool,
    cursor: &'static str,
    context_menu: Option<ContextMenuPayload>,
}

#[derive(Serialize)]
pub(super) struct Layout {
    panes: Vec<Placement>,
    bars: Vec<TabBar>,
    floats: Vec<FloatingChrome>,
    splitters: Vec<Splitter>,
    overlay: Option<DragOverlay>,
    popup: Option<OpenPopup>,
    can_undo_layout: bool,
    can_redo_layout: bool,
    zoomed: bool,
}

struct StudioTabMeasurer {
    dirty: bool,
}

impl TabStripMeasurer for StudioTabMeasurer {
    fn tab_width(&mut self, member: &TabMemberInfo) -> f64 {
        let title = member
            .item
            .map(item_title)
            .or(member.layout_title.as_deref())
            .unwrap_or("Panel");
        (title.chars().count() as f64) * 7.8 + 18.0
    }

    fn slots(&self, key: TabKey) -> (f64, f64) {
        let dot = match key {
            TabKey::Item(item) if self.dirty && (item == SCENE || item == PREVIEW) => 6.0,
            _ => 0.0,
        };
        (0.0, dot)
    }
}

pub(super) struct Docking {
    dock: Dockspace,
    chrome: DockChromeState,
    input: DockInputController,
    workspace: WorkspaceManager,
    initial: DockLayout,
    bounds: LogicalRect,
    metrics: StaticMetrics,
    solved: Option<SolvedSurface>,
    splitters: Vec<SplitterId>,
    dirty: bool,
    last_pointer: LogicalPoint,
    last_modifiers: DragModifiers,
    active_menu: Vec<DockAction>,
}

impl Docking {
    pub(super) fn new() -> Result<Self, JsError> {
        let initial = DockLayout::new([DockSurface::new(
            SURFACE,
            DockRoot::new(ROOT, DockNode::central_tabs([SCENE, CONSOLE, PREVIEW])),
        )])
        .map_err(error)?;
        let policy = DockPolicy {
            allow_contained_floating: true,
            allow_multiview: false,
            close: ClosePolicy::Immediate,
            ..Default::default()
        };
        let config = LayoutConfig {
            tabs_chrome: ChromeInsets::header(36.0),
            ..LayoutConfig::docked()
        };
        let dock =
            Dockspace::from_layout_with_config(initial.clone(), policy, config).map_err(error)?;
        let mut workspace = WorkspaceManager::with_history_capacity(32);
        workspace.record_history(&dock);
        Ok(Self {
            dock,
            chrome: DockChromeState::new(),
            input: DockInputController::new(),
            workspace,
            initial,
            bounds: LogicalRect::new(0.0, 0.0, 1.0, 1.0).map_err(error)?,
            metrics: StaticMetrics::with_min_pane_size(
                LogicalSize::new(110.0, 94.0).map_err(error)?,
            ),
            solved: None,
            splitters: Vec::new(),
            dirty: false,
            last_pointer: LogicalPoint::new(0.0, 0.0).map_err(error)?,
            last_modifiers: DragModifiers::default(),
            active_menu: Vec::new(),
        })
    }

    pub(super) fn set_dirty(&mut self, dirty: bool) {
        self.dirty = dirty;
    }

    fn resolve_surface(&mut self, width: f64, height: f64) -> Result<SolvedSurface, JsError> {
        self.bounds = LogicalRect::new(0.0, 0.0, width.max(1.0), height.max(1.0)).map_err(error)?;
        let mut measurer = StudioTabMeasurer { dirty: self.dirty };
        let solved = self
            .chrome
            .solve_frame(
                &mut self.dock,
                SURFACE,
                self.bounds,
                DIRECTION,
                &self.metrics,
                &mut measurer,
            )
            .map_err(error)?;
        self.solved = Some(solved.clone());
        Ok(solved)
    }

    pub(super) fn solve(&mut self, width: f64, height: f64) -> Result<Layout, JsError> {
        let solved = self.resolve_surface(width, height)?;
        let layout = solved.layout();
        let layer = |root| {
            layout
                .contained
                .iter()
                .position(|frame| frame.root == root)
                .map_or(1, |index| 6 + 4 * index)
        };
        let panes = layout
            .all_panes()
            .map(|pane| Placement {
                id: pane.item.get() as u32,
                bounds: rect(pane.layout_bounds),
                layer: layer(pane.root),
            })
            .collect();
        let bars = layout
            .all_tabs()
            .filter_map(|tabs| {
                let header = tabs.header_bounds?;
                let strip = solved.strip(tabs.node)?;
                let tab_entries = strip
                    .tabs
                    .iter()
                    .filter_map(|entry| {
                        let member = tabs.members.get(entry.ordinal)?;
                        let item = member.item?;
                        Some(TabEntry {
                            id: item.get() as u32,
                            bounds: rect(entry.visible_bounds),
                            title: item_title(item),
                            selected: entry.selected,
                            pinned: member.pinned,
                            dirty: self.dirty && (item == SCENE || item == PREVIEW),
                            closable: self.dock.can_close_tab(tabs.node, member.key),
                        })
                    })
                    .collect();
                Some(TabBar {
                    bounds: rect(header),
                    layer: layer(tabs.root) + 1,
                    tabs: tab_entries,
                    overflow: strip.overflow_menu.map(rect),
                })
            })
            .collect();
        let floats = layout
            .contained
            .iter()
            .enumerate()
            .map(|(idx, floating)| {
                let title = match floating.title_target() {
                    Some(fret_dockspace::FloatingTitleTarget::Tab {
                        key: TabKey::Item(item),
                        ..
                    })
                    | Some(fret_dockspace::FloatingTitleTarget::Pane(item)) => item_title(item),
                    _ => "Floating panel",
                };
                FloatingChrome {
                    id: idx as u32,
                    bounds: rect(floating.outer_bounds),
                    title_bounds: rect(floating.title_bounds),
                    title,
                    layer: layer(floating.root) - 1,
                    frontmost: floating.is_frontmost,
                }
            })
            .collect();
        self.splitters.clear();
        let splitters = layout
            .all_splitters()
            .filter(|splitter| splitter.operable)
            .map(|splitter| {
                self.splitters.push(splitter.id);
                Splitter {
                    bounds: rect(splitter.hit_bounds),
                    vertical: splitter.axis == Axis::Horizontal,
                }
            })
            .collect();

        let overlay = layout.overlay.as_ref().map(|ov| {
            let tab_gap = ov.tab_gap.and_then(|gap| {
                solved
                    .strip(gap.tabs_node)?
                    .gap_bounds(gap.index, 3.0, 2.0)
                    .map(rect)
            });
            let guides = ov
                .guide_clusters
                .iter()
                .flat_map(|cluster| cluster.buttons.iter())
                .map(|btn| GuideButton {
                    zone: match btn.zone {
                        DropZone::Center => "center",
                        DropZone::Left => "left",
                        DropZone::Right => "right",
                        DropZone::Top => "top",
                        DropZone::Bottom => "bottom",
                    },
                    bounds: rect(btn.bounds),
                    active: btn.active && ov.drop_allowed,
                    enabled: btn.enabled,
                })
                .collect();
            let pill = self
                .input
                .drag_pill_overlay(
                    &self.dock,
                    &solved,
                    self.last_pointer,
                    self.last_modifiers,
                    DragPillOptions {
                        docking_with_shift: false,
                        supports_tear_off: false,
                    },
                    |item| item_title(item).to_owned(),
                )
                .map(|p| DragPill {
                    label: p.label,
                    hint: match p.hint {
                        Some(DragHintKind::ReleaseToFloat) => "Release to float",
                        Some(DragHintKind::HoldShiftToFloat) => "Shift to float",
                        Some(DragHintKind::HoldShiftToDock) => "Shift to dock",
                        Some(DragHintKind::ReleaseShiftToFloat) => "Release Shift to float",
                        Some(DragHintKind::AltToRedock) => "Alt to redock",
                        Some(DragHintKind::DropRejected) => "Blocked",
                        _ => "",
                    },
                    rejected: p.rejected,
                    x: p.position.x(),
                    y: p.position.y(),
                });
            DragOverlay {
                preview: ov
                    .drop_allowed
                    .then_some(ov.drop_preview)
                    .flatten()
                    .map(rect),
                floating_preview: ov
                    .drop_allowed
                    .then_some(ov.floating_preview)
                    .flatten()
                    .map(rect),
                tab_gap,
                guides,
                pill,
            }
        });

        let popup = solved.popup().map(|pop| OpenPopup {
            bounds: rect(pop.menu().bounds),
            rows: pop
                .menu()
                .rows
                .iter()
                .filter_map(|row| {
                    let bounds = row.visible_bounds?;
                    let member = pop.members().get(row.member_ordinal)?;
                    let item = member.item?;
                    Some(PopupRow {
                        id: item.get() as u32,
                        bounds: rect(bounds),
                        title: item_title(item),
                        selected: row.selected,
                        pinned: member.pinned,
                        dirty: self.dirty && (item == SCENE || item == PREVIEW),
                        closable: row.close_bounds().is_some(),
                    })
                })
                .collect(),
        });

        Ok(Layout {
            panes,
            bars,
            floats,
            splitters,
            overlay,
            popup,
            can_undo_layout: self.workspace.can_undo(),
            can_redo_layout: self.workspace.can_redo(),
            zoomed: self.dock.zoomed(SURFACE).is_some(),
        })
    }

    pub(super) fn pointer_down(
        &mut self,
        x: f64,
        y: f64,
        button: u8,
        time_ms: f64,
    ) -> Result<PointerEventResult, JsError> {
        let Some(surface) = self.solved.clone() else {
            return Ok(PointerEventResult {
                route: "blocked",
                repaint: false,
                cursor: "default",
                context_menu: None,
            });
        };
        let point = LogicalPoint::new(
            x.clamp(0.0, self.bounds.width()),
            y.clamp(0.0, self.bounds.height()),
        )
        .map_err(error)?;
        self.last_pointer = point;
        self.active_menu.clear();
        let ptr_btn = match button {
            0 => PointerButton::Primary,
            1 => PointerButton::Middle,
            2 => PointerButton::Secondary,
            _ => {
                return Ok(PointerEventResult {
                    route: "blocked",
                    repaint: false,
                    cursor: "default",
                    context_menu: None,
                });
            }
        };
        let press = DockPress::new(ptr_btn, SeatId::PRIMARY, duration_ms(time_ms));
        let (route, outcome) = self
            .input
            .pointer_down(
                &mut self.dock,
                &mut self.chrome,
                &surface,
                point,
                press,
                PointerClearance::Unobstructed,
                &self.metrics,
            )
            .map_err(error)?;
        let context_menu = outcome.context_menu.map(|(target, anchor)| {
            let sections = build_context_menu(
                &self.dock,
                &surface,
                target,
                MenuOptions::default(),
                &DefaultMenuHostPolicy,
            );
            let mut rows = Vec::new();
            for (s_idx, section) in sections.iter().enumerate() {
                let items = match section {
                    MenuSection::TabList(v)
                    | MenuSection::Layout(v)
                    | MenuSection::Window(v)
                    | MenuSection::Close(v) => v.as_slice(),
                    MenuSection::PanelCustom(_) => continue,
                };
                if items.is_empty() {
                    continue;
                }
                if s_idx > 0 && !rows.is_empty() {
                    rows.push(ContextMenuRow {
                        index: usize::MAX,
                        label: String::new(),
                        enabled: false,
                        danger: false,
                        separator: true,
                    });
                }
                for item in items {
                    let index = self.active_menu.len();
                    self.active_menu.push(item.action);
                    let label = match item.role {
                        MenuItemRole::SelectTab {
                            key: TabKey::Item(id),
                            ..
                        } => item_title(id).to_owned(),
                        other => default_menu_label(other).to_owned(),
                    };
                    let danger = matches!(
                        item.role,
                        MenuItemRole::Close
                            | MenuItemRole::CloseOtherTabs
                            | MenuItemRole::CloseTabsToRight
                            | MenuItemRole::CloseAllTabs
                    );
                    rows.push(ContextMenuRow {
                        index,
                        label,
                        enabled: item.enabled,
                        danger,
                        separator: false,
                    });
                }
            }
            ContextMenuPayload {
                x: anchor.x(),
                y: anchor.y(),
                items: rows,
            }
        });
        if outcome.repaint && !self.dock.has_active_gesture() {
            self.workspace.record_history(&self.dock);
        }
        Ok(PointerEventResult {
            route: match route {
                PointerRoute::Dock => "dock",
                PointerRoute::Pane { .. } => "pane",
                PointerRoute::Blocked => "blocked",
            },
            repaint: outcome.repaint || context_menu.is_some(),
            cursor: cursor_css(surface.cursor_at(point)),
            context_menu,
        })
    }

    pub(super) fn pointer_move(
        &mut self,
        x: f64,
        y: f64,
        shift: bool,
        alt: bool,
        time_ms: f64,
    ) -> Result<PointerEventResult, JsError> {
        let Some(surface) = self.solved.clone() else {
            return Ok(PointerEventResult {
                route: "blocked",
                repaint: false,
                cursor: "default",
                context_menu: None,
            });
        };
        let point = LogicalPoint::new(
            x.clamp(0.0, self.bounds.width()),
            y.clamp(0.0, self.bounds.height()),
        )
        .map_err(error)?;
        self.last_pointer = point;
        let modifiers = DragModifiers {
            suppress_docking: shift,
            preserve_group_as_layout_tab: alt,
        };
        self.last_modifiers = modifiers;
        if !self.input.has_active_gesture(&self.dock) {
            return Ok(PointerEventResult {
                route: "idle",
                repaint: false,
                cursor: cursor_css(surface.cursor_at(point)),
                context_menu: None,
            });
        }
        let press = DockPress::new(
            PointerButton::Primary,
            SeatId::PRIMARY,
            duration_ms(time_ms),
        );
        let outcome = self
            .input
            .pointer_move(
                &mut self.dock,
                &mut self.chrome,
                &surface,
                point,
                modifiers,
                press,
                &self.metrics,
            )
            .map_err(error)?;
        let cursor = if self.dock.is_dragging() {
            "grabbing"
        } else {
            cursor_css(surface.cursor_at(point))
        };
        Ok(PointerEventResult {
            route: "dock",
            repaint: outcome.repaint,
            cursor,
            context_menu: None,
        })
    }

    pub(super) fn pointer_up(
        &mut self,
        x: f64,
        y: f64,
        button: u8,
        time_ms: f64,
    ) -> Result<PointerEventResult, JsError> {
        let Some(surface) = self.solved.clone() else {
            return Ok(PointerEventResult {
                route: "blocked",
                repaint: false,
                cursor: "default",
                context_menu: None,
            });
        };
        let point = LogicalPoint::new(
            x.clamp(0.0, self.bounds.width()),
            y.clamp(0.0, self.bounds.height()),
        )
        .map_err(error)?;
        self.last_pointer = point;
        let ptr_btn = match button {
            0 => PointerButton::Primary,
            1 => PointerButton::Middle,
            2 => PointerButton::Secondary,
            _ => PointerButton::Primary,
        };
        let press = DockPress::new(ptr_btn, SeatId::PRIMARY, duration_ms(time_ms));
        let outcome = self
            .input
            .pointer_up(
                &mut self.dock,
                &mut self.chrome,
                &surface,
                point,
                press,
                &self.metrics,
            )
            .map_err(error)?;
        self.workspace.record_history(&self.dock);
        Ok(PointerEventResult {
            route: "dock",
            repaint: outcome.repaint,
            cursor: cursor_css(surface.cursor_at(point)),
            context_menu: None,
        })
    }

    pub(super) fn pointer_cancel(&mut self) -> bool {
        self.active_menu.clear();
        self.input.cancel(&mut self.dock, &mut self.chrome)
    }

    pub(super) fn menu_action(&mut self, index: usize) -> Result<bool, JsError> {
        let Some(&action) = self.active_menu.get(index) else {
            return Ok(false);
        };
        let Some(surface) = self.solved.clone() else {
            return Ok(false);
        };
        self.active_menu.clear();
        let dispatch = execute_dock_action(&mut self.dock, &mut self.chrome, &surface, action)
            .map_err(error)?;
        if dispatch.repaint {
            self.workspace.record_history(&self.dock);
        }
        Ok(dispatch.repaint)
    }

    pub(super) fn key_down(&mut self, key: &str, ctrl: bool, shift: bool) -> Result<bool, JsError> {
        let Some(surface) = self.solved.clone() else {
            return Ok(false);
        };
        let code = match key {
            "Escape" => KeyCode::Escape,
            "Tab" => KeyCode::Tab,
            "PageUp" => KeyCode::PageUp,
            "PageDown" => KeyCode::PageDown,
            "F6" => KeyCode::Function(6),
            "Enter" => KeyCode::Enter,
            " " => KeyCode::Space,
            "ArrowLeft" => KeyCode::Arrow(NavDirection::Left),
            "ArrowRight" => KeyCode::Arrow(NavDirection::Right),
            "ArrowUp" => KeyCode::Arrow(NavDirection::Up),
            "ArrowDown" => KeyCode::Arrow(NavDirection::Down),
            "Home" => KeyCode::Home,
            "End" => KeyCode::End,
            _ => return Ok(false),
        };
        let stroke = KeyStroke::logical(
            code,
            Modifiers {
                ctrl,
                shift,
                ..Modifiers::default()
            },
        );
        if let Some(outcome) = self
            .input
            .handle_tab_cycle_stroke(&mut self.dock, &mut self.chrome, &surface, None, &stroke)
            .map_err(error)?
        {
            return Ok(outcome.repaint);
        }
        if let Some(outcome) = self
            .input
            .handle_stroke(
                &mut self.dock,
                &mut self.chrome,
                &surface,
                SeatId::PRIMARY,
                &stroke,
            )
            .map_err(error)?
        {
            if !self.dock.has_active_gesture() {
                self.workspace.record_history(&self.dock);
            }
            return Ok(outcome.repaint);
        }
        Ok(false)
    }

    pub(super) fn layout_history(&mut self, redo: bool) -> Result<bool, JsError> {
        let changed = if redo {
            self.workspace.redo(&mut self.dock).map_err(error)?
        } else {
            self.workspace.undo(&mut self.dock).map_err(error)?
        };
        Ok(changed)
    }

    pub(super) fn command(&mut self, action: &str, item_id: u32) -> Result<(), JsError> {
        if action == "reset" {
            self.dock
                .reset_layout(self.initial.clone())
                .map_err(error)?;
            self.workspace.record_history(&self.dock);
            return Ok(());
        }
        let item = item_from_u32(item_id).ok_or_else(|| error("Unknown pane"))?;
        if action == "tabs" {
            self.dock
                .reset_layout(self.initial.clone())
                .map_err(error)?;
            self.dock.activate_item(item).map_err(error)?;
            self.workspace.record_history(&self.dock);
            return Ok(());
        }
        let location = self
            .dock
            .item_location(item)
            .ok_or_else(|| error("Pane is currently closed — click Reset layout to restore"))?;
        let source = DragSource::Tab {
            tabs: location.node,
            key: TabKey::Item(item),
        };
        match action {
            "select" => {
                self.dock.activate_item(item).map_err(error)?;
            }
            "split" => {
                let side = if self.bounds.width() >= 450.0 {
                    DockSide::Right
                } else {
                    DockSide::Bottom
                };
                self.dock
                    .dock_source_at_root_edge(source, ROOT, side)
                    .map_err(error)?;
            }
            "float" if location.root == ROOT => {
                let width = (self.bounds.width() * 0.62).clamp(160.0, 355.0);
                let height = (self.bounds.height() * 0.52).clamp(135.0, 235.0);
                let bounds = LogicalRect::new(
                    (self.bounds.width() - width - 12.0).max(0.0),
                    (self.bounds.height() - height - 12.0).max(0.0),
                    width,
                    height,
                )
                .map_err(error)?;
                self.dock
                    .float_source(source, SURFACE, bounds, Some(item_title(item).into()))
                    .map_err(error)?;
            }
            "float" => {}
            "zoom" => {
                let _ = self
                    .workspace
                    .toggle_maximize(&mut self.dock, SURFACE, item)
                    .map_err(error)?;
            }
            "pin" => {
                let pinned = self.dock.is_tab_pinned(location.node, TabKey::Item(item));
                self.dock
                    .set_tab_pinned(location.node, TabKey::Item(item), !pinned)
                    .map_err(error)?;
            }
            _ => return Err(error("Unknown dock command")),
        }
        self.workspace.record_history(&self.dock);
        Ok(())
    }

    pub(super) fn adjust(&mut self, index: usize, delta: f64) -> Result<(), JsError> {
        let id = *self
            .splitters
            .get(index)
            .ok_or_else(|| error("Divider is unavailable"))?;
        self.dock
            .adjust_splitter(
                SURFACE,
                id,
                SplitterAdjustment::Delta(delta),
                self.bounds,
                DIRECTION,
                &self.metrics,
            )
            .map_err(error)?;
        self.workspace.record_history(&self.dock);
        Ok(())
    }
}

fn duration_ms(ms: f64) -> Duration {
    if ms.is_finite() && ms >= 0.0 {
        Duration::from_secs_f64(ms / 1000.0)
    } else {
        Duration::ZERO
    }
}

fn cursor_css(icon: Option<fret_core::CursorIcon>) -> &'static str {
    use fret_core::CursorIcon;
    match icon {
        Some(CursorIcon::ColResize | CursorIcon::EwResize) => "col-resize",
        Some(CursorIcon::RowResize | CursorIcon::NsResize) => "row-resize",
        Some(CursorIcon::NwseResize) => "nwse-resize",
        Some(CursorIcon::NeswResize) => "nesw-resize",
        Some(CursorIcon::Move | CursorIcon::Grab) => "grab",
        Some(CursorIcon::Grabbing) => "grabbing",
        Some(CursorIcon::Pointer) => "pointer",
        _ => "default",
    }
}

fn rect(bounds: LogicalRect) -> [f64; 4] {
    [bounds.x(), bounds.y(), bounds.width(), bounds.height()]
}
