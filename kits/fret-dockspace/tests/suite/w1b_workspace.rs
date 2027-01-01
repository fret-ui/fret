use std::time::Duration;

use fret_core::{
    Direction,
    text::{TextLayoutCache, TextStyle},
};
use fret_dockspace::{
    DockChromeState, SolvedSurface, TabLabelMeasurer, TabSpringLoad, TabTextNodes,
    WorkspaceManager, activate_tab,
    dockspace::{
        Axis, DefaultMetrics, DockLayout, DockNode, DockPolicy, DockRoot, DockSurface, Dockspace,
        ItemId, LayoutDirection, LogicalRect, RootId, SurfaceId,
    },
};

const SURFACE: SurfaceId = SurfaceId::const_new::<1>();
const INSPECTOR: ItemId = ItemId::const_new::<1>();
const OUTLINER: ItemId = ItemId::const_new::<2>();
const VIEWPORT: ItemId = ItemId::const_new::<3>();
const TIMELINE: ItemId = ItemId::const_new::<4>();

fn make_studio_dock() -> Dockspace {
    let layout = DockLayout::new([DockSurface::new(
        SURFACE,
        DockRoot::new(
            RootId::const_new::<1>(),
            DockNode::split(
                Axis::Horizontal,
                [
                    (DockNode::tabs([INSPECTOR, OUTLINER]), 0.35),
                    (
                        DockNode::split(
                            Axis::Vertical,
                            [
                                (DockNode::pane(VIEWPORT), 0.7),
                                (DockNode::pane(TIMELINE), 0.3),
                            ],
                        )
                        .unwrap(),
                        0.65,
                    ),
                ],
            )
            .unwrap(),
        ),
    )])
    .unwrap();
    Dockspace::from_layout(layout, DockPolicy::default()).unwrap()
}

fn solve(dock: &Dockspace, chrome: &mut DockChromeState) -> SolvedSurface {
    let mut titles = TabTextNodes::new();
    let mut text = TextLayoutCache::new();
    let authored = TextStyle::default();
    let style = authored.resolve(Direction::Ltr, None, 13.0);
    let mut measurer = TabLabelMeasurer::new(&mut text, &mut titles, style, 1.0);
    chrome
        .solve(
            dock,
            SURFACE,
            LogicalRect::new(0.0, 0.0, 900.0, 600.0).unwrap(),
            LayoutDirection::Ltr,
            &DefaultMetrics,
            &mut measurer,
        )
        .unwrap()
}

#[test]
fn tab_spring_load_switches_unselected_tab_after_dwell_and_fires_once() {
    let layout = DockLayout::new([DockSurface::new(
        SURFACE,
        DockRoot::new(
            RootId::const_new::<1>(),
            DockNode::tabs([INSPECTOR, OUTLINER, VIEWPORT]),
        ),
    )])
    .unwrap();
    let mut dock = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
    let mut chrome = DockChromeState::new();
    let surface = solve(&dock, &mut chrome);

    let outliner_tab = surface
        .tabs()
        .iter()
        .find(|tab| tab.item() == Some(OUTLINER))
        .copied()
        .expect("outliner tab header solved");
    assert!(!outliner_tab.selected());
    let center = [
        outliner_tab.bounds().x + outliner_tab.bounds().width * 0.5,
        outliner_tab.bounds().y + outliner_tab.bounds().height * 0.5,
    ];

    let mut spring = TabSpringLoad::new(Duration::from_millis(400));
    assert_eq!(
        spring.update(&surface, false, Some(center), Duration::from_millis(500)),
        None
    );
    assert_eq!(
        spring.update(&surface, true, Some(center), Duration::from_millis(399)),
        None
    );
    assert_eq!(
        spring.update(&surface, true, Some(center), Duration::from_millis(1)),
        Some(OUTLINER)
    );
    assert_eq!(
        spring.update(&surface, true, Some(center), Duration::from_millis(400)),
        None
    );

    assert!(activate_tab(&mut dock, OUTLINER).unwrap());
    let updated = solve(&dock, &mut chrome);
    assert!(
        updated
            .tabs()
            .iter()
            .any(|tab| tab.item() == Some(OUTLINER) && tab.selected())
    );
    assert!(updated.placement(OUTLINER).is_some());
}

