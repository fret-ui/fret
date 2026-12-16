use super::super::{get_str, panels, plugins};
use fret_core::UiValue;
use fret_inspector::DocumentId;

#[test]
fn t04_single_leaf_is_one_projection_and_one_validation_with_live_draft() -> Result<()> {
    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    let tree = &editor.app.workspace.hierarchy;
    assert_eq!(tree.view().visible_keys().len(), 10_000);
    let panel = tree.panel;
    assert!(scene.tree.set_scroll_offset(panel, [0., 80.]));
    editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
    let label = editor
        .app
        .workspace
        .hierarchy
        .row_part(&RowKey::Uint(7), "label")
        .unwrap();
    click(&mut editor, SCENE, &mut scene, label)?;
    key(
        &mut editor,
        SCENE,
        &mut scene,
        KeyCode::Function(2),
        Modifiers::default(),
    )?;
    editor.dispatch(SCENE, &mut scene, InputEvent::TextCommit("pending".into()))?;
    let input = scene.tree.focused().ok_or("Missing rename input")?;
    let draft = scene.tree.text_edit(input).unwrap().draft().to_owned();
    assert!(draft.contains("pending"));
    let selection = editor.app.workspace.selected.clone();
    assert_eq!(selection, [TargetId(7)]);
    let scroll = scene.tree.scroll_offset(panel);
    assert!(scroll[1] > 0.);
    let anchor = editor.app.workspace.hierarchy.row(6).unwrap();
    let bounds = scene.tree.visual_bounds(anchor).unwrap();
    assert!(
        editor
            .app
            .workspace
            .document
            .rename(9, "Independent leaf")?
    );
    editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
    let workspace = &editor.app.workspace;
    let stats = workspace.hierarchy.last_delta;
    assert_eq!(stats.projected(), 1);
    assert_eq!(stats.slot_validations(), 1);
    assert_eq!(stats.reindexed(), 0);
    assert_eq!(stats.sibling_visits(), 0);
    assert_eq!(
        workspace
            .hierarchy
            .view()
            .row(&RowKey::Uint(9).focus_key())
            .unwrap()
            .label,
        "Independent leaf"
    );
    assert_eq!(workspace.selected, selection);
    assert_eq!(scene.tree.scroll_offset(panel), scroll);
    assert_eq!(scene.tree.visual_bounds(anchor), Some(bounds));
    assert_eq!(scene.tree.focused(), Some(input));
    assert_eq!(scene.tree.text_edit(input).unwrap().draft(), draft);
    Ok(())
}

#[test]
fn t05_batch_links_flags_and_history_replay_preserve_tree_order() -> Result<()> {
    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    let workspace = &mut editor.app.workspace;
    let document = &mut workspace.document;
    let id = document.create(Some(0), 1, "Lens")?;
    assert!(document.reparent(&[3, 6, 9], 1, model::Destination::Inside)?);
    assert!(document.toggle_lock(id)?);
    assert!(document.toggle_visibility(4)?);
    assert!(document.next_layer(4)?.is_some());
    assert!(document.delete(&[5])?);
    workspace.sync_document(&mut scene)?;
    let view = workspace.hierarchy.view();
    assert!(view.row_flags(&RowKey::Uint(id as u64)).unwrap().locked);
    assert!(view.row(&RowKey::Uint(5).focus_key()).is_none());
    for child in [3, 6, 9] {
        assert_eq!(
            view.row(&RowKey::Uint(child).focus_key()).unwrap().parent,
            Some(RowKey::Uint(1).focus_key())
        );
    }
    for _ in 0..6 {
        assert!(
            workspace
                .document
                .replay(super::super::HistoryDirection::Undo)?
        );
    }
    workspace.sync_document(&mut scene)?;
    assert!(
        workspace
            .hierarchy
            .view()
            .visible_typed_keys()
            .cloned()
            .eq((0..10_000).map(RowKey::Uint))
    );
    Ok(())
}