#[test]
fn workspace_manager_uses_native_zoom_and_switches_named_presets() {
    let mut dock = make_studio_dock();
    let mut chrome = DockChromeState::new();
    let mut workspace = WorkspaceManager::new();

    workspace.save_preset("Default", &dock);
    let initial = solve(&dock, &mut chrome);
    let viewport_before = initial.placement(VIEWPORT).expect("viewport visible");
    assert!(initial.placement(TIMELINE).is_some());
    assert!(initial.placement(INSPECTOR).is_some());

    // Maximize viewport via native ZoomTarget: expands to full surface without mutating item visibility.
    assert!(
        workspace
            .toggle_maximize(&mut dock, SURFACE, VIEWPORT)
            .unwrap()
            .is_some()
    );
    assert!(WorkspaceManager::is_maximized(&dock, SURFACE, VIEWPORT));
    let zoomed = solve(&dock, &mut chrome);
    let viewport_zoomed = zoomed.placement(VIEWPORT).expect("maximized viewport");
    assert!(viewport_zoomed.layout_bounds().width > viewport_before.layout_bounds().width);
    assert!(viewport_zoomed.layout_bounds().height > viewport_before.layout_bounds().height);
    assert!(zoomed.placement(TIMELINE).is_none());
    assert!(zoomed.placement(INSPECTOR).is_none());

    // Toggle maximize off restores split layout.
    assert_eq!(
        workspace
            .toggle_maximize(&mut dock, SURFACE, VIEWPORT)
            .unwrap(),
        None
    );
    assert!(!WorkspaceManager::is_maximized(&dock, SURFACE, VIEWPORT));
    let restored = solve(&dock, &mut chrome);
    assert!(restored.placement(TIMELINE).is_some());
    assert!(restored.placement(INSPECTOR).is_some());
    assert!(restored.placement(VIEWPORT).is_some());

    // Save a custom single-viewport preset and switch between presets via reset_layout.
    workspace.insert_preset(
        "FocusViewport",
        DockLayout::new([DockSurface::new(
            SURFACE,
            DockRoot::new(RootId::const_new::<1>(), DockNode::pane(VIEWPORT)),
        )])
        .unwrap(),
    );
    assert_eq!(
        workspace.preset_names().collect::<Vec<_>>(),
        vec!["Default", "FocusViewport"]
    );
    assert!(workspace.apply_preset("FocusViewport", &mut dock).unwrap());
    let focus_map = solve(&dock, &mut chrome);
    assert!(focus_map.placement(VIEWPORT).is_some());
    assert!(focus_map.placement(TIMELINE).is_none());

    assert!(workspace.apply_preset("Default", &mut dock).unwrap());
    let default_map = solve(&dock, &mut chrome);
    assert!(default_map.placement(VIEWPORT).is_some());
    assert!(default_map.placement(TIMELINE).is_some());
    assert!(default_map.placement(INSPECTOR).is_some());
}

#[test]
fn unavailable_zoom_does_not_reveal_or_activate_a_hidden_tab() {
    let layout = DockLayout::new([DockSurface::new(
        SURFACE,
        DockRoot::new(
            RootId::const_new::<1>(),
            DockNode::tabs([INSPECTOR, OUTLINER]),
        ),
    )])
    .unwrap();
    let mut dock = Dockspace::from_layout(
        layout,
        DockPolicy {
            allow_zoom: false,
            ..Default::default()
        },
    )
    .unwrap();
    dock.set_item_visibility(OUTLINER, false).unwrap();
    let _ = dock.drain_effects();
    assert!(!dock.item_location(OUTLINER).unwrap().visible);
    let mut manager = WorkspaceManager::new();
    assert!(
        manager
            .toggle_maximize(&mut dock, SURFACE, OUTLINER)
            .is_err()
    );
    assert!(!dock.item_location(OUTLINER).unwrap().visible);
    assert_eq!(dock.zoomed(SURFACE), None);
    assert!(dock.drain_effects().is_empty());
    let solved = solve(&dock, &mut DockChromeState::new());
    assert!(solved.placement(INSPECTOR).is_some());
    assert!(solved.placement(OUTLINER).is_none());
}

#[test]
fn toggle_maximize_rejects_cross_surface_or_unknown_surface_without_affecting_existing_zoom() {
    let surface_a = SURFACE;
    let surface_b = SurfaceId::const_new::<2>();
    let layout = DockLayout::new([
        DockSurface::new(
            surface_a,
            DockRoot::new(
                RootId::const_new::<1>(),
                DockNode::split(
                    Axis::Horizontal,
                    [
                        (DockNode::pane(INSPECTOR), 0.5),
                        (DockNode::pane(OUTLINER), 0.5),
                    ],
                )
                .unwrap(),
            ),
        ),
        DockSurface::new(
            surface_b,
            DockRoot::new(RootId::const_new::<2>(), DockNode::pane(VIEWPORT)),
        ),
    ])
    .unwrap();
    let mut dock = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
    let mut workspace = WorkspaceManager::new();

    assert_eq!(
        workspace
            .toggle_maximize(&mut dock, surface_a, VIEWPORT)
            .unwrap(),
        None
    );
    assert_eq!(dock.zoomed(surface_a), None);

    assert_eq!(
        workspace
            .toggle_maximize(&mut dock, SurfaceId::const_new::<99>(), INSPECTOR)
            .unwrap(),
        None
    );
    assert_eq!(dock.zoomed(surface_a), None);

    assert!(
        workspace
            .toggle_maximize(&mut dock, surface_a, INSPECTOR)
            .unwrap()
            .is_some()
    );
    assert!(WorkspaceManager::is_maximized(&dock, surface_a, INSPECTOR));

    // Invalid target on surface A must preserve the existing zoom on INSPECTOR.
    assert_eq!(
        workspace
            .toggle_maximize(&mut dock, surface_a, VIEWPORT)
            .unwrap(),
        None
    );
    assert!(WorkspaceManager::is_maximized(&dock, surface_a, INSPECTOR));
}

#[test]
fn tab_at_and_spring_load_respect_contained_floating_occlusion() {
    use fret_dockspace::dockspace::{FloatingId, FloatingSpec};

    let base_layout = DockLayout::new([DockSurface::new(
        SURFACE,
        DockRoot::new(
            RootId::const_new::<1>(),
            DockNode::tabs([INSPECTOR, OUTLINER, VIEWPORT]),
        ),
    )])
    .unwrap();
    let base_dock = Dockspace::from_layout(base_layout, DockPolicy::default()).unwrap();
    let mut chrome = DockChromeState::new();
    let base_surface = solve(&base_dock, &mut chrome);
    let outliner_tab = base_surface
        .tabs()
        .iter()
        .find(|tab| tab.item() == Some(OUTLINER))
        .copied()
        .expect("outliner tab header solved");
    let viewport_tab = base_surface
        .tabs()
        .iter()
        .find(|tab| tab.item() == Some(VIEWPORT))
        .copied()
        .expect("viewport tab header solved");

    // Place a contained floating window directly over the OUTLINER tab header, leaving VIEWPORT exposed.
    let cover = LogicalRect::new(
        f64::from(outliner_tab.bounds().x - 4.0).max(0.0),
        0.0,
        f64::from(outliner_tab.bounds().width + 8.0),
        160.0,
    )
    .unwrap();
    let occluded_layout = DockLayout::new([DockSurface::new(
        SURFACE,
        DockRoot::new(
            RootId::const_new::<1>(),
            DockNode::tabs([INSPECTOR, OUTLINER, VIEWPORT]),
        ),
    )
    .with_floating(FloatingSpec::new(
        FloatingId::const_new::<1>(),
        DockRoot::new(RootId::const_new::<2>(), DockNode::pane(TIMELINE)),
        cover,
    ))])
    .unwrap();
    let occluded_dock = Dockspace::from_layout(occluded_layout, DockPolicy::default()).unwrap();
    let surface = solve(&occluded_dock, &mut chrome);

    let occluded_point = [
        outliner_tab.bounds().x + outliner_tab.bounds().width * 0.5,
        outliner_tab.bounds().y + outliner_tab.bounds().height * 0.5,
    ];
    let exposed_point = [
        viewport_tab.bounds().x + viewport_tab.bounds().width * 0.5,
        viewport_tab.bounds().y + viewport_tab.bounds().height * 0.5,
    ];

    assert_eq!(
        surface.tab_at(occluded_point),
        None,
        "floating frame must occlude background tab headers"
    );
    let mut spring = TabSpringLoad::new(Duration::from_millis(200));
    assert_eq!(
        spring.update(
            &surface,
            true,
            Some(occluded_point),
            Duration::from_millis(500)
        ),
        None
    );
    assert_eq!(
        surface.tab_at(exposed_point).and_then(|tab| tab.item()),
        Some(VIEWPORT)
    );
    assert_eq!(
        spring.update(
            &surface,
            true,
            Some(exposed_point),
            Duration::from_millis(200)
        ),
        Some(VIEWPORT)
    );
}