#[test]
fn p01_pinned_and_following_inspectors_route_real_edits_history_and_saves() -> Result<()> {
    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    let mut surfaces = editor.open_panels(&mut scene, None)?;
    let [a, b] = [DocumentId(1), DocumentId(2)];
    let [pinned, active] =
        [panels::PINNED, panels::ACTIVE].map(|key| editor.app.workspace.panels.id(key).unwrap());
    assert_ne!(active, pinned);
    assert_eq!(
        get_str(&surfaces[&active].store, "editor.panel_caption"),
        Some("Active: Observatory")
    );
    palette(&mut editor, &mut scene, "Switch document")?;
    for (id, caption) in [
        (pinned, "Pinned: Observatory"),
        (active, "Active: Orbital Rig"),
    ] {
        let ui = surfaces.get_mut(&id).unwrap();
        editor.frame(id, ui, [452, 840], Duration::ZERO)?;
        assert_eq!(get_str(&ui.store, "editor.panel_caption"), Some(caption));
        let checkbox = field(ui, "Visible", "boolean-field")?;
        let trigger = ui.tree.children(checkbox)[0];
        click(&mut editor, id, ui, trigger)?;
        let docs = &editor.app.workspace.document;
        assert!(!docs.get(a).unwrap().targets.objects[0].visible);
        assert_eq!(
            docs.get(b).unwrap().targets.objects[0].visible,
            id == pinned
        );
        assert_eq!(docs.get(a).unwrap().history.undo_len(), 1);
        assert_eq!(
            docs.get(b).unwrap().history.undo_len(),
            usize::from(id == active)
        );
    }
    let docs = &mut editor.app.workspace.document;
    let ta = docs.get_mut(a).unwrap().history.begin_save().unwrap();
    let tb = docs.get_mut(b).unwrap().history.begin_save().unwrap();
    assert_ne!(ta, tb);
    docs.get_mut(a).unwrap().history.finish_save(tb, true);
    assert!(docs.get(a).unwrap().history.is_dirty());
    docs.get_mut(a).unwrap().history.finish_save(ta, true);
    assert!(!docs.get(a).unwrap().history.is_dirty());
    assert!(docs.get(b).unwrap().history.is_dirty());
    key(
        &mut editor,
        pinned,
        surfaces.get_mut(&pinned).unwrap(),
        KeyCode::Character("z".into()),
        primary(),
    )?;
    let docs = &editor.app.workspace.document;
    assert!(docs.get(a).unwrap().targets.objects[0].visible);
    assert!(!docs.get(b).unwrap().targets.objects[0].visible);
    assert_eq!(docs.get(a).unwrap().history.redo_len(), 1);
    assert_eq!(docs.get(b).unwrap().history.redo_len(), 0);
    editor.app.workspace.activate(&mut scene, a)?;
    editor.frame(
        active,
        surfaces.get_mut(&active).unwrap(),
        [452, 840],
        Duration::ZERO,
    )?;
    assert_eq!(
        get_str(&surfaces[&active].store, "editor.panel_caption"),
        Some("Active: Observatory")
    );
    Ok(())
}

fn command_row<'a>(
    scene: &'a HostedSurface,
    label: &str,
) -> Option<&'a std::collections::BTreeMap<fret_data::reflect::SmolStr, UiValue>> {
    let rows = scene
        .store
        .get(scene.store.find_path("editor.palette_commands")?)?
        .as_list()?;
    rows.iter()
        .filter_map(UiValue::as_object)
        .find(|row| row["label"].as_str() == Some(label))
}

#[test]
fn p04_live_palette_tracks_focus_document_and_plugin_removal() -> Result<()> {
    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    plugins::register(&mut editor.app.workspace.panels)?;
    let _surfaces = editor.open_panels(&mut scene, None)?;
    let plugin = editor
        .app
        .workspace
        .panels
        .id(plugins::asset_dependencies::KEY)
        .unwrap();
    open_palette(&mut editor, &mut scene)?;
    editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(160))?;
    editor.dispatch(SCENE, &mut scene, InputEvent::TextCommit("o".into()))?;
    key(
        &mut editor,
        SCENE,
        &mut scene,
        KeyCode::Arrow(NavDirection::Down),
        Default::default(),
    )?;
    let control = scene
        .controls
        .control(super::super::palette::control(&scene).unwrap().node())
        .unwrap();
    let cursor = |ui: &HostedSurface| {
        ui.controls
            .collection(control)
            .unwrap()
            .highlighted_row_key()
            .cloned()
    };
    let initial = cursor(&scene).ok_or("Missing palette cursor")?;
    let label = "Assets · Missing only";
    for focus in [
        panels::Focus::Outliner,
        panels::Focus::Viewport,
        panels::Focus::Inspector(panels::DocumentBinding::Pinned(DocumentId(1))),
        panels::Focus::Inspector(panels::DocumentBinding::FollowActive),
        panels::Focus::Panel(plugin),
    ] {
        editor.app.workspace.focus(focus);
        editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
        let inspector = command_row(&scene, "Toggle inspected visibility").unwrap();
        assert_eq!(
            inspector["disabled"].as_bool(),
            Some(!matches!(focus, panels::Focus::Inspector(_)))
        );
        let row = command_row(&scene, label).ok_or("Missing plugin command")?;
        let disabled = focus != panels::Focus::Panel(plugin);
        assert_eq!(row["disabled"].as_bool(), Some(disabled));
        assert_eq!(
            row["reason"].as_str(),
            disabled.then_some("Focus Asset dependencies")
        );
        assert_eq!(row["category"].as_str(), Some("Assets"));
        assert!(row["shortcut"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(get_str(&scene.store, "editor.palette_query"), Some("o"));
        assert_eq!(cursor(&scene).as_ref(), Some(&initial));
    }
    editor.app.workspace.activate(&mut scene, DocumentId(2))?;
    editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
    assert_eq!(
        editor.app.workspace.studio.commands.context().document,
        DocumentId(2)
    );
    assert_eq!(cursor(&scene).as_ref(), Some(&initial));
    for binding in [
        panels::DocumentBinding::Pinned(DocumentId(1)),
        panels::DocumentBinding::FollowActive,
    ] {
        editor
            .app
            .workspace
            .focus(panels::Focus::Inspector(binding));
        editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
        assert_eq!(
            editor.app.workspace.studio.commands.context().document,
            binding.resolve(DocumentId(2))
        );
        assert_eq!(cursor(&scene).as_ref(), Some(&initial));
        assert_eq!(get_str(&scene.store, "editor.palette_query"), Some("o"));
    }
    let action = scene
        .store
        .action_interner()
        .lookup(plugins::asset_dependencies::TOGGLE)
        .unwrap();
    editor.app.layout.as_mut().unwrap().disable(
        &mut editor.app.workspace,
        &mut scene,
        plugins::asset_dependencies::KIND,
    )?;
    assert!(scene.tree.commands().get(action).is_none());
    assert!(command_row(&scene, label).is_none());
    assert_eq!(get_str(&scene.store, "editor.palette_query"), Some("o"));
    Ok(())
}

fn archive(editor: &HeadlessEditor) -> Result<Vec<u8>> {
    let layout = editor.app.layout.as_ref().unwrap();
    let json = layout
        .dock
        .save_document(&layout.keys, None)?
        .to_json_bytes()?;
    layout.save_committed(&json, &editor.app.workspace.panels)
}

#[test]
fn p03_unknown_version_and_opaque_payload_survive_redock_until_discard() -> Result<()> {
    use fret_dockspace::PanelState;
    let mut registry = panels::PanelRegistry::default();
    plugins::register(&mut registry)?;
    let key = ExternalKey::from(plugins::asset_dependencies::KEY);
    let mut original = docking::DockWorkspace::open(None, &registry)?;
    let item = original.slots.item(&key).unwrap();
    let state = PanelState::new("third.party", 19, vec![0, 0xff, 17, 0])?;
    original.slots.register(item, key.clone(), state.clone())?;
    let first = original.slots.snapshot(&original.dock)?.into_archive();
    let mut disabled = docking::DockWorkspace::open(Some(&serde_json::to_vec(&first)?), &registry)?;
    let item = disabled.slots.item(&key).unwrap();
    assert_eq!(
        disabled.slots.placeholder_title(item).as_deref(),
        Some("third.party (Unavailable)")
    );
    assert_eq!(disabled.slots.state(item), Some(&state));
    assert_eq!(
        disabled
            .slots
            .snapshot(&disabled.dock)?
            .into_archive()
            .layout(),
        first.layout()
    );
    let node = disabled.dock.item_location(item).unwrap().node;
    assert!(
        disabled
            .dock
            .split_tab(node, TabKey::Item(item), DropZone::Right)?
    );
    let moved = disabled.slots.snapshot(&disabled.dock)?.into_archive();
    assert_ne!(first.layout(), moved.layout());
    let mut restored = docking::DockWorkspace::open(Some(&serde_json::to_vec(&moved)?), &registry)?;
    let item = restored.slots.item(&key).unwrap();
    assert_eq!(restored.slots.state(item), Some(&state));
    assert_eq!(
        restored
            .slots
            .snapshot(&restored.dock)?
            .into_archive()
            .layout(),
        moved.layout()
    );
    restored.discard(&key)?;
    assert!(restored.slots.item(&key).is_none());
    assert!(restored.slots.state(item).is_none());
    assert!(restored.dock.item_location(item).is_none());
    assert!(restored.slots.snapshot(&restored.dock).is_ok());
    Ok(())
}

#[test]
fn x01_plugin_tracks_catalog_executes_command_and_reclaims_moved_slot_once() -> Result<()> {
    use plugins::asset_dependencies::{KEY, KIND};
    let (mut editor, mut scene, _, mut preview) = HeadlessEditor::new()?;
    plugins::register(&mut editor.app.workspace.panels)?;
    let mut surfaces = editor.open_panels(&mut scene, None)?;
    let id = editor.app.workspace.panels.id(KEY).unwrap();
    let ui = surfaces.get_mut(&id).unwrap();
    let status = |ui: &HostedSurface| {
        ui.store
            .get(ui.store.find_path("dependencies.rows").unwrap())
            .unwrap()
            .as_list()
            .unwrap()
            .iter()
            .filter_map(UiValue::as_object)
            .find(|row| row["reference"].as_str() == Some("stage"))
            .map(|row| row["status"].as_str().unwrap().to_owned())
    };
    assert_eq!(status(ui).as_deref(), Some("Resolved"));
    let has_preview = |ui: &HostedSurface| {
        ui.store
            .get(ui.store.find_path("dependencies.rows").unwrap())
            .unwrap()
            .as_list()
            .unwrap()
            .iter()
            .filter_map(UiValue::as_object)
            .any(|row| {
                row["slot"].as_str() == Some("Preview mesh")
                    && row["reference"].as_str() == Some("stage")
            })
    };
    assert!(!has_preview(ui));
    editor.frame(PREVIEW, &mut preview, [432, 400], Duration::ZERO)?;
    editor.choose_stage(&mut preview)?;
    editor.frame(id, ui, [452, 840], Duration::ZERO)?;
    assert!(has_preview(ui));
    editor.app.workspace.activate(&mut scene, DocumentId(2))?;
    editor.frame(id, ui, [452, 840], Duration::ZERO)?;
    assert!(!has_preview(ui));
    assert_eq!(
        get_str(&ui.store, "dependencies.title"),
        Some("Orbital Rig")
    );
    editor.app.workspace.activate(&mut scene, DocumentId(1))?;
    editor.frame(id, ui, [452, 840], Duration::ZERO)?;
    assert!(has_preview(ui));
    let stage = editor.app.workspace.studio.catalog.remove(STAGE).unwrap();
    editor.frame(id, ui, [452, 840], Duration::ZERO)?;
    assert_eq!(status(ui).as_deref(), Some("Missing"));
    editor.app.workspace.studio.catalog.insert(stage)?;
    editor.frame(id, ui, [452, 840], Duration::ZERO)?;
    assert_eq!(status(ui).as_deref(), Some("Resolved"));
    editor.dispatch(id, ui, InputEvent::WindowFocus(true))?;
    assert_eq!(
        editor.app.workspace.studio.commands.context().focus,
        panels::Focus::Panel(id)
    );
    palette(&mut editor, &mut scene, "Missing only")?;
    editor.frame(id, ui, [452, 840], Duration::ZERO)?;
    assert_eq!(status(ui), None);
    let first = archive(&editor)?;
    editor
        .app
        .layout
        .as_mut()
        .unwrap()
        .disable(&mut editor.app.workspace, &mut scene, KIND)?;
    assert_eq!(archive(&editor)?, first);
    let (mut disabled, mut scene, _, _) = HeadlessEditor::new()?;
    let _panels = disabled.open_panels(&mut scene, Some(&first))?;
    let key = ExternalKey::from(KEY);
    let layout = disabled.app.layout.as_mut().unwrap();
    let item = layout.slots.item(&key).unwrap();
    assert!(layout.slots.placeholder_title(item).is_some());
    let state = layout.slots.state(item).unwrap().clone();
    assert_eq!(state.kind(), KIND);
    assert_eq!(state.state_version(), 1);
    assert_eq!(state.opaque_state(), [1]);
    let node = layout.dock.item_location(item).unwrap().node;
    assert!(
        layout
            .dock
            .split_tab(node, TabKey::Item(item), DropZone::Right)?
    );
    let expected = layout.slots.snapshot(&layout.dock)?.into_archive();
    let moved = archive(&disabled)?;
    let placeholder = disabled.app.workspace.panels.id(KEY).unwrap();
    plugins::register(&mut disabled.app.workspace.panels)?;
    let layout = disabled.app.layout.as_mut().unwrap();
    let reclaimed = layout.mount(&mut disabled.app.workspace, &mut scene, &mut disabled.text)?;
    assert_eq!(reclaimed.len(), 1);
    assert_eq!(reclaimed[0].0, placeholder);
    assert!(layout.slots.reclaim(item, KIND).is_none());
    assert!(
        layout
            .mount(&mut disabled.app.workspace, &mut scene, &mut disabled.text)?
            .is_empty()
    );
    assert_eq!(archive(&disabled)?, moved);
    let (mut restored, mut scene, _, _) = HeadlessEditor::new()?;
    plugins::register(&mut restored.app.workspace.panels)?;
    let mut panels = restored.open_panels(&mut scene, Some(&moved))?;
    let id = restored.app.workspace.panels.id(KEY).unwrap();
    let layout = restored.app.layout.as_mut().unwrap();
    let item = layout.slots.item(&key).unwrap();
    assert_eq!(
        layout.slots.snapshot(&layout.dock)?.into_archive().layout(),
        expected.layout()
    );
    assert_eq!(layout.slots.state(item), Some(&state));
    assert!(layout.slots.placeholder_title(item).is_none());
    assert!(layout.slots.reclaim(item, KIND).is_none());
    let ui = panels.get_mut(&id).unwrap();
    assert_eq!(status(ui), None);
    keyed_click(&mut restored, id, ui, "missing-only")?;
    assert_eq!(status(ui).as_deref(), Some("Resolved"));
    restored
        .app
        .layout
        .as_mut()
        .unwrap()
        .disable(&mut restored.app.workspace, &mut scene, KIND)?;
    assert!(restored.app.workspace.panels.id(KEY).is_none());
    assert!(!restored.app.workspace.panels.plugins.contains_key(KIND));
    Ok(())
}

#[test]
fn p01_host_snapshot_retains_simultaneous_inspector_splits() -> Result<()> {
    use fret_core::behaviors::KeepLifecycle;
    let (mut editor, mut scene, console, preview) = HeadlessEditor::new()?;
    let surfaces = editor.open_panels(&mut scene, None)?;
    let registry = &editor.app.workspace.panels;
    let layout = editor.app.layout.as_mut().unwrap();
    let [left, right] = [panels::PINNED, panels::ACTIVE].map(ExternalKey::from);
    let item = layout.slots.item(&right).unwrap();
    let group = layout.dock.item_location(item).unwrap().node;
    assert!(
        layout
            .dock
            .split_tab(group, TabKey::Item(item), DropZone::Right)?
    );
    layout
        .dock
        .activate_item(layout.slots.item(&left).unwrap())?;
    let mut host = fret_host::AppHost::new(config("Fret Editor", SIZE), scene)
        .with_tab(CONSOLE, console, KeepLifecycle::Keep)
        .with_tab(PREVIEW, preview, KeepLifecycle::Keep);
    for (id, ui) in surfaces {
        host = host.with_tab(id, ui, KeepLifecycle::Keep);
    }
    let (host, _) = layout.install(host, registry)?;
    let mut session = host.into_session()?;
    let saved = layout.save_committed(&session.snapshot_workspace()?, registry)?;
    let restored = docking::DockWorkspace::open(Some(&saved), registry)?;
    let solved = dock_frame(
        &restored.dock,
        &mut DockChromeState::new(),
        LogicalRect::new(0., 0., 1280., 840.)?,
    )?;
    let [a, b] = [&left, &right].map(|key| {
        assert!(
            session
                .surface_mut(registry.id(key.as_str()).unwrap())
                .is_some()
        );
        solved
            .placement(restored.slots.item(key).unwrap())
            .unwrap()
            .clip
    });
    assert!(a.width > 0. && b.width > 0.);
    assert!(a.x + a.width <= b.x);
    assert!(a.intersection(b).is_none());
    Ok(())
}