#[test]
fn toggle_maximize_unzooms_when_surface_is_root_zoomed() {
    use fret_dockspace::dockspace::ZoomTarget;

    let mut dock = make_studio_dock();
    let mut workspace = WorkspaceManager::new();
    let root_id = RootId::const_new::<1>();
    dock.zoom(SURFACE, ZoomTarget::Root(root_id)).unwrap();
    assert!(WorkspaceManager::is_maximized(&dock, SURFACE, VIEWPORT));

    assert_eq!(
        workspace
            .toggle_maximize(&mut dock, SURFACE, VIEWPORT)
            .unwrap(),
        None
    );
    assert_eq!(dock.zoomed(SURFACE), None);
    assert!(!WorkspaceManager::is_maximized(&dock, SURFACE, VIEWPORT));
}

#[test]
fn p03_disabled_panels_round_trip_and_reclaim_exact_slot_once() {
    use fret_dockspace::{PanelDocument, PanelSlots, PanelState};
    let dock = make_studio_dock();
    let mut slots = PanelSlots::default();
    for (item, key) in [
        (INSPECTOR, "inspector"),
        (OUTLINER, "plugin-a"),
        (VIEWPORT, "viewport"),
        (TIMELINE, "plugin-b"),
    ] {
        let kind = if key.starts_with("plugin") {
            "plugin"
        } else {
            key
        };
        slots
            .register(
                item,
                key,
                PanelState::new(kind, 7, vec![0, 255, 128, 1]).unwrap(),
            )
            .unwrap();
    }
    assert!(slots.disable(OUTLINER));
    let snapshot = slots.snapshot(&dock).unwrap();
    let round_trip = |doc: &PanelDocument| {
        PanelDocument::from_archive(
            serde_json::from_slice(&serde_json::to_vec(&doc.clone().into_archive()).unwrap())
                .unwrap(),
        )
        .unwrap()
    };
    let (dock, slots) = round_trip(&snapshot)
        .restore(DockPolicy::default(), |kind| kind != "plugin")
        .unwrap();
    let item = slots.item(&"plugin-a".into()).unwrap();
    assert_eq!(
        slots.placeholder_title(item).as_deref(),
        Some("plugin (Unavailable)")
    );
    assert!(dock.item_location(item).is_some());
    let saved = slots.snapshot(&dock).unwrap();
    assert_eq!(snapshot, saved);
    let (mut dock, mut slots) = round_trip(&saved)
        .restore(DockPolicy::default(), |_| false)
        .unwrap();
    let item = slots.item(&"plugin-a".into()).unwrap();
    let before = dock.item_location(item).unwrap();
    assert!(slots.reclaim(item, "other").is_none());
    let state = slots.reclaim(item, "plugin").unwrap();
    assert_eq!(
        (state.state_version(), state.opaque_state()),
        (7, &[0, 255, 128, 1][..])
    );
    assert!(slots.reclaim(item, "plugin").is_none());
    assert!(slots.placeholder_title(item).is_none());
    assert_eq!(dock.item_location(item).unwrap(), before);
    let other = slots.item(&"plugin-b".into()).unwrap();
    assert!(slots.discard(&mut dock, other).unwrap());
    let (_, mut restored) = round_trip(&slots.snapshot(&dock).unwrap())
        .restore(DockPolicy::default(), |_| true)
        .unwrap();
    assert!(restored.item(&"plugin-b".into()).is_none());
    let item = restored.item(&"plugin-a".into()).unwrap();
    assert!(restored.reclaim(item, "plugin").is_some());
}

fn panel_fixture() -> (Dockspace, fret_dockspace::PanelSlots) {
    use fret_dockspace::{PanelSlots, PanelState};
    let mut slots = PanelSlots::default();
    slots.set_app_version(Some(42));
    for (item, key) in [
        (INSPECTOR, "a"),
        (OUTLINER, "b"),
        (VIEWPORT, "c"),
        (TIMELINE, "d"),
    ] {
        slots
            .register(item, key, PanelState::new("plugin", 3, vec![1, 2]).unwrap())
            .unwrap();
    }
    (make_studio_dock(), slots)
}

#[test]
fn archives_reject_duplicate_empty_missing_and_orphan_records() {
    use fret_dockspace::{PanelArchive, PanelArchiveError as Error, PanelArchiveLimits};
    let (dock, slots) = panel_fixture();
    let archive = slots.snapshot(&dock).unwrap().into_archive();
    let layout = serde_json::to_string(archive.layout()).unwrap();
    let decode = |map: &str, version: &str| {
        let json = format!("[{layout},{map}{version}]");
        PanelArchive::decode(
            &mut serde_json::Deserializer::from_str(&json),
            PanelArchiveLimits::default(),
        )
    };
    assert_eq!(
        decode(r#"{"a":["p",1,[]],"a":["q",2,[]]}"#, ",1").unwrap_err(),
        Error::Duplicate("a".into())
    );
    assert_eq!(
        decode(r#"{"a":["p",1,[]]}"#, "").unwrap_err(),
        Error::Missing("b".into())
    );
    assert_eq!(
        decode(r#"{"z":["p",1,[]]}"#, ",1").unwrap_err(),
        Error::Orphan("z".into())
    );
    assert_eq!(
        decode(r#"{"a":["",1,[]]}"#, ",1").unwrap_err(),
        Error::EmptyKind
    );
    assert_eq!(
        decode(r#"{" ":["p",1,[]]}"#, ",1").unwrap_err(),
        Error::EmptyId
    );
    assert_eq!(decode("{}", ",1").unwrap_err(), Error::Missing("a".into()));
    assert_eq!(decode("{}", ",99").unwrap_err(), Error::Version(99));
    assert_eq!(decode("{}", "").unwrap().version(), 1);
}

#[test]
fn panel_limits_only_tighten_across_decode_import_and_registration() {
    use fret_dockspace::{
        PanelArchive, PanelArchiveError as Error, PanelArchiveLimits, PanelDocument, PanelSlots,
        PanelState,
    };
    let (dock, slots) = panel_fixture();
    let archive = slots.snapshot(&dock).unwrap().into_archive();
    let json = serde_json::to_string(&archive).unwrap();
    let mut exact = PanelArchiveLimits::default();
    exact.max_panels = 4;
    exact.max_payload_bytes = 2;
    exact.max_total_bytes = 8;
    let decode =
        |limits| PanelArchive::decode(&mut serde_json::Deserializer::from_str(&json), limits);
    assert!(decode(exact).is_ok());
    for (limit, error) in [
        (0, Error::PanelCount),
        (1, Error::Payload),
        (2, Error::Total),
    ] {
        let mut tighter = exact;
        match limit {
            0 => tighter.max_panels -= 1,
            1 => tighter.max_payload_bytes -= 1,
            _ => tighter.max_total_bytes -= 1,
        }
        assert_eq!(exact.tighten(tighter), tighter);
        assert_eq!(tighter.tighten(exact), tighter);
        assert_eq!(tighter.tighten(tighter), tighter);
        assert_eq!(decode(tighter).unwrap_err(), error);
        assert_eq!(
            PanelDocument::import(archive.clone(), tighter).unwrap_err(),
            error
        );
    }
    assert_eq!(
        PanelState::with_limits("p", 1, vec![0; 3], exact).unwrap_err(),
        Error::Payload
    );
    let mut slots = PanelSlots::with_limits(exact);
    let state = PanelState::new("p", 0, vec![0; 3]).unwrap();
    assert_eq!(
        slots.register(INSPECTOR, "a", state).unwrap_err(),
        Error::Payload
    );
    assert_eq!(slots.item(&"a".into()), None);
}

#[test]
fn native_close_can_be_discarded_twice_and_rebound() {
    use fret_dockspace::PanelState;
    let (mut dock, mut slots) = panel_fixture();
    slots.disable(OUTLINER);
    assert!(dock.remove_item(OUTLINER).unwrap());
    assert!(slots.discard(&mut dock, OUTLINER).unwrap());
    assert!(!slots.discard(&mut dock, OUTLINER).unwrap());
    assert!(slots.placeholder_title(OUTLINER).is_none());
    assert!(slots.state(OUTLINER).is_none());
    assert!(slots.item(&"b".into()).is_none());
    slots
        .register(OUTLINER, "new", PanelState::new("p", 1, vec![]).unwrap())
        .unwrap();
    assert!(slots.reclaim(OUTLINER, "p").is_none());
}

#[test]
fn moved_placeholder_keeps_policy_version_and_shared_payload() {
    use fret_dockspace::dockspace::{ItemPolicyRule, TabKey};
    let (mut dock, mut slots) = panel_fixture();
    slots.disable(OUTLINER);
    let original = slots.state(OUTLINER).unwrap().opaque_state().as_ptr();
    let tabs = dock.item_location(OUTLINER).unwrap().node;
    assert!(dock.reorder_tab(tabs, TabKey::Item(OUTLINER), 0).unwrap());
    let snapshot = slots.snapshot(&dock).unwrap();
    let (dock, slots) = snapshot
        .restore_with_policy(
            |keys| {
                DockPolicy::default().with_item_rule(
                    keys.id_of(&"b".into()).unwrap(),
                    ItemPolicyRule::default().with_floatable(false),
                )
            },
            |_| false,
        )
        .unwrap();
    let b = slots.item(&"b".into()).unwrap();
    assert_eq!(dock.item_location(b).unwrap().tab_index, Some(0));
    assert!(!dock.policy().can_float_item(b));
    assert!(
        dock.policy()
            .can_float_item(slots.item(&"a".into()).unwrap())
    );
    assert_eq!(slots.state(b).unwrap().opaque_state().as_ptr(), original);
    assert_eq!(
        slots
            .snapshot(&dock)
            .unwrap()
            .into_archive()
            .layout()
            .app_version,
        Some(42)
    );
}

#[test]
fn restored_panels_install_claim_and_retire_in_place() {
    use fret_dockspace::{PanelRegistry, PanelState};
    let (dock, slots) = panel_fixture();
    let archive = slots.snapshot(&dock).unwrap();
    let (mut dock, slots) = archive
        .clone()
        .restore(DockPolicy::default(), |_| false)
        .unwrap();
    let item = slots.item(&"b".into()).unwrap();
    let position = dock.item_location(item).unwrap();
    let mut registry = PanelRegistry::<String>::new(slots);
    let build = |key: &fret_dockspace::dockspace::ExternalKey, state: &PanelState| {
        assert_eq!(state.opaque_state(), &[1, 2]);
        Ok::<_, ()>(key.as_str().to_owned())
    };
    assert!(registry.register_kind("plugin", 2).unwrap());
    let prepared = registry
        .prepare(item, |_, _| -> Result<_, ()> { panic!("future version") })
        .unwrap()
        .unwrap();
    assert!(prepared.is_placeholder());
    prepared.install();
    assert!(registry.is_placeholder(item));
    assert_eq!(registry.archive_revision(), 1);
    assert!(registry.prepare(item, build).unwrap().is_none());
    assert!(!registry.claim(item, "plugin", build).unwrap());
    assert!(registry.register_kind("plugin", 3).unwrap());
    assert!(!registry.register_kind("plugin", 2).unwrap());
    assert!(!registry.claim(item, "other", build).unwrap());
    assert!(registry.claim(item, "plugin", |_, _| Err(())).is_err());
    assert_eq!(registry.slots().snapshot(&dock).unwrap(), archive);
    assert_eq!(registry.archive_revision(), 1);
    assert!(registry.claim(item, "plugin", build).unwrap());
    assert!(!registry.claim(item, "plugin", build).unwrap());
    assert_eq!(registry.binding(item).map(String::as_str), Some("b"));
    assert_eq!(registry.slots().placeholder_title(item), None);
    assert_eq!(dock.item_location(item).unwrap(), position);
    assert_eq!(registry.archive_revision(), 2);
    let updated = PanelState::new("plugin", 3, vec![9]).unwrap();
    assert!(registry.save(item, updated.clone()).unwrap());
    assert!(!registry.save(item, updated).unwrap());
    assert_eq!(registry.archive_revision(), 3);
    assert!(registry.retire(&mut dock, item).unwrap());
    assert!(!registry.retire(&mut dock, item).unwrap());
    assert_eq!(registry.archive_revision(), 4);
    assert!(registry.binding(item).is_none());
    assert!(registry.slots().item(&"b".into()).is_none());
    assert!(dock.item_location(item).is_none());
}

#[test]
fn panel_registration_cancellation_and_budget_failures_are_atomic() {
    use fret_dockspace::{
        PanelArchiveError, PanelArchiveLimits, PanelRegistry, PanelSlots, PanelState,
    };
    let mut limits = PanelArchiveLimits::default();
    limits.max_payload_bytes = 2;
    let mut registry = PanelRegistry::<u32>::new(PanelSlots::with_limits(limits));
    let state = PanelState::new("plugin", 1, vec![7]).unwrap();
    assert!(registry.register_kind(" ", 1).is_err());
    assert!(registry.register(INSPECTOR, " ", state.clone()).is_err());
    registry.register(INSPECTOR, "a", state.clone()).unwrap();
    assert!(registry.register(OUTLINER, "a", state.clone()).is_err());
    assert!(registry.register(INSPECTOR, "b", state.clone()).is_err());
    assert!(
        registry
            .prepare(INSPECTOR, |_, _| Ok::<_, ()>(1))
            .unwrap()
            .unwrap()
            .is_placeholder()
    );
    assert!(registry.register_kind("plugin", 1).unwrap());
    assert!(registry.prepare(INSPECTOR, |_, _| Err(())).is_err());
    assert_eq!(registry.archive_revision(), 1);
    registry
        .prepare(INSPECTOR, |_, _| Ok::<_, ()>(7))
        .unwrap()
        .unwrap()
        .install();
    assert_eq!(registry.binding(INSPECTOR), Some(&7));
    assert_eq!(
        registry.save(INSPECTOR, PanelState::new("plugin", 1, vec![0; 3]).unwrap()),
        Err(PanelArchiveError::Payload)
    );
    assert!(
        !registry
            .save(INSPECTOR, PanelState::new("other", 1, vec![]).unwrap())
            .unwrap()
    );
    assert_eq!(registry.slots().state(INSPECTOR), Some(&state));
    assert_eq!(registry.archive_revision(), 2);
}

#[test]
fn pins_partition_the_strip_survive_v4_and_block_only_interactive_close() {
    use fret_dockspace::{
        DockTabBarAction, DockTabBarProjection, DockTabBarTab,
        dockspace::{CloseOutcome, DockDocument, ItemKeyMap, TabKey},
    };
    let mut dock = Dockspace::from_layout(
        DockLayout::single(DockNode::central_tabs([INSPECTOR, OUTLINER, VIEWPORT])),
        DockPolicy::default(),
    )
    .unwrap();
    let group = dock.item_location(INSPECTOR).unwrap().node;
    let key = TabKey::Item(VIEWPORT);
    let mut keys = ItemKeyMap::new();
    for (item, name) in [
        (INSPECTOR, "inspect"),
        (OUTLINER, "outline"),
        (VIEWPORT, "view"),
    ] {
        keys.bind(item, name).unwrap();
    }
    assert!(
        !dock
            .save_document(&keys, None)
            .unwrap()
            .to_json()
            .unwrap()
            .contains("pinned_count")
    );
    WorkspaceManager::pin_tab(&mut dock, group, key).unwrap();
    WorkspaceManager::set_tab_pinned(&mut dock, group, TabKey::Item(OUTLINER), true).unwrap();
    assert_eq!(dock.pinned_tab_count(group), 2);
    assert_eq!(dock.selected_tab(group), Some(TabKey::Item(INSPECTOR)));
    let caps = WorkspaceManager::tab_capabilities(&dock, group, key).unwrap();
    assert!(caps.pinned && caps.can_unpin && !caps.can_pin && !caps.can_close);
    assert!(!dock.can_close_tab(group, key));
    let mut chrome = DockChromeState::new();
    let frame = solve(&dock, &mut chrome);
    let strip = frame.strip(group).unwrap();
    assert_eq!(
        strip
            .tabs
            .iter()
            .map(|t| (t.key, t.pinned))
            .collect::<Vec<_>>(),
        [
            (key, true),
            (TabKey::Item(OUTLINER), true),
            (TabKey::Item(INSPECTOR), false)
        ]
    );
    assert!(strip.tabs[0].trailing_slot_bounds().is_none());
    chrome.open_popup(group, strip.tabs[0].full_bounds);
    let popup = solve(&dock, &mut chrome);
    let row = &popup.popup().unwrap().menu().rows[0];
    assert!(row.pinned && row.close_bounds().is_none());
    let bar = DockTabBarProjection::from_group(&dock, group, true, |member| {
        DockTabBarTab::new(member.item.unwrap().get().into(), "pane").with_dirty(true)
    })
    .unwrap();
    let id = VIEWPORT.get().into();
    assert_eq!(bar.is_tab_pinned(&id), Some(true));
    assert_eq!(
        bar.apply_confirmed_close(&mut dock, &id).unwrap(),
        DockTabBarAction::Ignored
    );
    let doc = dock.save_document(&keys, None).unwrap();
    assert_eq!(doc.schema_version, 4);
    let json = doc.to_json().unwrap();
    WorkspaceManager::unpin_tab(&mut dock, group, key).unwrap();
    assert!(!WorkspaceManager::is_tab_pinned(&dock, group, key));
    assert!(dock.can_close_tab(group, key));
    let updated = solve(&dock, &mut chrome);
    let unpinned = updated
        .strip(group)
        .unwrap()
        .tabs
        .iter()
        .find(|t| t.key == key)
        .unwrap();
    assert!(!unpinned.pinned && unpinned.closable);
    assert!(frame.strip(group).unwrap().tabs[0].pinned);
    dock.load_document(DockDocument::from_json(&json).unwrap(), &mut keys, |_| true)
        .unwrap();
    let restored = dock.item_location(VIEWPORT).unwrap().node;
    assert_eq!(dock.pinned_tab_count(restored), 2);
    assert!(WorkspaceManager::is_tab_pinned(&dock, restored, key));
    assert!(!frame.matches_geometry(&dock));
    assert!(solve(&dock, &mut chrome).popup().is_none());
    assert!(dock.request_interactive_close(key.close_scope()).is_err());
    dock.can_close_for_shutdown(key.close_scope()).unwrap();
    assert!(matches!(
        dock.request_close(key.close_scope()).unwrap(),
        CloseOutcome::Closed { .. }
    ));
    assert!(dock.remove_item(OUTLINER).unwrap());
    assert!(dock.item_location(VIEWPORT).is_none());
}

#[test]
fn zoom_uses_the_requested_tabs_policy_and_preserves_selection_on_rejection() {
    use fret_dockspace::dockspace::{ItemPolicyRule, TabKey, ZoomTarget};
    let mut dock = make_studio_dock();
    let group = dock.item_location(OUTLINER).unwrap().node;
    let mut manager = WorkspaceManager::new();
    dock.policy_mut()
        .item_rules
        .insert(OUTLINER, ItemPolicyRule::default().with_zoomable(false));
    assert!(
        dock.can_zoom_tab(SURFACE, group, TabKey::Item(OUTLINER))
            .is_err()
    );
    assert!(
        manager
            .toggle_maximize(&mut dock, SURFACE, OUTLINER)
            .is_err()
    );
    assert_eq!(dock.selected_tab(group), Some(TabKey::Item(INSPECTOR)));
    assert_eq!(dock.zoomed(SURFACE), None);
    dock.policy_mut().item_rules.clear();
    dock.policy_mut()
        .item_rules
        .insert(INSPECTOR, ItemPolicyRule::default().with_zoomable(false));
    assert!(
        dock.can_zoom_tab(SURFACE, group, TabKey::Item(OUTLINER))
            .is_ok()
    );
    assert_eq!(
        manager
            .toggle_maximize(&mut dock, SURFACE, OUTLINER)
            .unwrap(),
        Some(ZoomTarget::Node(group))
    );
    assert_eq!(dock.selected_tab(group), Some(TabKey::Item(OUTLINER)));
}

#[test]
fn frame_reuses_released_layout_and_replays_contextual_pane_sizing() {
    use fret_dockspace::dockspace::{
        LayoutMetrics, LogicalSize, MotionFrame, MotionPreference, MotionSettings, PaneSizing,
        PaneSizingQuery,
    };
    struct Contextual(PaneSizing);
    impl LayoutMetrics for Contextual {
        fn pane_sizing_for(&self, _: PaneSizingQuery) -> PaneSizing {
            self.0
        }
    }
    let mut dock = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([INSPECTOR])),
        DockPolicy::default(),
    )
    .unwrap();
    let mut chrome = DockChromeState::new();
    let mut titles = TabTextNodes::new();
    let mut text = TextLayoutCache::new();
    let style = TextStyle::default();
    let mut measurer = TabLabelMeasurer::new(
        &mut text,
        &mut titles,
        style.resolve(Direction::Ltr, None, 13.),
        1.,
    );
    let metrics = Contextual(PaneSizing::from_minimum(
        LogicalSize::new(320., 200.).unwrap(),
    ));
    let bounds = LogicalRect::new(0., 0., 180., 100.).unwrap();
    let frame = chrome
        .solve_frame(
            &mut dock,
            SURFACE,
            bounds,
            LayoutDirection::Ltr,
            &metrics,
            &mut measurer,
        )
        .unwrap();
    let pane = frame.layout().all_panes().next().unwrap();
    assert_eq!(pane.sizing, metrics.0);
    assert!(pane.overflowed);
    assert_eq!(frame.pane_metrics().pane_sizing(INSPECTOR), pane.sizing);
    let storage = frame.layout().main.as_ref().unwrap().panes.as_ptr();
    let wide = LogicalRect::new(0., 0., 640., 480.).unwrap();
    let other = chrome
        .solve(
            &dock,
            SURFACE,
            wide,
            LayoutDirection::Ltr,
            &metrics,
            &mut measurer,
        )
        .unwrap();
    assert_eq!(frame.layout().bounds, bounds);
    drop(frame);
    let motion = MotionFrame {
        now: Duration::from_millis(16),
        settings: MotionSettings::default(),
        preference: MotionPreference::Reduced,
    };
    let next = chrome
        .solve_frame_animated(
            &mut dock,
            SURFACE,
            wide,
            LayoutDirection::Ltr,
            &metrics,
            motion,
            &mut measurer,
        )
        .unwrap();
    assert_eq!(next.layout().main.as_ref().unwrap().panes.as_ptr(), storage);
    assert!(!next.motion_enabled());
    assert!(!next.layout().motion_active);
    assert!(!next.layout().all_panes().next().unwrap().overflowed);
    assert_eq!(other.layout().bounds, wide);
}
